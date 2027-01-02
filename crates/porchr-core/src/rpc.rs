//! 코어 ⇄ 클라이언트: Unix 소켓 + 줄 단위 JSON-RPC 2.0.
//! 한 연결에서 여러 요청을 받고, 구독한 세션의 이벤트는 알림으로 밀어 준다.
//! 유실은 seq로 메운다: 구독자가 밀리거나 번호가 비면 저장소에서 다시 읽는다.
//! 느린 클라이언트: 그 연결의 전달만 기다린다(연결마다 보낼 줄 1024개). 그동안 버스에서 밀리면 저장소에서 다시 채운다.

use crate::adapter::Author;
use crate::fault::{Fault, Kind};
use crate::hub::Hub;
use crate::session::{Session, SessionChange};
use anyhow::Result;
use porchr_proto::rpc::{
    code, method, notify, CreateParams, CreateResult, DeleteResult, ElicitationRespondParams, ElicitationRespondResult, HelloResult, Notification, PermissionRespondParams,
    PermissionRespondResult, PromptParams, PromptResult, Request, Response, RpcError, SearchParams, SessionRef, SessionRemoved, SubscribeParams,
    SubscribeResult, TurnProgress, JSONRPC,
};
use porchr_proto::{Event, PROTOCOL_VERSION};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;

pub async fn serve(hub: Arc<Hub>, listener: UnixListener) -> Result<()> {
    loop {
        tokio::select! {
            r = listener.accept() => match r {
                Ok((stream, _)) => {
                    let h = hub.clone();
                    tokio::spawn(async move {
                        if let Err(e) = handle_conn(h, stream).await {
                            plog!("{}", t!("rpc.conn_error", error = format!("{e:#}")));
                        }
                    });
                }
                Err(e) => plog!("{}", t!("rpc.accept_error", error = e)),
            },
            _ = hub.shutdown.notified() => {
                plog!("{}", t!("rpc.shutdown_requested"));
                return Ok(());
            }
        }
    }
}

fn to_line<T: Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_else(|e| format!(r#"{{"jsonrpc":"2.0","error":{{"code":-32603,"message":"{}"}}}}"#, t!("rpc.serialize_failed", error = e)))
}

fn ok_line(id: Value, result: Value) -> String {
    to_line(&Response { jsonrpc: JSONRPC.into(), id, result: Some(result), error: None })
}

fn err_line(id: Value, e: RpcError) -> String {
    to_line(&Response { jsonrpc: JSONRPC.into(), id, result: None, error: Some(e) })
}

/// 받지 않은 까닭의 줄 (코어의 오류는 모두 여기서 글이 된다): 읽는 쪽의 언어로. porchr MCP 서버가 부른 요청(`launchId`를 싣는다)은
/// 에이전트(Claude)에게 가는 글이라 영어 하나, 아니면 설정의 글 언어
fn fault_line(id: Value, f: Fault, mcp: bool) -> String {
    let own = porchr_client::lang::current();
    let reader = if mcp { porchr_proto::Lang::En } else { own };
    err_line(id, f.rpc(reader, own))
}

/// porchr MCP 서버가 부른 요청인가: 인자에 실행 id(`launchId`, 글)가 있다
fn from_mcp(params: &Value) -> bool {
    params.get("launchId").is_some_and(Value::is_string)
}

fn reply_line(id: Value, reply: Result<Value, Fault>, mcp: bool) -> String {
    match reply {
        Ok(v) => ok_line(id, v),
        Err(f) => fault_line(id, f, mcp),
    }
}

pub(crate) fn notification<T: Serialize>(method: &str, params: &T) -> String {
    to_line(&Notification { jsonrpc: JSONRPC.into(), method: method.into(), params: serde_json::to_value(params).unwrap_or(Value::Null) })
}

fn parse<T: DeserializeOwned>(params: Value) -> Result<T, Fault> {
    serde_json::from_value(params).map_err(|e| Kind::BadParams { error: e.to_string() }.into())
}

/// `session.wait` 한 번에 기다리는 가장 긴 시간 (porchr MCP 서버는 이보다 짧게 나눠 부르며 진행 알림을 보낸다)
const WAIT_MAX_MS: u64 = 30 * 60 * 1000;

fn to_value<T: Serialize>(v: T) -> Result<Value, Fault> {
    serde_json::to_value(v).map_err(Fault::internal)
}

/// 세션 밖 알림 한 줄
fn change_line(change: SessionChange) -> String {
    match change {
        SessionChange::Updated(info) => notification(notify::SESSIONS_CHANGED, &info),
        SessionChange::Removed { session_id, trash } => notification(notify::SESSIONS_REMOVED, &SessionRemoved { session_id, trash_path: trash }),
        SessionChange::DeleteFailed(failed) => notification(notify::SESSIONS_DELETE_FAILED, &failed),
        SessionChange::Setup(info) => notification(notify::SETUP_CHANGED, &info),
        SessionChange::Canvas(w) => notification(notify::CANVAS_WRITTEN, &w),
        SessionChange::Flow(info) => notification(notify::FLOWS_CHANGED, &info),
        SessionChange::FlowRemoved(flow_id) => notification(notify::FLOWS_REMOVED, &porchr_proto::rpc::FlowRemoved { flow_id }),
        SessionChange::Folders(order) => notification(notify::FOLDERS_CHANGED, &order),
        SessionChange::Usage(usage) => notification(notify::USAGE_CHANGED, &usage),
        SessionChange::Agents(status) => notification(notify::AGENTS_CHANGED, &status),
        SessionChange::Pinned(pinned) => notification(notify::PINNED_CHANGED, &pinned),
    }
}

/// 세션 밖 알림(세션 목록·흐름·폴더 차례·사용량 …의 바뀜)을 연결 하나에 넘긴다. 연결의 보낼 줄(`tx`)이 차 있는 동안 버스(`changes_tx`)에서
/// 뒤처지면 버스가 오래된 것부터 버린다: seq가 없어 메울 수 없으니 버린 자리에 `changes.missed`를 하나 보내 받는 쪽이 목록을 다시 읽게 한다
fn spawn_changes(mut crx: broadcast::Receiver<SessionChange>, tx: mpsc::Sender<String>) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let line = match crx.recv().await {
                Ok(change) => change_line(change),
                Err(RecvError::Lagged(missed)) => notification(notify::CHANGES_MISSED, &porchr_proto::rpc::ChangesMissed { missed }),
                Err(RecvError::Closed) => break,
            };
            if tx.send(line).await.is_err() {
                break;
            }
        }
    })
}

