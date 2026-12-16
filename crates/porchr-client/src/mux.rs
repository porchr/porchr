//! 요청 여러 개와 알림을 동시에 다루는 클라이언트 (UI용, 한 연결에 여러 요청).
//! 읽는 쪽 작업 하나가 응답은 id로 기다리는 요청에 돌려주고, 알림은 채널로 보낸다.
//!
//! - 알림 채널은 막히지 않는다 (크기 제한 없음): 알림을 받는 쪽이 아직 읽지 않아도 읽는 작업은 소켓을 계속 읽어 답을 돌려준다. 채널에 한도가
//!   있으면 구독한 세션의 지난 이벤트(수천 개)가 채널을 채운 동안 그 뒤에 온 답을 읽지 못하고, 그 답을 기다리느라 알림을 읽지 못하는 쪽과
//!   서로 기다린다
//! - 읽지 못한 줄도 기다리는 쪽에 알린다: id가 읽히는 답은 그 요청을 오류로, 누구의 답인지 모르는 줄(JSON이 아니거나 id가 없는 답)은
//!   기다리던 요청 모두를 오류로 끝낸다 (그 가운데 하나가 영원히 기다리지 않게)

use crate::conn::connect_stream_as;
use crate::paths::Paths;
use anyhow::{anyhow, bail, Context, Result};
use porchr_proto::rpc::{method, HelloParams, HelloResult, Notification, Request, Response, RpcError, JSONRPC};
use porchr_proto::PROTOCOL_VERSION;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};

/// 기다리는 요청에 가는 것: 답, 또는 읽지 못한 줄
type Answer = std::result::Result<Response, BadLine>;
type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Answer>>>>;

/// 코어 알림을 받는 채널. 연결이 끊기면 닫힌다 (recv가 None)
pub type Notes = mpsc::UnboundedReceiver<Notification>;

pub struct MuxClient {
    wr: tokio::sync::Mutex<OwnedWriteHalf>,
    pending: Pending,
    next_id: AtomicU64,
}

/// RPC 오류를 그대로 들고 있는 오류 (UI가 코드를 보고 다르게 보여 줄 수 있다)
#[derive(Debug)]
pub struct CallError(pub RpcError);

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", t!("rpc.error", message = self.0.message, code = self.0.code))
    }
}

impl std::error::Error for CallError {}

/// 코어가 보낸 줄을 답으로 읽지 못했다
#[derive(Debug)]
struct BadLine(String);

impl MuxClient {
    /// 붙고, 알림을 받는 채널을 같이 준다. 연결이 끊기면 채널이 닫힌다 (recv가 None). 코어를 띄우면 porchr-ui가 띄운 코어다
    /// (`porchr daemon --started-by porchr-ui`: 이 클라이언트는 porchr-ui가 쓴다)
    pub async fn connect(paths: &Paths, autostart: bool) -> Result<(Arc<Self>, Notes)> {
        Ok(Self::over(connect_stream_as(paths, autostart, Some(porchr_proto::rpc::UI_CLIENT)).await?))
    }

    fn over(stream: UnixStream) -> (Arc<Self>, Notes) {
        let (rd, wr) = stream.into_split();
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(read_lines(rd, pending.clone(), tx));
        (Arc::new(Self { wr: tokio::sync::Mutex::new(wr), pending, next_id: AtomicU64::new(0) }), rx)
    }

    pub async fn call<P: Serialize>(&self, method: &str, params: P) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let req = Request { jsonrpc: JSONRPC.into(), id: json!(id), method: method.into(), params: serde_json::to_value(params)? };
        let mut line = serde_json::to_string(&req)?;
        line.push('\n');
        if let Err(e) = self.wr.lock().await.write_all(line.as_bytes()).await {
            self.pending.lock().unwrap().remove(&id);
            bail!("{}", t!("rpc.send_failed", error = e));
        }
        let resp = match rx.await.map_err(|_| anyhow!("{}", t!("rpc.disconnected")))? {
            Ok(resp) => resp,
            Err(BadLine(error)) => bail!("{}", t!("rpc.bad_line", error = error)),
        };
        if let Some(e) = resp.error {
            return Err(CallError(e).into());
        }
        Ok(resp.result.unwrap_or(Value::Null))
    }

    pub async fn call_as<P: Serialize, R: DeserializeOwned>(&self, method: &str, params: P) -> Result<R> {
        let v = self.call(method, params).await?;
        serde_json::from_value(v).with_context(|| t!("rpc.bad_response"))
    }

    /// `core.hello`. 프로토콜 버전은 [`crate::Compat::of`]로 본다
    pub async fn hello(&self, client: &str, version: &str) -> Result<HelloResult> {
        let params = HelloParams { client: client.into(), version: version.into(), protocol: PROTOCOL_VERSION };
        self.call_as(method::HELLO, params).await
    }
}

