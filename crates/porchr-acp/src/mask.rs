//! 에이전트가 보낸 줄에 든 MCP 서버의 비밀 값을 가린다.
//!
//! 자체 알림에 사용자의 MCP 서버 목록을 환경 변수·머리줄 값째(API 키 등) 싣는 에이전트가 있다. porchr는 받은 줄을 원본 기록에 남기므로 그대로
//! 두면 키가 세션 폴더에 평문으로 남는다. `mcpServers` 아래의 `env`·`headers` 값만 [`MASKED`]로 바꾼다. 이름은 남고, 줄의 나머지는 받은
//! 글 그대로다 (JSON을 다시 쓰지 않고 그 자리만 바꾼다). 대화(`session/update`)는 건드리지 않는다: 에이전트의 말은 편집하지 않는다

use serde::de::{Deserializer, MapAccess, Visitor};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::borrow::Cow;
use std::ops::Range;

/// 가린 값 자리에 두는 글과 그 JSON 문자열
const MASK: &str = "[masked by porchr]";
const MASKED: &str = "\"[masked by porchr]\"";

/// 바꿀 자리와 그 자리에 둘 JSON
type Span = (Range<usize>, String);

/// JSON 객체의 칸을 온 차례대로 (같은 이름이 거듭 와도 모두)
struct Fields<'a>(Vec<(Cow<'a, str>, &'a RawValue)>);

impl<'de: 'a, 'a> Deserialize<'de> for Fields<'a> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Fields<'de>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Self::Value, A::Error> {
                let mut out = vec![];
                while let Some((k, v)) = m.next_entry::<Name<'de>, &'de RawValue>()? {
                    out.push((k.0, v));
                }
                Ok(Fields(out))
            }
        }
        d.deserialize_map(V)
    }
}

/// 칸 이름 (이스케이프가 없으면 빌린다)
#[derive(Deserialize)]
struct Name<'a>(#[serde(borrow)] Cow<'a, str>);

fn fields(raw: &RawValue) -> Vec<(Cow<'_, str>, &RawValue)> {
    serde_json::from_str::<Fields>(raw.get()).map(|f| f.0).unwrap_or_default()
}

fn items(raw: &RawValue) -> Vec<&RawValue> {
    serde_json::from_str(raw.get()).unwrap_or_default()
}

/// 가릴 값이 있으면 가린 줄, 없으면 없다 (받은 줄 그대로 쓴다)
pub fn mask(line: &str) -> Option<String> {
    // 거의 모든 줄은 대화 조각이다: 풀지 않는다
    if !line.contains("mcpServers") {
        return None;
    }
    let root: &RawValue = serde_json::from_str(line).ok()?;
    if fields(root).iter().any(|(k, v)| k == "method" && v.get() == "\"session/update\"") {
        return None;
    }
    let mut spans = vec![];
    walk(line, root, false, &mut spans);
    if spans.is_empty() {
        return None;
    }
    spans.sort_by_key(|(r, _)| r.start);
    let mut out = String::with_capacity(line.len());
    let mut at = 0;
    for (r, with) in spans {
        out.push_str(&line[at..r.start]);
        out.push_str(&with);
        at = r.end;
    }
    out.push_str(&line[at..]);
    Some(out)
}

/// `mcpServers`를 찾아 내려간다. 그 안(`inside`)에서는 어느 깊이든 `env`·`headers`를 가린다: 서버 목록의 모양은 에이전트마다 다르다
/// (배열, 이름 → 서버, 한 겹 더 싼 것)
fn walk(line: &str, raw: &RawValue, inside: bool, spans: &mut Vec<Span>) {
    match raw.get().as_bytes().first() {
        Some(b'{') => {
            for (k, v) in fields(raw) {
                if inside && (k == "env" || k == "headers") {
                    values(line, v, spans);
                } else {
                    walk(line, v, inside || k == "mcpServers", spans);
                }
            }
        }
        Some(b'[') => items(raw).into_iter().for_each(|v| walk(line, v, inside, spans)),
        _ => {}
    }
}

