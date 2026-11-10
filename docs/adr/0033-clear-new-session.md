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

## 추가 (2026-11-10): 구현 (로드맵 9b)
결정 9가 9b에 미룬 이름·모양과 작은 결정. 모두 더하기만이다 (`SESSION_FORMAT` 1·프로토콜 1·원본 형식 2 그대로, 스키마 스냅샷 `schema/`)
- **어댑터 경계:** 어댑터는 턴 끝마다 그 턴의 대화 id(Claude `result.session_id`)와 그 턴의 `conversation_reset.trigger`를 `AgentSink::conversation`으로 알린다 (그 턴의 `turn_ended` 바로 앞). 어댑터의 sink는 세션이 아니라 그 프로세스의 중계(`porchr-core/src/route.rs`)다: 턴 끝을 앞 세션에 남기고 가른 뒤 새 세션을 가리킨다. 그 뒤의 원본 줄·이벤트는 새 세션 폴더에 간다. 가르는 동안 앞 세션의 질문 잠금을 쥔다: 그사이 앞 세션에 온 질문은 가른 뒤에 받는다 (프로세스가 없으니 앞 대화로 새로 띄운다)
- **`session.json`:** `agentSessionId`(이 세션의 대화 id. 처음 띄울 때 세션 id로 적는다), `clearedFrom`(앞 세션 id), `clearedTo`(이 세션에서 연 세션 id 목록: 앞 세션으로 돌아가 또 `/clear`하면 늘어난다). 세션 목록(`SessionInfo`)에도 `clearedFrom`·`clearedTo`
- **이벤트 `session_cleared`:** `{clearedTo, trigger}`는 앞 세션 끝(그 턴의 `turn_ended`·idle 뒤, exited 앞), `{clearedFrom, trigger}`는 새 세션 맨 앞. 새 세션은 그 뒤에 넘어온 프로세스의 `agent_launch`(앞 세션의 것에 `clearedFrom`을 더한 것), 이 코어에서 낸 에이전트 상태를 합친 `session_state`(모델·권한 모드·effort·백그라운드 작업 …), 마지막 사용률, 기억한 명령 목록으로 시작한다. 문맥 사용량은 옮기지 않는다 (새 대화다)
- **실행 id:** 띄울 때마다 `launchId`(uuid)를 만든다. 원본 실행 머리줄과 `agent_launch`에 싣는다. 새 세션의 원본은 같은 `launchId`에 `clearedFrom`이 든 실행 머리줄부터다 (새로 띄운 것이 아니라는 표시)
- **MCP 보드 요청 (결정 5):** `porchr mcp … --launch <실행 id>`. 서버는 코어에 묻는 요청마다 `launchId`를 싣고(`board.get`·`add`·`update`·`remove`의 새 칸), 코어는 그 실행의 중계가 지금 가리키는 세션으로 보낸다. 실행 id가 없거나 그 프로세스가 끝났으면 받은 `sessionId` 그대로. UI 요청은 늘 받은 id
- **보드 (결정 7):** `BoardItem.seqSession`(원래 메시지가 있는 다른 세션), board.md 줄 끝 `<!-- b3 seq:120 session:<세션 id> -->`. RPC `board.copy {sessionId, fromSessionId, ids}`: 칸·글·자세히·끝 표시·원래 메시지 그대로, 이 세션에 없는 칸(앞 세션의 세션 칸)은 같은 이름·설명으로 만든다(사용자가 고른 것이라 칸을 만든다. Claude는 여전히 만들지 않는다), 같은 글·같은 원래 메시지의 항목은 건너뛴다(`skipped`). 이 세션에서 정한 자리로 옮기면(update의 seq) `seqSession`은 빠진다. 다른 세션을 가리키는 보드 항목은 검색 색인에 seq 없이 넣는다 (보드 항목으로만 찾힌다)
- **화면 (결정 6):** porchr-ui는 보던 세션의 실시간 `session_cleared`(`clearedTo`)를 보면 그 세션으로 옮겨 가고(지난 이벤트를 다시 받는 동안은 옮기지 않는다), 입력창의 쓰던 글도 같이 가져간다. 옮겨 갔다는 정보 알림 하나 (바로 전 세션 키 안내). 이어짐 줄 `── /clear: 새 대화는 세션 xxxxxxxx에서 이어진다 (Enter) ──`·`── /clear: 앞 대화는 세션 xxxxxxxx에 있다 (Enter) ──`, Enter(`block.toggle`)로 그 세션, 그 줄을 복사하면 세션 id. 보드 가져오기는 동작 `board.copy_prev`(앞 세션 = `clearedFrom` 하나): 앞 세션 보드의 항목 목록 창, Tab으로 여럿 고르고 Enter로 복사(고른 것이 없으면 커서 줄). 가져온 항목의 Enter는 앞 세션의 그 메시지로(세션 찾기의 Enter와 같은 길), `p`는 알리기만. porchr-nvim은 보드 창 `P`, 내장 키맵은 키 없음 (보드 고치기 키는 플러그인 몫, ADR-0016)
- **가를 수 없을 때:** 새 대화 id가 이미 있는 세션의 id거나, 세션 id로 쓸 수 없는 글(영문·숫자·`-` 밖, 64자 넘음)이거나, 새 세션 폴더를 만들지 못하면 가르지 않는다. 앞 세션에 그 대화 id만 적어(`agentSessionId`) 다음에 띄울 때 그것으로 이어간다 (코어 기록에 까닭)
- **빈 세션에서 `/clear`:** 같은 규칙이다 (가른다). 앞 세션에는 `/clear` 턴 하나만 남는다. 지우기는 사용자가 한다 (porchr는 세션을 저절로 지우지 않는다). 첫 글이 `/clear`면 Claude Code는 그 대화를 남기지 않는다 (2.1.322로 확인: 그 id로 `--resume`하면 "No conversation found". `/clear`로 생긴 새 대화는 그때 파일이 생겨 이어갈 수 있고, `/effort` 같은 로컬 명령만 보낸 대화도 남는다). 그래서 그런 앞 세션은 가를 때 띄운 적 없는 세션(`started: false`)으로 되돌려 다음에는 그 id로 새로 연다
- **가르는 사이 앞 세션을 지웠으면** 가르지 않는다 (앞 세션 확인·프로세스 꺼내기·새 세션 넣기를 목록 잠금 하나 안에서). 프로세스는 앞 세션에 남아 지우기가 끝낸다. 만들다 만 새 세션 폴더는 지운다
- **MCP 보드 요청의 실행이 붙은 세션이 지워졌으면** 없는 세션이다 (띄울 때의 세션으로 보내지 않는다). porchr MCP 서버는 답의 세션이 바뀌면(새 대화) 사용자 칸 알리기를 처음부터 한다
- **`seq`의 뜻:** `seqSession`이 있는 보드 항목의 `seq`는 그 세션의 이벤트다. 이 칸을 모르는 받는 쪽은 이 세션의 seq로 읽어 엉뚱한 메시지로 간다 (ADR-0012로는 뜻이 바뀐 것에 가깝다). 그대로 둔다: 0.1.0 전이라 바깥 받는 쪽이 없고, 코어·porchr-ui·porchr-nvim은 같이 깔리고(ADR-0029), 플러그인 API(`porchr.board()`의 `seq_session`)는 P3까지 안정 약속이 아니다. 옛 porchr가 새 board.md를 읽으면 `session:`이 든 줄 끝 표시를 글로 본다 (내린 판으로 돌아갈 때만)
- **옛 세션 (결정 8):** 마지막 대화 id는 원본의 표준 출력 줄에서 마지막 `result`의 `session_id`, 없으면 마지막 `init`의 것 (`porchr-core/src/raw.rs` `last_agent_session_id`). 이 칸이 없는 세션을 처음 다시 띄울 때 한 번 찾아 적는다
