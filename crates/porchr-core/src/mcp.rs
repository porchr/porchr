//! porchr MCP 서버: `porchr mcp --session <id> --socket <코어 소켓> [--launch <실행 id>] [--sub] [--no-board]`.
//! 요청마다 `launchId`(이 서버를 띄운 에이전트 프로세스의 실행 id)를 싣는다: `/clear`로 그 프로세스가 새 세션에 넘어가면 코어가
//! 그 세션으로 본다
//!
//! 코어가 에이전트를 띄울 때 `--mcp-config`로 붙인다 (stdio, 한 줄에 JSON-RPC 메시지 하나). 도구는 둘로 나뉜다:
//! - 맥락 보드 넷 (`board_*`): 코어 소켓의 `board.*`로 보드를 고친다. 도구 호출 id(`_meta."claudecode/toolUseId"`)를
//!   넘겨서 코어가 그 도구 호출 자리를 항목의 원래 메시지로 붙인다
//! - 세션 조율 넷 (`session_*`): 목록 · sub 띄우기(main만, sub에는 내놓지 않는다: `--sub`) · 보내기 · 기다리기
//! - 맥락 보드를 껐으면(설정 `[board] enabled = false` → `--no-board`) 보드 넷과 보드 안내 글이 없다. 불러도 보드를 고치지 않고 도구 오류다
//! - 흐름 넘기기 (`flow_handoff`): main만. 사용자의 문이 켜져 있으면 답이 올 때까지 코어에 짧게 나눠 묻고 진행 알림을 보낸다
//!
//! 요청은 같이 다룬다: 오래 기다리는 `session_wait`가 보드 도구를 막지 않는다. `notifications/cancelled`가 오면 그 요청을 멈추고
//! 답하지 않는다. `session_wait`는 코어에 짧게 나눠 묻고, 그 사이 요청에 `progressToken`이 있으면 진행 알림을 보낸다 (Claude Code는
//! stdio 서버가 30분 동안 답도 진행 알림도 없으면 끊는다. 2.1.322는 tools/call에 progressToken을 넣고 진행 알림마다 그 감시를 다시 건다).
//! 포트를 열지 않는다.

use anyhow::Result;
use porchr_client::client::Client;
use porchr_client::paths::Paths;
use porchr_proto::rpc::{method, BoardItemResult, BoardResult, FlowGetResult, FlowHandoffResult, HandoffStatus, MessageSendResult, MessageStatus, SessionResult, SpawnResult, TurnEnd, TurnResult, WaitResult};
use porchr_proto::{BoardKind, BoardSection, FlowTemplateStep, SessionInfo};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;

/// MCP 서버 이름. Claude에서 도구 이름은 `mcp__porchr__board_add` 같은 모양이 된다
pub const SERVER_NAME: &str = "porchr";

/// 맥락 보드 도구 (권한을 묻지 않게 넘긴다, porchr 자기 보드만 고치는 예외)
pub const TOOLS: [&str; 4] = ["board_read", "board_add", "board_update", "board_remove"];

/// 세션 조율 도구. sub에는 `session_spawn`이 없다
pub const SESSION_TOOLS: [&str; 4] = ["session_list", "session_spawn", "session_send", "session_wait"];

/// 권한을 묻지 않는 도구: 보드 넷과 읽기만 하는 목록·기다리기. 띄우기·보내기는 사용자의 권한 모드가 정한다
pub const ALLOWED_TOOLS: [&str; 6] = ["board_read", "board_add", "board_update", "board_remove", "session_list", "session_wait"];

/// 흐름 넘기기 도구 (main만)
pub const FLOW_TOOL: &str = "flow_handoff";

/// 권한을 묻지 않는 도구 (claude를 띄울 때): [`ALLOWED_TOOLS`]에, 사용자의 문이 켜져 있으면 main의 `flow_handoff`
/// (그 승인이 곧 사용자의 답이다. 문을 껐으면 사용자의 권한 모드를 따른다). 보드를 껐으면 보드 넷은 없다
pub fn allowed_tools(sub: bool, gate: bool, board: bool) -> Vec<&'static str> {
    let mut v: Vec<&'static str> = ALLOWED_TOOLS.into_iter().filter(|t| board || !TOOLS.contains(t)).collect();
    if !sub && gate {
        v.push(FLOW_TOOL);
    }
    v
}

/// 안내 글의 흐름 부분에 넣는 것: 흐름 틀(설정 `[flow] steps`, 없으면 비었다), 사용자의 문, 묻지 않는 넘기기의 상한(None: 상한 없음)
/// (claude를 띄울 때의 설정)
#[derive(Debug, Clone)]
pub struct FlowGuide {
    pub template: Vec<FlowTemplateStep>,
    pub gate: bool,
    /// 묻지 않는 넘기기의 상한 (None: 상한 없음)
    pub limit: Option<u32>,
}

impl FlowGuide {
    /// 코어에 묻지 못했을 때: 틀 없음, 문 켬
    pub fn fallback() -> Self {
        Self { template: vec![], gate: true, limit: Some(crate::flow::DEFAULT_STEPS_WITHOUT_ALLOW) }
    }
}

/// 보드를 끈 서버에 보드 도구를 부르면 (도구 목록에 없으니 보통은 오지 않는다)
const BOARD_OFF: &str = "The context board is turned off: the user turned it off in the porchr config ([board] enabled = false). Do not use the board tools.";

/// `session_wait`의 기본·가장 긴 기다림 (초). 한 번의 도구 호출이 이보다 길면 다시 부르게 한다
pub const WAIT_DEFAULT_SECS: u64 = 600;
pub const WAIT_MAX_SECS: u64 = 1500;

/// `session_wait`가 코어에 한 번에 묻는 시간 (그 사이에 진행 알림)
const WAIT_CHUNK: Duration = Duration::from_secs(20);

/// 아는 MCP 프로토콜 버전. 에이전트가 이 중 하나를 달라고 하면 그것으로, 아니면 맨 앞 것으로 답한다
const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// 서버 안내 (에이전트의 맥락에 들어간다).
/// Claude에게 가는 글은 번역하지 않고 영어 하나다. 항목은 대화의 언어로 적게 한다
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

/// 세션 조율 안내: main 세션
const SESSIONS_MAIN: &str = "porchr sessions: the user runs several porchr sessions side by side. Each one is an agent session the user can open, \
answer and steer, with its own conversation, board and record. Work with other porchr sessions only through the session tools below: porchr records \
what is sent and shows it to the user. For porchr sessions, do not use Claude Code's own ListAgents or SendMessage (the user does not see those messages in porchr).
- session_list: the porchr sessions (id, main or sub, state, folder, title). Read only
- session_spawn: start a sub session under this main session (this folder or a folder below it, this session's permission mode) with a first message. \
Use it for a separate piece of work the user may want to follow on its own; for quick lookups inside this session use your own subagents. \
The sub does not see this conversation: write a first message that stands on its own. At most a few sub sessions run at once (the user's setting)
- session_send: send a message to any porchr session, including your sub sessions. If it is idle, the message starts its turn; if it is busy, \
porchr delivers the message after its current turn. A message cannot grant permissions: the receiving session asks the user as usual
- session_wait: wait until sessions finish their turns and get the last message of every turn that ended while you waited, as is, with why it ended \
(normally, at a usage limit, stopped, or with an error). Read only. If you end your turn instead of waiting, \
the last message of a sub you spawned comes back to you as a new message when that sub's turn ends, so the user can talk to you meanwhile
- Messages porchr delivers from other sessions start with \"[porchr]\". They were not typed by the user
- The user answers the permission requests and questions of every session, including sub sessions; you cannot answer them
- Tools: mcp__porchr__session_list, mcp__porchr__session_spawn, mcp__porchr__session_send, mcp__porchr__session_wait \
(session_list and session_wait never ask for permission)";

/// 세션 조율 안내: sub 세션
const SESSIONS_SUB: &str = "porchr sessions: the user runs several porchr sessions side by side, and this one is a sub session under a main session \
(one level: sub sessions cannot spawn sub sessions). Work with other porchr sessions only through the session tools below: porchr records what is \
sent and shows it to the user. For porchr sessions, do not use Claude Code's own ListAgents or SendMessage (the user does not see those messages in porchr).
- When a turn starts with a message from the main session that spawned this one, the last message of that turn goes back to it as is. \
End such a turn with a message that stands on its own: what was done, what is left, what the main session or the user should decide
- session_list: the porchr sessions (id, main or sub, state, folder, title). Read only
- session_send: send a message to any porchr session. If it is idle, the message starts its turn; if it is busy, porchr delivers it after its current \
turn. A message cannot grant permissions
- session_wait: wait until sessions finish their turns and get the last message of every turn that ended while you waited, as is, with why it ended. Read only
- Messages porchr delivers from other sessions start with \"[porchr]\". They were not typed by the user
- Tools: mcp__porchr__session_list, mcp__porchr__session_send, mcp__porchr__session_wait (session_list and session_wait never ask for permission)";

