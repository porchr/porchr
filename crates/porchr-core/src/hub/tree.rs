//! 세션 이름과 세션 트리의 차례: `session.rename`, `session.reorder`, `folder.order`·`folder.reorder`.
//!
//! - 이름: 자동 이름(`title`, 에이전트 CLI의 제목: 첫 질문을 보내면 묻는다. 첫 질문은 이름이 되지 않는다, 로드맵 U-b2)과 사용자가 바꾼 이름(`userTitle`)을 `session.json`에
//!   따로 둔다. 사용자 이름이 늘 이긴다. 바꾼 이름은 CLI에도 알린다 (`hub/control.rs`)
//! - 순서 값: 세션마다 `session.json`의 `order` (없으면 만든 시각). 같은 묶음(같은 폴더의 main끼리, 같은 main의 sub끼리) 안에서 큰 것이 위
//! - 폴더 차례: 상태 폴더의 `folder-order.json` 하나. 거기 적힌 폴더가 그 차례로 위에, 나머지는 그 뒤에 이름순(바이트 순)

use super::{rpc_err, Hub};
use crate::adapter::Author;
use crate::session::{Session, SessionChange};
use porchr_proto::rpc::{code, FolderOrder, ReorderResult, RpcError};
use porchr_proto::SessionInfo;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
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
    /// 보이는 이름이 그대로면 아무것도 하지 않는다 ([`Session::rename`]). 바뀌었으면 에이전트 CLI에도 알린다 (로드맵 U-b: 프로세스가 없으면
    /// 다음에 띄운 뒤, [`Hub::tell_cli_name`]). `by`: 바꾼 사용자 (원본 `in` 줄)
    pub fn rename(&self, s: &Arc<Session>, title: Option<String>, by: &Author) -> Result<SessionInfo, RpcError> {
        let renamed = s.rename(clean_title(title.as_deref())).map_err(|e| rpc_err(code::INTERNAL, t!("hub.rename_failed", error = format!("{e:#}"))))?;
        if renamed.is_some() {
            self.tell_cli_name(s, by);
        }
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
        // 그 묶음 전부: 같은 값이 있으면 묶음 안의 다른 세션 값도 올려야 자리가 한 칸만 바뀐다 (검토 R1)
        let group: Vec<Arc<Session>> = {
            let sessions = self.sessions.lock().unwrap();
            let parent = a.parent_id();
            sessions
                .values()
                .filter(|s| match &parent {
                    None => s.parent_id().is_none() && s.cwd.as_os_str() == a.cwd.as_os_str(),
                    Some(p) => s.parent_id().as_ref() == Some(p),
                })
                .cloned()
                .collect()
        };
        let at = |id: &str| group.iter().position(|s| s.id == id).ok_or_else(|| rpc_err(code::SESSION_NOT_FOUND, t!("hub.session_not_found", key = id)));
        let (ia, ib) = (at(&a.id)?, at(&b.id)?);
        let old: Vec<u64> = group.iter().map(|s| s.order()).collect();
        let new = reordered(&group.iter().zip(&old).map(|(s, &o)| (o, s.id.as_str())).collect::<Vec<_>>(), ia, ib);
        // 바뀐 세션만 적는다. 하나라도 못 적으면 앞에서 적은 것을 되돌린다
        let mut done: Vec<(&Arc<Session>, u64)> = vec![];
        for ((s, &was), &now) in group.iter().zip(&old).zip(&new) {
            if was == now {
                continue;
            }
            if let Err(e) = s.set_order(now) {
                for (d, was) in done.into_iter().rev() {
                    let _ = d.set_order(was);
                }
                return Err(rpc_err(code::INTERNAL, t!("hub.order_save_failed", error = format!("{e:#}"))));
            }
            done.push((s, was));
        }
        Ok(ReorderResult { session_id: a.id.clone(), order: new[ia], with: b.id.clone(), with_order: new[ib] })
    }
}

