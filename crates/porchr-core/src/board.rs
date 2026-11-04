//! 맥락 보드 (ADR-0020): 세션 폴더의 `board.md`가 원본이다. 이 모듈은 그 파일을 읽고(parse), 쓰고(render),
//! 밖에서 고친 것을 알아챈다([`BoardFile::refresh`]).
//!
//! ```markdown
//! # 맥락 보드
//!
//! ## 결정
//!
//! - 권한 모드는 settings.json을 따른다 <!-- b1 seq:120 -->
//!   자세히는 두 칸 들여 쓴 줄
//!
//! ## 정할 것
//!
//! - [ ] 보드를 프로젝트마다 둘지 <!-- b2 seq:130 -->
//! ```
//!
//! - 칸은 `## 제목`(결정·정할 것·할 일·메모, 또는 decision·question·todo·note), 항목은 `- `(또는 `* `, `1. `) 줄
//! - 줄 끝 `<!-- b3 seq:120 -->`: 항목 id와 원래 메시지(이벤트 seq). Markdown으로 그리면 안 보이고 nvim에서는 보인다
//! - 너그럽게 읽는다: id 표시가 없는 줄은 새 항목, 모르는 칸 제목과 그 아래 항목·형식을 벗어난 줄은 메모로 둔다.
//!   새 id를 붙였으면 파일을 다시 쓴다 (id가 바뀌지 않게)

use anyhow::{Context, Result};
use porchr_proto::{Board, BoardItem, BoardKind};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const FILE_NAME: &str = "board.md";

const HEADER: &str = "# 맥락 보드\n\n<!-- porchr 맥락 보드 (ADR-0020). 고쳐도 된다: 칸은 \"## 제목\", 항목은 \"- \" 줄, 자세히는 두 칸 들여 쓴 줄. 줄 끝의 표시(b1 seq:120)는 지우지 않는다 -->\n";

/// 한 줄 글로 다듬는다: 줄바꿈은 빈칸으로, 앞뒤 빈칸은 뺀다
pub fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 자세히: 빈 줄을 빼고 줄마다 앞뒤 빈칸을 뺀다. 남는 것이 없으면 None
pub fn clean_detail(s: &str) -> Option<String> {
    let lines: Vec<&str> = s.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// 줄 끝의 `<!-- b3 seq:120 -->`를 떼어 낸다. 표시가 아니면(다른 주석이면) 글 그대로
fn split_marker(text: &str) -> (&str, Option<String>, Option<u64>) {
    let t = text.trim_end();
    let Some(body) = t.strip_suffix("-->") else { return (text, None, None) };
    let Some(start) = body.rfind("<!--") else { return (text, None, None) };
    let mut id = None;
    let mut seq = None;
    for tok in body[start + 4..].split_whitespace() {
        if let Some(n) = tok.strip_prefix("seq:").and_then(|n| n.parse::<u64>().ok()) {
            seq = Some(n);
        } else if is_id(tok) {
            id = Some(tok.to_string());
        } else {
            return (text, None, None);
        }
    }
    if id.is_none() && seq.is_none() {
        return (text, None, None);
    }
    (&t[..start], id, seq)
}

fn is_id(tok: &str) -> bool {
    tok.len() > 1 && tok.starts_with('b') && tok[1..].bytes().all(|b| b.is_ascii_digit())
}

fn id_num(id: &str) -> u64 {
    id[1..].parse().unwrap_or(0)
}

/// 목록 줄이면 (끝 표시, 글). `- `, `* `, `+ `, `1. `
fn list_item(line: &str) -> Option<(Option<bool>, &str)> {
    let rest = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .or_else(|| line.strip_prefix("+ "))
        .or_else(|| {
            let digits = line.bytes().take_while(u8::is_ascii_digit).count();
            (digits > 0).then(|| line[digits..].strip_prefix(". ").or_else(|| line[digits..].strip_prefix(") "))).flatten()
        })?;
    let (done, rest) = if let Some(r) = rest.strip_prefix("[ ] ") {
        (Some(false), r)
    } else if let Some(r) = rest.strip_prefix("[x] ").or_else(|| rest.strip_prefix("[X] ")) {
        (Some(true), r)
    } else if rest == "[ ]" {
        (Some(false), "")
    } else if rest == "[x]" || rest == "[X]" {
        (Some(true), "")
    } else {
        (None, rest)
    };
    Some((done, rest))
}

/// 읽은 결과. `rewrite`: 새 id를 붙였거나 겹친 id를 바꿨다 (파일을 다시 써야 id가 굳는다)
#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    pub board: Board,
    pub rewrite: bool,
}