async fn handle_conn(hub: Arc<Hub>, stream: UnixStream) -> Result<()> {
    let (rd, mut wr) = stream.into_split();
    let (tx, mut rx) = mpsc::channel::<String>(1024);
    let writer = tokio::spawn(async move {
        while let Some(mut line) = rx.recv().await {
            line.push('\n');
            if wr.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
    });
    // 세션 목록이 바뀌면 모든 연결에 알린다
    let changes = spawn_changes(hub.changes_tx.subscribe(), tx.clone());
    let mut subs: HashMap<String, JoinHandle<()>> = HashMap::new();
    // 이 연결이 hello에서 알린 이름. 이 연결로 온 입력(질문, 답, 멈추기)은 원본에 by: user, client: 이 이름
    let mut client: Option<String> = None;
    // porchr-ui 연결이면 연결이 닫힐 때(이 함수가 어떻게 끝나든) 떨어진 것으로 센다 (`[core] on_ui_quit`)
    let mut ui: Option<crate::hub::UiConn> = None;
    let mut lines = BufReader::new(rd).lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let req: Request = match serde_json::from_str(&line) {
            Ok(r) => r,
            Err(e) => {
                let _ = tx.send(err_line(Value::Null, RpcError { code: code::PARSE_ERROR, message: e.to_string(), data: None })).await;
                continue;
            }
        };
        let id = req.id.clone();
        let mcp = from_mcp(&req.params);
        match req.method.as_str() {
            method::EVENTS_SUBSCRIBE => match subscribe(&hub, req.params) {
                Ok((session, rx_events, after, last_seq)) => {
                    // 응답을 먼저 보내고, 그다음에 지난 이벤트와 새 이벤트를 보낸다
                    let result = to_value(SubscribeResult { session_id: session.id.clone(), last_seq }).unwrap_or(Value::Null);
                    let _ = tx.send(ok_line(id, result)).await;
                    // 붙을 때·세션을 바꿀 때 구독 사용률을 새로 고친다 (떠 있는 CLI에 묻고 답은 usage.changed로). porchr CLI의
                    // 구독(`porchr prompt --wait`·`porchr events`)은 사용량을 보는 화면이 아니라 묻지 않는다
                    if client.as_deref() != Some(porchr_proto::rpc::CLI_CLIENT) {
                        hub.refresh_usage(Some(&session));
                    }
                    if let Some(old) = subs.remove(&session.id) {
                        old.abort();
                    }
                    let key = session.id.clone();
                    subs.insert(key, spawn_forwarder(session, rx_events, after, tx.clone()));
                }
                Err(f) => {
                    let _ = tx.send(fault_line(id, f, mcp)).await;
                }
            },
            method::EVENTS_UNSUBSCRIBE => {
                let reply = parse::<SessionRef>(req.params).and_then(|p| hub.resolve(&p.session_id)).map(|s| {
                    if let Some(h) = subs.remove(&s.id) {
                        h.abort();
                    }
                    json!({})
                });
                let _ = tx.send(reply_line(id, reply, mcp)).await;
            }
            // 에이전트의 화면 청에 porchr-ui가 답한다: 이 연결에 보낸 청만
            method::UI_RESPOND => {
                let reply = parse::<porchr_proto::UiRespondParams>(req.params).and_then(|p| match &ui {
                    Some(u) => u.respond(p),
                    None => Err(Kind::UiRequestNotFound { id: p.request_id }.into()),
                });
                let _ = tx.send(reply_line(id, reply.map(|()| json!({})), mcp)).await;
            }
            m => {
                if m == method::HELLO {
                    if let Ok(p) = serde_json::from_value::<porchr_proto::rpc::HelloParams>(req.params.clone()) {
                        if p.client == porchr_proto::rpc::UI_CLIENT && ui.is_none() {
                            ui = Some(crate::hub::UiConn::new(hub.clone(), &tx));
                        }
                        client = Some(p.client);
                    }
                }
                let author = Author::user(client.clone());
                // 로그인 다시 보기는 에이전트 CLI를 띄워 답을 기다린다 (몇 초까지): 이 연결의 다음 요청(질문 보내기 등)을 막지 않게 따로
                // 돌리고 답은 끝나면 보낸다 (응답은 id로 맞춘다)
                if m == method::AGENTS_CHECK {
                    let (hub, tx) = (hub.clone(), tx.clone());
                    tokio::spawn(async move {
                        let reply = dispatch(&hub, method::AGENTS_CHECK, req.params, &author).await;
                        let _ = tx.send(reply_line(id, reply, mcp)).await;
                    });
                    continue;
                }
                // 흐름 넘기기를 기다리다 연결이 닫히면 그 넘기기를 거둔다
                let abandon = (m == method::FLOW_WAIT).then(|| req.params.get("handoffId").and_then(Value::as_str).map(String::from)).flatten();
                let reply = if m == method::SESSION_WAIT || m == method::FLOW_WAIT {
                    // 오래 기다리는 요청: 부른 쪽이 연결을 닫으면(MCP 서버가 취소했다) 그만둔다. 그래야 취소된 기다리기가 끝 보고를 빼지
                    // 않는다. 다음 요청이 와 있으면 읽지 않고 그대로 둔다
                    tokio::select! {
                        r = dispatch(&hub, m, req.params, &author) => r,
                        _ = closed(lines.get_mut()) => {
                            if let Some(h) = &abandon {
                                hub.flow_abandon(h);
                            }
                            break
                        }
                    }
                } else {
                    dispatch(&hub, m, req.params, &author).await
                };
                let _ = tx.send(reply_line(id, reply, mcp)).await;
            }
        }
    }
    for (_, h) in subs {
        h.abort();
    }
    changes.abort();
    drop(tx);
    let _ = writer.await;
    drop(ui);
    Ok(())
}

