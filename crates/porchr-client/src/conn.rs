//! 코어 소켓에 붙는다. 코어가 없으면 `porchr daemon`을 따로 띄운다.
//! 사용자가 일부러 끈 코어를 클라이언트가 혼자 되살리지는 않는다: `autostart`는 부르는 쪽이 정한다.

use crate::paths::Paths;
use anyhow::{bail, Context, Result};
use std::fs::OpenOptions;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::net::UnixStream;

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
    start_daemon(paths, started_by)?;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if let Ok(s) = UnixStream::connect(&paths.socket).await {
            return Ok(s);
        }
    }
    bail!("{}", t!("conn.no_socket", log = paths.log_file().display()))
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
fn start_daemon(paths: &Paths, started_by: Option<&str>) -> Result<()> {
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
        .with_context(|| t!("conn.spawn_failed"))?;
    Ok(())
}
