//! 원본 (ADR-0013·0030·0031): CLI와 주고받은 줄을 세션 폴더에 붙여 쓴다. 모양은 porchr-proto `store`.
//!
//! - 줄마다 `{"ts","dir","by"?,"client"?,"msg"}`. **`msg`는 주고받은 줄 그대로다** (읽었다가 다시 쓰지 않는다. 키 순서·띄어쓰기·
//!   이스케이프·숫자 표기까지 같다). 겉봉은 타입으로 만들고 `msg` 자리에 줄을 끼운다
//! - stdout의 JSON 아닌 줄은 `{"_raw": 줄}`, stderr 줄은 JSON 문자열로 든다

use crate::adapter::RawIo;
use anyhow::Result;
use porchr_proto::store::{InputBy, RawDir, RunHeader};
use serde::Serialize;
use std::borrow::Cow;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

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
