# 0038. 에이전트 세션 이어받기와 fork: 한 에이전트 세션은 porchr 세션 하나에만

- 상태: **확정** (2026-11-14 사용자 결정). 구현은 로드맵 U-d1(코어, 2026-11-15)·U-d2(화면). [0033](0033-clear-new-session.md)의 `agentSessionId`에 더하기만 한다. 이 기능은 "이어받기"라고 부른다 ("attach"는 다른 기능, P2의 `porchr attach`에 쓴다)

## 맥락
- porchr 세션 하나는 한 때에 에이전트 세션 하나를 가리킨다 (`session.json` `agentSessionId`, 0033). Claude Code는 대화를 `~/.claude/projects/<폴더>/<id>.jsonl`에 두고 `claude --resume <id>`로 다시 연다. porchr가 처음 띄운 세션만 porchr에 있다: 터미널에서 만든 Claude Code 세션을 porchr에서 잇는 길이 없고, porchr 세션을 지우면(휴지통) 그 Claude 대화는 남지만 다시 붙일 길이 없다
- **Claude Code가 하는 것 [조사, 2.1.323·2.1.325]:**
  - `--resume`은 다른 프로세스·다른 폴더에서도 된다 (다른 폴더면 `projects/*`를 훑어 찾는다). **같은 세션을 두 프로세스가 같이 열어도 막지도 알리지도 않고 둘 다 같은 파일에 덧붙인다** (막는 것은 다른 곳의 백그라운드 세션뿐)
  - 도는 프로세스마다 `~/.claude/sessions/<pid>.json`에 `sessionId`·`cwd`·`kind`·`entrypoint`·`procStart`(`ps -o lstart=`, UTC) 등을 적는다 (`-p`도 적는다: `entrypoint: "sdk-cli"`, 터미널은 `"cli"`). 정상으로 끝나면 지우고 `kill -9`면 남는다. Claude Code 자신은 pid가 살아 있고 `procStart`가 지금 값과 같을 때만 살아 있다고 본다. 문서에 없는 형식이다
  - `--resume A --fork-session --session-id B`는 A의 지난 대화를 이어받은 새 세션 B를 연다 (A에는 아무것도 쓰지 않는다). B 파일은 첫 글을 보낼 때 생긴다: 첫 턴 없이 프로세스가 끝나면 `--resume B`는 `No conversation found`로 끝나고 다시 fork해야 한다. B 파일은 A의 제목(`custom-title`)도 베낀다
  - 제어 요청 `export_conversation`은 `-p`에서도 첫 글 전에 앞 대화를 `{text, default_filename}`으로 준다 (터미널 `/export`와 같은 글, 모델 호출 없음). 다만 **마지막 압축 뒤의 대화만** 주고, 도구 호출은 접힌 한 줄, 생각은 빠지고, 80칸에서 줄을 바꾼다
  - 로컬 세션 목록을 주는 제어 요청은 없다 (클라우드 것만). Claude Code의 목록·Agent SDK `listSessions`는 기록 파일의 앞·뒤 64KB를 읽는다 (제목 = 마지막 `custom-title`, 없으면 `ai-title`). **터미널의 `/resume` 고르는 창과 `--resume <제목>`은 `entrypoint`가 `sdk-cli`인 세션(porchr가 만든 세션)을 보이지 않는다**: 터미널에서는 id로 열어야 한다
  - 없는 id로 `--resume`하면 0.2초쯤에 `result`(`error_during_execution`, `errors: ["No conversation found with session ID: <id>"]`)와 같은 stderr를 내고 종료 코드 1로 끝난다. Claude Code는 `cleanupPeriodDays`(기본 30일)보다 오래된 기록을 지운다: 30일 넘게 쓰지 않은 porchr 세션은 이어 갈 대화가 없다

