//! Claude 도구 호출 → ACP 도구 호출의 제목·종류·위치·diff (ADR-0014).

use porchr_proto::{ContentBlock, Diff, Plan, PlanEntry, PlanEntryPriority, PlanEntryStatus, ToolCallContent, ToolCallLocation, ToolKind};
use serde_json::Value;
use std::path::Path;

const MAX_TITLE: usize = 120;

pub struct ToolDesc {
    pub title: String,
    pub kind: ToolKind,
    pub locations: Vec<ToolCallLocation>,
    pub content: Vec<ToolCallContent>,
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

fn short(text: &str) -> String {
    let one = text.lines().next().unwrap_or("").trim();
    if one.chars().count() <= MAX_TITLE {
        return one.to_string();
    }
    format!("{}…", one.chars().take(MAX_TITLE).collect::<String>())
}

/// 작업 폴더 안이면 상대 경로로 보여 준다
fn rel(path: &str, cwd: &Path) -> String {
    Path::new(path).strip_prefix(cwd).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| path.to_string())
}

fn loc(path: &str) -> Vec<ToolCallLocation> {
    vec![ToolCallLocation { path: path.to_string(), line: None }]
}

pub fn describe(name: &str, input: &Value, cwd: &Path) -> ToolDesc {
    let path = s(input, "file_path").or_else(|| s(input, "notebook_path")).unwrap_or("");
    let titled = |verb: &str| if path.is_empty() { verb.to_string() } else { format!("{verb} {}", rel(path, cwd)) };
    let (title, kind, locations, content) = match name {
        "Read" => (titled("Read"), ToolKind::Read, loc(path), vec![]),
        "Edit" => {
            let diff = Diff { path: path.into(), old_text: s(input, "old_string").map(String::from), new_text: s(input, "new_string").unwrap_or("").into() };
            (titled("Edit"), ToolKind::Edit, loc(path), vec![ToolCallContent::Diff(diff)])
        }
        "MultiEdit" => {
            let diffs = input["edits"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|e| ToolCallContent::Diff(Diff { path: path.into(), old_text: s(e, "old_string").map(String::from), new_text: s(e, "new_string").unwrap_or("").into() }))
                .collect();
            (titled("Edit"), ToolKind::Edit, loc(path), diffs)
        }
        "Write" => {
            let diff = Diff { path: path.into(), old_text: None, new_text: s(input, "content").unwrap_or("").into() };
            (titled("Write"), ToolKind::Edit, loc(path), vec![ToolCallContent::Diff(diff)])
        }
        "NotebookEdit" => (titled("Edit"), ToolKind::Edit, loc(path), vec![]),
        "Bash" => (format!("Bash {}", short(s(input, "command").unwrap_or(""))), ToolKind::Execute, vec![], vec![]),
        "Grep" => (format!("Grep {}", short(s(input, "pattern").unwrap_or(""))), ToolKind::Search, vec![], vec![]),
        "Glob" => (format!("Glob {}", short(s(input, "pattern").unwrap_or(""))), ToolKind::Search, vec![], vec![]),
        "WebFetch" => (format!("WebFetch {}", short(s(input, "url").unwrap_or(""))), ToolKind::Fetch, vec![], vec![]),
        "WebSearch" => (format!("WebSearch {}", short(s(input, "query").unwrap_or(""))), ToolKind::Fetch, vec![], vec![]),
        "Task" | "Agent" => (format!("{name} {}", short(s(input, "description").unwrap_or(""))), ToolKind::Think, vec![], vec![]),
        "TodoWrite" => ("TodoWrite".into(), ToolKind::Think, vec![], vec![]),
        "ExitPlanMode" => {
            // 계획 글(Markdown)을 내용으로 담는다. UI가 승인 창에 보여 준다
            let plan = s(input, "plan").map(|p| vec![text_content(p.to_string())]).unwrap_or_default();
            (t!("claude.tool_plan").into_owned(), ToolKind::SwitchMode, vec![], plan)
        }
        "EnterPlanMode" => (name.into(), ToolKind::SwitchMode, vec![], vec![]),
        "AskUserQuestion" => {
            let first = input["questions"].as_array().and_then(|q| q.first()).and_then(|q| s(q, "question")).unwrap_or("");
            (t!("claude.tool_question", question = short(first)).into_owned(), ToolKind::Other, vec![], vec![])
        }
        n if n.starts_with("mcp__porchr__board_") => (board_title(&n["mcp__porchr__".len()..], input), ToolKind::Think, vec![], vec![]),
        n if n.starts_with("mcp__porchr__session_") => (session_title(&n["mcp__porchr__".len()..], input, porchr_core::lang::current()), ToolKind::Other, vec![], vec![]),
        "mcp__porchr__flow_handoff" => (flow_title(input, porchr_core::lang::current()), ToolKind::Other, vec![], vec![]),
        _ => (name.into(), ToolKind::Other, vec![], vec![]),
    };
    let locations = if path.is_empty() { vec![] } else { locations };
    ToolDesc { title: short(&title), kind, locations, content }
}

