# porchr — 오케스트레이션 코어

> 초안 (2026-10-31). 설계 근거: `../porchr-meta/docs/env-overhaul-plan.md` 2·4장

UI 없이 돌아가는 서버. 여러 회사의 코딩 에이전트 CLI를 실행하고, 이벤트를 모아 저장하고, 에이전트끼리 일을 주고받게 한다. 화면은 UI 클라이언트(`porchr-ui`)나 `porchr attach`가 맡는다.

**저장소 구성 (2026-11-02, ADR-0011):** 이 저장소에는 코어 소스(`proto`·`client` crate 포함)만 둔다. 설치는 `porchr` 하나로 하고, 이 저장소의 설치 스크립트가 `porchr-ui`와 기본 플러그인(`porchr-nvim`)까지 깐다.

## 설치 (ADR-0029)

> 0.1.0 전에는 저장소가 private이라 아래 주소에서 받을 수 없다. 지금은 `sh install/install.sh --from-source --source-dir <묶음 폴더>`로 깔거나 `install/package.sh`로 만든 묶음을 쓴다 (`README.dev.md` "릴리스")

- **설치 스크립트 (macOS arm64·x86_64):** `curl -fsSL https://github.com/porchr/porchr/releases/latest/download/install.sh | sh` (판을 고르려면 `| sh -s -- --version 0.1.0`)
  - `~/.local/bin/porchr`, `~/.local/bin/porchr-ui`, `~/.local/share/porchr/plugins/porchr-nvim/`에 깐다 (체크섬을 본다). 깐 것 목록은 `~/.local/share/porchr/install.toml`
  - 셸 설정 파일, `~/.config`, 기록은 건드리지 않는다. `~/.local/bin`이 PATH에 없으면 더할 줄을 보여 준다. 링크로 둔 것(개발 빌드를 이어 둔 `~/.local/bin/porchr` 등)은 건너뛴다
  - claude(Claude Code)는 깔지 않는다. 없으면 알린다 (PHILOSOPHY.md 7번)
  - **업그레이드:** 다시 돌린다. **돌고 있는 코어는 건드리지 않는다** (끄면 도는 턴이 끊긴다). 판이 다르면 설치 스크립트, `porchr status`, porchr-ui 에이전트 줄이 알린다. 도는 턴이 없을 때 `porchr stop` 하면 다음 `porchr ui`가 새 코어를 띄운다
  - **지우기:** `sh install.sh --uninstall` (`curl … | sh -s -- --uninstall`). 깐 것만 지운다. 기록(`~/.local/state/porchr`)과 설정(`~/.config/porchr`)은 남기고 그것까지 지우는 명령을 보여 준다. 코어가 돌고 있으면 지우지 않고 멈춘다
  - **소스에서 (Linux는 이것만):** `sh install.sh --from-source` (cargo·git, 세 저장소의 그 판 태그를 받아 `cargo build --release --locked`). `--source-dir <폴더>`는 나란히 둔 세 저장소를 그대로 빌드한다
  - Gatekeeper: curl·brew로 받은 파일에는 격리 표시(`com.apple.quarantine`)가 붙지 않아 서명 없이 돈다 (2026-11-07 이 Mac에서 확인. 새 계정 확인은 끝 점검). 브라우저로 받은 묶음은 격리 표시가 붙어 막힌다. 설치 스크립트를 쓴다
- **Homebrew:** `brew install porchr/tap/porchr`. formula 하나가 porchr·porchr-ui·porchr-nvim을 같이 깐다 (Homebrew 6부터 다른 사람의 tap은 이름을 대고 깐 formula만 믿어서, 기대는 formula를 두지 않았다. 2026-11-09). `brew upgrade porchr`도 도는 코어를 건드리지 않고, `brew uninstall porchr`도 기록과 설정을 남긴다. 짧은 이름 `brew install porchr`는 homebrew-core에 들어간 뒤다
- **시험한 Claude Code (ADR-0029 8번):** 2.1.319 (2026-11-07). 실행 중에는 버전을 검사하지 않는다. 릴리스마다 `install/releases.toml`의 `claude_code`와 릴리스 노트에 적는다
- 처음 켜면 새 세션의 권한 모드를 묻는다 (아래 "처음 실행 답")
- 기계가 읽는 상태: `porchr status --json` (`{porchr, core: {running, version, protocol, agents}, sessions, inTurn, socket, state}`, 설치 스크립트가 쓴다)

