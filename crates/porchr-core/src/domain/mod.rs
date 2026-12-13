//! 세션 규칙. 파일·잠금·프로세스·tokio·번역 글을 모르는 함수만 둔다: [`crate::hub::Hub`]가 사실(세션 칸, 에이전트
//! 기록과 도는 프로세스를 읽은 것)을 모아 묻고, 돌려받은 결정대로 한다. 바깥에는 `pub(crate)`.
//!
//! - [`pair`]: porchr 세션과 에이전트 대화의 짝 상태 표 (띄울 때 새로·이어 가기·fork 가운데 무엇인가, 턴 끝의 대화 id가 무엇을 바꾸나)
//! - [`claim`]: 한 에이전트 대화는 porchr 세션 하나에만
//! - [`gate`]: 이어 가거나 fork하기 전의 문 (기록이 있나 × 다른 곳에서 열려 있나)
//! - [`state`]: 세션 상태 바뀜 표 (지금 상태 × 일어난 일 → 다음 상태)
//!
//! 지금 있는 다른 규칙(권한 모드, 이름, main·sub)을 여기로 옮기는 것은 0.1.0 뒤

pub(crate) mod claim;
pub(crate) mod gate;
pub(crate) mod pair;
pub(crate) mod state;

#[cfg(test)]
mod isolation;