## 결정
1. **이어받기 (`session.adopt`):** porchr 밖의 에이전트 세션을 새 porchr 세션(main)으로 잇는다. 폴더는 그 세션을 시작한 폴더, `agentSessionId`는 그 id, 이름은 그 CLI가 보이는 이름. 이어받으면 코어가 바로 그 세션으로 띄워(`--resume`) 앞 대화를 받아 새 세션 맨 위에 블록 하나로 남긴다 (`prior_conversation`, CLI가 준 글 그대로). porchr의 블록(도구·생각)으로 다시 짓지 않는다: 문서에 없는 기록 형식을 porchr가 풀게 된다. sub·흐름 단계로는 이어받지 않는다
2. **고르는 곳은 목록 + id·이름 입력:** 목록(`agent_session.list`)은 CLI 기록을 읽기만 하고 빠질 수 있다. 늘 되는 길은 id·이름 (Claude Code `/status`의 세션 id·이름). 이름은 그 CLI와 같은 규칙으로 맞대고(Claude: `custom-title`, 없으면 `ai-title`, 대소문자·앞뒤 공백을 보지 않는다), 여럿이면 고르게 한다. 목록에는 porchr가 만든 세션도 넣는다 (지운 porchr 세션의 대화를 다시 붙이는 길이고, 터미널의 고르는 창에는 보이지 않는다)
3. **한 에이전트 세션은 porchr 세션 하나에만:** 이미 다른 porchr 세션(목록의 것, 휴지통의 것은 세지 않는다)이 가진 에이전트 세션은 이어받지 않고 그 세션을 알린다 (지우면 떼어진다). 손으로 되살린 세션처럼 둘이 같은 에이전트 세션을 가리키면 나중에 만든 porchr 세션이 가지고, 다른 쪽은 띄우지 않고 까닭을 알린다 (코어가 뜰 때 기록에도)
4. **다른 곳에서 열려 있으면 잇지 않는다:** 그 CLI의 도는 프로세스(porchr가 띄운 것은 빼고)가 그 세션을 열고 있으면 이어받지 않고 알린다. 고르는 것은 **닫고 다시**(사용자가 그 프로세스를 닫은 뒤 porchr가 다시 본다: porchr는 남의 프로세스를 끄지 않는다)·**fork**·**그만**. 이어받은 뒤에도, porchr 세션을 다시 띄울 때마다 같다 (같이 이으면 대화가 섞인다). 열려 있는지 알 수 없으면(파일을 못 읽는다) 지금처럼 띄운다
5. **fork:** 짝 하나를 그대로 두고 새 짝 하나를 만든다. 둘 길이 있다: ⓐ porchr 세션 A를 fork (`session.fork`) ⓑ 이어받을 에이전트 세션을 fork (`session.adopt`의 `fork`, 다른 곳에서 열려 있을 때). 새 porchr 세션 B는 같은 폴더의 main, 그 에이전트 대화는 A의 대화를 이어받은 새 대화이고 그 id는 B의 porchr 세션 id다 (Claude: `--resume A --fork-session --session-id B`). B가 첫 턴을 마치기 전까지는 띄울 때마다 다시 fork한다. A가 턴 도중이면 fork하지 않는다. B의 보드는 비어서 시작하고 A의 보드에서 가져온다 (`board.copy`). ⓐ는 서로를 가리키는 줄(`session_forked`), ⓑ는 앞 대화 블록
6. **지워진 기록을 띄우기 전에 알린다:** 이어 가거나 fork하기 전에 그 대화의 기록 파일이 있는지 본다. 기록 폴더는 읽히는데 그 id의 파일이 어느 폴더에도 없으면 띄우지 않고 까닭을 알린다 (`AGENT_SESSION_MISSING`: 그 CLI가 오래된 기록을 지운다, porchr 기록은 그대로다). 확실하지 않으면 띄운다 (CLI가 알린다)
7. **기록 ([PHILOSOPHY](../../PHILOSOPHY.ko.md) 3번):** 이어받기는 `agent_session_adopted`, fork는 `session_forked`, 앞 대화는 `prior_conversation` 이벤트. 띄운 인자(`--resume`·`--fork-session`·`--session-id`)는 `agent_launch`에, 보낸 제어 요청 `export_conversation`은 원본에 (0023). README "porchr가 claude에 더하는 것"과 "porchr가 읽는 Claude Code 파일"
8. **porchr는 CLI 파일을 읽기만 한다:** 기록(`projects/`)과 도는 프로세스 목록(`sessions/`). 자리는 그 CLI가 보는 곳 (Claude: porchr가 띄우는 claude가 보는 곳, 아래 "추가"). 형식이 바뀌어 못 읽으면 목록은 비고 id와 그 세션을 시작한 폴더로만 이어받는다 (이름은 기록을 읽어야 맞댄다, 아래 "추가")
9. **떼기만(지우지 않고)은 넣지 않는다:** 떼려면 지운다 (porchr 기록은 휴지통에 남는다)
10. **규칙은 코어 안 domain 모듈에:** 짝 상태 표(띄울 때 새로·이어 가기·fork 가운데 무엇인가, 턴 끝의 대화 id가 무엇을 바꾸나)와 "하나에만" 규칙은 파일·잠금·프로세스를 모르는 함수로 두고, `Hub`가 묻고 결정대로 한다. 지금 있는 다른 규칙을 옮기는 것은 0.1.0 뒤

