//! [`porchr_core::index::Index`]의 SQLite 구현 (ADR-0013).
//!
//! **원본이 아니다.** 지워도 코어가 다시 채운다 (`porchr reindex`, 세션을 열 때 따라잡기).
//! 그래서 색인 스키마가 바뀌면 옮기지 않고 지우고 새로 만든다.
//!
//! 검색 (ADR-0026): `search_docs`에 원래 글(`text`)과 접은 글(`folded`, `search::fold`)을 두고, FTS5 `trigram`
//! 표가 접은 글을 색인한다. 세 글자 이상인 말은 `MATCH`, 한두 글자인 말은 접은 글에서 `instr`로 찾는다
//! (trigram은 세 글자보다 짧은 말을 색인으로 못 찾는다). 접기는 Rust가 해서 SQLite의 대소문자 규칙
//! (`LIKE`는 ASCII만 가린다)과 상관없이 [`porchr_core::search::matches_all`]과 같은 뜻으로 찾는다.

// 글 두 언어 (ADR-0028·0032): locales/*.yml, 고르는 것은 porchr_core::lang (코어와 같은 프로세스의 값)
rust_i18n::i18n!("locales", fallback = "en");

#[macro_use]
extern crate rust_i18n;

use anyhow::{Context, Result};
use porchr_core::index::{Checkpoint, Index, SearchIndex, SearchQuery, SessionRow};
use porchr_core::search::{fold_str, SearchDoc};
use porchr_proto::rpc::SearchKind;
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use std::path::Path;
use std::sync::Mutex;

/// 색인 스키마 버전. 바꾸면 옛 색인은 지우고 새로 만든다 (2: 검색 표, 2026-11-06)
const INDEX_SCHEMA: i64 = 2;

/// 지우고 새로 만들 때 지우는 것 전부 (옛 스키마의 것도)
const DROP_ALL: &str = "DROP TABLE IF EXISTS sessions; DROP TABLE IF EXISTS checkpoints; DROP TABLE IF EXISTS search_fts;
     DROP TABLE IF EXISTS search_docs; DROP TABLE IF EXISTS search_progress;";

/// 검색 표. 모두 `IF NOT EXISTS`라 나중에 더한 색인(종류·시각: 보낸 글 목록)은 옛 색인 파일을 열 때 그 자리에서 만든다
/// (문서를 다시 넣을 일이 아니라 스키마 번호는 그대로)
const SEARCH_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS search_docs (
         id INTEGER PRIMARY KEY,
         session_id TEXT NOT NULL,
         kind TEXT NOT NULL,
         seq INTEGER,
         board_item TEXT,
         ts INTEGER NOT NULL,
         parent TEXT,
         text TEXT NOT NULL,
         folded TEXT NOT NULL
     );
     CREATE UNIQUE INDEX IF NOT EXISTS search_docs_message ON search_docs (session_id, seq) WHERE board_item IS NULL;
     CREATE INDEX IF NOT EXISTS search_docs_session ON search_docs (session_id);
     CREATE INDEX IF NOT EXISTS search_docs_ts ON search_docs (ts);
     CREATE INDEX IF NOT EXISTS search_docs_kind_ts ON search_docs (kind, ts);
     CREATE INDEX IF NOT EXISTS search_docs_session_kind_ts ON search_docs (session_id, kind, ts);
     CREATE VIRTUAL TABLE IF NOT EXISTS search_fts USING fts5 (
         folded, content = 'search_docs', content_rowid = 'id', tokenize = 'trigram case_sensitive 1'
     );
     CREATE TRIGGER IF NOT EXISTS search_docs_ai AFTER INSERT ON search_docs BEGIN
         INSERT INTO search_fts (rowid, folded) VALUES (new.id, new.folded);
     END;
     CREATE TRIGGER IF NOT EXISTS search_docs_ad AFTER DELETE ON search_docs BEGIN
         INSERT INTO search_fts (search_fts, rowid, folded) VALUES ('delete', old.id, old.folded);
     END;
     CREATE TABLE IF NOT EXISTS search_progress (
         session_id TEXT PRIMARY KEY,
         seq INTEGER NOT NULL
     ) WITHOUT ROWID;";

/// trigram 색인으로 찾을 수 있는 가장 짧은 말 (글자 수)
const TRIGRAM: usize = 3;