pub fn parse(md: &str) -> Parsed {
    struct Raw {
        item: BoardItem,
        details: Vec<String>,
    }
    let mut raws: Vec<Raw> = Vec::new();
    let mut kind = BoardKind::Note;
    let mut in_item = false;
    let note = |text: String| Raw {
        item: BoardItem { id: String::new(), kind: BoardKind::Note, text, detail: None, done: false, seq: None },
        details: vec![],
    };
    for line in md.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let indented = line.starts_with("  ") || line.starts_with('\t');
        if indented && in_item {
            if let Some(r) = raws.last_mut() {
                r.details.push(trimmed.to_string());
            }
            continue;
        }
        // HTML 주석만 있는 줄(머리 안내 등)은 건너뛴다
        if trimmed.starts_with("<!--") && trimmed.ends_with("-->") {
            continue;
        }
        if let Some(h) = trimmed.strip_prefix("## ") {
            in_item = false;
            match BoardKind::parse(h) {
                Some(k) => kind = k,
                None => {
                    // 모르는 칸: 제목도 그 아래 항목도 메모로
                    kind = BoardKind::Note;
                    raws.push(note(one_line(h)));
                }
            }
            continue;
        }
        if trimmed.starts_with('#') && trimmed.trim_start_matches('#').starts_with(' ') {
            // `# 맥락 보드` 같은 다른 제목
            in_item = false;
            continue;
        }
        match list_item(trimmed) {
            Some((done, rest)) => {
                let (text, id, seq) = split_marker(rest);
                raws.push(Raw {
                    item: BoardItem { id: id.unwrap_or_default(), kind, text: one_line(text), detail: None, done: done.unwrap_or(false), seq },
                    details: vec![],
                });
                in_item = true;
            }
            None => {
                // 형식을 벗어난 줄은 메모로
                let (text, id, seq) = split_marker(trimmed);
                let mut r = note(one_line(text));
                r.item.id = id.unwrap_or_default();
                r.item.seq = seq;
                raws.push(r);
                in_item = true;
            }
        }
    }
    let mut items: Vec<BoardItem> = raws
        .into_iter()
        .filter(|r| !r.item.text.is_empty() || !r.details.is_empty())
        .map(|mut r| {
            r.item.detail = clean_detail(&r.details.join("\n"));
            r.item
        })
        .collect();
    // id: 겹치면 뒤의 것에 새 id, 없으면 새 id
    let mut seen = std::collections::HashSet::new();
    let mut rewrite = false;
    let mut next = items.iter().filter(|i| is_id(&i.id)).map(|i| id_num(&i.id)).max().unwrap_or(0);
    for it in &mut items {
        if it.id.is_empty() || !seen.insert(it.id.clone()) {
            next += 1;
            it.id = format!("b{next}");
            seen.insert(it.id.clone());
            rewrite = true;
        }
    }
    items.sort_by_key(|i| kind_order(i.kind));
    Parsed { board: Board { items }, rewrite }
}

fn kind_order(k: BoardKind) -> usize {
    BoardKind::ALL.iter().position(|x| *x == k).unwrap_or(BoardKind::ALL.len())
}

