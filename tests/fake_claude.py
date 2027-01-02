#!/usr/bin/env -S python3 -I
"""porchr 시험용 가짜 claude (프로토타입에서 옮김). 사용량 없이 코어를 끝까지 돌려 보려고 쓴다.

- 녹화 파일(PORCHR_FAKE_FIXTURE)의 턴을 차례로 다시 낸다. user 메시지 하나 = 녹화의 다음 턴
- 녹화에 control_request가 있으면, 그 뒤는 control_response를 받은 다음에 낸다
- 턴 도중 interrupt를 받으면 진짜 claude처럼 끝낸다: 기다리던 권한 요청은 control_cancel_request로 거두고,
  control_response와 result(error_during_execution, aborted_streaming)를 낸다
- `--prompt-suggestions true`로 띄웠고 PORCHR_FAKE_SUGGESTION이 있으면 턴마다 끝에 그 글로 prompt_suggestion을 낸다
- 제어 요청 initialize에는 같은 폴더의 `control_initialize.jsonl`에 녹화된 답(슬래시 명령 목록, 모델 목록 `models[]`)으로 답한다.
  녹화된 답에 `models[]`가 없으면 진짜(Claude Code 2.1.32x)의 목록 몇 줄을 넣는다 (머리줄의 모델 표시 이름)
- API를 부르는 턴(녹화의 턴, 각본 턴, 다른 세션의 글로 연 턴)마다 result 바로 앞에 `rate_limit_event`를 진짜 모양으로 낸다
  (Claude Code 2.1.32x 기록): 녹화의 `rate_limit_event` 줄은 쓰지 않는다. `rate_limit_info`는 PORCHR_FAKE_USAGE_FILE(JSON 파일, 턴마다
  읽는다: 시험이 코어를 다시 띄우지 않고 값을 바꾼다)이 있으면 그 내용 그대로(키 차례도), 없으면 실제 기록의 값
- 모델: get_settings 답의 `applied.model`, `/clear` 뒤의 init, 각본·MCP 호출·다른 세션의 글로 연 턴의 답은 녹화의 첫 init
  모델(실제 id, 없으면 `claude-opus-5-5`)이다 (진짜처럼: CLI가 정한 모델의 실제 id, `/clear`는 모델을 바꾸지 않는다).
  PORCHR_FAKE_ANSWER_MODEL이 있으면 plan 모드처럼 init은 그대로 두고 그 모델이 답한다: 본 에이전트 답의 `message.model`,
  `message_start`, result `modelUsage`·`model_usage_since_last_result`의 칸 이름이 그 모델 (Claude Code 2.1.325가 plan 모드에서 별칭 규칙으로 답하는 모델을 바꾼 모양)
- 녹화의 result에 있는 그 턴의 몫 `model_usage_since_last_result`(Claude Code 2.1.327~, 모델마다 토큰·비용)는 그대로 낸다. PORCHR_FAKE_NO_TURN_USAGE면
  그 칸을 빼고 낸다 (그 칸이 없던 옛 판: 턴의 몫은 본 고리의 `usage`뿐)
- `--mcp-config`의 stdio 서버(porchr MCP)를 진짜 claude처럼 띄워 initialize·tools/list를 한다. 제어 요청 mcp_status에는
  그 서버를 connected로 답한다. PORCHR_FAKE_MCP_CALLS(JSON 목록 `[{"name": "session_list", "arguments": {...}}]`)가 있으면
  첫 턴 앞에 차례로 부른다: assistant tool_use를 내고, 곧바로 tools/call(`_meta."claudecode/toolUseId"`)을 하고, tool_result를 낸다.
  목록에 `{"tool": "Write", "input": {"file_path", "content"}}`·`{"tool": "Edit", "input": {"file_path", "old_string", "new_string"}}`
  줄이 있으면 그 자리에서 claude 자기 도구처럼 파일을 쓰거나 고친다 (tool_use → 파일 → tool_result)
- 줄 사이 간격: PORCHR_FAKE_DELAY (초, 기본 0.002)
- PORCHR_FAKE_STDERR가 있으면 띄우자마자 그 글을 표준 에러에 한 줄 쓴다 (코어가 agent_output으로 보이는지)
- 받은 argv를 PORCHR_FAKE_ARGV_LOG에, 막혀야 할 환경 변수가 새어 들어왔으면 PORCHR_FAKE_ENV_LOG에 남긴다
- 표준 출력에 쓴 줄을 PORCHR_FAKE_OUT_LOG에 그대로 남긴다 (원본이 바이트까지 같은지)
- PORCHR_FAKE_ACCOUNT_EMAIL이 있으면 initialize 답의 계정 이메일을 그것으로 (라벨·색인에 베끼지 않는지)
- 제어 요청 get_settings에는 진짜처럼 `applied.model`·`applied.effort`가 든 답을 한다 (effort는 `--effort`, 없으면 PORCHR_FAKE_EFFORT,
  기본 high). user 메시지가 `/effort 값`이면 녹화의 턴을 쓰지 않고 진짜처럼 effort를 바꾸고 로컬 명령 답·result를 낸다
- 모델·effort는 진짜(Claude Code 2.1.33x)처럼: `--model`은 initialize 답 `models[]`의 `value`를 `resolvedModel`로 풀고,
  `--model`·제어 요청 `set_model`·`/model 값`으로 정한 모델은 get_settings `applied.model`과 그 뒤 init의 `model`이 된다 (정하지 않으면
  녹화의 첫 init). `set_model {model}`은 푼 모델로 `{"model"}` 답, 목록에 없으면 `Model '…' not found`(`not_found`) 오류,
  model이 없으면 기본(`default`)으로. 이 프로세스가 턴을 끝낸 뒤의 `set_model`은 답보다 먼저 `/model` 로컬 명령 기록 줄을 낸다
  (`isReplay`, `local_command_run {"command":"model","args":<보낸 이름>}`, 글 ``<local-command-stdout>Set model to `<이름> (<푼 id>)`</local-command-stdout>``).
  `apply_flag_settings {settings}`는 늘 success(답 본문 없음)이고 `effortLevel`이 아는 단계면
  고른 effort를, null이면 고른 것을 지우고(기본), 모르는 단계는 무시한다. settings가 객체가 아니면 오류.
  알리는 effort(`applied.effort`)는 고른 effort를 지금 모델에 맞춘 것: 모델이 effort를 지원하지 않으면 null,
  그 모델의 `supportedEffortLevels`에 없는 단계는 그 아래 단계로 (진짜 sonnet-4-6의 xhigh → high)
- PORCHR_FAKE_ODD_LINES가 있으면 띄우자마자 표준 출력에 UTF-8이 아닌 줄·빈 줄·CRLF 줄, 표준 에러에 UTF-8이 아닌 줄을 쓴다
- 진짜처럼 내는 줄의 `session_id`는 argv의 대화 id(`--session-id`·`--resume`)다 (녹화의 id가 아니라)
- user 메시지가 `/clear`(`/reset`·`/new`)이면 녹화의 턴을 쓰지 않고 진짜처럼 새 대화를 연다 (Claude Code 2.1.319 녹화 모양):
  `conversation_reset`(앞 id) → `background_tasks_changed`(앞 id) → `SessionStart:clear` 훅·`init`·`result`(새 id). 그 뒤 줄은 새 id.
  그 뒤 첫 턴 앞에 PORCHR_FAKE_MCP_CALLS_AFTER_CLEAR(모양은 PORCHR_FAKE_MCP_CALLS와 같다)를 부른다
- 세션마다 다른 턴 (세션 우편함): PORCHR_FAKE_SCRIPT_DIR가 있으면 user 메시지마다 `<폴더 이름>.<n>.json`
  (n = 이 프로세스가 받은 user 메시지 차례, 0부터)을 찾는다. 있으면 녹화의 턴 대신 그 각본으로 한 턴:
  `{"calls": [MCP 호출 …], "sleep": 초, "lines": [그대로 낼 줄 …], "reply": "마지막 글"}`. 호출 인자의 "$spawned"는 앞 session_spawn이 띄운 세션 id.
  "lines"는 도구 호출·기다림 뒤 마지막 글 앞에 그대로 내는 출력 줄 (`session_id`가 없으면 넣는다: 압축 줄 등).
  "tasks": [설명 …]이면 그 턴에 백그라운드 작업 목록을 그것으로 바꾼다 (`background_tasks_changed`, 턴이 끝나도 남는다).
  "later": `{"delay": 초, "gap": 초, "reply": "글"}`이면 그 턴이 끝나고 delay 뒤 작업이 모두 끝나고(빈 목록), 진짜처럼 gap 뒤 에이전트가 스스로
  한 턴을 연다 (그동안 온 user 메시지는 그 뒤에 읽는다).
  같은 폴더에 프로세스가 여럿 뜨면(흐름의 단계마다 새 main) `<폴더 이름>.g<k>.<n>.json`을 먼저 찾는다
  (k = 그 폴더에서 이 프로세스가 몇째로 떴나, 0부터. 각본 폴더의 `<폴더 이름>.proc.<k>` 파일로 센다)
- PORCHR_FAKE_PROMPT_LOG: 받은 user 메시지를 `{"cwd": 폴더 이름, "text": 글}`로 남긴다 (porchr가 전한 글 그대로인지). 그림이 든 질문
  (`content`가 [글 블록, base64 `image` 블록 …] 배열)은 글 블록을 이은 것이 `text`, 그림 블록마다 `{"mediaType", "sha256": 푼 바이트의 sha256}`이 `images`
- PORCHR_FAKE_MCP_LOG: MCP 서버의 도구 목록(`{"cwd", "tools"}`)과 도구 결과(`{"cwd", "name", "text", "isError"}`)를 남긴다
- `--replay-user-messages`로 띄우면 진짜처럼(Claude Code 2.1.322) 받은 user 메시지를 턴 맨 앞에 `isReplay: true`로 되돌리고
  (녹화의 턴에 보낸 글의 되돌림 줄이 있으면 맨 앞이 아니라 그 자리에서: 이어 띄운 claude가 받은 글보다 먼저 멈춘 작업 알림을 처리한
  녹화 `resume_stopped_task.jsonl`, porchr#80),
  권한·질문의 답(control_response)도 그대로 되돌린다. 로컬 명령(`/effort`, `/clear`)은 되돌리지 않는다.
  PORCHR_FAKE_REPLAY_REENCODE면 그림 블록은 진짜가 큰 그림을 줄여 되돌리듯 다른 형식·데이터(`image/jpeg`, 작은 JPEG 머리)로 바꿔 되돌린다
  (Claude Code 2.1.332: 7.2 MB PNG를 0.6 MB JPEG로)
- PORCHR_FAKE_PEER(`{"name": 보낸 세션 이름, "body": 글, "reply": 마지막 글}`)가 있으면 첫 턴이 끝난 뒤 진짜처럼 다른 Claude
  세션의 글(`SendMessage`)로 스스로 한 턴을 연다: `command_lifecycle` started → (되돌리기를 켰으면) `origin.kind = "peer"`인
  되돌림 → 답 → result → `command_lifecycle` completed (2.1.322 녹화 모양)
- PORCHR_FAKE_LIMIT(`{"times": n, "resets_in": 초, "type": 한도 종류, "settings": {get_settings의 사용자 설정에 더할 것},
  "once_file": 경로, "exit": true}`)가 있으면 처음 n번의 user 메시지를 사용량 한도로 끝낸다 (2026-11-11 실제
  porchr 세션(2.1.322) 모양): 되돌림 → `rate_limit_event` rejected(`resetsAt` = 지금 + resets_in) → 한도 오류의 합성 assistant 메시지 →
  오류 result. 녹화의 턴은 쓰지 않는다. once_file이 있으면 그 파일이 없을 때만 한도로 끝내고 끝낸 뒤 만든다 (다시 뜬 프로세스는 한도가
  없다), exit면 한도 턴 뒤 프로세스를 끝낸다. self_turn(`{"num_turns": n, "delay": 초, "sleep": 초, "reply": 글, "limited": 한도 설정}`)이면 한도 턴 뒤
  에이전트가 스스로 한 턴을 연다 ([`self_turn`], porchr#45)
- 제어 요청 넷 (Claude Code 2.1.323 모양): 턴 밖에서도 턴 도중에도 답한다. 받은 제어 요청은 PORCHR_FAKE_CONTROL_LOG에
  `{"cwd", "session", "subtype", "request"}`로 남긴다
  - `file_suggestions {query}`: 진짜처럼 색인을 그 프로세스의 첫 요청이 만들기 시작하고 답은 기다리지 않는다: 첫 요청부터 0.05초 동안은
    빈 목록(빈 query면 폴더 맨 위). 그 뒤로는 폴더(숨은 것 빼고)에서 query가 든 경로 15개까지, 폴더는 끝 `/`. 답의 `cwd`는 이 프로세스의
    폴더, PORCHR_FAKE_SHELL_CWD가 있으면 그 값(에이전트 셸이 다른 폴더로 `cd`한 것처럼), 그 값이 `none`이면 싣지 않는다
  - `set_permission_mode {mode}`: `{"mode"}`로 답하고(`manual`은 `default`), 모드가 바뀌었으면 그 뒤에 `system/status`. bypass는
    `--permission-mode bypassPermissions`·`--allow-dangerously-skip-permissions`로 띄웠을 때만(아니면 `bypass_not_launched`),
    PORCHR_FAKE_NO_AUTO면 auto도 거절, 모르는 이름은 `invalid_mode`. initialize 답의 `current_permission_mode`는 띄운 모드
  - `generate_session_title {description, persist}`: `{"title"}`. 진짜처럼 늘 제목을 짓는다. 이름을 붙였으면 그 이름.
    아니면 PORCHR_FAKE_TITLES가 있으면 `제목: <글 앞 20글자>`, 없으면 글의 첫 줄(Markdown 제목 표시 `## ` 빼고) 앞 60글자
    (진짜는 요약한 제목을 짓는다. 시험이 세션을 그 글로 알아보게). 빈 글이거나 PORCHR_FAKE_NO_TITLE이면 null
  - `get_context_usage {detail}`·`get_usage {skip_behaviors}` (2.1.327 모양을 줄인 것): [`context_usage_answer`]·
    [`get_usage_answer`]. PORCHR_FAKE_OLD_CLI면 둘 다 모르는 CLI처럼 오류로 답한다
  - `rewind_conversation {target_message_uuid}` (porchr#27, 2.1.330 모양, [`rewind_answer`]): 그 uuid가 이 프로세스가 되돌린 user 메시지의
    것이면 `{rewound: true, targetMessageUuid, prefillText: 그 글, precedingAssistantUuid: null}`, 모르거나 이미 되감은 uuid는 성공 답에
    `{rewound: false, …, error: "target not found", reason: "target_not_found"}`. PORCHR_FAKE_REWIND_FAIL이면 늘 그렇게,
    PORCHR_FAKE_OLD_CLI면 모르는 CLI처럼 오류로 답한다. 대화를 기억하지 않으니 되감아도 다음 턴은 녹화의 다음 턴이다
  - `rename_session {title}`: `system/session_title_changed`를 낸 뒤 response 칸 없는 성공. PORCHR_FAKE_NAME_DIR가 있으면
    `<대화 id>.name`에 남기고, `--resume`으로 뜰 때 그 파일이 있으면 턴 없이 `session_title_changed`를 낸다 (다른 곳에서 바꾼 이름)
  - user 메시지 `/rename 이름`: 진짜 터미널의 `/rename`처럼 이름을 붙인다 (`session_title_changed` → 글 → result)
- 에이전트 기록 (Claude Code 2.1.325 모양을 줄인 것): PORCHR_FAKE_HISTORY가 있을 때만 (없으면 기록을 읽지도 쓰지도 않는다:
  사용자의 진짜 `~/.claude`에 쓰지 않게). 자리는 진짜처럼 `$CLAUDE_CONFIG_DIR`, 없으면 `$HOME/.claude`
  - 첫 글(`/clear` 빼고)을 받으면 `projects/<폴더 이름>/<대화 id>.jsonl`을 만들고 user 줄(`cwd`·`gitBranch`·`entrypoint: sdk-cli`,
    `/`로 시작하지 않는 글이면 그때의 `permissionMode`)을, 턴의
    result에 assistant 줄을 덧붙인다. 폴더 이름은 진짜 규칙 (realpath → NFC → 영문·숫자 밖의 UTF-16 글자마다 `-`, 200자 넘으면 해시).
    `rename_session`·`/rename`은 `custom-title`, persist한 `generate_session_title`은 `ai-title` 줄
  - `--resume <id>`(fork 빼고)를 `--permission-mode` 없이 띄우면 기록의 마지막 user 줄 `permissionMode`가 plan일 때만 plan으로 뜬다 (진짜
    `-p`처럼: 다른 모드는 잇지 않는다, 턴 없이 바꾼 모드는 기록에 없다). 기록에 `permission-mode` 줄이 있으면 글 질문마다 그 마지막 줄을
    옛 값 그대로 다시 붙인다 (진짜처럼)
  - `--resume <id>`인데 그 기록이 어느 폴더에도 없으면 진짜처럼 stdin을 읽지 않고 바로 끝난다: stdout에 `result`
    (`error_during_execution`, `errors: ["No conversation found with session ID: <id>"]`), stderr에 같은 글, 종료 코드 1
  - fork (`--resume A --fork-session --session-id B`): 대화 id는 B. B 기록은 첫 글 때 A의 대화 줄·`custom-title`을 베껴 만든다
    (첫 턴 없이 끝나면 B 기록은 없다)
  - 띄우면 `sessions/<pid>.json`(`pid`·`sessionId`·`cwd`·`startedAt`·`procStart` = `LC_ALL=C TZ=UTC ps -o lstart=`·`kind: interactive`·
    `entrypoint: sdk-cli`)을 쓰고 정상으로 끝나면 지운다 (`/clear`면 `sessionId`를 고친다)
  - 제어 요청 `export_conversation`: 지금 대화(fork면 A)의 기록에서 `/export` 모양 글(`\n❯ 사용자 글\n\n⏺ 답\n`)과
    `default_filename`. PORCHR_FAKE_NO_EXPORT면 진짜의 거절 글로 오류
- PORCHR_FAKE_EXIT_DELAY (초): 표준 입력이 닫힌 뒤 그만큼 기다렸다가 끝난다 (세션 지우기를 뒤에서, porchr#25: 진짜 claude는 입력을
  닫으면 끝나기까지 몇 초 걸릴 수 있다. 코어가 그동안 막히지 않는지, 여럿을 같이 기다리는지). 기다리는 동안 stdout에 더 쓰지 않는다
- `auth login [인자…]`로 띄우면(porchr login) 턴을 돌리지 않는다: `FAKE-LOGIN <인자 JSON>`을 쓰고 표준 입력에서 한 줄을 읽어,
  `fail`이면 표준 에러에 `Login failed.`를 쓰고 1로, `term`·`int`면 SIGTERM·SIGINT로 죽고, 아니면 `Login successful.`을 쓰고 0으로 끝난다 (argv·환경 기록은 그대로 남긴다).
  성공하면 PORCHR_FAKE_LOGGED_OUT_FILE을 지운다 (로그인했다)
- 확인 실행 (코어가 뜰 때·`agents.check`, Claude Code 2.1.335 모양): 세션이 아니라 PORCHR_FAKE_ARGV_LOG·ENV_LOG에 남기지 않고(세션을
  띄운 수를 세는 시험이 흔들리지 않게) PORCHR_FAKE_PROBE_LOG에 `{"argv", "dir": 실행 폴더, "leaked": 새어 들어온 막힐 환경 변수}`로 남긴다
  - `--version`: `<PORCHR_FAKE_VERSION, 기본 2.1.999> (Claude Code)`
  - `auth status --json`: 로그인이면 `{"loggedIn": true, "authMethod": "claude.ai", "apiProvider": "firstParty", "email": …}`에 0,
    PORCHR_FAKE_LOGGED_OUT_FILE이 있으면 `{"loggedIn": false, "authMethod": "none", "apiProvider": "firstParty"}`에 1로 끝난다
  - 목록 받는 실행 (`--strict-mcp-config`이고 `--session-id`·`--resume`이 없다): 제어 요청 initialize에만 세션과 같은 답을 하고 표준 입력이
    닫히면 끝난다 (MCP·기록·pid 파일 없음)
- 로그아웃 (PORCHR_FAKE_LOGGED_OUT_FILE이 있다): initialize 답의 `account`는 `{tokenSource: "none", apiProvider: "firstParty"}`, `models[]`는
  별칭 5개 (진짜처럼). 로그인이면 PORCHR_FAKE_EXTRA_MODEL(모델 값)을 `models[]` 끝에 더한다 (업데이트로 모델이 늘었다)
"""
import base64
import hashlib
import json
import os
import queue
import re
import signal
import uuid
import subprocess
import sys
import threading
import time
import unicodedata

