[English](config.md) · 한국어

# porchr 설정

porchr는 사용자가 직접 쓰는 파일 둘을 읽는다:

- **`config.toml`**: 코어, `porchr` CLI, porchr-ui의 설정 (TOML)
- **`init.lua`**: porchr-ui의 키와 옵션 (Lua, 플러그인과 같은 API)

porchr는 이 파일들을 읽기만 한다. 만들지도 고쳐 쓰지도 않고, 설치 스크립트도 그렇다. 처음 실행 때 고른 권한 모드처럼 porchr 안에서 고른 것은 대신 상태 폴더에 둔다. 이 파일들이 없으면 porchr는 기본값으로 돈다.

## 파일 자리

| 무엇 | 기본 자리 | 바꾸는 것 |
|---|---|---|
| 설정 파일 | `~/.config/porchr/config.toml` | `PORCHR_CONFIG`(파일 경로), 없으면 `$XDG_CONFIG_HOME/porchr/config.toml` |
| 사용자 Lua 파일 | 설정 파일 옆의 `init.lua` | 설정 파일을 따라간다 |
| 사용자 테마 | 설정 파일 옆의 `themes/*.toml` | 설정 파일을 따라간다 |
| 상태 폴더 | `~/.local/state/porchr/` | `PORCHR_STATE_DIR` |
| 데이터 폴더 (깐 플러그인 `plugins/<이름>/`, 화면 묶음 `plugins/porchr-code/`, 설치 스크립트가 깐 것 목록 `install.toml`) | `~/.local/share/porchr/` | `PORCHR_DATA_DIR`, 없으면 `$XDG_DATA_HOME/porchr` |
| 코어 소켓 | `$TMPDIR/porchr/core.sock` | `PORCHR_SOCKET` (103바이트까지) |

