//! 사용량 한도 자동 이어 가기 (porchr#1). Claude Code 터미널의 자동 이어 가기(2.1.234+)를 따라간다: porchr는
//! `claude -p`로 띄워서 Claude Code가 이것을 하지 않는다.
//!
//! - 어댑터가 턴 끝 앞에 "이 턴은 사용량 한도로 끝났다"([`UsageLimitHit`])를 알리면, 그 턴 끝 뒤(우편함 글을 전한 뒤에도 쉬고 있으면)
//!   한도가 풀리길 기다렸다가 어댑터가 준 글(그 CLI가 자기 터미널에서 보내는 글 그대로)로 턴을 연다. 보낸 이는 porchr (원본 `by: porchr`)
//! - 켜고 끄기: 설정 `[claude] auto_continue_at_usage_limit` > 그 CLI 자기 설정(Claude `autoContinueAtUsageLimit`) > 켬 (Claude Code 기본값)
//! - 규칙 (Claude Code와 같게): 잇달아 [`MAX_ATTEMPTS`]번 이어 가면 멈춘다 (사용자가 글을 보내면 다시 센다), 한도가 24시간 넘게
//!   남았으면 기다리지 않는다, 다른 글(사용자 글·우편함 글)이 먼저 가면 기다리기를 그만둔다, 취소(`session.cancel`·`session.close`),
//!   코어가 다시 뜨면 기다리기를 되살리지 않는다, 이어 갈 시각보다 30분 넘게 늦게 깨면(컴퓨터가 잠들었다) 이어 가지 않는다,
//!   이어 간 턴의 권한 요청은 그대로 사람에게
//! - 기록: 이벤트 `auto_continue`(기다리기·이어 갔다(보낸 글 그대로)·그만둠과 까닭), 원본 `in` 줄(`by: porchr`). 화면은 알림 줄만
//! - 기다리기는 벽시계로 잰다 (잠든 동안 멈추는 시계로 재면 깨어난 뒤 한참 늦는다): 몇 초마다 깨어 시각을 본다. 기다리는 스레드는 시작한
//!   tokio 런타임에 들어가서 이어 간다 (프로세스를 다시 띄우는 어댑터가 tokio에 기댄다)
//! - "잇달아": 한도가 아닌 까닭으로 턴이 끝나면 다시 센다 (이어 간 턴이 보통으로 끝났다 = 이어 가기가 됐다)
//! - 에이전트가 스스로 연 턴(백그라운드 작업 알림 등)은 그 턴 끝에 정한다 (porchr#45): 턴이 열리면 기다리기를 멈춰 두기만 하고(그 턴 동안
//!   이어 갈 시각이 오면 턴 끝까지 미룬다), 턴 끝에 모델을 불렀으면(`numTurns` > 0, 하던 일을 이었다) 그만두고(`agent_started`), 모델을
//!   부르지 않고 오류 없이 끝났으면 그대로 잇는다 (이어 갈 시각이 지났으면 바로 이어 간다). 그 CLI가 `numTurns`를 알리지 않으면 그만둔다.
//!   그 턴이 다시 한도로 끝났는데 새 기다리기를 걸지 않으면(설정 끔, 넘긴 단계) 앞 기다리기도 닫는다
//! - 흐름의 다음 단계로 넘긴 단계는 이어 가지 않는다 (`handed_off`): 한도로 끝난 턴 뒤, 기다리는 동안 넘겼으면 이어 갈 때, 멈춰 둔 턴 끝에서
//! - 잠금: `prompt_lock`을 쥔 채 `auto`를 잡는다. `auto`를 쥔 채 세션 상태만 읽고(`inner`) 이벤트는 놓은 뒤에 낸다 (차례 전체는 `hub.rs` 머리 주석)

use super::Hub;
use crate::adapter::{Author, UsageLimitHit};
use crate::log::now_ms;
use crate::session::Session;
use porchr_proto::store::InputBy;
use porchr_proto::{AutoContinue, AutoContinueState, AutoContinueStop, EventBody, TurnOpener};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

