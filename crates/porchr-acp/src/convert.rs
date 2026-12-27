//! ACP의 값을 porchr의 공통 이벤트로. 공통 이벤트는 처음부터 ACP v1 `session/update` 모양이라 대부분 그대로 옮긴다.
//! 이 판이 모르는 조각(소리, 넣은 자원 등)은 이벤트에서 빼고, 그런 것이 있었다고 알린다: 부르는 쪽이 받은 그대로를 `agent_output`으로 낸다

use porchr_proto::{
    AgentModel, ContentBlock, EventBody, ModelTokens, PermissionOption, PermissionOptionKind, PermissionRequest, ToolCallContent, ToolCallUpdate, TurnTokens,
};
use serde_json::{json, Value};

/// `session/update`의 `update` 가운데 대화에 남는 것 → 이벤트. 이 판이 모르는 조각을 뺐으면 둘째가 참. 모양을 모르면 없다
pub fn update(u: &Value) -> Option<(EventBody, bool)> {
    let kind = u["sessionUpdate"].as_str()?;
    let known = ["agent_message_chunk", "agent_thought_chunk", "tool_call", "tool_call_update", "plan", "available_commands_update", "usage_update"];
    if !known.contains(&kind) {
        return None;
    }
    let mut payload = u.clone();
    let fields = payload.as_object_mut()?;
    fields.remove("sessionUpdate");
    // 조각마다 붙는 에이전트 자기 값(시각, 번호)은 원본에만: 이벤트 기록이 글보다 커진다
    if matches!(kind, "agent_message_chunk" | "agent_thought_chunk") {
        fields.remove("_meta");
    }
    let mut body: EventBody = serde_json::from_value(json!({"kind": kind, "payload": payload})).ok()?;
    let dropped = match &mut body {
        // 조각 하나뿐이다: 모르는 조각이면 이벤트가 없다
        EventBody::AgentMessageChunk(c) | EventBody::AgentThoughtChunk(c) if c.content == ContentBlock::Unknown => return None,
        EventBody::ToolCall(t) => drop_unknown(&mut t.content),
        EventBody::ToolCallUpdate(t) => t.content.as_mut().is_some_and(drop_unknown),
        _ => false,
    };
    Some((body, dropped))
}

fn drop_unknown(content: &mut Vec<ToolCallContent>) -> bool {
    let before = content.len();
    content.retain(|c| !matches!(c, ToolCallContent::Unknown | ToolCallContent::Content { content: ContentBlock::Unknown }));
    content.len() != before
}

/// 하위 에이전트의 대화에서 온 이벤트에 그것을 띄운 도구 호출을 적는다 (`_meta.porchr.parentToolCallId`). 대화에 남길 것이 아니면 (그
/// 하위 에이전트의 계획·명령 목록·맥락) 없다
pub fn inside(mut body: EventBody, parent: &str) -> Option<EventBody> {
    let meta = match &mut body {
        EventBody::AgentMessageChunk(c) | EventBody::AgentThoughtChunk(c) => &mut c.meta,
        EventBody::ToolCall(t) => &mut t.meta,
        EventBody::ToolCallUpdate(t) => &mut t.meta,
        _ => return None,
    };
    let m = meta.get_or_insert_with(|| json!({}));
    if !m.is_object() {
        *m = json!({});
    }
    m["porchr"] = json!({"parentToolCallId": parent});
    Some(body)
}

/// `session/request_permission` → 권한 요청
pub fn permission(request_id: String, params: &Value) -> Option<PermissionRequest> {
    let mut tool_call: ToolCallUpdate = serde_json::from_value(params["toolCall"].clone()).ok()?;
    if let Some(c) = tool_call.content.as_mut() {
        drop_unknown(c);
    }
    let mut options: Vec<PermissionOption> = serde_json::from_value(params["options"].clone()).ok()?;
    // 어느 에이전트든 "이번만 허용"이 맨 앞이다: "늘 허용"을 먼저 주는 에이전트에서 버릇대로 누른 Enter·1이 허용을 남기지 않게. 같은 갈래는
    // 온 차례대로, 글은 그대로
    use PermissionOptionKind::*;
    options.sort_by_key(|o| [AllowOnce, AllowAlways, RejectOnce, RejectAlways].iter().position(|k| *k == o.kind).unwrap_or(4));
    Some(PermissionRequest { request_id, tool_call, options, meta: params.get("_meta").cloned() })
}

/// JSON-RPC 오류를 사람이 읽는 한 줄로: 에이전트의 글 그대로, `data`가 있으면 뒤에
pub fn error_text(e: &Value) -> String {
    let message = e["message"].as_str().map(String::from).unwrap_or_else(|| e.to_string());
    match &e["data"] {
        Value::Null => message,
        Value::String(s) if s.is_empty() => message,
        Value::String(s) => format!("{message}: {s}"),
        other => format!("{message}: {other}"),
    }
}