/// 읽는 쪽이 닫힐 때까지 기다린다 (읽은 것은 버퍼에 그대로 둔다). 다음 줄이 와 있으면 끝나지 않는다
async fn closed<R: tokio::io::AsyncRead + Unpin>(rd: &mut BufReader<R>) {
    loop {
        match rd.fill_buf().await {
            Ok([]) | Err(_) => return,
            Ok(_) => std::future::pending::<()>().await,
        }
    }
}

/// `user`: 이 연결로 온 입력을 보낸 주체 (사용자, 이 연결의 클라이언트 이름)
async fn dispatch(hub: &Arc<Hub>, m: &str, params: Value, user: &Author) -> Result<Value, Fault> {
    match m {
        method::HELLO => to_value(HelloResult { core_version: env!("CARGO_PKG_VERSION").into(), protocol: PROTOCOL_VERSION, agents: hub.agents() }),
        method::SESSION_CREATE => {
            let p: CreateParams = parse(params)?;
            let s = hub.create_with_spec(&p.agent, &p.cwd, p.permission_mode, p.model, p.effort, p.parent_session_id.as_deref())?;
            to_value(CreateResult { session_id: s.id.clone() })
        }
        method::SESSION_PERMISSION_RESPOND => {
            let p: PermissionRespondParams = parse(params)?;
            let s = hub.resolve(&p.session_id)?;
            let request_id = hub.respond_permission(&s, p, user)?;
            to_value(PermissionRespondResult { request_id })
        }
        method::SESSION_ELICITATION_RESPOND => {
            let p: ElicitationRespondParams = parse(params)?;
            let s = hub.resolve(&p.session_id)?;
            let request_id = hub.respond_elicitation(&s, p, user)?;
            to_value(ElicitationRespondResult { request_id })
        }
        method::SESSION_CANCEL => {
            let p: porchr_proto::rpc::CancelParams = parse(params)?;
            let s = hub.resolve(&p.session_id)?;
            hub.cancel(&s, p.allow_rewind, user)?;
            Ok(json!({}))
        }
        method::SESSION_LIST => to_value(hub.list()),
        method::SESSION_PROMPT => {
            let p: PromptParams = parse(params)?;
            let s = hub.resolve(&p.session_id)?;
            // 멈춘 턴의 되감기 답을 기다리는 중이면 답 뒤에 받는다 (porchr#27: 그 답 전에는 다음 턴을 열지 않는다)
            s.rewind_settled(crate::hub::REWIND_WAIT + std::time::Duration::from_secs(1)).await;
            let turn_id = hub.prompt_after_spec(&s, p.text, &p.images, user).await?;
            to_value(PromptResult { turn_id })
        }
        method::SESSION_CLOSE => {
            let p: SessionRef = parse(params)?;
            let s = hub.resolve(&p.session_id)?;
            hub.close_by_user(&s).await;
            Ok(json!({}))
        }
        method::SESSION_DELETE => {
            let p: porchr_proto::rpc::DeleteParams = parse(params)?;
            let s = hub.resolve(&p.session_id)?;
            // 받았다고 바로 답한다: 다 지우면 sessions.removed, 못 지우면 sessions.delete_failed (porchr#25)
            let d = hub.delete(&s, p.children.unwrap_or_default())?;
            let result = |id: String, trash: std::path::PathBuf| DeleteResult { session_id: id, trash_path: trash.display().to_string(), deleted_subs: vec![], promoted_subs: vec![] };
            to_value(DeleteResult {
                deleted_subs: d.deleted_subs.into_iter().map(|(id, t)| result(id, t)).collect(),
                promoted_subs: d.promoted,
                ..result(s.id.clone(), d.trash)
            })
        }
        method::SESSION_MESSAGE_SEND => {
            let p: porchr_proto::rpc::MessageSendParams = parse(params)?;
            let to = hub.resolve(&p.session_id)?;
            let from = p.from_session_id.as_deref().map(|f| hub.launch_target(f, p.launch_id.as_deref())).transpose()?;
            to_value(hub.message_send(&to, p.text, from.as_ref(), user)?)
        }
        method::SESSION_SPAWN => {
            let p: porchr_proto::rpc::SpawnParams = parse(params)?;
            let parent = hub.launch_target(&p.parent_session_id, p.launch_id.as_deref())?;
            let pick = crate::spec::Pick { agent: p.agent, model: p.model, effort: p.effort };
            let (sub, message) = hub.spawn(&parent, p.cwd.as_deref(), p.text, pick).await?;
            to_value(porchr_proto::rpc::SpawnResult { session: sub.info(), message })
        }
        method::SESSION_RENAME => {
            let p: porchr_proto::rpc::RenameParams = parse(params)?;
            let s = hub.resolve(&p.session_id)?;
            to_value(hub.rename(&s, p.title, user)?)
        }
        method::SESSION_FILE_SUGGESTIONS => {
            let p: porchr_proto::rpc::FileSuggestionsParams = parse(params)?;
            let s = hub.resolve(&p.session_id)?;
            to_value(hub.file_suggestions(&s, &p.query, user).await)
        }
        method::SESSION_SPEC_SET => {
            let p: porchr_proto::rpc::SpecSetParams = parse(params)?;
            let s = hub.resolve(&p.session_id)?;
            to_value(hub.spec_set(&s, p, user).await?)
        }
        method::SESSION_PERMISSION_MODE_SET => {
            let p: porchr_proto::rpc::PermissionModeSetParams = parse(params)?;
            let s = hub.resolve(&p.session_id)?;
            to_value(hub.permission_mode_set(&s, p.mode, user).await?)
        }
        method::AGENT_SESSION_LIST => {
            let p: porchr_proto::rpc::AgentSessionListParams = parse(params)?;
            let hub = hub.clone();
            // 에이전트 기록 읽기는 블로킹이다: 런타임 스레드를 막지 않게
            tokio::task::spawn_blocking(move || hub.agent_session_list(p)).await.map_err(Fault::internal)?.and_then(to_value)
        }
        method::SESSION_ADOPT => {
            let p: porchr_proto::rpc::AdoptParams = parse(params)?;
            to_value(hub.adopt(p).await?)
        }
        method::SESSION_FORK => {
            let p: SessionRef = parse(params)?;
            let s = hub.resolve(&p.session_id)?;
            to_value(hub.fork(&s)?)
        }
        method::SESSION_REORDER => {
            let p: porchr_proto::rpc::ReorderParams = parse(params)?;
            let (a, b) = (hub.resolve(&p.session_id)?, hub.resolve(&p.with)?);
            to_value(hub.reorder(&a, &b)?)
        }
        method::FOLDER_ORDER => to_value(hub.folder_order()),
        method::AGENTS_GET => to_value(hub.agent_statuses()),
        method::PINNED_GET => to_value(hub.pinned()),
        method::AGENTS_CHECK => {
            let p: porchr_proto::rpc::AgentCheckParams = parse(params)?;
            to_value(hub.agent_check(&p.agent).await?)
        }
        // 떠 있는 CLI에 새 값을 묻는다. 기본은 지금 값을 바로 돌려주고 새 값은 usage.changed로, `wait`면 답을 기다린 뒤
        // (`porchr usage`: 한 번 찍고 끝나서). 옛 클라이언트의 인자 없음·모르는 칸은 기본으로
        method::USAGE_GET => {
            let wait = serde_json::from_value::<porchr_proto::rpc::UsageGetParams>(params).map(|p| p.wait).unwrap_or(false);
            if !wait {
                let now = to_value(hub.usage());
                hub.refresh_usage(None);
                return now;
            }
            let asks = hub.refresh_usage(None);
            let _ = tokio::time::timeout(crate::hub::USAGE_WAIT, async {
                for a in asks {
                    let _ = a.await;
                }
            })
            .await;
            to_value(hub.usage())
        }
        method::FOLDER_REORDER => {
            let p: porchr_proto::rpc::FolderReorderParams = parse(params)?;
            to_value(hub.folder_reorder(&p.cwd, &p.with)?)
        }
        method::SESSION_RESULT => {
            let p: porchr_proto::rpc::SessionResultParams = parse(params)?;
            let s = hub.launch_target(&p.session_id, p.launch_id.as_deref())?;
            to_value(hub.result(&s))
        }
        method::SESSION_WAIT => {
            let p: porchr_proto::rpc::WaitParams = parse(params)?;
            let targets = p.session_ids.iter().map(|id| hub.resolve(id)).collect::<Result<Vec<_>, _>>()?;
            if targets.is_empty() {
                return Err(Kind::WaitNothing.into());
            }
            let from = p.from_session_id.as_deref().map(|f| hub.launch_target(f, p.launch_id.as_deref())).transpose()?;
            // 자기 턴은 기다리는 동안 끝나지 않는다
            if from.as_ref().is_some_and(|f| targets.iter().any(|t| t.id == f.id)) {
                return Err(Kind::WaitSelf.into());
            }
            let timeout = Duration::from_millis(p.timeout_ms.unwrap_or(0).min(WAIT_MAX_MS));
            to_value(hub.wait(&targets, timeout, p.any, from.as_ref(), p.consume, p.since_ms).await)
        }
        method::SESSION_READ => {
            let p: porchr_proto::SessionReadParams = parse(params)?;
            let s = hub.resolve(&p.session_id)?;
            let hub = hub.clone();
            // 긴 세션의 기록을 다 읽는다: 런타임 스레드를 막지 않게
            tokio::task::spawn_blocking(move || hub.read(&s, &p)).await.map_err(Fault::internal)?.and_then(to_value)
        }
        method::UI_REQUEST => {
            let p: porchr_proto::UiRequestParams = parse(params)?;
            let s = hub.launch_target(&p.session_id, p.launch_id.as_deref())?;
            to_value(hub.ui_request(&s, p).await?)
        }
        method::FLOW_LIST => to_value(porchr_proto::rpc::FlowListResult { flows: hub.flow_list() }),
        method::FLOW_GET => {
            let p: porchr_proto::rpc::FlowGetParams = parse(params)?;
            let s = p.session_id.as_deref().map(|id| hub.launch_target(id, p.launch_id.as_deref())).transpose()?;
            to_value(hub.flow_get(p.flow_id.as_deref(), s.as_ref())?)
        }
        method::FLOW_HANDOFF => {
            let p: porchr_proto::rpc::FlowHandoffParams = parse(params)?;
            let s = hub.launch_target(&p.session_id, p.launch_id.as_deref())?;
            // porchr MCP 서버가 부르면 늘 에이전트다 (사용자의 문을 거친다)
            let agent = p.agent || p.launch_id.is_some();
            let pick = crate::spec::Pick { agent: p.next_agent, model: p.next_model, effort: p.next_effort };
            to_value(hub.flow_handoff(&s, p.report, p.next_step.as_deref(), p.step.as_deref(), pick, agent, p.leave_background_tasks, p.launch_id.as_deref(), user)?)
        }
        method::FLOW_END => {
            let p: porchr_proto::rpc::FlowEndParams = parse(params)?;
            let s = p.session_id.as_deref().map(|id| hub.resolve(id)).transpose()?;
            to_value(hub.flow_end(p.flow_id.as_deref(), s.as_ref(), p.reopen)?)
        }
        method::FLOW_WAIT => {
            let p: porchr_proto::rpc::FlowWaitParams = parse(params)?;
            let timeout = Duration::from_millis(p.timeout_ms.unwrap_or(0).min(WAIT_MAX_MS));
            to_value(hub.flow_wait(&p.handoff_id, timeout).await?)
        }
        method::SEARCH_QUERY => {
            let p: SearchParams = parse(params)?;
            let hub = hub.clone();
            // 색인을 읽는 동안 다른 요청을 막지 않게
            tokio::task::spawn_blocking(move || hub.search(p)).await.map_err(Fault::internal)?.and_then(to_value)
        }
        method::PROMPT_HISTORY_LIST => {
            let p: porchr_proto::rpc::PromptHistoryParams = parse(params)?;
            let hub = hub.clone();
            tokio::task::spawn_blocking(move || hub.prompt_history(p)).await.map_err(Fault::internal)?.and_then(to_value)
        }
        method::SETUP_GET => to_value(hub.setup_info()),
        method::SETUP_SET => {
            let p: porchr_proto::SetupSetParams = parse(params)?;
            to_value(hub.setup_set(p)?)
        }
        method::SETUP_KEYMAP_SET => {
            let p: porchr_proto::SetupKeymapParams = parse(params)?;
            to_value(hub.setup_keymap_set(p)?)
        }
        method::CORE_ON_UI_QUIT => to_value(hub.on_ui_quit(user.client.as_deref() == Some(porchr_proto::rpc::UI_CLIENT))),
        method::TRASH_LIST => {
            let hub = hub.clone();
            to_value(tokio::task::spawn_blocking(move || hub.trash_list()).await.map_err(Fault::internal)?)
        }
        method::TRASH_RESTORE => {
            let p: porchr_proto::rpc::TrashRef = parse(params)?;
            let hub = hub.clone();
            to_value(tokio::task::spawn_blocking(move || hub.trash_restore(&p.entry)).await.map_err(Fault::internal)??)
        }
        method::TRASH_EMPTY => {
            let p: porchr_proto::rpc::TrashEmptyParams = parse(params)?;
            let hub = hub.clone();
            to_value(tokio::task::spawn_blocking(move || hub.trash_empty(&p)).await.map_err(Fault::internal)??)
        }
        method::SHUTDOWN => {
            // 응답이 먼저 나가도록 조금 뒤에 끈다. 그사이 끊기는 porchr-ui로 drain을 시작하지 않게 먼저 적는다
            hub.note_shutdown();
            let hub = hub.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                hub.shutdown.notify_one();
            });
            Ok(json!({}))
        }
        other => Err(Kind::UnknownMethod { method: other.into() }.into()),
    }
}

