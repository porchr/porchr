//! 에이전트 세션 이어받기와 fork. 규칙은 [`crate::domain`]에 있고 여기는 사실을 모아 묻고 결정대로 한다.
//!
//! - `agent_session.list`: 그 CLI 자기 기록의 세션 목록 + 가진 porchr 세션("하나에만") + porchr 밖에서 열고 있는 프로세스
//! - `session.adopt`: id·이름으로 찾기 → 가진 세션이 있으면 `taken` → porchr 밖에서 열려 있으면(fork가 아니면) `open_elsewhere` →
//!   새 main(폴더 = 시작 폴더, 이름 = CLI 이름) → 맨 앞 `agent_session_adopted` → 바로 띄워 `export_conversation` → `prior_conversation`
//! - `session.fork`: 같은 폴더의 새 main, 그 대화를 다음 질문 때 fork한다 (띄우지 않는다), 서로를 가리키는 `session_forked`
//! - 띄우기 전의 문은 [`Hub::ensure_process`]의 `launch_way`: fork할 차례면 fork로, 이어 가기면 "하나에만"(다른 세션이 가진 대화)·
//!   기록이 없다·porchr 밖에서 열려 있다면 띄우지 않는다
//! - 턴 끝의 대화 id: fork한 대화가 생기면 `forkAgentSession`을 지우고 가르지 않는다 ([`crate::route`])

use super::{holders, Hub};
use crate::adapter::{wait_answer, Author, ControlError, ControlReply, ControlRequest, HistoryFind, HistoryScope, Presence};
use crate::domain::{claim, pair::Pair};
use crate::fault::{Cause, Fault, Kind};
use crate::session::{Session, SessionChange};
use crate::store::{self, SessionMeta, SESSION_FORMAT};
use porchr_proto::rpc::{AdoptParams, AdoptResult, AdoptStatus, AgentSessionEntry, AgentSessionListParams, AgentSessionListResult, ForkResult};
use porchr_proto::{EventBody, TitleSource};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// 이어받은 세션을 띄운 뒤 앞 대화(`export_conversation`)를 기다리는 동안 (Claude Code: 띄우고 `initialize` 다음 50ms쯤, 모델 호출 없음)
pub const EXPORT_WAIT: Duration = Duration::from_secs(30);

/// 유닉스 밀리초 → 이 컴퓨터 시간대의 `YYYY-MM-DD HH:MM` (여럿에 맞은 이름의 줄)
fn local_minute(ms: u64) -> String {
    let secs = (ms / 1000) as libc::time_t;
    // SAFETY: localtime_r은 넘긴 tm에만 쓴다
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&secs, &mut tm) }.is_null() {
        return ms.to_string();
    }
    format!("{:04}-{:02}-{:02} {:02}:{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min)
}

fn blocking_failed(e: tokio::task::JoinError) -> Fault {
    Fault::internal(e)
}

impl Hub {
    /// 에이전트 기록을 읽을 곳 (띄우는 CLI가 보는 곳과 같게: 그 에이전트의 설정 `pass_env`, 읽지 못하면 기본값)
    pub(crate) fn history_scope(&self, agent: &str) -> HistoryScope {
        HistoryScope { pass_env: crate::config::load(&self.paths.config).map(|c| c.agent(agent).pass_env).unwrap_or_default() }
    }

    /// `agent_session.list` (블로킹 파일 읽기: 런타임 스레드가 아니라 `spawn_blocking`에서 부른다). 고친 때가 늦은 것부터, `cwd`면 그 폴더나
    /// 그 아래에서 시작한 것만. 가진 porchr 세션은 목록의 세션(휴지통 것은 없다), 열림은 그 CLI의 도는 프로세스(porchr가 띄운 것은 빼고)
    pub fn agent_session_list(&self, p: AgentSessionListParams) -> Result<AgentSessionListResult, Fault> {
        let adapter = self.adapter(&p.agent)?.clone();
        Self::check_can_adopt(adapter.as_ref())?;
        let base = p.cwd.map(PathBuf::from);
        if let Some(b) = base.as_ref().filter(|b| !b.is_absolute()) {
            return Err(Kind::CwdNotDir { path: b.display().to_string() }.into());
        }
        let scope = self.history_scope(adapter.name());
        let list = adapter.history_list(&scope);
        if list.unreadable.is_some() {
            return Ok(AgentSessionListResult { sessions: vec![], skipped: list.skipped, unreadable: list.unreadable });
        }
        let open = adapter.open_sessions(&scope, None).unwrap_or_default();
        let held = self.holdings();
        let hs = holders(&held);
        let mut sessions: Vec<AgentSessionEntry> = list
            .entries
            .into_iter()
            .filter(|e| base.as_ref().is_none_or(|b| super::is_same_or_under(Path::new(&e.cwd), b)))
            .map(|e| AgentSessionEntry {
                porchr_session_id: claim::holder(&hs, &e.agent_session_id).map(String::from),
                open: open.get(&e.agent_session_id).cloned(),
                agent_session_id: e.agent_session_id,
                cwd: e.cwd,
                title: e.title,
                first_prompt: e.first_prompt,
                git_branch: e.git_branch,
                created_ts: e.created_ts,
                modified_ts: e.modified_ts,
            })
            .collect();
        sessions.sort_by(|a, b| b.modified_ts.cmp(&a.modified_ts).then_with(|| a.agent_session_id.cmp(&b.agent_session_id)));
        Ok(AgentSessionListResult { sessions, skipped: list.skipped, unreadable: None })
    }

    /// `session.adopt`. 만들면 바로 띄워 앞 대화를 받은 뒤 돌아온다 (그 뒤 프로세스는 쉬며 남는다)
    pub async fn adopt(&self, p: AdoptParams) -> Result<AdoptResult, Fault> {
        let adapter = self.adapter(&p.agent)?.clone();
        Self::check_can_adopt(adapter.as_ref())?;
        // 설정 파일이 망가졌으면 알린다 (새 세션과 같이)
        self.config()?;
        if let Some(m) = &p.permission_mode {
            Self::check_mode(adapter.as_ref(), m)?;
        }
        if p.fork {
            Self::check_can_fork(adapter.as_ref())?;
        }
        // 고른 모델·effort도 새 세션처럼 (만들 때 세션에 남기고, 고르지 않은 칸은 처음 띄울 때 설정 파일 값)
        Self::check_spec(adapter.as_ref(), p.model.as_deref(), p.effort.as_deref())?;
        let default_model = self.config().ok().and_then(|c| crate::spec::config_default(&c, adapter.name()).model);
        self.check_effort_for_model(adapter.name(), p.model.as_deref().or(default_model.as_deref()), p.effort.as_deref())?;
        let scope = self.history_scope(adapter.name());
        // 그 대화를 가진 porchr 세션이 지우는 중이면 받지 않는다 (porchr#25: 다 지울 때까지 그 대화를 놓지 않는다). 기록을 찾기 전에도 본다
        // (id를 그대로 주면 기록을 읽지 못해도 같은 답)
        if let Some(e) = self.adopt_deleting(&self.holdings(), p.agent_session.trim()) {
            return Err(e);
        }
        // 찾기·하나에만·만들기는 하나씩 (같은 대화를 둘이 같이 이어받지 않게)
        let one = self.adopt_lock.lock().await;
        let (a2, sc, key) = (adapter.clone(), scope.clone(), p.agent_session.clone());
        let entry = match tokio::task::spawn_blocking(move || a2.history_find(&sc, &key)).await.map_err(blocking_failed)? {
            HistoryFind::Found(e) => e,
            HistoryFind::NotFound => return Err(Kind::AdoptNotFound { key: p.agent_session.trim().into() }.into()),
            HistoryFind::Ambiguous(hits) => {
                let list = hits.iter().map(|e| t!("hub.adopt_ambiguous_line", id = e.agent_session_id, cwd = e.cwd, modified = local_minute(e.modified_ts))).collect::<Vec<_>>().join("\n");
                return Err(Kind::AdoptAmbiguous { key: p.agent_session.trim().into(), list }.into());
            }
            // 기록을 읽지 못했다: 그 CLI의 id이고 시작 폴더를 줬으면 그 폴더로 잇는다 (그 CLI가 다른 폴더의 대화도 찾는다, 없으면 그 CLI가
            // 알린다). 이름은 기록을 읽어야 맞댄다
            HistoryFind::Unreadable(why) => match (&p.cwd, adapter.is_agent_session_id(p.agent_session.trim())) {
                (Some(cwd), true) => crate::adapter::HistoryEntry {
                    agent_session_id: p.agent_session.trim().to_string(),
                    cwd: cwd.clone(),
                    title: None,
                    custom_title: None,
                    first_prompt: None,
                    git_branch: None,
                    created_ts: None,
                    modified_ts: 0,
                },
                _ => return Err(Kind::AdoptUnreadable { key: p.agent_session.trim().into(), why: why.to_string() }.into()),
            },
        };
        let conversation = entry.agent_session_id.clone();
        // 한 에이전트 세션은 porchr 세션 하나에만 (휴지통의 세션은 목록에 없다): 아무것도 만들지 않고 그 세션으로
        let held = self.holdings();
        match claim::adopt(&holders(&held), &conversation) {
            claim::Adopt::Free => {}
            claim::Adopt::Taken(owner) => {
                return Ok(AdoptResult { status: AdoptStatus::Taken, session_id: Some(owner.to_string()), agent_session_id: conversation, open: None });
            }
            // 지우는 중인 세션이 가졌다: 갈 세션이 없으니 taken이 아니라 오류 (다 지운 뒤 다시, porchr#25)
            claim::Adopt::Deleting(s) => return Err(Kind::AdoptDeleting { id: conversation.clone(), session: s.to_string() }.into()),
            // 목록에 없는 세션의 claude가 아직 쓴다: 갈 세션이 없으니 taken이 아니라 오류 (그 프로세스가 끝난 뒤 다시)
            claim::Adopt::Leaving(s) => return Err(Kind::AdoptLeaving { id: conversation.clone(), session: s.to_string() }.into()),
        }
        // porchr 밖에서 열려 있으면 잇지 않는다 (fork는 읽기만 한다)
        if !p.fork {
            let (a2, sc, c) = (adapter.clone(), scope.clone(), conversation.clone());
            let open = tokio::task::spawn_blocking(move || a2.open_sessions(&sc, Some(&c))).await.map_err(blocking_failed)?;
            if let Some(at) = open.and_then(|mut by| by.remove(&conversation)) {
                return Ok(AdoptResult { status: AdoptStatus::OpenElsewhere, session_id: None, agent_session_id: conversation, open: Some(at) });
            }
        }
        let cwd = PathBuf::from(&entry.cwd);
        if !cwd.is_absolute() || !cwd.is_dir() {
            return Err(Kind::AdoptCwdGone { id: conversation, cwd: entry.cwd }.into());
        }
        // 권한 모드는 새 main처럼 (세션 옵션 → 그 폴더의 `[[defaults]]` → 설정 파일의 조건 없는 값 → 처음 실행 답). 바로 띄우니 지금 정한다
        let decided = match &p.permission_mode {
            Some(m) => Some(porchr_proto::EffectiveMode { mode: m.clone(), origin: porchr_proto::ValueOrigin::Session }),
            None => {
                let rules = crate::spec::Rules::of(&self.config()?);
                match Self::rule_mode(adapter.as_ref(), &rules, &crate::spec::real_path(&cwd), crate::config::SessionKind::Main)? {
                    Some(m) => Some(m),
                    None => self.default_permission_mode(adapter.as_ref())?,
                }
            }
        };
        let id = uuid::Uuid::new_v4().to_string();
        let pair = if p.fork { Pair::adopted_fork(&conversation, &id) } else { Pair::adopted(&conversation) };
        let w = pair.fields();
        // 출처는 맨 앞 이벤트 agent_session_adopted와 같은 값 (폴더 빼고, porchr#10)
        let adopted = porchr_proto::AgentSessionAdopted { agent_session_id: conversation.clone(), cwd: entry.cwd.clone(), fork: p.fork, title: entry.title.clone() };
        let mut meta = SessionMeta {
            deleting: false,
            format: SESSION_FORMAT,
            session_id: id.clone(),
            agent: adapter.name().into(),
            cwd,
            created_ts: crate::now_ms(),
            started: w.started,
            permission_mode: decided.as_ref().map(|m| m.mode.clone()),
            permission_origin: decided.as_ref().map(|m| m.origin),
            agent_permission_mode: None,
            agent_permission_changed: false,
            agent_record_seen: None,
            model: None,
            model_origin: None,
            effort: None,
            effort_origin: None,
            spec_decided: Some(false),
            unpicked_spec: None,
            turns: 0,
            turn_start_seq: 0,
            // 이름은 그 CLI가 보이는 이름 (출처 agent). CLI 쪽 사용자 이름(custom-title)은 이어 가면 CLI가 알리는 이름이다
            title: entry.title.clone(),
            title_source: entry.title.as_ref().map(|_| TitleSource::Agent),
            user_title: None,
            agent_title: entry.custom_title.clone(),
            // 이어받은 대화에 이름이 있으면 묻지 않는다. fork는 새 대화라 첫 질문 때 묻는다
            title_asked: Some(!p.fork && entry.title.is_some()),
            order: None,
            agent_session_id: w.agent_session_id,
            fork_agent_session: w.fork_agent_session,
            forked_from: None,
            adopted_from: Some(porchr_proto::AdoptedFrom { agent_session_id: adopted.agent_session_id.clone(), fork: adopted.fork, title: adopted.title.clone() }),
            forked_to: vec![],
            origins_filled: true,
            tokens: None,
            tokens_seq: 0,
            tokens_filled: true,
            compactions: 0,
            compactions_seq: 0,
            compactions_filled: true,
            cleared_from: None,
            cleared_to: vec![],
            parent_session_id: None,
            spawned_by: None,
            working_for: None,
            permission_capped: false,
        };
        crate::spec::SpecFields::chosen(p.model.clone(), p.effort.clone()).write(&mut meta);
        let s = self.open_new_session(meta)?;
        s.emit(EventBody::AgentSessionAdopted(adopted));
        self.list_new_session(&s);
        drop(one);
        let how = if p.fork { "fork" } else { "resume" };
        plog!("{}", t!("hub.adopted", id = s.id, agent_id = conversation, how = how, cwd = s.cwd.display()));
        self.export_prior(&s, &conversation).await;
        let status = if p.fork { AdoptStatus::Forked } else { AdoptStatus::Adopted };
        Ok(AdoptResult { status, session_id: Some(s.id.clone()), agent_session_id: conversation, open: None })
    }

