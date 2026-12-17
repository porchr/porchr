//! 이벤트 저장. 세션 폴더(`~/.local/state/porchr/sessions/<id>/`)마다:
//! - `events.jsonl`: 공통 이벤트 (seq가 붙은 봉투). **원본이다.** 붙여 쓰기만 한다
//! - `raw.jsonl`: CLI와 주고받은 원본 전부 (`crate::raw`)
//! - `session.json`: 세션 메타
//!
//! "N번 이후 읽기"는 색인의 체크포인트에서 시작한다. 색인이 없으면 처음부터 읽는다.

use crate::adapter::RawIo;
use crate::raw::RawWriter;
use crate::index::{Checkpoint, Index, CHECKPOINT_EVERY};
use crate::log::now_ms;
use anyhow::{Context, Result};
use porchr_proto::{Event, EventBody};
use serde_json::Value;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// `session.json`의 모양과 형식은 저장 형식 계약(porchr-proto `store`)에 있다
pub use porchr_proto::store::{SessionMeta, SESSION_FORMAT};

pub fn write_meta(dir: &Path, meta: &SessionMeta) -> Result<()> {
    fs::create_dir_all(dir)?;
    let tmp = dir.join("session.json.tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(meta)?)?;
    fs::rename(&tmp, dir.join("session.json"))?;
    Ok(())
}

pub fn read_meta(dir: &Path) -> Result<SessionMeta> {
    let path = dir.join("session.json");
    let bytes = fs::read(&path).with_context(|| t!("store.read_failed", path = path.display()))?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// `session.json`의 `format`만 (모양이 이 porchr와 달라도 읽힌다). 읽을 수 없으면 None
pub fn meta_format(dir: &Path) -> Option<u32> {
    #[derive(serde::Deserialize)]
    struct FormatOnly {
        format: Option<u32>,
    }
    let bytes = fs::read(dir.join("session.json")).ok()?;
    serde_json::from_slice::<FormatOnly>(&bytes).ok()?.format
}

/// 이벤트 원본에서 찾은 세션의 출처 (porchr#10): 첫 `agent_session_adopted`(폴더 빼고), `session_forked`의 `forkedTo` 모두 (차례대로)
#[derive(Debug, Default, PartialEq)]
pub struct Origins {
    pub adopted_from: Option<porchr_proto::AdoptedFrom>,
    pub forked_to: Vec<String>,
}

/// `events.jsonl`에서 출처 이벤트를 찾는다. 세션 기록은 수십 MB일 수 있어 줄마다 JSON을 풀지 않고 그 종류(`"kind":"…"`)가 든 줄만 푼다
/// (글 안의 따옴표는 `\"`로 적혀 이 모양에 맞지 않는다. 이벤트 안의 JSON 값이 맞으면 풀어 보고 그 종류가 아니면 둔다). 읽을 수 없는 줄은
/// 건너뛴다. 파일이 없으면 빈 것
pub fn read_origins(dir: &Path) -> Result<Origins> {
    let path = dir.join("events.jsonl");
    let file = match File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Origins::default()),
        Err(e) => return Err(e.into()),
    };
    let adopted = memchr::memmem::Finder::new(br#""kind":"agent_session_adopted""#);
    let forked = memchr::memmem::Finder::new(br#""kind":"session_forked""#);
    let mut rd = BufReader::with_capacity(1 << 20, file);
    let mut line = Vec::new();
    let mut out = Origins::default();
    let mut offset = 0u64;
    loop {
        line.clear();
        let n = rd.read_until(b'\n', &mut line)?;
        if n == 0 {
            break;
        }
        let start = offset;
        offset += n as u64;
        let maybe_adopted = out.adopted_from.is_none() && adopted.find(&line).is_some();
        if !maybe_adopted && forked.find(&line).is_none() {
            continue;
        }
        match serde_json::from_slice::<Event>(&line) {
            Ok(Event { body: EventBody::AgentSessionAdopted(a), .. }) if out.adopted_from.is_none() => {
                out.adopted_from = Some(porchr_proto::AdoptedFrom { agent_session_id: a.agent_session_id, fork: a.fork, title: a.title });
            }
            Ok(Event { body: EventBody::SessionForked(porchr_proto::SessionForked { forked_to: Some(to), .. }), .. }) => out.forked_to.push(to),
            Ok(_) => {}
            Err(e) => plog!("{}", t!("store.skip_bad_line", path = path.display(), offset = start, error = e)),
        }
    }
    Ok(out)
}

/// 출처 칸(`adoptedFrom`·`forkedTo`)이 생기기 전의 세션(`originsFilled`가 없다)이면 이벤트에서 채워 `session.json`에 쓴다 (porchr#10, 한 번만).
/// 이미 적힌 `adoptedFrom`은 둔다. `forkedTo`는 이벤트의 차례에, 적혀 있지만 이벤트에 없는 것을 뒤에 붙인다. 채웠으면 true.
/// 이벤트를 읽지 못하면 메타는 그대로 (다음에 다시), 쓰지 못하면 메모리의 메타는 채운 채로 오류
pub fn fill_origins(dir: &Path, meta: &mut SessionMeta) -> Result<bool> {
    if meta.origins_filled {
        return Ok(false);
    }
    let found = read_origins(dir)?;
    if meta.adopted_from.is_none() {
        meta.adopted_from = found.adopted_from;
    }
    let mut to = found.forked_to;
    for id in std::mem::take(&mut meta.forked_to) {
        if !to.contains(&id) {
            to.push(id);
        }
    }
    meta.forked_to = to;
    meta.origins_filled = true;
    write_meta(dir, meta)?;
    Ok(true)
}

/// 프로토타입의 `session.json`인가 (필드가 snake_case다: `session_id`)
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
    fn append_raw(&mut self, io: RawIo<'_>) -> Result<()>;
    /// 원본의 실행 머리줄 (CLI를 띄울 때마다)
    fn append_run(&mut self, header: &porchr_proto::store::RunHeader) -> Result<()>;
    /// 원본의 지금 조각을 닫는다. 닫은 파일
    fn seal_raw(&mut self) -> Result<Option<PathBuf>>;
}

/// 읽는 쪽. 쓰는 쪽과 따로 돌아서, 긴 기록을 읽는 동안 이벤트 쓰기를 막지 않는다
pub trait EventReader: Send + Sync {
    /// `after` 다음 seq부터 끝까지
    fn read_after(&self, after: u64) -> Result<Vec<Event>>;

    /// `after` 다음 seq부터 `upto`까지 (그 뒤는 읽지 않는다)
    fn read_between(&self, after: u64, upto: u64) -> Result<Vec<Event>> {
        Ok(self.read_after(after)?.into_iter().take_while(|e| e.seq <= upto).collect())
    }
}

pub struct JsonlEventLog {
    session_id: String,
    events: File,
    raw: RawWriter,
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
        crate::raw::ensure_trailing_newline(&mut events)?;
        let raw = RawWriter::new(dir);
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
                plog!("{}", t!("store.index_write_failed", id = self.session_id, error = format!("{e:#}")));
            }
        }
        Ok(ev)
    }

    fn append_raw(&mut self, io: RawIo<'_>) -> Result<()> {
        self.raw.append(now_ms(), &io)
    }

    fn append_run(&mut self, header: &porchr_proto::store::RunHeader) -> Result<()> {
        self.raw.append_run(header)
    }

    fn seal_raw(&mut self) -> Result<Option<PathBuf>> {
        self.raw.seal()
    }
}

