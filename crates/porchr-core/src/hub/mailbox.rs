//! 세션 사이의 조율: 우편함에 넣기·전하기, sub 띄우기, 끝 보고, 결과·기다리기, 받는 쪽 지키기.
//!
//! - 전하기는 어댑터의 보통 "질문 보내기" 하나로 한다: 받는 세션이 턴 밖이면 우편함의 글을 꺼내 porchr의 틀을 붙여 보낸다
//! - 턴 끝: 부모(이 sub를 띄운 세션)의 글로 연 턴이면 `turn_ended`를 남기기 **전에** 마지막 글을 부모 우편함에 넣고, 남긴 뒤에 이 세션의
//!   우편함을 전한다. 그래서 `session.wait`가 sub가 끝난 것을 볼 때는 보고가 이미 부모 우편함에 있고, 기다림이 그 보고를 뺀다
//! - 잠금: 세션의 `prompt_lock` → 우편함 → 세션 안쪽. 우편함을 쥔 채 글을 꺼내 턴을 연다. 한 세션의 `prompt_lock`을 쥔 채 다른 세션의
//!   `prompt_lock`을 잡지 않는다 (차례 전체와 예외 하나는 `hub.rs` 머리 주석)

use super::Hub;
use crate::adapter::{Author, Pending};
use crate::fault::{Cause, Fault, Kind};
use crate::inbox::{self, Letter, Rejection};
use crate::session::Session;
use porchr_proto::rpc::{FollowUp, MessageSendResult, MessageStatus, SessionResult, WaitResult};
use porchr_proto::{Decision, EventBody, PermissionResolved, SessionMessageKind, TurnEnded, TurnOpener};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

/// main 하나에 같이 도는 sub 수의 기본값 (설정 `[orchestration] max_running_subs`)
pub const MAX_RUNNING_SUBS: u32 = 4;

/// 잦기 제한: 보낸 세션 하나가 이 시간 안에 보낼 수 있는 글 수 (보내기 + 띄우기, 고리 막기)
pub const RATE_MAX: usize = 20;
pub const RATE_WINDOW_MS: u64 = 10 * 60 * 1000;

mod coordination;
pub(crate) use coordination::Coordination;

impl Hub {
    /// 목록에 있고 지우는 중이 아닌 세션인가 (지우는 중인 세션은 목록에 남는다, porchr#25: 우편함 글로 턴을 열지도, 한도 뒤 이어 가지도 않는다)
    pub(super) fn listed(&self, s: &Arc<Session>) -> bool {
        super::live_in(&self.sessions.lock().unwrap(), s)
    }

    fn get(&self, id: &str) -> Option<Arc<Session>> {
        self.sessions.lock().unwrap().get(id).cloned()
    }

    /// 묻지 않는(bypass) 세션인가: 지금 도는(떠 있지 않으면 뜰) 모드가 그렇다 ([`crate::adapter::AgentAdapter::asks_nothing`]). 정한 모드가
    /// bypass여도 세션 안에서 묻는 모드로 바꿨으면 아니다
    pub(crate) fn is_bypass(&self, s: &Session) -> bool {
        let Ok(adapter) = self.adapter(&s.agent) else { return false };
        s.permission_mode_now(|m| adapter.canonical_permission_mode(m)).is_some_and(|m| adapter.asks_nothing(&m))
    }

    /// 우회하지 않는 세션의 글을 붙잡고 사용자에게 묻나: 지금 우회 모드거나 ([`Self::is_bypass`]), 우회로 정한 세션이거나 (잠깐 다른 모드로 바꾼
    /// 사이에 온 글이 우회로 돌아온 뒤 묻지 않고 전해지지 않게), 아직 띄우지 않았는데 우회로 뜰 세션이다
    pub(crate) fn guards_mail(&self, s: &Session) -> bool {
        let Ok(adapter) = self.adapter(&s.agent) else { return false };
        let set = s.permission_mode().0.or_else(|| s.launch_permission_mode().map(|m| m.mode));
        self.is_bypass(s) || set.is_some_and(|m| adapter.asks_nothing(&adapter.canonical_permission_mode(&m)))
    }

    /// `/clear`로 갈린 세션이면 그 뒤를 잇는 마지막 세션 (프로세스가 넘어간 곳). 끝 보고를 거기로 보낸다
    pub(super) fn latest(&self, s: Arc<Session>) -> Arc<Session> {
        let mut cur = s;
        for _ in 0..64 {
            let Some(next) = cur.info().cleared_to.last().and_then(|id| self.get(id)) else { break };
            cur = next;
        }
        cur
    }

    /// 그 세션과 `/clear`로 그 뒤를 잇는 세션들 (끝 보고를 열 부모의 글인지 볼 때)
    fn family(&self, id: &str) -> Vec<String> {
        let mut out = vec![id.to_string()];
        let mut i = 0;
        while i < out.len() && out.len() < 64 {
            if let Some(s) = self.get(&out[i]) {
                for next in s.info().cleared_to {
                    if !out.contains(&next) {
                        out.push(next);
                    }
                }
            }
            i += 1;
        }
        out
    }

    /// 잦기 제한: 보낸 세션마다 [`RATE_WINDOW_MS`] 안에 [`RATE_MAX`]개까지
    fn check_rate(&self, from: &str) -> Result<(), Fault> {
        if !self.coordination.under_rate(from, crate::now_ms()) {
            return Err(Kind::RateLimited.into());
        }
        Ok(())
    }

    fn note_send(&self, from: &str) {
        self.coordination.note_send(from, crate::now_ms());
    }

    /// `session.message.send`. `from`이 있으면 그 세션의 에이전트가 보낸 글 (틀을 붙여 전한다), 없으면 사용자
    /// (`user`의 클라이언트, 틀 없이). 받는 세션이 턴 밖이면 바로 그 글로 턴을 연다
    pub fn message_send(&self, to: &Arc<Session>, text: String, from: Option<&Arc<Session>>, user: &Author) -> Result<MessageSendResult, Fault> {
        if text.trim().is_empty() {
            return Err(Kind::MailEmpty.into());
        }
        if from.is_some_and(|f| f.id == to.id) {
            return Err(Kind::MailToSelf.into());
        }
        if let Some(f) = from {
            if self.config()?.orchestration.refuses_inbound() {
                return Err(Kind::InboundRefused.into());
            }
            self.check_rate(&f.id)?;
        }
        // 지우는 중인 세션은 받지도 보내지도 않는다 (porchr#25): 우편함에 넣지 않는다
        if let Some(s) = std::iter::once(to).chain(from).find(|s| s.deleting()) {
            return Err(Kind::Deleting { id: s.id.clone() }.into());
        }
        // `/clear`로 갈린 세션에 보낸 글은 프로세스가 넘어간 세션으로 (끝 보고와 같다)
        let to = &self.latest(to.clone());
        if to.deleting() {
            return Err(Kind::Deleting { id: to.id.clone() }.into());
        }
        let held = from.is_some_and(|f| self.guards_mail(to) && !self.is_bypass(f));
        let letter = Letter { held, ..Letter::new(from.map(|f| f.id.clone()), user.client.clone().filter(|_| from.is_none()), SessionMessageKind::Message, text) };
        self.post(to, letter, from)
    }

    /// 우편함에 넣고 (잡아 두면 권한 요청, 아니면) 전해 본다
    fn post(&self, to: &Arc<Session>, letter: Letter, from: Option<&Arc<Session>>) -> Result<MessageSendResult, Fault> {
        let pushed = to.with_inbox(|ib| {
            if let Some(f) = from {
                if ib.has_same(&f.id, &letter.text) {
                    return Err(Fault::from(Kind::Duplicate));
                }
            }
            if ib.letters().len() >= inbox::MAX_QUEUED {
                return Err(Kind::InboxFull.into());
            }
            ib.push(letter.clone()).map_err(|e| Kind::MailWriteFailed(Cause::io(&e)).into())
        });
        pushed?;
        if let Some(f) = from {
            self.note_send(&f.id);
        }
        let result = |status, ahead| MessageSendResult { session_id: to.id.clone(), message_id: letter.id.clone(), status, ahead };
        if letter.held {
            to.add_hold(crate::session::hold_request(&letter, from.and_then(|f| f.info().title).as_deref()));
            plog!("{}", t!("mail.held", id = letter.id, from = letter.from.as_deref().unwrap_or("-"), to = to.id));
            return Ok(result(MessageStatus::Held, 0));
        }
        match self.deliver(to) {
            Ok(ids) if ids.contains(&letter.id) => Ok(result(MessageStatus::Delivered, 0)),
            // 같이 온 다른 글의 전하기가 이 글까지 꺼내 갔다
            Ok(_) if !to.with_inbox(|ib| ib.contains(&letter.id)) => Ok(result(MessageStatus::Delivered, 0)),
            Ok(_) => {
                let ahead = to.with_inbox(|ib| ib.letters().iter().filter(|l| !l.held).take_while(|l| l.id != letter.id).count());
                Ok(result(MessageStatus::Queued, ahead as u32))
            }
            Err(e) => {
                // 띄우지 못했다: 넣은 글을 빼고 그렇다고 답한다 (우편함에 남기면 아무도 다시 전하지 않는다)
                let _ = to.with_inbox(|ib| ib.remove(&letter.id));
                Err(e)
            }
        }
    }

