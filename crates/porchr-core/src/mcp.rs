//! porchr MCP 서버 (ADR-0020): `porchr mcp --session <id> --socket <코어 소켓>`.
//!
//! 코어가 에이전트를 띄울 때 `--mcp-config`로 붙인다 (stdio, 한 줄에 JSON-RPC 메시지 하나). 맥락 보드 도구 넷을 내놓고,
//! 도구를 부르면 코어 소켓의 RPC(`board.*`)로 보드를 고친다. 포트를 열지 않는다.
//! 도구 호출 id(`_meta."claudecode/toolUseId"`)를 코어에 넘겨서, 코어가 그 도구 호출 자리를 항목의 원래 메시지로 붙인다.

use anyhow::Result;
use porchr_client::client::Client;
use porchr_client::paths::Paths;
use porchr_proto::rpc::{method, BoardItemResult, BoardResult};
use porchr_proto::BoardKind;
use serde_json::{json, Value};
use std::path::PathBuf;

/// MCP 서버 이름. Claude에서 도구 이름은 `mcp__porchr__board_add` 같은 모양이 된다
pub const SERVER_NAME: &str = "porchr";

/// 도구 이름 (권한을 묻지 않게 넘긴다)
pub const TOOLS: [&str; 4] = ["board_read", "board_add", "board_update", "board_remove"];

/// 아는 MCP 프로토콜 버전. 에이전트가 이 중 하나를 달라고 하면 그것으로, 아니면 맨 앞 것으로 답한다
const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// 서버 안내 (에이전트의 맥락에 들어간다. `context-board.md` 2장 조사 A)
pub const INSTRUCTIONS: &str = "porchr 맥락 보드: 이 세션의 핵심 맥락(정한 것, 사용자가 정할 것, 할 일, 알게 된 것)을 모아 두는 곳이다. \
사용자는 대화 옆 창에서 보드를 보고, 항목을 고르면 그 항목을 적은 대화 자리로 간다. 대화가 길어져도 보드만 보면 되게 한다.
- 칸(kind): decision = 사용자와 정한 것, question = 사용자가 정해야 할 것(물었거나 물을 것), todo = 남은 일, note = 다음에도 알아야 할 사실
- 적는 때: 무엇을 정하면 decision, 사용자에게 정해 달라고 하면 question, 일이 남으면 todo, 중요한 사실을 알게 되면 note. \
정할 것이 정해지면 board_update로 kind를 decision으로 바꾸고 글을 정한 내용으로 고친다. 끝난 todo는 done=true
- 중요한 것만 한 줄로 짧게, 사용자와 쓰는 말로 적는다. 길면 detail에. 사소한 진행 상황은 적지 않는다 (턴 안의 작업 목록은 TodoWrite를 쓴다)
- 이어가기나 compact 뒤, 또는 보드가 어떤지 모르면 board_read로 먼저 읽는다. 사용자도 보드를 고친다
- 도구: mcp__porchr__board_read, mcp__porchr__board_add, mcp__porchr__board_update, mcp__porchr__board_remove (권한을 묻지 않는다)";

fn kind_schema() -> Value {
    json!({
        "type": "string",
        "enum": ["decision", "question", "todo", "note"],
        "description": "decision = 정한 것, question = 사용자가 정할 것, todo = 할 일, note = 알게 된 것"
    })
}

/// `tools/list`의 도구 정의
pub fn tool_defs() -> Value {
    json!([
        {
            "name": "board_read",
            "description": "맥락 보드 전체를 읽는다 (항목 id, 칸, 끝 표시, 자세히).",
            "inputSchema": {"type": "object", "properties": {}},
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "board_add",
            "description": "맥락 보드에 항목을 하나 더한다. 지금 대화 자리가 그 항목의 원래 메시지가 된다. 돌려주는 값: 새 항목 id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": kind_schema(),
                    "text": {"type": "string", "description": "한 줄로 짧게"},
                    "detail": {"type": "string", "description": "자세히 (선택, 여러 줄 가능)"}
                },
                "required": ["kind", "text"]
            }
        },
        {
            "name": "board_update",
            "description": "맥락 보드 항목을 고친다. 준 필드만 바꾼다. 정할 것이 정해지면 kind를 decision으로 바꾸고 text를 정한 내용으로, 끝난 할 일은 done=true.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "항목 id (예: b3)"},
                    "kind": kind_schema(),
                    "text": {"type": "string"},
                    "detail": {"type": "string", "description": "빈 글이면 자세히를 지운다"},
                    "done": {"type": "boolean"}
                },
                "required": ["id"]
            }
        },
        {
            "name": "board_remove",
            "description": "맥락 보드 항목을 지운다 (잘못 적었거나 더는 맞지 않을 때).",
            "inputSchema": {
                "type": "object",
                "properties": {"id": {"type": "string", "description": "항목 id (예: b3)"}},
                "required": ["id"]
            }
        }
    ])
}

/// 코어 RPC를 부르는 쪽 (시험에서는 가짜를 쓴다)
pub trait CoreCall {
    fn call(&mut self, method: &str, params: Value) -> impl std::future::Future<Output = Result<Value>>;
}