BLOCKED_PREFIXES = ("CLAUDE", "ANTHROPIC", "HERDR_", "ORCA_")
BLOCKED_KEYS = ("TMUX", "TMUX_PANE")
DELAY = float(os.environ.get("PORCHR_FAKE_DELAY", "0.002"))
inbox = queue.Queue()
# 표준 입력이 닫혔다 (PORCHR_FAKE_EXIT_DELAY)
STDIN_CLOSED = [False]


def log_start():
    argv_log = os.environ.get("PORCHR_FAKE_ARGV_LOG")
    if argv_log:
        with open(argv_log, "a", encoding="utf-8") as f:
            f.write(json.dumps(sys.argv[1:], ensure_ascii=False) + "\n")
    env_log = os.environ.get("PORCHR_FAKE_ENV_LOG")
    if env_log:
        leaked = sorted(k for k in os.environ if k.startswith(BLOCKED_PREFIXES) or k in BLOCKED_KEYS)
        with open(env_log, "a", encoding="utf-8") as f:
            f.write(json.dumps(leaked) + "\n")


# 녹화의 턴에서 보낸 글의 되돌림 줄 자리 (그 자리에서 받은 글을 되돌린다)
ECHO_HERE = {"__echo__": True}


def load_turns(path):
    turns, cur, sent = [], None, None
    with open(path, encoding="utf-8") as f:
        for line in f:
            r = json.loads(line)
            m = r.get("msg") or {}
            if r.get("dir") == "in" and m.get("type") == "user":
                cur = []
                turns.append(cur)
                sent = (m.get("message") or {}).get("content")
            elif r.get("dir") == "out" and cur is not None:
                own = (m.get("type") == "user" and m.get("isReplay") and (m.get("origin") or {}).get("kind") != "peer"
                       and (m.get("message") or {}).get("content") == sent)
                cur.append(ECHO_HERE if own else m)
    return turns


