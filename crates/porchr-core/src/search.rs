//! 세션을 넘는 검색 (ADR-0026): 검색어 풀기, 앞뒤 글 자르기.
//!
//! - 글자 그대로 찾는다 (낱말 가운데도). 대소문자는 [`fold`]로 접어서 가리지 않는다 (porchr-ui `/` 찾기와 같은 접기)
//! - 저장·찾기는 [`crate::index::SearchIndex`]가 한다. 이 모듈은 색인 구현과 상관없는 순수 함수다

use porchr_proto::rpc::{SearchKind, SearchSpan};
use porchr_proto::{ElicitationRequest, ElicitationValue, Event, EventBody};
use std::collections::{BTreeMap, HashMap};

/// 대소문자 접기: 글자 하나를 글자 하나로 (자리가 바뀌지 않는다). 소문자가 여러 글자인 것(`İ`)은 그대로 둔다
pub fn fold(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    let mut l = c.to_lowercase();
    match (l.next(), l.next()) {
        (Some(x), None) => x,
        _ => c,
    }
}

/// 글 전체를 [`fold`]로 접는다. 글자 수가 같다
pub fn fold_str(s: &str) -> String {
    s.chars().map(fold).collect()
}

/// 검색어를 찾을 말들로 푼다 (접은 글). 띄어 쓴 말은 따로, `"…"`로 묶은 것은 띄어쓰기까지 한 말이다.
/// 빈 말은 뺀다. 아무 말도 없으면 빈 목록
pub fn parse_query(q: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut flush = |cur: &mut String| {
        let t = fold_str(std::mem::take(cur).as_str());
        if !t.trim().is_empty() && !out.contains(&t) {
            out.push(t);
        }
    };
    for c in q.chars() {
        match c {
            '"' => {
                flush(&mut cur);
                quoted = !quoted;
            }
            c if c.is_whitespace() && !quoted => flush(&mut cur),
            c => cur.push(c),
        }
    }
    flush(&mut cur);
    out
}

/// 글에 찾을 말(접은 글)이 모두 들어 있나. 색인 없이 찾는 가장 단순한 구현이고, 색인 시험의 기준이다
pub fn matches_all(text: &str, terms: &[String]) -> bool {
    let folded = fold_str(text);
    !terms.is_empty() && terms.iter().all(|t| folded.contains(t.as_str()))
}

/// 결과 줄의 앞뒤 글: 처음 찾은 곳 앞 [`SNIPPET_BEFORE`]글자부터 [`SNIPPET_LEN`]글자. 잘린 쪽에 `…`를 붙이고,
/// 줄바꿈·탭은 빈칸으로, 이어진 빈칸은 하나로 줄인다. 돌려주는 값: (글, 그 글 안에서 찾은 말의 자리)
pub fn snippet(text: &str, terms: &[String]) -> (String, Vec<SearchSpan>) {
    let chars: Vec<char> = text.chars().collect();
    let folded: Vec<char> = chars.iter().map(|&c| fold(c)).collect();
    // 찾은 곳 전부 (글자 자리)
    let mut found: Vec<(usize, usize)> = Vec::new();
    for t in terms {
        let t: Vec<char> = t.chars().collect();
        if t.is_empty() || t.len() > folded.len() {
            continue;
        }
        for i in 0..=folded.len() - t.len() {
            if folded[i..i + t.len()] == t[..] {
                found.push((i, i + t.len()));
            }
        }
    }
    found.sort_unstable();
    let first = found.first().map(|f| f.0).unwrap_or(0);
    let start = first.saturating_sub(SNIPPET_BEFORE);
    let end = (start + SNIPPET_LEN).min(chars.len());
    // 자른 글: 빈칸 갈래(줄바꿈·탭 포함)는 빈칸 하나로. at[i] = 원래 자리 start+i가 든 글자의 새 자리
    let mut out: Vec<char> = Vec::new();
    if start > 0 {
        out.push('…');
    }
    let mut at: Vec<usize> = Vec::with_capacity(end - start);
    for &c in &chars[start..end] {
        if c.is_whitespace() {
            if out.last() == Some(&' ') {
                at.push(out.len() - 1);
                continue;
            }
            out.push(' ');
        } else {
            out.push(c);
        }
        at.push(out.len() - 1);
    }
    if end < chars.len() {
        out.push('…');
    }
    // 칠할 자리: 자른 글 안에 든 만큼, 겹치거나 붙은 것은 하나로
    let mut spans: Vec<SearchSpan> = Vec::new();
    for (a, b) in found {
        let (a, b) = (a.max(start), b.min(end));
        if a >= b {
            continue;
        }
        let span = SearchSpan { start: at[a - start], end: at[b - 1 - start] + 1 };
        match spans.last_mut() {
            Some(last) if span.start <= last.end => last.end = last.end.max(span.end),
            _ => spans.push(span),
        }
    }
    (out.into_iter().collect(), spans)
}

