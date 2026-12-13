//! 세션 규칙. 파일·잠금·프로세스·tokio·번역 글을 모르는 함수만 둔다: [`crate::hub::Hub`]가 사실(세션 칸, 에이전트
//! 기록과 도는 프로세스를 읽은 것)을 모아 묻고, 돌려받은 결정대로 한다. 바깥에는 `pub(crate)`.
//!
//! - [`pair`]: porchr 세션과 에이전트 대화의 짝 상태 표 (띄울 때 새로·이어 가기·fork 가운데 무엇인가, 턴 끝의 대화 id가 무엇을 바꾸나)
//! - [`claim`]: 한 에이전트 대화는 porchr 세션 하나에만
//! - [`gate`]: 이어 가거나 fork하기 전의 문 (기록이 있나 × 다른 곳에서 열려 있나)
//! - [`state`]: 세션 상태 바뀜 표 (지금 상태 × 일어난 일 → 다음 상태)
//! - [`sub`]: main·sub (부모가 될 수 있나, sub가 따를 권한 모드)
//! - [`clear`]: `/clear`로 세션을 가르기 (가를 수 있나, 새 세션의 main)
//! - [`delete`]: 지우기에서 sub를 같이 지우나, main으로 올리나
//!
//! 규칙이 돌려주는 거절은 타입이다 (Hub가 오류 종류 `crate::fault::Kind`로 바꾸고, 글은 RPC 서버가 읽는 쪽의 언어로 만든다)

pub(crate) mod claim;
pub(crate) mod clear;
pub(crate) mod delete;
pub(crate) mod gate;
pub(crate) mod pair;
pub(crate) mod state;
pub(crate) mod sub;

#[cfg(test)]
mod isolation;