## 하는 것

- **에이전트 실행 (세션마다 모드 선택)**
  - native: 코어가 쥔 PTY에서 공식 TUI를 그대로 실행한다. `porchr attach`로 원래 화면을 본다
  - structured: 헤드리스 데이터 모드(stream-json, `grok agent stdio`, ACP)로 실행한다. 메시지를 데이터로 받는다
  - 같은 세션 id로 다시 띄워 모드를 바꾼다
- **공통 형식:** CLI마다 어댑터를 둬서 ACP `session/update` 기반의 형식으로 맞춘다
- **이벤트 저장소:** 세션마다 공통 형식의 이벤트를 저장한다. 대화 검색, 자동완성 사전, 세션 복원이 이 위에서 동작한다
- **맥락 보드 (ADR-0020):** 세션마다 `board.md` 하나 (결정·정할 것·할 일·메모). 에이전트는 porchr MCP 도구로 고치고, 사람은 UI나 nvim으로 고친다. `porchr board <세션>`
  - **사용자 칸 (ADR-0021):** 기본 넷 뒤에 칸을 더한다. 이 세션만이면 board.md에 `## 위험` 제목(보드 창 `A`, RPC `board.section_add`), 모든 세션이면 설정 파일 `[board] sections = [{ name = "요구사항", desc = "사용자가 요구한 기능·조건" }]` (코어를 다시 띄우지 않아도 1초쯤 뒤 보인다). `desc`가 Claude에게 언제 쓰는 칸인지 알려 준다. Claude는 사용자 칸에 적지만 칸을 만들지는 않는다
- **세션을 넘는 검색 (ADR-0026):** 질문·답·생각·도구 제목·질문 창(질문 + 고른 답)·보드 항목·에이전트 출력(`agent_output`, 턴 오류 글)을 찾는다. 서브에이전트 안쪽 글도 찾는다. 도구 결과·porchr가 더한 것(`agent_launch`, 보낸 거절 글)·그림은 찾지 않는다
  - 글자 그대로 찾는다 (낱말 가운데도, 대소문자는 가리지 않는다). 띄어 쓴 말은 모두 든 것, `"오른쪽 창"`처럼 따옴표로 묶으면 띄어쓰기까지 한 말. 최신 순, 기본 200개
  - 턴이 끝나면 바로 찾힌다 (도는 턴의 글은 그 턴이 끝난 뒤에). 코어가 시작하면 빠진 것을 뒤에서 따라잡는다
  - `porchr search 보드 --here`, `porchr search "오른쪽 창" --kind agent,board --json` (셸 따옴표로 묶은 말도 한 말이다). 결과 줄은 `시각  세션id:seq  종류  앞뒤 글`이고, 앞뒤 글은 porchr가 자른 요약이다 (ADR-0023 예외 3번, 원문은 그 메시지에서 본다). RPC `search.query`
  - 그 메시지에서 열기: `porchr ui <id> --seq <n>` (결과의 `id:seq`). porchr-ui 안에서는 세션 찾기 창(내장 Ctrl+F, porchr-nvim `Space sg`)에서 Enter
  - 색인(`index.sqlite`)은 지워도 된다: `porchr stop` 뒤 `porchr reindex`로 원본(세션 기록, `board.md`)에서 다시 만든다
