//! Claude Code 확인 (`AgentCheck`): 판, 로그인, 세션 없이 모델 목록. 코어가 뜰 때 뒤에서, `agents.check`로 부른다.
//!
//! - 판: `claude --version`. 2초 안에 `x.y.z (Claude Code)` 꼴로 답하지 않으면 판을 모른다
//! - 로그인: `claude auth status --json` (대화를 열지 않는다, 훅도 돌지 않는다). `loggedIn`·`apiProvider`만 읽는다: 출력의 이메일·조직은
//!   기록하지 않는다. 로그인하지 않은 Anthropic 계정(`loggedIn: false`이면서 `apiProvider: "firstParty"`)만 false, `loggedIn: true`면 true,
//!   그 밖은 모른다
//! - 모델 목록: [`MODELS_ARGS`]로 띄우고 제어 요청 `initialize`만 보낸다 (질문은 보내지 않는다, 모델 호출 없음). 답을 받으면 표준 입력을
//!   닫아 끝낸다. 훅과 MCP 서버는 이 실행에서만 인자로 끈다 (Claude 설정 파일은 고치지 않는다: 회사 관리 설정이 강제한 훅은 그래도 돌 수
//!   있다). 10초 안에 답이 없거나 답 전에 끝나면 프로세스 그룹째 끄고 표준 에러 앞부분을 기록에 남긴다. 답의 로그인은 세션의 것과 같게 가른다
//!   ([`crate::normalize::account_login`]). 기록에는 로그인·모델 수·판만 남긴다 (`account` 칸은 남기지 않는다)
//! - 셋 다 실행 폴더는 porchr 상태 폴더(프로젝트 설정·`.mcp.json`이 없는 곳), 환경은 세션의 claude와 같은 규칙 ([`crate::child_env`],
//!   `[claude] pass_env`). 프로세스 그룹으로 띄우고, 이 일을 버리면(코어가 멈춘다) 그룹째 끈다

use crate::{child_env, shell_word, ClaudeAdapter};
use porchr_core::adapter::{io_not_found, AgentCheck, BoxFuture, CheckEnv, Checked, FetchedModels};
use serde_json::{json, Value};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};

/// `claude --version`을 기다리는 때
pub const VERSION_LIMIT: Duration = Duration::from_secs(2);
/// `claude auth status --json`을 기다리는 때 (실제로는 0.1~0.2초)
pub const LOGIN_LIMIT: Duration = Duration::from_secs(5);
/// 목록 받는 실행의 `initialize` 답을 기다리는 때
pub const MODELS_LIMIT: Duration = Duration::from_secs(10);
/// 답을 받고 표준 입력을 닫은 뒤 끝나기를 기다리는 때 (넘으면 그룹째 끈다)
const EXIT_LIMIT: Duration = Duration::from_secs(5);
/// 기록에 남기는 표준 에러 앞부분 (바이트)
const STDERR_HEAD: usize = 1000;