/// 코어 소켓. 부를 때마다 붙는다 (보드 도구는 드물게 불리고, 코어가 다시 떠도 그대로 된다)
pub struct SocketCore {
    paths: Paths,
}

impl SocketCore {
    pub fn new(socket: PathBuf) -> Self {
        Self { paths: Paths { socket, state: PathBuf::new(), config: PathBuf::new(), data: PathBuf::new() } }
    }
}

impl CoreCall for SocketCore {
    async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let mut c = Client::connect(&self.paths, false).await?;
        c.call(method, params).await
    }
}

pub struct McpServer<C> {
    session: String,
    core: C,
}

fn tool_text(text: impl Into<String>, is_error: bool) -> Value {
    let mut v = json!({"content": [{"type": "text", "text": text.into()}]});
    if is_error {
        v["isError"] = json!(true);
    }
    v
}

fn kind_arg(args: &Value) -> Result<Option<BoardKind>, String> {
    match args.get("kind").and_then(Value::as_str) {
        None => Ok(None),
        Some(k) => BoardKind::parse(k).map(Some).ok_or_else(|| format!("모르는 kind: {k} (decision·question·todo·note)")),
    }
}

fn str_arg(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(String::from)
}

impl<C: CoreCall> McpServer<C> {
    pub fn new(session: String, core: C) -> Self {
        Self { session, core }
    }

    /// 받은 메시지 하나를 다룬다. 답할 것이 있으면 답 (알림·응답에는 답하지 않는다)
    pub async fn handle(&mut self, msg: &Value) -> Option<Value> {
        let id = msg.get("id").cloned()?;
        let method = msg.get("method").and_then(Value::as_str)?;
        let result = match method {
            "initialize" => Ok(initialize(&msg["params"])),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tool_defs()})),
            "tools/call" => Ok(self.call_tool(&msg["params"]).await),
            other => Err(json!({"code": -32601, "message": format!("Method not found: {other}")})),
        };
        Some(match result {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": e}),
        })
    }

    async fn call_tool(&mut self, params: &Value) -> Value {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
        let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
        let tool_call_id = params["_meta"].get("claudecode/toolUseId").and_then(Value::as_str).map(String::from);
        match self.run_tool(name, &args, tool_call_id).await {
            Ok(text) => tool_text(text, false),
            Err(e) => tool_text(e, true),
        }
    }

    async fn run_tool(&mut self, name: &str, args: &Value, tool_call_id: Option<String>) -> Result<String, String> {
        let sid = self.session.clone();
        let item_of = |v: Value| serde_json::from_value::<BoardItemResult>(v).map(|r| r.item).map_err(|e| format!("코어 답의 모양이 다르다: {e}"));
        match name {
            "board_read" => {
                let v = self.rpc(method::BOARD_GET, json!({"sessionId": sid})).await?;
                let r: BoardResult = serde_json::from_value(v).map_err(|e| format!("코어 답의 모양이 다르다: {e}"))?;
                Ok(crate::board::text(&r.board, false))
            }
            "board_add" => {
                let kind = kind_arg(args)?.ok_or("kind가 없다 (decision·question·todo·note)")?;
                let text = str_arg(args, "text").ok_or("text가 없다")?;
                let mut p = json!({"sessionId": sid, "kind": kind.name(), "text": text, "by": "agent"});
                if let Some(d) = str_arg(args, "detail") {
                    p["detail"] = json!(d);
                }
                if let Some(t) = tool_call_id {
                    p["toolCallId"] = json!(t);
                }
                let item = item_of(self.rpc(method::BOARD_ADD, p).await?)?;
                Ok(format!("더했다: {} ({})", item.id, item.kind.name()))
            }
            "board_update" => {
                let id = str_arg(args, "id").ok_or("id가 없다")?;
                let mut p = json!({"sessionId": sid, "id": id, "by": "agent"});
                if let Some(k) = kind_arg(args)? {
                    p["kind"] = json!(k.name());
                }
                for key in ["text", "detail"] {
                    if let Some(v) = str_arg(args, key) {
                        p[key] = json!(v);
                    }
                }
                if let Some(d) = args.get("done").and_then(Value::as_bool) {
                    p["done"] = json!(d);
                }
                if let Some(t) = tool_call_id {
                    p["toolCallId"] = json!(t);
                }
                let item = item_of(self.rpc(method::BOARD_UPDATE, p).await?)?;
                Ok(format!("고쳤다: {} ({}{})", item.id, item.kind.name(), if item.done { ", done" } else { "" }))
            }
            "board_remove" => {
                let id = str_arg(args, "id").ok_or("id가 없다")?;
                let item = item_of(self.rpc(method::BOARD_REMOVE, json!({"sessionId": sid, "id": id, "by": "agent"})).await?)?;
                Ok(format!("지웠다: {}", item.id))
            }
            other => Err(format!("모르는 도구: {other}")),
        }
    }

    async fn rpc(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.core.call(method, params).await.map_err(|e| format!("porchr 코어: {e:#}"))
    }
}

