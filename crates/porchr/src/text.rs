//! 이벤트를 사람이 읽는 글로 찍는다 (`--text`, `prompt --wait`). **요약이다**: 생각은 한 줄, 도구 결과·에이전트 출력은 80자.
//! 받은 것 전부는 JSON 줄(`events`, `prompt --wait --json`)로 본다 (앞부분만 보이는 예외, 원문은 JSON 모드).

use porchr_proto::{AgentOutputKind, ContentBlock, Event, EventBody, PlanEntryStatus, ToolCallContent};
use std::io::Write;

#[derive(Default)]
pub struct Printer {
    mid_line: bool,
    in_thought: bool,
    /// 마지막으로 찍은 상태 줄. 같은 글이면 다시 찍지 않는다 (백그라운드 작업의 도구 호출 id·진행 수만 바뀐 것 등)
    last_state: Option<String>,
}

impl Printer {
    pub fn print(&mut self, ev: &Event) {
        match &ev.body {
            // 서브에이전트 안쪽 글은 본 에이전트 글에 섞지 않고 한 줄로
            EventBody::AgentMessageChunk(c) if c.parent_tool_call_id().is_some() => {
                self.in_thought = false;
                self.line(t!("text.subagent_message", text = short(c.as_text().unwrap_or(""), 80)).into_owned());
            }
            EventBody::AgentThoughtChunk(c) if c.parent_tool_call_id().is_some() => {}
            EventBody::AgentMessageChunk(c) => {
                self.in_thought = false;
                let text = c.as_text().unwrap_or("");
                print!("{text}");
                self.mid_line = !text.ends_with('\n');
            }
            EventBody::AgentThoughtChunk(_) => {
                if !self.in_thought {
                    self.line(t!("text.thinking").into_owned());
                    self.in_thought = true;
                }
            }
            EventBody::SessionState(p) => {
                let parts = state_parts(p);
                // 글로 보일 칸이 없는 상태(모델 표시 이름만)는 찍지 않는다: 글·생각 사이에 빈 상태 줄이 끼지 않게
                let s = t!("text.state", parts = parts.join(", ")).into_owned();
                if !parts.is_empty() && self.last_state.as_deref() != Some(s.as_str()) {
                    self.in_thought = false;
                    self.last_state = Some(s.clone());
                    self.line(s);
                }
            }
            other => {
                self.in_thought = false;
                self.line(summary(other));
            }
        }
        let _ = std::io::stdout().flush();
    }

    fn line(&mut self, s: String) {
        if self.mid_line {
            println!();
            self.mid_line = false;
        }
        println!("{s}");
    }

    pub fn finish(&mut self) {
        if self.mid_line {
            println!();
            self.mid_line = false;
        }
    }
}

/// 줄바꿈 없이 묻는다 (prompt --wait의 권한 질문)
pub fn ask(question: &str) {
    print!("  {question}");
    let _ = std::io::stdout().flush();
}

fn short(s: &str, n: usize) -> String {
    let one_line = s.replace('\n', " ");
    if one_line.chars().count() <= n {
        one_line
    } else {
        format!("{}…", one_line.chars().take(n).collect::<String>())
    }
}

fn pct(v: Option<f64>) -> String {
    v.map(|x| format!("{:.0}%", x * 100.0)).unwrap_or_else(|| "?".into())
}

