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
8. **porchr는 CLI 파일을 읽기만 한다:** 기록(`projects/`)과 도는 프로세스 목록(`sessions/`). 자리는 그 CLI가 보는 곳 (Claude: `CLAUDE_CONFIG_DIR`, 없으면 `~/.claude`). 형식이 바뀌어 못 읽으면 목록은 비고 id·이름 입력만 된다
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
