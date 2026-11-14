# 0037. 사용량 한도로 멈춘 세션을 한도가 풀리면 porchr가 이어 간다 (Claude Code 따라가기)

- 상태: **확정** (2026-11-13 사용자 결정 "B로 갈게", 일은 [porchr#1](https://github.com/cocozzang/porchr/issues/1)). 구현 2026-11-14 (로드맵 P4-4b). [0023](0023-agent-io-as-is.md)(입력에 더한 것은 기록과 README로)을 따른다

## 맥락
- porchr는 claude를 `claude -p`로 띄운다. 세션이 구독 사용량 한도(5시간 등)에 걸리면 그 턴은 한도 안내 글과 함께 오류로 끝나고, 한도가 풀린 뒤에는 사용자가 손으로 이어 가라는 글을 보내야 했다 (실제 사례: 2026-11-11 porchr 세션 하나가 20:16에 걸리고 20:50에 풀렸는데 사용자가 21:11에 손으로 이어 갔다)
- **Claude Code가 하는 것 [조사, 2.1.322 실행 파일·문서·사용자 터미널 기록]:** 2.1.234부터 터미널 세션(claude.ai 구독)은 기본으로 기다렸다가 혼자 이어 간다. 마지막 글을 다시 보내지 않고 새 글 `Your claude.ai usage limit has reset. Continue the task you were working on when the limit was reached; do not repeat work that is already complete.`를 보낸다. 규칙: 잇달아 세 번까지(사용자가 글을 보내면 다시 센다), 24시간 넘게 남은 한도는 기다리지 않는다, Esc로 취소, 사용자가 글을 보내면 그 글을 보낸다, 세션을 끄면 다시 열 때 되살리지 않는다, 30분 넘게 잠들었다 깨면 Enter를 기다린다, 권한 요청은 그대로 사람에게. 설정 `autoContinueAtUsageLimit` 기본 켬, 프로젝트·local 설정 파일은 끄기만 한다
- **그런데 "Background sessions and `-p` runs: the menu row isn't available"**: `-p`에는 이것이 없고 stream-json 제어 요청에도 켜는 것이 없다. Claude API에도 한도가 풀릴 때까지 잡아 두거나 이어 주는 것이 없다: 이어 가기는 새 사용자 글로 새 턴을 여는 것이다

## 결정
1. **사용량 한도로 끝난 턴은 한도가 풀리면 porchr가 이어 간다.** 어댑터가 턴 끝 앞에 "이 턴은 한도로 끝났다"(풀리는 시각, 한도 종류)를 코어에 알리고, 코어가 그 턴 끝 뒤에 기다렸다가 어댑터가 준 글로 턴을 연다. Claude는 위의 Claude Code 글 그대로 (보낸 이 `porchr`)
2. **규칙은 Claude Code를 따른다:** 잇달아 세 번까지(사용자 글이면 다시 센다), 24시간 넘게 남은 한도는 기다리지 않는다, 다른 글(사용자 글·우편함 글)이 먼저 가면 기다리기를 그만둔다, 취소는 턴 멈추기와 같은 요청(`session.cancel`: porchr-ui 턴 멈추기 키, `porchr cancel`)과 프로세스 닫기(`session.close`), 코어가 다시 뜨면 기다리기를 되살리지 않는다, 이어 갈 시각보다 30분 넘게 늦게 깨면 이어 가지 않는다, 이어 간 턴의 권한 요청은 그대로 사람에게. 한도가 풀린 뒤 1분 있다가 보낸다
3. **켜고 끄기:** porchr 설정 `[claude] auto_continue_at_usage_limit` > Claude Code 자기 설정 `autoContinueAtUsageLimit`(porchr가 이미 묻는 `get_settings` 답의 설정 파일들. 어느 곳이든 `false`면 끔: Claude Code도 프로젝트 파일은 끄기만 한다) > 켬 (Claude Code 기본값). porchr는 Claude 설정 파일을 읽기만 한다 (PHILOSOPHY 9번)
4. **기록 ([PHILOSOPHY](../../PHILOSOPHY.ko.md) 3번):** 새 이벤트 `auto_continue` — 기다리기(`waiting`: 풀리는 시각·이어 갈 시각·몇 번째), 이어 갔다(`continued`: 보낸 글 그대로, 그 턴은 사용자 글 대신 이것으로 연다), 그만둠(`stopped`: 까닭). 원본 `in` 줄은 `by: porchr`. README "porchr가 claude에 더하는 것"·"porchr가 기록에 더하는 것" 표
5. **화면은 알림 줄만:** porchr-ui는 `auto_continue`를 대화의 흐린 한 줄로 그린다. porchr가 보낸 글 자체는 사용자 글처럼 그리지 않는다
6. Claude Code 저장소에 요청하지 않는다. 기다리기는 벽시계로 잰다 (잠든 동안 멈추는 시계로 재면 깨어난 뒤 한참 늦는다)

## 근거
- 사용자가 고른 것은 B(자동으로)다. 에이전트는 A(알리기 + 키 하나로 이어 가기)를 추천했다: `-p`에서 Claude Code가 내놓지 않는 것을 호스트가 채우는 일이라서. 그래도 이것은 사용자가 Claude Code 터미널에서 이미 쓰는 동작을 porchr에서도 같게 하는 것이고, 끄는 길(두 설정)과 보이는 길(이벤트·원본·화면 줄)이 있다
- 이어 갈 글을 porchr가 새로 쓰지 않고 그 CLI의 글을 그대로 쓴다: 모델이 받는 것이 터미널과 같다
- 판단(한도로 끝났나, 무엇을 보내나)은 어댑터, 기다리기·규칙·기록은 코어: 다른 CLI 어댑터도 같은 코어 규칙을 쓴다

## 버린 대안
- **A 알리기 + 키:** 사람이 자리에 없으면 그대로 멈춘다 (사용자 결정으로 버림)
- **A' 사람이 거는 기다림:** 한도마다 사람이 걸어야 한다
- **마지막 사용자 글 다시 보내기:** 한 일을 되풀이할 수 있다 (Claude Code도 하지 않는다)
- **이어 가는 글을 사용자 글로 그리기:** 사용자가 쓰지 않은 글이 사용자 글처럼 보인다

## 결과
- 한도에 걸린 긴 일이 한도가 풀리면 사람 없이 이어진다. 걸린 때·이어 간 때·그만둔 까닭이 기록과 화면에 남는다
- 비용: 코어에 세션마다 기다리는 스레드 하나(한도에 걸린 동안만), 프로토콜 이벤트 하나. 실제 한도는 일부러 낼 수 없어 가짜 claude로 시험하고, 실제로 걸렸을 때 확인한다
- 놓치는 것: Claude Code의 "다른 모델 계열 한도는 혼자 시작하지 않는다"는 따로 가르지 않는다 (porchr는 한도로 끝난 그 턴의 모델로 이어 간다)

## 다시 볼 때
- 제공사가 `-p`의 호스트 자동 이어 가기에 반대하면 정책·코드를 바로 고친다
- Claude Code가 stream-json에 자동 이어 가기를 내놓으면 porchr의 기다리기를 빼고 그것을 켠다