/// 목록 받는 실행의 인자
pub const MODELS_ARGS: [&str; 9] =
    ["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--strict-mcp-config", "--settings", r#"{"disableAllHooks":true}"#];

/// 띄운 프로세스 그룹: 버려지면(시간이 지났다, 코어가 멈춰 이 일을 버렸다) 그룹째 끈다. 스스로 끝난 것을 본 뒤에는 끄지 않는다
struct Group(Option<i32>);

impl Group {
    fn of(child: &Child) -> Self {
        Self(child.id().map(|p| p as i32))
    }

    fn ended(&mut self) {
        self.0 = None;
    }

    fn kill(&mut self) {
        if let Some(pgid) = self.0.take() {
            // SAFETY: 이 일이 process_group(0)으로 띄운 그룹 (그 id = 띄운 프로세스의 pid)에 신호만 보낸다
            unsafe { libc::killpg(pgid, libc::SIGKILL) };
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.kill();
    }
}

/// 보이는 명령 줄
fn shown(bin: &str, args: &[&str]) -> String {
    std::iter::once(bin).chain(args.iter().copied()).map(shell_word).collect::<Vec<_>>().join(" ")
}

fn command(bin: &str, args: &[&str], env: &CheckEnv, stdin: Stdio) -> Command {
    let e = child_env(std::env::vars_os(), &env.pass_env);
    let mut c = Command::new(bin);
    c.args(args)
        .current_dir(&env.dir)
        .env_clear()
        .envs(e.vars)
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // 코어를 띄운 터미널의 Ctrl+C가 바로 가지 않게, 그리고 그룹째 끌 수 있게
        .process_group(0)
        .kill_on_drop(true);
    c
}

/// 띄우지 못했다: 찾지 못함·권한 없음이면 `NotFound`, 그 밖(열린 파일 한도 등)은 기록만 남기고 받지 못한 것으로
fn spawn_failed<T>(bin: &str, what: &str, e: &std::io::Error) -> Checked<Option<T>> {
    porchr_core::plog!("{}", t!("claude.check_spawn_failed", bin = bin, what = what, error = e));
    if io_not_found(e) {
        Checked::NotFound
    } else {
        Checked::Ran(None)
    }
}

/// 짧게 도는 실행의 결과
enum Short {
    Late,
    Done { code: Option<i32>, stdout: Vec<u8> },
}

/// 표준 입력 없이 띄워 `limit`까지 기다린다. 넘으면 그룹째 끈다
async fn run_short(bin: &str, args: &[&str], env: &CheckEnv, limit: Duration) -> std::io::Result<Short> {
    let _ = std::fs::create_dir_all(&env.dir);
    let child = command(bin, args, env, Stdio::null()).spawn()?;
    let mut group = Group::of(&child);
    match tokio::time::timeout(limit, child.wait_with_output()).await {
        Ok(Ok(out)) => {
            group.ended();
            Ok(Short::Done { code: out.status.code(), stdout: out.stdout })
        }
        Ok(Err(e)) => Err(e),
        Err(_) => Ok(Short::Late),
    }
}

/// `claude --version` 출력의 판: `2.1.335 (Claude Code)` 꼴만 (판에 `-beta` 같은 꼬리가 붙어도)
pub(crate) fn parse_version(out: &str) -> Option<String> {
    let (v, rest) = out.trim().split_once(' ')?;
    if rest != "(Claude Code)" {
        return None;
    }
    let core = v.split(['-', '+']).next()?;
    let parts: Vec<&str> = core.split('.').collect();
    (parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))).then(|| v.to_string())
}

/// `claude auth status --json`의 로그인: `loggedIn: true`면 true, `loggedIn: false`이면서 `apiProvider: "firstParty"`(로그인하지 않은
/// Anthropic 계정)면 false, 그 밖은 모른다
pub(crate) fn auth_login(v: &Value) -> Option<bool> {
    match v.get("loggedIn").and_then(Value::as_bool)? {
        true => Some(true),
        false => (v.get("apiProvider").and_then(Value::as_str) == Some("firstParty")).then_some(false),
    }
}

fn or_dash(v: Option<impl ToString>) -> String {
    v.map(|v| v.to_string()).unwrap_or_else(|| "-".into())
}

/// 표준 에러 앞부분 (한 줄로)
fn head(bytes: &[u8]) -> String {
    let s = String::from_utf8_lossy(&bytes[..bytes.len().min(STDERR_HEAD)]).trim().replace('\n', " | ");
    if s.is_empty() {
        "-".into()
    } else {
        s
    }
}

/// `rid` 요청의 `control_response`가 올 때까지 표준 출력을 읽는다 (다른 줄은 넘긴다). 그 전에 끝나면 None
async fn read_answer(stdout: tokio::process::ChildStdout, rid: &str) -> Option<Value> {
    let mut rd = BufReader::new(stdout);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        if rd.read_until(b'\n', &mut buf).await.ok()? == 0 {
            return None;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&buf) else { continue };
        if v["type"] == "control_response" && v["response"]["request_id"] == rid {
            return Some(v["response"].clone());
        }
    }
}

impl ClaudeAdapter {
    async fn check_version(&self, env: &CheckEnv) -> Checked<Option<String>> {
        let args = ["--version"];
        let t0 = Instant::now();
        let r = match run_short(&self.bin, &args, env, VERSION_LIMIT).await {
            Ok(r) => r,
            Err(e) => return spawn_failed(&self.bin, &shown(&self.bin, &args), &e),
        };
        let (command, ms) = (shown(&self.bin, &args), t0.elapsed().as_millis());
        match r {
            Short::Late => {
                porchr_core::plog!("{}", t!("claude.version_late", command = command, secs = VERSION_LIMIT.as_secs()));
                Checked::Ran(None)
            }
            Short::Done { code, stdout } => {
                let out = String::from_utf8_lossy(&stdout);
                let version = (code == Some(0)).then(|| parse_version(&out)).flatten();
                match &version {
                    Some(v) => porchr_core::plog!("{}", t!("claude.version", command = command, version = v, ms = ms)),
                    None => {
                        let shown_out: String = out.trim().chars().take(100).collect();
                        porchr_core::plog!("{}", t!("claude.version_odd", command = command, code = or_dash(code), out = shown_out));
                    }
                }
                Checked::Ran(version)
            }
        }
    }

