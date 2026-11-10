//! porchr MCP 서버 (ADR-0020): `porchr mcp --session <id> --socket <코어 소켓> [--launch <실행 id>]`.
//! 보드 요청마다 `launchId`(이 서버를 띄운 에이전트 프로세스의 실행 id)를 싣는다: `/clear`로 그 프로세스가 새 세션에 넘어가면 코어가
//! 그 세션의 보드로 보낸다 (ADR-0033)
//!
//! 코어가 에이전트를 띄울 때 `--mcp-config`로 붙인다 (stdio, 한 줄에 JSON-RPC 메시지 하나). 맥락 보드 도구 넷을 내놓고,
//! 도구를 부르면 코어 소켓의 RPC(`board.*`)로 보드를 고친다. 포트를 열지 않는다.
//! 도구 호출 id(`_meta."claudecode/toolUseId"`)를 코어에 넘겨서, 코어가 그 도구 호출 자리를 항목의 원래 메시지로 붙인다.

use anyhow::Result;
use porchr_client::client::Client;
use porchr_client::paths::Paths;
use porchr_proto::rpc::{method, BoardItemResult, BoardResult};
use porchr_proto::{BoardKind, BoardSection};
use serde_json::{json, Value};
use std::path::PathBuf;

/// MCP 서버 이름. Claude에서 도구 이름은 `mcp__porchr__board_add` 같은 모양이 된다
pub const SERVER_NAME: &str = "porchr";

/// 도구 이름 (권한을 묻지 않게 넘긴다)
pub const TOOLS: [&str; 4] = ["board_read", "board_add", "board_update", "board_remove"];

/// 아는 MCP 프로토콜 버전. 에이전트가 이 중 하나를 달라고 하면 그것으로, 아니면 맨 앞 것으로 답한다
const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// 서버 안내 (에이전트의 맥락에 들어간다. `context-board.md` 2장 조사 A).
/// Claude에게 가는 글은 번역하지 않고 영어 하나다 (ADR-0028 결정 4). 항목은 대화의 언어로 적게 한다
pub const INSTRUCTIONS: &str = "porchr context board: the place that collects this session's key context (what was decided, what the user has to decide, \
what is left to do, what was learned). The user sees the board in a pane next to the conversation, and choosing an item jumps to the place in the \
conversation where it was written. However long the conversation gets, the board alone should be enough.
- Sections (kind): decision = decided with the user, question = for the user to decide (asked or to be asked), todo = remaining work, \
note = a fact worth knowing later. The user can add sections (\"user sections\" below; sections added later show up in board_read). \
For a user section, put its name in kind. Do not create new sections
- When to write: when something is decided, decision; when you ask the user to decide something, question; when work remains, todo; \
when you learn an important fact, note. When a question is decided, change its kind to decision with board_update and rewrite the text as what was decided. \
Mark finished todos done=true
- Only important things, one short line each. Write items in the language of the conversation with the user. Put longer text in detail. \
Do not record minor progress (use TodoWrite for task lists within a turn)
- After resuming or compacting, or whenever you are unsure what the board holds, read it first with board_read. The user edits the board too
- Tools: mcp__porchr__board_read, mcp__porchr__board_add, mcp__porchr__board_update, mcp__porchr__board_remove (they never ask for permission)";

fn kind_schema() -> Value {
    json!({
        "type": "string",
        "description": "decision = decided, question = for the user to decide, todo = to do, note = learned, or the name of a user section (shown by board_read)"
    })
}

/// 사용자 칸 이름들
fn custom_names(sections: &[BoardSection]) -> Vec<String> {
    sections.iter().filter(|s| s.kind.is_custom()).map(|s| s.kind.name().to_string()).collect()
}

/// 안내 글: 고정 글 + 사용자 칸 (claude를 띄울 때의 칸, ADR-0021)
pub fn instructions(sections: &[BoardSection]) -> String {
    let custom: Vec<String> = sections
        .iter()
        .filter(|s| s.kind.is_custom())
        .map(|s| match &s.desc {
            Some(d) => format!("  - {} = {d}", s.kind.name()),
            None => format!("  - {}", s.kind.name()),
        })
        .collect();
    if custom.is_empty() {
        return INSTRUCTIONS.to_string();
    }
    format!(
        "{INSTRUCTIONS}\n- User sections (put the name in kind as is). Write things that fit a user section there rather than in note or decision (move earlier note items there with board_update too):\n{}",
        custom.join("\n")
    )
}

/// `tools/list`의 도구 정의
pub fn tool_defs() -> Value {
    json!([
        {
            "name": "board_read",
            "description": "Read the whole context board (item ids, sections, done marks, details).",
            "inputSchema": {"type": "object", "properties": {}},
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "board_add",
            "description": "Add one item to the context board. The current place in the conversation becomes the item's original message. Returns the new item id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": kind_schema(),
                    "text": {"type": "string", "description": "one short line, in the language of the conversation"},
                    "detail": {"type": "string", "description": "details (optional, may span several lines)"}
                },
                "required": ["kind", "text"]
            }
        },
        {
            "name": "board_update",
            "description": "Change a context board item. Only the given fields change. When a question is decided, set kind to decision and text to what was decided; mark finished todos done=true.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "item id (e.g. b3)"},
                    "kind": kind_schema(),
                    "text": {"type": "string"},
                    "detail": {"type": "string", "description": "an empty string removes the details"},
                    "done": {"type": "boolean"}
                },
                "required": ["id"]
            }
        },
        {
            "name": "board_remove",
            "description": "Remove a context board item (written by mistake or no longer true).",
            "inputSchema": {
                "type": "object",
                "properties": {"id": {"type": "string", "description": "item id (e.g. b3)"}},
                "required": ["id"]
            }
        }
    ])
}