/// 색인에 넣는 한 줄: 메시지 하나(화면의 블록 하나), 또는 보드 항목 하나
#[derive(Debug, Clone, PartialEq)]
pub struct SearchDoc {
    pub session_id: String,
    pub kind: SearchKind,
    /// 그 블록의 첫 이벤트 seq. 보드 항목은 원래 메시지의 seq (없을 수 있다)
    pub seq: Option<u64>,
    /// 보드 항목이면 그 id
    pub board_item_id: Option<String>,
    /// 첫 이벤트의 시각 (밀리초)
    pub ts: u64,
    /// 서브에이전트 안쪽이면 부모 도구 호출 id
    pub parent_tool_call_id: Option<String>,
    /// 찾는 글 (받은 그대로)
    pub text: String,
}

/// 검색 결과의 순서 (최신 순): 시각 내림차순, 같으면 세션 id 오름차순, seq 내림차순(없으면 뒤),
/// 보드 항목 id 오름차순(메시지는 뒤). [`crate::index::SearchIndex`] 구현은 이 순서로 돌려준다
pub fn newest_first(a: &SearchDoc, b: &SearchDoc) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    fn some_first<T: Ord>(a: &Option<T>, b: &Option<T>, inner: impl Fn(&T, &T) -> Ordering) -> Ordering {
        match (a, b) {
            (Some(x), Some(y)) => inner(x, y),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        }
    }
    b.ts.cmp(&a.ts)
        .then_with(|| a.session_id.cmp(&b.session_id))
        .then_with(|| some_first(&a.seq, &b.seq, |x, y| y.cmp(x)))
        .then_with(|| some_first(&a.board_item_id, &b.board_item_id, |x, y| x.cmp(y)))
}