/// 잇달아 이어 가는 상한 (Claude Code와 같다)
pub const MAX_ATTEMPTS: u32 = 3;
/// 이보다 멀리 풀리는 한도는 기다리지 않는다 (주간 한도 등, Claude Code와 같다)
const TOO_FAR_MS: u64 = 24 * 60 * 60 * 1000;
/// 이어 갈 시각보다 이만큼 넘게 늦게 깨면 이어 가지 않는다 (컴퓨터가 잠들었다, Claude Code와 같다)
const SLEPT_MS: u64 = 30 * 60 * 1000;
/// 한도가 풀린 시각 뒤 이만큼 있다가 보낸다 (풀린 바로 그때는 아직 막힐 수 있다). 시험은 `PORCHR_TEST_AUTO_CONTINUE_DELAY_MS`
const DELAY_MS: u64 = 60 * 1000;
/// 기다리는 동안 깨어 시각을 보는 간격
const TICK_MS: u64 = 5 * 1000;

static NEXT_WAIT: AtomicU64 = AtomicU64::new(1);

/// 세션마다 (코어 안에만, 기록의 원본은 `auto_continue` 이벤트)
#[derive(Debug, Default)]
pub struct AutoState {
    /// 잇달아 이어 간 수. 사용자가 글을 보내면 0
    sent: u32,
    waiting: Option<Wait>,
    /// 한도로 끝난 턴의 끝을 남기는 중이고 기다리기를 걸 것으로 보인다: 그 턴의 끝을 보고할 부모 ([`Hub::auto_continue_announce`]).
    /// 턴 끝을 본 `session.wait`가 기다리기를 걸기 전에 답해도 이어진다는 것을 알게. 기다리기를 정하면 지운다
    deciding: Option<String>,
}

impl AutoState {
    /// 한도가 풀리면 이어 가고 그 끝을 보고할 부모 (기다리는 중이거나 곧 기다린다)
    pub(crate) fn reports_to(&self) -> Option<String> {
        self.waiting.as_ref().and_then(|w| w.report_to.clone()).or_else(|| self.deciding.clone())
    }

    #[cfg(test)]
    pub(crate) fn waiting_id(&self) -> Option<u64> {
        self.waiting.as_ref().map(|w| w.id)
    }

    /// 이어 간 턴의 끝을 보고하지 않는다 (부모가 흐름의 다음 단계로 넘겼다)
    pub(crate) fn forget_report(&mut self) {
        self.deciding = None;
        if let Some(w) = self.waiting.as_mut() {
            w.report_to = None;
        }
    }

    /// 한도 뒤 이어 간 적이 있고 그 뒤로 사용자의 글이나 한도가 아닌 턴 끝이 없었다: 도는 턴은 이어 간 턴이다
    pub(crate) fn continued(&self) -> bool {
        self.sent > 0
    }
}

#[derive(Debug, Clone)]
struct Wait {
    /// 낡은 기다리기를 가른다 (새 한도 턴이 기다리기를 바꾸면 앞 것은 아무것도 하지 않고 끝난다)
    id: u64,
    /// 한도로 끝난 턴이 부모(이 sub를 띄운 세션)의 글로 연 턴이었으면 그 부모: 이어 간 턴이 끝나면 다시 보고한다
    report_to: Option<String>,
    /// 한도로 끝난 턴을 연 것과 그 글을 보낸 세션: 이어 간 턴도 그것으로 연다 (`SessionInfo.turn.opener`)
    opener: (TurnOpener, Option<String>),
    resets_at: u64,
    limit_type: Option<String>,
    continue_at: u64,
    attempt: u32,
    text: String,
    /// 에이전트가 스스로 연 턴이 도는 동안 멈춰 뒀다: 그 턴 끝에 정한다
    paused: bool,
    /// 멈춰 둔 동안 이어 갈 시각이 왔다 (기다리는 스레드는 끝났다): 이으면 바로 이어 간다
    due: bool,
}