/// 고를 수 있는 설정 하나 (`configOptions`의 select). 모르는 모양은 두지 않는다
#[derive(Debug, Clone, PartialEq)]
pub struct ConfigOption {
    pub id: String,
    /// `model`·`thought_level`·`mode` …
    pub category: String,
    pub current: String,
    /// 값, 이름, 설명
    pub choices: Vec<(String, Option<String>, Option<String>)>,
}

pub fn config_options(v: &Value) -> Vec<ConfigOption> {
    let text = |v: &Value| v.as_str().map(String::from);
    let choice = |c: &Value| Some((text(&c["value"])?, text(&c["name"]), text(&c["description"])));
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|o| {
            let choices = o["options"].as_array()?;
            Some(ConfigOption {
                id: text(&o["id"])?,
                category: text(&o["category"]).unwrap_or_default(),
                current: text(&o["currentValue"])?,
                // 묶음(`{"group": …, "options": […]}`)이면 푼다
                choices: choices.iter().flat_map(|c| c["options"].as_array().map_or_else(|| vec![c], |g| g.iter().collect())).filter_map(choice).collect(),
            })
        })
        .collect()
}

/// 모델 목록: 모델 설정의 값들. 여기서는 effort 단계를 지금 모델의 것만 안다. 다른 모델의 것은 `known`(에이전트가 따로 알린 목록)에 있으면
/// 그것, 없으면 고른 뒤에 온다. effort는 `order`(낮은 것부터)의 차례로
pub fn models(options: &[ConfigOption], known: &[AgentModel], order: &[&str]) -> Vec<AgentModel> {
    let of = |category: &str| options.iter().find(|o| o.category == category);
    let Some(model) = of("model") else { return vec![] };
    let levels: Option<Vec<String>> = of("thought_level").map(|o| o.choices.iter().map(|(v, _, _)| v.clone()).collect());
    let one = |(value, name, description): &(String, Option<String>, Option<String>)| {
        let own = levels.as_ref().filter(|_| *value == model.current);
        let told = known.iter().find(|k| k.value == *value);
        let mut effort_levels = own.cloned().or_else(|| told.map(|k| k.effort_levels.clone())).unwrap_or_default();
        in_order(&mut effort_levels, order);
        AgentModel {
            value: value.clone(),
            display_name: name.clone().or_else(|| told?.display_name.clone()),
            description: description.clone().or_else(|| told?.description.clone()),
            resolved_model: None,
            supports_effort: own.map(|l| !l.is_empty()).or_else(|| told?.supports_effort),
            effort_levels,
        }
    };
    model.choices.iter().map(one).collect()
}

/// 낮은 것부터. `order`에 없는 것은 뒤에 온 차례대로
pub fn in_order(levels: &mut [String], order: &[&str]) {
    levels.sort_by_key(|l| order.iter().position(|o| o == l).unwrap_or(order.len()));
}

/// 에이전트가 알린 토큰 (`session/prompt` 답의 `usage`)
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Usage {
    /// 캐시를 거치지 않은 입력
    input: u64,
    /// 생각까지
    output: u64,
    cache_read: u64,
    cache_write: u64,
}

impl Usage {
    /// 입력에 캐시가, 출력에 생각이 드는지는 에이전트마다 다르다: `totalTokens`와 맞는 셈을 고른다. 맞는 것이 없으면 다 따로 센 것으로 본다
    pub fn of(v: &Value) -> Option<Self> {
        let n = |k: &str| v[k].as_u64();
        let (input, output) = (n("inputTokens")?, n("outputTokens")?);
        let (thought, read, write) = (n("thoughtTokens").unwrap_or(0), n("cachedReadTokens").unwrap_or(0), n("cachedWriteTokens").unwrap_or(0));
        let cache = read + write;
        // (캐시가 입력에 든다, 생각이 출력에 든다)
        let ways = [(false, false), (true, false), (false, true), (true, true)];
        let sum = |(c, t): (bool, bool)| input + output + if c { 0 } else { cache } + if t { 0 } else { thought };
        let (cache_inside, thought_inside) = n("totalTokens").and_then(|total| ways.into_iter().find(|w| sum(*w) == total)).unwrap_or((false, false));
        Some(Self {
            input: if cache_inside { input.saturating_sub(cache) } else { input },
            output: if thought_inside { output } else { output + thought },
            cache_read: read,
            cache_write: write,
        })
    }

    /// 앞 값에서 늘어난 몫: ACP의 토큰은 세션의 처음부터 더한 값이다. 줄어든 칸이 있으면 에이전트가 처음부터 다시 센 것이라 이 값이 그 몫이다
    pub fn since(self, before: Self) -> Self {
        let d = |now: u64, then: u64| now.checked_sub(then);
        match (d(self.input, before.input), d(self.output, before.output), d(self.cache_read, before.cache_read), d(self.cache_write, before.cache_write)) {
            (Some(input), Some(output), Some(cache_read), Some(cache_write)) => Self { input, output, cache_read, cache_write },
            _ => self,
        }
    }

