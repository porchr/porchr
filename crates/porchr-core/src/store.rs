//! 이벤트 저장 (ADR-0013). 세션 폴더(`~/.local/state/porchr/sessions/<id>/`)마다:
//! - `events.jsonl`: 공통 이벤트 (seq가 붙은 봉투). **원본이다.** 붙여 쓰기만 한다
//! - `raw.jsonl`: CLI와 주고받은 원본 전부 (`{"ts","dir","msg"}`)
//! - `session.json`: 세션 메타
//!
//! "N번 이후 읽기"는 색인의 체크포인트에서 시작한다. 색인이 없으면 처음부터 읽는다.

use crate::adapter::RawDir;
use crate::index::{Checkpoint, Index, CHECKPOINT_EVERY};
use crate::log::now_ms;
use anyhow::{Context, Result};
use porchr_proto::{Event, EventBody};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// `session.json`의 형식. P0 세션은 이 필드가 없다(0) → 코어가 건너뛴다
pub const SESSION_FORMAT: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionMeta {
    #[serde(default)]
    pub format: u32,
    pub session_id: String,
    pub agent: String,
    pub cwd: PathBuf,
    pub created_ts: u64,
    pub started: bool,
    /// CLI에 넘길 권한 모드 (ADR-0009). 세션 옵션이면 만들 때, 아니면 claude를 처음 띄울 때 정한다 (ADR-0024,
    /// first-run.md 3장 4번). 이어가기로 다시 띄울 때도 같은 값을 쓴다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    /// 그 값을 정한 곳. 이 칸이 생기기 전(2026-11-07) 세션은 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_origin: Option<porchr_proto::ValueOrigin>,
    /// 보낸 질문 수 (턴 번호)
    #[serde(default)]
    pub turns: u64,
    /// 마지막 턴이 시작된 seq. 코어가 다시 뜰 때 이 턴만 읽어서 닫을지 본다
    #[serde(default)]
    pub turn_start_seq: u64,
    /// 사람이 알아보는 이름: 첫 질문의 앞부분
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

pub fn write_meta(dir: &Path, meta: &SessionMeta) -> Result<()> {
    fs::create_dir_all(dir)?;
    let tmp = dir.join("session.json.tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(meta)?)?;
    fs::rename(&tmp, dir.join("session.json"))?;
    Ok(())
}

pub fn read_meta(dir: &Path) -> Result<SessionMeta> {
    let path = dir.join("session.json");
    let bytes = fs::read(&path).with_context(|| format!("{} 를 읽을 수 없다", path.display()))?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// P0의 `session.json`인가 (필드가 snake_case다: `session_id`)
pub fn is_p0_meta(dir: &Path) -> bool {
    fs::read(dir.join("session.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .is_some_and(|v| v.get("session_id").is_some() && v.get("sessionId").is_none())
}

/// 쓰는 쪽. 세션이 하나 쥔다
pub trait EventLog: Send {
    fn last_seq(&self) -> u64;
    fn append(&mut self, body: EventBody) -> Result<Event>;
    fn append_raw(&mut self, dir: RawDir, msg: &Value) -> Result<()>;
}

/// 읽는 쪽. 쓰는 쪽과 따로 돌아서, 긴 기록을 읽는 동안 이벤트 쓰기를 막지 않는다
pub trait EventReader: Send + Sync {
    /// `after` 다음 seq부터 끝까지
    fn read_after(&self, after: u64) -> Result<Vec<Event>>;
}

pub struct JsonlEventLog {
    session_id: String,
    events: File,
    raw: File,
    last_seq: u64,
    /// events.jsonl의 길이 (다음 줄이 시작할 위치)
    len: u64,
    index: Arc<dyn Index>,
}

impl JsonlEventLog {
    /// 연다. 끊긴 마지막 줄을 정리하고, 마지막 seq를 끝에서 읽고, 색인이 뒤처졌으면 따라잡는다
    pub fn open(dir: &Path, session_id: &str, index: Arc<dyn Index>) -> Result<(Self, Arc<JsonlReader>)> {
        fs::create_dir_all(dir)?;
        let path = dir.join("events.jsonl");
        let mut events = OpenOptions::new().create(true).read(true).append(true).open(&path)?;
        ensure_trailing_newline(&mut events)?;
        let mut raw = OpenOptions::new().create(true).read(true).append(true).open(dir.join("raw.jsonl"))?;
        ensure_trailing_newline(&mut raw)?;
        let len = events.metadata()?.len();
        let last_seq = last_seq_from_tail(&path)?;
        let reader = Arc::new(JsonlReader { path, session_id: session_id.to_string(), index: index.clone() });
        reader.catch_up_index(last_seq);
        Ok((Self { session_id: session_id.to_string(), events, raw, last_seq, len, index }, reader))
    }
}

impl EventLog for JsonlEventLog {
    fn last_seq(&self) -> u64 {
        self.last_seq
    }

    fn append(&mut self, body: EventBody) -> Result<Event> {
        let ev = Event { seq: self.last_seq + 1, session_id: self.session_id.clone(), ts: now_ms(), body };
        let mut line = serde_json::to_string(&ev)?;
        line.push('\n');
        let offset = self.len;
        self.events.write_all(line.as_bytes())?;
        self.len += line.len() as u64;
        self.last_seq = ev.seq;
        if ev.seq % CHECKPOINT_EVERY == 1 {
            if let Err(e) = self.index.put_checkpoint(&self.session_id, Checkpoint { seq: ev.seq, offset }) {
                plog!("세션 {}: 색인에 쓰지 못했다 (원본은 괜찮다): {e:#}", self.session_id);
            }
        }
        Ok(ev)
    }

    fn append_raw(&mut self, dir: RawDir, msg: &Value) -> Result<()> {
        let mut line = serde_json::to_string(&json!({"ts": now_ms(), "dir": dir.name(), "msg": msg}))?;
        line.push('\n');
        self.raw.write_all(line.as_bytes())?;
        Ok(())
    }
}

pub struct JsonlReader {
    path: PathBuf,
    session_id: String,
    index: Arc<dyn Index>,
}

impl JsonlReader {
    /// `from`(바이트)부터 읽으며 `f(seq, 줄 시작 위치, 이벤트)`를 부른다. 읽을 수 없는 줄은 건너뛴다
    fn scan(&self, from: u64, mut f: impl FnMut(u64, Event)) -> Result<()> {
        let mut file = match File::open(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        file.seek(SeekFrom::Start(from))?;
        let mut rd = BufReader::new(file);
        let mut offset = from;
        let mut buf = String::new();
        loop {
            buf.clear();
            let n = rd.read_line(&mut buf)?;
            if n == 0 {
                break;
            }
            let start = offset;
            offset += n as u64;
            if !buf.ends_with('\n') {
                break; // 쓰는 중인 마지막 줄
            }
            let line = buf.trim_end();
            if line.is_empty() {
                continue;
            }
            match serde_json::from_str::<Event>(line) {
                Ok(ev) => f(start, ev),
                Err(e) => plog!("{}: 읽을 수 없는 줄을 건너뛴다 (위치 {start}): {e}", self.path.display()),
            }
        }
        Ok(())
    }

    /// 색인의 마지막 체크포인트 뒤로 빠진 체크포인트를 채운다
    fn catch_up_index(&self, last_seq: u64) {
        let last = self.index.last_checkpoint(&self.session_id).unwrap_or(None);
        let behind = match last {
            None => last_seq >= 1,
            Some(cp) => cp.seq + CHECKPOINT_EVERY <= last_seq,
        };
        if !behind {
            return;
        }
        let from = last.map(|c| c.offset).unwrap_or(0);
        let mut added = 0;
        let r = self.scan(from, |offset, ev| {
            if ev.seq % CHECKPOINT_EVERY == 1
                && last.is_none_or(|c| ev.seq > c.seq)
                && self.index.put_checkpoint(&self.session_id, Checkpoint { seq: ev.seq, offset }).is_ok()
            {
                added += 1;
            }
        });
        if let Err(e) = r {
            plog!("세션 {}: 색인을 따라잡지 못했다: {e:#}", self.session_id);
        } else if added > 0 {
            plog!("세션 {}: 색인 체크포인트 {added}개를 채웠다", self.session_id);
        }
    }
}

impl EventReader for JsonlReader {
    fn read_after(&self, after: u64) -> Result<Vec<Event>> {
        let from = self.index.checkpoint_at_or_before(&self.session_id, after + 1).unwrap_or(None).map(|c| c.offset).unwrap_or(0);
        let mut out = Vec::new();
        self.scan(from, |_, ev| {
            if ev.seq > after {
                out.push(ev);
            }
        })?;
        Ok(out)
    }
}

/// 끝에서부터 읽어 마지막으로 읽히는 줄의 seq를 찾는다. 줄이 아주 길면 처음부터 읽는다
fn last_seq_from_tail(path: &Path) -> Result<u64> {
    const TAIL: u64 = 256 * 1024;
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    if len == 0 {
        return Ok(0);
    }
    let start = len.saturating_sub(TAIL);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::with_capacity((len - start) as usize);
    f.read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf);
    // 맨 앞 줄은 중간부터일 수 있으니(start > 0) 빼고 본다
    let lines: Vec<&str> = text.split('\n').collect();
    let skip_first = start > 0;
    for (i, line) in lines.iter().enumerate().rev() {
        if skip_first && i == 0 {
            break;
        }
        if let Ok(ev) = serde_json::from_str::<Event>(line.trim()) {
            return Ok(ev.seq);
        }
    }
    // 끝 부분에 읽히는 줄이 없다: 처음부터 읽는다
    let mut last = 0;
    for line in BufReader::new(File::open(path)?).lines() {
        if let Ok(ev) = serde_json::from_str::<Event>(line?.trim()) {
            last = ev.seq;
        }
    }
    Ok(last)
}

/// 마지막 줄이 줄바꿈 없이 끊겨 있으면 줄바꿈을 붙인다. 그래야 다음 줄이 이어 붙지 않는다.
fn ensure_trailing_newline(f: &mut File) -> Result<()> {
    let len = f.metadata()?.len();
    if len == 0 {
        return Ok(());
    }
    f.seek(SeekFrom::Start(len - 1))?;
    let mut b = [0u8; 1];
    f.read_exact(&mut b)?;
    if b[0] != b'\n' {
        f.write_all(b"\n")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::NoIndex;
    use porchr_proto::ContentChunk;
    use std::sync::Mutex;

    fn tmp() -> PathBuf {
        std::env::temp_dir().join(format!("porchr-store-test-{}", uuid::Uuid::new_v4()))
    }

    fn msg(i: u64) -> EventBody {
        EventBody::UserMessageChunk(ContentChunk::text(format!("q{i}"), None))
    }

    /// 체크포인트를 메모리에 드는 색인 (시험용)
    #[derive(Default)]
    struct MemIndex(Mutex<Vec<(String, Checkpoint)>>);

    impl Index for MemIndex {
        fn put_session(&self, _: &crate::index::SessionRow) -> Result<()> {
            Ok(())
        }
        fn put_checkpoint(&self, s: &str, cp: Checkpoint) -> Result<()> {
            let mut g = self.0.lock().unwrap();
            g.retain(|(id, c)| !(id == s && c.seq == cp.seq));
            g.push((s.into(), cp));
            Ok(())
        }
        fn checkpoint_at_or_before(&self, s: &str, seq: u64) -> Result<Option<Checkpoint>> {
            Ok(self.0.lock().unwrap().iter().filter(|(id, c)| id == s && c.seq <= seq).map(|(_, c)| *c).max_by_key(|c| c.seq))
        }
        fn last_checkpoint(&self, s: &str) -> Result<Option<Checkpoint>> {
            Ok(self.0.lock().unwrap().iter().filter(|(id, _)| id == s).map(|(_, c)| *c).max_by_key(|c| c.seq))
        }
        fn remove_session(&self, s: &str) -> Result<()> {
            self.0.lock().unwrap().retain(|(id, _)| id != s);
            Ok(())
        }
        fn clear(&self) -> Result<()> {
            self.0.lock().unwrap().clear();
            Ok(())
        }
        fn search(&self) -> &dyn crate::index::SearchIndex {
            &NoIndex
        }
    }

    #[test]
    fn append_and_read_after_without_index() {
        let dir = tmp();
        let (mut log, rd) = JsonlEventLog::open(&dir, "s", Arc::new(NoIndex)).unwrap();
        for i in 0..3 {
            log.append(msg(i)).unwrap();
        }
        assert_eq!(log.last_seq(), 3);
        let after1: Vec<u64> = rd.read_after(1).unwrap().iter().map(|e| e.seq).collect();
        assert_eq!(after1, vec![2, 3]);
        drop(log);

        // 끊긴 줄이 있어도 다시 열면 이어서 쓴다
        let mut f = OpenOptions::new().append(true).open(dir.join("events.jsonl")).unwrap();
        f.write_all(br#"{"seq":4,"sess"#).unwrap();
        drop(f);
        let (mut log, rd) = JsonlEventLog::open(&dir, "s", Arc::new(NoIndex)).unwrap();
        assert_eq!(log.last_seq(), 3);
        assert_eq!(log.append(EventBody::error("e")).unwrap().seq, 4);
        assert_eq!(rd.read_after(0).unwrap().len(), 4);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn checkpoints_make_read_after_start_near_the_end_and_catch_up_on_open() {
        let dir = tmp();
        let index = Arc::new(MemIndex::default());
        let (mut log, rd) = JsonlEventLog::open(&dir, "s", index.clone()).unwrap();
        for i in 0..200 {
            log.append(msg(i)).unwrap();
        }
        // seq 1, 65, 129, 193에 체크포인트
        assert_eq!(index.last_checkpoint("s").unwrap().map(|c| c.seq), Some(193));
        let got: Vec<u64> = rd.read_after(150).unwrap().iter().map(|e| e.seq).collect();
        assert_eq!(got, (151..=200).collect::<Vec<_>>());
        drop(log);

        // 색인을 잃어도(지움) 다시 열 때 채운다
        index.clear().unwrap();
        let (_log, rd) = JsonlEventLog::open(&dir, "s", index.clone()).unwrap();
        assert_eq!(index.last_checkpoint("s").unwrap().map(|c| c.seq), Some(193));
        assert_eq!(rd.read_after(198).unwrap().len(), 2);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn last_seq_comes_from_the_tail() {
        let dir = tmp();
        let (mut log, _) = JsonlEventLog::open(&dir, "s", Arc::new(NoIndex)).unwrap();
        for i in 0..5000 {
            log.append(msg(i)).unwrap();
        }
        drop(log);
        assert_eq!(last_seq_from_tail(&dir.join("events.jsonl")).unwrap(), 5000);
        fs::remove_dir_all(&dir).unwrap();
    }
}
