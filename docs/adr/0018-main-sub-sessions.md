# 0018. main·sub 세션 (임시 정의)

- 상태: **확정** (2026-11-11 사용자 결정 "추천대로 확정해줘". 2026-11-04부터 임시 정의였다). 구현은 로드맵 P4-1 (`p4-orchestration.md` 6-1, **2026-11-11 끝**: 아래 "추가 (2026-11-11, 로드맵 P4-1 구현)"). 바깥이 기대는 규칙은 [0035](0035-session-orchestration.md) 결정 1에도 적었다. 아래 "추가 (2026-11-11)"

## 맥락
- 사용자가 세션 트리를 "경로 > main > sub"로 묶고, "지금 main만 보기"를 두고 싶어 한다 (`todolist.md`)
- 에이전트가 에이전트를 부르는 오케스트레이션은 P4 조율 층이다 (ADR-0010, `env-overhaul-plan.md` 11장). 트리와 오케스트레이션이 같은 정의를 써야 나중에 뒤집지 않는다
- 지금 코어의 `SessionInfo`에는 세션 종류나 부모 필드가 없다 [조사]

## 결정
- **sub = 다른 porchr 세션을 부모로 가진 porchr 세션. main = 부모가 없는 세션**
  - sub가 생기는 길: ① 사용자가 지금 세션에서 "sub 세션 만들기" (오케스트레이션 없이도 된다) ② 에이전트가 코어의 MCP 도구로 (P4)
  - Claude Code 안의 서브에이전트(`Agent`·Task 도구)는 porchr 세션이 아니다 → sub가 아니다. 지금처럼 main 대화 안의 도구 블록으로 보인다
- **규칙**
  1. **깊이는 한 단계: main만 sub를 만든다** (sub는 sub를 만들지 못한다)
  2. **sub의 폴더는 main의 폴더와 그 아래 폴더만** (k8s에서 owner와 dependent가 같은 namespace여야 하는 것과 같은 뜻)
  3. **main을 지울 때 두 가지:** 같이 지우기(기본) / main만 지우기 (sub는 부모 표시를 지우고 main으로 올린다: k8s의 orphan, Temporal의 Abandon)
  4. **트리에서 main 줄의 Enter는 main 세션으로 간다** (사용자 결정, 2026-11-04). Enter는 트리 어디서나 "그 세션 열기"이고, 세션이 아닌 폴더 줄만 Enter로 접는다. **모든 블록 줄(폴더, main)에 `h` 접기·`l` 펴기** (사용자 요청), `za`도 접기·펴기. `h`·`l`의 자세한 동작 [추천]: `h`는 블록 줄이면 접고, 이미 접혔거나 블록 안의 줄이면 그 블록 줄로 올라가 접는다. `l`은 접힌 블록 줄이면 펴고, 펼친 블록 줄이면 첫 자식 줄로 간다. 세션 줄의 `l`은 아무것도 하지 않는다 (열기는 Enter). neo-tree·nvim-tree와 같다
- **데이터 (구현할 때):** 세션 정보에 선택 필드 `parentSessionId`, 만들 때 `session.create`의 선택 인자. 더하기만 한 변경이라 프로토콜 버전은 그대로다 (ADR-0012). 깊이·폴더 규칙은 코어가 검사한다. 부모 id 하나로 두고 "sub인가" 같은 참·거짓 필드는 두지 않는다: 나중에 깊이를 설정값으로 열 수 있게 (Claude Code가 `CLAUDE_CODE_MAX_SUBAGENT_SPAWN_DEPTH`로 하는 것처럼)

## 근거 (다른 오케스트레이션 도구 조사, 2026-11-04)

| 도구 | 자식이 자식을 만드나 | 부모를 지우거나 끝내면 |
|---|---|---|
| Node.js cluster | 안 된다. `cluster.fork()`는 primary 프로세스에서만 부른다 | |
| Kubernetes | 된다 (Deployment → ReplicaSet → Pod, ownerReferences). owner와 dependent는 같은 namespace여야 한다 (cross-namespace는 막혀 있다) | 고른다: background(기본, 부모 먼저 지우고 자식은 뒤에서) / foreground(자식 먼저) / orphan(자식은 남는다) |
| Erlang/OTP | 된다 (supervisor 아래 supervisor = supervision tree) | supervisor가 끝나면 자식을 시작한 반대 순서로 끝낸다 |
| Temporal | 된다 (child workflow) | 자식마다 고른다: Terminate(기본) / Request Cancel / Abandon |
| Unix 프로세스 | 된다 (아무 프로세스나 fork) | 기본은 자식이 남는다 (init 아래로 옮겨진다) |
| Claude Code 서브에이전트 | 예전에는 안 됐다. 지금은 된다: 기본 main 아래 세 단계까지, `CLAUDE_CODE_MAX_SUBAGENT_SPAWN_DEPTH`로 바꾸고 1이면 끈다 | |