pub fn render(board: &Board) -> String {
    let mut out = String::from(HEADER);
    for kind in BoardKind::ALL {
        out.push_str(&format!("\n## {}\n", kind.title()));
        let mut first = true;
        for it in board.items.iter().filter(|i| i.kind == kind || (kind == BoardKind::Note && i.kind == BoardKind::Unknown)) {
            if first {
                out.push('\n');
                first = false;
            }
            let check = if it.done {
                "[x] "
            } else if kind.has_checkbox() {
                "[ ] "
            } else {
                ""
            };
            let marker = match it.seq {
                Some(s) => format!("<!-- {} seq:{s} -->", it.id),
                None => format!("<!-- {} -->", it.id),
            };
            out.push_str(&format!("- {check}{} {marker}\n", it.text));
            if let Some(d) = &it.detail {
                for l in d.lines() {
                    out.push_str(&format!("  {l}\n"));
                }
            }
        }
    }
    out
}

/// 사람·모델이 읽는 목록 (MCP `board_read`, `porchr board`). `with_seq`면 원래 메시지 seq도 보인다
pub fn text(board: &Board, with_seq: bool) -> String {
    if board.items.is_empty() {
        return "(보드가 비어 있다)\n".into();
    }
    let mut out = String::new();
    for kind in BoardKind::ALL {
        let items: Vec<&BoardItem> = board.of_kind(kind).collect();
        if items.is_empty() {
            continue;
        }
        out.push_str(&format!("{} ({})\n", kind.title(), kind.name()));
        for it in items {
            let check = if it.done {
                " [x]"
            } else if kind.has_checkbox() {
                " [ ]"
            } else {
                ""
            };
            let seq = match (with_seq, it.seq) {
                (true, Some(s)) => format!("  (seq {s})"),
                _ => String::new(),
            };
            out.push_str(&format!("- {}{check} {}{seq}\n", it.id, it.text));
            if let Some(d) = &it.detail {
                for l in d.lines() {
                    out.push_str(&format!("    {l}\n"));
                }
            }
        }
    }
    out
}

/// 보드를 고치는 일 하나
#[derive(Debug, Clone)]
pub enum Op {
    Add { kind: BoardKind, text: String, detail: Option<String>, seq: Option<u64> },
    /// `seq`: 있으면 원래 메시지를 바꾼다
    Update { id: String, kind: Option<BoardKind>, text: Option<String>, detail: Option<String>, done: Option<bool>, seq: Option<u64> },
    Remove { id: String },
}

#[derive(Debug, Clone, PartialEq)]
pub enum OpError {
    NotFound(String),
    Invalid(String),
}

impl std::fmt::Display for OpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(id) => write!(f, "보드에 그 항목이 없다: {id}"),
            Self::Invalid(m) => f.write_str(m),
        }
    }
}

fn valid_kind(k: BoardKind) -> Result<BoardKind, OpError> {
    if k == BoardKind::Unknown {
        return Err(OpError::Invalid("kind는 decision·question·todo·note 중 하나다".into()));
    }
    Ok(k)
}

/// 보드에 `op`를 한다. 돌려주는 값: 더하거나 고치거나 지운 항목. `next_id`는 이 보드에서 쓴 가장 큰 id 번호
pub fn apply(board: &mut Board, next_id: &mut u64, op: Op) -> Result<BoardItem, OpError> {
    let max = board.items.iter().map(|i| id_num(&i.id)).max().unwrap_or(0);
    *next_id = (*next_id).max(max);
    match op {
        Op::Add { kind, text, detail, seq } => {
            let kind = valid_kind(kind)?;
            let text = one_line(&text);
            if text.is_empty() {
                return Err(OpError::Invalid("text가 비어 있다".into()));
            }
            *next_id += 1;
            let item = BoardItem { id: format!("b{next_id}"), kind, text, detail: detail.as_deref().and_then(clean_detail), done: false, seq };
            let at = board.items.iter().rposition(|i| kind_order(i.kind) <= kind_order(kind)).map(|p| p + 1).unwrap_or(0);
            board.items.insert(at, item.clone());
            Ok(item)
        }
        Op::Update { id, kind, text, detail, done, seq } => {
            let pos = board.items.iter().position(|i| i.id == id).ok_or_else(|| OpError::NotFound(id.clone()))?;
            let mut it = board.items[pos].clone();
            if let Some(t) = text {
                let t = one_line(&t);
                if t.is_empty() {
                    return Err(OpError::Invalid("text가 비어 있다".into()));
                }
                it.text = t;
            }
            if let Some(d) = detail {
                it.detail = clean_detail(&d);
            }
            if let Some(d) = done {
                it.done = d;
            }
            if seq.is_some() {
                it.seq = seq;
            }
            match kind.map(valid_kind).transpose()? {
                // 칸을 옮기면 새 칸의 끝으로 간다
                Some(k) if k != it.kind => {
                    it.kind = k;
                    board.items.remove(pos);
                    let at = board.items.iter().rposition(|i| kind_order(i.kind) <= kind_order(k)).map(|p| p + 1).unwrap_or(0);
                    board.items.insert(at, it.clone());
                }
                _ => board.items[pos] = it.clone(),
            }
            Ok(it)
        }
        Op::Remove { id } => {
            let pos = board.items.iter().position(|i| i.id == id).ok_or(OpError::NotFound(id))?;
            Ok(board.items.remove(pos))
        }
    }
}