    async fn check_login(&self, env: &CheckEnv) -> Checked<Option<bool>> {
        let args = ["auth", "status", "--json"];
        let t0 = Instant::now();
        let r = match run_short(&self.bin, &args, env, LOGIN_LIMIT).await {
            Ok(r) => r,
            Err(e) => return spawn_failed(&self.bin, &shown(&self.bin, &args), &e),
        };
        let (command, ms) = (shown(&self.bin, &args), t0.elapsed().as_millis());
        match r {
            Short::Late => {
                porchr_core::plog!("{}", t!("claude.login_late", command = command, secs = LOGIN_LIMIT.as_secs()));
                Checked::Ran(None)
            }
            Short::Done { code, stdout } => {
                // 출력 원문(이메일·조직)은 남기지 않는다: 읽는 칸 둘만
                let v: Value = serde_json::from_slice(&stdout).unwrap_or(Value::Null);
                let login = auth_login(&v);
                let logged_in = or_dash(v.get("loggedIn").and_then(Value::as_bool));
                let provider = or_dash(v.get("apiProvider").and_then(Value::as_str));
                porchr_core::plog!(
                    "{}",
                    t!("claude.login", command = command, code = or_dash(code), logged_in = logged_in, provider = provider, login = or_dash(login), ms = ms)
                );
                Checked::Ran(login)
            }
        }
    }

    async fn fetch_models(&self, env: &CheckEnv) -> Checked<Option<FetchedModels>> {
        let command_line = shown(&self.bin, &MODELS_ARGS);
        let _ = std::fs::create_dir_all(&env.dir);
        let t0 = Instant::now();
        let mut child = match command(&self.bin, &MODELS_ARGS, env, Stdio::piped()).spawn() {
            Ok(c) => c,
            Err(e) => return spawn_failed(&self.bin, &command_line, &e),
        };
        let mut group = Group::of(&child);
        porchr_core::plog!("{}", t!("claude.models_start", command = command_line, dir = env.dir.display(), pid = or_dash(child.id())));
        let (Some(mut stdin), Some(stdout), Some(mut stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else {
            return Checked::Ran(None);
        };
        // 표준 에러: 앞부분만 쥐고 나머지는 버린다 (파이프가 차서 claude가 막히지 않게)
        let err_head = tokio::spawn(async move {
            let (mut kept, mut buf) = (Vec::new(), [0u8; 4096]);
            while let Ok(n) = stderr.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                if kept.len() < STDERR_HEAD {
                    kept.extend_from_slice(&buf[..n]);
                }
            }
            kept
        });
        let rid = format!("porchr-models-{}", uuid::Uuid::new_v4().simple());
        let line = json!({"type": "control_request", "request_id": rid, "request": {"subtype": "initialize"}}).to_string() + "\n";
        let sent = stdin.write_all(line.as_bytes()).await.and(stdin.flush().await);
        let answer = match sent {
            Ok(()) => tokio::time::timeout(MODELS_LIMIT, read_answer(stdout, &rid)).await,
            Err(_) => Ok(None),
        };
        // 답을 받았으면 표준 입력을 닫아 스스로 끝나게 (늦으면 그룹째), 못 받았으면 바로 그룹째
        drop(stdin);
        if matches!(answer, Ok(Some(_))) {
            match tokio::time::timeout(EXIT_LIMIT, child.wait()).await {
                Ok(_) => group.ended(),
                Err(_) => group.kill(),
            }
        } else {
            group.kill();
        }
        let status = tokio::time::timeout(Duration::from_secs(2), child.wait()).await.ok().and_then(Result::ok);
        let err = tokio::time::timeout(Duration::from_secs(1), err_head).await.ok().and_then(Result::ok).unwrap_or_default();
        let ms = t0.elapsed().as_millis();
        let r = match answer {
            Err(_) => {
                porchr_core::plog!("{}", t!("claude.models_late", secs = MODELS_LIMIT.as_secs(), stderr = head(&err)));
                return Checked::Ran(None);
            }
            Ok(None) => {
                porchr_core::plog!("{}", t!("claude.models_exited", code = or_dash(status.and_then(|s| s.code())), stderr = head(&err)));
                return Checked::Ran(None);
            }
            Ok(Some(r)) => r,
        };
        if r["subtype"] != "success" {
            let error = r["error"].as_str().unwrap_or("-");
            porchr_core::plog!("{}", t!("claude.models_refused", error = error));
            return Checked::Ran(None);
        }
        let body = &r["response"];
        let got = FetchedModels { login: crate::normalize::account_login(&body["account"]), models: crate::normalize::agent_models(&body["models"]) };
        let version = or_dash(body["claude_code_version"].as_str());
        porchr_core::plog!("{}", t!("claude.models_got", login = or_dash(got.login), n = got.models.len(), version = version, ms = ms));
        Checked::Ran(Some(got))
    }
}

impl AgentCheck for ClaudeAdapter {
    fn version<'a>(&'a self, env: &'a CheckEnv) -> BoxFuture<'a, Checked<Option<String>>> {
        Box::pin(self.check_version(env))
    }

