//! 에이전트 CLI 확인 (`AgentCheck`): 판, 로그인, 대화 없이 모델 목록. 그 CLI를 잠깐 띄워 `initialize`만 묻고 그 답을 층이 읽는다
//! ([`crate::Flavor::probe_args`]). 거기에 로그인이나 모델이 없는 CLI면 그것을 알려 주는 명령을 돌린다 ([`crate::CheckCommands`]). 대화를 열지 않고 질문도 보내지 않는다 (모델 호출 없음). 실행 폴더는 porchr 상태 폴더, 환경은 세션의 CLI와
//! 같은 규칙. 기록에는 판·로그인·모델 수만 남긴다 (답 원문에는 기기 이름 같은 것이 있다)

use crate::{conn, AcpAdapter};
use porchr_core::adapter::{io_not_found, AgentCheck, BoxFuture, CheckEnv, Checked, FetchedModels};
use porchr_core::child::Group;
use serde_json::{json, Value};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};

/// `initialize` 답을 기다리는 때 (실제로는 0.5초 안)
const ANSWER_LIMIT: Duration = Duration::from_secs(10);
/// 표준 입력을 닫은 뒤 끝나기를 기다리는 때 (넘으면 그룹째 끈다)
const EXIT_LIMIT: Duration = Duration::from_secs(5);

/// 띄운 CLI의 `initialize` 답. 답 전에 끝나면 없다
async fn ask(child: &mut Child) -> Option<Value> {
    let (mut stdin, stdout) = (child.stdin.take()?, child.stdout.take()?);
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": conn::initialize_params()}).to_string() + "\n";
    stdin.write_all(line.as_bytes()).await.ok()?;
    stdin.flush().await.ok()?;
    let (mut rd, mut buf) = (BufReader::new(stdout), Vec::new());
    loop {
        buf.clear();
        if rd.read_until(b'\n', &mut buf).await.ok()? == 0 {
            return None;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&buf) else { continue };
        if v["id"] == 1 && v.get("method").is_none() {
            // 여기서 표준 입력이 닫힌다: 스스로 끝난다
            return v.get("result").cloned();
        }
    }
}

/// 명령이 끝나기를 기다리는 때 (모델 목록은 네트워크를 거친다: 실제로는 1.5초쯤)
const COMMAND_LIMIT: Duration = Duration::from_secs(20);

impl AcpAdapter {
    /// 짧게 돌고 끝나는 확인 명령 ([`crate::CheckCommands`]): 종료 코드와 표준 출력
    async fn run(&self, args: &[&str], env: &CheckEnv) -> Checked<Option<(Option<i32>, Vec<u8>)>> {
        let _ = std::fs::create_dir_all(&env.dir);
        let bin = self.flavor.bin();
        let child = Command::new(&bin)
            .args(args)
            .current_dir(&env.dir)
            .env_clear()
            .envs(self.child_env(&env.pass_env).vars)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .kill_on_drop(true)
            .spawn();
        let child = match child {
            Ok(c) => c,
            Err(e) => {
                porchr_core::plog!("{}", t!("acp.check_spawn_failed", agent = self.flavor.name(), bin = bin, error = e));
                return if io_not_found(&e) { Checked::NotFound } else { Checked::Ran(None) };
            }
        };
        let mut group = Group::of(&child);
        // 늦으면 버려지며 그룹째 끝난다
        let out = tokio::time::timeout(COMMAND_LIMIT, child.wait_with_output()).await.ok().and_then(|r| r.ok());
        if out.is_some() {
            group.ended();
        }
        Checked::Ran(out.map(|o| (o.status.code(), o.stdout)))
    }

    /// 쓸 수 없는 답을 기록에 남긴다. 출력은 남기지 않는다: 계정이 있을 수 있다
    fn unusable(&self, args: &[&str], code: Option<i32>, t0: Instant) {
        let (command, code) = (format!("{} {}", self.flavor.bin(), args.join(" ")), code.map_or_else(|| "-".into(), |c| c.to_string()));
        porchr_core::plog!("{}", t!("acp.check_command_failed", agent = self.flavor.name(), command = command, code = code, ms = t0.elapsed().as_millis()));
    }

    async fn login_by_command(&self, args: &[&str], other: &[&str], env: &CheckEnv) -> Checked<Option<bool>> {
        let t0 = Instant::now();
        let code = match self.run(args, env).await {
            Checked::NotFound => return Checked::NotFound,
            Checked::Ran(r) => r.and_then(|(code, _)| code),
        };
        let login = match code {
            Some(0) => Some(true),
            // 다른 길로 쓰는 사용자는 로그인 안 됨이 아니다
            Some(1) => (!self.child_env(&env.pass_env).vars.iter().any(|(k, _)| other.iter().any(|o| k == o))).then_some(false),
            _ => None,
        };
        match login {
            Some(l) => porchr_core::plog!("{}", t!("acp.checked_login", agent = self.flavor.name(), login = l, ms = t0.elapsed().as_millis())),
            None => self.unusable(args, code, t0),
        }
        Checked::Ran(login)
    }