/// 파일이 바뀌었는지 보는 표시 (수정 시각, 크기)
type Stamp = (SystemTime, u64);

fn stamp_of(path: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// `board.md` 하나. 처음 읽기 전에는 비어 있다 ([`BoardFile::loaded`])
pub struct BoardFile {
    path: PathBuf,
    board: Board,
    stamp: Option<Stamp>,
    loaded: bool,
    next_id: u64,
}

impl BoardFile {
    pub fn new(path: PathBuf) -> Self {
        Self { path, board: Board::default(), stamp: None, loaded: false, next_id: 0 }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn loaded(&self) -> bool {
        self.loaded
    }

    pub fn board(&self) -> &Board {
        &self.board
    }

    /// 파일이 바뀌었으면(또는 처음이면) 다시 읽는다. 보드가 달라졌으면 true.
    /// 새 id를 붙였으면 파일을 다시 쓴다 (밖에서 더한 줄의 id가 다음에 읽을 때 바뀌지 않게)
    pub fn refresh(&mut self) -> Result<bool> {
        let now = stamp_of(&self.path);
        if self.loaded && now == self.stamp {
            return Ok(false);
        }
        let parsed = match now {
            Some(_) => {
                let md = std::fs::read_to_string(&self.path).with_context(|| format!("{} 를 읽지 못했다", self.path.display()))?;
                parse(&md)
            }
            None => Parsed { board: Board::default(), rewrite: false },
        };
        let first = !self.loaded;
        self.loaded = true;
        self.stamp = now;
        let changed = parsed.board != self.board;
        self.board = parsed.board;
        if parsed.rewrite {
            self.write()?;
        }
        Ok(changed && !(first && self.board.items.is_empty()))
    }

    /// 다시 읽고, `op`를 하고, 쓴다
    pub fn apply(&mut self, op: Op) -> Result<Result<BoardItem, OpError>> {
        self.refresh()?;
        let mut board = self.board.clone();
        let r = apply(&mut board, &mut self.next_id, op);
        if r.is_ok() {
            self.board = board;
            self.write()?;
        }
        Ok(r)
    }

    /// 임시 파일에 쓰고 바꿔 넣는다 (쓰다 만 파일을 nvim이 읽지 않게)
    fn write(&mut self) -> Result<()> {
        let tmp = self.path.with_extension("md.tmp");
        std::fs::write(&tmp, render(&self.board)).with_context(|| format!("{} 를 쓰지 못했다", tmp.display()))?;
        std::fs::rename(&tmp, &self.path).with_context(|| format!("{} 를 쓰지 못했다", self.path.display()))?;
        self.stamp = stamp_of(&self.path);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, kind: BoardKind, text: &str) -> BoardItem {
        BoardItem { id: id.into(), kind, text: text.into(), detail: None, done: false, seq: None }
    }

    #[test]
    fn render_then_parse_is_the_same_board() {
        let mut d = item("b1", BoardKind::Decision, "권한 모드는 settings.json을 따른다");
        d.seq = Some(120);
        d.detail = Some("ADR-0009\n사용자 결정".into());
        let mut q = item("b2", BoardKind::Question, "보드를 프로젝트마다 둘지");
        q.done = true;
        let t = item("b3", BoardKind::Todo, "MCP 서버 붙이기");
        let mut n = item("b4", BoardKind::Note, "로컬 MCP는 첫 턴에 붙는다");
        n.done = true;
        let board = Board { items: vec![d, q, t, n] };
        let md = render(&board);
        assert!(md.contains("## 결정\n\n- 권한 모드는 settings.json을 따른다 <!-- b1 seq:120 -->\n  ADR-0009\n  사용자 결정\n"), "{md}");
        assert!(md.contains("- [x] 보드를 프로젝트마다 둘지 <!-- b2 -->"), "{md}");
        assert!(md.contains("- [ ] MCP 서버 붙이기 <!-- b3 -->"), "{md}");
        assert!(md.contains("- [x] 로컬 MCP는 첫 턴에 붙는다 <!-- b4 -->"), "메모도 끝 표시는 남긴다: {md}");
        let p = parse(&md);
        assert_eq!(p.board, board);
        assert!(!p.rewrite);
        // 빈 보드도 칸 제목 넷은 쓴다 (nvim에서 어디에 쓸지 보이게)
        let empty = render(&Board::default());
        for k in BoardKind::ALL {
            assert!(empty.contains(&format!("## {}\n", k.title())));
        }
        assert_eq!(parse(&empty).board, Board::default());
    }

    #[test]
    fn hand_edits_are_read_leniently() {
        let md = "# 맥락 보드\n\n## 할 일\n- [ ] 첫째 <!-- b2 -->\n- 둘째 (id 없음)\n* [x] 셋째 <!-- b2 -->\n1. 넷째\n아무 형식도 아닌 줄\n\n## decision\n- 영어 제목도 된다 <!-- b9 seq:5 -->\n\n## 기타\n- 모르는 칸의 항목\n  들여 쓴 자세히\n\t탭도 자세히\n- 글 <!-- 그냥 주석 -->\n";
        let p = parse(md);
        assert!(p.rewrite, "새 id를 붙였다");
        let b = &p.board;
        let get = |t: &str| b.items.iter().find(|i| i.text == t).unwrap_or_else(|| panic!("{t}: {b:?}"));
        assert_eq!(get("영어 제목도 된다").kind, BoardKind::Decision);
        assert_eq!(get("영어 제목도 된다").seq, Some(5));
        assert_eq!(get("첫째").id, "b2");
        assert_eq!(get("첫째").kind, BoardKind::Todo);
        assert_eq!(get("둘째 (id 없음)").id, "b10", "가장 큰 id 다음");
        let third = get("셋째");
        assert!(third.done);
        assert_eq!(third.id, "b11", "겹친 id는 뒤의 것을 바꾼다");
        assert_eq!(get("넷째").kind, BoardKind::Todo);
        assert_eq!(get("아무 형식도 아닌 줄").kind, BoardKind::Note);
        assert_eq!(get("기타").kind, BoardKind::Note, "모르는 칸 제목은 메모로");
        let unk = get("모르는 칸의 항목");
        assert_eq!(unk.kind, BoardKind::Note);
        assert_eq!(unk.detail.as_deref(), Some("들여 쓴 자세히\n탭도 자세히"));
        assert_eq!(get("글 <!-- 그냥 주석 -->").kind, BoardKind::Note, "표시가 아닌 주석은 글로 둔다");
        // 칸 순서대로 놓인다
        let kinds: Vec<BoardKind> = b.items.iter().map(|i| i.kind).collect();
        let mut sorted = kinds.clone();
        sorted.sort_by_key(|k| kind_order(*k));
        assert_eq!(kinds, sorted);
        // 다시 쓰고 읽으면 id가 그대로다
        let again = parse(&render(b));
        assert_eq!(&again.board, b);
        assert!(!again.rewrite);
    }

    #[test]
    fn ops_add_update_remove() {
        let mut b = Board::default();
        let mut next = 0;
        let a = apply(&mut b, &mut next, Op::Add { kind: BoardKind::Todo, text: "  할 일\n하나 ".into(), detail: Some("\n자세히\n\n".into()), seq: Some(7) }).unwrap();
        assert_eq!((a.id.as_str(), a.text.as_str(), a.detail.as_deref(), a.seq), ("b1", "할 일 하나", Some("자세히"), Some(7)));
        apply(&mut b, &mut next, Op::Add { kind: BoardKind::Question, text: "물을 것".into(), detail: None, seq: None }).unwrap();
        apply(&mut b, &mut next, Op::Add { kind: BoardKind::Decision, text: "정한 것".into(), detail: None, seq: None }).unwrap();
        let order: Vec<&str> = b.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(order, ["b3", "b2", "b1"], "칸 순서대로 들어간다");
        // 정할 것 → 결정: 결정 칸의 끝으로
        let u = apply(&mut b, &mut next, Op::Update { id: "b2".into(), kind: Some(BoardKind::Decision), text: Some("정했다".into()), detail: None, done: None, seq: Some(42) }).unwrap();
        assert_eq!((u.kind, u.text.as_str(), u.seq), (BoardKind::Decision, "정했다", Some(42)));
        let order: Vec<&str> = b.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(order, ["b3", "b2", "b1"]);
        let u = apply(&mut b, &mut next, Op::Update { id: "b1".into(), kind: None, text: None, detail: Some(String::new()), done: Some(true), seq: None }).unwrap();
        assert!(u.done && u.detail.is_none(), "빈 자세히는 지운다");
        assert_eq!(u.seq, Some(7), "seq를 주지 않으면 원래 메시지는 그대로");
        assert_eq!(apply(&mut b, &mut next, Op::Remove { id: "b9".into() }), Err(OpError::NotFound("b9".into())));
        assert!(matches!(apply(&mut b, &mut next, Op::Add { kind: BoardKind::Note, text: " \n ".into(), detail: None, seq: None }), Err(OpError::Invalid(_))));
        assert!(matches!(apply(&mut b, &mut next, Op::Add { kind: BoardKind::Unknown, text: "x".into(), detail: None, seq: None }), Err(OpError::Invalid(_))));
        let r = apply(&mut b, &mut next, Op::Remove { id: "b3".into() }).unwrap();
        assert_eq!(r.id, "b3");
        // 지운 id는 다시 쓰지 않는다 (이 코어가 도는 동안)
        let n = apply(&mut b, &mut next, Op::Add { kind: BoardKind::Note, text: "새것".into(), detail: None, seq: None }).unwrap();
        assert_eq!(n.id, "b4");
    }

    #[test]
    fn file_refresh_sees_outside_edits() {
        let dir = std::env::temp_dir().join(format!("porchr-board-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        let mut f = BoardFile::new(path.clone());
        assert!(!f.loaded());
        assert!(!f.refresh().unwrap(), "파일이 없으면 빈 보드, 바뀐 것 아님");
        assert!(f.loaded());
        assert!(!path.exists(), "읽기만 해서는 파일을 만들지 않는다");
        let a = f.apply(Op::Add { kind: BoardKind::Todo, text: "하나".into(), detail: None, seq: None }).unwrap().unwrap();
        assert_eq!(a.id, "b1");
        assert!(path.exists());
        assert!(!f.refresh().unwrap(), "우리가 쓴 것은 바뀐 것이 아니다");
        // nvim에서 고친 것처럼: id 없는 줄을 더한다
        let md = std::fs::read_to_string(&path).unwrap().replace("## 메모\n", "## 메모\n\n- 밖에서 더한 메모\n");
        std::thread::sleep(std::time::Duration::from_millis(5));
        std::fs::write(&path, md).unwrap();
        assert!(f.refresh().unwrap(), "밖에서 고친 것을 알아챈다");
        let n = f.board().items.iter().find(|i| i.text == "밖에서 더한 메모").unwrap();
        assert_eq!(n.id, "b2");
        assert!(std::fs::read_to_string(&path).unwrap().contains("- 밖에서 더한 메모 <!-- b2 -->"), "새 id를 파일에 쓴다");
        assert!(!f.refresh().unwrap());
        // 파일을 지우면 빈 보드
        std::fs::remove_file(&path).unwrap();
        assert!(f.refresh().unwrap());
        assert!(f.board().items.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }
}
