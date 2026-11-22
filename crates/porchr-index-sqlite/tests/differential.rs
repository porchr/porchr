//! 차분 시험: 실제 기록으로 만든 문서와 여러 검색어로, SQLite 검색 결과가
//! 색인 없이 찾는 단순 구현(`search::matches_all` + 최신 순)과 같은지 본다. 정답 기준에 사람이 적은 예가 없다.
//!
//! - 기록: `fixtures/claude/*.jsonl` (녹음한 claude 출력을 porchr-claude로 이벤트로 바꾼 것)
//! - 사용자 기록도 돌릴 때: `PORCHR_TEST_SESSIONS_DIR=~/.local/state/porchr/sessions` (세션 폴더마다 events.jsonl)

use porchr_claude::{ClaudeNormalizer, Out};
use porchr_core::index::{Index, SearchQuery};
use porchr_core::search::{matches_all, message_docs, newest_first, parse_query, SearchDoc};
use porchr_index_sqlite::SqliteIndex;
use porchr_proto::rpc::SearchKind;
use porchr_proto::{ContentChunk, Event, EventBody, RawEvent};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

/// 녹음 하나를 이벤트로 (보낸 질문은 코어가 내는 것처럼 user_message_chunk로)
fn fixture_events(path: &PathBuf, session_id: &str) -> Vec<Event> {
    let mut n = ClaudeNormalizer::new(PathBuf::from("/work/sandbox"), Arc::new(AtomicBool::new(false)));
    let mut bodies = Vec::new();
    for line in std::fs::read_to_string(path).unwrap().lines() {
        let r: Value = serde_json::from_str(line).unwrap();
        let msg = &r["msg"];
        match r["dir"].as_str() {
            Some("in") if msg["type"] == "user" => {
                if let Some(t) = msg["message"]["content"].as_str() {
                    bodies.push(EventBody::UserMessageChunk(ContentChunk::text(t, None)));
                }
            }
            Some("out") => {
                for o in n.on_out(msg) {
                    match o {
                        Out::Event(b) => bodies.push(b),
                        Out::ElicitationRequested(q, _) => bodies.push(EventBody::ElicitationRequest(q)),
                        Out::PermissionRequested(p, _) => bodies.push(EventBody::PermissionRequest(p)),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    // 시각은 세 이벤트마다 같게 해서 같은 시각의 순서(세션 id, seq)도 본다
    bodies.into_iter().enumerate().map(|(i, body)| Event { seq: i as u64 + 1, session_id: session_id.into(), ts: (i as u64 / 3) * 1000, body }).collect()
}

fn user_events() -> Vec<(String, Vec<Event>)> {
    let Ok(dir) = std::env::var("PORCHR_TEST_SESSIONS_DIR") else { return vec![] };
    let mut out = Vec::new();
    for ent in std::fs::read_dir(dir).unwrap().flatten() {
        let Ok(text) = std::fs::read_to_string(ent.path().join("events.jsonl")) else { continue };
        let events: Vec<Event> = text.lines().filter_map(|l| serde_json::from_str::<RawEvent>(l).ok()?.typed()).collect();
        if let Some(first) = events.first() {
            out.push((first.session_id.clone(), events));
        }
    }
    out
}

/// 세션마다 메시지 문서 + 보드 문서 하나 (seq 없는 것, 같은 시각)
fn corpus() -> Vec<(String, Vec<SearchDoc>, Vec<SearchDoc>)> {
    let dir = PathBuf::from(format!("{}/../../fixtures/claude", env!("CARGO_MANIFEST_DIR")));
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "jsonl")).collect();
    paths.sort();
    let mut sessions: Vec<(String, Vec<Event>)> =
        paths.iter().map(|p| { let id = p.file_stem().unwrap().to_string_lossy().into_owned(); (id.clone(), fixture_events(p, &id)) }).collect();
    sessions.extend(user_events());
    sessions
        .into_iter()
        .map(|(id, events)| {
            let docs = message_docs(&events);
            let board: Vec<SearchDoc> = docs
                .iter()
                .find(|d| d.kind == SearchKind::Agent)
                .map(|d| SearchDoc {
                    kind: SearchKind::Board,
                    seq: None,
                    board_item_id: Some("b1".into()),
                    text: d.text.chars().take(100).collect(),
                    ..d.clone()
                })
                .into_iter()
                .collect();
            (id, docs, board)
        })
        .collect()
}

/// 단순 구현: 모든 문서를 훑어 matches_all, 최신 순 (`search::newest_first`)
fn reference(all: &[SearchDoc], q: &SearchQuery) -> Vec<SearchDoc> {
    let mut v: Vec<SearchDoc> = all
        .iter()
        .filter(|d| q.sessions.as_ref().is_none_or(|s| s.contains(&d.session_id)))
        .filter(|d| q.kinds.is_empty() || q.kinds.contains(&d.kind))
        .filter(|d| matches_all(&d.text, &q.terms))
        .cloned()
        .collect();
    v.sort_by(newest_first);
    v.truncate(q.limit);
    v
}

/// 정해진 순서로 도는 가짜 난수 (시험이 늘 같게)
struct Lcg(u64);
impl Lcg {
    fn next(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) as usize) % n.max(1)
    }
}

/// 검색어: 정해 둔 것 + 문서에서 뽑은 조각 (한두 글자, 세 글자 이상, 대문자로 바꾼 것, 띄어쓰기를 품은 묶은 말, 두 말)
fn queries(all: &[SearchDoc]) -> Vec<String> {
    let mut v: Vec<String> = ["보드", "작업", "the", "파일", "README", "a", "가", "ok", "\"to the\"", "%", "_", "é", "바나나", "Bash", "→", "x y", "없는말없는말"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let mut r = Lcg(42);
    let piece = |r: &mut Lcg, len: usize| -> Option<String> {
        let d = &all[r.next(all.len())];
        let chars: Vec<char> = d.text.chars().collect();
        if chars.len() < len {
            return None;
        }
        let at = r.next(chars.len() - len + 1);
        Some(chars[at..at + len].iter().collect())
    };
    for i in 0..400 {
        let len = [1, 2, 3, 4, 6, 9][i % 6];
        let Some(mut p) = piece(&mut r, len) else { continue };
        if p.contains('"') || p.trim().is_empty() {
            continue;
        }
        match i % 5 {
            // 대소문자를 바꿔도 같은 것을 찾아야 한다
            0 => p = p.to_uppercase(),
            // 띄어쓰기를 품으면 묶은 말로
            1 if p.contains(' ') => p = format!("\"{p}\""),
            // 두 말 (다른 문서에서): 모두 든 것
            2 => {
                if let Some(q) = piece(&mut r, 3).filter(|q| !q.contains('"') && !q.trim().is_empty()) {
                    p = format!("\"{p}\" \"{q}\"");
                }
            }
            _ => {}
        }
        v.push(p);
    }
    v
}

#[test]
fn sqlite_search_finds_exactly_what_a_full_scan_finds() {
    let corpus = corpus();
    let idx = SqliteIndex::open_in_memory().unwrap();
    let search = idx.search();
    let mut all = Vec::new();
    for (id, docs, board) in &corpus {
        search.put_messages(id, docs, docs.last().and_then(|d| d.seq).unwrap_or(0)).unwrap();
        search.put_board(id, board).unwrap();
        all.extend(docs.iter().cloned());
        all.extend(board.iter().cloned());
    }
    assert!(all.len() > 50, "기록이 너무 적다: {}", all.len());
    let ids: Vec<String> = corpus.iter().map(|c| c.0.clone()).collect();
    let (mut checked, mut with_hits) = (0, 0);
    for (i, text) in queries(&all).iter().enumerate() {
        let terms = parse_query(text);
        // 거르기도 섞는다: 세션 몇 개만, 종류 몇 개만, 적은 limit
        let q = SearchQuery {
            terms,
            sessions: (i % 4 == 1).then(|| ids.iter().step_by(2).cloned().collect()),
            kinds: if i % 4 == 2 { vec![SearchKind::Agent, SearchKind::Tool, SearchKind::Board] } else { vec![] },
            limit: if i % 4 == 3 { 5 } else { 200 },
        };
        let want = reference(&all, &q);
        let got = search.query(&q).unwrap();
        let key = |d: &SearchDoc| format!("{}:{:?}:{:?}", d.session_id, d.seq, d.board_item_id);
        assert_eq!(got.iter().map(key).collect::<Vec<_>>(), want.iter().map(key).collect::<Vec<_>>(), "검색어 {text:?} ({q:?})");
        assert_eq!(got, want, "검색어 {text:?}: 문서가 넣은 그대로여야 한다");
        checked += 1;
        if !want.is_empty() {
            with_hits += 1;
        }
    }
    eprintln!("차분 시험: 문서 {}개, 검색어 {checked}개 (찾은 것이 있는 검색어 {with_hits}개)", all.len());
    assert!(with_hits > checked / 2, "찾은 것이 있는 검색어가 너무 적다: {with_hits}/{checked}");
}

/// 찾을 말 없이 쪽으로 읽기 (보낸 글 목록): 작은 쪽으로 끝까지 이어 읽은 것이 모두 훑어 최신 순으로 줄 세운 것과 같다
#[test]
fn sqlite_pages_without_terms_like_a_full_scan() {
    let corpus = corpus();
    let idx = SqliteIndex::open_in_memory().unwrap();
    let search = idx.search();
    let mut all = Vec::new();
    for (id, docs, board) in &corpus {
        search.put_messages(id, docs, docs.last().and_then(|d| d.seq).unwrap_or(0)).unwrap();
        search.put_board(id, board).unwrap();
        all.extend(docs.iter().cloned());
        all.extend(board.iter().cloned());
    }
    let ids: Vec<String> = corpus.iter().map(|c| c.0.clone()).collect();
    // SQLite는 고른 세션이 많으면 종류·시각 색인을 훑고 적으면 세션마다 찾는다: 두 길 모두 (세션 17개 가운데 9개, 2개, 1개)
    assert!(ids.len() > 8, "{}", ids.len());
    let cases = [
        (None, vec![SearchKind::User]),
        (Some(ids.iter().step_by(2).cloned().collect::<Vec<_>>()), vec![SearchKind::User]),
        (Some(ids[..2].to_vec()), vec![SearchKind::User]),
        (Some(vec![ids[0].clone()]), vec![SearchKind::User]),
        (Some(ids.iter().step_by(2).cloned().collect::<Vec<_>>()), vec![SearchKind::User, SearchKind::Agent]),
        (None, vec![]),
    ];
    for (sessions, kinds) in cases {
        let mut want: Vec<SearchDoc> = all
            .iter()
            .filter(|d| sessions.as_ref().is_none_or(|s| s.contains(&d.session_id)))
            .filter(|d| kinds.is_empty() || kinds.contains(&d.kind))
            .cloned()
            .collect();
        want.sort_by(newest_first);
        assert!(!want.is_empty(), "{sessions:?} {kinds:?}");
        let q = SearchQuery { terms: vec![], sessions: sessions.clone(), kinds: kinds.clone(), limit: 7 };
        let mut got = Vec::new();
        loop {
            let page = search.page(&q, got.len()).unwrap();
            let last = page.len() < q.limit;
            got.extend(page);
            if last {
                break;
            }
        }
        assert_eq!(got, want, "{sessions:?} {kinds:?}");
    }
}
