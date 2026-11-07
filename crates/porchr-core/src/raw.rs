//! 원본 (ADR-0013·0030·0031): CLI와 주고받은 줄을 세션 폴더에 붙여 쓴다. 모양은 porchr-proto `store`.
//!
//! - 줄마다 `{"ts","dir","by"?,"client"?,"msg"}`. **`msg`는 주고받은 줄 그대로다** (읽었다가 다시 쓰지 않는다. 키 순서·띄어쓰기·
//!   이스케이프·숫자 표기까지 같다). 겉봉은 타입으로 만들고 `msg` 자리에 줄을 끼운다
//! - stdout의 JSON 아닌 줄은 `{"_raw": 줄}`, stderr 줄은 JSON 문자열로 든다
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

/// 겉봉 (msg 앞까지)
#[derive(Serialize)]
struct Head<'a> {
    ts: u64,
    dir: RawDir,
    #[serde(skip_serializing_if = "Option::is_none")]
    by: Option<InputBy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    client: Option<&'a str>,
}

/// 한 줄이 JSON 값 하나인가 (그래야 겉봉에 그대로 끼워도 겉봉이 JSON이다). 줄바꿈이 들어 있으면 한 줄이 아니다
fn is_json_line(s: &str) -> bool {
    !s.contains('\n') && serde_json::from_str::<serde::de::IgnoredAny>(s).is_ok()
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
            (Head { ts, dir: RawDir::In, by: Some(by.by), client }, json_or_raw(line))
        }
        RawIo::Out(line) => (Head { ts, dir: RawDir::Out, by: None, client: None }, json_or_raw(line)),
        RawIo::Err(line) => (Head { ts, dir: RawDir::Err, by: None, client: None }, Cow::Owned(serde_json::Value::String(line.to_string()).to_string())),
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

/// 조각 하나의 줄을 차례로 (압축 조각은 풀면서). 줄바꿈 없이 끝난 마지막 줄(쓰는 중)은 뺀다
fn for_each_line_in(path: &Path, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
    let file = File::open(path)?;
    let mut rd: Box<dyn BufRead> = if path.extension().is_some_and(|x| x == "zst") {
        Box::new(BufReader::new(zstd::stream::read::Decoder::new(file)?))
    } else {
        Box::new(BufReader::new(file))
    };
    let mut buf = String::new();
    loop {
        buf.clear();
        if rd.read_line(&mut buf)? == 0 || !buf.ends_with('\n') {
            return Ok(());
        }
        f(&buf[..buf.len() - 1])?;
    }
}

