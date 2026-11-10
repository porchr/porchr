# 0033. `/clear`는 같은 폴더의 porchr 새 세션으로 가른다

- 상태: **확정** (2026-11-10 사용자 결정 "추천대로 해줘"). 구현은 로드맵 9b. [0031](0031-store-format.md)의 `session.json`과 [0020](0020-context-board.md)의 board.md 줄 끝 표시에 더하기만 한다

## 맥락
- porchr 세션 id는 Claude Code의 첫 session id와 같다. 처음 띄울 때 `--session-id <id>`, 다시 띄울 때 `--resume <같은 id>`를 넘긴다 (`crates/porchr-core/src/hub.rs`의 `SpawnSpec`, `crates/porchr-claude/src/lib.rs`의 `launch_args`)
- Claude Code는 `/clear`(별칭 `/reset`·`/new`)를 받으면 같은 프로세스 안에서 새 session id로 새 대화를 연다. `{"type":"conversation_reset","trigger":"clear",…}` 한 줄 뒤, `SessionStart:clear` 훅·`system/init`·그 턴의 `result`부터 새 `session_id`가 실린다. `new_conversation_id`는 그 줄의 `uuid`와 같고 새 session id가 아니다. 대화 파일도 새로 만든다 (`~/.claude/projects/<폴더>/<새 id>.jsonl`) [조사, Claude Code 2.1.319·2.1.322, 이 Mac 기록]
- 코어는 Claude가 싣는 `session_id`를 읽지 않는다. 그래서 `/clear` 뒤에도 같은 porchr 세션에 이어 쌓이고, 프로세스를 다시 띄우면 **`/clear` 앞의 대화**로 돌아간다. 이 Mac의 porchr 세션 넷이 Claude 대화를 둘~셋씩 품고 있었고, 그중 하나는 다시 띄운 뒤 `/clear` 앞 대화에서 6턴을 더 했다 [조사, 2026-11-10]. 화면(`events.jsonl`) 맨 아래의 대화와 Claude가 기억하는 대화가 어긋난다. 보드·제목도 `/clear` 앞뒤가 섞인다
- 이 Mac 기록에서 Claude Code가 session id를 바꾼 것은 `/clear` 뒤뿐이었다 (`/compact`·`--resume`은 그대로) [조사]

## 결정
1. **porchr는 `/clear`를 가로채지 않는다.** 사용자가 보낸 글은 그대로 Claude에 가고, Claude가 스스로 새 대화를 연다
2. **가르는 때:** 턴 끝 `result`의 `session_id`가 그 세션의 지금 Claude id와 다르면 그 턴 끝에서 가른다. `/clear` 턴(입력·`conversation_reset`·훅·`init`·`result`)은 통째로 앞 세션에 남고, 다음 입력부터 새 세션이다. `conversation_reset`의 `trigger`가 있으면 이어짐 기록에 남긴다 (없으면 비운다)
3. **새 세션:** id는 Claude의 새 session id다 (porchr id = Claude id가 다시 맞는다). 같은 폴더(cwd)·에이전트·권한 모드(정한 곳 포함)를 이어받는다. `session.json`에 앞 세션은 `clearedTo`, 새 세션은 `clearedFrom`을 적는다. **sub 세션이 아니다** (부모가 없다): 트리에는 같은 폴더에 세션이 하나 더 생긴다. 제목은 새 세션의 첫 글
4. **도는 프로세스는 새 세션으로 넘어간다.** 앞 세션은 프로세스가 없는 세션이 된다. 가른 뒤의 원본·이벤트는 새 세션 폴더에 쓴다 (원본 줄은 바이트 그대로, 한 줄이 두 파일에 나뉘지 않는다). 그 프로세스를 띄운 정보(`agent_launch`, [0023](0023-agent-io-as-is.md))는 새 세션에서도 보이게 둔다 (새로 띄운 것이 아니라는 표시와 같이)
5. **MCP 보드 도구:** porchr MCP 서버는 `--session <앞 id>`로 떠 있다. 코어는 MCP에서 온 보드 요청을 그 프로세스가 지금 붙은 세션으로 보낸다. UI에서 온 보드 요청은 받은 id 그대로다
6. **화면:** 앞 세션을 보던 porchr-ui는 새 세션으로 옮겨 간다. 앞 세션 끝과 새 세션 맨 위에 서로를 가리키는 한 줄을 두고 Enter로 오간다. Claude에게는 아무것도 더하지 않는다 (PHILOSOPHY 3·6)
7. **가져오기:**
   - **보드:** 새 세션 보드 창에서 앞 세션의 보드 항목을 골라 복사한다. 옮기지 않고, 저절로 복사하지도 않는다. 복사한 항목의 원래 메시지는 앞 세션의 그 메시지다: board.md 줄 끝 표시 `<!-- b3 seq:120 -->`가 다른 세션도 가리키게 넓힌다. 키·창 모양·표시 글은 9b에서 정한다
   - **검색:** 더하지 않는다. 기본 범위가 모든 세션이고, 이 폴더 아래로 좁혀도 앞 세션이 들어간다 (ADR-0026)
   - **트리:** 더하지 않는다