    /// 이어받은 세션을 바로 띄워 앞 대화를 받는다 (`prior_conversation`, CLI가 준 글 그대로). 띄우지 못했거나 받지 못하면 `error`에 까닭
    async fn export_prior(&self, s: &Arc<Session>, conversation: &str) {
        let answer = {
            let _one = s.prompt_lock.lock().unwrap();
            match self.ensure_process(s) {
                Ok(()) => {
                    // 질문 없이 띄웠다: 프로세스가 있으니 쉬는 상태다
                    if s.has_process() {
                        s.on(crate::domain::state::Happening::LaunchedIdle);
                    }
                    s.with_process(|p| p.control(ControlRequest::ExportConversation, &Author::porchr())).ok_or_else(|| t!("hub.export_no_answer").into_owned())
                }
                Err(e) => Err(e.record_text()),
            }
        };
        let result = match answer {
            Err(why) => Err(why),
            Ok(answer) => match wait_answer(answer, EXPORT_WAIT).await {
                Ok(ControlReply::Conversation { text: Some(text), default_filename }) => Ok((text, default_filename)),
                Ok(_) => Err(t!("hub.export_no_text").into_owned()),
                // CLI의 거절 글 그대로
                Err(ControlError::Refused { message, .. }) => Err(message),
                Err(ControlError::NoAnswer) => Err(t!("hub.export_no_answer").into_owned()),
                Err(ControlError::Unsupported) => Err(t!("hub.export_unsupported", agent = s.agent).into_owned()),
            },
        };
        let ev = match result {
            Ok((text, default_filename)) => porchr_proto::PriorConversation { agent_session_id: conversation.into(), text: Some(text), default_filename, error: None },
            Err(why) => porchr_proto::PriorConversation { agent_session_id: conversation.into(), text: None, default_filename: None, error: Some(why) },
        };
        s.emit(EventBody::PriorConversation(ev));
    }

    /// 그 CLI의 기록을 읽는 길이 없으면 거절한다: 목록을 읽지 못한 것과 달리 id와 폴더를 줘도 되지 않는다
    fn check_can_adopt(adapter: &dyn crate::adapter::AgentAdapter) -> Result<(), Fault> {
        match adapter.can_adopt() {
            true => Ok(()),
            false => Err(Kind::AdoptUnsupported { agent: adapter.display_name().into() }.into()),
        }
    }

    /// fork하지 못하는 에이전트면 거절한다: 만들고 나서 첫 질문에서야 실패하는 세션을 남기지 않게
    fn check_can_fork(adapter: &dyn crate::adapter::AgentAdapter) -> Result<(), Fault> {
        match adapter.can_fork() {
            true => Ok(()),
            false => Err(Kind::AgentUnsupported { agent: adapter.name().into(), what: "fork".into() }.into()),
        }
    }

    /// `session.fork`: 같은 폴더의 새 main. 그 에이전트 대화는 앞 세션의 대화를 이어받은 새 대화 (id = 새 세션 id)이고
    /// 다음 질문 때 fork로 뜬다 (지금은 띄우지 않는다). 권한 모드·지금 모드는 `/clear` 가르기처럼 이어받고, 이름은 앞 세션이 보이는 이름을
    /// 자동 이름으로 (첫 질문 때 CLI 제목을 다시 묻는다). 앞 세션이 턴 도중이면 `SESSION_BUSY`, 이어받을 대화가 없거나 그 기록이 없으면
    /// `AGENT_SESSION_MISSING`
    pub fn fork(&self, a: &Arc<Session>) -> Result<ForkResult, Fault> {
        let adapter = self.adapter(&a.agent)?.clone();
        Self::check_can_fork(adapter.as_ref())?;
        // 확인하고 만들 때까지 앞 세션이 턴을 열지 못하게
        let _one = a.prompt_lock.lock().unwrap();
        // 지운 세션(`SESSION_NOT_FOUND`)·지우는 중인 세션(`SESSION_DELETING`, porchr#25)은 fork하지 않는다. 지우기는 표시를 켠 뒤 휴지통으로
        // 옮기기 전에 이 잠금을 기다려서, 도는 fork가 앞 세션에 쓰는 session_forked·forkedTo는 옮기기 전에 다 쓰인다 (porchr#10)
        self.check_live(a)?;
        if a.state().in_turn() {
            return Err(Kind::ForkBusy { id: a.id.clone() }.into());
        }
        let scope = self.history_scope(adapter.name());
        // 아직 fork할 차례인 세션이 첫 턴 도중에 끊겼으면 그 대화(이미 쓴 것)를 fork한다
        let source = self.settle_fork(a, adapter.as_ref(), &scope, a.held_pair());
        // 아직 대화가 없다(INVALID_PARAMS)와 기록이 지워졌다(MISSING)를 가른다
        let no_conversation = || Fault::from(Kind::ForkNoConversation { id: a.id.clone() });
        let Some(from) = source.fork_source().map(String::from) else { return Err(no_conversation()) };
        if adapter.history_presence(&scope, &from, &a.cwd) == Presence::Absent {
            return Err(Kind::ForkSourceMissing { id: from }.into());
        }
        let id = uuid::Uuid::new_v4().to_string();
        let Some(pair) = Pair::forked(&source, &id) else { return Err(no_conversation()) };
        let w = pair.fields();
        let (mode, origin) = a.permission_mode();
        let shown = a.info().title;
        let mut meta = SessionMeta {
            deleting: false,
            format: SESSION_FORMAT,
            session_id: id.clone(),
            agent: a.agent.clone(),
            cwd: a.cwd.clone(),
            created_ts: crate::now_ms(),
            started: w.started,
            permission_mode: mode,
            permission_origin: origin,
            agent_permission_mode: a.agent_permission_mode(),
            agent_permission_changed: false,
            agent_record_seen: None,
            model: None,
            model_origin: None,
            effort: None,
            effort_origin: None,
            spec_decided: Some(false),
            unpicked_spec: None,
            turns: 0,
            turn_start_seq: 0,
            title: shown.clone(),
            title_source: shown.as_ref().map(|_| TitleSource::Agent),
            user_title: None,
            // fork한 대화는 앞 대화의 CLI 쪽 이름(custom-title)을 베낀다
            agent_title: a.agent_title(),
            title_asked: Some(false),
            order: None,
            agent_session_id: w.agent_session_id,
            fork_agent_session: w.fork_agent_session,
            forked_from: Some(a.id.clone()),
            // 출처는 앞 porchr 세션이다: 앞 세션이 이어받은 세션이어도 그 adoptedFrom은 잇지 않는다 (porchr#10)
            adopted_from: None,
            forked_to: vec![],
            origins_filled: true,
            tokens: None,
            tokens_seq: 0,
            tokens_filled: true,
            compactions: 0,
            compactions_seq: 0,
            compactions_filled: true,
            cleared_from: None,
            cleared_to: vec![],
            parent_session_id: None,
            spawned_by: None,
            working_for: None,
            permission_capped: a.permission_capped(),
        };
        // fork는 같은 대화를 잇는다: 앞 세션의 agent spec을 물려받는다 (만들 때 정한다)
        a.shown_spec().write(&mut meta);
        meta.unpicked_spec = a.unpicked_spec();
        meta.spec_decided = Some(true);
        let b = self.open_new_session(meta)?;
        let forked = |from: Option<&str>, to: Option<&str>| EventBody::SessionForked(porchr_proto::SessionForked { forked_from: from.map(String::from), forked_to: to.map(String::from) });
        b.emit(forked(Some(&a.id), None));
        self.list_new_session(&b);
        a.emit(forked(None, Some(&b.id)));
        a.note_forked_to(&b.id);
        plog!("{}", t!("hub.forked", id = b.id, from = a.id, agent_id = from));
        Ok(ForkResult { session_id: b.id.clone(), forked_from: a.id.clone() })
    }

