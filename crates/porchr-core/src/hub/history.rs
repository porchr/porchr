//! 보낸 글 목록 `prompt_history.list` (porchr#26): 입력창에서 앞·뒤 보낸 글을 불러오고, 보낸 글 찾기 창이 쓴다.
//!
//! - 넣는 것: 사용자가 보내 코어가 받은 글 그대로 (`Session::begin_turn`이 남기는 `user_message_chunk`: 어느 클라이언트로 보냈든,
//!   `porchr send`로 보냈든, 슬래시 명령도). 다른 세션이 보낸 글(`session_message`), CLI 자체의 세션끼리 메시지(`agent_output`
//!   `peer_message`), 사용량 한도 뒤 porchr가 이어 간 글(`auto_continue`)은 사용자가 보낸 글이 아니라 다른 이벤트다
//! - 읽는 곳: 검색 색인의 질문 문서(종류 `user`) + 아직 색인에 들지 않은 받은 글(도는 턴의 질문, [`Session::unindexed_prompts`]).
//!   기록 파일은 다시 읽지 않는다: 입력창이 키를 누를 때마다 묻고 답을 기다린다
//! - 순서: 기준 세션의 글(최신 순) 다음 범위 안 다른 세션들의 글(최신 순: 같은 때면 세션 id 차례). 같은 글은 앞의 하나만
//! - 붙여 보낸 그림: 고른 글마다 기록에서 그 글 바로 뒤의 그림 조각을 읽는다 ([`Session::prompt_images`]: 그림을 붙인 적이 없는 세션은
//!   읽지 않는다)

use super::Hub;
use crate::fault::{Fault, Kind};
use crate::index::SearchQuery;
use crate::search::{matches_all, newest_first, parse_query, SearchDoc};
use crate::session::Session;
use porchr_proto::rpc::{PromptHistoryItem, PromptHistoryParams, PromptHistoryResult, PromptHistoryScope, SearchKind};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// 개수를 주지 않았을 때 (Claude Code의 앞·뒤 보낸 글도 100개)
pub const PROMPT_HISTORY_LIMIT: usize = 100;
pub const PROMPT_HISTORY_LIMIT_MAX: usize = 1000;
/// 색인에서 처음 읽는 가장 작은 쪽. 같은 글을 빼다 모자라면 다음 쪽은 두 배로 읽는다: 색인은 쪽마다 앞부터 다시 훑으니(`OFFSET`)
/// 같은 크기로 읽으면 맞는 글 대부분이 같은 글일 때 느렸다 (세션 300개에서 74ms, 두 배로 읽으면 24ms)
const PAGE_MIN: usize = 64;

/// 고른 글: 같은 글은 처음 것만, `want`개가 차면 그만
struct Picked {
    want: usize,
    seen: HashSet<String>,
    docs: Vec<SearchDoc>,
}

impl Picked {
    /// 더한다. 다 찼으면 true
    fn push(&mut self, d: SearchDoc) -> bool {
        if !self.seen.contains(&d.text) {
            self.seen.insert(d.text.clone());
            self.docs.push(d);
        }
        self.full()
    }

    fn full(&self) -> bool {
        self.docs.len() >= self.want
    }
}