    pub fn tokens(self, model: &str) -> TurnTokens {
        let one = ModelTokens {
            model: model.into(),
            input_tokens: self.input,
            output_tokens: self.output,
            cache_read_tokens: self.cache_read,
            cache_write_tokens: self.cache_write,
            cost_usd: None,
        };
        TurnTokens { models: vec![one], main_loop_only: false }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updates_keep_the_agents_values() {
        let (body, dropped) = update(&json!({"sessionUpdate": "tool_call", "toolCallId": "c1", "title": "Write", "kind": "edit", "status": "pending", "rawInput": {"path": "a"},
            "content": [{"type": "content", "content": {"type": "text", "text": "글"}}, {"type": "content", "content": {"type": "audio", "data": "x", "mimeType": "audio/wav"}}]}))
        .unwrap();
        let EventBody::ToolCall(t) = body else { panic!() };
        assert_eq!((t.tool_call_id.as_str(), t.content.len(), dropped), ("c1", 1, true), "소리는 뺐다고 알린다");
        assert_eq!(t.raw_input, Some(json!({"path": "a"})));
        assert!(update(&json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "audio", "data": "x", "mimeType": "audio/wav"}})).is_none());
        assert!(update(&json!({"sessionUpdate": "새것"})).is_none());
        assert!(update(&json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "x"}})).is_none(), "사용자 글은 부르는 쪽이 가른다");
    }

    #[test]
    fn tokens_are_the_growth_since_the_last_turn() {
        let apart = Usage::of(&json!({"totalTokens": 135, "inputTokens": 100, "outputTokens": 20, "thoughtTokens": 5, "cachedReadTokens": 10})).unwrap();
        assert_eq!(apart, Usage { input: 100, output: 25, cache_read: 10, cache_write: 0 });
        let inside = Usage::of(&json!({"totalTokens": 120, "inputTokens": 100, "outputTokens": 20, "thoughtTokens": 5, "cachedReadTokens": 10})).unwrap();
        assert_eq!(inside, Usage { input: 90, output: 20, cache_read: 10, cache_write: 0 }, "입력에 캐시가, 출력에 생각이 든다");
        let mixed = Usage::of(&json!({"totalTokens": 125, "inputTokens": 100, "outputTokens": 20, "thoughtTokens": 5, "cachedReadTokens": 10})).unwrap();
        assert_eq!(mixed, Usage { input: 90, output: 25, cache_read: 10, cache_write: 0 }, "캐시만 든다: 생각을 잃지 않는다");
        let later = Usage { input: 150, output: 40, cache_read: 10, cache_write: 3 };
        assert_eq!(later.since(apart), Usage { input: 50, output: 15, cache_read: 0, cache_write: 3 });
        assert_eq!(apart.since(later), apart, "줄었으면 다시 센 것");
        assert_eq!(Usage::of(&json!({"totalTokens": 3})), None);
    }

    #[test]
    fn grouped_options_and_models() {
        let o = config_options(&json!([
            {"id": "m", "category": "model", "type": "select", "currentValue": "b", "options": [{"group": "g", "name": "G", "options": [{"value": "a", "name": "A"}]}, {"value": "b"}]},
            {"id": "t", "category": "thought_level", "type": "select", "currentValue": "low", "options": [{"value": "low", "name": "Low"}]},
            {"id": "x", "type": "boolean", "currentValue": true}]));
        assert_eq!(o.len(), 2, "고르기가 아닌 것은 두지 않는다");
        let m = models(&o, &[], &[]);
        assert_eq!(m.iter().map(|x| (x.value.as_str(), x.display_name.as_deref(), x.supports_effort)).collect::<Vec<_>>(), [("a", Some("A"), None), ("b", None, Some(true))]);
        assert_eq!(m[1].effort_levels, ["low"]);
    }

    #[test]
    fn allowing_once_comes_first() {
        let o = |id: &str, kind: &str| json!({"optionId": id, "name": id, "kind": kind});
        let p = permission("r".into(), &json!({"toolCall": {"toolCallId": "c"}, "options": [
            o("always-cmd", "allow_always"), o("always-dir", "allow_always"), o("never", "reject_always"), o("once", "allow_once"), o("no", "reject_once")]}))
        .unwrap();
        assert_eq!(p.options.iter().map(|o| o.option_id.as_str()).collect::<Vec<_>>(), ["once", "always-cmd", "always-dir", "no", "never"]);
    }

    #[test]
    fn error_text_keeps_the_agents_words() {
        assert_eq!(error_text(&json!({"code": -32000, "message": "Authentication required"})), "Authentication required");
        assert_eq!(error_text(&json!({"message": "Internal error", "data": "까닭"})), "Internal error: 까닭");
        assert_eq!(error_text(&json!({"message": "Bad", "data": {"field": "x"}})), r#"Bad: {"field":"x"}"#);
    }
}
