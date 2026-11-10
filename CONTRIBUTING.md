# Contributing · 기여하기

English below, [한국어](#한국어) after it.

porchr is early and has one maintainer. Bug reports, questions, and ideas are very welcome as issues. For a larger change, open an issue first so we can agree on the shape before you write code.

## Before anything: the philosophy

Read [PHILOSOPHY.md](PHILOSOPHY.md). Changes that go against it are not merged, however useful. The ones people run into most:

- Agent output is shown as it is: no trimming, dropping, or rewording (1–2). Only how it looks may change.
- Anything porchr adds to the agent's input must be listed in the README tables and recorded in `agent_launch` (3).
- porchr never approves for the user and never writes the user's or the agent's config files (8–9).

## Where a change goes

| Repository | What belongs there |
|---|---|
| [porchr](https://github.com/porchr/porchr) | Core daemon, agent adapters, the store, search, the context board, MCP tools, the CLI, the protocol (`porchr-proto`), the install script |
| [porchr-ui](https://github.com/porchr/porchr-ui) | Drawing, windows, the editing engine, the plugin API: **features** |
| [porchr-nvim](https://github.com/porchr/porchr-nvim) | Which key runs which porchr-ui action: **how to use it** |

A new behavior in porchr-ui usually needs an action in porchr-ui and a key in porchr-nvim ([ADR-0016](docs/adr/0016-ui-plugin-boundary.md)).

## Building and testing

Clone the three repositories side by side; porchr-ui builds against `../porchr`. You need Rust (1.85 or later) and, for the end-to-end and screen tests, `python3` (the fake claude) and `tmux`; the nvim parity tests need `nvim`.

```sh
git clone https://github.com/porchr/porchr
git clone https://github.com/porchr/porchr-ui
git clone https://github.com/porchr/porchr-nvim
cd porchr
cargo test --workspace
cargo clippy --workspace --all-targets
cargo build && bash tests/e2e_fake.sh     # the whole core with a fake claude (no subscription use)
```

More (schema snapshots, recordings, install tests, release steps): [README.dev.md](README.dev.md) (in Korean).

- If you change the public protocol, regenerate `schema/protocol.json` with `PORCHR_UPDATE_SCHEMA=1 cargo test -p porchr-proto --test schema`. Removing anything needs a new `PROTOCOL_VERSION` ([ADR-0012](docs/adr/0012-core-ui-protocol.md)).
- New recordings in `fixtures/claude/` must have paths, accounts, and emails masked (`fixtures/README.md`).
- Tests against a real `claude` cost subscription usage; the fake one covers almost everything.

## Commits and pull requests

- One feature piece per commit, with its tests in the same commit. Every commit builds and passes the unit tests.
- Subject in [Conventional Commits](https://www.conventionalcommits.org) form: `type(scope): description`. Types: `feat` `fix` `refactor` `perf` `test` `docs` `chore`. Scopes are crates or areas: `proto` `core` `claude` `mcp` `cli` `ui` `nvim` `board` `search` …
- Code comments and commit messages are in Korean for now. English is fine in issues, pull requests, and your commits.
- Open the pull request against `main`. The maintainer merges with a merge commit (no squash), so keep the history of your branch readable.
- User-facing text comes in English and Korean: the `locales/*.yml` files of each crate in Rust, `m "한국어" "English"` in the install script. Tests check that both exist. If you can't write one of them, say so in the pull request.

## License

By contributing you agree that your contribution is licensed under [Apache-2.0](LICENSE), like the rest of the project.

---

## 한국어

porchr는 초기이고 관리하는 사람이 한 명이다. 고장 신고·질문·제안은 이슈로 언제든 반긴다. 큰 변경은 코드를 쓰기 전에 이슈부터 열어 모양을 같이 정한다.

### 먼저: 철학

[PHILOSOPHY.ko.md](PHILOSOPHY.ko.md)를 먼저 읽는다. 여기에 어긋나는 변경은 쓸모가 있어도 합치지 않는다. 자주 닿는 것:

- 에이전트 출력은 그대로 보인다. 자르거나 빼거나 고쳐 쓰지 않는다 (1~2번). 바꿀 수 있는 것은 보이는 모양뿐이다
- porchr가 에이전트 입력에 더하는 것은 README 표에 적고 `agent_launch`에 남긴다 (3번)
- porchr는 사용자 대신 승인하지 않고, 사용자·에이전트의 설정 파일을 고쳐 쓰지 않는다 (8~9번)

### 어디에 넣나

| 저장소 | 넣는 것 |
|---|---|
| [porchr](https://github.com/porchr/porchr) | 코어 데몬, 에이전트 어댑터, 저장소, 검색, 맥락 보드, MCP 도구, CLI, 프로토콜(`porchr-proto`), 설치 스크립트 |
| [porchr-ui](https://github.com/porchr/porchr-ui) | 그리기, 창, 편집 엔진, 플러그인 API: **기능** |
| [porchr-nvim](https://github.com/porchr/porchr-nvim) | 어느 키가 porchr-ui의 어느 동작을 부르나: **쓰는 법** |

porchr-ui에 새 동작을 넣으면 보통 porchr-ui에 동작 하나, porchr-nvim에 키 하나가 든다 ([ADR-0016](docs/adr/0016-ui-plugin-boundary.md)).

### 빌드와 시험

세 저장소를 나란히 받는다. porchr-ui는 `../porchr`를 가져와 빌드한다. Rust(1.85 이상)가 있어야 하고, e2e·화면 시험에는 `python3`(가짜 claude)과 `tmux`, nvim 맞대기 시험에는 `nvim`이 있어야 한다. 명령은 위 영어 쪽과 같다. 자세한 것(스키마 스냅샷, 녹화, 설치 시험, 릴리스 순서)은 [README.dev.md](README.dev.md).

- 공개 프로토콜을 바꾸면 `PORCHR_UPDATE_SCHEMA=1 cargo test -p porchr-proto --test schema`로 `schema/protocol.json`을 다시 쓴다. 무언가를 지우면 `PROTOCOL_VERSION`을 올린다 ([ADR-0012](docs/adr/0012-core-ui-protocol.md))
- `fixtures/claude/`에 녹화를 넣을 때는 경로·계정·이메일을 가린다 (`fixtures/README.md`)
- 실제 `claude`로 하는 시험은 구독 사용량이 든다. 가짜 claude로 거의 다 본다

### 커밋과 pull request

- 기능 조각마다 커밋 하나, 그 시험도 같은 커밋에. 커밋마다 빌드와 단위 시험이 지나야 한다
- 제목은 [Conventional Commits](https://www.conventionalcommits.org) 모양 `종류(범위): 설명`. 종류는 `feat` `fix` `refactor` `perf` `test` `docs` `chore`, 범위는 crate나 영역 (`proto` `core` `claude` `mcp` `cli` `ui` `nvim` `board` `search` …)
- 코드 주석과 커밋 메시지는 지금 한국어로 쓴다. 이슈·pull request·보내는 커밋은 영어도 된다
- pull request는 `main`에 연다. 합칠 때는 합치기 커밋으로 합친다 (squash 하지 않는다). 브랜치의 이력을 읽기 좋게 둔다
- 사용자가 보는 글은 영어·한국어 두 언어다: Rust는 crate마다 `locales/*.yml`, 설치 스크립트는 `m "한국어" "English"`. 시험이 두 언어가 다 있는지 본다. 한쪽을 쓰기 어려우면 pull request에 적는다

### 라이선스

기여한 것은 프로젝트의 나머지와 같이 [Apache-2.0](LICENSE)으로 낸다는 데 동의한 것으로 본다.