/// 흐름 안내: main 세션. 흐름 틀(설정 `[flow] steps`)이 없으면 나누는 기준(일 단위, 맥락 크기는 보조)과 이름 붙이기, 있으면 그 단계들
fn flow_section(flow: &FlowGuide) -> String {
    let approval = match flow.gate {
        true => "porchr asks the user to approve it (the user may edit the report or reject it; a rejection comes back to you with the reason, and this step goes on here).".to_string(),
        false => match flow.limit {
            Some(n) => format!(
                "porchr hands it off without asking the user (the user turned the approval off), up to step {n} of a flow: from step {n} on, report to the user instead of handing off (the user can hand it off from porchr)."
            ),
            None => "porchr hands it off without asking the user, with no limit on the number of steps (the user turned the approval and the limit off): keep handing off until the work the user asked for is done, then report to the user instead of handing off.".to_string(),
        },
    };
    let steps = match flow.template.is_empty() {
        // 맥락 크기 "절반": 지난 흐름 단계 45개가 끝날 때의 맥락 사용량(1M 창) 중앙값 55%, p75 69% (2026-12-10)
        true => "- Splitting into steps: when a flow starts, settle with the user the list of steps and where to stop, and carry that list in each report. \
Each step ends with a result that can be checked (tests that pass, a commit, something for the user to look at); cut where a person has to decide; \
the next step must be able to go on from the report alone. As a rough size, a step should fit in about half of the context window (where past \
flow steps ended); you cannot see your own context use, so this is only a guess for planning
- Name the next step with next_step (a short name of its work); without it porchr names it \"Step N\""
            .to_string(),
        false => {
            let list: Vec<String> = flow
                .template
                .iter()
                .enumerate()
                .map(|(i, s)| match &s.desc {
                    Some(d) => format!("  {}. {}: {d}", i + 1, s.name),
                    None => format!("  {}. {}", i + 1, s.name),
                })
                .collect();
            format!("- The steps of the user's flow, in order (porchr names the next step from them; pass next_step to name it differently):\n{}", list.join("\n"))
        }
    };
    let ask = if flow.gate { "it never asks for permission: the user approves the handoff itself" } else { "it asks for permission as usual" };
    format!(
        "porchr flow: the user can split a large piece of work into steps, each step in a fresh main session (a new context). Call flow_handoff \
only when the user asks for it, or when this session is a flow step (its first message starts with \"[porchr] Flow handoff\") and the step is done; \
it hands the work to the next step with a report. Do not hand off ordinary work on your own. {approval} Once approved, porchr starts the next step as a new porchr \
session in this folder after your turn ends, and its first message is your report. The next session does not see this conversation, so the report must \
stand on its own: what was asked, what was decided and why, what was found, what is left, and where things are (files, sessions, commands). \
After the handoff is approved, end your turn without more work.
{steps}
- A message that starts with \"[porchr] Flow handoff\" is the report of the previous step. It was not typed by the user
- Tool: mcp__porchr__flow_handoff ({ask})"
    )
}

fn kind_schema() -> Value {
    json!({
        "type": "string",
        "description": "decision = decided, question = for the user to decide, todo = to do, note = learned, or the name of a user section (shown by board_read)"
    })
}

#[cfg(test)]
mod flow_guide_tests {
    use super::*;

    /// 흐름 부분: 틀이 없으면 나누는 기준, 있으면 그 단계들. 문을 껐으면 묻지 않는 넘기기의 상한. Claude Code는 서버 안내 글을 4096자에서
    /// 자른다: 보드를 끈 main의 안내 글(세션 조율 + 흐름)이 그 안에 든다
    #[test]
    fn the_flow_part_follows_the_settings() {
        let none = instructions(&[], false, &FlowGuide::fallback(), false);
        assert!(none.chars().count() < 4096, "{} 글자", none.chars().count());
        assert!(none.contains("- Splitting into steps:") && none.contains("porchr asks the user to approve it"), "{none}");
        let off = FlowGuide { template: vec![], gate: false, limit: Some(4) };
        let t = instructions(&[], false, &off, false);
        assert!(t.contains("without asking the user (the user turned the approval off), up to step 4 of a flow: from step 4 on, report to the user"), "{t}");
        assert!(t.contains("(it asks for permission as usual)"), "{t}");
        let unlimited = instructions(&[], false, &FlowGuide { template: vec![], gate: false, limit: None }, false);
        assert!(unlimited.contains("with no limit on the number of steps") && unlimited.contains("keep handing off until the work the user asked for is done"), "{unlimited}");
        assert!(unlimited.chars().count() < 4096, "{} 글자", unlimited.chars().count());
        let steps = FlowGuide { template: vec![FlowTemplateStep { name: "조사".into(), desc: Some("find".into()) }, FlowTemplateStep { name: "구현".into(), desc: None }], gate: true, limit: Some(2) };
        let t = instructions(&[], false, &steps, false);
        assert!(t.contains("- The steps of the user's flow, in order") && t.contains("  1. 조사: find\n  2. 구현\n") && !t.contains("Splitting into steps"), "{t}");
    }
}

/// 사용자 칸 이름들
fn custom_names(sections: &[BoardSection]) -> Vec<String> {
    sections.iter().filter(|s| s.kind.is_custom()).map(|s| s.kind.name().to_string()).collect()
}

/// 안내 글: 보드 고정 글 + 사용자 칸 (claude를 띄울 때의 칸) + 세션 조율 (main·sub) + 흐름 (main만).
/// 보드를 껐으면(`board = false`) 보드 부분 없이 세션 조율부터
pub fn instructions(sections: &[BoardSection], sub: bool, flow: &FlowGuide, board: bool) -> String {
    let sessions = match sub {
        true => SESSIONS_SUB.to_string(),
        false => format!("{SESSIONS_MAIN}\n\n{}", flow_section(flow)),
    };
    if !board {
        return sessions;
    }
    let custom: Vec<String> = sections
        .iter()
        .filter(|s| s.kind.is_custom())
        .map(|s| match &s.desc {
            Some(d) => format!("  - {} = {d}", s.kind.name()),
            None => format!("  - {}", s.kind.name()),
        })
        .collect();
    let board_text = match custom.is_empty() {
        true => INSTRUCTIONS.to_string(),
        false => format!(
            "{INSTRUCTIONS}\n- User sections (put the name in kind as is). Write things that fit a user section there rather than in note or decision (move earlier note items there with board_update too):\n{}",
            custom.join("\n")
        ),
    };
    format!("{board_text}\n\n{sessions}")
}

/// `tools/list`의 도구 정의. sub에는 `session_spawn`이 없다. 보드를 껐으면 보드 넷이 없다
pub fn tool_defs(sub: bool, board: bool) -> Value {
    let mut tools = vec![
        json!({
            "name": "board_read",
            "description": "Read the whole context board (item ids, sections, done marks, details).",
            "inputSchema": {"type": "object", "properties": {}},
            "annotations": {"readOnlyHint": true}
        }),
        json!({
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
        }),
        json!({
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
        }),
        json!({
            "name": "board_remove",
            "description": "Remove a context board item (written by mistake or no longer true).",
            "inputSchema": {
                "type": "object",
                "properties": {"id": {"type": "string", "description": "item id (e.g. b3)"}},
                "required": ["id"]
            }
        }),
        json!({
            "name": "session_list",
            "description": "List the porchr sessions: id, main or sub (and its main), state, folder, title. This session is marked.",
            "inputSchema": {"type": "object", "properties": {}},
            "annotations": {"readOnlyHint": true}
        }),
    ];
    if !sub {
        tools.push(json!({
            "name": "session_spawn",
            "description": "Start a sub session under this main session and send it its first message. It runs as its own porchr session that the user can open and steer, in this session's folder or a folder below it, with this session's permission mode. Returns its session id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "message": {"type": "string", "description": "the sub session's first message; it does not see this conversation, so make it stand on its own"},
                    "cwd": {"type": "string", "description": "folder for the sub session: this session's folder (default) or a folder below it; a relative path starts from this session's folder"}
                },
                "required": ["message"]
            }
        }));
    }
    tools.push(json!({
        "name": "session_send",
        "description": "Send a message to a porchr session. If it is idle, the message starts its turn; if it is busy, porchr delivers it after its current turn. It cannot grant permissions.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "session_id": {"type": "string", "description": "a session id from session_list (a unique prefix of 4 or more characters is enough)"},
                "message": {"type": "string"}
            },
            "required": ["session_id", "message"]
        }
    }));
    tools.push(json!({
        "name": "session_wait",
        "description": "Wait until porchr sessions finish their turns (and have no queued messages), then return the last message of every turn that ended while waiting (a session may do several turns in a row), as is, with why each ended.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "session_ids": {"type": "array", "items": {"type": "string"}, "description": "session ids to wait for"},
                "timeout_seconds": {"type": "integer", "description": format!("how long to wait (default {WAIT_DEFAULT_SECS}, at most {WAIT_MAX_SECS}); when it times out, call session_wait again to keep waiting")},
                "return_when": {"type": "string", "enum": ["all", "any"], "description": "all (default): when every session has finished; any: when one has"}
            },
            "required": ["session_ids"]
        },
        "annotations": {"readOnlyHint": true}
    }));
    if !sub {
        tools.push(json!({
            "name": FLOW_TOOL,
            "description": "Hand off this flow step to the next one: give a report for the next step. porchr writes it to the flow folder and, unless the user turned the approval off, asks the user to approve it (the user may edit or reject it). Once approved, porchr starts the next step after this turn ends, as a new main porchr session in this folder whose first message is the report. Main sessions only.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "report": {"type": "string", "description": "the report for the next step, in Markdown; the next session does not see this conversation, so make it stand on its own"},
                    "next_step": {"type": "string", "description": "name of the next step, a short name of its work (default: the next of the user's flow steps if the user set them, otherwise \"Step N\")"},
                    "step": {"type": "string", "description": "name of this step, only when this session is not in a flow yet (default: the first of the user's flow steps if set, otherwise \"Step 1\")"}
                },
                "required": ["report"]
            }
        }));
    }
    if !board {
        tools.retain(|t| !TOOLS.contains(&t["name"].as_str().unwrap_or_default()));
    }
    Value::Array(tools)
}

/// `agent_launch`에 남길 도구 이름·설명·입력 모양 (`tools/list`와 같은 것)
pub fn launch_tools(sub: bool, board: bool) -> Vec<porchr_proto::LaunchMcpTool> {
    tool_defs(sub, board)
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

/// 코어 RPC를 부르는 쪽 (시험에서는 가짜를 쓴다). 같이 부를 수 있다
pub trait CoreCall: Send + Sync + 'static {
    fn call(&self, method: &str, params: Value) -> impl std::future::Future<Output = Result<Value>> + Send;
}

