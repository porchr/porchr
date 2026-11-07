//! porchr 바이너리: 코어 데몬(`porchr daemon`)과 CLI. 설계: porchr-meta/docs (ADR-0001, 0010~0015)

mod text;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use porchr_client::client::Client;
use porchr_client::paths::Paths;
use porchr_client::{Compat, VersionGap};
use porchr_core::adapter::AgentAdapter;
use porchr_core::index::{Index, NoIndex};
use porchr_core::{hub, plog, rpc};
use porchr_proto::rpc::{
    method, notify, BoardResult, CreateParams, CreateResult, DeleteResult, ElicitationRespondParams, ElicitationRespondResult, PermissionRespondParams,
    PermissionRespondResult, PromptParams, PromptResult, SearchKind, SearchParams, SearchResult, SessionRef, SubscribeParams, SubscribeResult,
};
use porchr_proto::{
    Decision, ElicitationAction, ElicitationProperty, ElicitationRequest, ElicitationValue, Event, EventBody, RawEvent, SessionInfo,
    SessionState,
};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::io::IsTerminal;
use serde_json::json;
use std::fs::{self, OpenOptions};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Parser)]
#[command(name = "porchr", version, about = "porchr: 코딩 에이전트 CLI를 UI와 떼어 부린다")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// 코어 데몬을 포그라운드로 띄운다 (다른 명령은 코어가 없으면 알아서 띄운다)
    Daemon,
    /// 코어가 돌고 있는지 본다
    Status {
        /// 기계가 읽는 JSON 한 줄 (설치 스크립트가 쓴다): {porchr, core: {running, version?, protocol?, agents?}, sessions?, inTurn?, socket, state}
        #[arg(long)]
        json: bool,
    },
    /// 코어를 끈다. 돌고 있던 에이전트 프로세스도 끝난다
    Stop,
    /// 새 세션을 만들고 세션 id를 출력한다
    New {
        /// 에이전트가 일할 폴더
        #[arg(long, default_value = ".")]
        cwd: PathBuf,
        #[arg(long, default_value = "claude")]
        agent: String,
        /// claude에 넘길 권한 모드 (acceptEdits, auto, bypassPermissions, manual, dontAsk, plan).
        /// 안 주면 claude를 처음 띄울 때 설정 파일의 default_permission_mode → `porchr setup`의 답 → 없음(Claude 설정) 순서로 정한다
        #[arg(long)]
        permission_mode: Option<String>,
    },
    /// 세션 목록
    Ls,
    /// 세션에 질문을 보낸다
    Prompt {
        /// 세션 id (겹치지 않으면 앞 4글자 이상만 써도 된다)
        session: String,
        /// 질문
        #[arg(required = true, num_args = 1..)]
        text: Vec<String>,
        /// 턴이 끝날 때까지 이벤트를 보여 준다
        #[arg(long)]
        wait: bool,
        /// --wait일 때 사람이 읽는 글(요약) 대신 JSON 줄(받은 것 전부)로 보여 준다
        #[arg(long)]
        json: bool,
    },
    /// 세션 이벤트를 출력한다 (기본: JSON 줄)
    Events {
        session: String,
        /// 이 seq 다음부터 (기본 0 = 처음부터)
        #[arg(long, default_value_t = 0)]
        after: u64,
        /// 끝나지 않고 새 이벤트를 계속 받는다
        #[arg(short, long)]
        follow: bool,
        /// 사람이 읽는 글로 보여 준다. 요약이다 (생각은 한 줄, 도구 결과는 80자). 전부는 --text 없이 JSON 줄로 본다
        #[arg(long)]
        text: bool,
    },
    /// CLI와 주고받은 원본을 저장된 줄 그대로 출력한다. 압축한 조각도 풀어서 차례대로 (ADR-0030·0031). 코어 없이 파일을 읽는다
    Raw {
        /// 세션 id 또는 앞부분 (4글자 이상)
        session: String,
    },
    /// 기다리는 권한 요청을 허용한다
    Allow {
        session: String,
        /// 요청 id. 기다리는 요청이 하나면 안 써도 된다
        #[arg(long)]
        request: Option<String>,
        /// "이번 세션 동안 허용"을 고른다 (에이전트가 그 답을 줬을 때만)
        #[arg(long)]
        for_session: bool,
    },
    /// 기다리는 권한 요청을 거절한다
    Deny {
        session: String,
        #[arg(long)]
        request: Option<String>,
        /// 에이전트에게 보여 줄 거절 이유
        #[arg(long)]
        message: Option<String>,
    },
    /// 에이전트의 질문에 답한다. 답은 질문 순서대로 쓴다 (여러 개 고르기는 "a,b", 건너뛰려면 "-")
    Answer {
        session: String,
        answers: Vec<String>,
        /// 질문 id. 기다리는 질문이 하나면 안 써도 된다
        #[arg(long)]
        request: Option<String>,
        /// 답하지 않는다
        #[arg(long, conflicts_with = "answers")]
        decline: bool,
    },
    /// 지금 도는 턴을 멈춘다 (에이전트 프로세스는 살아 있다)
    Cancel { session: String },
    /// 세션의 에이전트 프로세스를 끝낸다 (세션 기록은 남는다)
    Close { session: String },
    /// 세션을 지운다: 에이전트를 멈추고 세션 기록을 휴지통(상태 폴더의 trash/)으로 옮긴다.
    /// 되살리려면 코어를 끄고 trash/<id>를 sessions/로 되돌린다. Claude Code 자신의 기록은 건드리지 않는다
    Rm {
        #[arg(required = true)]
        sessions: Vec<String>,
    },
    /// 세션의 맥락 보드를 보여 준다 (원본: 상태 폴더의 sessions/<id>/board.md, nvim에서 고쳐도 된다)
    Board {
        session: String,
        /// 보드 파일 경로만 출력한다 (예: `nvim "$(porchr board <id> --path)"`)
        #[arg(long, conflicts_with = "json")]
        path: bool,
        /// JSON으로 출력한다
        #[arg(long)]
        json: bool,
    },
    /// 세션을 넘어 찾는다 (질문·답·생각·도구 제목·질문 창·보드·에이전트 출력). 글자 그대로, 대소문자는 가리지 않는다.
    /// 띄어 쓴 말은 모두 든 것, "오른쪽 창"처럼 따옴표로 묶으면 띄어쓰기까지 한 말. 최신 순
    ///
    /// 결과의 `id:seq`는 `porchr ui <id> --seq <n>`으로 그 메시지에서 연다 (porchr-ui 안에서는 세션 찾기 창, porchr-nvim은 Space sg)
    Search {
        /// 찾을 말
        #[arg(required = true, num_args = 1..)]
        words: Vec<String>,
        /// 지금 폴더와 그 아래에서 일한 세션만
        #[arg(long, conflicts_with = "cwd")]
        here: bool,
        /// 이 폴더와 그 아래에서 일한 세션만
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// 이 세션만 (앞 4글자 이상)
        #[arg(long)]
        session: Option<String>,
        /// 이 종류만 (여럿은 쉼표로): user, agent, thought, tool, ask, board, output
        #[arg(long, value_delimiter = ',')]
        kind: Vec<String>,
        /// 최대 결과 수 (기본 200)
        #[arg(long)]
        limit: Option<usize>,
        /// 결과마다 JSON 한 줄 (fzf·jq로 잇는다)
        #[arg(long)]
        json: bool,
    },
    /// 새 세션을 어떤 권한 모드로 띄울지 고른다 (처음 실행 창, ADR-0024. porchr-ui의 창·porchr-nvim Space ap와 같은 답).
    /// 순서: 세션 옵션(new --permission-mode) > 설정 파일 [claude] default_permission_mode > 이 답 > 없음(claude 자기 설정)
    Setup {
        #[arg(long, default_value = "claude")]
        agent: String,
        /// 묻지 않고 바로 고른다: manual | auto | bypass (다른 모드는 설정 파일이나 new --permission-mode로)
        #[arg(long)]
        permission_mode: Option<String>,
    },
    /// 색인을 지우고 세션 기록(원본)에서 다시 만든다. 코어가 꺼져 있어야 한다
    Reindex,
    /// porchr MCP 서버 (맥락 보드 도구). 코어가 에이전트를 띄울 때 붙인다. 사람이 부르는 명령이 아니다
    #[command(hide = true)]
    Mcp {
        #[arg(long)]
        session: String,
        /// 코어 소켓
        #[arg(long)]
        socket: PathBuf,
    },
    /// UI를 띄운다 (porchr-ui를 실행한다. 인자는 그대로 넘긴다: `porchr ui [세션] [--seq <n>] [--cwd] [--permission-mode]`)
    Ui {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    if !matches!(cli.cmd, Cmd::Daemon | Cmd::Mcp { .. }) {
        // CLI 명령은 `| head`, `| grep -q`처럼 파이프가 먼저 닫혀도 panic 없이 조용히 끝난다.
        // 데몬은 그대로 둔다 (Rust 기본값: SIGPIPE 무시). 소켓 쓰기 오류로 죽으면 안 된다
        unsafe {
            libc::signal(libc::SIGPIPE, libc::SIG_DFL);
        }
    }
    if let Err(e) = run(cli).await {
        eprintln!("porchr: {e:#}");
        std::process::exit(1);
    }
}

