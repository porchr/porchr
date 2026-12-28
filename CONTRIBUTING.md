# Contributing · 기여하기

English below, [한국어](#한국어) after it.

porchr is early and has one maintainer. Bug reports, questions, and ideas are very welcome as issues. For a larger change, open an issue first so we can agree on the shape before you write code.

## Before anything: what porchr won't change

Changes that go against these rules are not merged, however useful. The ones people run into most:

- Agent output is shown as it is: no trimming, dropping, or rewording. Only how it looks may change; the few exceptions are listed in [What porchr touches in claude's output](docs/guide.md#what-porchr-touches-in-claudes-output).
- Anything porchr adds to the agent's input must be listed in the tables of [What porchr adds to claude](docs/guide.md#what-porchr-adds-to-claude) and recorded in `agent_launch`.
- porchr never approves for the user and never writes the user's or the agent's config files.
- A problem in an agent's output belongs to that agent CLI: porchr doesn't patch it up. Report it to the CLI's maker.
- A problem a third-party plugin causes (a hard-to-read screen, output it cuts differently) is for that plugin's author and users. porchr answers for the core, porchr-ui and the default plugins it installs.

What porchr stays out of is also in the guide: [What porchr doesn't do](docs/guide.md#what-porchr-doesnt-do).

## Where a change goes

| Repository | What belongs there |
|---|---|
| [porchr](https://github.com/porchr/porchr) | Core daemon, agent adapters, the store, search, MCP tools, the CLI, the protocol (`porchr-proto`), the install script |
| [porchr-ui](https://github.com/porchr/porchr-ui) | The engine: drawing, windows, key handling, the editing engine, the conversation text, the actions, the reading API for plugins, and what the engine guards (answers to permission requests, confirm windows, the first-run window): **features** |
| [porchr-code](https://github.com/porchr/porchr-code) | The default screens, as plugins: layout, session tree, status lines, answer pane, pickers, notifications, themes. Its `keymap/` is the normal control plugin |
| [porchr-nvim](https://github.com/porchr/porchr-nvim) | Which key runs which porchr-ui action, nvim-style: **how to use it** |

A new behavior usually needs an action or a reading API in porchr-ui, a screen part in porchr-code if it shows something, and keys: global keys in the control plugins (porchr-nvim, and porchr-code's `keymap/` for the normal controls), keys inside a screen part's own window in that screen plugin, for each control style. The plugin API is described in [porchr-ui docs/plugin-api.md](https://github.com/porchr/porchr-ui/blob/main/docs/plugin-api.md).

## Building and testing

Clone the four repositories side by side; porchr-ui builds against `../porchr`, and its unit tests read `../porchr-nvim` and `../porchr-code`. You need Rust (1.85 or later) and, for the end-to-end and screen tests, `python3` (the fake claude) and `tmux`; the nvim parity tests need `nvim`.

```sh
git clone https://github.com/porchr/porchr
git clone https://github.com/porchr/porchr-ui
git clone https://github.com/porchr/porchr-nvim
git clone https://github.com/porchr/porchr-code
cd porchr
cargo test --workspace
cargo clippy --workspace --all-targets
cargo build && bash tests/e2e_fake.sh     # the whole core with a fake claude (no subscription use)
bash tests/e2e_acp.sh                     # the same with a fake ACP agent
bash tests/e2e_grok.sh                    # the same with a fake Grok
bash tests/e2e_antigravity.sh             # the same with a fake Antigravity CLI
bash tests/e2e_codex.sh                   # the same with a fake Codex CLI
```

More (schema snapshots, recordings, install tests, release steps): [README.dev.md](README.dev.md) (in Korean).

- If you change the public protocol, regenerate `schema/protocol.json` with `PORCHR_UPDATE_SCHEMA=1 cargo test -p porchr-proto --test schema`. Removing anything needs a new `PROTOCOL_VERSION`.
- New recordings in `fixtures/claude/` must have paths, accounts, and emails masked (`fixtures/README.md`).
- Tests against a real `claude` cost subscription usage; the fake one covers almost everything.

## Commits and pull requests

- One feature piece per commit, with its tests in the same commit. Every commit builds and passes the unit tests.
- Subject in [Conventional Commits](https://www.conventionalcommits.org) form: `type(scope): description`. Types: `feat` `fix` `refactor` `perf` `test` `docs` `chore`. Scopes are crates or areas: `proto` `core` `claude` `mcp` `cli` `ui` `nvim` `canvas` `search` … (in porchr-code, the plugin folder: `tree` `pickers` `statusline` …)
- Code comments and commit messages are in Korean for now. English is fine in issues, pull requests, and your commits.
- Open the pull request against `main`; a draft is fine while you are still working. Changes reach `main` only through pull requests, the maintainer's too. The maintainer merges with a merge commit (no squash), so keep the history of your branch readable.
- Each pull request to porchr and porchr-ui runs the unit tests on GitHub (macOS; for a first contribution, after the maintainer allows the run), and they have to pass before it can be merged. The end-to-end and screen tests don't run there: run the ones your change touches and say in the pull request what you ran.
- For a change that spans repositories, use the same branch name in each: the porchr-ui run takes the branch of that name from the other three, or `main` if there is none. It looks only in the porchr organization, not in forks. It doesn't start again when only another repository changes: re-run it after you push to a branch it takes.
- User-facing text comes in English and Korean: the `locales/*.yml` files of each crate in Rust, `m "한국어" "English"` in the install script, `L("한국어", "English")` with `porchr.lang()` in the Lua plugins (porchr-nvim, porchr-code). For the Rust text and the install script, tests check that both exist. If you can't write one of them, say so in the pull request.

## License

By contributing you agree that your contribution is licensed under [Apache-2.0](LICENSE), like the rest of the project.

---

## 한국어

porchr는 초기이고 관리하는 사람이 한 명이다. 고장 신고·질문·제안은 이슈로 언제든 반긴다. 큰 변경은 코드를 쓰기 전에 이슈부터 열어 모양을 같이 정한다.

### 먼저: porchr가 지키는 것

여기에 어긋나는 변경은 쓸모가 있어도 합치지 않는다. 자주 닿는 것:

- 에이전트 출력은 그대로 보인다. 자르거나 빼거나 고쳐 쓰지 않는다. 바꿀 수 있는 것은 보이는 모양뿐이다. 몇 안 되는 예외는 안내서 [porchr가 claude 출력에서 손대는 것](docs/guide.ko.md#porchr가-claude-출력에서-손대는-것)에 있다
- porchr가 에이전트 입력에 더하는 것은 [porchr가 claude에 더하는 것](docs/guide.ko.md#porchr가-claude에-더하는-것) 표에 적고 `agent_launch`에 남긴다
- porchr는 사용자 대신 승인하지 않고, 사용자·에이전트의 설정 파일을 고쳐 쓰지 않는다
- 에이전트 출력의 문제는 그 에이전트 CLI의 몫이다. porchr가 고쳐 주지 않는다. 그 CLI를 만든 곳에 알린다
- 제3자 플러그인이 일으킨 문제(읽기 어려운 화면, 출력을 다르게 자르는 것)는 그 플러그인 제작자와 사용자의 몫이다. porchr가 책임지는 것은 코어·porchr-ui·porchr가 깔아 주는 기본 플러그인이다

porchr가 하지 않는 일은 안내서의 [하지 않는 것](docs/guide.ko.md#하지-않는-것)에도 있다.

### 어디에 넣나

| 저장소 | 넣는 것 |
|---|---|
| [porchr](https://github.com/porchr/porchr) | 코어 데몬, 에이전트 어댑터, 저장소, 검색, MCP 도구, CLI, 프로토콜(`porchr-proto`), 설치 스크립트 |
| [porchr-ui](https://github.com/porchr/porchr-ui) | 엔진: 그리기, 창, 키 처리, 편집 엔진, 대화 글, 동작, 플러그인이 쓰는 읽기 API, 엔진이 지키는 것(권한 요청의 답, 확인 창, 처음 실행 창): **기능** |
| [porchr-code](https://github.com/porchr/porchr-code) | 기본 화면 (플러그인으로): 배치, 세션 트리, 상태 줄, 답 창, 고르기 창, 알림, 테마. 그 안 `keymap/`은 normal 조작 플러그인 |
| [porchr-nvim](https://github.com/porchr/porchr-nvim) | 어느 키가 porchr-ui의 어느 동작을 부르나, nvim식으로: **쓰는 법** |

새 동작을 넣으면 보통 porchr-ui에 동작이나 읽기 API, 무언가를 보이면 porchr-code에 화면 부품, 그리고 키가 든다: 전역 키는 조작 플러그인(porchr-nvim, normal 조작은 porchr-code `keymap/`)에, 화면 부품 자기 창 안의 키는 그 화면 플러그인에 조작 모양마다. 플러그인 API 안내는 [porchr-ui docs/plugin-api.ko.md](https://github.com/porchr/porchr-ui/blob/main/docs/plugin-api.ko.md).

### 빌드와 시험

네 저장소를 나란히 받는다. porchr-ui는 `../porchr`를 가져와 빌드하고, 그 단위 시험은 `../porchr-nvim`·`../porchr-code`를 읽는다. Rust(1.85 이상)가 있어야 하고, e2e·화면 시험에는 `python3`(가짜 claude)과 `tmux`, nvim 맞대기 시험에는 `nvim`이 있어야 한다. 명령은 위 영어 쪽과 같다. 자세한 것(스키마 스냅샷, 녹화, 설치 시험, 릴리스 순서)은 [README.dev.md](README.dev.md).

- 공개 프로토콜을 바꾸면 `PORCHR_UPDATE_SCHEMA=1 cargo test -p porchr-proto --test schema`로 `schema/protocol.json`을 다시 쓴다. 무언가를 지우면 `PROTOCOL_VERSION`을 올린다
- `fixtures/claude/`에 녹화를 넣을 때는 경로·계정·이메일을 가린다 (`fixtures/README.md`)
- 실제 `claude`로 하는 시험은 구독 사용량이 든다. 가짜 claude로 거의 다 본다

### 커밋과 pull request

- 기능 조각마다 커밋 하나, 그 시험도 같은 커밋에. 커밋마다 빌드와 단위 시험이 지나야 한다
- 제목은 [Conventional Commits](https://www.conventionalcommits.org) 모양 `종류(범위): 설명`. 종류는 `feat` `fix` `refactor` `perf` `test` `docs` `chore`, 범위는 crate나 영역 (`proto` `core` `claude` `mcp` `cli` `ui` `nvim` `canvas` `search` …, porchr-code에서는 플러그인 폴더: `tree` `pickers` `statusline` …)
- 코드 주석과 커밋 메시지는 지금 한국어로 쓴다. 이슈·pull request·보내는 커밋은 영어도 된다
- pull request는 `main`에 연다. 아직 만드는 중이면 draft로 열어도 된다. `main`은 관리하는 사람이 고친 것도 pull request로만 바뀐다. 합칠 때는 합치기 커밋으로 합친다 (squash 하지 않는다). 브랜치의 이력을 읽기 좋게 둔다
- porchr와 porchr-ui의 pull request마다 GitHub에서 단위 시험이 돈다 (macOS. 처음 기여할 때는 관리하는 사람이 실행을 허락한 뒤). 통과해야 합칠 수 있다. e2e와 화면 시험은 거기서 돌지 않는다: 고친 것이 닿는 것을 직접 돌리고, 무엇을 돌렸는지 pull request에 적는다
- 여러 저장소를 같이 고칠 때는 브랜치 이름을 같게 한다: porchr-ui의 시험은 나머지 셋에서 같은 이름의 브랜치를 받고, 없으면 `main`을 받는다. porchr 조직의 저장소만 보고 fork는 보지 않는다. 다른 저장소만 바뀌면 저절로 다시 돌지 않는다: 받는 브랜치에 push했으면 그 실행을 다시 돌린다
- 사용자가 보는 글은 영어·한국어 두 언어다: Rust는 crate마다 `locales/*.yml`, 설치 스크립트는 `m "한국어" "English"`, Lua 플러그인(porchr-nvim, porchr-code)은 `porchr.lang()`으로 `L("한국어", "English")`. Rust 글과 설치 스크립트는 시험이 두 언어가 다 있는지 본다. 한쪽을 쓰기 어려우면 pull request에 적는다

### 라이선스

기여한 것은 프로젝트의 나머지와 같이 [Apache-2.0](LICENSE)으로 낸다는 데 동의한 것으로 본다.