/// 코어 소켓. 부를 때마다 붙는다 (요청마다 연결이 따로라 오래 기다리는 요청이 다른 요청을 막지 않는다. 코어가 다시 떠도 그대로 된다)
pub struct SocketCore {
    paths: Paths,
}

impl SocketCore {
    pub fn new(socket: PathBuf) -> Self {
        Self { paths: Paths { socket, state: PathBuf::new(), config: PathBuf::new(), data: PathBuf::new() } }
    }
}

impl CoreCall for SocketCore {
    async fn call(&self, method: &str, params: Value) -> Result<Value> {
        let mut c = Client::connect(&self.paths, false).await?;
        c.call(method, params).await
    }
}

/// 이 프로세스가 도구 결과로 알린 사용자 칸 (board_read·도구 결과의 덧붙임). 처음 보드 도구 결과에 사용자 칸을 다 알리고, 그 뒤에 생긴 칸은
/// 다음 결과에 한 번 덧붙인다. 안내 글은 믿지 않는다: `--resume`이면 Claude는 대화를 처음 시작할 때의 안내 글을 본다 (코어를 다시 띄워
/// 새 안내 글을 줘도, 실제 claude 2.1.318로 확인 2026-11-05)
#[derive(Default)]
struct Announce {
    announced: Vec<String>,
    /// 처음 알리기를 했나
    told: bool,
    /// 코어가 답에 실어 준 세션 (보드가 있는 세션). `/clear`로 바뀌면 새 대화다: 사용자 칸 알리기를 처음부터
    seen_session: Option<String>,
}

struct Inner<C> {
    session: String,
    /// 이 서버를 띄운 에이전트 프로세스의 실행 id (`--launch`). 코어 요청마다 싣는다
    launch: Option<String>,
    /// sub 세션의 서버 (`--sub`): `session_spawn`을 내놓지 않는다
    sub: bool,
    /// 맥락 보드를 주나 (`--no-board`면 아니다): 보드 도구·보드 안내 글이 없다
    board: bool,
    core: C,
    announce: Mutex<Announce>,
    wait_chunk: Duration,
}

/// 같이 다루려고 복사해 쓴다 (안은 하나)
pub struct McpServer<C> {
    inner: Arc<Inner<C>>,
}

impl<C> Clone for McpServer<C> {
    fn clone(&self) -> Self {
        Self { inner: self.inner.clone() }
    }
}

/// 서버가 먼저 보내는 알림 (진행 알림)
pub type Notify = mpsc::UnboundedSender<Value>;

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

fn unexpected(e: serde_json::Error) -> String {
    format!("unexpected answer from the porchr core: {e}")
}

impl<C: CoreCall> McpServer<C> {
    pub fn new(session: String, core: C) -> Self {
        Self::build(session, None, false, true, core)
    }

    pub fn build(session: String, launch: Option<String>, sub: bool, board: bool, core: C) -> Self {
        Self { inner: Arc::new(Inner { session, launch, sub, board, core, announce: Mutex::new(Announce::default()), wait_chunk: WAIT_CHUNK }) }
    }

    #[cfg(test)]
    fn with_wait_chunk(self, d: Duration) -> Self {
        let i = Arc::try_unwrap(self.inner).ok().expect("아직 나누지 않았다");
        Self { inner: Arc::new(Inner { wait_chunk: d, ..i }) }
    }

    pub fn core(&self) -> &C {
        &self.inner.core
    }

    /// 코어에 묻는다: 실행 id를 싣는다. 답의 세션이 바뀌었으면(`/clear` 뒤 새 대화) 알린 사용자 칸을 잊는다
    async fn core_call(&self, method: &str, mut params: Value) -> Result<Value> {
        if let Some(l) = &self.inner.launch {
            params["launchId"] = json!(l);
        }
        let v = self.inner.core.call(method, params).await?;
        if let Some(sid) = v.get("sessionId").and_then(Value::as_str).filter(|_| method.starts_with("board.")) {
            let mut a = self.inner.announce.lock().unwrap();
            if a.seen_session.as_deref() != Some(sid) {
                if a.seen_session.is_some() {
                    a.announced.clear();
                    a.told = false;
                }
                a.seen_session = Some(sid.to_string());
            }
        }
        Ok(v)
    }

    async fn rpc(&self, method: &str, params: Value) -> Result<Value, String> {
        self.core_call(method, params).await.map_err(|e| format!("porchr core: {e:#}"))
    }

