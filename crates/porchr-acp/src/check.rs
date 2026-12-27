//! 에이전트 CLI 확인 (`AgentCheck`): 판, 로그인, 대화 없이 모델 목록. 셋 다 그 CLI를 잠깐 띄워 `initialize`만 묻고 그 답을 층이 읽는다
//! ([`crate::Flavor::probe_args`]). 대화를 열지 않고 질문도 보내지 않는다 (모델 호출 없음). 실행 폴더는 porchr 상태 폴더, 환경은 세션의 CLI와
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

impl AcpAdapter {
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
        Box::pin(async move { read(self.initialize(env).await, |r| self.flavor.login(r)) })
    }

    fn models<'a>(&'a self, env: &'a CheckEnv) -> BoxFuture<'a, Checked<Option<FetchedModels>>> {
        Box::pin(async move {
            read(self.initialize(env).await, |r| {
                let mut models = self.flavor.models(r);
                models.iter_mut().for_each(|m| crate::convert::in_order(&mut m.effort_levels, self.flavor.effort_levels()));
                Some(FetchedModels { login: self.flavor.login(r), models })
            })
        })
    }
}