async fn run(cli: Cli) -> Result<()> {
    // MCP 서버는 코어 소켓만 쓴다 (에이전트가 띄우므로 환경 변수가 적을 수 있다)
    if let Cmd::Mcp { session, socket } = cli.cmd {
        return porchr_core::mcp::serve_stdio(session, socket).await;
    }
    let paths = Paths::from_env()?;
    match cli.cmd {
        Cmd::Mcp { .. } => unreachable!("위에서 다뤘다"),
        Cmd::Daemon => run_daemon(paths).await,
        Cmd::Status { json } => cmd_status(&paths, json).await,
        Cmd::Stop => cmd_stop(&paths).await,
        Cmd::New { cwd, agent, permission_mode } => {
            let cwd = fs::canonicalize(&cwd).with_context(|| format!("폴더가 없다: {}", cwd.display()))?;
            let mut c = Client::connect(&paths, true).await?;
            let r: CreateResult = c
                .call_as(method::SESSION_CREATE, CreateParams { agent, cwd: cwd.to_string_lossy().into_owned(), permission_mode })
                .await?;
            println!("{}", r.session_id);
            Ok(())
        }
        Cmd::Ls => cmd_ls(&paths).await,
        Cmd::Setup { agent, permission_mode } => cmd_setup(&paths, agent, permission_mode).await,
        Cmd::Prompt { session, text, wait, json } => cmd_prompt(&paths, session, text.join(" "), wait, json).await,
        Cmd::Events { session, after, follow, text } => cmd_events(&paths, session, after, follow, text).await,
        Cmd::Raw { session } => cmd_raw(&paths, &session),
        Cmd::Allow { session, request, for_session } => {
            let option = for_session.then(|| "allow_session".to_string());
            cmd_respond(&paths, session, request, Decision::Allow, option, None).await
        }
        Cmd::Deny { session, request, message } => cmd_respond(&paths, session, request, Decision::Deny, None, message).await,
        Cmd::Answer { session, answers, request, decline } => cmd_answer(&paths, session, answers, request, decline).await,
        Cmd::Cancel { session } => {
            let mut c = connect_named(&paths, false).await?;
            c.call(method::SESSION_CANCEL, SessionRef { session_id: session }).await?;
            println!("멈추라고 보냈다");
            Ok(())
        }
        Cmd::Close { session } => {
            let mut c = Client::connect(&paths, false).await?;
            c.call(method::SESSION_CLOSE, SessionRef { session_id: session }).await?;
            Ok(())
        }
        Cmd::Rm { sessions } => {
            let mut c = Client::connect(&paths, false).await?;
            let mut failed = 0;
            for session in sessions {
                match c.call_as::<_, DeleteResult>(method::SESSION_DELETE, SessionRef { session_id: session.clone() }).await {
                    Ok(r) => println!("지움: {} → {}", r.session_id, r.trash_path),
                    Err(e) => {
                        eprintln!("porchr: {session}: {e:#}");
                        failed += 1;
                    }
                }
            }
            if failed > 0 {
                bail!("{failed}개를 지우지 못했다");
            }
            Ok(())
        }
        Cmd::Search { words, here, cwd, session, kind, limit, json } => cmd_search(&paths, words, here, cwd, session, kind, limit, json).await,
        Cmd::Reindex => cmd_reindex(&paths).await,
        Cmd::Board { session, path, json } => {
            let mut c = Client::connect(&paths, true).await?;
            let r: BoardResult = c.call_as(method::BOARD_GET, SessionRef { session_id: session }).await?;
            if path {
                println!("{}", r.path);
            } else if json {
                println!("{}", serde_json::to_string(&r)?);
            } else {
                print!("{}", porchr_core::board::text(&r.board, true));
                println!("(파일: {})", r.path);
            }
            Ok(())
        }
        Cmd::Ui { args } => {
            use std::os::unix::process::CommandExt;
            let bin = porchr_client::porchr_ui_bin();
            let err = std::process::Command::new(&bin).args(args).exec();
            if err.kind() == std::io::ErrorKind::NotFound {
                bail!("porchr-ui가 없다. 설치 스크립트로 설치하면 같이 깔린다 (cargo install porchr는 코어만 깐다)");
            }
            bail!("{} 를 실행하지 못했다: {err}", bin.display())
        }
    }
}