type Subscription = (Arc<Session>, broadcast::Receiver<Event>, u64, u64);

/// 버스를 먼저 구독하고 나서 마지막 seq를 읽는다. 그래야 그 사이에 생긴 이벤트를 놓치지 않는다
fn subscribe(hub: &Hub, params: Value) -> Result<Subscription, Fault> {
    let p: SubscribeParams = parse(params)?;
    let session = hub.resolve(&p.session_id)?;
    let rx = hub.events_tx.subscribe();
    let last_seq = session.last_seq();
    let after = p.after_seq.unwrap_or(last_seq);
    Ok((session, rx, after, last_seq))
}

/// 저장소에서 `after` 다음 것을 먼저 보내고, 이어서 실시간 이벤트를 보낸다.
/// 버스에서 밀리거나(lagged) 번호가 비면 저장소에서 다시 채운다 (유실은 seq로 메운다).
/// 도는 턴의 응답 길이(`session.turn_progress`, porchr#8)도 이 구독에 보낸다: 지난 이벤트를 다 보낸 뒤 값이 있으면 지금 값을 한 번, 그 뒤로는
/// 바뀔 때마다. 기록에 없는 알림이라 seq로 맞추지 않고 늘 지금 값을 보낸다 (밀린 값은 건너뛴다). 둘 다 와 있으면 이벤트가 먼저다:
/// 값보다 그 턴을 연 상태(`running`)가 먼저 가야 받는 쪽이 턴 밖의 값으로 버리지 않는다
fn spawn_forwarder(session: Arc<Session>, mut rx: broadcast::Receiver<Event>, after: u64, tx: mpsc::Sender<String>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut progress = session.watch_progress();
        let mut sent = after;
        if !send_backlog(&session, &mut sent, &tx).await {
            return;
        }
        // 지금 값은 바로 보내지 않고 보낼 것으로 표시만 한다: 지난 이벤트를 읽은 뒤에 턴이 열렸으면 그 이벤트가 버스에 와 있다. 루프가 그것을 먼저 보낸다
        progress.mark_changed();
        loop {
            tokio::select! {
                biased;
                r = rx.recv() => match r {
                    Ok(ev) => {
                        if ev.session_id != session.id || ev.seq <= sent {
                            continue;
                        }
                        if ev.seq > sent + 1 && !send_backlog(&session, &mut sent, &tx).await {
                            return;
                        }
                        if ev.seq <= sent {
                            continue;
                        }
                        if tx.send(notification(notify::EVENT, &ev)).await.is_err() {
                            return;
                        }
                        sent = ev.seq;
                    }
                    Err(RecvError::Lagged(n)) => {
                        plog!("{}", t!("rpc.subscriber_lagged", id = session.id, n = n));
                        if !send_backlog(&session, &mut sent, &tx).await {
                            return;
                        }
                    }
                    Err(RecvError::Closed) => return,
                },
                Ok(()) = progress.changed() => {
                    let now = *progress.borrow_and_update();
                    if let Some(chars) = now {
                        if !send_progress(&session, chars, &tx).await {
                            return;
                        }
                    }
                }
            }
        }
    })
}

