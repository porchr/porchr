//! 원본 (ADR-0013·0030·0031): CLI와 주고받은 줄을 세션 폴더에 붙여 쓴다. 모양은 porchr-proto `store`.
//!
//! - 줄마다 `{"ts","dir","by"?,"client"?,"msg"}`. **`msg`는 주고받은 줄 그대로다** (읽었다가 다시 쓰지 않는다. 키 순서·띄어쓰기·
//!   이스케이프·숫자 표기까지 같다). 겉봉은 타입으로 만들고 `msg` 자리에 줄을 끼운다
//! - stdout의 JSON 아닌 줄은 `{"_raw": 줄}`, stderr 줄은 JSON 문자열로 든다. UTF-8이 아닌 줄은 `{"_raw": 고친 글, "_rawHex": 바이트}`
//! - 조각 (ADR-0030): 지금 쓰는 `raw.jsonl`과, 하루 넘게 쓰지 않아 닫고 압축한 `raw.NNNN.jsonl.zst`. 읽는 차례는 번호 순서,
//!   마지막에 `raw.jsonl`. 실행 머리줄은 조각마다 다시 본다 (조각은 늘 머리줄로 시작한다. 머리줄 없이 시작한 조각은 옛 porchr의 것)

use crate::adapter::RawIo;
use anyhow::Result;
use porchr_proto::store::{InputBy, RawDir, RawLine, RunHeader, RAW_FORMAT};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// 지금 쓰는 조각
pub const ACTIVE: &str = "raw.jsonl";

/// 이만큼 쓰지 않은 지금 조각을 닫고 압축한다 (ADR-0030 "하루 넘게 쓰지 않은 원본")
pub const SEAL_AFTER: std::time::Duration = std::time::Duration::from_secs(24 * 3600);

/// zstd 단계. 19: 이 Mac의 가장 큰 원본 5.7MB가 0.9초에 8.8배 (2026-11-07). 하루에 한 번 뒤에서 돈다
pub const ZSTD_LEVEL: i32 = 19;

/// 겉봉 (msg 앞까지)
#[derive(Serialize)]
struct Head<'a> {
    ts: u64,
    dir: RawDir,
    #[serde(skip_serializing_if = "Option::is_none")]
    by: Option<InputBy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    client: Option<&'a str>,
    #[serde(rename = "fromSession", skip_serializing_if = "Option::is_none")]
    from_session: Option<&'a str>,
}

/// 한 줄이 JSON 값 하나인가 (그래야 겉봉에 그대로 끼워도 겉봉이 JSON이다). 줄바꿈이 들어 있으면 한 줄이 아니다.
/// 이벤트 쪽(어댑터가 `serde_json::Value`로 읽는다)과 같은 뜻으로 본다: 짝 없는 서로게이트·너무 깊은 것은 JSON이 아니다 (검토 R8)
fn is_json_line(s: &str) -> bool {
    !s.contains('\n') && serde_json::from_str::<serde_json::Value>(s).is_ok()
}

/// UTF-8이 아닌 줄: 고친 글(`\u{fffd}`)과 원래 바이트(16진)를 같이 둔다. JSON에는 바이트를 그대로 넣을 수 없다 (검토 R8)
fn not_utf8(bytes: &[u8]) -> Cow<'static, str> {
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Cow::Owned(serde_json::json!({ "_raw": String::from_utf8_lossy(bytes), "_rawHex": hex }).to_string())
}

fn json_or_raw(line: &str) -> Cow<'_, str> {
    if is_json_line(line) {
        Cow::Borrowed(line)
    } else {
        Cow::Owned(serde_json::json!({ "_raw": line }).to_string())
    }
}

/// 원본 한 줄 (줄바꿈까지)
pub fn encode(ts: u64, io: &RawIo<'_>) -> String {
    let (head, msg) = match io {
        RawIo::In { line, by } => {
            // client는 사용자 줄에만 (porchr 줄에 클라이언트 이름이 있으면 그 클라이언트가 보낸 것처럼 읽힌다)
            let client = if by.by == InputBy::User { by.client.as_deref() } else { None };
            // 보낸 세션은 에이전트 줄에만
            let from_session = if by.by == InputBy::Agent { by.session.as_deref() } else { None };
            (Head { ts, dir: RawDir::In, by: Some(by.by), client, from_session }, json_or_raw(line))
        }
        RawIo::Out(bytes) => {
            let msg = match std::str::from_utf8(bytes) {
                Ok(line) => json_or_raw(line),
                Err(_) => not_utf8(bytes),
            };
            (Head { ts, dir: RawDir::Out, by: None, client: None, from_session: None }, msg)
        }
        RawIo::Err(bytes) => {
            let msg = match std::str::from_utf8(bytes) {
                Ok(line) => Cow::Owned(serde_json::Value::String(line.to_string()).to_string()),
                Err(_) => not_utf8(bytes),
            };
            (Head { ts, dir: RawDir::Err, by: None, client: None, from_session: None }, msg)
        }
    };
    let mut s = serde_json::to_string(&head).expect("겉봉은 늘 직렬화된다");
    s.pop(); // 닫는 }
    s.push_str(",\"msg\":");
    s.push_str(&msg);
    s.push_str("}\n");
    s
}

/// 세션 하나의 원본을 쓰는 쪽. 파일은 처음 쓸 때 연다 (쓰지 않는 세션은 원본 파일을 쥐지 않는다)
pub struct RawWriter {
    dir: PathBuf,
    file: Option<File>,
}

impl RawWriter {
    pub fn new(dir: &Path) -> Self {
        Self { dir: dir.to_path_buf(), file: None }
    }

    fn file(&mut self) -> Result<&mut File> {
        if self.file.is_none() {
            let mut f = OpenOptions::new().create(true).read(true).append(true).open(self.dir.join(ACTIVE))?;
            ensure_trailing_newline(&mut f)?;
            self.file = Some(f);
        }
        Ok(self.file.as_mut().expect("방금 열었다"))
    }

    pub fn append(&mut self, ts: u64, io: &RawIo<'_>) -> Result<()> {
        let line = encode(ts, io);
        self.file()?.write_all(line.as_bytes())?;
        Ok(())
    }

