//! 캔버스: 사용자가 시킨 글을 에이전트가 Markdown 파일로 쓰는 자리. 세션의 main 폴더(sub면 그 main 세션의 폴더) 아래
//! [`DIR`]의 `.md` 파일 하나가 캔버스 하나이고, 이름은 그 아래 상대 경로에서 `.md`를 뺀 것이다 (하위 폴더로 나눈다).
//! 같은 폴더의 세션이 같은 캔버스를 쓴다. 파일은 프로젝트의 것이라 세션을 지워도 남는다.
//!
//! porchr는 캔버스 파일을 만들거나 고치지 않는다: 에이전트가 자기 도구(Claude Code의 Write·Edit)로 쓰고, 코어는 그 도구 호출을 보고
//! 다 쓴 뒤에 알리기만 한다 ([`Watch`], 알림 `canvas.written`). 폴더도 만들지 않는다 (`.gitignore`도)

use porchr_proto::{EventBody, ToolCallStatus, ToolKind};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// main 폴더 아래 캔버스 폴더
pub const DIR: &str = ".porchr/canvas";

/// 지켜보는 도구 호출 수 (넘으면 비운다: 끝나지 않고 남은 것)
const PENDING_MAX: usize = 256;

/// main 폴더의 캔버스 폴더
pub fn dir_of(main_cwd: &Path) -> PathBuf {
    main_cwd.join(DIR)
}

/// 다 쓴 캔버스 하나
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    /// 캔버스 폴더 ([`Watch`]를 만들 때 준 그대로)
    pub dir: PathBuf,
    /// 캔버스 이름 (`f-1/계획`)
    pub name: String,
    /// `<dir>/<name>.md`
    pub path: PathBuf,
    pub tool_call_id: String,
}

/// 에이전트 프로세스 하나의 도구 호출을 보고 캔버스를 쓴 것을 찾는다: 고치는 도구(`kind = edit`)의 경로가 캔버스 폴더 아래 `.md`이고
/// 그 도구 호출이 성공으로 끝났을 때. 실패하거나 거절된 것은 아니다
pub struct Watch {
    dir: PathBuf,
    /// 상대 경로를 풀 폴더 (그 프로세스의 작업 폴더)
    cwd: PathBuf,
    /// 끝나기를 기다리는 고치는 도구 호출 id → 그 경로 (`.md`만, 아직 모르면 None: 경로가 뒤 바뀜에 올 수 있다)
    pending: Mutex<HashMap<String, Option<PathBuf>>>,
}

impl Watch {
    pub fn new(dir: PathBuf, cwd: PathBuf) -> Self {
        Self { dir, cwd, pending: Mutex::new(HashMap::new()) }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 에이전트 이벤트 하나를 본다. 그 이벤트로 캔버스 쓰기가 끝났으면 그것
    pub fn see(&self, body: &EventBody) -> Option<Written> {
        let (id, kind, locations, status) = match body {
            EventBody::ToolCall(t) => (&t.tool_call_id, t.kind, Some(&t.locations), t.status),
            EventBody::ToolCallUpdate(u) => (&u.tool_call_id, u.kind, u.locations.as_ref(), u.status),
            _ => return None,
        };
        let mut pending = self.pending.lock().unwrap();
        if kind == Some(ToolKind::Edit) || pending.contains_key(id) {
            if pending.len() >= PENDING_MAX && !pending.contains_key(id) {
                pending.clear();
            }
            let path = locations.and_then(|l| l.iter().map(|l| self.cwd.join(&l.path)).find(|p| is_md(p)));
            let slot = pending.entry(id.clone()).or_default();
            if path.is_some() || locations.is_some_and(|l| !l.is_empty()) {
                *slot = path;
            }
        }
        match status {
            Some(ToolCallStatus::Completed) => {
                let path = pending.remove(id).flatten()?;
                drop(pending);
                let name = name_in(&self.dir, &path)?;
                let path = self.dir.join(format!("{name}.md"));
                Some(Written { dir: self.dir.clone(), name, path, tool_call_id: id.clone() })
            }
            Some(ToolCallStatus::Failed) => {
                pending.remove(id);
                None
            }
            _ => None,
        }
    }
}

/// 캔버스 폴더 아래 캔버스 이름들 (이름순, `max`개까지). 링크로 이어진 폴더는 따라가지 않는다
pub fn list(dir: &Path, max: usize) -> Vec<String> {
    let mut out = vec![];
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let (path, kind) = (e.path(), e.file_type());
            if kind.is_ok_and(|k| k.is_dir()) {
                dirs.push(path);
            } else if let Some(name) = Some(&path).filter(|p| is_md(p)).and_then(|p| name_in(dir, p)) {
                out.push(name);
            }
        }
    }
    out.sort();
    out.truncate(max);
    out
}

fn is_md(p: &Path) -> bool {
    p.extension().is_some_and(|e| e == "md")
}