/// 이벤트를 메시지마다 검색 문서로 묶는다 (ADR-0026 2번). 넣는 것: 질문, 답, 생각, 도구 제목(마지막 제목),
/// 질문 창(물음 + 고른 답), 서브에이전트 안쪽 글·생각·도구 제목, `agent_output`, 턴 오류 글.
/// 넣지 않는 것: 도구 결과, `agent_launch`, porchr가 보낸 글(`sentMessage`), 그림.
/// 묶는 법은 porchr-ui 대화 화면과 같다: 같은 `messageId`의 조각은 한 블록, `messageId`가 없으면 이어진 조각끼리
pub fn message_docs(events: &[Event]) -> Vec<SearchDoc> {
    let mut docs: Vec<SearchDoc> = Vec::new();
    // (종류, 부모, messageId) → 문서
    let mut by_id: HashMap<(SearchKind, Option<String>, String), usize> = HashMap::new();
    // messageId 없이 흘러 들어오는 중인 문서 (다른 블록이 끼면 닫힌다)
    let mut open: Option<usize> = None;
    let mut tools: HashMap<String, usize> = HashMap::new();
    let mut asks: HashMap<String, (usize, &ElicitationRequest)> = HashMap::new();
    let new_doc = |ev: &Event, kind: SearchKind, parent: Option<&str>, text: String| SearchDoc {
        session_id: ev.session_id.clone(),
        kind,
        seq: Some(ev.seq),
        board_item_id: None,
        ts: ev.ts,
        parent_tool_call_id: parent.map(String::from),
        text,
    };
    for ev in events {
        match &ev.body {
            EventBody::UserMessageChunk(c) | EventBody::AgentMessageChunk(c) | EventBody::AgentThoughtChunk(c) => {
                let Some(text) = c.as_text() else { continue };
                let kind = match &ev.body {
                    EventBody::UserMessageChunk(_) => SearchKind::User,
                    EventBody::AgentMessageChunk(_) => SearchKind::Agent,
                    _ => SearchKind::Thought,
                };
                let parent = c.parent_tool_call_id();
                let found = match &c.message_id {
                    Some(id) => by_id.get(&(kind, parent.map(String::from), id.clone())).copied(),
                    None => open.filter(|&i| {
                        let d: &SearchDoc = &docs[i];
                        d.kind == kind && d.parent_tool_call_id.as_deref() == parent && kind != SearchKind::User
                    }),
                };
                let i = match found {
                    Some(i) => {
                        docs[i].text.push_str(text);
                        i
                    }
                    None => {
                        docs.push(new_doc(ev, kind, parent, text.to_string()));
                        if let Some(id) = &c.message_id {
                            by_id.insert((kind, parent.map(String::from), id.clone()), docs.len() - 1);
                        }
                        docs.len() - 1
                    }
                };
                open = c.message_id.is_none().then_some(i);
            }
            EventBody::ToolCall(t) => {
                open = None;
                match tools.get(&t.tool_call_id) {
                    Some(&i) => docs[i].text = t.title.clone(),
                    None => {
                        docs.push(new_doc(ev, SearchKind::Tool, t.parent_tool_call_id(), t.title.clone()));
                        tools.insert(t.tool_call_id.clone(), docs.len() - 1);
                    }
                }
            }
            EventBody::ToolCallUpdate(u) => {
                open = None;
                if let (Some(title), Some(&i)) = (&u.title, tools.get(&u.tool_call_id)) {
                    docs[i].text = title.clone();
                }
            }
            EventBody::ElicitationRequest(q) => {
                open = None;
                docs.push(new_doc(ev, SearchKind::Ask, None, ask_text(q, None)));
                asks.insert(q.request_id.clone(), (docs.len() - 1, q));
            }
            EventBody::ElicitationResolved(r) => {
                open = None;
                if let (Some(content), Some(&(i, q))) = (&r.content, asks.get(&r.request_id)) {
                    docs[i].text = ask_text(q, Some(content));
                }
            }
            EventBody::AgentOutput(o) => {
                open = None;
                let text = match (&o.text, &o.raw) {
                    (Some(t), _) => t.clone(),
                    (None, serde_json::Value::String(s)) => s.clone(),
                    (None, raw) => raw.to_string(),
                };
                // CLI 자체의 세션끼리 메시지로 받은 글은 다른 세션이 보낸 글 (우편함 글과 같이 찾힌다, 로드맵 P4-4 검토 R7)
                let kind = if o.kind == porchr_proto::AgentOutputKind::PeerMessage { SearchKind::Message } else { SearchKind::Output };
                docs.push(new_doc(ev, kind, porchr_proto::parent_of(o.meta.as_ref()), text));
            }
            // 다른 세션이 보낸 글 (세션 우편함, ADR-0035): 글 그대로, 글마다 한 문서
            EventBody::SessionMessage(m) => {
                open = None;
                docs.push(new_doc(ev, SearchKind::Message, None, m.text.clone()));
            }
            EventBody::TurnEnded(t) => {
                open = None;
                if let Some(errors) = t.errors.as_ref().filter(|e| !e.is_empty()) {
                    docs.push(new_doc(ev, SearchKind::Output, None, errors.join("\n")));
                }
            }
            // 상태 신호와 porchr가 더한 것: 흘러 들어오던 글을 끊지 않는다 (porchr-ui와 같다)
            EventBody::SessionState(_)
            | EventBody::RateLimit(_)
            | EventBody::UsageUpdate(_)
            | EventBody::AvailableCommandsUpdate(_)
            | EventBody::PromptSuggestion(_)
            | EventBody::AgentLaunch(_) => {}
            _ => open = None,
        }
    }
    docs.retain(|d| !d.text.trim().is_empty());
    docs
}