    /// 우편함의 글을 전한다: 턴 밖이면 꺼내서 그 글로 턴을 연다 (쌓인 글은 묶는다, [`inbox::Inbox::take_batch`]). 전한 글 id.
    /// 프로세스를 띄우지 못하면 글은 우편함에 남는다. 띄우거나 보내지 못한 까닭은 [`Kind::LaunchFailed`]로 싼다 (안쪽 글은 설정의 글
    /// 언어로 만든 기록이라, 에이전트에게는 code만)
    pub(crate) fn deliver(&self, s: &Arc<Session>) -> Result<Vec<String>, Fault> {
        // 끄는 중, 지운 세션, 사용자가 닫는 중인 세션에는 전하지 않는다 (닫은 세션을 바로 다시 띄우지 않게)
        if self.stopping.load(Ordering::SeqCst) || !self.listed(s) || s.closing.load(Ordering::SeqCst) {
            return Ok(vec![]);
        }
        // `/clear`로 갈린 세션: 기다리던 글은 프로세스가 넘어간 세션으로 넘긴다 (앞 대화를 잇는 claude를 하나 더 띄우지 않게)
        let latest = self.latest(s.clone());
        if !Arc::ptr_eq(&latest, s) {
            let moved = s.with_inbox(|ib| ib.take_queued()).map_err(|e| Fault::from(Kind::MailWriteFailed(Cause::io(&e))))?;
            if !moved.is_empty() {
                plog!("{}", t!("mail.forwarded", n = moved.len(), from = s.id, to = latest.id));
                if let Err(e) = latest.with_inbox(|ib| ib.push_all(moved.clone())) {
                    let _ = s.with_inbox(|ib| ib.put_back(moved));
                    return Err(Kind::MailWriteFailed(Cause::io(&e)).into());
                }
            }
            return self.deliver(&latest);
        }
        let _one = s.prompt_lock.lock().unwrap();
        // 잠금을 잡는 사이에 지웠거나 닫기 시작했을 수 있다 (닫는 프로세스에 보낸 글은 잃는다). 바꾼 모델·effort의 답을 기다리는 중이면 그 뒤에
        // 전한다 (보내기가 끝나며 다시 부른다)
        if !self.listed(s) || s.closing.load(Ordering::SeqCst) || s.state().in_turn() || s.spec_held() || s.info().queued_messages == 0 {
            return Ok(vec![]);
        }
        self.ensure_sendable(s).map_err(|e| Fault::from(Kind::LaunchFailed(Box::new(e))))?;
        if !self.listed(s) {
            // 띄우는 사이에 지웠다: 지우기는 프로세스가 없어 그냥 지나갔다. 띄운 것을 닫는다
            s.with_process(|p| p.close_input());
            return Ok(vec![]);
        }
        // 이 sub를 띄운 세션(과 `/clear`로 그 뒤를 잇는 세션)의 글로 여는 턴이면 끝 보고를 한다
        let report_to = s.spawned_by();
        let parents = report_to.as_deref().map(|p| self.family(p)).unwrap_or_default();
        // 꺼낼 글이 사용자·다른 세션의 글이면 한도 이어 가기를 기다리던 것은 그만둔다
        if let Some(first) = s.with_inbox(|ib| ib.letters().iter().find(|l| !l.held).map(|l| l.from.clone())) {
            let by = match first {
                None => Author::user(None),
                Some(f) => Author::agent(f),
            };
            self.auto_continue_preempt(s, &by);
        }
        let batch = s
            .open_mail_turn(|letters| report_to.clone().filter(|_| letters.iter().any(|l| l.kind == SessionMessageKind::Message && l.from.as_ref().is_some_and(|f| parents.contains(f)))))
            .map_err(|e| Fault::from(Kind::MailWriteFailed(Cause::io(&e))))?;
        let Some(batch) = batch else { return Ok(vec![]) };
        let (text, by) = match &batch[0].from {
            None => (batch[0].text.clone(), Author::user(batch[0].client.clone())),
            Some(first) => {
                let text = inbox::frame(&batch, |id| {
                    self.get(id).map(|x| inbox::Sender { title: x.info().title, cwd: x.cwd.display().to_string(), follow_up: self.follow_up(&x, s) })
                });
                // 사용자가 넘긴 흐름의 보고는 보낸 이가 사용자다
                let by = match batch[0].handoff.as_ref().map(|h| h.by) {
                    Some(porchr_proto::HandoffBy::User) => Author { by: porchr_proto::store::InputBy::User, client: batch[0].client.clone(), session: Some(first.clone()) },
                    _ => Author::agent(first.clone()),
                };
                (text, by)
            }
        };
        let ids: Vec<String> = batch.iter().map(|l| l.id.clone()).collect();
        plog!("{}", t!("mail.delivered", id = s.id, n = ids.len()));
        if let Err(e) = self.send_prompt(s, &text, &by) {
            // 보내지 못했다 (닫힌 표준 입력 등): 꺼낸 글을 맨 앞에 되돌린다. 기록에는 그렇다고 남긴다
            let n = batch.len();
            if let Err(w) = s.with_inbox(|ib| ib.put_back(batch)) {
                plog!("{}", t!("mail.put_back_failed", id = s.id, error = format!("{w:#}")));
            }
            s.emit(EventBody::error(t!("mail.returned", n = n, error = e.record_text()).into_owned()));
            return Err(Kind::LaunchFailed(Box::new(e)).into());
        }
        Ok(ids)
    }

    /// 전하다 실패하면 받는 세션의 기록과 코어 기록에 남긴다 (턴 끝·코어 시작에서 부른다: 답할 곳이 없다)
    pub(crate) fn deliver_logged(&self, s: &Arc<Session>) {
        if let Err(e) = self.deliver(s) {
            let msg = t!("mail.deliver_failed", error = e.record_text()).into_owned();
            plog!("{}: {msg}", s.id);
            // 띄우기 문이 막았으면 그 까닭은 세션에 이미 있다. 글은 우편함에 남는다
            if !super::launch_blocked(e.code) {
                s.emit(EventBody::error(msg));
            }
        }
    }

    /// 코어가 떴다: 지난 코어가 끝날 때 부모의 글로 연 sub 턴이 도중에 끊겼으면 `core_restarted`로 보고하고, 우편함에 글이
    /// 남은 세션마다 전한다 (지난 코어가 끝날 때 기다리던 글)
    pub fn deliver_waiting(&self) {
        let all: Vec<Arc<Session>> = self.sessions.lock().unwrap().values().cloned().collect();
        for s in &all {
            let _ = self.report_turn_end(s, &TurnEnded::new("core_restarted", true));
            // 한도가 풀리길 기다리던 것은 되살리지 않는다: 이어 간다고 들은 부모에게 그렇다고
            if let Some(parent) = s.working_for().filter(|_| s.take_lost_wait()) {
                let _ = self.report_not_continued(s, &parent);
            }
        }
        for s in all.iter().filter(|s| s.info().queued_messages > 0) {
            self.deliver_logged(s);
        }
    }

    /// 턴 끝 앞 (그 턴의 `turn_ended`를 남기기 전): 이 sub를 띄운 세션의 글로 연 턴이면 마지막 글 그대로를 그 세션
    /// (`/clear`로 갈렸으면 이어진 세션) 우편함에 넣는다. 그 일을 이어 에이전트가 스스로 연 턴도 같다 (porchr#106). 전할 세션을 돌려준다
    /// (턴 끝을 남긴 뒤 [`Self::deliver_logged`])
    pub(crate) fn report_turn_end(&self, s: &Arc<Session>, t: &TurnEnded) -> Option<Arc<Session>> {
        let parent = s.take_report_to()?;
        // 에이전트가 스스로 열었지만 본 에이전트가 낸 것이 없는 턴은 한 일이 없다: 작업 알림만 받았거나, 뒤에서 도는 하위 에이전트의 출력만 왔다
        // (Grok은 그것이 올 때마다 턴이 열리고 잠깐 조용하면 닫힌다)
        let own = s.turn_opener().is_some_and(|(o, _)| o == TurnOpener::Agent);
        if own && !t.is_error && !s.turn_has_own_output() {
            return None;
        }
        // 거절하며 쓴 말이 이 턴에 이어 간다: 같은 일이다. 그 말로 연 턴의 끝을 대신 보고한다 ([`Rejection::report_to`])
        if s.with_inbox(|ib| ib.rejection().is_some()) {
            return None;
        }
        let letter = Letter {
            stop_reason: Some(t.stop_reason.clone()),
            is_error: t.is_error,
            usage_limit: t.usage_limit,
            turn_start_seq: Some(s.turn_start_seq()),
            // 턴 도중 프로세스가 끝났으면 작업도 같이 끝났다
            background_tasks: if t.stop_reason == "process_exited" { 0 } else { s.background_tasks() },
            ..Letter::new(Some(s.id.clone()), None, SessionMessageKind::Result, s.turn_text().unwrap_or_default())
        };
        self.push_report(s, &parent, letter)
    }

    /// 쉬는 세션의 프로세스가 끝났다 (끝난 것을 남기기 전): 그 일을 맡긴 부모가 있고 백그라운드 작업이 남았거나 그 결과로 아직 턴을 열지 않았으면
    /// `process_exited`로 보고한다 (어댑터가 끝나기 직전에 빈 작업 목록을 내기도 한다). 사용자가 닫았거나 코어를 끄는 중이면 하지 않는다. 전할 세션
    pub(crate) fn report_lost_tasks(&self, s: &Arc<Session>) -> Option<Arc<Session>> {
        if !(s.background_tasks() > 0 || s.tasks_just_ended()) || s.closing.load(Ordering::SeqCst) || self.stopping.load(Ordering::SeqCst) {
            return None;
        }
        let letter = Letter {
            stop_reason: Some("process_exited".into()),
            is_error: true,
            lost_tasks: true,
            ..Letter::new(Some(s.id.clone()), None, SessionMessageKind::Result, s.turn_text().unwrap_or_default())
        };
        self.push_report(s, &s.working_for()?, letter)
    }

    /// 한도로 끝난 턴을 porchr가 이어 가려다 못 했다: 그 턴의 보고를 그렇다는 말과 함께 다시 넣는다. 전할 세션
    pub(super) fn report_not_continued(&self, s: &Arc<Session>, parent: &str) -> Option<Arc<Session>> {
        // 그 뒤 에이전트가 스스로 연 빈 턴(작업 알림만 받았다)이 끝났을 수 있다: 한도로 끝난 마지막 턴
        // (코어가 다시 떴으면 기록에서)
        let limited = |r: &porchr_proto::rpc::TurnResult| r.end == porchr_proto::rpc::TurnEnd::UsageLimit;
        let r = s.results_since(0).into_iter().rev().find(limited).or_else(|| s.last_result().filter(limited))?;
        let letter = Letter {
            stop_reason: Some(r.stop_reason),
            is_error: r.is_error,
            usage_limit: true,
            not_continued: true,
            ..Letter::new(Some(s.id.clone()), None, SessionMessageKind::Result, r.text.unwrap_or_default())
        };
        self.push_report(s, parent, letter)
    }