- 범용 오케스트레이터(k8s, Erlang, Temporal)는 깊이를 막지 않는 대신 지울 때 정책을 둔다. 일을 나눠 맡기는 단순한 구조(Node cluster, 예전 Claude Code)는 한 단계만 둔다. 에이전트 도구는 "깊이는 설정값, 기본은 작게"로 가고 있다 (Claude Code)
- 1번(한 단계)은 사용자 선택이다. 사용자 근거: sub에 또 sub가 필요하다면 main이 일을 잘못 나눈 것이다. 또 sub 세션 안의 에이전트는 (지금 대부분의 LLM 에이전트처럼) 자기 서브에이전트를 부를 수 있다. 가장 단순하고 트리가 세 단계(경로 > main > sub)로 끝난다. 데이터를 부모 id 하나로 두면 나중에 열기 쉽다
- **main이 main을 부르는 것은 깊이가 아니라 다른 관계다 (2026-11-04 논의):** 일이 너무 커서 main 하나의 맥락이 넘치면, 단계(요청 파악 → 분석 → 리서치 → 방향 검토 → 오케스트레이션 계획 → 작업)마다 새 main이 앞 단계의 최종 보고만 받아 새 맥락으로 시작하는 "흐름(이어받기)"이 필요하다. 이것은 부모-자식(위임, 결과가 부모에게 돌아온다)이 아니라 앞뒤(넘기기, 앞 단계는 끝난다)다. Temporal의 Continue-As-New(새 기록으로 다시 시작하고 상태만 넘긴다)와 같은 뜻이다. 그래서 1번(깊이 한 단계)과 부딪히지 않는다. 설계는 `p4-flow.md`에서 따로 한다 (처음에는 묶음 폴더 `todolist.md`에 두었다가 2026-11-04에 옮겼다)
- 2번은 k8s namespace 규칙과 같은 뜻이다: 트리에서 sub를 main의 경로 아래에 그릴 수 있다
- 3번의 두 가지는 k8s(background·orphan)와 Temporal(Terminate·Abandon)에 다 있다. 두 도구 모두 기본은 "같이"다

## 버린 대안
- **깊이 제한 없이 열기 (k8s·Erlang식):** 트리 깊이가 정해지지 않고, 지우기·보기 규칙이 커진다. 쓸 일이 생기면 설정으로 연다
- **sub를 다른 폴더에도 허용:** 트리에서 sub를 어느 경로 아래 그릴지 애매해진다

## 결과
- 트리 계층(경로 > main > sub)과 "지금 main만 보기"를 이 정의 위에서 만든다
- 오케스트레이션(P4)의 "세션 띄우기" 도구는 부르는 세션을 부모로 sub를 만든다. sub인 세션은 이 도구를 쓰지 못한다 (1번)
- 지우기 확인 창에 "같이 / main만"이 생긴다

## 추가 (2026-11-08, 로드맵 T-1)
- 4번의 `h`·`l`·`za`를 지금 있는 폴더 블록에 먼저 넣었다 (`tree.collapse`·`tree.expand`·`tree.fold`, 추천 동작 그대로). 폴더는 맨 위 단계라 접힌 폴더 줄의 `h`는 아무것도 하지 않는다. main 줄은 P4에 같은 동작으로 붙인다

