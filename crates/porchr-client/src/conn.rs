//! 코어 소켓에 붙는다. 코어가 없으면 `porchr daemon`을 따로 띄운다.
//! 사용자가 일부러 끈 코어를 클라이언트가 혼자 되살리지는 않는다: `autostart`는 부르는 쪽이 정한다.

use crate::paths::Paths;
use anyhow::{bail, Context, Result};
use std::fs::OpenOptions;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::net::UnixStream;

/// 띄운 코어의 소켓을 기다리는 가장 긴 때. 앞 코어가 끄는 중이면(drain으로 스스로 꺼지는 등) 새 코어는 그 코어가 에이전트를 다 닫고
/// 잠금을 놓을 때까지 기다렸다 뜬다 (`porchr daemon`): 띄운 코어가 살아 있는 동안 이만큼 기다린다
const START_WAIT: Duration = Duration::from_secs(60);

pub async fn connect_stream(paths: &Paths, autostart: bool) -> Result<UnixStream> {
    connect_stream_as(paths, autostart, None).await
}

/// [`connect_stream`]. 코어를 띄우면 `started_by`를 알린다 (`porchr daemon --started-by <이름>`: porchr-ui가 띄운 코어는 마지막 porchr-ui가
/// 닫힐 때 설정 `[core] on_ui_quit`을 따른다)
pub async fn connect_stream_as(paths: &Paths, autostart: bool, started_by: Option<&str>) -> Result<UnixStream> {
    match UnixStream::connect(&paths.socket).await {
        Ok(s) => return Ok(s),
        Err(e) if !autostart => bail!("{}", t!("conn.core_off", socket = paths.socket.display(), error = e)),
        Err(_) => {}
    }
    let mut child = start_daemon(paths, started_by)?;
    let mut plain = started_by.is_none();
    let deadline = Instant::now() + START_WAIT;
    loop {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if let Ok(s) = UnixStream::connect(&paths.socket).await {
            return Ok(s);
        }
        if let Ok(Some(status)) = child.try_wait() {
            // `--started-by`를 모르는 옛 porchr는 사용법 오류(2)로 끝난다: 인자 없이 다시 띄운다 (그 코어는 사용자가 띄운 코어처럼 돈다)
            if !plain && status.code() == Some(2) {
                plain = true;
                child = start_daemon(paths, None)?;
                continue;
            }
            // 그사이 다른 클라이언트가 띄운 코어가 먼저 떴을 수 있다
            if let Ok(s) = UnixStream::connect(&paths.socket).await {
                return Ok(s);
            }
            bail!("{}", t!("conn.core_exited", code = status.code().map(|c| c.to_string()).unwrap_or_else(|| "-".into()), log = paths.log_file().display()))
        }
        if Instant::now() >= deadline {
            bail!("{}", t!("conn.no_socket", secs = START_WAIT.as_secs(), log = paths.log_file().display()))
        }
    }
}

/// 코어 바이너리: `PORCHR_BIN`이 있으면 그것 (개발·시험용), 없으면 같은 폴더의 `porchr`, 없으면 PATH
pub fn porchr_bin() -> PathBuf {
    std::env::var_os("PORCHR_BIN").map(PathBuf::from).unwrap_or_else(|| sibling_or_path("porchr"))
}

/// UI 바이너리: `PORCHR_UI_BIN`이 있으면 그것, 없으면 같은 폴더의 `porchr-ui`, 없으면 PATH
pub fn porchr_ui_bin() -> PathBuf {
    std::env::var_os("PORCHR_UI_BIN").map(PathBuf::from).unwrap_or_else(|| sibling_or_path("porchr-ui"))
}

/// 지금 실행 중인 바이너리와 같은 폴더에 `name`이 있으면 그것, 없으면 PATH에서 찾을 이름 그대로
pub fn sibling_or_path(name: &str) -> PathBuf {
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)) {
        let p = dir.join(name);
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from(name)
}

/// 터미널과 떨어지게 새 프로세스 그룹을 주고, 출력은 로그 파일로 보낸다
fn start_daemon(paths: &Paths, started_by: Option<&str>) -> Result<std::process::Child> {
    paths.ensure_dirs()?;
    let log = OpenOptions::new().create(true).append(true).open(paths.log_file())?;
    let mut cmd = std::process::Command::new(porchr_bin());
    cmd.arg("daemon");
    if let Some(by) = started_by {
        cmd.args(["--started-by", by]);
    }
    cmd
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .process_group(0)
        .spawn()
        .with_context(|| t!("conn.spawn_failed"))
}
