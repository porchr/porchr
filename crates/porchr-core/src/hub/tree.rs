//! 세션 이름과 세션 트리의 차례: `session.rename`, `session.reorder`, `folder.order`·`folder.reorder`.
//!
//! - 이름: 자동 이름(`title`, 첫 질문의 앞부분)과 사용자가 바꾼 이름(`userTitle`)을 `session.json`에 따로 둔다. 사용자 이름이 늘 이긴다
//! - 순서 값: 세션마다 `session.json`의 `order` (없으면 만든 시각). 같은 묶음(같은 폴더의 main끼리, 같은 main의 sub끼리) 안에서 큰 것이 위
//! - 폴더 차례: 상태 폴더의 `folder-order.json` 하나. 거기 적힌 폴더가 그 차례로 위에, 나머지는 그 뒤에 이름순(바이트 순)

use super::{rpc_err, Hub};
use crate::session::Session;
use porchr_proto::rpc::{code, ReorderResult, RpcError};
use porchr_proto::SessionInfo;
use std::sync::Arc;

/// 사용자가 정한 이름의 가장 긴 길이 (글자). 넘으면 자르고 `…`를 붙인다
pub const TITLE_MAX: usize = 120;

/// 사용자가 준 이름을 다듬는다: 줄마다 앞뒤 공백을 떼고 한 칸으로 잇고(줄바꿈 → 공백), 남은 제어 문자도 공백으로,
/// [`TITLE_MAX`]글자를 넘으면 자른다. 비면 None (자동 이름으로 되돌린다)
pub fn clean_title(t: Option<&str>) -> Option<String> {
    let joined = t?.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
    let one: String = joined.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let one = one.trim();
    if one.is_empty() {
        return None;
    }
    if one.chars().count() <= TITLE_MAX {
        return Some(one.to_string());
    }
    let mut cut: String = one.chars().take(TITLE_MAX).collect::<String>().trim_end().to_string();
    cut.push('…');
    Some(cut)
}

impl Hub {
    /// `session.rename`: 사용자가 정한 이름으로 바꾼다 (None·빈 이름이면 지워 자동 이름으로). 바뀐 뒤의 세션.
    /// 보이는 이름이 그대로면 아무것도 하지 않는다 ([`Session::rename`])
    pub fn rename(&self, s: &Arc<Session>, title: Option<String>) -> Result<SessionInfo, RpcError> {
        s.rename(clean_title(title.as_deref())).map_err(|e| rpc_err(code::INTERNAL, t!("hub.rename_failed", error = format!("{e:#}"))))?;
        Ok(s.info())
    }

    /// `session.reorder`: 같은 묶음(같은 폴더의 main끼리, 같은 main의 sub끼리)의 두 세션이 순서 값을 맞바꾼다. 둘 다 `order`에
    /// 적고 저장하고 두 세션의 `sessions.changed`를 알린다. 같은 세션이거나 다른 묶음이면 `INVALID_PARAMS`.
    /// 폴더는 UI처럼 `cwd` 글 그대로 맞댄다 (트리가 폴더를 그 글로 묶는다)
    pub fn reorder(&self, a: &Arc<Session>, b: &Arc<Session>) -> Result<ReorderResult, RpcError> {
        if a.id == b.id {
            return Err(rpc_err(code::INVALID_PARAMS, t!("hub.reorder_same", id = a.id)));
        }
        let same_group = match (a.parent_id(), b.parent_id()) {
            (None, None) => a.cwd.as_os_str() == b.cwd.as_os_str(),
            (Some(p), Some(q)) => p == q,
            _ => false,
        };
        if !same_group {
            return Err(rpc_err(code::INVALID_PARAMS, t!("hub.reorder_other_group", a = a.id, b = b.id)));
        }
        let _one = self.tree_lock.lock().unwrap();
        let (old_a, old_b) = (a.order(), b.order());
        let (new_a, new_b) = swapped((old_a, &a.id), (old_b, &b.id));
        let failed = |e: anyhow::Error| rpc_err(code::INTERNAL, t!("hub.order_save_failed", error = format!("{e:#}")));
        a.set_order(new_a).map_err(failed)?;
        if let Err(e) = b.set_order(new_b) {
            let _ = a.set_order(old_a);
            return Err(failed(e));
        }
        Ok(ReorderResult { session_id: a.id.clone(), order: new_a, with: b.id.clone(), with_order: new_b })
    }
}

