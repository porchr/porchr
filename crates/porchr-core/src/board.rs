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
//! - 칸은 `## 제목`(결정·정할 것·할 일·메모, Decisions·Open questions·To do·Notes, 또는 decision·question·todo·note), 항목은 `- `(또는 `* `, `1. `) 줄
//! - **언어 (ADR-0028 결정 4):** 보드는 처음 쓸 때의 글 언어(설정 `lang`)로 쓰고, 그 뒤로는 그 언어를 지킨다 (맨 위 `# 맥락 보드`·`# Context board`로 알아본다).
//!   읽을 때는 두 언어의 제목·표시를 다 안다
//! - **사용자 칸 (ADR-0021):** 기본 넷이 아닌 `## 제목`은 그 세션의 칸이다 (설명은 제목 바로 아래 `<!-- 설명: … -->`).
//!   설정 파일 `[board] sections`의 칸은 `## 요구사항 <!-- 설정 -->`(영어 보드는 `<!-- config -->`, 설명은 `<!-- desc: … -->`)으로 쓴다. 설정에서 빠진 칸은 항목이 있으면 그 세션의 칸으로 남고,
//!   비어 있으면 사라진다. 칸 순서는 기본 넷 → 설정 칸 → 세션 칸
//! - 줄 끝 `<!-- b3 seq:120 -->`: 항목 id와 원래 메시지(이벤트 seq). Markdown으로 그리면 안 보이고 nvim에서는 보인다.
//!   원래 메시지가 다른 세션에 있으면(`/clear` 앞 세션에서 복사한 항목, ADR-0033) `<!-- b3 seq:120 session:<그 세션 id> -->`
//! - 너그럽게 읽는다: id 표시가 없는 줄은 새 항목, 형식을 벗어난 줄은 메모로 둔다.
//!   새 id를 붙였으면 파일을 다시 쓴다 (id가 바뀌지 않게)

use anyhow::{Context, Result};
use porchr_proto::{Board, BoardItem, BoardKind, BoardSection, Lang, SectionSource};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::SystemTime;

/// 설정 파일의 칸 하나 (`[board] sections = [{ name = "요구사항", desc = "…" }]`, ADR-0021)
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SectionDef {
    pub name: String,
    #[serde(default)]
    pub desc: Option<String>,
}

/// 모든 세션이 같이 보는 설정 칸. 코어가 설정 파일이 바뀌면 고치고, 세대(번호)가 바뀌면 보드마다 칸을 다시 맞춘다
#[derive(Debug, Clone, Default)]
pub struct Sections(Arc<RwLock<(u64, Vec<SectionDef>)>>);

impl Sections {
    pub fn new(defs: Vec<SectionDef>) -> Self {
        Self(Arc::new(RwLock::new((0, defs))))
    }

    /// (세대, 칸들)
    pub fn get(&self) -> (u64, Vec<SectionDef>) {
        self.0.read().unwrap().clone()
    }

    /// 바꾼다. 달라졌으면 세대를 올리고 true
    pub fn set(&self, defs: Vec<SectionDef>) -> bool {
        let mut g = self.0.write().unwrap();
        if g.1 == defs {
            return false;
        }
        g.0 += 1;
        g.1 = defs;
        true
    }
}

/// 칸 이름 글자 수 한도
const NAME_MAX: usize = 40;

/// 같은 칸 이름인가 (앞뒤 빈칸·대소문자 무시)
fn same_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// 사용자 칸 이름으로 쓸 수 있나: 한 줄, 40자까지, 기본 넷의 이름·제목이 아니고, `#`·`<!--`가 없다. 다듬은 이름을 돌려준다
pub fn check_name(name: &str) -> Result<String, String> {
    let n = one_line(name);
    if n.is_empty() {
        return Err(t!("board.name_empty").into_owned());
    }
    if n.chars().count() > NAME_MAX {
        return Err(t!("board.name_too_long", max = NAME_MAX).into_owned());
    }
    if n.starts_with('#') || n.contains("<!--") || n.contains("-->") {
        return Err(t!("board.name_bad_chars").into_owned());
    }
    if BoardKind::parse(&n).is_some() {
        return Err(t!("board.name_builtin", name = n).into_owned());
    }
    Ok(n)
}

/// 설정 칸을 다듬는다: 잘못된 이름·겹친 이름은 빼고 그 까닭을 돌려준다
pub fn clean_defs(defs: Vec<SectionDef>) -> (Vec<SectionDef>, Vec<String>) {
    let mut out: Vec<SectionDef> = vec![];
    let mut warns = vec![];
    for d in defs {
        match check_name(&d.name) {
            Ok(n) if out.iter().any(|o| same_name(&o.name, &n)) => warns.push(t!("board.config_duplicate", name = n).into_owned()),
            Ok(n) => out.push(SectionDef { name: n, desc: d.desc.as_deref().map(one_line).filter(|x| !x.is_empty()) }),
            Err(e) => warns.push(t!("board.config_invalid", error = e, name = d.name).into_owned()),
        }
    }
    (out, warns)
}

pub const FILE_NAME: &str = "board.md";

/// 보드 파일 맨 위 제목 (파일의 언어를 이것으로 알아본다)
fn board_title(lang: Lang) -> &'static str {
    match lang {
        Lang::Ko => "맥락 보드",
        Lang::En => "Context board",
    }
}

/// 설정 칸 표시 `## 요구사항 <!-- 설정 -->`
fn config_mark(lang: Lang) -> &'static str {
    match lang {
        Lang::Ko => "설정",
        Lang::En => "config",
    }
}

/// 세션 칸 설명 `<!-- 설명: … -->`
fn desc_mark(lang: Lang) -> &'static str {
    match lang {
        Lang::Ko => "설명:",
        Lang::En => "desc:",
    }
}

fn header(lang: Lang) -> String {
    format!("# {}\n\n<!-- {} -->\n", board_title(lang), t!("board.header_note", locale = lang.code()))
}

/// 보드 파일의 언어: 맨 위 제목, 없으면 기본 칸 제목으로 (한국어 제목이 하나라도 있으면 한국어: 맨 위 제목이 없는 옛 보드는
/// 한국어였다). 알 수 없으면(빈 파일, 사용자 칸만) None
pub fn detect_lang(md: &str) -> Option<Lang> {
    let mut by_section: Option<Lang> = None;
    for line in md.lines().map(str::trim) {
        if let Some(t) = line.strip_prefix("# ") {
            if let Some(l) = Lang::ALL.into_iter().find(|l| board_title(*l).eq_ignore_ascii_case(t.trim())) {
                return Some(l);
            }
        } else if let Some(h) = line.strip_prefix("## ") {
            match BoardKind::title_lang(split_heading(h).0) {
                Some(Lang::Ko) => by_section = Some(Lang::Ko),
                Some(l) => by_section = by_section.or(Some(l)),
                None => {}
            }
        }
    }
    by_section
}

