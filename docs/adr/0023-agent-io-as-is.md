# 0023. 에이전트 입출력 그대로: 출력은 빠짐없이 담고, 손대는 예외는 목록으로 닫고, porchr가 더한 입력은 보이게 한다

- 상태: **확정** (2026-11-05 사용자 결정 "추천대로", `philosophy-gaps.md` 3장 G1~G8). **화면 쪽 G3(중단 글)·G5(펴기 키)·G6("porchr가 더한 것" 줄)과 보낸 글 보이기는 ADR-0025로 바뀜 (2026-11-06). 예외 3번에 "검색 결과의 앞뒤 글"을 더함 (ADR-0026, 2026-11-06).** [`PHILOSOPHY.md`](../../PHILOSOPHY.ko.md) 1번을 코드에서 지키는 규칙이다. ADR-0014(공통 이벤트, 원본 같이 저장)에 더한다

## 맥락
- PHILOSOPHY.md 1번 (2026-11-05): agent CLI의 출력 메시지는 편집하지 않고 모두 보여 준다. 바꿀 수 있는 것은 표현(UI)뿐이다
- 조사 (`philosophy-gaps.md` 1장, 사용자 기록 23세션):
  - 코어가 도구 결과를 2000자에서 잘랐다 (343개 중 80개)
  - 도구 결과의 글 아닌 조각, 백그라운드 작업 알림, 훅 출력, 턴 오류 글, Claude Code가 넣은 사용자 쪽 글을 버렸다
  - 펼친 도구 블록은 30줄 뒤를 화면에서 볼 길이 없었다
- porchr가 claude에 더하는 것(인자, MCP 안내 글, 환경 변수 빼기)이 화면에 보이지 않았다. 환경 변수 빼기는 사용자가 셸에 일부러 둔 설정도 막았다

## 결정

### 출력
- **자르지 않는다.** 도구 결과는 전체를 이벤트에 담는다. 이미 잘려 저장된 옛 결과는 그대로 둔다. 원문은 `raw.jsonl`에 있다 (G1)
- **버리지 않는다.**
  - 도구 결과의 그림은 ACP `image` 조각으로 담는다. 그 밖의 모르는 조각(`tool_reference` 등)은 원래 JSON 그대로 담는다
  - `result.errors`는 `TurnEnded.errors`(선택 칸)에 담는다
  - 메시지 모양이 아닌 CLI 출력은 porchr 확장 이벤트 **`agent_output`**(`kind`, 글, 원래 JSON)으로 낸다. 백그라운드 작업 알림, 글이 있거나 실패한 훅 출력, Claude Code가 넣은 사용자 쪽 글, **그리고 모르는 종류 전부**가 여기 든다 (G2)
  - **서브에이전트 안쪽 출력도 버리지 않는다 (2026-11-06 사용자 결정, 고치기-1 S1):** 안쪽 도구 호출·결과·글을 보통 이벤트로 내고 `_meta.porchr.parentToolCallId`(부모 도구 호출 id)를 붙인다. 화면에서는 부모 블록 안에 접는다 (고치기-2)
  - **표준 에러와 stdout의 JSON 아닌 줄, porchr가 모르는 제어 요청도 `agent_output`으로 낸다 (2026-11-06, S3·S4).** 모르는 제어 요청에는 porchr가 보낸 오류 답도 같이 남긴다
