# fixtures

## `claude/`: Claude Code stream-json 녹화

- 무엇: 코어가 `claude`와 주고받은 줄 전부. 한 줄에 `{"ts", "dir", "msg"}` 하나 (`dir`: `meta` 실행 명령, `in` 코어 → claude, `out` claude → 코어)
- 언제·무엇으로: 2026-10-31, Claude Code 2.1.316, 구독 로그인 (P0 0단계 스파이크, 비공개 프로토타입의 `p0/fixtures/claude`)
- **가린 것:** 로컬 경로를 `/work/sandbox`(작업 폴더), `/Users/user`(홈)로 바꿨다. 세션 id는 무작위 UUID라 그대로 뒀다
- 쓰는 곳: `porchr-claude`의 변환 시험, 가짜 claude(녹화를 다시 내는 시험용 CLI)
- **Claude Code가 새 버전으로 바뀌면 다시 녹화하고 시험을 돌린다** (출력 형식이 바뀌면 어댑터가 깨진다, 계획 11장 위험 1)

| 파일 | 장면 |
|---|---|
| `multiturn.jsonl` | 짧은 답 두 턴 (기억 확인) |
| `interrupt.jsonl` | 긴 답 도중 중단 → 다음 턴 |
| `permission_stdio.jsonl` | 권한 요청 두 번 (허용, 거절) |
| `permission_host_only.jsonl` | 설정이 막은 도구 |
| `resume.jsonl` | 이어가기 |
| `ask_user_question.jsonl` | `AskUserQuestion`: `can_use_tool`로 오고, 허용 + `updatedInput.answers`로 답한다 (2026-11-02, `manual` 모드) |
| `exit_plan_mode.jsonl` | plan 모드: 계획 파일을 쓰고 `ExitPlanMode`(`can_use_tool`, 입력 `plan`·`planFilePath`) → 허용 → Write 권한 요청 (2026-11-02) |
| `allow_session.jsonl` | 첫 Write에 `updatedPermissions`(setMode acceptEdits, session)로 답하면 둘째 Write는 묻지 않는다 (2026-11-02, `manual` 모드) |
| `slash_commands.jsonl` | stream-json 입력으로 슬래시 명령: `/context`(모델 호출 없음), `/compact`(`compact_boundary`) (2026-11-02) |
| `allow_session_bash.jsonl` | Bash `touch`의 제안이 셋(규칙 localSettings, 폴더, setMode acceptEdits). 규칙·폴더만 세션 범위로 답하면 둘째 `touch`는 묻지 않고 권한 모드는 default 그대로 (2026-11-02, P1 단계 1) |
| `ask_two_questions.jsonl` | `AskUserQuestion` 질문 둘(하나 고르기 + 여러 개 고르기). 여러 개 고른 답은 `"사과, 귤"`로 보냈고 claude가 "Your questions have been answered"로 받았다 (2026-11-02, P1 단계 1) |
| `markdown.jsonl` | 도구 없이 Markdown 답 하나 (제목, 굵게·인라인 코드, 목록, 번호 목록, rust 코드 블록, 표, 인용). 스트리밍 조각 경계 그대로 (2026-11-02, P1 단계 2) |
| `subagent_image.jsonl` | **Claude Code 2.1.318** (2026-11-06, 철학 갭 고치기-1). Agent 도구(Explore)가 비동기로 돈다: 서브에이전트의 assistant·user 메시지는 흘려 보내지 않고 `parent_tool_use_id`·`agent_id`를 붙여 완성된 메시지로만 온다. 끝나면 `task_notification`(handback). 같은 턴에 `Read dot.png` → 도구 결과에 `image` 조각(base64) |
| `control_initialize.jsonl` | 질문 없이 제어 요청만: `initialize`(명령·모델 목록), `mcp_status`(0.5초엔 비어 있고 2.6초엔 다 붙음). **계정 정보는 가렸다** (2026-11-02). 가짜 claude는 `initialize`에 이 녹화의 답(명령 88개)으로 답한다 (2026-11-04, F5) |
| `control_usage.jsonl` | **Claude Code 2.1.327** (2026-11-19, 로드맵 U-g). 질문 전에 제어 요청 `get_context_usage {detail: "summary"}`와 `get_usage {skip_behaviors: true}`. **가렸다:** `get_context_usage` 답은 맨 위 값과 칸 셋만 남겼다(메모리 파일 경로·MCP 도구·스킬·격자는 이 컴퓨터의 것), `get_usage` 답은 쓴 비율·풀리는 때·나눔 비율을 바꿨다 (모양·칸 이름은 그대로) |

2026-11-02 녹화는 Claude Code 2.1.316이고 (P1 단계 1의 두 녹화는 porchr 코어의 `raw.jsonl`을 가린 것), 경로·계정·이메일을 가렸고, 스트리밍 도구 입력 조각(`input_json_delta`)은 비웠다 (완성된 입력은 `assistant` 메시지에 있다).

2026-11-06 녹화(`subagent_image.jsonl`)는 Claude Code 2.1.318이고, 같은 방법으로 가렸다 (작업 폴더 → `/work/sandbox`, 임시 폴더 → `/tmp/claude/…`, 홈 → `/Users/user`). 녹음 하나만 새로 했고 옛 녹화는 다시 하지 않았다.

## 녹음 전부 돌리기 (ADR-0023)

`porchr-claude`의 `every_recorded_line_is_an_event_or_listed`가 이 폴더의 녹화를 모두 돌려, claude가 낸 줄이 모두 이벤트가 되거나 예외 목록(`normalize.rs` `is_listed`)에 드는지 본다. 사용자 기록도 돌리려면:

```
PORCHR_TEST_SESSIONS_DIR=~/.local/state/porchr/sessions cargo test -p porchr-claude every_recorded_line -- --nocapture
```
