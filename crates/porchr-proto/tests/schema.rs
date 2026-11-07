//! 공개 계약의 JSON Schema 스냅샷 (ADR-0012).
//!
//! - `schema/protocol.json`(프로토콜), `schema/raw.json`·`schema/session.json`(저장 형식, ADR-0031)과 지금 타입에서 뽑은 스키마가 같아야 한다
//! - 바꿨으면 `PORCHR_UPDATE_SCHEMA=1 cargo test -p porchr-proto --test schema`로 다시 쓴다
//! - 단, 무언가를 **지웠는데** 번호(`PROTOCOL_VERSION`, `store::RAW_FORMAT`, `store::SESSION_FORMAT`)가 그대로면 다시 쓰지 않고 실패한다 (버전 규칙)

use porchr_proto::{protocol_schema, store, PROTOCOL_VERSION};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::PathBuf;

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

/// 스냅샷 하나를 본다. `version_key`는 스냅샷 안의 형식 번호 자리, `version`은 지금 번호
fn check_snapshot(file: &str, now: Value, version_key: &str, version: u32, version_name: &str) {
    let text = serde_json::to_string_pretty(&now).unwrap() + "\n";
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../schema").join(file);
    let old_text = std::fs::read_to_string(&path).unwrap_or_default();
    if old_text == text {
        return;
    }
    if !old_text.is_empty() {
        let old: Value = serde_json::from_str(&old_text).expect("스냅샷이 JSON이 아니다");
        let old_version = old[version_key].as_u64().unwrap_or(0) as u32;
        let (mut a, mut b) = (BTreeSet::new(), BTreeSet::new());
        paths(&old, String::new(), &mut a);
        paths(&now, String::new(), &mut b);
        let removed: Vec<&String> = a.difference(&b).collect();
        if !removed.is_empty() && old_version == version {
            panic!(
                "schema/{file}에서 지운 것이 있는데 {version_name}({version})이 그대로다. 지우지 말거나 번호를 올린다:\n{}",
                removed.iter().map(|s| format!("  - {s}")).collect::<Vec<_>>().join("\n")
            );
        }
    }
    if std::env::var_os("PORCHR_UPDATE_SCHEMA").is_some() {
        std::fs::write(&path, &text).unwrap();
        return;
    }
    panic!("schema/{file}이 지금 타입과 다르다. 의도한 변경이면 PORCHR_UPDATE_SCHEMA=1 cargo test -p porchr-proto --test schema");
}

#[test]
fn schema_snapshot_is_current() {
    check_snapshot("protocol.json", protocol_schema(), "protocolVersion", PROTOCOL_VERSION, "PROTOCOL_VERSION");
}

/// 저장 형식 (ADR-0031): 원본 줄과 session.json도 같은 규칙
#[test]
fn store_schema_snapshots_are_current() {
    check_snapshot("raw.json", store::raw_schema(), "rawFormat", store::RAW_FORMAT, "store::RAW_FORMAT");
    check_snapshot("session.json", store::session_schema(), "sessionFormat", store::SESSION_FORMAT, "store::SESSION_FORMAT");
}