/// 보드 항목마다 검색 문서 하나 (한 줄 + 자세히). `ts`는 `board.md`를 고친 시각
pub fn board_docs(session_id: &str, board: &porchr_proto::Board, ts: u64) -> Vec<SearchDoc> {
    board
        .items
        .iter()
        .map(|i| SearchDoc {
            session_id: session_id.into(),
            kind: SearchKind::Board,
            // 원래 메시지가 다른 세션에 있는 항목(복사한 것, ADR-0033)은 이 세션의 seq가 아니다: 보드 항목으로만 찾는다
            seq: i.seq.filter(|_| i.seq_session.is_none()),
            board_item_id: Some(i.id.clone()),
            ts,
            parent_tool_call_id: None,
            text: match &i.detail {
                Some(d) => format!("{}\n{d}", i.text),
                None => i.text.clone(),
            },
        })
        .filter(|d| !d.text.trim().is_empty())
        .collect()
}

/// 질문 창의 글: 질문마다 한 줄 (`머리: 질문 → 고른 답`). 질문 글이 없으면 질문 창의 한 줄
fn ask_text(q: &ElicitationRequest, answers: Option<&BTreeMap<String, ElicitationValue>>) -> String {
    let mut lines = Vec::new();
    for (key, p) in &q.requested_schema.properties {
        let mut line = match (p.title(), p.description()) {
            (Some(t), Some(d)) => format!("{t}: {d}"),
            (Some(x), None) | (None, Some(x)) => x.to_string(),
            (None, None) => String::new(),
        };
        if let Some(v) = answers.and_then(|a| a.get(key)) {
            if !line.is_empty() {
                line.push_str(" → ");
            }
            line.push_str(&v.display());
        }
        if !line.is_empty() {
            lines.push(line);
        }
    }
    if lines.is_empty() {
        q.message.clone()
    } else {
        lines.join("\n")
    }
}

/// 앞뒤 글에서 처음 찾은 곳 앞에 둘 글자 수
pub const SNIPPET_BEFORE: usize = 20;
/// 앞뒤 글의 글자 수 (`…` 빼고)
pub const SNIPPET_LEN: usize = 80;

#[cfg(test)]
mod tests {
    use super::*;

    fn terms(q: &str) -> Vec<String> {
        parse_query(q)
    }

    fn span(start: usize, end: usize) -> SearchSpan {
        SearchSpan { start, end }
    }

    // ── 메시지 묶기 ─────────────────────────────────────────

    use porchr_proto::*;
    use serde_json::json;

    fn evs(bodies: Vec<EventBody>) -> Vec<Event> {
        bodies.into_iter().enumerate().map(|(i, body)| Event { seq: i as u64 + 1, session_id: "s".into(), ts: 1000 + i as u64, body }).collect()
    }

    fn agent(t: &str, id: Option<&str>) -> EventBody {
        EventBody::AgentMessageChunk(ContentChunk::text(t, id.map(String::from)))
    }

    fn thought(t: &str, id: Option<&str>) -> EventBody {
        EventBody::AgentThoughtChunk(ContentChunk::text(t, id.map(String::from)))
    }

    fn inside(body: EventBody, parent: &str) -> EventBody {
        let meta = Some(json!({"porchr": {"parentToolCallId": parent}}));
        match body {
            EventBody::AgentMessageChunk(c) => EventBody::AgentMessageChunk(ContentChunk { meta, ..c }),
            EventBody::AgentThoughtChunk(c) => EventBody::AgentThoughtChunk(ContentChunk { meta, ..c }),
            EventBody::ToolCall(t) => EventBody::ToolCall(ToolCall { meta, ..t }),
            other => other,
        }
    }

    fn tool(id: &str, title: &str) -> EventBody {
        EventBody::ToolCall(ToolCall {
            tool_call_id: id.into(),
            title: title.into(),
            name: None,
            kind: None,
            status: Some(ToolCallStatus::Pending),
            content: vec![],
            locations: vec![],
            raw_input: None,
            raw_output: None,
            meta: None,
        })
    }

