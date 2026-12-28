# 개발 안내 (porchr 코어)

> 사용자·플러그인 제작자가 기대는 동작·설정·저장 형식은 [docs/guide.ko.md](docs/guide.ko.md)와 [docs/config.ko.md](docs/config.ko.md)에 있다. 여기는 코드 안내다

## 저장소

네 저장소를 한 폴더에 나란히 둔다:

| 저장소 | 무엇 |
|---|---|
| `porchr` (여기) | 코어 데몬·CLI·프로토콜, 설치 스크립트·묶기·릴리스 |
| `porchr-ui` | 그리는 엔진. 이 저장소의 `porchr-proto`·`porchr-client`를 경로(`../porchr`)로 가져온다 |
| `porchr-nvim` | nvim식 조작 플러그인 |
| `porchr-code` | 기본 화면 묶음 (트리·상태 줄·답 창·고르기 창·테마 …)과 normal 조작 플러그인 `keymap/` |

- porchr-ui의 단위 시험은 `../porchr-nvim`·`../porchr-code`를 읽는다 (`PORCHR_NVIM_DIR`·`PORCHR_CODE_DIR`로 바꾼다)
- 묶기(`install/package.sh`)와 설치 시험은 넷을 다 쓴다 (아래 "릴리스")

## crate

| crate | 하는 것 |
|---|---|
| `porchr-proto` | 공개 계약: 메시지·이벤트 타입 (ACP v1 모양 + porchr 확장), 프로토콜 버전. 작업 과정(Work)의 경계 규칙 (`work.rs`: 한 턴에서 그 턴을 연 글과 마지막 에이전트 글 사이를 한 묶음으로, 화면의 펼침·접힘·숨김과 대화를 읽는 쪽이 같이 쓴다) |
| `porchr-client` | JSON-RPC 클라이언트(CLI는 `client`, UI는 `mux`), 파일 위치, 글 언어(`lang`), 버전 확인 (`Compat`). porchr CLI와 porchr-ui가 같이 쓴다 |
| `porchr-core` | 세션, 허브, RPC 서버, JSONL 이벤트 저장, 경계 trait (`AgentAdapter`, `Index`·`SearchIndex`), porchr MCP 서버(`mcp.rs`, `porchr mcp`), 캔버스(`canvas.rs`: 에이전트가 쓴 캔버스 알리기), 검색(`search.rs`: 검색어 풀기, 메시지로 묶기, 앞뒤 글), 대화 읽기(`conversation.rs`: 이벤트 → 턴마다 조각, 턴의 마지막 글), 에이전트의 화면 청(`hub/screen.rs`), 세션 우편함(`inbox.rs`, `hub/mailbox.rs`), 흐름(`flow.rs`, `hub/flow.rs`), 사용량 한도 자동 이어 가기(`hub/autocontinue.rs`), 이어받기·fork(`hub/agent.rs`, 규칙은 `domain/`), 구독 사용량(`usage.rs`), 코어 수명(`hub/lifecycle.rs`: porchr-ui 연결·drain, `awake.rs`: 턴이 도는 동안 잠자기 막기), 휴지통(`hub/trash.rs`) |
| `porchr-claude` | Claude Code 어댑터 (stream-json), Claude Code 기록 읽기 (`history.rs`, 읽기만) |
| `porchr-acp` | ACP(Agent Client Protocol)로 말하는 에이전트의 공통 어댑터. 에이전트마다 다른 것은 얇은 층(`Flavor`)에 |
| `porchr-codex` | Codex CLI 어댑터. ACP가 아니라 Codex 자신의 통로(`codex app-server`)로 |
| `porchr-index-sqlite` | 다시 만들 수 있는 색인 (SQLite): 세션 목록·체크포인트, 검색(FTS5 `trigram`) |
| `porchr` | 바이너리: `porchr daemon`과 CLI |

## 코어의 층·규칙·잠금·오류

`porchr-core`는 층으로 나뉜다 (위가 아래를 부른다, 원본 주석은 `crates/porchr-core/src/hub.rs` 머리):

| 층 | 어디 | 하는 것 |
|---|---|---|
| RPC·MCP 서버 | `rpc.rs`·`mcp.rs` | RPC 서버(`rpc.rs`)는 요청을 받아 Hub를 부르고, 오류의 글을 읽는 쪽의 언어로 만든다 (아래 "오류"). 연결마다 세션 이벤트는 구독한 세션의 버스에서 뒤처지면 저장소에서 seq로 메우고(`send_backlog`), seq가 없는 세션 밖 알림(`changes_tx`)은 뒤처져 버린 자리에 `changes.missed`를 보낸다(`spawn_changes`: 받는 쪽이 목록을 다시 읽는다). porchr MCP 서버(`mcp.rs`, 따로 뜨는 `porchr mcp`)는 에이전트의 도구 호출을 RPC 요청으로 바꾼다 |
| Hub | `hub.rs`와 `hub/`의 `impl Hub` | 세션 목록과 그 잠금 안에서 보고 바꿔야 하는 것(지우는 중 표시 ↔ sub 만들기·`/clear` 가르기·흐름 넘기기), 세션·서브시스템·어댑터 사이를 부르는 길 |
| 서브시스템 | `hub/<기능>/<이름>.rs` | 자기 상태와 잠금을 가진 struct. 흐름 `FlowSystem`(`hub/flow/system.rs`), 조율 `Coordination`(`hub/mailbox/coordination.rs`), 지우기 `Deletion`(`hub/delete/deletion.rs`), 정리 `Maintenance`(`hub/maintenance/state.rs`), 수명 `Lifecycle`(`hub/lifecycle/state.rs`: porchr-ui 연결 수·drain), 화면 청 `Desk`(`hub/screen/desk.rs`: 붙은 porchr-ui 연결과 답을 모으는 청). 필드는 한 단계 안쪽 모듈에 있어 `impl Hub`도 메서드로만 쓴다 |
| 세션 | `session.rs` | 한 세션의 기록·상태·프로세스 |
| domain | `domain/` | 파일·잠금·프로세스·tokio·시계·번역 글을 모르는 세션 규칙. Hub가 사실을 모아 묻고 돌려받은 결정대로 한다 |

**규칙 (`domain/`):** 규칙을 바꾸려면 여기부터 본다. 여기 규칙은 모두 단위 시험이 있다. 아직 Hub 안에 있는 규칙도 있다: 흐름 넘기기를 받지 않는 까닭(`hub/flow.rs`), 우편함의 받는 쪽 지키기(잦기 제한·같은 글·우편함 크기·sub 상한·받지 않기, `hub/mailbox.rs`). 이것들은 Hub 시험으로 본다

- `state.rs`: 세션 상태 바뀜 표 (지금 상태 × 일어난 일 → 다음 상태). 세션의 상태는 `Session::on`으로만 바뀐다. 사람이 읽는 그림은 [docs/session-states.ko.md](docs/session-states.ko.md)
- `sub.rs`: main·sub (부모는 main, 폴더는 부모 폴더나 그 아래, 권한 모드는 부모 것. 검사 차례: 지우는 중 → sub → 폴더)
- `clear.rs`: `/clear` 뒤 새 세션으로 가르기 (새 대화 id가 세션 id로 쓸 수 있나, 이미 있나, 새 세션이 main인가)
- `delete.rs`: main을 지울 때 그 sub (같이 지우기·남기기, 만든 차례)
- `pair.rs`·`claim.rs`·`gate.rs`: 이어받기 (세션과 에이전트 대화의 짝, 한 대화는 세션 하나에만, 이어 가기·보내기 전의 문)
- `isolation.rs`: 시험. domain 소스가 파일·잠금·프로세스·tokio·시계·번역 글을 쓰면 실패한다

**잠금 차례:** 원본은 `hub.rs` 머리 주석 "잠금 차례" 하나다 (층 아홉, 바깥 → 안쪽, 지키는 규칙). 다른 파일의 주석은 그곳을 가리킨다. 새 잠금을 더하면 그 표에 층을 정해 넣는다. 흐름 파일처럼 짧게 쥐는 잠금은 닫힘으로만 연다 (`FlowSystem::with`: 쥔 채 다른 잠금을 잡는 코드를 쓸 자리가 없다)

**오류 (`fault.rs`):** domain·서브시스템·Hub는 받지 않은 까닭의 종류(`Fault`: RPC code + `Kind`)만 돌려주고 글을 만들지 않는다. 글은 RPC 서버가 한 곳에서 만든다: 사용자에게는 설정의 글 언어, porchr MCP 서버를 거쳐 에이전트에게 가는 것(요청에 `launchId`가 있다)은 영어. RPC 오류의 `data.kind`에 종류 이름을 싣는다. 세션 기록·알림에도 남기는 글(띄우기 문이 막았다 등)은 기록의 다른 글처럼 그때 설정의 글 언어로 만들어 `Kind::Recorded`로 싣는다. 새 오류는 `Kind`에 종류를 더하고 `id()`(code·이름)와 `text()`(번역 키)에 한 줄씩, 시험의 견본(`fault/tests.rs`)에도 하나

## 시험

```sh
cargo test --workspace            # 단위·계약 시험 (ACP 모양, 스키마 스냅샷 포함)
cargo clippy --workspace --all-targets
cargo build && bash tests/e2e_fake.sh   # 가짜 claude로 코어 전체 (구독 사용량 없음)
bash tests/e2e_acp.sh                   # 가짜 ACP 에이전트로 코어 전체 (위와 같이 돌려도 된다)
bash tests/e2e_grok.sh                  # 가짜 Grok으로 코어 전체 (위 둘과 같이 돌려도 된다)
bash tests/e2e_antigravity.sh           # 가짜 Antigravity CLI로 코어 전체 (위와 같이 돌려도 된다)
bash tests/e2e_codex.sh                 # 가짜 Codex CLI로 코어 전체 (위와 같이 돌려도 된다)
PORCHR_CODEX_BIN=… bash tests/real_codex.sh   # 실제 codex에 가짜 모델 서버를 물려서 (로그인도 사용량도 들지 않는다): codex 판이 오르거나 권한 쪽을 고쳤으면
bash tests/update_test.sh               # `porchr update` (빈 HOME, 가짜 릴리스와 가짜 brew. 바깥에 요청하지 않는다)
bash tests/real_antigravity.sh          # 실제 Antigravity CLI (로그인, 턴 3개): agy 판이 오르면. 알리는 권한 모드가 참인지는 여기서만 보인다
bash tests/real_grok.sh                 # 실제 Grok (로그인, 사용량이 조금 든다): Grok 판이 오르면. 권한 모드는 여기서만 정말 확인된다
```

