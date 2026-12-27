//! 시험에서 같이 쓰는 이벤트 견본. 종류마다 하나 이상, 선택 필드를 되도록 채운다.

use porchr_proto::*;
use serde_json::json;

pub fn bodies() -> Vec<EventBody> {
    vec![
        EventBody::UserMessageChunk(ContentChunk::text("README를 요약해줘", None)),
        EventBody::AgentMessageChunk(ContentChunk::text("안녕", Some("msg_1".into()))),
        EventBody::AgentThoughtChunk(ContentChunk::text("생각", Some("msg_1".into()))),
        // 서브에이전트 안쪽 글: 부모 도구 호출 id
        EventBody::AgentMessageChunk(ContentChunk {
            content: ContentBlock::text("두 파일이 있다"),
            message_id: Some("msg_2".into()),
            meta: Some(json!({"porchr": {"parentToolCallId": "toolu_9"}})),
        }),
        EventBody::ToolCall(ToolCall {
            tool_call_id: "toolu_1".into(),
            title: "Edit src/main.rs".into(),
            name: Some("Edit".into()),
            kind: Some(ToolKind::Edit),
            status: Some(ToolCallStatus::Pending),
            content: vec![ToolCallContent::Diff(Diff { path: "/w/src/main.rs".into(), old_text: Some("a".into()), new_text: "b".into() })],
            locations: vec![ToolCallLocation { path: "/w/src/main.rs".into(), line: Some(3) }],
            raw_input: Some(json!({"file_path": "/w/src/main.rs", "old_string": "a", "new_string": "b"})),
            raw_output: None,
            meta: Some(json!({"claude": {"toolName": "Edit"}})),
        }),
        EventBody::ToolCallUpdate(ToolCallUpdate {
            tool_call_id: "toolu_1".into(),
            status: Some(ToolCallStatus::Completed),
            content: Some(vec![ToolCallContent::Content { content: ContentBlock::text("ok") }]),
            ..Default::default()
        }),
        // 그림 결과와 모르는 조각(원래 JSON은 rawOutput)
        EventBody::ToolCallUpdate(ToolCallUpdate {
            tool_call_id: "toolu_3".into(),
            status: Some(ToolCallStatus::Completed),
            content: Some(vec![ToolCallContent::Content {
                content: ContentBlock::Image(ImageContent { data: "iVBORw0KGgo=".into(), mime_type: "image/png".into(), uri: None }),
            }]),
            raw_output: Some(json!([{"type": "image", "source": {"type": "base64", "data": "iVBORw0KGgo=", "media_type": "image/png"}}, {"type": "tool_reference", "tool_name": "WebFetch"}])),
            ..Default::default()
        }),
        EventBody::Plan(Plan {
            entries: vec![PlanEntry { content: "시험 쓰기".into(), priority: PlanEntryPriority::Medium, status: PlanEntryStatus::InProgress }],
        }),
        EventBody::AvailableCommandsUpdate(AvailableCommandsUpdate {
            available_commands: vec![
                AvailableCommand {
                    name: "compact".into(),
                    description: "Free up context".into(),
                    input: Some(AvailableCommandInput { hint: "<optional custom summarization instructions>".into() }),
                    meta: None,
                },
                AvailableCommand::named("clear").with_aliases(vec!["reset".into(), "new".into()]),
            ],
        }),
        EventBody::UsageUpdate(UsageUpdate { used: 24038, size: 1_000_000, cost: Some(Cost { amount: 0.08, currency: "USD".into() }) }),
        EventBody::SessionState(SessionStatePatch {
            state: Some(SessionState::Running),
            mcp_servers: Some(vec![McpServerStatus { name: "claude.ai Google Drive".into(), status: "pending".into() }]),
            ..Default::default()
        }),
        // 백그라운드 작업·effort: Claude Code 2.1.319 기록의 모양
        EventBody::SessionState(SessionStatePatch {
            background_tasks: Some(vec![
                BackgroundTask {
                    task_id: "a0887eaf14ffcf937".into(),
                    task_type: "local_agent".into(),
                    description: Some("Pre-merge review of i18n branch".into()),
                    subagent_type: Some("general-purpose".into()),
                    parent_task_id: None,
                    tool_call_id: Some("toolu_01BvgmKvSzQpqa5KyoxWB9dS".into()),
                    progress: Some(TaskProgress {
                        description: Some("Running Show the previous commit's i18n setup".into()),
                        tool_uses: Some(2),
                        total_tokens: Some(44866),
                        duration_ms: Some(12158),
                        last_tool_name: Some("Bash".into()),
                    }),
                },
                BackgroundTask {
                    task_id: "bi0af82bv".into(),
                    task_type: "local_bash".into(),
                    description: Some("Build core and run fake-claude end-to-end test".into()),
                    subagent_type: None,
                    parent_task_id: Some("a0887eaf14ffcf937".into()),
                    tool_call_id: None,
                    progress: None,
                },
            ]),
            effort: Some(AppliedEffort { level: Some("xhigh".into()) }),
            ..Default::default()
        }),
        // effort를 보내지 않는다 (effort가 없는 모델 등): level이 null
        EventBody::SessionState(SessionStatePatch { background_tasks: Some(vec![]), effort: Some(AppliedEffort { level: None }), ..Default::default() }),
        EventBody::PermissionRequest(PermissionRequest {
            request_id: "r1".into(),
            tool_call: ToolCallUpdate {
                tool_call_id: "toolu_2".into(),
                title: Some("Write target.txt".into()),
                name: Some("Write".into()),
                kind: Some(ToolKind::Edit),
                raw_input: Some(json!({"file_path": "/w/target.txt", "content": "allowed"})),
                ..Default::default()
            },
            options: vec![
                PermissionOption { option_id: "allow".into(), name: "허용".into(), kind: PermissionOptionKind::AllowOnce },
                PermissionOption { option_id: "allow_session".into(), name: "이번 세션 동안 허용".into(), kind: PermissionOptionKind::AllowAlways },
                PermissionOption { option_id: "reject".into(), name: "거절".into(), kind: PermissionOptionKind::RejectOnce },
            ],
            meta: Some(json!({"claude": {"permissionSuggestions": [{"type": "setMode", "mode": "acceptEdits", "destination": "session"}]}})),
        }),
        EventBody::PermissionResolved(PermissionResolved {
            request_id: "r1".into(),
            decision: Decision::Allow,
            option_id: Some("allow".into()),
            by: "porchr-ui".into(),
            message: None,
            sent_message: None,
            sent_after_turn: false,
        }),
        EventBody::PermissionResolved(PermissionResolved {
            request_id: "r2".into(),
            decision: Decision::Deny,
            option_id: Some("reject".into()),
            by: "porchr-ui".into(),
            message: None,
            sent_message: Some("사용자가 거절했다 (porchr)".into()),
            sent_after_turn: false,
        }),
        EventBody::ElicitationResolved(ElicitationResolved {
            request_id: "q1".into(),
            action: ElicitationAction::Decline,
            content: None,
            by: "porchr-ui".into(),
            message: None,
            sent_message: Some("사용자가 질문에 답하지 않았다 (porchr)".into()),
        }),
        EventBody::TurnEnded(TurnEnded {
            stop_reason: "end_turn".into(),
            is_error: false,
            num_turns: Some(1),
            cost_estimate_usd: Some(0.05),
            errors: Some(vec!["[ede_diagnostic] 예".into()]),
            usage_limit: true,
            tokens: Some(TurnTokens {
                models: vec![ModelTokens {
                    model: "claude-opus-5-5".into(),
                    input_tokens: 2,
                    output_tokens: 37,
                    cache_read_tokens: 15207,
                    cache_write_tokens: 11143,
                    cost_usd: Some(0.0929334),
                }],
                main_loop_only: false,
            }),
        }),
        EventBody::AgentOutput(AgentOutput {
            kind: AgentOutputKind::TaskNotification,
            source: "system/task_notification".into(),
            text: Some("Background command \"Wait 5 seconds\" completed (exit code 0)".into()),
            raw: json!({"type": "system", "subtype": "task_notification", "status": "completed"}),
            meta: None,
        }),
        EventBody::AgentLaunch(AgentLaunch {
            agent: "claude".into(),
            command: "claude".into(),
            resume: false,
            args: vec![
                LaunchArgs { group: "run".into(), args: vec!["-p".into(), "--verbose".into()], origin: None },
                LaunchArgs { group: "permission_mode".into(), args: vec!["--permission-mode".into(), "auto".into()], origin: Some(ValueOrigin::Setup) },
                LaunchArgs { group: "session".into(), args: vec!["--session-id".into(), "7bb9427d".into()], origin: None },
            ],
            env_removed: vec!["ANTHROPIC_API_KEY".into(), "CLAUDECODE".into()],
            env_passed: vec!["ANTHROPIC_BASE_URL".into()],
            env_set: vec!["GROK_AUTO_PERMISSION_MODE=0".into()],
            mcp_servers: vec![LaunchMcpServer {
                name: "porchr".into(),
                command: "/usr/local/bin/porchr".into(),
                args: vec!["mcp".into()],
                instructions: Some("porchr sessions: …".into()),
                tools: vec![LaunchMcpTool {
                    name: "session_list".into(),
                    description: "porchr 세션 목록".into(),
                    input_schema: Some(json!({"type": "object", "properties": {}})),
                }],
                allowed_tools: vec!["session_list".into()],
            }],
            control_requests: vec!["initialize".into(), "mcp_status".into()],
            porchr_version: Some("0.1.0".into()),
            launch_id: Some("5d1c0b8e-6f3a-4c2d-9e7b-1a2b3c4d5e6f".into()),
            cleared_from: None,
        }),
        // `/clear`로 갈린 세션: 앞 세션 끝과 새 세션 맨 앞
        EventBody::SessionCleared(SessionCleared { cleared_from: None, cleared_to: Some("5cc15978-2144-4a8d-bf4f-51561fa43bf9".into()), trigger: Some("clear".into()) }),
        EventBody::SessionCleared(SessionCleared { cleared_from: Some("0195a2ae-4af5-4544-8295-dd4f2c97f8a8".into()), cleared_to: None, trigger: Some("clear".into()) }),
        EventBody::PromptSuggestion(PromptSuggestion { suggestion: "시험도 돌려 줘".into() }),
        EventBody::RateLimit(RateLimit { status: Some("allowed".into()), five_hour: Some(0.04), seven_day: Some(0.09), resets_at: Some(1793457600), ..Default::default() }),
        // 한도 창마다
        EventBody::RateLimit(RateLimit {
            status: Some("allowed".into()),
            five_hour: Some(0.09),
            seven_day: Some(0.22),
            resets_at: Some(1794733800),
            windows: vec![
                RateWindow { name: "five_hour".into(), utilization: Some(0.09), resets_at: Some(1794733800), status: Some("allowed".into()) },
                RateWindow { name: "seven_day".into(), utilization: Some(0.22), resets_at: Some(1795021200), status: Some("allowed".into()) },
            ],
            limit_type: Some("five_hour".into()),
            overage_status: Some("rejected".into()),
            overage_disabled_reason: Some("org_level_disabled_until".into()),
            using_overage: Some(false),
        }),
        // 멈춘 턴을 되감았다 (porchr#27)
        EventBody::TurnRewound(TurnRewound { prompt_seq: 41, text: "기억할 낱말은 파인애플".into() }),
        // 고를 수 있는 모델 (Claude `initialize` 답의 `models[]`)
        EventBody::AvailableModels(AvailableModels {
            models: vec![
                AgentModel {
                    value: "default".into(),
                    display_name: Some("Default (recommended)".into()),
                    description: Some("Opus 5.5 · Best for everyday, complex tasks".into()),
                    resolved_model: Some("claude-opus-5-5".into()),
                    supports_effort: Some(true),
                    effort_levels: vec!["low".into(), "medium".into(), "high".into(), "xhigh".into(), "max".into()],
                },
                AgentModel {
                    value: "sonnet[1m]".into(),
                    display_name: Some("Sonnet (1M context)".into()),
                    description: None,
                    resolved_model: None,
                    supports_effort: None,
                    effort_levels: vec![],
                },
            ],
            login: Some(true),
        }),
        // spec을 바꿨다: 턴 중이라 턴 끝에, 보낸 뒤 effort가 잘렸다, 거절해 되돌렸다
        EventBody::AgentSpec(AgentSpecChanged {
            phase: SpecPhase::Requested,
            spec: SpecValues { model: Some("opus".into()), effort: Some("max".into()), permission_mode: None },
            previous: Some(SpecValues { model: Some("sonnet".into()), effort: None, permission_mode: None }),
            by: Some("porchr-ui".into()),
            delivery: Some(SpecDelivery::TurnEnd),
            reported: None,
            model_differs: false,
            effort_differs: false,
            failed: vec![],
            error: None,
        }),
        EventBody::AgentSpec(AgentSpecChanged {
            phase: SpecPhase::Applied,
            spec: SpecValues { model: Some("opus".into()), effort: Some("max".into()), permission_mode: None },
            previous: None,
            by: None,
            delivery: None,
            reported: Some(SpecValues { model: Some("claude-opus-5-5".into()), effort: Some("high".into()), permission_mode: None }),
            model_differs: false,
            effort_differs: true,
            failed: vec![],
            error: None,
        }),
        EventBody::AgentSpec(AgentSpecChanged {
            phase: SpecPhase::Rejected,
            spec: SpecValues { model: Some("sonnet".into()), effort: None, permission_mode: None },
            previous: None,
            by: None,
            delivery: None,
            reported: None,
            model_differs: false,
            effort_differs: false,
            failed: vec!["model".into()],
            error: Some("Unknown model: nope".into()),
        }),
        EventBody::error("에이전트를 띄우지 못했다"),
    ]
}

#[allow(dead_code)]
pub fn event(body: EventBody) -> Event {
    Event { seq: 1, session_id: "7bb9427d-d7a9-444c-a556-3013df2a249c".into(), ts: 1, body }
}