- `XDG_STATE_HOME`·`XDG_RUNTIME_DIR`는 보지 않는다. `TMPDIR`가 없으면(Linux에서 흔하다) 소켓은 `/tmp/porchr/core.sock`이다.
- 소켓 폴더는 `0700`, 소켓은 `0600`으로 만든다: 내 사용자만 붙는다.
- 코어는 뒤에서 돈다. 코어가 필요한 첫 porchr 명령(`porchr ui`, `porchr new` …)이 코어를 띄우고, 코어는 그 명령의 환경 변수를 그대로 갖는다. 모든 porchr 명령에 같은 변수를 쓴다. 바꿨으면 `porchr stop`(도는 턴이 없을 때) 뒤에 다시 띄운다. porchr-ui가 띄운 코어가 마지막 porchr-ui가 닫힐 때 무엇을 하나는 [`[core] on_ui_quit`](#core)이다.

상태 폴더 안:

| 자리 | 무엇 |
|---|---|
| `sessions/<id>/` | 세션 하나: `session.json`, `events.jsonl`(공통 이벤트), `raw.jsonl`과 압축한 `raw.NNNN.jsonl.zst`(원본: 에이전트 CLI와 주고받은 줄), `inbox.jsonl`(아직 전하지 않은 우편함 글, 비면 없다) |
| `flows/<id>/` | 흐름 하나: `flow.json`과 단계마다 보고 `NN-이름.md` ([흐름](#flow)) |
| `logs/core.log` | 코어 기록. 코어가 찾은 설정 파일 문제도 여기에 적는다 |
| `core.lock` | 도는 코어가 쥔다: 상태 폴더 하나에 코어 하나다. 같은 상태 폴더로, 또는 상태 폴더가 달라도 같은 소켓으로 띄운 둘째 코어는 뜨지 않는다 (소켓 옆에도 잠금 `core.sock.lock`이 있다). 따로 띄우려면 `PORCHR_STATE_DIR`·`PORCHR_SOCKET`을 둘 다 따로 둔다 |
| `setup.json` | 처음 실행 답: 새 세션의 권한 모드, 조작 플러그인(이름만, porchr-ui가 읽는다). `porchr setup`이 둘을 보이고, `porchr setup --keymap <이름>`이 조작 플러그인을 남긴다 |
| `trash/<id>/` | 지운 세션 (`porchr rm`, 세션 트리에서 지우기). 세션마다 폴더 하나 (같은 세션을 또 지웠으면 `<id>-<밀리초>`). `porchr trash`가 크기와 같이 보이고, `porchr trash restore <항목>`이 코어를 켠 채로 되살리고, `porchr trash empty <항목>`·`--all`이 아주 지운다 ([안내서](guide.ko.md#처음-써-보기)) |
| `index.sqlite` | 검색 색인. 지워도 된다: `porchr stop` 뒤 `porchr reindex`가 세션 기록에서 다시 만든다 |
| `commands.json` | 에이전트·폴더마다 기억한 슬래시 명령 목록 (첫 질문 전 자동완성에 쓴다) |
| `folder-order.json` | 세션 트리에서 옮긴 폴더 차례 (`porchr ls`도 같은 차례). 적히지 않은 폴더는 그 뒤에 이름순 |
| `usage.json` | 에이전트마다 어느 세션에서든 에이전트 CLI가 마지막으로 알린 구독 사용률, 또는 코어가 떠 있는 claude에 물어 받은 값 (`source`: `event`·`get_usage`. `porchr usage`, 머리줄). 코어를 끄고 지워도 된다: 에이전트가 다음에 알리면 다시 찬다 |

그 밖의 변수 (개발·진단용):

| 변수 | 무엇 |
|---|---|
| `PORCHR_CLAUDE_BIN` | 코어가 띄우는 claude 실행 파일 (기본: `PATH`의 `claude`) |
| `PORCHR_GROK_BIN` | 코어가 띄우는 grok 실행 파일 (기본: `PATH`의 `grok`) |
| `PORCHR_ANTIGRAVITY_BIN` | 코어가 띄우는 agy 실행 파일 (기본: `PATH`의 `agy`) |
| `PORCHR_CODEX_BIN` | 코어가 띄우는 codex 실행 파일 (기본: `PATH`의 `codex`) |
| `PORCHR_BIN`, `PORCHR_UI_BIN` | 띄울 `porchr`와 `porchr-ui` (기본: 지금 실행 파일 옆의 것, 없으면 `PATH`) |
| `PORCHR_SCREEN_DIR` | 깐 porchr-code 대신 porchr-ui가 읽을 화면 묶음 폴더. `porchr ui --screen <폴더>`가 먼저다 ([플러그인](#플러그인)) |
| `PORCHR_UI_KEYLOG=<파일>` | porchr-ui가 받은 터미널 키 이벤트를 모두 그 파일에 적는다. 친 글자가 그대로 남으니 키를 진단할 때만 켠다 |
| `PORCHR_UI_CLIPBOARD=off` | porchr-ui가 시스템 클립보드를 건드리지 않는다 (화면 시험이 쓴다) |

설치 스크립트에는 따로 변수가 있다 (`PORCHR_BIN_DIR`, `PORCHR_RELEASE_URL`, `PORCHR_GIT_URL`). 목록은 [`install/install.sh`](../install/install.sh) 맨 위에 있다. `porchr update`도 `PORCHR_RELEASE_URL`을 읽는다.

## config.toml

파일이 없으면 모든 값이 기본값이다. 파일에는 맨 위 키 둘(`lang`·`default_agent`)과 표 여덟, 목록 둘(`[[defaults]]`·`[[pinned]]`: `[[…]]` 제목 하나가 항목 하나를 연다)이 있다. 부분마다 읽는 프로그램이 다르다:

| 부분 | 읽는 쪽 | 고치면 |
|---|---|---|
| `lang` | 코어, CLI, porchr-ui, 설치 스크립트 | 코어: 1초쯤 뒤 새 글부터. CLI·설치 스크립트: 다음 실행부터. porchr-ui: 다음에 띄울 때부터 |
| `default_agent` | 코어 | 다음에 만드는 세션부터. porchr-ui는 다시 붙을 때(다시 띄울 때) 읽는다 |
| `[claude] default_permission_mode`, `default_model`, `default_effort` (`[grok]`·`[antigravity]`·`[codex]`도) | 코어 | 세션의 claude를 처음 띄울 때 (1초쯤 뒤 띄우기 전 세션에 보인다: `default_model`·`default_effort`는 spec에, `default_permission_mode`는 띄울 때의 모드로) |
| `[claude] prompt_suggestions`, `pass_env` (`[grok]`·`[antigravity]`·`[codex]`의 `pass_env`도) | 코어 | 코어가 claude 프로세스를 다음에 띄울 때. 도는 프로세스는 띄울 때 받은 것 그대로다 (`porchr close <세션>`으로 끝내면 다음 질문 때 새로 띄운다) |
| `[claude] auto_continue_at_usage_limit` | 코어 | 다음에 사용량 한도로 끝나는 턴부터 |
| `[claude] session_title` | 코어 | 다음 질문부터 |
| `[[defaults]]` | 코어 | main 세션: 그 claude를 처음 띄울 때. sub·흐름의 다음 단계: 만들 때. 1초쯤 뒤 띄우기 전 세션에 보인다 (spec에, 띄울 때의 모드로) |
| `[[pinned]]` | 코어 | 1초쯤 뒤 (porchr-ui 모델 창이 따라간다) |
| `[canvas] enabled`, `keep` | 코어 | 코어가 claude 프로세스를 다음에 띄울 때. 도는 프로세스는 띄울 때 받은 것 그대로다 (`porchr close <세션>`으로 끝낸다) |
| `[ui_tools] enabled` | 코어 | 코어가 claude 프로세스를 다음에 띄울 때 (`[canvas]`와 같다) |
| `[core] on_ui_quit` | 코어 | 마지막 porchr-ui가 닫힐 때마다 읽는다 |
| `[core] prevent_idle_sleep`, `background_awake_hours` | 코어 | 1초쯤 뒤 |
| `[store] raw_keep_days` | 코어 | 코어가 뜰 때, 그 뒤 한 시간마다 |
| `[orchestration]` | 코어 | 다음 요청부터 (보내기·띄우기, sub의 턴 끝) |
| `[flow]` | 코어 | 다음 넘기기부터. `gate`가 정하는 "묻지 않는 도구"와 `flow_handoff` 설명의 흐름 단계·상한은 claude 프로세스를 다음에 띄울 때 |
| `[ui]` | porchr-ui | 다음에 porchr-ui를 띄울 때 |

어느 것도 코어를 다시 띄우지 않아도 된다.

**잘못 썼을 때.** 키를 검사한다:

- **코어** (맨 위, `[claude]`, `[grok]`, `[antigravity]`, `[codex]`, `[[defaults]]`, `[[pinned]]`, `[canvas]`, `[ui_tools]`, `[core]`, `[store]`, `[orchestration]`, `[flow]`): 모르는 키(오타, `[ui]` 밖에 쓴 porchr-ui 키), 모양이 틀린 값, `agent`가 없거나 `path`가 상대 경로인 `[[defaults]]` 항목, `name`이나 `agent`가 없는 `[[pinned]]` 항목이 있으면 코어는 파일을 읽지 못한다. 고칠 때까지 새 세션을 만들지 못하고(`porchr new`는 그 오류로 멈추고, porchr-ui는 새 세션을 열 때 그 오류를 보인다), 권한 모드를 아직 정하지 않은 세션은 claude를 띄우지 않고, 다른 세션은 `[claude]` 기본값으로 claude를 띄운다 (모델·effort를 아직 정하지 않은 세션은 `--model`·`--effort` 없이 띄우고 정하지 않은 채로 둔다: 고친 뒤 다음에 띄울 때 설정 파일 값으로 정한다). `[canvas] keep`은 빠지고(안내 글의 캔버스 부분은 그대로), `[[pinned]]` 목록은 비고, `[core]`의 `on_ui_quit`은 기본값으로, 잠자기 막기는 마지막으로 읽은 값으로 돌고, 원본은 지우지 않는다 (`logs/core.log`에만 적는다).
- **porchr-ui** (`[ui]`): `[ui]`에 모르는 키나 모양이 틀린 값이 있으면 porchr-ui는 `[ui]`를 읽지 못한다. 알리고 `[ui]` 전체를 기본값으로 돈다. 모르는 값(예: `notify = "loud"`)은 알리고 그 설정을 기본값으로 돈다 (`notify*` 키 셋은 한 설정으로 친다).
- **`lang`**: `"en"`·`"ko"`가 아닌 값이면 영어로 돌고 알린다 (CLI는 출력하고, porchr-ui는 알림으로 보이고, 코어는 `logs/core.log`에 적는다).

### lang

| 키 | 모양 | 기본값 | 하는 일 |
|---|---|---|---|
| `lang` | `"en"`, `"ko"` | 영어 | porchr 글의 언어. [글 언어](#글-언어) 참고 |

파일 맨 위, 어느 `[표]`보다도 앞에 둔다. TOML에서는 표 제목 뒤의 키가 그 표에 들기 때문이다. 설치 스크립트도 첫 표 앞의 `lang` 줄만 읽는다.

### default_agent

| 키 | 모양 | 기본값 | 하는 일 |
|---|---|---|---|
| `default_agent` | `"claude"`, `"grok"`, `"antigravity"`, `"codex"` | `"claude"` | 에이전트를 고르지 않고 연 새 세션의 에이전트 (`porchr new`, porchr-ui의 새 세션). 다른 에이전트로 열려면 `porchr new --agent`나 porchr-ui의 에이전트 고르기 창. sub는 고르지 않으면 그 main의 에이전트다 (`porchr new --parent <main> --agent <이름>`) |

`lang`처럼 파일 맨 위, 어느 `[표]`보다도 앞에 둔다.

### [claude]

Claude Code 세션의 설정이다. 다른 에이전트의 세션에는 쓰지 않는다.

| 키 | 모양 | 기본값 | 하는 일 |
|---|---|---|---|
| `default_permission_mode` | `"manual"`, `"auto"`, `"acceptEdits"`, `"plan"`, `"dontAsk"`, `"bypassPermissions"` | 없음 | 새 세션의 권한 모드. `claude --permission-mode`로 넘긴다. 처음 실행 답보다 먼저고(`[[defaults]]` 항목이 이것보다 먼저다), 이 값이 있는 동안 처음 실행 창은 뜨지 않는다. 다른 값이면 그 세션의 claude를 띄우지 않고 오류를 알린다. [무엇이 이기나](#무엇이-이기나) 참고 |
| `default_model` | 글 | 없음 | 새 세션의 모델. `claude --model`로 넘긴다. 값은 claude가 받는 이름 그대로다: 모델 목록(porchr-ui spec 창, `available_models` 이벤트)의 이름 (`opus`, `sonnet`, `haiku`, `claude-sonnet-4-6` …). 세션에서 고른 값과 `[[defaults]]` 항목이 먼저다. [모델·effort](#모델effort) 참고 |
| `default_effort` | `"low"`, `"medium"`, `"high"`, `"xhigh"`, `"max"` | 없음 | 새 세션의 effort. `claude --effort`로 넘긴다. 세션에서 고른 값과 `[[defaults]]` 항목이 먼저다. 다른 값이면 그 세션의 claude를 띄우지 않고 오류를 알린다. 모델이 받지 않는 단계는 claude가 낮추거나 무시한다 (porchr는 spec을 그대로 두고 다르다고 보인다). [모델·effort](#모델effort) 참고 |
| `prompt_suggestions` | bool | `true` | `--prompt-suggestions true`를 넘긴다: 턴이 끝나면 claude가 다음 질문을 짐작하고, porchr-ui가 빈 입력창에 흐리게 보인다 (Tab으로 받는다). 같은 모델이 만들어서 사용량이 조금 더 든다. `false`면 끈다. 사용량 경고 구간 등에서는 Claude Code가 만들지 않는다 ([문제 해결](troubleshooting.ko.md#다음-질문-추천이-안-뜬다)) |
| `pass_env` | 이름 목록 | `[]` | porchr가 빼는 환경 변수라도 claude에 넘길 이름. porchr는 claude의 환경에서 `CLAUDE*`, `ANTHROPIC*`, `HERDR_*`, `ORCA_*`, `TMUX`, `TMUX_PANE`을 뺀다. 코어를 띄운 곳의 변수가 물려 들어가지 않게, API 키가 구독 로그인을 대신하지 않게 하려는 것이다. 이름은 정확히 같아야 한다 (패턴은 안 된다). 다른 변수는 원래 넘어간다. 값은 코어의 환경에서 온다. `CLAUDE_CONFIG_DIR`를 넘기면 porchr가 읽는 Claude Code 기록 자리(이어받기 목록·이어 가기 전 확인)도 그 폴더가 된다 (넘기지 않으면 `~/.claude`, [안내서](guide.ko.md#porchr가-읽는-claude-code-파일)) |
| `session_title` | bool | `true` | 세션의 첫 질문을 보내자마자 claude에 세션 제목을 한 번 물어(`generate_session_title`, 턴이 도는 동안, 1초쯤에 답한다) 세션 이름으로 쓴다 (답을 받지 못하면 다시, claude가 제목 없음으로 답하면(짧은 질문 등) 다음 질문의 글로 다시, 합쳐 3번까지). 작은 모델 호출 하나라 사용량이 조금 든다. Claude Code 자기 기록에도 그 제목이 남는다 (`ai-title`). 사용자가 정한 이름(`porchr rename`, porchr-ui)이 늘 이긴다. 슬래시 명령뿐인 질문은 건너뛰고 다음 질문의 글로 묻는다. 첫 질문 자체는 이름이 되지 않는다: `false`이거나 제목이 오지 않으면 이름이 없고 세션 id를 보인다. 파일을 읽지 못하면(설정 오류) 묻지 않는다 |
| `auto_continue_at_usage_limit` | bool | Claude Code 설정 `autoContinueAtUsageLimit`, 그것도 없으면 `true` | 턴이 구독 사용량 한도(5시간 등)로 끝나면 한도가 풀리길 기다렸다가 1분 뒤 Claude Code 터미널이 그때 보내는 글로 이어 간다 (`claude -p`는 스스로 하지 않는다). 잇달아 3번까지(글을 보내거나 한도가 아닌 까닭으로 턴이 끝나면 다시 센다), 24시간 넘게 남은 한도는 기다리지 않는다, 다른 글이 먼저 가거나 턴 멈추기(`porchr cancel`, porchr-ui 턴 멈추기 키)·프로세스 닫기·코어 다시 띄우기로 기다리기가 끝난다. 이 키가 없으면 Claude Code 자기 설정을 Claude Code가 읽는 대로 따른다: 프로젝트·local 설정 파일의 `false`면 끄고, 그 밖에는 관리 설정 > `--settings` > 사용자 설정 차례다. `auto_continue` 이벤트로 남는다 |

뺀 이름과 넘긴 이름(값은 남기지 않는다)은 claude를 띄울 때마다 그 세션의 `agent_launch` 이벤트에 남는다 (`porchr events <세션>`). porchr가 claude 입력에 더하는 것 전부는 코어 안내서의 [porchr가 claude에 더하는 것](guide.ko.md#porchr가-claude에-더하는-것)에 있다. 코어가 세션 없이 잠깐 띄우는 claude(판·로그인·모델 목록 확인, [세션 없이 띄우는 claude](guide.ko.md#세션-없이-띄우는-claude))도 같은 규칙이다: `pass_env`로 API 키나 `CLAUDE_CONFIG_DIR`를 넘기면 그 로그인과 모델 목록을 본다 (그 실행은 코어 기록에만 남는다).

### [grok]

Grok 세션의 설정이다. `[claude]`와 같은 이름의 칸이고 뜻도 같다. 없는 칸은 `[claude]`의 값이 아니라 Grok 자기 설정(`~/.grok/config.toml`)을 따른다.

| 키 | 모양 | 기본값 | 하는 일 |
|---|---|---|---|
| `default_permission_mode` | `"manual"`, `"auto"`, `"bypassPermissions"` | 없음 | 새 세션의 권한 모드. Grok에는 띄울 때 `--permission-mode`(`default`·`auto`·`bypassPermissions`)로 넘긴다. [Grok의 권한 모드](guide.ko.md#grok) 참고 |
| `default_model` | 글 | 없음 | 새 세션의 모델 (`grok-4.7` …: 모델 목록의 이름) |
| `default_effort` | `"minimal"`, `"low"`, `"medium"`, `"high"`, `"xhigh"` | 없음 | 새 세션의 effort. 모델이 받지 않는 단계면 글을 보내지 않고 알린다 |
| `pass_env` | 이름 목록 | `[]` | porchr가 빼는 환경 변수라도 grok에 넘길 이름. porchr는 grok의 환경에서 `XAI_*`, `GROK_*`(`GROK_HOME`은 넘긴다), `CLAUDECODE`, `CLAUDE_CODE_*`, `HERDR_*`, `ORCA_*`, `TMUX`, `TMUX_PANE`을 뺀다. 로그인한 계정 대신 API 키로 쓰려면 `["XAI_API_KEY"]` |

### [antigravity]

Antigravity CLI(`agy`) 세션의 설정이다. `[claude]`와 같은 이름의 칸이고 뜻도 같다. 없는 칸은 `[claude]`의 값이 아니라 Antigravity의 기본값이다.

| 키 | 형 | 기본값 | 하는 일 |
|---|---|---|---|
| `default_permission_mode` | `"manual"`, `"accept-edits"`, `"auto"`, `"plan"`, `"bypassPermissions"` | 없음 | 새 세션의 권한 모드. Antigravity 자기 설정의 `toolPermission`이 이것을 이길 수 있고, 그때는 글을 보내지 않는다. [Antigravity의 권한 모드](guide.ko.md#antigravity) 참고 |
| `default_model` | 글 | 없음 | 새 세션의 모델 (`gemini-helium` …: 모델 목록의 이름) |
| `default_effort` | `"none"`, `"low"`, `"medium"`, `"high"`, `"xhigh"`, `"max"` | 없음 | 새 세션의 effort. 모델이 받지 않는 단계면 글을 보내지 않고 알린다 |
| `pass_env` | 이름 목록 | `[]` | porchr가 빼는 환경 변수라도 agy에 넘길 이름. porchr는 agy의 환경에서 `GEMINI_API_KEY`, `ANTIGRAVITY_*`, `AGY_*`(`AGY_CLI_*`는 넘긴다), `CLAUDECODE`, `CLAUDE_CODE_*`, `HERDR_*`, `ORCA_*`, `TMUX`, `TMUX_PANE`을 뺀다. agy를 계정 대신 API 키로 쓰게 해 두었으면 `["GEMINI_API_KEY"]` |

### [codex]

Codex CLI(`codex`) 세션의 설정이다. `[claude]`와 같은 이름의 칸이고 뜻도 같다. 없는 칸은 `[claude]`의 값이 아니라 Codex 자기 설정(`~/.codex/config.toml`)을 따른다. porchr 0.2.0보다 뒤의 판에서만 쓴다: 0.2.0이나 그 앞의 판은 이 표가 있으면 설정 파일 전체를 읽지 못한다.

| 키 | 형 | 기본값 | 하는 일 |
|---|---|---|---|
| `default_permission_mode` | `"manual"`, `"auto"`, `"bypassPermissions"` | 없음 | 새 세션의 권한 모드. Codex 자기 설정의 `approval_policy`·`sandbox_mode`·`approvals_reviewer`를 이긴다. [Codex의 권한 모드](guide.ko.md#codex) 참고 |
| `default_model` | 글 | 없음 | 새 세션의 모델 (`gpt-6.2-sol` …, 모델 목록의 이름) |
| `default_effort` | `"none"`, `"minimal"`, `"low"`, `"medium"`, `"high"`, `"xhigh"`, `"max"`, `"ultra"`, `"persistent"` | 없음 | 새 세션의 effort. 모델마다 받는 것이 다르다: porchr-ui의 모델 목록에 보인다 |
| `pass_env` | 이름 목록 | `[]` | porchr가 빼는 환경 변수라도 codex에 넘길 이름. porchr는 codex의 환경에서 `OPENAI_API_KEY`, `CODEX_*`(`CODEX_HOME`·`CODEX_SQLITE_HOME`·`CODEX_CA_CERTIFICATE`는 넘긴다), `CLAUDECODE`, `CLAUDE_CODE_*`, `HERDR_*`, `ORCA_*`, `TMUX`, `TMUX_PANE`을 뺀다 |

### [[defaults]]

폴더·세션 종류별 모델·effort·권한 모드. 평평한 목록이다: `[[defaults]]` 하나가 항목 하나, 규칙 하나다. 조건은 어느 세션에 맞는지를, 값은 그 세션이 받을 것을 적는다. 항목 하나:

```toml
[[defaults]]
agent = "claude"
path = "~/work/api"
kind = "sub"
model = "sonnet"
effort = "medium"
permission_mode = "auto"
```

| 키 | 모양 | 기본값 | 하는 일 |
|---|---|---|---|
| `agent` | 글 | (꼭 적는다) | 조건: 에이전트 (`"claude"`, `"grok"`, `"antigravity"`, `"codex"`). 없으면 설정 파일을 읽지 못한다: 모델·권한 모드 이름이 에이전트마다 달라서 모든 에이전트에 맞는 항목은 뜻이 없다 |
| `path` | 글 | 모든 폴더 | 조건: 그 폴더와 그 아래 모든 폴더의 세션. 절대 경로이거나 `~/`로 시작한다. 상대 경로는 설정 오류다. 폴더는 실제 경로로 맞댄다 (심볼릭 링크를 푼다) |
| `kind` | `"main"`, `"sub"`, `"flow"` | 모든 종류 | 조건: `main`은 main 세션, `sub`는 sub 세션, `flow`는 흐름의 다음 단계 (넘기기가 만드는 main) |
| `model` | 글 | 없음 | 값: 모델. 그 에이전트 표의 `default_model`과 같다 |
| `effort` | `"low"`, `"medium"`, `"high"`, `"xhigh"`, `"max"` | 없음 | 값: effort. 그 에이전트 표의 `default_effort`와 같다. 여기 적은 이름은 Claude Code의 것이고, 다른 에이전트는 [`[grok]`](#grok)·[`[antigravity]`](#antigravity)·[`[codex]`](#codex) |
| `permission_mode` | `"manual"`, `"auto"`, `"acceptEdits"`, `"plan"`, `"dontAsk"`, `"bypassPermissions"` | 없음 | 값: 권한 모드. 그 에이전트 표의 `default_permission_mode`와 같다. 여기 적은 이름은 Claude Code의 것이다 |

- **어느 값이 이기나:** 칸마다 따로 찾는다 (모델·effort·권한 모드를 따로 찾으니 항목에 한 칸만 적어도 된다). 세션에서 고른 값 > `path`·`kind`가 다 맞는 항목 > `kind`만 맞는 항목 > `path`만 맞는 항목 > (sub·흐름의 다음 단계) 부모·앞 단계의 값 > `agent`만 적은 항목 > `[claude] default_*` > (권한 모드만) 처음 실행 답 > 없음. `path`가 맞는 항목끼리는(둘 다 맞는 항목끼리도) 더 깊은 폴더가 이긴다. 조건까지 똑같은 항목끼리는 뒤에 적은 것이 이긴다 (오류가 아니다. ESLint flat config·EditorConfig와 같다). 전체 순서는 [무엇이 이기나](#무엇이-이기나)에 있다.
- **폴더 값이 부모의 값보다 먼저다.** main의 모델을 opus로 바꿔도, `path`만 적은 항목이 `model = "sonnet"`인 폴더에 띄운 sub나 흐름의 다음 단계는 sonnet으로 뜬다. 그렇지 않으면 늘 부모가 있는 sub·흐름 단계는 `path`만 적은 항목을 쓸 일이 없다.
- **값을 정하는 때:** main 세션은 그 claude를 처음 띄울 때 (그 전에는 세션 목록과 머리줄이 그 폴더의 값을 보인다: spec과 띄울 때의 모드, 설정 파일을 고치면 1초쯤 안에 따라간다). sub·흐름의 다음 단계는 만들 때. fork·`/clear`로 갈린 세션은 갈라 나온 세션의 spec을 그대로 갖는다 (같은 대화다).
- **값은 적은 그대로 두고 쓸 때 본다:** 모르는 effort·권한 모드면 그 세션의 claude를 띄우지 않고 오류를 알린다 (`[claude] default_*`와 같다). 그런 값을 받을 sub는 만들 때 거절한다. 흐름의 다음 단계는 모르는 권한 모드면 그 값을 건너뛰고 앞 단계의 모드로 간다 (`logs/core.log`에 적는다).
- 처음 실행 창은 `agent`만 적은 항목의 `permission_mode`를 설정 파일 값으로 보고 묻지 않는다. `path`나 `kind`를 적은 항목은 치지 않는다: 모든 세션에 맞지 않는다.

폴더마다 묶은 예:

```toml
# ~/work/api: opus, sub는 sonnet·effort medium·auto 모드
[[defaults]]
agent = "claude"
path = "~/work/api"
model = "opus"

[[defaults]]
agent = "claude"
path = "~/work/api"
kind = "sub"
model = "sonnet"
effort = "medium"
permission_mode = "auto"

# 모든 폴더: effort high
[[defaults]]
agent = "claude"
effort = "high"
```

`~/work/api`에서 main은 opus·effort high로, sub는 main이 무엇을 쓰든 sonnet·effort medium·auto 모드로 뜬다.

### [[pinned]]

porchr-ui 모델 창에서 고를 이름 붙인 spec. `[[pinned]]` 하나가 항목 하나이고, 적은 차례대로 보인다:

```toml
[[pinned]]
name = "깊은 작업"
agent = "claude"
model = "opus"
effort = "xhigh"
permission_mode = "auto"
```

| 키 | 모양 | 기본값 | 하는 일 |
|---|---|---|---|
| `name` | 글 | (꼭 적는다) | 창에 보이는 이름 |
| `agent` | 글 | (꼭 적는다) | 그 항목의 에이전트 (`"claude"`, `"grok"`, `"antigravity"`, `"codex"`). 그 에이전트의 세션에서만 고를 수 있다 |
| `model` | 글 | 없음 (바꾸지 않는다) | 정할 모델 |
| `effort` | 그 에이전트 표의 `default_effort`와 같다 | 없음 (바꾸지 않는다) | 정할 effort |
| `permission_mode` | 그 에이전트 표의 `default_permission_mode`와 같다 | 없음 (바꾸지 않는다) | 정할 권한 모드 |

- porchr-ui 모델 창(porchr-nvim `<leader>bm`)이 맨 위 "Pinned" 영역에 보인다. 에이전트 영역(Claude …)과 같은 높이이고, 왼쪽에 이름, 오른쪽에 `모델 · effort · 권한 모드`. 고르면 적은 칸만 바꾼다 (창에서 하나씩 고르는 것과 같은 길, `session.spec.set`). 세션과 다른 에이전트의 항목은 흐리게 보이고 고르지 못한다.
- 값은 적은 그대로 둔다: claude가 받지 않는 값은 그 항목을 고를 때 거절된다. `name`이나 `agent`가 없으면 설정 파일을 읽지 못한다 (위 "잘못 썼을 때").
- 다른 클라이언트는 코어의 `pinned.get`으로 목록을 읽고(결과 `{pinned: [...]}`: 적은 차례대로, 코어가 모르는 에이전트의 항목도, 설정 파일을 읽지 못하면 빈 목록), 바뀌면 `pinned.changed` 알림을 받는다. 고치면 저장한 뒤 1초쯤 뒤에 맞는다.

### [ui]

porchr-ui만 읽는다 (코어는 이 표를 받기만 하고 안을 보지 않는다).

| 키 | 모양 | 기본값 | 하는 일 |
|---|---|---|---|
| `plugins` | 글 목록 | (키가 없으면) 처음 실행 창에서 고른 조작 플러그인, 그것도 없으면 깐 porchr-nvim | 읽을 플러그인, 차례대로. 항목은 깐 플러그인의 이름, 화면 묶음 안 조작 플러그인의 `<묶음>.<폴더>` 이름(`"porchr-code.keymap"`), 또는 경로다 (`/`가 들었거나, `~`·`.`로 시작하거나, `.lua`로 끝나면 경로): `porchr-plugin.toml`이 있는 플러그인 폴더나 `.lua` 파일. 상대 경로는 설정 파일이 있는 폴더에서 시작한다. `[]`면 이 플러그인들을 하나도 읽지 않는다 (내장 키맵. 화면 묶음과 `init.lua`는 읽는다). 목록을 적으면 porchr-nvim이 저절로 들어가지 않는다: 쓰려면 `"porchr-nvim"`도 적는다. 이 목록은 화면 묶음을 끄지 않는다 (끄는 것은 `disable`). [플러그인](#플러그인) 참고 |
| `disable` | 글 목록 | `[]` | 읽지 않을 화면 묶음의 플러그인: `"porchr-code.theme"`는 하나를(`<묶음>.<폴더>`), `"porchr-code"`는 묶음 전체를 끈다. porchr-ui가 플러그인을 읽기 전에 알아야 해서 Lua가 아니라 설정 파일에 둔다 |
| `notify` | `"bell"`, `"osc9"`, `"osc777"`, `"off"` | `"bell"` | 새 권한 요청·질문·계획 승인과 턴 끝을 porchr-ui가 알리는 법 (언제·어떤 글로 알릴지는 화면 묶음 porchr-code의 notify 플러그인이 정하고 porchr-ui는 이 방법으로 내보낸다: `porchr.desktop_notify`. 그 플러그인이 없으면 알림이 없다). `bell`은 터미널 벨이다 (tmux는 창 목록에 표시한다). `osc9`(Ghostty, iTerm2 …)·`osc777`(Ghostty, rxvt 계열)은 터미널에 데스크톱 알림을 부탁한다. tmux 안에서는 `set -g allow-passthrough on`이 있어야 한다 |
| `notify_scope` | `"this"`, `"all"` | `"this"` | `this`: 이 porchr-ui가 보는 세션만 (턴이 끝날 때 지금 window의 세션). `all`: 모든 세션. 아래 종류 모두에 걸린다: `all`이면 porchr-code notify 플러그인이 다른 세션의 답 대기와 거기서 사용자가 연 턴의 끝도 알리지만, 다른 세션이 연 턴(sub의 턴)은 `notify_message_turn_end`를 켜야 알린다. 다른 세션의 답 대기는 어느 쪽이든 porchr-ui 알림 창에 뜬다 |
| `notify_wait` | bool | `true` | 새로 생긴 답 대기: 권한 요청·질문·계획 승인·잡아 둔 글 |
| `notify_turn_end` | bool | `true` | 사용자가 보낸 글로 연 턴의 끝: porchr-ui·`porchr prompt`·`porchr send`로 보낸 글 (사용량 한도 뒤 porchr가 이어 간 턴은 멈춘 그 턴으로 본다). 에이전트가 스스로 연 턴(백그라운드 작업이 끝났을 때 등), 다른 세션이 연 턴, 흐름 넘기기로 연 턴은 아니다. 턴이 잘 끝났을 때 백그라운드 작업(백그라운드 명령·서브에이전트)이 남아 있으면 기다렸다가 세션이 턴 밖이고 남은 작업이 없을 때 한 번 알린다 (오류로 끝났거나 에이전트가 턴 도중에 끝난 턴은 바로 알린다). 그 세션이 띄운 sub가 그 세션이 보낸 글로 아직 일하면 그것도 기다린다: sub의 끝 보고로 이어 간 턴까지 끝나 그 세션이 쉬고 일하는 sub가 없을 때 한 번 (`notify_message_turn_end`를 켰으면 기다리지 않는다). 사용자가 멈춘 턴과 이 porchr-ui에서 에이전트 프로세스를 닫아 끝난 턴은 알리지 않는다 |
| `notify_message_turn_end` | bool | `false` | 다른 porchr 세션이 보낸 글로 연 턴의 끝: main 세션이 띄운 sub의 턴, sub의 끝 보고로 연 main의 턴 |
| `notify_flow_turn_end` | bool | `false` | 흐름 넘기기로 연 턴의 끝 (다음 단계의 첫 턴) |
| `input` | `"show"`, `"hide"` | `"show"` | 켤 때 입력창을 보일지. `porchr ui --input show\|hide`가 먼저다. 숨긴 입력창은 `input.toggle`(porchr-nvim `<leader>ui`, normal 조작 `Ctrl+X I`)로 다시 띄운다 |
| `theme` | 글 | (키가 없으면) `porchr.opt.theme`. porchr-code가 `"terminal"`로 놓는다 | 테마 이름. [테마](#테마) 참고 |
| `icons` | 글 (아이콘 세트 이름) | (키가 없으면) `porchr.opt.icons`, 그것도 없으면 `"plain"` | `plain`은 porchr-ui에 있다. `nerd`(세션 상태, 트리 폴더, 도구, 블록 머리표, 상태 줄에 Nerd Font 글리프)는 porchr-code의 `theme` 플러그인이 가져온다. 글꼴은 터미널이 정한다. 어느 플러그인도 정하지 않은 세트 이름이면 알리고 `plain`으로 돈다 |
| `transparent` | `true`, `false`, `"all"` | `false` | `true`: 테마의 바탕색(`Normal`의 bg)을 칠하지 않는다. 떠 있는 창·고른 줄·찾기 칠하기의 바탕은 그대로. `"all"`: 떠 있는 창의 바탕(`NormalFloat`의 bg)도 칠하지 않는다. 고른 줄·찾기 칠하기는 그대로 칠한다. 창의 불투명도는 터미널이 정한다 (Ghostty `background-opacity`): 터미널은 칠한 칸에 투명도를 주지 않아서 바탕을 칠하는 테마(catppuccin)에서는 비치지 않는다 |
| `hyperlinks` | `"auto"`, `"always"`, `"never"` | `"auto"` | 대화 창 링크(링크 글과 보이는 주소, 표 안 링크, 글 속 맨 `http(s)://` 주소)를 터미널이 여는 OSC 8 하이퍼링크로 (Ghostty: porchr-ui가 마우스를 받는 동안(기본)은 Cmd+Shift+클릭, 마우스를 끄면 Cmd+클릭). porchr-ui가 누른 링크를 직접 여는 것(macOS Ghostty·Warp는 그냥 클릭, 그 밖은 Ctrl·Alt+클릭, `porchr.opt.mouselinks`, porchr-ui 안내서 "링크")과는 따로라 이 값과 상관없이 된다. `auto`: Claude Code가 하이퍼링크를 쓰는 터미널에서 켠다 (Ghostty·iTerm2·WezTerm·kitty·VS Code·Alacritty 등, tmux 3.4 이상 안). `FORCE_HYPERLINK=0`·`1`이 먼저. `true`·`false`는 `always`·`never`로 읽는다. tmux 안이면 바깥 터미널에 `hyperlinks` 기능이 있어야 한다 (tmux.conf `set -as terminal-features ',xterm-ghostty:hyperlinks'`, porchr-ui 안내서 "tmux에서") |
| `images` | `"auto"`, `"always"`, `"never"` | `"auto"` | 플러그인이 `porchr.image`로 놓는 그림 (kitty graphics protocol). `auto`: tmux 밖이면 켤 때 터미널에 묻고, tmux 안이면 tmux에 `allow-passthrough`(`on`이나 `all`이어야 한다)와 바깥 터미널 이름을 읽어 바깥 터미널이 유니코드 자리 글자를 그리면(Ghostty 1.4.0 이상, kitty 0.28.0 이상) 그린다. `never`: 그리지 않는다 (그림 자리는 빈 상자). `true`·`false`는 `always`·`never`로 읽는다. tmux 안 글 아래 그림(배경)은 상대 놓기를 아는 바깥 터미널도 있어야 한다 (Ghostty 1.4.0 이상, kitty 0.31.0 이상, porchr-ui 안내서 "플러그인 그림"·"tmux에서") |

### [ui.background]

배경 그림: 화면 전체 밑에 한 장, 창마다 한 장. porchr-ui가 켤 때(와 `porchr.reload()` 때) 읽는다.

| 키 | 값 |
|---|---|
| `screen` | 화면 배경: 그림 경로나 `"none"` |
| 창 이름 | 그 창의 배경: 그림 경로, `"none"`(그 자리에 배경 없음), `"screen"`(화면 배경이 비친다). 창 이름: `transcript`, `input`, 화면 플러그인의 창(porchr-code: `tree`, `header`, `footer`, `progress`, `tasks`, `permission` …), 다른 플러그인이 더한 창도 |

```toml
[ui.background]
screen = "~/Pictures/bg.png"
tree   = "~/Pictures/tree.png"
input  = "none"
```

- 창 배경은 그 창을 테두리까지 덮는다. 나머지는 화면 배경이 채운다: 화면 배경이 비치는 창, 테두리, 창 사이 빈 줄. 그래서 화면 전체에 한 장이면 `screen`만, 트리만 따로면 `screen`과 `tree`.
- 여기 적은 것이 플러그인이 정한 것(테마 플러그인의 `porchr.image.background` 등)을 이긴다. 적지 않은 키는 플러그인이 정한다. 둘 다 없으면: 화면 배경은 없고, 창은 화면 배경이 비치는데 입력창과 떠 있는 창(고르기 창·알림·자동완성 메뉴 …, 좁은 화면에서 떠 있는 창이 된 트리도)은 비치지 않는다 (거기 글이 읽히게). `input = "screen"`이면 입력창에도 비친다.
- 그림 경로: PNG·GIF(끝없이 돈다)·JPEG·WebP. `~/`는 홈 폴더, 상대 경로는 설정 파일이 있는 폴더 기준. 설정 파일 그림은 그 자리를 채운다 (`fit = "cover"`). porchr-ui가 모르는 값이나 읽지 못한 그림은 알리고 그 키만 뺀다.
- 배경은 글 아래 그림이라 그것을 그리는 곳에서 그린다: kitty graphics를 그리는 터미널, tmux 안이면 상대 놓기를 아는 바깥 터미널 (위 `images`). porchr-ui가 글 밑에 놓는다: 바탕을 칠하는 테마면 그 색 위, 아니면 바탕색이 있는 칸 밑이라 `transparent = true`면 고른 줄·찾기 칠하기가 그림 위에 보인다.

### [canvas]

캔버스는 사용자가 시킬 때 에이전트가 프로젝트에 쓰는 Markdown 파일이다 (이슈 목록, 작업 계획, 대화 정리): main 세션 폴더의 `.porchr/canvas/<이름>.md`, 그 폴더의 세션이 모두 같이 본다 ([안내서](guide.ko.md#코어가-하는-것)). 에이전트가 자기 도구로 사용자의 권한 모드대로 쓰고, porchr는 쓰는 때와 자리만 알린다. porchr-ui는 캔버스를 읽기 전용으로 보이고 그 밖의 파일은 캔버스로 열지 않는다. 에이전트가 쓰면 알리거나 띄운다 (`porchr.opt.canvas_open`, [porchr.opt](#porchropt)). 코어가 claude 프로세스를 띄울 때 읽는다.

| 키 | 모양 | 기본값 | 하는 일 |
|---|---|---|---|
| `enabled` | true / false | `true` | porchr MCP 안내 글에 캔버스 부분(캔버스를 쓰는 때와 자리)을 넣는다. `false`면 빼고, main 아래 하위 폴더의 sub에 main 캔버스 폴더의 `--add-dir`도 넘기지 않는다. 이미 쓴 캔버스 파일은 그대로고, 에이전트가 캔버스를 쓰면 코어는 그래도 알린다 (`canvas.written`) |
| `keep` | `{ name, desc }` 목록 | `[]` | main 세션이 시키지 않아도 늘 고쳐 둘 캔버스: `name`은 `.porchr/canvas/` 아래 경로(`.md` 없이, `f-1/계획`), `desc`(없어도 된다)는 무엇을 적을지. 둘 다 적은 그대로 안내 글에 들어간다. sub에는 주지 않는다. 비어 있으면 에이전트는 그 대화에서 시킬 때만 캔버스를 쓴다 |

- `name`: 앞뒤 빈칸과 끝의 `.md`는 뗀다. 빈 이름, 절대 경로, `.`·`..`·빈 마디가 든 이름은 버리고 `logs/core.log`에 적는다 (캔버스는 캔버스 폴더 안에만).
- 한 줄에는 `name`과 `desc`만 쓴다. 다른 키는 모르는 키다 (위 "틀렸을 때").
- Claude Code(2.1.355)는 porchr의 MCP 안내 글을 4096자 뒤에서 자른다. porchr가 쓰는 글이 3000자 안이라 `keep`에는 이름과 `desc`를 합쳐 1000자쯤 쓸 수 있다: 더 길면 `keep`의 끝이 잘리고, claude를 띄울 때 코어 기록에 남긴다.
- `[board]`(예전 판의 맥락 보드 설정)는 이제 받지 않는다: 지운다.

### [ui_tools]

에이전트가 porchr-ui 화면을 다루는 MCP 도구 둘: `ui_view`는 지금 화면(탭, window와 보이는 세션·캔버스)을 읽고, `ui_open`은 사용자가 시켰을 때 캔버스나 세션을 열 자리를 고른다 ("캔버스를 오른쪽에 띄워 줘", "그 sub를 새 탭에 열어 줘"). 사용자의 포커스·지금 탭·지금 window는 바꾸지 않고, 닫는 도구는 없다 ([안내서](guide.ko.md#코어가-하는-것)). 코어가 claude 프로세스를 띄울 때 읽는다.

| 키 | 모양 | 기본값 | 하는 일 |
|---|---|---|---|
| `enabled` | true / false | `true` | 두 도구와 그 설명을 에이전트에 준다. `false`면 주지 않는다 (에이전트는 그런 도구가 있는 줄 모른다) |

- `ui_view`는 읽기만 해서 묻지 않고, `ui_open`은 사용자의 권한 모드를 따른다 (manual이면 열 때마다 묻는다).
- `porchr.opt.canvas_open`과는 따로다: 그것은 에이전트가 캔버스를 **쓸 때** 저절로 하는 일이고, `ui_open`은 사용자가 시킨 것이라 `canvas_open = "notify"`여도 연다.

### [core]

코어의 수명: porchr-ui가 띄운 코어가 마지막 porchr-ui가 닫힐 때 하는 일, 에이전트가 일하는 동안 macOS 잠자기 막기.

| 키 | 모양 | 기본값 | 하는 일 |
|---|---|---|---|
| `on_ui_quit` | `"drain"`, `"stop"`, `"keep"` | `"drain"` | porchr-ui가 띄운 코어에 붙은 마지막 porchr-ui가 닫힐 때: `drain`은 하던 일을 마치면 코어가 스스로 꺼진다. `stop`은 porchr-ui가 코어도 끈다 (도는 턴이 있으면 먼저 묻는다). `keep`은 코어를 남긴다 (예전 판의 모습). 마지막 porchr-ui가 닫힐 때마다 읽는다 |
| `prevent_idle_sleep` | bool | `true` | 턴이 도는 동안(사용자의 답을 기다리는 턴도), 그리고 에이전트의 백그라운드 작업이 남은 동안(다음 칸) macOS가 잠들지 않게 한다. `false`면 둘 다 끈다. 고치면 1초쯤 뒤부터 |
| `background_awake_hours` | 수(0 이상, 소수도) 또는 `"unlimited"` | `3` | 백그라운드 작업만 남았을 때(에이전트가 띄운 시험, 빌드, 개발 서버) 마지막 턴이 끝난 뒤 몇 시간까지 macOS가 잠들지 않게 하나. 그 뒤에는 작업이 돌고 있어도 잠들 수 있다: 개발 서버 때문에 Mac이 영영 깨어 있지 않게 (Antigravity는 뒤에서 도는 일이 끝날 때까지 턴을 열어 두니 이 상한이 듣지 않는다). 새 턴이 돌면 다시 센다. `0`이면 턴이 도는 동안만 (작업이 남지 않았으면 끝난 뒤 30초까지), `"unlimited"`면 작업이 남은 동안 늘. 고치면 1초쯤 뒤부터 |

```toml
[core]
on_ui_quit = "keep"
background_awake_hours = 8
```

- **어느 코어:** porchr-ui가 띄운 코어만 (코어가 돌지 않을 때 porchr-ui를 열면, `porchr ui`로 열어도, porchr-ui가 띄운다), 그 코어에 붙은 마지막 porchr-ui가 닫힐 때만이다. 다른 porchr-ui가 붙어 있으면 아무것도 하지 않는다. 사용자가 직접 띄운 코어(`porchr daemon`)와 CLI 명령(`porchr new` …)이 띄운 코어는 `on_ui_quit`을 따르지 않고 `porchr stop`까지 돈다.
- **drain:** 기다리는 일은 사용자의 답을 기다리지 않는 도는 턴, 에이전트가 남긴 백그라운드 작업(코어가 꺼지면 같이 끝난다: 개발 서버처럼 끝나지 않는 작업이면 코어가 남는다), 승인된 흐름의 다음 단계 띄우기, 턴 끝에 바로 전하는 우편함 글이다 (그 글로 연 턴도 하던 일이다). 사용자의 답을 기다리거나 할 일이 없는 세션만 `session_wait`로 기다리는 main의 턴도 사용자의 답을 기다리는 턴으로 친다. porchr-ui가 띄웠는데 30초 안에 porchr-ui가 한 번도 붙지 않은 코어(그 porchr-ui가 먼저 끝났다)도 마지막 porchr-ui가 닫힌 것처럼 한다. 그런 일이 없는 채로 2초가 지나면 코어가 꺼진다. 그사이 porchr-ui가 붙으면 그만두고 코어는 남는다. 사용자의 답(권한 요청·질문)을 기다리는 턴과 사용량 한도가 풀리길 기다리는 세션은 기다리지 않는다: 코어가 꺼지며 멈춘다. 대화는 남아 다음에 이어 가지만, 사용량 한도 뒤 이어 가기는 다음 코어가 되살리지 않는다. 아직 전하지 못한 우편함 글과 다음 단계를 아직 띄우지 않은 승인된 넘기기는 다음 코어가 뜰 때 마저 한다.
- **stop:** 도는 턴(답을 기다리는 턴도)이나 에이전트가 남긴 백그라운드 작업이 있으면 porchr-ui가 먼저 묻는다: 그 일도 멈춘다. 아니오면 porchr-ui를 닫지 않는다. porchr-ui가 코어를 끄기 전에 연결이 끊기면(터미널이 닫혔다, 신호) 코어는 `drain`처럼 한다.
- **닫은 뒤:** `drain`·`keep`이면 porchr-ui가 터미널에 코어가 아직 돈다는 것, 남은 턴 수, 지금 끄는 명령 `porchr stop`을 남긴다 (`drain`인데 기다릴 일이 없으면 코어가 바로 꺼지니 그 줄은 없다). `porchr status`는 porchr-ui가 띄운 코어(붙은 porchr-ui 수, 마지막이 닫히면 할 일)와 drain 중인 코어를 알린다. `porchr status --json`에는 `core.startedByUi`·`uiClients`·`draining`.
- **prevent_idle_sleep:** 어떻게 띄운 코어든 같다. 턴 중인 세션이 있는 동안, 그리고 백그라운드 작업이 남았으면 마지막 턴이 끝난 뒤 `background_awake_hours`까지 코어가 `caffeinate -is`와 같은 전원 단언 둘을 쥔다: PreventUserIdleSystemSleep, 그리고 전원을 연결했을 때만 듣고 한 번 잠들었던 Mac이 턴이 도는 중에 도로 잠들지 않게 하는 PreventSystemSleep. `pmset -g assertions`에 "porchr: an agent turn is running"이나 "porchr: a background task is running"으로 보인다. 배터리에서는 앞의 것만 듣는다. Mac이 잠든 시간은 그 시간에 세지 않는다. 할 일이 끝난 뒤에도 30초는 더 쥔다: 마지막 백그라운드 작업이 끝나면 에이전트가 몇 초 뒤에 스스로 이어 간다. 화면 꺼짐은 막지 않는다. **배터리로 쓸 때 노트북 덮개를 닫으면 macOS는 그래도 잠든다.** 전원을 연결했으면 덮개를 닫아도 화면만 꺼지고 코어가 놓을 때까지 돌 수 있다: macOS가 정한다. Linux 등 다른 OS는 아직 막지 않는다. 코어가 끝나면 macOS가 단언을 거둔다.
- `[core]`는 0.1.0에, `background_awake_hours`는 0.2.0에 생겼다: 그 전 porchr(업그레이드 전부터 도는 코어도)는 모르는 칸이 든 설정 파일을 읽지 못한다 (위 "잘못 썼을 때").

### [store]

| 키 | 모양 | 기본값 | 하는 일 |
|---|---|---|---|
| `raw_keep_days` | 정수, 1 이상 | 없음 (지우지 않는다) | 마지막으로 쓴 지 이 날수가 지난 압축 원본 조각(`raw.NNNN.jsonl.zst`)을 지운다 |

- 원본은 에이전트 CLI와 주고받은 줄 전부다. 하루 넘게 쓰지 않은 부분은 이 설정과 상관없이 늘 압축한다. 지금 쓰는 조각은 그 세션에 도는 claude 프로세스가 없을 때만(`porchr close <세션>` 뒤, 코어를 다시 띄운 뒤) 닫는다. 압축 조각의 시각은 그 조각을 마지막으로 쓴 때이고, `raw_keep_days`는 그 시각부터 센다.
- `events.jsonl`과 `session.json`은 지우지 않는다. `0`이면 아무것도 지우지 않는다 (`logs/core.log`에 적는다). 지운 것은 `logs/core.log`에 적는다.
- 원본은 `porchr raw <세션>`으로 본다.

### [orchestration]

세션 사이의 조율: sub 세션과 세션 우편함 ([안내서](guide.ko.md#코어가-하는-것)).

| 키 | 모양 | 기본값 | 하는 일 |
|---|---|---|---|
| `inbound` | `"accept"`, `"refuse"` | `"accept"` | `"refuse"`면 다른 세션의 에이전트가 `session_send`(또는 `porchr send --from`)로 보낸 글을 받지 않는다 (모든 세션). 보낸 쪽에는 도구 오류로 간다. 사용자의 `porchr send`, sub를 띄울 때의 첫 글, sub의 끝 보고는 이것과 상관없다 |
| `notify_parent` | bool | `true` | 에이전트가 `session_spawn`으로 띄운 sub의 턴(그 main이 보낸 글로 연 턴)이 끝나면 마지막 글 그대로를 main 우편함에 넣는다. main이 쉬고 있으면 그 글로 턴을 시작한다. `false`면 넣지 않는다 (main은 `session_wait`로만 받는다. 안내 글도 그렇게 말한다: claude 프로세스를 다음에 띄울 때부터) |
| `max_running_subs` | 정수 | `4` | main 하나에 같이 도는 sub 수 (턴 중이거나 우편함에 전할 글이 있는 sub). 넘으면 `session_spawn`이 도구 오류로 답하고 sub를 만들지 않는다 |

- 받는 세션만 우회(bypass) 모드면 다른 세션이 보낸 글은 잡아 두고 그 세션의 권한 요청으로 묻는다 (`porchr allow <세션>`이면 전하고, `deny`면 버린다). 이 요청은 턴이 끝나도 닫히지 않고, 코어가 다시 뜨면 되살아난다. 설정으로 바꾸지 않는다.
- 보낸 세션마다 10분에 20개까지(`session_spawn`도 하나로 센다), 같은 세션이 보내 아직 전하지 않은 같은 글은 거절하고(`DUPLICATE_MESSAGE`), 한 우편함에 50개까지다. 설정으로 바꾸지 않는다.

### [flow]

흐름: 단계를 새 맥락의 다음 main 세션으로 넘긴다 ([안내서](guide.ko.md#코어가-하는-것)).

| 키 | 모양 | 기본값 | 하는 일 |
|---|---|---|---|
| `gate` | bool | `true` | 단계 main의 에이전트가 `flow_handoff`로 넘기려 하면 사용자에게 묻는다 (그 세션의 권한 요청: 승인 · 보고를 고쳐서 승인 · 거절). `false`면 묻지 않고 넘기고(`max_steps_without_allow`까지), `flow_handoff`는 사용자의 권한 모드를 따른다 (켜져 있을 때는 묻지 않는 도구에 넣는다: 그 승인이 곧 사용자의 답이다. 켠 채 띄운 claude는 그 뒤 꺼도 묻는다). 사용자가 `porchr handoff`로 넘길 때는 이것과 상관없이 묻지 않는다 |
| `max_steps_without_allow` | 정수 (1 이상) 또는 `"unlimited"` | `steps`의 단계 수, 없으면 `10` | `gate = false`일 때 흐름이 묻지 않고 가는 단계 수: 그 단계부터는 에이전트의 `flow_handoff`를 거절하고(오류 글에 이 키 이름), 그 단계의 첫 글이 넘기지 말고 사용자에게 보고하라고 한다. 사용자는 그 뒤로도 넘긴다 (`porchr handoff`, porchr-ui). 수와 `steps`를 둘 다 적으면 작은 것. `"unlimited"`면 상한이 없다 (`steps` 뒤로도): `flow_handoff`의 설명이 사용자가 시킨 일이 끝날 때까지 넘기고 끝나면 사용자에게 보고하라고 한다. 문이 켜져 있으면 쓰이지 않는다 |
| `steps` | `{ name, desc }`의 목록 | 없음 | 고정 흐름 틀: 흐름마다 같은 단계로 가고 싶을 때의 단계 이름과 차례. 넘길 때 다음 단계 이름을 주지 않으면 지금 단계의 다음 이름을 붙인다 (틀이 끝나면 "Step N"). `desc`는 그 단계 main의 첫 글에 "This step: …"로 들어간다. `flow_handoff`의 설명에도 단계 나누는 기준 대신 이 단계들이 들어간다 (Claude Code 2.1.355는 불러온 도구 설명을 16384자 뒤에서, 도구를 미리 다 싣게 했으면 안내 글처럼 4096자 뒤에서 자른다. 그래서 설명이 4096자를 넘으면 코어 기록에 남긴다) |

- `steps`가 없으면 단계 이름은 넘길 때 준 이름(`next_step`, `porchr handoff --next`), 없으면 "Step N"(`lang`과 상관없이 영어: 단계 이름은 porchr가 Claude에게 주는 글에 들어간다)이다. `flow_handoff`의 설명은 흐름을 시작할 때 단계와 멈출 곳을 사용자와 정하고, 확인할 수 있는 결과와 사람이 정할 곳으로 나누라고 하고, 단계 크기는 맥락 창의 절반쯤을 짐작으로 준다.
- **늘 묻지 않고 넘기기:** `gate = false`와 `max_steps_without_allow = "unlimited"`면 에이전트들이 한 단계가 사용자에게 보고할 때까지 단계를 이어 간다. 문을 끄면 `flow_handoff`는 사용자의 권한 모드를 따르니 Claude의 bypass 권한 모드면 흐름에서 묻는 것이 없다. porchr는 그런 흐름을 스스로 멈추지 않는다: 멈추려면 흐름을 끝내거나(아래) 턴을 멈춘다.
- 흐름은 사용자가 끝낸다 (`porchr flow end <흐름이나 세션>`, porchr-ui 흐름 보기의 Ctrl+E): 끝으로 보이고, 그 흐름의 에이전트는 더 넘기지 못한다 (묻지 않고 거절). 사용자는 그 흐름에서 넘길 수 있고 넘기면 다시 열린다. `porchr flow end --reopen`으로도 다시 연다.
- 흐름의 원본은 상태 폴더의 `flows/<id>/`(`flow.json`, 단계마다 보고 `NN-이름.md`)다. 승인하기 전에 보고 파일을 고치면 고친 글이 다음 단계로 간다.

## 무엇이 이기나

규칙은 하나다: 기본값이 먼저 깔리고 사용자 설정이 그 위에 얹혀서, 사용자 설정이 늘 이긴다. 두 곳이 같은 것을 정하면 뒤에 읽은 것이 이긴다. 읽는 차례대로 층은 이렇다:

1. porchr 내장 (코어 기본값, porchr-ui 내장 키맵·옵션 기본값·색 없는 기본 모양·`plain` 아이콘. porchr-ui에 내장 색 테마는 없다)
2. 기본 플러그인: 조작 플러그인 하나(porchr-nvim, 또는 처음 실행 창에서 고른 것)와 화면 묶음(porchr-code)
3. 사용자가 고른 플러그인 (`[ui] plugins` 차례대로, 그다음 `--plugin`)
4. 사용자 설정 (설정 파일, `init.lua`, 사용자 테마 폴더)
5. 띄울 때 준 것과 도는 동안 고른 것 (`--permission-mode`, `--input`, `<leader>uC`로 고른 테마)

### 권한 모드

먼저 찾은 것이 이긴다:

1. 세션 옵션: `porchr new --permission-mode <모드>`, 또는 porchr-ui가 만드는 세션에는 `porchr ui --permission-mode <모드>`
2. 그 세션의 폴더·종류에 맞는 `[[defaults]]` 항목: `path`·`kind`가 다 맞는 것 > `kind`만 > `path`만 (깊은 폴더 먼저, 조건까지 같으면 뒤에 적은 것). [`[[defaults]]`](#defaults) 참고
3. sub: main의 모드 (main이 지금 도는 모드, 계획 모드면 main에 정한 모드). 흐름의 다음 단계: 앞 단계에 정한 모드 (그 단계 안에서 바꾼 모드는 잇지 않는다. 모드를 정하지 않은 단계에서 고른 manual만 잇는다)
4. `agent`만 적은 `[[defaults]]` 항목 (뒤에 적은 것이 이긴다)
5. `[claude] default_permission_mode`
6. 처음 실행 답: `manual`, `auto`, `bypass`(= `bypassPermissions`). `setup.json`에 둔다. porchr-ui 처음 실행 창(답도 설정 파일 값도 없으면 켤 때 뜬다), `porchr setup`(번호로 고르기, 또는 `porchr setup --permission-mode manual|auto|bypass`), porchr-nvim `<leader>ap`(normal 조작 `Ctrl+X p`)에서 고른다
7. 없음: porchr는 `--permission-mode`를 넘기지 않고 claude가 자기 설정을 쓴다. 거기에 `defaultMode`가 없으면 porchr가 띄우는 `claude -p`는 터미널의 claude와 달리 manual로 시작한다. 대화를 이어 띄우면 `claude -p`는 대화 기록에서 plan만 잇는다 (마지막 질문을 plan으로 보냈을 때). 다른 모드는 자기 설정 모드로 돌아가고, 바꾼 뒤 질문을 보내지 않은 모드는 기록에 아예 없다. 그래서 같은 대화를 이어 띄울 때(fork는 아니다) porchr는 그 대화에서 마지막으로 고른 모드를 넘긴다 (`origin` `agent`): 세션 안에서 모드를 바꿨으면(Shift+Tab, `porchr mode`, 계획 모드 끝) claude가 마지막으로 알린 모드 (기록이 이미 잇는 plan은 빼고). 세션을 닫은 뒤 터미널의 claude에서 그 대화를 이어 썼으면 거기서 마지막으로 돈 모드(질문을 보낸 모드, 또는 질문 없이 Shift+Tab으로 고른 모드)가 porchr가 알던 모드보다 먼저다 (거기서 바꾸지 않았어도): porchr가 마지막으로 본 뒤(claude를 띄울 때와 턴이 끝날 때)에 적힌 대화 기록에서 읽는다. 거기서 고른 bypass는 잇지 않는다 (bypass는 porchr에서 정했을 때만 넘긴다). 세션 안에서 모드를 바꾼 적이 없고 터미널에서 이어 쓰지도 않았으면 넘기지 않는다. 세션에 정한 모드는 그대로 없다

- 세션 옵션이 없으면 main의 모드는 그 claude를 처음 띄울 때 정해 세션에 남긴다. 나중에 이어가도 같은 모드다. 다만 세션 안에서 모드를 바꿨으면(Shift+Tab, `porchr mode`, 계획 모드 끝) claude가 마지막으로 알린 모드로 잇는다. 설정 파일이나 답을 고치면 claude를 아직 띄우지 않은 세션부터 맞는다.
- sub와 흐름의 다음 단계는 만들 때 모드를 받는다. main이 아직 정하지 않은 sub는 (2의 `[[defaults]]` 값도 없으면) 처음 뜰 때 정한다: main이 처음 뜨면 넘길 모드를 main 자기 순서로(main 폴더의 `kind = "main"`이거나 `kind` 없는 `[[defaults]]`, 그다음 4~7) 정해 둘 다에 남긴다.
- main이나 앞 단계와 **다른 에이전트로 뜨는** sub·흐름 단계는 이 차례를 쓰지 않는다: 띄우는 세션의 모드와 그 에이전트에 정해 둔 모드(2의 `[[defaults]]`, 4~6) 가운데 더 엄한 쪽이고, 정해 둔 것이 없으면 manual이다 ([안내서](guide.ko.md#코어가-하는-것) "섞어 띄우기"). 정한 곳은 정해 둔 모드 그대로면 그곳, 아니면 `stricter`다.
- sub를 만들 때 다른 모드를 주면(`porchr new --parent … --permission-mode …`) 거절하고, 오류 글에 그 sub가 받을 모드를 적는다.
- 정한 모드가 있는 세션(1~6)도 같은 대화를 이어 띄울 때(fork는 아니다) 그 대화에서 마지막으로 고른 모드로 잇는다: 세션을 닫은 뒤 터미널의 claude에서 그 대화를 이어 썼으면 거기서 마지막으로 돈 모드(7처럼 질문의 모드나 Shift+Tab)가 정한 모드와 세션 안에서 바꾼 모드보다 먼저다 (`origin` `agent`). 7처럼 porchr가 마지막으로 본 뒤에 적힌 대화 기록에서 읽고, 거기서 고른 bypass는 잇지 않는다. 그 모드가 정한 모드와 같으면 늘 하듯 정한 모드를 넘긴다. 세션에 정한 모드는 그대로다.
- 정하기 전에는 세션 목록이 그 세션을 지금 띄우면 넘길 모드와 정한 곳을 보인다 (`launchPermissionMode`, 위 순서대로: `[[defaults]]` 값이 없는 sub는 main의 모드, main도 아직이면 main이 처음 뜨면 넘길 모드. 넘기지 않을 때, 설정 파일을 읽지 못하거나 모르는 모드라 claude를 띄우지 않을 때는 칸이 없다). 설정 파일과 답이 바뀌면 따라간다. `porchr spec <세션>`은 `permission auto (설정 파일, 띄울 때 정함)`처럼 보인다.
- 처음 실행 창의 Esc는 아무것도 남기지 않는다. 답도 설정 파일 값도 없으면 다음에 켤 때 다시 묻고, 그동안은 claude 자기 설정이다. 켤 때의 조작 쪽 Esc는 이번만 건너뛴다: 조작은 처음 실행에만 물으니 권한 모드에 답하면 다시 묻지 않는다.
- 창에는 모드가 셋이다. `acceptEdits`, `plan`, `dontAsk`는 설정 파일이나 세션 옵션으로 쓴다.
- porchr가 넘긴 모드와 정한 곳(`session`, `config`, `setup`, 세션 안에서나 터미널에서 바꿨으면 `agent`)은 `agent_launch` 이벤트에 남는다. `porchr ls`는 세션마다 모드를 보인다 (`권한모드=`): porchr가 넘기는 모드, `띄울때정함`(claude를 처음 띄울 때 정한다), `CLI설정`(넘기지 않는다).
- **bypass는 이름으로 고른다.** porchr는 claude를 늘 `--allow-dangerously-skip-permissions`로 띄운다 ([안내서](guide.ko.md#porchr가-claude에-더하는-것)). bypass를 켜는 것이 아니라, 어느 세션이든 언제든 `bypassPermissions`를 이름으로 골라 바꿀 수 있게 한다: porchr-ui 모델 창, `porchr mode <세션> bypassPermissions`, `porchr spec <세션> --permission-mode bypassPermissions`, `session.spec.set`. 이것이 없으면 Claude Code는 떠 있는 프로세스를 bypass로 바꾸기를 거절한다. 다음 권한 모드(porchr-ui Shift+Tab, 모드 없는 `porchr mode <세션>`)는 `bypassPermissions`를 건너뛴다 (세션에 정한 모드가 bypass면 남긴다): 누르는 즉시 claude에 가서 턴 중에도 바뀌니, auto로 가는 길에 bypass를 지나가면 그 사이 정말 bypass다 (그 사이 부른 도구는 묻지 않고 돌고, 그 사이 처음 뜬 sub는 bypass로 떠서 그대로 남는다). Claude Code 설정으로 bypass를 막은 환경(`permissions.disableBypassPermissionsMode`)은 그대로 막힌다.
- porchr는 auto·bypass를 스스로 켜지 않는다.

### 모델·effort

세션의 모델·effort(세션 spec)는 칸마다 먼저 찾은 것이 이긴다:

1. 세션에서 고른 값: `porchr new --model <모델> --effort <단계>`, porchr-ui의 spec 창(입력창 `/model`·`/effort`도 이 창을 연다. 거기서 고른 [`[[pinned]]`](#pinned) 항목도), `porchr spec <세션> --model <모델> --effort <단계>`, `session.spec.set`. 이 세션을 띄운 에이전트가 고른 값도 여기다 (`session_spawn`의 `model`·`effort`, `flow_handoff`의 `next_model`·`next_effort`)
2. 그 세션의 폴더·종류에 맞는 `[[defaults]]` 항목: `path`·`kind`가 다 맞는 것 > `kind`만 > `path`만 (깊은 폴더 먼저, 조건까지 같으면 뒤에 적은 것). [`[[defaults]]`](#defaults) 참고
3. sub: 부모의 값. 흐름의 다음 단계: 앞 단계의 값
4. `agent`만 적은 `[[defaults]]` 항목 (뒤에 적은 것이 이긴다)
5. `[claude] default_model`·`default_effort`
6. 없음: porchr는 `--model`·`--effort`를 넘기지 않고 claude가 자기 설정(Claude Code 설정 `model`·`effortLevel`)과 모델 기본값을 쓴다

- porchr가 넘긴 값은 Claude Code 설정 `model`·`effortLevel`보다 이긴다: claude는 실행 인자를 설정 파일보다 먼저 본다. porchr는 Claude Code 설정 파일을 고치지 않는다.
- main의 설정 파일 값은 그 claude를 처음 띄울 때 세션에 남는다. 나중에 이어 가도 같은 값이다. 설정 파일을 고치면 claude를 아직 띄우지 않은 세션부터 맞는다. 띄우기 전 세션의 spec은 띄울 때 쓸 설정 파일 값을 출처 `config`로 보인다.
- sub 세션과 흐름의 다음 단계는 만들 때 정한다: 2의 `[[defaults]]` 항목이 먼저고, 남은 칸은 부모(앞 단계)의 spec을 물려받는다. 폴더 값이 부모의 값보다 먼저라, main의 모델을 opus로 바꿔도 `path`만 적은 항목이 `model = "sonnet"`인 폴더에 띄운 sub나 흐름의 다음 단계는 sonnet으로 뜬다 (그렇지 않으면 늘 부모가 있는 sub·흐름 단계는 `path`만 적은 항목을 쓸 일이 없다). 부모가 아직 정하지 않았으면 그때 부모 자기 순서로(부모 폴더의 `kind = "main"`이거나 `kind` 없는 `[[defaults]]`, 그다음 4·5) 정해 둘 다에 남긴다. 그 뒤 부모를 바꿔도 sub는 그대로다. fork와 `/clear`로 갈린 세션은 같은 대화를 잇는 것이라 spec을 그대로 갖는다. 새 main 세션(이어받기 포함)은 물려받지 않는다.
- 에이전트는 띄우는 세션의 모델·effort를 고를 수 있다 ("이번 sub는 opus로 띄워줘"). 고른 값은 `[[defaults]]`보다 먼저다. 도구 설명은 사용자가 말했거나 그 일에 다른 모델이 분명히 맞을 때만 고르라고 한다. 권한 모드는 고르지 못한다. 흐름에서 고른 값은 바로 다음 단계에만 쓴다: 그다음 단계는 아무도 고르지 않았으면 썼을 값을 물려받고, 고른 단계에서 사용자가 바꾼 값은 이어진다. 흐름 승인 창의 제목에 고른 모델·effort가 보인다. 모델 목록에 없는 모델이나 그 모델이 받지 않는 effort를 고르면 세션을 만들지 않고 도구 오류로 답한다. 모델만 골랐는데 나머지 순서로 온 effort를 그 모델이 받지 않으면 effort를 넘기지 않는다.
- 도는 세션에서 spec을 바꾸면 claude가 쉬고 있을 때는 바로 보내고(제어 요청 `set_model`, `apply_flag_settings`), 턴이 도는 중이면 그 턴이 끝난 뒤 다음 질문보다 먼저 보낸다. claude가 떠 있지 않으면 다음에 띄울 때 실행 인자로 넘긴다. claude가 거절하면(모르는 모델) spec을 앞 값으로 되돌린다. 보낸 값에 답이 없으면(보낸 바로 뒤 claude가 끝남 등) 대화의 spec 줄을 "답 없음"으로 닫고(`agent_spec` `rejected`), 값은 그대로 두어 다음에 띄울 때 넘긴다.
- 요청한 칸 가운데 일부만 바꿨으면(예: 모델·effort는 됐고 권한 모드는 claude가 거절) `session.spec.set`은 오류 대신 결과로 답한다: 결과의 `failed`에 바꾸지 못한 칸(`model`, `effort`, `permission_mode`)마다 까닭(claude의 글 그대로)이 있다. 하나도 바꾸지 못했으면 전처럼 오류다. porchr-ui는 바꾼 것과 바꾸지 못한 것을 알림 하나로 보이고, 머리줄은 실제 값을 보인다. `porchr spec`은 결과를 출력한 뒤 바꾸지 못한 칸을 표준 에러에 알리고 종료 코드 1로 끝난다.
- 세션에서 effort를 고를 때(`porchr new --effort`, spec 창, `porchr spec --effort`, `session.spec.set`)는 모델 목록(`available_models`)이 그 모델의 단계를 알리면 그 단계만 받는다 (아니면 `BAD_SPEC`, 목록에 없거나 단계를 알리지 않는 모델은 위 다섯). Claude Code는 모르는 단계도 성공으로 답하고 조용히 버려서, 고른 값이 들어갔는지 알 수 없기 때문이다. 설정 파일 값과, 모델만 바꿔 spec의 effort가 새 모델에서 잘리는 경우는 아래처럼 다르다고만 보인다.
- claude가 받아들였지만 다른 값을 알리면(effort를 받지 않는 모델, 모델의 effort 상한, 바쁠 때의 대체 모델, 세션 안에서 claude가 스스로 바꾼 모델) porchr는 spec을 그대로 두고 다르다고만 보인다 (`SessionInfo.spec.modelDiffers`·`effortDiffers`). 다시 덮어쓰지 않고, 이어 갈 때도 spec으로 띄운다.
- porchr가 넘긴 값과 정한 곳(`session`, `config`, 띄운 에이전트가 골랐으면 `agent_pick`)은 `agent_launch` 이벤트의 `model`·`effort` 갈래에, 바꾼 것과 그 결과는 `agent_spec` 이벤트에 남는다 (`porchr events <세션>`).

### 플러그인

porchr-ui는 화면을 그리고, 화면 모양과 조작하는 법은 플러그인이 정한다. 플러그인은 두 곳에서 온다:

- **사용자가 고른 플러그인**: `[ui] plugins`와 `--plugin` (둘 다 없으면 처음 실행 창에서 고른 조작 플러그인, 그것도 없으면 깐 porchr-nvim). 이 가운데 하나가 조작 플러그인일 수 있다.
- **화면 묶음**: 모여서 화면을 이루는 플러그인들의 폴더. 기본은 porchr-code다. 지금은 조작 플러그인 `keymap`(normal 조작: Claude Code처럼 모드 없는 입력, 골랐을 때만 읽는다), `theme`(테마와 `nerd` 아이콘), `layout`(창 자리), `tree`(세션 트리), `statusline`(머리줄·진행 줄·작업 줄·바닥 안내 줄·입력창 제목·`/` 찾기 줄), `transcript`(대화 창 꾸밈), `ask`(답 창), `confirm`(확인 창), `pickers`(which-key 창·자동완성 메뉴·고르기 창 `porchr.ui.select`·목록 창(키맵 목록·지난 알림·테마 고르기·흐름 보기·세션 정보·구독 사용량)·세션 고르기·세션 찾기·이름 바꾸기·폴더 골라 새 세션·에이전트 세션 이어받기 창·처음 실행 창), `notify`(알림 창·데스크톱 알림)가 있다. 이 플러그인 중 하나를 끄면 답하거나 입력을 받는 부분(답 창, 확인 창, 처음 실행 창, 자동완성 메뉴, 찾기 줄, 상태 줄, 알림)은 porchr-ui가 색 없는 최소판으로 그리고, 트리·which-key 창·목록 창·세션 고르기·세션 찾기·이름 바꾸기·폴더 고르기·이어받기 창은 그냥 없다 (그 키는 등록한 플러그인이 없다고 알린다).

porchr-ui는 이 차례로 읽는다 (뒤의 것이 이긴다, [무엇이 이기나](#무엇이-이기나)):

1. 조작 플러그인 (하나만, 아래 참고)
2. 화면 묶음 (그 `plugins` 차례대로)
3. 그 밖에 고른 플러그인: `[ui] plugins` 차례대로, 그다음 `--plugin <폴더|파일.lua>` (여러 번 줄 수 있다)
4. 설정 파일 옆의 `init.lua`

무엇을 읽나:

- `[ui] plugins` 키가 있으면 그 목록, 없으면 처음 실행 창에서 고른 조작 플러그인, 그것도 없으면 깐 porchr-nvim (`--plugin`을 주면 그 둘은 켜지 않는다). `[ui] plugins`도 `--plugin`도 화면 묶음을 끄지 않는다: 끄는 것은 `[ui] disable`이다.
- 조작 플러그인: `--plugin`·`[ui] plugins`를 적었으면 그 안의 조작 플러그인(없으면 내장 키맵, `[ui] plugins = []`도) > porchr-ui 처음 실행 창에서 고른 것(`setup.json`에 둔다, 이 파일에는 쓰지 않는다: 기본 자리만 바꾼다) > 깐 porchr-nvim. `[ui] disable`로 끈 조작 플러그인은 어느 쪽으로도 읽지 않는다. 처음 실행 창은 처음 실행이고 `--plugin`도 `[ui] plugins`도 없고 깔린 것이 둘 이상이면(porchr-nvim, `porchr-code.keymap`) 권한 모드 앞에 이것을 묻고, 고르면 porchr-ui가 플러그인을 다시 읽는다. 설정 파일에 `[claude] default_permission_mode`(또는 `agent`만 적은 `[[defaults]]` 항목의 `permission_mode`)가 있으면 켤 때 창이 뜨지 않아 조작도 묻지 않는다 (`[ui] plugins`에 다른 것을 적거나 `porchr setup --keymap`으로 고르지 않았으면 porchr-nvim). 다시 고르기는 `setup.keymap`(porchr-nvim `<leader>ak`, normal 조작 `Ctrl+X k`)이나 `porchr setup --keymap <이름>`. 고른 것이 더는 깔려 있지 않으면 알리고 porchr-nvim으로 돈다.
- `porchr ui --no-keymap`: 조작 플러그인 없이 porchr-ui 내장 키맵. 화면 묶음, 그 밖의 플러그인, `init.lua`는 읽는다.
- `porchr ui --no-plugins`: 아무것도 읽지 않는다. 화면 묶음도 `init.lua`도 없다: porchr-ui의 색 없는 최소판과 내장 키맵.

**조작 플러그인.** 매니페스트에 `kind = "keymap"`이라고 적힌 플러그인이 키 입력을 받아 porchr-ui를 조작하는 법을 정한다. porchr-nvim이 그렇고 (`style = "nvim"`), 화면 묶음의 `porchr-code.keymap`도 그렇다 (`style = "normal"`: `[ui] plugins = ["porchr-code.keymap"]`로 적는다). porchr-ui는 하나만 읽는다: 둘을 적으면 뒤의 것을 읽고 앞의 것은 알리고 건너뛴다. 목록 어디에 있든 맨 먼저 읽는다. 조작 방식을 따로 고르는 설정은 없다: 읽은 조작 플러그인이 곧 조작 방식이다. Lua `porchr.style()`은 그 `style`을 돌려준다 (조작 플러그인이 없으면 nil).

**화면 묶음.** porchr-ui는 조작 플러그인과 따로 찾는다. 읽을 수 있는 첫 것을 쓴다:

1. `porchr ui --screen <폴더>`, 없으면 환경 변수 `PORCHR_SCREEN_DIR`. 그 폴더만 본다: 읽을 수 있는 묶음이 아니면 알리고 화면 묶음 없이 돈다 (깐 것으로 넘어가지 않는다)
2. 데이터 폴더의 `plugins/porchr-code/`
3. porchr-ui 실행 파일 옆 `../share/porchr/plugins/porchr-code/` (Homebrew. 부른 경로와 링크를 푼 경로 둘 다)

찾지 못하면 화면 묶음 없이 돈다. 그러면 테마가 없다 (색 없는 기본, [테마](#테마) 참고). 깐 묶음을 읽지 못하고(옛 플러그인 API, 망가진 `porchr-bundle.toml`) 다른 것도 없으면 그 까닭을 알린다. 묶음 폴더 맨 위에는 `porchr-bundle.toml`이 있다: `name`, `version`, `api`(플러그인 매니페스트와 같은 플러그인 API), `plugins`(읽을 플러그인 폴더, 이 차례로), `keymaps`(묶음에 든 조작 플러그인 폴더. `plugins`와 같이 읽지 않는다). 묶음 안 플러그인 이름은 `<묶음>.<폴더>`다. 예: `porchr-code.theme`. 알림, 테마 고르기 창, `[ui] disable`에 이 이름을 쓴다.

**매니페스트.** 플러그인 폴더에는 `porchr-plugin.toml`이 있다: `name`, `version`, `api`, `entry`(시작 파일, 기본 `init.lua`), 그리고 없어도 되는 `kind`: `"keymap"`(조작 플러그인: 키 입력만), `"screen"`, `"theme"`. 없으면 그 밖의 플러그인이다 (다른 값이면 알리고 그 플러그인을 건너뛴다). `style`은 조작 플러그인만 쓴다: 조작 모양의 이름, 예 `"nvim"`. `description`(한 줄, 또는 `{ en = "…", ko = "…" }`)은 처음 실행 창에서 조작 플러그인을 고를 때 보인다.

- 이름은 데이터 폴더의 `plugins/<이름>/`(설치 스크립트가 까는 곳)에서 먼저, 그다음 porchr-ui 실행 파일 옆 `../share/porchr/plugins/<이름>/`(Homebrew. 부른 경로와 링크를 푼 경로 둘 다)에서 찾는다. 둘 다 있으면 읽을 수 있는 앞의 것이다. 앞의 것이 옛 플러그인 API거나 매니페스트가 망가졌으면 알리고 다음 것을 쓴다.
- `api`가 porchr-ui가 아는 것(지금 `3`)이 아닌 플러그인이나 묶음은 알리고 건너뛴다. 같은 시작 파일은 한 번만 읽는다.
- 모두 Lua 상태 하나에 차례로 읽는다. 읽다가 고장 난(Lua 오류) 플러그인은 알리고 그것이 등록한 것만 되돌린 뒤 다음 것을 읽는다 (다른 플러그인은 그대로 돈다). 고른 플러그인(화면 묶음 밖)이 모두 고장 나면 내장 키맵으로 돈다고 알린다. `init.lua`는 [init.lua](#initlua) 참고.
- 플러그인 API 안내는 [porchr-ui docs/plugin-api.ko.md](https://github.com/porchr/porchr-ui/blob/main/docs/plugin-api.ko.md)에 있다.

### 테마·아이콘과 그 밖

| 설정 | 차례 (왼쪽이 이긴다) |
|---|---|
| 테마 | `<leader>uC` (porchr-ui를 닫을 때까지) > `[ui] theme` > `porchr.opt.theme` (porchr-code의 `theme` 플러그인이 `terminal`로 놓는다. `init.lua`가 바꿀 수 있다) > 테마 없음: porchr-ui의 색 없는 기본 |
| 이름이 같은 테마 파일 | 사용자 `themes/` > 플러그인 `themes/` (내장 테마 파일은 없다) |
| 이름표 하나 | 플러그인이나 `init.lua`의 `porchr.hl.set` (뒤의 것이 이긴다) > 테마 파일 > porchr-ui 기본값 > 플러그인 기본값 (`porchr.hl.set(이름, { …, default = true })`) |
| 아이콘 | `[ui] icons` > `porchr.opt.icons` > `plain` |
| 배경 (키마다) | `[ui.background]` > 플러그인의 `porchr.image.background` > 없음 (창은 화면 배경이 비친다, 입력창·떠 있는 창은 빼고) |
| 조작 플러그인 | `--no-keymap` (없음) > 둘을 적으면 뒤의 것 |
| 켤 때 입력창 | `--input` > `[ui] input` > `show` |
| `porchr.opt.*` | `init.lua` > 플러그인 (뒤 것이 이긴다) > porchr-ui 기본값 |
| 키맵 (같은 모드·키·창) | `init.lua` > 플러그인 (뒤 것이 이긴다) > 내장 키맵 |

## init.lua

- 설정 파일 옆의 `init.lua` (기본 `~/.config/porchr/init.lua`).
- porchr-ui가 켤 때마다 조작 플러그인, 화면 묶음, 고른 플러그인 뒤에 읽는다. 그래서 여기서 정한 것이 이긴다. 키 하나 바꾸려고 `[ui] plugins`를 적지 않아도 된다.
- porchr는 이 파일을 만들지 않는다. 필요하면 직접 만든다.
- 고장 나면(Lua 오류) porchr-ui는 알리고 이 파일만 빼고 돈다. 플러그인은 그대로 읽는다.
- `--no-plugins`면 읽지 않는다. `[ui] plugins = []`나 `--no-keymap`이어도 읽는다.
- 플러그인과 같은 `porchr` Lua API(Lua 5.4)를 쓴다: [porchr-ui docs/plugin-api.ko.md](https://github.com/porchr/porchr-ui/blob/main/docs/plugin-api.ko.md) (와 [`src/plugin.rs`](https://github.com/porchr/porchr-ui/blob/main/src/plugin.rs) 맨 위 주석). API는 안정판으로 공개할 때까지 바뀔 수 있다.
- `"normal"` 같은 모드 이름은 조작 플러그인이 정한다. porchr-nvim은 `normal`, `insert`, `replace`, `visual`, `vline`, `vblock`을 정한다. normal 조작(`porchr-code.keymap`)은 모드 하나 `chat`만 정해서, `"normal"`에 묶은 키는 이 조작에서 먹지 않는다.

```lua
-- leader 키를 Space 대신 쉼표로 (그러면 <leader>ac 같은 키 이름은 ",ac")
porchr.opt.leader = ","

-- NORMAL에서 Q로 도는 턴을 멈춘다 (porchr-nvim에는 <leader>ac도 있다)
porchr.keymap.set("normal", "Q", "agent.cancel", "턴 멈추기")

-- 세션 트리가 켤 때부터 모든 세션을 보인다 (porchr-ui를 띄운 폴더 아래만이 아니라)
porchr.opt.tree_scope = "all"

-- 보낸 뒤에도 INSERT에 남는다 (porchr-nvim은 이것을 켠다)
porchr.opt.normal_after_submit = false

-- 이름표 하나에 내 색을 준다. 테마를 바꿔도 남는다
porchr.hl.set("Accent", { fg = "magenta", bold = true })
```

- **leader 키**는 `config.toml`이 아니라 여기의 옵션이다 (키·옵션은 `init.lua`): 위처럼 `porchr.opt.leader = ","`. 키 이름은 LazyVim 문서처럼 `<leader>ac`로 쓰고, 키맵 목록(`<leader>sk`) 제목에 leader가 무엇인지 보인다 (`<leader> = Space`).
- `porchr.keymap.set(모드, 키, 동작, 설명)`: 키는 vim 표기(`"gg"`, `"<leader>c"`, `"<C-d>"`). 동작은 동작 이름, `"mode.<이름>"`, 또는 Lua 함수. 넷째 인자는 표 `{ desc = "…", win = "tree", hidden = true }`여도 된다.
- 모든 키와 그 동작은 `<leader>sk`(porchr-nvim)로 본다. 동작 이름은 `src/plugin.rs` 맨 위 주석과 [`src/keymap.rs`](https://github.com/porchr/porchr-ui/blob/main/src/keymap.rs)의 `Action::name`에 있다.
- [porchr-nvim 안내서](https://github.com/porchr/porchr-nvim/blob/main/docs/guide.ko.md) "한·중·일 입력기"에 INSERT를 나가면 macOS 입력기를 영문으로 바꾸는 `init.lua` 예가 있다.

## porchr.opt

플러그인이나 `init.lua`에서 정한다. porchr-ui는 플러그인과 `init.lua`를 다 읽은 뒤 한 번 읽는다. 그 뒤에 바꾼 것은 다음에 켤 때까지 먹지 않는다. porchr-nvim 칸은 porchr-nvim이 정한 값이다 (—는 porchr-ui 기본값 그대로). 기본 플러그인을 쓰면 이 값이 실제 값이다. `theme`만은 화면 묶음 porchr-code가 정한다. porchr-nvim 대신 normal 조작(`porchr-code.keymap`)을 쓰면 그 플러그인이 `builtin_keys = false`, `hangul_keys = true`, `clipboard = "unnamedplus"`를 정하고 나머지는 porchr-ui 기본값 그대로다.

| 옵션 | porchr-ui 기본값 | porchr-nvim | 하는 일 |
|---|---|---|---|
| `leader` | `" "` | `" "` | 키맵의 `<leader>`가 가리키는 키 (예: `","`). 안내 글·which-key 창은 `<leader>`로 쓴다 |
| `hangul_keys` | `false` | `true` | 글을 받지 않는 모드에서 한글(두벌식) 자모를 같은 자리의 QWERTY 키로 친다 (`ㅓ` = `j`) |
| `builtin_keys` | `true` | `false` | `false`면 porchr-ui 내장 전역 키(Ctrl+Q 등, Tab)와 대화 창·세션 트리 기본 키를 끈다. 묶지 않은 키는 아무것도 하지 않는다. 입력창 글 편집 키(Enter 보내기, BS, 화살표 …)는 남는다 |
| `timeoutlen` | `300` | `300` | 여러 키 묶음의 앞 키를 누르고 which-key 창이 뜰 때까지의 밀리초 |
| `hintline` | `true` | `false` | 바닥 안내 줄. `hintline`·`header_buttons`는 porchr-ui가 아니라 porchr-code `statusline` 플러그인의 옵션이다 (그릴 때 읽어서 `init.lua`에서 정해도 된다) |
| `header_buttons` | `true` | — | 머리줄 왼쪽 끝의 세션 트리 버튼 `◧` (누르면 열고 닫는다) |
| `input_title` | `true` | — | 입력창 제목에 모드와 누르는 중인 키 (` 입력 · NORMAL · d2 `, porchr-code `statusline` 플러그인의 옵션). `false`면 그 플러그인은 입력창 제목을 정하지 않는다: `init.lua`에서 `porchr.win.set_config("input", { title = … })`로 직접 정할 때 |
| `tree_width` | `32` (16~80) | — | 세션 트리 폭 (칸). `tree_*` 셋은 porchr-ui가 아니라 porchr-code `tree` 플러그인의 옵션이다 (처음 그릴 때 읽어서 `init.lua`에서 정해도 된다) |
| `tree_open` | `false` | — | 켤 때 세션 트리를 열어 둔다 (포커스는 옮기지 않는다) |
| `tree_scope` | `"under"` | — | 켤 때 세션 트리가 보이는 범위: `"under"`는 porchr-ui를 띄운 폴더(`--cwd`)와 그 아래 폴더, `"all"`은 모든 세션. `tree.scope`(porchr-nvim을 쓰면 트리에서 `H`)가 porchr-ui를 닫을 때까지 바꾼다. 다른 값이면 알린다 |
| `canvas_open` | `"notify"` | — | 지금 탭이 보이는 세션에서 에이전트가 캔버스를 쓰면: `"notify"`는 여는 키와 같이 알린다 (porchr-nvim `<leader>fc`, normal 조작 Ctrl+X E), `"split"`은 지금 window를 `canvas_split` 쪽에 나눠서, `"window"`는 지금 window에, `"tab"`은 맨 끝 새 탭에 (탭은 그대로). 그 탭에 이미 보이는 캔버스면 다시 그리기만 한다. 포커스는 그대로 |
| `canvas_split` | `"right"` | — | `canvas_open = "split"`과 여는 키가 캔버스를 놓을 쪽: `"right"`, `"left"`, `"below"`, `"above"` |
| `transcript_padding_top` | `1` (0~3) | — | 대화 창 위에만 두는 빈 줄 수 (`0`이면 없음). 세션 트리는 그대로 화면 위 끝까지 닿는다. 대화 창이 3줄보다 낮아지면 여백을 줄이고, 대화 칸 오른쪽 위 알림 창도 같이 내려온다 |
| `mouse` | `true` | — | porchr-ui가 마우스를 받는다: 누르면 그 창으로 포커스가 가고, 플러그인 창의 버튼을 누르면 그 동작을 하고, 휠은 그 아래 창을 스크롤한다. 그래서 터미널의 글 고르기(끌어서 복사)는 Shift+끌기가 된다 (Ghostty). 대화 창·입력창 안에서 끌어서 고르기는 아직 없다: Shift+끌기나 visual 모드의 `y`를 쓴다. `false`면 끈다 |
| `clipboard` | `""` | `"unnamedplus"` | `"unnamedplus"`면 `y` `d` `c` `x`가 시스템 클립보드에도 넣고 `p`가 거기서 꺼낸다 (이 컴퓨터에서는 pbcopy·pbpaste, SSH면 OSC 52로 터미널에. OSC 52로는 읽지 못한다) |
| `autoindent` | `false` | `true` | 새 줄(`o` `O`, INSERT 줄바꿈)이 윗줄 들여쓰기를 따른다. 들여쓰기만 두고 나간 줄은 비우고, `cc` `S`는 들여쓰기를 남기고, 줄 앞 공백에서 BS는 `shiftwidth`만큼 지운다 |
| `shiftwidth` | `2` (1~16) | `2` | `>>` `<<`, INSERT 들여쓰기, 줄 앞 공백 BS의 칸 수. 들여쓰기는 늘 공백이다 |
| `normal_after_submit` | `false` | `true` | INSERT에서 보내고 코어가 받으면 normal 모드로 간다. 턴이 도는 중이라 보내지 못했으면 INSERT 그대로 |
| `ignorecase` | `false` | `true` | `/` 찾기가 대소문자를 가리지 않는다 |
| `smartcase` | `false` | `true` | `ignorecase`일 때 찾는 글에 대문자가 있으면 가린다 |
| `hlsearch` | `true` | — | 찾은 곳을 칠한다 |
| `incsearch` | `true` | — | 치는 동안 찾은 곳으로 따라간다 |
| `wrapscan` | `true` | — | 찾기가 끝에서 처음으로 돈다 |
| `completion` | `{ ghost = true, auto_show = false, min_length = 2, docs = true }` | — | `ghost`: 첫 낱말 후보의 남은 글자를 흐리게 (Tab으로 받는다). `auto_show`: 쓰는 대로 낱말 메뉴를 띄운다 (기본은 손으로 열 때만). `min_length`(1~10): 몇 글자부터. `docs`: 슬래시 명령 설명 창. 적지 않은 칸은 기본값 그대로다 |
| `theme` | 없음 | — | 플러그인이 정하는 기본 테마. porchr-code의 `theme` 플러그인이 `"terminal"`로 놓는다. `[ui] theme`가 먼저다. 테마가 하나도 없으면 색 없는 기본 |
| `icons` | `"plain"` | — | 플러그인이 정하는 기본 아이콘 세트 (`plain`, 또는 플러그인이 `porchr.icons.set`으로 정한 세트. 예: porchr-code의 `nerd`). `[ui] icons`가 먼저다 |

괄호 안 범위를 벗어난 숫자는 그 범위 끝으로 맞춘다.

## 테마

- porchr-ui 자체에는 색 테마가 없다. 테마가 없으면 색 없는 기본(굵게·뒤집기·흐리게만)으로 그린다.
- 기본 테마는 화면 묶음 porchr-code의 `theme` 플러그인에 있다 (`theme/themes/*.toml`): `terminal`(그 플러그인이 놓는 기본. 터미널의 ANSI 16색이라 터미널 테마를 따르고, 몇 이름표만 Claude Code의 256색 값), `catppuccin-mocha`, `catppuccin-latte`(24비트 색. 화면 전체를 자기 바탕색으로 칠한다).
- 사용자 테마 파일: 설정 파일 옆의 `themes/*.toml` (`~/.config/porchr/themes/`). 읽은 플러그인의 폴더마다 있는 `themes/*.toml`도 읽는다 (`[ui] disable`로 끈 플러그인의 테마는 없다). 테마 이름은 `name`, 없으면 파일 이름이다.
- 테마 파일은 porchr-ui를 띄울 때 읽는다.
- 늘 쓸 테마는 `[ui] theme = "<이름>"`으로 적는다. `<leader>uC`(porchr-nvim. normal 조작은 `Ctrl+X T`. 동작 `theme.pick`)는 커서를 옮기면 그 테마로 미리 보인다. Enter 정하기, Esc 되돌리기. 고른 것은 porchr-ui를 닫을 때까지만 간다. porchr는 `~/.config`에 쓰지 않기 때문이다. 고르기 창에는 테마마다 출처가 보인다 (`사용자`, 또는 `플러그인 porchr-code.theme`).
- 없는 테마 이름이면 알리고 색 없는 기본으로 돈다.

형식 전부와 porchr-ui 이름표 목록은 porchr-ui [플러그인 API 설명서](https://github.com/porchr/porchr-ui/blob/main/docs/plugin-api.ko.md#테마-파일)에 있다. porchr-code [`theme/themes/`](https://github.com/porchr/porchr-code/tree/main/theme/themes)의 기본 테마 파일을 복사해 시작하면 된다. 같은 이름으로 사용자 `themes/`에 두면 그 테마 대신 쓴다.

```toml
name = "my-theme"           # 없으면 파일 이름
background = "dark"         # "dark" | "light" (고르기 창에 보인다)
desc = { en = "My colors", ko = "내 색" }  # 선택: 고르기 창의 설명 (글 하나도, 언어마다도 된다)

[palette]                   # 선택. [hl]에서 쓰는 색 이름
base = "#1e1e2e"
text = "#cdd6f4"

[hl]
Normal = { fg = "text", bg = "base" }
CurSearch = { fg = "base", bg = "red", bold = true }
TreeFolder = { link = "Info" }               # 다른 이름표를 따라간다
AgentBusy = { link = "Warn", bold = false }  # 따라가면서 조금 바꾼다
```

- 이름표는 nvim highlight group과 같은 것이다. 기본 이름표(`Normal`, `NormalFloat`, `Dim`, `Accent`, `Attention`, `Ok`, `Warn`, `Error`, `Info`, `Visual`, `Search`, `CurSearch`, `Yank`)가 바탕이고, 다른 이름표(`TreeFolder`, `MdCode`, `AgentBusy`, `TreeCursor` …)는 기본으로 그것을 따라간다. 테마는 기본 이름표만 정해도 된다.
- `[hl]`에는 porchr-ui가 모르는 이름표(부품 플러그인의 이름표 등)도 적는다. 이름이 이름표 꼴(`[A-Z][A-Za-z0-9]*`)이면 된다.
- 색: `#rrggbb`, ANSI 이름(`red`, `bright-red`, `dark-gray` …), 0~255, palette 이름, `none`(터미널 기본색). 꾸밈: `bold` `italic` `underline` `undercurl`(밑줄로 그린다) `strikethrough` `reverse` `dim` (`false`면 `link`로 따라온 꾸밈을 뺀다), 밑줄 색은 `sp`.
- 적은 이름표는 기본값을 통째로 바꾼다 (nvim `nvim_set_hl`과 같다). 이름표 꼴이 아닌 이름이나 모르는 색은 그 항목만 건너뛰고 알린다. 읽지 못하는 파일은 건너뛰고 알린다.
- `Normal`에 바탕색이 있으면 화면 전체를 그 색으로 칠한다. 떠 있는 창은 `NormalFloat`를 쓴다.
- 이름표마다 이 가운데 앞의 것이 이긴다: 플러그인이나 `init.lua`의 `porchr.hl.set`, 테마 파일, porchr-ui 기본값, 플러그인 기본값(`porchr.hl.set(이름, { …, default = true })`). 그래서 `init.lua`에서 `porchr.hl.set`으로 바꾼 색은 테마를 바꿔도 남는다.

아이콘: `[ui] icons`는 아이콘 세트 이름이다. `plain`(기본)은 porchr-ui에 있고, `nerd`는 porchr-code의 `theme` 플러그인이 정한다 (`porchr.icons.set("nerd", { … })`. Nerd Font가 있는 터미널용). 차례는 `[ui] icons` > `porchr.opt.icons` > `plain`. 어느 플러그인도 정하지 않은 세트 이름이면 알리고 `plain`으로 돈다.

## 글 언어

설정 파일 맨 위에 `lang = "ko"`(한국어) 또는 `lang = "en"`(영어). 없으면 영어다. 셸 로케일(`LANG`, `LC_ALL`)은 보지 않는다. 정확히 이 두 값만 받고, 다른 값이면 영어로 돌고 알린다.

`lang`을 따르는 것:

- `porchr` CLI: 글과 `--help`
- 코어: 기록과 오류 글
- porchr-ui: 화면 글, 알림, 처음 실행 창, 데스크톱 알림, `--help`
- porchr-nvim·porchr-code: 키 설명(which-key 창, 키맵 목록), 묶음 이름, porchr-code 창의 글, 알림. 플러그인은 `porchr.lang()`으로 언어를 읽는다
- 설치 스크립트(`install.sh`). 같은 설정 파일을 읽고, 없으면 영어다
- porchr가 이벤트의 도구 호출 몇에 붙이는 제목(질문, 계획 승인, porchr 도구). 그때의 언어로 남는다. 다른 도구의 제목은 도구 이름과 입력이다

`lang`을 따르지 않는 것:

- 에이전트 출력. 번역하지 않는다. porchr는 claude에 넘기는 `LANG`을 바꾸지 않고, Claude는 Claude가 고른 언어로 답한다
- Claude에게 가는 글: MCP 안내 글, 도구 설명, porchr 도구의 결과·오류 글, 우편함 글·흐름 보고 앞의 porchr 틀, 사용량 한도가 풀린 뒤 이어 가는 글, 권한 요청이나 질문을 거절할 때 porchr가 보내는 글. 영어 하나다
- Homebrew 안내 글 (brew가 그대로 보인다)

고치면 코어는 저장한 뒤 1초쯤 뒤 새 글부터 새 언어로 쓴다 (기록에 이미 남은 글은 그대로). CLI와 설치 스크립트는 다음 실행부터, porchr-ui와 그 플러그인은 다음에 porchr-ui를 띄울 때부터다.

## 전체 예

`~/.config/porchr/config.toml`:

```toml
# porchr 글의 언어: "en" | "ko". 어느 [표]보다도 위에 둔다
lang = "ko"

[claude]
# 새 세션의 권한 모드. 처음 실행 답(porchr setup)보다 먼저다
default_permission_mode = "auto"
# 새 세션의 모델·effort (세션에서 고른 값과 아래 [[defaults]]가 먼저다)
default_model = "sonnet"
default_effort = "high"
# 턴 끝의 다음 질문 추천을 끈다
prompt_suggestions = false
# claude에 세션 제목을 묻지 않는다 (세션은 이름 없이 id로 보인다)
session_title = false
# porchr가 빼는 ANTHROPIC*이라도 이것은 claude에 넘긴다
pass_env = ["ANTHROPIC_BASE_URL"]
# 사용량 한도가 풀려도 이어 가지 않는다 (적지 않으면 Claude Code 설정 autoContinueAtUsageLimit를 따른다)
auto_continue_at_usage_limit = false

# 폴더·세션 종류("main", "sub", "flow" = 흐름의 다음 단계)별 모델·effort·권한 모드.
# 규칙마다 [[defaults]] 하나: path·kind > kind > path > 부모의 값 > agent만 > [claude] default_*
# ~/work/api: opus, sub는 sonnet·effort medium·auto 모드
[[defaults]]
agent = "claude"
path = "~/work/api"
model = "opus"

[[defaults]]
agent = "claude"
path = "~/work/api"
kind = "sub"
model = "sonnet"
effort = "medium"
permission_mode = "auto"

# ~/notes: haiku
[[defaults]]
agent = "claude"
path = "~/notes"
model = "haiku"

# porchr-ui 모델 창 맨 위의 이름 붙인 spec (적은 칸만 바꾼다)
[[pinned]]
name = "깊은 작업"
agent = "claude"
model = "opus"
effort = "xhigh"

[[pinned]]
name = "빠르게"
agent = "claude"
model = "haiku"
effort = "low"

[ui]
# 이 키가 없으면 처음 실행 창에서 고른 조작 플러그인, 그것도 없으면 깐 porchr-nvim. 목록을 적으면 이것으로 바뀐다
# (화면 묶음 porchr-code는 어느 쪽이든 읽는다). normal 조작: plugins = ["porchr-code.keymap"]
plugins = ["porchr-nvim"]
# 화면 묶음의 플러그인 하나("<묶음>.<폴더>")나 묶음 전체("porchr-code")를 끈다.
# porchr-code.theme을 끄면 그 테마(아래 catppuccin-mocha도)와 nerd 아이콘도 같이 없어진다
# disable = ["porchr-code.theme"]
# 데스크톱 알림 (tmux 안에서는 set -g allow-passthrough on)
notify = "osc9"
# 보는 세션만이 아니라 모든 세션
notify_scope = "all"
# 무엇을 알리나: 답 대기와 사용자가 연 턴의 끝(기본값), sub·흐름 단계의 턴 끝도
notify_wait = true
notify_turn_end = true
notify_message_turn_end = false
notify_flow_turn_end = false
input = "show"
theme = "catppuccin-mocha"
# Nerd Font가 있는 터미널에서만
icons = "nerd"
# true면 테마 바탕색을 칠하지 않는다 (터미널의 배경 투명도가 보이게). "all"이면 떠 있는 창 바탕도
transparent = false
# 대화 창 링크의 OSC 8: "auto"(터미널을 본다), "always", "never"
hyperlinks = "auto"
# 플러그인 그림(kitty graphics): "auto"(터미널에 묻는다, tmux 안이면 tmux에 읽는다), "always", "never"
images = "auto"

[ui.background]
# 화면 전체에 한 장, 트리는 따로, 입력창은 비우기 (기본값)
screen = "~/Pictures/bg.png"
tree = "~/Pictures/tree.png"
input = "none"

[canvas]
# Claude에게 캔버스를 쓰는 때와 자리(main 세션 폴더의 .porchr/canvas/)를 알린다. false면 뺀다
enabled = true
# main 세션이 늘 고쳐 둘 캔버스: 이름은 .porchr/canvas/ 아래 경로(.md 없이)
keep = [
  { name = "결정", desc = "사용자와 정한 것" },
  { name = "f-1/계획" },
]

[ui_tools]
# 에이전트가 porchr-ui 화면을 읽고(ui_view) 캔버스·세션을 열 자리를 고르는(ui_open) 도구. false면 주지 않는다 (기본 true)
enabled = true

[core]
# porchr-ui가 띄운 코어에서 마지막 porchr-ui가 닫힐 때: "drain"(기본) 하던 일을 마치면 꺼진다, "stop" porchr-ui와 같이 끈다, "keep" 남긴다
on_ui_quit = "keep"
# 턴이 돌거나 백그라운드 작업이 남은 동안 macOS가 잠들지 않게 한다 (기본 true)
prevent_idle_sleep = true
# 백그라운드 작업만 남았을 때: 마지막 턴이 끝난 뒤 이 시간까지 (기본 3, 0이면 턴이 도는 동안만, "unlimited")
background_awake_hours = 3

[store]
# 마지막으로 쓴 지 90일이 지난 압축 원본 조각을 지운다 (기본: 지우지 않는다)
raw_keep_days = 90

[orchestration]
# 다른 세션의 에이전트가 보낸 글을 받지 않는다 (기본 "accept")
inbound = "refuse"
# 에이전트가 띄운 sub의 턴이 끝나면 마지막 글을 main 우편함에 (false면 session_wait로만 받는다)
notify_parent = true
# main 하나에 같이 도는 sub 수 (기본 4)
max_running_subs = 2

[flow]
# 에이전트가 넘길 때 사용자에게 묻는다 (false면 묻지 않고 넘긴다)
gate = true
# gate = false일 때 흐름이 묻지 않고 가는 단계 수 (기본: steps의 단계 수, 없으면 10, "unlimited"면 상한 없음)
max_steps_without_allow = 6
# 고정 흐름 틀 (기본: 없음. 단계 이름은 넘길 때 주거나 "Step N")
steps = [{ name = "조사", desc = "Find what exists and write it down." }, { name = "구현" }, { name = "검토" }]
```

`~/.config/porchr/init.lua`:

```lua
porchr.keymap.set("normal", "Q", "agent.cancel", "턴 멈추기")
porchr.opt.tree_scope = "all"
porchr.opt.normal_after_submit = false
```
