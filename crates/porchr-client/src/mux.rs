//! 요청 여러 개와 알림을 동시에 다루는 클라이언트 (UI용, ADR-0012: 한 연결에 여러 요청).
//! 읽는 쪽 작업 하나가 응답은 id로 기다리는 요청에 돌려주고, 알림은 채널로 보낸다.

use crate::conn::connect_stream;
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
use tokio::net::unix::OwnedWriteHalf;
use tokio::sync::{mpsc, oneshot};

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Response>>>>;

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

impl MuxClient {
    /// 붙고, 알림을 받는 채널을 같이 준다. 연결이 끊기면 채널이 닫힌다 (recv가 None)
    pub async fn connect(paths: &Paths, autostart: bool) -> Result<(Arc<Self>, mpsc::Receiver<Notification>)> {
        let (rd, wr) = connect_stream(paths, autostart).await?.into_split();
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let (tx, rx) = mpsc::channel(1024);
        let p = pending.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(rd).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                if v.get("method").is_some() {
                    if let Ok(n) = serde_json::from_value::<Notification>(v) {
                        if tx.send(n).await.is_err() {
                            break;
                        }
                    }
                    continue;
                }
                let Ok(resp) = serde_json::from_value::<Response>(v) else { continue };
                if let Some(id) = resp.id.as_u64() {
                    if let Some(waiter) = p.lock().unwrap().remove(&id) {
                        let _ = waiter.send(resp);
                    }
                }
            }
            // 연결이 끊겼다: 기다리던 요청은 모두 실패시킨다 (보내는 쪽을 버리면 recv가 오류를 낸다)
            p.lock().unwrap().clear();
        });
        Ok((Arc::new(Self { wr: tokio::sync::Mutex::new(wr), pending, next_id: AtomicU64::new(0) }), rx))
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
        let resp = rx.await.map_err(|_| anyhow!("{}", t!("rpc.disconnected")))?;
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