    fn tool_result(id: &str, out: &str) -> EventBody {
        EventBody::ToolCallUpdate(ToolCallUpdate {
            tool_call_id: id.into(),
            status: Some(ToolCallStatus::Completed),
            content: Some(vec![ToolCallContent::Content { content: ContentBlock::text(out) }]),
            raw_output: Some(json!(out)),
            ..Default::default()
        })
    }

    fn turn_end(errors: Option<Vec<&str>>) -> EventBody {
        EventBody::TurnEnded(TurnEnded { errors: errors.map(|e| e.into_iter().map(String::from).collect()), ..TurnEnded::new("end_turn", false) })
    }

    /// (종류, seq, 부모, 글)
    fn rows(docs: &[SearchDoc]) -> Vec<(SearchKind, Option<u64>, Option<&str>, &str)> {
        docs.iter().map(|d| (d.kind, d.seq, d.parent_tool_call_id.as_deref(), d.text.as_str())).collect()
    }

    #[test]
    fn chunks_of_one_message_become_one_doc_at_its_first_event() {
        let docs = message_docs(&evs(vec![
            EventBody::UserMessageChunk(ContentChunk::text("보드를 만들어줘", None)),
            agent("맥락 ", Some("m1")),
            agent("보드를 ", Some("m1")),
            agent("만들었다", Some("m1")),
        ]));
        assert_eq!(rows(&docs), vec![(SearchKind::User, Some(1), None, "보드를 만들어줘"), (SearchKind::Agent, Some(2), None, "맥락 보드를 만들었다")]);
        assert_eq!(docs[1].ts, 1001, "블록의 시각은 첫 조각의 시각");
        assert!(docs.iter().all(|d| d.session_id == "s" && d.board_item_id.is_none()));
    }

    #[test]
    fn same_message_id_after_a_tool_call_joins_the_same_doc() {
        // porchr-ui도 같은 messageId면 지금 턴의 그 블록에 잇는다
        let docs = message_docs(&evs(vec![agent("앞", Some("m1")), tool("t1", "Read a.rs"), agent("뒤", Some("m1"))]));
        assert_eq!(rows(&docs), vec![(SearchKind::Agent, Some(1), None, "앞뒤"), (SearchKind::Tool, Some(2), None, "Read a.rs")]);
    }

    #[test]
    fn chunks_without_message_id_join_only_while_unbroken() {
        let docs = message_docs(&evs(vec![agent("하나", None), agent("둘", None), tool("t1", "Bash ls"), agent("셋", None)]));
        assert_eq!(
            rows(&docs),
            vec![(SearchKind::Agent, Some(1), None, "하나둘"), (SearchKind::Tool, Some(3), None, "Bash ls"), (SearchKind::Agent, Some(4), None, "셋")]
        );
    }

    #[test]
    fn mail_from_other_sessions_is_its_own_kind() {
        let m = |text: &str| {
            EventBody::SessionMessage(porchr_proto::SessionMessage {
                message_id: "m1".into(),
                from_session_id: "main-1".into(),
                kind: porchr_proto::SessionMessageKind::Message,
                text: text.into(),
                sent_ts: 1,
                stop_reason: None,
                is_error: false,
            })
        };
        let docs = message_docs(&evs(vec![m("첫 일"), m("둘째 일"), agent("받았다", Some("a1"))]));
        assert_eq!(
            rows(&docs),
            vec![(SearchKind::Message, Some(1), None, "첫 일"), (SearchKind::Message, Some(2), None, "둘째 일"), (SearchKind::Agent, Some(3), None, "받았다")]
        );
    }

    #[test]
    fn thoughts_are_their_own_docs() {
        let docs = message_docs(&evs(vec![thought("확인하겠다", Some("m1")), agent("확인했다", Some("m1"))]));
        assert_eq!(rows(&docs), vec![(SearchKind::Thought, Some(1), None, "확인하겠다"), (SearchKind::Agent, Some(2), None, "확인했다")]);
    }

