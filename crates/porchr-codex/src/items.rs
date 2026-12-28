//! app-server의 항목(`item/started`·`item/completed`)과 값을 porchr의 공통 이벤트로

use porchr_proto::{
    AgentModel, ContentBlock, Diff, ElicitationMode, ElicitationProperty, ElicitationRequest, ElicitationSchema, ElicitationSchemaType, ElicitationValue, EnumOption, ImageContent, ModelTokens, PlanEntry,
    PlanEntryPriority, PlanEntryStatus, RateLimit, RateWindow, StringProperty, ToolCall, ToolCallContent, ToolCallLocation, ToolCallStatus, ToolCallUpdate, ToolKind,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

pub fn text(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(String::from)
}

fn said(text: impl Into<String>) -> ToolCallContent {
    ToolCallContent::Content { content: ContentBlock::text(text) }
}

/// 까닭 글이 있으면 그것
pub fn note(reason: &Value) -> Vec<ToolCallContent> {
    text(reason).map(said).into_iter().collect()
}

/// 도구를 쓴 항목이면 그 도구 호출. 상태가 없는 항목은 `done`으로 정한다
pub fn tool(item: &Value, done: bool) -> Option<ToolCall> {
    let status = match item["status"].as_str() {
        Some("inProgress") => ToolCallStatus::InProgress,
        Some("completed") => ToolCallStatus::Completed,
        Some("failed" | "declined" | "interrupted") => ToolCallStatus::Failed,
        _ if done => ToolCallStatus::Completed,
        _ => ToolCallStatus::InProgress,
    };
    let mut t = ToolCall {
        tool_call_id: text(&item["id"])?,
        title: String::new(),
        name: None,
        kind: Some(ToolKind::Other),
        status: Some(status),
        content: vec![],
        locations: vec![],
        raw_input: None,
        raw_output: None,
        meta: None,
    };
    match item["type"].as_str()? {
        "commandExecution" => {
            let command = shell_script(item["command"].as_str().unwrap_or_default());
            t.raw_input = Some(json!({"command": command, "cwd": item["cwd"]}));
            t.title = command;
            t.kind = Some(ToolKind::Execute);
            t.content.extend(text(&item["aggregatedOutput"]).map(said));
            t.raw_output = item["exitCode"].as_i64().map(|c| json!({"exitCode": c, "durationMs": item["durationMs"]}));
        }
        "fileChange" => {
            // 옮기는 것부터 (제목도 내용도 같은 차례로): 옮길 곳이 긴 목록 뒤로 밀리지 않게
            let to = |c: &Value| c["kind"]["move_path"].as_str().map(String::from);
            let mut changes: Vec<&Value> = item["changes"].as_array()?.iter().collect();
            changes.sort_by_key(|c| to(c).is_none());
            let name = |c: &&Value| c["path"].as_str().map(|path| to(c).map_or(path.to_string(), |to| format!("{path} → {to}")));
            t.title = changes.iter().filter_map(name).collect::<Vec<_>>().join(", ");
            t.kind = Some(ToolKind::Edit);
            for c in &changes {
                let (parts, line) = diffs(c);
                t.content.extend(parts);
                t.locations.extend(c["path"].as_str().map(|p| ToolCallLocation { path: p.into(), line }));
            }
            let deletes: Vec<&str> = changes.iter().filter(|c| c["kind"]["type"] == "delete").filter_map(|c| c["path"].as_str()).collect();
            t.meta = (!deletes.is_empty()).then(|| json!({"porchr": {"deletes": deletes}}));
        }
        "mcpToolCall" => {
            let (server, name) = (item["server"].as_str()?, item["tool"].as_str()?);
            t.name = Some(mcp_name(server, name));
            t.title = format!("{server}: {name}");
            t.raw_input = Some(item["arguments"].clone());
            t.content.extend(item["result"]["content"].as_array().into_iter().flatten().map(mcp_content));
            t.content.extend(text(&item["error"]["message"]).map(said));
            t.raw_output = Some(item["result"]["structuredContent"].clone()).filter(|v| !v.is_null());
        }
        "webSearch" => {
            let action = &item["action"];
            t.title = [&item["query"], &action["query"], &action["url"]].into_iter().find_map(text).unwrap_or_else(|| "web search".into());
            t.kind = Some(if action["type"] == "openPage" { ToolKind::Fetch } else { ToolKind::Search });
            t.raw_input = Some(json!({"query": item["query"], "action": action}));
        }
        "imageView" => {
            t.title = text(&item["path"])?;
            t.kind = Some(ToolKind::Read);
            t.locations.push(ToolCallLocation { path: t.title.clone(), line: None });
        }
        "imageGeneration" => {
            t.title = text(&item["revisedPrompt"]).unwrap_or_else(|| "image generation".into());
            t.locations.extend(text(&item["savedPath"]).map(|path| ToolCallLocation { path, line: None }));
            t.content.extend(text(&item["savedPath"]).map(said));
        }
        "collabAgentToolCall" => {
            let name = text(&item["tool"])?;
            t.title = text(&item["prompt"]).and_then(|p| p.lines().next().map(String::from)).unwrap_or_else(|| name.clone());
            t.raw_input = Some(json!({"prompt": item["prompt"], "model": item["model"], "agents": item["receiverThreadIds"]}));
            t.content.extend(item["agentsStates"].as_object().into_iter().flatten().filter_map(|(_, s)| text(&s["message"])).map(said));
            t.name = Some(name);
        }
        "subAgentActivity" => {
            let (name, status) = match item["kind"].as_str()? {
                // 하위 에이전트가 끝나면 끝난다
                "started" => ("spawnAgent", ToolCallStatus::InProgress),
                "interacted" => ("sendInput", ToolCallStatus::Completed),
                _ => return None,
            };
            t.title = text(&item["agentPath"])?;
            t.name = Some(name.into());
            t.raw_input = Some(json!({"agent": item["agentThreadId"], "model": item["model"]}));
            t.status = Some(status);
        }
        "dynamicToolCall" => {
            t.title = text(&item["tool"])?;
            t.name = Some(t.title.clone());
            t.raw_input = Some(item["arguments"].clone());
            t.content.extend(item["contentItems"].as_array().into_iter().flatten().filter_map(|c| text(&c["text"])).map(said));
        }
        "sleep" => {
            t.title = "sleep".into();
            t.raw_input = Some(json!({"durationMs": item["durationMs"]}));
        }
        _ => return None,
    }
    Some(t)
}

/// 누가 띄웠는지 모르는 하위 에이전트의 자리
pub fn sub_agent(thread: &str, title: &str) -> ToolCall {
    ToolCall {
        tool_call_id: thread.into(),
        title: title.into(),
        name: Some("spawnAgent".into()),
        kind: Some(ToolKind::Other),
        status: Some(ToolCallStatus::InProgress),
        content: vec![],
        locations: vec![],
        raw_input: Some(json!({"agent": thread})),
        raw_output: None,
        meta: None,
    }
}

/// 이미 알린 도구 호출의 새 값
pub fn update_of(t: ToolCall) -> ToolCallUpdate {
    ToolCallUpdate {
        tool_call_id: t.tool_call_id,
        kind: t.kind,
        status: t.status,
        title: Some(t.title),
        name: t.name,
        content: Some(t.content),
        locations: Some(t.locations),
        raw_input: t.raw_input,
        raw_output: t.raw_output,
        meta: t.meta,
    }
}

/// 다른 에이전트의 MCP 도구와 같은 이름: 화면이 porchr 도구를 이 이름으로 알아본다
pub fn mcp_name(server: &str, tool: &str) -> String {
    format!("mcp__{server}__{tool}")
}

fn mcp_content(c: &Value) -> ToolCallContent {
    match (c["type"].as_str(), text(&c["text"]), text(&c["data"]), text(&c["mimeType"])) {
        (Some("text"), Some(t), _, _) => said(t),
        (Some("image"), _, Some(data), Some(mime_type)) => ToolCallContent::Content { content: ContentBlock::Image(ImageContent { data, mime_type, uri: None }) },
        _ => said(c.to_string()),
    }
}

/// Codex는 명령을 셸에 싸서 알린다 (`/bin/zsh -lc 'touch a'`): 셸이 읽을 글. 그 모양이 아니면 받은 그대로
pub fn shell_script(command: &str) -> String {
    let inner = || {
        let (shell, rest) = command.split_once(' ')?;
        let name = shell.rsplit('/').next()?;
        let (flag, word) = rest.split_once(' ')?;
        (["bash", "zsh", "sh"].contains(&name) && ["-lc", "-c"].contains(&flag)).then(|| one_word(word))?
    };
    inner().unwrap_or_else(|| command.into())
}

/// 따옴표를 푼 셸 낱말 하나. 낱말이 하나가 아니거나 셸이 펼칠 것이 있으면 없다
fn one_word(s: &str) -> Option<String> {
    let (mut out, mut chars) = (String::new(), s.chars());
    while let Some(c) = chars.next() {
        match c {
            '\'' => loop {
                match chars.next()? {
                    '\'' => break,
                    c => out.push(c),
                }
            },
            '"' => loop {
                match chars.next()? {
                    '"' => break,
                    '\\' => match chars.next()? {
                        c @ ('"' | '\\' | '$' | '`') => out.push(c),
                        '\n' => {}
                        c => out.extend(['\\', c]),
                    },
                    '$' | '`' => return None,
                    c => out.push(c),
                }
            },
            '\\' => out.push(chars.next()?),
            c if c.is_whitespace() || "$`&|;<>()*?[]{}~#!".contains(c) => return None,
            c => out.push(c),
        }
    }
    Some(out)
}

/// 고친 파일 하나: 덩이마다 앞뒤 글과, 처음 고친 줄. `add`·`delete`의 `diff`는 파일 내용이고 `update`의 것은 unified diff다
fn diffs(change: &Value) -> (Vec<ToolCallContent>, Option<u64>) {
    let (path, body) = (change["path"].as_str().unwrap_or_default().to_string(), change["diff"].as_str().unwrap_or_default());
    let whole = |old_text: Option<String>, new_text: String| (vec![ToolCallContent::Diff(Diff { path: path.clone(), old_text, new_text })], None);
    match change["kind"]["type"].as_str() {
        Some("add") => return whole(None, body.into()),
        Some("delete") => return whole(Some(body.into()), String::new()),
        _ => {}
    }
    let (mut out, mut first, mut hunk): (Vec<(String, String)>, Option<u64>, bool) = (vec![], None, false);
    for line in body.split_inclusive('\n') {
        if let Some(head) = line.strip_prefix("@@") {
            // `@@ -2,3 +2,4 @@`
            let new = head.split_once('+').and_then(|(_, n)| n.split([',', ' ']).next()?.parse().ok());
            first = first.or(new);
            out.push(Default::default());
            hunk = true;
            continue;
        }
        let Some((old, new)) = out.last_mut().filter(|_| hunk) else { continue };
        match line.split_at_checked(1) {
            Some((" ", l)) => {
                old.push_str(l);
                new.push_str(l);
            }
            Some(("-", l)) => old.push_str(l),
            Some(("+", l)) => new.push_str(l),
            // `\ No newline at end of file`
            Some(("\\", _)) => {}
            // 덩이가 끝났다 (`Moved to: …`)
            _ => hunk = false,
        }
    }
    let parts = out.into_iter().map(|(old, new)| ToolCallContent::Diff(Diff { path: path.clone(), old_text: Some(old), new_text: new })).collect();
    (parts, first)
}

/// `turn/plan/updated`
pub fn plan(steps: &Value) -> Vec<PlanEntry> {
    let one = |s: &Value| {
        let status = match s["status"].as_str() {
            Some("completed") => PlanEntryStatus::Completed,
            Some("inProgress") => PlanEntryStatus::InProgress,
            _ => PlanEntryStatus::Pending,
        };
        Some(PlanEntry { content: text(&s["step"])?, priority: PlanEntryPriority::Medium, status })
    };
    steps.as_array().into_iter().flatten().filter_map(one).collect()
}

/// `model/list`의 모델들 (고르는 창에 숨긴 것은 오지 않는다)
pub fn models(listed: &Value) -> Vec<AgentModel> {
    let one = |m: &Value| {
        let effort_levels: Vec<String> = m["supportedReasoningEfforts"].as_array().into_iter().flatten().filter_map(|e| text(&e["reasoningEffort"])).collect();
        Some(AgentModel {
            value: text(&m["model"]).or_else(|| text(&m["id"]))?,
            display_name: text(&m["displayName"]),
            description: text(&m["description"]),
            resolved_model: None,
            supports_effort: Some(!effort_levels.is_empty()),
            effort_levels,
        })
    };
    listed["data"].as_array().into_iter().flatten().filter_map(one).collect()
}

/// 답 하나의 토큰 (`tokenUsage.last`). 입력에 캐시가, 출력에 생각이 든다
pub fn tokens(last: &Value, model: &str) -> ModelTokens {
    let n = |k: &str| last[k].as_u64().unwrap_or(0);
    let (read, write) = (n("cachedInputTokens"), n("cacheWriteInputTokens"));
    ModelTokens {
        model: model.into(),
        input_tokens: n("inputTokens").saturating_sub(read + write),
        output_tokens: n("outputTokens"),
        cache_read_tokens: read,
        cache_write_tokens: write,
        cost_usd: None,
    }
}

/// `into`의 칸을 `new`의 빈 칸이 아닌 것으로 바꾼다: 사용률 알림은 바뀐 칸만 싣는다
pub fn merge(into: &mut Value, new: &Value) {
    let (Some(a), Some(b)) = (into.as_object_mut(), new.as_object()) else {
        *into = new.clone();
        return;
    };
    for (k, v) in b.iter().filter(|(_, v)| !v.is_null()) {
        a.insert(k.clone(), v.clone());
    }
}

/// 구독 사용률 (`RateLimitSnapshot`). 창이 하나도 없으면 없다
pub fn rate_limit(s: &Value) -> Option<RateLimit> {
    let reached = text(&s["rateLimitReachedType"]);
    let window = |k: &str| {
        let w = &s[k];
        let name = match w["windowDurationMins"].as_u64() {
            Some(300) => "five_hour".into(),
            Some(10080) => "seven_day".into(),
            Some(m) => format!("{m}m"),
            None => k.to_string(),
        };
        let used = w["usedPercent"].as_f64()? / 100.0;
        Some(RateWindow { name, utilization: Some(used), resets_at: w["resetsAt"].as_u64(), status: None })
    };
    let windows: Vec<RateWindow> = ["primary", "secondary"].into_iter().filter_map(window).collect();
    let used = |w: &RateWindow| w.utilization.unwrap_or(0.0);
    let nearest = windows.iter().max_by(|a, b| used(a).total_cmp(&used(b)))?;
    let of = |name: &str| windows.iter().find(|w| w.name == name).and_then(|w| w.utilization);
    Some(RateLimit {
        status: Some(if reached.is_some() { "rejected" } else { "allowed" }.into()),
        five_hour: of("five_hour"),
        seven_day: of("seven_day"),
        resets_at: nearest.resets_at,
        limit_type: Some(nearest.name.clone()),
        windows: windows.clone(),
        overage_status: None,
        overage_disabled_reason: None,
        using_overage: None,
    })
}

/// 오류 글: Codex의 글 그대로, 자세한 글이 있으면 뒤에
pub fn error_text(e: &Value) -> String {
    let message = text(&e["message"]).unwrap_or_else(|| e.to_string());
    match text(&e["additionalDetails"]) {
        Some(d) => format!("{message}: {d}"),
        None => message,
    }
}

/// 질문 도구(`item/tool/requestUserInput`) → 질문 창. 답은 속성 이름(`q1` …)으로 온다: 그 차례가 [`answers`]의 `ids`다
pub fn questions(request_id: String, p: &Value) -> Option<(ElicitationRequest, Vec<String>)> {
    let asked = p["questions"].as_array().filter(|q| !q.is_empty())?;
    let (mut properties, mut ids) = (BTreeMap::new(), vec![]);
    for (i, q) in asked.iter().enumerate() {
        let options: Vec<EnumOption> = q["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|o| Some(EnumOption { value: text(&o["label"])?, title: text(&o["label"])?, description: text(&o["description"]) }))
            .collect();
        let mut porchr = Map::new();
        if !options.is_empty() && q["isOther"] == true {
            porchr.insert("allowOther".into(), json!(true));
        }
        let property = StringProperty {
            title: text(&q["header"]),
            description: text(&q["question"]),
            one_of: Some(options).filter(|o| !o.is_empty()),
            meta: (!porchr.is_empty()).then(|| json!({"porchr": porchr})),
            ..Default::default()
        };
        properties.insert(format!("q{}", i + 1), ElicitationProperty::String(property));
        ids.push(text(&q["id"])?);
    }
    let first = text(&asked[0]["question"]).unwrap_or_default();
    let message = if asked.len() == 1 { first } else { t!("codex.more_questions", first = first, n = asked.len() - 1).into_owned() };
    let requested_schema = ElicitationSchema { type_: ElicitationSchemaType::Object, title: None, description: None, properties, required: vec![] };
    Some((ElicitationRequest { request_id, mode: ElicitationMode::Form, tool_call_id: text(&p["itemId"]), message, requested_schema, meta: None }, ids))
}

/// 질문의 답. 건너뛴 질문은 싣지 않는다
pub fn answers(ids: &[String], content: &BTreeMap<String, ElicitationValue>) -> Value {
    let one = |(i, id): (usize, &String)| Some((id.clone(), json!({"answers": [content.get(&format!("q{}", i + 1))?.display()]})));
    json!({"answers": ids.iter().enumerate().filter_map(one).collect::<Map<_, _>>()})
}

/// MCP 서버의 질문(`mcpServer/elicitation/request`의 form) → 질문 창. 모양은 ACP의 것과 같다
pub fn form(request_id: String, p: &Value) -> Option<ElicitationRequest> {
    let requested_schema: ElicitationSchema = serde_json::from_value(p["requestedSchema"].clone()).ok()?;
    let readable = !requested_schema.properties.is_empty() && !requested_schema.properties.values().any(|x| matches!(x, ElicitationProperty::Unknown));
    (p["mode"] == "form" && readable).then(|| ElicitationRequest {
        request_id,
        mode: ElicitationMode::Form,
        tool_call_id: None,
        message: format!("{}: {}", p["serverName"].as_str().unwrap_or_default(), p["message"].as_str().unwrap_or_default()),
        requested_schema,
        meta: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shell_around_a_command_is_taken_off_only_when_it_is_one_word() {
        for (got, want) in [
            ("/bin/zsh -lc 'touch a b'", "touch a b"),
            (r#"/bin/zsh -lc 'echo '\''hi'\'''"#, "echo 'hi'"),
            (r#"bash -lc "echo \"x\" \$HOME""#, r#"echo "x" $HOME"#),
            ("/bin/sh -c ls", "ls"),
            // 셸 낱말이 둘이거나 펼칠 것이 있으면 받은 그대로 보인다
            ("/bin/zsh -lc 'touch a' extra", "/bin/zsh -lc 'touch a' extra"),
            (r#"/bin/zsh -lc "$X""#, r#"/bin/zsh -lc "$X""#),
            ("/bin/zsh -lc 'touch a", "/bin/zsh -lc 'touch a"),
            ("python -c 'x'", "python -c 'x'"),
            ("ls", "ls"),
        ] {
            assert_eq!(shell_script(got), want);
        }
    }

    /// 0.180.0이 알린 모양
    #[test]
    fn hunks_become_the_text_before_and_after() {
        let c = json!({"path": "/w/f.txt", "kind": {"type": "update", "move_path": "/w/g.txt"},
            "diff": "@@ -2,3 +2,3 @@\n 줄2\n-줄3\n+바뀐3\n 줄4\n@@ -17,3 +17,4 @@\n 줄17\n-줄18\n+바뀐18\n+더한\n 줄19\n\n\nMoved to: /w/g.txt"});
        let (parts, line) = diffs(&c);
        let d = |i: usize| match &parts[i] {
            ToolCallContent::Diff(d) => (d.old_text.clone().unwrap(), d.new_text.clone()),
            other => panic!("{other:?}"),
        };
        assert_eq!((d(0), d(1), line), (("줄2\n줄3\n줄4\n".into(), "줄2\n바뀐3\n줄4\n".into()), ("줄17\n줄18\n줄19\n".into(), "줄17\n바뀐18\n더한\n줄19\n".into()), Some(2)));
        assert_eq!(parts.len(), 2);
        let one = |kind: &str| diffs(&json!({"path": "p", "kind": {"type": kind}, "diff": "하나\n"})).0.remove(0);
        assert_eq!(one("add"), ToolCallContent::Diff(Diff { path: "p".into(), old_text: None, new_text: "하나\n".into() }));
        assert_eq!(one("delete"), ToolCallContent::Diff(Diff { path: "p".into(), old_text: Some("하나\n".into()), new_text: String::new() }));
    }

    #[test]
    fn a_patch_tells_which_files_it_deletes() {
        let file = |path: &str, kind: &str| json!({"path": path, "kind": {"type": kind}, "diff": "x\n"});
        let of = |changes: Value| tool(&json!({"type": "fileChange", "id": "c", "status": "inProgress", "changes": changes}), false).unwrap();
        let mixed = of(json!([file("/w/a", "add"), file("/w/b", "delete"), file("/w/c", "delete")]));
        assert_eq!(porchr_proto::deleted_files(update_of(mixed).meta.as_ref()), ["/w/b", "/w/c"]);
        assert_eq!(of(json!([file("/w/a", "add")])).meta, None);
        // 옮길 곳은 제목에, 옮기는 것부터
        let moved = json!({"path": "/w/b", "kind": {"type": "update", "move_path": "/out/b"}, "diff": "@@ -1 +1 @@\n-x\n+y\n"});
        let t = of(json!([file("/w/a", "add"), moved]));
        assert_eq!(t.title, "/w/b → /out/b, /w/a");
        let paths: Vec<&str> = t.content.iter().filter_map(|c| if let ToolCallContent::Diff(d) = c { Some(d.path.as_str()) } else { None }).collect();
        assert_eq!(paths, ["/w/b", "/w/a"], "내용도 제목과 같은 차례: 첫 내용이 첫 파일의 것이다");
    }

    #[test]
    fn usage_keeps_known_windows() {
        let mut s = json!({"limitId": "codex", "primary": {"usedPercent": 42, "windowDurationMins": 300, "resetsAt": 10}, "secondary": {"usedPercent": 95, "windowDurationMins": 10080, "resetsAt": 20}});
        merge(&mut s, &json!({"limitId": "codex", "primary": {"usedPercent": 43, "windowDurationMins": 300, "resetsAt": 10}, "secondary": null, "planType": null}));
        let r = rate_limit(&s).unwrap();
        assert_eq!((r.five_hour, r.seven_day, r.limit_type.as_deref(), r.resets_at, r.status.as_deref()), (Some(0.43), Some(0.95), Some("seven_day"), Some(20), Some("allowed")));
        assert_eq!(rate_limit(&json!({"limitId": "codex", "primary": null, "secondary": null})), None);
    }

    #[test]
    fn questions_and_their_answers() {
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        let p = json!({"itemId": "c", "questions": [
            {"id": "color", "header": "색", "question": "무슨 색?", "isOther": true, "options": [{"label": "빨강", "description": ""}]},
            {"id": "why", "header": "까닭", "question": "왜?", "options": null}]});
        let (r, ids) = questions("r".into(), &p).unwrap();
        assert_eq!(r.message, "무슨 색? (외 질문 1개)");
        let q = &r.requested_schema.properties;
        assert!(q["q1"].allows_other() && q["q1"].options().len() == 1 && q["q2"].options().is_empty());
        let content = BTreeMap::from([("q1".to_string(), ElicitationValue::String("빨강".into()))]);
        assert_eq!(answers(&ids, &content), json!({"answers": {"color": {"answers": ["빨강"]}}}), "건너뛴 질문은 없다");
        assert!(form("r".into(), &json!({"mode": "url", "url": "x"})).is_none());
        assert!(form("r".into(), &json!({"mode": "form", "serverName": "s", "message": "m", "requestedSchema": {"type": "object", "properties": {"x": {"type": "string"}}}})).is_some());
    }
}