async fn send_progress(session: &Session, turn_chars: u64, tx: &mpsc::Sender<String>) -> bool {
    tx.send(notification(notify::TURN_PROGRESS, &TurnProgress { session_id: session.id.clone(), turn_chars })).await.is_ok()
}

async fn send_backlog(session: &Session, sent: &mut u64, tx: &mpsc::Sender<String>) -> bool {
    match session.read_after(*sent) {
        Ok(evs) => {
            for ev in evs {
                if tx.send(notification(notify::EVENT, &ev)).await.is_err() {
                    return false;
                }
                *sent = ev.seq;
            }
            true
        }
        Err(e) => {
            plog!("{}", t!("rpc.store_read_failed", id = session.id, error = format!("{e:#}")));
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::AgentSink;
    use porchr_proto::{ContentChunk, EventBody};

    #[test]
    fn faults_go_to_the_agent_in_english_and_to_the_user_in_the_config_language() {
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        // porchr MCP 서버가 부른 요청은 실행 id(글)를 싣는다
        assert!(from_mcp(&json!({ "sessionId": "a", "launchId": "l1" })));
        assert!(!from_mcp(&json!({ "sessionId": "a" })));
        assert!(!from_mcp(&json!({ "launchId": null })));
        let line = |mcp| serde_json::from_str::<Response>(&fault_line(json!(1), Kind::SubLimit { n: 4, max: 4 }.into(), mcp)).unwrap().error.unwrap();
        let (agent, user) = (line(true), line(false));
        assert_eq!(agent.message, t!("mail.sub_limit", locale = "en", n = 4, max = 4));
        assert_eq!(user.message, t!("mail.sub_limit", locale = "ko", n = 4, max = 4));
        assert_eq!((agent.code, agent.data), (code::SUB_LIMIT, Some(json!({ "kind": "sub_limit" }))));
        assert_eq!(reply_line(json!(2), Ok(json!({ "ok": true })), true), ok_line(json!(2), json!({ "ok": true })));
    }

    /// 쉬는 세션 하나 (프로세스 없이)와 그 이벤트 버스
    fn idle_session(dirs: &crate::testdir::TestDirs) -> (Arc<Session>, crate::session::Channels) {
        let ch = crate::session::Channels {
            events: broadcast::channel(256).0,
            changes: broadcast::channel(64).0,
            commands: Arc::new(crate::commands::CommandCache::memory()),
            usage: Arc::new(crate::usage::UsageStore::memory()),
            spec_defaults: Default::default(),
            launch_modes: Default::default(),
            agents: Arc::new(crate::agents::AgentStatuses::memory(Arc::new(crate::spec::ModelCache::memory()))),
        };
        let meta = serde_json::from_value(json!({"sessionId": "s1", "agent": "claude", "cwd": "/", "createdTs": 0, "started": true})).unwrap();
        let s = Session::open(meta, dirs.dir(), &ch, Arc::new(crate::index::NoIndex)).unwrap();
        s.set_state(porchr_proto::SessionState::Idle);
        (s, ch)
    }

    fn chunk(t: &str) -> EventBody {
        EventBody::AgentMessageChunk(ContentChunk::text(t, None))
    }

    fn turn_ended() -> EventBody {
        EventBody::TurnEnded(porchr_proto::TurnEnded::new("end_turn", false))
    }

    /// 보낸 줄 하나를 짧게: 응답 길이는 `progress`, 이벤트는 종류(상태 이벤트면 `state:<상태>`)
    fn label(l: &Value) -> String {
        match (l["method"].as_str(), l["params"]["kind"].as_str()) {
            (Some("session.turn_progress"), _) => "progress".into(),
            (Some("event"), Some("session_state")) => format!("state:{}", l["params"]["payload"]["state"].as_str().unwrap_or("-")),
            (Some("event"), Some(k)) => k.to_string(),
            _ => l.to_string(),
        }
    }

    /// 구독 forwarder가 보낸 다음 줄 (0.3초 안에 없으면 None)
    async fn next_line(rx: &mut mpsc::Receiver<String>) -> Option<Value> {
        let line = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await.ok()??;
        Some(serde_json::from_str(&line).unwrap())
    }

    /// porchr#8: 도는 턴의 응답 길이는 그 세션을 구독한 연결에 지난 이벤트 뒤 지금 값을 한 번, 그 뒤로는 바뀔 때마다 간다.
    /// 이벤트가 아니고(seq가 없다), 턴이 끝난 뒤 붙는 연결은 받지 않는다 (낡은 값)
    #[tokio::test]
    async fn turn_progress_goes_to_subscribers_after_the_backlog() {
        let dirs = crate::testdir::TestDirs::new("porchr-rpc-test");
        let (s, ch) = idle_session(&dirs);
        s.event(chunk("a"));
        s.turn_progress(40);
        let last = s.last_seq();
        let (tx, mut rx) = mpsc::channel(64);
        let fwd = spawn_forwarder(s.clone(), ch.events.subscribe(), 0, tx);
        for seq in 1..=last {
            let l = next_line(&mut rx).await.expect("지난 이벤트");
            assert_eq!((l["method"].as_str(), l["params"]["seq"].as_u64()), (Some("event"), Some(seq)));
        }
        let progress = |n: u64| json!({"jsonrpc": "2.0", "method": "session.turn_progress", "params": {"sessionId": "s1", "turnChars": n}});
        assert_eq!(next_line(&mut rx).await, Some(progress(40)), "지난 이벤트 뒤에 지금 값을 한 번");
        s.turn_progress(41);
        assert_eq!(next_line(&mut rx).await, Some(progress(41)));
        s.turn_progress(41);
        assert_eq!(next_line(&mut rx).await, None, "같은 값은 다시 보내지 않는다");
        s.event(turn_ended());
        let mut after_end = vec![];
        while let Some(l) = next_line(&mut rx).await {
            after_end.push(l["method"].as_str().unwrap_or_default().to_string());
        }
        assert!(!after_end.is_empty() && after_end.iter().all(|m| m == "event"), "턴 끝 뒤로는 이벤트뿐: {after_end:?}");
        assert_eq!(s.last_seq(), last + after_end.len() as u64, "응답 길이는 seq를 쓰지 않았다");
        fwd.abort();
        // 턴이 끝난 뒤 붙는 연결: 지난 이벤트만
        let (tx, mut rx) = mpsc::channel(64);
        let fwd = spawn_forwarder(s.clone(), ch.events.subscribe(), 0, tx);
        let mut methods = vec![];
        while let Some(l) = next_line(&mut rx).await {
            methods.push(l["method"].as_str().unwrap_or_default().to_string());
        }
        assert_eq!(methods.len() as u64, s.last_seq());
        assert!(methods.iter().all(|m| m == "event"), "낡은 값은 보내지 않는다: {methods:?}");
        fwd.abort();
    }

    /// 세션 밖 알림은 seq가 없다: 연결이 읽지 않는 동안 버스에서 뒤처져 버려진 몫 자리에 `changes.missed`(버린 수)를 하나 보내고, 남은 것은
    /// 그 뒤에 이어서 간다. 다시 뒤처지면 다시 보낸다. 뒤처지지 않으면 보내지 않는다
    #[tokio::test]
    async fn lagging_connections_are_told_to_read_the_lists_again() {
        let folders = |n: usize| SessionChange::Folders(porchr_proto::rpc::FolderOrder { folders: vec![format!("/f{n}")] });
        let got = |l: &Value| match l["method"].as_str() {
            Some(notify::CHANGES_MISSED) => format!("missed:{}", l["params"]["missed"]),
            Some(notify::FOLDERS_CHANGED) => l["params"]["folders"][0].as_str().unwrap_or_default().to_string(),
            _ => l.to_string(),
        };
        let (btx, _) = broadcast::channel(4);
        let (tx, mut rx) = mpsc::channel(64);
        let fwd = spawn_changes(btx.subscribe(), tx);
        // 넘기는 일이 버스를 읽기 전에 열 개: 앞 여섯을 버스가 버렸다
        for n in 0..10 {
            btx.send(folders(n)).unwrap();
        }
        let mut seen = vec![];
        while let Some(l) = next_line(&mut rx).await {
            seen.push(got(&l));
        }
        assert_eq!(seen, ["missed:6", "/f6", "/f7", "/f8", "/f9"]);
        btx.send(folders(10)).unwrap();
        assert_eq!(next_line(&mut rx).await.map(|l| got(&l)).as_deref(), Some("/f10"), "뒤처지지 않으면 그대로");
        for n in 11..17 {
            btx.send(folders(n)).unwrap();
        }
        let mut seen = vec![];
        while let Some(l) = next_line(&mut rx).await {
            seen.push(got(&l));
        }
        assert_eq!(seen, ["missed:2", "/f13", "/f14", "/f15", "/f16"], "다시 뒤처지면 다시");
        fwd.abort();
    }

    /// 로그인 다시 보기(`agents.check`)는 에이전트 CLI의 답을 기다린다: 같은 연결의 다음 요청을 막지 않고, 답은 끝나면 그 id로 간다
    #[tokio::test]
    async fn agents_check_does_not_hold_the_connection() {
        use crate::hub::agent_check::tests as ac;
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let root = ac::root();
        let check = ac::checks(Some("2.1.335"), Some(true), ac::fetched(Some(true), &["opus"]));
        let (hub, a) = ac::hub_at(&root, check);
        a.1.login_hold.forget_permits(1000);
        let (client, server) = tokio::net::UnixStream::pair().unwrap();
        tokio::spawn(handle_conn(hub.clone(), server));
        let (rd, mut wr) = client.into_split();
        let mut lines = BufReader::new(rd).lines();
        wr.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"agents.check\",\"params\":{\"agent\":\"claude\"}}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"agents.get\",\"params\":{}}\n").await.unwrap();
        // 알림(id 없음)은 건너뛰고 응답만
        let mut reply = async || loop {
            let l = tokio::time::timeout(Duration::from_secs(5), lines.next_line()).await.expect("답이 와야 한다").unwrap().unwrap();
            let v: Value = serde_json::from_str(&l).unwrap();
            if !v["id"].is_null() {
                return v;
            }
        };
        let first = reply().await;
        assert_eq!(first["id"], 2, "로그인 확인을 기다리는 동안 다음 요청이 먼저 답한다: {first}");
        a.1.login_hold.add_permits(1000);
        let second = reply().await;
        assert_eq!((second["id"].as_u64(), second["result"]["login"].as_bool(), second["result"]["loginChecked"].as_bool()), (Some(1), Some(true), Some(true)), "{second}");
        drop(hub);
        let _ = std::fs::remove_dir_all(root);
    }

    /// `setup.keymap.set`: 메서드 갈래·인자 이름(camelCase)·결과의 `keymap`·거절 코드. `setup.get`도 같은 답을 낸다
    #[tokio::test]
    async fn setup_keymap_set_answers_and_setup_get_shows_it() {
        let dirs = crate::testdir::TestDirs::new("porchr-rpc-test");
        let root = dirs.dir();
        let paths = porchr_client::paths::Paths { socket: root.join("core.sock"), state: root.join("state"), config: root.join("config.toml"), data: root.join("data") };
        let hub = Hub::load(paths.clone(), vec![], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let user = Author::user(None);
        let get = dispatch(&hub, method::SETUP_GET, json!({}), &user).await.unwrap();
        assert!(get.get("keymap").is_none(), "고르지 않았으면 칸이 없다: {get}");
        let e = dispatch(&hub, method::SETUP_KEYMAP_SET, json!({"keymap": ""}), &user).await.unwrap_err();
        assert_eq!(e.code, porchr_proto::rpc::code::BAD_SETUP_KEYMAP);
        let e = dispatch(&hub, method::SETUP_KEYMAP_SET, json!({"name": "porchr-nvim"}), &user).await.unwrap_err();
        assert_eq!(e.code, porchr_proto::rpc::code::INVALID_PARAMS, "인자 이름은 keymap");
        let r = dispatch(&hub, method::SETUP_KEYMAP_SET, json!({"keymap": "porchr-nvim"}), &user).await.unwrap();
        assert_eq!(r["keymap"], "porchr-nvim", "{r}");
        let get = dispatch(&hub, method::SETUP_GET, json!({}), &user).await.unwrap();
        assert_eq!(get, r, "setup.get도 같은 답");
        let f: Value = serde_json::from_slice(&std::fs::read(paths.state.join(crate::setup::FILE_NAME)).unwrap()).unwrap();
        assert_eq!(f["keymap"]["name"], "porchr-nvim", "답은 state 폴더의 setup.json에: {f}");
    }

    /// 이벤트와 값이 같이 와 있으면 이벤트가 먼저 간다. 그 턴을 연 `running`보다 값이 먼저 가면 받는 쪽이 턴 밖의 값으로 버린다
    /// (고르는 차례를 정하지 않으면 반쯤 값이 먼저 간다: 20번 돌린다)
    #[tokio::test]
    async fn turn_progress_waits_for_the_events_already_on_the_bus() {
        let dirs = crate::testdir::TestDirs::new("porchr-rpc-test");
        let (s, ch) = idle_session(&dirs);
        let (tx, mut rx) = mpsc::channel(256);
        let fwd = spawn_forwarder(s.clone(), ch.events.subscribe(), s.last_seq(), tx);
        assert_eq!(next_line(&mut rx).await, None, "지난 이벤트가 없다: forwarder가 기다린다");
        for turn in 1..=20u64 {
            // await 없이: 턴을 여는 이벤트(running, 글 조각)와 값이 같이 와 있다
            s.event(chunk("글"));
            s.turn_progress(turn);
            let mut seen = vec![];
            for _ in 0..3 {
                seen.push(label(&next_line(&mut rx).await.expect("줄")));
            }
            assert_eq!(seen, ["state:running", "agent_message_chunk", "progress"], "{turn}번째 턴");
            s.event(turn_ended());
            for want in ["turn_ended", "state:idle"] {
                assert_eq!(label(&next_line(&mut rx).await.expect("줄")), want);
            }
        }
        assert_eq!(next_line(&mut rx).await, None, "턴 끝 뒤에 값이 가지 않는다");
        fwd.abort();
    }

    /// 구독하며 지난 이벤트를 보내는 사이에 턴이 열려도, 그 턴의 값은 아직 보내지 않은 `running`보다 먼저 가지 않는다.
    /// 자리 하나짜리 통로로 지난 이벤트 보내기를 멈춰 두고 그 사이에 턴을 연다
    #[tokio::test]
    async fn turn_progress_after_the_backlog_waits_for_a_turn_opened_meanwhile() {
        let dirs = crate::testdir::TestDirs::new("porchr-rpc-test");
        let (s, ch) = idle_session(&dirs);
        s.event(chunk("지난 턴"));
        s.event(turn_ended());
        let backlog = s.last_seq();
        assert!(backlog >= 3, "{backlog}");
        let (tx, mut rx) = mpsc::channel(1);
        let fwd = spawn_forwarder(s.clone(), ch.events.subscribe(), 0, tx);
        let first = next_line(&mut rx).await.expect("지난 이벤트");
        assert_eq!(first["params"]["seq"].as_u64(), Some(1));
        // forwarder는 지난 이벤트를 다 읽어 두고 보내다가 통로가 차서 멈췄다. 그 사이 턴이 열리고 값이 왔다
        s.event(chunk("새 턴"));
        s.turn_progress(30);
        let mut seen = vec![];
        while let Some(l) = next_line(&mut rx).await {
            seen.push(label(&l));
        }
        let at = |x: &str| seen.iter().rposition(|l| l == x);
        // 첫 줄 뒤의 지난 이벤트(seq 2부터)와 새 턴의 이벤트가 `last_seq - 1`개, 값이 하나
        assert_eq!(seen.len() as u64, s.last_seq(), "{seen:?}");
        assert!(at("state:running") < at("progress") && at("progress") == Some(seen.len() - 1), "새 턴의 running 뒤에 값: {seen:?}");
        fwd.abort();
    }
}