fn delay_ms() -> u64 {
    std::env::var("PORCHR_TEST_AUTO_CONTINUE_DELAY_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(DELAY_MS)
}

fn event(state: AutoContinueState, w: &Wait) -> AutoContinue {
    AutoContinue {
        state,
        resets_at: w.resets_at,
        limit_type: w.limit_type.clone(),
        continue_at: None,
        attempt: None,
        max_attempts: MAX_ATTEMPTS,
        text: None,
        reason: None,
    }
}

fn stopped(w: &Wait, reason: AutoContinueStop) -> EventBody {
    EventBody::AutoContinue(AutoContinue { reason: Some(reason), ..event(AutoContinueState::Stopped, w) })
}

/// 기다리던 것을 그만둔다: 있었으면 그 `stopped` 이벤트 (`auto` 잠금은 이 안에서만 쥔다)
pub(crate) fn take_waiting(auto: &std::sync::Mutex<AutoState>, reason: AutoContinueStop) -> Option<EventBody> {
    let w = auto.lock().unwrap().waiting.take()?;
    Some(stopped(&w, reason))
}

/// 에이전트가 스스로 턴을 열었다: 기다리던 것이 있으면 그 턴 끝까지 멈춰 둔다 (기록에는 남기지 않는다. 그만둘지는 턴 끝에)
pub(crate) fn pause_waiting(auto: &std::sync::Mutex<AutoState>) {
    if let Some(w) = auto.lock().unwrap().waiting.as_mut() {
        w.paused = true;
    }
}

/// 버리면 [`AutoState::deciding`]을 지운다: 기다리기를 걸었거나 걸지 않기로 했다
struct Decided<'a>(&'a std::sync::Mutex<AutoState>);

impl Drop for Decided<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap().deciding = None;
    }
}

/// 멈춰 둔 기다리기를 그 턴 끝에 어떻게 했나
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AgentTurnEnd {
    /// 멈춰 둔 기다리기가 없었다
    Nothing,
    /// 그대로 잇는다 (모델을 부르지 않은 턴)
    Kept,
    /// 그만뒀다 (모델을 불렀다, 오류, 알 수 없다)
    Stopped,
}

impl Hub {
    /// 한도로 끝난 턴을 이어 가게 켜 두었나: 설정 > 그 CLI 자기 설정 > 켬
    fn auto_continue_on(&self, s: &Session, hit: &UsageLimitHit) -> bool {
        self.config().map(|c| c.agent(&s.agent).auto_continue_at_usage_limit).unwrap_or(None).or(hit.cli_setting).unwrap_or(true)
    }

    /// 한도로 끝난 턴의 끝을 보고하기 전에: 그 턴을 이어 갈 것으로 보이면 그 끝을 보고할 부모를 적어 둔다 ([`AutoState::deciding`]).
    /// [`Self::auto_continue_after_turn`]이 정하며 지운다
    pub(crate) fn auto_continue_announce(&self, s: &Arc<Session>, hit: &UsageLimitHit, parent: &str) {
        let on = self.auto_continue_on(s, hit) && !self.flow_handed_off(s) && s.info().queued_messages == 0;
        let near = hit.resets_at.saturating_mul(1000) <= now_ms() + TOO_FAR_MS;
        let mut st = s.auto.lock().unwrap();
        if on && near && st.sent < MAX_ATTEMPTS {
            st.deciding = Some(parent.to_string());
        }
    }