/// `agent_launch`에 남길 도구 이름·설명·입력 모양 (`tools/list`와 같은 것, ADR-0023)
pub fn launch_tools() -> Vec<porchr_proto::LaunchMcpTool> {
    tool_defs()
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| porchr_proto::LaunchMcpTool {
            name: t["name"].as_str().unwrap_or_default().to_string(),
            description: t["description"].as_str().unwrap_or_default().to_string(),
            input_schema: t.get("inputSchema").cloned(),
        })
        .collect()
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
    /// 이 서버를 띄운 에이전트 프로세스의 실행 id (`--launch`). 보드 요청마다 싣는다
    launch: Option<String>,
    core: C,
    /// 이 프로세스가 도구 결과로 알린 사용자 칸 (board_read·도구 결과의 덧붙임). 처음 보드 도구 결과에 사용자 칸을 다 알리고,
    /// 그 뒤에 생긴 칸은 다음 결과에 한 번 덧붙인다. 안내 글은 믿지 않는다: `--resume`이면 Claude는 대화를 처음 시작할 때의
    /// 안내 글을 본다 (코어를 다시 띄워 새 안내 글을 줘도, 실제 claude 2.1.318로 확인 2026-11-05)
    announced: Vec<String>,
    /// 처음 알리기를 했나
    told: bool,
    /// 코어가 답에 실어 준 세션 (보드가 있는 세션). `/clear`로 바뀌면 새 대화다: 사용자 칸 알리기를 처음부터 (검토 R5, ADR-0033)
    seen_session: Option<String>,
}

fn tool_text(text: impl Into<String>, is_error: bool) -> Value {
    let mut v = json!({"content": [{"type": "text", "text": text.into()}]});
    if is_error {
        v["isError"] = json!(true);
    }
    v
}