/// 종류 하나를 골라 읽을 때, 색인에 든 세션의 이 몫(1/N) 넘게 고르면 세션마다 찾지 않고 종류·시각 색인을 최신 순으로 훑는다.
/// 고른 세션이 많으면 훑다 일찍 멈추는 쪽이 빠르고(세션 500개: 26ms → 0.3ms), 적으면 세션마다 찾는 쪽이 빠르다. 종류가 둘 넘으면
/// 그 색인이 최신 순을 주지 못해 오히려 느리다. 뜻은 같고 빠르기만 다르다 (SQLite는 통계 없이 세션이 많은 `IN` 목록도 세션 색인으로 풀었다)
const SCAN_SHARE: usize = 4;

pub struct SqliteIndex {
    conn: Mutex<Connection>,
}

impl SqliteIndex {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path).with_context(|| t!("index.open_failed", path = path.display()))?;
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
            conn.execute_batch(DROP_ALL)?;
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
        conn.execute_batch(SEARCH_SCHEMA)?;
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

    fn search(&self) -> &dyn SearchIndex {
        self
    }
}

fn opt_i64(v: Option<u64>) -> Option<i64> {
    v.map(to_i64)
}

fn insert_doc(tx: &rusqlite::Transaction, d: &SearchDoc) -> Result<()> {
    tx.execute(
        "INSERT INTO search_docs (session_id, kind, seq, board_item, ts, parent, text, folded) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![d.session_id, d.kind.name(), opt_i64(d.seq), d.board_item_id, to_i64(d.ts), d.parent_tool_call_id, d.text, fold_str(&d.text)],
    )?;
    Ok(())
}

/// FTS5 글 하나 (따옴표 안은 문법 기호도 글자다)
fn fts_string(term: &str) -> String {
    format!("\"{}\"", term.replace('"', "\"\""))
}