    /// 턴 끝 뒤 (우편함 글을 전한 뒤): 그 턴이 사용량 한도로 끝났으면 기다리기를 시작한다 ([`crate::route::ProcessSink`]가 부른다).
    /// `report_to`: 그 턴의 끝 보고를 받은 부모 (이어 간 턴이 끝나면 다시 보고한다). `opener`: 그 턴을 연 것 (이어 간 턴도 그것으로 연다)
    pub(crate) fn auto_continue_after_turn(self: &Arc<Self>, s: &Arc<Session>, hit: UsageLimitHit, report_to: Option<String>, opener: (TurnOpener, Option<String>)) {
        let _decided = Decided(&s.auto);
        // 새 기다리기를 걸지 않을 때도 에이전트가 스스로 연 턴 동안 멈춰 둔 앞 기다리기는 닫는다 (남으면 깨울 스레드 없이 남거나 뒤에 이어 간다)
        let drop_old = |reason: AutoContinueStop| {
            if let Some(ev) = take_waiting(&s.auto, reason) {
                s.emit(ev);
            }
        };
        if !self.listed(s) || self.stopping.load(Ordering::SeqCst) {
            s.auto.lock().unwrap().waiting = None;
            return;
        }
        if !self.auto_continue_on(s, &hit) {
            drop_old(AutoContinueStop::AgentStarted);
            return;
        }
        // 넘긴 흐름 단계: 다음 단계가 일을 잇는다 (앞 단계까지 이어 가면 두 단계가 같이 일한다)
        if self.flow_handed_off(s) {
            drop_old(AutoContinueStop::HandedOff);
            return;
        }
        // 턴 열기와 겹치지 않게 질문 잠금 안에서 본다: 그 사이 사용자·우편함 글이 턴을 열었으면 기다리지 않는다
        let _one = s.prompt_lock.lock().unwrap();
        let now = now_ms();
        let resets_ms = hit.resets_at.saturating_mul(1000);
        let (evs, wait) = {
            let mut st = s.auto.lock().unwrap();
            // 앞 기다리기를 에이전트가 스스로 연 턴 동안 멈춰 뒀는데 그 턴도 한도로 끝났다: 하던 일은 앞 기다리기의 것이다. 이어 간 턴이
            // 그 턴을 연 것·끝 보고를 받을 부모를 잃지 않게 앞 기다리기에서 물려받는다
            let (report_to, opener) = match &st.waiting {
                Some(old) if old.paused && opener.0 == TurnOpener::Agent => (report_to.or_else(|| old.report_to.clone()), old.opener.clone()),
                // 다른 세션의 글로 연 턴이 한도로 끝났어도, 이어 가는 것은 부모가 맡긴 일이다
                _ => (report_to.or_else(|| s.working_for()), opener),
            };
            let w = Wait {
                id: NEXT_WAIT.fetch_add(1, Ordering::SeqCst),
                report_to,
                opener,
                resets_at: hit.resets_at,
                limit_type: hit.limit_type,
                continue_at: resets_ms.max(now) + delay_ms(),
                attempt: st.sent + 1,
                text: hit.continue_text,
                paused: false,
                due: false,
            };
            // 앞 기다리기가 남아 있으면 (에이전트가 스스로 연 턴이 또 한도로 끝났다) 그것은 그만둔다
            let mut evs: Vec<EventBody> = st.waiting.take().map(|old| stopped(&old, AutoContinueStop::AgentStarted)).into_iter().collect();
            if s.state().in_turn() {
                // 같은 턴 끝에 우편함 글로, 또는 그 사이 사용자 글로 다음 턴이 열렸다: 그 턴이 끝날 때 다시 본다 (기록은 남긴다)
                evs.push(stopped(&w, AutoContinueStop::Prompted));
                (evs, None)
            } else if resets_ms > now + TOO_FAR_MS {
                evs.push(stopped(&w, AutoContinueStop::TooFar));
                (evs, None)
            } else if st.sent >= MAX_ATTEMPTS {
                evs.push(stopped(&w, AutoContinueStop::MaxAttempts));
                (evs, None)
            } else {
                st.waiting = Some(w.clone());
                let ev = AutoContinue { continue_at: Some(w.continue_at), attempt: Some(w.attempt), ..event(AutoContinueState::Waiting, &w) };
                evs.push(EventBody::AutoContinue(ev));
                (evs, Some(w))
            }
        };
        for ev in evs {
            s.emit(ev);
        }
        let Some(w) = wait else { return };
        plog!("{}", t!("auto.waiting", id = s.id, at = w.continue_at, n = w.attempt));
        self.start_waiter(s, w.id, w.continue_at);
    }

    /// 기다리는 스레드를 띄운다 (이어 갈 시각이 지났으면 바로 이어 간다)
    fn start_waiter(self: &Arc<Self>, s: &Arc<Session>, id: u64, continue_at: u64) {
        let (hub, sess) = (Arc::downgrade(self), Arc::downgrade(s));
        // 이어 갈 때 프로세스를 다시 띄울 수 있다: 어댑터는 tokio 런타임 안에서 띄운다
        let rt = tokio::runtime::Handle::try_current().ok();
        let spawned = std::thread::Builder::new().name("auto-continue".into()).spawn(move || wait_then_continue(hub, sess, id, continue_at, rt));
        if let Err(e) = spawned {
            plog!("{}: {e}", s.id);
            if let Some(ev) = take_waiting(&s.auto, AutoContinueStop::Failed) {
                s.emit(ev);
            }
        }
    }

    /// 한도가 아닌 까닭으로 턴이 끝났다: 에이전트가 스스로 연 턴 동안 멈춰 둔 기다리기를 정하고, 잇달아 이어 간 수를 다시 센다
    /// (기다리기를 이으면 세지 않는다: 그 턴은 이어 가기가 아니었다). `model_calls`: 그 턴에 모델을 부른 수 (CLI가 알린 `numTurns`)
    pub(crate) fn auto_continue_turn_ok(self: &Arc<Self>, s: &Arc<Session>, model_calls: Option<u64>, is_error: bool) {
        if self.auto_continue_agent_turn_end(s, model_calls, is_error) != AgentTurnEnd::Kept {
            s.auto.lock().unwrap().sent = 0;
        }
    }