/// 칸: 기본 넷의 이름·제목이거나 사용자 칸 이름 (있는 칸인지는 코어가 본다: 없으면 칸 목록과 함께 오류)
fn kind_arg(args: &Value) -> Result<Option<BoardKind>, String> {
    match args.get("kind").and_then(Value::as_str) {
        None => Ok(None),
        Some(k) if k.trim().is_empty() => Err("kind is empty (decision, question, todo, note, or the name of a user section)".into()),
        Some(k) => Ok(Some(BoardKind::from_name(k))),
    }
}

fn str_arg(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(String::from)
}

impl<C: CoreCall> McpServer<C> {
    pub fn new(session: String, core: C) -> Self {
        Self { session, launch: None, core, announced: vec![], told: false, seen_session: None }
    }

    pub fn with_launch(mut self, launch: Option<String>) -> Self {
        self.launch = launch;
        self
    }

    /// 코어에 묻는다: 실행 id를 싣는다. 답의 세션이 바뀌었으면(`/clear` 뒤 새 대화) 알린 사용자 칸을 잊는다
    async fn core_call(&mut self, method: &str, mut params: Value) -> Result<Value> {
        if let Some(l) = &self.launch {
            params["launchId"] = json!(l);
        }
        let v = self.core.call(method, params).await?;
        if let Some(sid) = v.get("sessionId").and_then(Value::as_str) {
            if self.seen_session.as_deref() != Some(sid) {
                if self.seen_session.is_some() {
                    self.announced.clear();
                    self.told = false;
                }
                self.seen_session = Some(sid.to_string());
            }
        }
        Ok(v)
    }

    /// 받은 메시지 하나를 다룬다. 답할 것이 있으면 답 (알림·응답에는 답하지 않는다)
    pub async fn handle(&mut self, msg: &Value) -> Option<Value> {
        let id = msg.get("id").cloned()?;
        let method = msg.get("method").and_then(Value::as_str)?;
        let result = match method {
            "initialize" => {
                // 안내 글에 사용자 칸을 넣는다. 코어에 묻지 못하면 기본 안내 글
                let sid = self.session.clone();
                let sections = match self.core_call(method::BOARD_GET, json!({"sessionId": sid})).await {
                    Ok(v) => serde_json::from_value::<BoardResult>(v).map(|r| r.board.sections()).unwrap_or_default(),
                    Err(_) => vec![],
                };
                Ok(initialize(&msg["params"], &instructions(&sections)))
            }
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
            Ok(text) => {
                // 세션 중에 더한 칸은 안내 글에 없다 (claude를 띄울 때 정해진다, ADR-0021). 다음 보드 도구 결과에 한 번 알린다
                let note = if name == "board_read" { None } else { self.new_sections_note().await };
                tool_text(note.map(|n| format!("{text}\n{n}")).unwrap_or(text), false)
            }
            Err(e) => tool_text(e, true),
        }
    }

    async fn run_tool(&mut self, name: &str, args: &Value, tool_call_id: Option<String>) -> Result<String, String> {
        let sid = self.session.clone();
        let item_of = |v: Value| serde_json::from_value::<BoardItemResult>(v).map(|r| r.item).map_err(|e| format!("unexpected answer from the porchr core: {e}"));
        match name {
            "board_read" => {
                let v = self.rpc(method::BOARD_GET, json!({"sessionId": sid, "by": "agent"})).await?;
                let r: BoardResult = serde_json::from_value(v).map_err(|e| format!("unexpected answer from the porchr core: {e}"))?;
                // board_read는 칸 목록을 보여 준다
                self.announced = custom_names(&r.board.sections());
                self.told = true;
                Ok(crate::board::text_in(&r.board, false, porchr_proto::Lang::En))
            }
            "board_add" => {
                let kind = kind_arg(args)?.ok_or("kind is missing (decision, question, todo, note, or the name of a user section)")?;
                let text = str_arg(args, "text").ok_or("text is missing")?;
                let mut p = json!({"sessionId": sid, "kind": kind.name(), "text": text, "by": "agent"});
                if let Some(d) = str_arg(args, "detail") {
                    p["detail"] = json!(d);
                }
                if let Some(t) = tool_call_id {
                    p["toolCallId"] = json!(t);
                }
                let item = item_of(self.rpc(method::BOARD_ADD, p).await?)?;
                Ok(format!("added: {} ({})", item.id, item.kind.name()))
            }
            "board_update" => {
                let id = str_arg(args, "id").ok_or("id is missing")?;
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
                Ok(format!("updated: {} ({}{})", item.id, item.kind.name(), if item.done { ", done" } else { "" }))
            }
            "board_remove" => {
                let id = str_arg(args, "id").ok_or("id is missing")?;
                let item = item_of(self.rpc(method::BOARD_REMOVE, json!({"sessionId": sid, "id": id, "by": "agent"})).await?)?;
                Ok(format!("removed: {}", item.id))
            }
            other => Err(format!("unknown tool: {other}")),
        }
    }

