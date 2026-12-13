//! 줄 위의 모양: 봉투는 평평하고, 필드는 camelCase이고, 모르는 종류는 무시한다.

mod samples;
use porchr_proto::*;

#[test]
fn envelope_is_flat_camel_case() {
    let ev = samples::event(EventBody::AgentMessageChunk(ContentChunk::text("안녕", Some("m".into()))));
    let s = serde_json::to_string(&ev).unwrap();
    assert_eq!(
        s,
        r#"{"seq":1,"sessionId":"7bb9427d-d7a9-444c-a556-3013df2a249c","ts":1,"kind":"agent_message_chunk","payload":{"content":{"type":"text","text":"안녕"},"messageId":"m"}}"#
    );
}

#[test]
fn every_kind_roundtrips_and_names_match() {
    let bodies = samples::bodies();
    let mut kinds: Vec<&str> = bodies.iter().map(|b| b.kind()).collect();
    kinds.sort();
    kinds.dedup();
    assert_eq!(kinds.len(), 22, "종류마다 견본이 있어야 한다: {kinds:?}");
    for body in bodies {
        let ev = samples::event(body);
        let s = serde_json::to_string(&ev).unwrap();
        assert_eq!(serde_json::from_str::<Event>(&s).unwrap(), ev, "{s}");
        assert!(s.contains(&format!(r#""kind":"{}""#, ev.body.kind())), "{s}");
        // 클라이언트 쪽 길: RawEvent로 받고 typed()로 푼다
        let raw: RawEvent = serde_json::from_str(&s).unwrap();
        assert_eq!(raw.typed().as_ref(), Some(&ev));
    }
}

#[test]
fn unknown_kind_is_ignored_not_an_error() {
    let s = r#"{"seq":9,"sessionId":"s","ts":1,"kind":"from_the_future","payload":{"x":1}}"#;
    let raw: RawEvent = serde_json::from_str(s).unwrap();
    assert_eq!(raw.kind, "from_the_future");
    assert!(raw.typed().is_none());
}

#[test]
fn unknown_fields_are_ignored() {
    // 더 새 코어가 선택 필드를 더해도 옛 클라이언트가 읽는다
    let s = r#"{"seq":2,"sessionId":"s","ts":1,"kind":"turn_ended","payload":{"stopReason":"end_turn","isError":false,"newField":true}}"#;
    let raw: RawEvent = serde_json::from_str(s).unwrap();
    assert!(matches!(raw.typed().unwrap().body, EventBody::TurnEnded(_)));
}

#[test]
fn unknown_enum_values_keep_the_event() {
    // 더 새 코어가 새 도구 종류·상태·내용 종류를 보내도 이벤트를 통째로 버리지 않는다
    let s = r#"{"seq":3,"sessionId":"s","ts":1,"kind":"tool_call","payload":{"toolCallId":"t","title":"x","kind":"teleport","status":"paused","content":[{"type":"hologram","x":1},{"type":"content","content":{"type":"audio","data":"","mimeType":"audio/wav"}}]}}"#;
    let raw: RawEvent = serde_json::from_str(s).unwrap();
    let Some(Event { body: EventBody::ToolCall(t), .. }) = raw.typed() else { panic!("이벤트가 살아 있어야 한다") };
    assert_eq!(t.kind, Some(ToolKind::Unknown));
    assert_eq!(t.status, Some(ToolCallStatus::Unknown));
    assert_eq!(t.content[0], ToolCallContent::Unknown);
    assert_eq!(t.content[1], ToolCallContent::Content { content: ContentBlock::Unknown });
    let s = r#"{"seq":4,"sessionId":"s","ts":1,"kind":"session_state","payload":{"state":"hibernating"}}"#;
    let raw: RawEvent = serde_json::from_str(s).unwrap();
    assert!(matches!(raw.typed().unwrap().body, EventBody::SessionState(SessionStatePatch { state: Some(SessionState::Unknown), .. })));
}

/// `session.delete`: 옛 클라이언트의 `{sessionId}`는 "같이 지우기"로, `children`은 snake_case
#[test]
fn delete_params_read_old_session_ref() {
    let p: rpc::DeleteParams = serde_json::from_str(r#"{"sessionId":"abcd"}"#).unwrap();
    assert_eq!((p.session_id.as_str(), p.children.unwrap_or_default()), ("abcd", rpc::DeleteChildren::With));
    let p: rpc::DeleteParams = serde_json::from_str(r#"{"sessionId":"abcd","children":"orphan"}"#).unwrap();
    assert_eq!(p.children, Some(rpc::DeleteChildren::Orphan));
    assert!(serde_json::from_str::<rpc::DeleteParams>(r#"{"sessionId":"abcd","children":"later"}"#).is_err(), "모르는 값은 지우지 않는다");
    let r = rpc::DeleteResult { session_id: "a".into(), trash_path: "/t/a".into(), deleted_subs: vec![], promoted_subs: vec![] };
    assert_eq!(serde_json::to_string(&r).unwrap(), r#"{"sessionId":"a","trashPath":"/t/a"}"#, "sub가 없으면 옛 모양 그대로");
}

/// `session.cancel`: 옛 클라이언트의 `{sessionId}`는 되감지 않는 멈추기, `allowRewind`가 false면 보내지 않는다 (porchr#27)
#[test]
fn cancel_params_read_old_session_ref() {
    let p: rpc::CancelParams = serde_json::from_str(r#"{"sessionId":"abcd"}"#).unwrap();
    assert_eq!((p.session_id.as_str(), p.allow_rewind), ("abcd", false));
    let p: rpc::CancelParams = serde_json::from_str(r#"{"sessionId":"abcd","allowRewind":true}"#).unwrap();
    assert!(p.allow_rewind);
    let r = rpc::CancelParams { session_id: "a".into(), allow_rewind: false };
    assert_eq!(serde_json::to_string(&r).unwrap(), r#"{"sessionId":"a"}"#, "false면 옛 모양 그대로");
    let ev = r#"{"seq":9,"sessionId":"s","ts":1,"kind":"turn_rewound","payload":{"promptSeq":4,"text":"글"}}"#;
    let raw: RawEvent = serde_json::from_str(ev).unwrap();
    assert_eq!(raw.typed().unwrap().body, EventBody::TurnRewound(TurnRewound { prompt_seq: 4, text: "글".into() }));
}

/// `session.prompt`의 그림 (porchr#30): 없으면 옛 모양 그대로, 있으면 camelCase. 기록의 그림 조각은 `resource_link`
#[test]
fn prompt_params_images() {
    let p: rpc::PromptParams = serde_json::from_str(r#"{"sessionId":"abcd","text":"글"}"#).unwrap();
    assert!(p.images.is_empty());
    assert_eq!(serde_json::to_string(&p).unwrap(), r#"{"sessionId":"abcd","text":"글"}"#, "그림이 없으면 옛 모양 그대로");
    let p = rpc::PromptParams {
        session_id: "a".into(),
        text: "[Image #1] 무엇?".into(),
        images: vec![rpc::PromptImage { data: "iVBORw0KGgo=".into(), mime_type: "image/png".into(), name: Some("Image #1".into()) }],
    };
    assert_eq!(
        serde_json::to_string(&p).unwrap(),
        r#"{"sessionId":"a","text":"[Image #1] 무엇?","images":[{"data":"iVBORw0KGgo=","mimeType":"image/png","name":"Image #1"}]}"#
    );
    let ev = r#"{"seq":3,"sessionId":"s","ts":1,"kind":"user_message_chunk","payload":{"content":{"type":"resource_link","uri":"file:///state/sessions/s/images/1.png","name":"Image #1","mimeType":"image/png"}}}"#;
    let raw: RawEvent = serde_json::from_str(ev).unwrap();
    let EventBody::UserMessageChunk(c) = raw.typed().unwrap().body else { panic!("사용자 조각") };
    assert_eq!(
        c.content,
        ContentBlock::ResourceLink(ResourceLink { uri: "file:///state/sessions/s/images/1.png".into(), name: "Image #1".into(), mime_type: Some("image/png".into()) })
    );
    assert!(rpc::PROMPT_IMAGE_TYPES.contains(&"image/webp"));
}

/// 토큰 (porchr#28): 턴의 몫은 `turn_ended` `tokens`, 세션의 합은 `SessionInfo.tokens`. 칸 이름은 camelCase, 비용을 모르면·본 고리만이
/// 아니면 빠진다. 칸이 없는 옛 줄도 읽는다
#[test]
fn tokens_wire_shape() {
    let m = ModelTokens { model: "claude-opus-5-5".into(), input_tokens: 2, output_tokens: 4, cache_read_tokens: 13416, cache_write_tokens: 10620, cost_usd: None };
    assert_eq!(
        serde_json::to_string(&TurnTokens { models: vec![m.clone()], main_loop_only: true }).unwrap(),
        r#"{"models":[{"model":"claude-opus-5-5","inputTokens":2,"outputTokens":4,"cacheReadTokens":13416,"cacheWriteTokens":10620}],"mainLoopOnly":true}"#
    );
    let s = SessionTokens { turns: 2, models: vec![ModelTokens { cost_usd: Some(0.5), ..m }], main_loop_only: false };
    assert_eq!(
        serde_json::to_string(&s).unwrap(),
        r#"{"turns":2,"models":[{"model":"claude-opus-5-5","inputTokens":2,"outputTokens":4,"cacheReadTokens":13416,"cacheWriteTokens":10620,"costUsd":0.5}]}"#
    );
    let ev = r#"{"seq":9,"sessionId":"s","ts":1,"kind":"turn_ended","payload":{"stopReason":"end_turn","isError":false}}"#;
    let raw: RawEvent = serde_json::from_str(ev).unwrap();
    assert!(matches!(raw.typed().unwrap().body, EventBody::TurnEnded(TurnEnded { tokens: None, .. })), "옛 줄은 tokens 없이");
}

/// agent spec: 세션 칸은 비면 빠지고, `session.spec.set`은 바꿀 칸만, `session.create`의 모델·effort는 없으면 옛 모양 그대로
#[test]
fn agent_spec_shapes() {
    assert!(AgentSpec::default().is_empty());
    let spec = AgentSpec {
        model: Some("opus".into()),
        model_origin: Some(ValueOrigin::Session),
        effort: Some("high".into()),
        effort_origin: Some(ValueOrigin::Config),
        pending: true,
        model_differs: false,
        effort_differs: true,
    };
    assert_eq!(
        serde_json::to_value(&spec).unwrap(),
        serde_json::json!({"model": "opus", "modelOrigin": "session", "effort": "high", "effortOrigin": "config", "pending": true, "effortDiffers": true})
    );
    let p: rpc::SpecSetParams = serde_json::from_str(r#"{"sessionId":"abcd","effort":"max"}"#).unwrap();
    assert_eq!((p.model, p.effort.as_deref(), p.permission_mode), (None, Some("max"), None));
    let c = rpc::CreateParams { agent: "claude".into(), cwd: "/w".into(), permission_mode: None, parent_session_id: None, model: None, effort: None };
    assert_eq!(serde_json::to_string(&c).unwrap(), r#"{"agent":"claude","cwd":"/w"}"#, "모델·effort가 없으면 옛 모양 그대로");
    let ev = r#"{"seq":3,"sessionId":"s","ts":1,"kind":"agent_spec","payload":{"phase":"requested","spec":{"model":"opus"},"by":"porchr-ui","delivery":"turn_end"}}"#;
    let raw: RawEvent = serde_json::from_str(ev).unwrap();
    let EventBody::AgentSpec(c) = raw.typed().unwrap().body else { panic!("agent_spec") };
    assert_eq!((c.phase, c.spec.model.as_deref(), c.delivery), (SpecPhase::Requested, Some("opus"), Some(SpecDelivery::TurnEnd)));
    let ev = r#"{"seq":4,"sessionId":"s","ts":1,"kind":"agent_spec","payload":{"phase":"later","spec":{},"delivery":"someday"}}"#;
    let raw: RawEvent = serde_json::from_str(ev).unwrap();
    let EventBody::AgentSpec(c) = raw.typed().unwrap().body else { panic!("모르는 값은 Unknown으로") };
    assert_eq!((c.phase, c.delivery), (SpecPhase::Unknown, Some(SpecDelivery::Unknown)));
}

#[test]
fn rpc_error_data_is_optional() {
    // 옛 코어처럼 data가 없는 오류도 읽고, 없으면 쓰지 않는다
    let old: rpc::RpcError = serde_json::from_str(r#"{"code":1001,"message":"없다"}"#).unwrap();
    assert_eq!(old.data, None);
    assert_eq!(serde_json::to_string(&old).unwrap(), r#"{"code":1001,"message":"없다"}"#);
    let new = rpc::RpcError { code: 1016, message: "x".into(), data: Some(serde_json::json!({"kind": "parent_is_sub"})) };
    let s = serde_json::to_string(&new).unwrap();
    assert_eq!(s, r#"{"code":1016,"message":"x","data":{"kind":"parent_is_sub"}}"#);
    assert_eq!(serde_json::from_str::<rpc::RpcError>(&s).unwrap(), new);
}