- **세션 폴더 (ADR-0013·0030·0031):** `~/.local/state/porchr/sessions/<id>/`에 `session.json`(메타), `events.jsonl`(공통 이벤트), 원본(CLI와 주고받은 줄), `board.md`. 원본은 지금 쓰는 `raw.jsonl`과, 하루 넘게 쓰지 않아 닫고 zstd로 압축한 `raw.0001.jsonl.zst`, `raw.0002…` 조각이다
  - 원본 보기: `porchr raw <세션>` (압축 조각도 풀어서 차례대로, 코어 없이. `porchr raw <세션> | jq -c 'select(.dir=="in")'`). 파일을 직접 볼 때는 `zstdcat raw.*.jsonl.zst`, 찾기는 `zstdgrep`. 압축하는 동안에는 `raw.NNNN.jsonl`(압축 전)도 잠깐 있다. 한 줄에 JSON 하나라 `jq`가 그대로 된다
  - 원본은 기본으로 지우지 않는다. 디스크를 아끼려면 설정 파일 `[store] raw_keep_days = 90`: 마지막으로 쓴 지 그 날수가 지난 압축 조각만 지운다 (`events.jsonl`·`session.json`은 지우지 않는다. 한 일은 `logs/core.log`에)
  - 형식은 프로토콜처럼 더하기만 한다 (`schema/raw.json`·`schema/session.json`, 형식 번호는 `porchr-proto` `store`). 더 새 porchr가 쓴 세션은 건너뛰고 core.log에 알린다
- **처음 실행 답 (ADR-0024, 7-1a):** 새 세션을 어떤 권한 모드로 띄울지. 셋(manual·auto·bypass)에서 고르고, 답은 `~/.local/state/porchr/setup.json`에 둔다 (`~/.config`에는 쓰지 않는다). `porchr setup`(번호로 고르기, `--permission-mode manual|auto|bypass`로 바로), porchr-ui 처음 실행 창(답도 설정 파일 값도 없으면 켤 때 뜬다), porchr-nvim `Space ap`이 같은 답을 쓴다. RPC `setup.get`·`setup.set`, 알림 `setup.changed`
  - 순서: 세션 옵션 > 설정 파일 `[claude] default_permission_mode` > 처음 실행 답 > 없음(claude 자기 설정. `claude -p`의 내장 기본값은 manual). 창에 없는 모드(acceptEdits, plan, dontAsk)는 설정 파일이나 세션 옵션으로
  - bypass 줄에는 Claude Code가 대화형으로 bypass를 켤 때 띄우는 경고 창의 글을 그대로 옮긴다 (`-p`에서는 그 창이 뜨지 않는다. 2.1.319에서 옮겼다, `crates/porchr-claude/src/lib.rs`)
- **글 언어 (ADR-0028·0032):** 설정 파일 맨 위 `lang = "ko"` 또는 `"en"`. 없으면 영어다 (셸 로케일은 보지 않는다). 코어 기록·오류, CLI 글·도움말, 보드 기본 칸 이름, 설치 스크립트(`install.sh`)의 글이 따른다 (처음 깔 때는 설정 파일이 없으니 영어. Homebrew 안내 글은 brew가 보여서 영어 하나). 고치면 코어는 1초쯤 뒤 새 글부터 그 언어로 쓴다 (기록에 이미 남은 글은 그대로). 모르는 값이면 영어로 돌고 알린다
  - board.md의 칸 제목은 그 보드를 처음 쓸 때의 언어로 쓰고, 읽을 때는 두 언어 제목을 다 기본 칸으로 안다
  - 에이전트 출력은 번역하지 않는다. Claude에게 가는 글(MCP 안내 글·도구 설명·거절 글)은 `lang`과 상관없이 영어 하나다 (아래 표)
- **에이전트 입출력 그대로 (ADR-0023, PHILOSOPHY.md 1~3번):** 에이전트 CLI가 낸 것은 자르지도 버리지도 않는다. 메시지 모양이 아닌 것(작업 알림, 훅 출력, 표준 에러, 모르는 종류)은 `agent_output` 이벤트로 낸다. 손대는 예외는 ADR-0023의 목록뿐이다. porchr가 입력에 더한 것은 띄울 때마다 `agent_launch` 이벤트로 남기고 아래 표에 둔다
- **에이전트 간 전달:** 코어의 도구를 MCP 서버로 에이전트에게 노출한다
- **상태 감지:** 훅 보고, OSC 7501, 화면 규칙, PTY 활동을 합쳐서 판단한다
- **UI에 보내기:** 제어는 JSON, 화면 프레임은 바이너리, 한 연결에서 여러 요청, 이벤트는 순번으로 이어받는다

## porchr가 claude에 더하는 것