    #[test]
    fn tool_doc_keeps_the_last_title_and_never_the_result() {
        let retitled = EventBody::ToolCallUpdate(ToolCallUpdate { tool_call_id: "t1".into(), title: Some("Bash cargo test -p core".into()), ..Default::default() });
        let docs = message_docs(&evs(vec![tool("t1", "Bash"), retitled, tool_result("t1", "test result: ok 결과글")]));
        assert_eq!(rows(&docs), vec![(SearchKind::Tool, Some(1), None, "Bash cargo test -p core")]);
        // 같은 id로 다시 오면 (ACP 다시 보내기) 새 줄이 아니라 바꾼다
        let docs = message_docs(&evs(vec![tool("t1", "Read"), tool("t1", "Read src/main.rs")]));
        assert_eq!(rows(&docs), vec![(SearchKind::Tool, Some(1), None, "Read src/main.rs")]);
    }

    #[test]
    fn ask_doc_has_the_questions_and_the_chosen_answers() {
        let prop = |header: &str, question: &str, labels: &[&str]| {
            ElicitationProperty::String(StringProperty {
                title: Some(header.into()),
                description: Some(question.into()),
                one_of: Some(labels.iter().map(|l| EnumOption { value: l.to_string(), title: l.to_string(), description: None }).collect()),
                ..Default::default()
            })
        };
        let request = EventBody::ElicitationRequest(ElicitationRequest {
            request_id: "r1".into(),
            mode: ElicitationMode::Form,
            tool_call_id: Some("t9".into()),
            message: "검색 방식은? (외 질문 1개)".into(),
            requested_schema: ElicitationSchema {
                type_: ElicitationSchemaType::Object,
                title: None,
                description: None,
                properties: [("q1".to_string(), prop("방식", "검색 방식은?", &["trigram", "unicode61"])), ("q2".to_string(), prop("범위", "어디까지?", &["모두", "폴더"]))]
                    .into_iter()
                    .collect(),
                required: vec![],
            },
            meta: None,
        });
        let resolved = EventBody::ElicitationResolved(ElicitationResolved {
            request_id: "r1".into(),
            action: ElicitationAction::Accept,
            content: Some([("q1".to_string(), ElicitationValue::String("trigram".into()))].into_iter().collect()),
            by: "porchr-ui".into(),
            message: None,
            sent_message: None,
        });
        let docs = message_docs(&evs(vec![agent("묻는다", Some("m1")), request, resolved]));
        assert_eq!(rows(&docs)[1], (SearchKind::Ask, Some(2), None, "방식: 검색 방식은? → trigram\n범위: 어디까지?"), "고르지 않은 답 목록은 넣지 않는다");
    }

    #[test]
    fn peer_message_is_a_message_doc() {
        let peer = EventBody::AgentOutput(AgentOutput { kind: AgentOutputKind::PeerMessage, source: "user".into(), text: Some("ping from alpha".into()), raw: json!({}), meta: None });
        assert_eq!(rows(&message_docs(&evs(vec![peer]))), vec![(SearchKind::Message, Some(1), None, "ping from alpha")], "우편함 글과 같이 다른 세션이 보낸 글");
    }

    #[test]
    fn agent_output_and_turn_errors_are_output_docs() {
        let out = |text: Option<&str>, raw: serde_json::Value| {
            EventBody::AgentOutput(AgentOutput { kind: AgentOutputKind::Stderr, source: "stderr".into(), text: text.map(String::from), raw, meta: None })
        };
        let raw = json!({"type": "system", "subtype": "new_thing"});
        let docs = message_docs(&evs(vec![
            out(Some("warning: 경고 줄"), json!("warning: 경고 줄")),
            out(None, raw.clone()),
            turn_end(Some(vec!["첫 오류", "둘째 오류"])),
            turn_end(None),
        ]));
        // 원래 JSON의 키 순서는 serde_json 기능(preserve_order)에 따라 다르니 글 그대로 비교하지 않는다
        let raw_text = raw.to_string();
        assert_eq!(
            rows(&docs),
            vec![
                (SearchKind::Output, Some(1), None, "warning: 경고 줄"),
                (SearchKind::Output, Some(2), None, raw_text.as_str()),
                (SearchKind::Output, Some(3), None, "첫 오류\n둘째 오류"),
            ],
            "글이 없으면 화면처럼 원래 JSON"
        );
    }