/// 색인을 연다. 열지 못하면 색인 없이 돈다 (느려질 뿐이다, ADR-0013)
fn open_index(paths: &Paths) -> Arc<dyn Index> {
    match porchr_index_sqlite::SqliteIndex::open(&paths.index_db()) {
        Ok(i) => Arc::new(i),
        Err(e) => {
            plog!("색인을 열지 못해서 색인 없이 돈다 ({}): {e:#}", paths.index_db().display());
            Arc::new(NoIndex)
        }
    }
}

async fn run_daemon(paths: Paths) -> Result<()> {
    paths.ensure_dirs()?;
    let lock = OpenOptions::new().create(true).truncate(false).write(true).open(paths.lock_file())?;
    if lock.try_lock().is_err() {
        bail!("다른 코어가 이미 돌고 있다 (잠금: {})", paths.lock_file().display());
    }
    // 잠금을 쥐었으니 남아 있는 소켓은 죽은 코어의 것이다
    if paths.socket.exists() {
        fs::remove_file(&paths.socket)?;
    }
    let listener = tokio::net::UnixListener::bind(&paths.socket)
        .with_context(|| format!("소켓을 열 수 없다: {}", paths.socket.display()))?;
    fs::set_permissions(&paths.socket, fs::Permissions::from_mode(0o600))?;
    let claude = porchr_claude::ClaudeAdapter::from_env();
    let claude_bin = claude.bin().to_string();
    let adapters: Vec<Arc<dyn AgentAdapter>> = vec![Arc::new(claude)];
    let hub = hub::Hub::load(paths.clone(), adapters, open_index(&paths))?;
    // 에이전트에 porchr MCP 서버(맥락 보드 도구)를 붙인다: 이 바이너리의 `porchr mcp` (ADR-0020)
    match std::env::current_exe() {
        Ok(exe) => hub.enable_mcp(exe),
        Err(e) => plog!("이 바이너리 경로를 몰라서 맥락 보드 MCP를 붙이지 않는다: {e}"),
    }
    hub.spawn_board_watch();
    // 검색 색인: 지난번 뒤에 쌓인 것(색인을 지웠거나 스키마가 바뀌었으면 전부)을 뒤에서 넣는다 (ADR-0026)
    hub.spawn_search_catch_up();
    let raw_maintenance = hub.spawn_raw_maintenance();
    plog!(
        "코어 시작 (버전 {}, 프로토콜 {}, pid {}, 소켓 {}, 세션 {}개, claude: {claude_bin})",
        env!("CARGO_PKG_VERSION"),
        porchr_proto::PROTOCOL_VERSION,
        std::process::id(),
        paths.socket.display(),
        hub.session_count()
    );
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        r = rpc::serve(hub.clone(), listener) => r?,
        _ = tokio::signal::ctrl_c() => plog!("Ctrl+C를 받았다"),
        _ = term.recv() => plog!("SIGTERM을 받았다"),
    }
    hub.shutdown_all().await;
    // 원본 정리가 끝난 뒤에야 소켓을 지우고 잠금을 놓는다 (다음 코어와 같이 압축하지 않게, ADR-0030)
    hub.stop_raw_maintenance(raw_maintenance).await;
    let _ = fs::remove_file(&paths.socket);
    plog!("코어 종료");
    drop(lock);
    Ok(())
}