/// 저장된 줄 그대로, 조각 차례대로 (`porchr raw`)
pub fn for_each_line(dir: &Path, mut f: impl FnMut(&str) -> Result<()>) -> Result<()> {
    for seg in segments(dir)? {
        for_each_line_in(&seg, &mut f)?;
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

#[derive(Deserialize)]
struct DirOnly {
    dir: RawDir,
}

/// 조각들을 차례로 읽어 줄마다 그 줄을 쓴 실행과 같이 `f`에 준다
pub fn read_segments(segs: &[PathBuf], mut f: impl FnMut(Record)) -> Result<ReadReport> {
    let mut report = ReadReport::default();
    for seg in segs {
        // 머리줄은 조각마다 다시 본다
        let mut run: Option<Arc<RunHeader>> = None;
        let mut unknown = false;
        for_each_line_in(seg, &mut |text| {
            let Ok(d) = serde_json::from_str::<DirOnly>(text) else {
                report.bad_lines += 1;
                return Ok(());
            };
            if d.dir == RawDir::Run {
                match serde_json::from_str::<RunHeader>(text) {
                    Ok(h) if h.format > RAW_FORMAT => {
                        unknown = true;
                        if !report.unknown_formats.contains(&h.format) {
                            report.unknown_formats.push(h.format);
                        }
                    }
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
    read_segments(&segments(dir)?, f)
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
            let enc = encode(7, &RawIo::Out(l));
            assert!(enc.ends_with(&format!(",\"msg\":{l}}}\n")), "{enc}");
            assert_eq!(enc.matches('\n').count(), 1, "한 줄");
            let r: RawLine = serde_json::from_str(&enc).unwrap();
            assert_eq!((r.ts, r.dir), (7, RawDir::Out));
            assert_eq!(r.msg.get(), l.trim(), "msg 자리는 그 줄 (앞뒤 공백은 JSON 값이 아니라 읽는 쪽이 뺀다)");
        }
    }

    #[test]
    fn non_json_stdout_and_stderr_lines() {
        let enc = encode(1, &RawIo::Out("Warning: 무엇 {"));
        assert_eq!(enc, "{\"ts\":1,\"dir\":\"out\",\"msg\":{\"_raw\":\"Warning: 무엇 {\"}}\n");
        let enc = encode(2, &RawIo::Err("panic: \"x\"\tat y"));
        assert_eq!(enc, "{\"ts\":2,\"dir\":\"err\",\"msg\":\"panic: \\\"x\\\"\\tat y\"}\n");
        let user = crate::adapter::Author::user(Some("porchr-ui".into()));
        let enc = encode(3, &RawIo::In { line: r#"{"type":"user"}"#, by: &user });
        assert_eq!(enc, "{\"ts\":3,\"dir\":\"in\",\"by\":\"user\",\"client\":\"porchr-ui\",\"msg\":{\"type\":\"user\"}}\n");
        let enc = encode(4, &RawIo::In { line: "{}", by: &crate::adapter::Author::user(None) });
        assert_eq!(enc, "{\"ts\":4,\"dir\":\"in\",\"by\":\"user\",\"msg\":{}}\n", "hello를 하지 않은 연결은 client 없이");
        let odd = crate::adapter::Author { by: InputBy::Porchr, client: Some("x".into()) };
        let enc = encode(5, &RawIo::In { line: "{}", by: &odd });
        assert_eq!(enc, "{\"ts\":5,\"dir\":\"in\",\"by\":\"porchr\",\"msg\":{}}\n", "porchr 줄에는 client가 없다");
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
        seg2 += &encode(4, &RawIo::Out("{}"));
        std::fs::write(sealed_path(&dir, 2, true), zstd::encode_all(seg2.as_bytes(), 3).unwrap()).unwrap();
        // 지금 조각: 옛 porchr가 새로 만든 파일에 쓴 줄(머리줄 없이 시작) → 이어서 새 porchr
        std::fs::write(dir.join(ACTIVE), old_line(5, "out", "{}")).unwrap();
        let mut w = RawWriter::new(&dir);
        w.append_run(&RunHeader::new(6, "0.2.0", "claude", "0.2.0")).unwrap();
        w.append(7, &RawIo::Err("경고")).unwrap();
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
            let _ = for_each_line_in(&segs[0], &mut |t| {
                ok.get_or_insert_with(|| serde_json::from_str::<serde_json::Value>(t).is_ok_and(|v| v["ts"].is_u64()));
                Ok(())
            });
            ok.unwrap_or(false)
        };
        files.retain(first_has_ts);
        let (mut lines, mut sessions) = (0, 0);
        for segs in &files {
            let mut old: Vec<(u64, String, serde_json::Value)> = vec![];
            for seg in segs {
                for_each_line_in(seg, &mut |t| {
                    let v: serde_json::Value = serde_json::from_str(t).unwrap();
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
                    "out" => RawIo::Out(&text),
                    _ => RawIo::Err(&text),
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

    #[test]
    fn opens_lazily_and_fixes_a_cut_last_line() {
        let dir = tmp();
        let mut w = RawWriter::new(&dir);
        assert!(!dir.join(ACTIVE).exists(), "쓰기 전에는 파일이 없다");
        std::fs::write(dir.join(ACTIVE), b"{\"ts\":0,\"dir\":\"out\",\"msg\":{\"cut").unwrap();
        w.append(1, &RawIo::Out("{}")).unwrap();
        let text = std::fs::read_to_string(dir.join(ACTIVE)).unwrap();
        assert!(text.ends_with("\n{\"ts\":1,\"dir\":\"out\",\"msg\":{}}\n"), "{text}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
