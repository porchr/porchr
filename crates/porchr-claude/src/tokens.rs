//! 턴마다의 토큰 (porchr#28): Claude Code가 턴 끝(`result`)에 알린 그 턴의 몫을 [`TurnTokens`]로 바꾼다. 실시간 변환(`normalize.rs`)과
//! 토큰 합을 모르던 코어가 쓴 세션을 원본에서 다시 세는 것([`RawTokenCounter`])이 같은 셈([`TurnTokenCounter`])을 쓴다.
//!
//! - `result.model_usage_since_last_result` (Claude Code 2.1.327~): 그 프로세스의 앞 `result` 뒤 늘어난 몫, 모델마다. 서브에이전트·다른 모델의
//!   몫과 앞 턴 끝 뒤에 쓴 몫(다음 질문 추천 등)도 든다. 이어 가거나(`--resume`) fork해 띄운 프로세스의 첫 `result`도 그 턴의 몫뿐이다
//!   (앞 대화의 누적은 `modelUsage`에만 든다). `/clear` 턴의 `result`는 앞 대화 쪽 몫(앞 턴 끝 뒤에 쓴 것)을, 그 뒤 첫 `result`는 새
//!   대화의 그 턴 몫을 싣는다. 멈춘 턴의 `result`도 멈출 때까지 쓴 몫을 싣는다 (Claude Code 2.1.330까지의 원본 기록으로 맞대 보았다)
//! - 그 칸이 없는 옛 판: `result.usage`(그 턴의 본 고리 몫)를 그 턴에 답한 본 에이전트의 모델(없으면 지금 모델)에, 비용 없이,
//!   `mainLoopOnly`
//! - 둘 다 없거나 모두 0이면 그 턴은 세지 않는다 (로컬 명령의 턴, 멈춘 턴의 0)

use porchr_core::adapter::RawTokens;
use porchr_proto::store::RunHeader;
use porchr_proto::{ModelTokens, TurnTokens};
use serde::de::{Deserializer, IgnoredAny, MapAccess, Visitor};
use serde::Deserialize;
use serde_json::{Map, Value};

/// 그 턴의 몫을 알리는 칸
const SINCE: &str = "model_usage_since_last_result";

/// 프로세스 하나의 출력을 차례로 보며 턴마다의 토큰을 낸다. 프로세스마다 새로
#[derive(Debug, Default)]
pub(crate) struct TurnTokenCounter {
    /// 이번 턴에 답한 본 에이전트의 모델 (마지막 답, `<synthetic>`은 빼고). 턴 끝에 비운다
    turn_model: Option<String>,
    /// 지금 모델: 마지막 `init`의 모델이나 본 에이전트의 마지막 답의 모델
    now_model: Option<String>,
}

impl TurnTokenCounter {
    /// `system/init`의 모델
    pub(crate) fn init(&mut self, model: Option<&str>) {
        if let Some(m) = model.filter(|m| !m.is_empty()) {
            self.now_model = Some(m.to_string());
        }
    }

    /// 본 에이전트(서브에이전트 밖)의 답의 모델
    pub(crate) fn answer(&mut self, model: Option<&str>) {
        if let Some(m) = model.filter(|m| !m.is_empty() && *m != "<synthetic>") {
            self.turn_model = Some(m.to_string());
            self.now_model = Some(m.to_string());
        }
    }

