# fixtures

## `claude/`: Claude Code stream-json 녹화

- 무엇: 코어가 `claude`와 주고받은 줄 전부. 한 줄에 `{"ts", "dir", "msg"}` 하나 (`dir`: `meta` 실행 명령, `in` 코어 → claude, `out` claude → 코어)
- 언제·무엇으로: 2026-10-31, Claude Code 2.1.316, 구독 로그인 (P0 0단계 스파이크, `porchr-meta/p0/fixtures/claude`)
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
| `control_initialize.jsonl` | 질문 없이 제어 요청만: `initialize`(명령·모델 목록), `mcp_status`(0.5초엔 비어 있고 2.6초엔 다 붙음). **계정 정보는 가렸다** (2026-11-02). 가짜 claude는 `initialize`에 이 녹화의 답(명령 88개)으로 답한다 (2026-11-04, F5) |

2026-11-02 녹화는 Claude Code 2.1.316이고 (P1 단계 1의 두 녹화는 porchr 코어의 `raw.jsonl`을 가린 것), 경로·계정·이메일을 가렸고, 스트리밍 도구 입력 조각(`input_json_delta`)은 비웠다 (완성된 입력은 `assistant` 메시지에 있다).