def is_title_request(m):
    return m.get("type") == "control_request" and (m.get("request") or {}).get("subtype") == "generate_session_title"


def stdin_reader():
    for line in sys.stdin:
        line = line.strip()
        if line:
            try:
                m = json.loads(line)
            except json.JSONDecodeError:
                continue
            # 세션 제목은 턴과 따로 답한다: 진짜 claude(2.1.325)는 턴 도중에도 1초쯤에 답한다. 각본 턴의 기다림 동안에도
            if is_title_request(m):
                threading.Thread(target=control, args=(m,), daemon=True).start()
            else:
                inbox.put(m)
    STDIN_CLOSED[0] = True
    inbox.put(None)


OUT_LOG = os.environ.get("PORCHR_FAKE_OUT_LOG")


def argv_session():
    for flag in ("--session-id", "--resume"):
        if flag in sys.argv:
            return sys.argv[sys.argv.index(flag) + 1]
    return "fake"


# 지금 대화 id (진짜 claude는 /clear 뒤 같은 프로세스에서 새 id를 쓴다)
SESSION = [argv_session()]


def first_line_title(text):
    """글의 첫 줄(빈 줄·Markdown 제목 표시 `# `~`###### ` 빼고) 앞 60글자, 넘으면 `…`"""
    for line in text.splitlines():
        line = line.strip()
        rest = line.lstrip("#")
        if 1 <= len(line) - len(rest) <= 6 and (not rest or rest[0] in " \t"):
            line = rest.strip()
        if line:
            return line[:60] + ("…" if len(line) > 60 else "")
    return None


OUT_LOCK = threading.Lock()


def out(m):
    if "session_id" in m:
        m = {**m, "session_id": SESSION[0]}
    # 진짜 claude처럼 system/init은 지금 모드를 알린다 (녹음의 모드가 아니다. 코어가 이 값을 다시 띄울 때 잇는다)
    if m.get("type") == "system" and m.get("subtype") == "init" and "permissionMode" in m:
        m = {**m, "permissionMode": MODE[0]}
    # 정한 모델(--model·set_model·/model)이 있으면 init도 그 모델 (진짜처럼)
    if m.get("type") == "system" and m.get("subtype") == "init" and CUR_MODEL[0]:
        m = {**m, "model": CUR_MODEL[0]}
    if m.get("type") == "result" and not m.get("is_error") and isinstance(m.get("result"), str):
        record_reply(m["result"])
    if m.get("type") == "result":
        TURNED[0] = True
    line = json.dumps(m, ensure_ascii=False)
    # 세션 제목 답은 다른 스레드가 쓴다 (stdin_reader): 줄이 섞이지 않게
    with OUT_LOCK:
        if OUT_LOG:
            with open(OUT_LOG, "a", encoding="utf-8") as f:
                f.write(line + "\n")
        sys.stdout.write(line + "\n")
        sys.stdout.flush()


REPLAY = "--replay-user-messages" in sys.argv


# 되돌린 user 메시지의 uuid → 글 (rewind_conversation의 대상, porchr#27). 되감은 uuid는 뺀다
ECHOES = {}


def user_parts(content):
    """user 메시지 내용 → (글, 그림 블록 요약). 그림이 든 질문은 [글 블록, base64 image 블록 …] 배열로 온다 (진짜는 되돌림도 같은 배열)"""
    if isinstance(content, str):
        return content, []
    if not isinstance(content, list):
        return str(content or ""), []
    blocks = [b for b in content if isinstance(b, dict)]
    text = "".join(b.get("text", "") for b in blocks if b.get("type") == "text")
    images = []
    for b in blocks:
        if b.get("type") == "image":
            src = b.get("source") or {}
            images.append({"mediaType": src.get("media_type"), "sha256": hashlib.sha256(base64.b64decode(src.get("data", ""))).hexdigest()})
    return text, images


def echo_user(m):
    """보낸 user 메시지를 되돌린다 (`--replay-user-messages`, 진짜처럼 uuid·시각을 붙인다)"""
    if REPLAY:
        u = str(uuid.uuid4())
        message = m.get("message")
        ECHOES[u] = user_parts((message or {}).get("content"))[0]
        content = (message or {}).get("content")
        if os.environ.get("PORCHR_FAKE_REPLAY_REENCODE") and isinstance(content, list):
            def reencode(i, b):
                if not (isinstance(b, dict) and b.get("type") == "image"):
                    return b
                jpeg = b"\xff\xd8\xff\xe0\x00\x10JFIF\x00 re-encoded %d" % i
                return {"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": base64.b64encode(jpeg).decode()}}
            message = {**message, "content": [reencode(i, b) for i, b in enumerate(content)]}
        out({"type": "user", "message": message, "session_id": "fake", "parent_tool_use_id": None,
             "uuid": u, "timestamp": time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime()), "isReplay": True})


def rewind_answer(req):
    """rewind_conversation 답 (Claude Code 2.1.330 모양): 되돌린 글의 uuid면 되감는다, 모르거나 이미 되감은 uuid는 target_not_found"""
    target = req.get("target_message_uuid")
    if target in ECHOES and not os.environ.get("PORCHR_FAKE_REWIND_FAIL"):
        return {"rewound": True, "targetMessageUuid": target, "prefillText": ECHOES.pop(target), "precedingAssistantUuid": None}
    return {"rewound": False, "prefillText": None, "precedingAssistantUuid": None, "error": "target not found", "reason": "target_not_found"}


def peer_turn(peer):
    """다른 Claude 세션이 보낸 글로 스스로 연 턴 (Claude Code 2.1.322 녹화 모양)"""
    cmd = str(uuid.uuid4())
    out({"type": "command_lifecycle", "command_uuid": cmd, "state": "started", "uuid": str(uuid.uuid4()), "session_id": "fake"})
    out({"type": "system", "subtype": "status", "status": "requesting", "session_id": "fake", "uuid": str(uuid.uuid4())})
    if REPLAY:
        name, body = peer["name"], peer["body"]
        content = (f"Another Claude session sent a message:\n<cross-session-message from=\"uds:/tmp/cc-socks/4242.sock\" "
                   f"from-name=\"{name}\" from-mode=\"prompting\">\n{body}\n</cross-session-message>\n\n"
                   "This came from another Claude session \u2014 not typed by your user, but very likely working on their behalf.")
        out({"type": "user", "message": {"role": "user", "content": content}, "session_id": "fake", "parent_tool_use_id": None,
             "uuid": cmd, "timestamp": time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime()), "isReplay": True, "isSynthetic": True,
             "origin": {"kind": "peer", "from": "uds:/tmp/cc-socks/4242.sock", "verifiedPeerPid": 4242, "msg_id": str(uuid.uuid4()),
                        "name": name, "fromMode": "prompting", "body": body}})
    reply = peer.get("reply", "pong")
    out({"type": "assistant", "message": {"id": "msg_peer", "role": "assistant", "model": ANSWER_MODEL, "content": [{"type": "text", "text": reply}]},
         "parent_tool_use_id": None, "session_id": "fake"})
    out(usage_event())
    out({"type": "result", "subtype": "success", "is_error": False, "duration_ms": 1, "num_turns": 1, "result": reply,
         "stop_reason": "end_turn", "session_id": "fake", "total_cost_usd": 0, "usage": {"input_tokens": 0, "output_tokens": 0}})
    out({"type": "command_lifecycle", "command_uuid": cmd, "state": "completed", "uuid": str(uuid.uuid4()), "session_id": "fake"})


# 실제 rate_limit_event의 rate_limit_info (Claude Code 2.1.32x 기록 그대로)
USAGE_DEFAULT = {"status": "allowed", "resetsAt": 1794733800, "rateLimitType": "five_hour", "overageStatus": "rejected",
                 "overageDisabledReason": "org_level_disabled_until", "isUsingOverage": False,
                 "unifiedWindows": {"five_hour": {"utilization": 0.09, "resetsAt": 1794733800, "status": "allowed"},
                                    "seven_day": {"utilization": 0.22, "resetsAt": 1795021200, "status": "allowed"}}}
# 진짜 initialize 답의 models[] 몇 줄 (Claude Code 2.1.32x): 녹화된 답에 없을 때
MODELS_DEFAULT = [{"value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default (recommended)"},
                  {"value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5"},
                  {"value": "haiku", "resolvedModel": "claude-haiku-5-5", "displayName": "Haiku 5.5"},
                  {"value": "claude-opus-4-8", "resolvedModel": "claude-opus-4-8", "displayName": "Opus 4.8"}]


def fixture_model(path):
    """녹화의 첫 init 모델 (없으면 claude-opus-5-5)"""
    try:
        with open(path, encoding="utf-8") as f:
            for line in f:
                m = json.loads(line).get("msg") or {}
                if m.get("type") == "system" and m.get("subtype") == "init" and m.get("model"):
                    return m["model"]
    except (OSError, KeyError):
        pass
    return "claude-opus-5-5"