    /// sub `s`의 끝 보고를 부모 `parent`(`/clear`로 갈렸으면 이어진 세션)의 우편함에 넣는다. 전할 세션
    fn push_report(&self, s: &Arc<Session>, parent: &str, letter: Letter) -> Option<Arc<Session>> {
        // 지운 sub(지우며 멈춘 턴)는 보고하지 않는다: 사용자가 방금 지운 일로 부모가 턴을 열지 않게
        if !self.reports(s) {
            return None;
        }
        let parent = self.latest(self.get(parent)?);
        let pushed = parent.with_inbox(|ib| if ib.letters().len() >= inbox::MAX_QUEUED { Ok(false) } else { ib.push(letter).map(|()| true) });
        match pushed {
            Ok(true) => Some(parent),
            Ok(false) => {
                plog!("{}", t!("mail.report_dropped_full", id = s.id, parent = parent.id));
                None
            }
            Err(e) => {
                plog!("{}", t!("mail.report_failed", id = s.id, parent = parent.id, error = format!("{e:#}")));
                None
            }
        }
    }

    /// sub `s`의 끝 보고를 부모에게 보내나: 지우지 않은 세션이고 설정 `[orchestration] notify_parent`가 켜졌다
    fn reports(&self, s: &Arc<Session>) -> bool {
        self.listed(s) && self.config().map(|c| c.orchestration.notify_parent()).unwrap_or(true)
    }

    /// 턴이 끝난 `s`의 일이 이어질 수 있고 이어진 턴의 끝도 `to`에게 보고하나 (지금 값): 사용량 한도가 풀리길 기다린다, 백그라운드 작업이
    /// 남았거나 막 끝났다, 그사이 이어진 턴이 이미 돈다
    pub(super) fn follow_up(&self, s: &Arc<Session>, to: &Arc<Session>) -> Option<FollowUp> {
        let is_to = |id: Option<String>| id.and_then(|id| self.get(&id)).is_some_and(|p| Arc::ptr_eq(&self.latest(p), to));
        if !self.reports(s) {
            return None;
        }
        let (limit, continued) = {
            let auto = s.auto.lock().unwrap();
            (auto.reports_to(), auto.continued())
        };
        if is_to(limit) {
            return Some(FollowUp::UsageLimit);
        }
        // 그 일의 턴이 돈다 (막 끝나는 턴이면 `report_to`를 이미 꺼냈다: 아래 남은 작업으로 본다)
        let going = s.state().in_turn() && is_to(s.report_to());
        if going && continued {
            return Some(FollowUp::UsageLimit);
        }
        let left = (s.background_tasks() > 0 || s.tasks_just_ended()) && is_to(s.working_for());
        (going || left).then_some(FollowUp::Background)
    }

    /// 거절하며 쓴 말을 우편함 맨 앞에 넣는다 (이 턴이 끝나면 [`Self::deliver`]가 사용자의 글로 보낸다). 넣었으면 그 앞에 있던 것
    /// ([`Self::forget_rejection`]이 되돌린다), 쓰지 못했으면 None (그 말은 가지 않는다: `permission_resolved`가 그렇게 남는다)
    pub(super) fn keep_rejection(&self, s: &Arc<Session>, words: &str, by: &Author) -> Option<Option<Letter>> {
        let letter = Letter {
            rejection: Some(Rejection { report_to: s.report_to() }),
            ..Letter::new(None, by.client.clone(), SessionMessageKind::Message, words.to_string())
        };
        let kept = s.with_inbox(|ib| {
            let before = ib.rejection().cloned();
            ib.push_rejection(letter).map(|()| before)
        });
        kept.inspect_err(|e| plog!("{}", t!("mail.rejection_not_kept", id = s.id, error = format!("{e:#}")))).ok()
    }

    /// 답을 보내지 못했다: 넣은 말을 빼고 앞의 것으로 되돌린다
    pub(super) fn forget_rejection(s: &Arc<Session>, kept: Option<Option<Letter>>) {
        let Some(before) = kept else { return };
        let undone = s.with_inbox(|ib| ib.take_rejection().and_then(|_| before.map_or(Ok(()), |b| ib.push_rejection(b))));
        if let Err(e) = undone {
            plog!("{}", t!("mail.rejection_not_kept", id = s.id, error = format!("{e:#}")));
        }
    }

    /// 사용자가 멈췄거나 닫았다: 거절하며 쓴 말을 보내지 않고 그 말과 함께 알린다. 이미 턴 밖이면 그 말을 기다리던 흐름의 다음 단계를 띄운다
    pub(crate) fn drop_rejection(&self, s: &Arc<Session>) {
        match s.with_inbox(|ib| ib.take_rejection()) {
            Ok(Some(l)) => {
                s.emit(EventBody::error(t!("mail.rejection_dropped", text = l.text).into_owned()));
                if !s.state().in_turn() {
                    self.flow_after_turn(s);
                }
            }
            Ok(None) => {}
            Err(e) => plog!("{}", t!("mail.rejection_not_kept", id = s.id, error = format!("{e:#}"))),
        }
    }

    /// 잡아 둔 글에 사용자가 답했다: 허락하면 다른 글처럼 기다리게 하고 전해 보고, 거절하면 버린다
    pub(super) fn answer_hold(&self, s: &Arc<Session>, pending: Pending, p: porchr_proto::rpc::PermissionRespondParams) -> Result<String, Fault> {
        let letter_id = inbox::hold_letter(&pending.request_id).unwrap_or_default().to_string();
        let options = pending.permission().map(|x| x.options.clone()).unwrap_or_default();
        let option = match super::choose_option(&options, p.option_id.as_deref(), p.decision) {
            Ok(o) => o,
            Err(e) => {
                s.put_back_pending(pending);
                return Err(e);
            }
        };
        let allow = option.kind.is_allow();
        let done = s.with_inbox(|ib| if allow { ib.release(&letter_id).map(|_| ()) } else { ib.remove(&letter_id).map(|_| ()) });
        if let Err(e) = done {
            s.put_back_pending(pending);
            return Err(Kind::MailWriteFailed(Cause::any(&e)).into());
        }
        s.emit(EventBody::PermissionResolved(PermissionResolved {
            request_id: pending.request_id.clone(),
            decision: if allow { Decision::Allow } else { Decision::Deny },
            option_id: Some(option.option_id),
            by: p.by.unwrap_or_else(|| "client".into()),
            message: p.message,
            sent_message: None,
            sent_after_turn: false,
        }));
        plog!("{}", t!("mail.hold_answered", id = letter_id, to = s.id, allow = allow));
        if allow {
            self.deliver_logged(s);
        }
        Ok(pending.request_id)
    }

    /// 에이전트가 sub를 띄운다 (`session.spawn`): 부모는 main, 같이 도는 sub가 상한 밑, 폴더는 부모 폴더이거나 그 아래
    /// (상대 경로는 부모 폴더에서), 권한 모드는 부모 것 (다른 에이전트면 [`Hub::mode_across`]). 첫 글은 부모가 보낸 우편함 글로 전한다. 전하지
    /// 못하면 만든 sub를 지운다. `pick`: 에이전트가 고른 에이전트(없으면 부모의 것)와 모델·effort (설정 파일 값·부모의 spec보다 먼저)
    pub async fn spawn(&self, parent: &Arc<Session>, cwd: Option<&str>, text: String, pick: crate::spec::Pick) -> Result<(Arc<Session>, MessageSendResult), Fault> {
        let _one = self.coordination.one_spawn().await;
        if let Some(main) = parent.parent_id() {
            return Err(Kind::SubCannotSpawn { id: parent.id.clone(), main }.into());
        }
        if text.trim().is_empty() {
            return Err(Kind::MailEmpty.into());
        }
        let max = self.config()?.orchestration.max_running_subs();
        let running = self
            .sessions
            .lock()
            .unwrap()
            .values()
            // 지우는 중인 sub는 세지 않는다 (곧 없어진다, porchr#25)
            .filter(|c| c.parent_id().as_deref() == Some(parent.id.as_str()) && !c.deleting() && (c.state().in_turn() || c.info().queued_messages > 0))
            .count();
        if running as u32 >= max {
            return Err(Kind::SubLimit { n: running, max }.into());
        }
        self.check_rate(&parent.id)?;
        let dir = match cwd.map(str::trim).filter(|c| !c.is_empty()) {
            None => parent.cwd.clone(),
            Some(c) if std::path::Path::new(c).is_absolute() => std::path::PathBuf::from(c),
            Some(c) => parent.cwd.join(c),
        };
        let agent = match &pick.agent {
            Some(a) => self.picked_agent(a, &parent.agent)?.name(),
            None => &parent.agent,
        };
        let sub = self.create_session(agent, &dir.to_string_lossy(), None, (pick.model, pick.effort), Some(&parent.id), true)?;
        let letter = Letter::new(Some(parent.id.clone()), None, SessionMessageKind::Message, text);
        match self.post(&sub, letter, Some(parent)) {
            Ok(sent) => {
                plog!("{}", t!("mail.spawned", id = sub.id, parent = parent.id));
                Ok((sub, sent))
            }
            Err(e) => {
                // 띄우다 만 sub는 다 지우고 답한다 (프로세스가 없어 곧 끝난다)
                let _ = self.delete_and_wait(&sub, porchr_proto::rpc::DeleteChildren::With).await;
                Err(e)
            }
        }
    }

    /// 에이전트나 사용자가 sub·흐름 다음 단계에 고른 에이전트: 있는 이름이고, 띄우는 쪽(`from`)과 다르면 섞을 수 있고 CLI를 찾지 못했다고 알지
    /// 않는다 (띄워 보고 실패하는 대신 지금 알린다: 넘기는 쪽이 고쳐서 다시 부를 수 있게)
    pub(super) fn picked_agent(&self, name: &str, from: &str) -> Result<&Arc<dyn crate::adapter::AgentAdapter>, Fault> {
        let a = self.adapter(name.trim())?;
        Self::check_mixable(a.as_ref(), from)?;
        if a.name() != from && self.statuses.one(a.name()).is_some_and(|s| s.found == Some(false)) {
            // 그사이 깔았을 수 있다: 뒤에서 다시 보고, 찾으면 다음에는 된다
            if let (Some(hub), Ok(rt)) = (self.me.upgrade(), tokio::runtime::Handle::try_current()) {
                let agent = a.name();
                rt.spawn(async move { hub.agent_check(agent).await });
            }
            return Err(Kind::PickedAgentMissing { name: a.display_name().into(), command: a.command() }.into());
        }
        Ok(a)
    }