/// 원본을 저장된 줄 그대로 (조각 차례대로). 세션은 세션 폴더 이름(id)이나 겹치지 않는 앞부분으로 찾는다
fn cmd_raw(paths: &Paths, key: &str) -> Result<()> {
    use std::io::Write;
    // 세션 폴더 이름만 받는다 (`../x`·절대 경로로 세션 폴더 밖을 읽지 않게, 검토 R9)
    if key.is_empty() || key.starts_with('.') || key.contains('/') {
        bail!("세션 id나 앞부분을 쓴다: {key}");
    }
    let dir = paths.sessions_dir();
    let exact = dir.join(key);
    let found = if key.len() >= 4 && exact.is_dir() {
        exact
    } else {
        let mut hits: Vec<std::path::PathBuf> = match fs::read_dir(&dir) {
            Ok(rd) => rd.flatten().map(|e| e.path()).filter(|p| p.is_dir() && key.len() >= 4 && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(key))).collect(),
            Err(_) => vec![],
        };
        match hits.len() {
            1 => hits.remove(0),
            0 => bail!("세션이 없다: {key} (앞 4글자 이상을 쓴다)"),
            _ => bail!("{key} 로 시작하는 세션이 여러 개다"),
        }
    };
    let out = std::io::stdout();
    let mut out = std::io::BufWriter::new(out.lock());
    let r = porchr_core::raw::for_each_line(&found, |line| {
        out.write_all(line)?;
        out.write_all(b"\n")?;
        Ok(())
    });
    match r.and_then(|_| out.flush().map_err(Into::into)) {
        // `| head`로 끊으면 조용히 끝낸다
        Err(e) if e.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe) => Ok(()),
        r => r,
    }
}