    /// 지금 조각을 닫는다: `raw.jsonl` → `raw.NNNN.jsonl` (다음 번호). 다음 쓰기는 새 `raw.jsonl`에 (실행 머리줄부터).
    /// 비어 있거나 없으면 아무것도 안 한다. 닫은 파일
    pub fn seal(&mut self) -> Result<Option<PathBuf>> {
        let active = self.dir.join(ACTIVE);
        self.file = None;
        if !std::fs::metadata(&active).is_ok_and(|m| m.len() > 0) {
            return Ok(None);
        }
        // 끝 줄이 끊긴 채로 닫지 않는다 (쓰는 쪽이 열 때 하는 것과 같다, 검토 R4)
        ensure_trailing_newline(&mut OpenOptions::new().read(true).append(true).open(&active)?)?;
        let n = sealed(&self.dir)?.keys().next_back().map_or(1, |n| n + 1);
        let dest = sealed_path(&self.dir, n, false);
        std::fs::rename(&active, &dest)?;
        Ok(Some(dest))
    }

    /// 실행 머리줄 (Q2): CLI를 띄우기 바로 전에 한 줄. 다음 머리줄까지의 줄은 이 실행의 것이다
    pub fn append_run(&mut self, header: &RunHeader) -> Result<()> {
        let mut line = serde_json::to_string(header)?;
        line.push('\n');
        self.file()?.write_all(line.as_bytes())?;
        Ok(())
    }
}

/// 닫은 조각의 이름: `raw.0001.jsonl` (압축 중) / `raw.0001.jsonl.zst`. 번호와 압축 여부
fn sealed_name(name: &str) -> Option<(u32, bool)> {
    let rest = name.strip_prefix("raw.")?;
    let (num, zst) = match rest.strip_suffix(".jsonl.zst") {
        Some(n) => (n, true),
        None => (rest.strip_suffix(".jsonl")?, false),
    };
    (num.len() >= 4 && num.bytes().all(|b| b.is_ascii_digit())).then(|| num.parse().ok()).flatten().map(|n| (n, zst))
}

/// 닫은 조각들: 번호 → (압축 조각이 있나, 압축 전 파일이 있나)
pub(crate) fn sealed(dir: &Path) -> Result<std::collections::BTreeMap<u32, (bool, bool)>> {
    let mut out = std::collections::BTreeMap::new();
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e.into()),
    };
    for ent in rd.flatten() {
        if let Some((n, zst)) = ent.file_name().to_str().and_then(sealed_name) {
            let e: &mut (bool, bool) = out.entry(n).or_default();
            if zst { e.0 = true } else { e.1 = true }
        }
    }
    Ok(out)
}

pub(crate) fn sealed_path(dir: &Path, n: u32, zst: bool) -> PathBuf {
    dir.join(format!("raw.{n:04}.jsonl{}", if zst { ".zst" } else { "" }))
}

/// 원본 조각을 읽는 차례대로. 같은 번호에 둘 다 있으면(압축을 끝내고 원래 파일을 지우기 전) 압축 조각
pub fn segments(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut v: Vec<PathBuf> = sealed(dir)?.into_iter().map(|(n, (zst, _))| sealed_path(dir, n, zst)).collect();
    let active = dir.join(ACTIVE);
    if active.exists() {
        v.push(active);
    }
    Ok(v)
}

/// 연 조각 하나. `active`: 지금 쓰는 조각 (끝 줄에 줄바꿈이 없으면 쓰는 중이다)
struct Opened {
    path: PathBuf,
    file: File,
    active: bool,
}

fn open_listed(paths: &[PathBuf]) -> std::io::Result<Vec<Opened>> {
    paths.iter().map(|p| Ok(Opened { path: p.clone(), file: File::open(p)?, active: p.file_name().is_some_and(|n| n == ACTIVE) })).collect()
}