- **손대는 예외는 이 목록으로 닫는다.** 이 밖은 모두 받은 그대로 보인다
  1. **화면 모양:** Markdown 그리기, 줄 감싸기, 색, 접기·펴기, 앞부분만 보이기. 원문은 펴거나 복사하면 다 나온다
  2. **조각 잇기:** 흘려 받은 글·생각 조각을 메시지마다 잇는다
  3. **porchr가 만든 요약:** 도구 제목(입력 첫 줄, 120자), 세션 이름(첫 질문 60자), 권한 창 선택지 이름, 검색 결과 줄의 앞뒤 글(처음 찾은 곳 앞 20글자부터 80글자, 줄바꿈은 빈칸, ADR-0026). 원래 입력은 늘 남고 보인다 (검색은 Enter로 그 메시지에 가서 본다)
  4. **상태 신호와 겹치는 줄** (글로 보이지 않고 화면 상태로만 쓰거나, 다른 줄과 내용이 같다) (G4)
     - 상태: `system/status`, `system/init`, `thinking_tokens`, `permission_check_status`, `task_started`, `task_updated`, `task_progress`(2.1.318 서브에이전트 진행, 2026-11-06 더함), `background_tasks_changed`, `commands_changed`, `hook_started`, `vcs_state_changed`(2.1.319 git 상태 바뀜, 2026-11-10 더함, 사용자 결정), 빈 `hook_response`(글이 없거나 `{}`이고 성공), `tool_progress`, `rate_limit_event`, `conversation_reset`, `command_lifecycle`(2.1.322 줄 서 있던 글을 꺼내고 끝냈다, 2026-11-14 더함, 사용자 결정), `session_title_changed`(2.1.323 세션 이름이 바뀌었다, 2026-11-14 더함, 로드맵 U-b: 코어가 그 이름을 받아 가른다)
     - 같은 내용: `stream_event` 중 글·생각 조각이 아닌 것(`message_start`·`message_delta`·`message_stop`, `content_block_start`·`content_block_stop`, `signature_delta`, `input_json_delta`. 도구 입력은 마지막 `tool_use`에 전부 온다), `assistant` 메시지의 `text`·`thinking` 블록(조각을 이은 것과 같다. 흘려 받지 않은 메시지의 블록은 낸다: 로컬 명령 출력, 서브에이전트), 도구 결과 줄의 `tool_use_result`(Claude Code 화면용으로 같은 결과를 다시 담은 것, 2026-11-06 더함)
     - 제어: `control_request`·`control_response`·`control_cancel_request`(권한·질문 창, 명령 목록, MCP 상태로 쓴다), `result`(턴 끝), `prompt_suggestion`(흐린 추천으로 보인다)
  5. ~~**중단 글:** Claude Code의 `[Request interrupted by user]`·`[Request interrupted by user for tool use]`는 porchr 중단 표시로 그린다. 원래 글은 `agent_output`에 남긴다 (G3)~~ → **없어졌다 (ADR-0025, 2026-11-06): 중단 글도 받은 그대로 따로 흐린 한 줄로 보인다**
- **시험:** 녹음해 둔 claude 출력 전부를 돌려, 모든 줄이 이벤트가 되거나 위 목록에 드는지 본다. 글 조각을 이은 것이 최종 메시지와 같은지도 본다

### 원문 보기 (UI)
- 펼친 도구 블록을 한 번 더 펴면 명령·입력 전체·결과 전체가 보인다 (접힘 → 30줄 → 전부, G5). 본문 버퍼 안이라 `/` 찾기와 `y` 복사가 그대로 된다
- 원문 보기는 porchr-ui 동작으로 두고 키는 porchr-nvim이 묶는다. 플러그인 없이(`--no-plugins`)도 쓸 수 있다
- `agent_output`은 흐린 한 줄로 그리고, 펴면 전부 보인다. 그림은 종류·크기 한 줄로 보인다

### 입력
- **claude를 띄울 때마다 porchr가 더한 것을 확장 이벤트 `agent_launch`로 남긴다:** 넘긴 인자 전부(갈래 이름과 같이), 뺀 환경 변수 이름(값은 남기지 않는다), MCP 서버(이름·명령·안내 글 전문·도구 이름과 설명), 새로 띄웠나·이어가기인가 (G2)
- 대화에는 흐린 접힌 줄 하나를 둔다 (`▸ porchr가 claude에 더한 것 · …`). 세션 처음과 지난번과 달라졌을 때만 보인다. 이벤트는 매번 남긴다 (G6)
- **환경 변수는 지금처럼 뺀다** (`CLAUDE*`, `ANTHROPIC*`, `HERDR_*`, `ORCA_*`, `TMUX`, `TMUX_PANE`). 넘길 이름은 사용자가 설정 `[claude] pass_env = [...]`로 고른다. 사용자 설정이 이긴다 (ADR-0022, G7)
- **porchr가 claude에 보낸 글도 남긴다 (2026-11-06, S2):** 사용자가 이유를 쓰지 않고 거절하면 보내는 porchr 기본 글은 `permission_resolved.sentMessage`·`elicitation_resolved.sentMessage`에 남는다. 띄운 뒤 보내는 제어 요청 이름(`initialize`, `mcp_status`)은 `agent_launch.controlRequests`에 (S5)
- 코어 저장소 README에 "porchr가 claude에 더하는 것" 표를 둔다. 바꿀 때 같이 고친다

