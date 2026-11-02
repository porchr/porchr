//! 코어 전체 상태: 에이전트 어댑터, 세션 목록, 이벤트 버스.

use crate::adapter::{AgentAdapter, Answer, SpawnSpec};
use crate::config;
use crate::index::Index;
use crate::session::{Channels, Session};
use crate::store::{self, SessionMeta, SESSION_FORMAT};
use crate::log::now_ms;
use porchr_client::paths::Paths;
use porchr_proto::rpc::{code, PermissionRespondParams, RpcError};
use porchr_proto::{Decision, Event, PermissionOption, PermissionOptionKind, PermissionResolved, SessionInfo, SessionState};
use porchr_proto::EventBody;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, Notify};

pub struct Hub {
    pub paths: Paths,
    pub events_tx: broadcast::Sender<Event>,
    pub changes_tx: broadcast::Sender<SessionInfo>,
    pub shutdown: Notify,
    adapters: BTreeMap<&'static str, Arc<dyn AgentAdapter>>,
    index: Arc<dyn Index>,
    sessions: Mutex<BTreeMap<String, Arc<Session>>>,
}

pub fn rpc_err(code: i64, message: impl Into<String>) -> RpcError {
    RpcError { code, message: message.into() }
}

impl Hub {
    /// 저장된 세션을 읽어 목록을 복원한다. P0 형식 세션은 건너뛴다
    pub fn load(paths: Paths, adapters: Vec<Arc<dyn AgentAdapter>>, index: Arc<dyn Index>) -> anyhow::Result<Arc<Self>> {
        let (events_tx, _) = broadcast::channel(1024);
        let (changes_tx, _) = broadcast::channel(64);
        let ch = Channels { events: events_tx.clone(), changes: changes_tx.clone() };
        let mut sessions = BTreeMap::new();
        let mut skipped_old = 0;
        if let Ok(rd) = std::fs::read_dir(paths.sessions_dir()) {
            for ent in rd.flatten() {
                let dir = ent.path();
                if !dir.is_dir() {
                    continue;
                }
                let meta = match store::read_meta(&dir) {
                    Ok(m) => m,
                    Err(_) if store::is_p0_meta(&dir) => {
                        skipped_old += 1;
                        continue;
                    }
                    Err(e) => {
                        plog!("세션 메타를 읽지 못했다 {}: {e:#}", dir.display());
                        continue;
                    }
                };
                if meta.format != SESSION_FORMAT {
                    skipped_old += 1;
                    continue;
                }
                match Session::open(meta, dir.clone(), &ch, index.clone()) {
                    Ok(s) => {
                        sessions.insert(s.id.clone(), s);
                    }
                    Err(e) => plog!("세션을 복원하지 못했다 {}: {e:#}", dir.display()),
                }
            }
        }
        if skipped_old > 0 {
            plog!("옛 형식(P0) 세션 {skipped_old}개는 건너뛴다 (폴더는 그대로 둔다)");
        }
        Ok(Arc::new(Self {
            paths,
            events_tx,
            changes_tx,
            shutdown: Notify::new(),
            adapters: adapters.into_iter().map(|a| (a.name(), a)).collect(),
            index,
            sessions: Mutex::new(sessions),
        }))
    }

    pub fn agents(&self) -> Vec<String> {
        self.adapters.keys().map(|s| s.to_string()).collect()
    }

    pub fn session_count(&self) -> usize {
        self.sessions.lock().unwrap().len()
    }

    fn adapter(&self, name: &str) -> Result<&Arc<dyn AgentAdapter>, RpcError> {
        self.adapters.get(name).ok_or_else(|| {
            rpc_err(code::UNSUPPORTED_AGENT, format!("모르는 에이전트: {name} (쓸 수 있는 것: {})", self.agents().join(", ")))
        })
    }