/// 소켓을 끝까지 읽는다: 알림은 채널로 (받는 쪽이 채널을 버렸으면 버린다), 답은 id로 기다리는 요청에
async fn read_lines(rd: OwnedReadHalf, pending: Pending, tx: mpsc::UnboundedSender<Notification>) {
    let mut lines = BufReader::new(rd).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let v = match serde_json::from_str::<Value>(&line) {
            Ok(v) => v,
            Err(e) => {
                fail_all(&pending, &e.to_string());
                continue;
            }
        };
        if v.get("method").is_some() {
            // 모르는 모양의 알림은 건너뛴다 (기다리는 요청이 없다)
            if let Ok(n) = serde_json::from_value::<Notification>(v) {
                let _ = tx.send(n);
            }
            continue;
        }
        let Some(id) = v.get("id").and_then(Value::as_u64) else {
            // id가 없는 답 (코어가 요청 줄을 읽지 못했다 등): 누구의 것인지 모른다
            fail_all(&pending, &line);
            continue;
        };
        let answer = serde_json::from_value::<Response>(v).map_err(|e| BadLine(e.to_string()));
        if let Some(waiter) = pending.lock().unwrap().remove(&id) {
            let _ = waiter.send(answer);
        }
    }
    // 연결이 끊겼다: 기다리던 요청은 모두 실패시킨다 (보내는 쪽을 버리면 recv가 오류를 낸다)
    pending.lock().unwrap().clear();
}

/// 기다리는 요청 모두를 읽지 못한 줄로 끝낸다
fn fail_all(pending: &Pending, error: &str) {
    let error: String = error.chars().take(200).collect();
    for (_, waiter) in pending.lock().unwrap().drain() {
        let _ = waiter.send(Err(BadLine(error.clone())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;
    use tokio::io::AsyncBufReadExt;
    use tokio::net::UnixListener;

    /// 가짜 코어: 받은 요청 줄마다 `answer`가 돌려준 줄들을 보낸다
    async fn fake_core(name: &str, answer: impl Fn(u64) -> Vec<String> + Send + 'static) -> (Paths, PathBuf) {
        let dir = std::env::temp_dir().join(format!("porchr-mux-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("core.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        tokio::spawn(async move {
            let (s, _) = listener.accept().await.unwrap();
            let (rd, mut wr) = s.into_split();
            let mut lines = BufReader::new(rd).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let id = serde_json::from_str::<Value>(&line).unwrap()["id"].as_u64().unwrap();
                for mut l in answer(id) {
                    l.push('\n');
                    if wr.write_all(l.as_bytes()).await.is_err() {
                        return;
                    }
                }
            }
        });
        let paths = Paths { socket, state: dir.clone(), config: dir.join("config.toml"), data: dir.clone() };
        (paths, dir)
    }

    fn note(i: u64) -> String {
        json!({"jsonrpc": "2.0", "method": "session.event", "params": {"seq": i}}).to_string()
    }

    fn ok(id: u64) -> String {
        json!({"jsonrpc": "2.0", "id": id, "result": {"ok": true}}).to_string()
    }

    /// 요청의 답보다 알림이 많이 먼저 와도(구독한 세션의 지난 이벤트) 알림을 읽지 않는 동안 답을 받는다
    #[tokio::test]
    async fn answers_are_read_while_notifications_pile_up() {
        let (paths, dir) = fake_core("pile", |id| (0..3000).map(note).chain([ok(id)]).collect()).await;
        let (client, mut notes) = MuxClient::connect(&paths, false).await.unwrap();
        let v = tokio::time::timeout(Duration::from_secs(10), client.call("x", json!({}))).await.expect("알림 때문에 답을 읽지 못해 멈췄다").unwrap();
        assert_eq!(v, json!({"ok": true}));
        let mut n = 0;
        while let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(500), notes.recv()).await {
            n += 1;
            if n == 3000 {
                break;
            }
        }
        assert_eq!(n, 3000, "알림은 하나도 버리지 않는다");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 읽지 못한 답 줄: 기다리는 요청을 오류로 끝낸다 (영원히 기다리지 않는다)
    #[tokio::test]
    async fn an_unreadable_answer_fails_the_waiting_call() {
        // 첫 요청: id는 읽히지만 답 모양이 아니다. 둘째: JSON도 아니다 (누구의 답인지 모른다: 기다리는 요청 모두). 셋째: 제대로
        let (paths, dir) = fake_core("bad", |id| match id {
            1 => vec![json!({"jsonrpc": "2.0", "id": 1, "error": {"code": "x"}}).to_string()],
            2 => vec!["{\"jsonrpc\":\"2.0\",\"id\":2,\"res".into()],
            _ => vec![ok(id)],
        })
        .await;
        let (client, _notes) = MuxClient::connect(&paths, false).await.unwrap();
        let wait = |f| async move { tokio::time::timeout(Duration::from_secs(5), f).await.expect("읽지 못한 답에 멈췄다") };
        assert!(wait(client.call("a", json!({}))).await.is_err(), "답 모양이 아니면 오류");
        assert!(wait(client.call("b", json!({}))).await.is_err(), "JSON이 아닌 줄이면 기다리던 요청은 오류");
        assert_eq!(wait(client.call("c", json!({}))).await.unwrap(), json!({"ok": true}), "그 뒤 요청은 그대로");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 알림 채널을 버려도 답은 계속 읽는다
    #[tokio::test]
    async fn answers_still_come_after_the_notes_are_dropped() {
        let (paths, dir) = fake_core("drop", |id| vec![note(id), ok(id)]).await;
        let (client, notes) = MuxClient::connect(&paths, false).await.unwrap();
        drop(notes);
        for m in ["a", "b"] {
            let v = tokio::time::timeout(Duration::from_secs(5), client.call(m, json!({}))).await.expect("멈췄다").unwrap();
            assert_eq!(v, json!({"ok": true}));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