### 프로토콜
- 새 이벤트 종류 둘(`agent_output`, `agent_launch`)과 선택 칸 하나(`TurnEnded.errors`)를 더하기만 한다. 그래서 프로토콜 1 그대로다 (ADR-0012). 옛 UI는 새 종류를 무시한다
- 고치기-1에서 더 더한 선택 칸 (2026-11-06): `ContentChunk._meta`(ACP에 있다), `permission_resolved.sentMessage`, `elicitation_resolved.sentMessage`. 도구 결과에 모르는 조각이 있으면 원래 내용 전부를 `rawOutput`(ACP 칸)에 둔다

### 순서
- 단계 6 검색 앞에, 새 세션에서 두 묶음으로 한다: 고치기-1 코어 → 고치기-2 화면 (G8)

## 근거
- 1번을 지키려면 "무엇에 손대는가"가 열려 있으면 안 된다. Arch가 upstream 패치 예외를 목록으로 닫은 것과 같다 (`philosophy-research.md` 2-3)
- 모르는 출력을 내보내면 Claude Code가 새 종류를 더해도 조용히 빠지지 않는다
- 도구 결과 전체를 담으면 이 기록에서 이벤트가 12%쯤 는다. Claude Code가 이미 결과 길이를 줄여서 준다 [추정]
- 입력에 더한 것을 이벤트로 남기면, 안내 글이 나중에 바뀌어도 그 세션이 그때 무엇을 받았는지 남는다

## 버린 대안
- **옛 잘린 결과를 펼 때 `raw.jsonl`에서 원문 가져오기 (G1 나):** 옮겨 가는 동안에만 쓰는 코드다
- **확장 이벤트 하나로 합치기 (G2 나):** 에이전트가 낸 것과 porchr가 넣은 것은 갈래가 다르다
- **Claude Code 중단 글을 따로 한 줄 더 보이기 (G3 나):** 같은 뜻이 두 번 보인다
- **원문을 `$PAGER`로 열기 (G5 나):** 화면이 바뀐다. 아주 긴 결과가 불편하면 더한다
- **claude를 띄울 때마다 줄 보이기 (G6 가):** 이어가기마다 같은 줄이 쌓인다
- **빼는 환경 변수를 좁히기 (G7 나):** Claude Code 세션이 물려주는 이름이 버전마다 바뀔 수 있어 계속 따라가야 한다

## 결과
- `events.jsonl`이 커진다 (이 기록으로는 12%쯤)
- normalize의 "모르면 버린다"가 "모르면 보인다"가 된다. 새 상태 신호가 생기면 목록에 올릴 때까지 흐린 줄로 보인다
- porchr-ui의 펴기에 단계가 하나 는다. 그리기·찾기·복사가 새 단계를 따른다
- 설정 파일에 `[claude] pass_env`가 생긴다

## 다시 볼 때
- `events.jsonl`이 너무 커지면 (그때도 자르지 않고, 나눠 담기·압축을 본다)
- 다른 에이전트 CLI 어댑터를 만들 때 (그 CLI의 상태 신호 목록을 따로 둔다)
- 터미널에 그림을 그리게 되면

