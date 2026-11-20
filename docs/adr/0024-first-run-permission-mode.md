# 0024. 처음 실행 때 권한 모드 고르기: manual · auto · bypass 셋, 추천 표시 없음, 답은 state 폴더, 단계 7에

- 상태: **확정** (2026-11-05 사용자 결정, `philosophy-research.md` 3-3 P1~P5). ADR-0009의 "기본은 넘기지 않는다"를 바꾼다: 처음 실행 창에 답한 뒤에는 porchr가 늘 `--permission-mode`를 넘긴다. 나머지(사용자가 켤 때만 우회, 모드는 늘 보인다, 보드 도구 예외)는 그대로다. "구현 때 정할 것" 셋은 아래 "추가 (2026-11-06)"

## 맥락
- 사용자 제안 (2026-11-05): porchr에 처음 들어올 때 에이전트마다 어떤 권한 모드로 띄울지 고르는 창을 띄운다
- 조사 (Claude Code 2.1.318, [permission-modes](https://code.claude.com/docs/en/permission-modes)):
  - 시작 모드는 `--permission-mode` 인자 → 설정 파일 `defaultMode` → 내장 기본값 순서로 정해진다
  - 내장 기본값은 터미널 `claude`가 `auto`, **`claude -p`는 `default`(manual)**다. porchr는 `-p`로 띄우니, `defaultMode`가 없는 사용자는 터미널(auto)과 porchr(manual)가 다르게 돈다
  - 대화형 claude는 bypass를 처음 켤 때 경고 창을 띄우지만 **`-p`는 띄우지 않는다**
- 철학 후보 E(사용자 대신 승인하지 않는다, 우회는 사용자가 고를 때만), F(설정 파일을 고쳐 쓰지 않는다, 고른 값은 실행 인자로만)

## 결정
- **창의 답은 셋:** manual · auto · bypass ("에이전트 설정 그대로"는 넣지 않는다, P1)
- **추천 표시는 하지 않는다 (P2).** 답마다 그 모드가 하는 일을 한 줄씩 둔다. 순서는 manual → auto → bypass (더 묻는 쪽부터)
- **bypass 줄에는 Claude Code 자신의 경고를 그대로 옮긴다 (P4).** `-p`에서는 Claude의 경고 창이 뜨지 않으니 그 말을 이 창이 대신 전한다. 추천이 아니라 에이전트의 말이다. 원문: "Only use this mode in isolated environments like containers or VMs where Claude Code can't cause damage." (문구는 구현할 때 Claude Code 버전의 것을 다시 확인한다)
- **에이전트마다 한 줄.** 0.1.0은 Claude만이라 하나다. 다른 에이전트 CLI는 어댑터가 자기 모드를 셋에 맞춘다
- **답은 state 폴더에 둔다 (P3).** `~/.local/state/porchr/` 아래 (파일 이름은 구현 때). `~/.config`에는 쓰지 않는다 (ADR-0009: dotfiles가 관리한다)
- **정하는 순서** (위가 이긴다, ADR-0022의 "뒤가 이긴다"와 같다):
  1. 세션 옵션: `porchr new --permission-mode`, RPC `session.create`의 `permission_mode`
  2. 설정 파일: `[claude] default_permission_mode`
  3. 처음 실행 창의 답 (state 폴더)
  4. 없음 → 넘기지 않는다 (CLI 설정. 창에 답하기 전에 CLI로만 세션을 만들 때)
- **설정 파일에 값이 있으면 창을 띄우지 않는다**
- 창에 없는 모드(acceptEdits, plan, dontAsk)는 설정 파일과 세션 옵션으로 고른다
- 실제 모드는 claude가 알린 것을 보인다 (auto를 쓸 수 없으면 Claude가 manual로 시작한다). ADR-0023의 "porchr가 더한 것" 줄에 넘긴 모드와 **어디서 왔는지**(세션 옵션·설정 파일·처음 실행 답)를 같이 보인다
- **언제 만드나 (P5): 단계 7 마무리.** 설치·처음 실행과 같이, ADR-0011의 "처음 실행할 때 기본 조작 고르기"와 한 창으로 한다 (지금은 조작 플러그인이 porchr-nvim 하나라 권한 모드만 보인다)

## 구현 때 정할 것
- 창을 Esc로 닫으면 (다음에 다시 묻기 / 넘기지 않기로 기억하기)
- 나중에 다시 고르는 길 (동작 이름과 porchr-nvim 키, `porchr` 명령)
- 이미 쓰던 사용자(이 Mac 등)에게도 한 번 띄운다

## 근거
- 사용자가 직접 고르니 E에 맞다. porchr가 스스로 우회를 켜지 않는다
- 고른 값은 실행 인자로만 넘기고 Claude 설정 파일은 그대로라 F에 맞다. 터미널에서 바로 띄운 claude는 자기 설정대로 돈다
- 답한 뒤에는 늘 넘기니, `-p` 내장 기본값과 터미널 내장 기본값이 다른 문제가 없어진다
- 추천 표시 없이 하는 일만 보이면 porchr가 사용자 대신 고르지 않는다. bypass 경고는 `-p`가 빠뜨리는 에이전트의 말을 전하는 것이다 (PHILOSOPHY.md 1번의 뜻과 같은 쪽)
- state 폴더는 dotfiles를 건드리지 않고, 설정 파일에 적으면 그것이 이긴다

## 버린 대안
- **"에이전트 설정 그대로"를 답에 넣기:** porchr에서는 manual일 수 있어 사용자가 기대한 것과 다르게 돈다
- **추천 표시 (bypass 또는 auto):** porchr가 고르는 쪽으로 민다. 사용자 결정으로 뺐다
- **고를 때 `config.toml`에 적기:** `~/.config`는 dotfiles가 관리한다 (ADR-0009)
- **설치 스크립트에서 묻기:** 설치 뒤에 처음 실행하는 곳이 porchr-ui라 거기서 한 번에 묻는 편이 낫다
- **철학 갭 고치기에 넣기:** 지금 어긋나는 곳이 아니라 새 기능이다

## 결과
- 처음 실행 창이 생긴다 (단계 7)
- 답한 사용자에게는 Claude 설정의 `defaultMode`(전역·프로젝트)가 porchr 세션에 먹지 않는다. 바꾸려면 porchr에서 다시 고르거나 설정 파일에 적는다
- state 폴더에 사용자의 답이 생긴다. 설정 파일 다음으로 읽는다

## 다시 볼 때
- 다른 에이전트 CLI 어댑터를 만들 때 (모드 체계가 셋에 맞지 않으면)
- Claude Code가 `-p`의 내장 기본값이나 bypass 경고를 바꾸면

## 추가 (2026-11-06): 구현 때 정할 것
사용자 결정 "추천대로" (`roadmap-review.md` 6-2 F1·F2)
- **Esc로 닫으면:** 다음에 다시 묻는다. 아무것도 기억하지 않고, 그동안은 넘기지 않는다 (위 정하는 순서 4). 사용자 대신 고르지 않는다 (PHILOSOPHY.md 8번)
- **나중에 다시 고르는 길:** 답은 코어가 state 폴더에 두고 RPC로 읽고 쓴다 (PHILOSOPHY.md 10번 2: 어느 UI도 특별하지 않다). porchr-ui 동작 + porchr-nvim `Space ap` (에이전트 묶음), CLI `porchr setup`
- **이미 쓰던 사용자:** 위 그대로 한 번 띄운다

## 추가 (2026-11-07): 구현 (로드맵 7-1a, `first-run.md` 3장·6장)
사용자 결정 "반영하고 시작해줘" (작업 분해와 작은 결정)
- **모드를 정하는 때:** 세션 옵션은 세션을 만들 때, 그 밖(설정 파일·처음 실행 답)은 **claude를 처음 띄울 때** 정해 세션에 남긴다. 이어가기는 남긴 모드 그대로. 까닭: porchr-ui는 켜자마자 새 세션을 만들어서, 만들 때 정하면 창에 답하기 전에 만든 그 세션이 답을 받지 못한다. 이미 띄운 옛 세션(모드 없음)은 그대로다
- **답 파일:** `<state>/setup.json` (`{"format":1,"agents":{"claude":{"permissionMode":"auto","ts":…}}}`), 코어만 읽고 쓴다. RPC `setup.get`·`setup.set`, 알림 `setup.changed`
- **창:** 처음에는 고른 줄이 없다. 숫자는 고르기만 하고 Enter로 정한다 (bypass를 키 하나로 정하지 않게)
- **bypass 경고 원문:** 위 "결정"에 적은 글("Only use this mode in isolated environments…")과 다르다 (그 글을 어디서 옮겼는지는 적혀 있지 않다). 실제로 옮긴 것은 Claude Code 2.1.319 실행 파일의 bypass 경고 창(`BypassPermissionsModeDialog`) 글 전부다: 제목 "WARNING: Claude Code running in Bypass Permissions mode", 문단 셋 ("In Bypass Permissions mode, Claude Code will not ask for your approval before running potentially dangerous commands." / "This mode should only be used in a sandboxed container/VM that has restricted internet access and can easily be restored if damaged." / "By proceeding, you accept all responsibility for actions taken while running in Bypass Permissions mode."), 주소 https://code.claude.com/docs/en/security. 코드는 `porchr/crates/porchr-claude/src/lib.rs`
- **설정 파일을 읽지 못하거나 모르는 모드면** claude를 띄우지 않고 알린다 (사용자가 적은 모드를 모른 채 다른 모드로 띄우지 않게)
- "porchr가 더한 것" 기록: `agent_launch`의 `permission_mode` 갈래에 `origin` (`session`·`config`·`setup`). 화면에는 두지 않는다 (ADR-0025)

## 추가 (2026-11-14): 이어가기는 세션 안에서 바꾼 모드로 (로드맵 U-b2)
사용자 결정 "추천대로" (점검 때 묻기, 로드맵 U-b에서 세션 안에서 권한 모드 바꾸기(Shift+Tab)를 넣은 뒤)
- **까닭:** Claude Code `--resume`은 대화 기록의 마지막 권한 모드를 잇는다. porchr는 늘 `--permission-mode`를 넘겨 그 인자가 이기므로, 세션 안에서 바꾼 모드(Shift+Tab, 계획 모드 끝)가 다시 띄우면 사라졌다
- **정한 것:** 코어가 CLI가 마지막으로 알린 모드를 세션에 남긴다 (`session.json` `agentPermissionMode`). 이어가기로 다시 띄울 때 그것이 세션에 정한 모드와 다르면 그 모드를 넘기고, 갈래의 `origin`은 `agent`. 위 "모드를 정하는 때"의 "이어가기는 남긴 모드 그대로"를 이것으로 바꾼다
- 세션에 정한 모드는 그대로다: 질문 없이 끝난 프로세스 뒤(이어갈 대화가 없다), 흐름의 다음 단계, sub는 정한 모드로 뜬다. `/clear`로 갈린 새 세션은 넘어온 프로세스의 지금 모드를 이어받는다
- 세션에 정한 모드가 없으면 (모드를 넘기지 않는 세션) 그대로 넘기지 않는다: Claude Code가 스스로 마지막 모드를 잇는다
- CLI의 `default`는 `--permission-mode manual`로 넘긴다 (`--permission-mode`의 고르기에 `default`가 없다, 2.1.325)
- bypass로 띄운 세션에서 다른 모드로 바꿨으면 다시 띄운 뒤로는 bypass가 Shift+Tab 차례에서 빠진다 (그렇게 띄운 프로세스만 bypass가 된다) → 아래 "추가 (2026-11-15)"로 바뀜

## 추가 (2026-11-15): bypass로 정한 세션은 바꾼 모드로 이어가도 bypass를 다시 고를 수 있게 (로드맵 U-b3)
사용자 결정 "추천대로" (U-b2 합치기 전 검토에서 나온 점검 때 묻기)
- **까닭:** 위 "추가 (2026-11-14)"대로면 bypass로 정한 세션에서 모드를 낮춘 뒤 다시 띄우면 그 세션은 bypass로 돌아갈 길이 없었다 (세션에 정한 모드는 bypass 그대로인데)
- **정한 것:** 세션에 정한 모드가 bypass인 세션을 바꾼 모드로 이어갈 때 `--allow-dangerously-skip-permissions`도 넘긴다. bypass를 켜지 않고 Shift+Tab 차례에만 넣는다 (Claude Code 2.1.325 `claude --help`). `agent_launch`의 갈래 `allow_bypass`, `origin`은 bypass로 정한 곳. README "porchr가 claude에 더하는 것" 표에 한 줄
- 코어는 바꾼 모드로 띄울 때 정한 모드를 어댑터에 같이 주고(`SpawnSpec.chosen_permission_mode`), 그 CLI에서 무엇을 넘길지는 어댑터가 정한다


## 추가 (2026-11-20): 처음 실행 창이 조작 플러그인도 묻는다 (로드맵 UP-7, porchr#22)
- 처음 실행이고(이 창이 저절로 뜨는 때) `--plugin`도 설정 파일 `[ui] plugins`도 없고 깔린 조작 플러그인이 둘 이상이면, 같은 창이 권한 모드 **앞에** 어떤 조작 플러그인(porchr-ui의 키 조작: porchr-nvim, porchr-code의 normal 조작 …)을 쓸지 묻는다. 고르면 porchr-ui가 그 플러그인으로 다시 읽은 뒤 권한 모드를 묻는다: 권한 모드 쪽의 키 안내가 고른 조작의 키로 보인다. 추천 표시 없음(이름 차례)·Esc는 기억하지 않음·다 보인 창에만·치던 글 뒤 첫 답 막기는 권한 모드 쪽과 같다. 조작을 고른 뒤 이어 여는 권한 모드 쪽은 보인 뒤 0.3초 답을 받지 않는다 (다시 읽는 동안 친 키가 보지 못한 쪽을 정하지 않게)
- 답은 같은 답 파일 `<state>/setup.json`에 이름만 (`{"keymap": {"name": "porchr-code.keymap", "ts": …}}`), RPC `setup.keymap.set`·`setup.get`의 `keymap`, `porchr setup --keymap <이름>`. 코어는 어떤 조작 플러그인이 깔렸는지 모른다 (porchr-ui가 안다). 권한 모드 답과 조작 답은 서로 지우지 않는다
- 이미 쓰던 사람(권한 모드 답이나 설정 파일 값이 있다)에게는 묻지 않는다: porchr-nvim 그대로. 바꾸려면 `setup.keymap`(porchr-nvim `<leader>ak`)이나 설정 파일 `[ui] plugins`