    /// 권한 모드: 세션 옵션 → porchr 설정의 기본값 → 없음(CLI 자기 설정) 순서로 정한다 (ADR-0009)
    fn resolve_permission_mode(&self, adapter: &dyn AgentAdapter, requested: Option<String>) -> Result<Option<String>, RpcError> {
        let mode = match requested {
            Some(m) => Some(m),
            None => config::load(&self.paths.config)
                .map_err(|e| rpc_err(code::INTERNAL, format!("{e:#}")))?
                .claude
                .default_permission_mode,
        };
        if let Some(m) = &mode {
            let modes = adapter.permission_modes();
            if !modes.contains(&m.as_str()) {
                return Err(rpc_err(code::BAD_PERMISSION_MODE, format!("모르는 권한 모드: {m} (쓸 수 있는 값: {})", modes.join(", "))));
            }
        }
        Ok(mode)
    }

    pub fn create(&self, agent: &str, cwd: &str, permission_mode: Option<String>) -> Result<Arc<Session>, RpcError> {
        let adapter = self.adapter(agent)?.clone();
        let cwd = PathBuf::from(cwd);
        if !cwd.is_absolute() || !cwd.is_dir() {
            return Err(rpc_err(code::BAD_CWD, format!("절대 경로의 폴더여야 한다: {}", cwd.display())));
        }
        let permission_mode = self.resolve_permission_mode(adapter.as_ref(), permission_mode)?;
        let id = uuid::Uuid::new_v4().to_string();
        let dir = self.paths.sessions_dir().join(&id);
        let meta = SessionMeta {
            format: SESSION_FORMAT,
            session_id: id.clone(),
            agent: adapter.name().into(),
            cwd,
            created_ts: now_ms(),
            started: false,
            permission_mode,
            turns: 0,
            turn_start_seq: 0,
        };
        let ch = Channels { events: self.events_tx.clone(), changes: self.changes_tx.clone() };
        let s = store::write_meta(&dir, &meta)
            .and_then(|_| Session::open(meta, dir, &ch, self.index.clone()))
            .map_err(|e| rpc_err(code::INTERNAL, format!("세션을 만들지 못했다: {e:#}")))?;
        self.sessions.lock().unwrap().insert(id, s.clone());
        let _ = self.changes_tx.send(s.info());
        plog!("세션 {} 생성 ({}, {}, 권한 모드 {})", s.id, s.agent, s.cwd.display(), s.permission_mode.as_deref().unwrap_or("CLI 설정"));
        Ok(s)
    }

    pub fn list(&self) -> Vec<SessionInfo> {
        let mut v: Vec<SessionInfo> = self.sessions.lock().unwrap().values().map(|s| s.info()).collect();
        v.sort_by_key(|i| i.created_ts);
        v
    }

    /// 전체 id, 또는 겹치지 않는 앞부분(4글자 이상)으로 찾는다
    pub fn resolve(&self, key: &str) -> Result<Arc<Session>, RpcError> {
        let sessions = self.sessions.lock().unwrap();
        if let Some(s) = sessions.get(key) {
            return Ok(s.clone());
        }
        if key.len() < 4 {
            return Err(rpc_err(code::SESSION_NOT_FOUND, format!("세션이 없다: {key} (앞 4글자 이상을 쓴다)")));
        }
        let found: Vec<&Arc<Session>> = sessions.iter().filter(|(id, _)| id.starts_with(key)).map(|(_, s)| s).collect();
        match found.as_slice() {
            [one] => Ok((*one).clone()),
            [] => Err(rpc_err(code::SESSION_NOT_FOUND, format!("세션이 없다: {key}"))),
            _ => Err(rpc_err(code::SESSION_AMBIGUOUS, format!("{key} 로 시작하는 세션이 여러 개다"))),
        }
    }