    fn login<'a>(&'a self, env: &'a CheckEnv) -> BoxFuture<'a, Checked<Option<bool>>> {
        Box::pin(self.check_login(env))
    }

    fn models<'a>(&'a self, env: &'a CheckEnv) -> BoxFuture<'a, Checked<Option<FetchedModels>>> {
        Box::pin(self.fetch_models(env))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_only_the_claude_code_shape() {
        assert_eq!(parse_version("2.1.335 (Claude Code)\n").as_deref(), Some("2.1.335"));
        assert_eq!(parse_version("2.2.0-beta.1 (Claude Code)").as_deref(), Some("2.2.0-beta.1"));
        for odd in ["", "2.1.335", "2.1 (Claude Code)", "v2.1.335 (Claude Code)", "2.1.335 (Something)", "2.1.x (Claude Code)", "2.1.335 (Claude Code) extra"] {
            assert_eq!(parse_version(odd), None, "{odd:?}");
        }
    }

    /// 실제 Claude Code 2.1.335의 `auth status --json` 모양 (칸 몇 개만): 로그인하지 않은 Anthropic 계정만 false
    #[test]
    fn auth_status_login() {
        assert_eq!(auth_login(&json!({"loggedIn": false, "authMethod": "none", "apiProvider": "firstParty"})), Some(false));
        assert_eq!(auth_login(&json!({"loggedIn": true, "authMethod": "claude.ai", "apiProvider": "firstParty", "email": "a@b.c"})), Some(true));
        assert_eq!(auth_login(&json!({"loggedIn": true, "authMethod": "api_key", "apiProvider": "firstParty", "apiKeySource": "ANTHROPIC_API_KEY"})), Some(true));
        assert_eq!(auth_login(&json!({"loggedIn": true, "authMethod": "third_party", "apiProvider": "bedrock"})), Some(true));
        assert_eq!(auth_login(&json!({"loggedIn": false, "apiProvider": "vertex"})), None, "Anthropic 계정이 아니면 모른다");
        assert_eq!(auth_login(&Value::Null), None);
        assert_eq!(auth_login(&json!({"loggedIn": "yes"})), None);
    }

    /// 시험용 claude 흉내 (sh 스크립트)와 그것을 띄우는 어댑터
    fn fake(dir: &std::path::Path, body: &str) -> ClaudeAdapter {
        let bin = dir.join("claude.sh");
        std::fs::write(&bin, format!("#!/bin/sh\n{body}\n")).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        ClaudeAdapter { bin: bin.to_string_lossy().into_owned(), children: Default::default() }
    }

    fn env(dir: &std::path::Path) -> CheckEnv {
        CheckEnv { pass_env: vec![], dir: dir.join("state") }
    }

    fn tmp() -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("porchr-check-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// 찾지 못함·실행 권한 없음은 NotFound, 띄웠으면 판·로그인을 읽는다 (실행 폴더는 상태 폴더, 없으면 만든다)
    #[tokio::test]
    async fn version_and_login_run_the_cli_in_the_state_folder() {
        let d = tmp();
        let a = fake(&d, r#"pwd > "$(dirname "$0")/cwd"; case "$1" in --version) echo "2.1.335 (Claude Code)";; auth) echo '{"loggedIn": false, "apiProvider": "firstParty", "email": "x"}'; exit 1;; esac"#);
        assert_eq!(a.check_version(&env(&d)).await, Checked::Ran(Some("2.1.335".into())));
        let cwd = std::fs::read_to_string(d.join("cwd")).unwrap();
        assert!(cwd.trim().ends_with("/state"), "실행 폴더는 상태 폴더: {cwd}");
        assert_eq!(a.check_login(&env(&d)).await, Checked::Ran(Some(false)), "종료 코드가 1이어도 출력을 읽는다");
        let missing = ClaudeAdapter { bin: d.join("no-such-claude").to_string_lossy().into_owned(), children: Default::default() };
        assert_eq!(missing.check_version(&env(&d)).await, Checked::NotFound);
        assert_eq!(missing.check_login(&env(&d)).await, Checked::NotFound);
        let not_exec = d.join("not-exec");
        std::fs::write(&not_exec, "#!/bin/sh\n").unwrap();
        let denied = ClaudeAdapter { bin: not_exec.to_string_lossy().into_owned(), children: Default::default() };
        assert_eq!(denied.check_version(&env(&d)).await, Checked::NotFound, "실행 권한 없음");
        let odd = fake(&d, r#"echo "claude 9""#);
        assert_eq!(odd.check_version(&env(&d)).await, Checked::Ran(None), "모양이 다르면 판을 모른다");
        std::fs::remove_dir_all(d).unwrap();
    }

    /// 판이 2초 안에 오지 않으면 모른다: 그룹째 꺼서 자식이 남지 않는다
    #[tokio::test]
    async fn a_late_version_is_unknown_and_the_group_is_killed() {
        let d = tmp();
        let a = fake(&d, r#"sleep 30 & echo $! > "$(dirname "$0")/child"; wait"#);
        let t0 = Instant::now();
        assert_eq!(a.check_version(&env(&d)).await, Checked::Ran(None));
        assert!(t0.elapsed() < Duration::from_secs(5), "2초쯤에 그만둔다");
        let child: i32 = std::fs::read_to_string(d.join("child")).unwrap().trim().parse().unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        // SAFETY: 신호 0은 살아 있는지만 본다
        assert_ne!(unsafe { libc::kill(child, 0) }, 0, "그룹의 다른 프로세스도 끈다");
        std::fs::remove_dir_all(d).unwrap();
    }

    /// 목록 받는 실행: 인자 그대로, `initialize`만 보내고 답의 목록·로그인을 읽는다. 답을 받으면 표준 입력을 닫아 끝낸다
    #[tokio::test]
    async fn models_are_read_from_the_initialize_answer_only() {
        let d = tmp();
        let script = r#"printf '%s\n' "$@" > "$(dirname "$0")/argv"
read line; printf '%s\n' "$line" > "$(dirname "$0")/stdin"
rid=$(printf '%s' "$line" | sed 's/.*"request_id":"\([^"]*\)".*/\1/')
echo '{"type":"system","subtype":"hook_started"}'
echo '{"type":"control_response","response":{"subtype":"success","request_id":"other","response":{}}}'
echo '{"type":"control_response","response":{"subtype":"success","request_id":"'$rid'","response":{"commands":[],"models":[{"value":"default"},{"value":"opus"}],"account":{"tokenSource":"none","apiProvider":"firstParty"},"claude_code_version":"2.1.335"}}}'
cat > /dev/null; echo done > "$(dirname "$0")/closed""#;
        let a = fake(&d, script);
        let got = a.fetch_models(&env(&d)).await;
        let Checked::Ran(Some(m)) = got else { panic!("{got:?}") };
        assert_eq!((m.login, m.models.iter().map(|m| m.value.as_str()).collect::<Vec<_>>()), (Some(false), vec!["default", "opus"]));
        let argv: Vec<String> = std::fs::read_to_string(d.join("argv")).unwrap().lines().map(String::from).collect();
        assert_eq!(argv, MODELS_ARGS, "인자 그대로");
        let sent: Value = serde_json::from_str(&std::fs::read_to_string(d.join("stdin")).unwrap()).unwrap();
        assert_eq!((sent["type"].as_str(), sent["request"]["subtype"].as_str()), (Some("control_request"), Some("initialize")));
        assert!(d.join("closed").exists(), "답을 받으면 표준 입력을 닫는다 (스스로 끝난다)");
        std::fs::remove_dir_all(d).unwrap();
    }

    /// 답 전에 끝나면 받지 못한 것 (표준 에러 앞부분은 기록에), 찾지 못하면 NotFound
    #[tokio::test]
    async fn no_answer_is_nothing_and_a_missing_cli_is_not_found() {
        let d = tmp();
        let a = fake(&d, r#"echo "Invalid settings file" >&2; exit 2"#);
        assert_eq!(a.fetch_models(&env(&d)).await, Checked::Ran(None));
        let refused = fake(&d, r#"read line; rid=$(printf '%s' "$line" | sed 's/.*"request_id":"\([^"]*\)".*/\1/'); echo '{"type":"control_response","response":{"subtype":"error","request_id":"'$rid'","error":"nope"}}'"#);
        assert_eq!(refused.fetch_models(&env(&d)).await, Checked::Ran(None), "오류 답");
        let missing = ClaudeAdapter { bin: d.join("no-such-claude").to_string_lossy().into_owned(), children: Default::default() };
        assert_eq!(missing.fetch_models(&env(&d)).await, Checked::NotFound);
        std::fs::remove_dir_all(d).unwrap();
    }
}