/// 한 줄 글로 다듬는다: 줄바꿈은 빈칸으로, 앞뒤 빈칸은 뺀다
pub fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 자세히: 빈 줄을 빼고 줄마다 앞뒤 빈칸을 뺀다. 남는 것이 없으면 None
pub fn clean_detail(s: &str) -> Option<String> {
    let lines: Vec<&str> = s.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// 줄 끝 표시에서 읽은 것
#[derive(Debug, Default)]
struct Marker {
    id: Option<String>,
    seq: Option<u64>,
    /// `session:<id>`: 원래 메시지가 있는 다른 세션
    session: Option<String>,
}

/// 세션 id로 쓸 수 있는 글 (uuid 모양: 영문·숫자·`-`)
pub fn is_session_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// 줄 끝의 `<!-- b3 seq:120 -->`(`session:<id>`까지)를 떼어 낸다. 표시가 아니면(다른 주석이면) 글 그대로
fn split_marker(text: &str) -> (&str, Marker) {
    let t = text.trim_end();
    let Some(body) = t.strip_suffix("-->") else { return (text, Marker::default()) };
    let Some(start) = body.rfind("<!--") else { return (text, Marker::default()) };
    let mut m = Marker::default();
    for tok in body[start + 4..].split_whitespace() {
        if let Some(n) = tok.strip_prefix("seq:").and_then(|n| n.parse::<u64>().ok()) {
            m.seq = Some(n);
        } else if let Some(sid) = tok.strip_prefix("session:").filter(|s| is_session_id(s)) {
            m.session = Some(sid.to_string());
        } else if is_id(tok) {
            m.id = Some(tok.to_string());
        } else {
            return (text, Marker::default());
        }
    }
    if m.id.is_none() && m.seq.is_none() {
        return (text, Marker::default());
    }
    // 다른 세션은 원래 메시지(seq)와 같이일 때만 뜻이 있다
    if m.seq.is_none() {
        m.session = None;
    }
    (&t[..start], m)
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

/// 읽은 결과. `rewrite`: 새 id를 붙였거나 겹친 id를 바꿨다 (파일을 다시 써야 id가 굳는다).
/// `lang`: 파일에서 알아본 언어 (모르면 None: 기본 칸 제목은 `parse`에 준 언어로 했다)
#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    pub board: Board,
    pub rewrite: bool,
    pub lang: Option<Lang>,
}

/// 파일에 있던 사용자 칸 제목
struct FileSection {
    kind: BoardKind,
    desc: Option<String>,
    /// `<!-- 설정 -->` 표시 (설정 칸으로 썼던 것)
    config: bool,
}

/// `## 요구사항 <!-- 설정 -->` → (이름, 설정 표시가 있나). 표시는 두 언어 다 안다
fn split_heading(h: &str) -> (&str, bool) {
    let t = h.trim();
    if let Some(body) = t.strip_suffix("-->") {
        if let Some(start) = body.rfind("<!--") {
            let mark = body[start + 4..].trim();
            return (t[..start].trim(), Lang::ALL.iter().any(|l| config_mark(*l) == mark));
        }
    }
    (t, false)
}

/// 칸 목록: 기본 넷 → 설정 칸(설명은 설정, 없으면 파일) → 설정에 없는 파일의 칸 (설정 표시가 있고 비어 있으면 뺀다)
fn assemble(file: &[FileSection], defs: &[SectionDef], items: &[BoardItem], lang: Lang) -> Vec<BoardSection> {
    let mut secs: Vec<BoardSection> = BoardKind::ALL.into_iter().map(|k| BoardSection::builtin(k, lang)).collect();
    for d in defs {
        let kind = BoardKind::Custom(d.name.clone());
        let desc = d.desc.clone().or_else(|| file.iter().find(|f| f.kind == kind).and_then(|f| f.desc.clone()));
        secs.push(BoardSection { title: d.name.clone(), kind, desc, source: SectionSource::Config });
    }
    for f in file {
        if secs.iter().any(|s| s.kind == f.kind) {
            continue;
        }
        if f.config && !items.iter().any(|i| i.kind == f.kind) {
            continue;
        }
        secs.push(BoardSection { title: f.kind.title(lang).to_string(), kind: f.kind.clone(), desc: f.desc.clone(), source: SectionSource::Session });
    }
    secs
}

/// 읽는다. `defs`: 설정 칸. 파일에서 언어를 알아보지 못하면 기본 칸 제목은 지금 글 언어로
pub fn parse(md: &str, defs: &[SectionDef]) -> Parsed {
    parse_in(md, defs, porchr_client::lang::current())
}

/// 읽는다. `lang`: 파일에서 언어를 알아보지 못할 때 기본 칸 제목의 언어
pub fn parse_in(md: &str, defs: &[SectionDef], lang: Lang) -> Parsed {
    struct Raw {
        item: BoardItem,
        details: Vec<String>,
    }
    let mut raws: Vec<Raw> = Vec::new();
    let mut files: Vec<FileSection> = Vec::new();
    let mut kind = BoardKind::Note;
    let mut in_item = false;
    // 지금 사용자 칸 제목 바로 아래인가 (설명 주석을 받는 자리)
    let mut after_heading = false;
    let note = |text: String| Raw {
        item: BoardItem { id: String::new(), kind: BoardKind::Note, text, detail: None, done: false, seq: None, seq_session: None },
        details: vec![],
    };
    // 칸 제목은 그 파일의 언어로 읽는다 (다른 언어의 제목은 사용자 칸, 검토 R1)
    let found = detect_lang(md);
    let file_lang = found.unwrap_or(lang);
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
        // HTML 주석만 있는 줄(머리 안내 등)은 건너뛴다. 사용자 칸 제목 바로 아래의 `<!-- 설명: … -->`는 그 칸의 설명
        if trimmed.starts_with("<!--") && trimmed.ends_with("-->") && trimmed.len() >= 7 {
            let body = trimmed[4..trimmed.len() - 3].trim();
            if let (true, Some(d)) = (after_heading, Lang::ALL.iter().find_map(|l| body.strip_prefix(desc_mark(*l)))) {
                if let Some(f) = files.last_mut().filter(|f| f.kind == kind) {
                    f.desc = Some(one_line(d)).filter(|x| !x.is_empty());
                }
            }
            continue;
        }
        after_heading = false;
        if let Some(h) = trimmed.strip_prefix("## ") {
            in_item = false;
            let (name, config) = split_heading(h);
            let name = one_line(name);
            kind = BoardKind::from_heading(&name, file_lang);
            if kind.is_custom() {
                if name.is_empty() {
                    kind = BoardKind::Note;
                } else {
                    // 같은 이름의 칸이 또 있으면 하나로 모은다
                    if !files.iter().any(|f| f.kind == kind) {
                        files.push(FileSection { kind: kind.clone(), desc: None, config });
                    }
                    after_heading = true;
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
                let (text, m) = split_marker(rest);
                raws.push(Raw {
                    item: BoardItem {
                        id: m.id.unwrap_or_default(),
                        kind: kind.clone(),
                        text: one_line(text),
                        detail: None,
                        done: done.unwrap_or(false),
                        seq: m.seq,
                        seq_session: m.session,
                    },
                    details: vec![],
                });
                in_item = true;
            }
            None => {
                // 형식을 벗어난 줄은 메모로
                let (text, m) = split_marker(trimmed);
                let mut r = note(one_line(text));
                r.item.id = m.id.unwrap_or_default();
                r.item.seq = m.seq;
                r.item.seq_session = m.session;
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
    let sections = assemble(&files, defs, &items, found.unwrap_or(lang));
    items.sort_by_key(|i| kind_order(&i.kind, &sections));
    Parsed { board: Board { items, sections }, rewrite, lang: found }
}

/// 칸 순서 (없는 칸은 맨 뒤)
fn kind_order(k: &BoardKind, sections: &[BoardSection]) -> usize {
    sections.iter().position(|s| &s.kind == k).unwrap_or(sections.len())
}

/// 칸 목록. 항목이 있는데 칸이 없으면(있어서는 안 된다) 그 칸을 세션 칸으로 더한다 (잃지 않게)
fn sections_with_orphans(board: &Board, lang: Lang) -> Vec<BoardSection> {
    let mut secs = board.sections();
    for it in &board.items {
        if !secs.iter().any(|s| s.kind == it.kind) {
            secs.push(BoardSection { title: it.kind.title(lang).to_string(), kind: it.kind.clone(), desc: None, source: SectionSource::Session });
        }
    }
    secs
}

/// 쓴다. 기본 칸 제목은 `lang`으로 (보드 파일의 언어, [`BoardFile`]이 지킨다)
pub fn render(board: &Board, lang: Lang) -> String {
    let mut out = header(lang);
    for sec in sections_with_orphans(board, lang) {
        let kind = &sec.kind;
        let title = match sec.source {
            SectionSource::Builtin => kind.title(lang),
            _ => &sec.title,
        };
        match sec.source {
            SectionSource::Config => out.push_str(&format!("\n## {title} <!-- {} -->\n", config_mark(lang))),
            _ => out.push_str(&format!("\n## {title}\n")),
        }
        // 세션 칸의 설명 (설정 칸의 설명은 설정 파일에 있다)
        if let (SectionSource::Session, Some(d)) = (sec.source, &sec.desc) {
            out.push_str(&format!("\n<!-- {} {d} -->\n", desc_mark(lang)));
        }
        let mut first = true;
        for it in board.items.iter().filter(|i| &i.kind == kind) {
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
            let marker = match (it.seq, &it.seq_session) {
                (Some(s), Some(sid)) => format!("<!-- {} seq:{s} session:{sid} -->", it.id),
                (Some(s), None) => format!("<!-- {} seq:{s} -->", it.id),
                (None, _) => format!("<!-- {} -->", it.id),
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

/// 사람이 읽는 목록 (`porchr board`): 지금 글 언어로. `with_seq`면 원래 메시지 seq도 보인다
pub fn text(board: &Board, with_seq: bool) -> String {
    text_in(board, with_seq, porchr_client::lang::current())
}

/// 사람·모델이 읽는 목록 (MCP `board_read`는 영어, `porchr board`는 글 언어). `with_seq`면 원래 메시지 seq도 보인다.
/// 기본 칸은 `lang`의 제목으로 (보드 파일의 언어와 상관없이)
pub fn text_in(board: &Board, with_seq: bool, lang: Lang) -> String {
    let secs = sections_with_orphans(board, lang);
    let custom: Vec<&BoardSection> = secs.iter().filter(|s| s.kind.is_custom()).collect();
    let mut out = String::new();
    if !custom.is_empty() {
        // 사용자 칸이 있으면 칸 목록부터 (모델이 kind로 쓸 이름)
        let names: Vec<String> = custom
            .iter()
            .map(|s| match &s.desc {
                Some(d) => format!("{} ({d})", s.title),
                None => s.title.clone(),
            })
            .collect();
        out.push_str(&format!("{}\n", t!("board.text_custom", locale = lang.code(), names = names.join(" · "))));
    }
    if board.items.is_empty() {
        out.push_str(&format!("{}\n", t!("board.text_empty", locale = lang.code())));
        return out;
    }
    if !custom.is_empty() {
        out.push('\n');
    }
    for sec in &secs {
        let kind = &sec.kind;
        let items: Vec<&BoardItem> = board.of_kind(kind).collect();
        if items.is_empty() {
            continue;
        }
        match kind.is_custom() {
            true => out.push_str(&format!("{}\n", t!("board.text_custom_heading", locale = lang.code(), title = kind.title(lang)))),
            false => out.push_str(&format!("{} ({})\n", kind.title(lang), kind.name())),
        }
        for it in items {
            let check = if it.done {
                " [x]"
            } else if kind.has_checkbox() {
                " [ ]"
            } else {
                ""
            };
            let seq = match (with_seq, it.seq, &it.seq_session) {
                (true, Some(s), Some(sid)) => format!("  (seq {s} · {})", sid.chars().take(8).collect::<String>()),
                (true, Some(s), None) => format!("  (seq {s})"),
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
    /// 다른 세션의 항목을 그대로 더한다 (`board.copy`, ADR-0033): 칸·글·자세히·끝 표시·원래 메시지(`seq`·`seq_session`). id는 새로
    Copy(BoardItem),
    /// `seq`: 있으면 원래 메시지를 바꾼다 (이 세션의 이벤트로)
    Update { id: String, kind: Option<BoardKind>, text: Option<String>, detail: Option<String>, done: Option<bool>, seq: Option<u64> },
    Remove { id: String },
}

/// 보드를 고치지 못한 까닭. 글은 [`OpError::message`]로 언어를 골라 만든다 (Claude에게는 영어, ADR-0028 결정 4)
#[derive(Debug, Clone, PartialEq)]
pub enum OpError {
    NotFound(String),
    /// 그 칸이 없다 (칸 고치기)
    SectionNotFound(String),
    /// 항목의 칸이 보드에 없다 (이름, 있는 칸 이름들)
    NoSuchKind { name: String, sections: String },
    /// 기본 칸은 바꾸거나 지우지 않는다
    BuiltinSection(String),
    /// 설정 파일의 칸이다
    ConfigSection(String),
    /// 그 칸이 이미 있다
    SectionExists(String),
    /// text가 비어 있다
    EmptyText,
    /// 칸 이름을 쓸 수 없다 ([`check_name`]의 글, 지금 글 언어. 칸 고치기는 UI만 한다)
    BadName(String),
}

impl OpError {
    /// 잘못된 요청인가 (코드 INVALID_PARAMS). 아니면 없는 것 (NOT_FOUND 갈래)
    pub fn is_invalid(&self) -> bool {
        !matches!(self, Self::NotFound(_) | Self::SectionNotFound(_))
    }

    pub fn message(&self, lang: Lang) -> String {
        let l = lang.code();
        match self {
            Self::NotFound(id) => t!("board.err_not_found", locale = l, id = id),
            Self::SectionNotFound(n) => t!("board.err_section_not_found", locale = l, name = n),
            Self::NoSuchKind { name, sections } => t!("board.err_no_kind", locale = l, name = name, sections = sections),
            Self::BuiltinSection(n) => t!("board.err_builtin", locale = l, name = n),
            Self::ConfigSection(n) => t!("board.err_config_section", locale = l, name = n),
            Self::SectionExists(n) => t!("board.err_exists", locale = l, name = n),
            Self::EmptyText => t!("board.err_empty_text", locale = l),
            Self::BadName(m) => m.clone().into(),
        }
        .into_owned()
    }
}

/// 칸을 고치는 일 하나 (이 세션의 칸, ADR-0021)
#[derive(Debug, Clone)]
pub enum SectionOp {
    Add { name: String, desc: Option<String> },
    /// `desc`의 빈 글은 설명 지우기
    Update { name: String, new_name: Option<String>, desc: Option<String> },
    /// 항목은 메모로 옮긴다
    Remove { name: String },
}

impl std::fmt::Display for OpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message(porchr_client::lang::current()))
    }
}

/// 칸 이름들 (오류 글에 보인다): "decision·question·todo·note·요구사항"
pub fn section_names(board: &Board) -> String {
    board.sections().iter().map(|s| s.kind.name().to_string()).collect::<Vec<_>>().join("·")
}

/// 보드에 있는 칸인가. 사용자 칸은 이름의 대소문자·빈칸을 무시하고 찾아 그 칸의 이름으로 맞춘다
fn valid_kind(board: &Board, k: BoardKind) -> Result<BoardKind, OpError> {
    let secs = board.sections();
    if let Some(s) = secs.iter().find(|s| s.kind == k || (k.is_custom() && same_name(s.kind.name(), k.name()))) {
        return Ok(s.kind.clone());
    }
    Err(OpError::NoSuchKind { name: k.name().to_string(), sections: section_names(board) })
}

/// 이 세션의 칸을 찾는다 (기본·설정 칸이면 고칠 수 없다는 오류)
fn session_section(board: &Board, name: &str) -> Result<usize, OpError> {
    let at = board
        .sections
        .iter()
        .position(|s| same_name(s.kind.name(), name) || same_name(&s.title, name))
        .ok_or_else(|| OpError::SectionNotFound(name.to_string()))?;
    match board.sections[at].source {
        SectionSource::Builtin => Err(OpError::BuiltinSection(name.to_string())),
        SectionSource::Config => Err(OpError::ConfigSection(name.to_string())),
        _ => Ok(at),
    }
}

/// 칸을 고친다. 돌려주는 값: (그 칸, 지울 때 메모로 옮긴 항목 수)
pub fn apply_section(board: &mut Board, op: SectionOp) -> Result<(BoardSection, Option<usize>), OpError> {
    if board.sections.is_empty() {
        board.sections = board.sections();
    }
    let taken = |board: &Board, n: &str, except: Option<usize>| {
        board.sections.iter().enumerate().any(|(i, s)| Some(i) != except && (same_name(s.kind.name(), n) || same_name(&s.title, n)))
    };
    let clean_desc = |d: &str| Some(one_line(d)).filter(|x| !x.is_empty());
    match op {
        SectionOp::Add { name, desc } => {
            let n = check_name(&name).map_err(OpError::BadName)?;
            if taken(board, &n, None) {
                return Err(OpError::SectionExists(n));
            }
            let sec = BoardSection { kind: BoardKind::Custom(n.clone()), title: n, desc: desc.as_deref().and_then(clean_desc), source: SectionSource::Session };
            board.sections.push(sec.clone());
            Ok((sec, None))
        }
        SectionOp::Update { name, new_name, desc } => {
            let at = session_section(board, &name)?;
            if let Some(nn) = new_name {
                let n = check_name(&nn).map_err(OpError::BadName)?;
                if taken(board, &n, Some(at)) {
                    return Err(OpError::SectionExists(n));
                }
                let old = board.sections[at].kind.clone();
                let new = BoardKind::Custom(n.clone());
                for it in board.items.iter_mut().filter(|i| i.kind == old) {
                    it.kind = new.clone();
                }
                board.sections[at].kind = new;
                board.sections[at].title = n;
            }
            if let Some(d) = desc {
                board.sections[at].desc = clean_desc(&d);
            }
            Ok((board.sections[at].clone(), None))
        }
        SectionOp::Remove { name } => {
            let at = session_section(board, &name)?;
            let sec = board.sections.remove(at);
            let mut moved = 0;
            for it in board.items.iter_mut().filter(|i| i.kind == sec.kind) {
                it.kind = BoardKind::Note;
                moved += 1;
            }
            let secs = board.sections.clone();
            board.items.sort_by_key(|i| kind_order(&i.kind, &secs));
            Ok((sec, Some(moved)))
        }
    }
}

/// 보드에 `op`를 한다. 돌려주는 값: 더하거나 고치거나 지운 항목. `next_id`는 이 보드에서 쓴 가장 큰 id 번호
pub fn apply(board: &mut Board, next_id: &mut u64, op: Op) -> Result<BoardItem, OpError> {
    let max = board.items.iter().map(|i| id_num(&i.id)).max().unwrap_or(0);
    *next_id = (*next_id).max(max);
    match op {
        Op::Add { kind, text, detail, seq } => {
            let kind = valid_kind(board, kind)?;
            let text = one_line(&text);
            if text.is_empty() {
                return Err(OpError::EmptyText);
            }
            *next_id += 1;
            let secs = board.sections();
            let order = kind_order(&kind, &secs);
            let item = BoardItem { id: format!("b{next_id}"), kind, text, detail: detail.as_deref().and_then(clean_detail), done: false, seq, seq_session: None };
            let at = board.items.iter().rposition(|i| kind_order(&i.kind, &secs) <= order).map(|p| p + 1).unwrap_or(0);
            board.items.insert(at, item.clone());
            Ok(item)
        }
        Op::Copy(from) => {
            let kind = valid_kind(board, from.kind)?;
            let text = one_line(&from.text);
            if text.is_empty() {
                return Err(OpError::EmptyText);
            }
            *next_id += 1;
            let secs = board.sections();
            let order = kind_order(&kind, &secs);
            let detail = from.detail.as_deref().and_then(clean_detail);
            let item = BoardItem { id: format!("b{next_id}"), kind, text, detail, done: from.done, seq: from.seq, seq_session: from.seq.and(from.seq_session) };
            let at = board.items.iter().rposition(|i| kind_order(&i.kind, &secs) <= order).map(|p| p + 1).unwrap_or(0);
            board.items.insert(at, item.clone());
            Ok(item)
        }
        Op::Update { id, kind, text, detail, done, seq } => {
            let pos = board.items.iter().position(|i| i.id == id).ok_or_else(|| OpError::NotFound(id.clone()))?;
            let mut it = board.items[pos].clone();
            if let Some(t) = text {
                let t = one_line(&t);
                if t.is_empty() {
                    return Err(OpError::EmptyText);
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
                // 이 세션의 이벤트다 (복사한 항목도 정한 자리는 이 세션)
                it.seq_session = None;
            }
            match kind.map(|k| valid_kind(board, k)).transpose()? {
                // 칸을 옮기면 새 칸의 끝으로 간다
                Some(k) if k != it.kind => {
                    let secs = board.sections();
                    let order = kind_order(&k, &secs);
                    it.kind = k;
                    board.items.remove(pos);
                    let at = board.items.iter().rposition(|i| kind_order(&i.kind, &secs) <= order).map(|p| p + 1).unwrap_or(0);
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
    /// 설정 칸과, 마지막으로 맞춘 세대
    sections: Sections,
    generation: u64,
    /// 파일의 언어. 모르면(아직 없는 파일 등) 쓸 때의 글 언어로 쓰고 그 언어를 지킨다
    lang: Option<Lang>,
}

impl BoardFile {
    pub fn new(path: PathBuf, sections: Sections) -> Self {
        Self { path, board: Board::default(), stamp: None, loaded: false, next_id: 0, sections, generation: 0, lang: None }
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
    /// 설정 칸이 바뀌었으면(세대) 파일이 그대로여도 칸을 다시 맞춘다
    pub fn refresh(&mut self) -> Result<bool> {
        let now = stamp_of(&self.path);
        let (generation, defs) = self.sections.get();
        if self.loaded && now == self.stamp && generation == self.generation {
            return Ok(false);
        }
        self.generation = generation;
        let parsed = match now {
            Some(_) => {
                let md = std::fs::read_to_string(&self.path).with_context(|| t!("board.read_failed", path = self.path.display()))?;
                parse_in(&md, &defs, self.lang())
            }
            None => parse_in("", &defs, self.lang()),
        };
        self.lang = parsed.lang.or(self.lang);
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

    /// 다시 읽고, 칸을 고치고, 쓴다
    pub fn apply_section(&mut self, op: SectionOp) -> Result<Result<(BoardSection, Option<usize>), OpError>> {
        self.refresh()?;
        let mut board = self.board.clone();
        let r = apply_section(&mut board, op);
        if r.is_ok() {
            self.board = board;
            self.write()?;
        }
        Ok(r)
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

    /// 보드 파일의 언어 (모르면 지금 글 언어)
    fn lang(&self) -> Lang {
        self.lang.unwrap_or_else(porchr_client::lang::current)
    }

    /// 임시 파일에 쓰고 바꿔 넣는다 (쓰다 만 파일을 nvim이 읽지 않게)
    fn write(&mut self) -> Result<()> {
        let lang = self.lang();
        let tmp = self.path.with_extension("md.tmp");
        std::fs::write(&tmp, render(&self.board, lang)).with_context(|| t!("board.write_failed", path = tmp.display()))?;
        std::fs::rename(&tmp, &self.path).with_context(|| t!("board.write_failed", path = self.path.display()))?;
        self.lang = Some(lang);
        // 처음 쓸 때 언어가 정해진다: 읽을 때 다른 언어로 만든 기본 칸 제목을 파일과 맞춘다 (검토 R4)
        for sec in self.board.sections.iter_mut().filter(|sec| !sec.kind.is_custom()) {
            sec.title = sec.kind.title(lang).to_string();
        }
        self.stamp = stamp_of(&self.path);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 글을 맞대는 시험은 한국어로 (porchr_client::lang::pin)
    fn ko() {
        porchr_client::lang::pin(Lang::Ko);
    }

    fn item(id: &str, kind: BoardKind, text: &str) -> BoardItem {
        BoardItem { id: id.into(), kind, text: text.into(), detail: None, done: false, seq: None, seq_session: None }
    }

    /// 기본 칸 넷만 있는 보드
    fn plain(items: Vec<BoardItem>) -> Board {
        Board { items, sections: BoardKind::ALL.into_iter().map(|k| BoardSection::builtin(k, porchr_proto::Lang::Ko)).collect() }
    }

    fn custom(n: &str) -> BoardKind {
        BoardKind::Custom(n.into())
    }

    fn def(n: &str, d: Option<&str>) -> SectionDef {
        SectionDef { name: n.into(), desc: d.map(String::from) }
    }

    fn names(b: &Board) -> Vec<(String, SectionSource, Option<String>)> {
        b.sections.iter().map(|s| (s.title.clone(), s.source, s.desc.clone())).collect()
    }

    /// 앞 세션에서 복사한 항목: 원래 메시지가 있는 세션도 줄 끝 표시에 (ADR-0033)
    #[test]
    fn items_can_point_at_a_message_in_another_session() {
        let sid = "0195a2ae-4af5-4544-8295-dd4f2c97f8a8";
        let mut d = item("b1", BoardKind::Decision, "앞 세션에서 정한 것");
        d.seq = Some(120);
        d.seq_session = Some(sid.into());
        let board = Board { items: vec![d.clone(), item("b2", BoardKind::Note, "여기서 쓴 것")], sections: vec![] };
        let md = render(&board, Lang::Ko);
        assert!(md.contains(&format!("- 앞 세션에서 정한 것 <!-- b1 seq:120 session:{sid} -->\n")), "{md}");
        let back = parse(&md, &[]).board;
        assert_eq!(back.get("b1"), Some(&d));
        assert_eq!(back.get("b2").unwrap().seq_session, None);
        // seq 없는 session은 뜻이 없다. 세션 id로 쓸 수 없는 글이면 표시가 아니다
        let p = parse("## 결정\n- 하나 <!-- b1 session:abc -->\n- 둘 <!-- b2 seq:3 session:a/b -->\n", &[]).board;
        assert_eq!(p.get("b1").map(|i| (i.seq, i.seq_session.clone())), Some((None, None)));
        assert!(p.items.iter().any(|i| i.text == "둘 <!-- b2 seq:3 session:a/b -->"), "{:?}", p.items);
        // 복사: 끝 표시·원래 메시지까지, id는 새로. 이 세션에서 정한 자리로 옮기면(update seq) 다른 세션 표시는 빠진다
        let mut b = Board::default();
        let mut next = 0;
        let c = apply(&mut b, &mut next, Op::Copy(BoardItem { done: true, kind: BoardKind::Todo, ..d.clone() })).unwrap();
        assert_eq!((c.id.as_str(), c.done, c.seq, c.seq_session.as_deref()), ("b1", true, Some(120), Some(sid)));
        let u = apply(&mut b, &mut next, Op::Update { id: "b1".into(), kind: None, text: Some("고쳤다".into()), detail: None, done: None, seq: Some(7) }).unwrap();
        assert_eq!((u.seq, u.seq_session), (Some(7), None));
    }

    #[test]
    fn render_then_parse_is_the_same_board() {
        ko();
        let mut d = item("b1", BoardKind::Decision, "권한 모드는 settings.json을 따른다");
        d.seq = Some(120);
        d.detail = Some("ADR-0009\n사용자 결정".into());
        let mut q = item("b2", BoardKind::Question, "보드를 프로젝트마다 둘지");
        q.done = true;
        let t = item("b3", BoardKind::Todo, "MCP 서버 붙이기");
        let mut n = item("b4", BoardKind::Note, "로컬 MCP는 첫 턴에 붙는다");
        n.done = true;
        let board = plain(vec![d, q, t, n]);
        let md = render(&board, Lang::Ko);
        assert!(md.contains("## 결정\n\n- 권한 모드는 settings.json을 따른다 <!-- b1 seq:120 -->\n  ADR-0009\n  사용자 결정\n"), "{md}");
        assert!(md.contains("- [x] 보드를 프로젝트마다 둘지 <!-- b2 -->"), "{md}");
        assert!(md.contains("- [ ] MCP 서버 붙이기 <!-- b3 -->"), "{md}");
        assert!(md.contains("- [x] 로컬 MCP는 첫 턴에 붙는다 <!-- b4 -->"), "메모도 끝 표시는 남긴다: {md}");
        let p = parse(&md, &[]);
        assert_eq!(p.board, board);
        assert!(!p.rewrite);
        // 빈 보드도 칸 제목 넷은 쓴다 (nvim에서 어디에 쓸지 보이게)
        let empty = render(&Board::default(), Lang::Ko);
        for k in BoardKind::ALL {
            assert!(empty.contains(&format!("## {}\n", k.title(Lang::Ko))));
        }
        assert_eq!(parse(&empty, &[]).board, plain(vec![]));
    }

    #[test]
    fn hand_edits_are_read_leniently() {
        ko();
        let md = "# 맥락 보드\n\n## 할 일\n- [ ] 첫째 <!-- b2 -->\n- 둘째 (id 없음)\n* [x] 셋째 <!-- b2 -->\n1. 넷째\n아무 형식도 아닌 줄\n\n## decision\n- 영어 제목도 된다 <!-- b9 seq:5 -->\n\n## 기타\n- 모르는 칸의 항목\n  들여 쓴 자세히\n\t탭도 자세히\n- 글 <!-- 그냥 주석 -->\n";
        let p = parse(md, &[]);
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
        assert!(b.items.iter().all(|i| i.text != "기타"), "모르는 칸 제목은 이제 그 세션의 칸이다 (ADR-0021)");
        assert_eq!(names(b).last().unwrap(), &("기타".to_string(), SectionSource::Session, None));
        let unk = get("모르는 칸의 항목");
        assert_eq!(unk.kind, custom("기타"));
        assert_eq!(unk.detail.as_deref(), Some("들여 쓴 자세히\n탭도 자세히"));
        assert_eq!(get("글 <!-- 그냥 주석 -->").kind, custom("기타"), "표시가 아닌 주석은 글로 둔다");
        // 칸 순서대로 놓인다
        let kinds: Vec<BoardKind> = b.items.iter().map(|i| i.kind.clone()).collect();
        let mut sorted = kinds.clone();
        sorted.sort_by_key(|k| kind_order(k, &b.sections));
        assert_eq!(kinds, sorted);
        // 다시 쓰고 읽으면 id가 그대로다
        let again = parse(&render(b, Lang::Ko), &[]);
        assert_eq!(&again.board, b);
        assert!(!again.rewrite);
    }

    #[test]
    fn ops_add_update_remove() {
        ko();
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
        assert!(matches!(apply(&mut b, &mut next, Op::Add { kind: BoardKind::Note, text: " \n ".into(), detail: None, seq: None }), Err(OpError::EmptyText)));
        assert!(
            matches!(apply(&mut b, &mut next, Op::Add { kind: custom("없는 칸"), text: "x".into(), detail: None, seq: None }), Err(OpError::NoSuchKind { sections, .. }) if sections.contains("decision·question·todo·note")),
            "없는 칸이면 칸 목록과 함께 오류"
        );
        let r = apply(&mut b, &mut next, Op::Remove { id: "b3".into() }).unwrap();
        assert_eq!(r.id, "b3");
        // 지운 id는 다시 쓰지 않는다 (이 코어가 도는 동안)
        let n = apply(&mut b, &mut next, Op::Add { kind: BoardKind::Note, text: "새것".into(), detail: None, seq: None }).unwrap();
        assert_eq!(n.id, "b4");
    }

    #[test]
    fn file_refresh_sees_outside_edits() {
        ko();
        let dir = std::env::temp_dir().join(format!("porchr-board-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        let mut f = BoardFile::new(path.clone(), Sections::default());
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

    #[test]
    fn user_sections_session_and_config() {
        ko();
        // 세션 칸(설명 있음), 설정 칸(표시), 설정에서 빠진 칸(항목 있음 / 없음)
        let md = "# 맥락 보드\n\n## 결정\n\n## 위험\n\n<!-- 설명: 깨질 수 있는 것 -->\n\n- 소켓 경로 길이 <!-- b1 -->\n\n## 요구사항 <!-- 설정 -->\n\n- [x] 한글 입력 <!-- b2 -->\n\n## 옛 설정 칸 <!-- 설정 -->\n\n- 남는 항목 <!-- b3 -->\n\n## 빈 옛 설정 칸 <!-- 설정 -->\n";
        let defs = vec![def("요구사항", Some("사용자가 요구한 것")), def("일정", None)];
        let b = parse(md, &defs).board;
        assert_eq!(
            names(&b)[4..],
            [
                ("요구사항".to_string(), SectionSource::Config, Some("사용자가 요구한 것".to_string())),
                ("일정".to_string(), SectionSource::Config, None),
                ("위험".to_string(), SectionSource::Session, Some("깨질 수 있는 것".to_string())),
                ("옛 설정 칸".to_string(), SectionSource::Session, None),
            ],
            "기본 넷 → 설정 칸 → 세션 칸. 설정에서 빠진 칸은 항목이 있으면 세션 칸, 비어 있으면 사라진다"
        );
        assert_eq!(b.get("b2").map(|i| (i.kind.clone(), i.done)), Some((custom("요구사항"), true)));
        assert_eq!(b.items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["b2", "b1", "b3"], "칸 순서대로");
        let md2 = render(&b, Lang::Ko);
        assert!(md2.contains("## 요구사항 <!-- 설정 -->\n\n- [x] 한글 입력 <!-- b2 -->\n"), "{md2}");
        assert!(md2.contains("## 일정 <!-- 설정 -->\n"), "빈 설정 칸도 쓴다\n{md2}");
        assert!(md2.contains("## 위험\n\n<!-- 설명: 깨질 수 있는 것 -->\n\n- 소켓 경로 길이 <!-- b1 -->"), "{md2}");
        assert!(md2.contains("## 옛 설정 칸\n"), "세션 칸이 된 것은 설정 표시 없이\n{md2}");
        assert!(!md2.contains("빈 옛 설정 칸"), "{md2}");
        assert!(!md2.contains("사용자가 요구한 것"), "설정 칸의 설명은 설정 파일에 있다");
        assert_eq!(parse(&md2, &defs).board, b, "다시 읽어도 같다");
        // 사람·모델이 읽는 목록: 사용자 칸 목록부터
        let t = text(&b, false);
        assert!(t.starts_with("사용자 칸: 요구사항 (사용자가 요구한 것) · 일정 · 위험 (깨질 수 있는 것) · 옛 설정 칸\n"), "{t}");
        assert!(t.contains("요구사항 (사용자 칸)\n- b2 [x] 한글 입력\n"), "{t}");
        assert!(text(&parse("", &defs).board, false).contains("(보드가 비어 있다)"));
    }

    #[test]
    fn section_ops_and_custom_kinds() {
        ko();
        let mut b = parse("", &[def("요구사항", None)]).board;
        let mut next = 0;
        // 사용자 칸에 더한다 (이름의 대소문자·빈칸을 맞춘다)
        let (sec, _) = apply_section(&mut b, SectionOp::Add { name: " Risk ".into(), desc: Some("깨질 것".into()) }).unwrap();
        assert_eq!((sec.title.as_str(), sec.source), ("Risk", SectionSource::Session));
        let a = apply(&mut b, &mut next, Op::Add { kind: custom("risk"), text: "위험 하나".into(), detail: None, seq: None }).unwrap();
        assert_eq!(a.kind, custom("Risk"));
        apply(&mut b, &mut next, Op::Add { kind: custom("요구사항"), text: "요구 하나".into(), detail: None, seq: None }).unwrap();
        apply(&mut b, &mut next, Op::Add { kind: BoardKind::Note, text: "메모 하나".into(), detail: None, seq: None }).unwrap();
        assert_eq!(b.items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(), ["메모 하나", "요구 하나", "위험 하나"], "칸 순서");
        // 이름이 겹치거나 기본 칸이면 안 된다
        for bad in ["risk", "결정", "Decision", "요구사항", "", "# 제목", &"가".repeat(41)] {
            assert!(apply_section(&mut b, SectionOp::Add { name: bad.into(), desc: None }).is_err(), "{bad}");
        }
        // 이름 바꾸기: 항목이 따라간다. 설명 지우기
        apply_section(&mut b, SectionOp::Update { name: "risk".into(), new_name: Some("위험".into()), desc: Some(String::new()) }).unwrap();
        assert_eq!(b.get("b1").unwrap().kind, custom("위험"));
        assert_eq!(b.section(&custom("위험")).unwrap().desc, None);
        // 기본·설정 칸은 바꾸거나 지우지 않는다. 없는 칸
        assert!(matches!(apply_section(&mut b, SectionOp::Remove { name: "결정".into() }), Err(OpError::BuiltinSection(_))));
        assert!(matches!(apply_section(&mut b, SectionOp::Remove { name: "요구사항".into() }), Err(OpError::ConfigSection(_))));
        assert_eq!(apply_section(&mut b, SectionOp::Remove { name: "없음".into() }), Err(OpError::SectionNotFound("없음".into())));
        // 지우면 항목은 메모로 (메모 끝에)
        let (_, moved) = apply_section(&mut b, SectionOp::Remove { name: "위험".into() }).unwrap();
        assert_eq!(moved, Some(1));
        assert_eq!(b.get("b1").unwrap().kind, BoardKind::Note);
        assert_eq!(b.items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(), ["메모 하나", "위험 하나", "요구 하나"]);
        assert!(b.section(&custom("위험")).is_none());
    }

    #[test]
    fn config_change_reaches_loaded_boards() {
        ko();
        let dir = std::env::temp_dir().join(format!("porchr-board-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let sections = Sections::default();
        let mut f = BoardFile::new(dir.join(FILE_NAME), sections.clone());
        f.refresh().unwrap();
        assert_eq!(f.board().sections.len(), 4);
        assert!(sections.set(vec![def("요구사항", Some("요구"))]));
        assert!(!sections.set(vec![def("요구사항", Some("요구"))]), "같으면 세대를 올리지 않는다");
        assert!(f.refresh().unwrap(), "파일이 그대로여도 설정 칸이 바뀌면 다시 맞춘다");
        assert_eq!(f.board().section(&custom("요구사항")).map(|s| s.source), Some(SectionSource::Config));
        assert!(!f.refresh().unwrap());
        let (defs, warns) = clean_defs(vec![def(" 위험 ", None), def("위험", None), def("메모", None), def("", None)]);
        assert_eq!(defs, vec![def("위험", None)]);
        assert_eq!(warns.len(), 3);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn english_board_round_trip_and_both_languages_read() {
        ko();
        let defs = vec![def("요구사항", Some("요구한 것"))];
        let mut b = parse_in("", &defs, Lang::En).board;
        let mut next = 0;
        apply(&mut b, &mut next, Op::Add { kind: BoardKind::Question, text: "where to keep it".into(), detail: None, seq: Some(3) }).unwrap();
        apply_section(&mut b, SectionOp::Add { name: "Risks".into(), desc: Some("what may break".into()) }).unwrap();
        let md = render(&b, Lang::En);
        assert!(md.starts_with("# Context board\n\n<!-- porchr context board (ADR-0020). You may edit it"), "{md}");
        for want in ["\n## Decisions\n", "\n## Open questions\n\n- [ ] where to keep it <!-- b1 seq:3 -->\n", "\n## To do\n", "\n## Notes\n", "\n## 요구사항 <!-- config -->\n", "\n## Risks\n\n<!-- desc: what may break -->\n"] {
            assert!(md.contains(want), "{want:?} in {md}");
        }
        let p = parse_in(&md, &defs, Lang::Ko);
        assert_eq!(p.lang, Some(Lang::En), "맨 위 제목으로 알아본다");
        assert_eq!(p.board, b, "영어 보드는 지금 언어가 한국어여도 영어 제목 그대로");
        // 한국어 표시로 쓴 설정·설명도 영어 보드에서 읽는다 (손으로 섞어 쓴 파일)
        let mixed = "# Context board\n\n## 요구사항 <!-- 설정 -->\n\n## 위험\n\n<!-- 설명: 깨질 것 -->\n- x <!-- b1 -->\n";
        let p = parse_in(mixed, &defs, Lang::Ko);
        assert_eq!(p.lang, Some(Lang::En));
        let risk = p.board.sections.iter().find(|s| s.title == "위험").unwrap();
        assert_eq!(risk.desc.as_deref(), Some("깨질 것"));
        assert_eq!(p.board.sections[0].title, "Decisions");
    }

    #[test]
    fn file_language_detection() {
        ko();
        assert_eq!(detect_lang("# 맥락 보드\n\n## Decisions\n"), Some(Lang::Ko), "맨 위 제목이 먼저");
        assert_eq!(detect_lang("## To do\n- x\n"), Some(Lang::En), "제목이 없으면 기본 칸 제목");
        assert_eq!(detect_lang("## 할 일\n- x\n"), Some(Lang::Ko));
        assert_eq!(detect_lang("## todo\n## 위험\n"), None, "영어 이름·사용자 칸만이면 모른다");
        assert_eq!(detect_lang(""), None);
        // 모르면 준 언어로 기본 칸 제목
        assert_eq!(parse_in("## todo\n- x <!-- b1 -->\n", &[], Lang::En).board.sections[2].title, "To do");
        assert_eq!(parse_in("## todo\n- x <!-- b1 -->\n", &[], Lang::Ko).board.sections[2].title, "할 일");
        // 기본 칸 이름은 어느 언어의 제목으로도 사용자 칸이 되지 못한다
        for bad in ["Decisions", "open questions", "TO DO", "Notes"] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn heading_titles_are_read_in_the_board_file_language() {
        // 검토 R1: main에서는 "Notes"·"To do"를 한국어 보드의 사용자 칸 이름으로 쓸 수 있었다.
        // 영어 제목을 어느 보드에서나 기본 칸으로 읽으면 그 칸이 기본 칸에 섞이고 다시 쓸 때 제목·설명이 사라진다
        ko();
        let md = "# 맥락 보드\n\n## 메모\n- 기본 메모 <!-- b1 -->\n\n## Notes\n<!-- 설명: 회의 메모 -->\n- 회의 <!-- b2 -->\n\n## To do <!-- 설정 -->\n- 설정 칸 항목 <!-- b3 -->\n";
        let p = parse_in(md, &[], Lang::Ko);
        let kind_of = |id: &str| p.board.items.iter().find(|i| i.id == id).unwrap().kind.clone();
        assert_eq!(kind_of("b1"), BoardKind::Note);
        assert_eq!(kind_of("b2"), custom("Notes"));
        assert_eq!(kind_of("b3"), custom("To do"));
        let out = render(&p.board, Lang::Ko);
        assert!(out.contains("## Notes\n") && out.contains("회의 메모") && out.contains("- 회의 <!-- b2 -->"), "{out}");
        assert!(out.contains("- 설정 칸 항목 <!-- b3 -->") && !out.contains("[ ] 설정 칸 항목"), "{out}");
        // 영어 보드는 거꾸로 한국어 제목이 사용자 칸. 영어 이름(decision …)은 어느 보드에서나 기본 칸
        let p = parse_in("# Context board\n\n## 메모\n- x <!-- b1 -->\n\n## todo\n- [ ] y <!-- b2 -->\n", &[], Lang::En);
        let kind_of = |id: &str| p.board.items.iter().find(|i| i.id == id).unwrap().kind.clone();
        assert_eq!(kind_of("b1"), custom("메모"));
        assert_eq!(kind_of("b2"), BoardKind::Todo);
    }

    #[test]
    fn first_write_in_another_language_retitles_the_sections() {
        // 검토 R4: 없는 보드를 한 언어로 읽은 뒤 다른 언어로 처음 쓰면, 파일과 메모리의 기본 칸 제목이 어긋났다
        ko();
        let dir = std::env::temp_dir().join(format!("porchr-board-relang-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        std::fs::remove_file(&path).ok();
        let mut f = BoardFile::new(path.clone(), Sections::default());
        f.refresh().unwrap();
        assert_eq!(f.board().sections[0].title, "결정");
        f.lang = Some(Lang::En); // 그 사이에 글 언어가 영어로 바뀌었다 (시험은 한국어로 못 박혀 있다)
        f.apply(Op::Add { kind: BoardKind::Decision, text: "x".into(), detail: None, seq: None }).unwrap().unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("## Decisions"));
        assert_eq!(f.board().sections[0].title, "Decisions", "메모리의 칸 제목도 파일 언어로");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn board_file_keeps_its_language() {
        ko();
        let dir = std::env::temp_dir().join(format!("porchr-board-lang-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        // 영어로 만든 보드: 지금 글 언어(시험은 한국어)와 상관없이 영어로 다시 쓴다
        std::fs::write(&path, "# Context board\n\n## To do\n\n- [ ] first <!-- b1 -->\n").unwrap();
        let mut f = BoardFile::new(path.clone(), Sections::default());
        f.apply(Op::Add { kind: BoardKind::Note, text: "second".into(), detail: None, seq: None }).unwrap().unwrap();
        let md = std::fs::read_to_string(&path).unwrap();
        assert!(md.starts_with("# Context board\n") && md.contains("\n## Notes\n\n- second <!-- b2 -->\n") && !md.contains("메모"), "{md}");
        assert_eq!(f.board().sections[3].title, "Notes");
        // 없는 파일은 지금 글 언어로 만든다
        std::fs::remove_file(&path).unwrap();
        let mut f = BoardFile::new(path.clone(), Sections::default());
        f.apply(Op::Add { kind: BoardKind::Todo, text: "셋째".into(), detail: None, seq: None }).unwrap().unwrap();
        let md = std::fs::read_to_string(&path).unwrap();
        assert!(md.starts_with("# 맥락 보드\n") && md.contains("\n## 할 일\n\n- [ ] 셋째 <!-- b1 -->\n"), "{md}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn errors_and_read_text_in_english_for_claude() {
        ko();
        let mut b = parse_in("", &[], Lang::Ko).board;
        let mut next = 0;
        let e = apply(&mut b, &mut next, Op::Add { kind: custom("없는 칸"), text: "x".into(), detail: None, seq: None }).unwrap_err();
        assert_eq!(e.message(Lang::En), "no such section: 없는 칸 (sections: decision·question·todo·note)");
        assert_eq!(e.to_string(), "그런 칸이 없다: 없는 칸 (칸: decision·question·todo·note)", "Display는 지금 글 언어");
        assert_eq!(OpError::NotFound("b9".into()).message(Lang::En), "no such item on the board: b9");
        assert_eq!(OpError::EmptyText.message(Lang::En), "text is empty");
        assert_eq!(apply_section(&mut b, SectionOp::Remove { name: "결정".into() }).unwrap_err().message(Lang::En), "built-in sections cannot be changed or removed: 결정");
        assert!(OpError::EmptyText.is_invalid() && !OpError::NotFound("b1".into()).is_invalid());
        // board_read (Claude): 한국어 보드라도 기본 칸은 영어 제목
        assert_eq!(text_in(&b, false, Lang::En), "(the board is empty)\n");
        apply(&mut b, &mut next, Op::Add { kind: BoardKind::Decision, text: "pytest로".into(), detail: None, seq: None }).unwrap();
        apply_section(&mut b, SectionOp::Add { name: "위험".into(), desc: Some("깨질 것".into()) }).unwrap();
        apply(&mut b, &mut next, Op::Add { kind: custom("위험"), text: "느림".into(), detail: None, seq: None }).unwrap();
        assert_eq!(text_in(&b, false, Lang::En), "User sections: 위험 (깨질 것)\n\nDecisions (decision)\n- b1 pytest로\n위험 (user section)\n- b2 느림\n");
        assert_eq!(text(&b, false), "사용자 칸: 위험 (깨질 것)\n\n결정 (decision)\n- b1 pytest로\n위험 (사용자 칸)\n- b2 느림\n", "porchr board는 글 언어");
    }
}