    /// 질문을 보낸다. 프로세스가 없으면 띄운다 (한 번 띄운 적이 있으면 이어가기로).
    pub fn prompt(&self, s: &Arc<Session>, text: String) -> Result<u64, RpcError> {
        if s.state().in_turn() {
            return Err(rpc_err(code::SESSION_BUSY, "턴이 도는 중이다. 끝난 뒤에 보낸다"));
        }
        if !s.has_process() {
            let adapter = self.adapter(&s.agent)?;
            let spec = SpawnSpec { session_id: s.id.clone(), cwd: s.cwd.clone(), resume: s.started(), permission_mode: s.permission_mode.clone() };
            let p = adapter.spawn(spec, s.clone()).map_err(|e| {
                let msg = format!("에이전트를 띄우지 못했다: {e:#}");
                s.emit(EventBody::error(msg.clone()));
                rpc_err(code::INTERNAL, msg)
            })?;
            if let Err(e) = s.set_process(p) {
                plog!("세션 {}: 메타를 저장하지 못했다: {e:#}", s.id);
            }
        }
        let turn = s.begin_turn(&text);
        let sent = s.with_process(|p| p.prompt(&text));
        match sent {
            Some(Ok(())) => Ok(turn),
            Some(Err(e)) => {
                s.set_state(SessionState::Idle);
                Err(rpc_err(code::INTERNAL, format!("{e:#}")))
            }
            None => {
                s.set_state(SessionState::Exited);
                Err(rpc_err(code::NO_PROCESS, "에이전트 프로세스가 바로 끝났다"))
            }
        }
    }

    /// 권한 요청에 답한다. 여러 클라이언트가 붙어 있으면 먼저 답한 쪽이 이긴다
    pub fn respond_permission(&self, s: &Arc<Session>, p: PermissionRespondParams) -> Result<String, RpcError> {
        if !s.has_process() {
            return Err(rpc_err(code::NO_PROCESS, "에이전트 프로세스가 없다"));
        }
        let pending = s.take_pending(p.request_id.as_deref()).map_err(|ids| match (&p.request_id, ids.len()) {
            (Some(rid), _) => rpc_err(code::PERMISSION_NOT_FOUND, format!("기다리는 권한 요청이 아니다: {rid} (이미 답했거나 닫혔다)")),
            (None, 0) => rpc_err(code::PERMISSION_NOT_FOUND, "기다리는 권한 요청이 없다"),
            (None, _) => rpc_err(code::PERMISSION_NOT_FOUND, format!("기다리는 요청이 여러 개다. requestId를 고른다: {}", ids.join(", "))),
        })?;
        let option = match choose_option(&pending.public.options, p.option_id.as_deref(), p.decision) {
            Ok(o) => o,
            Err(e) => {
                s.put_back_pending(pending);
                return Err(e);
            }
        };
        let answer = Answer { option: option.clone(), message: p.message.clone() };
        match s.with_process(|proc| proc.respond_permission(&pending, &answer)) {
            Some(Ok(())) => {}
            Some(Err(e)) => {
                s.put_back_pending(pending);
                return Err(rpc_err(code::INTERNAL, format!("{e:#}")));
            }
            None => return Err(rpc_err(code::NO_PROCESS, "에이전트 프로세스가 없다")),
        }
        let request_id = pending.public.request_id.clone();
        s.emit(EventBody::PermissionResolved(PermissionResolved {
            request_id: request_id.clone(),
            decision: if option.kind.is_allow() { Decision::Allow } else { Decision::Deny },
            option_id: Some(option.option_id),
            by: p.by.unwrap_or_else(|| "client".into()),
            message: p.message,
        }));
        s.resume_if_no_pending();
        Ok(request_id)
    }

    /// 지금 턴을 멈춘다. 기다리던 권한 요청은 에이전트가 거두거나 턴이 끝날 때 닫힌다
    pub fn cancel(&self, s: &Arc<Session>) -> Result<(), RpcError> {
        if !s.state().in_turn() {
            return Err(rpc_err(code::NOT_IN_TURN, format!("멈출 턴이 없다 (상태: {})", s.state().name())));
        }
        match s.with_process(|p| p.interrupt()) {
            Some(r) => r.map_err(|e| rpc_err(code::INTERNAL, format!("{e:#}"))),
            None => Err(rpc_err(code::NO_PROCESS, "에이전트 프로세스가 없다")),
        }
    }

    /// 에이전트 프로세스를 끝낸다. 표준 입력을 닫고 기다렸다가, 안 끝나면 강제로 끝낸다
    pub async fn close(&self, s: &Arc<Session>) {
        if s.with_process(|p| p.close_input()).is_none() {
            return;
        }
        if wait_no_process(s, 100).await {
            return;
        }
        s.with_process(|p| p.kill());
        wait_no_process(s, 40).await;
    }

