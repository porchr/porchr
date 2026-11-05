//! 이벤트를 사람이 읽는 글로 찍는다 (`--text`, `prompt --wait`). **요약이다**: 생각은 한 줄, 도구 결과·에이전트 출력은 80자.
//! 받은 것 전부는 JSON 줄(`events`, `prompt --wait --json`)로 본다 (ADR-0023 예외 1 "앞부분만 보이기", 원문은 JSON 모드).

use porchr_proto::{AgentOutputKind, ContentBlock, Event, EventBody, PlanEntryStatus, ToolCallContent};
use std::io::Write;

#[derive(Default)]
pub struct Printer {
    mid_line: bool,
    in_thought: bool,
}

impl Printer {
    pub fn print(&mut self, ev: &Event) {
        match &ev.body {
            // 서브에이전트 안쪽 글은 본 에이전트 글에 섞지 않고 한 줄로
            EventBody::AgentMessageChunk(c) if c.parent_tool_call_id().is_some() => {
                self.in_thought = false;
                self.line(format!("[서브에이전트 글] {}", short(c.as_text().unwrap_or(""), 80)));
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
                    self.line("[생각 중…]".into());
                    self.in_thought = true;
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

fn summary(b: &EventBody) -> String {
    match b {
        EventBody::SessionState(p) => {
            let mut parts = vec![];
            if let Some(s) = p.state {
                parts.push(s.name().into());
            }
            if let Some(m) = &p.model {
                parts.push(format!("모델 {m}"));
            }
            if let Some(l) = &p.login {
                parts.push(if l == "subscription" { "구독 로그인".into() } else { format!("로그인 {l}") });
            }
            if let Some(m) = &p.permission_mode {
                parts.push(if m == "bypassPermissions" { format!("권한 모드 {m} (확인 없이 실행한다)") } else { format!("권한 모드 {m}") });
            }
            if let Some(t) = p.tools {
                parts.push(format!("도구 {t}개"));
            }
            if let Some(m) = &p.mcp_servers {
                let waiting = m.iter().filter(|s| s.status == "pending").count();
                parts.push(if waiting > 0 { format!("MCP {}개 (연결 중 {waiting})", m.len()) } else { format!("MCP {}개", m.len()) });
            }
            if let Some(v) = &p.agent_version {
                parts.push(format!("CLI {v}"));
            }
            format!("[상태] {}", parts.join(", "))
        }
        EventBody::UserMessageChunk(c) => format!("> {}", c.as_text().unwrap_or("")),
        EventBody::ToolCall(t) if t.parent_tool_call_id().is_some() => format!("[서브에이전트 도구] {}", t.title),
        EventBody::ToolCall(t) => format!("[도구] {}", t.title),
        EventBody::ToolCallUpdate(u) => {
            let st = u.status.map(|s| format!("{s:?}").to_lowercase()).unwrap_or_else(|| "update".into());
            format!("[도구 결과] {st} {}", short(&first_text(u.content.as_ref()), 80))
        }
        EventBody::Plan(p) => {
            let done = p.entries.iter().filter(|e| e.status == PlanEntryStatus::Completed).count();
            format!("[계획] {}개 중 {done}개 끝", p.entries.len())
        }
        EventBody::AvailableCommandsUpdate(c) => format!("[명령] 슬래시 명령 {}개", c.available_commands.len()),
        EventBody::UsageUpdate(u) => {
            let ratio = if u.size > 0 { u.used as f64 / u.size as f64 } else { 0.0 };
            format!("[문맥] {}k / {}k 토큰 ({})", u.used / 1000, u.size / 1000, pct(Some(ratio)))
        }
        EventBody::PermissionRequest(p) => {
            let title = p.tool_call.title.as_deref().unwrap_or("?");
            let opts: Vec<&str> = p.options.iter().map(|o| o.name.as_str()).collect();
            format!("[권한 요청] {title} ({})", opts.join(" / "))
        }
        EventBody::PermissionResolved(p) => {
            let sent = p.sent_message.as_deref().filter(|s| Some(*s) != p.message.as_deref()).map(|s| format!(" → 에이전트에 보낸 글: {}", short(s, 80)));
            format!("[권한] {} ({}) {}{}", p.decision.name(), p.by, p.message.as_deref().map(|m| short(m, 80)).unwrap_or_default(), sent.unwrap_or_default())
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
            format!("[질문] {}", qs.join(" · "))
        }
        EventBody::ElicitationResolved(r) => {
            let answers: Vec<String> = r.content.iter().flatten().map(|(k, v)| format!("{k}={}", v.display())).collect();
            let tail = if answers.is_empty() { r.message.as_deref().map(|m| short(m, 80)).unwrap_or_default() } else { answers.join(", ") };
            let sent = r.sent_message.as_deref().map(|s| format!(" → 에이전트에 보낸 글: {}", short(s, 80))).unwrap_or_default();
            format!("[답] {} ({}) {tail}{sent}", r.action.name(), r.by)
        }
        EventBody::RateLimit(u) => format!("[사용률] 5시간 {} · 7일 {}", pct(u.five_hour), pct(u.seven_day)),
        EventBody::TurnEnded(t) => {
            let errors = t.errors.as_ref().map(|e| format!(" · 오류 글: {}", short(&e.join(" / "), 80))).unwrap_or_default();
            match t.cost_estimate_usd {
                Some(c) => format!("[턴 끝] {}{errors} (프로세스를 띄운 뒤 누적 API 가격 환산 ${c:.3}, 구독이면 청구액 아님)", t.stop_reason),
                None => format!("[턴 끝] {}{errors}", t.stop_reason),
            }
        }
        EventBody::AgentOutput(o) => {
            let body = o.text.clone().unwrap_or_else(|| o.raw.to_string());
            let label = match o.kind {
                AgentOutputKind::Interrupted => "중단 글".to_string(),
                _ => format!("에이전트 출력 {}", o.source),
            };
            format!("[{label}] {}", short(&body, 80))
        }
        EventBody::AgentLaunch(l) => {
            let args: usize = l.args.iter().map(|g| g.args.len()).sum();
            let mut parts = vec![format!("{} {}", l.command, if l.resume { "이어가기" } else { "새로" }), format!("인자 {args}개")];
            for m in &l.mcp_servers {
                parts.push(format!("MCP {} (도구 {}개, 안내 글 {}자)", m.name, m.tools.len(), m.instructions.as_deref().map_or(0, |i| i.chars().count())));
            }
            if !l.env_removed.is_empty() {
                parts.push(format!("환경 변수 뺌: {}", l.env_removed.join(" ")));
            }
            if !l.env_passed.is_empty() {
                parts.push(format!("넘김: {}", l.env_passed.join(" ")));
            }
            format!("[porchr가 {}에 더한 것] {}", l.agent, parts.join(" · "))
        }
        EventBody::Error(e) => format!("[오류] {}", e.message),
        EventBody::PromptSuggestion(p) => format!("[다음 질문 추천] {}", p.suggestion),
        EventBody::AgentMessageChunk(_) | EventBody::AgentThoughtChunk(_) => unreachable!(),
    }
}