/// porchr 맥락 보드 도구의 제목 (ADR-0020): `보드 + 결정: 글`, `보드 b3 → 결정: 글`, `보드 b3 끝`, `보드 - b3`, `보드 읽기`.
/// 글 언어(설정 `lang`)로 쓴다 (ADR-0028). Claude가 읽는 글이 아니라 사람이 보는 도구 제목이다
fn board_title(tool: &str, input: &Value) -> String {
    board_title_in(tool, input, porchr_core::lang::current())
}

fn board_title_in(tool: &str, input: &Value, lang: porchr_core::lang::Lang) -> String {
    let loc = lang.code();
    // 기본 넷은 칸 제목(결정 …), 사용자 칸은 그 이름 (ADR-0021)
    let kind = |v: &Value| s(v, "kind").filter(|k| !k.trim().is_empty()).map(|k| porchr_proto::BoardKind::from_name(k).title(lang).to_string());
    let id = s(input, "id").unwrap_or("?");
    match tool {
        "board_read" => t!("claude.board_read", locale = loc).into_owned(),
        "board_add" => t!("claude.board_add", locale = loc, kind = kind(input).unwrap_or_else(|| "?".into()), text = short(s(input, "text").unwrap_or(""))).into_owned(),
        "board_update" => {
            let mut t = t!("claude.board_item", locale = loc, id = id).into_owned();
            if let Some(k) = kind(input) {
                t.push_str(&format!(" → {k}"));
            }
            match input.get("done").and_then(Value::as_bool) {
                Some(true) => t.push_str(&t!("claude.board_done", locale = loc)),
                Some(false) => t.push_str(&t!("claude.board_reopen", locale = loc)),
                None => {}
            }
            if let Some(text) = s(input, "text") {
                t.push_str(&format!(": {}", short(text)));
            }
            t
        }
        "board_remove" => t!("claude.board_remove", locale = loc, id = id).into_owned(),
        other => t!("claude.board_item", locale = loc, id = other).into_owned(),
    }
}

/// porchr 세션 조율 도구의 제목 (ADR-0035): `sub 띄우기: 글`, `세션 1a2b3c4d에 보내기: 글`, `세션 2개 기다리기`, `세션 목록`.
/// 글 언어로 쓴다 (사람이 보는 도구 제목이다). 보낸 글 전부는 도구 입력(rawInput)에 그대로 있다
fn session_title(tool: &str, input: &Value, lang: porchr_core::lang::Lang) -> String {
    let loc = lang.code();
    let msg = || short(s(input, "message").unwrap_or("").lines().next().unwrap_or(""));
    match tool {
        "session_list" => t!("claude.session_list", locale = loc).into_owned(),
        "session_spawn" => t!("claude.session_spawn", locale = loc, text = msg()).into_owned(),
        "session_send" => {
            let id: String = s(input, "session_id").unwrap_or("?").chars().take(8).collect();
            t!("claude.session_send", locale = loc, id = id, text = msg()).into_owned()
        }
        "session_wait" => {
            let ids: Vec<String> = input["session_ids"].as_array().into_iter().flatten().filter_map(|v| v.as_str()).map(|v| v.chars().take(8).collect()).collect();
            match ids.as_slice() {
                [one] => t!("claude.session_wait_one", locale = loc, id = one).into_owned(),
                _ => t!("claude.session_wait", locale = loc, n = ids.len()).into_owned(),
            }
        }
        other => other.to_string(),
    }
}

/// 흐름 넘기기 도구의 제목 (ADR-0036): `흐름 넘기기 → 다음 단계: 보고 첫 줄`. 보고 전부는 도구 입력(rawInput)에 그대로 있다
fn flow_title(input: &Value, lang: porchr_core::lang::Lang) -> String {
    let loc = lang.code();
    let text = short(s(input, "report").unwrap_or("").lines().find(|l| !l.trim().is_empty()).unwrap_or(""));
    match s(input, "next_step").map(str::trim).filter(|n| !n.is_empty()) {
        Some(next) => t!("claude.flow_handoff_to", locale = loc, next = short(next), text = text).into_owned(),
        None => t!("claude.flow_handoff", locale = loc, text = text).into_owned(),
    }
}

/// TodoWrite의 할 일 목록 → ACP plan
pub fn todo_plan(input: &Value) -> Option<Plan> {
    let todos = input["todos"].as_array()?;
    let entries = todos
        .iter()
        .map(|t| PlanEntry {
            content: s(t, "content").unwrap_or("").to_string(),
            priority: match s(t, "priority") {
                Some("high") => PlanEntryPriority::High,
                Some("low") => PlanEntryPriority::Low,
                _ => PlanEntryPriority::Medium,
            },
            status: match s(t, "status") {
                Some("in_progress") => PlanEntryStatus::InProgress,
                Some("completed") => PlanEntryStatus::Completed,
                _ => PlanEntryStatus::Pending,
            },
        })
        .collect();
    Some(Plan { entries })
}