## 추가 (2026-11-10): 백그라운드 작업 목록·effort (로드맵 8b3, 사용자 결정 "넣는다, 8c 앞")
- 예외 4 "상태"의 `background_tasks_changed`·`task_started`·`task_progress`는 **목록에 그대로 둔다**: 여전히 글로 보이지 않고 화면 상태로만 쓴다(그 뜻 그대로). 다만 이제 버리지 않고 세션 상태 `backgroundTasks`로 낸다: `background_tasks_changed`의 목록 전부(작업 id·종류·설명·서브에이전트 종류·띄운 작업, 받은 값 그대로)에 `task_started`의 띄운 도구 호출과 `task_progress`의 진행(도구 수·토큰·걸린 시간·마지막 도구·지금 하는 일)을 붙인다. 보이는 목록이 바뀔 때만 내고, 프로세스가 끝나면 빈 목록을 낸다. 로드맵 줄의 "상태 신호에서 빼서"는 이 뜻이다 (`system/status`·`init`이 머리줄이 되는 것과 같다)
- **porchr가 claude에 묻는 제어 요청에 `get_settings`를 더한다:** 띄우자마자, `/effort`·`/model` 질문의 턴이 끝난 뒤, `init`의 모델이 바뀐 턴. 답의 `applied.effort`(다음 메시지가 쓸 값, Claude Code가 실행 인자·환경 변수·세션 안 `/effort`·모델 기본값을 다 따진 것)만 세션 상태 `effort`로 옮긴다. `init`에는 effort가 없다 (2.1.319, 실제 claude로 확인). `agent_launch.controlRequests`와 코어 README 표에 있다 (PHILOSOPHY 3번)
- 답에는 Claude Code가 합친 설정 전부(설정 파일의 `env`도)가 온다. 원본(`raw.jsonl`)에는 받은 그대로 남는다 (ADR-0031). 그래서 턴마다 묻지 않는다 (이 Mac에서 한 번에 56KB). 놓치는 것: 도는 동안 밖에서 설정 파일을 고친 effort는 다음에 띄울 때 맞는다
- porchr가 설정 파일을 읽어 effort를 짐작하지 않는다 (실행 인자·환경 변수·`/effort`·모델 기본값을 놓쳐 틀린 값을 보인다)

## 추가 (2026-11-12): 되돌림과 다른 Claude 세션이 보낸 글 (로드맵 P4-4, ADR-0035 결정 10)
- **조사 [Claude Code 2.1.322, 실제 claude]:** 다른 Claude 세션이 `SendMessage`로 보낸 글은 stream-json에 실리지 않고 `command_lifecycle`(started·completed)만 온다. `--replay-user-messages`를 켜면 그 글이 user 줄로 되돌아온다: `isReplay: true`, `isSynthetic: true`, `origin = {kind: "peer", from, name, fromMode, body, msg_id, …}`, `message.content`는 Claude Code가 붙인 틀(`<cross-session-message …>`와 안내 문단)까지 모델이 받은 글 전부. 같은 인자로 porchr가 표준 입력에 보낸 user 메시지도 턴 맨 앞에 되돌아오고(`isReplay: true`, 출처 없음), 권한·질문의 답(`control_response`)도 그대로 되돌아온다. 로컬 명령(`/effort`)과 백그라운드 작업 알림으로 연 턴은 되돌림이 없고, `--resume`으로 띄워도 지난 글을 되풀이하지 않는다
- **porchr는 claude를 늘 `--replay-user-messages`로 띄운다** (`agent_launch` 갈래 `replay_user_messages`, README 표)
- **예외 4 "같은 내용"에 더한다:** porchr가 표준 입력에 보낸 user 메시지의 되돌림. **모양이 아니라 보낸 글과 맞대어 가른다:** 어댑터가 보낸 글을 차례대로 기억하고(64개), 되돌림의 글이 그 가운데 하나와 같을 때만 뺀다 (그 앞의 되돌림이 없는 로컬 명령 글도 같이). 로컬 명령 출력(`<local-command-stdout>…`)은 이 인자와 상관없이 되돌림 표시가 붙어 오기 때문이다 (합치기 전 검토 R1: 모양으로 가르면 `/compact` 결과 줄이 사라졌다). 보낸 글은 porchr가 이미 남겼다 (`user_message_chunk`·`session_message`, 원본 `in` 줄). 권한·질문 답의 되돌림은 이미 "제어"의 `control_response`다. 원본(`raw.jsonl`)에는 둘 다 받은 그대로 남는다
- **다른 Claude 세션이 보낸 글은 `agent_output`의 새 종류 `peer_message`로 낸다:** 글은 보낸 글 그대로(`origin.body`, 없으면 모델이 받은 글 전부), 원래 줄 전부는 `raw`, 보낸 세션은 `_meta.porchr.peer`(`cli`, 보낸 쪽이 댄 `name`·`from`). 같은 세션 안 백그라운드 서브에이전트가 보낸 글·끝 보고도 같은 출처로 온다: 그때는 `task`(`senderTaskId`)와 끝 보고면 `handback` (검토 R5). 코어는 쉬는 세션에 이것이 오면 그 글로 턴을 연다 (그 턴의 맨 앞, 검토 R2). 검색 종류는 `message`(우편함 글과 같이). 화면은 받은 글 줄로 그리고 Claude Code가 붙인 틀은 펴면 보인다 (예외 1 "화면 모양")
- 그 밖의 되돌림(porchr가 보내지 않은 것: 로컬 명령 출력, 예약 작업 등 CLI가 스스로 넣은 글)은 되돌림이 아닌 user 줄과 같이 `agent_output`으로 보인다
- **`command_lifecycle`은 목록에 넣지 않았다:** 받은 글로 연 턴의 앞뒤에 흐린 줄로 보인다. 상태 신호로 올릴지는 사용자에게 묻는다 (닫은 목록을 늘리는 일이라). 그 `started`와 받은 글 사이(실제 녹화로 2.5초쯤)는 코어가 아직 쉬는 상태로 본다: 이 묶음 전부터 있던 틈이다

