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

#[cfg(test)]
mod tests {
    use super::*;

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
