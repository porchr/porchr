# Design records (ADR) · 설계 결정 기록

One decision per file. A decision is not edited in place: changes come as a new ADR, or as an "추가 (date)" (addition) section at the end of the file. **The records are written in Korean.**

결정 하나에 파일 하나. 결정을 바꿀 때는 새 ADR을 만들거나 파일 끝에 "추가 (날짜)"를 붙인다. **기록은 한국어로 쓴다.**

These are the records that users and plugin authors rely on. Numbers are shared with porchr's private design notes, so numbers missing here refer to notes that are not published, and so do the roadmap labels (`7-1b`, `UP-6a`) and review numbers (`R1`) inside the records.

사용자와 플러그인 제작자가 기대는 결정만 여기에 둔다. 번호는 비공개 설계 기록과 하나로 이어 가서, 여기에 없는 번호와 기록 안의 로드맵 이름(`7-1b`, `UP-6a`)·검토 번호(`R1`)는 공개하지 않은 기록을 가리킨다.

| No. | Decision | 결정 |
|---|---|---|
| [0007](0007-lua-plugins.md) | Plugins: Lua embedded in the UI | 플러그인: UI 안에 Lua를 내장한다 |
| [0009](0009-permission-mode-option.md) | Permission mode: claude's own settings by default; porchr passes a mode only when the user picks one (changed by 0024; orchestration tools: 0035) | 권한 모드: 기본은 CLI 설정, 사용자가 켰을 때만 porchr가 넘긴다 (0024로 바뀜, 조율 도구의 권한은 0035) |
| [0012](0012-core-ui-protocol.md) | Core ⇄ UI: JSON-RPC, JSON Schema generated from the Rust types, versioning rules | 코어 ⇄ UI: JSON-RPC, Rust 타입에서 JSON Schema, 버전 규칙 |
| [0014](0014-normalized-events-acp.md) | Common events: ACP v1 `session/update` shape, types owned by porchr, original kept alongside | 공통 이벤트: ACP v1 모양, 타입은 porchr가 가짐, 원본 같이 저장 |
| [0016](0016-ui-plugin-boundary.md) | porchr-ui provides the features, plugins decide how to use them (superseded by 0039) | porchr-ui는 기능, 플러그인은 쓰는 법 (0039로 대체됨) |
| [0018](0018-main-sub-sessions.md) | Main and sub sessions: a sub session is a porchr session with a parent; one level deep, in the main's folder or below it, deleting a main takes its subs along or keeps them as mains (orchestration: 0035) | main·sub 세션: sub = 부모가 있는 porchr 세션. 한 단계, main 폴더와 그 아래, main을 지울 때 같이 / main만 (조율은 0035) |
| [0020](0020-context-board.md) | Context board: one Markdown file per session, Claude writes through porchr's MCP tools (they don't ask), a pane on the right (sections changed by 0021; sub sessions keep their own board: 0035) | 맥락 보드: 세션마다 Markdown 파일, Claude는 porchr MCP 도구로(묻지 않는다), 오른쪽 창 (칸은 0021로 바뀜, sub 세션도 자기 보드: 0035) |
| [0021](0021-board-custom-sections.md) | Your own board sections: per-session sections are headings in board.md, sections for every session go in the config file, only added after the four defaults | 맥락 보드 사용자 칸: 세션 칸은 board.md 제목, 모든 세션 칸은 설정 파일, 기본 넷 뒤에 더하기만 |
| [0022](0022-defaults-and-user-layers.md) | Defaults and user layers: defaults first, user settings on top always win, "later wins" | 기본값과 사용자 설정의 층: 사용자 설정이 늘 이긴다, "뒤가 이긴다" |
| [0023](0023-agent-io-as-is.md) | Agent input and output as they are: nothing trimmed or dropped, a closed list of exceptions, what porchr adds is visible | 에이전트 입출력 그대로: 자르지도 버리지도 않는다, 예외는 목록으로, porchr가 더한 입력은 보이게 |
| [0024](0024-first-run-permission-mode.md) | First-run permission mode choice: manual · auto · bypass, no recommendation, the config file wins | 처음 실행 때 권한 모드 고르기: manual·auto·bypass, 추천 없음, 설정 파일이 이긴다 |
| [0027](0027-user-lua-and-options.md) | User Lua file `~/.config/porchr/init.lua` is always read; `porchr.opt.*` only from Lua | 사용자 Lua 파일을 늘 읽는다, `porchr.opt.*`는 Lua로만 |
| [0028](0028-i18n.md) | Languages: Korean and English, agent output is never translated, text sent to Claude is English only (how to choose: 0032) | 다국어화: 한국어·영어, 에이전트 출력은 번역하지 않는다, Claude에게 가는 글은 영어 하나 (고르는 법은 0032) |
| [0029](0029-install-and-release.md) | Install and release: prebuilt binaries, install script, own Homebrew tap, a running core is never touched | 설치와 배포: 미리 빌드한 바이너리, 설치 스크립트, 자체 Homebrew tap, 도는 코어는 건드리지 않는다 |
| [0030](0030-raw-log-retention.md) | Original log (`raw.jsonl`): never deleted by default, only zstd-compressed; retention only if the user sets it | 원본 보관: 기본은 지우지 않고 압축만, 보관 기간은 사용자가 고를 때만 |
| [0031](0031-store-format.md) | Store format: original bytes as received, a header line per run, who sent each input line, format numbers that only grow | 저장 형식: 원본은 바이트 그대로, 실행마다 머리줄, 입력 줄의 주체, 더하기만 하는 형식 번호 |
| [0032](0032-i18n-no-locale.md) | Choosing the language: only `lang` in the config file, English otherwise (the locale is not read) | 언어 고르기: 설정 파일 `lang`만 보고 없으면 영어 (로케일은 보지 않는다) |
| [0033](0033-clear-new-session.md) | `/clear` starts a new porchr session in the same folder (the old session keeps its board and history; board items can be copied over) | `/clear`는 같은 폴더의 porchr 새 세션으로 가른다 (보드·기록은 앞 세션에, 보드 항목은 골라 가져온다) |
| [0035](0035-session-orchestration.md) | Orchestration across sessions belongs to the core, not to any one agent CLI: main and sub sessions, a session mailbox, and tools to spawn a sub, send, wait and list; messages other Claude Code sessions send are shown too | 세션 사이의 조율은 코어가 직접 가진다 (어느 에이전트 CLI에도 기대지 않는다): main·sub 세션, 세션 우편함, 조율 도구 넷. Claude Code 다른 세션이 보낸 글도 보인다 |
| [0036](0036-flow-handoff.md) | Flows: hand a stage over to the next main session with a fresh context; the report is a file and the user approves the handoff by default | 흐름: 단계를 새 맥락의 다음 main 세션으로 이어받는다. 보고는 파일, 넘기기는 사용자 승인이 기본 |
| [0037](0037-usage-limit-auto-continue.md) | When a session stops at a subscription usage limit, porchr continues it after the limit resets, following the Claude Code terminal's auto-continue (same message and rules; `[claude] auto_continue_at_usage_limit`) | 사용량 한도로 멈춘 세션을 한도가 풀리면 porchr가 이어 간다: Claude Code 터미널의 자동 이어 가기를 따라간다 (같은 글·규칙, `[claude] auto_continue_at_usage_limit`) |
| [0038](0038-agent-session-adopt-fork.md) | Adopting and forking agent sessions: continue a Claude Code session made outside porchr as a new porchr session, or fork one; one agent session belongs to one porchr session; neither continued nor sent to while another process has it open | 에이전트 세션 이어받기와 fork: porchr 밖의 Claude Code 세션을 새 porchr 세션으로 잇거나 fork한다, 한 에이전트 세션은 porchr 세션 하나에만, 다른 프로세스가 열고 있으면 잇지도 보내지도 않는다 |
| [0039](0039-ui-engine-plugin-screens.md) | porchr-ui is a drawing engine and plugins define the screen: the engine keeps computation, the core connection, building blocks, the two text areas (transcript and input) and a minimal fallback; layout, session tree, board pane, header, answer pane, floating windows, themes and icons come from a default screen plugin; two control bases (normal, nvim); images and sound after 0.1.0 | porchr-ui는 그리는 엔진, 화면은 플러그인이 정한다: 엔진은 계산·연결·기본 요소와 글이 흐르는 영역 둘(대화·입력)·최소판만, 배치·트리·보드 창·머리줄·답 고르기 창·떠 있는 창·테마·아이콘은 기본 화면 플러그인, 조작 바탕 둘(normal·nvim), 그림·소리는 0.1.0 뒤 |

The project's philosophy is [PHILOSOPHY.md](../../PHILOSOPHY.md) ([한국어](../../PHILOSOPHY.ko.md)).