    /// 턴 끝(`result`): 그 턴의 몫. `order`는 그 줄의 [`SINCE`] 칸 이름의 차례 ([`since_order`]: 읽은 `Value`는 이름 차례로 다시 늘어놓는다)
    pub(crate) fn result(&mut self, v: &Value, order: Option<&[String]>) -> Option<TurnTokens> {
        let turn_model = self.turn_model.take();
        if let Some(since) = v.get(SINCE) {
            // 칸이 있으면 그것만 본다 (비었으면 그 턴은 몫이 없다: 옛 판처럼 usage로 가지 않는다)
            let models = since.as_object().map(|o| since_models(o, order)).unwrap_or_default();
            return (!models.is_empty()).then_some(TurnTokens { models, main_loop_only: false });
        }
        let u = v.get("usage")?;
        let m = ModelTokens {
            model: turn_model.or_else(|| self.now_model.clone()).unwrap_or_else(|| "?".into()),
            input_tokens: count(u, "input_tokens"),
            output_tokens: count(u, "output_tokens"),
            cache_read_tokens: count(u, "cache_read_input_tokens"),
            cache_write_tokens: count(u, "cache_creation_input_tokens"),
            cost_usd: None,
        };
        (!is_zero(&m)).then(|| TurnTokens { models: vec![m], main_loop_only: true })
    }
}

fn count(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

fn is_zero(m: &ModelTokens) -> bool {
    m.input_tokens == 0 && m.output_tokens == 0 && m.cache_read_tokens == 0 && m.cache_write_tokens == 0 && m.cost_usd.is_none_or(|c| c == 0.0)
}

/// [`SINCE`] 칸의 모델마다 (준 차례: `order`에 든 것 먼저, 그 밖은 뒤에). 모두 0인 모델은 뺀다
fn since_models(o: &Map<String, Value>, order: Option<&[String]>) -> Vec<ModelTokens> {
    let mut names: Vec<&str> = order.unwrap_or_default().iter().map(String::as_str).filter(|n| o.contains_key(*n)).collect();
    for k in o.keys() {
        if !names.contains(&k.as_str()) {
            names.push(k);
        }
    }
    names
        .into_iter()
        .map(|name| {
            let u = &o[name];
            ModelTokens {
                model: name.to_string(),
                input_tokens: count(u, "inputTokens"),
                output_tokens: count(u, "outputTokens"),
                cache_read_tokens: count(u, "cacheReadInputTokens"),
                cache_write_tokens: count(u, "cacheCreationInputTokens"),
                cost_usd: u.get("costUSD").and_then(Value::as_f64),
            }
        })
        .filter(|m| !is_zero(m))
        .collect()
}

/// 받은 줄 그대로에서 [`SINCE`] 칸의 모델 이름을 준 차례대로 (그 칸이 없거나 읽지 못하면 없다)
pub(crate) fn since_order(line: &str) -> Option<Vec<String>> {
    #[derive(Deserialize)]
    struct Line {
        #[serde(default)]
        model_usage_since_last_result: Option<Keys>,
    }
    struct Keys(Vec<String>);
    impl<'de> Deserialize<'de> for Keys {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct V;
            impl<'de> Visitor<'de> for V {
                type Value = Keys;
                fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                    f.write_str("모델마다의 표")
                }
                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Keys, A::Error> {
                    let mut keys = vec![];
                    while let Some((k, IgnoredAny)) = map.next_entry::<String, IgnoredAny>()? {
                        keys.push(k);
                    }
                    Ok(Keys(keys))
                }
            }
            d.deserialize_map(V)
        }
    }
    serde_json::from_str::<Line>(line).ok()?.model_usage_since_last_result.map(|k| k.0)
}

/// 원본에서 다시 센다 ([`RawTokens`], 코어가 토큰 합을 모르던 세션을 채울 때): 표준 출력 줄을 차례로 받아 실시간 변환과 같은 셈으로.
/// 큰 원본도 빨리: 그 낱말이 든 줄만 읽고(띄어쓰기와 상관없게 값만 찾는다), 턴 끝 줄 밖은 모델 칸만 읽는다
#[derive(Debug, Default)]
pub struct RawTokenCounter {
    counter: TurnTokenCounter,
}

impl RawTokens for RawTokenCounter {
    fn run(&mut self, header: &RunHeader) {
        // `/clear`로 넘어온 실행은 같은 프로세스가 잇는다 (지금 모델을 둔다)
        if header.cleared_from.is_none() {
            self.counter = TurnTokenCounter::default();
        }
    }