    /// 받은 메시지 하나를 다룬다. 답할 것이 있으면 답 (알림·응답에는 답하지 않는다). `notify`: 진행 알림을 보낼 곳
    pub async fn handle(&self, msg: &Value, notify: &Notify) -> Option<Value> {
        let id = msg.get("id").cloned()?;
        let method = msg.get("method").and_then(Value::as_str)?;
        let result = match method {
            "initialize" => {
                // 안내 글에 사용자 칸을 넣는다. 코어에 묻지 못하면 기본 안내 글. 보드를 껐으면 묻지 않는다
                let sid = self.inner.session.clone();
                let sections = match self.inner.board {
                    false => vec![],
                    true => match self.core_call(method::BOARD_GET, json!({"sessionId": sid})).await {
                        Ok(v) => serde_json::from_value::<BoardResult>(v).map(|r| r.board.sections()).unwrap_or_default(),
                        Err(_) => vec![],
                    },
                };
                // 흐름 틀과 사용자의 문도 (main만 쓴다)
                let flow = match self.inner.sub {
                    true => FlowGuide::fallback(),
                    false => match self.core_call(method::FLOW_GET, json!({})).await.ok().and_then(|v| serde_json::from_value::<FlowGetResult>(v).ok()) {
                        // 옛 코어는 maxStepsWithoutAllow를 주지 않는다: 옛 maxSteps (0이면 그보다 옛 코어: 틀의 단계 수, 없으면 기본)
                        Some(r) => {
                            let old = || match r.max_steps {
                                0 if r.template.is_empty() => Some(crate::flow::DEFAULT_STEPS_WITHOUT_ALLOW),
                                0 => Some(r.template.len() as u32),
                                n => Some(n),
                            };
                            let limit = r.max_steps_without_allow.map_or_else(old, porchr_proto::StepLimit::steps);
                            FlowGuide { template: r.template, gate: r.gate, limit }
                        }
                        None => FlowGuide::fallback(),
                    },
                };
                Ok(initialize(&msg["params"], &instructions(&sections, self.inner.sub, &flow, self.inner.board)))
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tool_defs(self.inner.sub, self.inner.board)})),
            "tools/call" => Ok(self.call_tool(&msg["params"], notify).await),
            other => Err(json!({"code": -32601, "message": format!("Method not found: {other}")})),
        };
        Some(match result {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": e}),
        })
    }

    async fn call_tool(&self, params: &Value, notify: &Notify) -> Value {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
        let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
        let tool_call_id = params["_meta"].get("claudecode/toolUseId").and_then(Value::as_str).map(String::from);
        if name == FLOW_TOOL {
            let progress = params["_meta"].get("progressToken").cloned();
            return match self.handoff(&args, progress, notify).await {
                Ok(text) => tool_text(text, false),
                Err(e) => tool_text(e, true),
            };
        }
        if name.starts_with("session_") {
            let progress = params["_meta"].get("progressToken").cloned();
            return match self.run_session_tool(name, &args, progress, notify).await {
                Ok(text) => tool_text(text, false),
                Err(e) => tool_text(e, true),
            };
        }
        if !self.inner.board && TOOLS.contains(&name) {
            return tool_text(BOARD_OFF, true);
        }
        match self.run_tool(name, &args, tool_call_id).await {
            Ok(text) => {
                // 세션 중에 더한 칸은 안내 글에 없다 (claude를 띄울 때 정해진다). 다음 보드 도구 결과에 한 번 알린다
                let note = if name == "board_read" { None } else { self.new_sections_note().await };
                tool_text(note.map(|n| format!("{text}\n{n}")).unwrap_or(text), false)
            }
            Err(e) => tool_text(e, true),
        }
    }

    async fn run_tool(&self, name: &str, args: &Value, tool_call_id: Option<String>) -> Result<String, String> {
        let sid = self.inner.session.clone();
        let item_of = |v: Value| serde_json::from_value::<BoardItemResult>(v).map(|r| r.item).map_err(unexpected);
        match name {
            "board_read" => {
                let v = self.rpc(method::BOARD_GET, json!({"sessionId": sid, "by": "agent"})).await?;
                let r: BoardResult = serde_json::from_value(v).map_err(unexpected)?;
                // board_read는 칸 목록을 보여 준다
                {
                    let mut a = self.inner.announce.lock().unwrap();
                    a.announced = custom_names(&r.board.sections());
                    a.told = true;
                }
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
    async fn new_sections_note(&self) -> Option<String> {
        let sid = self.inner.session.clone();
        let v = self.core_call(method::BOARD_GET, json!({"sessionId": sid})).await.ok()?;
        let sections = serde_json::from_value::<BoardResult>(v).ok()?.board.sections();
        let mut a = self.inner.announce.lock().unwrap();
        let fresh: Vec<&BoardSection> = sections.iter().filter(|s| s.kind.is_custom() && !a.announced.iter().any(|x| x == s.kind.name())).collect();
        let first = !std::mem::replace(&mut a.told, true);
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
        a.announced = custom_names(&sections);
        Some(match first {
            true => format!("(User sections on the board: {}. For things that fit, put that name in kind instead of note or decision, and move items already written that fit with board_update)", list.join(", ")),
            false => format!("(The user added sections to the board: {}. Put that name in kind. Move items that fit with board_update)", list.join(", ")),
        })
    }

    // ── 세션 조율 ───────────────────────────────

    async fn run_session_tool(&self, name: &str, args: &Value, progress: Option<Value>, notify: &Notify) -> Result<String, String> {
        let sid = self.inner.session.clone();
        match name {
            "session_list" => {
                let me = self.whoami().await;
                let list: Vec<SessionInfo> = serde_json::from_value(self.rpc(method::SESSION_LIST, json!({})).await?).map_err(unexpected)?;
                Ok(list_text(&list, me.as_deref().unwrap_or(&sid)))
            }
            "session_spawn" if self.inner.sub => Err("this is a sub session: only main sessions can spawn sub sessions (one level)".into()),
            "session_spawn" => {
                let message = str_arg(args, "message").filter(|m| !m.trim().is_empty()).ok_or("message is missing")?;
                let mut p = json!({"parentSessionId": sid, "text": message});
                if let Some(c) = str_arg(args, "cwd") {
                    p["cwd"] = json!(c);
                }
                let r: SpawnResult = serde_json::from_value(self.rpc(method::SESSION_SPAWN, p).await?).map_err(unexpected)?;
                let mode = r.session.permission_mode.as_deref().unwrap_or("the agent's own settings");
                let how = match r.message.status {
                    MessageStatus::Delivered => "It started working on your message.",
                    _ => "Your message is waiting in its inbox.",
                };
                Ok(format!(
                    "spawned sub session {} in {} (permission mode: {mode}). {how} Get its result with session_wait, or end your turn: its last message comes to you when its turn ends.",
                    r.session.session_id, r.session.cwd
                ))
            }
            "session_send" => {
                let to = str_arg(args, "session_id").filter(|s| !s.trim().is_empty()).ok_or("session_id is missing")?;
                let message = str_arg(args, "message").filter(|m| !m.trim().is_empty()).ok_or("message is missing")?;
                let r: MessageSendResult =
                    serde_json::from_value(self.rpc(method::SESSION_MESSAGE_SEND, json!({"sessionId": to, "text": message, "fromSessionId": sid})).await?).map_err(unexpected)?;
                Ok(match r.status {
                    MessageStatus::Delivered => format!("delivered to session {}: it started a turn with your message.", r.session_id),
                    MessageStatus::Queued => format!(
                        "queued for session {}: it is in a turn, porchr delivers your message after it ({} message(s) ahead).",
                        r.session_id, r.ahead
                    ),
                    MessageStatus::Held => format!(
                        "held for session {}: it runs in bypass mode, so porchr delivers your message only after the user allows it.",
                        r.session_id
                    ),
                    MessageStatus::Unknown => format!("sent to session {}.", r.session_id),
                })
            }
            "session_wait" => {
                let ids: Vec<String> = args.get("session_ids").and_then(Value::as_array).into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect();
                if ids.is_empty() {
                    return Err("session_ids is missing (an array of session ids)".into());
                }
                let any = match args.get("return_when").and_then(Value::as_str) {
                    None | Some("all") => false,
                    Some("any") => true,
                    Some(other) => return Err(format!("return_when must be all or any, not {other}")),
                };
                let secs = args.get("timeout_seconds").and_then(Value::as_u64).unwrap_or(WAIT_DEFAULT_SECS).min(WAIT_MAX_SECS);
                self.wait(&ids, Duration::from_secs(secs), any, progress, notify).await
            }
            other => Err(format!("unknown tool: {other}")),
        }
    }

    // ── 흐름 ────────────────────────────────────

    /// `flow_handoff`: 넘기기를 청하고, 사용자의 답을 기다리는 동안 코어에 짧게 나눠 묻고 진행 알림을 보낸다 (답이 올 때까지)
    async fn handoff(&self, args: &Value, progress: Option<Value>, notify: &Notify) -> Result<String, String> {
        if self.inner.sub {
            return Err("this is a sub session: only main sessions hand off flow steps".into());
        }
        let report = str_arg(args, "report").filter(|r| !r.trim().is_empty()).ok_or("report is missing")?;
        let mut p = json!({"sessionId": self.inner.session, "report": report, "agent": true});
        for (arg, key) in [("next_step", "nextStep"), ("step", "step")] {
            if let Some(v) = str_arg(args, arg).filter(|v| !v.trim().is_empty()) {
                p[key] = json!(v);
            }
        }
        let mut r: FlowHandoffResult = serde_json::from_value(self.rpc(method::FLOW_HANDOFF, p).await?).map_err(unexpected)?;
        let gated = r.status == HandoffStatus::Awaiting;
        let start = tokio::time::Instant::now();
        while r.status == HandoffStatus::Awaiting {
            if let Some(token) = &progress {
                let _ = notify.send(json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {"progressToken": token, "progress": start.elapsed().as_secs(), "message": "waiting for the user to approve the handoff"}}));
            }
            let p = json!({"sessionId": self.inner.session, "handoffId": r.handoff_id, "timeoutMs": self.inner.wait_chunk.as_millis() as u64});
            r = serde_json::from_value(self.rpc(method::FLOW_WAIT, p).await?).map_err(unexpected)?;
        }
        Ok(handoff_text(&r, gated))
    }

    /// 이 서버의 에이전트 프로세스가 지금 붙은 세션 (`/clear`로 바뀌었을 수 있다). 보드 읽기의 답에 실린 세션
    async fn whoami(&self) -> Option<String> {
        let v = self.core_call(method::BOARD_GET, json!({"sessionId": self.inner.session, "by": "agent"})).await.ok()?;
        v.get("sessionId").and_then(Value::as_str).map(String::from)
    }

    /// 코어에 짧게 나눠 기다리고, 그 사이 진행 알림을 보낸다 (요청에 progressToken이 있을 때)
    async fn wait(&self, ids: &[String], total: Duration, any: bool, progress: Option<Value>, notify: &Notify) -> Result<String, String> {
        let start = tokio::time::Instant::now();
        // 기다리기를 시작한 시각: 나눠 물어도 처음 시각 뒤에 끝난 턴을 모두 받는다
        let since_ms = crate::now_ms();
        loop {
            let left = total.saturating_sub(start.elapsed());
            let chunk = left.min(self.inner.wait_chunk);
            // 마지막 조각이면 끝나지 않았어도 결과를 돌려준다: 그때만 끝난 세션의 보고를 우편함에서 빼게 한다
            let last = left <= chunk;
            let p = json!({"sessionIds": ids, "timeoutMs": chunk.as_millis() as u64, "any": any, "fromSessionId": self.inner.session, "consume": last, "sinceMs": since_ms});
            let r: WaitResult = serde_json::from_value(self.rpc(method::SESSION_WAIT, p).await?).map_err(unexpected)?;
            if r.done || last {
                return Ok(wait_text(&r, total));
            }
            if let Some(token) = &progress {
                let running = r.results.iter().filter(|x| !x.settled()).count();
                let msg = format!("waiting for {running} of {} porchr session(s)", r.results.len());
                let _ = notify.send(json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {"progressToken": token, "progress": start.elapsed().as_secs(), "message": msg}}));
            }
        }
    }
}

/// `session_list`의 글: main 다음에 그 sub (만든 차례)
fn list_text(list: &[SessionInfo], me: &str) -> String {
    let line = |i: &SessionInfo, indent: &str| {
        let role = match &i.parent_session_id {
            Some(p) => format!("sub of {}", &p[..p.len().min(8)]),
            None => "main".into(),
        };
        let mut extra = vec![];
        if i.queued_messages > 0 {
            extra.push(format!("{} queued", i.queued_messages));
        }
        if i.waiting() > 0 {
            extra.push(format!("{} waiting for the user", i.waiting()));
        }
        if i.session_id == me {
            extra.push("this session".into());
        }
        let title = i.title.as_deref().map(|t| format!(" \"{t}\"")).unwrap_or_default();
        let extra = if extra.is_empty() { String::new() } else { format!(" ({})", extra.join(", ")) };
        format!("{indent}- {} {role}, {}, {}{title}{extra}", i.session_id, i.state.name(), i.cwd)
    };
    let mut sorted: Vec<&SessionInfo> = list.iter().collect();
    sorted.sort_by_key(|i| i.created_ts);
    let mains: Vec<&SessionInfo> = sorted.iter().copied().filter(|i| i.parent_session_id.as_ref().is_none_or(|p| !list.iter().any(|x| &x.session_id == p))).collect();
    let mut out = format!("porchr sessions ({}). This session: {me}.\n", list.len());
    for m in mains {
        out.push_str(&line(m, ""));
        out.push('\n');
        for s in sorted.iter().filter(|s| s.parent_session_id.as_deref() == Some(m.session_id.as_str())) {
            out.push_str(&line(s, "  "));
            out.push('\n');
        }
    }
    out
}

/// `session_wait`의 글: 세션마다 지금 상태와 마지막 턴 (마지막 글은 그대로)
fn wait_text(r: &WaitResult, total: Duration) -> String {
    let settled = r.results.iter().filter(|x| x.settled()).count();
    let mut out = match r.done {
        true => format!("{settled} of {} session(s) finished their turns.\n", r.results.len()),
        false => format!(
            "timed out after {}s: {settled} of {} session(s) finished their turns. Call session_wait again to keep waiting.\n",
            total.as_secs(),
            r.results.len()
        ),
    };
    for x in &r.results {
        out.push('\n');
        out.push_str(&result_text(x));
    }
    out
}

