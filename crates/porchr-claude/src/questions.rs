//! `AskUserQuestion` ↔ ACP elicitation (form 모드). 녹화: `fixtures/claude/ask_user_question.jsonl`.
//!
//! - 들어오는 것: `can_use_tool`, 입력 `questions[{question, header, options[{label, description}], multiSelect,
//!   kind?(choice|text|number), description?, placeholder?, min?, max?, step?, defaultValue?, unit?}]` (Claude Code 2.1.316)
//! - 질문마다 속성 하나 (`q1`, `q2`…). 고르기는 `string`+`oneOf`, 여러 개 고르기는 `array`+`anyOf`, 글은 `string`, 수는 `number`.
//!   Claude Code는 목록에 없는 답(직접 쓰기)과 건너뛰기를 받는다 → `_meta.porchr.allowOther`, `required`는 비운다
//! - 답: 허용 + `updatedInput.answers = {질문 글: 답}`. 여러 개 고른 답은 ", "로 잇는다 (Claude Code가 그 모양을 풀어 본다)

use porchr_proto::{
    ElicitationMode, ElicitationProperty, ElicitationRequest, ElicitationSchema, ElicitationSchemaType, ElicitationValue, EnumOption,
    MultiSelectProperty, NumberProperty, StringProperty, TitledMultiSelectItems,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

/// 질문 입력 → 질문 이벤트와 어댑터 자료 (`{input, keys: {q1: 질문 글}}`). 질문이 없으면 None
pub fn elicitation(request_id: &str, tool_call_id: &str, input: &Value) -> Option<(ElicitationRequest, Value)> {
    let questions = input["questions"].as_array().filter(|q| !q.is_empty())?;
    let mut properties = BTreeMap::new();
    let mut keys = Map::new();
    for (i, q) in questions.iter().enumerate() {
        let key = format!("q{}", i + 1);
        let question = s(q, "question").unwrap_or("").to_string();
        keys.insert(key.clone(), json!(question));
        let title = s(q, "header").map(String::from);
        let description = Some(question);
        let mut porchr = Map::new();
        if let Some(d) = s(q, "description") {
            porchr.insert("hint".into(), json!(d));
        }
        let options: Vec<EnumOption> = q["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|o| {
                let label = s(o, "label")?.to_string();
                Some(EnumOption { value: label.clone(), title: label, description: s(o, "description").filter(|d| !d.is_empty()).map(String::from) })
            })
            .collect();
        let prop = match s(q, "kind").unwrap_or("choice") {
            "text" => {
                if let Some(p) = s(q, "placeholder") {
                    porchr.insert("placeholder".into(), json!(p));
                }
                ElicitationProperty::String(StringProperty { title, description, meta: meta(porchr), ..Default::default() })
            }
            "number" => {
                for k in ["step", "unit"] {
                    if let Some(v) = q.get(k).filter(|v| !v.is_null()) {
                        porchr.insert(k.into(), v.clone());
                    }
                }
                ElicitationProperty::Number(NumberProperty {
                    title,
                    description,
                    minimum: q["min"].as_f64(),
                    maximum: q["max"].as_f64(),
                    default: q["defaultValue"].as_f64(),
                    meta: meta(porchr),
                })
            }
            _ => {
                porchr.insert("allowOther".into(), json!(true));
                if q["multiSelect"].as_bool().unwrap_or(false) {
                    ElicitationProperty::Array(MultiSelectProperty {
                        title,
                        description,
                        items: TitledMultiSelectItems { any_of: options },
                        min_items: None,
                        max_items: None,
                        meta: meta(porchr),
                    })
                } else {
                    ElicitationProperty::String(StringProperty { title, description, one_of: Some(options), meta: meta(porchr), ..Default::default() })
                }
            }
        };
        properties.insert(key, prop);
    }
    let first = s(&questions[0], "question").unwrap_or("").to_string();
    let message = if questions.len() == 1 { first } else { t!("claude.more_questions", first = first, n = questions.len() - 1).into_owned() };
    let request = ElicitationRequest {
        request_id: request_id.to_string(),
        mode: ElicitationMode::Form,
        tool_call_id: Some(tool_call_id.to_string()),
        message,
        requested_schema: ElicitationSchema { type_: ElicitationSchemaType::Object, title: None, description: None, properties, required: vec![] },
        meta: Some(json!({"claude": {"toolName": "AskUserQuestion"}})),
    };
    Some((request, json!({"input": input, "keys": keys})))
}