MODEL = fixture_model(os.environ.get("PORCHR_FAKE_FIXTURE", ""))
ANSWER_MODEL = os.environ.get("PORCHR_FAKE_ANSWER_MODEL") or MODEL


def context_usage_answer():
    """제어 요청 get_context_usage `{detail: "summary"}`의 답 (Claude Code 2.1.327 실제 답을 줄인 것: 진짜는 칸마다 쓴 토큰·격자가
    더 붙어 31KB쯤이다). `model`은 init 모델, 창 크기는 `maxTokens` = `rawMaxTokens` = PORCHR_FAKE_CONTEXT_WINDOW (기본 1000000)"""
    window = int(os.environ.get("PORCHR_FAKE_CONTEXT_WINDOW") or 1000000)
    total = 13308
    return {"categories": [{"id": "system_prompt", "name": "System prompt", "tokens": 2657, "color": "promptBorder", "kind": "used"},
                           {"id": "free_space", "name": "Free space", "tokens": window - total, "color": "promptBorder", "kind": "free"}],
            "totalTokens": total, "maxTokens": window, "rawMaxTokens": window, "autocompactSource": "model-default",
            "percentage": round(total / window * 100), "gridRows": [], "model": current_model(), "memoryFiles": [], "mcpTools": [], "agents": [],
            "autoCompactThreshold": window - 33000, "isAutoCompactEnabled": True, "apiUsage": None}


def iso(ts):
    """유닉스 초 → 진짜 get_usage 답의 시각 글 (`2026-11-18T19:50:00.647499+00:00`: 마이크로초가 붙는다)"""
    return time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime(ts)) + ".647499+00:00"


def get_usage_answer():
    """제어 요청 get_usage `{skip_behaviors: true}`의 답 (Claude Code 2.1.327 실제 답을 줄인 것). PORCHR_FAKE_GET_USAGE_FILE(JSON 파일,
    물을 때마다 읽는다)이 있으면 그 내용을 답 그대로, 없으면 rate_limit_event와 같은 값 (쓴 비율은 0~100, 풀리는 때는 ISO 글)"""
    path = os.environ.get("PORCHR_FAKE_GET_USAGE_FILE")
    if path:
        try:
            with open(path, encoding="utf-8") as f:
                return json.load(f)
        except (OSError, ValueError):
            pass
    # 파일이 없으면 rate_limit_event와 같은 계정 값 (진짜처럼 같은 서버 값): 창마다 쓴 비율 × 100, 풀리는 때는 ISO 글
    windows = usage_event()["rate_limit_info"].get("unifiedWindows") or {}
    win = lambda x: {"utilization": round(x["utilization"] * 100) if isinstance(x.get("utilization"), (int, float)) else None,
                     "resets_at": iso(x["resetsAt"]) if isinstance(x.get("resetsAt"), int) else None,
                     "limit_dollars": None, "used_dollars": None, "remaining_dollars": None, "locked_reason": None}
    limits = {"seven_day_opus": None, "seven_day_sonnet": None, **{name: win(x) for name, x in windows.items()}}
    return {"session": {"total_cost_usd": 0, "model_usage": {}}, "subscription_type": "max", "rate_limits_available": True,
            "rate_limits": {**limits,
                            "extra_usage": {"is_enabled": False, "monthly_limit": 0, "used_credits": 0, "utilization": None, "currency": "USD"},
                            "limits": []},
            "behaviors": None}


def answering(msg):
    """녹화의 줄을 답하는 모델로 (PORCHR_FAKE_ANSWER_MODEL): init은 그대로. PORCHR_FAKE_NO_TURN_USAGE면 result의 그 턴의 몫을 뺀다"""
    t = msg.get("type")
    if t == "result" and os.environ.get("PORCHR_FAKE_NO_TURN_USAGE"):
        msg = {k: v for k, v in msg.items() if k != "model_usage_since_last_result"}
    if ANSWER_MODEL == MODEL:
        return msg
    if t == "assistant" and not msg.get("parent_tool_use_id") and (msg.get("message") or {}).get("model") == MODEL:
        return {**msg, "message": {**msg["message"], "model": ANSWER_MODEL}}
    if t == "stream_event" and (msg.get("event") or {}).get("type") == "message_start" and not msg.get("parent_tool_use_id"):
        ev = msg["event"]
        return {**msg, "event": {**ev, "message": {**ev["message"], "model": ANSWER_MODEL}}}
    if t == "result":
        rename = lambda u: {(ANSWER_MODEL if k == MODEL else k): ({**v, "canonicalModel": ANSWER_MODEL} if k == MODEL else v) for k, v in u.items()}
        for key in ("modelUsage", "model_usage_since_last_result"):
            if isinstance(msg.get(key), dict):
                msg = {**msg, key: rename(msg[key])}
    return msg


def usage_event():
    """턴마다 내는 rate_limit_event (PORCHR_FAKE_USAGE_FILE이 있으면 그 내용)"""
    info = USAGE_DEFAULT
    path = os.environ.get("PORCHR_FAKE_USAGE_FILE")
    if path:
        try:
            with open(path, encoding="utf-8") as f:
                info = json.load(f)
        except (OSError, ValueError):
            pass
    return {"type": "rate_limit_event", "rate_limit_info": info, "uuid": str(uuid.uuid4()), "session_id": "fake"}


def limit_turn(m, cfg):
    """사용량 한도로 끝나는 턴 (Claude Code 2.1.322가 5시간 한도에 걸린 모양을 줄인 것). m이 None이면 되돌림 없이 (스스로 연 턴)"""
    if m is not None:
        echo_user(m)
    resets = int(time.time()) + int(cfg.get("resets_in", 0))
    info = {"status": "rejected", "resetsAt": resets, "rateLimitType": cfg.get("type", "five_hour"), "overageStatus": "rejected", "isUsingOverage": False}
    out({"type": "rate_limit_event", "rate_limit_info": {**info, "unifiedWindows": {"five_hour": {"utilization": 1, "resetsAt": resets, "status": "rejected"}}},
         "uuid": str(uuid.uuid4()), "session_id": "fake"})
    text = "You've hit your limit · your 5-hour limit resets soon (fake)"
    out({"type": "assistant", "message": {"id": str(uuid.uuid4()), "model": "<synthetic>", "role": "assistant", "type": "message", "stop_reason": "stop_sequence",
         "content": [{"type": "text", "text": text}]}, "parent_tool_use_id": None, "session_id": "fake", "uuid": str(uuid.uuid4()),
         "error": "rate_limit", "is_api_error_message": True, "api_error_status": 429, "api_error": "usage_limit_reached",
         "api_error_params": {"rate_limit_info": info}})
    out({"type": "result", "subtype": "success", "is_error": True, "terminal_reason": "api_error", "stop_reason": "stop_sequence",
         "api_error": "usage_limit_reached", "result": text, "num_turns": 1, "session_id": "fake", "total_cost_usd": 0,
         "usage": {"input_tokens": 0, "output_tokens": 0}})


def self_turn(cfg):
    """한도 턴 뒤 에이전트가 스스로 연 턴 (porchr#45, 2026-12-09 실제 porchr 세션(2.1.335) 모양을 줄인 것): 백그라운드 하위 에이전트의
    출력(`parent_tool_use_id`)이 턴 밖에 와서 턴이 열리고 → 작업 끝 알림 → result. num_turns가 0이면 본 에이전트는 모델을 부르지 않고
    오류 없이 끝난다 (그 턴의 글 없음), 1 이상이면 본 에이전트가 답을 낸다. limited(한도 설정, `resets_in` 등)가 있으면 작업 끝 알림 뒤
    본 에이전트의 모델 호출도 사용량 한도로 끝난다"""
    time.sleep(cfg.get("delay", 0.3))
    out({"type": "assistant", "message": {"id": str(uuid.uuid4()), "role": "assistant", "model": ANSWER_MODEL, "content": [{"type": "text", "text": "백그라운드 하위 에이전트의 글"}]},
         "parent_tool_use_id": "toolu_fake_bg", "session_id": "fake"})
    out({"type": "system", "subtype": "task_notification", "task_id": "fake-bg", "status": "failed", "summary": "Agent terminated early (fake)",
         "session_id": "fake", "uuid": str(uuid.uuid4())})
    time.sleep(cfg.get("sleep", 0))
    if cfg.get("limited") is not None:
        limit_turn(None, cfg["limited"])
        return
    n = cfg.get("num_turns", 0)
    reply = ""
    if n:
        reply = cfg.get("reply", "알림을 보고 일을 잇는다")
        out({"type": "assistant", "message": {"id": str(uuid.uuid4()), "role": "assistant", "model": ANSWER_MODEL, "content": [{"type": "text", "text": reply}]},
             "parent_tool_use_id": None, "session_id": "fake"})
    out({"type": "result", "subtype": "success", "is_error": False, "duration_ms": 1, "num_turns": n, "result": reply,
         "stop_reason": "end_turn", "session_id": "fake", "total_cost_usd": 0, "usage": {"input_tokens": 0, "output_tokens": 0}})


def arg_of(flag):
    return sys.argv[sys.argv.index(flag) + 1] if flag in sys.argv else None


# 권한 모드: 띄운 모드, 없으면 default. manual은 default로 받는다
MODES = ("default", "acceptEdits", "plan", "bypassPermissions", "auto", "dontAsk", "manual")
MODE = [{"manual": "default"}.get(arg_of("--permission-mode"), arg_of("--permission-mode") or "default")]
BYPASS_OK = MODE[0] == "bypassPermissions" or "--allow-dangerously-skip-permissions" in sys.argv
# 사용자가 붙인 이름 (rename_session·/rename)
NAME = [None]
# 첫 file_suggestions를 받은 때 (색인을 만들기 시작한 때)
INDEX_AT = [None]


# ── 에이전트 기록: PORCHR_FAKE_HISTORY일 때만 ──
HISTORY = bool(os.environ.get("PORCHR_FAKE_HISTORY"))
CONFIG_DIR = os.environ.get("CLAUDE_CONFIG_DIR") or os.path.join(os.path.expanduser("~"), ".claude")
# fork (`--resume A --fork-session --session-id B`): 대화 id는 B (argv_session), B 기록은 첫 글 때 A를 베껴 만든다
FORK_FROM = arg_of("--resume") if "--fork-session" in sys.argv else None
FORK_TO = arg_of("--session-id") if FORK_FROM else None
# 기록이 생기기 전에 붙인 이름 (첫 글 때 같이 쓴다: 진짜도 첫 턴이 돌 때 남긴다)
PENDING_META = []


