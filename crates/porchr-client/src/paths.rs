//! 파일 위치 (ADR-0008). porchr는 `~/.config`에 아무것도 쓰지 않는다 (dotfiles가 관리한다).
//!
//! | 종류 | 기본 위치 | 바꾸는 환경 변수 |
//! |---|---|---|
//! | 소켓 | `$TMPDIR/porchr/core.sock` | `PORCHR_SOCKET` |
//! | 상태 (세션·이벤트·색인·로그·휴지통) | `~/.local/state/porchr` | `PORCHR_STATE_DIR` |
//! | 설정 (읽기만) | `~/.config/porchr/config.toml` | `PORCHR_CONFIG`, `XDG_CONFIG_HOME` |
//! | 데이터 (플러그인) | `~/.local/share/porchr` | `PORCHR_DATA_DIR`, `XDG_DATA_HOME` |

use anyhow::{bail, Context, Result};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

/// macOS의 Unix 소켓 경로 한도 (sun_path 104바이트, 끝의 NUL 포함)
const MAX_SOCKET_PATH: usize = 103;

#[derive(Debug, Clone)]
pub struct Paths {
    pub socket: PathBuf,
    pub state: PathBuf,
    /// 사용자 설정 파일. 읽기만 하고 만들지 않는다
    pub config: PathBuf,
    /// 설치한 플러그인 등 (ADR-0011: 설치 스크립트가 여기에 깐다)
    pub data: PathBuf,
}

impl Paths {
    pub fn from_env() -> Result<Self> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let need_home = || home.clone().with_context(|| t!("paths.no_home"));
        let config = match (std::env::var_os("PORCHR_CONFIG"), std::env::var_os("XDG_CONFIG_HOME")) {
            (Some(p), _) => PathBuf::from(p),
            (None, Some(x)) => PathBuf::from(x).join("porchr/config.toml"),
            (None, None) => need_home()?.join(".config/porchr/config.toml"),
        };
        let data = match (std::env::var_os("PORCHR_DATA_DIR"), std::env::var_os("XDG_DATA_HOME")) {
            (Some(p), _) => PathBuf::from(p),
            (None, Some(x)) => PathBuf::from(x).join("porchr"),
            (None, None) => need_home()?.join(".local/share/porchr"),
        };
        let socket = match std::env::var_os("PORCHR_SOCKET") {
            Some(p) => PathBuf::from(p),
            None => std::env::temp_dir().join("porchr").join("core.sock"),
        };
        let state = match std::env::var_os("PORCHR_STATE_DIR") {
            Some(p) => PathBuf::from(p),
            None => need_home()?.join(".local/state/porchr"),
        };
        let len = socket.as_os_str().len();
        if len > MAX_SOCKET_PATH {
            bail!("{}", t!("paths.socket_too_long", len = len, max = MAX_SOCKET_PATH, path = socket.display()));
        }
        Ok(Self { socket, state, config, data })
    }

    pub fn sessions_dir(&self) -> PathBuf {
        self.state.join("sessions")
    }

    /// 지운 세션 (`session.delete`). 세션 폴더를 통째로 옮겨 둔다. 되살리려면 코어를 끄고 `sessions/`로 되돌린다
    pub fn trash_dir(&self) -> PathBuf {
        self.state.join("trash")
    }

    /// 다시 만들 수 있는 색인 (ADR-0013). 지워도 된다
    pub fn index_db(&self) -> PathBuf {
        self.state.join("index.sqlite")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.state.join("logs")
    }

    pub fn log_file(&self) -> PathBuf {
        self.logs_dir().join("core.log")
    }

    pub fn lock_file(&self) -> PathBuf {
        self.state.join("core.lock")
    }

    /// 설치한 플러그인. 플러그인마다 `<이름>/porchr-plugin.toml`이 있다
    pub fn plugins_dir(&self) -> PathBuf {
        self.data.join("plugins")
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        if let Some(dir) = self.socket.parent() {
            fs::create_dir_all(dir).with_context(|| t!("paths.mkdir_failed", path = dir.display()))?;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
        fs::create_dir_all(self.sessions_dir())?;
        fs::create_dir_all(self.logs_dir())?;
        Ok(())
    }
}