    /// 에이전트가 스스로 연 턴이 끝났다 (porchr#45): 모델을 부르지 않고(`numTurns` 0) 오류 없이 끝났으면 멈춰 둔 기다리기를 그대로 잇고
    /// (그 턴 동안 이어 갈 시각이 왔으면 바로 이어 간다), 아니면 그만둔다 (`agent_started`: 하던 일을 이었다). 프로세스가 턴 도중에 끝나도
    /// 부른다 (오류)
    pub(crate) fn auto_continue_agent_turn_end(self: &Arc<Self>, s: &Arc<Session>, model_calls: Option<u64>, is_error: bool) -> AgentTurnEnd {
        // 그 턴 동안 사용자가 이 단계를 넘겼으면 잇지 않는다 (흐름 잠금은 `auto` 잠금 밖에서)
        let handed_off = self.flow_handed_off(s);
        let (done, resume) = {
            let mut st = s.auto.lock().unwrap();
            match st.waiting.as_mut().filter(|w| w.paused) {
                None => (AgentTurnEnd::Nothing, None),
                Some(_) if handed_off => {
                    let w = st.waiting.take().expect("멈춰 둔 기다리기");
                    drop(st);
                    s.emit(stopped(&w, AutoContinueStop::HandedOff));
                    return AgentTurnEnd::Stopped;
                }
                Some(w) if model_calls == Some(0) && !is_error => {
                    w.paused = false;
                    let due = std::mem::take(&mut w.due);
                    (AgentTurnEnd::Kept, due.then(|| (w.id, w.continue_at)))
                }
                Some(_) => {
                    let w = st.waiting.take().expect("멈춰 둔 기다리기");
                    drop(st);
                    s.emit(stopped(&w, AutoContinueStop::AgentStarted));
                    return AgentTurnEnd::Stopped;
                }
            }
        };
        if done == AgentTurnEnd::Kept {
            plog!("{}", t!("auto.kept", id = s.id));
        }
        if let Some((id, at)) = resume {
            self.start_waiter(s, id, at);
        }
        done
    }

    /// 이 세션이 다음 단계로 넘긴 흐름의 단계인가
    fn flow_handed_off(&self, s: &Arc<Session>) -> bool {
        self.flow.with(|flows| flows.of_session(&s.id).is_some_and(|f| f.step_of(&s.id).is_some_and(|st| f.file.steps.iter().any(|x| x.index == st.index + 1))))
    }

    /// 다른 글로 턴을 열기 전에 (`Hub::prompt`, 우편함 전하기): 기다리기를 그만두고, 사용자 글이면 이어 간 수를 다시 센다.
    /// porchr가 스스로 보내는 것(이어 가기 글 자신)은 아무것도 하지 않는다. `prompt_lock`을 쥔 채 부른다
    pub(crate) fn auto_continue_preempt(&self, s: &Arc<Session>, by: &Author) {
        if by.by == InputBy::Porchr {
            return;
        }
        let gone = {
            let mut st = s.auto.lock().unwrap();
            if by.by == InputBy::User {
                st.sent = 0;
            }
            st.waiting.take()
        };
        if let Some(w) = gone {
            s.emit(stopped(&w, AutoContinueStop::Prompted));
        }
    }

    /// 기다리기를 그만둔다 (`session.cancel`·`session.close`·보내지 못함). 기다리던 것이 있었나
    pub(crate) fn auto_continue_stop(&self, s: &Arc<Session>, reason: AutoContinueStop) -> bool {
        match take_waiting(&s.auto, reason) {
            Some(ev) => {
                s.emit(ev);
                true
            }
            None => false,
        }
    }

    /// 기다리기가 끝났다: 아직 그 기다리기이고 쉬고 있으면 이어 간다. 이어 가지 못하면 그 일을 맡긴 부모에게 그렇다고 알린다 (한도 보고에
    /// porchr가 이어 간다고 적었다: 오지 않을 보고를 기다리지 않게)
    pub(super) fn auto_continue_fire(&self, s: &Arc<Session>, id: u64) {
        if let Some(parent) = self.auto_continue_now(s, id).and_then(|p| self.report_not_continued(s, &p)) {
            self.deliver_logged(&parent);
        }
    }