## 추가 (2026-11-14): `command_lifecycle`은 상태 신호 (로드맵 P4-4b, 사용자 결정 "command_lifecycle 추천대로")
- **예외 4 "상태"에 `command_lifecycle`을 더한다.** Claude Code 2.1.322가 줄 서 있던 글(다른 세션이 보낸 글, uuid를 붙여 보낸 질문)을 꺼낼 때 `started`, 그 턴을 끝낼 때 `completed`를 낸다. 글이 없고 `state`·`command_uuid`뿐이다. 받은 글은 되돌림(`peer_message`)으로 이미 보이므로 이 줄은 화면·이벤트 기록에서 빠지고 원본(`raw.jsonl`)에만 받은 그대로 남는다
- `started`로 코어가 턴을 여는 것은 하지 않는다: 그 `started`와 받은 글 사이(실제 녹화로 2.5초쯤) 코어가 쉬는 상태로 보는 틈은 그대로다
- 시험: 녹음 시험(모든 줄이 이벤트가 되거나 목록에 든다)과 되돌림 녹화 시험, 가짜 claude e2e(받은 글 턴 앞뒤의 두 줄이 출력이 되지 않고 원본에는 남는다)

## 추가 (2026-11-14): 세션 이름은 CLI 제목만 (로드맵 U-b2)
- 위 "결정"의 예외 3 "porchr가 만든 요약"에서 **세션 이름(첫 질문 60자)을 뺀다.** 세션 이름은 에이전트 CLI가 만든 제목(Claude `generate_session_title`, 첫 질문을 보낼 때 묻는다)이나 사용자가 정한 이름뿐이다. 제목이 없으면 이름 없이 세션 id를 보인다 (사용자 결정 2026-11-14: "사용자의 첫input이 세션제목이되는 경우는 없도록")
- 그전에 첫 질문으로 붙은 세션 이름은 그대로 남는다 (출처 `prompt`)

