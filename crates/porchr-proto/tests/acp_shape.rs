//! ACP v1 모양 확인 (ADR-0014). 우리 이벤트를 ACP SDK 타입으로 읽고 다시 써서, 우리 JSON과 같은지 본다.
//! 필드 이름이 틀리면 ACP SDK가 그 필드를 버리므로 다시 쓴 JSON이 달라져서 잡힌다.

mod samples;
use agent_client_protocol_schema::v1 as acp;
use porchr_proto::*;
use serde_json::{json, Value};

/// null과 빈 배열을 지우고 비교한다 (선택 필드를 쓰는 방식이 서로 달라도 같다고 본다)
fn strip(v: Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.into_iter()
                .filter(|(_, v)| !v.is_null() && v.as_array().is_none_or(|a| !a.is_empty()))
                .map(|(k, v)| (k, strip(v)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.into_iter().map(strip).collect()),
        other => other,
    }
}

#[test]
fn acp_kinds_match_acp_v1_session_update() {
    let mut checked = 0;
    for body in samples::bodies().into_iter().filter(EventBody::is_acp) {
        let ours = serde_json::to_value(&body).unwrap();
        let mut update = ours["payload"].as_object().unwrap().clone();
        update.insert("sessionUpdate".into(), ours["kind"].clone());
        // ACP `ToolCall.status`는 기본값이 pending이라 ACP SDK가 다시 쓸 때 뺀다. 뜻은 같다
        if body.kind() == "tool_call" && update.get("status") == Some(&json!("pending")) {
            update.remove("status");
        }
        let notification = json!({"sessionId": "s", "update": update});
        let parsed: acp::SessionNotification =
            serde_json::from_value(notification.clone()).unwrap_or_else(|e| panic!("{}: ACP가 못 읽는다: {e}\n{notification}", body.kind()));
        let back = serde_json::to_value(&parsed).unwrap();
        assert_eq!(strip(back), strip(notification), "{}: ACP 모양과 다르다", body.kind());
        checked += 1;
    }
    assert_eq!(checked, 10);
}

#[test]
fn permission_request_matches_acp_request_permission() {
    let Some(EventBody::PermissionRequest(p)) = samples::bodies().into_iter().find(|b| b.kind() == "permission_request") else {
        panic!("견본이 없다")
    };
    let mine = json!({"sessionId": "s", "toolCall": p.tool_call, "options": p.options});
    let parsed: acp::RequestPermissionRequest = serde_json::from_value(mine.clone()).expect("ACP가 못 읽는다");
    assert_eq!(strip(serde_json::to_value(&parsed).unwrap()), strip(mine));
}