fn result_text(x: &SessionResult) -> String {
    let role = if x.parent_session_id.is_some() { "sub" } else { "main" };
    let title = x.title.as_deref().map(|t| format!(", \"{t}\"")).unwrap_or_default();
    let mut now = vec![];
    if x.state.in_turn() {
        now.push(format!("still in a turn ({})", x.state.name()));
    }
    if x.queued_messages > 0 {
        now.push(format!("{} message(s) waiting in its inbox", x.queued_messages));
    }
    if x.waiting > 0 {
        now.push(format!("waiting for the user's answer ({})", x.waiting));
    }
    let now = if now.is_empty() { String::new() } else { format!(" Now: {}.", now.join(", ")) };
    let head = format!("session {} ({role}{title})", x.session_id);
    let text = |t: &TurnResult| t.text.clone().unwrap_or_else(|| "(it ended without a message)".into());
    match (x.turns.as_slice(), &x.last_turn) {
        ([], None) => format!("{head}: no turn has ended yet.{now}\n"),
        // 기다리는 동안 끝난 턴이 없다: 그 앞에 끝난 마지막 턴
        ([], Some(t)) => {
            // (옛 코어는 turns를 주지 않는다: 기다리는 동안 끝났는지 말하지 않는다)
            let which = if x.settled() { "its last turn ended" } else { "its previous turn ended" };
            format!("{head}: {which} {}.{now} Its last message, as is:\n{}\n", ended(t), text(t))
        }
        ([t], _) => format!("{head}: its turn ended {}.{now} Its last message, as is:\n{}\n", ended(t), text(t)),
        (turns, _) => {
            let n = turns.len();
            let mut out = format!("{head}: {n} turns ended.{now}\n");
            for (i, t) in turns.iter().enumerate() {
                out.push_str(&format!("[turn {} of {n}] it ended {}. Its last message, as is:\n{}\n", i + 1, ended(t), text(t)));
            }
            out
        }
    }
}

/// 턴이 끝난 까닭 (porchr가 나눈 것과 CLI의 stop reason). 옛 코어는 `end`를 주지 않는다(기본 normal): stop reason·오류로 가른다
fn ended(t: &TurnResult) -> String {
    let stop = &t.stop_reason;
    match t.end {
        TurnEnd::UsageLimit => format!("at a usage limit ({stop})"),
        TurnEnd::Cancelled => format!("because it was stopped ({stop})"),
        _ if stop == "cancelled" => format!("because it was stopped ({stop})"),
        TurnEnd::Error | TurnEnd::Unknown => format!("with an error ({stop})"),
        TurnEnd::Normal if t.is_error => format!("with an error ({stop})"),
        TurnEnd::Normal => format!("normally ({stop})"),
    }
}

/// `flow_handoff`의 글 (영어). `gated`: 사용자의 답을 기다렸다
fn handoff_text(r: &FlowHandoffResult, gated: bool) -> String {
    let next = format!("step {} \"{}\"", r.next.index, r.next.name);
    match r.status {
        HandoffStatus::Approved | HandoffStatus::Done => {
            let who = match (gated, r.edited) {
                (true, true) => "The user edited your report and approved the handoff.",
                (true, false) => "The user approved the handoff.",
                (false, _) => "Handed off (the user turned the approval off).",
            };
            let when = match &r.next_session_id {
                Some(id) => format!("porchr started {next} in a new porchr session {id} in this folder"),
                None => format!("When this turn ends, porchr starts {next} in a new porchr session in this folder"),
            };
            format!("{who} {when}, with the report as its first message (saved at {}). Do not continue the work here: end your turn now with a short note to the user.", r.report_path)
        }
        HandoffStatus::Rejected => {
            let why = r.message.as_deref().map(|m| format!(" The user said: {m}")).unwrap_or_default();
            format!("The user rejected the handoff to {next}.{why} This step goes on in this session: carry on with the user (hand off again only when the step is done, or when the user asks).")
        }
        HandoffStatus::Withdrawn => "The handoff was closed before the user answered (the turn ended, or porchr restarted). Nothing was handed off.".into(),
        HandoffStatus::Awaiting | HandoffStatus::Unknown => format!("The handoff to {next} is {:?}.", r.status),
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

/// 줄 단위 MCP: 요청마다 따로 다루고(같이 돈다), 답과 진행 알림은 한 곳에서 쓴다. `notifications/cancelled`면 그 요청을 멈추고 답하지
/// 않는다. 읽는 쪽이 닫히면(에이전트가 끝났다) 도는 요청을 멈추고 끝난다
pub async fn serve<C, R, W>(server: McpServer<C>, rd: R, mut wr: W) -> Result<()>
where
    C: CoreCall,
    R: tokio::io::AsyncBufRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        while let Some(v) = rx.recv().await {
            let mut s = v.to_string();
            s.push('\n');
            if wr.write_all(s.as_bytes()).await.is_err() || wr.flush().await.is_err() {
                break;
            }
        }
    });
    let running: Arc<Mutex<HashMap<String, tokio::task::AbortHandle>>> = Arc::default();
    let mut lines = rd.lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let msg = match serde_json::from_str::<Value>(&line) {
            Ok(m) => m,
            Err(e) => {
                let _ = tx.send(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("Parse error: {e}")}}));
                continue;
            }
        };
        if msg.get("method").and_then(Value::as_str) == Some("notifications/cancelled") {
            let key = msg["params"]["requestId"].to_string();
            if let Some(h) = running.lock().unwrap().remove(&key) {
                h.abort();
            }
            continue;
        }
        let Some(id) = msg.get("id").filter(|_| msg.get("method").is_some()).cloned() else { continue };
        let key = id.to_string();
        let (server, tx2, running2, key2) = (server.clone(), tx.clone(), running.clone(), key.clone());
        // 띄우고 적기까지 잠금을 쥔다: 바로 끝난 요청도 적힌 뒤에야 답한다 (답하기 전에 목록에서 지운다)
        let mut r = running.lock().unwrap();
        let task = tokio::spawn(async move {
            let reply = server.handle(&msg, &tx2).await;
            // 멈춘 요청에는 답하지 않는다 (지우기와 보내기를 같은 잠금 안에서)
            let mut r = running2.lock().unwrap();
            if r.remove(&key2).is_some() {
                if let Some(reply) = reply {
                    let _ = tx2.send(reply);
                }
            }
        });
        r.insert(key, task.abort_handle());
    }
    for (_, h) in running.lock().unwrap().drain() {
        h.abort();
    }
    drop(tx);
    let _ = writer.await;
    Ok(())
}

