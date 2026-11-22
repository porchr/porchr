//! 색인 경계 (ADR-0013). **원본은 JSONL이고, 색인은 지우고 다시 만들 수 있다.**
//!
//! - [`Index`]: 세션 목록과 seq → 파일 위치 체크포인트. 구현은 `porchr-index-sqlite`
//! - [`SearchIndex`]: 세션을 넘는 검색 (ADR-0026). [`Index::search`]로 얻는다
//!
//! 색인이 없거나 깨져도 코어는 돈다. 느려질 뿐이다 ([`NoIndex`]).

use crate::search::SearchDoc;
use anyhow::Result;
use porchr_proto::rpc::SearchKind;

/// 몇 개 이벤트마다 위치를 적어 두나. "N번 이후 읽기"는 가장 가까운 체크포인트부터 읽는다
pub const CHECKPOINT_EVERY: u64 = 64;

/// 이 seq의 이벤트가 `events.jsonl`의 `offset` 바이트에서 시작한다
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Checkpoint {
    pub seq: u64,
    pub offset: u64,
}

/// 세션 목록의 한 줄 (색인 사본. 원본은 세션 폴더의 `session.json`과 이벤트)
#[derive(Debug, Clone, PartialEq)]
pub struct SessionRow {
    pub session_id: String,
    pub agent: String,
    pub cwd: String,
    pub created_ts: u64,
    pub state: String,
    pub last_seq: u64,
}

pub trait Index: Send + Sync {
    fn put_session(&self, row: &SessionRow) -> Result<()>;
    fn put_checkpoint(&self, session_id: &str, cp: Checkpoint) -> Result<()>;
    /// `seq` 이하에서 가장 큰 체크포인트
    fn checkpoint_at_or_before(&self, session_id: &str, seq: u64) -> Result<Option<Checkpoint>>;
    /// 이 세션의 마지막 체크포인트 (따라잡기용)
    fn last_checkpoint(&self, session_id: &str) -> Result<Option<Checkpoint>>;
    /// 세션 하나의 줄과 체크포인트를 지운다 (`session.delete`)
    fn remove_session(&self, session_id: &str) -> Result<()>;
    /// 모두 지운다 (`porchr reindex`)
    fn clear(&self) -> Result<()>;
    /// 검색 색인 (같은 저장소를 쓴다)
    fn search(&self) -> &dyn SearchIndex;
}

/// 찾는 조건
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SearchQuery {
    /// 찾을 말 (접은 글, [`crate::search::parse_query`]). 모두 든 문서를 찾는다. 비어 있으면 아무것도 찾지 않는다
    pub terms: Vec<String>,
    /// 이 세션들만. None이면 모든 세션
    pub sessions: Option<Vec<String>>,
    /// 이 종류만. 비어 있으면 모두
    pub kinds: Vec<SearchKind>,
    /// 최대 수
    pub limit: usize,
}

/// 검색 색인 (ADR-0026). **원본이 아니다:** 지우면 코어가 JSONL과 `board.md`에서 다시 채운다.
///
/// 찾는 뜻은 [`crate::search::matches_all`]과 같아야 한다: 글을 [`crate::search::fold`]로 접은 것에 말이 모두
/// 글자 그대로 들어 있으면 찾는다 (낱말 가운데도, 한 글자 말도). 순서는 최신 순: 시각 내림차순, 같으면 세션 id
/// 오름차순, seq 내림차순(없으면 뒤), 보드 항목 id 오름차순(메시지는 뒤)
pub trait SearchIndex: Send + Sync {
    /// 이 세션의 메시지 문서를 넣고, 색인에 넣은 마지막 seq를 `upto`로 둔다 (한 번에). 같은 seq의 문서는 바꾼다
    fn put_messages(&self, session_id: &str, docs: &[SearchDoc], upto: u64) -> Result<()>;
    /// 이 세션에서 색인에 넣은 마지막 seq. 아직 없으면 0
    fn indexed_seq(&self, session_id: &str) -> Result<u64>;
    /// 이 세션의 보드 문서를 통째로 바꾼다
    fn put_board(&self, session_id: &str, docs: &[SearchDoc]) -> Result<()>;
    /// 이 세션의 문서와 넣은 seq를 지운다 (`session.delete`)
    fn remove_docs(&self, session_id: &str) -> Result<()>;
    /// 모두 지운다 (`porchr reindex`)
    fn clear_docs(&self) -> Result<()>;
    /// 찾는다. 최대 `limit`개
    fn query(&self, q: &SearchQuery) -> Result<Vec<SearchDoc>>;
    /// 같은 순서·거르기로 앞 `offset`개를 건너뛴 뒤 최대 `limit`개. [`Self::query`]와 달리 찾을 말이 없으면 말로 거르지 않고 모두
    /// (보낸 글 목록은 찾는 말 없이 최신 순으로 읽고, 같은 글을 빼다 모자라면 다음 쪽을 읽는다)
    fn page(&self, q: &SearchQuery, offset: usize) -> Result<Vec<SearchDoc>>;
}