## 근거
- 사용자 결정 (2026-11-14): 이어받기를 0.1.0 앞에, 고르는 곳·충돌·앞 대화·fork·지워진 기록·domain 층은 모두 제안대로
- 같이 열어도 CLI가 막지 않으니 porchr가 지킨다. 남의 프로세스를 끄면 사용자의 터미널 작업을 porchr가 가로챈다 (PHILOSOPHY 6·7)
- 읽기는 PHILOSOPHY 9번(설정 파일을 고쳐 쓰지 않는다)에 걸리지 않고, 7번의 로그인·과금 파일도 아니다. 다만 porchr가 `~/.claude`를 읽는 것은 처음이라 README에 적고 못 읽으면 물러선다
- fork의 id를 porchr가 정하면 porchr 세션 id와 에이전트 대화 id가 1:1로 맞는다 (0033과 같다): 터미널에서 `claude --resume <porchr 세션 id>`로도 열린다
- 앞 대화는 CLI가 내보낸 글 그대로라 PHILOSOPHY 1번(편집하지 않고 보인다)을 지킨다. 압축 앞 대화가 빠지는 것은 그 CLI의 내보내기가 그렇다

## 버린 대안
- **기록 파일을 porchr 블록으로 다시 짓기:** 문서에 없는 형식이라 바뀌면 깨지고, porchr가 CLI 출력을 고쳐 보이게 된다
- **다른 곳에서 열려 있어도 같이 잇기:** 두 프로세스가 같은 파일에 덧붙여 대화가 섞인다
- **다른 곳의 프로세스를 porchr가 끄기:** 사용자의 터미널 작업을 가로챈다
- **porchr가 만든 세션(`sdk-cli`)을 목록에서 빼기 (Claude Code 고르는 창처럼):** 지운 porchr 세션의 대화를 다시 붙이는 길이 없어진다
- **fork id를 CLI가 정하게 두기:** 첫 턴 끝에 새 id가 와서 `/clear` 가르기(0033)와 섞이고, 첫 턴 전에 끝나면 무엇을 이어 갈지 모른다
- **떼기 명령:** 지우기와 같은 일을 둘로 나눈다

## 결과
- 터미널에서 하던 Claude Code 세션을 porchr로 옮겨 이어 가고, 지운 porchr 세션의 대화를 다시 붙이고, 한 대화에서 가지를 낼 수 있다. 같은 대화를 두 곳에서 같이 이어 쓰는 일은 porchr가 막는다
- 30일 넘게 쓰지 않아 CLI가 기록을 지운 세션은 띄우기 전에 까닭을 안다 (porchr 기록·보드는 남는다)
- 비용: porchr가 문서에 없는 CLI 파일 둘(기록 머리·꼬리, 도는 프로세스 파일)에 기댄다: 형식이 바뀌면 목록·열림 확인이 물러선다 (이어받기는 id로 된다). 목록은 기록 파일마다 앞뒤를 읽는다
- 앞 대화 블록은 마지막 압축 뒤만 담는다 (CLI 내보내기 그대로)