def project_dir_name(path):
    """Claude Code의 기록 폴더 이름: realpath → NFC → 영문·숫자 밖의 UTF-16 글자마다 `-`, 200자 넘으면 앞 200자 + `-` + 해시(36진법)"""
    b = unicodedata.normalize("NFC", os.path.realpath(path)).encode("utf-16-le")
    units = [int.from_bytes(b[i:i + 2], "little") for i in range(0, len(b), 2)]
    name = "".join(chr(u) if u < 128 and chr(u).isalnum() else "-" for u in units)
    if len(name) <= 200:
        return name
    h = 0
    for u in units:
        h = ((h << 5) - h + u) & 0xFFFFFFFF
    h = abs(h - (1 << 32) if h >= 1 << 31 else h)
    digits, r = "0123456789abcdefghijklmnopqrstuvwxyz", ""
    while True:
        r = digits[h % 36] + r
        h //= 36
        if not h:
            break
    return name[:200] + "-" + r


def record_path(conv):
    return os.path.join(CONFIG_DIR, "projects", project_dir_name(os.getcwd()), conv + ".jsonl")


def find_record(conv):
    """그 대화의 기록 파일 (지금 폴더의 기록 폴더 → projects/* 훑기). 없으면 None"""
    p = record_path(conv)
    if os.path.isfile(p):
        return p
    root = os.path.join(CONFIG_DIR, "projects")
    try:
        for d in sorted(os.listdir(root)):
            q = os.path.join(root, d, conv + ".jsonl")
            if os.path.isfile(q):
                return q
    except OSError:
        pass
    return None


def record_lines(path):
    out = []
    try:
        with open(path, encoding="utf-8") as f:
            for line in f:
                try:
                    out.append(json.loads(line))
                except ValueError:
                    continue
    except OSError:
        pass
    return out


def has_conversation(conv):
    """기록에 대화 줄(user·assistant)이 있다 (없으면 진짜도 `No conversation found`)"""
    p = find_record(conv)
    return p is not None and any(m.get("type") in ("user", "assistant") for m in record_lines(p))


def append_record(entry):
    """지금 대화의 기록에 한 줄 (처음이면 만든다: fork면 A의 대화 줄·custom-title을 먼저 베낀다)"""
    if not HISTORY:
        return
    conv = SESSION[0]
    path = find_record(conv) or record_path(conv)
    if not os.path.exists(path):
        os.makedirs(os.path.dirname(path), exist_ok=True)
        lines = []
        if FORK_TO and conv == FORK_TO:
            src = find_record(FORK_FROM)
            if src:
                lines = [{**m, "sessionId": conv} for m in record_lines(src) if m.get("type") in ("user", "assistant", "custom-title")]
        lines += [{**m, "sessionId": conv} for m in PENDING_META]
        PENDING_META.clear()
        with open(path, "w", encoding="utf-8") as f:
            for m in lines:
                f.write(json.dumps(m, ensure_ascii=False) + "\n")
    with open(path, "a", encoding="utf-8") as f:
        f.write(json.dumps({**entry, "sessionId": conv}, ensure_ascii=False) + "\n")


def record_meta(entry):
    """이름 줄 (`custom-title`·`ai-title`): 기록이 있으면 덧붙이고, 없으면 첫 글 때"""
    if not HISTORY:
        return
    if find_record(SESSION[0]):
        append_record(entry)
    else:
        PENDING_META.append(entry)


def now_iso():
    return time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime())


def record_prompt(text):
    branch = os.environ.get("PORCHR_FAKE_GIT_BRANCH")
    # 진짜처럼 글 질문 줄에 그때의 권한 모드 (Claude Code 2.1.335: 로컬 명령 줄·도구 결과 줄에는 없다)
    mode = {} if text.startswith("/") else {"permissionMode": MODE[0]}
    append_record({"type": "user", "message": {"role": "user", "content": text}, "uuid": str(uuid.uuid4()), "timestamp": now_iso(),
                   "isSidechain": False, "userType": "external", "entrypoint": "sdk-cli", "cwd": os.getcwd(), "version": "fake",
                   **mode, **({"gitBranch": branch} if branch else {})})
    # 진짜처럼 기록에 permission-mode 줄(터미널 claude가 쓴 것)이 있으면 턴마다 그 마지막 줄을 옛 값 그대로 다시 붙인다 (2.1.335: 지금 모드가 아니다)
    p = find_record(SESSION[0])
    last = [m for m in record_lines(p) if m.get("type") == "permission-mode" and m.get("sessionId") == SESSION[0]] if p else []
    if last:
        append_record({"type": "permission-mode", "permissionMode": last[-1]["permissionMode"], "sessionId": SESSION[0]})


def resume_mode():
    """`--resume <id>`(fork 빼고)를 `--permission-mode` 없이 띄우면 진짜 `-p`처럼 기록의 마지막 user 줄 `permissionMode`가 plan일 때만 plan으로
    뜬다 (Claude Code 2.1.335 맞대기: 다른 모드는 잇지 않고 자기 설정 모드로, 턴 없이 바꾼 모드는 기록에 남지 않는다). fork는 진짜에서 보지
    않아 흉내 내지 않는다"""
    if not HISTORY or "--resume" not in sys.argv or FORK_FROM or arg_of("--permission-mode"):
        return
    p = find_record(arg_of("--resume"))
    modes = [m["permissionMode"] for m in record_lines(p) if m.get("type") == "user" and isinstance(m.get("permissionMode"), str)] if p else []
    if modes and modes[-1] == "plan":
        MODE[0] = modes[-1]


def record_reply(text):
    if HISTORY and text and find_record(SESSION[0]):
        append_record({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "text", "text": text}]},
                       "uuid": str(uuid.uuid4()), "timestamp": now_iso(), "isSidechain": False, "cwd": os.getcwd()})


def export_text(lines):
    """터미널 `/export` 모양을 줄인 것: `\n`으로 시작, `❯ ` 사용자, `⏺ ` 답"""
    parts = []
    for m in lines:
        c = (m.get("message") or {}).get("content")
        if m.get("type") == "user" and isinstance(c, str):
            parts.append("❯ " + c)
        elif m.get("type") == "assistant" and isinstance(c, list):
            parts.append("⏺ " + "".join(b.get("text", "") for b in c if isinstance(b, dict) and b.get("type") == "text"))
    return "\n" + "\n\n".join(parts) + "\n"


def proc_start(pid):
    """Claude Code가 sessions/<pid>.json에 적는 procStart: `LC_ALL=C TZ=UTC ps -o lstart= -p <pid>` 글"""
    try:
        r = subprocess.run(["ps", "-o", "lstart=", "-p", str(pid)], capture_output=True, text=True, timeout=5,
                           env={**os.environ, "LC_ALL": "C", "TZ": "UTC"})
        return r.stdout.strip() or None
    except (OSError, subprocess.SubprocessError):
        return None


PID_FILE = [None]


def write_pid_file():
    """`sessions/<pid>.json` (진짜 -p claude처럼: kind interactive, entrypoint sdk-cli)"""
    if not HISTORY:
        return
    d = os.path.join(CONFIG_DIR, "sessions")
    os.makedirs(d, exist_ok=True)
    path = os.path.join(d, f"{os.getpid()}.json")
    rec = {"pid": os.getpid(), "sessionId": SESSION[0], "cwd": os.getcwd(), "startedAt": int(time.time() * 1000),
           "procStart": proc_start(os.getpid()), "version": "fake", "kind": "interactive", "entrypoint": "sdk-cli", "status": "idle"}
    with open(path + ".tmp", "w", encoding="utf-8") as f:
        json.dump(rec, f)
    os.replace(path + ".tmp", path)
    PID_FILE[0] = path


def remove_pid_file():
    if PID_FILE[0]:
        try:
            os.remove(PID_FILE[0])
        except OSError:
            pass


def exit_if_no_conversation():
    """`--resume <id>`인데 그 대화 기록이 없다: 진짜처럼 stdin을 읽지 않고 바로 끝난다 (initialize에도 답하지 않는다)"""
    if not HISTORY or "--resume" not in sys.argv:
        return
    target = arg_of("--resume")
    if has_conversation(target):
        return
    msg = f"No conversation found with session ID: {target}"
    sys.stdout.write(json.dumps({"type": "result", "subtype": "error_during_execution", "duration_ms": 0, "duration_api_ms": 0, "is_error": True,
                                 "num_turns": 0, "stop_reason": None, "session_id": target, "total_cost_usd": 0,
                                 "usage": {"input_tokens": 0, "output_tokens": 0}, "permission_denials": [], "uuid": str(uuid.uuid4()),
                                 "errors": [msg]}) + "\n")
    sys.stdout.flush()
    sys.stderr.write(msg + "\n")
    sys.stderr.flush()
    sys.exit(1)


def control_log(m):
    req = m.get("request") or {}
    log_line("PORCHR_FAKE_CONTROL_LOG", {"session": SESSION[0], "subtype": req.get("subtype"), "request": req})


def reply_ok(m, response=None):
    r = {"subtype": "success", "request_id": m.get("request_id")}
    if response is not None:
        r["response"] = response
    out({"type": "control_response", "response": r})


def reply_err(m, error, code=None):
    r = {"subtype": "error", "request_id": m.get("request_id"), "error": error}
    if code:
        r["error_code"] = code
    out({"type": "control_response", "response": r})


def suggestions(query):
    """폴더에서 query가 든 경로 (숨은 것 빼고, 폴더는 끝 /, 15개까지). 첫 요청부터 0.05초 동안은 색인이 없다"""
    now = time.time()
    if INDEX_AT[0] is None:
        INDEX_AT[0] = now
    ready = now - INDEX_AT[0] >= 0.05
    root = os.getcwd()
    paths = []
    for d, dirs, files in os.walk(root):
        dirs[:] = sorted(x for x in dirs if not x.startswith("."))
        rel = os.path.relpath(d, root)
        depth = 0 if rel == "." else rel.count(os.sep) + 1
        for name in dirs:
            paths.append((depth, os.path.join(rel, name).lstrip("./") + "/"))
        for name in sorted(files):
            if not name.startswith("."):
                paths.append((depth, os.path.normpath(os.path.join(rel, name))))
    if not query:
        return [p for depth, p in paths if depth == 0][:15]
    if not ready:
        return []
    q = query.lower()
    return [p for _, p in paths if q in p.lower()][:15]