/// 색인 없이 돈다. 시험용이고, SQLite를 열지 못했을 때도 쓴다
pub struct NoIndex;

impl Index for NoIndex {
    fn put_session(&self, _: &SessionRow) -> Result<()> {
        Ok(())
    }
    fn put_checkpoint(&self, _: &str, _: Checkpoint) -> Result<()> {
        Ok(())
    }
    fn checkpoint_at_or_before(&self, _: &str, _: u64) -> Result<Option<Checkpoint>> {
        Ok(None)
    }
    fn last_checkpoint(&self, _: &str) -> Result<Option<Checkpoint>> {
        Ok(None)
    }
    fn remove_session(&self, _: &str) -> Result<()> {
        Ok(())
    }
    fn clear(&self) -> Result<()> {
        Ok(())
    }
    fn search(&self) -> &dyn SearchIndex {
        self
    }
}

/// 색인이 없으면 넣을 것도 없다: 넣은 seq는 늘 끝이라 코어가 이벤트를 다시 읽지 않는다. 찾으면 오류다
impl SearchIndex for NoIndex {
    fn put_messages(&self, _: &str, _: &[SearchDoc], _: u64) -> Result<()> {
        Ok(())
    }
    fn indexed_seq(&self, _: &str) -> Result<u64> {
        Ok(u64::MAX)
    }
    fn put_board(&self, _: &str, _: &[SearchDoc]) -> Result<()> {
        Ok(())
    }
    fn remove_docs(&self, _: &str) -> Result<()> {
        Ok(())
    }
    fn clear_docs(&self) -> Result<()> {
        Ok(())
    }
    fn query(&self, _: &SearchQuery) -> Result<Vec<SearchDoc>> {
        anyhow::bail!("{}", t!("index.no_search_index"))
    }
    fn page(&self, _: &SearchQuery, _: usize) -> Result<Vec<SearchDoc>> {
        anyhow::bail!("{}", t!("index.no_search_index"))
    }
}

/// 같은 시험 묶음을 구현마다 돌린다 (계약 시험). 구현 crate의 시험에서 부른다
pub mod contract {
    use super::*;

    pub fn run(index: &dyn Index) {
        index.clear().unwrap();
        assert_eq!(index.last_checkpoint("s").unwrap(), None);
        for (seq, offset) in [(1, 0), (65, 9000), (129, 18000)] {
            index.put_checkpoint("s", Checkpoint { seq, offset }).unwrap();
        }
        index.put_checkpoint("other", Checkpoint { seq: 1, offset: 0 }).unwrap();
        // 같은 seq를 다시 넣으면 바꾼다
        index.put_checkpoint("s", Checkpoint { seq: 129, offset: 18001 }).unwrap();
        assert_eq!(index.checkpoint_at_or_before("s", 0).unwrap(), None);
        assert_eq!(index.checkpoint_at_or_before("s", 1).unwrap(), Some(Checkpoint { seq: 1, offset: 0 }));
        assert_eq!(index.checkpoint_at_or_before("s", 100).unwrap(), Some(Checkpoint { seq: 65, offset: 9000 }));
        assert_eq!(index.checkpoint_at_or_before("s", 500).unwrap(), Some(Checkpoint { seq: 129, offset: 18001 }));
        assert_eq!(index.last_checkpoint("s").unwrap(), Some(Checkpoint { seq: 129, offset: 18001 }));
        let row = SessionRow {
            session_id: "s".into(),
            agent: "claude".into(),
            cwd: "/w".into(),
            created_ts: 1,
            state: "idle".into(),
            last_seq: 130,
        };
        index.put_session(&row).unwrap();
        index.put_session(&SessionRow { state: "running".into(), ..row }).unwrap();
        // 세션 하나를 지우면 그 세션의 체크포인트만 없어진다
        index.remove_session("s").unwrap();
        assert_eq!(index.last_checkpoint("s").unwrap(), None);
        assert_eq!(index.last_checkpoint("other").unwrap(), Some(Checkpoint { seq: 1, offset: 0 }));
        index.clear().unwrap();
        assert_eq!(index.last_checkpoint("s").unwrap(), None);
    }
}