## 다시 볼 때
- 그 CLI가 로컬 세션 목록이나 "다른 곳에서 열림"을 알리는 길을 내놓으면 파일 읽기를 그것으로 바꾼다
- 그 CLI가 같이 열기를 스스로 막게 되면 4번을 그 CLI에 맡긴다
- 압축 앞 대화까지 보이자는 요청이 생기면 (내보내기가 그것을 주게 되거나, 기록 형식이 문서가 되면)
- 떼기만 하자는 요청, 여러 porchr 세션이 한 대화를 나눠 보자는 요청이 생기면

## 추가 (2026-11-15): 구현 (로드맵 U-d1)
이름·자리와 작은 결정 가운데 바깥(화면·CLI를 쓰는 사람)이 기대는 것. 공개 계약은 더하기만이다 (프로토콜 1·`SESSION_FORMAT` 1 그대로, 스키마 스냅샷 `schema/`)
- **규칙의 자리 (결정 10):** `crates/porchr-core/src/domain/` (crate 안 모듈, 바깥에는 `pub(crate)`). 파일·잠금·프로세스·tokio·번역 글을 쓰면 실패하는 시험이 있다 (`domain::isolation`)
  - `pair.rs` 짝 상태 표: session.json 칸 → **Fresh**(아직 대화가 없다: `--session-id`), **Continue**(이 대화를 잇는다: `--resume`), **Fork**(`forkAgentSession` = A: 다음에 띄울 때 `--resume A --fork-session --session-id <이 세션 id>`). 일어난 일은 띄운다·턴 끝 대화 id·"fork한 대화의 기록이 있다"(첫 턴 도중에 끝났다: 다시 fork하지 않고 그 대화를 잇는다, 그 세션을 fork하면 그 대화를 fork한다). 턴 끝 대화 id가 fork한 대화면 `forkAgentSession`을 지우고 가르지 않는다, 다른 대화면 `/clear` 가르기([0033](0033-clear-new-session.md))
  - `claim.rs` 하나에만 (결정 3): 가진 세션은 그 대화를 가리키는 **목록의** 세션 가운데 나중에 만든 것. 그리고 목록에 없지만 porchr가 띄운 프로세스가 아직 붙은 세션(지우는 중: 턴 끝을 기다리는 동안 그 claude가 그 대화에 쓴다)도 센다: 그 프로세스가 끝날 때까지 다른 세션은 그 대화를 띄우지 않고(`AGENT_SESSION_TAKEN`), 이어받기는 오류 `AGENT_SESSION_TAKEN`(갈 세션이 없다: 지우기가 끝난 뒤 다시)이다. `agent_session.list`의 `porchrSessionId`는 그동안 지우는 중인 세션 id일 수 있다 (목록에 없으면 화면은 "지우는 중"으로). 코어가 뜰 때 목록의 겹친 짝은 코어 기록에
  - `gate.rs` 띄우기 문 (결정 4·6): 기록(있음·없음·모름) × porchr 밖에서 열림(열림·아님·모름). 이어 가기는 기록 없음이면 `AGENT_SESSION_MISSING`(닫아도 이어 갈 수 없어 열림보다 먼저), 열림이면 `AGENT_SESSION_OPEN`, 모르면 띄운다. fork는 원래 대화의 기록만 본다 (읽기만 해서 열림은 보지 않는다). 막으면 세션에도 같은 글의 `error` (같은 까닭은 한 번, 띄우면 처음부터). 우편함 글을 뒤에서 전하다 막히면 글은 우편함에 남는다
