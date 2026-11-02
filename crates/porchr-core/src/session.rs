//! 세션 하나: 저장, 상태, 기다리는 권한 요청, 에이전트 프로세스. [`AgentSink`]를 구현한다.

use crate::adapter::{AgentProcess, AgentSink, Pending, RawDir};
use crate::index::{Index, SessionRow};
use crate::store::{self, EventLog, EventReader, JsonlEventLog, SessionMeta};
use anyhow::Result;
use porchr_proto::{
    ContentChunk, Decision, Event, EventBody, PermissionRequest, PermissionResolved, SessionInfo, SessionState,
    SessionStatePatch, TurnEnded,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

pub struct Session {
    pub id: String,
    pub agent: String,
    pub cwd: PathBuf,
    pub created_ts: u64,
    /// CLI에 넘길 권한 모드. 없으면 CLI 자기 설정을 따른다 (ADR-0009)
    pub permission_mode: Option<String>,
    dir: PathBuf,
    inner: Mutex<Inner>,
    reader: Arc<dyn EventReader>,
    /// 세션마다 에이전트 프로세스는 하나만 (ADR-0002)
    process: Mutex<Option<Box<dyn AgentProcess>>>,
    events_tx: broadcast::Sender<Event>,
    changes_tx: broadcast::Sender<SessionInfo>,
    index: Arc<dyn Index>,
}

struct Inner {
    log: Box<dyn EventLog>,
    state: SessionState,
    meta: SessionMeta,
    pending: BTreeMap<String, Pending>,
}

pub struct Channels {
    pub events: broadcast::Sender<Event>,
    pub changes: broadcast::Sender<SessionInfo>,
}

impl Session {
    pub fn open(meta: SessionMeta, dir: PathBuf, ch: &Channels, index: Arc<dyn Index>) -> Result<Arc<Self>> {
        let (log, reader) = JsonlEventLog::open(&dir, &meta.session_id, index.clone())?;
        // 코어가 다시 떴을 때 프로세스는 없다. 한 번이라도 띄웠으면 exited로 둔다
        let state = if meta.started { SessionState::Exited } else { SessionState::Idle };
        let started = meta.started;
        // 지난 코어가 턴 도중에 죽었는지는 마지막 턴만 읽어서 본다 (권한 요청은 턴을 넘어가지 않는다)
        let last_turn = if started { reader.read_after(meta.turn_start_seq.saturating_sub(1))? } else { vec![] };
        let s = Arc::new(Self {
            id: meta.session_id.clone(),
            agent: meta.agent.clone(),
            cwd: meta.cwd.clone(),
            created_ts: meta.created_ts,
            permission_mode: meta.permission_mode.clone(),
            dir,
            inner: Mutex::new(Inner { log: Box::new(log), state, meta, pending: BTreeMap::new() }),
            reader,
            process: Mutex::new(None),
            events_tx: ch.events.clone(),
            changes_tx: ch.changes.clone(),
            index,
        });
        if started {
            let (last_state, open_requests) = scan_turn(&last_turn);
            s.close_interrupted(last_state, open_requests);
        }
        s.put_index_row();
        Ok(s)
    }

    /// 지난 코어가 턴 도중에 죽었으면 그 턴을 닫는다. 붙어 있던 UI가 다시 붙으면 이 이벤트로 화면이 맞춰진다
    fn close_interrupted(&self, last_state: Option<SessionState>, open_requests: Vec<String>) {
        for request_id in open_requests {
            self.emit(EventBody::PermissionResolved(PermissionResolved {
                request_id,
                decision: Decision::Cancelled,
                option_id: None,
                by: "core".into(),
                message: Some("코어가 다시 떠서 닫았다".into()),
            }));
        }
        if last_state.is_some_and(|s| s.in_turn()) {
            plog!("세션 {}: 지난 코어가 턴 도중에 끝났다. 턴을 core_restarted로 닫는다", self.id);
            self.emit(EventBody::TurnEnded(TurnEnded::new("core_restarted", true)));
        }
        if last_state.is_some() && last_state != Some(SessionState::Exited) {
            self.emit(EventBody::SessionState(SessionStatePatch::state(SessionState::Exited)));
        }
    }

    fn put_index_row(&self) {
        let row = {
            let g = self.inner.lock().unwrap();
            SessionRow {
                session_id: self.id.clone(),
                agent: self.agent.clone(),
                cwd: self.cwd.to_string_lossy().into_owned(),
                created_ts: self.created_ts,
                state: g.state.name().into(),
                last_seq: g.log.last_seq(),
            }
        };
        if let Err(e) = self.index.put_session(&row) {
            plog!("세션 {}: 색인에 쓰지 못했다 (원본은 괜찮다): {e:#}", self.id);
        }
    }

    pub fn info(&self) -> SessionInfo {
        let g = self.inner.lock().unwrap();
        SessionInfo {
            session_id: self.id.clone(),
            agent: self.agent.clone(),
            cwd: self.cwd.to_string_lossy().into_owned(),
            state: g.state,
            last_seq: g.log.last_seq(),
            created_ts: self.created_ts,
            started: g.meta.started,
            permission_mode: self.permission_mode.clone(),
            pending_permissions: g.pending.values().map(|p| p.public.clone()).collect(),
        }
    }

    fn notify_changed(&self) {
        let _ = self.changes_tx.send(self.info());
    }

    pub fn state(&self) -> SessionState {
        self.inner.lock().unwrap().state
    }

    pub fn started(&self) -> bool {
        self.inner.lock().unwrap().meta.started
    }

    pub fn last_seq(&self) -> u64 {
        self.inner.lock().unwrap().log.last_seq()
    }

    pub fn read_after(&self, after: u64) -> Result<Vec<Event>> {
        self.reader.read_after(after)
    }

    // ── 프로세스 ────────────────────────────────────────────

    pub fn has_process(&self) -> bool {
        self.process.lock().unwrap().is_some()
    }

    pub fn set_process(&self, p: Box<dyn AgentProcess>) -> Result<()> {
        *self.process.lock().unwrap() = Some(p);
        let meta = {
            let mut g = self.inner.lock().unwrap();
            g.meta.started = true;
            g.meta.clone()
        };
        store::write_meta(&self.dir, &meta)
    }

    /// 프로세스가 있으면 `f`를 부른다
    pub fn with_process<T>(&self, f: impl FnOnce(&dyn AgentProcess) -> T) -> Option<T> {
        self.process.lock().unwrap().as_deref().map(f)
    }

    // ── 턴 ─────────────────────────────────────────────────

    /// 사용자 글로 턴을 연다: 턴 번호를 올리고, 글을 이벤트로 남기고, running으로 둔다
    pub fn begin_turn(&self, text: &str) -> u64 {
        let ev = self.emit(EventBody::UserMessageChunk(ContentChunk::text(text, None)));
        let (turn, meta) = {
            let mut g = self.inner.lock().unwrap();
            g.meta.turns += 1;
            if let Some(ev) = &ev {
                g.meta.turn_start_seq = ev.seq;
            }
            (g.meta.turns, g.meta.clone())
        };
        if let Err(e) = store::write_meta(&self.dir, &meta) {
            plog!("세션 {}: 메타를 저장하지 못했다: {e:#}", self.id);
        }
        self.set_state(SessionState::Running);
        turn
    }

    // ── 권한 요청 ───────────────────────────────────────────

    /// 꺼낸다. `request_id`가 없으면 기다리는 요청이 하나뿐일 때 그것. 실패하면 기다리는 요청 id 목록
    pub fn take_pending(&self, request_id: Option<&str>) -> Result<Pending, Vec<String>> {
        let p = {
            let mut g = self.inner.lock().unwrap();
            let key = match request_id {
                Some(r) => r.to_string(),
                None if g.pending.len() == 1 => g.pending.keys().next().cloned().expect("하나 있다"),
                None => return Err(g.pending.keys().cloned().collect()),
            };
            g.pending.remove(&key).ok_or_else(|| g.pending.keys().cloned().collect::<Vec<_>>())?
        };
        self.notify_changed();
        Ok(p)
    }

    /// 꺼냈다가 답하지 못했으면 되돌린다
    pub fn put_back_pending(&self, p: Pending) {
        self.inner.lock().unwrap().pending.insert(p.public.request_id.clone(), p);
        self.notify_changed();
    }

    pub fn has_pending(&self) -> bool {
        !self.inner.lock().unwrap().pending.is_empty()
    }

    /// 답이 끝났으면 권한 대기에서 running으로 돌린다
    pub fn resume_if_no_pending(&self) {
        if !self.has_pending() && self.state() == SessionState::AwaitingPermission {
            self.set_state(SessionState::Running);
        }
    }

    fn close_pending(&self, why: &str) {
        let drained: Vec<Pending> = std::mem::take(&mut self.inner.lock().unwrap().pending).into_values().collect();
        if drained.is_empty() {
            return;
        }
        self.notify_changed();
        for p in drained {
            self.emit(EventBody::PermissionResolved(PermissionResolved {
                request_id: p.public.request_id,
                decision: Decision::Cancelled,
                option_id: None,
                by: "core".into(),
                message: Some(why.into()),
            }));
        }
    }

    // ── 이벤트 ──────────────────────────────────────────────

    /// 이벤트에 seq를 붙여 저장하고, 구독자에게 나눠 준다
    pub fn emit(&self, body: EventBody) -> Option<Event> {
        let (ev, state_changed) = {
            let mut g = self.inner.lock().unwrap();
            let mut changed = false;
            if let EventBody::SessionState(SessionStatePatch { state: Some(s), .. }) = &body {
                if g.state != *s {
                    g.state = *s;
                    changed = true;
                }
            }
            match g.log.append(body) {
                Ok(ev) => (Some(ev), changed),
                Err(e) => {
                    plog!("세션 {}: 이벤트를 저장하지 못했다: {e:#}", self.id);
                    (None, changed)
                }
            }
        };
        if let Some(ev) = &ev {
            let _ = self.events_tx.send(ev.clone());
        }
        if state_changed {
            self.notify_changed();
            self.put_index_row();
        }
        ev
    }

    pub fn set_state(&self, state: SessionState) {
        if self.state() != state {
            self.emit(EventBody::SessionState(SessionStatePatch::state(state)));
        }
    }
}

impl AgentSink for Session {
    fn raw(&self, dir: RawDir, msg: &Value) {
        if let Err(e) = self.inner.lock().unwrap().log.append_raw(dir, msg) {
            plog!("세션 {}: 원본을 저장하지 못했다: {e:#}", self.id);
        }
    }

    fn event(&self, body: EventBody) {
        let ended = matches!(body, EventBody::TurnEnded(_));
        self.emit(body);
        if ended {
            self.close_pending("턴이 끝나서 닫았다");
            self.set_state(SessionState::Idle);
        }
    }

    fn permission_requested(&self, request: PermissionRequest, agent_data: Value) {
        // 대기 목록에 먼저 넣고 나서 알린다. 빠른 UI가 이벤트를 보자마자 답해도 찾을 수 있게
        let pending = Pending { public: request.pending(), agent_data };
        self.inner.lock().unwrap().pending.insert(pending.public.request_id.clone(), pending);
        self.emit(EventBody::PermissionRequest(request));
        self.notify_changed();
        self.set_state(SessionState::AwaitingPermission);
    }

    fn permission_withdrawn(&self, request_id: &str) {
        if self.take_pending(Some(request_id)).is_ok() {
            self.emit(EventBody::PermissionResolved(PermissionResolved {
                request_id: request_id.to_string(),
                decision: Decision::Cancelled,
                option_id: None,
                by: "agent".into(),
                message: Some("에이전트가 요청을 거뒀다".into()),
            }));
            self.resume_if_no_pending();
        }
    }

    fn exited(&self, code: Option<i32>) {
        self.process.lock().unwrap().take();
        self.close_pending("에이전트 프로세스가 끝나서 닫았다");
        if self.state().in_turn() {
            self.emit(EventBody::TurnEnded(TurnEnded::new("process_exited", true)));
        }
        self.set_state(SessionState::Exited);
        plog!("세션 {}: 에이전트 끝남 (코드 {code:?})", self.id);
    }
}

/// 마지막 턴의 이벤트에서 마지막 상태와, 답을 못 받은 권한 요청을 찾는다
fn scan_turn(events: &[Event]) -> (Option<SessionState>, Vec<String>) {
    let mut last = None;
    let mut open: Vec<String> = Vec::new();
    for ev in events {
        match &ev.body {
            EventBody::SessionState(SessionStatePatch { state: Some(s), .. }) => last = Some(*s),
            EventBody::PermissionRequest(p) => open.push(p.request_id.clone()),
            EventBody::PermissionResolved(p) => open.retain(|r| r != &p.request_id),
            _ => {}
        }
    }
    (last, open)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::NoIndex;
    use porchr_proto::{ToolCallUpdate, PROTOCOL_VERSION};

    fn channels() -> Channels {
        Channels { events: broadcast::channel(64).0, changes: broadcast::channel(64).0 }
    }

    fn meta(started: bool) -> SessionMeta {
        SessionMeta {
            format: store::SESSION_FORMAT,
            session_id: "s".into(),
            agent: "claude".into(),
            cwd: "/".into(),
            created_ts: 0,
            started,
            permission_mode: None,
            turns: 0,
            turn_start_seq: 0,
        }
    }

    fn request(id: &str) -> PermissionRequest {
        PermissionRequest {
            request_id: id.into(),
            tool_call: ToolCallUpdate { tool_call_id: "t".into(), ..Default::default() },
            options: vec![],
            meta: None,
        }
    }

    #[test]
    fn restart_closes_a_turn_the_old_core_left_open() {
        assert_eq!(PROTOCOL_VERSION, 1);
        let dir = std::env::temp_dir().join(format!("porchr-session-test-{}", uuid::Uuid::new_v4()));
        let ch = channels();
        {
            // 지난 코어: 턴 도중 권한을 기다리다 죽었다
            store::write_meta(&dir, &meta(true)).unwrap();
            let s = Session::open(meta(false), dir.clone(), &ch, Arc::new(NoIndex)).unwrap();
            s.begin_turn("q");
            s.permission_requested(request("r1"), Value::Null);
            assert_eq!(s.state(), SessionState::AwaitingPermission);
        }
        let m = store::read_meta(&dir).unwrap();
        assert_eq!((m.turns, m.turn_start_seq), (1, 1));
        let m = SessionMeta { started: true, ..m };
        let s = Session::open(m.clone(), dir.clone(), &ch, Arc::new(NoIndex)).unwrap();
        assert_eq!(s.state(), SessionState::Exited);
        let kinds: Vec<&str> = s.read_after(4).unwrap().iter().map(|e| e.body.kind()).collect();
        assert_eq!(kinds, vec!["permission_resolved", "turn_ended", "session_state"]);
        let last = s.last_seq();
        drop(s);
        // 한 번 더 다시 떠도 또 닫지 않는다
        let s = Session::open(m, dir.clone(), &ch, Arc::new(NoIndex)).unwrap();
        assert_eq!(s.last_seq(), last);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn turn_end_closes_pending_and_goes_idle() {
        let dir = std::env::temp_dir().join(format!("porchr-session-test-{}", uuid::Uuid::new_v4()));
        let s = Session::open(meta(false), dir.clone(), &channels(), Arc::new(NoIndex)).unwrap();
        s.begin_turn("q");
        s.permission_requested(request("r1"), Value::Null);
        s.permission_requested(request("r2"), Value::Null);
        assert_eq!(s.info().pending_permissions.len(), 2);
        assert!(s.take_pending(None).is_err(), "둘이면 하나를 고를 수 없다");
        s.permission_withdrawn("r1");
        assert_eq!(s.state(), SessionState::AwaitingPermission);
        AgentSink::event(&*s, EventBody::TurnEnded(TurnEnded::new("end_turn", false)));
        assert_eq!(s.state(), SessionState::Idle);
        assert!(s.info().pending_permissions.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