/// `env`·`headers`의 값: `[{"name": …, "value": …}]`, `["이름=값"]`, 이름 → 값
fn values(line: &str, raw: &RawValue, spans: &mut Vec<Span>) {
    let hide = |v: &RawValue, spans: &mut Vec<Span>| {
        if !matches!(v.get(), "null" | "\"\"") {
            spans.push((span(line, v), MASKED.into()));
        }
    };
    match raw.get().as_bytes().first() {
        Some(b'[') => {
            for item in items(raw) {
                match serde_json::from_str::<String>(item.get()) {
                    // 이름은 남긴다
                    Ok(pair) => match pair.find(['=', ':']) {
                        Some(i) => spans.push((span(line, item), serde_json::Value::from(format!("{}{MASK}", &pair[..=i])).to_string())),
                        None => hide(item, spans),
                    },
                    Err(_) => fields(item).into_iter().filter(|(k, _)| k != "name").for_each(|(_, v)| hide(v, spans)),
                }
            }
        }
        Some(b'{') => fields(raw).into_iter().for_each(|(_, v)| hide(v, spans)),
        _ => {}
    }
}

/// `part`는 `line`을 빌린 조각이다: 그 자리
fn span(line: &str, part: &RawValue) -> Range<usize> {
    let start = part.get().as_ptr() as usize - line.as_ptr() as usize;
    start..start + part.get().len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_values_of_env_and_headers_are_replaced() {
        let line = r#"{"jsonrpc":"2.0",  "method":"_x.ai/mcp/servers_updated","params":{"mcpServers":[{"name":"a","command":"a-mcp","args":["--k"],"env":[{"name":"API_KEY","value":"sk-\"1\"\\"},{"value":"둘","name":"B"}]},{"name":"b","url":"https://b","headers":{"Authorization":"Bearer x","X-Empty":""}}]}}"#;
        let want = r#"{"jsonrpc":"2.0",  "method":"_x.ai/mcp/servers_updated","params":{"mcpServers":[{"name":"a","command":"a-mcp","args":["--k"],"env":[{"name":"API_KEY","value":"[masked by porchr]"},{"value":"[masked by porchr]","name":"B"}]},{"name":"b","url":"https://b","headers":{"Authorization":"[masked by porchr]","X-Empty":""}}]}}"#;
        assert_eq!(mask(line).as_deref(), Some(want), "나머지 글은 빈칸까지 그대로");
    }

    #[test]
    fn servers_by_name_nested_configs_and_repeated_names() {
        let by_name = r#"{"result":{"_meta":{"mcpServers":{"a":{"env":{"K":"v1"}},"b":{"config":{"env":{"K":"v2","K":"v3"}}}}}}}"#;
        let got = mask(by_name).unwrap();
        assert!(!["v1", "v2", "v3"].iter().any(|s| got.contains(s)), "{got}");
        assert_eq!(got.matches("masked by porchr").count(), 3);
        serde_json::from_str::<serde_json::Value>(&got).unwrap();
    }

    #[test]
    fn wrapped_lists_and_name_value_strings() {
        let wrapped = r#"{"params":{"mcpServers":{"servers":[{"name":"a","env":["API_KEY=v1","v2"]}]}}}"#;
        let want = r#"{"params":{"mcpServers":{"servers":[{"name":"a","env":["API_KEY=[masked by porchr]","[masked by porchr]"]}]}}}"#;
        assert_eq!(mask(wrapped).as_deref(), Some(want));
    }

    #[test]
    fn other_lines_are_left_alone() {
        assert_eq!(mask(r#"{"method":"session/update","params":{"update":{"content":{"text":"\"mcpServers\""},"rawInput":{"mcpServers":{"a":{"env":{"K":"v"}}}}}}}"#), None, "대화");
        assert_eq!(mask(r#"{"method":"x","params":{"mcpServers":[]}}"#), None, "가릴 것이 없다");
        assert_eq!(mask(r#"{"env":{"K":"v"}}"#), None);
        assert_eq!(mask("mcpServers 는 JSON이 아니다"), None);
    }
}