- **기록 자리 (결정 8):** porchr가 띄우는 claude가 보는 곳. porchr는 `CLAUDE*` 환경 변수를 claude에 넘기지 않으므로(ADR-0023) 기본은 claude 환경의 `HOME` 아래 `.claude`이고, `[claude] pass_env = ["CLAUDE_CONFIG_DIR"]`로 넘기면 그 폴더다. 목록은 Claude Code처럼 기록 파일마다 앞·뒤 64KB만 읽는다. 이어 가기 전 확인과 id로 찾기는 큰 기록의 앞·뒤에 대화 줄이나 시작 폴더가 없으면 대화 줄이 나올 때까지 줄 단위로 읽는다 (대화가 있는 기록을 "지워졌다"고 알리지 않게). 열림은 그 대화의 `sessions/<pid>.json`만 보고, pid가 살아 있고 `procStart`가 지금 `ps -o lstart=` 글과 같을 때만이다 (Claude Code와 같다. `procStart`가 없는 옛 파일은 pid만). porchr가 띄운 claude는 뺀다
- **기록을 읽지 못할 때 (결정 2·8):** `session.adopt`의 `cwd`(더함): 그 세션의 시작 폴더(절대 경로). `agentSession`이 그 CLI의 id(Claude: uuid)이고 기록을 읽지 못했을 때만 쓴다: 그 폴더의 세션으로 `--resume <id>` (Claude Code는 다른 폴더에서 시작한 대화도 기록 폴더를 훑어 찾는다 [조사], 없으면 그 CLI가 `No conversation found`를 알린다). 기록에서 찾으면 쓰지 않는다. 이름은 기록을 읽어야 맞댄다. CLI `porchr new --agent-session <id> --cwd <폴더>`
- **fork한 세션의 모드:** 앞 세션의 지금 모드(세션 안에서 바꾼 모드 포함, 출처 `agent`)로 뜨고, bypass로 정한 세션이면 정한 모드도 같이 넘어간다 (Claude: `--allow-dangerously-skip-permissions`, `allow_bypass` 갈래). 이어 가기와 같다. Claude Code의 fork도 앞 대화의 `mode` 줄을 베낀다 [조사, 2.1.325]
- **session.json의 모양:** fork할 차례인 세션은 `started: true`(이어받을 대화가 있다)에 `agentSessionId`가 없고 `forkAgentSession`이 있다. 이 칸을 모르는 옛 porchr로 내리면 이 모양을 "칸이 생기기 전의 세션"으로 읽어 그 세션 id로 `--resume`하고 `No conversation found`로 끝난다 (그 세션은 fork하지 못한다). 내린 판으로 돌아갈 때만 생기는 일이라 그대로 둔다 (0033의 `seq` 메모와 같은 판단)
- **이어받은 세션:** 폴더 = 시작 폴더, 이름 = 그 CLI가 보이는 이름(출처 `agent`), 권한 모드는 새 세션처럼 만들 때 정한다. CLI 쪽 사용자 이름(Claude `custom-title`)은 `agentTitle`에 적는다: 이어 가면 그 CLI가 그 이름을 알리는데 사용자 이름으로 받지 않게. fork한 세션의 이름은 앞 세션이 보이는 이름이고 첫 질문 때 그 대화의 CLI 제목을 다시 묻는다
- **RPC가 돌아오는 때:** `session.adopt`는 띄운 뒤 앞 대화(`export_conversation`)를 받고 돌아온다 (30초까지. 띄우지 못했거나 받지 못하면 `prior_conversation.error`에 까닭, 세션은 그대로). 이어받기는 한 번에 하나씩. `session.fork`는 띄우지 않고 바로 돌아온다
- **오류 코드:** 아직 대화가 없는 세션의 fork는 `INVALID_PARAMS`, 기록이 지워진 대화는 `AGENT_SESSION_MISSING`(이어 가기·fork의 글이 다르다), 이름이 여럿에 맞으면 `SESSION_AMBIGUOUS`(글에 `id (폴더, 고친 때)` 줄)
- **CLI:** `porchr agent-sessions [--all] [--json]`, `porchr new --agent-session <id|이름> [--fork] [--cwd 폴더]`(이어받았으면 새 세션 id, 이미 가진 porchr 세션이 있으면 그 세션 id와 종료 코드 3, porchr 밖에서 열려 있으면 종료 코드 4), `porchr fork <세션>`
- **시험:** 가짜 claude는 `PORCHR_FAKE_HISTORY`일 때만 기록을 흉내 낸다. 가짜 claude로 코어를 띄우는 시험은 `HOME`(과 `CLAUDE_CONFIG_DIR`)을 빈 임시 폴더로 준다: 코어가 그 자리를 읽으므로, 진짜 `~/.claude`가 읽히면 가짜 세션의 대화가 "없음"이라 이어 가기가 막힌다