fn first_text(content: Option<&Vec<ToolCallContent>>) -> String {
    content
        .into_iter()
        .flatten()
        .find_map(|c| match c {
            ToolCallContent::Content { content: ContentBlock::Text(t) } => Some(t.text.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

/// 사람에게 보이는 권한 모드 이름: Claude Code 안쪽 값 `default`(stream-json `init`·settings.json)는 `manual`로.
/// Claude Code 2.1.327의 `--permission-mode` 고르기와 터미널 모드 줄(`⏸ manual mode on`)이 쓰는 이름이다. 기록은 받은 그대로 둔다
pub(crate) fn mode_name(mode: &str) -> &str {
    if mode == "default" { "manual" } else { mode }
}

/// 상태 줄에 보일 칸들 (`[상태] …`). 모델 표시 이름은 글로 보이지 않는다 (모델 id가 보인다)
fn state_parts(p: &porchr_proto::SessionStatePatch) -> Vec<String> {
    let mut parts = vec![];
    if let Some(s) = p.state {
        parts.push(s.name().into());
    }
    if let Some(m) = &p.model {
        parts.push(t!("text.state.model", model = m).into_owned());
    }
    if let Some(l) = &p.login {
        parts.push(if l == "subscription" { t!("text.state.login_subscription") } else { t!("text.state.login", login = l) }.into_owned());
    }
    if let Some(m) = &p.permission_mode {
        parts.push(if m == "bypassPermissions" { t!("text.state.permission_mode_bypass", mode = m) } else { t!("text.state.permission_mode", mode = mode_name(m)) }.into_owned());
    }
    if let Some(t) = p.tools {
        parts.push(t!("text.state.tools", n = t).into_owned());
    }
    if let Some(m) = &p.mcp_servers {
        let waiting = m.iter().filter(|s| s.status == "pending").count();
        parts.push(if waiting > 0 { t!("text.state.mcp_connecting", n = m.len(), connecting = waiting) } else { t!("text.state.mcp", n = m.len()) }.into_owned());
    }
    if let Some(v) = &p.agent_version {
        parts.push(format!("CLI {v}"));
    }
    if let Some(e) = &p.effort {
        parts.push(match &e.level {
            Some(l) => t!("text.state.effort", level = l),
            None => t!("text.state.effort_none"),
        }.into_owned());
    }
    // 작업마다 종류(서브에이전트면 그 종류)와 설명, 받은 그대로
    if let Some(b) = &p.background_tasks {
        parts.push(if b.is_empty() {
            t!("text.state.background_none").into_owned()
        } else {
            let tasks: Vec<String> = b
                .iter()
                .map(|t| format!("{} {}", t.subagent_type.as_deref().unwrap_or(&t.task_type), t.description.as_deref().unwrap_or("")).trim_end().to_string())
                .collect();
            t!("text.state.background", n = b.len(), tasks = tasks.join(" · ")).into_owned()
        });
    }
    parts
}

fn summary(b: &EventBody) -> String {
    match b {
        EventBody::SessionState(p) => t!("text.state", parts = state_parts(p).join(", ")).into_owned(),
        // 질문에 붙인 그림: 기록은 세션 폴더의 그림 파일을 가리킨다 (porchr#30)
        EventBody::UserMessageChunk(c) => match &c.content {
            ContentBlock::ResourceLink(l) => t!("text.user_image", name = l.name, mime = l.mime_type.as_deref().unwrap_or("?"), uri = l.uri).into_owned(),
            _ => format!("> {}", c.as_text().unwrap_or("")),
        },
        EventBody::ToolCall(t) if t.parent_tool_call_id().is_some() => t!("text.subagent_tool", title = t.title).into_owned(),
        EventBody::ToolCall(t) => t!("text.tool", title = t.title).into_owned(),
        EventBody::ToolCallUpdate(u) => {
            let st = u.status.map(|s| format!("{s:?}").to_lowercase()).unwrap_or_else(|| "update".into());
            t!("text.tool_result", status = st, text = short(&first_text(u.content.as_ref()), 80)).into_owned()
        }
        EventBody::Plan(p) => {
            let done = p.entries.iter().filter(|e| e.status == PlanEntryStatus::Completed).count();
            t!("text.plan", n = p.entries.len(), done = done).into_owned()
        }
        EventBody::AvailableCommandsUpdate(c) => t!("text.commands", n = c.available_commands.len()).into_owned(),
        EventBody::UsageUpdate(u) => {
            let ratio = if u.size > 0 { u.used as f64 / u.size as f64 } else { 0.0 };
            t!("text.context", used = u.used / 1000, size = u.size / 1000, pct = pct(Some(ratio))).into_owned()
        }
        EventBody::PermissionRequest(p) => {
            let title = p.tool_call.title.as_deref().unwrap_or("?");
            let opts: Vec<&str> = p.options.iter().map(|o| o.name.as_str()).collect();
            t!("text.permission_request", title = title, options = opts.join(" / ")).into_owned()
        }
        EventBody::PermissionResolved(p) => {
            let sent = p.sent_message.as_deref().filter(|s| Some(*s) != p.message.as_deref()).map(|s| format!(" {}", t!("text.sent_to_agent", text = short(s, 80))));
            let message = match p.sent_after_turn {
                true => t!("text.sent_after_turn").into_owned(),
                false => p.message.as_deref().map(|m| short(m, 80)).unwrap_or_default(),
            };
            t!("text.permission_resolved", decision = p.decision.name(), by = p.by, message = message, sent = sent.unwrap_or_default()).into_owned()
        }
        EventBody::ElicitationRequest(r) => {
            let qs: Vec<String> = r
                .requested_schema
                .properties
                .iter()
                .map(|(k, p)| {
                    let opts: Vec<&str> = p.options().iter().map(|o| o.title.as_str()).collect();
                    let q = p.description().unwrap_or(k);
                    if opts.is_empty() { format!("{k}: {q}") } else { format!("{k}: {q} ({})", opts.join(" / ")) }
                })
                .collect();
            t!("text.question", questions = qs.join(" · ")).into_owned()
        }
        EventBody::ElicitationResolved(r) => {
            let answers: Vec<String> = r.content.iter().flatten().map(|(k, v)| format!("{k}={}", v.display())).collect();
            let tail = if answers.is_empty() { r.message.as_deref().map(|m| short(m, 80)).unwrap_or_default() } else { answers.join(", ") };
            let sent = r.sent_message.as_deref().map(|s| format!(" {}", t!("text.sent_to_agent", text = short(s, 80)))).unwrap_or_default();
            t!("text.answer", action = r.action.name(), by = r.by, tail = tail, sent = sent).into_owned()
        }
        EventBody::RateLimit(u) => t!("text.rate_limit", five_hour = pct(u.five_hour), seven_day = pct(u.seven_day)).into_owned(),
        EventBody::TurnEnded(t) => {
            let errors = t.errors.as_ref().map(|e| format!(" · {}", t!("text.turn_errors", text = short(&e.join(" / "), 80)))).unwrap_or_default();
            match t.cost_estimate_usd {
                Some(c) => t!("text.turn_ended_cost", reason = t.stop_reason, errors = errors, cost = format!("{c:.3}")).into_owned(),
                None => t!("text.turn_ended", reason = t.stop_reason, errors = errors).into_owned(),
            }
        }
        EventBody::AgentOutput(o) => {
            let body = o.text.clone().unwrap_or_else(|| o.raw.to_string());
            let label = match o.kind {
                AgentOutputKind::Interrupted => t!("text.interrupted").into_owned(),
                // CLI 자체의 세션끼리 메시지로 받은 글: 보낸 세션은 보낸 쪽이 댄 이름, 없으면 주소.
                // 같은 세션 안 백그라운드 서브에이전트가 보낸 글·끝 보고면 그렇게
                AgentOutputKind::PeerMessage => {
                    let peer = o.meta.as_ref().map(|m| &m["porchr"]["peer"]);
                    let field = |k: &str| peer.and_then(|p| p[k].as_str()).filter(|s| !s.is_empty()).map(String::from);
                    let cli = field("cli").unwrap_or_else(|| "?".into());
                    let handback = peer.is_some_and(|p| p["handback"] == true);
                    match field("task") {
                        Some(task) => {
                            let name = field("name").unwrap_or(task);
                            if handback {
                                t!("text.peer_handback", cli = cli, name = name).into_owned()
                            } else {
                                t!("text.peer_task", cli = cli, name = name).into_owned()
                            }
                        }
                        None => t!("text.peer_message", cli = cli, name = field("name").or_else(|| field("from")).unwrap_or_else(|| "?".into())).into_owned(),
                    }
                }
                _ => t!("text.agent_output", source = o.source).into_owned(),
            };
            format!("[{label}] {}", short(&body, 80))
        }
        EventBody::AgentLaunch(l) => {
            let args: usize = l.args.iter().map(|g| g.args.len()).sum();
            let how = match (&l.cleared_from, l.resume) {
                // 새로 띄운 것이 아니라 /clear로 넘어온 프로세스
                (Some(from), _) => t!("text.launch.cleared_from", id = short_id(from)),
                (None, true) => t!("text.launch.resume"),
                (None, false) => t!("text.launch.new"),
            };
            let mut parts = vec![format!("{} {how}", l.command), t!("text.launch.args", n = args).into_owned()];
            for m in &l.mcp_servers {
                let chars = m.instructions.as_deref().map_or(0, |i| i.chars().count());
                parts.push(t!("text.launch.mcp", name = m.name, tools = m.tools.len(), chars = chars).into_owned());
            }
            if !l.env_removed.is_empty() {
                parts.push(t!("text.launch.env_removed", names = l.env_removed.join(" ")).into_owned());
            }
            if !l.env_passed.is_empty() {
                parts.push(t!("text.launch.env_passed", names = l.env_passed.join(" ")).into_owned());
            }
            if !l.env_set.is_empty() {
                parts.push(t!("text.launch.env_set", names = l.env_set.join(" ")).into_owned());
            }
            t!("text.launch", agent = l.agent, parts = parts.join(" · ")).into_owned()
        }
        EventBody::Error(e) => t!("text.error", message = e.message).into_owned(),
        EventBody::SessionCleared(c) => match (&c.cleared_from, &c.cleared_to) {
            (Some(from), _) => t!("text.cleared_from", id = short_id(from), trigger = c.trigger.as_deref().unwrap_or("-")).into_owned(),
            (None, Some(to)) => t!("text.cleared_to", id = short_id(to), trigger = c.trigger.as_deref().unwrap_or("-")).into_owned(),
            (None, None) => t!("text.cleared", trigger = c.trigger.as_deref().unwrap_or("-")).into_owned(),
        },
        EventBody::PromptSuggestion(p) => t!("text.prompt_suggestion", text = p.suggestion).into_owned(),
        EventBody::SessionMessage(m) => match m.kind {
            porchr_proto::SessionMessageKind::Result => {
                let stop_reason = m.stop_reason.as_deref().unwrap_or("-");
                t!("text.session_result", id = short_id(&m.from_session_id), stop_reason = stop_reason, text = m.text).into_owned()
            }
            porchr_proto::SessionMessageKind::Handoff => t!("text.session_handoff", id = short_id(&m.from_session_id), text = m.text).into_owned(),
            _ => t!("text.session_message", id = short_id(&m.from_session_id), text = m.text).into_owned(),
        },
        EventBody::FlowHandoff(h) => {
            let mut notes = vec![];
            if h.by == porchr_proto::HandoffBy::User {
                notes.push(t!("text.flow_handoff.by_user").into_owned());
            }
            if h.edited {
                notes.push(t!("text.flow_handoff.edited").into_owned());
            }
            let notes = if notes.is_empty() { String::new() } else { format!(" · {}", notes.join(" · ")) };
            let (from, to) = (&h.from, &h.to);
            let (from_id, to_id) = (short_id(&from.session_id), short_id(&to.session_id));
            t!("text.flow_handoff", from = from.index, from_name = from.name, from_id = from_id, to = to.index, to_name = to.name, to_id = to_id, notes = notes).into_owned()
        }
        // 사용량 한도 자동 이어 가기: 보낸 글은 그대로 (porchr가 더한 입력도 사용자가 본다)
        EventBody::AutoContinue(a) => {
            use porchr_proto::{AutoContinueState as S, AutoContinueStop as R};
            let resets = local_time(a.resets_at * 1000);
            let n = a.attempt.unwrap_or(0);
            match a.state {
                S::Waiting => t!("text.auto_continue.waiting", resets = resets, at = local_time(a.continue_at.unwrap_or(a.resets_at * 1000)), n = n, max = a.max_attempts).into_owned(),
                S::Continued => t!("text.auto_continue.continued", n = n, max = a.max_attempts, text = a.text.as_deref().unwrap_or("")).into_owned(),
                S::Stopped | S::Unknown => {
                    let why = match a.reason {
                        Some(R::MaxAttempts) => t!("text.auto_continue.max", max = a.max_attempts),
                        Some(R::TooFar) => t!("text.auto_continue.too_far", resets = resets),
                        Some(R::Cancelled) => t!("text.auto_continue.cancelled"),
                        Some(R::Prompted) => t!("text.auto_continue.prompted"),
                        Some(R::AgentStarted) => t!("text.auto_continue.agent_started"),
                        Some(R::HandedOff) => t!("text.auto_continue.handed_off"),
                        Some(R::Slept) => t!("text.auto_continue.slept"),
                        Some(R::CoreRestarted) => t!("text.auto_continue.core_restarted"),
                        Some(R::Failed) => t!("text.auto_continue.failed"),
                        Some(R::Unknown) | None => t!("text.auto_continue.unknown"),
                    };
                    t!("text.auto_continue.stopped", why = why).into_owned()
                }
            }
        }
        EventBody::SessionRenamed(r) => {
            let source = match r.source {
                porchr_proto::TitleSource::User => t!("text.renamed.user"),
                porchr_proto::TitleSource::Agent => t!("text.renamed.agent"),
                porchr_proto::TitleSource::Prompt | porchr_proto::TitleSource::Unknown => t!("text.renamed.prompt"),
            };
            match r.title.as_deref() {
                Some(title) => t!("text.renamed", title = title, source = source, previous = r.previous.as_deref().unwrap_or("-")).into_owned(),
                // 이름 없음으로 (자동 이름이 없는데 사용자 이름을 지웠다): 출처를 말하지 않는다
                None => t!("text.renamed_none", previous = r.previous.as_deref().unwrap_or("-")).into_owned(),
            }
        }
        EventBody::AgentSessionAdopted(a) => {
            let title = a.title.as_deref().unwrap_or("-");
            if a.fork {
                t!("text.adopted_fork", id = a.agent_session_id, cwd = a.cwd, title = title).into_owned()
            } else {
                t!("text.adopted", id = a.agent_session_id, cwd = a.cwd, title = title).into_owned()
            }
        }
        // 앞 대화는 CLI가 준 글 그대로 (에이전트 출력은 편집하지 않는다)
        EventBody::PriorConversation(p) => match (&p.text, &p.error) {
            (Some(text), _) => t!("text.prior_conversation", id = short_id(&p.agent_session_id), text = text).into_owned(),
            (None, error) => t!("text.prior_conversation_failed", id = short_id(&p.agent_session_id), error = error.as_deref().unwrap_or("-")).into_owned(),
        },
        EventBody::SessionForked(f) => match (&f.forked_from, &f.forked_to) {
            (Some(from), _) => t!("text.forked_from", id = short_id(from)).into_owned(),
            (None, Some(to)) => t!("text.forked_to", id = short_id(to)).into_owned(),
            (None, None) => t!("text.forked").into_owned(),
        },
        EventBody::TurnRewound(r) => t!("text.turn_rewound", text = short(&r.text, 80)).into_owned(),
        EventBody::AvailableModels(m) => t!("text.models", n = m.models.len()).into_owned(),
        EventBody::AgentSpec(c) => spec_summary(c),
        EventBody::AgentMessageChunk(_) | EventBody::AgentThoughtChunk(_) => unreachable!(),
    }
}

// ── porchr search ───────────────────────────

use porchr_proto::rpc::{SearchHit, SearchKind};

/// 결과 줄의 종류 이름 (영어는 `--kind`에 쓰는 이름과 같다)
pub fn kind_label(k: SearchKind) -> String {
    match k {
        SearchKind::User => t!("text.kind.user"),
        SearchKind::Agent => t!("text.kind.agent"),
        SearchKind::Thought => t!("text.kind.thought"),
        SearchKind::Tool => t!("text.kind.tool"),
        SearchKind::Ask => t!("text.kind.ask"),
        SearchKind::Output => t!("text.kind.output"),
        SearchKind::Message => t!("text.kind.message"),
        SearchKind::Unknown => "?".into(),
    }
    .into_owned()
}

/// 터미널 칸 수 (한글은 두 칸)
fn width(s: &str) -> usize {
    s.chars().map(|c| if matches!(c as u32, 0x1100..=0x11FF | 0x3130..=0x318F | 0xAC00..=0xD7A3) { 2 } else { 1 }).sum()
}

fn pad(s: &str, cols: usize) -> String {
    format!("{s}{}", " ".repeat(cols.saturating_sub(width(s))))
}

/// 결과 한 줄: `시각  id:seq  종류  …앞뒤 글…`. 서브에이전트 안쪽이면 종류 앞에 `↳`. `color`면 찾은 말을 칠한다
pub fn search_line(h: &SearchHit, time: &str, color: bool) -> String {
    let id: String = h.session_id.chars().take(8).collect();
    let at = h.seq.map_or_else(|| "-".into(), |seq| seq.to_string());
    let kind = format!("{}{}", if h.parent_tool_call_id.is_some() { "↳" } else { "" }, kind_label(h.kind));
    let mut snippet = String::new();
    let mut spans = h.matches.iter().peekable();
    for (i, c) in h.snippet.chars().enumerate() {
        if color && spans.peek().is_some_and(|m| m.start == i) {
            snippet.push_str("\x1b[1;31m");
        }
        snippet.push(c);
        if color && spans.peek().is_some_and(|m| m.end == i + 1) {
            snippet.push_str("\x1b[0m");
            spans.next();
        }
    }
    format!("{time}  {}  {}  {snippet}", pad(&format!("{id}:{at}"), 14), pad(&kind, 7))
}

/// 명령줄 인자 → 검색어. 셸 따옴표로 묶어 빈칸이 든 인자(`porchr search "오른쪽 창"`)는 한 말로 (`"…"`로 감싼다).
/// `"`가 든 인자는 사용자가 쓴 그대로 둔다
pub fn query_from_args(words: &[String]) -> String {
    words
        .iter()
        .map(|w| if w.chars().any(char::is_whitespace) && !w.contains('"') { format!("\"{w}\"") } else { w.clone() })
        .collect::<Vec<_>>()
        .join(" ")
}

/// 바이트 → 사람이 읽는 크기 (1024 단위, 소수 한 자리: `512 B`, `1.5 KB`, `12.3 MB`)
pub fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u + 1 < UNITS.len() {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

/// 유닉스 밀리초 → 이 컴퓨터 시간대의 `MM-DD HH:MM`
pub fn local_time(ms: u64) -> String {
    let secs = (ms / 1000) as libc::time_t;
    // SAFETY: localtime_r은 넘긴 tm에만 쓴다
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&secs, &mut tm) }.is_null() {
        return "??-?? ??:??".into();
    }
    format!("{:02}-{:02} {:02}:{:02}", tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min)
}

/// `porchr usage`: 에이전트마다 받은 때·세션, 상태, 한도 창마다 쓴 비율·풀리는 때·상태, 추가 사용량.
/// 창 이름·상태 값은 에이전트 CLI가 준 그대로 (모르는 창도 보인다). 창이 없는 값(옛 CLI)이면 5시간·7일 칸.
/// 풀리는 때가 `now_ms`보다 앞인 창은 "지남"을 붙인다: 받은 뒤 답이 없었으면 그 창의 값은 옛 값이다
pub fn usage_text(r: &porchr_proto::rpc::UsageResult, now_ms: u64) -> String {
    if r.agents.is_empty() {
        return format!("{}\n", t!("text.usage.none"));
    }
    let mut out = String::new();
    for a in &r.agents {
        let u = &a.rate_limit;
        let source = match a.source {
            porchr_proto::rpc::UsageSource::Event => t!("text.usage.source_event"),
            porchr_proto::rpc::UsageSource::GetUsage => t!("text.usage.source_get_usage"),
        };
        out.push_str(&format!("{}\n", t!("text.usage.agent", agent = a.agent, time = local_time(a.ts), session = short_id(&a.session_id), source = source)));
        match (&u.status, &u.limit_type) {
            (Some(s), Some(l)) => out.push_str(&format!("  {}\n", t!("text.usage.status_limit", status = s, limit = l))),
            (Some(s), None) => out.push_str(&format!("  {}\n", t!("text.usage.status", status = s))),
            _ => {}
        }
        let windows: Vec<porchr_proto::RateWindow> = if u.windows.is_empty() {
            [("five_hour", u.five_hour), ("seven_day", u.seven_day)]
                .into_iter()
                .filter(|(_, v)| v.is_some())
                .map(|(name, v)| porchr_proto::RateWindow { name: name.into(), utilization: v, resets_at: None, status: None })
                .collect()
        } else {
            u.windows.clone()
        };
        let name_cols = windows.iter().map(|w| width(&w.name)).max().unwrap_or(0);
        for w in &windows {
            let mut line = format!("  {}  {:>4}", pad(&w.name, name_cols), pct(w.utilization));
            if let Some(t) = w.resets_at.map(|s| s.saturating_mul(1000)) {
                line.push_str(&format!("  {}", t!("text.usage.resets", time = local_time(t))));
                if t < now_ms {
                    line.push_str(&format!(" {}", t!("text.usage.reset_passed")));
                }
            }
            if let Some(s) = &w.status {
                line.push_str(&format!("  {s}"));
            }
            out.push_str(&line);
            out.push('\n');
        }
        if u.overage_status.is_some() || u.overage_disabled_reason.is_some() || u.using_overage == Some(true) {
            let mut line = t!("text.usage.overage", status = u.overage_status.as_deref().unwrap_or("?")).into_owned();
            if let Some(why) = &u.overage_disabled_reason {
                line.push_str(&format!(" ({why})"));
            }
            if u.using_overage == Some(true) {
                line.push_str(&format!(" · {}", t!("text.usage.overage_using")));
            }
            out.push_str(&format!("  {line}\n"));
        }
    }
    out
}

/// 값을 정한 곳 (`porchr setup`의 새 세션 줄, `porchr spec`)
fn origin_name(o: porchr_proto::ValueOrigin) -> std::borrow::Cow<'static, str> {
    use porchr_proto::ValueOrigin;
    match o {
        ValueOrigin::Session => t!("text.setup.origin.session"),
        ValueOrigin::Config => t!("text.setup.origin.config"),
        ValueOrigin::Setup => t!("text.setup.origin.setup"),
        ValueOrigin::Agent => t!("text.setup.origin.agent"),
        ValueOrigin::AgentPick => t!("text.setup.origin.agent_pick"),
        ValueOrigin::Stricter => t!("text.setup.origin.stricter"),
        ValueOrigin::Unknown => t!("text.setup.origin.unknown"),
    }
}

/// spec의 모델·effort 칸 둘: `model sonnet (세션 옵션) · effort 넘기지 않음`
fn spec_fields(spec: &porchr_proto::AgentSpec) -> String {
    let field = |name: &str, value: &Option<String>, origin: Option<porchr_proto::ValueOrigin>| match (value, origin) {
        (Some(v), Some(o)) => format!("{name} {v} ({})", origin_name(o)),
        (Some(v), None) => format!("{name} {v}"),
        (None, _) => format!("{name} {}", t!("text.spec.not_passed")),
    };
    format!("{} · {}", field("model", &spec.model, spec.model_origin), field("effort", &spec.effort, spec.effort_origin))
}

/// spec 칸 끝의 표시: 턴 끝에 보냄, 에이전트가 알린 값과 다름 (앞에 ` · `씩)
fn spec_marks(spec: &porchr_proto::AgentSpec) -> String {
    let mut marks = String::new();
    if spec.pending {
        marks.push_str(&format!(" · {}", t!("text.spec_when_turn_end")));
    }
    if spec.model_differs {
        marks.push_str(&format!(" · {}", t!("text.spec.model_differs")));
    }
    if spec.effort_differs {
        marks.push_str(&format!(" · {}", t!("text.spec.effort_differs")));
    }
    marks
}

/// `porchr spec <세션>` 한 줄: 모델·effort와 정한 곳, 권한 모드 (정한 것, 없으면 띄울 때 정하나 CLI 자기 설정인가: 띄울 때 넘길 모드를
/// 코어가 알리면 그 모드와 정한 곳), 표시
pub fn spec_show(i: &porchr_proto::SessionInfo) -> String {
    let spec = i.spec.clone().unwrap_or_default();
    let mode = match (i.agent_permission_mode.as_deref().or(i.permission_mode.as_deref()), &i.launch_permission_mode) {
        (Some(m), _) => mode_name(m).to_string(),
        (None, Some(l)) if !i.started => t!("text.spec.mode_launch", mode = mode_name(&l.mode), origin = origin_name(l.origin)).into_owned(),
        (None, None) if !i.started => t!("text.spec.mode_at_launch").into_owned(),
        (None, _) => t!("text.spec.mode_cli").into_owned(),
    };
    format!("{} · permission {mode}{}", spec_fields(&spec), spec_marks(&spec))
}

/// `porchr spec <세션> --model …`의 결과 줄: 바꾼 뒤 spec(권한 모드를 바꿨으면 그 모드도), 모델·effort가 언제 가나와 바로 보냈으면 알린 값
pub fn spec_set_lines(r: &porchr_proto::rpc::SpecSetResult) -> Vec<String> {
    use porchr_proto::SpecDelivery;
    let mut first = spec_fields(&r.spec);
    if let Some(m) = &r.permission_mode {
        first.push_str(&format!(" · permission {}", mode_name(&m.mode)));
    }
    let mut lines = vec![first];
    if let Some(d) = r.delivery {
        let mut second = match d {
            SpecDelivery::Now => t!("text.spec_when_now"),
            SpecDelivery::TurnEnd => t!("text.spec_when_turn_end"),
            SpecDelivery::NextLaunch => t!("text.spec_when_next_launch"),
            SpecDelivery::Unknown => "?".into(),
        }
        .into_owned();
        if let Some(rep) = &r.reported {
            second.push_str(&t!("text.spec_reported", values = spec_values(rep)));
        }
        let mut marks = spec_marks(&r.spec);
        // 턴 끝에 보냄은 위 글이 이미 말한다
        if d == SpecDelivery::TurnEnd {
            marks = marks.replacen(&format!(" · {}", t!("text.spec_when_turn_end")), "", 1);
        }
        second.push_str(&marks);
        lines.push(second);
    }
    lines
}

/// `porchr setup`: 처음 실행 창과 같은 것을 글로. 셋은 manual → auto → bypass, bypass에는 Claude Code의 경고 원문
pub fn setup_text(a: &porchr_proto::AgentSetup) -> String {
    let mut out = format!("{}\n", t!("text.setup.title", agent = a.agent));
    for e in &a.errors {
        out.push_str(&format!("  ! {e}\n"));
    }
    let answer = a.answer.clone().unwrap_or_else(|| t!("text.setup.not_chosen").into_owned());
    out.push_str(&format!("  {}\n", t!("text.setup.answer", answer = answer)));
    let value = a.config_value.clone().unwrap_or_else(|| t!("text.setup.none").into_owned());
    out.push_str(&format!("  {}\n", t!("text.setup.config", agent = a.agent, value = value)));
    let effective = match &a.effective {
        None => t!("text.setup.not_passed", agent = a.agent).into_owned(),
        Some(e) => format!("{} ({})", e.mode, origin_name(e.origin)),
    };
    out.push_str(&format!("  {}\n", t!("text.setup.new_session", mode = effective)));
    if a.config_value.is_some() {
        out.push_str(&format!("  {}\n", t!("text.setup.config_wins")));
    }
    out.push('\n');
    for (i, c) in a.choices.iter().enumerate() {
        let now = if a.answer.as_deref() == Some(c.choice.as_str()) { format!(" {}", t!("text.setup.current")) } else { String::new() };
        out.push_str(&format!("  {}. {}{now}  {}\n", i + 1, c.choice, c.description));
        if let Some(w) = &c.agent_warning {
            out.push_str(&format!("     {}:\n     {}\n", w.source, w.title));
            for l in &w.lines {
                out.push_str(&format!("     {l}\n"));
            }
            if let Some(u) = &w.url {
                out.push_str(&format!("     {u}\n"));
            }
        }
    }
    out
}

/// `porchr setup`의 조작 플러그인 답 한 줄. 코어는 이름만 안다: 깔렸는지, 설정 파일 `[ui] plugins`에 밀리는지는 porchr-ui가 본다
pub fn keymap_text(r: &porchr_proto::SetupResult) -> String {
    match &r.keymap {
        Some(name) => format!("{}\n", t!("text.setup.keymap", name = name)),
        None => format!("{}\n", t!("text.setup.keymap", name = t!("text.setup.keymap_not_chosen"))),
    }
}

/// 세션 id 앞 8글자
fn short_id(id: &str) -> String {
    id.chars().take(8).collect()
}

/// spec 칸들을 `model opus · effort high · permission plan`처럼 (값이 없는 칸은 뺀다)
fn spec_values(v: &porchr_proto::SpecValues) -> String {
    let parts: Vec<String> = [("model", &v.model), ("effort", &v.effort), ("permission", &v.permission_mode)]
        .into_iter()
        .filter_map(|(k, v)| v.as_ref().map(|v| format!("{k} {v}")))
        .collect();
    if parts.is_empty() { "-".into() } else { parts.join(" · ") }
}

fn spec_summary(c: &porchr_proto::AgentSpecChanged) -> String {
    use porchr_proto::{SpecDelivery, SpecPhase};
    match c.phase {
        SpecPhase::Requested => {
            let when = match c.delivery {
                Some(SpecDelivery::Now) | None => t!("text.spec_when_now"),
                Some(SpecDelivery::TurnEnd) => t!("text.spec_when_turn_end"),
                Some(SpecDelivery::NextLaunch) => t!("text.spec_when_next_launch"),
                Some(SpecDelivery::Unknown) => "?".into(),
            };
            t!("text.spec_requested", values = spec_values(&c.spec), by = c.by.as_deref().unwrap_or("-"), when = when).into_owned()
        }
        SpecPhase::Applied => {
            let reported = match &c.reported {
                Some(r) if c.model_differs || c.effort_differs => t!("text.spec_reported", values = spec_values(r)).into_owned(),
                _ => String::new(),
            };
            t!("text.spec_applied", values = spec_values(&c.spec), reported = reported).into_owned()
        }
        SpecPhase::Rejected | SpecPhase::Unknown => {
            t!("text.spec_rejected", failed = c.failed.join(", "), values = spec_values(&c.spec), error = c.error.as_deref().unwrap_or("-")).into_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use porchr_proto::rpc::SearchSpan;

    fn hit(kind: SearchKind, seq: Option<u64>, snippet: &str, matches: Vec<SearchSpan>) -> SearchHit {
        SearchHit {
            session_id: "b4cac0f4-1111-2222-3333-444455556666".into(),
            seq,
            kind,
            ts: 0,
            cwd: "/w".into(),
            title: Some("세션".into()),
            parent_tool_call_id: None,
            snippet: snippet.into(),
            matches,
        }
    }

    fn ko() {
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
    }

    /// 풀리는 때가 지난 창은 그렇다고 (받은 뒤 한동안 답이 없으면 옛 값이다)
    #[test]
    fn usage_text_marks_windows_whose_reset_has_passed() {
        use porchr_proto::rpc::{AgentUsage, UsageResult};
        use porchr_proto::{RateLimit, RateWindow};
        let w = |name: &str, t: u64| RateWindow { name: name.into(), utilization: Some(0.5), resets_at: Some(t), status: Some("allowed".into()) };
        let r = UsageResult {
            agents: vec![AgentUsage {
                agent: "claude".into(),
                rate_limit: RateLimit { windows: vec![w("five_hour", 1794733800), w("seven_day", 1795021200)], ..Default::default() },
                ts: 1794718990400,
                session_id: "3575b887".into(),
                source: Default::default(),
            }],
        };
        let after_five = 1794733800 * 1000 + 1;
        ko();
        let text = usage_text(&r, after_five);
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[1].starts_with("  five_hour") && lines[1].contains(&format!("풀리는 때 {} (지남)", local_time(1794733800 * 1000))), "{text}");
        assert!(lines[2].starts_with("  seven_day") && !lines[2].contains("지남"), "{text}");
        assert!(!usage_text(&r, 1794733800 * 1000).contains("지남"), "풀리는 때 그 순간은 아직");
    }

    #[test]
    fn usage_text_shows_every_window_and_overage() {
        use porchr_proto::rpc::{AgentUsage, UsageResult};
        use porchr_proto::{RateLimit, RateWindow};
        ko();
        assert_eq!(usage_text(&UsageResult::default(), 0), "(받은 사용량이 없다: 에이전트가 아직 한 번도 알리지 않았다. 에이전트가 답할 때 온다)\n");
        let w = |name: &str, u: f64, t: u64, s: &str| RateWindow { name: name.into(), utilization: Some(u), resets_at: Some(t), status: Some(s.into()) };
        let rate = RateLimit {
            status: Some("allowed".into()),
            five_hour: Some(0.09),
            seven_day: Some(0.22),
            resets_at: Some(1794733800),
            windows: vec![w("five_hour", 0.09, 1794733800, "allowed"), w("seven_day_opus", 0.875, 1795021200, "allowed_warning")],
            limit_type: Some("five_hour".into()),
            overage_status: Some("rejected".into()),
            overage_disabled_reason: Some("org_level_disabled_until".into()),
            using_overage: Some(false),
        };
        let one = |rate_limit: RateLimit| UsageResult { agents: vec![AgentUsage { agent: "claude".into(), rate_limit, ts: 1794718990400, session_id: "3575b887-7e39-4ef8".into(), source: Default::default() }] };
        let (got, at) = (local_time(1794718990400), |s: u64| local_time(s * 1000));
        assert_eq!(
            usage_text(&one(rate.clone()), 1794718990400),
            format!(
                "claude  받은 때 {got} · 세션 3575b887 · 에이전트가 알린 값 (rate_limit)\n  상태 allowed (가장 가까운 한도 five_hour)\n  five_hour         9%  풀리는 때 {}  allowed\n  seven_day_opus   88%  풀리는 때 {}  allowed_warning\n  추가 사용량: rejected (org_level_disabled_until)\n",
                at(1794733800),
                at(1795021200)
            )
        );
        // 창이 없는 값(옛 CLI): 5시간·7일 칸. 추가 사용량을 쓰는 중이면 그렇다고
        let old = RateLimit { status: Some("allowed_warning".into()), five_hour: Some(0.5), seven_day: Some(0.25), overage_status: Some("allowed".into()), using_overage: Some(true), ..Default::default() };
        assert_eq!(
            usage_text(&one(old), 1794718990400),
            format!("claude  받은 때 {got} · 세션 3575b887 · 에이전트가 알린 값 (rate_limit)\n  상태 allowed_warning\n  five_hour   50%\n  seven_day   25%\n  추가 사용량: allowed · 지금 쓰는 중\n")
        );
    }

    #[test]
    fn a_prompt_image_is_one_line_with_its_name_type_and_file() {
        ko();
        use porchr_proto::{ContentChunk, ResourceLink};
        let link = ResourceLink { uri: "file:///s/images/1.png".into(), name: "Image #1".into(), mime_type: Some("image/png".into()) };
        let chunk = ContentChunk { content: ContentBlock::ResourceLink(link), message_id: None, meta: None };
        assert_eq!(summary(&EventBody::UserMessageChunk(chunk)), "> [그림] Image #1 (image/png) file:///s/images/1.png");
        assert_eq!(summary(&EventBody::UserMessageChunk(ContentChunk::text("[Image #1] 무슨 색?", None))), "> [Image #1] 무슨 색?");
    }

    #[test]
    fn state_line_shows_effort_and_background_tasks() {
        ko();
        use porchr_proto::{AppliedEffort, BackgroundTask, SessionStatePatch};
        let task = |ty: &str, sub: Option<&str>, d: &str| BackgroundTask {
            task_id: "t".into(),
            task_type: ty.into(),
            description: Some(d.into()),
            subagent_type: sub.map(String::from),
            parent_task_id: None,
            tool_call_id: None,
            progress: None,
        };
        let p = SessionStatePatch {
            effort: Some(AppliedEffort { level: Some("xhigh".into()) }),
            background_tasks: Some(vec![task("local_agent", Some("general-purpose"), "번역"), task("local_bash", None, "Build core")]),
            ..Default::default()
        };
        assert_eq!(summary(&EventBody::SessionState(p)), "[상태] effort xhigh, 백그라운드 작업 2개: general-purpose 번역 · local_bash Build core");
        let p = SessionStatePatch { effort: Some(AppliedEffort { level: None }), background_tasks: Some(vec![]), ..Default::default() };
        assert_eq!(summary(&EventBody::SessionState(p)), "[상태] effort 없음, 백그라운드 작업 없음");
    }

    /// 글로 보일 칸이 없는 상태(모델 표시 이름만)는 상태 줄이 되지 않는다
    #[test]
    fn a_state_without_shown_fields_is_not_a_state_line() {
        ko();
        use porchr_proto::SessionStatePatch;
        assert!(state_parts(&SessionStatePatch { model_name: Some("Opus 5.5".into()), ..Default::default() }).is_empty());
        let p = SessionStatePatch { tools: Some(3), model_name: Some("Opus 5.5".into()), ..Default::default() };
        assert_eq!(summary(&EventBody::SessionState(p)), "[상태] 도구 3개");
    }

    /// Claude Code 안쪽 값 default는 사람에게 manual로 (`--permission-mode`의 고르기·터미널 모드 줄 이름). 다른 모드는 받은 그대로
    #[test]
    fn default_mode_is_shown_as_manual() {
        ko();
        use porchr_proto::SessionStatePatch;
        let p = |m: &str| EventBody::SessionState(SessionStatePatch { permission_mode: Some(m.into()), ..Default::default() });
        assert_eq!(summary(&p("default")), "[상태] 권한 모드 manual");
        assert_eq!(summary(&p("manual")), "[상태] 권한 모드 manual");
        assert_eq!(summary(&p("plan")), "[상태] 권한 모드 plan");
    }

    /// 이름 없음으로 바뀌면 출처를 말하지 않는다
    #[test]
    fn renamed_to_no_name_says_the_id_shows() {
        ko();
        use porchr_proto::{SessionRenamed, TitleSource};
        let r = |title: Option<&str>, source| EventBody::SessionRenamed(SessionRenamed { title: title.map(String::from), source, previous: Some("내 이름".into()) });
        assert_eq!(summary(&r(Some("CLI 제목"), TitleSource::Agent)), "[세션 이름 바꿈] CLI 제목 (에이전트 제목, 앞 이름 내 이름)");
        assert_eq!(summary(&r(None, TitleSource::Agent)), "[세션 이름 바꿈] 이름 없음: 세션 id를 보인다 (앞 이름 내 이름)");
    }

    #[test]
    fn peer_message_names_the_sending_cli_session() {
        ko();
        use porchr_proto::{AgentOutput, AgentOutputKind};
        let out = |meta: serde_json::Value| {
            EventBody::AgentOutput(AgentOutput { kind: AgentOutputKind::PeerMessage, source: "user".into(), text: Some("ping".into()), raw: serde_json::json!({}), meta: Some(meta) })
        };
        let peer = |p: serde_json::Value| serde_json::json!({"porchr": {"peer": p}});
        assert_eq!(summary(&out(peer(serde_json::json!({"cli": "Claude Code", "name": "alpha-92", "from": "uds:/x"})))), "[Claude Code 세션 alpha-92가 보낸 글] ping");
        assert_eq!(summary(&out(peer(serde_json::json!({"cli": "Claude Code", "from": "uds:/x"})))), "[Claude Code 세션 uds:/x가 보낸 글] ping", "이름이 없으면 주소");
        assert_eq!(summary(&out(peer(serde_json::json!({"cli": "Claude Code", "name": "검토", "from": "x", "task": "a1"})))), "[Claude Code 서브에이전트 검토가 보낸 글] ping");
        assert_eq!(summary(&out(peer(serde_json::json!({"cli": "Claude Code", "from": "x", "task": "a1", "handback": true})))), "[Claude Code 서브에이전트 a1의 끝 보고] ping");
    }

    #[test]
    fn search_line_has_time_place_kind_and_snippet() {
        ko();
        let h = hit(SearchKind::Agent, Some(123), "보드를 오른쪽 창에", vec![SearchSpan { start: 4, end: 7 }]);
        assert_eq!(search_line(&h, "11-05 13:20", false), "11-05 13:20  b4cac0f4:123    답       보드를 오른쪽 창에");
    }

    #[test]
    fn search_line_marks_found_words_on_a_terminal() {
        let h = hit(SearchKind::User, Some(1), "보드를 오른쪽 창에", vec![SearchSpan { start: 0, end: 2 }, SearchSpan { start: 8, end: 9 }]);
        let line = search_line(&h, "t", true);
        assert!(line.ends_with("\x1b[1;31m보드\x1b[0m를 오른쪽 \x1b[1;31m창\x1b[0m에"), "{line:?}");
    }

    #[test]
    fn subagent_hit_has_an_arrow() {
        ko();
        let mut t = hit(SearchKind::Tool, Some(9), "Grep 보드", vec![]);
        t.parent_tool_call_id = Some("toolu_1".into());
        assert_eq!(search_line(&t, "t", false), "t  b4cac0f4:9      ↳도구    Grep 보드");
    }

    #[test]
    fn shell_quoted_words_stay_one_term() {
        let q = |w: &[&str]| query_from_args(&w.iter().map(|x| x.to_string()).collect::<Vec<_>>());
        assert_eq!(q(&["오른쪽 창", "보드"]), r#""오른쪽 창" 보드"#, "porchr search \"오른쪽 창\" 보드");
        assert_eq!(q(&["보드", "작업"]), "보드 작업", "따로 쓴 말은 따로");
        assert_eq!(q(&[r#""오른쪽 창""#]), r#""오른쪽 창""#, "따옴표를 직접 쓰면 그대로");
        assert_eq!(q(&["a\tb"]), "\"a\tb\"");
    }

    #[test]
    fn every_kind_has_a_korean_label() {
        ko();
        let labels: Vec<String> = SearchKind::ALL.iter().map(|k| kind_label(*k)).collect();
        assert_eq!(labels, ["질문", "답", "생각", "도구", "질문 창", "출력", "받은 글"]);
    }

    #[test]
    fn english_kind_labels_are_the_kind_names() {
        // `--kind`에 쓰는 이름과 같게 (영어 결과 줄에서 바로 --kind로 좁힌다)
        let en = [
            t!("text.kind.user", locale = "en"),
            t!("text.kind.agent", locale = "en"),
            t!("text.kind.thought", locale = "en"),
            t!("text.kind.tool", locale = "en"),
            t!("text.kind.ask", locale = "en"),
            t!("text.kind.output", locale = "en"),
            t!("text.kind.message", locale = "en"),
        ];
        let names: Vec<&str> = SearchKind::ALL.iter().map(|k| k.name()).collect();
        assert_eq!(en.iter().map(|s| s.as_ref()).collect::<Vec<_>>(), names);
        assert!(en.iter().all(|s| s.chars().count() <= 7), "결과 줄의 종류 칸은 7칸");
    }

    #[test]
    fn human_bytes_uses_1024_units() {
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(1023), "1023 B");
        assert_eq!(human_bytes(1536), "1.5 KB");
        assert_eq!(human_bytes(12 * 1024 * 1024 + 300 * 1024), "12.3 MB");
    }

    #[test]
    fn local_time_is_month_day_hour_minute() {
        let t = local_time(1_762_400_000_000);
        assert_eq!(t.len(), "11-06 12:33".len(), "{t}");
        assert_eq!((&t[2..3], &t[5..6], &t[8..9]), ("-", " ", ":"));
    }

    #[test]
    fn setup_text_shows_answer_config_effective_and_the_warning() {
        ko();
        use porchr_proto::{AgentSetup, AgentWarning, EffectiveMode, PermissionChoice, ValueOrigin};
        let c = |choice: &str, mode: &str| PermissionChoice { choice: choice.into(), mode: mode.into(), description: format!("{choice} 설명"), agent_warning: None };
        let mut a = AgentSetup {
            agent: "claude".into(),
            choices: vec![
                c("manual", "manual"),
                c("auto", "auto"),
                PermissionChoice {
                    agent_warning: Some(AgentWarning { source: "Claude Code 9".into(), title: "WARNING".into(), lines: vec!["only in a sandboxed container/VM".into()], url: None }),
                    ..c("bypass", "bypassPermissions")
                },
            ],
            answer: None,
            config_value: None,
            effective: None,
            needs_choice: true,
            errors: vec![],
        };
        let t = setup_text(&a);
        assert!(t.contains("처음 실행 답: 아직 고르지 않았다") && t.contains("새 세션: 넘기지 않는다"), "{t}");
        assert!(t.contains("  1. manual  manual 설명\n  2. auto  auto 설명\n  3. bypass  bypass 설명\n     Claude Code 9:\n     WARNING\n     only in a sandboxed container/VM\n"), "{t}");
        a.answer = Some("auto".into());
        a.effective = Some(EffectiveMode { mode: "auto".into(), origin: ValueOrigin::Setup });
        let t = setup_text(&a);
        assert!(t.contains("2. auto (지금)") && t.contains("새 세션: auto (처음 실행 답)") && !t.contains("이긴다"), "{t}");
        a.config_value = Some("plan".into());
        a.effective = Some(EffectiveMode { mode: "plan".into(), origin: ValueOrigin::Config });
        let t = setup_text(&a);
        assert!(t.contains("새 세션: plan (설정 파일)") && t.contains("그것이 이긴다"), "{t}");
        a.errors = vec!["답 파일을 읽지 못했다".into()];
        assert!(setup_text(&a).starts_with("claude 권한 모드\n  ! 답 파일을 읽지 못했다\n"), "읽지 못한 것을 먼저 알린다");
    }

    #[test]
    fn keymap_text_shows_the_name_or_where_to_choose_it() {
        ko();
        let mut r = porchr_proto::SetupResult { agents: vec![], keymap: None };
        assert_eq!(keymap_text(&r), "조작 플러그인 (처음 실행 답): 아직 고르지 않았다 (porchr-ui 처음 실행 창이나 porchr setup --keymap <이름>으로 고른다)\n");
        r.keymap = Some("porchr-code.keymap".into());
        assert_eq!(keymap_text(&r), "조작 플러그인 (처음 실행 답): porchr-code.keymap\n");
    }
}