8. **이미 섞인 세션은 나누지 않는다** (지난 기록을 다시 쓰지 않는다, [0031](0031-store-format.md) 결정 6). `session.json`에 Claude의 마지막 session id(`agentSessionId`)를 두고 다시 띄울 때 그것으로 `--resume`한다. 이 칸이 없는 옛 세션은 원본에서 마지막 `session_id`를 한 번 찾아 채운다 (없으면 세션 id)
9. 새 칸·이벤트는 모두 더하기만이다 (`SESSION_FORMAT`·프로토콜 버전 그대로, [0012](0012-core-ui-protocol.md)·[0031](0031-store-format.md)). 이름·모양은 9b에서 정한다

## 근거
- 사용자 결정 (2026-11-10): "clear command는 porchr에서 같은 워크트리 내에서 새 세션이 만들어지는 것처럼 동작했으면 좋겠어. 트리, 보드, 검색도 이전 세션에서 들고 있도록 하고, 그것들이 필요하다면 새 세션에서 가져올 수 있도록"
- Claude Code도 `/clear` 때 새 대화 파일을 만든다. porchr는 그 모양을 따른다 (PHILOSOPHY 7: 회사와 사용자 사이에 끼지 않는다)
- 가로채면 porchr가 Claude로 가는 입력을 바꾼다 (PHILOSOPHY 2·3)
- porchr id와 Claude id가 다시 1:1이라 둘을 맞춘 표나 화면이 없어도 된다. 트리 `y`로 복사한 id로 `claude --resume <id>`를 해도 맞다
- 가르는 때를 `/clear` 글이 아니라 바뀐 id로 정해서 별칭과 앞으로 생길 다른 길도 같이 다룬다

## 버린 대안
- **Claude의 마지막 id만 따라가고 한 세션에 계속 쌓기:** 고치는 양은 가장 작지만 보드·제목·기록이 `/clear` 앞뒤로 섞인다 (사용자가 바란 것과 다르다)
- **porchr가 `/clear`를 가로채 새 세션·새 claude를 띄우기:** 입력을 바꾸고, 별칭과 다른 길을 따로 막아야 한다
- **새 세션을 앞 세션의 sub로:** sub는 오케스트레이션의 부모·자식이고, 지우기도 같이 묶인다
- **보드를 저절로 복사:** `/clear`는 깨끗하게 새로 시작하려는 것이다
- **섞인 옛 세션을 한 번에 나누기:** 지난 기록을 다시 쓴다

## 결과
- `/clear` 뒤 Claude가 기억하는 대화와 화면의 세션이 맞는다. 다시 띄워도 `/clear` 앞으로 돌아가지 않는다
- 한 프로세스의 원본이 두 세션 폴더에 나뉜다. 실행 머리줄과 이어짐 기록으로 따라간다
- 앞 세션을 지워도 새 세션은 남는다 (이어짐 줄은 지운 세션을 가리킨다)
- 다른 에이전트 어댑터도 같은 규칙이다: 에이전트가 대화 id를 바꾸면 새 세션 (어댑터가 바뀐 id를 알린다)

## 다시 볼 때
- Claude Code가 `/clear`를 다르게 다루게 되면 (id를 그대로 두거나, 새 프로세스를 띄우거나)
- 앞 세션 하나가 아니라 아무 세션의 보드에서 가져오자는 요청이 생길 때
- `/clear` 말고 id가 바뀌는 길이 생길 때