    /// `session.result`: 마지막으로 끝난 턴(끝 까닭, 마지막 글 그대로)과 지금 상태
    pub fn result(&self, s: &Session) -> SessionResult {
        let info = s.info();
        SessionResult {
            session_id: s.id.clone(),
            state: info.state,
            title: info.title.clone(),
            cwd: info.cwd.clone(),
            parent_session_id: info.parent_session_id.clone(),
            last_turn: s.last_result(),
            turns: vec![],
            queued_messages: info.queued_messages,
            waiting: info.waiting() as u32,
            background_task_count: info.background_task_count,
            follow_up: None,
        }
    }

    /// `session.read`: 세션의 대화를 턴마다 (기본은 작업 과정을 뺀다, 규칙은 [`crate::conversation`]). 기록을 다 읽는다
    pub fn read(&self, s: &Session, p: &porchr_proto::SessionReadParams) -> Result<porchr_proto::SessionReadResult, Fault> {
        use crate::conversation::{READ_TURNS, READ_TURNS_MAX};
        let events = s.read_after(0).map_err(|e| Fault::internal(format!("{e:#}")))?;
        let r = crate::conversation::read(&events, p.turns.unwrap_or(READ_TURNS).clamp(1, READ_TURNS_MAX), p.before_turn, p.work, p.max_chars);
        let info = s.info();
        Ok(porchr_proto::SessionReadResult {
            session_id: s.id.clone(),
            title: info.title,
            cwd: info.cwd,
            parent_session_id: info.parent_session_id,
            state: info.state,
            total_turns: r.total,
            turns: r.turns,
            after: r.after,
            prior_conversation: r.prior_conversation,
            forked_from: info.forked_from,
        })
    }

    /// 기다린 세션의 끝난 턴들 (`SessionResult.turns`): `from`(기다리는 세션)의 우편함에 아직 있는 그 세션의 끝 보고의 턴과,
    /// `since_ms` 뒤에 끝난 턴. 끝난 차례
    fn wait_turns(&self, s: &Session, from: Option<&Arc<Session>>, since_ms: Option<u64>) -> Vec<porchr_proto::rpc::TurnResult> {
        let starts = from.map(|f| f.with_inbox(|ib| ib.result_starts(&s.id))).unwrap_or_default();
        let mut turns: Vec<porchr_proto::rpc::TurnResult> = starts.iter().filter_map(|st| s.result_of_turn(*st)).collect();
        for r in since_ms.map(|t| s.results_since(t)).unwrap_or_default() {
            if !turns.iter().any(|x| x.turn_start_seq == r.turn_start_seq) {
                turns.push(r);
            }
        }
        turns.sort_by_key(|r| r.seq);
        turns
    }

