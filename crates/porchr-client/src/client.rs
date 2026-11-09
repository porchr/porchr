//! 요청을 하나씩 보내는 클라이언트 (CLI용). 응답을 기다리는 동안 온 알림은 쌓아 둔다.

use crate::conn::connect_stream;
use crate::paths::Paths;
use anyhow::{bail, Context, Result};
use porchr_proto::rpc::{method, HelloParams, HelloResult, Notification, Request, Response, JSONRPC};
use porchr_proto::PROTOCOL_VERSION;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

pub struct Client {
    lines: Lines<BufReader<OwnedReadHalf>>,
    wr: OwnedWriteHalf,
    next_id: u64,
    /// 응답을 기다리는 동안 먼저 온 알림
    queued: VecDeque<Notification>,
}

impl Client {
    pub async fn connect(paths: &Paths, autostart: bool) -> Result<Self> {
        let (rd, wr) = connect_stream(paths, autostart).await?.into_split();
        Ok(Self { lines: BufReader::new(rd).lines(), wr, next_id: 0, queued: VecDeque::new() })
    }

    pub async fn call<P: Serialize>(&mut self, method: &str, params: P) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        let req = Request { jsonrpc: JSONRPC.into(), id: json!(id), method: method.into(), params: serde_json::to_value(params)? };
        let mut line = serde_json::to_string(&req)?;
        line.push('\n');
        self.wr.write_all(line.as_bytes()).await?;
        loop {
            let Some(line) = self.lines.next_line().await? else { bail!("{}", t!("rpc.disconnected")) };
            let v: Value = serde_json::from_str(&line)?;
            if v.get("method").is_some() {
                self.queued.push_back(serde_json::from_value(v)?);
                continue;
            }
            let resp: Response = serde_json::from_value(v)?;
            if resp.id != json!(id) {
                continue;
            }
            if let Some(e) = resp.error {
                bail!("{}", t!("rpc.error", message = e.message, code = e.code));
            }
            return Ok(resp.result.unwrap_or(Value::Null));
        }
    }

    pub async fn call_as<P: Serialize, R: DeserializeOwned>(&mut self, method: &str, params: P) -> Result<R> {
        let v = self.call(method, params).await?;
        serde_json::from_value(v).with_context(|| t!("rpc.bad_response"))
    }

    /// `core.hello`. 프로토콜 버전은 [`crate::Compat::of`]로 본다
    pub async fn hello(&mut self, client: &str) -> Result<HelloResult> {
        let params = HelloParams { client: client.into(), version: env!("CARGO_PKG_VERSION").into(), protocol: PROTOCOL_VERSION };
        self.call_as(method::HELLO, params).await
    }

    /// 다음 알림. 연결이 끊기면 None
    pub async fn next_notification(&mut self) -> Result<Option<Notification>> {
        if let Some(n) = self.queued.pop_front() {
            return Ok(Some(n));
        }
        loop {
            let Some(line) = self.lines.next_line().await? else { return Ok(None) };
            let v: Value = serde_json::from_str(&line)?;
            if v.get("method").is_some() {
                return Ok(Some(serde_json::from_value(v)?));
            }
        }
    }
}