## 추가 (2026-11-18): 떠 있는 동안에도, 보낼 때마다
결정 4의 "다시 띄울 때마다"만으로는 모자랐다. Claude Code 2.1.326은 porchr의 claude가 그 대화를 열고 쉬는 동안 터미널에서 같은 대화를 `claude --resume <id>`로 열어도 막지 않는다 (`~/.claude/sessions/`에 같은 `sessionId`의 `sdk-cli`·`cli` 둘). 그 뒤 porchr에서 보낸 질문은 이미 떠 있는 claude로 가서 턴이 돌았다: 한 대화에 두 프로세스가 같이 쓴다. porchr는 다시 띄우지 않았으니 결정 4의 확인을 거치지 않았다.

- **보낼 때마다 본다:** 사용자 질문, 우편함 글, 사용량 한도 뒤 이어 가기([0037](0037-usage-limit-auto-continue.md))를 보내기 전에, 프로세스가 이미 떠 있어도 그 대화를 porchr 밖에서 연 프로세스가 있는지 본다 (결정 8과 같은 `sessions/<pid>.json` 읽기, porchr가 띄운 claude는 뺀다). 프로세스가 없으면 지금처럼 띄우는 문이 본다
- **열려 있으면:** 보내지 않고(턴을 열지 않는다) `AGENT_SESSION_OPEN`, 세션에도 같은 글의 `error` (같은 까닭은 한 번, 보내고 나면 잊는다). 글은 "보내지 않았다"로 시작한다 (띄울 때는 "이어 가지 않았다"). 떠 있는 porchr의 claude는 그대로 둔다 (닫고 다시 띄워도 같은 문에 막힌다). 고르는 것은 결정 4와 같다: 그 프로세스를 닫고 다시 보내기·이 세션 fork·그만. porchr-ui는 질문이 `AGENT_SESSION_OPEN`으로 막히면 이미 그 충돌 창을 연다
- **우편함 글:** 바로 전하지 못한 글은 띄우기가 막혔을 때처럼 넣지 않고 보낸 쪽에 "전하지 못했다". 턴 도중에 와서 쌓인 글은 우편함에 남고 다음에 전할 때(턴 끝, 새 글, 코어 시작) 다시 본다
- **보지 않는 것:** 권한 모드 바꾸기·파일 후보·제목처럼 대화에 턴을 더하지 않는 제어 요청. 열렸는지 모르면(파일을 못 읽는다) 보낸다
- 같이 여는 것을 막는 일 자체는 그 CLI의 몫이다 (PHILOSOPHY 4번). porchr는 제 쪽에서 섞지 않기만 한다
- **바깥에서 더한 턴 (사용자 결정 2026-11-18 "A 추천대로"):** porchr의 claude가 떠 있는 동안 바깥에서 같은 대화에 턴을 더하고 닫으면, 떠 있는 claude(`-p`)는 기록 파일을 다시 읽지 않아 그 턴을 모른다 (Claude Code 2.1.326 [조사]: 바깥에서 "암호는 X" → 닫고 porchr에서 "암호가 뭐였지?"에 "모름"). 그대로 보내면 기록이 porchr의 마지막 턴 뒤에서 두 갈래가 되고, 그 뒤로는 바깥 터미널의 `--resume`도 porchr의 `--resume`도 저마다 제 갈래를 잇는다 [조사]. 막힌 적 없이도 생긴다 (porchr가 쉬는 사이에 열고 닫았다). 그래서:
  - 띄우기 바로 전에 그 대화 기록의 길이를 적는다 (새 대화는 0. fork한 대화는 첫 글 때 앞 대화의 줄을 그 `entrypoint`째 베껴 만들어서 첫 턴 끝의 길이). 보내기 전, 다른 곳에서 열려 있지 않으면 그 길이 뒤로 porchr가 띄운 claude가 아닌 곳의 대화 줄(`user`·`assistant`, Claude 기록 줄의 `entrypoint`가 porchr의 claude 것이 아닌 것: 보통 `sdk-cli`, `[claude] pass_env`로 `CLAUDE_CODE_ENTRYPOINT`를 넘기면 그 값)이 있나 본다. 없으면 다 쓰인 마지막 줄 끝으로 옮긴다. 다른 `claude -p`(같은 `entrypoint`)가 더한 턴은 가르지 못한다
  - 있으면 쉬던 porchr claude를 물리고(표준 입력을 닫는다, 10초 안에 안 끝나면 강제로) 이어 가기로 다시 띄운 뒤 보낸다: 갈라지기 전에 다시 띄우면 `--resume`이 바깥 턴까지 잇는다 [조사]. 물린 프로세스의 원본 줄은 남기고 이벤트·끝남은 세션에 넘기지 않는다. 다시 띄운 까닭은 코어 기록에. 다시 띄우지 못하면 그 세션은 프로세스가 끝난 것으로 둔다. **예외:** 물린 프로세스가 끝나며 낸 원본 줄(쉬던 프로세스라 드물다)은 새 실행의 머리줄 뒤에 붙는다 (끝나기를 기다리지 않고 바로 다시 띄운다: 보내는 길이 잠금을 쥐고 있다)
  - 그 claude가 백그라운드 작업을 돌리고 있으면 다시 띄우지 않는다 (그 작업이 끝난다): 보내지 않고 `AGENT_SESSION_CHANGED`(1031), 세션에도 같은 글. 끝나도 되면 `porchr close` 뒤 보낸다. 작업이 끝나기를 기다리면 그 claude가 작업 끝에 스스로 턴을 열며 바깥 턴 없이 쓸 수 있다 (기록이 갈라진다: 그 CLI의 동작이라 porchr는 막지 않는다)
  - 기록을 못 읽으면 그대로 보낸다. 이미 갈라진 기록은 고치지 않는다