/// 입력을 보내는 명령(질문, 답, 멈추기)의 연결: hello로 이름을 알린다. 원본 입력 줄의 `client`가 된다 (ADR-0031 Q3)
async fn connect_named(paths: &Paths, autostart: bool) -> Result<Client> {
    let mut c = Client::connect(paths, autostart).await?;
    c.hello("porchr-cli").await?;
    Ok(c)
}

async fn cmd_status(paths: &Paths, json: bool) -> Result<()> {
    if json {
        return cmd_status_json(paths).await;
    }
    match Client::connect(paths, false).await {
        Ok(mut c) => {
            let h = c.hello("porchr-cli").await?;
            let list: Vec<SessionInfo> = c.call_as(method::SESSION_LIST, json!({})).await?;
            let running = list.iter().filter(|i| i.state.in_turn()).count();
            println!("코어: 실행 중 (버전 {}, 프로토콜 {}, 에이전트 {})", h.core_version, h.protocol, h.agents.join(", "));
            if let Some(m) = Compat::of(&h).message() {
                println!("주의: {m}");
            }
            if let Some(g) = VersionGap::of(&h.core_version, env!("CARGO_PKG_VERSION")) {
                println!("주의: {}", g.message());
            }
            println!("세션: {}개 (턴 도는 중 {}개)", list.len(), running);
        }
        Err(_) => println!("코어: 꺼져 있음"),
    }
    println!("소켓: {}", paths.socket.display());
    println!("상태 폴더: {}", paths.state.display());
    println!("색인: {} (지워도 된다: porchr reindex)", paths.index_db().display());
    Ok(())
}

/// `porchr status --json`. 글 모양(다국어화로 바뀐다)에 기대지 않고 읽게 한다. 이름은 더하기만 한다
async fn cmd_status_json(paths: &Paths) -> Result<()> {
    let mut out = json!({
        "porchr": env!("CARGO_PKG_VERSION"),
        "core": { "running": false },
        "socket": paths.socket,
        "state": paths.state,
    });
    // 붙었으면 돌고 있다. 말이 통하지 않아도(판이 다른 코어 등) running이고 까닭은 error에 (설치 스크립트가 지우기를 멈추게)
    if let Ok(mut c) = Client::connect(paths, false).await {
        out["core"] = json!({ "running": true });
        match c.hello("porchr-cli").await {
            Ok(h) => {
                out["core"]["version"] = json!(h.core_version);
                out["core"]["protocol"] = json!(h.protocol);
                out["core"]["agents"] = json!(h.agents);
                let list: Result<Vec<SessionInfo>> = c.call_as(method::SESSION_LIST, json!({})).await;
                match list {
                    Ok(list) => {
                        out["sessions"] = json!(list.len());
                        out["inTurn"] = json!(list.iter().filter(|i| i.state.in_turn()).count());
                    }
                    Err(e) => out["core"]["error"] = json!(format!("{e:#}")),
                }
            }
            Err(e) => out["core"]["error"] = json!(format!("{e:#}")),
        }
    }
    println!("{out}");
    Ok(())
}