impl SearchIndex for SqliteIndex {
    fn put_messages(&self, session_id: &str, docs: &[SearchDoc], upto: u64) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        for d in docs {
            tx.execute("DELETE FROM search_docs WHERE session_id = ?1 AND seq = ?2 AND board_item IS NULL", params![session_id, opt_i64(d.seq)])?;
            insert_doc(&tx, d)?;
        }
        tx.execute(
            "INSERT INTO search_progress (session_id, seq) VALUES (?1, ?2) ON CONFLICT(session_id) DO UPDATE SET seq = ?2",
            params![session_id, to_i64(upto)],
        )?;
        tx.commit()?;
        Ok(())
    }

    fn indexed_seq(&self, session_id: &str) -> Result<u64> {
        let conn = self.conn.lock().unwrap();
        let seq: Option<i64> =
            conn.query_row("SELECT seq FROM search_progress WHERE session_id = ?1", params![session_id], |r| r.get(0)).optional()?;
        Ok(seq.map(|s| s as u64).unwrap_or(0))
    }

    fn put_board(&self, session_id: &str, docs: &[SearchDoc]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM search_docs WHERE session_id = ?1 AND board_item IS NOT NULL", params![session_id])?;
        for d in docs {
            insert_doc(&tx, d)?;
        }
        tx.commit()?;
        Ok(())
    }

    fn remove_docs(&self, session_id: &str) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM search_docs WHERE session_id = ?1", params![session_id])?;
        tx.execute("DELETE FROM search_progress WHERE session_id = ?1", params![session_id])?;
        tx.commit()?;
        Ok(())
    }

    fn clear_docs(&self) -> Result<()> {
        // 한 줄씩 지우면(트리거) 느리다. 표를 새로 만든다
        let conn = self.conn.lock().unwrap();
        conn.execute_batch("DROP TABLE IF EXISTS search_fts; DROP TABLE IF EXISTS search_docs; DROP TABLE IF EXISTS search_progress;")?;
        conn.execute_batch(SEARCH_SCHEMA)?;
        Ok(())
    }

    fn query(&self, q: &SearchQuery) -> Result<Vec<SearchDoc>> {
        if q.terms.is_empty() {
            return Ok(vec![]);
        }
        self.page(q, 0)
    }

    fn page(&self, q: &SearchQuery, offset: usize) -> Result<Vec<SearchDoc>> {
        if q.limit == 0 || q.sessions.as_ref().is_some_and(Vec::is_empty) {
            return Ok(vec![]);
        }
        let conn = self.conn.lock().unwrap();
        let scan_by_time = q.kinds.len() == 1
            && match &q.sessions {
                Some(s) if s.len() > 1 => {
                    let indexed: i64 = conn.query_row("SELECT COUNT(*) FROM search_progress", [], |r| r.get(0))?;
                    s.len() * SCAN_SHARE >= usize::try_from(indexed).unwrap_or(usize::MAX)
                }
                _ => false,
            };
        let (long, short): (Vec<&String>, Vec<&String>) = q.terms.iter().partition(|t| t.chars().count() >= TRIGRAM);
        let mut sql = String::from("SELECT session_id, kind, seq, board_item, ts, parent, text FROM search_docs WHERE 1");
        let mut args: Vec<SqlValue> = Vec::new();
        if !long.is_empty() {
            sql.push_str(" AND id IN (SELECT rowid FROM search_fts WHERE search_fts MATCH ?)");
            args.push(SqlValue::Text(long.iter().map(|t| fts_string(t)).collect::<Vec<_>>().join(" AND ")));
        }
        for t in short {
            sql.push_str(" AND instr(folded, ?) > 0");
            args.push(SqlValue::Text(t.clone()));
        }
        if let Some(sessions) = &q.sessions {
            // `+`를 붙이면 SQLite가 이 조건에 세션 색인을 쓰지 않는다
            let column = if scan_by_time { "+session_id" } else { "session_id" };
            sql.push_str(&format!(" AND {column} IN ({})", vec!["?"; sessions.len()].join(", ")));
            args.extend(sessions.iter().map(|s| SqlValue::Text(s.clone())));
        }
        if !q.kinds.is_empty() {
            sql.push_str(&format!(" AND kind IN ({})", vec!["?"; q.kinds.len()].join(", ")));
            args.extend(q.kinds.iter().map(|k| SqlValue::Text(k.name().into())));
        }
        sql.push_str(" ORDER BY ts DESC, session_id ASC, seq DESC NULLS LAST, board_item ASC NULLS LAST LIMIT ? OFFSET ?");
        args.push(SqlValue::Integer(to_i64(q.limit as u64)));
        args.push(SqlValue::Integer(to_i64(offset as u64)));
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params_from_iter(args), |r| {
            Ok(SearchDoc {
                session_id: r.get(0)?,
                kind: SearchKind::parse(&r.get::<_, String>(1)?).unwrap_or(SearchKind::Unknown),
                seq: r.get::<_, Option<i64>>(2)?.map(|s| s as u64),
                board_item_id: r.get(3)?,
                ts: r.get::<_, i64>(4)? as u64,
                parent_tool_call_id: r.get(5)?,
                text: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

#[cfg(test)]
mod i18n_tests {
    // 번역 파일 검사: 두 언어·같은 %{이름}·쓰는 키가 다 있다·쓰지 않는 키 없음 (ADR-0028)
    porchr_client::i18n_check_tests!();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contract_in_memory() {
        porchr_core::index::contract::run(&SqliteIndex::open_in_memory().unwrap());
    }

    #[test]
    fn search_contract_in_memory() {
        let idx = SqliteIndex::open_in_memory().unwrap();
        porchr_core::index::search_contract::run(idx.search());
    }

    #[test]
    fn search_contract_on_disk_and_schema_change_drops_old_docs() {
        let path = std::env::temp_dir().join(format!("porchr-search-test-{}.sqlite", uuid::Uuid::new_v4()));
        porchr_core::index::search_contract::run(SqliteIndex::open(&path).unwrap().search());
        {
            let idx = SqliteIndex::open(&path).unwrap();
            let doc = porchr_core::search::SearchDoc {
                session_id: "s".into(),
                kind: porchr_proto::rpc::SearchKind::Agent,
                seq: Some(1),
                board_item_id: None,
                ts: 1,
                parent_tool_call_id: None,
                text: "남은 글".into(),
            };
            idx.search().put_messages("s", &[doc], 1).unwrap();
            idx.conn.lock().unwrap().pragma_update(None, "user_version", 1).unwrap();
        }
        let idx = SqliteIndex::open(&path).unwrap();
        assert_eq!(idx.search().indexed_seq("s").unwrap(), 0, "옛 스키마(1)의 색인은 지우고 새로 만든다");
        for ext in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{ext}", path.display()));
        }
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