    /// [`Self::auto_continue_fire`]의 일. 이어 가지 못했으면 그 턴의 끝을 보고할 부모
    fn auto_continue_now(&self, s: &Arc<Session>, id: u64) -> Option<String> {
        let gone = |hub: &Self| hub.stopping.load(Ordering::SeqCst) || !hub.listed(s) || s.closing.load(Ordering::SeqCst);
        if gone(self) {
            return None;
        }
        let _one = s.prompt_lock.lock().unwrap();
        // `auto`를 쥐기 전에 본다 (`auto`를 쥔 채 다른 잠금을 잡지 않는다)
        let handed_off = self.flow_handed_off(s);
        let w = {
            let mut st = s.auto.lock().unwrap();
            let Some(cur) = st.waiting.as_mut().filter(|w| w.id == id) else { return None };
            // 에이전트가 스스로 연 턴 동안 멈춰 뒀다: 그 턴 끝까지 미룬다 (턴이 끝나 쉼이 됐어도 턴 끝이 아직 정하지 않았으면, porchr#45)
            if cur.paused {
                cur.due = true;
                return None;
            }
            st.waiting.take().unwrap()
        };
        // 기다리는 동안 사용자가 이 단계를 넘겼다: 다음 단계가 일을 잇는다
        if handed_off {
            s.emit(stopped(&w, AutoContinueStop::HandedOff));
            return None;
        }
        // 잠금을 잡는 사이에 지웠거나 닫았을 수 있다 (지우기·닫기는 기다리기가 아직 있을 때만 그만둠을 남긴다)
        if gone(self) {
            return None;
        }
        if now_ms() > w.continue_at + SLEPT_MS {
            s.emit(stopped(&w, AutoContinueStop::Slept));
            return w.report_to;
        }
        if s.state().in_turn() {
            // 아직 턴 안이다 (사용자·우편함 글은 기다리기를 그만두게 했고, 에이전트가 스스로 연 턴은 위에서 미뤘다): 위 잠금 사이에 에이전트가
            // 턴을 열었거나, 턴 끝의 spec 보내기·되감기가 쉼을 미루고 있다
            s.emit(stopped(&w, AutoContinueStop::AgentStarted));
            return None;
        }
        if let Err(e) = self.ensure_sendable(s) {
            s.emit(stopped(&w, AutoContinueStop::Failed));
            // 띄우기 문이 막았으면 그 까닭은 세션에 이미 있다
            if !super::launch_blocked(e.code) {
                s.emit(EventBody::error(t!("auto.failed", error = e.record_text()).into_owned()));
            }
            return w.report_to;
        }
        if gone(self) {
            // 띄우는 사이에 지웠다: 띄운 것을 닫는다 (우편함 전하기와 같다)
            s.with_process(|p| p.close_input());
            return None;
        }
        s.auto.lock().unwrap().sent = w.attempt;
        plog!("{}", t!("auto.continued", id = s.id, n = w.attempt));
        s.begin_auto_turn(AutoContinue { attempt: Some(w.attempt), text: Some(w.text.clone()), ..event(AutoContinueState::Continued, &w) }, w.report_to.clone(), w.opener.clone());
        if let Err(e) = self.send_prompt(s, &w.text, &Author::porchr()) {
            s.emit(stopped(&w, AutoContinueStop::Failed));
            s.emit(EventBody::error(t!("auto.failed", error = e.record_text()).into_owned()));
            return w.report_to;
        }
        None
    }
}

/// 기다리는 스레드: 몇 초마다 깨어 벽시계를 본다. 코어·세션이 없어졌거나 기다리기가 바뀌었으면 그냥 끝난다
fn wait_then_continue(hub: Weak<Hub>, sess: Weak<Session>, id: u64, continue_at: u64, rt: Option<tokio::runtime::Handle>) {
    loop {
        let now = now_ms();
        if now >= continue_at {
            break;
        }
        std::thread::sleep(Duration::from_millis((continue_at - now).min(TICK_MS)));
        let (Some(_), Some(s)) = (hub.upgrade(), sess.upgrade()) else { return };
        if s.auto.lock().unwrap().waiting.as_ref().map(|w| w.id) != Some(id) {
            return;
        }
    }
    if let (Some(h), Some(s)) = (hub.upgrade(), sess.upgrade()) {
        let _rt = rt.as_ref().map(|r| r.enter());
        h.auto_continue_fire(&s, id);
    }
}