fn initialize(params: &Value) -> Value {
    let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
    let version = PROTOCOL_VERSIONS.iter().find(|v| **v == asked).copied().unwrap_or(PROTOCOL_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {}},
        "serverInfo": {"name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION")},
        "instructions": INSTRUCTIONS,
    })
}

/// 표준 입력·출력으로 MCP를 한다. 표준 입력이 닫히면 끝난다 (에이전트가 끝났다)
pub async fn serve_stdio(session: String, socket: PathBuf) -> Result<()> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let mut server = McpServer::new(session, SocketCore::new(socket));
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut out = tokio::io::stdout();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => server.handle(&msg).await,
            Err(e) => Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("Parse error: {e}")}})),
        };
        if let Some(r) = reply {
            let mut s = r.to_string();
            s.push('\n');
            out.write_all(s.as_bytes()).await?;
            out.flush().await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use porchr_proto::{Board, BoardItem};

    /// 받은 RPC를 적어 두고, 정해 둔 답을 낸다
    struct FakeCore {
        calls: Vec<(String, Value)>,
        board: Board,
    }

    impl CoreCall for FakeCore {
        async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
            self.calls.push((method.to_string(), params.clone()));
            let item = BoardItem { id: "b7".into(), kind: BoardKind::Decision, text: "x".into(), detail: None, done: params["done"] == json!(true), seq: None };
            match method {
                method::BOARD_GET => Ok(json!({"sessionId": "s1", "path": "/p/board.md", "board": self.board})),
                method::BOARD_REMOVE if params["id"] == "b9" => anyhow::bail!("보드에 그 항목이 없다: b9 (코드 1012)"),
                _ => Ok(json!({"sessionId": "s1", "item": item})),
            }
        }
    }

    fn server() -> McpServer<FakeCore> {
        McpServer::new("s1".into(), FakeCore { calls: vec![], board: Board::default() })
    }

    async fn call(s: &mut McpServer<FakeCore>, name: &str, args: Value, meta: Value) -> Value {
        let msg = json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": name, "arguments": args, "_meta": meta}});
        s.handle(&msg).await.unwrap()["result"].clone()
    }

    #[tokio::test]
    async fn initialize_list_and_unknown() {
        let mut s = server();
        let r = s.handle(&json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}})).await.unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(r["result"]["serverInfo"]["name"], "porchr");
        assert!(r["result"]["instructions"].as_str().unwrap().contains("mcp__porchr__board_add"));
        let r = s.handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2099-01-01"}})).await.unwrap();
        assert_eq!(r["result"]["protocolVersion"], PROTOCOL_VERSIONS[0], "모르는 버전이면 아는 가장 새 버전");
        assert!(s.handle(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await.is_none(), "알림에는 답하지 않는다");
        let r = s.handle(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).await.unwrap();
        let names: Vec<&str> = r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, TOOLS);
        // Claude Code는 initialize 전에 server/discover를 떠본다. 모른다고 답하면 initialize로 넘어간다
        let r = s.handle(&json!({"jsonrpc": "2.0", "id": "probe", "method": "server/discover", "params": {}})).await.unwrap();
        assert_eq!(r["error"]["code"], -32601);
        assert_eq!(r["id"], "probe");
    }

    #[tokio::test]
    async fn tools_call_the_core() {
        let mut s = server();
        let r = call(&mut s, "board_add", json!({"kind": "decision", "text": "시험은 pytest로", "detail": "왜"}), json!({"claudecode/toolUseId": "toolu_1"})).await;
        assert!(r.get("isError").is_none(), "{r}");
        assert_eq!(r["content"][0]["text"], "더했다: b7 (decision)");
        let (m, p) = &s.core.calls[0];
        assert_eq!(m, method::BOARD_ADD);
        assert_eq!(p, &json!({"sessionId": "s1", "kind": "decision", "text": "시험은 pytest로", "detail": "왜", "toolCallId": "toolu_1", "by": "agent"}));
        let r = call(&mut s, "board_update", json!({"id": "b7", "done": true, "kind": "todo"}), json!({"claudecode/toolUseId": "toolu_2"})).await;
        assert_eq!(r["content"][0]["text"], "고쳤다: b7 (decision, done)");
        assert_eq!(s.core.calls[1].1, json!({"sessionId": "s1", "id": "b7", "kind": "todo", "done": true, "toolCallId": "toolu_2", "by": "agent"}));
        let r = call(&mut s, "board_read", json!({}), json!({})).await;
        assert_eq!(r["content"][0]["text"], "(보드가 비어 있다)\n");
        // 잘못된 인자와 코어 오류는 도구 오류로
        let r = call(&mut s, "board_add", json!({"kind": "idea", "text": "x"}), json!({})).await;
        assert_eq!(r["isError"], true);
        let r = call(&mut s, "board_add", json!({"kind": "note"}), json!({})).await;
        assert_eq!(r["isError"], true);
        let r = call(&mut s, "board_remove", json!({"id": "b9"}), json!({})).await;
        assert_eq!(r["isError"], true);
        assert!(r["content"][0]["text"].as_str().unwrap().contains("b9"));
        let r = call(&mut s, "nope", json!({}), json!({})).await;
        assert_eq!(r["isError"], true);
    }
}