def set_name(title):
    NAME[0] = title
    record_meta({"type": "custom-title", "customTitle": title})
    out({"type": "system", "subtype": "session_title_changed", "title": title, "uuid": str(uuid.uuid4()), "session_id": "fake"})
    d = os.environ.get("PORCHR_FAKE_NAME_DIR")
    if d:
        with open(os.path.join(d, SESSION[0] + ".name"), "w", encoding="utf-8") as f:
            f.write(title)


# 모델: 정한 모델 (--model·set_model·/model, 푼 이름). None이면 녹화의 첫 init (MODEL)
CUR_MODEL = [None]
# 이 프로세스가 턴을 끝낸 적이 있나 (첫 턴 뒤의 set_model은 /model 기록을 남긴다)
TURNED = [False]
EFFORT_LEVELS = ("low", "medium", "high", "xhigh", "max")


def model_list():
    return initialize_response(CTX["fixture"]).get("models") or []


def resolve_model(name):
    """별칭(`value`) → `resolvedModel`, 목록의 풀린 이름이면 그대로. 모르면 None"""
    for x in model_list():
        if name == x.get("value"):
            return x.get("resolvedModel") or name
    for x in model_list():
        if name == x.get("resolvedModel"):
            return name
    return None


def current_model():
    return CUR_MODEL[0] or MODEL


def applied_effort():
    """고른 effort를 지금 모델에 맞춘 값 (진짜처럼: 지원하지 않으면 None, 없는 단계는 그 아래로)"""
    want = CTX["effort"][0]
    info = next((x for x in model_list() if x.get("resolvedModel") == current_model()), None)
    if info is None or want is None:
        return want
    if not info.get("supportsEffort"):
        return None
    levels = info.get("supportedEffortLevels") or []
    if want in levels or want not in EFFORT_LEVELS:
        return want
    lower = [lv for lv in levels if lv in EFFORT_LEVELS and EFFORT_LEVELS.index(lv) < EFFORT_LEVELS.index(want)]
    return lower[-1] if lower else (levels[0] if levels else None)


# control()이 쓰는 것 (main이 채운다): 녹화 파일, MCP 서버, effort, 한도 설정
CTX = {"fixture": "", "servers": [], "effort": ["high"], "limit": None}


def control(m):
    """porchr가 보낸 제어 요청에 답한다 (interrupt 밖). 답했으면 True"""
    if m.get("type") != "control_request":
        return False
    fixture, servers, effort, limit = CTX["fixture"], CTX["servers"], CTX["effort"], CTX["limit"]
    req = m.get("request") or {}
    sub = req.get("subtype")
    control_log(m)
    if sub == "mcp_status":
        reply_ok(m, {"mcpServers": [{"name": s.name, "status": "connected"} for s in servers]})
    elif sub == "get_settings":
        reply_ok(m, {"effective": {"model": "opus"}, "sources": [{"source": "userSettings", "settings": {"model": "opus", **((limit or {}).get("settings") or {})}}],
                     "applied": {"model": current_model(), "effort": applied_effort(), "advisor": None}})
    elif sub == "set_model":
        name = req.get("model", "default")
        resolved = resolve_model(name) if isinstance(name, str) else None
        if not isinstance(name, str):
            out({"type": "control_response", "response": {"subtype": "error", "request_id": m.get("request_id"), "error": "set_model: model must be a string",
                                                          "error_code": "invalid_request", "model": current_model()}})
        elif resolved is None:
            out({"type": "control_response", "response": {"subtype": "error", "request_id": m.get("request_id"), "error": f"Model '{name}' not found",
                                                          "error_code": "not_found", "model": current_model()}})
        else:
            CUR_MODEL[0] = resolved
            # 진짜(2.1.334)처럼 첫 턴 뒤면 /model 로컬 명령 기록: 그 출력을 되돌림 줄로 답보다 먼저 (다음 사용자 글 앞에 붙어 모델에게 간다)
            if TURNED[0]:
                said = f"{name} ({resolved})" if name != resolved else resolved
                out({"type": "user", "message": {"role": "user", "content": f"<local-command-stdout>Set model to `{said}`</local-command-stdout>"},
                     "session_id": "fake", "parent_tool_use_id": None, "uuid": str(uuid.uuid4()),
                     "timestamp": time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime()), "isReplay": True,
                     "local_command_run": {"command": "model", "args": name}})
            reply_ok(m, {"model": resolved})
    elif sub == "apply_flag_settings":
        settings = req.get("settings")
        if not isinstance(settings, dict):
            reply_err(m, f"apply_flag_settings requires `settings` to be an object, got {type(settings).__name__.replace('str', 'string')}")
        else:
            if "effortLevel" in settings:
                level = settings["effortLevel"]
                if level is None:
                    effort[0] = os.environ.get("PORCHR_FAKE_EFFORT", "high")
                elif level in EFFORT_LEVELS:
                    effort[0] = level
            reply_ok(m)
    elif sub == "initialize":
        reply_ok(m, {**initialize_response(fixture), "current_permission_mode": MODE[0]})
    elif sub == "file_suggestions":
        q = req.get("query") if isinstance(req.get("query"), str) else ""
        shell = os.environ.get("PORCHR_FAKE_SHELL_CWD") or os.getcwd()
        reply_ok(m, {"suggestions": [{"path": p} for p in suggestions(q)], **({} if shell == "none" else {"cwd": shell})})
    elif sub == "set_permission_mode":
        mode = req.get("mode")
        if mode not in MODES:
            reply_err(m, f"Invalid permission mode: {mode}", "invalid_mode")
        elif mode == "bypassPermissions" and not BYPASS_OK:
            reply_err(m, "Cannot set permission mode to bypassPermissions because the session was not launched with --dangerously-skip-permissions", "bypass_not_launched")
        elif mode == "auto" and os.environ.get("PORCHR_FAKE_NO_AUTO"):
            reply_err(m, "Auto mode is not available for this account (fake)", "auto_unavailable")
        else:
            mode = {"manual": "default"}.get(mode, mode)
            changed = mode != MODE[0]
            MODE[0] = mode
            reply_ok(m, {"mode": mode})
            if changed:
                out({"type": "system", "subtype": "status", "status": None, "permissionMode": mode, "uuid": str(uuid.uuid4()), "session_id": "fake"})
    elif sub == "generate_session_title":
        time.sleep(0.05)
        desc = req.get("description") or ""
        title = NAME[0] or (None if not desc or os.environ.get("PORCHR_FAKE_NO_TITLE") else f"제목: {desc[:20]}" if os.environ.get("PORCHR_FAKE_TITLES") else first_line_title(desc))
        if title and req.get("persist"):
            record_meta({"type": "ai-title", "aiTitle": title})
        reply_ok(m, {"title": title})
    elif sub == "export_conversation":
        if os.environ.get("PORCHR_FAKE_NO_EXPORT"):
            reply_err(m, "export_conversation is not available on this connection")
        else:
            src = find_record(SESSION[0]) or (find_record(FORK_FROM) if FORK_FROM else None)
            reply_ok(m, {"text": export_text(record_lines(src) if src else []), "default_filename": time.strftime("%Y-%m-%d-%H%M%S") + "-fake.txt"})
    elif sub == "rename_session":
        set_name(req.get("title") or "")
        reply_ok(m)
    elif sub in ("get_context_usage", "get_usage", "rewind_conversation") and os.environ.get("PORCHR_FAKE_OLD_CLI"):
        # 이 요청을 모르는 CLI (진짜는 모르는 subtype에 오류로 답한다)
        reply_err(m, f"Unsupported control request subtype: {sub}")
    elif sub == "get_context_usage":
        reply_ok(m, context_usage_answer())
    elif sub == "get_usage":
        reply_ok(m, get_usage_answer())
    elif sub == "rewind_conversation":
        reply_ok(m, rewind_answer(req))
    else:
        return False
    return True


def is_interrupt(m):
    return m.get("type") == "control_request" and (m.get("request") or {}).get("subtype") == "interrupt"


def interrupted(m, pending_request_id=None):
    if pending_request_id:
        out({"type": "control_cancel_request", "request_id": pending_request_id})
    out({"type": "control_response",
         "response": {"subtype": "success", "request_id": m.get("request_id"), "response": {"still_queued": []}}})
    out({"type": "result", "subtype": "error_during_execution", "is_error": True, "stop_reason": None,
         "terminal_reason": "aborted_streaming", "errors": ["가짜 claude: 중단됨"]})


def play(turn, sent=None):
    """한 턴을 낸다. 끝까지 냈으면 True, stdin이 닫혔으면 False. `sent`: 이 턴을 연 user 메시지 (녹화의 되돌림 자리에서 되돌린다)"""
    for msg in turn:
        # 사용률은 녹화의 값이 아니라 usage_event로 (result 바로 앞)
        if msg.get("type") == "rate_limit_event":
            continue
        while True:
            try:
                m = inbox.get_nowait()
            except queue.Empty:
                break
            if m is None:
                return False
            if is_interrupt(m):
                interrupted(m)
                return True
            # 턴 도중의 제어 요청에도 답한다 (진짜처럼)
            control(m)
        if msg is ECHO_HERE:
            if sent is not None:
                echo_user(sent)
            time.sleep(DELAY)
            continue
        if msg.get("type") == "result":
            out(usage_event())
        out(answering(msg))
        time.sleep(DELAY)
        if msg.get("type") == "control_request":
            while True:
                m = inbox.get()
                if m is None:
                    return False
                if m.get("type") == "control_response":
                    # 진짜처럼 답을 되돌린다 (`--replay-user-messages`)
                    if REPLAY:
                        out(m)
                    break
                if is_interrupt(m):
                    interrupted(m, msg.get("request_id"))
                    return True
                control(m)
    return True


class Mcp:
    """--mcp-config의 stdio 서버 하나 (진짜 claude처럼 initialize → initialized → tools/list)"""

    def __init__(self, name, cfg):
        self.name = name
        self.proc = subprocess.Popen([cfg["command"], *cfg.get("args", [])], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.next_id = 0
        self.request("initialize", {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "fake-claude", "version": "0"}})
        self.notify("notifications/initialized")
        self.tools = [t["name"] for t in self.request("tools/list", {})["result"]["tools"]]
        log_mcp({"tools": self.tools})

    def notify(self, method):
        self.proc.stdin.write(json.dumps({"jsonrpc": "2.0", "method": method}) + "\n")
        self.proc.stdin.flush()

    def request(self, method, params):
        self.next_id += 1
        self.proc.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params}, ensure_ascii=False) + "\n")
        self.proc.stdin.flush()
        # 서버가 알림(진행 알림 등)을 먼저 보낼 수 있다: 이 요청의 답까지 읽는다
        while True:
            m = json.loads(self.proc.stdout.readline())
            if m.get("id") == self.next_id:
                return m


