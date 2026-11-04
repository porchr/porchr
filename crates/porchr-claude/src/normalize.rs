//! Claude stream-json 출력 → 공통 이벤트 (ADR-0014). 표: `porchr-meta/docs/p0-prototype.md` 6장을 ACP 모양으로 옮겼다.
//!
//! 이 모듈은 상태가 거의 없는 변환만 한다. 제어 요청에 답하는 것은 `process.rs`가 한다.

use crate::{questions, tools};
use porchr_proto::{
    AvailableCommand, AvailableCommandsUpdate, ContentChunk, Cost, ElicitationRequest, EventBody, McpServerStatus,
    PermissionOption, PermissionOptionKind, PermissionRequest, RateLimit, SessionStatePatch, ToolCall, ToolCallStatus, ToolCallUpdate,
    TurnEnded, UsageUpdate,
};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// 도구 결과 글을 이벤트에 담을 때의 최대 글자 수. 전체는 raw.jsonl에 있다
const MAX_OUTPUT_CHARS: usize = 2000;

/// 변환 결과
#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    Event(EventBody),
    /// 권한 요청. 두 번째 값은 답할 때 돌려받는 어댑터 자료 (원래 입력, 제안)
    PermissionRequested(PermissionRequest, Value),
    /// 질문 (`AskUserQuestion`). 두 번째 값은 답할 때 돌려받는 어댑터 자료 (원래 입력, 속성 이름 → 질문 글)
    ElicitationRequested(ElicitationRequest, Value),
    /// 권한 요청이나 질문을 거뒀다
    Withdrawn(String),
    /// 모르는 제어 요청: 오류로 답한다
    Unsupported { request_id: Value, subtype: String },
}

#[derive(Debug, Clone, PartialEq, Default)]
struct InitSummary {
    model: Option<String>,
    permission_mode: Option<String>,
    login: Option<String>,
    tools: u32,
    mcp_servers: Vec<McpServerStatus>,
    agent_version: Option<String>,
}

pub struct ClaudeNormalizer {
    cwd: PathBuf,
    last_init: Option<InitSummary>,
    /// `initialize` 답의 슬래시 명령 (설명·인자 힌트·별칭). 없으면 `init`의 이름만 쓴다
    init_commands: Option<Vec<AvailableCommand>>,
    /// 마지막 `init`의 슬래시 명령 이름과 스킬 이름. `init`을 보기 전에는 목록을 내지 않는다
    /// (띄우는 것은 질문을 보낼 때라 `init`이 곧 온다. 스킬 표시가 없는 목록을 한 번 더 쓰지 않게)
    init_names: Option<Vec<String>>,
    init_skills: Vec<String>,
    /// 마지막으로 낸 목록 (바뀔 때만 낸다)
    last_commands: Option<Vec<AvailableCommand>>,
    /// 코어가 interrupt를 보냈으면 true. 다음 result를 cancelled로 바꾸고 내린다
    interrupt_sent: Arc<AtomicBool>,
}

fn str_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

impl ClaudeNormalizer {
    pub fn new(cwd: PathBuf, interrupt_sent: Arc<AtomicBool>) -> Self {
        Self { cwd, last_init: None, init_commands: None, init_names: None, init_skills: vec![], last_commands: None, interrupt_sent }
    }

    pub fn on_out(&mut self, v: &Value) -> Vec<Out> {
        // 서브에이전트 안쪽 출력은 아직 본문에 섞지 않는다 (원본에는 남는다)
        if v.get("parent_tool_use_id").and_then(Value::as_str).is_some() {
            return vec![];
        }
        let ev = |b: EventBody| vec![Out::Event(b)];
        match (str_of(v, "type"), str_of(v, "subtype")) {
            (Some("control_request"), _) => self.control_request(v),
            (Some("control_cancel_request"), _) => match str_of(v, "request_id") {
                Some(r) => vec![Out::Withdrawn(r.to_string())],
                None => vec![],
            },
            (Some("system"), Some("init")) => self.init(v).into_iter().map(Out::Event).collect(),
            // 스킬을 다시 읽는 등으로 명령 목록이 바뀌었다 (initialize 답과 같은 모양)
            (Some("system"), Some("commands_changed")) if v["commands"].is_array() => {
                self.init_commands = Some(initialize_commands(&v["commands"]));
                self.commands_event().map(Out::Event).into_iter().collect()
            }
            // 권한 모드가 바뀌었다 (세션 동안 허용, 계획 승인 뒤 등)
            (Some("system"), Some("status")) => match str_of(v, "permissionMode") {
                Some(mode) => self.mode_changed(mode).map(|p| Out::Event(EventBody::SessionState(p))).into_iter().collect(),
                None => vec![],
            },
            (Some("system"), Some("permission_denied")) => ev(EventBody::ToolCallUpdate(ToolCallUpdate {
                tool_call_id: str_of(v, "tool_use_id").unwrap_or_default().to_string(),
                status: Some(ToolCallStatus::Failed),
                content: str_of(v, "message").map(|m| vec![tools::text_content(m.to_string())]),
                ..Default::default()
            })),
            (Some("stream_event"), _) => stream_event(v).into_iter().map(Out::Event).collect(),
            // 로컬 슬래시 명령(`/context` 등)의 출력은 모델을 부르지 않아 스트리밍 조각 없이 `<synthetic>` 메시지로만 온다
            (Some("assistant"), _) if v["message"]["model"] == "<synthetic>" => synthetic_text(v).into_iter().map(Out::Event).collect(),
            (Some("assistant"), _) => self.tool_uses(v).into_iter().map(Out::Event).collect(),
            (Some("user"), _) => tool_results(v).into_iter().map(Out::Event).collect(),
            (Some("rate_limit_event"), _) => ev(rate_limit(v)),
            // 다음 질문 짐작 (`--prompt-suggestions`). 턴이 끝난 뒤에 온다
            (Some("prompt_suggestion"), _) => match str_of(v, "suggestion").map(str::trim).filter(|s| !s.is_empty()) {
                Some(s) => ev(EventBody::PromptSuggestion(porchr_proto::PromptSuggestion { suggestion: s.to_string() })),
                None => vec![],
            },
            // 우리가 보낸 initialize의 답 (명령 목록이 든 답은 이것뿐이다)
            (Some("control_response"), _) if v["response"]["response"]["commands"].is_array() => {
                self.init_commands = Some(initialize_commands(&v["response"]["response"]["commands"]));
                self.commands_event().map(Out::Event).into_iter().collect()
            }
            // 우리가 보낸 mcp_status의 답
            (Some("control_response"), _) if v["response"]["response"]["mcpServers"].is_array() => {
                self.mcp_status(&v["response"]["response"]["mcpServers"]).map(|p| Out::Event(EventBody::SessionState(p))).into_iter().collect()
            }
            (Some("result"), _) => self.result(v).into_iter().map(Out::Event).collect(),
            // control_response(우리 interrupt에 대한 답), hook_*, status, thinking_tokens 등은 원본만 남긴다
            _ => vec![],
        }
    }