    async fn models_by_command(&self, args: &[&str], parse: fn(&str) -> Vec<porchr_proto::AgentModel>, env: &CheckEnv) -> Checked<Option<FetchedModels>> {
        let t0 = Instant::now();
        let (code, out) = match self.run(args, env).await {
            Checked::NotFound => return Checked::NotFound,
            Checked::Ran(r) => r.map_or((None, vec![]), |(code, out)| (code, out)),
        };
        let models = if code == Some(0) { parse(&String::from_utf8_lossy(&out)) } else { vec![] };
        if models.is_empty() {
            self.unusable(args, code, t0);
            return Checked::Ran(None);
        }
        porchr_core::plog!("{}", t!("acp.checked_models", agent = self.flavor.name(), models = models.len(), ms = t0.elapsed().as_millis()));
        Checked::Ran(Some(FetchedModels { login: None, models }))
    }

    async fn initialize(&self, env: &CheckEnv) -> Checked<Option<Value>> {
        let (bin, args, agent) = (self.flavor.bin(), self.flavor.probe_args().unwrap_or_default(), self.flavor.name());
        let _ = std::fs::create_dir_all(&env.dir);
        let t0 = Instant::now();
        let spawned = Command::new(&bin)
            .args(args)
            .current_dir(&env.dir)
            .env_clear()
            .envs(self.child_env(&env.pass_env).vars)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            // 코어를 띄운 터미널의 Ctrl+C가 바로 가지 않게, 그리고 그룹째 끌 수 있게
            .process_group(0)
            .kill_on_drop(true)
            .spawn();
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => {
                porchr_core::plog!("{}", t!("acp.check_spawn_failed", agent = agent, bin = bin, error = e));
                return if io_not_found(&e) { Checked::NotFound } else { Checked::Ran(None) };
            }
        };
        let mut group = Group::of(&child);
        let answer = tokio::time::timeout(ANSWER_LIMIT, ask(&mut child)).await.ok().flatten();
        // 답이 없으면 버려지며 그룹째 끝난다
        if answer.is_some() && tokio::time::timeout(EXIT_LIMIT, child.wait()).await.is_ok() {
            group.ended();
        }
        let ms = t0.elapsed().as_millis();
        match &answer {
            Some(r) => {
                let dash = |v: Option<String>| v.unwrap_or_else(|| "-".into());
                let (version, login) = (dash(self.flavor.agent_version(r)), dash(self.flavor.login(r).map(|l| l.to_string())));
                // 로그인과 모델을 명령으로 묻는 CLI면 이 답에는 판뿐이다
                if self.flavor.commands().models.is_some() {
                    porchr_core::plog!("{}", t!("acp.checked_version", agent = agent, version = version, ms = ms));
                    return Checked::Ran(answer);
                }
                porchr_core::plog!("{}", t!("acp.checked", agent = agent, version = version, login = login, models = self.flavor.models(r).len(), ms = ms));
            }
            None => porchr_core::plog!("{}", t!("acp.check_no_answer", agent = agent, ms = ms)),
        }
        Checked::Ran(answer)
    }
}

fn read<T>(c: Checked<Option<Value>>, f: impl FnOnce(&Value) -> Option<T>) -> Checked<Option<T>> {
    match c {
        Checked::NotFound => Checked::NotFound,
        Checked::Ran(r) => Checked::Ran(r.as_ref().and_then(f)),
    }
}

impl AgentCheck for AcpAdapter {
    fn version<'a>(&'a self, env: &'a CheckEnv) -> BoxFuture<'a, Checked<Option<String>>> {
        Box::pin(async move { read(self.initialize(env).await, |r| self.flavor.agent_version(r)) })
    }

    fn login<'a>(&'a self, env: &'a CheckEnv) -> BoxFuture<'a, Checked<Option<bool>>> {
        Box::pin(async move {
            let commands = self.flavor.commands();
            match commands.login {
                Some(args) => self.login_by_command(args, commands.other_login, env).await,
                None => read(self.initialize(env).await, |r| self.flavor.login(r)),
            }
        })
    }

    fn models<'a>(&'a self, env: &'a CheckEnv) -> BoxFuture<'a, Checked<Option<FetchedModels>>> {
        Box::pin(async move {
            if let Some((args, parse)) = self.flavor.commands().models {
                return self.models_by_command(args, parse, env).await;
            }
            read(self.initialize(env).await, |r| {
                let mut models = self.flavor.models(r);
                models.iter_mut().for_each(|m| crate::convert::in_order(&mut m.effort_levels, self.flavor.effort_levels()));
                Some(FetchedModels { login: self.flavor.login(r), models })
            })
        })
    }
}
