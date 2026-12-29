//! Codex CLI 확인 (`AgentCheck`): 판, 로그인, 대화 없이 모델 목록. app-server를 잠깐 띄워 셋을 묻고 끈다. 대화를 열지 않는다 (모델 호출 없음). 실행
//! 폴더는 porchr 상태 폴더, 환경은 세션의 CLI와 같은 규칙. 기록에는 판·로그인·모델 수만 남긴다 (답에는 계정이 있다)

use crate::{conn, items, CodexAdapter, APP_SERVER};
use porchr_core::adapter::{io_not_found, AgentCheck, BoxFuture, CheckEnv, Checked, FetchedModels};
use porchr_core::child::Group;
use porchr_proto::AgentModel;
use serde_json::{json, Value};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};

/// 답을 다 받기를 기다리는 때 (로그인했으면 모델 목록은 네트워크를 거친다)
const ANSWER_LIMIT: Duration = Duration::from_secs(20);
/// 표준 입력을 닫은 뒤 끝나기를 기다리는 때 (넘으면 그룹째 끈다)
const EXIT_LIMIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Default)]
struct Probe {
    version: Option<String>,
    login: Option<bool>,
    models: Vec<AgentModel>,
}

/// 셋을 묻는다. 답 전에 끝나면 없다. 여기서 나가면 표준 입력이 닫혀 app-server가 스스로 끝난다
async fn ask(child: &mut Child) -> Option<Probe> {
    let (mut stdin, stdout) = (child.stdin.take()?, child.stdout.take()?);
    let asks = [
        json!({"id": 1, "method": "initialize", "params": conn::initialize_params()}),
        json!({"method": "initialized"}),
        json!({"id": 2, "method": "account/read", "params": {}}),
        json!({"id": 3, "method": "model/list", "params": {}}),
    ];
    // 다음 것은 `initialize`의 답을 본 뒤에 보낸다
    let mut asks = asks.iter().map(|a| a.to_string() + "\n");
    stdin.write_all(asks.next()?.as_bytes()).await.ok()?;
    let (mut probe, mut left) = (Probe::default(), 3);
    let mut lines = BufReader::new(stdout).split(b'\n');
    while left > 0 {
        let line = lines.next_segment().await.ok()??;
        let Ok(v) = serde_json::from_slice::<Value>(&line) else { continue };
        let result = &v["result"];
        match v["id"].as_u64().filter(|_| v.get("method").is_none()) {
            Some(1) => {
                probe.version = Some(conn::version(result)?);
                for a in asks.by_ref() {
                    stdin.write_all(a.as_bytes()).await.ok()?;
                }
            }
            Some(2) => probe.login = result.is_object().then(|| conn::logged_in(result)),
            Some(3) => probe.models = items::models(result),
            _ => continue,
        }
        left -= 1;
    }
    Some(probe)
}

impl CodexAdapter {
    async fn probe(&self, env: &CheckEnv) -> Checked<Option<Probe>> {
        let _ = std::fs::create_dir_all(&env.dir);
        let t0 = Instant::now();
        let spawned = Command::new(&self.bin)
            .arg(APP_SERVER)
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
                porchr_core::plog!("{}", t!("codex.check_spawn_failed", bin = self.bin, error = e));
                return if io_not_found(&e) { Checked::NotFound } else { Checked::Ran(None) };
            }
        };
        let mut group = Group::of(&child);
        let probe = tokio::time::timeout(ANSWER_LIMIT, ask(&mut child)).await.ok().flatten();
        // 답이 없으면 버려지며 그룹째 끝난다
        if probe.is_some() && tokio::time::timeout(EXIT_LIMIT, child.wait()).await.is_ok() {
            group.ended();
        }
        let ms = t0.elapsed().as_millis();
        match &probe {
            Some(p) => {
                let dash = |v: Option<String>| v.unwrap_or_else(|| "-".into());
                let (version, login) = (dash(p.version.clone()), dash(p.login.map(|l| l.to_string())));
                porchr_core::plog!("{}", t!("codex.checked", version = version, login = login, models = p.models.len(), ms = ms));
            }
            None => porchr_core::plog!("{}", t!("codex.check_no_answer", ms = ms)),
        }
        Checked::Ran(probe)
    }
}

fn read<T>(c: Checked<Option<Probe>>, f: impl FnOnce(Probe) -> Option<T>) -> Checked<Option<T>> {
    match c {
        Checked::NotFound => Checked::NotFound,
        Checked::Ran(p) => Checked::Ran(p.and_then(f)),
    }
}

impl AgentCheck for CodexAdapter {
    fn version<'a>(&'a self, env: &'a CheckEnv) -> BoxFuture<'a, Checked<Option<String>>> {
        Box::pin(async move { read(self.probe(env).await, |p| p.version) })
    }

    fn login<'a>(&'a self, env: &'a CheckEnv) -> BoxFuture<'a, Checked<Option<bool>>> {
        Box::pin(async move { read(self.probe(env).await, |p| p.login) })
    }

    fn models<'a>(&'a self, env: &'a CheckEnv) -> BoxFuture<'a, Checked<Option<FetchedModels>>> {
        Box::pin(async move { read(self.probe(env).await, |p| Some(FetchedModels { login: p.login, models: p.models })) })
    }
}