    fn control_request(&self, v: &Value) -> Vec<Out> {
        let rid = v["request_id"].clone();
        let req = &v["request"];
        let subtype = str_of(req, "subtype").unwrap_or("");
        if subtype != "can_use_tool" {
            return vec![Out::Unsupported { request_id: rid, subtype: subtype.to_string() }];
        }
        let name = str_of(req, "tool_name").unwrap_or_default();
        let input = req.get("input").cloned().unwrap_or(Value::Null);
        let request_id = rid.as_str().unwrap_or_default().to_string();
        let tool_call_id = str_of(req, "tool_use_id").map(String::from).unwrap_or_else(|| request_id.clone());
        if name == "AskUserQuestion" {
            if let Some((request, data)) = questions::elicitation(&request_id, &tool_call_id, &input) {
                return vec![Out::ElicitationRequested(request, data)];
            }
            // 모르는 모양이면 권한 요청으로 보여 준다 (거절하면 claude가 알아서 넘어간다)
        }
        let original = req.get("permission_suggestions").cloned().unwrap_or(Value::Null);
        let desc = tools::describe(name, &input, &self.cwd);
        // "이번 세션 동안" 답마다 claude에 돌려줄 제안 (답 id → updatedPermissions)
        let mut by_option = serde_json::Map::new();
        let options = if name == "ExitPlanMode" {
            // 계획 승인: 승인하면 claude가 default 모드로 돌아간다. "편집은 묻지 않기"는 acceptEdits로 바꾼다
            by_option.insert("allow_session".into(), json!([{"type": "setMode", "mode": "acceptEdits", "destination": "session"}]));
            vec![
                option("allow", "승인 (편집은 물어본다)", PermissionOptionKind::AllowOnce),
                option("allow_session", "승인하고 이번 세션 동안 편집은 묻지 않기", PermissionOptionKind::AllowAlways),
                option("reject", "거절 (계획을 이어 간다)", PermissionOptionKind::RejectOnce),
            ]
        } else {
            let mut options = vec![option("allow", "허용", PermissionOptionKind::AllowOnce)];
            for (id, label, suggestions) in session_options(&original) {
                options.push(option(id, &label, PermissionOptionKind::AllowAlways));
                by_option.insert(id.into(), suggestions);
            }
            options.push(option("reject", "거절", PermissionOptionKind::RejectOnce));
            options
        };
        let request = PermissionRequest {
            request_id,
            tool_call: ToolCallUpdate {
                tool_call_id,
                title: Some(desc.title),
                name: Some(name.to_string()),
                kind: Some(desc.kind),
                content: (!desc.content.is_empty()).then_some(desc.content),
                locations: (!desc.locations.is_empty()).then_some(desc.locations),
                raw_input: Some(input.clone()),
                ..Default::default()
            },
            options,
            meta: Some(json!({"claude": {
                "description": req.get("description"),
                "displayName": req.get("display_name"),
                "permissionSuggestions": original,
            }})),
        };
        vec![Out::PermissionRequested(request, json!({"input": input, "suggestions": by_option}))]
    }

    /// `status`의 권한 모드. 바뀌었을 때만 낸다
    fn mode_changed(&mut self, mode: &str) -> Option<SessionStatePatch> {
        let init = self.last_init.get_or_insert_with(InitSummary::default);
        if init.permission_mode.as_deref() == Some(mode) {
            return None;
        }
        init.permission_mode = Some(mode.to_string());
        Some(SessionStatePatch { permission_mode: Some(mode.to_string()), ..Default::default() })
    }

    /// MCP 연결 상태가 바뀌었으면 낸다 (`mcp_status` 답, init과 같은 모양 `{name, status}`)
    fn mcp_status(&mut self, servers: &Value) -> Option<SessionStatePatch> {
        let mut now: Vec<McpServerStatus> = servers
            .as_array()
            .into_iter()
            .flatten()
            .map(|s| McpServerStatus { name: str_of(s, "name").unwrap_or("?").into(), status: str_of(s, "status").unwrap_or("?").into() })
            .collect();
        now.sort();
        let init = self.last_init.get_or_insert_with(InitSummary::default);
        if init.mcp_servers == now {
            return None;
        }
        init.mcp_servers = now.clone();
        Some(SessionStatePatch { mcp_servers: Some(now), ..Default::default() })
    }