    #[test]
    fn subagent_inside_is_kept_apart_with_its_parent() {
        let docs = message_docs(&evs(vec![
            tool("agent1", "Agent 찾아라"),
            inside(agent("안쪽 답", Some("m9")), "agent1"),
            inside(thought("안쪽 생각", Some("m9")), "agent1"),
            inside(tool("t2", "Grep 보드"), "agent1"),
            agent("바깥 답", Some("m1")),
        ]));
        assert_eq!(
            rows(&docs),
            vec![
                (SearchKind::Tool, Some(1), None, "Agent 찾아라"),
                (SearchKind::Agent, Some(2), Some("agent1"), "안쪽 답"),
                (SearchKind::Thought, Some(3), Some("agent1"), "안쪽 생각"),
                (SearchKind::Tool, Some(4), Some("agent1"), "Grep 보드"),
                (SearchKind::Agent, Some(5), None, "바깥 답"),
            ]
        );
    }

    #[test]
    fn porchr_additions_images_and_empty_text_are_left_out() {
        let launch = EventBody::AgentLaunch(AgentLaunch {
            agent: "claude".into(),
            command: "claude".into(),
            resume: false,
            args: vec![LaunchArgs { group: "run".into(), args: vec!["-p".into()], origin: None }],
            env_removed: vec![],
            env_passed: vec![],
            mcp_servers: vec![],
            control_requests: vec![],
            porchr_version: None,
            launch_id: None,
            cleared_from: None,
        });
        let denied = EventBody::PermissionResolved(PermissionResolved {
            request_id: "p1".into(),
            decision: Decision::Deny,
            option_id: None,
            by: "porchr-ui".into(),
            message: None,
            sent_message: Some("porchr가 보낸 거절 글".into()),
        });
        let image = EventBody::UserMessageChunk(ContentChunk {
            content: ContentBlock::Image(ImageContent { data: "iVBORw0KGgo=".into(), mime_type: "image/png".into(), uri: None }),
            message_id: None,
            meta: None,
        });
        let docs = message_docs(&evs(vec![
            launch,
            denied,
            image,
            agent("  \n", Some("m1")),
            EventBody::PromptSuggestion(PromptSuggestion { suggestion: "다음 질문".into() }),
            EventBody::error("porchr 오류"),
        ]));
        assert!(docs.is_empty(), "{docs:?}");
    }

    #[test]
    fn board_items_are_one_doc_each_with_their_detail() {
        let item = |id: &str, text: &str, detail: Option<&str>, seq: Option<u64>| BoardItem {
            id: id.into(),
            kind: BoardKind::Decision,
            text: text.into(),
            detail: detail.map(String::from),
            done: false,
            seq,
            seq_session: None,
        };
        let board = Board { items: vec![item("b1", "trigram으로 찾는다", Some("unicode61은 낱말 가운데를 놓친다"), Some(12)), item("b2", "메모", None, None)], sections: vec![] };
        let docs = board_docs("s", &board, 777);
        assert_eq!(
            docs.iter().map(|d| (d.kind, d.seq, d.board_item_id.as_deref(), d.ts, d.text.as_str())).collect::<Vec<_>>(),
            vec![
                (SearchKind::Board, Some(12), Some("b1"), 777, "trigram으로 찾는다\nunicode61은 낱말 가운데를 놓친다"),
                (SearchKind::Board, None, Some("b2"), 777, "메모"),
            ]
        );
        assert!(docs.iter().all(|d| d.session_id == "s" && d.parent_tool_call_id.is_none()));
    }

    #[test]
    fn spaced_words_are_separate_terms() {
        assert_eq!(parse_query("보드  작업"), vec!["보드", "작업"]);
    }

