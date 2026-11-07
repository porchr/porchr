//! porchr 코어에 붙는다 (ADR-0001, ADR-0012). porchr CLI와 porchr-ui가 같이 쓴다.
//! - `paths`: 소켓·상태·설정·플러그인 위치 (ADR-0008)
//! - `client`: 요청을 하나씩 보내는 클라이언트 (CLI)
//! - `mux`: 요청 여러 개와 알림을 동시에 다루는 클라이언트 (UI)
//!
//! JSON-RPC 틀은 이 crate와 코어의 RPC 모듈 안에만 둔다. 전송을 바꾸면 여기만 고친다 (ADR-0012).

pub mod client;
mod conn;
pub mod mux;
pub mod paths;

pub use conn::{porchr_bin, porchr_ui_bin, sibling_or_path};

use porchr_proto::rpc::HelloResult;
use porchr_proto::PROTOCOL_VERSION;

/// 코어와 프로토콜 버전이 맞는가 (ADR-0012: 숫자가 같으면 맞다. 더하기만 한 변경은 숫자를 바꾸지 않는다)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Compat {
    Ok,
    /// 코어가 더 새 버전이다. 클라이언트(porchr-ui 등)를 올려야 한다
    CoreNewer { core: u32, client: u32 },
    /// 코어가 더 옛 버전이다. 코어(porchr)를 올려야 한다
    CoreOlder { core: u32, client: u32 },
}

impl Compat {
    pub fn of(hello: &HelloResult) -> Self {
        let (core, client) = (hello.protocol, PROTOCOL_VERSION);
        match core.cmp(&client) {
            std::cmp::Ordering::Equal => Self::Ok,
            std::cmp::Ordering::Greater => Self::CoreNewer { core, client },
            std::cmp::Ordering::Less => Self::CoreOlder { core, client },
        }
    }

    /// 사용자에게 보여 줄 말. 맞으면 None
    pub fn message(&self) -> Option<String> {
        match self {
            Self::Ok => None,
            Self::CoreNewer { core, client } => {
                Some(format!("코어의 프로토콜({core})이 이 클라이언트({client})보다 새것이다. porchr-ui를 올린다"))
            }
            Self::CoreOlder { core, client } => {
                Some(format!("코어의 프로토콜({core})이 이 클라이언트({client})보다 옛것이다. porchr를 올리고 코어를 다시 띄운다 (porchr stop)"))
            }
        }
    }
}

/// 도는 코어와 깐 porchr 바이너리의 버전이 다르다 (ADR-0029: 업그레이드는 도는 코어를 건드리지 않는다).
/// 프로토콜이 같으면 같이 돈다. 알리기만 하고, 코어를 끌지는 사용자가 정한다 (끄면 도는 턴이 끊긴다)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionGap {
    /// 도는 코어 (`core.hello`의 `core_version`)
    pub running: String,
    /// 깐 porchr 바이너리
    pub installed: String,
}

impl VersionGap {
    pub fn of(running: &str, installed: &str) -> Option<Self> {
        (running != installed).then(|| Self { running: running.into(), installed: installed.into() })
    }

    pub fn message(&self) -> String {
        format!(
            "도는 코어 {}, 깐 porchr {}: 도는 턴이 없을 때 porchr stop 하면 다음 porchr ui가 새 코어를 띄운다",
            self.running, self.installed
        )
    }
}

/// 깐 porchr 바이너리([`porchr_bin`])의 버전. `porchr --version`의 `porchr <버전>`에서 읽는다. 실행하지 못하면 None
pub async fn installed_porchr_version() -> Option<String> {
    let out = tokio::process::Command::new(porchr_bin()).arg("--version").stdin(std::process::Stdio::null()).output().await.ok()?;
    if !out.status.success() {
        return None;
    }
    parse_version(&String::from_utf8_lossy(&out.stdout))
}

fn parse_version(out: &str) -> Option<String> {
    let v = out.trim().strip_prefix("porchr ")?.trim();
    (!v.is_empty() && !v.contains(char::is_whitespace)).then(|| v.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_gap_only_when_versions_differ() {
        assert_eq!(VersionGap::of("0.1.0", "0.1.0"), None);
        let g = VersionGap::of("0.1.0", "0.1.1").unwrap();
        assert!(g.message().starts_with("도는 코어 0.1.0, 깐 porchr 0.1.1: "), "{}", g.message());
        assert_eq!(parse_version("porchr 0.1.0-dev.0\n").as_deref(), Some("0.1.0-dev.0"));
        assert_eq!(parse_version("porchr-ui 0.1.0\n"), None, "다른 바이너리의 답은 버전이 아니다");
        assert_eq!(parse_version(""), None);
    }

    fn hello(protocol: u32) -> HelloResult {
        HelloResult { core_version: "x".into(), protocol, agents: vec![] }
    }

    #[test]
    fn compat_compares_protocol_numbers() {
        assert_eq!(Compat::of(&hello(PROTOCOL_VERSION)), Compat::Ok);
        assert!(matches!(Compat::of(&hello(PROTOCOL_VERSION + 1)), Compat::CoreNewer { .. }));
        assert!(matches!(Compat::of(&hello(PROTOCOL_VERSION - 1)), Compat::CoreOlder { .. }));
        assert!(Compat::of(&hello(PROTOCOL_VERSION)).message().is_none());
    }
}