/// `path`가 캔버스 폴더 `dir` 아래 `.md`면 그 캔버스 이름. 둘 다 실제 경로로 풀어 맞댄다 (symlink로 들어간 폴더, 캔버스 밖을 가리키는 링크)
pub fn name_in(dir: &Path, path: &Path) -> Option<String> {
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let rel = real(path).strip_prefix(real(dir)).ok()?.to_path_buf();
    if !is_md(&rel) {
        return None;
    }
    let parts: Vec<String> = rel.with_extension("").components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    (!parts.is_empty() && parts.iter().all(|p| !p.is_empty() && p != "..")).then(|| parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use porchr_proto::{ToolCall, ToolCallLocation, ToolCallUpdate};

    fn call(id: &str, kind: ToolKind, path: &str) -> EventBody {
        EventBody::ToolCall(ToolCall {
            tool_call_id: id.into(),
            title: "Write".into(),
            name: Some("Write".into()),
            kind: Some(kind),
            status: Some(ToolCallStatus::Pending),
            content: vec![],
            locations: vec![ToolCallLocation { path: path.into(), line: None }],
            raw_input: None,
            raw_output: None,
            meta: None,
        })
    }

    fn done(id: &str, status: ToolCallStatus) -> EventBody {
        EventBody::ToolCallUpdate(ToolCallUpdate { tool_call_id: id.into(), status: Some(status), ..Default::default() })
    }

    #[test]
    fn a_finished_edit_under_the_canvas_folder_is_a_written_canvas() {
        let t = crate::testdir::TestDirs::new("porchr-canvas-test");
        let main = t.dir();
        let dir = dir_of(&main);
        std::fs::create_dir_all(dir.join("f-1")).unwrap();
        std::fs::write(dir.join("f-1/계획.md"), "x").unwrap();
        std::fs::write(dir.join("x.txt"), "x").unwrap();
        std::fs::write(main.join("notes.md"), "x").unwrap();
        assert_eq!((list(&dir, 9), list(&main.join("없음"), 9)), (vec!["f-1/계획".to_string()], vec![]));
        let w = Watch::new(dir.clone(), main.clone());
        // 상대 경로는 작업 폴더에서 푼다. 끝나기 전에는 알리지 않는다
        assert_eq!(w.see(&call("t1", ToolKind::Edit, ".porchr/canvas/f-1/계획.md")), None);
        assert_eq!(
            w.see(&done("t1", ToolCallStatus::Completed)),
            Some(Written { dir: dir.clone(), name: "f-1/계획".into(), path: dir.join("f-1/계획.md"), tool_call_id: "t1".into() })
        );
        assert_eq!(w.see(&done("t1", ToolCallStatus::Completed)), None, "한 번만");
        // 캔버스 밖, md가 아닌 것, 읽기 도구, 실패한 것
        for (id, kind, path) in [("t2", ToolKind::Edit, main.join("notes.md")), ("t3", ToolKind::Edit, dir.join("x.txt")), ("t4", ToolKind::Read, dir.join("f-1/계획.md"))] {
            w.see(&call(id, kind, path.to_str().unwrap()));
            assert_eq!(w.see(&done(id, ToolCallStatus::Completed)), None, "{id}");
        }
        w.see(&call("t5", ToolKind::Edit, dir.join("f-1/계획.md").to_str().unwrap()));
        assert_eq!(w.see(&done("t5", ToolCallStatus::Failed)), None);
        assert_eq!(w.see(&done("t5", ToolCallStatus::Completed)), None, "실패로 끝난 것은 잊는다");
        // 경로가 뒤에 온 도구 호출 바뀜에 있어도
        let EventBody::ToolCall(mut c) = call("t6", ToolKind::Edit, "") else { unreachable!() };
        c.locations.clear();
        w.see(&EventBody::ToolCall(c));
        let upd = ToolCallUpdate { tool_call_id: "t6".into(), locations: Some(vec![ToolCallLocation { path: dir.join("f-1/계획.md").to_string_lossy().into(), line: None }]), status: Some(ToolCallStatus::Completed), ..Default::default() };
        assert_eq!(w.see(&EventBody::ToolCallUpdate(upd)).map(|w| w.name), Some("f-1/계획".into()));
    }

    #[test]
    fn names_are_resolved_through_links() {
        let t = crate::testdir::TestDirs::new("porchr-canvas-test");
        let root = t.dir();
        let real = root.join("real");
        let dir = dir_of(&real);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.md"), "x").unwrap();
        std::fs::write(root.join("outside.md"), "x").unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        // 같은 폴더를 다른 경로(symlink)로 써도 캔버스다
        assert_eq!(name_in(&dir, &link.join(DIR).join("a.md")).as_deref(), Some("a"));
        // 캔버스 폴더 안의 링크가 밖을 가리키면 캔버스가 아니다
        std::os::unix::fs::symlink(root.join("outside.md"), dir.join("out.md")).unwrap();
        assert_eq!(name_in(&dir, &dir.join("out.md")), None);
        assert_eq!(name_in(&dir, &dir.join("../a.md")), None);
    }
}