PHILOSOPHY.md 3번: porchr가 에이전트 입력에 더하는 것(인자, 안내 글, 빼는 환경 변수)에 대해 사용자가 확인할 수 있다. 띄울 때마다 `agent_launch` 이벤트에 그대로 남는다 (인자 전부, 뺀 환경 변수 이름, MCP 서버와 안내 글 전문). **여기를 바꾸면 이 표도 같이 고친다.** 코드는 `crates/porchr-claude/src/lib.rs`(인자·환경 변수), `process.rs`(보내는 글), `crates/porchr-core/src/mcp.rs`(안내 글·도구 설명).

| 갈래 (`agent_launch.args[].group`) | 무엇 | 언제 |
|---|---|---|
| `run` | `-p --input-format stream-json --output-format stream-json --verbose --include-partial-messages --permission-prompt-tool stdio` | 늘 |
| `permission_mode` | `--permission-mode <모드>` | 정한 모드가 있을 때. 세션 옵션(`porchr new --permission-mode`) → 설정 파일(`[claude] default_permission_mode`) → 처음 실행 답(`porchr setup`, porchr-ui 처음 실행 창) 순서, 셋 다 없으면 넘기지 않는다 (ADR-0009·0024). 세션 옵션이 없으면 claude를 처음 띄울 때 정해 세션에 남긴다 (이어가기도 같은 모드). 갈래의 `origin`에 정한 곳(`session`·`config`·`setup`) |
| `prompt_suggestions` | `--prompt-suggestions true` | 기본 켬. `[claude] prompt_suggestions = false`로 끈다 |
| `mcp_config` | `--mcp-config {"mcpServers":{"porchr":{"type":"stdio","command":<porchr>,"args":["mcp","--session",<id>,"--socket",<소켓>]}}}` | 늘 (맥락 보드, ADR-0020) |
| `allowed_tools` | `--allowedTools mcp__porchr__board_read,…board_add,…board_update,…board_remove` (보드 도구는 묻지 않는다) | 늘 (ADR-0020) |
| `session` | `--session-id <id>` 또는 `--resume <id>` | 늘 |

| 그 밖의 것 | 무엇 | 언제 | 보이는 곳 |
|---|---|---|---|
| MCP 안내 글·도구 설명 | `porchr-core/src/mcp.rs`의 `INSTRUCTIONS` + 사용자 칸 목록, 도구 넷의 설명과 입력 모양. Claude의 맥락에 들어간다. **영어 하나** (글 언어 `lang`과 상관없이, ADR-0028 결정 4). 안내 글에 "Write items in the language of the conversation with the user"가 있다. 보드 도구의 결과·오류 글도 영어 | 늘 | `agent_launch.mcpServers[]` |
| 환경 변수 빼기 | `CLAUDE*`, `ANTHROPIC*`, `HERDR_*`, `ORCA_*`, `TMUX`, `TMUX_PANE`. 넘길 이름은 `[claude] pass_env = ["ANTHROPIC_BASE_URL"]` (ADR-0023) | 늘 | `agent_launch.envRemoved`·`envPassed` (이름만, 값은 남기지 않는다) |
| 제어 요청 | `initialize`(띄우자마자), `mcp_status`(띄운 뒤 1·3·8초), `get_settings`(띄우자마자, `/effort`·`/model` 질문 뒤 턴 끝 둘(먼저 끝나는 것이 Claude Code가 스스로 연 턴일 수 있다), 모델이 바뀐 턴: 머리줄의 effort). 모델이 읽는 글은 아니다 | 늘 | `agent_launch.controlRequests`, 원본(`porchr raw`, `by: porchr`) |
| 거절할 때 보내는 글 | 사용자가 이유를 쓰지 않으면 `The user declined (porchr)` (영어 하나, 2026-11-09 전에는 `사용자가 거절했다 (porchr)`) | 권한 요청을 거절할 때 | `permission_resolved.sentMessage` |
| 질문에 답하지 않을 때 보내는 글 | `The user did not answer the question (porchr)` (영어 하나, 2026-11-09 전에는 `사용자가 질문에 답하지 않았다 (porchr)`) | 질문을 거절할 때 | `elicitation_resolved.sentMessage` |
| 모르는 제어 요청의 답 | 오류 `porchr: <종류> is not supported` (영어 하나, 2026-11-09 전에는 `porchr: <종류> 미지원`) | claude가 porchr가 모르는 제어 요청을 보낼 때 | `agent_output`(`unsupported_request`)의 `_meta.porchr.reply` |
| "이번 세션 동안" 답 | claude가 준 제안의 `destination`을 `session`으로 바꿔 돌려준다 (Claude 설정 파일에 쓰지 않는다, PHILOSOPHY.md 9번) | 그 답을 고를 때 | 권한 창의 답 이름 |