async fn cmd_stop(paths: &Paths) -> Result<()> {
    let Ok(mut c) = Client::connect(paths, false).await else {
        println!("코어가 이미 꺼져 있다");
        return Ok(());
    };
    c.call(method::SHUTDOWN, json!({})).await?;
    for _ in 0..200 {
        if !paths.socket.exists() {
            println!("코어를 껐다");
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    bail!("코어가 10초 안에 꺼지지 않았다")
}

async fn cmd_ls(paths: &Paths) -> Result<()> {
    let mut c = Client::connect(paths, true).await?;
    let list: Vec<SessionInfo> = c.call_as(method::SESSION_LIST, json!({})).await?;
    if list.is_empty() {
        println!("세션 없음");
    }
    for i in list {
        let mode = match i.permission_mode.as_deref() {
            Some(m) => m,
            // 세션 옵션이 없으면 claude를 처음 띄울 때 정한다 (ADR-0024)
            None if !i.started => "띄울때정함",
            None => "CLI설정",
        };
        let mut pending = if i.pending_permissions.is_empty() { String::new() } else { format!(" 권한대기={}", i.pending_permissions.len()) };
        if !i.pending_elicitations.is_empty() {
            pending.push_str(&format!(" 질문대기={}", i.pending_elicitations.len()));
        }
        let title = i.title.as_deref().map(|t| format!("  \"{t}\"")).unwrap_or_default();
        println!("{}  {:<19} {:<6} 권한모드={:<17} seq={:<5} {}{}{}", i.session_id, i.state.name(), i.agent, mode, i.last_seq, i.cwd, pending, title);
    }
    Ok(())
}

async fn cmd_setup(paths: &Paths, agent: String, choice: Option<String>) -> Result<()> {
    use porchr_proto::{SetupResult, SetupSetParams};
    let mut c = Client::connect(paths, true).await?;
    if let Some(choice) = choice {
        let r: SetupResult = c.call_as(method::SETUP_SET, SetupSetParams { agent: agent.clone(), choice }).await?;
        let a = r.agent(&agent).context("코어가 그 에이전트를 모른다")?;
        print!("{}", text::setup_text(a));
        return Ok(());
    }
    let r: SetupResult = c.call_as(method::SETUP_GET, json!({})).await?;
    let a = r.agent(&agent).with_context(|| format!("모르는 에이전트: {agent}"))?;
    print!("{}", text::setup_text(a));
    print!("\n고를 번호 (Enter는 그대로): ");
    std::io::Write::flush(&mut std::io::stdout())?;
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line)? == 0 || line.trim().is_empty() {
        println!("\n그대로 둔다");
        return Ok(());
    }
    let n: usize = line.trim().parse().ok().filter(|n| (1..=a.choices.len()).contains(n)).with_context(|| format!("1~{} 중 하나를 쓴다: {}", a.choices.len(), line.trim()))?;
    let choice = a.choices[n - 1].choice.clone();
    let _: SetupResult = c.call_as(method::SETUP_SET, SetupSetParams { agent, choice: choice.clone() }).await?;
    println!("{choice}(으)로 남겼다. 새 세션부터 쓴다 (이미 띄운 세션은 그대로)");
    Ok(())
}

async fn cmd_prompt(paths: &Paths, session: String, text: String, wait: bool, json_out: bool) -> Result<()> {
    let mut c = connect_named(paths, true).await?;
    let mut sid = session;
    if wait {
        // 질문을 보내기 전에 "지금부터" 구독해야 첫 이벤트를 놓치지 않는다
        let r: SubscribeResult =
            c.call_as(method::EVENTS_SUBSCRIBE, SubscribeParams { session_id: sid.clone(), after_seq: None }).await?;
        sid = r.session_id;
    }
    let r: PromptResult = c.call_as(method::SESSION_PROMPT, PromptParams { session_id: sid.clone(), text }).await?;
    if !wait {
        println!("turn {}", r.turn_id);
        return Ok(());
    }
    // 터미널이면 권한 요청을 이 자리에서 묻는다. 아니면 다른 터미널에서 `porchr allow/deny`로 답한다
    let interactive = !json_out && std::io::stdin().is_terminal();
    let (line_tx, mut line_rx) = tokio::sync::mpsc::channel::<String>(4);
    if interactive {
        std::thread::spawn(move || {
            use std::io::BufRead;
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if line_tx.blocking_send(line).is_err() {
                    break;
                }
            }
        });
    }
    enum Next {
        Note(Option<porchr_proto::rpc::Notification>),
        Line(String),
    }
    let mut printer = text::Printer::default();
    let mut asking: Option<String> = None;
    loop {
        let next = tokio::select! {
            n = c.next_notification() => Next::Note(n?),
            Some(line) = line_rx.recv(), if asking.is_some() => Next::Line(line),
        };
        match next {
            Next::Note(None) => break,
            Next::Note(Some(n)) => {
                if n.method != notify::EVENT {
                    continue;
                }
                let Some(ev) = typed_event(n.params) else { continue };
                if ev.session_id != sid {
                    continue;
                }
                if json_out {
                    println!("{}", serde_json::to_string(&ev)?);
                } else {
                    printer.print(&ev);
                }
                match &ev.body {
                    EventBody::PermissionRequest(p) if asking.is_none() => {
                        let request_id = &p.request_id;
                        if interactive {
                            text::ask("허용할까요? [y/N] (Ctrl+C로 나가도 에이전트는 기다린다) ");
                            asking = Some(request_id.clone());
                        } else if !json_out {
                            println!("  → 다른 터미널에서 `porchr allow {0}` 또는 `porchr deny {0}`", &sid[..8]);
                        }
                    }
                    EventBody::ElicitationRequest(_) if !json_out => {
                        println!("  → 다른 터미널에서 `porchr answer {0} <답>...` 또는 `porchr answer {0} --decline` (porchr ui에서도 답한다)", &sid[..8]);
                    }
                    EventBody::PermissionResolved(p) if asking.as_deref() == Some(p.request_id.as_str()) => {
                        asking = None;
                    }
                    EventBody::TurnEnded(_) => break,
                    EventBody::SessionState(p) if p.state == Some(SessionState::Exited) => break,
                    _ => {}
                }
            }
            Next::Line(line) => {
                let Some(rid) = asking.take() else { continue };
                // 한글 입력 상태에서 y는 ㅛ로 들어온다
                let allow = matches!(line.trim(), "y" | "Y" | "yes" | "ㅛ");
                let params = PermissionRespondParams {
                    session_id: sid.clone(),
                    request_id: Some(rid),
                    option_id: None,
                    decision: Some(if allow { Decision::Allow } else { Decision::Deny }),
                    message: None,
                    by: Some("porchr-cli".into()),
                };
                if let Err(e) = c.call(method::SESSION_PERMISSION_RESPOND, params).await {
                    println!("  (답하지 못했다: {e:#})");
                }
            }
        }
    }
    printer.finish();
    Ok(())
}