## 추가 (2026-11-18): 도구 입력·서명 조각은 응답 길이로만 센다 (porchr#8)
- 예외 4 "같은 내용"의 `input_json_delta`·`signature_delta`와 메시지 틀(`message_start`·`content_block_start`·`message_delta`)은 **목록에 그대로 둔다**: 여전히 이벤트로 넘기지 않는다 (도구 입력은 마지막 `tool_use`에 전부 온다). 다만 이제 버리지 않고 이번 턴의 응답 길이로 센다. porchr-ui 진행 줄은 Claude Code 터미널처럼 이것을 4로 나눠 `↓ 1.2k tokens`로 보인다 (글·생각 조각만 세면 큰 파일을 쓰는 도구 호출 동안 숫자가 멈춘다)
- **이벤트가 아니라 기록에 남지 않는 알림이다:** `session.turn_progress` (`{sessionId, turnChars}`), 그 세션을 `events.subscribe`한 연결에만. seq가 없고 `events.jsonl`에 남지 않는다. porchr#8 정한 것 4가 열어 둔 두 길(묶어서 보내기, 기록에 남기지 않는 알림) 가운데 구현 때 고른 것이다: 세션 상태로 냈더니 응답을 받는 동안 0.5초마다 이벤트가 쌓여 기록이 크게 부풀었다. 흘려 받은 줄은 원본(`raw.jsonl`)에 다 남으니 기록에 둘 까닭이 없다
  - 코어는 세션마다 도는 턴의 마지막 값 하나만 메모리에 쥔다. 새로 구독하면 지난 이벤트를 다 보낸 뒤, 턴이 돌고 값이 있으면 그 값을 한 번 보낸다 (긴 도구 실행 중에 붙어도 숫자가 보이게). 이벤트와 값이 같이 와 있으면 이벤트가 먼저다: 그 턴을 연 `running`보다 값이 먼저 가면 받는 쪽이 턴 밖의 값으로 버린다. 턴이 시작하거나 쉼·끝남이 되면 지운다: `/clear`로 가른 새 세션이나 턴 뒤에 붙는 연결에 낡은 값이 가지 않는다. 턴 밖에서 온 값(에이전트가 스스로 연 턴의 첫 이벤트 앞)은 버린다
  - 턴 끝에 0을 따로 보내지 않는다. 받는 쪽은 턴 동안 온 값만 쓴다 (이벤트와 차례가 섞일 수 있어 턴이 끝난 뒤에 온 값은 버린다)
- **셈은 Claude Code 터미널 진행 줄과 같다** (Claude Code 2.1.327의 셈을 옮겼다, 사용자 결정 2026-11-18 "Claude Code 셈법"). 글자 단위이고 줄어들지 않는다:
  - 글·도구 입력 조각(`text_delta`·`input_json_delta`): 글자 수를 더한다. UTF-16 단위다 (Claude Code가 JS 글의 `length`로 센다)
  - 생각 조각(`thinking_delta`): 짐작 토큰 `estimated_tokens`, 없으면 생각 글의 `ceil(글자 수 / 4)`를 블록마다 모아 "블록이 시작할 때 값 + 짐작 × 4"까지 올린다. 가려진 생각(Opus 5.5)은 글이 빈 조각에 짐작만 실려 온다: 이것을 세지 않으면 생각하는 동안 숫자가 멈춘다
  - 서명 조각(`signature_delta`): 짐작이 없던 생각 블록이면 `round(서명 길이 × 0.75)`를 더하고, 짐작이 있던 블록이면 짐작을 그 ÷ 4까지 올린다
  - 메시지 끝의 출력 토큰(`message_delta.usage.output_tokens`): "그 메시지(API 호출)가 시작할 때 값 + 출력 토큰 × 4"까지 올린다. 그 뒤 그 메시지의 생각·서명으로는 올리지 않는다
  - 서브에이전트 안쪽 줄(`parent_tool_use_id`가 있는 줄, 메시지 틀도)은 세지 않는다. 메시지가 시작하기 전의 생각·서명·출력 토큰도 세지 않는다 (Claude Code도 같다). `system/thinking_tokens`는 같은 짐작을 다시 알린 줄이라 지금처럼 상태 신호로 둔다
  - **알려진 차이:** 턴 안에서 대화를 압축하면 Claude Code 터미널은 셈을 0으로 되돌리고 압축 요약 글자도 센다. porchr는 압축의 흘림 줄을 받지 못해 따르지 않는다
- 조각마다 보내지 않는다 (알림이 잦지 않게). 보내는 때: 이번 턴에 처음 센 때, 그 뒤로는 앞으로 낸 때에서 0.5초가 지난 조각·출력 토큰, 그리고 블록·메시지가 끝날 때(`content_block_stop`·`message_stop`, 앞으로 낸 값과 다르면: 긴 도구 실행 동안 숫자가 덜 센 채로 멈추지 않게). 0은 보내지 않는다. 턴이 끝나면(`result`) 다음 턴은 0부터 센다
- 시험: 셈 갈래마다의 단위 시험(서브에이전트의 메시지 틀이 본 메시지의 셈을 바꾸지 않는 것까지). 녹음 전부를 받은 시각대로 돌려, 턴마다 값이 늘어나기만 하고 턴의 마지막 값이 Claude Code 셈을 따로 옮긴 셈으로 뽑은 표와 같은지 본다. 코어: 알림이 seq를 쓰지 않고 이번 턴의 글을 끊지 않는다, 구독하면 지난 이벤트 뒤에 지금 값을 한 번 보낸다, 턴 끝·`/clear` 가르기 뒤에는 남지 않는다. 가짜 claude e2e (구독한 연결에 늘어나며 오고, 기록에 없고, 턴 뒤에 붙으면 오지 않는다)