/// [`SearchIndex`] 구현마다 돌리는 시험 묶음 (계약). 구현 crate의 시험에서 부른다
pub mod search_contract {
    use super::*;
    use crate::search::parse_query;

    fn msg(session: &str, seq: u64, ts: u64, kind: SearchKind, text: &str) -> SearchDoc {
        SearchDoc { session_id: session.into(), kind, seq: Some(seq), board_item_id: None, ts, parent_tool_call_id: None, text: text.into() }
    }

    fn board(session: &str, id: &str, seq: Option<u64>, ts: u64, text: &str) -> SearchDoc {
        SearchDoc { session_id: session.into(), kind: SearchKind::Board, seq, board_item_id: Some(id.into()), ts, parent_tool_call_id: None, text: text.into() }
    }

    fn q(text: &str) -> SearchQuery {
        SearchQuery { terms: parse_query(text), sessions: None, kinds: vec![], limit: 200 }
    }

    /// 찾은 것의 (세션, seq 또는 보드 항목 id)
    fn found(idx: &dyn SearchIndex, query: &SearchQuery) -> Vec<String> {
        idx.query(query)
            .unwrap()
            .into_iter()
            .map(|d| format!("{}:{}", d.session_id, d.board_item_id.clone().or(d.seq.map(|s| s.to_string())).unwrap_or_default()))
            .collect()
    }

    pub fn run(idx: &dyn SearchIndex) {
        empty_index(idx);
        finds_text_as_written(idx);
        newest_first_and_limit(idx);
        filters_by_session_and_kind(idx);
        same_seq_replaces_and_progress_is_kept(idx);
        board_docs_are_replaced_per_session(idx);
        remove_and_clear(idx);
        keeps_the_whole_doc(idx);
        pages_without_terms(idx);
    }

    fn empty_index(idx: &dyn SearchIndex) {
        idx.clear_docs().unwrap();
        assert_eq!(idx.indexed_seq("s").unwrap(), 0);
        assert!(idx.query(&q("보드")).unwrap().is_empty());
    }