impl Hub {
    /// `prompt_history.list`. 기준 세션이 목록에 없으면 `SESSION_NOT_FOUND`. 기준 세션을 지우는 중이면 그 세션의 글은 없고
    /// 범위 `folder`는 그 세션의 폴더 그대로다 (지우는 중·지운 세션의 글은 내지 않는다)
    pub fn prompt_history(&self, p: PromptHistoryParams) -> Result<PromptHistoryResult, Fault> {
        let base = self.resolve(&p.session_id)?;
        let limit = p.limit.unwrap_or(PROMPT_HISTORY_LIMIT).clamp(1, PROMPT_HISTORY_LIMIT_MAX);
        let terms = parse_query(p.query.as_deref().unwrap_or_default());
        let (mine, others): (Vec<Arc<Session>>, Vec<Arc<Session>>) = self
            .live_sessions()
            .into_iter()
            .filter(|s| match p.scope {
                PromptHistoryScope::Session => s.id == base.id,
                // 그 아래 폴더는 넣지 않는다 (Claude Code의 "이 프로젝트")
                PromptHistoryScope::Folder => s.cwd == base.cwd,
                PromptHistoryScope::All => true,
            })
            .partition(|s| s.id == base.id);
        let mut picked = Picked { want: limit + 1, seen: HashSet::new(), docs: Vec::new() };
        for group in [&mine, &others] {
            if picked.full() {
                break;
            }
            self.pick_prompts(group, &terms, &mut picked)?;
        }
        let more = picked.docs.len() > limit;
        picked.docs.truncate(limit);
        let sessions: HashMap<&str, &Arc<Session>> = mine.iter().chain(&others).map(|s| (s.id.as_str(), s)).collect();
        let mut titles: HashMap<String, Option<String>> = HashMap::new();
        let items = picked
            .docs
            .into_iter()
            .filter_map(|d| {
                let s = sessions.get(d.session_id.as_str())?;
                let title = titles.entry(d.session_id.clone()).or_insert_with(|| s.info().title).clone();
                let seq = d.seq?;
                // 그림을 못 읽으면 글만 (글은 색인에서 왔다)
                let images = s.prompt_images(seq, &d.text).unwrap_or_else(|e| {
                    plog!("{}", t!("history.images_failed", id = s.id, seq = seq, error = format!("{e:#}")));
                    vec![]
                });
                Some(PromptHistoryItem { seq, ts: d.ts, text: d.text, cwd: s.cwd.to_string_lossy().into_owned(), title, session_id: d.session_id, images })
            })
            .collect();
        Ok(PromptHistoryResult { items, more, indexing: self.search_catching_up() })
    }

    /// 이 세션들의 보낸 글을 최신 순으로 `picked`에 더한다 (차면 멈춘다)
    fn pick_prompts(&self, group: &[Arc<Session>], terms: &[String], picked: &mut Picked) -> Result<(), Fault> {
        if group.is_empty() {
            return Ok(());
        }
        let failed = |e: anyhow::Error| Fault::from(Kind::SearchFailed { error: format!("{e:#}") });
        // 색인보다 먼저 읽는다 (`Session::unindexed_prompts`)
        let mut fresh = Vec::new();
        for s in group {
            fresh.extend(s.unindexed_prompts().map_err(failed)?.into_iter().filter(|d| terms.is_empty() || matches_all(&d.text, terms)));
        }
        fresh.sort_by(newest_first);
        let mut fresh = fresh.into_iter().peekable();
        let mut q = SearchQuery {
            terms: terms.to_vec(),
            sessions: Some(group.iter().map(|s| s.id.clone()).collect()),
            kinds: vec![SearchKind::User],
            limit: (picked.want * 2).max(PAGE_MIN),
        };
        let mut offset = 0;
        loop {
            let docs = self.index.search().page(&q, offset).map_err(failed)?;
            let last = docs.len() < q.limit;
            offset += docs.len();
            q.limit = q.limit.saturating_mul(2);
            for d in docs {
                while let Some(f) = fresh.next_if(|f| newest_first(f, &d).is_lt()) {
                    if picked.push(f) {
                        return Ok(());
                    }
                }
                if picked.push(d) {
                    return Ok(());
                }
            }
            if last {
                break;
            }
        }
        for f in fresh {
            if picked.push(f) {
                return Ok(());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use porchr_proto::rpc::code;
    use crate::adapter::{AgentAdapter, AgentProcess, AgentSink, SpawnSpec};
    use porchr_client::paths::Paths;
    use porchr_proto::EventBody;

    /// 만들기만 한다 (띄우지 않는다: 턴은 `begin_turn`으로 연다)
    struct NoSpawn;
    impl AgentAdapter for NoSpawn {
        fn name(&self) -> &'static str {
            "claude"
        }
        fn version(&self) -> &'static str {
            "1"
        }
        fn permission_modes(&self) -> &'static [&'static str] {
            &["manual"]
        }
        fn setup_choices(&self) -> Vec<porchr_proto::PermissionChoice> {
            vec![]
        }
        fn spawn(&self, _: SpawnSpec, _: Arc<dyn AgentSink>) -> anyhow::Result<Box<dyn AgentProcess>> {
            anyhow::bail!("띄우지 않는다")
        }
    }

