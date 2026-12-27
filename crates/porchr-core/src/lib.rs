//! porchr 코어 라이브러리. 바이너리는 `crates/porchr`.
//!
//! 경계 (바꿀 수도 있는 의존은 가장자리에 둔다):
//! - 에이전트: [`adapter::AgentAdapter`] — 구현은 `porchr-claude`(Claude Code), `porchr-acp`(ACP로 말하는 에이전트)
//! - 저장: [`store::EventLog`](JSONL 원본, 이 crate)와 [`index::Index`](다시 만들 수 있는 색인, `porchr-index-sqlite`)
//! - UI 통신: [`rpc`] 모듈과 `porchr-client` 안에만 JSON-RPC 틀이 있다

// 글 두 언어: locales/*.yml, 고르는 것은 porchr_client::lang
rust_i18n::i18n!("locales", fallback = "en");

#[macro_use]
extern crate rust_i18n;

#[macro_use]
pub mod log;
pub mod adapter;
pub mod agents;
pub mod awake;
pub mod canvas;
pub mod child;
pub mod commands;
pub mod compactions;
pub mod config;
pub mod conversation;
pub(crate) mod domain;
pub mod fault;
pub mod files;
pub mod flow;
pub mod hub;
pub mod images;
pub mod inbox;
pub mod limits;
pub mod index;
pub mod mcp;
pub mod raw;
pub mod route;
pub mod rpc;
pub mod search;
pub mod session;
pub mod setup;
pub mod spec;
pub mod store;
pub mod tokens;
pub mod usage;
#[cfg(test)]
pub(crate) mod testdir;

pub use log::now_ms;
/// 글 언어 (어댑터 crate가 쓴다)
pub use porchr_client::lang;

/// 이 porchr의 버전 (원본의 실행 머리줄, `agent_launch.porchrVersion`)
pub const PORCHR_VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod i18n_tests {
    // 번역 파일 검사: 두 언어·같은 %{이름}·쓰는 키가 다 있다·쓰지 않는 키 없음
    porchr_client::i18n_check_tests!();
}