/// 두 세션의 새 순서 값: 맞바꾼다. 값이 같으면(같은 밀리초에 만든 세션) 맞바꿔도 자리가 그대로라(세션 id가 큰 것이 위),
/// 아래였던 쪽(id가 작은 쪽)을 1 올린다
fn swapped((a, a_id): (u64, &str), (b, b_id): (u64, &str)) -> (u64, u64) {
    if a != b {
        return (b, a);
    }
    match (a_id < b_id, a.checked_add(1)) {
        (true, Some(up)) => (up, b),
        (false, Some(up)) => (a, up),
        // 더 올릴 수 없으면 위였던 쪽을 내린다
        (true, None) => (a, b - 1),
        (false, None) => (a - 1, b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::{AgentAdapter, AgentProcess, AgentSink, SpawnSpec};
    use crate::session::SessionChange;
    use crate::store;
    use porchr_client::paths::Paths;
    use porchr_proto::{EventBody, SessionRenamed, TitleSource};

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

    fn temp_paths() -> Paths {
        let root = std::env::temp_dir().join(format!("porchr-tree-test-{}", uuid::Uuid::new_v4()));
        Paths { socket: root.join("core.sock"), state: root.join("state"), config: root.join("config.toml"), data: root.join("data") }
    }

    fn load(paths: &Paths) -> Arc<Hub> {
        Hub::load(paths.clone(), vec![Arc::new(NoSpawn)], Arc::new(crate::index::mem::MemIndex::default())).unwrap()
    }

    /// 상태 폴더 옆에 폴더 `name`을 만들어 그 경로
    fn folder(paths: &Paths, name: &str) -> String {
        let d = paths.state.parent().unwrap().join(name);
        std::fs::create_dir_all(&d).unwrap();
        d.to_string_lossy().into_owned()
    }

    fn renamed_events(s: &Session) -> Vec<SessionRenamed> {
        s.read_after(0).unwrap().into_iter().filter_map(|e| if let EventBody::SessionRenamed(r) = e.body { Some(r) } else { None }).collect()
    }

    /// 받은 목록 알림 중 이 세션의 이름들
    fn changed_titles(rx: &mut tokio::sync::broadcast::Receiver<SessionChange>, id: &str) -> Vec<Option<String>> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|c| match c {
                SessionChange::Updated(i) if i.session_id == id => Some(i.title.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn titles_are_cleaned() {
        assert_eq!(clean_title(Some("  내 이름  ")).as_deref(), Some("내 이름"));
        assert_eq!(clean_title(Some("첫 줄\r\n  둘째 줄 \n\n셋째\t끝")).as_deref(), Some("첫 줄 둘째 줄 셋째 끝"), "줄바꿈·탭은 공백 하나");
        assert_eq!(clean_title(Some(" \n\t ")), None, "비면 자동 이름으로");
        assert_eq!(clean_title(None), None);
        let long = "가".repeat(TITLE_MAX + 5);
        let cut = clean_title(Some(&long)).unwrap();
        assert_eq!((cut.chars().count(), cut.ends_with('…')), (TITLE_MAX + 1, true), "글자 수로 자르고 … (바이트가 아니다)");
        assert_eq!(clean_title(Some(&"a".repeat(TITLE_MAX))).unwrap().len(), TITLE_MAX, "딱 맞으면 그대로");
    }

    /// 사용자가 바꾼 이름이 자동 이름을 이기고, 지우면 자동 이름으로 돌아간다. 이벤트가 남고 목록에 알리고, 코어를 다시 띄워도 남는다
    #[test]
    fn user_title_wins_until_cleared_and_survives_a_restart() {
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        let paths = temp_paths();
        let cwd = folder(&paths, "w");
        let hub = load(&paths);
        let s = hub.create("claude", &cwd, None).unwrap();
        let mut rx = hub.changes_tx.subscribe();
        // 묻기 전에는 이름이 없다. 지워도 할 일이 없다
        assert_eq!((s.info().title, s.info().title_source), (None, None));
        let seq = s.last_seq();
        assert_eq!(hub.rename(&s, None).unwrap().title, None);
        assert_eq!((s.last_seq(), changed_titles(&mut rx, &s.id).len()), (seq, 0), "바뀐 것이 없으면 이벤트도 알림도 없다");

        // 첫 질문이 자동 이름 (출처 prompt, session.json에도)
        s.begin_turn("## 첫 질문\n본문");
        let i = s.info();
        assert_eq!((i.title.as_deref(), i.title_source), (Some("첫 질문"), Some(TitleSource::Prompt)));
        let m = store::read_meta(s.dir()).unwrap();
        assert_eq!((m.title.as_deref(), m.title_source, m.user_title), (Some("첫 질문"), Some(TitleSource::Prompt), None));
        let _ = changed_titles(&mut rx, &s.id);

        // 사용자가 바꾼다: 다듬은 이름, 출처 user
        let i = hub.rename(&s, Some("  내 이름\n둘째 줄 ".into())).unwrap();
        assert_eq!((i.title.as_deref(), i.title_source), (Some("내 이름 둘째 줄"), Some(TitleSource::User)));
        assert_eq!(changed_titles(&mut rx, &s.id), [Some("내 이름 둘째 줄".to_string())], "sessions.changed 한 번");
        assert_eq!(
            renamed_events(&s),
            [SessionRenamed { title: Some("내 이름 둘째 줄".into()), source: TitleSource::User, previous: Some("첫 질문".into()) }]
        );
        let m = store::read_meta(s.dir()).unwrap();
        assert_eq!((m.title.as_deref(), m.user_title.as_deref()), (Some("첫 질문"), Some("내 이름 둘째 줄")), "자동 이름은 그대로 두고 따로 적는다");

        // 보이는 이름이 그대로면 아무것도 하지 않는다 (이름 창을 그대로 닫았다)
        let seq = s.last_seq();
        hub.rename(&s, Some("내 이름 둘째 줄".into())).unwrap();
        assert_eq!((s.last_seq(), changed_titles(&mut rx, &s.id).len()), (seq, 0));

        // 지우면 자동 이름으로
        let i = hub.rename(&s, Some(" \n ".into())).unwrap();
        assert_eq!((i.title.as_deref(), i.title_source), (Some("첫 질문"), Some(TitleSource::Prompt)));
        assert_eq!(renamed_events(&s).last(), Some(&SessionRenamed { title: Some("첫 질문".into()), source: TitleSource::Prompt, previous: Some("내 이름 둘째 줄".into()) }));
        assert_eq!(store::read_meta(s.dir()).unwrap().user_title, None);
        // 자동 이름과 같은 글로 바꾸면(보이는 이름이 그대로) 굳히지 않는다
        hub.rename(&s, Some("첫 질문".into())).unwrap();
        assert_eq!(s.info().title_source, Some(TitleSource::Prompt));

        // 아직 묻지 않은 세션에 이름을 주면, 첫 질문이 와도 사용자 이름이 보인다 (자동 이름은 따로 적힌다)
        let t = hub.create("claude", &cwd, None).unwrap();
        let i = hub.rename(&t, Some("먼저 지은 이름".into())).unwrap();
        assert_eq!((i.title.as_deref(), i.title_source), (Some("먼저 지은 이름"), Some(TitleSource::User)));
        assert_eq!(renamed_events(&t), [SessionRenamed { title: Some("먼저 지은 이름".into()), source: TitleSource::User, previous: None }]);
        t.begin_turn("나중 질문");
        assert_eq!((t.info().title.as_deref(), t.info().title_source), (Some("먼저 지은 이름"), Some(TitleSource::User)));
        // 지우면 그사이 정해진 자동 이름
        assert_eq!(hub.rename(&t, None).unwrap().title.as_deref(), Some("나중 질문"));
        hub.rename(&t, Some("마지막 이름".into())).unwrap();

        // 코어를 다시 띄워도 남는다
        let (sid, tid) = (s.id.clone(), t.id.clone());
        drop((s, t, hub));
        let hub = load(&paths);
        let shown = |id: &str| hub.resolve(id).map(|x| (x.info().title, x.info().title_source)).unwrap();
        assert_eq!(shown(&sid), (Some("첫 질문".into()), Some(TitleSource::Prompt)));
        assert_eq!(shown(&tid), (Some("마지막 이름".into()), Some(TitleSource::User)));
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 트리에서 `a`가 `b`보다 위인가 (UI와 같다: 순서 값이 큰 것이 위, 같으면 세션 id가 큰 것이 위)
    fn above(a: &Session, b: &Session) -> bool {
        (a.info().order, &a.id) > (b.info().order, &b.id)
    }

    #[test]
    fn equal_order_values_still_swap_places() {
        assert_eq!(swapped((5, "a"), (9, "b")), (9, 5));
        assert_eq!(swapped((5, "a"), (5, "b")), (6, 5), "아래였던 쪽(id가 작은 쪽)을 올린다");
        assert_eq!(swapped((5, "b"), (5, "a")), (5, 6));
        assert_eq!(swapped((u64::MAX, "a"), (u64::MAX, "b")), (u64::MAX, u64::MAX - 1), "더 올릴 수 없으면 위였던 쪽을 내린다");
    }

    /// 같은 묶음의 두 세션이 순서 값을 맞바꾼다. 다른 묶음·같은 세션은 거절하고, 코어를 다시 띄워도 남는다
    #[test]
    fn reorder_swaps_order_values_within_one_group() {
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        let paths = temp_paths();
        let (x, y) = (folder(&paths, "x"), folder(&paths, "y"));
        let hub = load(&paths);
        let main = |cwd: &str| hub.create("claude", cwd, None).unwrap();
        let (m1, m2, m3) = (main(&x), main(&x), main(&y));
        let sub = |parent: &Session| hub.create_in("claude", &x, None, Some(&parent.id)).unwrap();
        let (s1, s2, s3) = (sub(&m1), sub(&m1), sub(&m2));
        assert_eq!(m1.info().order, Some(m1.created_ts), "처음 순서 값은 만든 시각 (새 세션이 맨 위)");

        // 맞바꾸고 둘 다 저장, 둘 다 sessions.changed
        m1.set_order(100).unwrap();
        m2.set_order(200).unwrap();
        let mut rx = hub.changes_tx.subscribe();
        let r = hub.reorder(&m1, &m2).unwrap();
        assert_eq!((r.session_id.as_str(), r.order, r.with.as_str(), r.with_order), (m1.id.as_str(), 200, m2.id.as_str(), 100));
        assert_eq!((m1.info().order, m2.info().order), (Some(200), Some(100)));
        assert_eq!((store::read_meta(m1.dir()).unwrap().order, store::read_meta(m2.dir()).unwrap().order), (Some(200), Some(100)));
        let changed: Vec<(String, Option<u64>)> = std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|c| if let SessionChange::Updated(i) = c { Some((i.session_id.clone(), i.order)) } else { None })
            .collect();
        assert!(changed.contains(&(m1.id.clone(), Some(200))) && changed.contains(&(m2.id.clone(), Some(100))), "{changed:?}");

        // 값이 같으면 다르게 만든다: 자리가 실제로 바뀐다
        m1.set_order(300).unwrap();
        m2.set_order(300).unwrap();
        let was_above = above(&m1, &m2);
        let r = hub.reorder(&m1, &m2).unwrap();
        assert_ne!(r.order, r.with_order);
        assert_eq!(above(&m1, &m2), !was_above, "같은 값이면 세션 id로 가르던 자리가 바뀐다");
        // 반대로도
        let was_above = above(&m1, &m2);
        hub.reorder(&m2, &m1).unwrap();
        assert_eq!(above(&m1, &m2), !was_above);

        // 같은 main의 sub끼리
        s1.set_order(10).unwrap();
        s2.set_order(20).unwrap();
        hub.reorder(&s2, &s1).unwrap();
        assert_eq!((s1.info().order, s2.info().order), (Some(20), Some(10)));

        // 다른 묶음·같은 세션은 거절하고 아무것도 바꾸지 않는다
        let before: Vec<Option<u64>> = [&m1, &m2, &m3, &s1, &s3].iter().map(|s| s.info().order).collect();
        for (a, b, why) in [(&m1, &m3, "다른 폴더의 main"), (&m1, &s1, "main과 sub"), (&s1, &s3, "다른 main의 sub"), (&s3, &m2, "sub와 그 main")] {
            let e = hub.reorder(a, b).unwrap_err();
            assert_eq!(e.code, code::INVALID_PARAMS, "{why}");
            assert!(e.message.contains("같은 묶음"), "{why}: {}", e.message);
        }
        let e = hub.reorder(&m1, &m1).unwrap_err();
        assert_eq!((e.code, e.message.contains("같은 세션")), (code::INVALID_PARAMS, true), "{}", e.message);
        assert_eq!([&m1, &m2, &m3, &s1, &s3].iter().map(|s| s.info().order).collect::<Vec<_>>(), before);

        // 코어를 다시 띄워도 남는다
        let want: Vec<(String, Option<u64>)> = [&m1, &m2, &s1, &s2].iter().map(|s| (s.id.clone(), s.info().order)).collect();
        drop((m1, m2, m3, s1, s2, s3, hub));
        let hub = load(&paths);
        assert_eq!(want.iter().map(|(id, _)| (id.clone(), hub.resolve(id).unwrap().info().order)).collect::<Vec<_>>(), want);
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }
}
