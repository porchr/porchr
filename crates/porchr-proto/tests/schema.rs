//! 공개 계약의 JSON Schema 스냅샷 (ADR-0012).
//!
//! - `schema/protocol.json`과 지금 타입에서 뽑은 스키마가 같아야 한다
//! - 바꿨으면 `PORCHR_UPDATE_SCHEMA=1 cargo test -p porchr-proto --test schema`로 다시 쓴다
//! - 단, 무언가를 **지웠는데** `PROTOCOL_VERSION`이 그대로면 다시 쓰지 않고 실패한다 (버전 규칙)

use porchr_proto::{protocol_schema, PROTOCOL_VERSION};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::PathBuf;

fn snapshot_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../schema/protocol.json")
}

/// 열거 값의 자리: `oneOf/0`, `anyOf/1` 같은 중간 경로를 뺀다
fn value_anchor(at: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let mut it = at.split('/').peekable();
    while let Some(p) = it.next() {
        if matches!(p, "oneOf" | "anyOf" | "allOf") {
            it.next(); // 번호
            continue;
        }
        parts.push(p);
    }
    parts.join("/")
}

/// 지우면 안 되는 것들의 경로: 정의 이름, 속성 이름, 열거 값, const 값
fn paths(v: &Value, at: String, out: &mut BTreeSet<String>) {
    match v {
        Value::Object(m) => {
            for (k, child) in m {
                match k.as_str() {
                    // 열거 값은 `enum: [...]`로 쓰든 `oneOf: [{const}]`로 쓰든 같은 값으로 본다
                    "const" => {
                        out.insert(format!("{}=value:{child}", value_anchor(&at)));
                    }
                    "enum" => {
                        for e in child.as_array().into_iter().flatten() {
                            out.insert(format!("{}=value:{e}", value_anchor(&at)));
                        }
                    }
                    "description" | "title" | "$schema" => {}
                    _ => {
                        let here = format!("{at}/{k}");
                        if at.ends_with("/properties") || at.ends_with("/$defs") || at.ends_with("/roots") {
                            out.insert(here.clone());
                        }
                        paths(child, here, out);
                    }
                }
            }
        }
        Value::Array(a) => {
            for (i, child) in a.iter().enumerate() {
                paths(child, format!("{at}/{i}"), out);
            }
        }
        _ => {}
    }
}

#[test]
fn schema_snapshot_is_current() {
    let now = protocol_schema();
    let text = serde_json::to_string_pretty(&now).unwrap() + "\n";
    let path = snapshot_path();
    let old_text = std::fs::read_to_string(&path).unwrap_or_default();
    if old_text == text {
        return;
    }
    if !old_text.is_empty() {
        let old: Value = serde_json::from_str(&old_text).expect("스냅샷이 JSON이 아니다");
        let old_version = old["protocolVersion"].as_u64().unwrap_or(0) as u32;
        let (mut a, mut b) = (BTreeSet::new(), BTreeSet::new());
        paths(&old, String::new(), &mut a);
        paths(&now, String::new(), &mut b);
        let removed: Vec<&String> = a.difference(&b).collect();
        if !removed.is_empty() && old_version == PROTOCOL_VERSION {
            panic!(
                "공개 계약에서 지운 것이 있는데 PROTOCOL_VERSION({PROTOCOL_VERSION})이 그대로다. 지우지 말거나 버전을 올린다:\n{}",
                removed.iter().map(|s| format!("  - {s}")).collect::<Vec<_>>().join("\n")
            );
        }
    }
    if std::env::var_os("PORCHR_UPDATE_SCHEMA").is_some() {
        std::fs::write(&path, &text).unwrap();
        return;
    }
    panic!("schema/protocol.json이 지금 타입과 다르다. 의도한 변경이면 PORCHR_UPDATE_SCHEMA=1 cargo test -p porchr-proto --test schema");
}