## 추가 (2026-11-19): 문맥 창 크기·구독 사용률을 CLI에 묻는다 (로드맵 U-g, porchr#13·porchr#14)
- **porchr가 claude에 묻는 제어 요청에 둘을 더한다** (PHILOSOPHY 3번: `agent_launch.controlRequests`와 코어 README 표에 있다. 모델이 읽는 글은 아니다):
  - `get_context_usage {detail: "summary"}`: `get_settings`와 같은 때(띄우자마자, `/effort`·`/model` 뒤 턴 끝 둘, `init`의 모델이 바뀐 턴). 답의 `model`(끝의 `[…]`를 뗀 이름으로도 맞댄다)과 창 크기(`rawMaxTokens`, 없으면 `maxTokens`)만 쓴다: 머리줄 `ctx`의 창을 첫 턴이 끝나기 전에 알아 첫 답부터 보인다. 쓴 토큰은 지금처럼 답의 usage (상태줄 셈법, 위 U-c), 턴 끝 `modelUsage[].contextWindow`가 오면 그것이 이긴다. `summary`는 로컬 짐작으로 답하고 토큰 세기 API를 부르지 않는다 (`full`은 부른다, Claude Code 2.1.327 설명). 오류 답(모르는 CLI)은 조용히 넘긴다
  - `get_usage {skip_behaviors: true}`: UI가 세션을 구독할 때(`events.subscribe`, porchr CLI 자신의 구독은 빼고)·`usage.get` 때(`wait`면 답을 기다린다: `porchr usage`), 이미 떠 있는 claude에(구독한 세션의 것이 먼저, 답하지 못하면 떠 있는 다른 것), 에이전트마다 30초에 한 번까지. 받는 창은 `five_hour`·`seven_day`와 에이전트가 이벤트로 알린 창뿐이고, 물은 뒤에 이벤트 값이 이미 왔으면 답은 버린다 (이벤트가 더 새롭다). 사용률만 위해 claude를 띄우지 않는다 (띄우면 사용자 훅이 돈다). claude.ai 사용량 엔드포인트는 Claude Code가 부른다: porchr가 회사 API를 직접 부르지 않는다 (PHILOSOPHY 7번). 답은 코어의 사용률 값(`usage.get`, `source: get_usage`)으로만 옮기고 **세션 이벤트로는 남기지 않는다** (그 대화의 일이 아니다). CLI가 "Experimental — the response shape may change"로 적은 요청이라 읽지 못하는 답·실패는 버리고 에이전트가 알린 값(`rate_limit_event`) 그대로 둔다
- 두 답은 원본(`raw.jsonl`)에만 받은 그대로 남는다 (ADR-0031): `get_context_usage` 답은 31KB쯤(칸마다 쓴 토큰·메모리 파일 경로·MCP 도구), `get_usage` 답은 3KB쯤. 그래서 `get_context_usage`는 턴마다 묻지 않고 `get_usage`는 30초로 묶는다
- **알려진 차이:** 같은 때의 두 값이 1%p 다를 수 있다 (2.1.327 실제로 7일 창이 `get_usage`는 정수 %, `rate_limit_event`는 그보다 0.01 작은 소수로 왔다: 반올림 차이로 본다 [추정]). 새로 고친 값과 다음 이벤트 값이 엇갈리면 머리줄 숫자가 그만큼 오간다
- 시험: 녹화 `fixtures/claude/control_usage.jsonl`(2.1.327, 값은 바꿨다)로 답 바꾸기 단위 시험, 코어의 합치기·간격·고를 프로세스 단위 시험, 가짜 claude e2e (새·다시 띄운 프로세스 모두 첫 답부터 ctx, 모르는 CLI, 구독·`usage.get` 때 다른 세션의 claude에 묻기, 간격, 떠 있는 claude가 없으면 묻지도 띄우지도 않는다)