    /// init은 턴마다 온다 (P0 보고서). 바뀐 필드만 낸다. 슬래시 명령 목록이 바뀌면 그것도 낸다
    fn init(&mut self, v: &Value) -> Vec<EventBody> {
        let mut mcp: Vec<McpServerStatus> = v["mcp_servers"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|s| McpServerStatus { name: str_of(s, "name").unwrap_or("?").into(), status: str_of(s, "status").unwrap_or("?").into() })
            .collect();
        mcp.sort();
        let now = InitSummary {
            model: str_of(v, "model").map(String::from),
            permission_mode: str_of(v, "permissionMode").map(String::from),
            login: str_of(v, "apiKeySource").map(|s| if s == "none" { "subscription".to_string() } else { format!("api_key:{s}") }),
            tools: v["tools"].as_array().map(|a| a.len() as u32).unwrap_or(0),
            mcp_servers: mcp,
            agent_version: str_of(v, "claude_code_version").map(String::from),
        };
        let prev = self.last_init.replace(now.clone());
        let first = prev.is_none();
        let o = prev.unwrap_or_default();
        let mut p = SessionStatePatch::default();
        if first || o.model != now.model {
            p.model = now.model.clone();
        }
        if first || o.permission_mode != now.permission_mode {
            p.permission_mode = now.permission_mode.clone();
        }
        if first || o.login != now.login {
            p.login = now.login.clone();
        }
        if first || o.tools != now.tools {
            p.tools = Some(now.tools);
        }
        if first || o.mcp_servers != now.mcp_servers {
            p.mcp_servers = Some(now.mcp_servers.clone());
        }
        if first || o.agent_version != now.agent_version {
            p.agent_version = now.agent_version.clone();
        }
        let mut out = vec![];
        if !p.is_empty() {
            out.push(EventBody::SessionState(p));
        }
        self.init_names = Some(v["slash_commands"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect());
        self.init_skills = v["skills"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect();
        out.extend(self.commands_event());
        out
    }

    /// `initialize`의 목록에 `init`에만 있는 이름(그 뒤 생긴 스킬 등)을 더한다. 바뀌었을 때만 낸다
    fn commands_event(&mut self) -> Option<EventBody> {
        self.init_names.as_ref()?;
        let mut list: Vec<AvailableCommand> = self.init_commands.clone().unwrap_or_default();
        for name in self.init_names.iter().flatten() {
            if !list.iter().any(|c| &c.name == name || c.aliases().contains(&name.as_str())) {
                list.push(AvailableCommand::named(name.clone()));
            }
        }
        // `__remote-workflow` 같은 안쪽 명령은 사람이 고를 것이 아니다
        list.retain(|c| !c.name.starts_with("__"));
        // 스킬 표시: init의 skills에 이름이나 별칭이 있으면 (글 가운데 /이름은 스킬만 모델이 쓴다. 실제 claude로 확인 2026-11-04)
        let skills = &self.init_skills;
        list = list
            .into_iter()
            .map(|c| {
                let skill = skills.contains(&c.name) || c.aliases().iter().any(|a| skills.iter().any(|s| s == a));
                c.with_skill(skill)
            })
            .collect();
        if self.last_commands.as_ref() == Some(&list) {
            return None;
        }
        self.last_commands = Some(list.clone());
        Some(EventBody::AvailableCommandsUpdate(AvailableCommandsUpdate { available_commands: list }))
    }

    fn tool_uses(&self, v: &Value) -> Vec<EventBody> {
        let mut out = vec![];
        for b in content_blocks(v).filter(|b| str_of(b, "type") == Some("tool_use")) {
            let name = str_of(b, "name").unwrap_or_default();
            let input = b.get("input").cloned().unwrap_or(Value::Null);
            let d = tools::describe(name, &input, &self.cwd);
            out.push(EventBody::ToolCall(ToolCall {
                tool_call_id: str_of(b, "id").unwrap_or_default().to_string(),
                title: d.title,
                name: Some(name.to_string()),
                kind: Some(d.kind),
                status: Some(ToolCallStatus::Pending),
                content: d.content,
                locations: d.locations,
                raw_input: Some(input.clone()),
                raw_output: None,
                meta: None,
            }));
            if name == "TodoWrite" {
                if let Some(plan) = tools::todo_plan(&input) {
                    out.push(EventBody::Plan(plan));
                }
            }
        }
        out
    }

    fn result(&mut self, v: &Value) -> Vec<EventBody> {
        let mut out = vec![];
        if let Some(u) = self.usage(v) {
            out.push(EventBody::UsageUpdate(u));
        }
        let subtype = str_of(v, "subtype").unwrap_or("unknown");
        let interrupted = self.interrupt_sent.swap(false, Ordering::SeqCst);
        let stop_reason = if interrupted && subtype == "error_during_execution" {
            "cancelled"
        } else {
            match (str_of(v, "stop_reason"), subtype) {
                (Some(r @ ("end_turn" | "max_tokens" | "refusal")), _) => r,
                (_, "success") => "end_turn",
                (_, "error_max_turns") => "max_turn_requests",
                _ => "error",
            }
        };
        out.push(EventBody::TurnEnded(TurnEnded {
            stop_reason: stop_reason.to_string(),
            is_error: v["is_error"].as_bool().unwrap_or(false) && stop_reason != "cancelled",
            num_turns: v["num_turns"].as_u64(),
            cost_estimate_usd: v["total_cost_usd"].as_f64(),
        }));
        out
    }

    /// 문맥 사용량: 마지막 API 호출의 입력(캐시 포함)+출력 토큰 / 문맥 창 크기
    fn usage(&self, v: &Value) -> Option<UsageUpdate> {
        let models = v["modelUsage"].as_object()?;
        let main = self.last_init.as_ref().and_then(|i| i.model.as_deref());
        let m = main.and_then(|name| models.get(name)).or_else(|| models.values().next())?;
        let size = m["contextWindow"].as_u64()?;
        let usage = &v["usage"];
        let last = usage["iterations"].as_array().and_then(|a| a.last()).unwrap_or(usage);
        let used = ["input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens", "output_tokens"]
            .iter()
            .filter_map(|k| last[*k].as_u64())
            .sum();
        let cost = v["total_cost_usd"].as_f64().map(|amount| Cost { amount, currency: "USD".into() });
        Some(UsageUpdate { used, size, cost })
    }
}

fn option(id: &str, name: &str, kind: PermissionOptionKind) -> PermissionOption {
    PermissionOption { option_id: id.into(), name: name.into(), kind }
}

/// claude가 준 제안(`permission_suggestions`)을 "이번 세션 동안" 답으로 나눈다: (답 id, 이름, claude에 돌려줄 제안).
///
/// - **세션 범위로 바꾼다.** 제안의 `destination`이 설정 파일(localSettings 등)이어도 porchr는 Claude 설정 파일에 쓰지 않는다
///   (E3: 이번 세션 동안 묻지 않기)
/// - **규칙과 모드를 나눈다.** Bash 하나를 허용하는 제안에 `setMode acceptEdits`가 같이 올 때가 있다 (2.1.316, `touch`).
///   하나로 묶으면 세션 전체가 편집 자동 허용으로 바뀐다. 그래서 "묻지 않기: Bash(...)"(규칙·폴더)와
///   "편집은 묻지 않기"(모드)를 다른 답으로 낸다 (Claude Code 화면과 같다)
fn session_options(suggestions: &Value) -> Vec<(&'static str, String, Value)> {
    let Some(items) = suggestions.as_array() else { return vec![] };
    let session = |s: &Value| {
        let mut s = s.clone();
        if let Some(o) = s.as_object_mut() {
            o.insert("destination".into(), json!("session"));
        }
        s
    };
    let (modes, rest): (Vec<&Value>, Vec<&Value>) = items.iter().partition(|s| str_of(s, "type") == Some("setMode"));
    let mut out = vec![];
    let rules: Vec<String> = rest
        .iter()
        .filter(|s| str_of(s, "type") == Some("addRules") && str_of(s, "behavior").is_none_or(|b| b == "allow"))
        .flat_map(|s| s["rules"].as_array().cloned().unwrap_or_default())
        .map(|r| match (str_of(&r, "toolName"), str_of(&r, "ruleContent")) {
            (Some(t), Some(c)) => format!("{t}({c})"),
            (Some(t), None) => t.to_string(),
            _ => "?".to_string(),
        })
        .collect();
    let dirs: Vec<String> = rest
        .iter()
        .filter(|s| str_of(s, "type") == Some("addDirectories"))
        .flat_map(|s| s["directories"].as_array().cloned().unwrap_or_default())
        .filter_map(|d| d.as_str().map(String::from))
        .collect();
    if !rest.is_empty() {
        let label = if !rules.is_empty() {
            format!("이번 세션 동안 묻지 않기: {}", rules.join(", "))
        } else if !dirs.is_empty() {
            format!("이번 세션 동안 폴더 허용: {}", dirs.join(", "))
        } else {
            "이번 세션 동안 허용".to_string()
        };
        out.push(("allow_session", label, Value::Array(rest.into_iter().map(session).collect())));
    }
    if !modes.is_empty() {
        let what: Vec<String> = modes
            .iter()
            .filter_map(|s| str_of(s, "mode"))
            .map(|m| if m == "acceptEdits" { "편집은 묻지 않기".to_string() } else { format!("{m} 모드로") })
            .collect();
        let id = if out.is_empty() { "allow_session" } else { "allow_session_mode" };
        out.push((id, format!("이번 세션 동안 {}", what.join(", ")), Value::Array(modes.into_iter().map(session).collect())));
    }
    out
}

/// `initialize` 답의 `commands[{name, description, argumentHint, aliases}]`
fn initialize_commands(v: &Value) -> Vec<AvailableCommand> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let name = str_of(c, "name").filter(|n| !n.is_empty())?;
            let aliases = c["aliases"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect();
            Some(
                AvailableCommand {
                    name: name.to_string(),
                    description: str_of(c, "description").unwrap_or_default().to_string(),
                    input: str_of(c, "argumentHint")
                        .map(str::trim)
                        .filter(|h| !h.is_empty())
                        .map(|h| porchr_proto::AvailableCommandInput { hint: h.to_string() }),
                    meta: None,
                }
                .with_aliases(aliases),
            )
        })
        .collect()
}