    /// 글자 그대로: 낱말 가운데, 조사가 붙은 말, 한두 글자 말, 묶은 말, 대소문자 (한국어 검색은 낱말을 자르지 않고 글자 그대로 찾는다)
    fn finds_text_as_written(idx: &dyn SearchIndex) {
        idx.clear_docs().unwrap();
        let docs = [
            msg("s", 1, 10, SearchKind::User, "맥락 보드를 오른쪽 창에 둔다"),
            msg("s", 2, 20, SearchKind::Agent, "확인작업 항목을 SessionInfo.updatedTs로 본다"),
            msg("s", 3, 30, SearchKind::Agent, "오른쪽에 있는 창"),
            msg("s", 4, 40, SearchKind::Tool, "Bash grep -n 'a*b(' 50% x_y"),
            msg("s", 5, 50, SearchKind::Agent, "ÉCOLE 글"),
        ];
        idx.put_messages("s", &docs, 5).unwrap();
        assert_eq!(found(idx, &q("보드")), ["s:1"], "두 글자, 조사가 붙은 말");
        assert_eq!(found(idx, &q("작업")), ["s:2"], "낱말 가운데 (두 글자)");
        assert_eq!(found(idx, &q("인작업")), ["s:2"], "낱말 가운데 (세 글자)");
        assert_eq!(found(idx, &q("UPDATEDTS")), ["s:2"], "대소문자를 가리지 않는다");
        assert_eq!(found(idx, &q(r#""오른쪽 창""#)), ["s:1"], "묶은 말은 띄어쓰기까지");
        assert_eq!(found(idx, &q("오른쪽 창")), ["s:3", "s:1"], "띄어 쓴 말은 모두 든 것");
        assert_eq!(found(idx, &q("오른쪽 둔다")), ["s:1"]);
        assert_eq!(found(idx, &q("창 둔다 없는말")), Vec::<String>::new());
        assert_eq!(found(idx, &q("%")), ["s:4"], "LIKE 기호도 글자 그대로");
        assert_eq!(found(idx, &q("_")), ["s:4"]);
        assert_eq!(found(idx, &q("'a*b('")), ["s:4"], "FTS5 문법 기호도 글자 그대로");
        assert_eq!(found(idx, &q("éc")), ["s:5"], "ASCII 밖 대소문자 (두 글자)");
        assert_eq!(found(idx, &q("éco")), ["s:5"], "ASCII 밖 대소문자 (세 글자)");
        assert!(idx.query(&SearchQuery { terms: vec![], ..q("") }).unwrap().is_empty(), "찾을 말이 없으면 아무것도");
    }

    fn newest_first_and_limit(idx: &dyn SearchIndex) {
        idx.clear_docs().unwrap();
        idx.put_messages("b", &[msg("b", 7, 100, SearchKind::Agent, "같은 말"), msg("b", 9, 100, SearchKind::Agent, "같은 말")], 9).unwrap();
        idx.put_messages("a", &[msg("a", 1, 100, SearchKind::Agent, "같은 말"), msg("a", 2, 300, SearchKind::Agent, "같은 말")], 2).unwrap();
        idx.put_board("a", &[board("a", "b2", None, 100, "같은 말"), board("a", "b1", Some(1), 100, "같은 말")]).unwrap();
        // 시각 내림차순 → 세션 id → seq 내림차순 (보드 항목은 seq가 없으면 뒤) → 보드 항목 id
        assert_eq!(found(idx, &q("같은")), ["a:2", "a:b1", "a:1", "a:b2", "b:9", "b:7"]);
        assert_eq!(found(idx, &SearchQuery { limit: 2, ..q("같은") }), ["a:2", "a:b1"]);
    }

    fn filters_by_session_and_kind(idx: &dyn SearchIndex) {
        idx.clear_docs().unwrap();
        idx.put_messages("a", &[msg("a", 1, 10, SearchKind::User, "보드 질문"), msg("a", 2, 20, SearchKind::Thought, "보드 생각")], 2).unwrap();
        idx.put_messages("b", &[msg("b", 1, 30, SearchKind::Agent, "보드 답")], 1).unwrap();
        idx.put_board("b", &[board("b", "b1", None, 40, "보드 항목")]).unwrap();
        let only = |sessions: Option<&[&str]>, kinds: &[SearchKind]| SearchQuery {
            sessions: sessions.map(|s| s.iter().map(|x| x.to_string()).collect()),
            kinds: kinds.to_vec(),
            ..q("보드")
        };
        assert_eq!(found(idx, &only(Some(&["a"]), &[])), ["a:2", "a:1"]);
        assert_eq!(found(idx, &only(Some(&[]), &[])), Vec::<String>::new(), "빈 세션 목록이면 아무것도");
        assert_eq!(found(idx, &only(None, &[SearchKind::Board, SearchKind::User])), ["b:b1", "a:1"]);
        assert_eq!(found(idx, &only(Some(&["b"]), &[SearchKind::Agent])), ["b:1"]);
    }

    fn same_seq_replaces_and_progress_is_kept(idx: &dyn SearchIndex) {
        idx.clear_docs().unwrap();
        idx.put_messages("s", &[msg("s", 3, 10, SearchKind::Agent, "옛 글")], 5).unwrap();
        idx.put_messages("s", &[msg("s", 3, 10, SearchKind::Agent, "새 글")], 8).unwrap();
        assert_eq!(idx.indexed_seq("s").unwrap(), 8);
        assert_eq!(idx.indexed_seq("other").unwrap(), 0);
        assert!(found(idx, &q("옛")).is_empty());
        assert_eq!(found(idx, &q("새 글")), ["s:3"], "같은 seq는 한 줄");
        idx.put_messages("s", &[], 12).unwrap();
        assert_eq!(idx.indexed_seq("s").unwrap(), 12, "넣을 문서가 없어도 넣은 seq는 간다");
    }

    fn board_docs_are_replaced_per_session(idx: &dyn SearchIndex) {
        idx.clear_docs().unwrap();
        idx.put_messages("a", &[msg("a", 1, 10, SearchKind::Agent, "결정 이야기")], 1).unwrap();
        idx.put_board("a", &[board("a", "b1", Some(1), 20, "결정: trigram")]).unwrap();
        idx.put_board("b", &[board("b", "b1", None, 20, "결정: 다른 세션")]).unwrap();
        idx.put_board("a", &[board("a", "b2", None, 30, "결정: 새 항목")]).unwrap();
        assert_eq!(found(idx, &q("결정")), ["a:b2", "b:b1", "a:1"], "a의 옛 보드 항목만 빠진다");
        idx.put_board("a", &[]).unwrap();
        assert_eq!(found(idx, &q("결정")), ["b:b1", "a:1"]);
        assert_eq!(idx.indexed_seq("a").unwrap(), 1, "보드는 넣은 seq를 바꾸지 않는다");
    }

    fn remove_and_clear(idx: &dyn SearchIndex) {
        idx.clear_docs().unwrap();
        idx.put_messages("a", &[msg("a", 1, 10, SearchKind::Agent, "지울 글")], 4).unwrap();
        idx.put_board("a", &[board("a", "b1", None, 10, "지울 항목")]).unwrap();
        idx.put_messages("b", &[msg("b", 1, 10, SearchKind::Agent, "남을 글")], 1).unwrap();
        idx.remove_docs("a").unwrap();
        assert_eq!(found(idx, &q("글")), ["b:1"]);
        assert!(found(idx, &q("항목")).is_empty());
        assert_eq!(idx.indexed_seq("a").unwrap(), 0);
        idx.clear_docs().unwrap();
        assert!(found(idx, &q("글")).is_empty());
        assert_eq!(idx.indexed_seq("b").unwrap(), 0);
    }

    fn keeps_the_whole_doc(idx: &dyn SearchIndex) {
        idx.clear_docs().unwrap();
        let d = SearchDoc {
            session_id: "s".into(),
            kind: SearchKind::Thought,
            seq: Some(42),
            board_item_id: None,
            ts: 1_762_400_000_000,
            parent_tool_call_id: Some("toolu_9".into()),
            text: "여러 줄\n글 그대로".into(),
        };
        idx.put_messages("s", std::slice::from_ref(&d), 42).unwrap();
        assert_eq!(idx.query(&q("그대로")).unwrap(), vec![d], "넣은 문서를 그대로 돌려준다");
    }

    /// 찾을 말 없이 쪽으로 읽기 (보낸 글 목록): 같은 순서, 세션·종류 거르기, 건너뛰기
    fn pages_without_terms(idx: &dyn SearchIndex) {
        idx.clear_docs().unwrap();
        idx.put_messages("b", &[msg("b", 1, 10, SearchKind::User, "첫 질문"), msg("b", 2, 20, SearchKind::Agent, "답"), msg("b", 3, 30, SearchKind::User, "둘째 질문")], 3).unwrap();
        idx.put_messages("a", &[msg("a", 1, 30, SearchKind::User, "옆 질문"), msg("a", 2, 5, SearchKind::User, "옛 질문")], 2).unwrap();
        idx.put_board("a", &[board("a", "b1", None, 40, "보드 질문")]).unwrap();
        let users = SearchQuery { terms: vec![], sessions: None, kinds: vec![SearchKind::User], limit: 10 };
        let page = |q: &SearchQuery, offset: usize| -> Vec<String> {
            idx.page(q, offset).unwrap().into_iter().map(|d| format!("{}:{}", d.session_id, d.board_item_id.clone().or(d.seq.map(|s| s.to_string())).unwrap_or_default())).collect()
        };
        assert_eq!(page(&users, 0), ["a:1", "b:3", "b:1", "a:2"], "말이 없으면 그 종류 모두, 최신 순 (같은 때는 세션 id 차례)");
        let two = SearchQuery { limit: 2, ..users.clone() };
        assert_eq!(page(&two, 0), ["a:1", "b:3"]);
        assert_eq!(page(&two, 2), ["b:1", "a:2"], "앞 쪽을 건너뛴다");
        assert!(page(&two, 4).is_empty());
        assert_eq!(page(&SearchQuery { sessions: Some(vec!["b".into()]), ..users.clone() }, 0), ["b:3", "b:1"]);
        assert!(page(&SearchQuery { sessions: Some(vec![]), ..users.clone() }, 0).is_empty(), "빈 세션 목록이면 아무것도");
        assert_eq!(page(&SearchQuery { terms: parse_query("둘째"), ..users.clone() }, 0), ["b:3"], "말이 있으면 query와 같이 거른다");
        assert_eq!(page(&SearchQuery { kinds: vec![], ..users.clone() }, 0), ["a:b1", "a:1", "b:3", "b:2", "b:1", "a:2"], "종류도 없으면 모두");
        assert!(page(&SearchQuery { limit: 0, ..users }, 0).is_empty());
        assert!(idx.query(&SearchQuery { terms: vec![], sessions: None, kinds: vec![SearchKind::User], limit: 10 }).unwrap().is_empty(), "query는 그대로: 말이 없으면 아무것도");
    }
}

/// 메모리 색인 (코어 시험용). 검색은 [`crate::search::matches_all`]로 모두 훑는다
#[cfg(test)]
pub(crate) mod mem {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct MemIndex {
        docs: Mutex<Vec<SearchDoc>>,
        progress: Mutex<HashMap<String, u64>>,
    }

    impl Index for MemIndex {
        fn put_session(&self, _: &SessionRow) -> Result<()> {
            Ok(())
        }
        fn put_checkpoint(&self, _: &str, _: Checkpoint) -> Result<()> {
            Ok(())
        }
        fn checkpoint_at_or_before(&self, _: &str, _: u64) -> Result<Option<Checkpoint>> {
            Ok(None)
        }
        fn last_checkpoint(&self, _: &str) -> Result<Option<Checkpoint>> {
            Ok(None)
        }
        fn remove_session(&self, _: &str) -> Result<()> {
            Ok(())
        }
        fn clear(&self) -> Result<()> {
            Ok(())
        }
        fn search(&self) -> &dyn SearchIndex {
            self
        }
    }

    impl SearchIndex for MemIndex {
        fn put_messages(&self, session_id: &str, docs: &[SearchDoc], upto: u64) -> Result<()> {
            let mut g = self.docs.lock().unwrap();
            for d in docs {
                g.retain(|x| !(x.session_id == session_id && x.board_item_id.is_none() && x.seq == d.seq));
                g.push(d.clone());
            }
            self.progress.lock().unwrap().insert(session_id.into(), upto);
            Ok(())
        }
        fn indexed_seq(&self, session_id: &str) -> Result<u64> {
            Ok(self.progress.lock().unwrap().get(session_id).copied().unwrap_or(0))
        }
        fn put_board(&self, session_id: &str, docs: &[SearchDoc]) -> Result<()> {
            let mut g = self.docs.lock().unwrap();
            g.retain(|x| !(x.session_id == session_id && x.board_item_id.is_some()));
            g.extend(docs.iter().cloned());
            Ok(())
        }
        fn remove_docs(&self, session_id: &str) -> Result<()> {
            self.docs.lock().unwrap().retain(|x| x.session_id != session_id);
            self.progress.lock().unwrap().remove(session_id);
            Ok(())
        }
        fn clear_docs(&self) -> Result<()> {
            self.docs.lock().unwrap().clear();
            self.progress.lock().unwrap().clear();
            Ok(())
        }
        fn query(&self, q: &SearchQuery) -> Result<Vec<SearchDoc>> {
            if q.terms.is_empty() {
                return Ok(vec![]);
            }
            self.page(q, 0)
        }
        fn page(&self, q: &SearchQuery, offset: usize) -> Result<Vec<SearchDoc>> {
            let mut v: Vec<SearchDoc> = self
                .docs
                .lock()
                .unwrap()
                .iter()
                .filter(|d| q.sessions.as_ref().is_none_or(|s| s.contains(&d.session_id)))
                .filter(|d| q.kinds.is_empty() || q.kinds.contains(&d.kind))
                .filter(|d| q.terms.is_empty() || crate::search::matches_all(&d.text, &q.terms))
                .cloned()
                .collect();
            v.sort_by(crate::search::newest_first);
            Ok(v.into_iter().skip(offset).take(q.limit).collect())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_index_keeps_the_search_contract() {
        search_contract::run(mem::MemIndex::default().search());
    }

    #[test]
    fn no_index_has_nothing_to_put_and_cannot_search() {
        let idx = NoIndex;
        assert_eq!(idx.search().indexed_seq("s").unwrap(), u64::MAX, "코어가 이벤트를 다시 읽지 않게");
        assert!(idx.search().query(&SearchQuery { terms: vec!["보드".into()], limit: 10, ..Default::default() }).is_err());
    }
}