async fn cmd_respond(
    paths: &Paths,
    session: String,
    request: Option<String>,
    decision: Decision,
    option_id: Option<String>,
    message: Option<String>,
) -> Result<()> {
    let mut c = connect_named(paths, false).await?;
    let params = PermissionRespondParams {
        session_id: session,
        request_id: request,
        option_id,
        decision: Some(decision),
        message,
        by: Some("porchr-cli".into()),
    };
    let r: PermissionRespondResult = c.call_as(method::SESSION_PERMISSION_RESPOND, params).await?;
    println!("{} 했다 ({})", decision.name(), r.request_id);
    Ok(())
}

/// 질문에 답한다. 질문의 양식(속성 순서와 종류)은 세션 기록에서 찾는다
async fn cmd_answer(paths: &Paths, session: String, answers: Vec<String>, request: Option<String>, decline: bool) -> Result<()> {
    let mut c = connect_named(paths, false).await?;
    let content = if decline {
        None
    } else {
        let req = find_elicitation(&mut c, &session, request.as_deref()).await?;
        let props: Vec<(&String, &ElicitationProperty)> = req.requested_schema.properties.iter().collect();
        if answers.len() > props.len() {
            bail!("질문은 {}개인데 답이 {}개다", props.len(), answers.len());
        }
        let mut content = BTreeMap::new();
        for ((key, prop), answer) in props.iter().zip(&answers) {
            if answer == "-" {
                continue;
            }
            let value = match prop {
                ElicitationProperty::Array(_) => {
                    ElicitationValue::StringArray(answer.split(',').map(|a| a.trim().to_string()).filter(|a| !a.is_empty()).collect())
                }
                ElicitationProperty::Number(_) => ElicitationValue::Number(answer.trim().parse().with_context(|| format!("{key}: 수가 아니다: {answer}"))?),
                _ => ElicitationValue::String(answer.clone()),
            };
            content.insert((*key).clone(), value);
        }
        Some(content)
    };
    let action = if decline { ElicitationAction::Decline } else { ElicitationAction::Accept };
    let params = ElicitationRespondParams { session_id: session, request_id: request, action, content, by: Some("porchr-cli".into()) };
    let r: ElicitationRespondResult = c.call_as(method::SESSION_ELICITATION_RESPOND, params).await?;
    println!("{} 했다 ({})", action.name(), r.request_id);
    Ok(())
}

/// 세션 기록에서 아직 답하지 않은 질문을 찾는다 (`request`가 있으면 그것)
async fn find_elicitation(c: &mut Client, session: &str, request: Option<&str>) -> Result<ElicitationRequest> {
    let r: SubscribeResult = c.call_as(method::EVENTS_SUBSCRIBE, SubscribeParams { session_id: session.into(), after_seq: Some(0) }).await?;
    let mut open: Vec<ElicitationRequest> = vec![];
    loop {
        if r.last_seq == 0 {
            break;
        }
        let Some(n) = c.next_notification().await? else { break };
        if n.method != notify::EVENT {
            continue;
        }
        let Ok(raw) = serde_json::from_value::<RawEvent>(n.params) else { continue };
        match raw.typed().map(|e| e.body) {
            Some(EventBody::ElicitationRequest(q)) => open.push(q),
            Some(EventBody::ElicitationResolved(x)) => open.retain(|q| q.request_id != x.request_id),
            _ => {}
        }
        if raw.seq >= r.last_seq {
            break;
        }
    }
    let _ = c.call(method::EVENTS_UNSUBSCRIBE, SessionRef { session_id: r.session_id }).await;
    match request {
        Some(id) => open.into_iter().find(|q| q.request_id == id).with_context(|| format!("기다리는 질문이 아니다: {id}")),
        None if open.len() == 1 => Ok(open.remove(0)),
        None if open.is_empty() => bail!("기다리는 질문이 없다"),
        None => bail!("기다리는 질문이 여러 개다. --request로 고른다: {}", open.iter().map(|q| q.request_id.as_str()).collect::<Vec<_>>().join(", ")),
    }
}