## 추가 (2026-11-18): 코어가 출처를 남긴다 ([porchr#10](https://github.com/cocozzang/porchr/issues/10))
이어받은 세션의 출처는 맨 앞 이벤트에만 있었고, fork로 이어받은 세션은 첫 턴 끝에 `forkAgentSession`이 지워지면 세션 정보에 흔적이 없었다. 앞 세션 쪽의 fork도 대화 끝의 이어짐 줄에만 있었다.

- `session.json`·`SessionInfo`(더하기만): `adoptedFrom { agentSessionId, fork, title }`(이벤트 `agent_session_adopted`의 값에서 폴더를 뺀 것), 앞 세션의 `forkedTo`(fork해 간 세션들, 연 차례, 그 세션을 지워도 빼지 않는다: `clearedTo`와 같다). fork하면 바뀐 앞 세션을 `sessions.changed`로 알린다
- fork한 세션과 `/clear`로 갈린 새 세션은 앞 세션의 `adoptedFrom`을 잇지 않는다 (fork한 세션의 출처는 `forkedFrom`, `/clear`는 새 대화)
- 이 칸이 생기기 전의 세션: `session.json` `originsFilled`가 없으면 코어가 열 때 이벤트(첫 `agent_session_adopted`, `session_forked`의 `forkedTo` 모두)에서 한 번 채우고 `originsFilled`를 쓴다. 이 칸을 모르는 코어가 다시 쓰면 빠지니 그때 다시 채운다. 큰 기록도 그 종류가 든 줄만 풀어 읽는다