    /// 시험 하나의 코어 (임시 폴더는 시험이 다 지나면 지우고 실패하면 남긴다)
    struct World {
        paths: Paths,
        hub: Arc<Hub>,
        _dirs: crate::testdir::TestDirs,
    }

    impl World {
        fn new() -> Self {
            let dirs = crate::testdir::TestDirs::new("porchr-history-test");
            let root = dirs.dir();
            let paths = Paths { socket: root.join("core.sock"), state: root.join("state"), config: root.join("config.toml"), data: root.join("data") };
            let hub = Hub::load(paths.clone(), vec![Arc::new(NoSpawn)], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
            World { paths, hub, _dirs: dirs }
        }

        /// 상태 폴더 옆 폴더 `name`에 세션 하나
        fn session(&self, name: &str) -> Arc<Session> {
            let d = self.paths.state.parent().unwrap().join(name);
            std::fs::create_dir_all(&d).unwrap();
            self.hub.create("claude", &d.to_string_lossy(), None).unwrap()
        }

        /// 글을 보내고 그 턴을 끝낸다 (끝나면 색인에 든다). 세션 사이의 차례가 시각으로 갈리게 조금 쉰다
        fn send(&self, s: &Session, text: &str) {
            s.begin_turn(text);
            AgentSink::event(s, EventBody::TurnEnded(porchr_proto::TurnEnded::new("end_turn", false)));
            std::thread::sleep(std::time::Duration::from_millis(2));
        }

        fn list(&self, s: &Session, scope: PromptHistoryScope, query: Option<&str>, limit: Option<usize>) -> (Vec<String>, bool) {
            let r = self.hub.prompt_history(PromptHistoryParams { session_id: s.id.clone(), scope, query: query.map(String::from), limit }).unwrap();
            (r.items.into_iter().map(|i| i.text).collect(), r.more)
        }
    }