    /// 알리지 않은 사용자 칸이 생겼으면 덧붙일 글 (알린 것으로 적는다)
    async fn new_sections_note(&mut self) -> Option<String> {
        let sid = self.session.clone();
        let v = self.core_call(method::BOARD_GET, json!({"sessionId": sid})).await.ok()?;
        let sections = serde_json::from_value::<BoardResult>(v).ok()?.board.sections();
        let fresh: Vec<&BoardSection> = sections.iter().filter(|s| s.kind.is_custom() && !self.announced.iter().any(|a| a == s.kind.name())).collect();
        let first = !std::mem::replace(&mut self.told, true);
        if fresh.is_empty() {
            return None;
        }
        let list: Vec<String> = fresh
            .iter()
            .map(|s| match &s.desc {
                Some(d) => format!("{} = {d}", s.kind.name()),
                None => s.kind.name().to_string(),
            })
            .collect();
        self.announced = custom_names(&sections);
        Some(match first {
            true => format!("(User sections on the board: {}. For things that fit, put that name in kind instead of note or decision, and move items already written that fit with board_update)", list.join(", ")),
            false => format!("(The user added sections to the board: {}. Put that name in kind. Move items that fit with board_update)", list.join(", ")),
        })
    }

    async fn rpc(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.core_call(method, params).await.map_err(|e| format!("porchr core: {e:#}"))
    }
}

fn initialize(params: &Value, instructions: &str) -> Value {
    let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
    let version = PROTOCOL_VERSIONS.iter().find(|v| **v == asked).copied().unwrap_or(PROTOCOL_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {}},
        "serverInfo": {"name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION")},
        "instructions": instructions,
    })
}