/// 묶음의 새 순서 값 (`group`과 같은 차례, `group`은 (순서 값, 세션 id)): `a`와 `b` 자리의 두 세션이 화면에서 자리를 바꾼다.
/// 먼저 화면 차례(`(순서 값, id)`가 큰 것이 위)를 지킨 채 같은 값을 서로 다른 값으로 만들고(아래부터: 위는 바로 아래보다 적어도 1 크게.
/// 값은 올리기만 해서 새로 만든 세션은 여전히 맨 위), 그 두 값을 맞바꾼다
fn reordered(group: &[(u64, &str)], a: usize, b: usize) -> Vec<u64> {
    let mut top_first: Vec<usize> = (0..group.len()).collect();
    top_first.sort_by(|&i, &j| group[j].cmp(&group[i]));
    let mut v: Vec<u64> = group.iter().map(|g| g.0).collect();
    for k in (0..top_first.len().saturating_sub(1)).rev() {
        let below = v[top_first[k + 1]];
        let up = &mut v[top_first[k]];
        *up = (*up).max(below.saturating_add(1));
    }
    v.swap(a, b);
    v
}

/// 폴더 차례 파일 (상태 폴더)
pub const FOLDER_ORDER_FILE: &str = "folder-order.json";
const FOLDER_ORDER_FORMAT: u32 = 1;

/// `folder-order.json`: `{"format": 1, "folders": [...]}`. 코어만 읽고 쓴다
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FolderOrderFile {
    #[serde(default)]
    format: u32,
    #[serde(default)]
    folders: Vec<String>,
}

impl Hub {
    fn folder_order_path(&self) -> PathBuf {
        self.paths.state.join(FOLDER_ORDER_FILE)
    }

    /// `folder.order`: 폴더 차례 파일 그대로 (사용자가 폴더를 옮긴 적이 없으면 비었다). 지금 main이 없는 폴더가 남아 있을 수 있다:
    /// 트리는 없는 폴더를 그리지 않을 뿐이고, 다음 `folder.reorder`가 뺀다. 읽지 못하면 코어 기록에 남기고 빈 차례 (모두 이름순)
    pub fn folder_order(&self) -> FolderOrder {
        let path = self.folder_order_path();
        let read = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice::<FolderOrderFile>(&b).map_err(anyhow::Error::from),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(FolderOrderFile::default()),
            Err(e) => Err(e.into()),
        };
        match read {
            Ok(f) => FolderOrder { folders: f.folders },
            Err(e) => {
                plog!("{}", t!("hub.folder_order_unreadable", path = path.display(), error = format!("{e:#}")));
                FolderOrder::default()
            }
        }
    }

    /// `folder.reorder`: 두 폴더의 자리를 맞바꾼다. 둘 다 main 세션이 있는 폴더(main의 `cwd` 글 그대로)여야 한다 (아니면
    /// `INVALID_PARAMS`). 지금 차례([`current_folders`])에서 두 자리를 바꿔 전부 적고 모든 연결에 `folders.changed`
    pub fn folder_reorder(&self, cwd: &str, with: &str) -> Result<FolderOrder, RpcError> {
        if cwd == with {
            return Err(rpc_err(code::INVALID_PARAMS, t!("hub.folder_reorder_same", cwd = cwd)));
        }
        let _one = self.tree_lock.lock().unwrap();
        let mains: BTreeSet<String> =
            self.sessions.lock().unwrap().values().filter(|s| s.parent_id().is_none()).map(|s| s.cwd.to_string_lossy().into_owned()).collect();
        if let Some(missing) = [cwd, with].into_iter().find(|f| !mains.contains(*f)) {
            return Err(rpc_err(code::INVALID_PARAMS, t!("hub.folder_no_main", cwd = missing)));
        }
        let mut folders = current_folders(&self.folder_order().folders, &mains);
        let at = |f: &str| folders.iter().position(|x| x == f).expect("main이 있는 폴더는 지금 차례에 있다");
        let (i, j) = (at(cwd), at(with));
        folders.swap(i, j);
        let order = FolderOrder { folders };
        write_folder_order(&self.folder_order_path(), &order)
            .map_err(|e| rpc_err(code::INTERNAL, t!("hub.folder_order_save_failed", error = format!("{e:#}"))))?;
        let _ = self.changes_tx.send(SessionChange::Folders(order.clone()));
        Ok(order)
    }
}

