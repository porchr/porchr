//! [`porchr_core::index::Index`]의 SQLite 구현 (ADR-0013).
//!
//! **원본이 아니다.** 지워도 코어가 다시 채운다 (`porchr reindex`, 세션을 열 때 따라잡기).
//! 그래서 색인 스키마가 바뀌면 옮기지 않고 지우고 새로 만든다.
//! 검색 색인(FTS5)은 P1 단계 6에서 더한다.

use anyhow::{Context, Result};
use porchr_core::index::{Checkpoint, Index, SessionRow};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;
use std::sync::Mutex;

/// 색인 스키마 버전. 바꾸면 옛 색인은 지우고 새로 만든다
const INDEX_SCHEMA: i64 = 1;

pub struct SqliteIndex {
    conn: Mutex<Connection>,
}

impl SqliteIndex {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path).with_context(|| format!("색인을 열 수 없다: {}", path.display()))?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version != INDEX_SCHEMA {
            // 원본이 아니니 옮기지 않는다
            conn.execute_batch("DROP TABLE IF EXISTS sessions; DROP TABLE IF EXISTS checkpoints;")?;
        }
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS sessions (
                 session_id TEXT PRIMARY KEY,
                 agent TEXT NOT NULL,
                 cwd TEXT NOT NULL,
                 created_ts INTEGER NOT NULL,
                 state TEXT NOT NULL,
                 last_seq INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS checkpoints (
                 session_id TEXT NOT NULL,
                 seq INTEGER NOT NULL,
                 byte_offset INTEGER NOT NULL,
                 PRIMARY KEY (session_id, seq)
             ) WITHOUT ROWID;",
        )?;
        conn.pragma_update(None, "user_version", INDEX_SCHEMA)?;
        Ok(Self { conn: Mutex::new(conn) })
    }
}

fn to_i64(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

impl Index for SqliteIndex {
    fn put_session(&self, row: &SessionRow) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT INTO sessions (session_id, agent, cwd, created_ts, state, last_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(session_id) DO UPDATE SET agent = ?2, cwd = ?3, created_ts = ?4, state = ?5, last_seq = ?6",
            params![row.session_id, row.agent, row.cwd, to_i64(row.created_ts), row.state, to_i64(row.last_seq)],
        )?;
        Ok(())
    }

    fn put_checkpoint(&self, session_id: &str, cp: Checkpoint) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT INTO checkpoints (session_id, seq, byte_offset) VALUES (?1, ?2, ?3)
             ON CONFLICT(session_id, seq) DO UPDATE SET byte_offset = ?3",
            params![session_id, to_i64(cp.seq), to_i64(cp.offset)],
        )?;
        Ok(())
    }

    fn checkpoint_at_or_before(&self, session_id: &str, seq: u64) -> Result<Option<Checkpoint>> {
        let conn = self.conn.lock().unwrap();
        let r = conn
            .query_row(
                "SELECT seq, byte_offset FROM checkpoints WHERE session_id = ?1 AND seq <= ?2 ORDER BY seq DESC LIMIT 1",
                params![session_id, to_i64(seq)],
                |r| Ok(Checkpoint { seq: r.get::<_, i64>(0)? as u64, offset: r.get::<_, i64>(1)? as u64 }),
            )
            .optional()?;
        Ok(r)
    }

    fn last_checkpoint(&self, session_id: &str) -> Result<Option<Checkpoint>> {
        self.checkpoint_at_or_before(session_id, u64::MAX >> 1)
    }

    fn remove_session(&self, session_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM sessions WHERE session_id = ?1", params![session_id])?;
        conn.execute("DELETE FROM checkpoints WHERE session_id = ?1", params![session_id])?;
        Ok(())
    }

    fn clear(&self) -> Result<()> {
        self.conn.lock().unwrap().execute_batch("DELETE FROM sessions; DELETE FROM checkpoints;")?;
        Ok(())
    }

    fn search(&self) -> &dyn porchr_core::index::SearchIndex {
        &porchr_core::index::NoIndex
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contract_in_memory() {
        porchr_core::index::contract::run(&SqliteIndex::open_in_memory().unwrap());
    }

    #[test]
    fn contract_on_disk_and_schema_change_drops_old_index() {
        let path = std::env::temp_dir().join(format!("porchr-index-test-{}.sqlite", uuid::Uuid::new_v4()));
        porchr_core::index::contract::run(&SqliteIndex::open(&path).unwrap());
        {
            let idx = SqliteIndex::open(&path).unwrap();
            idx.put_checkpoint("s", Checkpoint { seq: 1, offset: 0 }).unwrap();
            idx.conn.lock().unwrap().pragma_update(None, "user_version", 999).unwrap();
        }
        let idx = SqliteIndex::open(&path).unwrap();
        assert_eq!(idx.last_checkpoint("s").unwrap(), None, "스키마가 다르면 지우고 새로 만든다");
        for ext in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{ext}", path.display()));
        }
    }
}