async fn cmd_events(paths: &Paths, session: String, after: u64, follow: bool, text_out: bool) -> Result<()> {
    let mut c = Client::connect(paths, true).await?;
    let r: SubscribeResult =
        c.call_as(method::EVENTS_SUBSCRIBE, SubscribeParams { session_id: session, after_seq: Some(after) }).await?;
    if !follow && r.last_seq <= after {
        return Ok(());
    }
    let mut printer = text::Printer::default();
    while let Some(n) = c.next_notification().await? {
        if n.method != notify::EVENT {
            continue;
        }
        let raw: RawEvent = serde_json::from_value(n.params)?;
        if raw.session_id != r.session_id {
            continue;
        }
        let done = !follow && raw.seq >= r.last_seq;
        let Some(ev) = raw.typed() else {
            // 이 CLI가 모르는 종류(더 새 코어): JSON 줄은 그대로 내고, 글로는 건너뛴다
            if !text_out {
                println!("{}", serde_json::to_string(&raw)?);
            }
            if done {
                break;
            }
            continue;
        };
        if text_out {
            printer.print(&ev);
        } else {
            println!("{}", serde_json::to_string(&ev)?);
        }
        if done {
            break;
        }
    }
    printer.finish();
    Ok(())
}

/// 알림의 이벤트를 푼다. 모르는 종류(더 새 코어)는 None (ADR-0012)
fn typed_event(params: serde_json::Value) -> Option<Event> {
    serde_json::from_value::<RawEvent>(params).ok()?.typed()
}

#[allow(clippy::too_many_arguments)]
async fn cmd_search(
    paths: &Paths,
    words: Vec<String>,
    here: bool,
    cwd: Option<PathBuf>,
    session: Option<String>,
    kind: Vec<String>,
    limit: Option<usize>,
    json_out: bool,
) -> Result<()> {
    let folder = match (here, cwd) {
        (true, _) => Some(std::env::current_dir()?),
        (false, Some(c)) => Some(c),
        (false, None) => None,
    };
    let cwd = match folder {
        Some(f) => Some(fs::canonicalize(&f).with_context(|| format!("폴더가 없다: {}", f.display()))?.to_string_lossy().into_owned()),
        None => None,
    };
    let mut kinds = Vec::new();
    for k in kind.iter().map(|k| k.trim()).filter(|k| !k.is_empty()) {
        match SearchKind::parse(k) {
            Some(k) => kinds.push(k),
            None => bail!("모르는 종류: {k} (쓸 수 있는 것: {})", SearchKind::ALL.map(|k| k.name()).join(", ")),
        }
    }
    let mut c = Client::connect(paths, true).await?;
    let r: SearchResult = c.call_as(method::SEARCH_QUERY, SearchParams { query: text::query_from_args(&words), cwd, session_id: session, kinds, limit }).await?;
    if r.indexing {
        eprintln!("porchr: 코어가 아직 색인을 따라잡는 중이라 덜 찾았을 수 있다");
    }
    let color = !json_out && std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    for h in &r.hits {
        if json_out {
            println!("{}", serde_json::to_string(h)?);
        } else {
            println!("{}", text::search_line(h, &text::local_time(h.ts), color));
        }
    }
    if r.hits.is_empty() && !json_out {
        println!("찾은 것 없음");
    }
    if r.more {
        eprintln!("porchr: {}개보다 더 있다 (--limit을 늘리거나 말을 더한다)", r.hits.len());
    }
    Ok(())
}

async fn cmd_reindex(paths: &Paths) -> Result<()> {
    if Client::connect(paths, false).await.is_ok() {
        bail!("코어가 돌고 있다. 먼저 끈다: porchr stop");
    }
    paths.ensure_dirs()?;
    let index = porchr_index_sqlite::SqliteIndex::open(&paths.index_db())?;
    let n = hub::reindex(paths, Arc::new(index))?;
    println!("색인을 다시 만들었다: 세션 {n}개 ({})", paths.index_db().display());
    Ok(())
}
