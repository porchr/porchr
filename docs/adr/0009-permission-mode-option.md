# 0009. 권한 모드: 기본은 CLI 설정을 따르고, 사용자가 켰을 때만 porchr가 넘긴다

- 상태: **확정** (2026-10-31 사용자 확인. ADR-0002의 "권한 모드는 인자로 바꾸지 않는다"를 대체한다). **예외: porchr 자기 보드 도구는 묻지 않는다 (0020, 2026-11-04)**

## 맥락
- Orca는 기본으로 권한 우회 플래그를 붙인다 (계획 4장). herdr는 붙이지 않는다 (소스에 `dangerously-skip-permissions`, `bypassPermissions`가 없다, 2026-10-31 확인)
- 이 도구들에 익숙한 사용자는 확인 없이 도는 쪽을 편하게 여길 수 있다 (사용자 의견)
- 반면 porchr는 오케스트레이션이라, 한 에이전트가 읽은 내용 속의 프롬프트 인젝션이 다른 에이전트의 명령 실행까지 관문 없이 이어질 수 있다. UI를 꺼도 에이전트가 돌아서(ADR-0001) 아무도 안 볼 때가 많다
- 계획 8장 원칙: 기본값은 안전 쪽, 속도와 힘은 설정으로 켠다

## 결정
- **기본은 넘기지 않는다.** 그러면 Claude settings.json(전역·프로젝트)이 정한다. 이 Mac은 전역이 `auto`라서 porchr 세션도 auto로 돈다
- **사용자가 켰을 때만 `--permission-mode`를 넘긴다.** 정하는 순서:
  1. 세션 옵션: `porchr new --permission-mode <값>` (RPC `session.create`의 `permission_mode`)
  2. porchr 설정: `~/.config/porchr/config.toml`의 `[claude] default_permission_mode`
  3. 없음 → CLI 자기 설정
- 값은 claude가 받는 것만: `acceptEdits`, `auto`, `bypassPermissions`, `manual`, `dontAsk`, `plan` (Claude Code 2.1.316 `--help`). 모르는 값과 설정 파일의 오타는 오류로 거절한다
- 정한 값은 세션 메타에 저장한다. 이어가기로 다시 띄울 때도 같은 값을 쓴다
- 권한 모드는 늘 보인다: `porchr ls`의 `권한모드=`, 상태 이벤트. `bypassPermissions`는 "(확인 없이 실행한다)"를 붙여 보여 준다
- 코어는 설정 파일을 읽기만 하고 만들지 않는다 (`~/.config`는 dotfiles가 관리한다)

## 근거
- herdr 방식(사용자 설정 그대로)이 기본이라, 이미 settings.json에 원하는 모드를 넣은 사용자는 따로 할 일이 없다
- Orca처럼 쓰고 싶은 사용자는 설정 한 줄로 켠다
- 기본값이 우회가 아니므로, 공개한 뒤 다른 사람 컴퓨터에서 의도하지 않게 확인 없이 도는 일이 없다

## 버린 대안
- 기본으로 우회(Orca 방식): 위 맥락의 위험 때문에 버렸다
- 기본으로 auto: 플랜이나 버전에 따라 쓸 수 없을 수 있고 **[미확인]**, 사용자 설정을 덮어쓰게 된다
- 인자를 아예 안 넘기기(ADR-0002 원래 결정): 세션마다 다르게 돌리고 싶을 때 settings.json을 고쳐야 한다

## 결과 (2026-10-31 확인)
- 가짜 claude 시험: 세션 옵션 > 설정 > 없음 순서, 모르는 값·오타 거절, 이어가기도 같은 모드 (`p0/tests/e2e_fake.sh`)
- 실제 claude: `manual`을 넘기면 `init`에 `default`로 나온다 (CLI의 manual = settings.json의 default). `bypassPermissions`는 다른 플래그 없이 켜졌다. 이 Mac은 settings.json에 `skipDangerousModePermissionPrompt: true`가 있어서, 다른 사용자도 그런지는 **[미확인]**
- 어느 모드든 권한 응답 통로(2단계)는 필요하다. auto도 위험한 동작은 묻고, 질문(`AskUserQuestion`)과 계획 승인(`ExitPlanMode`)도 같은 통로로 온다

## 다시 볼 때
- claude의 권한 모드 이름이 바뀌면 (목록을 `--help`에서 다시 읽는다)
- 다른 에이전트(Grok, Codex)를 붙일 때: 에이전트마다 모드 이름이 달라서 설정을 `[claude]`, `[grok]`처럼 나눠 두었다