fn stream_event(v: &Value) -> Vec<EventBody> {
    let ev = &v["event"];
    if str_of(ev, "type") != Some("content_block_delta") {
        return vec![];
    }
    let message_id = str_of(v, "api_message_id").map(String::from);
    let delta = &ev["delta"];
    match (str_of(delta, "type"), str_of(delta, "text"), str_of(delta, "thinking")) {
        (Some("text_delta"), Some(t), _) if !t.is_empty() => vec![EventBody::AgentMessageChunk(ContentChunk::text(t, message_id))],
        (Some("thinking_delta"), _, Some(t)) if !t.is_empty() => vec![EventBody::AgentThoughtChunk(ContentChunk::text(t, message_id))],
        _ => vec![],
    }
}

/// 스트리밍 없이 온 에이전트 글 (`<synthetic>`: 로컬 명령 출력, API 오류 안내 등). 글 조각 하나로 낸다
fn synthetic_text(v: &Value) -> Vec<EventBody> {
    let message_id = str_of(&v["message"], "id").map(String::from);
    content_blocks(v)
        .filter(|b| str_of(b, "type") == Some("text"))
        .filter_map(|b| str_of(b, "text").filter(|t| !t.is_empty()))
        .map(|t| EventBody::AgentMessageChunk(ContentChunk::text(t, message_id.clone())))
        .collect()
}

fn content_blocks(v: &Value) -> impl Iterator<Item = &Value> {
    v["message"]["content"].as_array().into_iter().flatten()
}