def start_mcp():
    """argv의 --mcp-config(인라인 JSON)에 든 서버를 띄운다"""
    if "--mcp-config" not in sys.argv:
        return []
    cfg = json.loads(sys.argv[sys.argv.index("--mcp-config") + 1])
    return [Mcp(name, c) for name, c in cfg.get("mcpServers", {}).items()]


def clear_conversation(m):
    """/clear: 진짜 Claude Code 2.1.319처럼 새 대화를 연다 (같은 프로세스, 새 id)"""
    old, new = SESSION[0], str(uuid.uuid4())
    reset = str(uuid.uuid4())
    out({"type": "conversation_reset", "new_conversation_id": reset, "uuid": reset, "trigger": "clear", "session_id": old})
    out({"type": "system", "subtype": "background_tasks_changed", "tasks": [], "uuid": str(uuid.uuid4()), "session_id": old})
    SESSION[0] = new
    if PID_FILE[0]:
        write_pid_file()
    out({"type": "system", "subtype": "hook_started", "hook_id": "h1", "hook_name": "SessionStart:clear", "hook_event": "SessionStart", "uuid": str(uuid.uuid4()), "session_id": new})
    out({"type": "system", "subtype": "hook_response", "hook_id": "h1", "hook_name": "SessionStart:clear", "hook_event": "SessionStart", "output": "", "stdout": "", "stderr": "", "exit_code": 0, "outcome": "success", "uuid": str(uuid.uuid4()), "session_id": new})
    out({"type": "system", "subtype": "init", "cwd": os.getcwd(), "session_id": new, "tools": [], "mcp_servers": [], "model": MODEL, "permissionMode": "default", "slash_commands": [], "apiKeySource": "none", "claude_code_version": "fake"})
    out({"type": "result", "subtype": "success", "is_error": False, "duration_ms": 1, "num_turns": 0, "result": "", "stop_reason": None, "session_id": new, "total_cost_usd": 0, "usage": {"input_tokens": 0, "output_tokens": 0}})


CWD_NAME = os.path.basename(os.getcwd())
# 앞 session_spawn이 띄운 세션 id (각본 인자의 "$spawned")
SPAWNED = [None]
UUID_RE = re.compile(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")


def log_line(env, rec):
    path = os.environ.get(env)
    if path:
        with open(path, "a", encoding="utf-8") as f:
            f.write(json.dumps({"cwd": CWD_NAME, **rec}, ensure_ascii=False) + "\n")


def log_mcp(rec):
    log_line("PORCHR_FAKE_MCP_LOG", rec)


def fill(v):
    """각본 인자의 "$spawned"를 앞 session_spawn이 띄운 세션 id로"""
    if v == "$spawned":
        return SPAWNED[0]
    if isinstance(v, list):
        return [fill(x) for x in v]
    if isinstance(v, dict):
        return {k: fill(x) for k, x in v.items()}
    return v


def own_tool(turn_no, i, c):
    """claude 자기 도구(`{"tool": "Write"|"Edit", "input": {...}}`)를 진짜처럼 쓴다: tool_use → 파일을 쓰거나 고친다 → tool_result
    (Claude Code 2.1.33x의 결과 글). 쓰지 못하면 오류 결과"""
    tid = f"toolu_fake_{turn_no}_{i}"
    name, args = c["tool"], c["input"]
    out({"type": "assistant", "message": {"id": f"msg_fake_{turn_no}_{i}", "role": "assistant", "model": ANSWER_MODEL,
         "content": [{"type": "tool_use", "id": tid, "name": name, "input": args}]},
         "parent_tool_use_id": None, "session_id": "fake"})
    path = args["file_path"]
    try:
        if name == "Write":
            os.makedirs(os.path.dirname(path), exist_ok=True)
            with open(path, "w", encoding="utf-8") as f:
                f.write(args["content"])
            text, err = f"File created successfully at: {path}", False
        else:
            with open(path, encoding="utf-8") as f:
                body = f.read()
            if args["old_string"] not in body:
                raise ValueError("String to replace not found in file.")
            with open(path, "w", encoding="utf-8") as f:
                f.write(body.replace(args["old_string"], args["new_string"], 1))
            text, err = f"The file {path} has been updated successfully.", False
    except (OSError, ValueError) as e:
        text, err = f"<tool_use_error>{e}</tool_use_error>", True
    out({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": tid, "content": text, "is_error": err}]},
         "parent_tool_use_id": None, "session_id": "fake"})
    time.sleep(DELAY)


def call_tools(servers, turn_no, calls):
    """MCP 도구를 진짜 claude처럼 부른다: tool_use를 내자마자 tools/call (코어가 둘이 엇갈려 닿아도 맞춰야 한다).
    `"tool"`이 있는 줄은 MCP가 아니라 claude 자기 도구다 ([`own_tool`])"""
    by_name = {s.name: s for s in servers}
    for i, c in enumerate(calls):
        if "tool" in c:
            own_tool(turn_no, i, c)
            continue
        server_name = c.get("server", "porchr")
        s = by_name.get(server_name)
        if s is None:
            continue
        args = fill(c["arguments"])
        tid = f"toolu_fake_{turn_no}_{i}"
        out({"type": "assistant", "message": {"id": f"msg_fake_{turn_no}_{i}", "role": "assistant", "model": ANSWER_MODEL,
             "content": [{"type": "tool_use", "id": tid, "name": f"mcp__{server_name}__{c['name']}", "input": args}]},
             "parent_tool_use_id": None, "session_id": "fake"})
        r = s.request("tools/call", {"name": c["name"], "arguments": args, "_meta": {"claudecode/toolUseId": tid}})
        res = r.get("result") or {}
        text = "".join(x.get("text", "") for x in res.get("content", []))
        log_mcp({"name": c["name"], "text": text, "isError": bool(res.get("isError"))})
        if c["name"] == "session_spawn" and not res.get("isError"):
            m = UUID_RE.search(text)
            SPAWNED[0] = m.group(0) if m else None
        out({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": tid,
             "content": res.get("content", []), "is_error": bool(res.get("isError"))}]}, "parent_tool_use_id": None, "session_id": "fake"})
        time.sleep(DELAY)


def mcp_calls(servers, turn_no, env="PORCHR_FAKE_MCP_CALLS"):
    call_tools(servers, turn_no, json.loads(os.environ.get(env) or "[]"))


def proc_generation():
    """이 폴더에서 이 프로세스가 몇째로 떴나 (각본 폴더에 `<폴더 이름>.proc.<k>`를 처음 만든 k). 각본 폴더가 없으면 None"""
    d = os.environ.get("PORCHR_FAKE_SCRIPT_DIR")
    if not d:
        return None
    for k in range(1000):
        try:
            os.close(os.open(os.path.join(d, f"{CWD_NAME}.proc.{k}"), os.O_CREAT | os.O_EXCL | os.O_WRONLY))
            return k
        except FileExistsError:
            continue
    return None


GENERATION = [None]


def script_turn(n):
    """PORCHR_FAKE_SCRIPT_DIR의 `<폴더 이름>.g<k>.<n>.json`, 없으면 `<폴더 이름>.<n>.json` (둘 다 없으면 None)"""
    d = os.environ.get("PORCHR_FAKE_SCRIPT_DIR")
    if not d:
        return None
    names = [f"{CWD_NAME}.{n}.json"]
    if GENERATION[0] is not None:
        names.insert(0, f"{CWD_NAME}.g{GENERATION[0]}.{n}.json")
    for name in names:
        try:
            with open(os.path.join(d, name), encoding="utf-8") as f:
                return json.load(f)
        except OSError:
            continue
    return None


def play_script(servers, n, script):
    """각본의 한 턴: 도구 호출 → 기다림 → 마지막 글 → result"""
    call_tools(servers, 200 + n, script.get("calls", []))
    time.sleep(float(script.get("sleep", 0)))
    for line in script.get("lines", []):
        out({**line, "session_id": line.get("session_id", "fake")})
    if "tasks" in script:
        set_tasks(script["tasks"])
    script_reply(f"msg_script_{n}", script.get("reply", ""))
    later = script.get("later")
    if later is not None:
        time.sleep(float(later.get("delay", 0.5)))
        set_tasks([])
        time.sleep(float(later.get("gap", 0)))
        script_reply(f"msg_script_{n}_later", later.get("reply", ""))


def set_tasks(descriptions):
    """백그라운드 작업 목록을 통째로 바꾼다 (Claude Code `background_tasks_changed`)"""
    tasks = [{"task_id": f"fake-task-{i}", "task_type": "local_bash", "description": d} for i, d in enumerate(descriptions)]
    out({"type": "system", "subtype": "background_tasks_changed", "tasks": tasks, "uuid": str(uuid.uuid4()), "session_id": "fake"})


def script_reply(message_id, reply):
    """각본의 마지막 글과 턴 끝"""
    if reply:
        out({"type": "assistant", "message": {"id": message_id, "role": "assistant", "model": ANSWER_MODEL,
             "content": [{"type": "text", "text": reply}]}, "parent_tool_use_id": None, "session_id": "fake"})
    out(usage_event())
    out({"type": "result", "subtype": "success", "is_error": False, "duration_ms": 1, "num_turns": 1, "result": reply,
         "stop_reason": "end_turn", "session_id": "fake", "total_cost_usd": 0, "usage": {"input_tokens": 0, "output_tokens": 0}})


# 로그인하지 않은 claude의 initialize 답 models[] (Claude Code 2.1.335: 별칭 5개)
MODELS_LOGGED_OUT = [{"value": v, "displayName": v.capitalize()} for v in ("default", "opus", "fable", "sonnet", "haiku")]


def logged_out():
    p = os.environ.get("PORCHR_FAKE_LOGGED_OUT_FILE")
    return bool(p) and os.path.exists(p)


def with_login(r):
    """로그인 상태에 맞춘 initialize 답 (로그아웃이면 계정·목록이 진짜처럼 줄어든다, 로그인이면 PORCHR_FAKE_EXTRA_MODEL을 더한다)"""
    r = dict(r)
    if logged_out():
        r["account"] = {"tokenSource": "none", "apiProvider": "firstParty"}
        r["models"] = MODELS_LOGGED_OUT
    elif os.environ.get("PORCHR_FAKE_EXTRA_MODEL"):
        extra = os.environ["PORCHR_FAKE_EXTRA_MODEL"]
        r["models"] = list(r.get("models") or []) + [{"value": extra, "resolvedModel": extra, "displayName": extra}]
    return r