    /// `session.wait`: 세션들이 끝날 때까지(턴 밖이고 우편함에 전할 글이 없다, `any`면 하나라도) `timeout`까지 기다린다.
    /// 세션마다 끝난 턴들(`turns`: 기다리는 동안(`since_ms` 뒤) 끝난 턴과 `from`의 우편함에 아직 있는 그 세션의 끝 보고)을 준다.
    /// `from`(기다리는 세션)의 우편함에 돌려준 턴의 끝 보고가 아직 있으면 뺀다: 기다림이 받아 갔다 (`turns`의 것은 모두, 끝난 세션이면 마지막 턴도)
    /// 빼는 것은 끝났거나(`done`) `consume`(에이전트에게 돌려주는 마지막 조각)일 때, 그리고 기다리는 세션이 기다리기를 시작한 그 턴 안일
    /// 때만이다: 중간 조각이나 취소된 기다리기가 에이전트에게 주지 않은 보고를 빼지 않게
    pub async fn wait(&self, targets: &[Arc<Session>], timeout: Duration, any: bool, from: Option<&Arc<Session>>, consume: bool, since_ms: Option<u64>) -> WaitResult {
        // 먼저 구독하고 본다 (그 사이의 변화를 놓치지 않게)
        let mut rx = self.events_tx.subscribe();
        // drain이 이 기다림(사용자의 답을 기다리는 sub만 기다리면)을 하던 일로 보지 않게 적어 둔다
        let _noted = from.map(|f| self.note_wait(&f.id, targets));
        let from_turn = from.map(|f| f.turn_start_seq());
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let settled: Vec<bool> = targets.iter().map(|s| s.settled()).collect();
            let done = if any { settled.iter().any(|&b| b) } else { settled.iter().all(|&b| b) };
            if done || tokio::time::Instant::now() >= deadline {
                let results: Vec<SessionResult> = targets
                    .iter()
                    .map(|s| {
                        let r = self.result(s);
                        // 아직 도는 세션은 그렇다고 `state`가 말한다: 끝난 세션만
                        let follow_up = from.filter(|_| r.settled()).and_then(|f| self.follow_up(s, f));
                        SessionResult { turns: self.wait_turns(s, from, since_ms), follow_up, ..r }
                    })
                    .collect();
                let same_turn = from.is_some_and(|f| f.state().in_turn() && Some(f.turn_start_seq()) == from_turn);
                if let Some(f) = from.filter(|_| (done || consume) && same_turn) {
                    for (r, ok) in results.iter().zip(&settled) {
                        let last = r.last_turn.as_ref().filter(|_| *ok);
                        let mut starts: Vec<u64> = r.turns.iter().chain(last).map(|t| t.turn_start_seq).collect();
                        starts.dedup();
                        for st in starts {
                            if let Ok(true) = f.with_inbox(|ib| ib.remove_result(&r.session_id, st)) {
                                plog!("{}", t!("mail.report_taken", id = r.session_id, by = f.id));
                            }
                        }
                    }
                }
                return WaitResult { done, results };
            }
            // 기다리는 세션의 이벤트가 오거나, 시간 제한이 되거나, 2초마다 (우편함만 바뀌어도 다시 보게) 다시 본다
            let wake = tokio::time::sleep_until(deadline.min(tokio::time::Instant::now() + Duration::from_secs(2)));
            tokio::pin!(wake);
            loop {
                tokio::select! {
                    r = rx.recv() => match r {
                        Ok(ev) if !targets.iter().any(|s| s.id == ev.session_id) => continue,
                        Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => break,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                            (&mut wake).await;
                            break;
                        }
                    },
                    _ = &mut wake => break,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::{AgentAdapter, AgentProcess, AgentSink, Answer, ElicitationAnswer, SpawnSpec};
    use porchr_client::paths::Paths;
    use porchr_proto::rpc::{code, PermissionRespondParams};
    use porchr_proto::store::InputBy;
    use porchr_proto::{ContentChunk, Lang, SessionState};
    use std::sync::Mutex;

    /// 보낸 글: (세션, 글, 보낸 이)
    type Sent = Arc<Mutex<Vec<(String, String, Author)>>>;

    /// 띄울 때 sink를 쥐고, 받은 질문을 적는 에이전트. 우회 모드 갈래가 있다
    #[derive(Default)]
    struct Mailer {
        sinks: Mutex<Vec<(String, Arc<dyn AgentSink>)>>,
        sent: Sent,
        /// 켜면 보내기가 실패한다 (닫힌 표준 입력처럼)
        fail: Arc<std::sync::atomic::AtomicBool>,
    }
    struct Proc {
        session: String,
        sent: Sent,
        fail: Arc<std::sync::atomic::AtomicBool>,
    }
    impl AgentProcess for Proc {
        fn prompt(&self, text: &str, by: &Author) -> anyhow::Result<()> {
            if self.fail.load(Ordering::SeqCst) {
                anyhow::bail!("stdin closed");
            }
            self.sent.lock().unwrap().push((self.session.clone(), text.to_string(), by.clone()));
            Ok(())
        }
        fn respond_permission(&self, _: &Pending, _: &Answer, _: &Author) -> anyhow::Result<Option<String>> {
            Ok(None)
        }
        fn respond_elicitation(&self, _: &Pending, _: &ElicitationAnswer, _: &Author) -> anyhow::Result<Option<String>> {
            Ok(None)
        }
        fn interrupt(&self, _: &Author) -> anyhow::Result<()> {
            Ok(())
        }
        fn close_input(&self) {}
        fn kill(&self) {}
    }
    impl AgentAdapter for Mailer {
        fn name(&self) -> &'static str {
            "claude"
        }
        fn version(&self) -> &'static str {
            "1"
        }
        fn permission_modes(&self) -> &'static [&'static str] {
            &["manual", "auto", "bypassPermissions"]
        }
        fn setup_choices(&self) -> Vec<porchr_proto::PermissionChoice> {
            let c = |choice: &str, mode: &str| porchr_proto::PermissionChoice { choice: choice.into(), mode: mode.into(), description: String::new(), agent_warning: None };
            vec![c("manual", "manual"), c("auto", "auto"), c("bypass", "bypassPermissions")]
        }
        fn spawn(&self, spec: SpawnSpec, sink: Arc<dyn AgentSink>) -> anyhow::Result<Box<dyn AgentProcess>> {
            self.sinks.lock().unwrap().push((spec.session_id.clone(), sink));
            Ok(Box::new(Proc { session: spec.session_id, sent: self.sent.clone(), fail: self.fail.clone() }))
        }
    }
    impl Mailer {
        fn sink(&self, session: &str) -> Arc<dyn AgentSink> {
            self.sinks.lock().unwrap().iter().rev().find(|(s, _)| s == session).map(|(_, k)| k.clone()).expect("띄운 세션")
        }
        fn sent_to(&self, session: &str) -> Vec<(String, Author)> {
            self.sent.lock().unwrap().iter().filter(|(s, _, _)| s == session).map(|(_, t, a)| (t.clone(), a.clone())).collect()
        }
        /// 에이전트가 글을 내고 턴을 끝낸다
        fn reply(&self, session: &str, text: &str) {
            let sink = self.sink(session);
            sink.event(EventBody::AgentMessageChunk(ContentChunk::text(text, Some(format!("msg-{text}")))));
            sink.event(EventBody::TurnEnded(TurnEnded::new("end_turn", false)));
        }
    }

    fn setup() -> (Paths, std::path::PathBuf, Arc<Mailer>, Arc<Hub>) {
        let root = std::env::temp_dir().join(format!("porchr-mail-test-{}", uuid::Uuid::new_v4()));
        let paths = Paths { socket: root.join("core.sock"), state: root.join("state"), config: root.join("config.toml"), data: root.join("data") };
        let cwd = root.join("w");
        std::fs::create_dir_all(cwd.join("sub")).unwrap();
        let adapter = Arc::new(Mailer::default());
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(crate::index::NoIndex)).unwrap();
        (paths, cwd, adapter, hub)
    }

    fn user() -> Author {
        Author::user(Some("porchr-cli".into()))
    }

    /// 에이전트(porchr MCP 서버)에게 가는 글: 영어
    fn en(e: &Fault) -> String {
        e.rpc(Lang::En, porchr_client::lang::current()).message
    }

    #[test]
    fn a_busy_session_gets_its_mail_after_the_turn_bundled_and_framed() {
        let (paths, cwd, ad, hub) = setup();
        let w = cwd.to_str().unwrap();
        let (a, b, c) = (hub.create("claude", w, None).unwrap(), hub.create("claude", w, None).unwrap(), hub.create("claude", w, None).unwrap());
        hub.prompt(&b, "b의 일".into(), &user()).unwrap();
        let r = hub.message_send(&b, "a가 보낸 글".into(), Some(&a), &user()).unwrap();
        assert_eq!((r.status, r.ahead), (MessageStatus::Queued, 0), "턴 중이면 기다린다");
        let r = hub.message_send(&b, "c가 보낸 글".into(), Some(&c), &user()).unwrap();
        assert_eq!((r.status, r.ahead), (MessageStatus::Queued, 1));
        let r = hub.message_send(&b, "사용자가 보낸 글".into(), None, &user()).unwrap();
        assert_eq!(r.status, MessageStatus::Queued);
        assert_eq!(b.info().queued_messages, 3);
        assert!(!b.settled());
        ad.reply(&b.id, "b 끝");
        // 턴이 끝나면 에이전트 글 둘을 한 턴에 묶어 틀과 같이 (보낸 이는 맨 앞 글의 세션)
        let sent = ad.sent_to(&b.id);
        assert_eq!(sent.len(), 2, "{sent:?}");
        let (text, by) = &sent[1];
        assert!(text.starts_with("[porchr] 2 messages from other porchr sessions") && text.contains("a가 보낸 글") && text.contains("c가 보낸 글"), "{text}");
        assert_eq!((by.by, by.session.as_deref()), (InputBy::Agent, Some(a.id.as_str())));
        let evs = b.read_after(0).unwrap();
        let mails: Vec<&porchr_proto::SessionMessage> = evs.iter().filter_map(|e| if let EventBody::SessionMessage(m) = &e.body { Some(m) } else { None }).collect();
        assert_eq!(mails.iter().map(|m| (m.from_session_id.as_str(), m.text.as_str())).collect::<Vec<_>>(), [(a.id.as_str(), "a가 보낸 글"), (c.id.as_str(), "c가 보낸 글")]);
        assert_eq!(b.state(), SessionState::Running);
        assert_eq!(b.info().queued_messages, 1, "사용자 글은 다음 턴에");
        ad.reply(&b.id, "둘째 끝");
        let sent = ad.sent_to(&b.id);
        assert_eq!(sent[2], ("사용자가 보낸 글".to_string(), user()), "사용자 글은 틀 없이, 보낸 이는 사용자");
        ad.reply(&b.id, "셋째 끝");
        assert!(b.settled() && !b.dir().join(inbox::FILE_NAME).exists(), "다 전하면 우편함 파일이 없다");
        // 쉬는 세션은 바로 그 글로 턴을 시작한다
        let r = hub.message_send(&a, "바로".into(), Some(&b), &user()).unwrap();
        assert_eq!(r.status, MessageStatus::Delivered);
        assert_eq!(a.state(), SessionState::Running);
        assert_eq!(a.info().title, None, "첫 글은 이름이 되지 않는다 (CLI 제목만)");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn a_spawned_sub_reports_to_its_main_unless_wait_took_it() {
        let (paths, cwd, ad, hub) = setup();
        let main = hub.create("claude", cwd.to_str().unwrap(), Some("auto".into())).unwrap();
        // 쉬는 main: sub의 끝 보고로 턴을 시작한다
        let (sub, sent) = hub.spawn(&main, Some("sub"), "일을 맡아 줘".into(), Default::default()).await.unwrap();
        assert_eq!(sent.status, MessageStatus::Delivered);
        assert_eq!((sub.parent_id(), sub.spawned_by()), (Some(main.id.clone()), Some(main.id.clone())));
        assert_eq!(sub.permission_mode().0.as_deref(), Some("auto"), "부모의 권한 모드");
        assert!(sub.cwd.ends_with("sub"), "상대 경로는 부모 폴더에서");
        assert!(ad.sent_to(&sub.id)[0].0.contains("일을 맡아 줘"));
        ad.reply(&sub.id, "결과: 42\n그대로");
        let to_main = ad.sent_to(&main.id);
        assert_eq!(to_main.len(), 1, "쉬던 main이 끝 보고로 턴을 시작했다");
        assert!(to_main[0].0.contains("result from sub session") && to_main[0].0.contains("결과: 42\n그대로"), "{}", to_main[0].0);
        assert_eq!(main.state(), SessionState::Running);
        let r = hub.result(&sub);
        assert_eq!(r.last_turn.as_ref().and_then(|t| t.text.as_deref()), Some("결과: 42\n그대로"));
        ad.reply(&main.id, "main 끝");
        // sub에게 사용자가 연 턴은 보고하지 않는다
        hub.prompt(&sub, "사용자 질문".into(), &user()).unwrap();
        ad.reply(&sub.id, "사용자에게 답");
        assert_eq!(ad.sent_to(&main.id).len(), 1, "사용자가 연 sub 턴은 main에 보고하지 않는다");
        // 기다리는 main: 기다림이 받아 가고 우편함에서 뺀다
        hub.prompt(&main, "다시 맡기고 기다려".into(), &user()).unwrap();
        let r = hub.message_send(&sub, "하나 더".into(), Some(&main), &user()).unwrap();
        assert_eq!(r.status, MessageStatus::Delivered);
        let w = hub.wait(std::slice::from_ref(&sub), Duration::from_millis(50), false, Some(&main), false, None).await;
        assert!(!w.done, "sub가 도는 중이면 시간 제한까지");
        ad.reply(&sub.id, "둘째 결과");
        assert_eq!(main.info().queued_messages, 1, "main이 턴 중이라 끝 보고는 기다린다");
        let w = hub.wait(std::slice::from_ref(&sub), Duration::from_secs(5), false, Some(&main), false, None).await;
        assert!(w.done);
        assert_eq!(w.results[0].last_turn.as_ref().and_then(|t| t.text.as_deref()), Some("둘째 결과"));
        assert_eq!(main.info().queued_messages, 0, "기다림이 받아 간 보고는 우편함에서 뺀다");
        ad.reply(&main.id, "main 끝");
        assert_eq!(ad.sent_to(&main.id).len(), 2, "다시 전하지 않는다");
        // sub는 sub를 띄우지 못한다
        let Err(e) = hub.spawn(&sub, None, "x".into(), Default::default()).await else { panic!("sub가 띄웠다") };
        assert_eq!(e.code, code::BAD_PARENT);
        assert!(en(&e).contains("only main sessions"), "MCP가 부르면 영어: {}", en(&e));
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    fn tasks(n: usize) -> EventBody {
        let list = (0..n).map(|i| porchr_proto::BackgroundTask { task_id: format!("t{i}"), task_type: "local_bash".into(), description: None, subagent_type: None, parent_task_id: None, tool_call_id: None, progress: None });
        EventBody::SessionState(porchr_proto::SessionStatePatch { background_tasks: Some(list.collect()), ..Default::default() })
    }

    /// 백그라운드 작업을 남긴 sub (porchr#106): 첫 보고에 남은 수와 더 온다는 말, 스스로 연 턴의 끝도 main에. 다른 세션의 글은 그것을 끊지
    /// 않고, 사용자의 글은 끊는다. 모델을 부르지 않은 턴은 보고하지 않는다
    #[tokio::test]
    async fn turns_a_sub_opens_itself_for_its_mains_work_are_reported_too() {
        let (paths, cwd, ad, hub) = setup();
        let w = cwd.to_str().unwrap();
        let main = hub.create("claude", w, None).unwrap();
        let other = hub.create("claude", w, None).unwrap();
        let (sub, _) = hub.spawn(&main, None, "시험을 돌려 줘".into(), Default::default()).await.unwrap();
        ad.sink(&sub.id).event(tasks(2));
        ad.reply(&sub.id, "도는 중");
        let got = |n: usize| ad.sent_to(&main.id)[n].0.clone();
        assert!(got(0).contains("with 2 background tasks still running") && got(0).contains("This may not be its final result"), "{}", got(0));
        ad.reply(&main.id, "받았다");
        // 작업 하나가 끝나 스스로 연 턴
        ad.sink(&sub.id).event(tasks(1));
        ad.reply(&sub.id, "하나는 통과");
        let t = sub.info().turn.unwrap();
        assert_eq!((t.opener, t.from_session_id.as_deref()), (TurnOpener::Agent, Some(main.id.as_str())), "그 일을 맡긴 main");
        assert!(got(1).contains("하나는 통과") && got(1).contains("with 1 background task still running"), "{}", got(1));
        ad.reply(&main.id, "받았다");
        // 다른 세션의 글로 연 턴은 보고하지 않지만 남은 작업은 여전히 main의 일이다
        hub.message_send(&sub, "포트가 몇 번이야?".into(), Some(&other), &user()).unwrap();
        ad.reply(&sub.id, "3000");
        assert_eq!(ad.sent_to(&main.id).len(), 2);
        // 뒤에서 도는 하위 에이전트의 글만 온 턴은 보고하지 않는다 (Grok은 그것이 올 때마다 턴이 열리고 닫힌다)
        let sink = ad.sink(&sub.id);
        let inner = ContentChunk { meta: Some(serde_json::json!({"porchr": {"parentToolCallId": "t1"}})), ..ContentChunk::text("안쪽 글", None) };
        sink.event(EventBody::AgentMessageChunk(inner));
        assert_eq!((sub.state(), sub.report_to()), (SessionState::Running, Some(main.id.clone())), "턴은 열린다");
        sink.event(EventBody::TurnEnded(TurnEnded::new("end_turn", false)));
        assert_eq!(ad.sent_to(&main.id).len(), 2, "본 에이전트가 한 일이 없는 턴");
        // 다른 CLI 세션이 CLI의 길로 보낸 글로 연 턴도 main의 일이 아니다. 같은 세션 안 하위 에이전트의 끝 보고는 그 일이다
        let peer = |meta: serde_json::Value| EventBody::AgentOutput(porchr_proto::AgentOutput { kind: porchr_proto::AgentOutputKind::PeerMessage, source: "user".into(), text: Some("글".into()), raw: serde_json::json!({}), meta: Some(serde_json::json!({"porchr": {"peer": meta}})) });
        sink.event(peer(serde_json::json!({"cli": "Claude Code", "name": "다른 세션"})));
        ad.reply(&sub.id, "그 세션에 답");
        assert_eq!(ad.sent_to(&main.id).len(), 2);
        sink.event(peer(serde_json::json!({"cli": "Claude Code", "task": "a1", "handback": true})));
        assert_eq!(sub.report_to(), Some(main.id.clone()));
        sink.event(EventBody::TurnEnded(TurnEnded::new("end_turn", false)));
        ad.sink(&sub.id).event(tasks(0));
        assert!(!sub.settled(), "마지막 작업이 막 끝났다: 그 결과로 여는 턴을 기다린다");
        ad.reply(&sub.id, "3개 실패");
        assert!(sub.settled());
        assert!(got(2).contains("3개 실패") && !got(2).contains("background task"), "{}", got(2));
        ad.reply(&main.id, "받았다");
        // 사용자가 sub에 글을 보냈다: 그 뒤 스스로 연 턴은 사용자의 대화를 잇는다
        hub.prompt(&sub, "내가 볼게".into(), &user()).unwrap();
        ad.sink(&sub.id).event(tasks(1));
        ad.reply(&sub.id, "네");
        ad.sink(&sub.id).event(tasks(0));
        ad.reply(&sub.id, "사용자에게 답");
        assert_eq!(ad.sent_to(&main.id).len(), 3);
        assert_eq!(sub.info().turn.unwrap().from_session_id, None);
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 기다리기는 백그라운드 작업이 끝날 때까지 막지 않고 남은 수와 더 온다는 것을 준다. 그 보고를 받아 가도 다음 보고는 온다. 쉬는 동안
    /// 프로세스가 작업과 함께 끝나면 그렇다고 보고한다 (사용자가 닫았으면 하지 않는다)
    #[tokio::test]
    async fn wait_tells_about_background_tasks_and_a_lost_task_is_reported() {
        let (paths, cwd, ad, hub) = setup();
        let main = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        hub.prompt(&main, "맡기고 기다려".into(), &user()).unwrap();
        let (sub, _) = hub.spawn(&main, None, "서버와 시험".into(), Default::default()).await.unwrap();
        ad.sink(&sub.id).event(tasks(1));
        ad.reply(&sub.id, "도는 중");
        let r = hub.wait(std::slice::from_ref(&sub), Duration::from_secs(5), false, Some(&main), false, None).await;
        assert!(r.done, "작업이 남아도 막지 않는다");
        assert_eq!((r.results[0].background_task_count, r.results[0].follow_up), (1, Some(FollowUp::Background)));
        assert_eq!(main.info().queued_messages, 0, "받아 간 보고는 뺀다");
        assert_eq!(hub.wait(std::slice::from_ref(&sub), Duration::ZERO, false, None, false, None).await.results[0].follow_up, None, "기다리는 세션이 없다");
        // Claude 어댑터는 끝나기 직전에 빈 작업 목록을 낸다
        ad.sink(&sub.id).event(tasks(0));
        ad.sink(&sub.id).exited(Some(1));
        assert_eq!(main.info().queued_messages, 1, "작업이 프로세스와 함께 끝났다");
        ad.reply(&main.id, "main 끝");
        let last = ad.sent_to(&main.id).last().unwrap().0.clone();
        assert!(last.contains("its process ended before the background work it had left came to a result, so none comes (process_exited, with an error)"), "{last}");
        ad.reply(&main.id, "받았다");
        // 사용자가 닫은 것은 알리지 않는다
        hub.message_send(&sub, "다시".into(), Some(&main), &user()).unwrap();
        ad.sink(&sub.id).event(tasks(1));
        ad.reply(&sub.id, "또 도는 중");
        ad.reply(&main.id, "받았다");
        let n = ad.sent_to(&main.id).len();
        sub.closing.store(true, Ordering::SeqCst);
        ad.sink(&sub.id).exited(Some(0));
        assert_eq!((ad.sent_to(&main.id).len(), main.info().queued_messages), (n, 0));
        // 턴 도중에 끝나면 작업도 같이 끝났다: 남은 작업이 있다고 하지 않는다
        hub.message_send(&sub, "또 다시".into(), Some(&main), &user()).unwrap();
        ad.sink(&sub.id).event(tasks(1));
        ad.sink(&sub.id).exited(Some(1));
        let last = ad.sent_to(&main.id).last().unwrap().0.clone();
        assert!(last.contains("its turn ended (process_exited, with an error); its last message"), "{last}");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 사용량 한도로 끝난 sub의 보고 (porchr#106): porchr가 이어 가면 다시 보내지 말라고, 껐거나 너무 멀면 적지 않는다
    #[tokio::test]
    async fn a_report_at_a_usage_limit_says_whether_porchr_goes_on() {
        let (paths, cwd, ad, hub) = setup();
        let w = cwd.to_str().unwrap();
        let hit = |hours: u64| crate::adapter::UsageLimitHit { resets_at: crate::now_ms() / 1000 + hours * 3600, limit_type: None, cli_setting: None, continue_text: "go on".into() };
        let note = "Do not send the work again";
        let main = hub.create("claude", w, None).unwrap();
        for (hours, config, on) in [(1, "", true), (30, "", false), (1, "[claude]\nauto_continue_at_usage_limit = false\n", false)] {
            std::fs::write(&paths.config, config).unwrap();
            let (sub, _) = hub.spawn(&main, None, "일".into(), Default::default()).await.unwrap();
            ad.sink(&sub.id).usage_limited(hit(hours));
            ad.reply(&sub.id, "limit");
            let got = ad.sent_to(&main.id).last().unwrap().0.clone();
            assert!(got.contains("at a usage limit") && got.contains(note) == on, "{hours}시간, {config:?}: {got}");
            // 기다리기도 같은 것을 말한다
            let r = hub.wait(std::slice::from_ref(&sub), Duration::ZERO, false, Some(&main), false, None).await;
            assert_eq!(r.results[0].follow_up, on.then_some(FollowUp::UsageLimit));
            ad.reply(&main.id, "받았다");
            if on {
                // 이어 가는 글을 보내지 못했다: main에 다시 알린다 (보내기는 모든 세션이 실패하니 main은 턴 중에 받게 한다)
                hub.prompt(&main, "일하는 중".into(), &user()).unwrap();
                ad.fail.store(true, Ordering::SeqCst);
                let id = sub.auto.lock().unwrap().waiting_id().unwrap();
                hub.auto_continue_fire(&sub, id);
                ad.fail.store(false, Ordering::SeqCst);
                let n = ad.sent_to(&main.id).len();
                ad.reply(&main.id, "끝");
                let got = ad.sent_to(&main.id)[n].0.clone();
                assert!(got.contains("porchr could not continue it after its turn ended at a usage limit") && !got.contains(note), "{got}");
                ad.reply(&main.id, "받았다");
                // 사용자가 sub에 글을 보내면 이어 가기를 그만둔다: 그 뒤로는 말하지 않는다
                hub.prompt(&sub, "내가 이어 갈게".into(), &user()).unwrap();
                ad.reply(&sub.id, "네");
                assert_eq!(hub.follow_up(&sub, &main), None);
            }
        }
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 코어가 다시 뜨면 main이 기다리던 보고가 오지 않는다: 한도가 풀리길 기다리던 sub와, 일을 이어 스스로 연 턴이 끊긴 sub를 main에 알린다.
    /// 사용자가 이어받은 sub는 아니다 (일을 맡긴 부모는 세션 메타에 남는다)
    #[tokio::test]
    async fn a_restarted_core_tells_the_main_what_will_not_come() {
        let (paths, cwd, ad, hub) = setup();
        let main = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        hub.prompt(&main, "셋에게 맡겨".into(), &user()).unwrap();
        let spawn = |text: &str| hub.spawn(&main, None, text.to_string(), Default::default());
        let ((limited, _), (going, _), (taken, _)) = (spawn("하나").await.unwrap(), spawn("둘").await.unwrap(), spawn("셋").await.unwrap());
        ad.sink(&limited.id).usage_limited(crate::adapter::UsageLimitHit { resets_at: crate::now_ms() / 1000 + 3600, limit_type: None, cli_setting: None, continue_text: "go on".into() });
        let limit = TurnEnded { usage_limit: true, ..TurnEnded::new("end_turn", true) };
        ad.sink(&limited.id).event(EventBody::AgentMessageChunk(ContentChunk::text("limit", None)));
        ad.sink(&limited.id).event(EventBody::TurnEnded(limit));
        for s in [&going, &taken] {
            ad.reply(&s.id, "중간");
        }
        hub.prompt(&taken, "내가 볼게".into(), &user()).unwrap();
        ad.reply(&taken.id, "네");
        for s in [&going, &taken] {
            ad.sink(&s.id).event(EventBody::AgentMessageChunk(ContentChunk::text("이어서 하던 글", None)));
        }
        let (main_id, ids) = (main.id.clone(), [&limited, &going, &taken].map(|s| s.id.clone()));
        let before = ad.sent_to(&main_id).len();
        drop((main, limited, going, taken));
        drop(hub);
        let hub = Hub::load(paths.clone(), vec![ad.clone()], Arc::new(crate::index::NoIndex)).unwrap();
        hub.deliver_waiting();
        let got = ad.sent_to(&main_id)[before..].iter().map(|(t, _)| t.as_str()).collect::<String>();
        let of = |id: &str| got.split("--- result from sub session ").filter(|p| p.starts_with(id)).map(String::from).collect::<Vec<_>>();
        assert!(of(&ids[0]).iter().any(|p| p.contains("porchr could not continue it after its turn ended at a usage limit")), "{got}");
        assert!(of(&ids[1]).iter().any(|p| p.contains("(core_restarted, with an error)") && p.contains("이어서 하던 글")), "{got}");
        assert!(!of(&ids[2]).iter().any(|p| p.contains("core_restarted")), "{got}");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 턴 끝의 답(되감기, 바꾼 모델)을 기다리느라 아직 쉼이 아닌 sub의 보고에도 더 온다는 말이 있다
    #[tokio::test]
    async fn a_report_sent_before_the_sub_settles_still_says_more_may_come() {
        let (paths, cwd, ad, hub) = setup();
        let main = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        let (sub, _) = hub.spawn(&main, None, "일".into(), Default::default()).await.unwrap();
        ad.sink(&sub.id).event(tasks(1));
        ad.sink(&sub.id).event(EventBody::AgentMessageChunk(ContentChunk::text("도는 중", None)));
        // 턴 끝을 남기기 바로 전에 잡아 둔다 (`route.rs`)
        sub.hold_for_rewind();
        ad.sink(&sub.id).event(EventBody::TurnEnded(TurnEnded::new("end_turn", false)));
        assert_eq!(sub.state(), SessionState::Running, "답을 기다린다");
        let got = ad.sent_to(&main.id)[0].0.clone();
        assert!(got.contains("with 1 background task still running") && got.contains("This may not be its final result"), "{got}");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn wait_sees_a_queued_message_as_not_done_and_any_returns_early() {
        let (paths, cwd, ad, hub) = setup();
        let w = cwd.to_str().unwrap();
        let (a, b, c) = (hub.create("claude", w, None).unwrap(), hub.create("claude", w, None).unwrap(), hub.create("claude", w, None).unwrap());
        hub.prompt(&b, "도는 턴".into(), &user()).unwrap();
        hub.message_send(&b, "다음 일".into(), Some(&a), &user()).unwrap();
        let hub2 = hub.clone();
        let (b2, c2) = (b.clone(), c.clone());
        let waiting = tokio::spawn(async move { hub2.wait(&[b2, c2], Duration::from_secs(5), false, None, false, None).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        // 턴이 끝나면 기다리던 글로 바로 다음 턴: 기다림은 그 사이를 끝난 것으로 보지 않는다
        ad.reply(&b.id, "첫 턴 끝");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiting.is_finished(), "기다리던 글로 연 턴이 돈다");
        ad.reply(&b.id, "다음 일 끝");
        let r = waiting.await.unwrap();
        assert!(r.done && r.results[0].last_turn.as_ref().unwrap().text.as_deref() == Some("다음 일 끝"), "{r:?}");
        assert!(r.results[1].last_turn.is_none(), "턴이 없던 세션은 결과 없이 끝난 것");
        hub.prompt(&b, "또".into(), &user()).unwrap();
        let r = hub.wait(&[b.clone(), c.clone()], Duration::from_secs(5), true, None, false, None).await;
        assert!(r.done, "하나라도 끝나면 (any)");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_bypass_session_holds_mail_until_the_user_answers_and_keeps_it_across_restarts() {
        let (paths, cwd, ad, hub) = setup();
        let w = cwd.to_str().unwrap();
        let a = hub.create("claude", w, None).unwrap();
        let byp = hub.create("claude", w, Some("bypassPermissions".into())).unwrap();
        let byp2 = hub.create("claude", w, Some("bypassPermissions".into())).unwrap();
        let r = hub.message_send(&byp, "잡아 둘 글".into(), Some(&a), &user()).unwrap();
        assert_eq!(r.status, MessageStatus::Held);
        assert_eq!(byp.state(), SessionState::Idle, "잡아 두기는 턴을 열지 않는다");
        assert_eq!((byp.info().waiting(), byp.info().queued_messages), (1, 0), "답 대기 하나, 기다리는 글로는 세지 않는다");
        assert!(byp.settled());
        let r = hub.message_send(&byp, "우회끼리".into(), Some(&byp2), &user()).unwrap();
        assert_eq!(r.status, MessageStatus::Delivered, "보낸 세션도 우회 모드면 그대로 전한다");
        // 정한 모드가 bypass여도 세션 안에서 묻는 모드로 바꿨으면 우회 세션이 아니다
        let state = |mode: &str| porchr_proto::EventBody::SessionState(porchr_proto::SessionStatePatch { permission_mode: Some(mode.into()), ..Default::default() });
        hub.prompt(&byp2, "하나".into(), &user()).unwrap();
        ad.reply(&byp2.id, "하나 끝");
        byp2.emit(state("manual"));
        assert!(!hub.is_bypass(&byp2) && hub.is_bypass(&byp));
        // 그래도 받는 쪽으로는 붙잡는다: 줄에 선 글이 우회로 돌아온 뒤 전해진다
        assert_eq!(hub.message_send(&byp2, "잠깐 묻는 사이에".into(), Some(&a), &user()).unwrap().status, MessageStatus::Held);
        // 아직 띄우지 않았는데 우회로 뜰 세션 (처음 실행 답)
        std::fs::write(&paths.config, "[claude]\ndefault_permission_mode = \"bypassPermissions\"\n").unwrap();
        let fresh = hub.create("claude", w, None).unwrap();
        hub.reload_spec_defaults();
        assert_eq!(hub.message_send(&fresh, "뜨기 전에".into(), Some(&byp2), &user()).unwrap().status, MessageStatus::Held);
        std::fs::remove_file(&paths.config).unwrap();
        hub.reload_spec_defaults();
        let byp3 = hub.create("claude", w, Some("bypassPermissions".into())).unwrap();
        assert_eq!(hub.message_send(&byp3, "이제 묻는 쪽에서".into(), Some(&byp2), &user()).unwrap().status, MessageStatus::Held);
        // 턴이 끝나도 잡아 둔 요청은 닫히지 않는다
        ad.reply(&byp.id, "우회끼리 끝");
        assert_eq!(byp.info().waiting(), 1);
        drop(hub);
        let hub = Hub::load(paths.clone(), vec![ad.clone()], Arc::new(crate::index::NoIndex)).unwrap();
        let byp = hub.resolve(&byp.id).unwrap();
        assert_eq!(byp.info().pending_permissions.len(), 1, "코어를 다시 띄워도 우편함에서 되살린다");
        let respond = |decision| PermissionRespondParams { session_id: byp.id.clone(), request_id: None, option_id: None, decision: Some(decision), message: None, by: Some("porchr-cli".into()) };
        hub.respond_permission(&byp, respond(Decision::Allow), &user()).unwrap();
        let sent = ad.sent_to(&byp.id);
        assert!(sent.last().unwrap().0.contains("잡아 둘 글"), "허락하면 전한다 (프로세스가 없으면 띄운다): {sent:?}");
        ad.reply(&byp.id, "끝");
        let a = hub.resolve(&a.id).unwrap();
        hub.message_send(&byp, "버릴 글".into(), Some(&a), &user()).unwrap();
        hub.respond_permission(&byp, respond(Decision::Deny), &user()).unwrap();
        assert!(byp.settled() && byp.info().waiting() == 0 && !ad.sent_to(&byp.id).iter().any(|(t, _)| t.contains("버릴 글")), "거절하면 버린다");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 잇단 턴: 기다리기 전에 끝나 우편함에 있는 보고의 턴과 기다리는 동안 끝난 턴을 모두 끝난 차례로 주고, 둘 다 우편함에서 뺀다
    /// (앞 턴의 보고가 남으면 main이 그 보고로 턴을 또 열고, 흐름 넘기기가 우편함 때문에 거절된다)
    #[tokio::test]
    async fn wait_returns_every_turn_that_ended_and_takes_all_their_reports() {
        let (paths, cwd, ad, hub) = setup();
        let main = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        hub.prompt(&main, "맡기고 기다려".into(), &user()).unwrap();
        let (sub, _) = hub.spawn(&main, None, "첫 일".into(), Default::default()).await.unwrap();
        hub.message_send(&sub, "둘째 일".into(), Some(&main), &user()).unwrap();
        ad.reply(&sub.id, "첫 결과");
        assert_eq!(main.info().queued_messages, 1, "앞 턴의 보고는 기다리기 전에 우편함에");
        assert_eq!(sub.state(), SessionState::Running, "둘째 글로 다음 턴");
        let since = crate::now_ms();
        let hub2 = hub.clone();
        let (s2, m2) = (sub.clone(), main.clone());
        let waiting = tokio::spawn(async move { hub2.wait(&[s2], Duration::from_secs(5), false, Some(&m2), false, Some(since)).await });
        tokio::time::sleep(Duration::from_millis(30)).await;
        ad.reply(&sub.id, "둘째 결과");
        let w = waiting.await.unwrap();
        assert!(w.done);
        let texts: Vec<Option<&str>> = w.results[0].turns.iter().map(|t| t.text.as_deref()).collect();
        assert_eq!(texts, [Some("첫 결과"), Some("둘째 결과")], "보고가 남은 앞 턴과 기다리는 동안 끝난 턴, 끝난 차례");
        assert!(w.results[0].turns.iter().all(|t| t.end == porchr_proto::rpc::TurnEnd::Normal));
        assert_eq!(main.info().queued_messages, 0, "두 보고 모두 뺀다");
        ad.reply(&main.id, "main 끝");
        assert_eq!(ad.sent_to(&main.id).len(), 1, "main이 보고로 턴을 또 열지 않는다");
        // 보고의 턴은 그 시작 seq로 찾는다 (다시 연 세션이 기록에서 찾는 것은 session.rs 시험)
        let r = sub.result_of_turn(w.results[0].turns[0].turn_start_seq).unwrap();
        assert_eq!((r.text.as_deref(), r.seq), (Some("첫 결과"), w.results[0].turns[0].seq));
        // 기다리기를 시작한 뒤 끝난 턴이 없으면 비었다 (마지막 턴은 lastTurn)
        let w = hub.wait(std::slice::from_ref(&sub), Duration::from_millis(10), false, None, false, Some(crate::now_ms() + 1)).await;
        assert!(w.results[0].turns.is_empty() && w.results[0].last_turn.is_some());
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 기다리기는 끝났거나 마지막 조각일 때, 그리고 기다리는 세션이 그 턴 안일 때만 끝 보고를 뺀다
    #[tokio::test]
    async fn wait_takes_a_report_only_when_it_returns_it_in_the_same_turn() {
        let (paths, cwd, ad, hub) = setup();
        let main = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        hub.prompt(&main, "맡기고 기다려".into(), &user()).unwrap();
        let (a, _) = hub.spawn(&main, None, "a".into(), Default::default()).await.unwrap();
        let (b, _) = hub.spawn(&main, None, "b".into(), Default::default()).await.unwrap();
        ad.reply(&a.id, "a 끝");
        assert_eq!(main.info().queued_messages, 1);
        let both = [a.clone(), b.clone()];
        let w = hub.wait(&both, Duration::from_millis(20), false, Some(&main), false, None).await;
        assert!(!w.done);
        assert_eq!(main.info().queued_messages, 1, "중간 조각(끝나지 않았고 마지막도 아니다)은 빼지 않는다");
        let w = hub.wait(&both, Duration::from_millis(20), false, Some(&main), true, None).await;
        assert!(!w.done && w.results[0].last_turn.is_some());
        assert_eq!(main.info().queued_messages, 0, "마지막 조각은 끝난 세션의 보고를 뺀다 (에이전트에게 돌려준다)");
        // 기다리는 세션의 턴이 끝났으면 (취소된 기다리기) 빼지 않는다
        ad.reply(&main.id, "main 끝");
        hub.prompt(&main, "다시".into(), &user()).unwrap();
        let hub2 = hub.clone();
        let (b2, main2) = (b.clone(), main.clone());
        let waiting = tokio::spawn(async move { hub2.wait(&[b2], Duration::from_secs(5), false, Some(&main2), false, None).await });
        tokio::time::sleep(Duration::from_millis(30)).await;
        ad.reply(&main.id, "사용자가 멈춘 턴");
        hub.prompt(&main, "새 턴".into(), &user()).unwrap();
        ad.reply(&b.id, "b 끝");
        assert!(waiting.await.unwrap().done);
        assert_eq!(main.info().queued_messages, 1, "기다리기를 시작한 턴이 아니면 보고는 우편함에 남는다");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 보내지 못하면 꺼낸 글을 되돌린다. 사용자가 닫는 중인 세션에는 전하지 않고, 닫혀 끝나도 다시 띄우지 않는다
    #[test]
    fn undelivered_mail_goes_back_and_a_closed_session_is_not_relaunched() {
        let (paths, cwd, ad, hub) = setup();
        let w = cwd.to_str().unwrap();
        let (a, b) = (hub.create("claude", w, None).unwrap(), hub.create("claude", w, None).unwrap());
        hub.prompt(&b, "도는 턴".into(), &user()).unwrap();
        hub.message_send(&b, "기다리는 글".into(), Some(&a), &user()).unwrap();
        ad.fail.store(true, Ordering::SeqCst);
        ad.reply(&b.id, "끝");
        assert_eq!(b.info().queued_messages, 1, "보내지 못한 글은 우편함에 되돌린다");
        assert!(b.read_after(0).unwrap().iter().any(|e| matches!(&e.body, EventBody::Error(x) if x.message.contains("되돌렸다"))));
        ad.fail.store(false, Ordering::SeqCst);
        // 닫는 중: 턴이 끝나도 전하지 않고, 프로세스가 끝나도 다시 띄우지 않는다
        hub.prompt(&b, "또 도는 턴".into(), &user()).unwrap();
        b.closing.store(true, Ordering::SeqCst);
        let spawned = ad.sinks.lock().unwrap().len();
        ad.reply(&b.id, "끝");
        ad.sink(&b.id).exited(Some(0));
        assert_eq!((ad.sinks.lock().unwrap().len(), b.info().queued_messages), (spawned, 1), "닫은 세션은 다시 띄우지 않고 글은 남는다");
        assert!(!b.closing.load(Ordering::SeqCst), "끝나면 표시를 지운다");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// `/clear`로 갈린 세션에 보낸 글은 이어진 세션으로, `/clear` 뒤의 main이 보낸 글로 연 sub 턴도 보고한다.
    /// 지운 sub는 보고하지 않는다
    #[tokio::test]
    async fn mail_follows_clear_and_deleted_subs_do_not_report() {
        let (paths, cwd, ad, hub) = setup();
        let w = cwd.to_str().unwrap();
        let (old, new, x) = (hub.create("claude", w, None).unwrap(), hub.create("claude", w, None).unwrap(), hub.create("claude", w, None).unwrap());
        old.note_cleared_to(&new.id);
        let r = hub.message_send(&old, "갈린 뒤의 글".into(), Some(&x), &user()).unwrap();
        assert_eq!((r.session_id.as_str(), r.status), (new.id.as_str(), MessageStatus::Delivered), "이어진 세션으로");
        ad.reply(&new.id, "끝");
        // main이 /clear로 갈렸다: 새 main이 보낸 글로 연 sub 턴의 끝 보고는 새 main으로
        let main = hub.create("claude", w, None).unwrap();
        let (sub, _) = hub.spawn(&main, None, "일".into(), Default::default()).await.unwrap();
        ad.reply(&sub.id, "첫 일 끝");
        ad.reply(&main.id, "보고 받음");
        let main2 = hub.create("claude", w, None).unwrap();
        main.note_cleared_to(&main2.id);
        hub.message_send(&sub, "새 main의 일".into(), Some(&main2), &user()).unwrap();
        ad.reply(&sub.id, "새 일 끝");
        assert!(ad.sent_to(&main2.id).iter().any(|(t, _)| t.contains("새 일 끝")), "새 main으로 보고: {:?}", ad.sent_to(&main2.id));
        ad.reply(&main2.id, "끝");
        // 지운 sub (지우며 멈춘 턴)
        hub.message_send(&sub, "하나 더".into(), Some(&main2), &user()).unwrap();
        hub.sessions.lock().unwrap().remove(&sub.id);
        assert!(hub.report_turn_end(&sub, &TurnEnded::new("cancelled", false)).is_none(), "목록에서 뺀 sub는 보고하지 않는다");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 부모의 글로 연 sub 턴이 코어가 죽어 끊기면 다시 뜬 뒤 `core_restarted`로 그때까지의 글을 보고한다.
    /// 다시 뜬 뒤 새 턴이 돌아도 마지막 결과는 그 앞 턴
    #[tokio::test]
    async fn a_sub_turn_cut_by_a_core_crash_is_reported_after_restart() {
        let (paths, cwd, ad, hub) = setup();
        let main = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        let (sub, _) = hub.spawn(&main, None, "긴 일".into(), Default::default()).await.unwrap();
        ad.sink(&sub.id).event(EventBody::AgentMessageChunk(ContentChunk::text("반쯤 했다", Some("m1".into()))));
        let (main_id, sub_id) = (main.id.clone(), sub.id.clone());
        drop((main, sub, hub));
        let hub = Hub::load(paths.clone(), vec![ad.clone()], Arc::new(crate::index::NoIndex)).unwrap();
        hub.deliver_waiting();
        let to_main = ad.sent_to(&main_id);
        assert!(to_main.last().is_some_and(|(t, _)| t.contains("core_restarted") && t.contains("반쯤 했다")), "{to_main:?}");
        let sub = hub.resolve(&sub_id).unwrap();
        assert_eq!(sub.last_result().and_then(|r| r.text).as_deref(), Some("반쯤 했다"), "끊긴 턴의 글이 결과에 남는다");
        drop(hub);
        let hub = Hub::load(paths.clone(), vec![ad.clone()], Arc::new(crate::index::NoIndex)).unwrap();
        let sub = hub.resolve(&sub_id).unwrap();
        hub.prompt(&sub, "새 턴".into(), &user()).unwrap();
        assert_eq!(sub.last_result().map(|r| r.stop_reason).as_deref(), Some("core_restarted"), "다시 뜬 뒤 도는 턴이 있어도 앞 턴의 결과");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn guards_dedupe_rate_inbound_and_sub_limit() {
        let (paths, cwd, ad, hub) = setup();
        let w = cwd.to_str().unwrap();
        let (a, b) = (hub.create("claude", w, None).unwrap(), hub.create("claude", w, None).unwrap());
        assert_eq!(hub.message_send(&a, "x".into(), Some(&a), &user()).unwrap_err().code, code::INVALID_PARAMS, "자기 자신에게는 못 보낸다");
        hub.prompt(&b, "도는 턴".into(), &user()).unwrap();
        hub.message_send(&b, "같은 글".into(), Some(&a), &user()).unwrap();
        let e = hub.message_send(&b, "같은 글".into(), Some(&a), &user()).unwrap_err();
        assert_eq!(e.code, code::DUPLICATE_MESSAGE);
        assert!(en(&e).starts_with("the same message"), "{}", en(&e));
        hub.message_send(&b, "같은 글".into(), None, &user()).unwrap();
        for i in 1..RATE_MAX {
            hub.message_send(&b, format!("글 {i}"), Some(&a), &user()).unwrap();
        }
        assert_eq!(hub.message_send(&b, "하나 더".into(), Some(&a), &user()).unwrap_err().code, code::RATE_LIMITED, "잦기 제한");
        ad.reply(&b.id, "끝");
        std::fs::write(&paths.config, "[orchestration]\ninbound = \"refuse\"\nmax_running_subs = 1\n").unwrap();
        let e = hub.message_send(&a, "받기 끔".into(), Some(&b), &user()).unwrap_err();
        assert_eq!(e.code, code::INBOUND_REFUSED);
        assert!(en(&e).contains("inbound = \"refuse\""), "{}", en(&e));
        hub.message_send(&a, "사용자는 보낸다".into(), None, &user()).unwrap();
        // 같이 도는 sub 상한 (띄우기는 받기 끔과 상관없다)
        let main = hub.create("claude", w, None).unwrap();
        let (s1, _) = hub.spawn(&main, None, "하나".into(), Default::default()).await.unwrap();
        let Err(e) = hub.spawn(&main, None, "둘".into(), Default::default()).await else { panic!("상한을 넘어 띄웠다") };
        assert_eq!(e.code, code::SUB_LIMIT);
        assert!(en(&e).contains("max_running_subs = 1"), "{}", en(&e));
        assert_eq!(hub.list().iter().filter(|i| i.parent_session_id.as_deref() == Some(main.id.as_str())).count(), 1, "상한이면 만들지 않는다");
        ad.reply(&s1.id, "끝");
        ad.reply(&main.id, "보고 받음");
        let (s2, _) = hub.spawn(&main, None, "둘".into(), Default::default()).await.expect("하나가 끝나면 띄운다");
        // 지우는 중인 sub는 세지 않는다 (곧 없어지고 보고하지도 않는다, porchr#25)
        assert_eq!(hub.spawn(&main, None, "셋".into(), Default::default()).await.err().map(|e| e.code), Some(code::SUB_LIMIT));
        s2.set_deleting(true);
        hub.spawn(&main, None, "셋".into(), Default::default()).await.expect("지우는 중인 sub 옆에는 띄운다");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }
}
