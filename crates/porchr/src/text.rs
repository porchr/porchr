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

// ── porchr search (ADR-0026 6번) ───────────────────────────

use porchr_proto::rpc::{SearchHit, SearchKind};

/// 결과 줄의 종류 이름
pub fn kind_label(k: SearchKind) -> &'static str {
    match k {
        SearchKind::User => "질문",
        SearchKind::Agent => "답",
        SearchKind::Thought => "생각",
        SearchKind::Tool => "도구",
        SearchKind::Ask => "질문 창",
        SearchKind::Board => "보드",
        SearchKind::Output => "출력",
        SearchKind::Unknown => "?",
    }
}

/// 터미널 칸 수 (한글은 두 칸)
fn width(s: &str) -> usize {
    s.chars().map(|c| if matches!(c as u32, 0x1100..=0x11FF | 0x3130..=0x318F | 0xAC00..=0xD7A3) { 2 } else { 1 }).sum()
}

fn pad(s: &str, cols: usize) -> String {
    format!("{s}{}", " ".repeat(cols.saturating_sub(width(s))))
}

/// 결과 한 줄: `시각  id:seq  종류  …앞뒤 글…`. 보드 항목은 원래 메시지가 없으면 `id:항목id`.
/// 서브에이전트 안쪽이면 종류 앞에 `↳`. `color`면 찾은 말을 칠한다
pub fn search_line(h: &SearchHit, time: &str, color: bool) -> String {
    let id: String = h.session_id.chars().take(8).collect();
    let at = match (h.seq, &h.board_item_id) {
        (Some(seq), _) => seq.to_string(),
        (None, Some(item)) => item.clone(),
        (None, None) => "-".into(),
    };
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

/// `porchr setup`: 처음 실행 창과 같은 것을 글로 (ADR-0024). 셋은 manual → auto → bypass, bypass에는 Claude Code의 경고 원문
pub fn setup_text(a: &porchr_proto::AgentSetup) -> String {
    use porchr_proto::ValueOrigin;
    let mut out = format!("{} 권한 모드\n", a.agent);
    for e in &a.errors {
        out.push_str(&format!("  ! {e}\n"));
    }
    out.push_str(&format!("  처음 실행 답: {}\n", a.answer.as_deref().unwrap_or("아직 고르지 않았다")));
    out.push_str(&format!("  설정 파일 [{}] default_permission_mode: {}\n", a.agent, a.config_value.as_deref().unwrap_or("없음")));
    let effective = match &a.effective {
        None => format!("넘기지 않는다 ({} 자기 설정을 따른다)", a.agent),
        Some(e) => {
            let from = match e.origin {
                ValueOrigin::Session => "세션 옵션",
                ValueOrigin::Config => "설정 파일",
                ValueOrigin::Setup => "처음 실행 답",
                ValueOrigin::Unknown => "모르는 곳",
            };
            format!("{} ({from})", e.mode)
        }
    };
    out.push_str(&format!("  새 세션: {effective}\n"));
    if a.config_value.is_some() {
        out.push_str("  설정 파일에 값이 있으면 그것이 이긴다. 여기서 고른 답은 설정 파일 값을 지운 뒤에 쓰인다\n");
    }
    out.push('\n');
    for (i, c) in a.choices.iter().enumerate() {
        let now = if a.answer.as_deref() == Some(c.choice.as_str()) { " (지금)" } else { "" };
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
            board_item_id: None,
            snippet: snippet.into(),
            matches,
        }
    }

    #[test]
    fn search_line_has_time_place_kind_and_snippet() {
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
    fn board_item_without_a_message_shows_its_id_and_subagent_has_an_arrow() {
        let mut b = hit(SearchKind::Board, None, "결정", vec![]);
        b.board_item_id = Some("b3".into());
        assert_eq!(search_line(&b, "t", false), "t  b4cac0f4:b3     보드     결정");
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
        let labels: Vec<&str> = SearchKind::ALL.iter().map(|k| kind_label(*k)).collect();
        assert_eq!(labels, ["질문", "답", "생각", "도구", "질문 창", "보드", "출력"]);
    }

    #[test]
    fn local_time_is_month_day_hour_minute() {
        let t = local_time(1_762_400_000_000);
        assert_eq!(t.len(), "11-06 12:33".len(), "{t}");
        assert_eq!((&t[2..3], &t[5..6], &t[8..9]), ("-", " ", ":"));
    }

    #[test]
    fn setup_text_shows_answer_config_effective_and_the_warning() {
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
}
