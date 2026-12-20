use super::*;
use porchr_client::paths::Paths;
use porchr_proto::{UiAnswer, UiAnswerStatus};
use tokio::sync::mpsc;

struct NoAgent;
impl crate::adapter::AgentAdapter for NoAgent {
    fn name(&self) -> &'static str {
        "claude"
    }
    fn spawn(&self, _: crate::adapter::SpawnSpec, _: Arc<dyn crate::adapter::AgentSink>) -> anyhow::Result<Box<dyn crate::adapter::AgentProcess>> {
        anyhow::bail!("띄우지 않는다")
    }
    fn version(&self) -> &'static str {
        "0"
    }
    fn permission_modes(&self) -> &'static [&'static str] {
        &[]
    }
    fn setup_choices(&self) -> Vec<porchr_proto::PermissionChoice> {
        vec![]
    }
}

fn setup(dirs: &crate::testdir::TestDirs) -> (Arc<Hub>, PathBuf) {
    let root = dirs.dir();
    let paths = Paths { socket: root.join("core.sock"), state: root.join("state"), config: root.join("config.toml"), data: root.join("data") };
    let w = root.join("w");
    std::fs::create_dir_all(w.join("sub")).unwrap();
    (Hub::load(paths, vec![Arc::new(NoAgent)], Arc::new(crate::index::NoIndex)).unwrap(), w)
}

fn params(s: &Session, open: Option<UiOpen>) -> UiRequestParams {
    UiRequestParams { session_id: s.id.clone(), kind: if open.is_some() { UiRequestKind::Open } else { UiRequestKind::View }, open, launch_id: None }
}

fn open(canvas: Option<&str>, session: Option<&str>, place: UiPlace, window: Option<u32>) -> UiOpen {
    UiOpen { canvas: canvas.map(String::from), session_id: session.map(String::from), place, window }
}

/// 캔버스 이름·경로와 세션 앞부분을 코어가 푼다. 없는 캔버스면 있는 이름을, 캔버스 폴더 밖·`..`로 나간 경로는 없는 것으로
#[tokio::test]
async fn open_targets_are_resolved_by_the_core() {
    let dirs = crate::testdir::TestDirs::new("porchr-screen-test");
    let (hub, w) = setup(&dirs);
    let s = hub.create("claude", w.to_str().unwrap(), None).unwrap();
    let sub = hub.create_in("claude", w.join("sub").to_str().unwrap(), None, Some(&s.id)).unwrap();
    let dir = hub.canvas_dir(&s);
    std::fs::create_dir_all(dir.join("f-1")).unwrap();
    std::fs::write(dir.join("f-1/계획.md"), "x").unwrap();
    std::fs::write(dir.join("v1.2.md"), "x").unwrap();
    std::fs::write(w.join("notes.md"), "x").unwrap();
    let elsewhere = dirs.dir();
    std::fs::create_dir_all(&elsewhere).unwrap();
    let other = hub.create("claude", elsewhere.to_str().unwrap(), None).unwrap();
    for from in [&s, &sub] {
        for given in ["f-1/계획", "f-1/계획.md", " .porchr/canvas/f-1/계획.md "] {
            assert_eq!(hub.find_canvas(from, given).unwrap(), dir.join("f-1/계획.md"), "{given}");
        }
        assert_eq!(hub.find_canvas(from, "v1.2").unwrap(), dir.join("v1.2.md"));
    }
    let abs = dir.join("f-1/계획.md");
    assert_eq!(hub.find_canvas(&other, abs.to_str().unwrap()).unwrap(), abs, "절대 경로는 아는 세션의 캔버스면 어느 프로젝트의 것이든");
    for given in ["없음", "../../notes", w.join("notes.md").to_str().unwrap(), "f-1", ""] {
        let Kind::CanvasNotFound { list, .. } = hub.find_canvas(&s, given).unwrap_err().kind else { panic!("{given}") };
        assert_eq!(list, "f-1/계획, v1.2", "{given}");
    }
    let target = |o: UiOpen| hub.ui_open_target(&s, Some(o));
    assert_eq!(target(open(None, Some(&sub.id[..8]), UiPlace::Tab, None)).unwrap(), open(None, Some(&sub.id), UiPlace::Tab, None));
    for bad in [
        open(None, None, UiPlace::Right, None),
        open(Some("v1.2"), Some(&sub.id), UiPlace::Right, None),
        open(Some("v1.2"), None, UiPlace::Window, None),
        open(Some("v1.2"), None, UiPlace::Right, Some(3)),
        open(Some("v1.2"), None, UiPlace::Unknown, None),
    ] {
        assert!(matches!(target(bad.clone()).unwrap_err().kind, Kind::BadParams { .. }), "{bad:?}");
    }
}

/// 붙은 porchr-ui에 보내고 답을 모은다: 다 답하면 바로, 없으면 바로. 떨어지면 더 기다리지 않는다
#[tokio::test]
async fn requests_go_to_every_ui_and_come_back_with_the_answers() {
    let dirs = crate::testdir::TestDirs::new("porchr-screen-test");
    let (hub, w) = setup(&dirs);
    let s = hub.create("claude", w.to_str().unwrap(), None).unwrap();
    let t0 = std::time::Instant::now();
    let r = hub.ui_request(&s, params(&s, None)).await.unwrap();
    assert_eq!((r.attached, r.answers.len(), r.unanswered), (0, 0, 0));
    let (tx, mut rx) = mpsc::channel::<String>(8);
    let (tx2, rx2) = mpsc::channel::<String>(8);
    let (ui, leaving) = (UiConn::new(hub.clone(), &tx), UiConn::new(hub.clone(), &tx2));
    let (hub2, s2) = (hub.clone(), s.clone());
    let asked = tokio::spawn(async move { hub2.ui_request(&s2, params(&s2, None)).await.unwrap() });
    let line: serde_json::Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
    assert_eq!(line["method"], "ui.requested");
    let q: UiRequested = serde_json::from_value(line["params"].clone()).unwrap();
    assert_eq!((q.session_id.as_str(), q.kind, &q.open), (s.id.as_str(), UiRequestKind::View, &None));
    let answer = |id: &str| ui.respond(UiRespondParams { request_id: id.into(), answer: UiAnswer::new(UiAnswerStatus::NotShown) });
    answer(&q.request_id).unwrap();
    assert!(matches!(answer(&q.request_id).unwrap_err().kind, Kind::UiRequestNotFound { .. }), "두 번째 답");
    assert!(matches!(answer("모르는 청").unwrap_err().kind, Kind::UiRequestNotFound { .. }));
    drop(leaving);
    let r = asked.await.unwrap();
    assert_eq!((r.attached, r.answers, r.unanswered), (2, vec![UiAnswer::new(UiAnswerStatus::NotShown)], 1));
    assert!(t0.elapsed() < ANSWER_WAIT, "시간 제한까지 기다리지 않는다");
    drop((ui, rx2));
}