    /// 이어받으려는 대화(`key`를 그대로 대화 id로 본다)를 지우는 중인 porchr 세션이 가졌으면 `SESSION_DELETING` (porchr#25)
    fn adopt_deleting(&self, held: &[crate::hub::Held], key: &str) -> Option<Fault> {
        match claim::adopt(&holders(held), key) {
            claim::Adopt::Deleting(s) => Some(Kind::AdoptDeleting { id: key.into(), session: s.to_string() }.into()),
            _ => None,
        }
    }

    /// 새 세션 폴더를 쓰고 연다 (목록에는 아직 넣지 않는다)
    fn open_new_session(&self, meta: SessionMeta) -> Result<Arc<Session>, Fault> {
        let dir = self.paths.sessions_dir().join(&meta.session_id);
        store::write_meta(&dir, &meta)
            .and_then(|_| Session::open(meta, dir.clone(), &self.channels(), self.index.clone()))
            .map_err(|e| {
                let _ = std::fs::remove_dir_all(&dir);
                Kind::CreateFailed(Cause::any(&e)).into()
            })
    }

    /// 새 세션을 목록에 넣고 알린다. 첫 질문 전에도 슬래시 명령을 고를 수 있게 기억한 목록을 낸다
    fn list_new_session(&self, s: &Arc<Session>) {
        self.emit_remembered_lists(s);
        self.sessions.lock().unwrap().insert(s.id.clone(), s.clone());
        let _ = self.changes_tx.send(SessionChange::Updated(Box::new(s.info())));
    }
}

#[cfg(test)]
mod tests {
    use crate::adapter::{AgentSink, Author, ControlError, ControlReply, ControlRequest, HistoryEntry, Presence};
    use crate::domain::pair::Pair;
    use crate::hub::control::tests::{hub_with, Scripted};
    use porchr_proto::rpc::{code, AdoptParams, AdoptStatus, AgentSessionListParams, AgentSessionOpen};
    use porchr_proto::{EventBody, TurnEnded};

    fn turn_end(sink: &std::sync::Arc<dyn AgentSink>, conversation: &str) {
        sink.conversation(conversation, None);
        sink.event(EventBody::TurnEnded(TurnEnded::new("end_turn", false)));
    }

    fn last_error(s: &crate::session::Session) -> Option<String> {
        s.read_after(0).unwrap().into_iter().rev().find_map(|e| if let EventBody::Error(x) = e.body { Some(x.message) } else { None })
    }

    fn setup() -> (std::sync::Arc<Scripted>, std::sync::Arc<crate::hub::Hub>, std::path::PathBuf) {
        let agent = Scripted::new(|_| Err(ControlError::Unsupported));
        let (hub, root) = hub_with(&agent);
        std::fs::write(&hub.paths.config, "[claude]\nsession_title = false\n").unwrap();
        (agent, hub, root)
    }

