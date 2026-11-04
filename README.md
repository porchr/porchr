# porchr — 오케스트레이션 코어

> 초안 (2026-10-31). 설계 근거: `../porchr-meta/docs/env-overhaul-plan.md` 2·4장

UI 없이 돌아가는 서버. 여러 회사의 코딩 에이전트 CLI를 실행하고, 이벤트를 모아 저장하고, 에이전트끼리 일을 주고받게 한다. 화면은 UI 클라이언트(`porchr-ui`)나 `porchr attach`가 맡는다.

**저장소 구성 (2026-11-02, ADR-0011):** 이 저장소에는 코어 소스(`proto`·`client` crate 포함)만 둔다. 설치는 `porchr` 하나로 하고, 이 저장소의 설치 스크립트가 `porchr-ui`와 기본 플러그인(`porchr-nvim`)까지 깐다.

## 하는 것

- **에이전트 실행 (세션마다 모드 선택)**
  - native: 코어가 쥔 PTY에서 공식 TUI를 그대로 실행한다. `porchr attach`로 원래 화면을 본다
  - structured: 헤드리스 데이터 모드(stream-json, `grok agent stdio`, ACP)로 실행한다. 메시지를 데이터로 받는다
  - 같은 세션 id로 다시 띄워 모드를 바꾼다
- **공통 형식:** CLI마다 어댑터를 둬서 ACP `session/update` 기반의 형식으로 맞춘다
- **이벤트 저장소:** 세션마다 공통 형식의 이벤트를 저장한다. 대화 검색, 자동완성 사전, 세션 복원이 이 위에서 동작한다
- **맥락 보드 (ADR-0020):** 세션마다 `board.md` 하나 (결정·정할 것·할 일·메모). 에이전트는 porchr MCP 도구로 고치고, 사람은 UI나 nvim으로 고친다. `porchr board <세션>`
  - **사용자 칸 (ADR-0021):** 기본 넷 뒤에 칸을 더한다. 이 세션만이면 board.md에 `## 위험` 제목(보드 창 `A`, RPC `board.section_add`), 모든 세션이면 설정 파일 `[board] sections = [{ name = "요구사항", desc = "사용자가 요구한 기능·조건" }]` (코어를 다시 띄우지 않아도 1초쯤 뒤 보인다). `desc`가 Claude에게 언제 쓰는 칸인지 알려 준다. Claude는 사용자 칸에 적지만 칸을 만들지는 않는다
- **에이전트 간 전달:** 코어의 도구를 MCP 서버로 에이전트에게 노출한다
- **상태 감지:** 훅 보고, OSC 7501, 화면 규칙, PTY 활동을 합쳐서 판단한다
- **UI에 보내기:** 제어는 JSON, 화면 프레임은 바이너리, 한 연결에서 여러 요청, 이벤트는 순번으로 이어받는다

## 하지 않는 것

- 화면 그리기 (→ `porchr-ui`)
- LLM API 직접 호출, 로그인 토큰 다루기

## 남은 결정

- ~~구현 언어~~ → Rust (ADR-0006)
- ~~UI 쪽 통신~~ → JSON-RPC 유지, Rust 타입에서 JSON Schema 생성, 버전 규칙 (ADR-0012, 2026-11-02)
- PTY 호스팅: herdr에서 PTY·에뮬레이터 층만 가져오기(추천) / herdr 전체 fork / tmux 백엔드

## 참고

- herdr (Apache-2.0): 서버가 PTY 소유, libghostty-vt, 상태 감지 규칙, 공개 JSON Schema API
- Orca (MIT): run/task/dispatch/메시지/게이트 데이터 모델
- ACP (Agent Client Protocol, Apache-2.0)
- Toad (AGPL-3.0): 통합 화면 설계만 참고. 코드는 가져오지 않는다