사용자 글과 질문의 답은 받은 그대로 보낸다.

porchr-ui 대화 화면에는 이것을 두지 않는다 (가독성, 사용자 결정 2026-11-06, ADR-0025). `porchr events <세션>`(JSON 줄, 또는 `--text`)과 이 표로 본다.

## porchr가 기록에 더하는 것

PHILOSOPHY.md 3번과 같은 방식 (ADR-0031 L3): CLI가 보낸 줄(`msg`)은 바꾸지 않는다. **바이트까지 받은 그대로다** (키 순서·띄어쓰기·이스케이프·숫자 표기). porchr가 더하는 것은 겉봉과 따로 둔 줄뿐이고 아래가 전부다. **여기를 바꾸면 이 표도 같이 고친다.** 코드는 `crates/porchr-core/src/raw.rs`, 모양은 `crates/porchr-proto/src/store.rs`.

| 어디 | 무엇 | 값 |
|---|---|---|
| 원본 줄마다 | `ts`, `dir` | porchr가 주고받은 시각(ms), `in`(porchr → CLI 표준 입력)·`out`(CLI 표준 출력)·`err`(CLI 표준 에러) |
| 원본 `in` 줄 | `by` | `user`(사용자가 한 것: 보낸 글, 권한·질문 답, 턴 멈추기) 또는 `porchr`(porchr가 스스로: `initialize`, `mcp_status`, `get_settings`, 모르는 제어 요청의 답, 세션을 지울 때 턴 멈추기) |
| 원본 `in` 줄 (`by: user`) | `client` | 그 일을 한 클라이언트가 `core.hello`에서 알린 이름 그대로 (`porchr-ui`, `porchr-cli`). hello를 하지 않은 연결이면 없다 |
| 원본, CLI를 띄울 때마다 한 줄 | 실행 머리줄 `{"ts","dir":"run","format","porchr","adapter","adapterVersion"}` | 원본 형식(2), porchr 버전, 어댑터 이름·버전. 다음 머리줄까지의 줄은 그 실행의 것이다. 머리줄 없는 줄은 2026-11-07 전 porchr가 쓴 것(형식 1, 버전 모름) |
| 원본, JSON 아닌 줄 | `msg` 자리에 `{"_raw": 줄}`(표준 출력), JSON 문자열(표준 에러) | 줄 글은 그대로 (빈 줄, CRLF의 `\r`도) |
| 원본, UTF-8이 아닌 줄 | `msg` 자리에 `{"_raw": 고친 글, "_rawHex": 받은 바이트}` | JSON에는 바이트를 그대로 넣을 수 없어서 16진으로 (고친 글은 읽을 수 없는 바이트를 `�`로) |
| `events.jsonl`의 `agent_launch` | `porchrVersion` | 띄운 porchr 버전 (위 표의 `agent_launch`에 더해서) |

- 계정 정보(이메일 등)는 원본 안(`initialize` 답)에만 있고, 라벨·이벤트·색인·로그로 베끼지 않는다 (e2e 시험이 본다)
- `get_settings` 답에는 Claude Code가 합친 설정 전부(설정 파일의 `env`도)가 온다. 원본에는 받은 그대로 남고(이 Mac에서 한 번에 56KB쯤이라 띄울 때와 effort가 바뀔 수 있을 때만 묻는다), 이벤트에는 `applied.effort` 값만 옮긴다
- 모델 이름, CLI 버전처럼 원본에서 다시 알 수 있는 것은 라벨로 베끼지 않는다 (두 곳이면 어긋날 때 어느 쪽이 맞는지 모른다)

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