- **GitHub에서 도는 것:** `.github/workflows/test.yml`이 pull request와 `main`마다 단위 시험을 돌린다 (macOS 러너, porchr-ui에도 같은 것). **통과해야 `main`에 합칠 수 있다** (두 저장소의 ruleset `main`, 확인 이름 `unit tests`). porchr-ui의 실행은 옆 저장소만 바뀌면 저절로 다시 돌지 않는다: 앞 실행의 통과가 그대로 남으니, 옆 저장소를 고친 뒤에는 `gh run rerun`으로 다시 돌리고 합친다. 러너를 받지 못해 실패한 것(`The job was not acquired by Runner`)도 `gh run rerun`. clippy는 보이기만 한다. e2e·화면 시험·설치 시험은 부르지 않으니 합치기 전에 손으로 돌린다. `main`은 pull request로만 바뀐다 (바로 push·강제 push를 막아 두었다)
- **공개 계약을 바꿨으면** `PORCHR_UPDATE_SCHEMA=1 cargo test -p porchr-proto --test schema`로 `schema/protocol.json`을 다시 쓴다. 무언가를 지웠으면 `PROTOCOL_VERSION`을 올려야 시험이 통과한다
- **임시 폴더는 다 지나면 지우고 실패하면 남긴다** (실패한 회차를 들여다보게. 돌 때마다 남기면 디스크를 채운다): 단위 시험은 `porchr-core`의 `testdir::TestDirs`(패닉 중이면 남긴다)나 시험 끝의 `remove_dir_all`, 스크립트(`e2e_fake.sh`·`install_test.sh`·porchr-ui `ui_tmux.sh`)는 `tests/test_tmp.sh`. 스크립트는 시작할 때 앞 회차가 SIGKILL로 끊겨(trap이 돌지 않아) 남긴 시험 코어를 끈다 (그 회차를 돌린 셸이 없는 폴더만, 폴더는 그대로. `porchr stop`이 5초 안에 끝나지 않으면 그 소켓을 쥔 프로세스를 끝낸다). 시험 폴더는 내장 디스크의 `$TMPDIR`에 둔다
- 실제 claude 시험은 필요할 때만 하고 횟수를 적는다 (구독 사용량이 든다). 맞대기 스크립트는 아래 "실제 Claude Code 맞대기"
- 녹화(`fixtures/claude/`)를 새로 넣을 때는 경로·계정·이메일을 가린다 (`fixtures/README.md`)
- 녹음 전부·검색 차분 시험은 사용자 기록으로도 돌릴 수 있다 (커밋하지 않는다): `PORCHR_TEST_SESSIONS_DIR=~/.local/state/porchr/sessions cargo test -p porchr-claude every_recorded` (원본 조각 전부, 압축 조각도), `… cargo test -p porchr-claude turn_tokens_from_recordings` (턴마다의 토큰: 그 칸이 있는 판·뺀 판, 원본으로 다시 센 것이 실시간과 같은지, porchr#28), `… cargo test -p porchr-core recorded_raw -- --nocapture` (원본을 옛 방식과 같게 읽는지), `… cargo test -p porchr-index-sqlite --test differential -- --nocapture` (events.jsonl)
- `PORCHR_BIN=<다른 porchr> bash tests/e2e_fake.sh`로 다른 바이너리를 돌린다 (새 장면이 옛 빌드에서 실패하는지 볼 때)
- 가짜 claude는 `--mcp-config`의 서버(`porchr mcp`)를 진짜처럼 띄운다. `PORCHR_FAKE_MCP_CALLS`로 첫 턴에 porchr 도구나 claude 자기 Write·Edit를 부르게 한다 (`tests/fake_claude.py` 머리 주석)
- 세션 여럿이 서로 다른 일을 하게 할 때(세션 우편함): `PORCHR_FAKE_SCRIPT_DIR`의 `<폴더 이름>.<n>.json` 각본이 그 폴더 세션의 n번째 user 메시지 차례를 정한다 (MCP 도구 호출·기다림·마지막 글). 같은 폴더에 프로세스가 여럿 뜨면(흐름의 단계마다 새 main) `<폴더 이름>.g<k>.<n>.json`(k = 그 폴더의 몇째 프로세스)을 먼저 찾는다. `PORCHR_FAKE_PROMPT_LOG`·`PORCHR_FAKE_MCP_LOG`가 받은 글·도구 결과를 남긴다

### 실제 Claude Code 맞대기 (`tests/real_claude.sh`)

가짜 claude(`tests/fake_claude.py`)는 진짜를 흉내 낸 것이라, Claude Code가 판을 올리며 동작을 바꾸면 `e2e_fake.sh`는 그대로 지나가고 진짜에서만 어긋난다. `tests/real_claude.sh`가 깔린 claude로 porchr 코어를 끝에서 끝으로 돌려 그 가정을 맞대 본다.

```sh
cargo build && bash tests/real_claude.sh                 # 장면 전부 (peer 빼고)
bash tests/real_claude.sh spec mode                      # 장면 골라
PORCHR_REAL_PEER=1 bash tests/real_claude.sh peer        # 다른 Claude 세션이 보낸 글
```

- **언제 돌리나: Claude Code를 올린 뒤, 공개·릴리스 전 점검 때.** 구독 사용량을 쓰므로 사람이 직접 돌릴 때만 (CI와 `e2e_fake.sh`는 부르지 않는다)
- 끝에 실제 claude 프로세스·턴(result)·API 요청(대화 기록의 `api-request` 줄, 모델마다)·제목 묻기 수를 적는다. Claude Code 2.1.334에서 잰 것: 장면 전부(peer 빼고) 한 번 프로세스 17·턴 20·API 요청 22 (haiku 14·sonnet 8)·제목 10 (스크립트가 바로 띄운 claude 3, 그 턴 1), peer 장면과 mode 장면을 같이 프로세스 7(+ 보내는 `claude -p` 하나)·턴 7·API 요청 11
- 장면: `spec`(agent spec: 띄울 때 `--model`·`--effort`, `set_model`·`apply_flag_settings`·`get_settings`, 대화 기록으로 실제 API에 간 모델·effort) `mode`(권한 모드: 다음 모드·건너뛰기·이어 띄우기·bypass) `title`(세션 제목·`rename_session`) `files`(@ 후보의 기준 폴더와 에이전트 셸의 `cd`) `history`(porchr 밖 대화 목록·다른 곳에서 열림·fork·이어받기) `usage`(`rate_limit_event`) `rewind`(멈춘 턴 되감기) `peer`. 무엇을 맞대는지는 스크립트 머리 주석
- 모델은 haiku·effort low (시험 설정 파일). spec 장면은 잠깐 sonnet·medium, rewind 장면은 sonnet·high (글을 쓰기 전에 오래 생각해야 그사이 멈출 수 있다)
- `peer`는 `PORCHR_REAL_PEER=1`일 때만: 보내는 `claude -p`가 이 컴퓨터의 Claude 세션 목록(`ListAgents`)에서 이름으로 받는 세션을 고른다 (사용자의 다른 세션도 그 목록에 있다)
- 시험 코어는 임시 폴더의 소켓·상태 폴더·설정 파일로 띄운다 (사용자 코어·porchr 설정을 건드리지 않는다). claude는 사용자 HOME 그대로라(로그인이 거기 있다) Claude Code가 대화 기록을 `~/.claude/projects/<시험 폴더에서 지은 이름>/`에 쓴다: 다 지나면 그 폴더들과 임시 폴더를 지우고, 어긋나면 남긴다 (끝에 자리를 적는다). 사용자 Claude 설정 파일(`~/.claude/settings.json`·`settings.local.json`)이 앞뒤로 같은지도 본다
- `timeout`이 있어야 한다 (macOS는 `brew install coreutils`). 장면 하나가 어긋나도 나머지를 돌리고, 어긋난 것을 끝에 모아 종료 코드 1. rewind 장면은 모델이 글을 쓰기 전에 멈춰야 맞댈 수 있어서, 멈추기 전에 글이 오면 어긋남으로 끝난다 (그 장면만 다시 돌린다). Claude Code 세션 안에서 돌려도 된다 (`CLAUDE*`·`ANTHROPIC*`·`TMUX`·`TMUX_PANE`을 빼고 시작한다)
- 어긋나면: Claude Code가 바뀐 것이면 어댑터(`porchr-claude`), 가짜 claude(`tests/fake_claude.py`), 이 문서의 그 절을 같이 고친다
- 2.1.334·2.1.335에서 본 것: 질문 없이 띄운 `claude -p --resume`은 입력을 닫아도 끝나지 않는다 (스크립트가 SIGTERM으로 끝낸다). Claude Code는 글 질문 user 줄마다 그때의 `permissionMode`를 적지만, `-p --resume`(모드 인자 없이)은 기록의 마지막 그 줄이 plan일 때만 plan으로 뜨고 다른 모드는 Claude 설정의 기본 모드로 뜬다 (2.1.335. 터미널의 `claude --resume`은 `permission-mode` 줄로 acceptEdits도 잇는다). 턴 없이 바꾼 모드는 기록에 남지 않는다. 터미널의 claude는 모드를 바꾸면(질문 없이 바꾸고 끝내도) `permission-mode` 줄을 쓰고, 그 뒤 그 대화를 이은 claude는 (`-p`도) 턴마다 그 줄을 옛 값 그대로 기록 끝에 다시 붙인다 (질문 없이 띄운 `-p`는 붙이지 않는다). 턴 안에서만 붙이고 끝날 때는 붙이지 않는다: `-p`가 닫힐 때 기록 끝에 붙는 것은 `last-prompt`·`cost-state`뿐이다 (2.1.335, `mode` 장면이 porchr가 본 길이 뒤에 붙은 줄을 적고 이어 띄울 모드를 본다. 끝날 때 옛 모드 줄을 붙이면 porchr는 그것을 닫은 사이 밖에서 바꾼 모드로 본다). 그래서 정한 권한 모드가 없는 세션은 모드를 바꾼 적이 있으면(세션 메타 `agentPermissionChanged`) 이어 띄울 때 CLI가 마지막으로 알린 모드를 넘기고, porchr가 마지막으로 본 기록 길이(`agentRecordSeen`: 띄울 때·턴 끝) 뒤에 밖에서 쓴 질문 줄·`permission-mode` 줄이 있으면 그 모드를 넘긴다 (porchr#42). 정한 권한 모드가 있는 세션도 같은 대화를 이어 띄울 때 밖에서 쓴 그 모드를 정한 모드·세션 안에서 바꾼 모드보다 먼저 넘긴다 (porchr#50). `mode` 장면이 기록의 모드·넘긴 인자·뜬 모드를 본다. 밖의 질문 줄은 터미널 대신 porchr 밖의 `claude -p --resume`으로 쓴다: `-p`는 `CLAUDE_CODE_ENTRYPOINT=cli`를 `sdk-cli`로 바꿔 적어서(2.1.335, 장면이 본다. porchr도 `[claude] pass_env`로 넘긴 `cli`를 제 줄 `sdk-cli`로 본다) porchr가 쓰지 않는 이름(`porchr-real-outside`)으로 띄운다. 터미널이 `cli`로 적는 것은 2026-12-10에 손으로 봤다. `@` 후보의 기준 폴더는 판마다 달라서(아래 제어 요청 절) `files` 장면은 코어가 기대는 것만 본다: 빈 글 답의 `cwd`가 에이전트 셸의 `cd`를 따라가는지, 넣은 절대 경로 `@`(작업 폴더 밖도)를 claude가 펼치는지

## porchr MCP 서버·캔버스·화면 도구

- 코어가 claude를 띄울 때 `--mcp-config`로 `porchr mcp --session <id> --socket <소켓> --launch <실행 id>`를 붙이고, 읽기만 하는 `session_list`·`session_wait`·`session_read`·`ui_view`(와 문이 켜져 있으면 main의 `flow_handoff`)는 `--allowedTools`로 묻지 않게 한다. 요청마다 `launchId`가 실려서, `/clear`로 프로세스가 새 세션에 넘어가면 코어가 그 세션으로 본다 (`Hub::launch_target`, `crates/porchr-core/src/route.rs`). 서버가 지금 세션을 알 때는 `session.result`에 `launchId`를 실어 묻는다
- 캔버스는 main 폴더의 `.porchr/canvas/` 아래 `.md`다 (`canvas::DIR`, sub는 main 세션의 폴더: `Hub::canvas_dir`). porchr는 거기에 쓰지 않는다: 에이전트가 자기 도구로 쓴다
- 알림: `route.rs` `ProcessSink`가 프로세스마다 `canvas::Watch`로 고치는 도구 호출(`kind = edit`)을 보고, 경로가 캔버스 폴더 아래 `.md`이고 성공으로 끝나면 그 도구 호출의 끝을 세션에 남긴 뒤 `Hub::canvas_written` → 알림 `canvas.written`. 경로는 실제 경로로 풀어 맞댄다
- 안내 글과 도구 설명 (`mcp.rs`): 안내 글(`instructions`)은 늘 맥락에 있으니 무엇이 있고 언제 쓰는지만, 어떻게 쓰는지는 도구 설명(`tool_defs`, 흐름은 `handoff_description`)에 둔다. Claude Code는 MCP 도구의 이름만 먼저 보이고 설명은 도구를 불러올 때 읽는다. 전문은 `cargo test -p porchr-core print_guide -- --ignored --nocapture`로 본다
- 캔버스 안내: `mcp.rs` `canvas_section`. 코어가 `porchr mcp`에 `--canvas <폴더>`와 (main이고 `[canvas] keep`이 있으면) `--canvas-keep <JSON>`을 넘긴다 (`Hub::canvas_guide`). Claude Code는 stdio 서버 안내 글을 4096자에서 자른다 (2.1.355에서 긴 안내 글로 쟀다, `CLAUDE_CODE_MAX_MCP_DESCRIPTION_LENGTH`로 바뀐다): 넘으면 코어가 띄울 때 기록에 남긴다 (`mcp::CLAUDE_INSTRUCTIONS_CAP`). porchr가 쓰는 글은 3000자 안에 둔다 (`OWN_INSTRUCTIONS_MAX`, 시험이 본다): 나머지는 사용자의 `[canvas] keep` 자리다
- 하위 폴더 sub: `SpawnSpec.add_dirs` → Claude `--add-dir` (`Hub::canvas_add_dirs`). Claude Code(2.1.335)는 띄울 때 없는 폴더는 더하지 않는다 (그 폴더에 쓰면 권한을 묻는다, 실제 claude로 2026-12-12 확인)

- 대화 읽기 (`session_read` → `session.read`, `conversation.rs`): 세션의 이벤트를 다 읽어 턴(`turn_ended`로 나눈다)마다 조각으로 만들고, porchr-proto의 경계 규칙(`work_spans`)으로 작업 과정을 가른다. 서브에이전트 안쪽 이벤트(`EventBody::parent_tool_call_id`)는 부모 도구 호출 안의 것이라 조각이 아니다. `session.wait`·끝 보고의 마지막 글(`TurnText`)은 이벤트마다 같은 규칙으로 세고, 시험이 조각 종류를 다섯 자리까지 늘어놓아 둘이 같은지 본다. 에이전트에 줄 글 모양은 `mcp.rs` `read_text`: 기록의 글은 두 칸 들여 맨 왼쪽 줄은 porchr의 것뿐이게 하고(읽은 글이 턴·글쓴이 줄을 흉내 내지 못하게), 긴 턴 하나는 줄에서 나눠 부분으로 준다
- 화면 도구 (`ui_view`·`ui_open` → `ui.request`, `hub/screen.rs`): 코어는 화면 상태를 모른다. 열 것(캔버스 이름·경로, 세션 앞부분)을 풀고 porchr-ui 연결마다 `ui.requested`를 보낸 뒤(`Desk::ask`), 모두 답하거나 `ANSWER_WAIT`(3초)가 지나면 모은 답을 준다. 답은 그 청을 받은 연결의 `ui.respond`만 받는다 (`UiConn::respond`). 청에는 기다리는 끝(`expiresTs`)이 있어 늦게 본 porchr-ui는 따르지 않는다: 에이전트가 답이 없었다고 들은 뒤에 화면이 바뀌지 않게. 연결의 보낼 줄은 약하게 쥔다 (`WeakSender`: 쥐고 있으면 연결이 끝나지 않는다). 따를지·어디에 열지는 porchr-ui(`src/agentui.rs`)가 정하고, 종류(`UiRequestKind`)를 칸으로 두어 화면에 청하는 다른 일도 같은 길을 쓸 수 있다. `[ui_tools] enabled = false`면 `--ui-tools`를 넘기지 않아 도구가 없다. e2e는 소켓에 붙는 porchr-ui 흉내로 전하는 길을, porchr-ui `tests/ui_tmux.sh`는 진짜 화면을 본다

## 세션 우편함·sub

- sub는 `session.json`의 `parentSessionId` 하나다 (깊이 한 단계, 폴더는 main 폴더와 그 아래: 코어가 검사한다). 에이전트가 띄운 sub는 `spawnedBy`도 있다 (끝 보고를 보낼 곳). sub의 MCP 서버는 `--sub`로 띄워 `session_spawn`·`flow_handoff`를 내놓지 않는다
- 원본은 받는 세션 폴더의 `inbox.jsonl` (`crates/porchr-core/src/inbox.rs`, 아직 전하지 않은 글만). 넣기·전하기·끝 보고·기다리기·받는 쪽 지키기는 `crates/porchr-core/src/hub/mailbox.rs`. 전하기는 어댑터의 보통 질문 보내기 하나로 한다 (틀은 `inbox::frame`)
- 턴 끝(`route.rs`): 부모의 글로 연 sub 턴이면 `turn_ended`를 남기기 **전에** 마지막 글을 부모 우편함에 넣고(`Hub::report_turn_end`), 남긴 뒤 이 세션의 우편함을 전한다. 코어가 뜰 때는 `Hub::deliver_waiting`이 끊긴 sub 턴을 `core_restarted`로 보고하고 남은 글을 전한다
- 받는 세션만 우회 모드면 잡아 둔 글(`held`)을 그 세션의 권한 요청(id `porchr-hold-<글 id>`)으로 묻는다. 잦기 제한·같은 글은 `hub/mailbox.rs`, 우편함 크기(`MAX_QUEUED`)는 `inbox.rs`의 상수, `[orchestration]` 설정은 요청마다 읽는다
- RPC: `session.message.send` `session.spawn` `session.result` `session.wait`, 오류 `INBOUND_REFUSED`·`RATE_LIMITED`·`DUPLICATE_MESSAGE`·`INBOX_FULL`·`SUB_LIMIT`·`BAD_PARENT`. CLI `porchr send [--from 세션]`, `porchr new --parent`
- 가짜 claude로 세션 여럿을 부리는 법은 위 "시험"의 `PORCHR_FAKE_SCRIPT_DIR`. Claude Code 자체의 세션끼리 메시지는 `PORCHR_FAKE_PEER` (`tests/fake_claude.py` 머리 주석)

## 사용량 한도 자동 이어 가기

- `crates/porchr-core/src/hub/autocontinue.rs`: 어댑터가 턴 끝 앞에 사용량 한도로 끝났다고 알리면(`UsageLimitHit`) 그 턴 끝 뒤 한도가 풀리길 기다렸다가 어댑터가 준 글로 턴을 연다 (원본 `by: porchr`, 이벤트 `auto_continue`). 기다리기는 벽시계로 몇 초마다 깨어 잰다 (잠든 동안 멈추는 시계로 재면 깨어난 뒤 늦는다)
- 보내기 전에는 다른 질문처럼 `Hub::ensure_sendable`을 지난다 (porchr 밖에서 열린 대화에는 보내지 않는다)
- 가짜 claude는 `PORCHR_FAKE_LIMIT`이면 처음 n번의 user 메시지를 사용량 한도로 끝낸다

## 흐름

- 원본은 상태 폴더의 `flows/<id>/flow.json`과 단계마다 보고 `NN-이름.md` (`crates/porchr-core/src/flow.rs`). 넘기기·사용자의 문·다음 단계 띄우기는 `crates/porchr-core/src/hub/flow.rs`
- 사용자의 문은 그 세션의 권한 요청(id `porchr-flow-<넘기기 id>`)이고 `Hub::respond_permission`이 코어에서 답한다 (잡아 둔 우편함 글 `porchr-hold-`와 같은 식). 그 턴이 끝나면 닫히고 넘기기도 지운다
- 승인한 넘기기는 `route.rs`의 턴 끝(과 프로세스 끝)에서 `Hub::flow_after_turn`이 다음 단계를 띄운다. 첫 글은 우편함의 전달 길로 (종류 `handoff`, 틀은 `inbox::handoff_frame`). 코어가 뜰 때는 `Hub::resume_flows`가 우편함 전하기보다 먼저
- RPC: `flow.list` `flow.get` `flow.handoff` `flow.wait`, 알림 `flows.changed` `flows.removed`

## 코어 수명 (porchr#58·#59)

- porchr-ui가 코어를 찾지 못해 띄우면 `porchr daemon --started-by porchr-ui` (`porchr-client` `MuxClient`, 숨은 인자). 코어는 `core.hello`의 `client`가 `rpc::UI_CLIENT`인 연결을 porchr-ui로 센다 (`hub::UiConn`, 연결이 닫히면 뺀다). 상태는 서브시스템 `Lifecycle`(`hub/lifecycle/state.rs`)
- porchr-ui가 띄운 코어에서 마지막 porchr-ui 연결이 떨어지면 그때 설정 `[core] on_ui_quit`을 읽는다 (`hub/lifecycle.rs`, 읽지 못하면 기본 drain): `keep`은 기록만, `drain`·`stop`은 drain을 시작한다 (`stop`은 porchr-ui가 닫기 전에 `core.shutdown`을 부르니, 여기 오는 것은 그 전에 끊긴 때다). 사용자가 띄운 코어는 아무것도 하지 않는다
- 수명 감시(`Hub::spawn_lifecycle_watch`): 1초마다·세션이 바뀔 때·drain을 시작할 때 깨어 `Hub::work`(도는 턴·답을 기다리는 턴·백그라운드 작업·drain이 기다릴 일: 답을 기다리지 않는 도는 턴, 백그라운드 작업, 다음 단계를 띄우는 중인 넘기기 `FlowSystem::starting_any`)를 본다. 답을 기다리는 턴에는 사용자의 답이나 쉬는 세션만 `session.wait`로 기다리는 턴도 든다 (`Lifecycle::note_wait`, porchr MCP 서버가 나눠 부르는 사이는 `WAIT_GRACE`). 잠자기 막기는 아래. 끄는 중인 앞 코어가 잠금을 쥐고 있으면 새 `porchr daemon`은 소켓이 받지 않는 것을 보고 잠금을 놓을 때까지 기다리고, 클라이언트는 띄운 코어가 살아 있는 동안 기다린다 (`--started-by`를 모르는 옛 porchr는 인자 없이 다시 띄운다). drain 중이면 기다릴 일이 `DRAIN_QUIET`(2초) 동안 없을 때 코어를 끈다 (턴 끝 → 우편함 글·흐름 다음 단계로 새 턴이 열리는 사이를 넘기지 않게). 그사이 porchr-ui가 붙으면 `Lifecycle::attach`가 drain을 그만둔다
- 잠자기 막기 (`awake.rs`): 같은 감시가 `[core] prevent_idle_sleep`(1초마다 다시 읽는다)이면, 턴 중인 세션이 있는 동안과 백그라운드 작업만 남은 동안(마지막 턴이 끝난 뒤 `background_awake_hours`까지, `Need`) macOS 전원 단언 둘을 쥔다: `PreventUserIdleSystemSleep`과, 잠깐씩만 깨는 상태(Dark Wake)에서도 듣는 `PreventSystemSleep`(전원을 연결했을 때만). 이름은 까닭대로(`Why::name`), 까닭이 바뀌면 새것을 쥔 뒤 앞의 것을 놓는다. 할 일이 없어진 뒤 `LINGER`(30초, 시험은 `PORCHR_TEST_AWAKE_LINGER_MS`)는 더 쥔다: 마지막 백그라운드 작업이 끝나고 에이전트가 스스로 턴을 열기까지(재니 2~8초) 턴도 작업도 없다. 단언은 프로세스가 끝나면 macOS가 거둔다. 다른 OS는 아무것도 하지 않는다
- RPC: `core.on_ui_quit` (부른 연결이 porchr-ui면 그것이 닫힐 때, 아니면 마지막 porchr-ui가 닫힐 때 할 일 `drain`·`stop`·`keep`·`none`과 도는 턴·답을 기다리는 턴·`busy`·`startedByUi`·`uiClients`·`draining`. porchr-ui의 닫기와 `porchr status`가 부른다). e2e `tests/e2e_fake.sh`가 drain·다시 붙으면 그만·keep·stop인데 끊김·사용자가 띄운 코어와 `pmset -g assertions`를 본다

## 세션 이름·트리 차례

- 이름: `session.json`에 자동 이름 `title`(에이전트 CLI의 제목, 출처 `titleSource`)과 사용자가 바꾼 이름 `userTitle`을 따로 둔다. 사용자 이름이 늘 이기고, 지우면 자동 이름으로 돌아간다 (자동 이름이 없으면 이름 없음: 화면은 세션 id). 목록의 `title`·`titleSource`는 `Session::info`가 고른다. 첫 질문은 이름이 되지 않는다 (그전 세션은 첫 질문의 앞부분이 출처 `prompt`로 남아 있을 수 있다). `/clear` 새 세션은 사용자 이름을 이어받지 않는다
- CLI 제목: 세션의 첫 질문을 보내자마자 (`Hub::send_prompt` → `Hub::title_after_prompt`, 턴이 도는 동안: Claude Code는 턴 도중에도 1초쯤에 답한다, 답은 따로 기다린다) `generate_session_title`을 묻고 받은 제목을 자동 이름(출처 `agent`)으로 둔다. 글은 그 턴을 연 글(`turn_prompt`, 슬래시 명령뿐인 질문·글로 열지 않은 턴은 빼고)이다. 답을 받지 못하면(답 없음·오류) 그 글을 기억해 두고 그 턴 끝이나 다음 질문을 보낼 때 같은 글로 다시, CLI가 제목 없음(`null`)으로 답하면 그 턴 끝에는 묻지 않고 다음 질문을 보낼 때 그 질문의 글로 다시 (짧은 첫 질문에 Claude Code 2.1.326이 `null`을 줬다. 합쳐 `TITLE_TRIES` 3번까지, `Session::take_title_request`·`title_answered`·`title_declined`·`title_unanswered`). 물은 것은 제목을 받았을 때 `session.json`의 `titleAsked`에 적는다 (`false`: 아직, `true`: 제목을 받았거나, 3번 다 받지 못했거나, 묻지 않고 지나갔다(못 하는 어댑터도), 칸이 없으면 그전 세션이라 이름이 없을 때만 묻는다). fork한 세션은 앞 세션의 이름으로 시작하고 첫 질문 때 다시 묻는다. `[claude] session_title = false`로 끈다 (물을 때 읽고, 읽지 못하면 묻지 않는다)
- CLI 쪽 이름: 사용자가 이름을 바꾸면 (`Hub::rename`) 프로세스가 있으면 `rename_session`을 보낸다. 알릴 이름은 사용자 이름, 지웠으면 그때 보이는 자동 이름이고, 사용자가 이름을 바꾼 적이 없으면 알리지 않는다. 고르기·적기·보내기는 세션의 이름 잠금 안에서 한 덩어리 (`Session::send_cli_name`: 두 곳에서 같이 바꿔도 마지막에 보낸 것이 적힌다). CLI에 마지막으로 알린 이름은 `session.json`의 `agentTitle`: 답 전에 적고 받지 못하면 되돌린다. 프로세스가 없었으면 다음에 띄운 뒤 알린다 (`Hub::tell_cli_name_after_launch`). 이어가기면 CLI가 이어 온 이름을 알릴 때까지(3초까지) 기다린 뒤 정하고, porchr에서 바꾼 이름이 이긴다
- Claude Code는 첫 턴이 돌 때 대화 기록을 쓴다: 첫 질문 전에 알린 이름도 그 턴에 남는다. 질문 없이 끝난 새 대화면 남지 않아서 `agentTitle`을 띄울 때의 값으로 되돌린다 (`Session::end_process_names`, 2.1.323으로 확인)
- CLI가 알린 이름(`session_title_changed`, `AgentSink::agent_title_changed`): porchr가 보냈고 답을 기다리는 이름이면 되돌림이다. `agentTitle`과 같으면 그대로. 아니면 사용자가 CLI 쪽에서 바꾼 것(`/rename`, 다른 곳에서 바꾼 뒤 이어가기)이라 사용자 이름으로 받고 `agentTitle`에 적는다 (다시 알리지 않는다)
- `session_renamed`는 기록일 뿐 활동이 아니다: 마지막 활동 시각(`updatedTs`, 코어가 다시 뜰 때도)과 턴의 마지막 글 잇기를 건드리지 않는다
- 순서 값: `session.json`의 `order` (없으면 `createdTs`). 같은 묶음(같은 폴더의 main끼리, 같은 main의 sub끼리) 안에서 큰 것이 위, 같으면 세션 id가 큰 것이 위. `session.reorder`는 먼저 묶음 전부를 그 차례로 놓고 같은 값을 아래부터 올려 서로 다르게 만든 뒤(올리기만 해서 새 세션은 여전히 맨 위) 두 값을 맞바꾼다. 값이 바뀐 세션은 모두 저장하고 알린다
- `/clear`로 갈린 새 세션은 앞 세션의 순서 값을 이어받지 않는다: 만든 시각이라 그 묶음 맨 위로 간다 (새 대화는 새 세션처럼 보인다)
- 폴더 차례: 상태 폴더의 `folder-order.json` 하나. 적힌 폴더가 그 차례로 위, 나머지는 그 뒤에 바이트 순 이름순. `folder.reorder`는 지금 차례(적힌 폴더 중 main이 남은 것 → 나머지)에서 두 자리를 바꿔 전부 다시 적는다 (`crates/porchr-core/src/hub/tree.rs`)
- `porchr ls`도 같은 차례로 보인다 (`tree_order`)
- RPC: `session.rename` `session.reorder` `folder.order` `folder.reorder`, 알림 `folders.changed` (이름·순서 값이 바뀌면 `sessions.changed`)

## 제어 요청

- 경계: `AgentProcess::control(ControlRequest, by)`는 보내기만 하고 기다릴 것(oneshot)을 돌려준다. 답은 경로 목록·바뀐 모드·제목·받음, 못 받으면 거절(CLI의 글·코드)·답 없음·못 한다 (`adapter.rs`). Claude 어댑터는 요청 id마다 기다리고 읽는 쪽이 그 id의 `control_response`를 넘긴다 (원본에는 그대로, 프로세스가 끝나면 남은 것은 답 없음, `porchr-claude/src/process.rs`)
- `session.file_suggestions` (`hub/control.rs`·`files.rs`, porchr#61): 후보는 늘 코어가 세션 폴더를 기준으로 만든다 (에이전트가 셸에서 `cd`해도 그대로). 세션 폴더 안은 `files.rs` 퍼지 (`ignore` crate, 맨 위부터 넓이 우선으로 2만 항목까지, 5초 캐시, 훑기는 한 번에 하나, 물은 폴더 자신은 뺀다, 앞 `./`는 뗀다), `../`(세션 폴더 기준)·`/`·`~/`로 시작하면 그 폴더 하나만 `read_dir` (`files::level`·`list_level`: `..`·`~`는 글자로 풀고 링크는 그대로, 마지막 `/` 뒤 글로 거른다, 숨은 것은 `.`으로 물을 때만, `.gitignore`는 보지 않는다). 넣을 글(`path`)은 claude가 상대 `@경로`를 푸는 폴더에 맞춘다: 그 폴더가 세션 폴더이고 턴이 돌지 않으면 상대, 아니거나 모르거나 턴이 도는 중이면(보낼 때까지 셸이 옮겨 갈 수 있다) 절대 경로, 밖의 후보는 늘 절대 경로라 셸 폴더를 묻지 않는다 (보일 글 `label`은 물은 모양). 맞추기는 대소문자 없이 NFC로 (macOS의 풀어 쓴 한글 이름). 같은 폴더인지는 경로 글로만 본다 (`canonicalize`를 부르지 않는다: 둘 다 실제 경로라 링크로만 다르면 절대 경로가 될 뿐 틀리지 않는다). 그 폴더는 프로세스가 있으면 CLI에 빈 글로 물은 답의 `cwd` (2초, `Hub::shell_cwd`), 없으면 세션 폴더 (다음 claude는 거기서 뜬다). 빈 글로 묻는 까닭: Claude Code 2.1.334·2.1.335는 빈 글이면 셸의 지금 폴더를 읽어 그 폴더를 싣지만, 글자가 있는 답의 `cwd`는 파일 색인의 폴더라 `cd` 직후에는 옛 폴더이기도 했다 (2.1.326 조사). 셸 폴더는 에이전트가 일할 때만 바뀌니 세션의 마지막 seq가 그대로인 동안 다시 쓴다 (`Session::known_shell_cwd`, 띄울 때마다 지운다. 모르는 동안은 매번 묻는다). 작업 폴더 밖 절대 경로의 `@`도 claude가 펼친다 (2.1.335 `-p` stream-json, default 권한 모드에서 도구 없이 붙였다, 2026-12-16)
- `session.permission_mode.set`: 세션마다 하나씩(`Session::mode_lock`), 15초 기한은 누른 때부터 (앞 바꾸기를 기다리는 것도 넣어). 지금 모드는 그 프로세스에서 CLI가 알린 마지막 모드(`session_state.permissionMode`: `initialize` 답, `status`, 바꾸기 답): 읽는 쪽만 고치고, 어댑터는 바꾸기 답을 넘기기 전에 머리줄을 고친다 → 빨리 여러 번 눌러도 한 칸씩. 띄운 직후 아직 알리지 않았으면 3초까지 기다리고, 그래도 모르면 띄울 때 넘긴 모드. 다음 모드 차례는 어댑터가 준다 (`AgentAdapter::next_permission_modes`). 프로세스가 없으면 `ensure_process`로 띄운 뒤
- 띄우기만 한 프로세스: `started`는 첫 질문을 보냈을 때 켠다 (`Hub::send_prompt` → `Session::note_prompted`). Claude Code는 첫 턴이 돌 때 대화 기록을 써서, 질문 없이 끝난 프로세스의 대화는 `--resume`할 수 없다
- RPC는 연결마다 차례대로 답한다: 권한 모드 바꾸기가 claude를 띄우는 동안(몇 초) 같은 연결의 다음 요청은 기다린다

## ACP 에이전트

- 공통 연결은 `crates/porchr-acp/src/conn.rs` (상태 기계, 프로세스를 모른다: 받은 줄과 porchr의 명령을 넣으면 보낼 줄과 이벤트가 나온다). 프로세스는 읽는 작업 하나가 쥔다 (`porchr-core/src/child.rs`의 `start`·`Talk`, Codex와 같이 쓴다)
- **여는 차례:** `initialize` → `session/new`(이어 가기면 `session/resume`, 없으면 `session/load`) → 모델 → effort → 권한 모드 → 받아 둔 질문. 다 건 뒤 권한 모드와 effort는 정말 그 값인지 다시 본다 (모델은 별명을 푼 이름으로 알리는 에이전트가 있어 받아들인 것으로 보고, 알린 이름이 다르면 화면이 표시한다). 하나라도 안 되면 질문을 보내지 않고 `error`를 남긴 뒤 프로세스를 끝낸다: 고른 권한 모드나 모델이 아닌 것으로 돌지 않게. 다음 질문이 처음부터 다시 연다. **걸기 전의 모드(에이전트 자기 설정)는 코어에 알리지 않는다**: 코어는 알린 모드를 세션 안에서 바꾼 것으로 보고 다음에 띄울 때 넘긴다. 도는 세션에서 모드를 바꾸는 동안 온 질문은 답 뒤에 보내고, 못 바꿨으면 보내지 않는다
- **대화 id는 에이전트가 정한다** (`AgentAdapter::names_conversations`, `AgentSink::opened`): porchr 세션 id와 다르다. 첫 글을 보내기 바로 전에 알린다: 그 전에 끝난 세션은 다음에 새로 연다 (`Pair::unopened`. 질문이 없던 대화는 남기지 않는 에이전트가 있다)
- **비밀 값:** 에이전트가 MCP 서버의 환경 변수·머리줄 값을 알림에 싣는 일이 있다. `mcpServers` 아래의 그 값만 가려 원본과 이벤트에 남긴다 (`mask.rs`). 나머지는 받은 글 그대로다
- **턴 밖의 글과 권한 요청:** 답 뒤에 늦게 온 것은 코어가 새 턴으로 연다. ACP에는 그 턴의 끝이 없어 1.5초 조용하면 어댑터가 닫는다 (답을 기다리는 권한 요청이 있으면 닫지 않는다). 스스로 연 턴의 시작과 끝을 자기 알림으로 주는 에이전트(Grok: `queue/changed`의 `runningPromptId`, 같은 id의 `turn_completed`)면 조용해도 기다렸다가 그 알림으로 닫는다 (`Flavor::turn_running`·`turn_ended`). 코어가 닫는 권한 요청에는 늘 거둔 것으로 답한다
- **띄울 때만 정하는 권한 모드** (`Flavor::permission_mode_at_launch`, 모드마다: Grok은 모두, Antigravity는 bypass만): 그 모드로 띄운 연결은 모드를 걸지 않고 띄운 모드를 지금 모드로 본다. 에이전트가 그보다 느슨한 모드로 돈다고 알리면(`reported_mode`) 바로 끝낸다. 바꾸기는 코어가 한다 (`Hub::relaunch_in_mode`): 질문 잠금 안에서 띄운 적이 없으면 고른 모드를 세션에 정하고, 있으면 세션 안에서 바꾼 모드로 적고(흐름의 다음 단계는 정한 모드만 잇는다) 입력을 닫아 그 뒤의 질문이 앞 모드의 프로세스에 가지 않게 하고, 닫히는 프로세스가 늦게 알린 모드는 받지 않는다 (`chosen_mode`)
- **고른 모드가 거짓이 되는 길** (Antigravity에서 재 본 것): 에이전트가 알리는 모드를 그대로 믿지 않는다. ① 사용자의 그 CLI 설정이 건 모드를 이기면 `Flavor::check_mode`가 띄우기 전과 바꾸기 전에 막고, 모드를 고르지 않은 세션이면 실제로 도는 모드의 이름을 알린다 (`Loose::instead`. 빼고 알리면 앞 프로세스의 모드가 머리줄에 남는다). 띄울 때의 설정으로 본다: 도는 프로세스는 고친 설정을 따르지 않는다 ② 도는 턴이 앞 모드로 끝나면(`Flavor::mode_after_turn`) 턴 중의 바꾸기를 코어(`ModeAfterTurn`)와 연결이 둘 다 거절한다: 코어가 턴이 없는 것을 본 뒤 질문이 먼저 갈 수 있다
- **묻지 않는 porchr 도구**를 넘길 인자가 없는 에이전트면, 층이 알아본 그 도구의 권한 요청(`Flavor::mcp_tool`)에 연결이 "이번만 허용"으로 답한다. "늘 허용"은 고르지 않는다 (에이전트의 설정에 남는다)
- **하위 에이전트**의 글은 다른 `sessionId`로 온다: 층이 알려 준 짝(`Flavor::child_session`)의 도구 호출 안쪽으로 (`_meta.porchr.parentToolCallId`). 짝을 모르면 `agent_output`
- **자체 알림**은 층이 진행 신호로 적은 것(`is_signal`)만 감춘다. 나머지는 `agent_output`으로 보인다 (원본에는 모두 남는다)
- **토큰**은 세션의 합으로 온다 (그 턴의 몫을 주는 에이전트는 `turn_tokens`: Grok, Antigravity): 앞 값에서 늘어난 몫만 그 턴의 것. 이어 간 대화의 첫 턴은 몫을 몰라 세지 않는다
- 새 에이전트는 `Flavor`를 하나 쓰고 `crates/porchr/src/main.rs`의 목록에 넣는다. 시험용 층 `acp-test`(`tests/fake_acp.py`)는 `PORCHR_TEST_ACP_BIN`이 있을 때만 들어간다

## Codex

- `codex app-server`에 바로 붙는다 (`crates/porchr-codex`). 줄마다 JSON-RPC인데 `jsonrpc` 칸이 없다. **실험 기능(`experimentalApi`)은 켜지 않는다**: 알리지 않고 바뀐다. 안정 스키마는 `codex app-server generate-json-schema --out <폴더>`로 본다
- 대화는 `conn.rs`(상태 기계), 권한 모드와 Codex 설정의 짝은 `policy.rs`, 항목을 공통 이벤트로 바꾸는 것은 `items.rs`. 아래는 0.180.0을 가짜 모델 서버에 물려 실제로 본 것이다
- **여는 차례:** `initialize` → `account/read`·`config/read` → `thread/start`·`thread/resume` → 받아 둔 질문. 로그인을 먼저 본다: 로그인하지 않은 턴은 1분 가까이 다시 잇기만 하다 끝난다
- **권한 모드:** 승인 정책·누가 승인하나·샌드박스를 묶은 이름이 Codex에 없어 porchr가 셋으로 묶어 `turn/start`마다 싣는다. 승인하는 쪽은 늘 `user`로 넘긴다: 넘기지 않으면 계정에 따라 Codex의 자동 심사가 대신 답한다. **한 프로세스는 끝까지 한 모드다** (`permission_mode_at_launch`: 바꾸면 코어가 다시 띄운다): 턴에 새 모드를 실어도 이미 띄운 하위 에이전트와 뒤에 남은 스크립트는 띄울 때의 권한으로 돌아서, bypass에서 manual로 바꾼 뒤에 묻지 않고 폴더 밖에 썼다. 대화를 연 답이 고른 것과 다르면(관리자가 묶어 둔 정책) 보내지 않는다. 모드를 고르지 않은 세션은 Codex 자기 설정대로다: 사용자가 만든 권한 묶음(`[permissions.<이름>]`)이면 답의 `sandbox`가 어림한 값이라 그것으로 이름을 붙이지 않는다
- **새 대화는 늘 읽기만 하는 샌드박스로 연다:** 쓸 수 있는 샌드박스로 열면 Codex가 그 폴더를 믿는 폴더로 사용자의 `config.toml`에 적는다. 고른 샌드박스는 턴에 싣는다 (모드를 고르지 않은 세션은 Codex가 하는 대로 둔다). 이어 가기는 적지 않으니 고른 것으로 연다: 목표가 있던 대화는 잇자마자 Codex가 연 설정으로 스스로 턴을 연다
- **대화 id는 첫 질문을 받아들인 뒤에 적는다:** 거절된 질문뿐인 대화는 Codex에 기록이 없어 이어 갈 수 없다
- **안내 글:** Codex는 MCP 서버의 안내 글을 앞의 50낱말쯤만 모델에 보인다. 개발자 안내(`developerInstructions`)로 다 싣고, 이 칸이 덮는 사용자의 `developer_instructions`를 그 앞에 둔다. MCP 도구를 기다리는 때도 넘긴다 (기본 1분은 `session_wait`보다 짧다)
- **멈추기**는 `turn/started`를 본 뒤에 보낸다: 그 전의 것은 "도는 턴이 없다"고 거절된다. 하위 에이전트의 턴도 같이 멈춘다
- **턴이 끝나도 도는 것** (명령, 하위 에이전트)은 `background_tasks`로 알린다. 멈춘 턴의 명령도 계속 돈다. 그것이 낸 이벤트는 모아 두었다가 다음 턴이 열리거나 그 일이 끝날 때 턴 하나로 낸다: 받는 대로 내면 그 일이 끝날 때까지 턴이 열려 있어 말을 걸 수 없다. 하위 에이전트의 권한 요청은 턴을 열어 묻고, 답하면 닫는다. 이어 간 대화에서 앞서 띄운 하위 에이전트가 다시 돌면 누가 띄웠는지 몰라도 도구 호출 하나를 만들어 그 안쪽으로 낸다. 부모의 턴 끝에 코어가 닫은 것은 다시 묻는다 (Codex는 답을 끝없이 기다린다)
- **스스로 연 턴:** 목표(`create_goal`)가 있으면 Codex가 턴을 잇달아 연다. 시작하자마자 코어의 턴을 연다 (`AgentSink::turn_opened`: 쉬고 있었으면 열고 참). 참이었던 쪽만 그 턴을 끝낸다: 거짓이면 사용자의 질문이 막 오는 중이다. 그 턴이 도는 사이에 보낸 `turn/start`는 그 턴에 합쳐진다 (답이 그 턴의 id이고 `turn/started`는 다시 오지 않는다)
- **원본에서 가리는 것:** 계정을 묻는 답의 이메일과 회사 이름, `config/read`의 답에서 porchr가 쓰지 않는 칸 전부 (MCP 서버와 모델 서버의 키가 통째로 온다). 기기 이름이 든 알림은 받지 않는다

## 이어받기·fork

- 규칙은 `crates/porchr-core/src/domain/` (crate 안 모듈, 바깥에는 `pub(crate)`): 짝 상태 표(`pair.rs`: session.json 칸 `started`·`agentSessionId`·`forkAgentSession` → 새로·이어 가기·fork할 차례, 띄우기·에이전트가 연 대화 id·턴 끝 대화 id → 다음 상태), "하나에만"(`claim.rs`: 나중에 만든 세션이 가진다), 띄우기 문(`gate.rs`: 기록 × 다른 곳에서 열림 → 띄움·MISSING·OPEN, 모르면 띄운다. 이미 떠 있는 프로세스에 보내기는 `gate::send`: 다른 곳에서 열림만 본다). 파일·잠금·프로세스·tokio·번역 글을 쓰면 `domain::isolation` 시험이 실패한다. `Hub`가 사실(세션 칸, 에이전트 기록·도는 프로세스)을 모아 묻는다: 띄우기 전 `Hub::launch_way`(`ensure_process`), 질문·우편함 글·한도 뒤 이어 가는 글을 보내기 전 `Hub::ensure_sendable`(프로세스가 없으면 `ensure_process`, 떠 있으면 그 대화의 `open_sessions`만: Claude Code는 porchr의 claude가 떠 있는 동안 다른 곳에서 같은 대화를 `--resume`해도 막지 않는다), 턴 끝 `route.rs`, 이어받기·fork `hub/agent.rs`
- 어댑터 경계: `SpawnSpec.fork_from`, `ControlRequest::ExportConversation`, 기록 읽기 `history_list`·`history_find`·`history_presence`·`open_sessions` (기본 구현은 "모름"). Claude는 `porchr-claude/src/history.rs`: 자리는 자식 claude의 환경으로 정한다 (`CLAUDE_CONFIG_DIR`는 `pass_env`로 넘길 때만, 아니면 자식 HOME의 `.claude`). 기록은 블로킹 읽기라 목록은 `spawn_blocking`에서
- 가짜 claude는 `PORCHR_FAKE_HISTORY`일 때만 기록을 읽고 쓴다 (`$CLAUDE_CONFIG_DIR`, 없으면 `$HOME/.claude`): 첫 글부터 기록, fork는 앞 대화를 베낀다, 없는 대화를 `--resume`하면 진짜처럼 바로 끝난다, `sessions/<pid>.json`, `export_conversation`. **e2e는 `HOME`과 `CLAUDE_CONFIG_DIR`를 시험 임시 폴더(`$TMPDIR`) 아래 빈 폴더로 둔다**: 코어는 그 자리를 읽으니, 가짜 claude로 코어를 띄우는 다른 시험(porchr-ui `ui_tmux.sh` 등)도 `HOME`을 빈 임시 폴더로 줘야 사용자의 진짜 `~/.claude`를 읽지 않는다 (진짜 기록 폴더가 읽히면 가짜 세션의 대화가 "없음"이라 이어 가기가 `AGENT_SESSION_MISSING`으로 막힌다)
- "하나에만"의 스냅숏(`Hub::holdings`)은 목록의 세션과 목록에 없지만 porchr 프로세스가 아직 붙은 세션이다. 지우는 중인 세션(목록에 `deleting`으로 남는다)은 가진 세션이 아니라 지우는 세션으로 센다: 다 지울 때까지 그 대화를 이어받지 않는다(`SESSION_DELETING`), 그 claude가 아직 떠 있으면 다른 세션도 띄우지 않는다. 띄우기 문이 막은 같은 까닭은 세션에 한 번만 (`Session::note_launch_block`), 우편함·이어 가기는 그 까닭을 또 남기지 않는다
- 세션 지우기 (porchr#25): `Hub::delete`가 세션 목록 잠금 안에서 지우는 중(`Session::deleting`)으로 표시하고 `session.json`에 적은 뒤 답한다. 뒤 작업이 질문 잠금을 기다렸다가 턴을 멈추고 프로세스를 닫고(`DELETE_CLOSE_AT_ONCE`개씩 같이) 휴지통으로 옮기고 색인을 지운 뒤(`spawn_blocking`) 목록에서 빼고 `sessions.removed`. 지우는 세션은 목록에 남으니 "받을 수 있는 세션인가"는 `hub::live_in`(목록 잠금 안)·`Hub::check_live`(질문 잠금 안, `SESSION_NOT_FOUND`/`SESSION_DELETING`)로 본다. `session.json`에 `deleting`이 남은 세션은 다음 코어가 `Hub::resume_deletes`로 마저 지운다
- 휴지통 (porchr#60): `hub/trash.rs`가 목록·크기(`trash.list`, 지운 때는 지울 때 남긴 `deleted.json`), 되살리기(`trash.restore`: 코어를 켠 채로 세션 목록 잠금 안에서 같은 세션 id를 보고 `sessions/<id>`로 옮긴 뒤 세션을 열어 목록에 넣는다, 부모가 목록에 없거나 sub·지우는 중이면 main으로, 열지 못하면 휴지통으로 되돌린다), 비우기(`trash.empty`: 항목 하나나 전부, 지우지 못한 것은 `failed`)를 맡는다. 항목은 폴더 이름이나 겹치지 않는 앞부분(4글자 이상). 파일 일은 블로킹이라 RPC 서버가 `spawn_blocking`으로 부른다. 오류 `TRASH_NOT_FOUND`·`TRASH_RESTORE_TAKEN`(앞부분이 여럿에 맞으면 `SESSION_AMBIGUOUS`). CLI `porchr trash [--json]`, `porchr trash restore <항목>`, `porchr trash empty <항목>|--all`
- RPC: `agent_session.list` `session.adopt`(그 CLI의 기록을 읽는 길이 없는 에이전트면 둘 다 거절한다: `AgentAdapter::can_adopt`, 지금은 Claude Code만 된다. 기록을 못 읽으면 id + `cwd`. 앞 대화를 받은 뒤 답한다: 30초(`EXPORT_WAIT`)까지 기다리고 못 받으면 `prior_conversation`의 `error`, 이어받기는 한 번에 하나씩) `session.fork`(띄우지 않고 바로 답한다), 오류 `AGENT_SESSION_NOT_FOUND`·`MISSING`·`TAKEN`·`OPEN`. CLI `porchr agent-sessions`, `porchr new --agent-session <id|이름> [--fork] [--cwd 폴더]`(taken 3, open_elsewhere 4), `porchr fork`

## 구독 사용량·모델 표시 이름

- 값은 에이전트 CLI가 준 것뿐이다 (porchr는 회사 API를 부르지 않는다). Claude: API 응답마다 오는 `rate_limit_event` → `rate_limit` 이벤트 (`normalize.rs` `rate_limit`, 창 `windows`는 `five_hour`·`seven_day`·나머지 이름순: serde_json은 키를 이름순으로 두어 CLI의 차례가 남지 않는다. `preserve_order`는 켜지 않는다: 켜면 porchr가 쓰는 JSON의 키 차례가 모두 바뀐다)
- 모으기: 어느 세션이든 에이전트가 알린 `rate_limit`을 남길 때마다(`Session`의 `AgentSink::event`) `usage.rs`의 `UsageStore::note`. `/clear`로 가른 새 세션 머리줄에 코어가 다시 내는 앞 세션의 값은 받은 값이 아니라 모으지 않는다 (그사이 다른 세션이 알린 새 값을 되돌리지 않게). 에이전트마다 가장 최근 값 하나. 내용이 앞 값과 다를 때만 `usage.changed`(`SessionChange::Usage`, 모든 연결)와 `<state>/usage.json` 쓰기(임시 파일 + rename), 같은 값이면 메모리의 받은 때·세션만 고친다 → 다시 뜬 코어의 받은 때·세션은 그 값이 처음 온 때·세션
- 머리줄의 모델(`session_state.model`) = CLI가 알린 지금 답하는 모델 (`normalize.rs` `ModelNow`): 본 에이전트의 답(`message.model`, 서브에이전트·`<synthetic>`은 빼고)이 지금 모델과 다르면 그것, `init`의 모델이 그 프로세스의 앞 `init`과 달라지면(`/model`) 그것, 둘 다 아직 없으면 `get_settings` 답의 `applied.model`, 그 뒤에도 다시 물은 `applied.model`이 앞 답과 달라졌으면(`/model` 뒤 턴 끝) 그것. plan 모드에서 Claude Code는 별칭 규칙으로 답하는 모델을 바꾸는데(haiku → sonnet) `-p`의 `init`은 그대로라서, porchr는 그 규칙을 따라 만들지 않고 답을 본다. 모델이 바뀐 턴에 effort를 다시 묻는 것은 `init`의 모델 기준 그대로
- 모델 표시 이름: `initialize` 답 `models[]`에서 그 모델의 줄 (`resolvedModel`이나 `value`가 같은 줄, `default` 줄은 맨 나중) → `session_state.modelName`. 모델이 바뀌면 이름을 모델과 같은 patch에 싣고, 이름이 없는 모델이면 이름 없이 모델만: 받는 쪽은 `model`이 온 patch의 `modelName`으로 바꾼다 (코어의 `merge_agent_state`도)
- 문맥 사용량(`usage_update`) = Claude Code 터미널 상태줄의 셈 (`normalize.rs` `ContextUsage`, 2.1.325로 맞대 보았다): `used`는 본 에이전트의 마지막 답 usage의 `input + cache_creation + cache_read`(출력은 빼고, `iterations`가 있으면 마지막 것), `size`는 그 답을 한 모델의 창 크기(그 프로세스에서 마지막으로 안 값, 모르면 내지 않는다). 창 크기는 띄울 때·`get_settings`를 다시 묻는 때 같이 묻는 제어 요청 `get_context_usage {detail: "summary"}` 답의 `model`·`rawMaxTokens`(없으면 `maxTokens`, 모델 이름이 없으면 창을 모르는 모델의 답에)로 먼저 알고(porchr#13: 그래서 첫 답부터), 턴 끝 `result.modelUsage[모델].contextWindow`가 오면 그것이 이긴다(칸 이름이 답의 모델 id와 다르면 칸의 `canonicalModel`로도 맞대고, `modelUsage`에 모델이 하나뿐이면 그 창). 답마다 내고(같은 값은 빼고) 턴 끝에는 누적 비용과 같이. `get_context_usage`의 오류 답(모르는 CLI)은 조용히 넘긴다
- 새로 고침 (porchr#14): `events.subscribe`(`core.hello`의 이름이 porchr CLI(`rpc::CLI_CLIENT`)인 연결은 빼고)·`usage.get`을 받으면(`rpc.rs`) `Hub::refresh_usage`(`hub/control.rs`)가 떠 있는 에이전트 프로세스에 `ControlRequest::Usage`(Claude `get_usage {skip_behaviors: true}`)를 묻는다. 구독한 세션의 프로세스가 먼저, 그다음 같은 에이전트의 떠 있는 다른 세션의 것 차례로(보내지 못했거나 거절·답이 없으면 다음 것), 하나도 없으면 묻지 않는다 (띄우지 않는다). 에이전트마다 `UsageStore::claim_ask`: 마지막으로 물은 때·받은 값의 `ts`에서 30초(`USAGE_REFRESH_GAP`, 시험은 `PORCHR_TEST_USAGE_REFRESH_MS`), 아무 데도 보내지 못했으면 `release_ask`. 답은 따로 도는 작업에서 기다리고(`usage.get {wait: true}`면 그 작업을 `USAGE_WAIT`까지 기다린 뒤 답한다: `porchr usage`) `UsageStore::note_asked`가 앞 값과 합친다(`merge`: 받는 창은 `five_hour`·`seven_day`와 앞 값에 있는 창만, 창마다 상태는 같은 창·같은 풀리는 때일 때만, 맨 위 상태는 가장 가까운 한도의 창이 풀렸으면 비운다, 답에 없는 창·가장 가까운 한도·추가 사용량은 앞 값) → 출처 `source: get_usage`. 물은 뒤에 이벤트 값이 이미 왔으면 답은 버린다. 모르는 모양(`ControlReply::Usage(None)`)·실패는 코어 기록에 에이전트마다 한 번(`first_failure`). 답 변환은 `normalize.rs` `usage_answer`(쓴 비율 ÷ 100, ISO → 초, 녹화 `fixtures/claude/control_usage.jsonl`). `get_context_usage` 답의 모델은 끝의 `[…]`를 뗀 이름으로도 맞댄다 (`base_model`)
- RPC: `usage.get`, 알림 `usage.changed`. CLI `porchr usage` (`--json`이면 `UsageResult` 그대로, 글에는 출처)
- 가짜 claude는 API를 부르는 턴마다 result 앞에 진짜 모양의 `rate_limit_event`를 낸다 (녹화의 줄 대신). 값은 `PORCHR_FAKE_USAGE_FILE`(턴마다 읽는다: 코어를 다시 띄우지 않고 바꾼다), 없으면 실제 기록의 값. initialize 답에는 녹화의 `models[]`. `get_settings`의 `applied.model`·`/clear` 뒤 init·각본 턴의 답은 녹화의 첫 init 모델이고, `PORCHR_FAKE_ANSWER_MODEL`이면 plan 모드처럼 init은 그대로 두고 그 모델이 답한다 (`message.model`·`message_start`·`modelUsage` 칸 이름). `get_context_usage`는 init 모델과 창 `PORCHR_FAKE_CONTEXT_WINDOW`(기본 1000000), `get_usage`는 `PORCHR_FAKE_GET_USAGE_FILE`(답 그대로)이 없으면 `rate_limit_event`와 같은 계정 값, `PORCHR_FAKE_OLD_CLI`면 둘 다 모르는 CLI처럼 오류

## 멈춘 턴 되감기 (porchr#27)

- 조건·차례는 `hub/rewind.rs` 머리 주석. 되감을 수 있는 턴은 `Hub::prompt`가 `Session::begin_prompt_turn`으로 연 턴뿐이다 (`RewindCandidate`: 그 글의 seq·글, 에이전트 이벤트가 오면 `Session::note_for_rewind`가 막는다, `session.cancel`의 `allowRewind`는 `Hub::cancel`이 멈추기를 보내기 전에 `note_cancel`). 다른 턴 열기(`begin_turn`·우편함·자동 이어 가기·에이전트가 연 턴)는 `reset_turn`이 지운다
- 턴 끝 (`route.rs` `ProcessSink::event`): `turn_ended`를 남기기 전에 `Hub::rewind_plan`이 정하고 `Session::hold_for_rewind` → `turn_ended`는 남지만 쉼이 되지 않는다 (상태는 running 그대로: 질문은 바쁨, 우편함 전하기·자동 이어 가기는 `in_turn`으로 막힌다). 남긴 뒤 `Hub::rewind_start`가 `ControlRequest::RewindPrompt`를 묻고 답을 따로 도는 작업에서 기다린다 (`REWIND_WAIT` 5초, 답을 읽는 것이 그 턴 끝을 넘긴 읽는 쪽이라 거기서 기다리면 막힌다). 답 → `turn_rewound` → `Session::end_rewind`(쉼) → 우편함 전하기. `session.prompt` RPC는 `Session::rewind_settled`로 답까지 기다린 뒤 받는다
- 잡아 두기마다 세대가 있다 (`hold_for_rewind`가 돌려주고 `RewindPlan`에 든다): 답은 그 세대일 때만 `turn_rewound`·쉼을 남긴다 (`Session::end_rewind`, 그 잠금 안에서 남겨 풀기와 엇갈리지 않는다). 그사이 풀렸으면 늦은 답이고 푼 까닭(`RewindRelease`: 에이전트가 턴을 열었다·프로세스가 끝났다·시간이 지났다)과 그 뒤 턴이 열렸나(`reset_turn`이 적는다)를 본다: 프로세스가 끝나 풀렸고 턴이 열리지 않았으면 `turn_rewound`, 아니면 다른 턴의 잡아 두기를 건드리지 않고 되감았다는 답이면 까닭에 맞는 글로 세션에 `error`. 시간이 지나 풀린 뒤에도 답을 받는다 (프로세스가 끝날 때까지). 되감았다는 답이면 잡아 두기를 풀기 전에 그 글을 제목 물을 글에서 뺀다. 되감을 턴의 끝에는 세션 제목을 다시 묻지 않고, 되감으면 그 글로는 제목을 묻지 않는다 (`forget_title_text`)
- 기다리는 동안: 에이전트가 스스로 턴을 열면 앞 턴을 쉼으로 닫고 새 턴 (잡아 두기를 푼다), 프로세스가 끝나면 턴 끝을 또 남기지 않는다, 멈추기는 할 일이 없다 (쉬는 claude에 `interrupt`를 보내면 다음 턴이 멈춘 것으로 끝난다), 세션 지우기는 멈추지 않고 닫는다. 코어가 그사이 죽으면 다음 코어는 `turn_ended`를 턴 끝으로 본다 (`scan_turn`)
- Claude 어댑터: 마지막으로 보낸 글의 되돌림 uuid를 `normalize.rs` `Sent::last_echo`에 둔다 (되돌림이 그 글과 맞고 그 뒤 보낸 글이 없을 때만, 다른 글을 보내면 지운다). 그 uuid로 `rewind_conversation {target_message_uuid}`, 모르면 보내지 않고 거절 (`process.rs` `NO_REWIND_TARGET`). 답의 `rewound: false`(`target_not_found`)·오류 답은 거절
- 가짜 claude: 되돌린 uuid에 진짜 모양으로 답한다 (되감은 uuid는 그다음 `target_not_found`). `PORCHR_FAKE_REWIND_FAIL`이면 늘 `rewound: false`, `PORCHR_FAKE_OLD_CLI`면 오류. 대화를 기억하지 않으니 되감아도 다음 턴은 녹화의 다음 턴이다 (녹화 `fixtures/claude/rewind.jsonl`: 턴마다 생각 30조각 뒤 글 30조각)
- 실제 Claude Code와는 `tests/real_claude.sh rewind`로 맞댄다. 2.1.334: 되감은 뒤 다음 턴도, 닫고 `--resume`한 프로세스도 그 글을 모르고, `export_conversation`은 되감은 갈래만 내보낸다. 대화의 첫 글을 되감아도 `porchr agent-sessions`의 첫 글은 그 글 그대로다 (기록 파일에 그 줄이 남는다)

## 질문에 붙인 그림 (porchr#30)

- 코어 `images.rs`: 받을 수 있나(`accept`: 형식·base64·한도·바이트 머리 `sniff`), 세션 폴더 `images/`에 쓰기(`save`: 폴더의 가장 큰 번호 + 1, 덮어쓰지 않는다), `file_uri`. `Hub::prompt_with_images`가 잠금 전에 `accept`, `ensure_sendable` 뒤 턴을 열기 전에 `save`, `Session::begin_prompt_turn`이 글 조각 뒤 `resource_link` 조각을 남긴다
- 어댑터: `AgentProcess::prompt_with_images` (기본은 그림이 있으면 오류라 시험용 가짜 프로세스는 고치지 않아도 된다). Claude는 `process.rs` `user_content`, 되돌림은 `normalize.rs` `Sent::queue`에 보낸 `message.content`의 열쇠 `EchoKey`(글이면 글, 그림이 있으면 글 블록을 이은 글 + 그림 수: Claude Code가 큰 그림을 다시 인코딩해 되돌린다)를 두고 맞댄다 (되감기 키 `last_echo`는 글). 가짜 claude `PORCHR_FAKE_REPLAY_REENCODE`는 되돌림의 그림을 바꾼다
- CLI `porchr prompt --image`는 `main.rs` `read_prompt_images` (`images::sniff`). 가짜 claude는 배열 내용을 받아 `PORCHR_FAKE_PROMPT_LOG`에 `images`(형식·sha256)를 남긴다

## 검색

- 색인에 넣는 곳은 `Session::index_search` 하나다: 넣은 마지막 seq 뒤를 JSONL에서 읽어 `search::message_docs`로 묶는다. 턴 끝(`turn_ended`를 알리기 전), 프로세스가 끝날 때, 코어 시작(`Hub::spawn_search_catch_up`, 뒤에서)에 부른다. 턴이 도는 중이면 마지막으로 끝난 턴까지만
- 찾는 뜻은 `search::matches_all`이 원본이다: 글을 `search::fold`(porchr-ui `/` 찾기와 같다)로 접어 글자 그대로 찾는다. SQLite는 접은 글을 trigram으로 색인하고, 한두 글자는 `instr`로 찾는다. 계약 시험(`index::search_contract`)과 차분 시험(`porchr-index-sqlite/tests/differential.rs`)이 같은 뜻인지 본다
- 보낸 글 목록 (`prompt_history.list`, `hub/history.rs`, porchr#26): 검색 색인의 질문 문서(종류 `user`)를 찾는 말 없이 `SearchIndex::page`로 최신 순으로 읽고, 아직 색인에 들지 않은 받은 글(도는 턴의 질문)은 `Session::begin_turn`이 메모리에 둔 것(`Session::unindexed_prompts`, 색인에 넣으면 뺀다)과 합친다. 기록 파일은 다시 읽지 않는다 (입력창이 키마다 묻고 기다린다): 붙여 보낸 그림(porchr#33)만 고른 글마다 기록의 그 글 바로 뒤를 조금 읽는다 (`Session::prompt_images`: 체크포인트에서 `EventReader::read_between`, 찾는 seq까지는 줄 머리의 `{"seq":N,`만 보고 풀지 않는다. 세션 폴더에 `images/`가 없고 글에 `[Image #`도 없으면 읽지 않는다). 같은 글을 빼다 모자라면 다음 쪽. SQLite는 종류 하나에 세션을 많이(색인에 든 세션의 1/4 넘게) 고르면 `+session_id`로 세션 색인을 비켜 종류·시각 색인을 최신 순으로 훑는다 (통계 없이 세션이 많은 `IN` 목록도 세션 색인으로 풀어서)
- 색인 스키마를 바꾸면 `porchr-index-sqlite`의 `INDEX_SCHEMA`를 올린다 (옛 색인은 지우고 새로 만든다). 색인(SQL index)을 더하기만 하면(`IF NOT EXISTS`) 올리지 않는다: 옛 파일은 열 때 만든다
- 저장 형식: `session.json`·원본 줄의 모양은 `porchr-proto` `store`가 원본이고 `schema/raw.json`·`schema/session.json`에 스냅샷이 있다 (`PORCHR_UPDATE_SCHEMA=1 cargo test -p porchr-proto --test schema`). 지우거나 뜻을 바꾸면 `RAW_FORMAT`·`SESSION_FORMAT`을 올리고 옛 파일은 다시 쓰지 않고 읽을 때 옮긴다. e2e의 섞인 세션 장면은 `PORCHR_OLD_BIN=<그 전 porchr>`일 때만 돈다

## 릴리스

- **묶기·설치 시험:** 이 저장소와 `../porchr-ui`에서 `cargo build --release` → `bash tests/install_test.sh` (빈 HOME에서 `file://` 릴리스로 깔기·업그레이드·지우기·`--from-source`, porchr-nvim·porchr-code 폴더도. 사용자 HOME·코어에는 닿지 않는다). 묶기에 `../porchr-nvim`·`../porchr-code`도 나란히 있어야 한다 (`PORCHR_UI_DIR`·`PORCHR_NVIM_DIR`·`PORCHR_CODE_DIR`로 바꾼다)
- **`porchr update` 시험:** `cargo build` → `bash tests/update_test.sh` (빈 HOME, 가짜 릴리스·가짜 `brew`, GitHub 주소는 가로챈 curl이 임시 폴더로. 깐 방법 가리기·도는 코어·묻기). 깐 방법은 도는 실행 파일의 자리로 가린다 (`crates/porchr/src/update.rs`): Homebrew `Cellar/` 아래, 깐 것 목록(`install.toml`)에 있고 링크가 아닌 것, 나머지는 건드리지 않는다. `install.sh`의 인자(`--version`)와 환경 변수(`PORCHR_BIN_DIR`·`PORCHR_DATA_DIR`), 릴리스 자산 이름(`release.toml`·`install.sh`)을 바꾸면 깔려 있는 옛 porchr의 `porchr update`가 깨진다
- **손으로 묶기:** `install/package.sh --out dist --prebuilt` (이 컴퓨터 target만), 두 target은 `--target aarch64-apple-darwin --target x86_64-apple-darwin` (rustup으로 두 target의 표준 라이브러리가 있어야 한다. Homebrew rust에는 x86_64가 없다). 버전·프로토콜·플러그인 API(porchr-nvim 매니페스트, porchr-code `porchr-bundle.toml`과 그 안 플러그인 매니페스트마다의 `api`)를 소스와 `install/releases.toml`에 맞춰 보고, 맞지 않으면 묶지 않는다. 판 번호에 `-`가 든 개발 판은 목록에 없어도 묶는다. 자산은 `porchr-<v>-<target>.tar.gz`, `porchr-ui-<v>-<target>.tar.gz`, `porchr-nvim-<v>.tar.gz`, `porchr-code-<v>.tar.gz`, `install.sh`, `release.toml`, `porchr.rb`, `SHA256SUMS` (`install/package.sh` 머리 주석)
- **내는 순서:** ① 네 저장소의 판을 올린다 (이 workspace, porchr-ui `Cargo.toml`, porchr-nvim 매니페스트, porchr-code `porchr-bundle.toml`과 그 안 플러그인 매니페스트 모두: `package.sh`가 묶음 판과 같은지 본다) ② `install/releases.toml` 맨 위에 줄을 더한다 (`porchr_code`도, 시험한 Claude Code·Grok·Antigravity·Codex CLI) ①②는 네 저장소 같은 이름 브랜치의 pull request로, 이 저장소를 먼저 합치고 바로 porchr-ui를 합친다 (porchr-ui의 `Cargo.lock`에 이 저장소 crate의 판이 적혀 있어, 그사이 porchr-ui의 시험은 `--locked`에서 멈춘다) ③ 합친 뒤 porchr-ui·porchr-nvim·porchr-code의 `main`에 태그 `v<판>`을 push ④ 이 저장소의 `main`에 태그 `v<판>`을 push하면 `.github/workflows/release.yml`이 macOS 두 target을 묶어 GitHub Release 초안을 만든다 ⑤ 릴리스 노트(시험한 에이전트 CLI, 바뀐 기본값)를 적고 낸다 ⑥ 자산의 `porchr.rb`(porchr·porchr-ui·porchr-nvim·porchr-code를 같이 까는 formula 하나)를 tap 저장소(`porchr/homebrew-tap`)의 `Formula/`에 넣는다
- **비밀값 훑기:** 내기 전에 네 저장소에서 `gitleaks git . --log-opts=--all` (porchr·porchr-ui·porchr-nvim은 2026-11-10 이력 전체 0건). 아는 오탐(녹화의 `api_message_id` 등)은 저장소마다 `.gitleaks.toml`에서 뺀다. 녹화에는 claude.ai 커넥터·스킬 이름 목록(`init`)이 남는다: 값이 아니라 이름이다
- private인 동안 workflow는 secret `PORCHR_CHECKOUT_TOKEN`(네 저장소 읽기)이 있어야 옆 저장소를 받는다. public 뒤에는 필요 없다. private 저장소의 macOS 러너는 분 값이 비싸다 (GitHub 문서, macOS $0.062/분). public 저장소는 세지 않는다
- 업그레이드 때 도는 코어의 바이너리는 바꾸지 않는다: 설치 스크립트는 새 파일을 옆에 쓰고 이름을 바꾼다. 코어가 띄우는 `porchr mcp`는 코어가 뜰 때의 경로(링크를 풀지 않은 `current_exe`)라 brew가 옛 판 폴더를 지워도 깨지지 않는다 (2026-11-07 확인). 대신 그 경로에는 이제 새 바이너리가 있어서, 프로토콜을 바꾼 판으로 올린 뒤 옛 코어가 새로 띄운 claude에서는 porchr MCP 서버가 뜨지 않거나 도구가 안 될 수 있다 (옛 코어가 넘기는 인자를 새 판이 모르면: 맥락 보드를 지운 판은 `--no-board`. `porchr stop` 뒤 새 코어부터 된다. 판 차이 알림이 그것을 권한다)
- porchr-ui가 코어 crate를 경로로 가져오는 동안은 porchr 판을 올리면 porchr-ui도 lock 파일만 고친 새 판으로 같이 태그한다 (`--locked`, `install/releases.toml` 머리 주석)
- 설치 스크립트가 지키는 것 (`tests/install_test.sh` 끝 장면): 바이너리 자리가 파일이 아니면 아무것도 바꾸지 않고 멈춘다, 플러그인 폴더는 깐 것 목록에 있고 `.git`이 없을 때만 바꾼다, 깐 것 목록이 없으면 지우지 않는다, 도는 코어는 목록에 있는 porchr로 묻는다, 본문은 끝 줄의 `main`이 불러서 받다가 끊겨도 반쯤 돌지 않는다