fn tool_results(v: &Value) -> Vec<EventBody> {
    let meta = v.get("tool_result_meta").and_then(Value::as_array);
    content_blocks(v)
        .filter(|b| str_of(b, "type") == Some("tool_result"))
        .map(|b| {
            let id = str_of(b, "tool_use_id").unwrap_or_default().to_string();
            let decision = meta.and_then(|m| m.iter().find(|x| str_of(x, "id") == Some(id.as_str()))).and_then(|x| x.get("permission_decision").cloned());
            let failed = b["is_error"].as_bool().unwrap_or(false);
            let text = truncate(&text_of(&b["content"]));
            EventBody::ToolCallUpdate(ToolCallUpdate {
                tool_call_id: id,
                status: Some(if failed { ToolCallStatus::Failed } else { ToolCallStatus::Completed }),
                content: (!text.is_empty()).then(|| vec![tools::text_content(text)]),
                meta: decision.map(|d| json!({"claude": {"permissionDecision": d}})),
                ..Default::default()
            })
        })
        .collect()
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(items) => items.iter().filter_map(|i| str_of(i, "text")).collect::<Vec<_>>().join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn truncate(s: &str) -> String {
    if s.chars().count() <= MAX_OUTPUT_CHARS {
        return s.to_string();
    }
    let mut out: String = s.chars().take(MAX_OUTPUT_CHARS).collect();
    out.push_str("…(잘림)");
    out
}

fn rate_limit(v: &Value) -> EventBody {
    let info = &v["rate_limit_info"];
    let windows = &info["unifiedWindows"];
    EventBody::RateLimit(RateLimit {
        status: str_of(info, "status").map(String::from),
        five_hour: windows["five_hour"]["utilization"].as_f64(),
        seven_day: windows["seven_day"]["utilization"].as_f64(),
        resets_at: info["resetsAt"].as_u64(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use porchr_proto::EventBody as B;

    /// P0 0단계 녹화를 그대로 흘려 넣는다. 녹화의 "in" interrupt는 코어가 보낸 것으로 친다.
    pub(crate) fn run(name: &str) -> Vec<Out> {
        let path = format!("{}/../../fixtures/claude/{name}.jsonl", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let flag = Arc::new(AtomicBool::new(false));
        let mut n = ClaudeNormalizer::new(PathBuf::from("/work/sandbox"), flag.clone());
        let mut out = vec![];
        for line in text.lines() {
            let r: Value = serde_json::from_str(line).unwrap();
            match r["dir"].as_str() {
                Some("out") => out.extend(n.on_out(&r["msg"])),
                Some("in") if r["msg"]["request"]["subtype"] == "interrupt" => flag.store(true, Ordering::SeqCst),
                _ => {}
            }
        }
        out
    }

    fn events(outs: &[Out]) -> Vec<&EventBody> {
        outs.iter().filter_map(|o| if let Out::Event(e) = o { Some(e) } else { None }).collect()
    }

    fn turn_texts(evs: &[&EventBody]) -> Vec<String> {
        let mut turns = vec![String::new()];
        for e in evs {
            match e {
                B::AgentMessageChunk(c) => turns.last_mut().unwrap().push_str(c.as_text().unwrap_or("")),
                B::TurnEnded(_) => turns.push(String::new()),
                _ => {}
            }
        }
        turns.pop();
        turns
    }

    fn stop_reasons(evs: &[&EventBody]) -> Vec<String> {
        evs.iter().filter_map(|e| if let B::TurnEnded(t) = e { Some(t.stop_reason.clone()) } else { None }).collect()
    }

    #[test]
    fn multiturn_text_message_ids_and_turn_ends() {
        let outs = run("multiturn");
        let evs = events(&outs);
        let texts = turn_texts(&evs);
        assert_eq!(texts.len(), 2);
        assert_eq!(texts[0].trim(), "ok");
        assert!(texts[1].contains("바나나"), "{texts:?}");
        assert_eq!(stop_reasons(&evs), vec!["end_turn", "end_turn"]);
        let ids: Vec<_> = evs.iter().filter_map(|e| if let B::AgentMessageChunk(c) = e { c.message_id.clone() } else { None }).collect();
        assert!(!ids.is_empty() && ids.iter().all(|i| i.starts_with("msg_")), "{ids:?}");
    }

    #[test]
    fn init_emits_full_state_then_only_changes_and_commands_once() {
        let outs = run("multiturn");
        let evs = events(&outs);
        let states: Vec<&SessionStatePatch> = evs.iter().filter_map(|e| if let B::SessionState(p) = e { Some(p) } else { None }).collect();
        assert_eq!(states.len(), 2, "{states:?}");
        assert_eq!(states[0].login.as_deref(), Some("subscription"));
        assert_eq!(states[0].permission_mode.as_deref(), Some("default"));
        assert_eq!(states[0].tools, Some(27));
        assert!(states[0].agent_version.is_some());
        // 턴 2: MCP가 늦게 붙어 tools와 mcp_servers만 바뀐다 (post-p0-review 8-1)
        assert_eq!(states[1].model, None);
        assert_eq!(states[1].tools, Some(49));
        assert_eq!(states[1].mcp_servers.as_ref().map(Vec::len), Some(4));
        let cmds: Vec<_> = evs.iter().filter(|e| matches!(e, B::AvailableCommandsUpdate(_))).collect();
        assert_eq!(cmds.len(), 1, "슬래시 명령 목록은 바뀔 때만 낸다");
    }

    fn command_lists(outs: &[Out]) -> Vec<Vec<AvailableCommand>> {
        events(outs).into_iter().filter_map(|e| if let B::AvailableCommandsUpdate(c) = e { Some(c.available_commands.clone()) } else { None }).collect()
    }

    #[test]
    fn initialize_fills_descriptions_hints_and_aliases() {
        assert!(command_lists(&run("control_initialize")).is_empty(), "init을 보기 전에는 내지 않는다");
        // initialize 답 뒤에 multiturn 녹화의 init (스킬 52개)
        let flag = Arc::new(AtomicBool::new(false));
        let mut n = ClaudeNormalizer::new(PathBuf::from("/work/sandbox"), flag);
        let mut outs = vec![];
        for name in ["control_initialize", "multiturn"] {
            let path = format!("{}/../../fixtures/claude/{name}.jsonl", env!("CARGO_MANIFEST_DIR"));
            for line in std::fs::read_to_string(&path).unwrap().lines() {
                let r: Value = serde_json::from_str(line).unwrap();
                if r["dir"] == "out" && (r["msg"]["type"] == "control_response" || r["msg"]["subtype"] == "init") {
                    outs.extend(n.on_out(&r["msg"]));
                }
            }
        }
        let lists = command_lists(&outs);
        assert_eq!(lists.len(), 1, "같은 목록은 한 번만");
        let l = &lists[0];
        let find = |n: &str| l.iter().find(|c| c.name == n).unwrap_or_else(|| panic!("{n}"));
        assert!(find("compact").description.starts_with("Free up context"));
        assert_eq!(find("compact").hint(), Some("<optional custom summarization instructions>"));
        assert_eq!(find("context").hint(), None, "빈 argumentHint는 힌트 없음");
        assert_eq!(find("clear").aliases(), vec!["reset", "new"]);
        assert!(!l.iter().any(|c| c.name.starts_with("__")), "안쪽 명령은 뺀다");
        assert_eq!(l.len(), 87);
        assert!(find("code-review").is_skill() && find("caveman").is_skill());
        assert!(find("pdf").is_skill(), "별칭(anthropic-skills:pdf)이 스킬이면 스킬");
        assert!(!find("compact").is_skill() && !find("context").is_skill(), "로컬 명령은 스킬이 아니다");
        assert_eq!(l.iter().filter(|c| c.is_skill()).count(), 52);
    }

    #[test]
    fn prompt_suggestion_becomes_event() {
        let flag = Arc::new(AtomicBool::new(false));
        let mut n = ClaudeNormalizer::new(PathBuf::from("/w"), flag);
        let outs = n.on_out(&json!({"type": "prompt_suggestion", "suggestion": "/color blue", "uuid": "u", "session_id": "s"}));
        assert_eq!(events(&outs), vec![&B::PromptSuggestion(porchr_proto::PromptSuggestion { suggestion: "/color blue".into() })]);
        assert!(n.on_out(&json!({"type": "prompt_suggestion", "suggestion": "  "})).is_empty());
    }

    #[test]
    fn local_command_output_becomes_agent_text() {
        let evs_owned = run("slash_commands");
        let evs = events(&evs_owned);
        let texts = turn_texts(&evs);
        assert!(texts.iter().any(|t| t.starts_with("## Context Usage")), "{texts:?}");
        // 모델이 답한 턴(스트리밍)은 assistant 메시지로 한 번 더 내지 않는다
        assert!(texts.iter().any(|t| t.trim() == "ok"), "{texts:?}");
    }

    #[test]
    fn init_names_add_only_unknown_commands() {
        let flag = Arc::new(AtomicBool::new(false));
        let mut n = ClaudeNormalizer::new(PathBuf::from("/w"), flag);
        let init = |names: &[&str]| json!({"type": "system", "subtype": "init", "slash_commands": names, "tools": []});
        // initialize보다 init이 먼저 와도 된다: 이름만 낸다
        let lists = command_lists(&n.on_out(&init(&["compact", "anthropic-skills:pdf"])));
        assert_eq!(lists, vec![vec![AvailableCommand::named("compact"), AvailableCommand::named("anthropic-skills:pdf")]]);
        let resp = json!({"type": "control_response", "response": {"subtype": "success", "request_id": "porchr-init-1", "response": {"commands": [
            {"name": "compact", "description": "Free up context", "argumentHint": "<지시>"},
            {"name": "pdf", "description": "PDF", "argumentHint": "", "aliases": ["anthropic-skills:pdf"]},
        ]}}});
        let lists = command_lists(&n.on_out(&resp));
        assert_eq!(lists.len(), 1);
        assert_eq!(lists[0].iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["compact", "pdf"], "별칭으로 온 이름은 합친다");
        assert_eq!(lists[0][0].hint(), Some("<지시>"));
        assert!(command_lists(&n.on_out(&init(&["compact", "anthropic-skills:pdf"]))).is_empty(), "같으면 내지 않는다");
        let lists = command_lists(&n.on_out(&init(&["compact", "anthropic-skills:pdf", "new-skill", "__remote-workflow"])));
        assert_eq!(lists[0].last(), Some(&AvailableCommand::named("new-skill")), "init에만 있는 이름은 이름만");
        assert_eq!(lists[0].len(), 3);
        // commands_changed: 같은 모양의 새 목록
        let changed = json!({"type": "system", "subtype": "commands_changed", "commands": [{"name": "compact", "description": "새 설명"}]});
        let lists = command_lists(&n.on_out(&changed));
        assert_eq!(lists[0].iter().find(|c| c.name == "compact").map(|c| c.description.as_str()), Some("새 설명"));
        // 오류 답(명령 목록 없음)은 무시한다
        let err = json!({"type": "control_response", "response": {"subtype": "error", "request_id": "porchr-init-2", "error": "x"}});
        assert!(n.on_out(&err).is_empty());
    }

    #[test]
    fn mcp_status_answers_update_mcp_servers() {
        let flag = Arc::new(AtomicBool::new(false));
        let mut n = ClaudeNormalizer::new(PathBuf::from("/w"), flag);
        let status = |list: Value| json!({"type": "control_response", "response": {"subtype": "success", "request_id": "porchr-mcp-1", "response": {"mcpServers": list}}});
        let patch = |outs: Vec<Out>| match outs.as_slice() {
            [Out::Event(B::SessionState(p))] => p.mcp_servers.clone(),
            [] => None,
            other => panic!("{other:?}"),
        };
        let pending = json!([{"name": "porchr", "status": "connected", "config": {}}, {"name": "claude.ai Drive", "status": "pending"}]);
        let got = patch(n.on_out(&status(pending.clone()))).expect("처음 답은 낸다");
        assert_eq!(got.iter().map(|s| (s.name.as_str(), s.status.as_str())).collect::<Vec<_>>(), [("claude.ai Drive", "pending"), ("porchr", "connected")]);
        assert!(patch(n.on_out(&status(pending))).is_none(), "같으면 내지 않는다");
        let connected = json!([{"name": "porchr", "status": "connected"}, {"name": "claude.ai Drive", "status": "connected"}]);
        assert!(patch(n.on_out(&status(connected))).is_some(), "pending이 풀리면 낸다");
        // 첫 init: mcp_servers가 이미 같으면 그 필드는 다시 내지 않는다 (다른 필드는 낸다)
        let init = json!({"type": "system", "subtype": "init", "model": "m", "tools": [], "mcp_servers": [{"name": "porchr", "status": "connected"}, {"name": "claude.ai Drive", "status": "connected"}]});
        let outs = n.on_out(&init);
        let Some(Out::Event(B::SessionState(p))) = outs.first() else { panic!("{outs:?}") };
        assert_eq!(p.model.as_deref(), Some("m"));
        assert!(p.mcp_servers.is_none());
    }

    #[test]
    fn interrupted_turn_becomes_cancelled_and_not_an_error() {
        let outs = run("interrupt");
        let evs = events(&outs);
        assert_eq!(stop_reasons(&evs), vec!["cancelled", "end_turn"]);
        assert!(evs.iter().all(|e| !matches!(e, B::TurnEnded(t) if t.stop_reason == "cancelled" && t.is_error)));
    }

    #[test]
    fn usage_update_comes_before_turn_end() {
        let outs = run("multiturn");
        let evs = events(&outs);
        let i_usage = evs.iter().position(|e| matches!(e, B::UsageUpdate(_))).expect("usage_update가 있어야 한다");
        let i_end = evs.iter().position(|e| matches!(e, B::TurnEnded(_))).unwrap();
        assert!(i_usage < i_end);
        let B::UsageUpdate(u) = evs[i_usage] else { unreachable!() };
        assert_eq!(u.size, 1_000_000);
        assert!(u.used > 20_000, "{u:?}");
        assert_eq!(u.cost.as_ref().map(|c| c.currency.as_str()), Some("USD"));
    }

    #[test]
    fn permission_requests_have_options_and_diff() {
        let outs = run("permission_stdio");
        let reqs: Vec<&PermissionRequest> = outs.iter().filter_map(|o| if let Out::PermissionRequested(r, _) = o { Some(r) } else { None }).collect();
        assert_eq!(reqs.len(), 2);
        let r = reqs[0];
        assert_eq!(r.tool_call.name.as_deref(), Some("Write"));
        assert_eq!(r.tool_call.title.as_deref().map(|t| t.starts_with("Write ")), Some(true));
        assert!(matches!(r.tool_call.content.as_deref(), Some([porchr_proto::ToolCallContent::Diff(_)])));
        let kinds: Vec<PermissionOptionKind> = r.options.iter().map(|o| o.kind).collect();
        assert_eq!(kinds, vec![PermissionOptionKind::AllowOnce, PermissionOptionKind::AllowAlways, PermissionOptionKind::RejectOnce]);
        // 결정은 도구 결과의 _meta에 남는다
        let evs = events(&outs);
        let decisions: Vec<String> = evs
            .iter()
            .filter_map(|e| if let B::ToolCallUpdate(u) = e { u.meta.as_ref()?.pointer("/claude/permissionDecision/source")?.as_str().map(String::from) } else { None })
            .collect();
        assert!(decisions.contains(&"user_temporary".to_string()), "{decisions:?}");
        assert!(decisions.contains(&"user_reject".to_string()), "{decisions:?}");
    }

    #[test]
    fn config_denials_become_failed_tool_updates() {
        let outs = run("permission_host_only");
        let evs = events(&outs);
        let failed: Vec<String> = evs
            .iter()
            .filter_map(|e| match e {
                B::ToolCallUpdate(ToolCallUpdate { status: Some(ToolCallStatus::Failed), content: Some(c), .. }) => Some(format!("{c:?}")),
                _ => None,
            })
            .collect();
        assert!(failed.iter().any(|r| r.contains("haven't granted")), "{failed:?}");
    }

    #[test]
    fn rate_limit_event_becomes_rate_limit() {
        let outs = run("multiturn");
        let r = events(&outs).into_iter().find_map(|e| if let B::RateLimit(r) = e { Some(r.clone()) } else { None }).expect("rate_limit 이벤트");
        assert!(r.five_hour.is_some() && r.seven_day.is_some(), "{r:?}");
    }

    #[test]
    fn recorded_bash_suggestions_split_into_rule_and_mode_answers() {
        let outs = run("allow_session_bash");
        let (r, data) = outs.iter().find_map(|o| if let Out::PermissionRequested(r, d) = o { Some((r, d)) } else { None }).unwrap();
        let ids: Vec<&str> = r.options.iter().map(|o| o.option_id.as_str()).collect();
        assert_eq!(ids, vec!["allow", "allow_session", "allow_session_mode", "reject"]);
        assert_eq!(r.options[1].name, "이번 세션 동안 묻지 않기: Bash(touch porchr-a.txt)");
        assert!(data["suggestions"]["allow_session"].as_array().unwrap().iter().all(|s| s["type"] != "setMode"));
        let reqs = outs.iter().filter(|o| matches!(o, Out::PermissionRequested(..))).count();
        assert_eq!(reqs, 1, "둘째 touch는 묻지 않았다");
    }

    #[test]
    fn recorded_two_questions_single_and_multi() {
        let outs = run("ask_two_questions");
        let q = outs.iter().find_map(|o| if let Out::ElicitationRequested(r, _) = o { Some(r) } else { None }).unwrap();
        let p = &q.requested_schema.properties;
        assert!(matches!(p["q1"], porchr_proto::ElicitationProperty::String(_)));
        assert!(matches!(p["q2"], porchr_proto::ElicitationProperty::Array(_)));
        assert_eq!(p["q2"].options().len(), 3);
    }

    #[test]
    fn ask_user_question_becomes_elicitation() {
        let outs = run("ask_user_question");
        let qs: Vec<&ElicitationRequest> = outs.iter().filter_map(|o| if let Out::ElicitationRequested(r, _) = o { Some(r) } else { None }).collect();
        assert_eq!(qs.len(), 1);
        let q = qs[0];
        assert_eq!(q.message, "좋아하는 색은 무엇인가요?");
        assert_eq!(q.tool_call_id.as_deref(), Some("toolu_01JnjzdK5fpsfuQv7oaRdtBe"));
        let p = &q.requested_schema.properties["q1"];
        assert_eq!(p.title(), Some("색상"));
        let labels: Vec<&str> = p.options().iter().map(|o| o.value.as_str()).collect();
        assert_eq!(labels, vec!["빨강", "파랑"]);
        assert!(!outs.iter().any(|o| matches!(o, Out::PermissionRequested(..))), "권한 요청으로 내지 않는다");
    }

    #[test]
    fn exit_plan_mode_is_plan_approval_and_mode_changes_are_state() {
        let outs = run("exit_plan_mode");
        let reqs: Vec<(&PermissionRequest, &Value)> = outs.iter().filter_map(|o| if let Out::PermissionRequested(r, d) = o { Some((r, d)) } else { None }).collect();
        let (plan, data) = reqs.iter().find(|(r, _)| r.tool_call.name.as_deref() == Some("ExitPlanMode")).expect("계획 승인 요청");
        assert_eq!(plan.tool_call.title.as_deref(), Some("계획 승인"));
        let text = match plan.tool_call.content.as_deref() {
            Some([porchr_proto::ToolCallContent::Content { content: porchr_proto::ContentBlock::Text(t) }]) => t.text.clone(),
            other => panic!("계획 글이 내용에 있어야 한다: {other:?}"),
        };
        assert!(text.starts_with("# Plan: hello.txt"), "{text}");
        let ids: Vec<&str> = plan.options.iter().map(|o| o.option_id.as_str()).collect();
        assert_eq!(ids, vec!["allow", "allow_session", "reject"]);
        assert_eq!(data["suggestions"]["allow_session"][0]["mode"], "acceptEdits");
        // 승인 뒤 claude가 default 모드로 돌아간 것이 상태로 온다
        let modes: Vec<String> = events(&outs).iter().filter_map(|e| if let B::SessionState(p) = e { p.permission_mode.clone() } else { None }).collect();
        assert_eq!(modes, vec!["plan", "default"], "init의 plan, 승인 뒤 status의 default");
    }

    #[test]
    fn session_option_names_what_is_skipped_and_stays_in_session() {
        let outs = run("allow_session");
        let (r, data) = outs.iter().find_map(|o| if let Out::PermissionRequested(r, d) = o { Some((r, d)) } else { None }).unwrap();
        assert_eq!(r.options[1].name, "이번 세션 동안 편집은 묻지 않기");
        assert_eq!(data["suggestions"]["allow_session"][0]["mode"], "acceptEdits");
        // 실제 claude 2.1.316이 `touch`에 준 제안 (2026-11-02): 규칙(localSettings) + 폴더 + 모드
        let bash = json!([
            {"behavior": "allow", "destination": "localSettings", "rules": [{"ruleContent": "touch a.txt", "toolName": "Bash"}], "type": "addRules"},
            {"destination": "session", "directories": ["/w"], "type": "addDirectories"},
            {"destination": "session", "mode": "acceptEdits", "type": "setMode"}
        ]);
        let opts = session_options(&bash);
        assert_eq!(opts.len(), 2, "규칙과 모드는 다른 답이다");
        assert_eq!((opts[0].0, opts[0].1.as_str()), ("allow_session", "이번 세션 동안 묻지 않기: Bash(touch a.txt)"));
        assert_eq!(opts[0].2.as_array().map(Vec::len), Some(2), "규칙과 폴더");
        assert!(opts[0].2.as_array().unwrap().iter().all(|s| s["destination"] == "session"), "설정 파일에 쓰지 않는다");
        assert_eq!((opts[1].0, opts[1].1.as_str()), ("allow_session_mode", "이번 세션 동안 편집은 묻지 않기"));
        assert!(session_options(&Value::Null).is_empty());
        let modes: Vec<String> = events(&outs).iter().filter_map(|e| if let B::SessionState(p) = e { p.permission_mode.clone() } else { None }).collect();
        assert!(modes.ends_with(&["acceptEdits".to_string()]), "세션 동안 허용 뒤 acceptEdits: {modes:?}");
    }

    /// 녹화에서 나온 ACP 종류 이벤트를 모두 ACP SDK로 읽고 다시 써서 같은지 본다 (ADR-0014)
    #[test]
    fn all_recorded_acp_events_match_acp_v1() {
        use agent_client_protocol_schema::v1 as acp;
        fn strip(v: Value) -> Value {
            match v {
                Value::Object(m) => Value::Object(
                    m.into_iter()
                        .filter(|(_, v)| !v.is_null() && v.as_array().is_none_or(|a| !a.is_empty()))
                        .map(|(k, v)| (k, strip(v)))
                        .collect(),
                ),
                Value::Array(a) => Value::Array(a.into_iter().map(strip).collect()),
                other => other,
            }
        }
        let mut checked = 0;
        for name in ["multiturn", "interrupt", "permission_stdio", "permission_host_only", "resume", "ask_user_question", "exit_plan_mode", "allow_session", "allow_session_bash", "ask_two_questions"] {
            for out in run(name) {
                let body = match out {
                    Out::Event(b) if b.is_acp() => b,
                    Out::ElicitationRequested(q, _) => {
                        // 질문은 ACP `elicitation/create`(form 모드, 세션 범위)와 같은 모양이어야 한다. requestId는 porchr 것이라 뺀다
                        let mut mine = serde_json::to_value(&q).unwrap();
                        let o = mine.as_object_mut().unwrap();
                        o.remove("requestId");
                        o.insert("sessionId".into(), json!("s"));
                        let parsed: acp::CreateElicitationRequest = serde_json::from_value(mine.clone()).expect("ACP가 못 읽는 질문");
                        assert_eq!(strip(serde_json::to_value(&parsed).unwrap()), strip(mine));
                        checked += 1;
                        continue;
                    }
                    Out::PermissionRequested(r, _) => {
                        let mine = json!({"sessionId": "s", "toolCall": r.tool_call, "options": r.options});
                        let parsed: acp::RequestPermissionRequest = serde_json::from_value(mine.clone()).expect("ACP가 못 읽는 권한 요청");
                        assert_eq!(strip(serde_json::to_value(&parsed).unwrap()), strip(mine));
                        checked += 1;
                        continue;
                    }
                    _ => continue,
                };
                let ours = serde_json::to_value(&body).unwrap();
                let mut update = ours["payload"].as_object().unwrap().clone();
                update.insert("sessionUpdate".into(), ours["kind"].clone());
                // ACP SDK는 기본값(status pending, kind other)을 쓰지 않는다. 뜻은 같다
                if body.kind() == "tool_call" && update.get("status") == Some(&json!("pending")) {
                    update.remove("status");
                }
                if body.kind() == "tool_call" && update.get("kind") == Some(&json!("other")) {
                    update.remove("kind");
                }
                let n = json!({"sessionId": "s", "update": update});
                let parsed: acp::SessionNotification = serde_json::from_value(n.clone()).unwrap_or_else(|e| panic!("{name}: ACP가 못 읽는다: {e}\n{n}"));
                assert_eq!(strip(serde_json::to_value(&parsed).unwrap()), strip(n), "{name}: {}", body.kind());
                checked += 1;
            }
        }
        assert!(checked > 50, "{checked}");
    }
}