fn meta(porchr: Map<String, Value>) -> Option<Value> {
    (!porchr.is_empty()).then(|| json!({"porchr": porchr}))
}

/// 답 → claude에 보낼 허용 답. 건너뛴 질문은 `answers`에 넣지 않는다
pub fn allow_with_answers(agent_data: &Value, content: &BTreeMap<String, ElicitationValue>) -> Value {
    let mut input = agent_data.get("input").cloned().unwrap_or_else(|| json!({}));
    let keys = &agent_data["keys"];
    let mut answers = Map::new();
    for (key, value) in content {
        let Some(question) = keys.get(key).and_then(Value::as_str) else { continue };
        answers.insert(question.to_string(), json!(value.display()));
    }
    if let Some(o) = input.as_object_mut() {
        o.insert("answers".into(), Value::Object(answers));
    }
    json!({"behavior": "allow", "updatedInput": input})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> Value {
        json!({"questions": [
            {"question": "좋아하는 색은?", "header": "색상", "options": [{"label": "빨강", "description": "빨간색"}, {"label": "파랑", "description": ""}], "multiSelect": false},
            {"question": "무엇을 켤까?", "header": "기능", "options": [{"label": "a", "description": "A"}, {"label": "b", "description": "B"}], "multiSelect": true},
            {"question": "이름은?", "header": "이름", "kind": "text", "placeholder": "홍길동"},
            {"question": "몇 개?", "header": "개수", "kind": "number", "min": 1, "max": 10, "unit": "개"}
        ]})
    }

    #[test]
    fn questions_become_form_properties_in_order() {
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        let (r, data) = elicitation("r1", "t1", &input()).unwrap();
        let p = &r.requested_schema.properties;
        assert_eq!(p.keys().collect::<Vec<_>>(), vec!["q1", "q2", "q3", "q4"]);
        assert!(matches!(&p["q1"], ElicitationProperty::String(sp) if sp.one_of.as_ref().map(Vec::len) == Some(2)));
        assert_eq!(p["q1"].options()[1].description, None, "빈 설명은 뺀다");
        assert!(p["q1"].allows_other());
        assert!(matches!(&p["q2"], ElicitationProperty::Array(a) if a.items.any_of.len() == 2));
        assert!(matches!(&p["q3"], ElicitationProperty::String(sp) if sp.one_of.is_none()));
        assert!(matches!(&p["q4"], ElicitationProperty::Number(n) if n.minimum == Some(1.0) && n.maximum == Some(10.0)));
        assert_eq!(p["q1"].title(), Some("색상"));
        assert_eq!(p["q1"].description(), Some("좋아하는 색은?"));
        assert!(r.requested_schema.required.is_empty(), "건너뛸 수 있다");
        assert_eq!(r.message, "좋아하는 색은? (외 질문 3개)");
        assert_eq!(data["keys"]["q2"], "무엇을 켤까?");
    }

    #[test]
    fn answers_go_back_keyed_by_question_text() {
        let (_, data) = elicitation("r1", "t1", &input()).unwrap();
        let mut c = BTreeMap::new();
        c.insert("q1".to_string(), ElicitationValue::String("빨강".into()));
        c.insert("q2".to_string(), ElicitationValue::StringArray(vec!["a".into(), "b".into()]));
        c.insert("q4".to_string(), ElicitationValue::Number(3.0));
        let r = allow_with_answers(&data, &c);
        assert_eq!(r["behavior"], "allow");
        let a = &r["updatedInput"]["answers"];
        assert_eq!(a["좋아하는 색은?"], "빨강");
        assert_eq!(a["무엇을 켤까?"], "a, b");
        assert_eq!(a["몇 개?"], "3");
        assert!(a.get("이름은?").is_none(), "건너뛴 질문은 없다");
        assert_eq!(r["updatedInput"]["questions"].as_array().map(Vec::len), Some(4), "원래 입력은 그대로");
    }
}