pub struct JsonlReader {
    path: PathBuf,
    session_id: String,
    index: Arc<dyn Index>,
}

impl JsonlReader {
    /// `from`(바이트)부터 읽으며 `f(줄 시작 위치, 이벤트)`를 부른다. 읽을 수 없는 줄은 건너뛴다
    fn scan(&self, from: u64, mut f: impl FnMut(u64, Event)) -> Result<()> {
        self.scan_while(from, 0, |offset, ev| {
            f(offset, ev);
            true
        })
    }

    /// [`Self::scan`]과 같고 `f`가 false를 돌려주면 그 줄에서 그만 읽는다. 줄 머리의 seq가 `skip` 이하인 줄은 풀지 않고 건너뛴다
    /// ([`line_seq`]: 체크포인트에서 찾는 seq까지 가는 동안 큰 줄을 다 풀지 않게)
    fn scan_while(&self, from: u64, skip: u64, mut f: impl FnMut(u64, Event) -> bool) -> Result<()> {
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
            if line.is_empty() || line_seq(line).is_some_and(|s| s <= skip) {
                continue;
            }
            match serde_json::from_str::<Event>(line) {
                Ok(ev) => {
                    if !f(start, ev) {
                        break;
                    }
                }
                Err(e) => plog!("{}", t!("store.skip_bad_line", path = self.path.display(), offset = start, error = e)),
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
            plog!("{}", t!("store.index_catch_up_failed", id = self.session_id, error = format!("{e:#}")));
        } else if added > 0 {
            plog!("{}", t!("store.index_checkpoints_added", id = self.session_id, n = added));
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

    fn read_between(&self, after: u64, upto: u64) -> Result<Vec<Event>> {
        let from = self.index.checkpoint_at_or_before(&self.session_id, after + 1).unwrap_or(None).map(|c| c.offset).unwrap_or(0);
        let mut out = Vec::new();
        self.scan_while(from, after, |_, ev| {
            if ev.seq > upto {
                return false;
            }
            if ev.seq > after {
                out.push(ev);
            }
            true
        })?;
        Ok(out)
    }
}

/// 줄 머리의 seq: 이벤트 줄은 `{"seq":N,`로 시작한다 (봉투의 첫 칸). 그 모양이 아니면 없다 (풀어 봐야 안다)
fn line_seq(line: &str) -> Option<u64> {
    let rest = line.strip_prefix("{\"seq\":")?;
    let end = rest.find(|c: char| !c.is_ascii_digit())?;
    if end == 0 || !rest[end..].starts_with(',') {
        return None;
    }
    rest[..end].parse().ok()
}

/// 세션 폴더의 마지막 이벤트 seq (이벤트가 없으면 0)
pub(crate) fn last_seq(dir: &Path) -> Result<u64> {
    let path = dir.join("events.jsonl");
    if !path.exists() {
        return Ok(0);
    }
    last_seq_from_tail(&path)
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

    /// 사이만 읽는다 (결과)
    #[test]
    fn read_between_stops_after_upto() {
        let dir = tmp();
        let index = Arc::new(MemIndex::default());
        let (mut log, rd) = JsonlEventLog::open(&dir, "s", index.clone()).unwrap();
        for i in 0..150 {
            log.append(msg(i)).unwrap();
        }
        let seqs = |v: Vec<Event>| v.iter().map(|e| e.seq).collect::<Vec<u64>>();
        assert_eq!(seqs(rd.read_between(70, 73).unwrap()), vec![71, 72, 73]);
        assert_eq!(seqs(rd.read_between(148, 200).unwrap()), vec![149, 150], "끝을 넘으면 있는 데까지");
        assert!(rd.read_between(150, 160).unwrap().is_empty());
        // 체크포인트에서 시작한다: seq 65 체크포인트가 75째 줄을 가리키게 바꾸면 그 앞(71~73)은 읽지 않는다 (처음부터 읽으면 나온다)
        let at75 = rd.read_after(0).unwrap().len();
        assert_eq!(at75, 150);
        let mut offset = 0u64;
        for (i, l) in fs::read_to_string(dir.join("events.jsonl")).unwrap().lines().enumerate() {
            if i == 74 {
                break;
            }
            offset += l.len() as u64 + 1;
        }
        index.put_checkpoint("s", Checkpoint { seq: 65, offset }).unwrap();
        assert_eq!(seqs(rd.read_between(72, 76).unwrap()), vec![75, 76], "체크포인트가 가리킨 줄부터");
        drop(log);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// 읽는 길: 체크포인트에서 시작하고, 머리의 seq가 `skip` 이하인 줄은 풀지 않고, `f`가 false면 그 줄에서 그만
    #[test]
    fn scan_while_skips_by_the_head_and_stops() {
        let dir = tmp();
        let index = Arc::new(MemIndex::default());
        let (mut log, rd) = JsonlEventLog::open(&dir, "s", index.clone()).unwrap();
        for i in 0..150 {
            log.append(msg(i)).unwrap();
        }
        let from = index.checkpoint_at_or_before("s", 71).unwrap().unwrap();
        assert_eq!(from.seq, 65);
        let mut seen = vec![];
        rd.scan_while(from.offset, 70, |_, ev| {
            seen.push(ev.seq);
            ev.seq < 73
        })
        .unwrap();
        assert_eq!(seen, vec![71, 72, 73], "65~70은 풀지 않고, 73에서 그만");
        assert_eq!(line_seq(r#"{"seq":42,"sessionId":"s"}"#), Some(42));
        assert_eq!(line_seq(r#"{"sessionId":"s","seq":42}"#), None, "다른 모양은 풀어 본다");
        assert_eq!(line_seq(r#"{"seq":42}"#), None);
        assert_eq!(line_seq(r#"{"seq":,"#), None);
        drop(log);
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

    /// porchr#10: 옛 세션의 출처는 이벤트에서 (첫 agent_session_adopted, session_forked의 forkedTo 모두 차례대로). 그 종류가 든 줄만 풀고,
    /// 글 안의 같은 글자·forkedFrom·깨진 줄은 건너뛴다. 채우면 session.json에 쓰고 다음에는 읽지 않는다
    #[test]
    fn origins_are_filled_once_from_the_events() {
        use porchr_proto::{AdoptedFrom, AgentSessionAdopted, SessionForked};
        let dir = tmp();
        let (mut log, _) = JsonlEventLog::open(&dir, "s", Arc::new(NoIndex)).unwrap();
        let adopted = |id: &str| EventBody::AgentSessionAdopted(AgentSessionAdopted { agent_session_id: id.into(), cwd: "/w".into(), fork: true, title: Some("바깥".into()) });
        let forked = |from: Option<&str>, to: Option<&str>| EventBody::SessionForked(SessionForked { forked_from: from.map(String::from), forked_to: to.map(String::from) });
        log.append(adopted("c1")).unwrap();
        log.append(msg(1)).unwrap();
        log.append(EventBody::UserMessageChunk(ContentChunk::text(r#"{"kind":"session_forked","payload":{"forkedTo":"글"}}"#, None))).unwrap();
        log.append(forked(None, Some("b1"))).unwrap();
        log.append(forked(Some("앞"), None)).unwrap();
        log.append(adopted("c2")).unwrap();
        log.append(forked(None, Some("b2"))).unwrap();
        drop(log);
        let mut f = OpenOptions::new().append(true).open(dir.join("events.jsonl")).unwrap();
        f.write_all(b"{\"seq\":9,\"kind\":\"session_forked\",\"payload\n").unwrap();
        drop(f);
        let first = Some(AdoptedFrom { agent_session_id: "c1".into(), fork: true, title: Some("바깥".into()) });
        assert_eq!(read_origins(&dir).unwrap(), Origins { adopted_from: first.clone(), forked_to: vec!["b1".into(), "b2".into()] });
        assert_eq!(read_origins(&dir.join("없는 폴더")).unwrap(), Origins::default(), "이벤트가 없으면 빈 것");

        // 이 코어가 이미 더한 forkedTo는 이벤트 차례 뒤에 (이벤트에 없는 것만), 이미 적힌 adoptedFrom은 둔다
        let mut meta: SessionMeta = serde_json::from_value(serde_json::json!({"format": 1, "sessionId": "s", "agent": "claude", "cwd": "/w", "createdTs": 0, "started": true, "forkedTo": ["b2", "b3"]})).unwrap();
        assert!(fill_origins(&dir, &mut meta).unwrap());
        assert_eq!((meta.adopted_from.clone(), meta.forked_to.clone(), meta.origins_filled), (first.clone(), vec!["b1".into(), "b2".into(), "b3".into()], true));
        let json = |m: &SessionMeta| serde_json::to_value(m).unwrap();
        assert_eq!(json(&read_meta(&dir).unwrap()), json(&meta), "session.json에 쓴다");
        // 한 번만: 다음에는 이벤트를 읽지 않는다 (읽을 수 없게 해 둬도 그대로)
        fs::rename(dir.join("events.jsonl"), dir.join("events.away")).unwrap();
        fs::create_dir(dir.join("events.jsonl")).unwrap();
        let mut again = read_meta(&dir).unwrap();
        assert!(!fill_origins(&dir, &mut again).unwrap());
        assert_eq!(json(&again), json(&meta));
        // 읽지 못하면 메타는 그대로 (다음에 다시)
        let mut old = SessionMeta { origins_filled: false, adopted_from: None, forked_to: vec![], ..meta.clone() };
        assert!(fill_origins(&dir, &mut old).is_err());
        assert!(!old.origins_filled && old.adopted_from.is_none());
        let mut kept = SessionMeta { origins_filled: false, adopted_from: Some(AdoptedFrom { agent_session_id: "적힌 것".into(), fork: false, title: None }), ..meta };
        fs::remove_dir(dir.join("events.jsonl")).unwrap();
        fs::rename(dir.join("events.away"), dir.join("events.jsonl")).unwrap();
        assert!(fill_origins(&dir, &mut kept).unwrap());
        assert_eq!(kept.adopted_from.map(|a| a.agent_session_id).as_deref(), Some("적힌 것"));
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