    fn out(&mut self, msg: &str) -> Option<TurnTokens> {
        #[derive(Deserialize)]
        struct Head {
            #[serde(rename = "type")]
            kind: Option<String>,
            subtype: Option<String>,
            model: Option<String>,
            parent_tool_use_id: Option<String>,
            message: Option<Message>,
        }
        #[derive(Deserialize)]
        struct Message {
            model: Option<String>,
        }
        if msg.contains(r#""result""#) {
            let v: Value = serde_json::from_str(msg).ok()?;
            if v.get("type").and_then(Value::as_str) == Some("result") {
                return self.counter.result(&v, since_order(msg).as_deref());
            }
        }
        if !(msg.contains(r#""assistant""#) || msg.contains(r#""init""#)) {
            return None;
        }
        let h: Head = serde_json::from_str(msg).ok()?;
        match (h.kind.as_deref(), h.subtype.as_deref()) {
            (Some("system"), Some("init")) => self.counter.init(h.model.as_deref()),
            (Some("assistant"), _) if h.parent_tool_use_id.is_none() => self.counter.answer(h.message.as_ref().and_then(|m| m.model.as_deref())),
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tokens(model: &str, i: u64, o: u64, r: u64, w: u64, cost: Option<f64>) -> ModelTokens {
        ModelTokens { model: model.into(), input_tokens: i, output_tokens: o, cache_read_tokens: r, cache_write_tokens: w, cost_usd: cost }
    }

    #[test]
    fn since_wins_and_keeps_the_given_order() {
        let line = r#"{"type":"result","usage":{"input_tokens":9},"model_usage_since_last_result":{"claude-opus-5-5":{"inputTokens":1,"outputTokens":2,"cacheReadInputTokens":3,"cacheCreationInputTokens":4,"costUSD":0.5},"claude-haiku-5-5":{"inputTokens":5,"outputTokens":6,"costUSD":0.01},"claude-sonnet-5-5":{"inputTokens":0,"outputTokens":0,"costUSD":0}}}"#;
        let v: Value = serde_json::from_str(line).unwrap();
        let mut c = TurnTokenCounter::default();
        let t = c.result(&v, since_order(line).as_deref()).unwrap();
        assert!(!t.main_loop_only);
        assert_eq!(
            t.models,
            vec![tokens("claude-opus-5-5", 1, 2, 3, 4, Some(0.5)), tokens("claude-haiku-5-5", 5, 6, 0, 0, Some(0.01))],
            "준 차례, 모두 0인 모델은 뺀다"
        );
        // 차례는 받은 줄에서 읽은 것이 이긴다 (보통 빌드의 `Value`는 이름 차례로 늘어놓는다. 시험 빌드는 dev 의존이 serde_json
        // `preserve_order`를 켜서 받은 차례다), 차례에 없는 이름은 뒤에
        let order = ["claude-haiku-5-5".to_string()];
        let t = c.result(&v, Some(&order)).unwrap();
        assert_eq!(t.models.iter().map(|m| m.model.as_str()).collect::<Vec<_>>(), ["claude-haiku-5-5", "claude-opus-5-5"]);
    }

    #[test]
    fn empty_since_is_no_tokens_even_with_usage() {
        let mut c = TurnTokenCounter::default();
        c.answer(Some("claude-opus-5-5"));
        let v = json!({"type": "result", "usage": {"input_tokens": 3}, SINCE: {}});
        assert_eq!(c.result(&v, None), None, "칸이 비었으면 그 턴은 몫이 없다");
        assert_eq!(c.result(&json!({"type": "result"}), None), None, "둘 다 없다");
        assert_eq!(c.result(&json!({"type": "result", "usage": {"input_tokens": 0, "output_tokens": 0}}), None), None, "옛 판의 0 (로컬 명령)");
    }

    #[test]
    fn old_cli_counts_usage_for_the_turn_model() {
        let mut c = TurnTokenCounter::default();
        c.init(Some("claude-haiku-5-5"));
        c.answer(Some("<synthetic>"));
        c.answer(Some("claude-sonnet-5-5"));
        let v = json!({"type": "result", "usage": {"input_tokens": 2, "output_tokens": 4, "cache_read_input_tokens": 13416, "cache_creation_input_tokens": 10620}});
        let t = c.result(&v, None).unwrap();
        assert_eq!(t, TurnTokens { models: vec![tokens("claude-sonnet-5-5", 2, 4, 13416, 10620, None)], main_loop_only: true }, "그 턴에 답한 모델, 비용 없이");
        // 다음 턴에 답이 없으면 지금 모델 (마지막 답의 모델), 칸이 빠졌으면 0
        let t = c.result(&json!({"type": "result", "usage": {"output_tokens": 7}}), None).unwrap();
        assert_eq!(t.models, vec![tokens("claude-sonnet-5-5", 0, 7, 0, 0, None)]);
        let mut c = TurnTokenCounter::default();
        c.init(Some("claude-haiku-5-5"));
        assert_eq!(c.result(&json!({"type": "result", "usage": {"output_tokens": 1}}), None).unwrap().models[0].model, "claude-haiku-5-5", "답이 없으면 init의 모델");
    }

    #[test]
    fn since_order_reads_only_that_field() {
        assert_eq!(since_order(r#"{"modelUsage":{"b":{}},"model_usage_since_last_result":{"z":{"x":[1,{"y":2}]},"a":{}}}"#), Some(vec!["z".into(), "a".into()]));
        assert_eq!(since_order(r#"{"type":"result"}"#), None);
        assert_eq!(since_order(r#"{"model_usage_since_last_result":null}"#), None);
        assert_eq!(since_order("not json"), None);
    }

    #[test]
    fn raw_counter_follows_the_turn_model_and_resets_per_run() {
        let mut r = RawTokenCounter::default();
        let run = RunHeader::new(1, "0.1.0", "claude", "0.1.0");
        r.run(&run);
        assert_eq!(r.out(r#"{"type":"system","subtype":"init","model":"claude-opus-5-5"}"#), None);
        assert_eq!(r.out(r#"{"type":"assistant","message":{"model":"claude-haiku-5-5"},"parent_tool_use_id":"toolu_1"}"#), None, "서브에이전트의 답은 본 고리가 아니다");
        let old = r#"{"type":"result","usage":{"input_tokens":1,"output_tokens":2}}"#;
        assert_eq!(r.out(old).unwrap().models[0].model, "claude-opus-5-5");
        assert_eq!(r.out(r#"{"type":"assistant","message":{"model":"claude-sonnet-5-5"},"parent_tool_use_id":null}"#), None);
        assert_eq!(r.out(old).unwrap().models[0].model, "claude-sonnet-5-5");
        // `/clear`로 넘어온 실행은 같은 프로세스: 지금 모델을 둔다. 새로 띄운 실행은 처음부터
        r.run(&RunHeader { cleared_from: Some("a".into()), ..run.clone() });
        assert_eq!(r.out(old).unwrap().models[0].model, "claude-sonnet-5-5");
        r.run(&run);
        assert_eq!(r.out(old).unwrap().models[0].model, "?");
        assert_eq!(r.out(r#"{"type":"user","tool_use_result":{"result":"x"},"message":{"content":"\"type\":\"result\""}}"#), None, "턴 끝 줄이 아니다");
        // 띄어 쓴 줄도 (가짜 claude·녹음)
        assert_eq!(r.out(r#"{"type": "assistant", "message": {"model": "claude-haiku-5-5"}, "parent_tool_use_id": null}"#), None);
        assert_eq!(r.out(r#"{"type": "result", "usage": {"output_tokens": 1}}"#).unwrap().models[0].model, "claude-haiku-5-5");
    }
}