/// 표준 입력·출력으로 MCP를 한다. 표준 입력이 닫히면 끝난다 (에이전트가 끝났다)
pub async fn serve_stdio(session: String, socket: PathBuf, launch: Option<String>) -> Result<()> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    // 이 프로세스가 내는 글은 모두 Claude에게 간다: 영어 하나 (코어 연결 오류 글까지)
    porchr_client::lang::set(porchr_proto::Lang::En);
    let mut server = McpServer::new(session, SocketCore::new(socket)).with_launch(launch);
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
        /// 답에 싣는 세션 (`/clear`로 바뀌는 것을 흉내 낸다)
        sid: String,
    }

    impl CoreCall for FakeCore {
        async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
            self.calls.push((method.to_string(), params.clone()));
            let item = BoardItem { id: "b7".into(), kind: BoardKind::Decision, text: "x".into(), detail: None, done: params["done"] == json!(true), seq: None, seq_session: None };
            match method {
                method::BOARD_GET => Ok(json!({"sessionId": self.sid, "path": "/p/board.md", "board": self.board})),
                method::BOARD_REMOVE if params["id"] == "b9" => anyhow::bail!("no such item on the board: b9 (code 1012)"),
                _ => Ok(json!({"sessionId": self.sid, "item": item})),
            }
        }
    }

    fn server() -> McpServer<FakeCore> {
        McpServer::new("s1".into(), FakeCore { calls: vec![], board: Board::default(), sid: "s1".into() })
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
        assert!(!r["result"]["instructions"].as_str().unwrap().contains("- User sections (put"), "사용자 칸이 없으면 기본 안내 글");
        // 사용자 칸이 있으면 안내 글에 이름과 설명 (initialize 때 코어에 묻는다)
        let mut b = Board { sections: BoardKind::ALL.into_iter().map(|k| BoardSection::builtin(k, porchr_proto::Lang::Ko)).collect(), ..Default::default() };
        b.sections.push(BoardSection { kind: BoardKind::Custom("요구사항".into()), title: "요구사항".into(), desc: Some("사용자가 요구한 것".into()), source: porchr_proto::SectionSource::Config });
        let mut s2 = McpServer::new("s1".into(), FakeCore { calls: vec![], board: b, sid: "s1".into() });
        let r = s2.handle(&json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}})).await.unwrap();
        assert!(r["result"]["instructions"].as_str().unwrap().ends_with("with board_update too):\n  - 요구사항 = 사용자가 요구한 것"), "{r}");
        assert_eq!(s2.core.calls[0].0, method::BOARD_GET);
        // 세션 중에 칸이 생기면 다음 보드 도구 결과에 한 번 덧붙인다
        let r = call(&mut s2, "board_add", json!({"kind": "note", "text": "x"}), json!({})).await;
        assert_eq!(
            r["content"][0]["text"],
            "added: b7 (decision)\n(User sections on the board: 요구사항 = 사용자가 요구한 것. For things that fit, put that name in kind instead of note or decision, and move items already written that fit with board_update)",
            "처음 보드 도구 결과에 사용자 칸을 다 알린다 (이어가기면 안내 글이 옛것이다)"
        );
        let r = call(&mut s2, "board_add", json!({"kind": "note", "text": "x"}), json!({})).await;
        assert_eq!(r["content"][0]["text"], "added: b7 (decision)", "알린 칸은 다시 알리지 않는다");
        s2.core.board.sections.push(BoardSection { kind: BoardKind::Custom("위험".into()), title: "위험".into(), desc: Some("깨질 것".into()), source: porchr_proto::SectionSource::Session });
        let r = call(&mut s2, "board_add", json!({"kind": "note", "text": "x"}), json!({})).await;
        assert_eq!(r["content"][0]["text"], "added: b7 (decision)\n(The user added sections to the board: 위험 = 깨질 것. Put that name in kind. Move items that fit with board_update)");
        let r = call(&mut s2, "board_add", json!({"kind": "note", "text": "x"}), json!({})).await;
        assert_eq!(r["content"][0]["text"], "added: b7 (decision)", "한 번만");
        // `/clear` 뒤: 코어가 다른 세션(새 대화)의 답을 준다 → 그 대화에는 사용자 칸을 처음부터 다시 알린다 (검토 R5)
        s2.core.sid = "s2".into();
        let r = call(&mut s2, "board_add", json!({"kind": "note", "text": "x"}), json!({})).await;
        assert!(r["content"][0]["text"].as_str().unwrap().contains("(User sections on the board: 요구사항 = 사용자가 요구한 것, 위험 = 깨질 것."), "{r}");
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

    /// `--launch`로 띄우면 모든 코어 요청에 실행 id를 싣는다: `/clear`로 프로세스가 새 세션에 넘어가면 코어가 그 세션으로 보낸다 (ADR-0033)
    #[tokio::test]
    async fn every_core_call_carries_the_launch_id() {
        let mut s = server().with_launch(Some("L1".into()));
        s.handle(&json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}})).await.unwrap();
        call(&mut s, "board_add", json!({"kind": "note", "text": "x"}), json!({})).await;
        call(&mut s, "board_read", json!({}), json!({})).await;
        call(&mut s, "board_remove", json!({"id": "b7"}), json!({})).await;
        assert!(s.core.calls.len() >= 4);
        for (m, p) in &s.core.calls {
            assert_eq!((p["sessionId"].as_str(), p["launchId"].as_str()), (Some("s1"), Some("L1")), "{m}: {p}");
        }
        let mut plain = server();
        call(&mut plain, "board_read", json!({}), json!({})).await;
        assert!(plain.core.calls[0].1.get("launchId").is_none(), "없으면 싣지 않는다");
    }

    #[tokio::test]
    async fn tools_call_the_core() {
        let mut s = server();
        let r = call(&mut s, "board_add", json!({"kind": "decision", "text": "시험은 pytest로", "detail": "왜"}), json!({"claudecode/toolUseId": "toolu_1"})).await;
        assert!(r.get("isError").is_none(), "{r}");
        assert_eq!(r["content"][0]["text"], "added: b7 (decision)");
        let (m, p) = &s.core.calls[0];
        assert_eq!(m, method::BOARD_ADD);
        assert_eq!(p, &json!({"sessionId": "s1", "kind": "decision", "text": "시험은 pytest로", "detail": "왜", "toolCallId": "toolu_1", "by": "agent"}));
        let r = call(&mut s, "board_update", json!({"id": "b7", "done": true, "kind": "todo"}), json!({"claudecode/toolUseId": "toolu_2"})).await;
        assert_eq!(r["content"][0]["text"], "updated: b7 (decision, done)");
        let update = s.core.calls.iter().rev().find(|(m, _)| m == method::BOARD_UPDATE).unwrap();
        assert_eq!(update.1, json!({"sessionId": "s1", "id": "b7", "kind": "todo", "done": true, "toolCallId": "toolu_2", "by": "agent"}));
        let r = call(&mut s, "board_read", json!({}), json!({})).await;
        assert_eq!(r["content"][0]["text"], "(the board is empty)\n");
        // 사용자 칸 이름은 그대로 코어에 넘긴다 (있는 칸인지는 코어가 본다). 칸 제목은 영어 이름으로
        let last_add = |s: &McpServer<FakeCore>| s.core.calls.iter().rev().find(|(m, _)| m == method::BOARD_ADD).unwrap().1.clone();
        call(&mut s, "board_add", json!({"kind": "요구사항", "text": "x"}), json!({})).await;
        assert_eq!(last_add(&s)["kind"], "요구사항");
        call(&mut s, "board_add", json!({"kind": "결정", "text": "x"}), json!({})).await;
        assert_eq!(last_add(&s)["kind"], "decision");
        // 잘못된 인자와 코어 오류는 도구 오류로
        let r = call(&mut s, "board_add", json!({"kind": " ", "text": "x"}), json!({})).await;
        assert_eq!(r["isError"], true);
        let r = call(&mut s, "board_add", json!({"kind": "note"}), json!({})).await;
        assert_eq!(r["isError"], true);
        let r = call(&mut s, "board_remove", json!({"id": "b9"}), json!({})).await;
        assert_eq!(r["isError"], true);
        assert!(r["content"][0]["text"].as_str().unwrap().contains("b9"));
        let r = call(&mut s, "nope", json!({}), json!({})).await;
        assert_eq!(r["isError"], true);
    }

    #[test]
    fn everything_claude_reads_is_english() {
        // 안내 글·도구 설명·입력 설명은 영어 하나 (ADR-0028 결정 4). 사용자 칸 이름·설명만 사용자 글 그대로
        let hangul = |s: &str| s.chars().any(|c| ('\u{ac00}'..='\u{d7a3}').contains(&c) || ('\u{3131}'..='\u{318e}').contains(&c));
        assert!(!hangul(INSTRUCTIONS));
        assert!(!hangul(&tool_defs().to_string()));
        assert!(INSTRUCTIONS.contains("Write items in the language of the conversation"), "항목은 대화의 언어로");
        for t in launch_tools() {
            assert!(!hangul(&t.description), "{}", t.name);
        }
    }
}
