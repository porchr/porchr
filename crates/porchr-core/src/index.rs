//! 색인 경계 (ADR-0013). **원본은 JSONL이고, 색인은 지우고 다시 만들 수 있다.**
//!
//! - [`Index`]: 세션 목록과 seq → 파일 위치 체크포인트. 구현은 `porchr-index-sqlite`
//! - 검색 색인(`SearchIndex`)은 P1 단계 6에서 더한다
//!
//! 색인이 없거나 깨져도 코어는 돈다. 느려질 뿐이다 ([`NoIndex`]).

use anyhow::Result;

/// 몇 개 이벤트마다 위치를 적어 두나. "N번 이후 읽기"는 가장 가까운 체크포인트부터 읽는다
pub const CHECKPOINT_EVERY: u64 = 64;

/// 이 seq의 이벤트가 `events.jsonl`의 `offset` 바이트에서 시작한다
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Checkpoint {
    pub seq: u64,
    pub offset: u64,
}

/// 세션 목록의 한 줄 (색인 사본. 원본은 세션 폴더의 `session.json`과 이벤트)
#[derive(Debug, Clone, PartialEq)]
pub struct SessionRow {
    pub session_id: String,
    pub agent: String,
    pub cwd: String,
    pub created_ts: u64,
    pub state: String,
    pub last_seq: u64,
}

pub trait Index: Send + Sync {
    fn put_session(&self, row: &SessionRow) -> Result<()>;
    fn put_checkpoint(&self, session_id: &str, cp: Checkpoint) -> Result<()>;
    /// `seq` 이하에서 가장 큰 체크포인트
    fn checkpoint_at_or_before(&self, session_id: &str, seq: u64) -> Result<Option<Checkpoint>>;
    /// 이 세션의 마지막 체크포인트 (따라잡기용)
    fn last_checkpoint(&self, session_id: &str) -> Result<Option<Checkpoint>>;
    /// 세션 하나의 줄과 체크포인트를 지운다 (`session.delete`)
    fn remove_session(&self, session_id: &str) -> Result<()>;
    /// 모두 지운다 (`porchr reindex`)
    fn clear(&self) -> Result<()>;
}

/// 색인 없이 돈다. 시험용이고, SQLite를 열지 못했을 때도 쓴다
pub struct NoIndex;

impl Index for NoIndex {
    fn put_session(&self, _: &SessionRow) -> Result<()> {
        Ok(())
    }
    fn put_checkpoint(&self, _: &str, _: Checkpoint) -> Result<()> {
        Ok(())
    }
    fn checkpoint_at_or_before(&self, _: &str, _: u64) -> Result<Option<Checkpoint>> {
        Ok(None)
    }
    fn last_checkpoint(&self, _: &str) -> Result<Option<Checkpoint>> {
        Ok(None)
    }
    fn remove_session(&self, _: &str) -> Result<()> {
        Ok(())
    }
    fn clear(&self) -> Result<()> {
        Ok(())
    }
}

/// 같은 시험 묶음을 구현마다 돌린다 (p1-plan 5장 계약 시험). 구현 crate의 시험에서 부른다
pub mod contract {
    use super::*;

    pub fn run(index: &dyn Index) {
        index.clear().unwrap();
        assert_eq!(index.last_checkpoint("s").unwrap(), None);
        for (seq, offset) in [(1, 0), (65, 9000), (129, 18000)] {
            index.put_checkpoint("s", Checkpoint { seq, offset }).unwrap();
        }
        index.put_checkpoint("other", Checkpoint { seq: 1, offset: 0 }).unwrap();
        // 같은 seq를 다시 넣으면 바꾼다
        index.put_checkpoint("s", Checkpoint { seq: 129, offset: 18001 }).unwrap();
        assert_eq!(index.checkpoint_at_or_before("s", 0).unwrap(), None);
        assert_eq!(index.checkpoint_at_or_before("s", 1).unwrap(), Some(Checkpoint { seq: 1, offset: 0 }));
        assert_eq!(index.checkpoint_at_or_before("s", 100).unwrap(), Some(Checkpoint { seq: 65, offset: 9000 }));
        assert_eq!(index.checkpoint_at_or_before("s", 500).unwrap(), Some(Checkpoint { seq: 129, offset: 18001 }));
        assert_eq!(index.last_checkpoint("s").unwrap(), Some(Checkpoint { seq: 129, offset: 18001 }));
        let row = SessionRow {
            session_id: "s".into(),
            agent: "claude".into(),
            cwd: "/w".into(),
            created_ts: 1,
            state: "idle".into(),
            last_seq: 130,
        };
        index.put_session(&row).unwrap();
        index.put_session(&SessionRow { state: "running".into(), ..row }).unwrap();
        // 세션 하나를 지우면 그 세션의 체크포인트만 없어진다
        index.remove_session("s").unwrap();
        assert_eq!(index.last_checkpoint("s").unwrap(), None);
        assert_eq!(index.last_checkpoint("other").unwrap(), Some(Checkpoint { seq: 1, offset: 0 }));
        index.clear().unwrap();
        assert_eq!(index.last_checkpoint("s").unwrap(), None);
    }
}