/// 지금 폴더 차례: 적힌 폴더 중 아직 main이 있는 것을 그 차례로, 나머지는 그 뒤에 이름순 (바이트 순: UI 트리가 폴더를 `BTreeMap<&str>`로
/// 묶던 차례와 같다)
fn current_folders(saved: &[String], mains: &BTreeSet<String>) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for f in saved {
        if mains.contains(f) && !out.contains(f) {
            out.push(f.clone());
        }
    }
    let rest: Vec<String> = mains.iter().filter(|f| !out.contains(f)).cloned().collect();
    out.extend(rest);
    out
}

fn write_folder_order(path: &Path, order: &FolderOrder) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let f = FolderOrderFile { format: FOLDER_ORDER_FORMAT, folders: order.folders.clone() };
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&f)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::{AgentAdapter, AgentProcess, AgentSink, SpawnSpec};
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
        assert_eq!(hub.rename(&s, None, &Author::user(None)).unwrap().title, None);
        assert_eq!((s.last_seq(), changed_titles(&mut rx, &s.id).len()), (seq, 0), "바뀐 것이 없으면 이벤트도 알림도 없다");

        // 첫 질문은 이름이 되지 않는다 (로드맵 U-b2). CLI 제목이 자동 이름 (출처 agent, session.json에도)
        s.begin_turn("## 첫 질문\n본문");
        assert_eq!((s.info().title, s.info().title_source), (None, None));
        s.set_agent_title("첫 제목".into()).unwrap();
        let i = s.info();
        assert_eq!((i.title.as_deref(), i.title_source), (Some("첫 제목"), Some(TitleSource::Agent)));
        let m = store::read_meta(s.dir()).unwrap();
        assert_eq!((m.title.as_deref(), m.title_source, m.user_title), (Some("첫 제목"), Some(TitleSource::Agent), None));
        let _ = changed_titles(&mut rx, &s.id);

        // 사용자가 바꾼다: 다듬은 이름, 출처 user
        let i = hub.rename(&s, Some("  내 이름\n둘째 줄 ".into()), &Author::user(None)).unwrap();
        assert_eq!((i.title.as_deref(), i.title_source), (Some("내 이름 둘째 줄"), Some(TitleSource::User)));
        assert_eq!(changed_titles(&mut rx, &s.id), [Some("내 이름 둘째 줄".to_string())], "sessions.changed 한 번");
        assert_eq!(
            renamed_events(&s),
            [
                SessionRenamed { title: Some("첫 제목".into()), source: TitleSource::Agent, previous: None },
                SessionRenamed { title: Some("내 이름 둘째 줄".into()), source: TitleSource::User, previous: Some("첫 제목".into()) }
            ]
        );
        let m = store::read_meta(s.dir()).unwrap();
        assert_eq!((m.title.as_deref(), m.user_title.as_deref()), (Some("첫 제목"), Some("내 이름 둘째 줄")), "자동 이름은 그대로 두고 따로 적는다");

        // 보이는 이름이 그대로면 아무것도 하지 않는다 (이름 창을 그대로 닫았다)
        let seq = s.last_seq();
        hub.rename(&s, Some("내 이름 둘째 줄".into()), &Author::user(None)).unwrap();
        assert_eq!((s.last_seq(), changed_titles(&mut rx, &s.id).len()), (seq, 0));

        // 지우면 자동 이름으로
        let i = hub.rename(&s, Some(" \n ".into()), &Author::user(None)).unwrap();
        assert_eq!((i.title.as_deref(), i.title_source), (Some("첫 제목"), Some(TitleSource::Agent)));
        assert_eq!(renamed_events(&s).last(), Some(&SessionRenamed { title: Some("첫 제목".into()), source: TitleSource::Agent, previous: Some("내 이름 둘째 줄".into()) }));
        assert_eq!(store::read_meta(s.dir()).unwrap().user_title, None);
        // 자동 이름과 같은 글로 바꾸면(보이는 이름이 그대로) 굳히지 않는다
        hub.rename(&s, Some("첫 제목".into()), &Author::user(None)).unwrap();
        assert_eq!(s.info().title_source, Some(TitleSource::Agent));

        // 아직 묻지 않은 세션에 이름을 주면, 첫 질문이 와도 사용자 이름이 보인다 (자동 이름은 따로 적힌다)
        let t = hub.create("claude", &cwd, None).unwrap();
        let i = hub.rename(&t, Some("먼저 지은 이름".into()), &Author::user(None)).unwrap();
        assert_eq!((i.title.as_deref(), i.title_source), (Some("먼저 지은 이름"), Some(TitleSource::User)));
        assert_eq!(renamed_events(&t), [SessionRenamed { title: Some("먼저 지은 이름".into()), source: TitleSource::User, previous: None }]);
        t.begin_turn("나중 질문");
        t.set_agent_title("나중 제목".into()).unwrap();
        assert_eq!((t.info().title.as_deref(), t.info().title_source), (Some("먼저 지은 이름"), Some(TitleSource::User)));
        // 지우면 그사이 정해진 자동 이름
        assert_eq!(hub.rename(&t, None, &Author::user(None)).unwrap().title.as_deref(), Some("나중 제목"));
        hub.rename(&t, Some("마지막 이름".into()), &Author::user(None)).unwrap();
        // CLI 제목이 없는 세션(꺼졌다·답을 받지 못했다)에서 사용자 이름을 지우면 이름 없음 (화면은 세션 id, 로드맵 U-b2)
        let u = hub.create("claude", &cwd, None).unwrap();
        u.begin_turn("제목을 못 받은 질문");
        hub.rename(&u, Some("잠깐 이름".into()), &Author::user(None)).unwrap();
        let i = hub.rename(&u, None, &Author::user(None)).unwrap();
        assert_eq!((i.title, i.title_source), (None, None));
        assert_eq!(renamed_events(&u).last(), Some(&SessionRenamed { title: None, source: TitleSource::Agent, previous: Some("잠깐 이름".into()) }));

        // 코어를 다시 띄워도 남는다
        let (sid, tid) = (s.id.clone(), t.id.clone());
        drop((s, t, hub));
        let hub = load(&paths);
        let shown = |id: &str| hub.resolve(id).map(|x| (x.info().title, x.info().title_source)).unwrap();
        assert_eq!(shown(&sid), (Some("첫 제목".into()), Some(TitleSource::Agent)));
        assert_eq!(shown(&tid), (Some("마지막 이름".into()), Some(TitleSource::User)));
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 트리에서 `a`가 `b`보다 위인가 (UI와 같다: 순서 값이 큰 것이 위, 같으면 세션 id가 큰 것이 위)
    fn above(a: &Session, b: &Session) -> bool {
        (a.info().order, &a.id) > (b.info().order, &b.id)
    }

    /// 맞바꾸기 전에 묶음을 화면 차례(`(order, id)`가 큰 것이 위)로 놓고 같은 값을 차례대로 다른 값으로 올린다 (검토 R1:
    /// 같은 값이 셋 이상이면 한 칸이 아니라 더 뛰었다)
    #[test]
    fn equal_order_values_move_one_place_only() {
        assert_eq!(reordered(&[(5, "a"), (9, "b")], 0, 1), [9, 5], "다르면 맞바꾸기만");
        assert_eq!(reordered(&[(5, "a"), (5, "b")], 0, 1), [6, 5], "같으면 아래였던 쪽(id가 작은 쪽)이 위로");
        assert_eq!(reordered(&[(5, "b"), (5, "a")], 0, 1), [5, 6]);
        // C(10,n) B(10,m) A(5,p): A와 B를 맞바꾸면 A는 B 자리 (C보다 위가 아니다)
        assert_eq!(reordered(&[(10, "n"), (10, "m"), (5, "p")], 2, 1), [11, 5, 10]);
        // D(6,0) B(5,b) A(5,a): A·B를 맞바꾸면 A는 D보다 아래
        assert_eq!(reordered(&[(6, "0"), (5, "b"), (5, "a")], 2, 1), [7, 5, 6]);
        // 값은 올리기만 한다: 맨 위 새 세션은 그대로 맨 위
        assert_eq!(reordered(&[(100, "new"), (10, "x"), (10, "y")], 1, 2), [100, 11, 10]);
    }

    /// 트리 차례 (위부터): 순서 값이 큰 것이 위, 같으면 세션 id가 큰 것이 위
    fn shown_order(v: &[Arc<Session>]) -> Vec<String> {
        let mut v = v.to_vec();
        v.sort_by_key(|s| std::cmp::Reverse((s.order(), s.id.clone())));
        v.into_iter().map(|s| s.id.clone()).collect()
    }

    /// 검토 R1: 같은 값이 넷이어도 이웃과 한 칸만 바뀌고, 바뀐 세션은 모두 저장·알린다. 코어를 다시 띄워도 그 차례
    #[test]
    fn reorder_moves_one_place_even_with_many_equal_values() {
        let paths = temp_paths();
        let x = folder(&paths, "x");
        let hub = load(&paths);
        let ms: Vec<Arc<Session>> = (0..4).map(|_| hub.create("claude", &x, None).unwrap()).collect();
        for m in &ms {
            m.set_order(10).unwrap();
        }
        let before = shown_order(&ms);
        let get = |id: &str| hub.resolve(id).unwrap();
        let mut rx = hub.changes_tx.subscribe();
        hub.reorder(&get(&before[2]), &get(&before[3])).unwrap();
        assert_eq!(shown_order(&ms), [before[0].clone(), before[1].clone(), before[3].clone(), before[2].clone()], "아래 둘만 바뀐다");
        let orders: std::collections::BTreeSet<u64> = ms.iter().map(|m| m.order()).collect();
        assert_eq!((orders.len(), orders.iter().all(|&o| o >= 10)), (4, true), "서로 다른 값, 올리기만: {orders:?}");
        let changed: std::collections::BTreeSet<String> =
            std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|c| if let SessionChange::Updated(i) = c { Some(i.session_id.clone()) } else { None }).collect();
        for m in &ms {
            assert_eq!(store::read_meta(m.dir()).unwrap().order, Some(m.order()), "저장");
            if m.order() != 10 {
                assert!(changed.contains(&m.id), "값이 바뀐 세션은 sessions.changed");
            }
        }
        // 맨 위 둘
        let now = shown_order(&ms);
        hub.reorder(&get(&now[0]), &get(&now[1])).unwrap();
        let want = [now[1].clone(), now[0].clone(), now[2].clone(), now[3].clone()];
        assert_eq!(shown_order(&ms), want);
        drop((ms, hub));
        let hub = load(&paths);
        let ms: Vec<Arc<Session>> = want.iter().map(|id| hub.resolve(id).unwrap()).collect();
        assert_eq!(shown_order(&ms), want, "다시 띄워도 같은 차례");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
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

    /// 검토 R6: 이름·순서 칸이 생기기 전의 `session.json` (`title`만): 자동 이름(첫 질문), 순서 값은 만든 시각. 바꾸면 새 칸에 적고 옛 칸은 그대로
    #[test]
    fn an_old_session_json_with_only_a_title_reads_and_renames() {
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        let paths = temp_paths();
        let x = folder(&paths, "x");
        let id = uuid::Uuid::new_v4().to_string();
        let dir = paths.sessions_dir().join(&id);
        std::fs::create_dir_all(&dir).unwrap();
        let old = serde_json::json!({"format": store::SESSION_FORMAT, "sessionId": id, "agent": "claude", "cwd": x, "createdTs": 1234, "started": false, "title": "옛 이름"});
        std::fs::write(dir.join("session.json"), old.to_string()).unwrap();
        let hub = load(&paths);
        let s = hub.resolve(&id).unwrap();
        let i = s.info();
        assert_eq!((i.title.as_deref(), i.title_source, i.order), (Some("옛 이름"), Some(TitleSource::Prompt), Some(1234)));
        hub.rename(&s, Some("새 이름".into()), &Author::user(None)).unwrap();
        let m = store::read_meta(&dir).unwrap();
        assert_eq!((m.title.as_deref(), m.user_title.as_deref(), m.title_source, m.order), (Some("옛 이름"), Some("새 이름"), None, None), "옛 칸은 그대로");
        assert_eq!(hub.rename(&s, None, &Author::user(None)).unwrap().title.as_deref(), Some("옛 이름"));
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 세션 폴더를 읽기 전용으로 둔다 (메타를 쓰지 못한다). 그래도 쓸 수 있으면(root) false
    fn read_only(dir: &std::path::Path) -> bool {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let blocked = std::fs::write(dir.join("probe"), "").is_err();
        if !blocked {
            eprintln!("읽기 전용 폴더에도 쓸 수 있다 (root?): 저장 실패 시험을 건너뛴다");
        }
        blocked
    }

    fn writable(dir: &std::path::Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// 검토 R6: 이름을 저장하지 못하면 오류이고 아무것도 바뀌지 않는다 (이름, 이벤트, 알림, 파일)
    #[test]
    fn a_rename_that_cannot_be_saved_changes_nothing() {
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        let paths = temp_paths();
        let x = folder(&paths, "x");
        let hub = load(&paths);
        let s = hub.create("claude", &x, None).unwrap();
        s.begin_turn("첫 질문");
        let (seq, before) = (s.last_seq(), s.info());
        let mut rx = hub.changes_tx.subscribe();
        if read_only(s.dir()) {
            let e = hub.rename(&s, Some("못 적는 이름".into()), &Author::user(None)).unwrap_err();
            assert_eq!(e.code, code::INTERNAL);
            assert!(e.message.contains("세션 이름을 저장하지 못했다"), "{}", e.message);
            assert_eq!((s.info().title, s.info().title_source), (before.title.clone(), before.title_source));
            assert_eq!((s.last_seq(), changed_titles(&mut rx, &s.id).len()), (seq, 0), "이벤트도 알림도 없다");
            assert_eq!(store::read_meta(s.dir()).unwrap().user_title, None);
        }
        writable(s.dir());
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 검토 R6: reorder에서 둘째 세션을 저장하지 못하면 먼저 적은 세션을 되돌린다 (메모리와 파일)
    #[test]
    fn a_reorder_whose_second_save_fails_reverts_the_first() {
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        let paths = temp_paths();
        let x = folder(&paths, "x");
        let hub = load(&paths);
        let (a, b) = (hub.create("claude", &x, None).unwrap(), hub.create("claude", &x, None).unwrap());
        a.set_order(100).unwrap();
        b.set_order(200).unwrap();
        // 묶음은 세션 id 차례로 적는다: id가 큰 쪽이 둘째. 그쪽을 못 쓰게 한다
        let (first, second) = if a.id < b.id { (&a, &b) } else { (&b, &a) };
        let first_was = first.order();
        if read_only(second.dir()) {
            let e = hub.reorder(&a, &b).unwrap_err();
            assert_eq!(e.code, code::INTERNAL);
            assert!(e.message.contains("세션 차례를 저장하지 못했다"), "{}", e.message);
            assert_eq!((a.order(), b.order()), (100, 200), "메모리는 그대로");
            assert_eq!(store::read_meta(first.dir()).unwrap().order, Some(first_was), "먼저 적은 쪽 파일도 되돌렸다");
        }
        writable(second.dir());
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 폴더 차례: 처음은 비었다 (모두 이름순). 맞바꾸면 지금 차례(적힌 폴더 중 아직 main이 있는 것 → 나머지는 이름순)에서 두 자리를
    /// 바꿔 전부 적고 모든 연결에 알린다 (`folders.changed`). 코어를 다시 띄워도 남는다
    #[tokio::test]
    async fn folder_order_swaps_two_places_in_the_current_order_and_is_saved() {
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        let paths = temp_paths();
        let (a, b, c) = (folder(&paths, "a"), folder(&paths, "b"), folder(&paths, "c"));
        let inner = folder(&paths, "a/inner");
        let hub = load(&paths);
        let main = |cwd: &str| hub.create("claude", cwd, None).unwrap();
        let (ma, _mb, mc) = (main(&a), main(&b), main(&c));
        hub.create_in("claude", &inner, None, Some(&ma.id)).unwrap();
        let file = paths.state.join("folder-order.json");
        assert_eq!(hub.folder_order(), FolderOrder::default(), "옮긴 적이 없으면 비었다");
        assert!(!file.exists());

        let mut rx = hub.changes_tx.subscribe();
        let o = hub.folder_reorder(&c, &a).unwrap();
        assert_eq!(o.folders, [&*c, &*b, &*a], "이름순 a, b, c에서 c와 a를 맞바꾸고 전부 적는다");
        let sent: Vec<FolderOrder> = std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|x| if let SessionChange::Folders(f) = x { Some(f) } else { None }).collect();
        assert_eq!(sent, std::slice::from_ref(&o), "모든 연결에 folders.changed 한 번");
        assert_eq!(hub.folder_order(), o);
        assert!(file.exists());

        // 적히지 않은 폴더는 적힌 폴더 뒤에 이름순 (이름이 앞이어도)
        let zero = folder(&paths, "0");
        main(&zero);
        assert_eq!(hub.folder_reorder(&zero, &b).unwrap().folders, [&*c, &*zero, &*a, &*b]);
        // main이 없어진 폴더는 차례에서 빠진다
        hub.delete_and_wait(&mc, porchr_proto::rpc::DeleteChildren::With).await.unwrap();
        assert_eq!(hub.folder_reorder(&a, &b).unwrap().folders, [&*zero, &*b, &*a]);

        // 거절: 같은 폴더, main이 없는 폴더 (sub만 있는 폴더, 없어진 폴더, 모르는 폴더). 아무것도 바꾸지 않는다
        let e = hub.folder_reorder(&a, &a).unwrap_err();
        assert_eq!((e.code, e.message.contains("같은 폴더")), (code::INVALID_PARAMS, true), "{}", e.message);
        for (x, y) in [(&inner, &b), (&a, &c), (&a, &"/nowhere".to_string())] {
            let e = hub.folder_reorder(x, y).unwrap_err();
            assert_eq!(e.code, code::INVALID_PARAMS);
            assert!(e.message.contains("main 세션이 없는 폴더"), "{}", e.message);
        }
        assert_eq!(hub.folder_order().folders, [&*zero, &*b, &*a]);
        assert_eq!(std::iter::from_fn(|| rx.try_recv().ok()).filter(|x| matches!(x, SessionChange::Folders(_))).count(), 2, "바꾼 두 번만 알렸다");

        // 코어를 다시 띄워도 남는다
        drop((ma, mc, hub));
        let hub = load(&paths);
        assert_eq!(hub.folder_order().folders, [&*zero, &*b, &*a]);
        // 읽지 못하는 파일은 빈 차례로 보고, 맞바꾸면 새로 쓴다
        std::fs::write(&file, "{망가짐").unwrap();
        assert_eq!(hub.folder_order(), FolderOrder::default());
        assert_eq!(hub.folder_reorder(&a, &b).unwrap().folders, [&*zero, &*b, &*a]);
        assert_eq!(hub.folder_order().folders, [&*zero, &*b, &*a]);
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }
}