/// 세션 폴더의 조각을 연다. 고르고 여는 사이에 코어가 조각을 닫거나 압축하면(이름이 바뀐다) 다시 고른다 (검토 R6):
/// 연 파일은 이름이 바뀌어도 그대로 읽히니, 열고 나서 다시 고른 목록이 같으면 그 목록이 맞다
fn open_segments(dir: &Path) -> Result<Vec<Opened>> {
    let mut last_err = None;
    for _ in 0..10 {
        let listed = segments(dir)?;
        match open_listed(&listed) {
            Ok(opened) if segments(dir)? == listed => return Ok(opened),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => last_err = Some(e),
            Err(e) => return Err(e.into()),
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Err(last_err.map(Into::into).unwrap_or_else(|| anyhow::anyhow!("{}", t!("raw.keeps_changing", path = dir.display()))))
}

/// 조각 하나의 줄을 차례로 (압축 조각은 풀면서). 줄은 바이트 그대로 (UTF-8이 아니어도, 검토 R2).
/// 지금 쓰는 조각의 줄바꿈 없는 끝 줄(쓰는 중)은 뺀다. 닫은 조각은 끝 줄도 낸다 (검토 R4)
fn for_each_line_in(seg: Opened, f: &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()> {
    let mut rd: Box<dyn BufRead> = if seg.path.extension().is_some_and(|x| x == "zst") {
        Box::new(BufReader::new(zstd::stream::read::Decoder::new(seg.file)?))
    } else {
        Box::new(BufReader::new(seg.file))
    };
    let mut buf = Vec::new();
    loop {
        buf.clear();
        if rd.read_until(b'\n', &mut buf)? == 0 {
            return Ok(());
        }
        match buf.strip_suffix(b"\n") {
            Some(line) => f(line)?,
            None if seg.active => return Ok(()),
            None => {
                f(&buf)?;
                return Ok(());
            }
        }
    }
}

/// 저장된 줄 그대로(바이트), 조각 차례대로 (`porchr raw`)
pub fn for_each_line(dir: &Path, mut f: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
    for seg in open_segments(dir)? {
        for_each_line_in(seg, &mut f)?;
    }
    Ok(())
}

/// 읽은 원본 한 줄
#[derive(Debug)]
pub enum Record {
    Run(Arc<RunHeader>),
    /// `run`: 이 줄을 쓴 실행. 없으면 형식 1 (머리줄이 생기기 전 porchr, 버전 모름. 짐작해 채우지 않는다)
    Line { line: RawLine, run: Option<Arc<RunHeader>> },
}

/// 읽으며 건너뛴 것 (조용히 깨지지 않게 알린다, L6)
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ReadReport {
    /// 더 새 porchr가 쓴 실행(모르는 형식)의 줄
    pub unknown_format_lines: usize,
    /// 그 형식들
    pub unknown_formats: Vec<u32>,
    /// 읽을 수 없는 줄
    pub bad_lines: usize,
}

/// 먼저 보는 칸: 방향과 (머리줄이면) 형식. 더 새 형식이면 나머지 모양이 달라도 모르는 형식으로 알린다 (검토 R5)
#[derive(Deserialize)]
struct DirOnly {
    dir: RawDir,
    #[serde(default)]
    format: Option<u32>,
}

/// 조각들을 차례로 읽어 줄마다 그 줄을 쓴 실행과 같이 `f`에 준다
pub fn read_segments(segs: &[PathBuf], f: impl FnMut(Record)) -> Result<ReadReport> {
    read_opened(open_listed(segs)?, f)
}

fn read_opened(segs: Vec<Opened>, mut f: impl FnMut(Record)) -> Result<ReadReport> {
    let mut report = ReadReport::default();
    for seg in segs {
        // 머리줄은 조각마다 다시 본다
        let mut run: Option<Arc<RunHeader>> = None;
        let mut unknown = false;
        for_each_line_in(seg, &mut |bytes| {
            let Ok(text) = std::str::from_utf8(bytes) else {
                report.bad_lines += 1;
                return Ok(());
            };
            let Ok(d) = serde_json::from_str::<DirOnly>(text) else {
                report.bad_lines += 1;
                return Ok(());
            };
            if d.dir == RawDir::Run {
                if let Some(fmt) = d.format.filter(|&f| f > RAW_FORMAT) {
                    unknown = true;
                    if !report.unknown_formats.contains(&fmt) {
                        report.unknown_formats.push(fmt);
                    }
                    return Ok(());
                }
                match serde_json::from_str::<RunHeader>(text) {
                    Ok(h) => {
                        unknown = false;
                        let h = Arc::new(h);
                        run = Some(h.clone());
                        f(Record::Run(h));
                    }
                    Err(_) => report.bad_lines += 1,
                }
                return Ok(());
            }
            if unknown {
                report.unknown_format_lines += 1;
                return Ok(());
            }
            match serde_json::from_str::<RawLine>(text) {
                Ok(line) => f(Record::Line { line, run: run.clone() }),
                Err(_) => report.bad_lines += 1,
            }
            Ok(())
        })?;
    }
    Ok(report)
}

/// 세션 폴더의 원본 전부
pub fn read(dir: &Path, f: impl FnMut(Record)) -> Result<ReadReport> {
    read_opened(open_segments(dir)?, f)
}

/// 원본에서 에이전트가 마지막으로 쓴 대화 id (Claude `session_id`, ADR-0033): 마지막 턴 끝(`result`)의 것, 턴 끝이 없으면 마지막
/// `system/init`의 것. 표준 출력 줄만 본다. 이 칸이 생기기 전 세션을 처음 다시 띄울 때 한 번 부른다 (`/clear`가 섞인 세션은 마지막 대화로)
pub fn last_agent_session_id(dir: &Path) -> Result<Option<String>> {
    #[derive(Deserialize)]
    struct Msg {
        #[serde(rename = "type")]
        kind: Option<String>,
        subtype: Option<String>,
        session_id: Option<String>,
    }
    let (mut result, mut init) = (None, None);
    for_each_line(dir, |bytes| {
        // 거의 모든 줄을 건너뛴다: 읽어 볼 것은 대화 id가 든 턴 끝과 init 줄뿐이다
        let has = |pat: &[u8]| bytes.windows(pat.len()).any(|w| w == pat);
        if !has(b"\"session_id\"") || !(has(b"\"result\"") || has(b"\"init\"")) {
            return Ok(());
        }
        let Ok(line) = serde_json::from_slice::<RawLine>(bytes) else { return Ok(()) };
        if line.dir != RawDir::Out {
            return Ok(());
        }
        let Ok(m) = serde_json::from_str::<Msg>(line.msg.get()) else { return Ok(()) };
        match (m.kind.as_deref(), m.subtype.as_deref(), m.session_id) {
            (Some("result"), _, Some(id)) => result = Some(id),
            (Some("system"), Some("init"), Some(id)) => init = Some(id),
            _ => {}
        }
        Ok(())
    })?;
    Ok(result.or(init))
}

/// 지금 조각을 마지막으로 쓴 때 (없으면 None)
pub fn active_modified(dir: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(dir.join(ACTIVE)).and_then(|m| m.modified()).ok()
}

/// 압축 조각을 풀면 원래 파일과 바이트가 같은가
fn same_bytes(plain: &Path, zst: &Path) -> Result<bool> {
    let mut a = BufReader::new(File::open(plain)?);
    let mut b = BufReader::new(zstd::stream::read::Decoder::new(File::open(zst)?)?);
    let (mut x, mut y) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    loop {
        let n = read_full(&mut a, &mut x)?;
        let m = read_full(&mut b, &mut y)?;
        if n != m || x[..n] != y[..m] {
            return Ok(false);
        }
        if n == 0 {
            return Ok(true);
        }
    }
}

fn read_full(r: &mut impl Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

/// 닫은 조각 하나를 압축한다: 임시 파일에 쓰고, 풀어서 바이트가 같은지 보고, 시각을 원래 파일의 것으로 하고, 이름을 바꾼 뒤에야
/// 원래 파일을 지운다. 중간에 멈춰도 원래 파일은 남는다
fn compress_one(src: &Path, dst: &Path, stop: &dyn Fn() -> bool) -> Result<()> {
    let tmp = dst.with_extension("zst.tmp");
    let r = (|| -> Result<()> {
        let wrote = std::fs::metadata(src)?.modified()?;
        {
            let out = File::create(&tmp)?;
            let mut enc = zstd::stream::write::Encoder::new(&out, ZSTD_LEVEL)?;
            let mut inp = File::open(src)?;
            let mut buf = vec![0u8; 1 << 20];
            loop {
                // 1MB마다 멈춤을 본다: 코어를 끌 때 큰 원본이어도 곧 멈춘다 (원래 파일은 그대로, 다음에 다시 한다)
                if stop() {
                    anyhow::bail!("{}", t!("raw.compress_stopped", path = src.display()));
                }
                let n = inp.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                enc.write_all(&buf[..n])?;
            }
            enc.finish()?;
            out.sync_all()?;
        }
        if !same_bytes(src, &tmp)? {
            anyhow::bail!("{}", t!("raw.compress_mismatch", path = src.display()));
        }
        OpenOptions::new().write(true).open(&tmp)?.set_modified(wrote)?;
        std::fs::rename(&tmp, dst)?;
        Ok(())
    })();
    if r.is_err() {
        // 어느 단계에서 실패해도 임시 파일은 남기지 않는다 (검토 R3: 디스크가 거의 찼을 때 자리를 잡아먹지 않게)
        let _ = std::fs::remove_file(&tmp);
        return r;
    }
    std::fs::remove_file(src)?;
    Ok(())
}

/// 압축하다 멈춘 프로세스가 남긴 임시 파일을 지운다. 원본 정리는 코어(잠금을 쥔 프로세스 하나)만 하므로 남은 것은 모두 죽은 것이다
fn remove_stale_temp(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for ent in rd.flatten() {
        let name = ent.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("raw.") && name.ends_with(".jsonl.zst.tmp") {
            let _ = std::fs::remove_file(ent.path());
        }
    }
}

/// 닫았지만 아직 압축하지 않은 조각을 모두 압축한다. 압축한 조각과, 압축하지 못한 조각의 오류 (하나가 막혀도 나머지는 한다).
/// `stop()`이 참이 되면 도는 조각을 그만두고 돌아온다
pub fn compress_sealed(dir: &Path, stop: &dyn Fn() -> bool) -> (Vec<PathBuf>, Vec<anyhow::Error>) {
    let (mut done, mut errors) = (vec![], vec![]);
    remove_stale_temp(dir);
    let segs = match sealed(dir) {
        Ok(s) => s,
        Err(e) => return (done, vec![e]),
    };
    for (n, (zst, plain)) in segs {
        if !plain {
            continue;
        }
        if stop() {
            break;
        }
        let (src, dst) = (sealed_path(dir, n, false), sealed_path(dir, n, true));
        // 압축 조각이 이미 있다 = 이름을 바꾼 뒤 원래 파일을 지우기 전에 멈췄다. 다시 맞대어 보고 같으면 원래 파일만 지운다.
        // 다르거나 풀리지 않으면 원래 파일로 다시 만든다
        let r = if zst && same_bytes(&src, &dst).unwrap_or(false) {
            std::fs::remove_file(&src).map_err(Into::into)
        } else {
            compress_one(&src, &dst, stop).map(|_| done.push(dst))
        };
        if let Err(e) = r {
            errors.push(e);
        }
    }
    (done, errors)
}

/// 마지막으로 쓴 지 `keep_days`일이 지난 압축 조각을 지운다 (`[store] raw_keep_days`, ADR-0030. 기본은 지우지 않는다).
/// 지금 조각과 압축 중인 조각은 지우지 않는다. 지운 조각
pub fn prune(dir: &Path, keep_days: u32, now: std::time::SystemTime) -> Result<Vec<PathBuf>> {
    let keep = std::time::Duration::from_secs(u64::from(keep_days) * 24 * 3600);
    let mut gone = vec![];
    for (n, (zst, plain)) in sealed(dir)? {
        if !zst || plain {
            continue;
        }
        let p = sealed_path(dir, n, true);
        let wrote = std::fs::metadata(&p)?.modified()?;
        if now.duration_since(wrote).is_ok_and(|age| age > keep) {
            std::fs::remove_file(&p)?;
            gone.push(p);
        }
    }
    Ok(gone)
}

/// 마지막 줄이 줄바꿈 없이 끊겨 있으면 줄바꿈을 붙인다. 그래야 다음 줄이 이어 붙지 않는다.
pub(crate) fn ensure_trailing_newline(f: &mut File) -> Result<()> {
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
    use porchr_proto::store::RawLine;

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("porchr-raw-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Q1 (store-format.md 6장): CLI 줄과 바이트까지 같다. 읽었다가 다시 쓰면 바뀌는 것들을 일부러 넣는다
    #[test]
    fn msg_is_the_line_byte_for_byte() {
        let lines = [
            r#"{"type":"assistant","b":1,"a":2}"#,               // 키 순서 (다시 쓰면 알파벳순)
            r#"{"t": "x",  "n": 1.0e3, "big": 12345678901234567890123}"#, // 띄어쓰기, 숫자 표기
            r#"{"s":"é\/A é 한글","e":"😀"}"#,  // 이스케이프
            r#"  {"lead":"앞뒤 공백"}  "#,
            "[1,2]",
            "42",
        ];
        for l in lines {
            let enc = encode(7, &RawIo::Out(l.as_bytes()));
            assert!(enc.ends_with(&format!(",\"msg\":{l}}}\n")), "{enc}");
            assert_eq!(enc.matches('\n').count(), 1, "한 줄");
            let r: RawLine = serde_json::from_str(&enc).unwrap();
            assert_eq!((r.ts, r.dir), (7, RawDir::Out));
            assert_eq!(r.msg.get(), l.trim(), "msg 자리는 그 줄 (앞뒤 공백은 JSON 값이 아니라 읽는 쪽이 뺀다)");
        }
    }

    #[test]
    fn non_json_stdout_and_stderr_lines() {
        let enc = encode(1, &RawIo::Out("Warning: 무엇 {".as_bytes()));
        assert_eq!(enc, "{\"ts\":1,\"dir\":\"out\",\"msg\":{\"_raw\":\"Warning: 무엇 {\"}}\n");
        let enc = encode(2, &RawIo::Err(b"panic: \"x\"\tat y"));
        assert_eq!(enc, "{\"ts\":2,\"dir\":\"err\",\"msg\":\"panic: \\\"x\\\"\\tat y\"}\n");
        let user = crate::adapter::Author::user(Some("porchr-ui".into()));
        let enc = encode(3, &RawIo::In { line: r#"{"type":"user"}"#, by: &user });
        assert_eq!(enc, "{\"ts\":3,\"dir\":\"in\",\"by\":\"user\",\"client\":\"porchr-ui\",\"msg\":{\"type\":\"user\"}}\n");
        let enc = encode(4, &RawIo::In { line: "{}", by: &crate::adapter::Author::user(None) });
        assert_eq!(enc, "{\"ts\":4,\"dir\":\"in\",\"by\":\"user\",\"msg\":{}}\n", "hello를 하지 않은 연결은 client 없이");
        let odd = crate::adapter::Author { by: InputBy::Porchr, client: Some("x".into()), session: Some("s".into()) };
        let enc = encode(5, &RawIo::In { line: "{}", by: &odd });
        assert_eq!(enc, "{\"ts\":5,\"dir\":\"in\",\"by\":\"porchr\",\"msg\":{}}\n", "porchr 줄에는 client·보낸 세션이 없다");
        let enc = encode(6, &RawIo::In { line: "{}", by: &crate::adapter::Author::agent("main-1") });
        assert_eq!(enc, "{\"ts\":6,\"dir\":\"in\",\"by\":\"agent\",\"fromSession\":\"main-1\",\"msg\":{}}\n", "에이전트 줄에는 보낸 세션");
        assert!(!is_json_line("{\"a\":\n1}"), "줄바꿈이 든 글은 한 줄로 끼우지 않는다");
    }

    fn old_line(ts: u64, dir: &str, msg: &str) -> String {
        // 2026-11-07 전 코어가 쓴 모양: 키가 알파벳순, 머리줄 없음
        format!("{{\"dir\":\"{dir}\",\"msg\":{msg},\"ts\":{ts}}}\n")
    }

    fn collect(dir: &Path) -> (Vec<(u64, Option<String>)>, ReadReport) {
        let mut v = vec![];
        let rep = read(dir, |r| match r {
            Record::Run(h) => v.push((h.ts, Some(format!("run {}", h.porchr)))),
            Record::Line { line, run } => v.push((line.ts, run.map(|h| h.porchr.clone()))),
        })
        .unwrap();
        (v, rep)
    }

    /// L5·L19: 옛 porchr로 쓰고 새 porchr로 이어간 세션. 압축 조각 + 지금 조각, 조각마다 머리줄을 다시 본다
    #[test]
    fn mixed_session_lines_know_their_run() {
        let dir = tmp();
        // 조각 1: 옛 porchr (머리줄 없음)
        let old1 = old_line(1, "in", r#"{"type":"user"}"#) + &old_line(2, "out", r#"{"type":"result"}"#);
        std::fs::write(sealed_path(&dir, 1, true), zstd::encode_all(old1.as_bytes(), 3).unwrap()).unwrap();
        // 조각 2: 새 porchr 실행 하나
        let mut seg2 = serde_json::to_string(&RunHeader::new(3, "0.1.0", "claude", "0.1.0")).unwrap() + "\n";
        seg2 += &encode(4, &RawIo::Out(b"{}"));
        std::fs::write(sealed_path(&dir, 2, true), zstd::encode_all(seg2.as_bytes(), 3).unwrap()).unwrap();
        // 지금 조각: 옛 porchr가 새로 만든 파일에 쓴 줄(머리줄 없이 시작) → 이어서 새 porchr
        std::fs::write(dir.join(ACTIVE), old_line(5, "out", "{}")).unwrap();
        let mut w = RawWriter::new(&dir);
        w.append_run(&RunHeader::new(6, "0.2.0", "claude", "0.2.0")).unwrap();
        w.append(7, &RawIo::Err("경고".as_bytes())).unwrap();
        let (v, rep) = collect(&dir);
        let want: Vec<(u64, Option<String>)> = vec![
            (1, None),
            (2, None),
            (3, Some("run 0.1.0".into())),
            (4, Some("0.1.0".into())),
            (5, None),
            (6, Some("run 0.2.0".into())),
            (7, Some("0.2.0".into())),
        ];
        assert_eq!(v, want, "머리줄 없는 줄은 모름(형식 1). 조각이 바뀌면 앞 조각의 실행이 이어지지 않는다");
        assert_eq!(rep, ReadReport::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// L6: 더 새 porchr가 쓴 실행은 건너뛰고 알린다. 모르는 필드는 무시하고 읽는다
    #[test]
    fn unknown_format_runs_are_skipped_and_reported() {
        let dir = tmp();
        let mut text = serde_json::to_string(&RunHeader { format: 99, ..RunHeader::new(1, "9.0", "claude", "9.0") }).unwrap() + "\n";
        text += "{\"ts\":2,\"dir\":\"out\",\"새칸\":1,\"msg\":{}}\n";
        text += &(serde_json::to_string(&RunHeader::new(3, "0.1.0", "claude", "0.1.0")).unwrap() + "\n");
        text += "{\"ts\":4,\"dir\":\"out\",\"새칸\":1,\"msg\":{}}\n";
        text += "망가진 줄\n";
        text += "{\"ts\":5,\"dir\":\"out\",\"msg\":{\"cut"; // 쓰는 중인 마지막 줄
        std::fs::write(dir.join(ACTIVE), text).unwrap();
        let (v, rep) = collect(&dir);
        assert_eq!(v, vec![(3, Some("run 0.1.0".into())), (4, Some("0.1.0".into()))]);
        assert_eq!(rep, ReadReport { unknown_format_lines: 1, unknown_formats: vec![99], bad_lines: 1 });
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 검토 R2: UTF-8이 아닌 줄(끊긴 한글 등) 하나가 그 뒤 줄·조각을 막지 않는다
    #[test]
    fn a_non_utf8_line_does_not_stop_reading() {
        let dir = tmp();
        let mut text = (serde_json::to_string(&RunHeader::new(1, "0.1.0", "claude", "0.1.0")).unwrap() + "\n").into_bytes();
        text.extend_from_slice(b"{\"ts\":2,\"dir\":\"out\",\"msg\":{\"a\":\"\xed\x95\n");
        text.extend_from_slice(b"{\"ts\":3,\"dir\":\"out\",\"msg\":{}}\n");
        std::fs::write(dir.join(ACTIVE), &text).unwrap();
        let mut got = vec![];
        for_each_line(&dir, |l| {
            got.push(l.to_vec());
            Ok(())
        })
        .unwrap();
        assert_eq!(got.len(), 3, "porchr raw는 줄을 바이트 그대로 낸다");
        assert_eq!(got[1], b"{\"ts\":2,\"dir\":\"out\",\"msg\":{\"a\":\"\xed\x95");
        let (v, rep) = collect(&dir);
        assert_eq!(v, vec![(1, Some("run 0.1.0".into())), (3, Some("0.1.0".into()))]);
        assert_eq!(rep.bad_lines, 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 검토 R4: 닫은 조각의 끝 줄은 줄바꿈이 없어도 쓰는 중이 아니다 (빠뜨리지 않고 알린다). 닫을 때 줄바꿈을 붙인다
    #[test]
    fn a_cut_last_line_in_a_sealed_segment_is_not_dropped() {
        let dir = tmp();
        let cut = b"{\"ts\":1,\"dir\":\"out\",\"msg\":{}}\n{\"ts\":2,\"dir\":\"out\",\"msg\":{\"text\":\"crash";
        std::fs::write(sealed_path(&dir, 1, true), zstd::encode_all(&cut[..], 3).unwrap()).unwrap();
        let mut n = 0;
        for_each_line(&dir, |_| {
            n += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(n, 2, "닫은 조각의 끝 줄도 낸다");
        let (_, rep) = collect(&dir);
        assert_eq!(rep.bad_lines, 1, "읽을 수 없으면 알린다");
        // 지금 조각: 끝 줄이 끊긴 채로 닫으면 줄바꿈을 붙여 닫는다 (쓰는 쪽이 열 때 하는 것과 같다)
        std::fs::write(dir.join(ACTIVE), &cut[..]).unwrap();
        let mut w = RawWriter::new(&dir);
        let sealed = w.seal().unwrap().unwrap();
        assert!(std::fs::read(&sealed).unwrap().ends_with(b"crash\n"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 검토 R5: 더 새 형식이면 머리줄의 나머지 모양이 달라도(칸을 지웠어도) 모르는 형식으로 알린다
    #[test]
    fn a_newer_header_with_a_different_shape_is_still_unknown_format() {
        let dir = tmp();
        let mut text = serde_json::to_string(&RunHeader::new(1, "0.1.0", "claude", "0.1.0")).unwrap() + "\n";
        text += "{\"ts\":2,\"dir\":\"out\",\"msg\":{}}\n";
        text += "{\"ts\":3,\"dir\":\"run\",\"format\":3,\"porchr\":\"0.3.0\",\"adapter\":\"claude\"}\n";
        text += "{\"ts\":4,\"dir\":\"out\",\"msg\":{}}\n";
        std::fs::write(dir.join(ACTIVE), text).unwrap();
        let (v, rep) = collect(&dir);
        assert_eq!(v, vec![(1, Some("run 0.1.0".into())), (2, Some("0.1.0".into()))], "새 실행의 줄을 앞 실행 것으로 읽지 않는다");
        assert_eq!(rep, ReadReport { unknown_format_lines: 1, unknown_formats: vec![3], bad_lines: 0 });
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn segments_are_in_number_order_then_the_active_file() {
        let dir = tmp();
        for name in ["raw.0010.jsonl.zst", "raw.0002.jsonl", "raw.0002.jsonl.zst", "raw.0003.jsonl", "raw.jsonl", "raw.0004.jsonl.zst.tmp", "raw.12.jsonl.zst", "events.jsonl"] {
            std::fs::write(dir.join(name), b"").unwrap();
        }
        let names: Vec<String> = segments(&dir).unwrap().iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["raw.0002.jsonl.zst", "raw.0003.jsonl", "raw.0010.jsonl.zst", "raw.jsonl"], "같은 번호면 압축 조각, 임시 파일·다른 이름은 뺀다");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// L18 (6-1 방식 차분 시험): 녹음과 사용자 기록(PORCHR_TEST_SESSIONS_DIR)을 새 읽기로 읽은 것이 옛 방식(줄을 JSON으로 읽기)과 같다.
    /// 쓰기 쪽도: 녹음한 msg를 CLI 줄로 다시 써 넣고 읽으면 같은 값
    #[test]
    fn recorded_raw_reads_the_same_as_before() {
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/claude");
        let mut files: Vec<Vec<PathBuf>> = std::fs::read_dir(&fixtures).unwrap().filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "jsonl")).map(|p| vec![p]).collect();
        if let Ok(d) = std::env::var("PORCHR_TEST_SESSIONS_DIR") {
            for ent in std::fs::read_dir(d).unwrap().flatten() {
                let segs = segments(&ent.path()).unwrap();
                if !segs.is_empty() {
                    files.push(segs);
                }
            }
        }
        // P0 녹음기 파일(`{"t","dir":"meta"…}`)은 porchr가 저장한 원본이 아니다
        let first_has_ts = |segs: &Vec<PathBuf>| {
            let mut ok = None;
            let _ = for_each_line_in(open_listed(&segs[..1]).unwrap().remove(0), &mut |t| {
                ok.get_or_insert_with(|| serde_json::from_slice::<serde_json::Value>(t).is_ok_and(|v| v["ts"].is_u64()));
                Ok(())
            });
            ok.unwrap_or(false)
        };
        files.retain(first_has_ts);
        let (mut lines, mut sessions) = (0, 0);
        for segs in &files {
            let mut old: Vec<(u64, String, serde_json::Value)> = vec![];
            for seg in open_listed(segs).unwrap() {
                for_each_line_in(seg, &mut |t| {
                    let v: serde_json::Value = serde_json::from_slice(t).unwrap();
                    // in·out·err만 (녹음기의 `meta` 줄은 porchr 방향이 아니다. 새 읽기는 Unknown으로 받는다)
                    if matches!(v["dir"].as_str(), Some("in" | "out" | "err")) {
                        old.push((v["ts"].as_u64().unwrap(), v["dir"].as_str().unwrap().to_string(), v["msg"].clone()));
                    }
                    Ok(())
                })
                .unwrap();
            }
            let mut new = vec![];
            let rep = read_segments(segs, |r| {
                if let Record::Line { line, .. } = r {
                    if line.dir == RawDir::Unknown {
                        return;
                    }
                    let dir = serde_json::to_value(line.dir).unwrap().as_str().unwrap().to_string();
                    new.push((line.ts, dir, serde_json::from_str::<serde_json::Value>(line.msg.get()).unwrap()));
                }
            })
            .unwrap();
            assert_eq!(rep, ReadReport::default(), "{segs:?}");
            assert_eq!(old, new, "{segs:?}");
            // 쓰기: 녹음한 값을 CLI가 보낸 줄로 보고 새 형식으로 써서 읽는다
            let dir = tmp();
            let mut w = RawWriter::new(&dir);
            w.append_run(&RunHeader::new(0, "t", "claude", "t")).unwrap();
            let me = crate::adapter::Author::user(None);
            for (ts, d, msg) in &old {
                let text = if d == "err" { msg.as_str().unwrap_or_default().to_string() } else { msg.to_string() };
                let io = match d.as_str() {
                    "in" => RawIo::In { line: &text, by: &me },
                    "out" => RawIo::Out(text.as_bytes()),
                    _ => RawIo::Err(text.as_bytes()),
                };
                w.append(*ts, &io).unwrap();
            }
            let mut back = vec![];
            read(&dir, |r| {
                if let Record::Line { line, .. } = r {
                    back.push(serde_json::from_str::<serde_json::Value>(line.msg.get()).unwrap());
                }
            })
            .unwrap();
            let want: Vec<&serde_json::Value> = old.iter().map(|(_, _, m)| m).collect();
            assert!(back.iter().eq(want), "다시 쓰고 읽은 값이 같다: {segs:?}");
            std::fs::remove_dir_all(&dir).unwrap();
            lines += old.len();
            sessions += 1;
        }
        eprintln!("원본 {sessions}개, {lines}줄을 옛 방식과 같게 읽었다");
        assert!(sessions >= 8, "녹음 {sessions}개");
    }

    fn set_age(p: &Path, days: f64) -> std::time::SystemTime {
        let t = std::time::SystemTime::now() - std::time::Duration::from_secs_f64(days * 86400.0);
        OpenOptions::new().write(true).open(p).unwrap().set_modified(t).unwrap();
        t
    }

    /// ADR-0030: 닫고 압축하면 풀었을 때 바이트가 같고 시각은 마지막으로 쓴 때. 다시 쓰면 새 조각, 읽는 차례는 그대로
    #[test]
    fn seal_compress_then_write_a_new_segment() {
        let dir = tmp();
        let mut w = RawWriter::new(&dir);
        assert_eq!(w.seal().unwrap(), None, "없으면 닫을 것도 없다");
        w.append_run(&RunHeader::new(1, "0.1.0", "claude", "0.1.0")).unwrap();
        for i in 0..2000 {
            w.append(2 + i, &RawIo::Out(r#"{"type": "stream_event", "event": {"delta": {"text": "한글 조각"}}}"#.as_bytes())).unwrap();
        }
        let before = std::fs::read(dir.join(ACTIVE)).unwrap();
        let wrote = set_age(&dir.join(ACTIVE), 2.0);
        assert_eq!(w.seal().unwrap(), Some(sealed_path(&dir, 1, false)));
        assert!(!dir.join(ACTIVE).exists());
        let (done, errors) = compress_sealed(&dir, &|| false);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(done, vec![sealed_path(&dir, 1, true)]);
        let z = sealed_path(&dir, 1, true);
        assert_eq!(zstd::decode_all(File::open(&z).unwrap()).unwrap(), before, "풀면 바이트가 같다");
        assert_eq!(std::fs::metadata(&z).unwrap().modified().unwrap(), wrote, "시각은 원본을 마지막으로 쓴 때");
        assert!(std::fs::metadata(&z).unwrap().len() * 10 < before.len() as u64, "작아진다");
        let names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("raw.0001.jsonl.zst")], "임시 파일·원래 파일은 없다");
        // 다시 쓰면 새 raw.jsonl, 다음에 닫으면 2번
        w.append_run(&RunHeader::new(9, "0.1.0", "claude", "0.1.0")).unwrap();
        w.append(10, &RawIo::Err(b"e")).unwrap();
        assert_eq!(w.seal().unwrap(), Some(sealed_path(&dir, 2, false)));
        assert!(compress_sealed(&dir, &|| false).1.is_empty());
        let (v, _) = collect(&dir);
        assert_eq!(v.len(), 2003);
        assert_eq!(v.last(), Some(&(10, Some("0.1.0".to_string()))));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn interrupted_compression_is_finished_safely() {
        let dir = tmp();
        std::fs::write(sealed_path(&dir, 1, false), b"{\"ts\":1,\"dir\":\"out\",\"msg\":{}}\n").unwrap();
        // 이름을 바꾼 뒤 원래 파일을 지우기 전에 멈췄다
        std::fs::write(sealed_path(&dir, 1, true), zstd::encode_all(&b"{\"ts\":1,\"dir\":\"out\",\"msg\":{}}\n"[..], 3).unwrap()).unwrap();
        // 압축 중에 멈췄다 (임시 파일만)
        std::fs::write(sealed_path(&dir, 2, false), b"{\"ts\":2,\"dir\":\"out\",\"msg\":{}}\n").unwrap();
        std::fs::write(sealed_path(&dir, 2, true).with_extension("zst.tmp"), b"half").unwrap();
        // 압축하다 죽은 프로세스가 남긴 임시 파일 (원래 파일은 없다)
        std::fs::write(sealed_path(&dir, 7, true).with_extension("zst.tmp"), b"stale").unwrap();
        // 압축 조각이 망가졌다 (원래 파일이 있으니 다시 만든다)
        std::fs::write(sealed_path(&dir, 3, false), b"{\"ts\":3,\"dir\":\"out\",\"msg\":{}}\n").unwrap();
        std::fs::write(sealed_path(&dir, 3, true), b"not zstd").unwrap();
        let (done, errors) = compress_sealed(&dir, &|| false);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(done, vec![sealed_path(&dir, 2, true), sealed_path(&dir, 3, true)], "1은 원래 파일만 지운다");
        let mut names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["raw.0001.jsonl.zst", "raw.0002.jsonl.zst", "raw.0003.jsonl.zst"]);
        let (v, rep) = collect(&dir);
        assert_eq!(v.iter().map(|x| x.0).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(rep, ReadReport::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 검토 R3: 압축이 어느 단계에서 실패해도 임시 파일을 남기지 않는다 (디스크가 거의 찼을 때 남은 자리를 잡아먹지 않게)
    #[test]
    fn failed_compression_leaves_no_temp_file() {
        let dir = tmp();
        std::fs::write(sealed_path(&dir, 1, false), b"{}\n").unwrap();
        std::fs::create_dir(sealed_path(&dir, 1, true)).unwrap(); // 이름을 바꿀 수 없다
        let (done, errors) = compress_sealed(&dir, &|| false);
        assert!(done.is_empty() && errors.len() == 1, "{errors:?}");
        let mut names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["raw.0001.jsonl", "raw.0001.jsonl.zst"], "원래 파일은 그대로, 임시 파일은 없다");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn prune_removes_only_old_compressed_segments() {
        let dir = tmp();
        for n in 1..=3 {
            std::fs::write(sealed_path(&dir, n, true), zstd::encode_all(&b"x\n"[..], 3).unwrap()).unwrap();
        }
        std::fs::write(sealed_path(&dir, 4, false), b"x\n").unwrap(); // 압축 중
        std::fs::write(dir.join(ACTIVE), b"x\n").unwrap();
        set_age(&sealed_path(&dir, 1, true), 10.0);
        set_age(&sealed_path(&dir, 2, true), 2.5);
        set_age(&sealed_path(&dir, 4, false), 10.0);
        set_age(&dir.join(ACTIVE), 10.0);
        let now = std::time::SystemTime::now();
        assert_eq!(prune(&dir, 3, now).unwrap(), vec![sealed_path(&dir, 1, true)]);
        assert_eq!(prune(&dir, 2, now).unwrap(), vec![sealed_path(&dir, 2, true)]);
        assert!(sealed_path(&dir, 3, true).exists() && sealed_path(&dir, 4, false).exists() && dir.join(ACTIVE).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 검토 R8: 받은 줄은 바이트로. UTF-8이 아니면 고친 글과 원래 바이트(16진)를 같이, \r·빈 줄도 그대로 남긴다.
    /// JSON인지는 이벤트 쪽(serde_json::Value)과 같은 뜻으로 본다 (짝 없는 서로게이트 등은 `_raw`)
    #[test]
    fn odd_cli_lines_are_kept() {
        let enc = encode(1, &RawIo::Out(b"\xff\xfe \xed\x95 x"));
        assert_eq!(enc, "{\"ts\":1,\"dir\":\"out\",\"msg\":{\"_raw\":\"\u{fffd}\u{fffd} \u{fffd} x\",\"_rawHex\":\"fffe20ed952078\"}}\n");
        let enc = encode(2, &RawIo::Err(b"\xc3"));
        assert_eq!(enc, "{\"ts\":2,\"dir\":\"err\",\"msg\":{\"_raw\":\"\u{fffd}\",\"_rawHex\":\"c3\"}}\n");
        let enc = encode(3, &RawIo::Out(b"{\"a\":1}\r"));
        assert_eq!(enc, "{\"ts\":3,\"dir\":\"out\",\"msg\":{\"a\":1}\r}\n", "\\r도 그대로 (JSON 공백)");
        assert_eq!(encode(4, &RawIo::Out(b"")), "{\"ts\":4,\"dir\":\"out\",\"msg\":{\"_raw\":\"\"}}\n");
        assert_eq!(encode(5, &RawIo::Out(b"  ")), "{\"ts\":5,\"dir\":\"out\",\"msg\":{\"_raw\":\"  \"}}\n");
        let lone = br#"{"s":"\ud83d"}"#;
        assert!(serde_json::from_slice::<serde_json::Value>(lone).is_err());
        assert_eq!(encode(6, &RawIo::Out(lone)), "{\"ts\":6,\"dir\":\"out\",\"msg\":{\"_raw\":\"{\\\"s\\\":\\\"\\\\ud83d\\\"}\"}}\n");
        for l in [encode(1, &RawIo::Out(b"\xff")), encode(3, &RawIo::Out(b"{\"a\":1}\r")), encode(6, &RawIo::Out(lone))] {
            serde_json::from_str::<serde_json::Value>(&l).expect("겉봉은 늘 JSON 한 줄");
        }
    }

    #[test]
    fn opens_lazily_and_fixes_a_cut_last_line() {
        let dir = tmp();
        let mut w = RawWriter::new(&dir);
        assert!(!dir.join(ACTIVE).exists(), "쓰기 전에는 파일이 없다");
        std::fs::write(dir.join(ACTIVE), b"{\"ts\":0,\"dir\":\"out\",\"msg\":{\"cut").unwrap();
        w.append(1, &RawIo::Out(b"{}")).unwrap();
        let text = std::fs::read_to_string(dir.join(ACTIVE)).unwrap();
        assert!(text.ends_with("\n{\"ts\":1,\"dir\":\"out\",\"msg\":{}}\n"), "{text}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