    fn texts(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// 이 세션 글이 먼저 최신 순, 그다음 같은 폴더의 다른 세션 글. 같은 글은 앞의 하나만, 아래 폴더는 `folder`에 없다
    #[test]
    fn this_session_first_then_the_folder_without_repeats() {
        let w = World::new();
        let (a, b, sub) = (w.session("w"), w.session("w"), w.session("w/sub"));
        w.send(&a, "첫째");
        w.send(&b, "옆 세션");
        w.send(&sub, "아래 폴더");
        w.send(&a, "둘째");
        w.send(&b, "첫째");
        w.send(&a, "둘째");
        assert_eq!(w.list(&a, PromptHistoryScope::Folder, None, None), (texts(&["둘째", "첫째", "옆 세션"]), false), "다시 보낸 둘째는 하나, b의 첫째는 a에 있어 빠진다");
        assert_eq!(w.list(&b, PromptHistoryScope::Folder, None, None), (texts(&["첫째", "옆 세션", "둘째"]), false));
        assert_eq!(w.list(&a, PromptHistoryScope::Session, None, None), (texts(&["둘째", "첫째"]), false));
        assert_eq!(w.list(&a, PromptHistoryScope::All, None, None), (texts(&["둘째", "첫째", "아래 폴더", "옆 세션"]), false));
        assert_eq!(w.list(&sub, PromptHistoryScope::Folder, None, None), (texts(&["아래 폴더"]), false), "위 폴더도 넣지 않는다");
    }

    #[test]
    fn query_and_limit() {
        let w = World::new();
        let a = w.session("w");
        for t in ["/effort low", "보드 만들어줘", "Board 고쳐줘", "보드 지워줘"] {
            w.send(&a, t);
        }
        assert_eq!(w.list(&a, PromptHistoryScope::Folder, Some("EFFORT"), None).0, texts(&["/effort low"]), "대소문자를 가리지 않는다");
        assert_eq!(w.list(&a, PromptHistoryScope::Folder, Some("보드 줘"), None).0, texts(&["보드 지워줘", "보드 만들어줘"]), "띄어 쓴 말은 모두 든 것");
        assert_eq!(w.list(&a, PromptHistoryScope::Folder, Some("  "), None).0.len(), 4, "빈 말은 모두");
        assert_eq!(w.list(&a, PromptHistoryScope::Folder, None, Some(2)), (texts(&["보드 지워줘", "Board 고쳐줘"]), true));
        assert!(!w.list(&a, PromptHistoryScope::Folder, None, Some(4)).1, "딱 맞으면 더 없다");
        assert_eq!(w.list(&a, PromptHistoryScope::Folder, None, Some(0)).0, texts(&["보드 지워줘"]), "0은 1로");
    }

    /// 같은 글이 쪽 하나보다 많아도 개수를 채운다 (다음 쪽을 읽는다), 더 없으면 more가 아니다
    #[test]
    fn repeats_do_not_eat_the_limit() {
        let w = World::new();
        let (a, b) = (w.session("w"), w.session("w"));
        w.send(&b, "옛 글");
        for _ in 0..(PAGE_MIN * 2 + 5) {
            b.begin_turn("다음 작업 진행해줘");
            AgentSink::event(&*b, EventBody::TurnEnded(porchr_proto::TurnEnded::new("end_turn", false)));
        }
        assert_eq!(w.list(&a, PromptHistoryScope::Folder, None, Some(2)), (texts(&["다음 작업 진행해줘", "옛 글"]), false));
        assert_eq!(w.list(&a, PromptHistoryScope::Folder, None, Some(1)), (texts(&["다음 작업 진행해줘"]), true));
    }

    /// 도는 턴의 질문은 색인에 없어도 바로 (색인에 넣은 뒤에도 하나), 찾는 말로도 거른다
    #[test]
    fn a_prompt_of_a_running_turn_is_there_at_once() {
        let w = World::new();
        let (a, b) = (w.session("w"), w.session("w"));
        w.send(&a, "끝난 글");
        w.send(&b, "옆 글");
        a.begin_turn("도는 중 글");
        assert!(a.state().in_turn());
        assert_eq!(w.list(&a, PromptHistoryScope::Folder, None, None).0, texts(&["도는 중 글", "끝난 글", "옆 글"]));
        assert_eq!(w.list(&b, PromptHistoryScope::Folder, None, None).0, texts(&["옆 글", "도는 중 글", "끝난 글"]), "다른 세션에서 봐도");
        assert_eq!(w.list(&b, PromptHistoryScope::Folder, Some("끝난"), None).0, texts(&["끝난 글"]));
        AgentSink::event(&*a, EventBody::TurnEnded(porchr_proto::TurnEnded::new("end_turn", false)));
        assert!(a.unindexed_prompts().unwrap().is_empty(), "색인에 넣으면 뺀다");
        assert_eq!(w.list(&a, PromptHistoryScope::Folder, None, None).0, texts(&["도는 중 글", "끝난 글", "옆 글"]));
    }

    /// 사용자가 보낸 글만: 우편함으로 온 글 가운데 사용자가 보낸 것(`porchr send`)은 넣고 다른 세션이 보낸 것은 뺀다.
    /// 칸은 세션·seq·시각·폴더·이름
    #[test]
    fn only_what_the_user_sent_with_its_session() {
        use crate::inbox::Letter;
        use porchr_proto::SessionMessageKind;
        let w = World::new();
        let (a, b) = (w.session("w"), w.session("w"));
        w.send(&a, "사용자 글");
        a.with_inbox(|ib| ib.push(Letter::new(None, Some("porchr".into()), SessionMessageKind::Message, "CLI로 보낸 글".into()))).unwrap();
        assert!(a.open_mail_turn(|_| None).unwrap().is_some());
        AgentSink::event(&*a, EventBody::TurnEnded(porchr_proto::TurnEnded::new("end_turn", false)));
        a.begin_mail_turn(&[Letter::new(Some(b.id.clone()), None, SessionMessageKind::Message, "다른 세션이 보낸 글".into())], None);
        AgentSink::event(&*a, EventBody::TurnEnded(porchr_proto::TurnEnded::new("end_turn", false)));
        let r = w.hub.prompt_history(PromptHistoryParams { session_id: a.id[..8].into(), scope: PromptHistoryScope::Folder, query: None, limit: None }).unwrap();
        assert_eq!(r.items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(), ["CLI로 보낸 글", "사용자 글"], "기준 세션은 줄여 써도 된다");
        let i = &r.items[0];
        assert_eq!((i.session_id.as_str(), i.cwd.as_str()), (a.id.as_str(), a.cwd.to_string_lossy().as_ref()));
        assert!(i.seq > 0 && i.ts > 0 && !r.more && !r.indexing);
    }

    fn link(n: usize) -> porchr_proto::ResourceLink {
        porchr_proto::ResourceLink { uri: format!("file:///w/images/{n}.png"), name: format!("Image #{n}"), mime_type: Some("image/png".into()) }
    }

    fn images_of(w: &World, s: &Session) -> Vec<(String, Vec<porchr_proto::ResourceLink>)> {
        let r = w.hub.prompt_history(PromptHistoryParams { session_id: s.id.clone(), scope: PromptHistoryScope::Folder, query: None, limit: None }).unwrap();
        r.items.into_iter().map(|i| (i.text, i.images)).collect()
    }

    /// 붙여 보낸 그림은 그 글과 같이 (끝난 턴도 도는 턴도), 그림 없는 글·그림을 붙인 적이 없는 세션은 빈 칸
    #[test]
    fn images_sent_with_a_prompt_come_with_it() {
        let w = World::new();
        let (a, b) = (w.session("w"), w.session("w"));
        std::fs::create_dir_all(a.dir().join(crate::images::DIR)).unwrap();
        a.begin_prompt_turn("[Image #1] [Image #2] 둘", &[link(1), link(2)]);
        AgentSink::event(&*a, EventBody::TurnEnded(porchr_proto::TurnEnded::new("end_turn", false)));
        w.send(&b, "[Image #1] 옆 세션 글");
        w.send(&a, "그림 없는 글");
        a.begin_prompt_turn("[Image #3] 도는 중", &[link(3)]);
        assert_eq!(
            images_of(&w, &a),
            vec![
                ("[Image #3] 도는 중".to_string(), vec![link(3)]),
                ("그림 없는 글".to_string(), vec![]),
                ("[Image #1] [Image #2] 둘".to_string(), vec![link(1), link(2)]),
                ("[Image #1] 옆 세션 글".to_string(), vec![]),
            ]
        );
        // images/를 지웠어도 자리 글이 있는 글은 기록에서 찾는다 (받는 쪽이 파일이 없다고 알리게)
        std::fs::remove_dir_all(a.dir().join(crate::images::DIR)).unwrap();
        assert_eq!(images_of(&w, &a)[2], ("[Image #1] [Image #2] 둘".to_string(), vec![link(1), link(2)]));
    }

    /// 그림이 한 번에 읽는 쪽보다 많아도 모두
    #[test]
    fn many_images_on_one_prompt() {
        let w = World::new();
        let a = w.session("w");
        std::fs::create_dir_all(a.dir().join(crate::images::DIR)).unwrap();
        let links: Vec<_> = (1..=70).map(link).collect();
        a.begin_prompt_turn("많다", &links);
        AgentSink::event(&*a, EventBody::TurnEnded(porchr_proto::TurnEnded::new("end_turn", false)));
        assert_eq!(images_of(&w, &a), vec![("많다".to_string(), links)]);
    }

    #[test]
    fn unknown_session_and_catching_up() {
        let w = World::new();
        let a = w.session("w");
        let err = w.hub.prompt_history(PromptHistoryParams { session_id: "zzzz9999".into(), scope: PromptHistoryScope::Folder, query: None, limit: None }).unwrap_err();
        assert_eq!(err.code, code::SESSION_NOT_FOUND);
        w.hub.maintenance.set_catching_up(true);
        assert!(w.hub.prompt_history(PromptHistoryParams { session_id: a.id.clone(), scope: PromptHistoryScope::All, query: None, limit: None }).unwrap().indexing);
    }

    /// 지우는 중인 세션의 글은 없다 (기준 세션이어도: 범위는 그 폴더 그대로)
    #[test]
    fn sessions_being_deleted_are_left_out() {
        let w = World::new();
        let (a, b) = (w.session("w"), w.session("w"));
        w.send(&a, "a 글");
        w.send(&b, "b 글");
        b.set_deleting(true);
        assert_eq!(w.list(&a, PromptHistoryScope::Folder, None, None).0, texts(&["a 글"]));
        a.set_deleting(true);
        b.set_deleting(false);
        assert_eq!(w.list(&a, PromptHistoryScope::Folder, None, None).0, texts(&["b 글"]));
    }
}