## 추가 (2026-11-11): 확정
- **이 정의를 그대로 확정한다** (P4를 시작하며 다시 확인했다, `p4-orchestration.md` 4장 Q4): sub = 부모가 있는 porchr 세션, 깊이 한 단계, sub의 폴더는 main의 폴더와 그 아래, 지우기는 같이(기본) / main만, 데이터는 `parentSessionId` 하나
- 더한 것 (ADR-0035): sub는 부모의 권한 모드를 이어받는다 (더 느슨하게 띄울 수 없다). 에이전트가 sub를 만드는 도구는 main에만 내놓는다. 같이 도는 sub는 main 하나에 4개까지 (설정)
- **바뀐 것: sub의 보드.** ADR-0020의 "sub 세션은 main의 보드에 같이 쓴다" 대신 sub도 자기 보드를 갖고, 부모가 골라 가져온다 (ADR-0035 결정 7)
- Claude Code가 worktree를 만드는 자리(`.claude/worktrees/…`)는 main 폴더 아래라 규칙 2에 맞는다 [조사, 2.1.322]
- `/clear`로 갈린 새 세션(ADR-0033)은 앞 세션의 부모를 이어받는다 [추천, 구현 때 굳힌다]
- "main이 main을 부르는" 앞뒤 관계(흐름)는 ADR-0036

## 추가 (2026-11-11, 로드맵 P4-1 구현)
- 이 정의대로 코어·CLI·porchr-ui·porchr-nvim에 넣었다. 이름과 작은 결정은 `p4-orchestration.md` 6-1 "결과·작은 결정" 1~23
- 데이터: `session.json`·`SessionInfo`의 `parentSessionId`, `session.create`의 `parentSessionId`, `session.delete`의 `children`(`with` 기본 · `orphan`)과 결과의 `deletedSubs`·`promotedSubs`, 오류 `BAD_PARENT`. 모두 더하기만 (프로토콜·형식 번호 그대로)
- 규칙 1·2는 코어가 만들 때 본다. 부모와 다른 권한 모드도 거절한다 (ADR-0035 결정 1). 코어가 뜰 때 부모가 없거나 sub인 세션은 main으로 올린다
- 규칙 3: 같이(main과 sub를 한 번에 목록에서 빼고 sub 먼저, 하나라도 못 옮기면 멈추고 남은 것을 되돌린다) / main만(sub의 부모를 지운다). 확인 창은 sub가 딸린 main일 때 `y` 같이 · `m` main만
- 규칙 4: main 줄의 Enter는 그 세션, `h` `l` `za`는 추천 동작 그대로 (sub 줄의 `h`는 그 main으로 올라가 접는다)
- `/clear` 새 세션은 앞 세션의 부모를 이어받는다 (그 main을 지우는 중이면 main). "추가 (2026-11-11)"의 추천을 굳혔다
- "지금 main만 보기"는 `tree.scope_main`(porchr-nvim·내장 `M`), sub 만들기는 `session.new_sub`(`Space fs`)·`tree.new_sub`(트리 `s`)

## 다시 볼 때
- 트리 계층이나 오케스트레이션(P4)을 구현할 때 (이 임시 정의를 확정한다). **오케스트레이션과 흐름은 P4에서 하고, P4를 시작할 때 이 정의를 확인하는 것부터 다시 한다** (사용자 결정, 2026-11-04)
- sub가 sub를 만들어야 하는 쓸 일이 생길 때 (깊이를 설정값으로)

## 출처
- Node.js cluster: [Deno Node API 문서 `cluster.fork`](https://docs.deno.com/api/node/cluster/~/Cluster.fork)
- Kubernetes: [Owners and Dependents](https://kubernetes.io/docs/concepts/overview/working-with-objects/owners-dependents/), [Garbage Collection](https://kubernetes.io/docs/concepts/architecture/garbage-collection/), [Use Cascading Deletion](https://www.kubernetes.io/docs/tasks/administer-cluster/use-cascading-deletion/)
- Erlang/OTP: [supervisor](https://www.erlang.org/docs/19/man/supervisor.html)
- Temporal: [Parent Close Policy](https://docs.temporal.io/parent-close-policy), [Continue-As-New](https://docs.temporal.io/workflow-execution/continue-as-new)
- Claude Code: [Subagents](https://code.claude.com/docs/en/sub-agents) ("Let subagents spawn their own subagents")

## 추가 (2026-11-18): porchr 저장소로 옮김
- 공개될 코드 주석(`porchr-proto`·`porchr-core`)과 [0020](0020-context-board.md)이 이 기록의 규칙 번호와 "추가 (2026-11-11)"을 가리켜서 이 저장소로 옮겼다. 비공개 설계 문서를 가리키던 링크는 이름 글만 남겼다
- 제목의 "(임시 정의)"와 "다시 볼 때"의 첫 줄은 2026-11-04 때의 글이다. 이 정의는 "추가 (2026-11-11): 확정"으로 확정됐고 그대로 구현됐다 ("추가 (2026-11-11, 로드맵 P4-1 구현)")