    /// 이어 가기 전에 기록과 열린 곳을 본다. 기록이 없으면 MISSING, porchr 밖에서 열려 있으면 OPEN (띄우지 않고 세션에도 같은 글),
    /// 모르면 띄운다. 새 대화는 보지 않는다
    #[tokio::test]
    async fn resuming_is_gated_by_the_record_and_by_who_has_it_open() {
        let (agent, hub, root) = setup();
        let ui = Author::user(None);
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        agent.history.lock().unwrap().presence.insert(s.id.clone(), Presence::Absent);
        hub.prompt(&s, "첫 질문".into(), &ui).unwrap();
        let spec = |i: usize| agent.specs.lock().unwrap().get(i).map(|x| (x.agent_session_id.clone(), x.resume, x.fork_from.clone()));
        assert_eq!(spec(0), Some((s.id.clone(), false, None)), "새 대화는 기록을 보지 않는다");
        s.exited(Some(0));

        let e = hub.prompt(&s, "다시".into(), &ui).unwrap_err();
        assert_eq!(e.code, code::AGENT_SESSION_MISSING);
        assert!(e.message().contains(&s.id) && e.message().contains("30"), "{}", e.message());
        assert_eq!(last_error(&s).as_deref(), Some(e.message().as_str()), "세션에도 같은 글");
        assert_eq!(agent.specs.lock().unwrap().len(), 1, "띄우지 않는다");

        let at = AgentSessionOpen { pid: 4242, kind: Some("interactive".into()), entrypoint: Some("cli".into()), cwd: Some("/w".into()) };
        {
            let mut h = agent.history.lock().unwrap();
            h.presence.insert(s.id.clone(), Presence::Present);
            h.open = Some([(s.id.clone(), at)].into_iter().collect());
        }
        let e = hub.prompt(&s, "다시".into(), &ui).unwrap_err();
        assert_eq!(e.code, code::AGENT_SESSION_OPEN);
        assert!(["4242", "interactive", "cli", "/w", "fork"].iter().all(|w| e.message().contains(w)), "{}", e.message());
        assert_eq!(agent.specs.lock().unwrap().len(), 1);

        // 다른 대화만 열려 있다 / 모른다: 띄운다
        agent.history.lock().unwrap().open = Some(Default::default());
        hub.prompt(&s, "닫았다".into(), &ui).unwrap();
        assert_eq!(spec(1), Some((s.id.clone(), true, None)));
        s.exited(Some(0));
        *agent.history.lock().unwrap() = Default::default();
        hub.prompt(&s, "모른다".into(), &ui).unwrap();
        assert_eq!(spec(2), Some((s.id.clone(), true, None)), "기록·열림을 모르면 띄운다 (CLI가 알린다)");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// porchr의 claude가 떠 있어도 보낼 때마다 다른 곳에서 열렸나 본다 (Claude Code는 떠 있는 대화를 다른 곳에서
    /// `--resume`해도 막지 않는다). 열려 있으면 질문은 OPEN(보내지 않고 턴을 열지 않는다, 세션에도 같은 글은 한 번), 우편함 글은 남는다,
    /// 떠 있는 프로세스는 그대로. 닫았거나 모르면 보낸다
    #[tokio::test]
    async fn sending_to_a_running_agent_is_gated_by_who_else_has_it_open() {
        let (agent, hub, root) = setup();
        let ui = Author::user(None);
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        hub.prompt(&s, "첫 질문".into(), &ui).unwrap();
        turn_end(&agent.sink(0), &s.id);
        assert!(s.has_process() && !s.state().in_turn());
        let at = AgentSessionOpen { pid: 4343, kind: Some("interactive".into()), entrypoint: Some("cli".into()), cwd: Some("/w".into()) };
        agent.history.lock().unwrap().open = Some([(s.id.clone(), at)].into_iter().collect());
        let prompts = || agent.prompts.lock().unwrap().len();
        let before = prompts();

        let e = hub.prompt(&s, "둘째".into(), &ui).unwrap_err();
        assert_eq!(e.code, code::AGENT_SESSION_OPEN);
        assert!(["4343", "interactive", "cli", "/w", "fork", &s.id].iter().all(|w| e.message().contains(w)), "{}", e.message());
        assert_eq!((prompts(), s.state().in_turn(), s.has_process()), (before, false, true), "보내지 않고 턴도 열지 않는다, 떠 있는 프로세스는 그대로");
        assert_eq!(last_error(&s).as_deref(), Some(e.message().as_str()), "세션에도 같은 글");
        assert_eq!(agent.specs.lock().unwrap().len(), 1, "다시 띄우지 않는다");
        let errors = |s: &crate::session::Session| s.read_after(0).unwrap().into_iter().filter(|e| matches!(e.body, EventBody::Error(_))).count();
        assert_eq!(hub.prompt(&s, "또".into(), &ui).unwrap_err().code, code::AGENT_SESSION_OPEN);
        assert_eq!(errors(&s), 1, "같은 까닭은 세션에 한 번만");

        // 바로 전하지 못한 우편함 글: 띄우기가 막혔을 때처럼 넣지 않고 보낸 쪽에 "전하지 못했다"
        let e = hub.message_send(&s, "우편".into(), None, &ui).unwrap_err();
        assert_eq!(e.code, code::AGENT_SESSION_OPEN);
        assert_eq!((s.info().queued_messages, prompts(), errors(&s)), (0, before, 1), "넣지 않는다, 세션의 글은 되풀이하지 않는다");

        // 닫았다: 보낸다
        let open_at = || Some([(s.id.clone(), AgentSessionOpen { pid: 4343, kind: None, entrypoint: None, cwd: None })].into_iter().collect());
        agent.history.lock().unwrap().open = Some(Default::default());
        hub.prompt(&s, "닫았다".into(), &ui).unwrap();
        assert_eq!(prompts(), before + 1);
        // 턴 도중에 온 글은 쌓인다. 그 사이 다시 열렸으면 턴 끝에 전하지 않고 남는다 (막은 까닭은 보낸 뒤 잊었으니 다시 남긴다)
        assert_eq!(hub.message_send(&s, "우편".into(), None, &ui).unwrap().status, porchr_proto::rpc::MessageStatus::Queued);
        agent.history.lock().unwrap().open = open_at();
        turn_end(&agent.sink(0), &s.id);
        assert_eq!((s.info().queued_messages, prompts(), errors(&s)), (1, before + 1, 2), "글은 우편함에 남는다");
        assert!(last_error(&s).unwrap().contains("pid 4343, -, -"), "모르는 칸은 -");
        // 닫고 다시 질문: 보내고, 그 턴 끝에 남은 글도 전한다
        agent.history.lock().unwrap().open = Some(Default::default());
        hub.prompt(&s, "다시".into(), &ui).unwrap();
        turn_end(&agent.sink(0), &s.id);
        assert_eq!((s.info().queued_messages, prompts()), (0, before + 3), "턴 끝에 우편함 글을 전했다");
        turn_end(&agent.sink(0), &s.id);
        // 모른다: 보낸다
        agent.history.lock().unwrap().open = None;
        hub.prompt(&s, "모른다".into(), &ui).unwrap();
        assert_eq!(agent.specs.lock().unwrap().len(), 1, "내내 처음 띄운 프로세스 하나");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 떠 있는 claude는 바깥에서 더한 턴을 모른다. 보내기 전에 띄울 때 적은 기록 길이 뒤로 바깥 턴이 있나 보고, 없으면
    /// 그 길이로 옮긴다. 있으면 쉬던 프로세스를 물리고(표준 입력을 닫고, 그 끝남은 세션에 닿지 않는다) 이어 가기로 다시 띄운 뒤 보낸다.
    /// 백그라운드 작업이 돌면 다시 띄우지 않고 CHANGED. 모르면 그대로 보낸다
    #[tokio::test]
    async fn outside_turns_restart_the_idle_agent_before_sending() {
        let (agent, hub, root) = setup();
        let ui = Author::user(None);
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        agent.history.lock().unwrap().record_len = None;
        hub.prompt(&s, "첫 질문".into(), &ui).unwrap();
        turn_end(&agent.sink(0), &s.id);
        assert_eq!(s.record_mark(), Some(0), "새 대화는 이 프로세스가 처음부터 쓴다 (기록 길이를 몰라도)");
        let spawns = || agent.specs.lock().unwrap().len();
        let last_prompt = || agent.prompts.lock().unwrap().last().cloned();

        agent.history.lock().unwrap().outside = Some((false, 150));
        hub.prompt(&s, "둘째".into(), &ui).unwrap();
        turn_end(&agent.sink(0), &s.id);
        assert_eq!((spawns(), s.record_mark(), agent.history.lock().unwrap().outside_asked.clone()), (1, Some(150), vec![0]), "바깥 턴이 없으면 그 길이로 옮긴다");

        // 바깥에서 턴을 더했다: 물리고 다시 띄운 뒤 보낸다
        {
            let mut h = agent.history.lock().unwrap();
            h.outside = Some((true, 220));
            h.record_len = Some(220);
            h.presence.insert(s.id.clone(), crate::adapter::Presence::Present);
        }
        hub.prompt(&s, "셋째".into(), &ui).unwrap();
        assert_eq!(spawns(), 2, "다시 띄웠다");
        let spec = agent.specs.lock().unwrap()[1].clone();
        assert_eq!((spec.agent_session_id.as_str(), spec.resume), (s.id.as_str(), true), "이어 가기로 (바깥 턴까지 잇는다)");
        assert_eq!(agent.closed.load(std::sync::atomic::Ordering::SeqCst), 1, "쉬던 프로세스의 표준 입력을 닫았다");
        assert_eq!((last_prompt().as_deref(), s.state().in_turn(), s.record_mark()), (Some("셋째"), true, Some(220)), "새 프로세스로 보냈다");
        // 물린 프로세스의 늦은 이벤트·끝남은 새 턴에 닿지 않는다
        let old = agent.sink(0);
        old.event(EventBody::TurnEnded(TurnEnded::new("end_turn", false)));
        old.event(EventBody::SessionState(porchr_proto::SessionStatePatch { permission_mode: Some("plan".into()), ..Default::default() }));
        old.turn_progress(999);
        old.exited(Some(0));
        assert!(s.has_process() && s.state().in_turn(), "물린 프로세스가 끝나도 세션은 그대로 (새 턴이 돈다)");
        assert_eq!(s.turn_chars(), None, "물린 프로세스의 응답 길이는 새 턴에 닿지 않는다 (porchr#8)");
        assert_ne!(s.cli_mode().as_deref(), Some("plan"), "물린 프로세스의 상태는 세션에 오지 않는다");
        assert!(last_error(&s).is_none(), "다시 띄우는 것은 오류가 아니다");
        turn_end(&agent.sink(1), &s.id);

        // 백그라운드 작업이 돈다: 다시 띄우지 않고 CHANGED (세션에도 같은 글), 끝나면 다시 띄운다
        let task = porchr_proto::BackgroundTask { task_id: "t1".into(), task_type: "local_bash".into(), description: None, subagent_type: None, parent_task_id: None, tool_call_id: None, progress: None };
        agent.sink(1).event(EventBody::SessionState(porchr_proto::SessionStatePatch { background_tasks: Some(vec![task]), ..Default::default() }));
        let e = hub.prompt(&s, "넷째".into(), &ui).unwrap_err();
        assert_eq!(e.code, code::AGENT_SESSION_CHANGED);
        assert!(e.message().contains(&s.id) && e.message().contains("porchr close"), "{}", e.message());
        assert_eq!((spawns(), last_error(&s).as_deref()), (2, Some(e.message().as_str())));
        agent.sink(1).event(EventBody::SessionState(porchr_proto::SessionStatePatch { background_tasks: Some(vec![]), ..Default::default() }));
        hub.prompt(&s, "다섯째".into(), &ui).unwrap();
        assert_eq!((spawns(), last_prompt().as_deref()), (3, Some("다섯째")));
        turn_end(&agent.sink(2), &s.id);

        // 모른다: 그대로 보낸다
        agent.history.lock().unwrap().outside = None;
        hub.prompt(&s, "모른다".into(), &ui).unwrap();
        assert_eq!((spawns(), last_prompt().as_deref()), (3, Some("모른다")));
        turn_end(&agent.sink(2), &s.id);

        // 다시 띄우지 못했다 (그 사이 기록이 지워졌다): 프로세스가 없는 세션은 끝난 것으로
        {
            let mut h = agent.history.lock().unwrap();
            h.outside = Some((true, 300));
            h.presence.insert(s.id.clone(), crate::adapter::Presence::Absent);
        }
        assert_eq!(hub.prompt(&s, "지워졌다".into(), &ui).unwrap_err().code, code::AGENT_SESSION_MISSING);
        assert_eq!((s.has_process(), s.state()), (false, porchr_proto::SessionState::Exited));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// fork한 대화는 첫 글 때 앞 대화의 줄을 그 entrypoint째 베껴 만든다: 첫 턴 끝까지는 보지 않고, 첫 턴 끝의 길이부터 본다
    #[tokio::test]
    async fn a_forked_conversation_is_marked_at_its_first_turn_end() {
        let (agent, hub, root) = setup();
        let ui = Author::user(None);
        let a = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        hub.prompt(&a, "앞 대화".into(), &ui).unwrap();
        turn_end(&agent.sink(0), &a.id);
        agent.history.lock().unwrap().presence.insert(a.id.clone(), crate::adapter::Presence::Present);
        let b = hub.resolve(&hub.fork(&a).unwrap().session_id).unwrap();
        {
            let mut h = agent.history.lock().unwrap();
            h.record_len = Some(5000);
            h.outside = Some((true, 5000));
            h.outside_asked.clear();
        }
        hub.prompt(&b, "fork에서".into(), &ui).unwrap();
        assert_eq!((agent.specs.lock().unwrap().len(), b.record_mark()), (2, None), "fork는 첫 턴 끝까지 보지 않는다");
        turn_end(&agent.sink(1), &b.id);
        assert_eq!(b.record_mark(), Some(5000), "첫 턴 끝의 길이 (베낀 앞 대화 줄은 그 앞이다)");
        agent.history.lock().unwrap().outside = Some((false, 5200));
        hub.prompt(&b, "둘째".into(), &ui).unwrap();
        assert_eq!((agent.specs.lock().unwrap().len(), agent.history.lock().unwrap().outside_asked.clone()), (2, vec![5000]), "같은 프로세스로, 첫 턴 끝 뒤부터 본다");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 정한 모드가 없는 세션의 fork는 세션 안에서 바꾼 모드를 넘기지 않는다 (앞 대화의 모드를 CLI가 잇는지 보지 않았고, 만들 때 찍어 둔 모드는
    /// 그 뒤 앞 세션에서 바뀌었을 수 있다). 같은 대화를 이어 띄우는 앞 세션은 넘긴다
    #[tokio::test]
    async fn a_fork_of_an_undecided_session_does_not_pass_the_changed_mode() {
        let (agent, hub, root) = setup();
        let ui = Author::user(None);
        let a = hub.create("claude", root.join("work").to_str().unwrap(), None).unwrap();
        hub.prompt(&a, "앞 대화".into(), &ui).unwrap();
        turn_end(&agent.sink(0), &a.id);
        for m in ["auto", "acceptEdits"] {
            agent.sink(0).event(EventBody::SessionState(porchr_proto::SessionStatePatch { permission_mode: Some(m.into()), ..Default::default() }));
        }
        a.exited(Some(0));
        {
            let mut h = agent.history.lock().unwrap();
            h.presence.insert(a.id.clone(), Presence::Present);
            h.record_mode = Some(crate::adapter::RecordedMode { turn: Some("plan".into()), outside: None });
        }
        let b = hub.resolve(&hub.fork(&a).unwrap().session_id).unwrap();
        assert_eq!(b.agent_permission_mode().as_deref(), Some("acceptEdits"), "만들 때 앞 세션의 알린 모드를 찍어 둔다");
        hub.prompt(&b, "fork에서".into(), &ui).unwrap();
        let mode = |i: usize| agent.specs.lock().unwrap()[i].clone();
        assert!(mode(1).fork_from.is_some() && mode(1).permission_mode.is_none(), "fork는 넘기지 않는다: {:?}", mode(1).permission_mode);
        hub.prompt(&a, "앞 세션 다시".into(), &ui).unwrap();
        assert_eq!((mode(2).resume, mode(2).fork_from.is_none(), mode(2).permission_mode.as_deref()), (true, true, Some("acceptEdits")), "같은 대화를 이어 띄우면 넘긴다");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 두 세션이 같은 대화를 가리키면 나중에 만든 세션이 가지고, 다른 쪽은 띄우지 않는다 (TAKEN, 가진 세션 id)
    #[tokio::test]
    async fn of_two_sessions_on_one_conversation_only_the_later_one_starts() {
        let (agent, hub, root) = setup();
        let ui = Author::user(None);
        let cwd = root.join("work");
        let a = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap();
        let b = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap();
        a.set_pair(&Pair::Continue("C".into()));
        b.set_pair(&Pair::Continue("C".into()));
        let (owner, other) = if (a.created_ts, &a.id) > (b.created_ts, &b.id) { (a, b) } else { (b, a) };
        let e = hub.prompt(&other, "질문".into(), &ui).unwrap_err();
        assert_eq!(e.code, code::AGENT_SESSION_TAKEN);
        assert!(e.message().contains(&owner.id) && e.message().contains('C'), "{}", e.message());
        assert!(agent.specs.lock().unwrap().is_empty());
        hub.prompt(&owner, "질문".into(), &ui).unwrap();
        assert_eq!(agent.specs.lock().unwrap()[0].agent_session_id, "C");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// fork할 차례면 fork로 띄운다 (fork할 대화의 기록이 없으면 MISSING). 첫 턴 끝까지는 띄울 때마다 다시 fork, 첫 턴 끝에
    /// fork한 대화(= 세션 id)가 오면 forkAgentSession을 지우고 가르지 않는다. fork한 대화의 기록이 이미 있으면(첫 턴 도중에 끝났다) 그것을 잇는다
    #[tokio::test]
    async fn a_fork_launches_as_fork_until_its_first_turn_ends() {
        let (agent, hub, root) = setup();
        let ui = Author::user(None);
        let cwd = root.join("work");
        let b = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap();
        b.set_pair(&Pair::Fork { from: "A".into(), to: b.id.clone() });
        let spec = |i: usize| agent.specs.lock().unwrap().get(i).map(|x| (x.agent_session_id.clone(), x.resume, x.fork_from.clone()));

        agent.history.lock().unwrap().presence.insert("A".into(), Presence::Absent);
        let e = hub.prompt(&b, "질문".into(), &ui).unwrap_err();
        assert_eq!(e.code, code::AGENT_SESSION_MISSING);
        assert!(e.message().contains('A') && e.message().contains("fork") && !e.message().contains("이어 가지 않았다") && !e.message().contains("did not resume"), "fork의 글: {}", e.message());

        // 다른 곳에서 열려 있어도 fork는 된다 (읽기만 한다)
        {
            let mut h = agent.history.lock().unwrap();
            h.presence.insert("A".into(), Presence::Present);
            h.open = Some([("A".to_string(), AgentSessionOpen { pid: 1, kind: None, entrypoint: None, cwd: None })].into_iter().collect());
        }
        hub.prompt(&b, "질문".into(), &ui).unwrap();
        assert_eq!(spec(0), Some((b.id.clone(), true, Some("A".into()))));
        // 첫 턴 전에 끝났다: 다음에도 fork
        b.exited(Some(0));
        hub.prompt(&b, "다시".into(), &ui).unwrap();
        assert_eq!(spec(1), Some((b.id.clone(), true, Some("A".into()))));
        let n = hub.list().len();
        turn_end(&agent.sink(1), &b.id);
        assert_eq!(b.pair(), Pair::Continue(b.id.clone()), "fork한 대화가 생겼다");
        assert_eq!((b.info().agent_session_id, hub.list().len()), (Some(b.id.clone()), n), "가르지 않는다");
        b.exited(Some(0));
        hub.prompt(&b, "그 뒤".into(), &ui).unwrap();
        assert_eq!(spec(2), Some((b.id.clone(), true, None)), "그 뒤로는 fork한 대화를 잇는다");

        // 첫 턴 도중 끝나 fork한 대화의 기록이 이미 있다: 다시 fork하지 않고 잇는다
        let c = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap();
        c.set_pair(&Pair::Fork { from: "A".into(), to: c.id.clone() });
        agent.history.lock().unwrap().presence.insert(c.id.clone(), Presence::Present);
        hub.prompt(&c, "질문".into(), &ui).unwrap();
        assert_eq!(spec(3), Some((c.id.clone(), true, None)));
        assert_eq!(c.pair(), Pair::Continue(c.id.clone()));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// fork한 세션의 첫 글이 `/clear`: 그 새 대화로 가르고 앞 세션은 다음에도 fork한다
    #[tokio::test]
    async fn a_clear_as_the_first_prompt_of_a_fork_splits_and_keeps_the_fork() {
        let (agent, hub, root) = setup();
        let ui = Author::user(None);
        let b = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        b.set_pair(&Pair::Fork { from: "A".into(), to: b.id.clone() });
        hub.prompt(&b, "/clear".into(), &ui).unwrap();
        let x = uuid::Uuid::new_v4().to_string();
        turn_end(&agent.sink(0), &x);
        assert!(hub.list().iter().any(|i| i.session_id == x), "새 대화로 가른다");
        assert_eq!(b.pair(), Pair::Fork { from: "A".into(), to: b.id.clone() }, "fork는 다음에도");
        std::fs::remove_dir_all(root).unwrap();
    }

    fn entry(id: &str, cwd: &std::path::Path, title: Option<&str>, custom: bool, modified_ts: u64) -> HistoryEntry {
        HistoryEntry {
            agent_session_id: id.into(),
            cwd: cwd.to_string_lossy().into_owned(),
            title: title.map(String::from),
            custom_title: title.filter(|_| custom).map(String::from),
            first_prompt: Some("바깥 질문".into()),
            git_branch: Some("main".into()),
            created_ts: Some(1),
            modified_ts,
        }
    }

    fn adopt_params(key: &str, fork: bool) -> AdoptParams {
        AdoptParams { agent: "claude".into(), agent_session: key.into(), fork, permission_mode: None, cwd: None, model: None, effort: None }
    }

    fn kinds(s: &crate::session::Session) -> Vec<&'static str> {
        s.read_after(0).unwrap().iter().map(|e| e.body.kind()).collect()
    }

    const E1: &str = "e1e1e1e1-0000-4000-8000-000000000001";
    const E2: &str = "e2e2e2e2-0000-4000-8000-000000000002";
    const E3: &str = "e3e3e3e3-0000-4000-8000-000000000003";

    /// 목록: 그 폴더와 그 아래만(없으면 모두), 고친 때가 늦은 것부터, 가진 porchr 세션("하나에만"), porchr 밖에서 열린 곳. 못 읽으면 비고 까닭
    #[tokio::test]
    async fn the_list_marks_owners_and_open_ones_newest_first() {
        let (agent, hub, root) = setup();
        let work = root.join("work");
        let p = hub.create("claude", work.to_str().unwrap(), Some("manual".into())).unwrap();
        p.set_pair(&Pair::adopted(E1));
        {
            let mut h = agent.history.lock().unwrap();
            h.entries = vec![entry(E1, &work, Some("하나"), true, 100), entry(E2, &work.join("src"), None, false, 300), entry(E3, std::path::Path::new("/elsewhere"), None, false, 200)];
            h.open = Some([(E2.to_string(), AgentSessionOpen { pid: 7, kind: Some("interactive".into()), entrypoint: Some("cli".into()), cwd: None })].into_iter().collect());
        }
        let list = |cwd: Option<&std::path::Path>| hub.agent_session_list(AgentSessionListParams { agent: "claude".into(), cwd: cwd.map(|c| c.to_string_lossy().into_owned()) });
        let r = list(Some(&work)).unwrap();
        assert_eq!(r.sessions.iter().map(|e| e.agent_session_id.as_str()).collect::<Vec<_>>(), [E2, E1], "그 폴더와 그 아래, 늦은 것부터");
        assert_eq!((r.sessions[1].porchr_session_id.as_deref(), r.sessions[1].title.as_deref()), (Some(p.id.as_str()), Some("하나")));
        assert_eq!(r.sessions[0].open.as_ref().map(|o| o.pid), Some(7));
        assert!(r.sessions[0].porchr_session_id.is_none() && r.sessions[1].open.is_none());
        assert_eq!(list(None).unwrap().sessions.len(), 3);
        assert_eq!(list(Some(std::path::Path::new("rel"))).unwrap_err().code, code::BAD_CWD);
        agent.history.lock().unwrap().unreadable = Some("없다".into());
        let r = list(None).unwrap();
        assert!(r.sessions.is_empty() && r.unreadable.as_deref() == Some("없다"));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 새 main(폴더 = 시작 폴더, 이름 = CLI 이름, 출처 agent), 맨 앞 agent_session_adopted, 바로 --resume으로 띄워 앞 대화를
    /// export_conversation으로 받아 prior_conversation (글 그대로), 프로세스는 쉬며 남는다. 이름(대소문자·앞뒤 공백 무시)으로도
    #[tokio::test]
    async fn adopting_makes_a_main_in_the_start_folder_with_the_prior_conversation() {
        let (agent, hub, root) = setup();
        let work = root.join("work");
        agent.set_script(|r| match r {
            ControlRequest::ExportConversation => Ok(ControlReply::Conversation { text: Some("\n❯ 바깥 질문\n".into()), default_filename: Some("x.txt".into()) }),
            _ => Err(ControlError::Unsupported),
        });
        agent.history.lock().unwrap().entries = vec![entry(E1, &work, Some("바깥 세션"), true, 1), entry(E3, &work, Some("Other Name"), false, 2)];
        let r = hub.adopt(adopt_params(E1, false)).await.unwrap();
        assert_eq!((r.status, r.agent_session_id.as_str(), r.open), (AdoptStatus::Adopted, E1, None));
        let s = hub.resolve(r.session_id.as_deref().unwrap()).unwrap();
        assert_eq!((s.cwd.as_path(), s.pair(), s.parent_id()), (work.as_path(), Pair::Continue(E1.into()), None));
        let i = s.info();
        assert_eq!((i.title.as_deref(), i.title_source, i.agent_session_id.as_deref()), (Some("바깥 세션"), Some(porchr_proto::TitleSource::Agent), Some(E1)));
        assert_eq!(s.agent_title().as_deref(), Some("바깥 세션"), "이어 가면 CLI가 알리는 이름(custom-title): 사용자 이름으로 받지 않게");
        assert_eq!(s.state(), porchr_proto::SessionState::Idle, "쉬며 남는다");
        let spec = agent.specs.lock().unwrap()[0].clone();
        assert_eq!((spec.agent_session_id.as_str(), spec.resume, spec.fork_from), (E1, true, None));
        let k = kinds(&s);
        assert_eq!(k[0], "agent_session_adopted", "{k:?}");
        let evs = s.read_after(0).unwrap();
        assert!(matches!(&evs[0].body, EventBody::AgentSessionAdopted(a) if a.agent_session_id == E1 && !a.fork && a.title.as_deref() == Some("바깥 세션")));
        let prior = evs.iter().find_map(|e| if let EventBody::PriorConversation(p) = &e.body { Some(p.clone()) } else { None }).unwrap();
        assert_eq!((prior.agent_session_id.as_str(), prior.text.as_deref(), prior.default_filename.as_deref(), prior.error), (E1, Some("\n❯ 바깥 질문\n"), Some("x.txt"), None));
        assert!(agent.calls().contains(&ControlRequest::ExportConversation));

        // 이미 가졌으면 그 세션 (아무것도 만들지 않는다)
        let n = hub.list().len();
        let t = hub.adopt(adopt_params(E1, false)).await.unwrap();
        assert_eq!((t.status, t.session_id.as_deref()), (AdoptStatus::Taken, Some(s.id.as_str())));
        assert_eq!(hub.list().len(), n);
        let by_name = hub.adopt(adopt_params("  other NAME ", false)).await.unwrap();
        assert_eq!((by_name.status, by_name.agent_session_id.as_str()), (AdoptStatus::Adopted, E3));
        let s3 = hub.resolve(by_name.session_id.as_deref().unwrap()).unwrap();
        assert_eq!(s3.agent_title(), None, "ai-title뿐이면 CLI 쪽 이름은 없다");
        assert_eq!(hub.adopt(adopt_params("없는 이름", false)).await.unwrap_err().code, code::AGENT_SESSION_NOT_FOUND);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 이어받을 때도 모델·effort를 고를 수 있다 (새 세션처럼: 만들 때 세션에 남기고 출처 session, 고르지 않은 칸은 띄울 때 설정 파일 값).
    /// 받을 수 없는 값이면 아무것도 만들지 않는다
    #[tokio::test]
    async fn adopting_takes_a_chosen_model_and_effort() {
        let (agent, hub, root) = setup();
        let work = root.join("work");
        std::fs::write(&hub.paths.config, "[claude]\nsession_title = false\ndefault_effort = \"low\"\n").unwrap();
        hub.reload_spec_defaults();
        agent.history.lock().unwrap().entries = vec![entry(E1, &work, Some("바깥 세션"), true, 1), entry(E3, &work, None, false, 2)];
        let bad = AdoptParams { effort: Some("ultracode".into()), ..adopt_params(E3, false) };
        assert_eq!(hub.adopt(bad).await.unwrap_err().code, code::BAD_SPEC);
        assert!(hub.list().is_empty() && agent.specs.lock().unwrap().is_empty(), "만들지도 띄우지도 않는다");
        let r = hub.adopt(AdoptParams { model: Some("opus".into()), ..adopt_params(E1, false) }).await.unwrap();
        let s = hub.resolve(r.session_id.as_deref().unwrap()).unwrap();
        let spec = agent.specs.lock().unwrap()[0].clone();
        use porchr_proto::ValueOrigin::{Config, Session as Opt};
        assert_eq!((spec.resume, spec.model, spec.effort), (true, Some(("opus".into(), Opt)), Some(("low".into(), Config))), "이어 띄울 때 고른 모델과 설정 파일 effort");
        let m = crate::store::read_meta(s.dir()).unwrap();
        assert_eq!((m.model.as_deref(), m.model_origin, m.effort.as_deref(), m.spec_decided), (Some("opus"), Some(Opt), Some("low"), Some(true)));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// porchr 밖에서 열려 있으면 만들지 않고 열린 곳을 알린다. fork면 이어받는다: fork할 차례로 만들고 바로 fork로 띄운다
    #[tokio::test]
    async fn an_open_session_is_adopted_only_by_fork() {
        let (agent, hub, root) = setup();
        let work = root.join("work");
        let at = AgentSessionOpen { pid: 9, kind: Some("interactive".into()), entrypoint: Some("cli".into()), cwd: Some(work.to_string_lossy().into_owned()) };
        {
            let mut h = agent.history.lock().unwrap();
            h.entries = vec![entry(E2, &work, Some("열린 세션"), false, 1)];
            h.open = Some([(E2.to_string(), at.clone())].into_iter().collect());
        }
        let n = hub.list().len();
        let r = hub.adopt(adopt_params(E2, false)).await.unwrap();
        assert_eq!((r.status, r.session_id, r.open), (AdoptStatus::OpenElsewhere, None, Some(at)));
        assert_eq!(hub.list().len(), n, "만들지 않는다");
        let f = hub.adopt(adopt_params(E2, true)).await.unwrap();
        assert_eq!(f.status, AdoptStatus::Forked);
        let b = hub.resolve(f.session_id.as_deref().unwrap()).unwrap();
        assert_eq!(b.pair(), Pair::Fork { from: E2.into(), to: b.id.clone() });
        assert_eq!(b.info().agent_session_id, None, "fork한 대화를 받기 전에는 없다");
        let spec = agent.specs.lock().unwrap()[0].clone();
        assert_eq!((spec.agent_session_id, spec.resume, spec.fork_from.as_deref()), (b.id.clone(), true, Some(E2)));
        assert!(matches!(&b.read_after(0).unwrap()[0].body, EventBody::AgentSessionAdopted(a) if a.fork && a.agent_session_id == E2));
        // 내보내기를 못 하는 어댑터: 까닭을 남긴다
        let prior = b.read_after(0).unwrap().into_iter().find_map(|e| if let EventBody::PriorConversation(p) = e.body { Some(p) } else { None }).unwrap();
        assert!(prior.text.is_none() && prior.error.is_some(), "{prior:?}");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 여럿에 맞는 이름은 SESSION_AMBIGUOUS (id·폴더 줄), 시작 폴더가 없으면 BAD_CWD, CLI의 거절 글은 그대로 prior_conversation.error
    #[tokio::test]
    async fn adopt_errors_and_a_refused_export() {
        let (agent, hub, root) = setup();
        let work = root.join("work");
        agent.set_script(|r| match r {
            ControlRequest::ExportConversation => Err(ControlError::Refused { message: "export_conversation is not available on this connection".into(), code: None }),
            _ => Err(ControlError::Unsupported),
        });
        agent.history.lock().unwrap().entries =
            vec![entry(E1, &work, Some("같은 이름"), false, 1), entry(E2, &work, Some("같은 이름"), true, 2), entry(E3, &root.join("없는 폴더"), Some("사라진 폴더"), true, 3)];
        let e = hub.adopt(adopt_params("같은 이름", false)).await.unwrap_err();
        assert_eq!(e.code, code::SESSION_AMBIGUOUS);
        assert!(e.message().contains(E1) && e.message().contains(E2) && e.message().contains(work.to_str().unwrap()), "{}", e.message());
        assert_eq!(hub.adopt(adopt_params("사라진 폴더", false)).await.unwrap_err().code, code::BAD_CWD);
        let r = hub.adopt(adopt_params(E1, false)).await.unwrap();
        let s = hub.resolve(r.session_id.as_deref().unwrap()).unwrap();
        let prior = s.read_after(0).unwrap().into_iter().find_map(|e| if let EventBody::PriorConversation(p) = e.body { Some(p) } else { None }).unwrap();
        assert_eq!(prior.error.as_deref(), Some("export_conversation is not available on this connection"));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 같은 폴더의 새 main, 띄우지 않는다, 다음 질문 때 fork. 모드·지금 모드·이름은 앞 세션 것, 서로를 가리키는 session_forked.
    /// 턴 도중이면 BUSY, 대화가 없거나 기록이 없으면 MISSING
    #[tokio::test]
    async fn forking_a_session_makes_a_main_that_forks_at_its_first_prompt() {
        let (agent, hub, root) = setup();
        let ui = Author::user(None);
        let work = root.join("work");
        let a = hub.create("claude", work.to_str().unwrap(), Some("acceptEdits".into())).unwrap();
        let e = hub.fork(&a).unwrap_err();
        assert_eq!(e.code, code::INVALID_PARAMS, "아직 대화가 없다는 기록이 지워졌다(MISSING)와 다르다");
        assert!(e.message().contains(&a.id), "{}", e.message());
        hub.prompt(&a, "질문".into(), &ui).unwrap();
        assert_eq!(hub.fork(&a).unwrap_err().code, code::SESSION_BUSY, "턴 도중");
        turn_end(&agent.sink(0), &a.id);
        a.set_agent_title("앞 이름".into()).unwrap();
        agent.history.lock().unwrap().presence.insert(a.id.clone(), Presence::Absent);
        let e = hub.fork(&a).unwrap_err();
        assert_eq!(e.code, code::AGENT_SESSION_MISSING);
        assert!(e.message().contains("30") && e.message().contains("fork") && !e.message().contains("이어 가지 않았다") && !e.message().contains("did not resume"), "fork의 글: {}", e.message());
        agent.history.lock().unwrap().presence.clear();

        let r = hub.fork(&a).unwrap();
        assert_eq!(r.forked_from, a.id);
        let b = hub.resolve(&r.session_id).unwrap();
        assert_eq!(b.pair(), Pair::Fork { from: a.id.clone(), to: b.id.clone() });
        let i = b.info();
        assert_eq!((i.forked_from.as_deref(), i.cwd.as_str(), i.parent_session_id), (Some(a.id.as_str()), work.to_str().unwrap(), None));
        assert_eq!((i.title.as_deref(), i.title_source, i.permission_mode.as_deref()), (Some("앞 이름"), Some(porchr_proto::TitleSource::Agent), Some("acceptEdits")));
        assert_eq!(agent.specs.lock().unwrap().len(), 1, "fork한 세션은 띄우지 않는다");
        assert!(matches!(&b.read_after(0).unwrap()[0].body, EventBody::SessionForked(f) if f.forked_from.as_deref() == Some(a.id.as_str()) && f.forked_to.is_none()));
        assert!(matches!(&a.read_after(0).unwrap().last().unwrap().body, EventBody::SessionForked(f) if f.forked_to.as_deref() == Some(b.id.as_str())));

        // 첫 질문: fork로 띄우고, 이름은 이 대화의 CLI 제목을 다시 묻는다
        std::fs::write(&hub.paths.config, "").unwrap();
        hub.prompt(&b, "갈래 질문".into(), &ui).unwrap();
        let spec = agent.specs.lock().unwrap()[1].clone();
        assert_eq!((spec.agent_session_id, spec.fork_from), (b.id.clone(), Some(a.id.clone())));
        assert!(agent.calls().iter().any(|c| matches!(c, ControlRequest::GenerateTitle { description } if description == "갈래 질문")), "{:?}", agent.calls());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// porchr#10 출처: 이어받기·fork로 이어받기는 adoptedFrom(맨 앞 agent_session_adopted와 같은 값, 폴더 빼고, 첫 턴 끝에 forkAgentSession을
    /// 지워도 남는다), fork는 새 세션 forkedFrom·앞 세션 forkedTo(연 차례, 목록에 알린다, 지워도 남는다). fork한 세션과 `/clear`로 갈린 새 세션은
    /// adoptedFrom을 잇지 않는다. 코어가 만든 세션은 다 적었다(originsFilled)
    #[tokio::test]
    async fn sessions_keep_where_they_came_from() {
        use crate::session::SessionChange;
        use porchr_proto::AdoptedFrom;
        let (agent, hub, root) = setup();
        let ui = Author::user(None);
        let work = root.join("work");
        agent.history.lock().unwrap().entries = vec![entry(E1, &work, Some("바깥 세션"), true, 1), entry(E2, &work, None, false, 2)];
        let from = |id: &str, fork: bool, title: Option<&str>| Some(AdoptedFrom { agent_session_id: id.into(), fork, title: title.map(String::from) });
        let meta = |s: &crate::session::Session| crate::store::read_meta(s.dir()).unwrap();
        let p = hub.resolve(hub.adopt(adopt_params(E1, false)).await.unwrap().session_id.as_deref().unwrap()).unwrap();
        let f = hub.resolve(hub.adopt(adopt_params(E2, true)).await.unwrap().session_id.as_deref().unwrap()).unwrap();
        assert_eq!((p.info().adopted_from, f.info().adopted_from), (from(E1, false, Some("바깥 세션")), from(E2, true, None)));
        let EventBody::AgentSessionAdopted(ev) = &p.read_after(0).unwrap()[0].body else { panic!("맨 앞은 agent_session_adopted") };
        assert_eq!(from(&ev.agent_session_id, ev.fork, ev.title.as_deref()), p.info().adopted_from, "이벤트와 같은 값");
        assert!(meta(&p).origins_filled && meta(&p).adopted_from == p.info().adopted_from);
        hub.prompt(&f, "fork에서".into(), &ui).unwrap();
        turn_end(&agent.sink(1), &f.id);
        assert_eq!(f.pair(), Pair::Continue(f.id.clone()), "첫 턴 끝: forkAgentSession을 지웠다");
        assert_eq!((f.info().adopted_from, meta(&f).adopted_from), (from(E2, true, None), from(E2, true, None)), "그래도 출처는 남는다");

        // porchr 세션 fork: 앞 세션의 forkedTo에 연 차례로, 바뀐 앞 세션을 목록에 알린다
        let mut changes = hub.changes_tx.subscribe();
        let b1 = hub.resolve(&hub.fork(&p).unwrap().session_id).unwrap();
        let b2 = hub.resolve(&hub.fork(&p).unwrap().session_id).unwrap();
        assert_eq!(p.info().forked_to, vec![b1.id.clone(), b2.id.clone()]);
        let mut told = vec![];
        while let Ok(c) = changes.try_recv() {
            if let SessionChange::Updated(i) = c {
                told.push((i.session_id.clone(), i.forked_to.clone()));
            }
        }
        assert!(told.contains(&(p.id.clone(), vec![b1.id.clone()])) && told.contains(&(p.id.clone(), vec![b1.id.clone(), b2.id.clone()])), "{told:?}");
        let bi = b1.info();
        assert_eq!((bi.forked_from.as_deref(), bi.adopted_from, bi.forked_to.len()), (Some(p.id.as_str()), None, 0), "fork한 세션은 앞 세션의 adoptedFrom을 잇지 않는다");
        assert!(meta(&b1).origins_filled);
        hub.delete_and_wait(&b1, porchr_proto::rpc::DeleteChildren::With).await.unwrap();
        assert_eq!((p.info().forked_to.len(), meta(&p).forked_to), (2, vec![b1.id.clone(), b2.id.clone()]), "지운 세션도 forkedTo에 남는다");

        // `/clear`로 갈린 새 세션은 새 대화: adoptedFrom을 잇지 않는다
        hub.prompt(&p, "/clear".into(), &ui).unwrap();
        let x = uuid::Uuid::new_v4().to_string();
        turn_end(&agent.sink(0), &x);
        let c = hub.resolve(&x).unwrap();
        assert_eq!((c.info().cleared_from.as_deref(), c.info().adopted_from), (Some(p.id.as_str()), None));
        assert!(meta(&c).origins_filled && meta(&c).adopted_from.is_none());
        assert_eq!(p.info().adopted_from, from(E1, false, Some("바깥 세션")), "앞 세션은 그대로");
        let n = hub.create("claude", work.to_str().unwrap(), None).unwrap();
        assert!(meta(&n).origins_filled && n.info().adopted_from.is_none() && n.info().forked_to.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// porchr#10: fork와 그 앞 세션 지우기가 겹쳐도 앞 세션의 forkedTo가 빠진 채 굳지 않는다 (이벤트엔 있고 session.json엔 없으면 originsFilled라
    /// 다시 채우지도 않는다). 도는 fork(질문 잠금 안)가 끝나야 지우기가 휴지통으로 옮기고, 지우기가 이미 목록에서 뺀 세션은 fork하지 않는다
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    // 가짜 기록의 잠금을 일부러 쥔 채 기다려 fork(다른 스레드)를 질문 잠금 안에 세운다
    #[allow(clippy::await_holding_lock)]
    async fn a_fork_and_deleting_the_session_it_forks_do_not_cross() {
        let (agent, hub, root) = setup();
        let ui = Author::user(None);
        let work = root.join("work");
        let a = hub.create("claude", work.to_str().unwrap(), Some("manual".into())).unwrap();
        hub.prompt(&a, "질문".into(), &ui).unwrap();
        turn_end(&agent.sink(0), &a.id);
        agent.sink(0).exited(Some(0));
        // fork가 질문 잠금 안에서 그 대화의 기록을 보는 동안(가짜 기록을 쥐어 멈춘다) 앞 세션을 지운다
        let history = agent.history.lock().unwrap();
        let (h, s) = (hub.clone(), a.clone());
        let fork = std::thread::spawn(move || h.fork(&s));
        while a.prompt_lock.try_lock().is_ok() {
            std::thread::yield_now();
        }
        let (h, s) = (hub.clone(), a.clone());
        let delete = tokio::spawn(async move { h.delete_and_wait(&s, porchr_proto::rpc::DeleteChildren::With).await });
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        drop(history);
        let b = fork.join().unwrap().expect("이미 돌던 fork는 끝난다").session_id;
        let trash = delete.await.unwrap().unwrap().trash;
        let events = std::fs::read_to_string(trash.join("events.jsonl")).unwrap();
        assert!(events.contains(&format!(r#""forkedTo":"{b}""#)), "앞 세션 끝의 session_forked");
        assert_eq!(crate::store::read_meta(&trash).unwrap().forked_to, vec![b.clone()], "이벤트에 있는 fork는 session.json에도");

        // 지우기가 이미 목록에서 뺀 세션: fork하지 않는다 (아무것도 만들지 않는다)
        let c = hub.create("claude", work.to_str().unwrap(), Some("manual".into())).unwrap();
        hub.prompt(&c, "질문".into(), &ui).unwrap();
        turn_end(&agent.sink(1), &c.id);
        hub.sessions.lock().unwrap().remove(&c.id);
        // 지운 세션처럼: 목록에서 빠진 세션은 휴지통으로 옮겨 지운 세션이다 (그 claude의 늦은 작업이 정리 뒤에 세션 폴더를 다시 만들지 않게)
        c.mark_removed();
        let n = hub.list().len();
        assert_eq!(hub.fork(&c).unwrap_err().code, code::SESSION_NOT_FOUND);
        assert_eq!((hub.list().len(), c.info().forked_to.len()), (n, 0));
        // 지우는 중인 세션 (porchr#25: 다 지울 때까지 목록에 남는다): SESSION_DELETING, 아무것도 만들지 않는다. 지우는 중인지는 대화를 보기
        // 전에 보므로 질문 없이 표시만 한다 (질문하면 claude를 띄워 늦은 작업이 정리 뒤에 세션 폴더를 다시 만들 수 있다)
        let d = hub.create("claude", work.to_str().unwrap(), Some("manual".into())).unwrap();
        d.set_deleting(true);
        let n = hub.list().len();
        assert_eq!(hub.fork(&d).unwrap_err().code, code::SESSION_DELETING);
        assert_eq!((hub.list().len(), d.info().forked_to.len()), (n, 0));
        // 여러 스레드 런타임: 뒤 작업이 그사이 세션 폴더에 쓸 수 있다
        let mut removed = std::fs::remove_dir_all(&root);
        for _ in 0..50 {
            if removed.is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            removed = std::fs::remove_dir_all(&root);
        }
        removed.unwrap();
    }

    /// porchr#25: 지우는 중인 세션(목록에 deleting으로 남고 claude가 아직 그 대화에 쓴다)의 대화도 가진 것으로 센다: 이어받기는
    /// 만들지 않고 SESSION_DELETING(화면이 갈 세션이 없다), 목록에는 그 세션, 같은 대화를 가리키는 다른 세션은 띄우지 않는다
    #[tokio::test]
    async fn a_conversation_still_written_by_a_session_being_deleted_is_taken() {
        let (agent, hub, root) = setup();
        let ui = Author::user(None);
        let work = root.join("work");
        {
            let mut h = agent.history.lock().unwrap();
            h.entries = vec![entry(E1, &work, Some("바깥"), true, 1)];
            h.open = Some(Default::default());
        }
        let r = hub.adopt(adopt_params(E1, false)).await.unwrap();
        let p = hub.resolve(r.session_id.as_deref().unwrap()).unwrap();
        hub.prompt(&p, "긴 턴".into(), &ui).unwrap();
        let (h2, p2) = (hub.clone(), p.clone());
        let del = tokio::spawn(async move { h2.delete_and_wait(&p2, porchr_proto::rpc::DeleteChildren::Orphan).await.map(|_| ()) });
        for _ in 0..100 {
            if hub.list().iter().any(|i| i.session_id == p.id && i.deleting) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(p.has_process() && p.state().in_turn(), "지우기는 턴 끝을 기다린다: 앞 claude가 아직 E1에 쓴다");
        let n = agent.specs.lock().unwrap().len();
        let e = hub.adopt(adopt_params(E1, false)).await.unwrap_err();
        assert_eq!(e.code, code::SESSION_DELETING);
        assert!(e.message().contains(&p.id), "{}", e.message());
        let l = hub.agent_session_list(AgentSessionListParams { agent: "claude".into(), cwd: None }).unwrap();
        assert_eq!(l.sessions[0].porchr_session_id.as_deref(), Some(p.id.as_str()), "목록에도 비지 않게");
        // 휴지통에서 되살린 세션처럼 같은 대화를 가리키는 세션 (나중에 만들었다)
        let other = hub.create("claude", work.to_str().unwrap(), Some("manual".into())).unwrap();
        other.set_pair(&Pair::adopted(E1));
        let e = hub.prompt(&other, "같은 대화".into(), &ui).unwrap_err();
        assert_eq!(e.code, code::AGENT_SESSION_TAKEN, "나중에 만든 세션이라도 다른 프로세스가 쓰는 동안은 띄우지 않는다");
        assert_eq!(agent.specs.lock().unwrap().len(), n, "띄우지 않았다");
        turn_end(&agent.sink(0), E1);
        // 프로세스가 끝났다 (그 프로세스의 중계로: 실행 id도 잊는다)
        agent.sink(0).exited(Some(0));
        del.await.unwrap().unwrap();
        hub.prompt(&other, "지운 뒤".into(), &ui).unwrap();
        assert_eq!(agent.specs.lock().unwrap().len(), n + 1, "지우기가 끝나면(휴지통) 된다");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// adopt_lock: 같은 대화를 동시에 두 번 이어받으면 하나만 만든다
    #[tokio::test]
    async fn adopting_the_same_conversation_twice_at_once_makes_one() {
        let (agent, hub, root) = setup();
        agent.history.lock().unwrap().entries = vec![entry(E1, &root.join("work"), None, false, 1)];
        let (h1, h2) = (hub.clone(), hub.clone());
        let (a, b) = tokio::join!(tokio::spawn(async move { h1.adopt(adopt_params(E1, false)).await }), tokio::spawn(async move { h2.adopt(adopt_params(E1, false)).await }));
        let mut st = vec![a.unwrap().unwrap().status, b.unwrap().unwrap().status];
        st.sort_by_key(|s| format!("{s:?}"));
        assert_eq!(st, [AdoptStatus::Adopted, AdoptStatus::Taken]);
        assert_eq!(hub.list().len(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 첫 턴 도중에 끊긴 fork 세션 B(B 기록은 있다)를 fork하면 B를 fork한다 (A를 fork하면 B의 첫 턴을 잃는다). B는 B를 잇는다
    #[tokio::test]
    async fn forking_an_interrupted_fork_forks_what_it_already_wrote() {
        let (agent, hub, root) = setup();
        let b = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        b.set_pair(&Pair::Fork { from: "A".into(), to: b.id.clone() });
        agent.history.lock().unwrap().presence.insert(b.id.clone(), Presence::Present);
        let c = hub.fork(&b).unwrap();
        assert_eq!(hub.resolve(&c.session_id).unwrap().pair(), Pair::Fork { from: b.id.clone(), to: c.session_id.clone() });
        assert_eq!(b.pair(), Pair::Continue(b.id.clone()), "B는 이제 B를 잇는다");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 우편함으로 띄울 때 막히면 (TAKEN·OPEN·MISSING): 보낸 글(`session.message.send`)은 빼고 보낸 쪽에 그 오류, 쌓인 글을 뒤에서 전할 때
    /// (턴 끝·코어 시작)는 글이 우편함에 남는다. 같은 까닭은 세션에 한 번만 남긴다
    #[tokio::test]
    async fn a_blocked_launch_keeps_queued_letters_and_says_why_once() {
        let (agent, hub, root) = setup();
        let ui = Author::user(None);
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        s.set_pair(&Pair::adopted(E1));
        agent.history.lock().unwrap().presence.insert(E1.into(), Presence::Absent);
        let errors = |s: &crate::session::Session| s.read_after(0).unwrap().into_iter().filter(|e| matches!(e.body, EventBody::Error(_))).count();
        let e = hub.message_send(&s, "보낸 글".into(), None, &ui).unwrap_err();
        assert_eq!(e.code, code::AGENT_SESSION_MISSING, "보낸 쪽에 그 까닭");
        assert_eq!(s.info().queued_messages, 0, "보낸 글은 빼고 답한다 (우편함에 남기면 아무도 다시 전하지 않는다)");
        s.with_inbox(|ib| ib.push(crate::inbox::Letter::new(None, None, porchr_proto::SessionMessageKind::Message, "쌓인 글".into()))).unwrap();
        hub.deliver_logged(&s);
        hub.deliver_logged(&s);
        assert_eq!(s.info().queued_messages, 1, "뒤에서 전할 때는 남는다");
        assert_eq!(errors(&s), 1, "같은 까닭은 한 번만: {:?}", s.read_after(0).unwrap().iter().map(|e| e.body.kind()).collect::<Vec<_>>());
        assert!(agent.specs.lock().unwrap().is_empty());
        // 다른 까닭이면 다시 남긴다, 띄우면 처음부터
        agent.history.lock().unwrap().presence.insert(E1.into(), Presence::Present);
        agent.history.lock().unwrap().open = Some([(E1.to_string(), AgentSessionOpen { pid: 3, kind: None, entrypoint: None, cwd: None })].into_iter().collect());
        hub.deliver_logged(&s);
        assert_eq!(errors(&s), 2);
        agent.history.lock().unwrap().open = None;
        hub.deliver_logged(&s);
        assert_eq!((s.info().queued_messages, agent.specs.lock().unwrap().len()), (0, 1), "열림이 풀리면 전한다");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 기록을 읽지 못하면 id(그 CLI의 id 모양)와 폴더(`cwd`)로 이어받는다: 그 폴더의 세션, `--resume <id>` (없으면 CLI가 알린다).
    /// 폴더가 없으면 오류에 "폴더를 주면". 이름은 기록을 읽을 때만. 기록에서 찾으면 준 폴더는 쓰지 않는다
    #[tokio::test]
    async fn an_id_with_a_folder_is_adopted_when_the_records_cannot_be_read() {
        let (agent, hub, root) = setup();
        let work = root.join("work");
        let with_cwd = |key: &str, cwd: &std::path::Path| AdoptParams { cwd: Some(cwd.to_string_lossy().into_owned()), ..adopt_params(key, false) };
        agent.history.lock().unwrap().unreadable = Some("projects를 읽지 못했다".into());
        let e = hub.adopt(adopt_params(E1, false)).await.unwrap_err();
        assert_eq!(e.code, code::AGENT_SESSION_NOT_FOUND);
        assert!(e.message().contains("projects를 읽지 못했다") && e.message().contains("cwd"), "폴더를 주면 id로 잇는다: {}", e.message());
        assert_eq!(hub.adopt(with_cwd("바깥 세션", &work)).await.unwrap_err().code, code::AGENT_SESSION_NOT_FOUND, "이름은 기록을 읽을 때만");
        assert_eq!(hub.adopt(with_cwd(E1, std::path::Path::new("rel"))).await.unwrap_err().code, code::BAD_CWD);
        let r = hub.adopt(with_cwd(E1, &work)).await.unwrap();
        assert_eq!(r.status, AdoptStatus::Adopted);
        let s = hub.resolve(r.session_id.as_deref().unwrap()).unwrap();
        assert_eq!((s.cwd.as_path(), s.pair(), s.info().title), (work.as_path(), Pair::Continue(E1.into()), None));
        let spec = agent.specs.lock().unwrap()[0].clone();
        assert_eq!((spec.agent_session_id.as_str(), spec.resume), (E1, true));
        assert!(matches!(&s.read_after(0).unwrap()[0].body, EventBody::AgentSessionAdopted(a) if a.cwd == work.to_string_lossy() && a.title.is_none()));
        // 기록에서 찾으면 준 폴더는 쓰지 않는다
        {
            let mut h = agent.history.lock().unwrap();
            h.unreadable = None;
            h.entries = vec![entry(E2, &work.join("src"), None, false, 1)];
        }
        let r = hub.adopt(with_cwd(E2, &work)).await.unwrap();
        assert_eq!(hub.resolve(r.session_id.as_deref().unwrap()).unwrap().cwd, work.join("src"));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// fork한 세션은 앞 세션의 지금 모드로 뜬다 (세션 안에서 바꾼 모드, 출처 agent) — 이어 가기와 같다. agent spec(모델·effort)도 앞 세션의 것을 만들 때 물려받는다
    #[tokio::test]
    async fn a_fork_starts_in_the_current_mode_of_the_session_it_came_from() {
        let (agent, hub, root) = setup();
        agent.set_script(|r| match r {
            ControlRequest::SetPermissionMode { mode } => Ok(ControlReply::PermissionMode(if mode == "manual" { "default".into() } else { mode.clone() })),
            _ => Err(ControlError::Unsupported),
        });
        let ui = Author::user(None);
        let a = hub.create_with_spec("claude", root.join("work").to_str().unwrap(), Some("bypassPermissions".into()), Some("opus".into()), None, None).unwrap();
        hub.prompt(&a, "질문".into(), &ui).unwrap();
        turn_end(&agent.sink(0), &a.id);
        hub.permission_mode_set(&a, Some("default".into()), &ui).await.unwrap();
        let b = hub.resolve(&hub.fork(&a).unwrap().session_id).unwrap();
        hub.prompt(&b, "갈래".into(), &ui).unwrap();
        let spec = agent.specs.lock().unwrap().last().cloned().unwrap();
        use porchr_proto::ValueOrigin::{Agent, Session as Opt};
        assert_eq!(spec.fork_from.as_deref(), Some(a.id.as_str()));
        assert_eq!((spec.permission_mode.as_deref(), spec.permission_origin), (Some("manual"), Some(Agent)), "앞 세션의 지금 모드 (default는 띄울 이름 manual)");
        assert_eq!(spec.model, Some(("opus".into(), Opt)), "agent spec도 앞 세션의 것 (값과 출처)");
        assert_eq!(crate::store::read_meta(b.dir()).unwrap().spec_decided, Some(true));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// porchr#28: 세션의 토큰 합은 porchr에서 돈 그 세션의 턴만. fork한 세션·이어받은 세션은 앞 대화의 몫 없이 첫 턴부터 (그 첫 턴 끝의
    /// 몫은 에이전트가 그 턴의 것만 알린다: Claude Code는 이어 가거나 fork해 띄운 프로세스의 첫 턴 끝에도 앞 result 뒤의 몫만 싣는다),
    /// fork해 온 세션의 합은 그대로
    #[tokio::test]
    async fn a_fork_and_an_adopted_session_count_only_their_own_turns() {
        use porchr_proto::{ModelTokens, TurnTokens};
        let (agent, hub, root) = setup();
        let ui = Author::user(None);
        let work = root.join("work");
        let tokens = |n: u64| TurnTokens {
            models: vec![ModelTokens { model: "opus".into(), input_tokens: n, output_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0, cost_usd: Some(n as f64) }],
            main_loop_only: false,
        };
        let end = |sink: &std::sync::Arc<dyn AgentSink>, conversation: &str, n: u64| {
            sink.conversation(conversation, None);
            sink.event(EventBody::TurnEnded(TurnEnded { tokens: Some(tokens(n)), ..TurnEnded::new("end_turn", false) }));
        };
        let sum = |s: &crate::session::Session| s.info().tokens.map(|t| (t.turns, t.models[0].input_tokens));
        let a = hub.create("claude", work.to_str().unwrap(), Some("manual".into())).unwrap();
        hub.prompt(&a, "앞 대화".into(), &ui).unwrap();
        end(&agent.sink(0), &a.id, 100);
        agent.history.lock().unwrap().presence.insert(a.id.clone(), Presence::Present);
        let b = hub.resolve(&hub.fork(&a).unwrap().session_id).unwrap();
        assert_eq!(sum(&b), None, "fork한 세션은 앞 대화의 몫 없이");
        hub.prompt(&b, "fork에서".into(), &ui).unwrap();
        end(&agent.sink(1), &b.id, 7);
        assert_eq!((sum(&a), sum(&b)), (Some((1, 100)), Some((1, 7))));

        agent.history.lock().unwrap().entries = vec![entry(E1, &work, Some("바깥"), false, 1)];
        let c = hub.resolve(hub.adopt(adopt_params(E1, false)).await.unwrap().session_id.as_deref().unwrap()).unwrap();
        assert_eq!(sum(&c), None, "이어받은 세션도");
        hub.prompt(&c, "이어서".into(), &ui).unwrap();
        let sink = agent.sinks.lock().unwrap().last().unwrap().clone();
        end(&sink, E1, 3);
        assert_eq!(sum(&c), Some((1, 3)));
        std::fs::remove_dir_all(root).unwrap();
    }
}