pub fn text_content(text: String) -> ToolCallContent {
    ToolCallContent::Content { content: ContentBlock::text(text) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn edit_has_diff_and_relative_title() {
        let d = describe("Edit", &json!({"file_path": "/w/src/a.rs", "old_string": "x", "new_string": "y"}), Path::new("/w"));
        assert_eq!(d.title, "Edit src/a.rs");
        assert_eq!(d.kind, ToolKind::Edit);
        assert_eq!(d.locations[0].path, "/w/src/a.rs");
        assert!(matches!(&d.content[0], ToolCallContent::Diff(Diff { old_text: Some(o), new_text, .. }) if o == "x" && new_text == "y"));
    }

    #[test]
    fn bash_title_is_first_line_and_short() {
        let long = format!("echo {}\nsecond", "a".repeat(300));
        let d = describe("Bash", &json!({"command": long}), Path::new("/w"));
        assert!(d.title.starts_with("Bash echo aaa") && d.title.ends_with('…'));
        assert!(d.title.chars().count() <= MAX_TITLE + 1);
        assert_eq!(d.kind, ToolKind::Execute);
    }

    #[test]
    fn board_tools_have_short_titles() {
        porchr_core::lang::pin(porchr_core::lang::Lang::Ko);
        let d = |n: &str, i: Value| describe(n, &i, Path::new("/w"));
        assert_eq!(d("mcp__porchr__board_add", json!({"kind": "decision", "text": "시험은 pytest로"})).title, "보드 + 결정: 시험은 pytest로");
        assert_eq!(d("mcp__porchr__board_update", json!({"id": "b2", "kind": "decision", "text": "정했다"})).title, "보드 b2 → 결정: 정했다");
        assert_eq!(d("mcp__porchr__board_update", json!({"id": "b3", "done": true})).title, "보드 b3 끝");
        assert_eq!(d("mcp__porchr__board_remove", json!({"id": "b3"})).title, "보드 - b3");
        assert_eq!(d("mcp__porchr__board_read", json!({})).title, "보드 읽기");
        assert_eq!(d("mcp__porchr__board_read", json!({})).kind, ToolKind::Think);
        assert_eq!(d("mcp__other__x", json!({})).title, "mcp__other__x");
    }

    #[test]
    fn session_tools_have_short_titles_in_both_languages() {
        use porchr_core::lang::Lang;
        let t = |n: &str, i: Value, l| session_title(n, &i, l);
        assert_eq!(t("session_spawn", json!({"message": "a를 맡아 줘\n자세히"}), Lang::Ko), "sub 띄우기: a를 맡아 줘");
        assert_eq!(t("session_send", json!({"session_id": "1a2b3c4d-5e6f", "message": "더"}), Lang::Ko), "세션 1a2b3c4d에 보내기: 더");
        assert_eq!(t("session_wait", json!({"session_ids": ["1a2b3c4d-5e6f"]}), Lang::Ko), "세션 1a2b3c4d 기다리기");
        assert_eq!(t("session_wait", json!({"session_ids": ["a", "b"]}), Lang::En), "Wait for 2 sessions");
        assert_eq!(t("session_list", json!({}), Lang::En), "List porchr sessions");
        assert_eq!(t("session_spawn", json!({"message": "x"}), Lang::En), "Spawn sub: x");
        assert_eq!(flow_title(&json!({"report": "\n# 요청 파악 보고\n- 목표"}), Lang::Ko), "흐름 넘기기: # 요청 파악 보고");
        assert_eq!(flow_title(&json!({"report": "보고", "next_step": "설계"}), Lang::Ko), "흐름 넘기기 → 설계: 보고");
        assert_eq!(flow_title(&json!({"report": "report"}), Lang::En), "Hand off flow step: report");
    }

    #[test]
    fn board_tool_titles_follow_the_text_language() {
        use porchr_core::lang::Lang;
        let t = |n: &str, i: Value| board_title_in(n, &i, Lang::En);
        assert_eq!(t("board_add", json!({"kind": "decision", "text": "시험은 pytest로"})), "Board + Decisions: 시험은 pytest로", "항목 글은 그대로");
        assert_eq!(t("board_update", json!({"id": "b2", "kind": "todo", "done": true})), "Board b2 → To do done");
        assert_eq!(t("board_update", json!({"id": "b2", "done": false})), "Board b2 reopened");
        assert_eq!(t("board_remove", json!({"id": "b3"})), "Board - b3");
        assert_eq!(t("board_read", json!({})), "Read board");
        assert_eq!(t("board_add", json!({"kind": "요구사항", "text": "x"})), "Board + 요구사항: x", "사용자 칸은 그 이름");
        assert_eq!(board_title_in("board_read", &json!({}), Lang::Ko), "보드 읽기");
    }

    #[test]
    fn todo_write_becomes_plan() {
        let p = todo_plan(&json!({"todos": [{"content": "a", "status": "completed"}, {"content": "b", "status": "in_progress", "priority": "high"}]})).unwrap();
        assert_eq!(p.entries.len(), 2);
        assert_eq!(p.entries[1].status, PlanEntryStatus::InProgress);
        assert_eq!(p.entries[1].priority, PlanEntryPriority::High);
    }
}