    pub async fn shutdown_all(&self) {
        let all: Vec<Arc<Session>> = self.sessions.lock().unwrap().values().cloned().collect();
        for s in all {
            self.close(&s).await;
        }
    }
}

/// 색인을 지우고 세션 폴더(원본)에서 다시 만든다 (`porchr reindex`). 코어가 꺼져 있을 때 부른다.
/// 원본(JSONL)은 고치지 않는다. 돌려주는 값: 다시 넣은 세션 수
pub fn reindex(paths: &Paths, index: Arc<dyn Index>) -> anyhow::Result<usize> {
    index.clear()?;
    let mut n = 0;
    let Ok(rd) = std::fs::read_dir(paths.sessions_dir()) else { return Ok(0) };
    for ent in rd.flatten() {
        let dir = ent.path();
        let Ok(meta) = store::read_meta(&dir) else { continue };
        if meta.format != SESSION_FORMAT {
            continue;
        }
        let (log, _reader) = store::JsonlEventLog::open(&dir, &meta.session_id, index.clone())?;
        use crate::store::EventLog;
        index.put_session(&crate::index::SessionRow {
            session_id: meta.session_id.clone(),
            agent: meta.agent.clone(),
            cwd: meta.cwd.to_string_lossy().into_owned(),
            created_ts: meta.created_ts,
            state: if meta.started { "exited" } else { "idle" }.into(),
            last_seq: log.last_seq(),
        })?;
        n += 1;
    }
    Ok(n)
}

/// 답을 고른다: `optionId`가 있으면 그것, 없으면 `decision`에 맞는 "한 번" 답
fn choose_option(options: &[PermissionOption], option_id: Option<&str>, decision: Option<Decision>) -> Result<PermissionOption, RpcError> {
    if let Some(id) = option_id {
        return options
            .iter()
            .find(|o| o.option_id == id)
            .cloned()
            .ok_or_else(|| rpc_err(code::INVALID_PARAMS, format!("이 요청에 없는 답이다: {id}")));
    }
    let (kind, fallback_id, name) = match decision {
        Some(Decision::Allow) => (PermissionOptionKind::AllowOnce, "allow", "허용"),
        Some(Decision::Deny) => (PermissionOptionKind::RejectOnce, "reject", "거절"),
        _ => return Err(rpc_err(code::INVALID_PARAMS, "optionId나 decision(allow/deny)을 준다")),
    };
    Ok(options
        .iter()
        .find(|o| o.kind == kind)
        .cloned()
        .unwrap_or_else(|| PermissionOption { option_id: fallback_id.into(), name: name.into(), kind }))
}

/// 50ms 간격으로 `tries`번 본다
async fn wait_no_process(s: &Session, tries: u32) -> bool {
    for _ in 0..tries {
        if !s.has_process() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    !s.has_process()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opt(id: &str, kind: PermissionOptionKind) -> PermissionOption {
        PermissionOption { option_id: id.into(), name: id.into(), kind }
    }

    #[test]
    fn choose_option_by_id_or_decision() {
        let opts = vec![opt("a1", PermissionOptionKind::AllowOnce), opt("a2", PermissionOptionKind::AllowAlways), opt("r1", PermissionOptionKind::RejectOnce)];
        assert_eq!(choose_option(&opts, Some("a2"), None).unwrap().option_id, "a2");
        assert!(choose_option(&opts, Some("zz"), None).is_err());
        assert_eq!(choose_option(&opts, None, Some(Decision::Allow)).unwrap().option_id, "a1");
        assert_eq!(choose_option(&opts, None, Some(Decision::Deny)).unwrap().option_id, "r1");
        assert!(choose_option(&opts, None, Some(Decision::Cancelled)).is_err());
        assert!(choose_option(&opts, None, None).is_err());
        // 답 목록이 비어도 allow/deny는 된다
        assert_eq!(choose_option(&[], None, Some(Decision::Allow)).unwrap().kind, PermissionOptionKind::AllowOnce);
    }
}