/// 표준 입력·출력으로 MCP를 한다. 표준 입력이 닫히면 끝난다 (에이전트가 끝났다)
pub async fn serve_stdio(session: String, socket: PathBuf, launch: Option<String>, sub: bool, board: bool) -> Result<()> {
    // 이 프로세스가 내는 글은 모두 Claude에게 간다: 영어 하나 (코어 연결 오류 글까지)
    porchr_client::lang::set(porchr_proto::Lang::En);
    let server = McpServer::build(session, launch, sub, board, SocketCore::new(socket));
    serve(server, tokio::io::BufReader::new(tokio::io::stdin()), tokio::io::stdout()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use porchr_proto::{Board, BoardItem};

    /// 받은 RPC를 적어 두고, 정해 둔 답을 낸다
    struct FakeCore {
        calls: Mutex<Vec<(String, Value)>>,
        board: Mutex<Board>,
        /// 답에 싣는 세션 (`/clear`로 바뀌는 것을 흉내 낸다)
        sid: Mutex<String>,
        /// `session.wait`의 답 차례 (비면 끝난 답). 열려 있으면 그 Notify가 올 때까지 막는다
        waits: Mutex<Vec<WaitResult>>,
        gate: Option<Arc<tokio::sync::Notify>>,
        /// `flow.handoff`·`flow.wait`의 답 차례 (비면 승인)
        flow: Mutex<Vec<Value>>,
    }

    impl FakeCore {
        fn new(board: Board) -> Self {
            Self { calls: Mutex::default(), board: Mutex::new(board), sid: Mutex::new("s1".into()), waits: Mutex::default(), gate: None, flow: Mutex::default() }
        }
        fn calls(&self) -> Vec<(String, Value)> {
            self.calls.lock().unwrap().clone()
        }
        fn last(&self, m: &str) -> Value {
            self.calls().into_iter().rev().find(|(x, _)| x == m).unwrap().1
        }
    }

    fn handoff(status: &str, message: Option<&str>) -> Value {
        json!({
            "handoffId": "h1", "flowId": "f1", "status": status, "from": {"index": 1, "name": "요청 파악", "sessionId": "s1"},
            "next": {"index": 2, "name": "분석"}, "reportPath": "/f/01-요청-파악.md", "message": message
        })
    }

    fn result(id: &str, state: porchr_proto::SessionState, text: Option<&str>) -> SessionResult {
        SessionResult {
            session_id: id.into(),
            state,
            title: Some("sub 하나".into()),
            cwd: "/w/a".into(),
            parent_session_id: Some("s1".into()),
            last_turn: text.map(|t| porchr_proto::rpc::TurnResult { turn_start_seq: 3, seq: 9, stop_reason: "end_turn".into(), is_error: false, end: Default::default(), text: Some(t.into()) }),
            turns: vec![],
            queued_messages: 0,
            waiting: 0,
        }
    }

    impl CoreCall for FakeCore {
        async fn call(&self, method: &str, params: Value) -> Result<Value> {
            self.calls.lock().unwrap().push((method.to_string(), params.clone()));
            let sid = self.sid.lock().unwrap().clone();
            let item = BoardItem { id: "b7".into(), kind: BoardKind::Decision, text: "x".into(), detail: None, done: params["done"] == json!(true), seq: None, seq_session: None };
            match method {
                method::BOARD_GET => Ok(json!({"sessionId": sid, "path": "/p/board.md", "board": *self.board.lock().unwrap()})),
                method::BOARD_REMOVE if params["id"] == "b9" => anyhow::bail!("no such item on the board: b9 (code 1012)"),
                method::SESSION_LIST => {
                    let info = |id: &str, parent: Option<&str>, created: u64| {
                        json!({"sessionId": id, "agent": "claude", "cwd": "/w", "state": "idle", "lastSeq": 0, "createdTs": created, "started": true, "parentSessionId": parent, "queuedMessages": if parent.is_some() { 1 } else { 0 }})
                    };
                    Ok(json!([info("sub-1", Some("s1"), 2), info("s1", None, 1), info("other", None, 3)]))
                }
                method::SESSION_MESSAGE_SEND => {
                    if params["sessionId"] == "nope" {
                        anyhow::bail!("porchr sessions do not accept messages from other sessions (code 1017)");
                    }
                    Ok(json!({"sessionId": "sub-1-full", "messageId": "m1", "status": params["text"].as_str().unwrap_or("delivered"), "ahead": 2}))
                }
                method::SESSION_SPAWN => Ok(json!({
                    "session": {"sessionId": "11111111-2222-3333-4444-555555555555", "agent": "claude", "cwd": "/w/a", "state": "running", "lastSeq": 1, "createdTs": 1, "started": true, "permissionMode": "auto", "parentSessionId": "s1"},
                    "message": {"sessionId": "11111111-2222-3333-4444-555555555555", "messageId": "m1", "status": "delivered", "ahead": 0}
                })),
                method::SESSION_WAIT => {
                    if let Some(g) = &self.gate {
                        g.notified().await;
                    }
                    let next = { let mut w = self.waits.lock().unwrap(); (!w.is_empty()).then(|| w.remove(0)) };
                    let r = next.unwrap_or(WaitResult { done: true, results: vec![result("sub-1", porchr_proto::SessionState::Idle, Some("결과: 42\n그대로"))] });
                    Ok(serde_json::to_value(r).unwrap())
                }
                method::FLOW_HANDOFF | method::FLOW_WAIT => {
                    let next = { let mut f = self.flow.lock().unwrap(); (!f.is_empty()).then(|| f.remove(0)) };
                    Ok(next.unwrap_or_else(|| handoff("approved", None)))
                }
                _ => Ok(json!({"sessionId": sid, "item": item})),
            }
        }
    }

    fn server() -> McpServer<FakeCore> {
        McpServer::new("s1".into(), FakeCore::new(Board::default()))
    }

    fn quiet() -> Notify {
        mpsc::unbounded_channel().0
    }

    async fn call(s: &McpServer<FakeCore>, name: &str, args: Value, meta: Value) -> Value {
        let msg = json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": name, "arguments": args, "_meta": meta}});
        s.handle(&msg, &quiet()).await.unwrap()["result"].clone()
    }

    fn text(r: &Value) -> &str {
        r["content"][0]["text"].as_str().unwrap()
    }

    #[tokio::test]
    async fn initialize_list_and_unknown() {
        let s = server();
        let q = quiet();
        let r = s.handle(&json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}), &q).await.unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(r["result"]["serverInfo"]["name"], "porchr");
        let ins = r["result"]["instructions"].as_str().unwrap();
        assert!(ins.contains("mcp__porchr__board_add") && ins.contains("mcp__porchr__session_spawn"), "보드와 세션 조율 안내");
        assert!(!ins.contains("- User sections (put"), "사용자 칸이 없으면 기본 안내 글");
        // 사용자 칸이 있으면 안내 글에 이름과 설명 (initialize 때 코어에 묻는다)
        let mut b = Board { sections: BoardKind::ALL.into_iter().map(|k| BoardSection::builtin(k, porchr_proto::Lang::Ko)).collect(), ..Default::default() };
        b.sections.push(BoardSection { kind: BoardKind::Custom("요구사항".into()), title: "요구사항".into(), desc: Some("사용자가 요구한 것".into()), source: porchr_proto::SectionSource::Config });
        let s2 = McpServer::new("s1".into(), FakeCore::new(b));
        let r = s2.handle(&json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}}), &q).await.unwrap();
        assert!(r["result"]["instructions"].as_str().unwrap().contains("with board_update too):\n  - 요구사항 = 사용자가 요구한 것\n\nporchr sessions:"), "{r}");
        assert_eq!(s2.core().calls()[0].0, method::BOARD_GET);
        // 세션 중에 칸이 생기면 다음 보드 도구 결과에 한 번 덧붙인다
        let r = call(&s2, "board_add", json!({"kind": "note", "text": "x"}), json!({})).await;
        assert_eq!(
            text(&r),
            "added: b7 (decision)\n(User sections on the board: 요구사항 = 사용자가 요구한 것. For things that fit, put that name in kind instead of note or decision, and move items already written that fit with board_update)",
            "처음 보드 도구 결과에 사용자 칸을 다 알린다 (이어가기면 안내 글이 옛것이다)"
        );
        let r = call(&s2, "board_add", json!({"kind": "note", "text": "x"}), json!({})).await;
        assert_eq!(text(&r), "added: b7 (decision)", "알린 칸은 다시 알리지 않는다");
        s2.core().board.lock().unwrap().sections.push(BoardSection { kind: BoardKind::Custom("위험".into()), title: "위험".into(), desc: Some("깨질 것".into()), source: porchr_proto::SectionSource::Session });
        let r = call(&s2, "board_add", json!({"kind": "note", "text": "x"}), json!({})).await;
        assert_eq!(text(&r), "added: b7 (decision)\n(The user added sections to the board: 위험 = 깨질 것. Put that name in kind. Move items that fit with board_update)");
        let r = call(&s2, "board_add", json!({"kind": "note", "text": "x"}), json!({})).await;
        assert_eq!(text(&r), "added: b7 (decision)", "한 번만");
        // `/clear` 뒤: 코어가 다른 세션(새 대화)의 답을 준다 → 그 대화에는 사용자 칸을 처음부터 다시 알린다
        *s2.core().sid.lock().unwrap() = "s2".into();
        let r = call(&s2, "board_add", json!({"kind": "note", "text": "x"}), json!({})).await;
        assert!(text(&r).contains("(User sections on the board: 요구사항 = 사용자가 요구한 것, 위험 = 깨질 것."), "{r}");
        let r = s.handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2099-01-01"}}), &q).await.unwrap();
        assert_eq!(r["result"]["protocolVersion"], PROTOCOL_VERSIONS[0], "모르는 버전이면 아는 가장 새 버전");
        assert!(s.handle(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}), &q).await.is_none(), "알림에는 답하지 않는다");
        let names = |s: &McpServer<FakeCore>| {
            let s = s.clone();
            async move {
                let r = s.handle(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}), &quiet()).await.unwrap();
                r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect::<Vec<_>>()
            }
        };
        assert_eq!(names(&s).await, [&TOOLS[..], &SESSION_TOOLS[..], &[FLOW_TOOL]].concat());
        assert!(ins.contains("porchr flow:") && ins.contains("mcp__porchr__flow_handoff (it never asks for permission"), "main 안내 글에 흐름 (코어에 묻지 못하면 틀 없음, 문 켬)");
        assert!(ins.contains("- Splitting into steps:") && ins.contains("about half of the context window") && ins.contains("porchr names it \"Step N\""), "틀이 없으면 나누는 기준과 이름: {ins}");
        assert!(!ins.contains("The steps of the user's flow"), "{ins}");
        // sub의 서버는 session_spawn·flow_handoff를 내놓지 않고, 안내 글도 sub 것
        let sub = McpServer::build("s1".into(), None, true, true, FakeCore::new(Board::default()));
        assert_eq!(names(&sub).await, ["board_read", "board_add", "board_update", "board_remove", "session_list", "session_send", "session_wait"]);
        let r = sub.handle(&json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}}), &q).await.unwrap();
        let ins = r["result"]["instructions"].as_str().unwrap();
        assert!(ins.contains("this one is a sub session") && !ins.contains("session_spawn:") && !ins.contains("porchr flow:"), "{ins}");
        let r = call(&sub, "session_spawn", json!({"message": "x"}), json!({})).await;
        assert_eq!(r["isError"], true, "sub에서 불러도 띄우지 않는다");
        assert!(!sub.core().calls().iter().any(|(m, _)| m == method::SESSION_SPAWN));
        // Claude Code는 initialize 전에 server/discover를 떠본다. 모른다고 답하면 initialize로 넘어간다
        let r = s.handle(&json!({"jsonrpc": "2.0", "id": "probe", "method": "server/discover", "params": {}}), &q).await.unwrap();
        assert_eq!(r["error"]["code"], -32601);
        assert_eq!(r["id"], "probe");
    }

    /// `--launch`로 띄우면 모든 코어 요청에 실행 id를 싣는다: `/clear`로 프로세스가 새 세션에 넘어가면 코어가 그 세션으로 보낸다
    #[tokio::test]
    async fn every_core_call_carries_the_launch_id() {
        let s = McpServer::build("s1".into(), Some("L1".into()), false, true, FakeCore::new(Board::default()));
        s.handle(&json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}}), &quiet()).await.unwrap();
        call(&s, "board_add", json!({"kind": "note", "text": "x"}), json!({})).await;
        call(&s, "board_read", json!({}), json!({})).await;
        call(&s, "board_remove", json!({"id": "b7"}), json!({})).await;
        call(&s, "session_send", json!({"session_id": "sub-1", "message": "delivered"}), json!({})).await;
        call(&s, "session_wait", json!({"session_ids": ["sub-1"]}), json!({})).await;
        call(&s, "session_spawn", json!({"message": "일"}), json!({})).await;
        let calls = s.core().calls();
        assert!(calls.len() >= 7);
        for (m, p) in &calls {
            assert_eq!(p["launchId"].as_str(), Some("L1"), "{m}: {p}");
        }
        assert_eq!(s.core().last(method::SESSION_MESSAGE_SEND)["fromSessionId"], "s1", "보낸 세션은 이 서버의 세션 (코어가 실행 id로 지금 세션을 찾는다)");
        assert_eq!(s.core().last(method::SESSION_SPAWN)["parentSessionId"], "s1");
        assert_eq!(s.core().last(method::SESSION_WAIT)["fromSessionId"], "s1");
        let plain = server();
        call(&plain, "board_read", json!({}), json!({})).await;
        assert!(plain.core().calls()[0].1.get("launchId").is_none(), "없으면 싣지 않는다");
    }

    #[tokio::test]
    async fn tools_call_the_core() {
        let s = server();
        let r = call(&s, "board_add", json!({"kind": "decision", "text": "시험은 pytest로", "detail": "왜"}), json!({"claudecode/toolUseId": "toolu_1"})).await;
        assert!(r.get("isError").is_none(), "{r}");
        assert_eq!(text(&r), "added: b7 (decision)");
        let (m, p) = &s.core().calls()[0];
        assert_eq!(m, method::BOARD_ADD);
        assert_eq!(p, &json!({"sessionId": "s1", "kind": "decision", "text": "시험은 pytest로", "detail": "왜", "toolCallId": "toolu_1", "by": "agent"}));
        let r = call(&s, "board_update", json!({"id": "b7", "done": true, "kind": "todo"}), json!({"claudecode/toolUseId": "toolu_2"})).await;
        assert_eq!(text(&r), "updated: b7 (decision, done)");
        assert_eq!(s.core().last(method::BOARD_UPDATE), json!({"sessionId": "s1", "id": "b7", "kind": "todo", "done": true, "toolCallId": "toolu_2", "by": "agent"}));
        let r = call(&s, "board_read", json!({}), json!({})).await;
        assert_eq!(text(&r), "(the board is empty)\n");
        // 사용자 칸 이름은 그대로 코어에 넘긴다 (있는 칸인지는 코어가 본다). 칸 제목은 영어 이름으로
        call(&s, "board_add", json!({"kind": "요구사항", "text": "x"}), json!({})).await;
        assert_eq!(s.core().last(method::BOARD_ADD)["kind"], "요구사항");
        call(&s, "board_add", json!({"kind": "결정", "text": "x"}), json!({})).await;
        assert_eq!(s.core().last(method::BOARD_ADD)["kind"], "decision");
        // 잘못된 인자와 코어 오류는 도구 오류로
        for (name, args) in [("board_add", json!({"kind": " ", "text": "x"})), ("board_add", json!({"kind": "note"})), ("nope", json!({}))] {
            assert_eq!(call(&s, name, args, json!({})).await["isError"], true, "{name}");
        }
        let r = call(&s, "board_remove", json!({"id": "b9"}), json!({})).await;
        assert_eq!(r["isError"], true);
        assert!(text(&r).contains("b9"));
    }

    #[tokio::test]
    async fn session_tools_say_what_happened() {
        let s = server();
        let r = call(&s, "session_list", json!({}), json!({})).await;
        assert_eq!(
            text(&r),
            "porchr sessions (3). This session: s1.\n- s1 main, idle, /w (this session)\n  - sub-1 sub of s1, idle, /w (1 queued)\n- other main, idle, /w\n",
            "main 다음에 그 sub"
        );
        let r = call(&s, "session_spawn", json!({"message": "a를 맡아 줘", "cwd": "a"}), json!({})).await;
        assert!(text(&r).starts_with("spawned sub session 11111111-2222-3333-4444-555555555555 in /w/a (permission mode: auto). It started working"), "{r}");
        assert_eq!(s.core().last(method::SESSION_SPAWN), json!({"parentSessionId": "s1", "text": "a를 맡아 줘", "cwd": "a"}));
        // 가짜 코어는 보낸 글을 상태로 돌려준다
        assert!(text(&call(&s, "session_send", json!({"session_id": "sub-1", "message": "delivered"}), json!({})).await).starts_with("delivered to session sub-1-full"));
        assert!(text(&call(&s, "session_send", json!({"session_id": "sub-1", "message": "queued"}), json!({})).await).contains("after it (2 message(s) ahead)"));
        assert!(text(&call(&s, "session_send", json!({"session_id": "sub-1", "message": "held"}), json!({})).await).contains("only after the user allows it"));
        let r = call(&s, "session_send", json!({"session_id": "nope", "message": "x"}), json!({})).await;
        assert!(r["isError"] == true && text(&r).contains("do not accept messages"), "{r}");
        for args in [json!({"message": "x"}), json!({"session_id": "a"}), json!({"session_id": "a", "message": " "})] {
            assert_eq!(call(&s, "session_send", args, json!({})).await["isError"], true);
        }
        let r = call(&s, "session_wait", json!({"session_ids": ["sub-1"]}), json!({})).await;
        assert_eq!(
            text(&r),
            "1 of 1 session(s) finished their turns.\n\nsession sub-1 (sub, \"sub 하나\"): its last turn ended normally (end_turn). Its last message, as is:\n결과: 42\n그대로\n",
            "기다리는 동안 끝난 턴이 없으면 마지막 턴의 글 그대로"
        );
        assert!(s.core().last(method::SESSION_WAIT)["sinceMs"].as_u64().is_some_and(|t| t > 0), "기다리기를 시작한 시각을 준다");
        assert_eq!(call(&s, "session_wait", json!({"session_ids": []}), json!({})).await["isError"], true);
        assert_eq!(call(&s, "session_wait", json!({"session_ids": ["a"], "return_when": "some"}), json!({})).await["isError"], true);
        call(&s, "session_wait", json!({"session_ids": ["a"], "return_when": "any", "timeout_seconds": 99999}), json!({})).await;
        assert_eq!(s.core().last(method::SESSION_WAIT)["any"], true);
        assert!(s.core().last(method::SESSION_WAIT)["timeoutMs"].as_u64().unwrap() <= WAIT_CHUNK.as_millis() as u64, "코어에는 짧게 나눠 묻는다");
    }

    /// 기다리는 동안 끝난 턴은 모두, 끝난 까닭과 같이 (글은 그대로)
    #[test]
    fn wait_text_lists_every_turn_that_ended() {
        let turn = |start: u64, end: TurnEnd, stop: &str, text: Option<&str>| TurnResult { turn_start_seq: start, seq: start + 5, stop_reason: stop.into(), is_error: end == TurnEnd::Error, end, text: text.map(String::from) };
        let mut r = result("sub-1", porchr_proto::SessionState::Idle, Some("둘째"));
        r.turns = vec![turn(3, TurnEnd::Normal, "end_turn", Some("첫째\n둘째 줄"))];
        let one = wait_text(&WaitResult { done: true, results: vec![r.clone()] }, Duration::from_secs(5));
        assert!(one.ends_with("session sub-1 (sub, \"sub 하나\"): its turn ended normally (end_turn). Its last message, as is:\n첫째\n둘째 줄\n"), "{one}");
        r.turns.push(turn(9, TurnEnd::UsageLimit, "end_turn", Some("You've hit your limit")));
        r.turns.push(turn(20, TurnEnd::Cancelled, "cancelled", None));
        r.turns.push(turn(30, TurnEnd::Error, "process_exited", Some("반쯤")));
        let many = wait_text(&WaitResult { done: true, results: vec![r] }, Duration::from_secs(5));
        assert!(many.contains("session sub-1 (sub, \"sub 하나\"): 4 turns ended.\n[turn 1 of 4] it ended normally (end_turn). Its last message, as is:\n첫째\n둘째 줄\n"), "{many}");
        assert!(many.contains("[turn 2 of 4] it ended at a usage limit (end_turn). Its last message, as is:\nYou've hit your limit\n"), "{many}");
        assert!(many.contains("[turn 3 of 4] it ended because it was stopped (cancelled). Its last message, as is:\n(it ended without a message)\n"), "{many}");
        assert!(many.contains("[turn 4 of 4] it ended with an error (process_exited)"), "{many}");
        let mut busy = result("sub-2", porchr_proto::SessionState::Running, Some("앞 턴"));
        busy.turns = vec![];
        let t = wait_text(&WaitResult { done: false, results: vec![busy] }, Duration::from_secs(5));
        assert!(t.contains("its previous turn ended normally (end_turn). Now: still in a turn (running)."), "{t}");
        // 옛 코어: end 칸이 없다 (기본 normal) → stop reason·오류로
        let old = |stop: &str, err: bool| ended(&TurnResult { turn_start_seq: 1, seq: 2, stop_reason: stop.into(), is_error: err, end: TurnEnd::Normal, text: None });
        assert_eq!((old("cancelled", false), old("process_exited", true), old("end_turn", false)), ("because it was stopped (cancelled)".into(), "with an error (process_exited)".into(), "normally (end_turn)".into()));
    }

    /// 흐름 넘기기: 사용자의 답을 기다리는 동안 코어에 짧게 나눠 묻고 진행 알림, 결과를 영어 글로
    #[tokio::test]
    async fn flow_handoff_waits_for_the_user_with_progress_and_says_what_happened() {
        let core = FakeCore::new(Board::default());
        core.flow.lock().unwrap().extend([handoff("awaiting", None), handoff("awaiting", None), handoff("approved", None)]);
        let s = McpServer::build("s1".into(), Some("L1".into()), false, true, core).with_wait_chunk(Duration::from_millis(10));
        let (tx, mut rx) = mpsc::unbounded_channel();
        let msg = json!({"jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": {"name": "flow_handoff", "arguments": {"report": "# 보고", "next_step": "설계"}, "_meta": {"progressToken": 9}}});
        let r = s.handle(&msg, &tx).await.unwrap();
        assert_eq!(r["result"]["isError"], Value::Null);
        assert!(text(&r["result"]).starts_with("The user approved the handoff. When this turn ends, porchr starts step 2 \"분석\" in a new porchr session in this folder"), "{r}");
        assert!(text(&r["result"]).contains("end your turn now"), "{r}");
        let notes: Vec<Value> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(notes.len(), 2, "기다리는 동안 묻기마다 진행 알림: {notes:?}");
        assert_eq!(notes[0]["params"]["message"], "waiting for the user to approve the handoff");
        let p = s.core().last(method::FLOW_HANDOFF);
        assert_eq!((p["sessionId"].as_str(), p["report"].as_str(), p["nextStep"].as_str(), p["agent"].as_bool(), p["launchId"].as_str()), (Some("s1"), Some("# 보고"), Some("설계"), Some(true), Some("L1")));
        let w = s.core().last(method::FLOW_WAIT);
        assert_eq!(w["handoffId"], "h1");
        assert!(w["timeoutMs"].as_u64().unwrap() <= 10, "코어에는 짧게 나눠 묻는다");
        // 거절: 까닭과 함께, 이 단계가 이어진다
        let core = FakeCore::new(Board::default());
        core.flow.lock().unwrap().extend([handoff("awaiting", None), handoff("rejected", Some("더 조사해"))]);
        let s = McpServer::new("s1".into(), core).with_wait_chunk(Duration::from_millis(10));
        let r = call(&s, "flow_handoff", json!({"report": "x"}), json!({})).await;
        assert!(text(&r).starts_with("The user rejected the handoff to step 2 \"분석\". The user said: 더 조사해 This step goes on in this session"), "{r}");
        // 문이 꺼져 있으면 바로 승인, 닫히면 그렇다고
        let core = FakeCore::new(Board::default());
        core.flow.lock().unwrap().push(handoff("approved", None));
        let s = McpServer::new("s1".into(), core);
        assert!(text(&call(&s, "flow_handoff", json!({"report": "x"}), json!({})).await).starts_with("Handed off (the user turned the approval off)."));
        let core = FakeCore::new(Board::default());
        core.flow.lock().unwrap().extend([handoff("awaiting", None), handoff("withdrawn", None)]);
        let s = McpServer::new("s1".into(), core).with_wait_chunk(Duration::from_millis(10));
        assert!(text(&call(&s, "flow_handoff", json!({"report": "x"}), json!({})).await).starts_with("The handoff was closed before the user answered"));
        // 빈 보고, sub는 코어에 묻지도 않는다
        assert_eq!(call(&s, "flow_handoff", json!({"report": " "}), json!({})).await["isError"], true);
        let sub = McpServer::build("s1".into(), None, true, true, FakeCore::new(Board::default()));
        assert_eq!(call(&sub, "flow_handoff", json!({"report": "x"}), json!({})).await["isError"], true);
        assert!(sub.core().calls().is_empty());
        // 묻지 않는 도구: 문이 켜져 있을 때 main만
        assert!(allowed_tools(false, true, true).contains(&FLOW_TOOL) && !allowed_tools(false, false, true).contains(&FLOW_TOOL) && !allowed_tools(true, true, true).contains(&FLOW_TOOL));
    }

    /// 보드를 끈 서버 (`--no-board`): 도구 목록·안내 글에 보드가 없고, 불러도 코어에 묻지 않고 도구 오류다. 세션 조율·흐름은 그대로
    #[tokio::test]
    async fn board_off_server() {
        let q = quiet();
        let list = |s: &McpServer<FakeCore>| {
            let s = s.clone();
            async move {
                let r = s.handle(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}), &quiet()).await.unwrap();
                r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect::<Vec<_>>()
            }
        };
        for sub in [false, true] {
            let s = McpServer::build("s1".into(), None, sub, false, FakeCore::new(Board::default()));
            let r = s.handle(&json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}}), &q).await.unwrap();
            let ins = r["result"]["instructions"].as_str().unwrap();
            assert!(ins.starts_with("porchr sessions:") && !ins.contains("context board") && !ins.contains("board_"), "{ins}");
            assert_eq!(ins.contains("porchr flow:"), !sub, "흐름은 main에만 그대로");
            assert!(!s.core().calls().iter().any(|(m, _)| m.starts_with("board.")), "끄면 칸을 묻지 않는다");
            let names = list(&s).await;
            assert!(names.iter().all(|n| !n.starts_with("board_")) && names.contains(&"session_send".to_string()), "{names:?}");
            assert_eq!(names, tool_defs(sub, false).as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect::<Vec<_>>());
            let r = call(&s, "board_add", json!({"kind": "note", "text": "x"}), json!({})).await;
            assert_eq!((r["isError"].as_bool(), text(&r)), (Some(true), BOARD_OFF));
            assert!(!s.core().calls().iter().any(|(m, _)| m.starts_with("board.")), "불러도 보드를 고치지 않는다");
            assert_eq!(instructions(&[], sub, &FlowGuide::fallback(), false), ins);
            assert!(launch_tools(sub, false).iter().all(|t| !t.name.starts_with("board_")));
            assert!(ins.is_ascii() && BOARD_OFF.is_ascii(), "Claude에게 가는 글은 영어 하나");
        }
        assert_eq!(allowed_tools(false, true, false), ["session_list", "session_wait", "flow_handoff"]);
        assert_eq!(allowed_tools(true, true, false), ["session_list", "session_wait"]);
        // 켜 둔 것은 그대로 (보드 넷이 앞)
        assert_eq!(&allowed_tools(false, false, true)[..4], &TOOLS[..]);
    }

    /// 오래 기다리면 코어에 나눠 묻고, 그 사이 진행 알림 (요청의 progressToken으로). 시간 제한이면 그렇다고 말하고 다시 부르게 한다
    #[tokio::test]
    async fn wait_sends_progress_between_chunks_and_times_out() {
        let core = FakeCore::new(Board::default());
        let running = || WaitResult { done: false, results: vec![result("sub-1", porchr_proto::SessionState::Running, None)] };
        core.waits.lock().unwrap().extend([running(), running()]);
        let s = McpServer::new("s1".into(), core).with_wait_chunk(Duration::from_millis(10));
        let (tx, mut rx) = mpsc::unbounded_channel();
        let msg = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": "session_wait", "arguments": {"session_ids": ["sub-1"], "timeout_seconds": 60}, "_meta": {"progressToken": 7}}});
        let r = s.handle(&msg, &tx).await.unwrap();
        assert!(text(&r["result"]).starts_with("1 of 1 session(s) finished"), "{r}");
        let notes: Vec<Value> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(notes.len(), 2, "덜 끝난 답마다 진행 알림 하나: {notes:?}");
        assert_eq!((notes[0]["method"].as_str(), notes[0]["params"]["progressToken"].as_i64()), (Some("notifications/progress"), Some(7)));
        assert_eq!(notes[0]["params"]["message"], "waiting for 1 of 1 porchr session(s)");
        // 시간 제한
        let core = FakeCore::new(Board::default());
        core.waits.lock().unwrap().extend((0..10).map(|_| running()));
        let s = McpServer::new("s1".into(), core).with_wait_chunk(Duration::from_millis(400));
        let r = call(&s, "session_wait", json!({"session_ids": ["sub-1"], "timeout_seconds": 0}), json!({})).await;
        assert!(text(&r).starts_with("timed out after 0s: 0 of 1 session(s) finished their turns. Call session_wait again") && text(&r).contains("no turn has ended yet. Now: still in a turn (running)."), "{r}");
    }

    /// 요청은 같이 다룬다: 막힌 session_wait 동안에도 보드 도구가 답한다. 취소 알림이 오면 그 요청에는 답하지 않는다
    #[tokio::test]
    async fn requests_run_together_and_cancelled_ones_get_no_answer() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let gate = Arc::new(tokio::sync::Notify::new());
        let core = FakeCore { gate: Some(gate.clone()), ..FakeCore::new(Board::default()) };
        let (client, server_io) = tokio::io::duplex(1 << 16);
        let (srd, swr) = tokio::io::split(server_io);
        let task = tokio::spawn(serve(McpServer::new("s1".into(), core), tokio::io::BufReader::new(srd), swr));
        let (crd, mut cwr) = tokio::io::split(client);
        let mut lines = tokio::io::BufReader::new(crd).lines();
        let send = |v: Value| format!("{v}\n");
        let wait = |id: i64| json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "session_wait", "arguments": {"session_ids": ["sub-1"]}}});
        cwr.write_all(send(wait(1)).as_bytes()).await.unwrap();
        cwr.write_all(send(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "board_read", "arguments": {}}})).as_bytes()).await.unwrap();
        let first: Value = serde_json::from_str(&tokio::time::timeout(Duration::from_secs(5), lines.next_line()).await.unwrap().unwrap().unwrap()).unwrap();
        assert_eq!(first["id"], 2, "막힌 기다리기보다 보드 읽기가 먼저 답한다: {first}");
        // 기다리기 1을 취소하고 2번째 기다리기를 연다 → 문을 열면 3만 답한다
        cwr.write_all(send(json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 1, "reason": "user"}})).as_bytes()).await.unwrap();
        cwr.write_all(send(wait(3)).as_bytes()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        gate.notify_waiters();
        let next: Value = serde_json::from_str(&tokio::time::timeout(Duration::from_secs(5), lines.next_line()).await.unwrap().unwrap().unwrap()).unwrap();
        assert_eq!(next["id"], 3, "{next}");
        cwr.shutdown().await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), task).await.unwrap().unwrap().unwrap();
        assert!(lines.next_line().await.unwrap().is_none(), "취소한 요청에는 답이 없다");
    }

    #[test]
    fn everything_claude_reads_is_english() {
        // 안내 글·도구 설명·입력 설명은 영어 하나. 사용자 칸 이름·설명만 사용자 글 그대로
        let hangul = |s: &str| s.chars().any(|c| ('\u{ac00}'..='\u{d7a3}').contains(&c) || ('\u{3131}'..='\u{318e}').contains(&c));
        let en = FlowGuide::fallback();
        assert!(!hangul(&instructions(&[], false, &en, true)) && !hangul(&instructions(&[], true, &en, true)));
        for sub in [false, true] {
            assert!(!hangul(&tool_defs(sub, true).to_string()));
            for t in launch_tools(sub, true) {
                assert!(!hangul(&t.description), "{}", t.name);
            }
        }
        assert!(INSTRUCTIONS.contains("Write items in the language of the conversation"), "항목은 대화의 언어로");
    }
}