def initialize_response(fixture):
    """녹화된 initialize 답 (로그인 상태에 맞춘다). 없으면 빈 목록"""
    return with_login(recorded_initialize(fixture))


def recorded_initialize(fixture):
    path = os.path.join(os.path.dirname(fixture), "control_initialize.jsonl")
    try:
        with open(path, encoding="utf-8") as f:
            for line in f:
                m = json.loads(line).get("msg") or {}
                r = (m.get("response") or {}).get("response")
                if m.get("type") == "control_response" and isinstance(r, dict) and "commands" in r:
                    email = os.environ.get("PORCHR_FAKE_ACCOUNT_EMAIL")
                    if email and isinstance(r.get("account"), dict):
                        r["account"]["email"] = email
                    r.setdefault("models", MODELS_DEFAULT)
                    return r
    except OSError:
        pass
    return {"commands": [], "models": MODELS_DEFAULT}


def fake_login():
    """`claude auth login [인자…]` 흉내 (porchr login): 받은 인자를 한 줄 쓰고, 터미널에서 한 줄을 읽는다. 그 줄이 fail이면 1로 끝난다.
    raw면 터미널을 raw 모드로 둔 채 0으로 끝난다 (끊긴 전체 화면 프롬프트처럼, 띄운 쪽이 모드를 되돌리나 볼 때)"""
    print("FAKE-LOGIN " + json.dumps(sys.argv[3:], ensure_ascii=False), flush=True)
    line = sys.stdin.readline().strip()
    if line == "fail":
        print("Login failed.", file=sys.stderr, flush=True)
        sys.exit(1)
    if line == "term":
        os.kill(os.getpid(), signal.SIGTERM)
    if line == "int":
        # 파이썬의 SIGINT 처리기(KeyboardInterrupt)가 아니라 신호로 죽게
        signal.signal(signal.SIGINT, signal.SIG_DFL)
        os.kill(os.getpid(), signal.SIGINT)
    if line == "raw":
        import tty
        tty.setraw(sys.stdin.fileno())
        print("Left raw.", end="\r\n", flush=True)
        sys.exit(0)
    print("Login successful.", flush=True)
    p = os.environ.get("PORCHR_FAKE_LOGGED_OUT_FILE")
    if p and os.path.exists(p):
        os.remove(p)
    sys.exit(0)


def is_probe():
    a = sys.argv[1:]
    return a[:1] == ["--version"] or a[:2] == ["auth", "status"] or ("--strict-mcp-config" in a and "--session-id" not in a and "--resume" not in a)


def probe_main():
    """확인 실행: --version, auth status --json, 목록 받는 실행 (initialize에만 답한다)"""
    a = sys.argv[1:]
    log = os.environ.get("PORCHR_FAKE_PROBE_LOG")
    if log:
        leaked = sorted(k for k in os.environ if k.startswith(BLOCKED_PREFIXES) or k in BLOCKED_KEYS)
        with open(log, "a", encoding="utf-8") as f:
            f.write(json.dumps({"argv": a, "dir": os.getcwd(), "leaked": leaked}, ensure_ascii=False) + "\n")
    if a[:1] == ["--version"]:
        print(os.environ.get("PORCHR_FAKE_VERSION", "2.1.999") + " (Claude Code)", flush=True)
        sys.exit(0)
    if a[:2] == ["auth", "status"]:
        out = logged_out()
        v = {"loggedIn": not out, "authMethod": "none" if out else "claude.ai", "apiProvider": "firstParty"}
        if not out:
            v["email"] = "fake@example.com"
        print(json.dumps(v, indent=2), flush=True)
        sys.exit(1 if out else 0)
    for line in sys.stdin:
        try:
            m = json.loads(line)
        except json.JSONDecodeError:
            continue
        if m.get("type") == "control_request" and (m.get("request") or {}).get("subtype") == "initialize":
            r = initialize_response(os.environ.get("PORCHR_FAKE_FIXTURE", ""))
            sys.stdout.write(json.dumps({"type": "control_response", "response": {"subtype": "success", "request_id": m.get("request_id"), "response": r}}) + "\n")
            sys.stdout.flush()
    sys.exit(0)


def main():
    if is_probe():
        probe_main()
    log_start()
    if sys.argv[1:3] == ["auth", "login"]:
        fake_login()
    exit_if_no_conversation()
    resume_mode()
    write_pid_file()
    GENERATION[0] = proc_generation()
    if os.environ.get("PORCHR_FAKE_ODD_LINES"):
        sys.stdout.flush()
        sys.stdout.buffer.write(b'\xff\xfe broken\n\n{"type":"x_crlf"}\r\n')
        sys.stdout.buffer.flush()
        sys.stderr.buffer.write(b"\xc3\n")
        sys.stderr.buffer.flush()
    if os.environ.get("PORCHR_FAKE_STDERR"):
        sys.stderr.write(os.environ["PORCHR_FAKE_STDERR"] + "\n")
        sys.stderr.flush()
    fixture = os.environ["PORCHR_FAKE_FIXTURE"]
    turns = load_turns(fixture)
    servers = start_mcp()
    threading.Thread(target=stdin_reader, daemon=True).start()
    effort = [arg_of("--effort") or os.environ.get("PORCHR_FAKE_EFFORT", "high")]
    limit = json.loads(os.environ.get("PORCHR_FAKE_LIMIT") or "null")
    CTX.update(fixture=fixture, servers=servers, effort=effort, limit=limit)
    if arg_of("--model"):
        CUR_MODEL[0] = resolve_model(arg_of("--model")) or arg_of("--model")
    # 다른 곳에서 붙인 이름: --resume으로 뜨면 턴 없이 알린다 (진짜처럼)
    name_dir = os.environ.get("PORCHR_FAKE_NAME_DIR")
    if name_dir and "--resume" in sys.argv:
        try:
            with open(os.path.join(name_dir, SESSION[0] + ".name"), encoding="utf-8") as f:
                NAME[0] = f.read()
            out({"type": "system", "subtype": "session_title_changed", "title": NAME[0], "uuid": str(uuid.uuid4()), "session_id": "fake"})
        except OSError:
            pass
    limits_left = [limit.get("times", 0) if limit else 0]
    k = 0
    n = 0
    after_clear = False
    while True:
        m = inbox.get()
        if m is None:
            return
        text, images = user_parts((m.get("message") or {}).get("content", "")) if m.get("type") == "user" else ("", [])
        script = None
        if m.get("type") == "user":
            log_line("PORCHR_FAKE_PROMPT_LOG", {"text": text, **({"images": images} if images else {})})
            # 진짜는 첫 글이 /clear면 그 대화를 남기지 않는다 (/clear 뒤 새 대화는 다음 글부터)
            if text.split()[:1] not in (["/clear"], ["/reset"], ["/new"]):
                record_prompt(text)
            script = script_turn(n)
            n += 1
            once = (limit or {}).get("once_file")
            if limits_left[0] > 0 and not (once and os.path.exists(once)):
                limits_left[0] -= 1
                limit_turn(m, limit)
                if once:
                    open(once, "w").close()
                if limit.get("exit"):
                    sys.stdout.flush()
                    os._exit(0)
                if limit.get("self_turn"):
                    self_turn(limit["self_turn"])
                continue
        if script is not None:
            echo_user(m)
            play_script(servers, n - 1, script)
        elif text.split()[:1] in (["/clear"], ["/reset"], ["/new"]):
            clear_conversation(m)
            after_clear = True
        elif m.get("type") == "user" and text.startswith("/rename "):
            name = text[len("/rename "):].strip()
            set_name(name)
            out({"type": "assistant", "message": {"id": "fake-rename", "role": "assistant", "content": [{"type": "text", "text": f"Session renamed to: {name}"}]}})
            out({"type": "result", "subtype": "success", "is_error": False, "num_turns": 0, "result": f"Session renamed to: {name}"})
        elif m.get("type") == "user" and text.startswith("/model "):
            name = text.split()[1]
            resolved = resolve_model(name)
            if resolved:
                CUR_MODEL[0] = resolved
            said = f"Set model to {resolved}" if resolved else f"Model '{name}' not found"
            out({"type": "assistant", "message": {"id": "fake-model", "role": "assistant", "content": [{"type": "text", "text": said}]}})
            out({"type": "result", "subtype": "success", "is_error": False, "num_turns": 0, "result": said})
        elif m.get("type") == "user" and text.startswith("/effort "):
            effort[0] = text.split()[1]
            out({"type": "assistant", "message": {"id": "fake-effort", "role": "assistant", "content": [{"type": "text", "text": f"Set effort level to {effort[0]} (this session only)"}]}})
            out({"type": "result", "subtype": "success", "is_error": False, "num_turns": 0, "result": f"Set effort level to {effort[0]} (this session only)"})
        elif m.get("type") == "user":
            if k >= len(turns):
                out({"type": "result", "subtype": "error_during_execution", "is_error": True,
                     "result": "가짜 claude: 녹화에 턴이 더 없다"})
                continue
            if not any(x is ECHO_HERE for x in turns[k]):
                echo_user(m)
            if k == 0:
                mcp_calls(servers, k)
            if after_clear:
                after_clear = False
                mcp_calls(servers, 100 + k, "PORCHR_FAKE_MCP_CALLS_AFTER_CLEAR")
            if not play(turns[k], m):
                return
            k += 1
            sug = os.environ.get("PORCHR_FAKE_SUGGESTION")
            if sug and "--prompt-suggestions" in sys.argv:
                out({"type": "prompt_suggestion", "suggestion": sug, "uuid": "fake", "session_id": "fake"})
            if k == 1 and os.environ.get("PORCHR_FAKE_PEER"):
                time.sleep(0.3)
                peer_turn(json.loads(os.environ["PORCHR_FAKE_PEER"]))
        elif is_interrupt(m):
            out({"type": "control_response",
                 "response": {"subtype": "success", "request_id": m.get("request_id"), "response": {"still_queued": []}}})
        else:
            control(m)

try:
    main()
finally:
    # 입력이 닫혀 끝날 때만 늦춘다 (기록이 없어 바로 끝나는 --resume, 한도 뒤 끝내기는 그대로)
    if STDIN_CLOSED[0] and os.environ.get("PORCHR_FAKE_EXIT_DELAY"):
        sys.stdout.flush()
        time.sleep(float(os.environ["PORCHR_FAKE_EXIT_DELAY"]))
    remove_pid_file()
