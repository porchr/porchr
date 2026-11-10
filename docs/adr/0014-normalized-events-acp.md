# 0014. 공통 이벤트: ACP v1 모양을 따르고, 타입은 porchr가 가지며, 원본을 같이 저장한다

- 상태: **확정** (2026-11-02 사용자 결정. 0003(제안)을 보강해서 대체한다)

## 맥락
- ADR-0003은 공통 이벤트를 ACP `session/update` 모양으로 두자고 제안했다. 근거 하나는 "Grok이 원래 ACP라 어댑터가 작다"였는데, Grok이 0.1.0에서 빠졌다 (ADR-0010)
- 이벤트 모양이 공개 계약이 됐다. 프로토콜(ADR-0012)로 다른 UI에, 플러그인 API(`porchr.on(event_kind, fn)`, ADR-0007)로 플러그인 제작자에게 나간다. 나중에 바꾸면 UI·저장소·플러그인이 다 바뀐다
- ACP가 2026년에 자랐다: Rust·TS SDK 1.0, 레지스트리, 메시지 id, `usage_update`, 세션 설정 옵션, `session/resume`, elicitation이 v1에서 안정됐다. v2는 초안이다 (2026-07-20). 조사는 `post-p0-review.md` 7장 4번
- P0에서 Claude stream-json → ACP 모양 변환을 이미 짰다 (`p0/crates/core/src/normalize.rs`, 표는 `p0-prototype.md` 6장)

## 결정
- **봉투:** ADR-0003 그대로. `{seq, session_id, ts, kind, payload}`. seq는 세션마다 1부터 늘고 2^53을 넘지 않는다
- **모양:** `kind`와 `payload`는 **ACP v1** `session/update`를 따른다 (`agent_message_chunk`, `agent_thought_chunk`, `user_message_chunk`, `tool_call`, `tool_call_update`, `plan` 등). v2는 안정되면 따라간다
- **2026년에 안정된 것을 반영한다:** 메시지 id(조각을 메시지로 묶기), `usage_update`(문맥 사용량·비용), 세션 설정 옵션(모델·모드·추론 수준), `available_commands_update`(슬래시 명령)
- **F1(`AskUserQuestion`·`ExitPlanMode`):** 녹화해 보고 ACP elicitation 모양에 맞출지, 권한 요청으로 둘지 정한다
- **porchr 확장:** ACP에 없는 것은 확장 종류로 둔다. `permission_request`·`permission_resolved`(이벤트 + 응답 메서드. 붙어 있는 UI가 모두 보고 아무나 답한다), `turn_ended`, `session_state`, `error`, 5시간·7일 사용률. Claude에만 있는 정보(`permission_suggestions` 등)는 확장 필드에 담는다
- **타입:** `porchr` 저장소의 `proto` crate에 porchr 타입으로 둔다. ACP Rust SDK 타입을 공개 계약에 그대로 쓰지 않는다. 시험에서 ACP SDK(개발 의존)로 우리 이벤트가 ACP 모양과 맞는지 확인한다
- **원본:** 각 CLI의 원본을 같이 저장한다 (ADR-0013). UI에는 기본으로 보내지 않는다

## 근거
- **벤더 중립:** 다른 에이전트(ACP 레지스트리의 에이전트들)를 붙일 때 어댑터가 거의 통과만 한다. 공개 계약을 다시 짤 필요가 없다
- **ACP의 성장:** Claude 고유 기능(질문, 모델 바꾸기, 슬래시 명령, 사용량) 대부분을 ACP 모양으로 담을 수 있어서 porchr 확장이 줄어든다
- **나중의 길:** porchr가 ACP 서버가 되어 Zed·JetBrains가 porchr에 붙거나, ACP 에이전트를 직접 부리기 쉽다
- 변환은 P0에서 이미 짰다
- 타입을 우리가 가지면 ACP SDK의 버전 변경이 곧 우리 프로토콜 버전 변경이 되지 않는다 (`post-p0-review.md` 3장: 바꿀 수도 있는 의존은 가장자리에 둔다)

## 버린 대안
- Claude에 가까운 porchr 자체 모양: 0.1.0에는 가장 단순하지만, 다른 에이전트를 붙일 때 공개 계약을 다시 짜야 하고 벤더 중립 목표와 어긋난다
- 정규화하지 않고 Claude 원본을 UI로: UI와 플러그인이 Claude 형식에 묶이고, Claude 버전이 바뀔 때마다 깨진다 (계획 11장 위험 1)
- ACP 메시지를 그대로 쓰기 (ADR-0003에서 버림): 여러 UI, 권한 공유, seq를 담을 곳이 없다
- ACP Rust SDK 타입을 공개 계약에 그대로 쓰기: SDK 버전이 바뀔 때마다 우리 프로토콜 버전이 바뀐다

## 결과
- ACP에 없는 Claude 정보는 확장으로 두어서 두 겹이 된다
- ACP가 바뀌면 따라간다. v2가 안정되면 옮기는 일이 생긴다
- Claude 변환 코드를 계속 유지한다 (Claude 버전마다 녹화한 원본으로 시험한다)
- 이 의존(ACP)을 바꾸면 고칠 곳은 어댑터와 그 시험이다

## 추가 (2026-11-02, P1 단계 1): 사용자에게 묻기
- 에이전트의 질문(Claude `AskUserQuestion`)은 ACP v1 `elicitation/create`(form 모드) 모양의 porchr 이벤트 `elicitation_request`·`elicitation_resolved`로 낸다. 답은 `session.elicitation.respond`. 권한 요청처럼 여러 UI가 보고 아무나 답한다
- 계획 승인(Claude `ExitPlanMode`)은 권한 요청으로 둔다 (승인 / 승인하고 편집은 묻지 않기 / 거절)
- 근거와 실제 claude 확인: `p1-plan.md` 13장

## 다시 볼 때
- ACP v2가 안정될 때
- 다른 에이전트를 붙일 때 맞지 않는 종류가 나오면