    #[test]
    fn quoted_words_are_one_term_with_spaces() {
        assert_eq!(parse_query(r#""오른쪽 창" 보드"#), vec!["오른쪽 창", "보드"]);
        assert_eq!(parse_query(r#"보드 "오른쪽 창"#), vec!["보드", "오른쪽 창"], "닫지 않은 따옴표는 끝까지 한 말");
    }

    #[test]
    fn empty_query_and_empty_quotes_give_no_terms() {
        assert!(parse_query("").is_empty());
        assert!(parse_query("  \t ").is_empty());
        assert!(parse_query(r#""" "  ""#).is_empty());
    }

    #[test]
    fn terms_are_folded_and_not_repeated() {
        assert_eq!(parse_query("UpdatedTs updatedts ÉCOLE"), vec!["updatedts", "école"]);
    }

    #[test]
    fn fold_keeps_one_char_per_char() {
        assert_eq!(fold('A'), 'a');
        assert_eq!(fold('É'), 'é');
        assert_eq!(fold('한'), '한');
        assert_eq!(fold('İ'), 'İ', "소문자가 두 글자인 것은 그대로");
        assert_eq!(fold_str("İA").chars().count(), 2);
    }

    #[test]
    fn matches_inside_words_and_ignores_case() {
        // search.md 2장 표: 조사가 붙은 말, 낱말 가운데, 대소문자
        assert!(matches_all("맥락 보드를 오른쪽 창에", &terms("보드")));
        assert!(matches_all("확인작업 항목", &terms("작업")));
        assert!(matches_all("오른쪽 창에 둔다", &terms(r#""오른쪽 창""#)));
        assert!(matches_all("SessionInfo.updatedTs", &terms("UPDATEDTS")));
    }

    #[test]
    fn all_terms_must_be_found() {
        assert!(matches_all("보드 칸 넷", &terms("넷 보드")));
        assert!(!matches_all("보드 칸 넷", &terms("보드 다섯")));
        assert!(!matches_all("오른쪽에 있는 창", &terms(r#""오른쪽 창""#)), "묶은 말은 띄어쓰기까지 같아야 한다");
        assert!(!matches_all("아무 글", &[]), "찾을 말이 없으면 찾지 않는다");
    }

    #[test]
    fn short_text_snippet_is_whole_text_with_all_matches() {
        let (s, m) = snippet("맥락 보드를 보드 창에", &terms("보드"));
        assert_eq!(s, "맥락 보드를 보드 창에");
        assert_eq!(m, vec![span(3, 5), span(7, 9)], "자리는 바이트가 아니라 글자");
    }

    #[test]
    fn snippet_keeps_original_case_and_marks_every_term() {
        let (s, m) = snippet("Board 창과 BOARD", &terms("board 창"));
        assert_eq!(s, "Board 창과 BOARD");
        assert_eq!(m, vec![span(0, 5), span(6, 7), span(9, 14)]);
    }

    #[test]
    fn long_text_snippet_starts_before_first_match() {
        let text = format!("{}찾는말{}", "가".repeat(100), "나".repeat(100));
        let (s, m) = snippet(&text, &terms("찾는말"));
        let want = format!("…{}찾는말{}…", "가".repeat(SNIPPET_BEFORE), "나".repeat(SNIPPET_LEN - SNIPPET_BEFORE - 3));
        assert_eq!(s, want);
        assert_eq!(m, vec![span(1 + SNIPPET_BEFORE, 1 + SNIPPET_BEFORE + 3)], "앞의 …도 한 글자로 센다");
    }

    #[test]
    fn snippet_near_the_start_is_not_cut_in_front() {
        let text = format!("앞 찾는말 {}", "뒤".repeat(200));
        let (s, m) = snippet(&text, &terms("찾는말"));
        assert!(s.starts_with("앞 찾는말 ") && s.ends_with('…'), "{s}");
        assert_eq!(s.chars().count(), SNIPPET_LEN + 1);
        assert_eq!(m, vec![span(2, 5)]);
    }

    #[test]
    fn snippet_turns_line_breaks_into_one_space() {
        let (s, m) = snippet("첫 줄\n\n  둘째\t줄 보드", &terms("보드"));
        assert_eq!(s, "첫 줄 둘째 줄 보드");
        assert_eq!(m, vec![span(9, 11)]);
    }

    #[test]
    fn snippet_without_a_match_is_the_start() {
        let (s, m) = snippet(&"가".repeat(200), &terms("없음"));
        assert_eq!(s, format!("{}…", "가".repeat(SNIPPET_LEN)));
        assert!(m.is_empty());
    }

    #[test]
    fn overlapping_matches_become_one_span() {
        let (_, m) = snippet("확인작업", &terms("확인작 인작업"));
        assert_eq!(m, vec![span(0, 4)]);
    }
}
