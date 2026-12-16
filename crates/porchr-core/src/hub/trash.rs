//! 휴지통 (porchr#60): 목록·크기, 되살리기(코어를 켠 채로), 비우기. 지우기([`super::delete`])가 세션 폴더를 상태 폴더의 `trash/`로 옮기고
//! `deleted.json`(세션 id·지운 때·옛 자리)을 남긴다. 파일을 읽고 지우는 일은 블로킹이라 RPC 서버가 async 스레드 밖에서 부른다.
//! Claude Code 자신의 기록은 지울 때처럼 건드리지 않는다

use super::Hub;
use crate::fault::{Fault, Kind};
use crate::session::{Session, SessionChange};
use crate::store::{self, SESSION_FORMAT};
use porchr_proto::rpc::{TrashEmptyFailed, TrashEmptyParams, TrashEmptyResult, TrashEntry, TrashListResult, TrashRestoreResult};
use std::path::{Path, PathBuf};

/// 지울 때 남기는 쪽지 (`Session::move_to_trash`). 되살릴 때 지운다
const NOTE: &str = "deleted.json";

/// 폴더 크기 (바이트): 파일 크기의 합, 심볼릭 링크는 따라가지 않는다
fn dir_size(dir: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    rd.flatten()
        .map(|e| match e.path().symlink_metadata() {
            Ok(m) if m.is_dir() => dir_size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

/// 휴지통 항목 하나를 읽는다. 세션 기록을 읽지 못해도 폴더 이름·크기로 낸다
fn read_entry(dir: &Path) -> TrashEntry {
    let entry = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let meta = store::read_meta(dir).ok();
    let note: Option<serde_json::Value> = std::fs::read_to_string(dir.join(NOTE)).ok().and_then(|t| serde_json::from_str(&t).ok());
    let note_id = note.as_ref().and_then(|n| n.get("sessionId")).and_then(|v| v.as_str()).map(String::from);
    let session_id = meta.as_ref().map(|m| m.session_id.clone()).or(note_id).unwrap_or_else(|| entry.clone());
    TrashEntry {
        session_id,
        // 세션 목록의 이름과 같은 규칙: 사용자가 정한 이름 > 자동 이름 (에이전트 CLI 제목)
        title: meta.as_ref().and_then(|m| m.user_title.clone().or_else(|| m.title.clone())).filter(|t| !t.is_empty()),
        cwd: meta.as_ref().map(|m| m.cwd.to_string_lossy().into_owned()),
        agent: meta.as_ref().map(|m| m.agent.clone()),
        parent_session_id: meta.as_ref().and_then(|m| m.parent_session_id.clone()),
        deleted_ts: note.as_ref().and_then(|n| n.get("deletedTs")).and_then(|v| v.as_u64()),
        bytes: dir_size(dir),
        entry,
    }
}

impl Hub {
    fn trash_dirs(&self) -> Vec<PathBuf> {
        let Ok(rd) = std::fs::read_dir(self.paths.trash_dir()) else { return vec![] };
        rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()
    }

    /// `trash.list`: 지운 때 최근 것부터 (모르면 맨 뒤, 같으면 폴더 이름순)
    pub fn trash_list(&self) -> TrashListResult {
        let mut entries: Vec<TrashEntry> = self.trash_dirs().iter().map(|d| read_entry(d)).collect();
        entries.sort_by(|a, b| b.deleted_ts.cmp(&a.deleted_ts).then_with(|| a.entry.cmp(&b.entry)));
        let total_bytes = entries.iter().map(|e| e.bytes).sum();
        TrashListResult { entries, total_bytes }
    }

    /// 휴지통 항목을 찾는다: 폴더 이름 그대로, 아니면 겹치지 않는 앞부분 (4글자 이상). 경로 글자(`/`, `.`로 시작)는 받지 않는다
    fn trash_find(&self, key: &str) -> Result<PathBuf, Fault> {
        let key = key.trim();
        if key.is_empty() || key.starts_with('.') || key.contains('/') {
            return Err(Kind::TrashNotFound { key: key.into() }.into());
        }
        let dirs = self.trash_dirs();
        let name = |p: &PathBuf| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if let Some(d) = dirs.iter().find(|d| name(d) == key) {
            return Ok(d.clone());
        }
        let hits: Vec<&PathBuf> = if key.chars().count() >= 4 { dirs.iter().filter(|d| name(d).starts_with(key)).collect() } else { vec![] };
        match hits.as_slice() {
            [one] => Ok((*one).clone()),
            [] => Err(Kind::TrashNotFound { key: key.into() }.into()),
            _ => Err(Kind::TrashAmbiguous { key: key.into() }.into()),
        }
    }

    /// `trash.restore`: 세션 폴더를 `sessions/<세션 id>`로 옮기고 목록에 넣는다. 부모가 목록에 없거나 sub거나 지우는 중이면 main으로 올린다.
    /// 휴지통 일은 하나씩 (`Deletion::trash_one`: 비우기와 겹쳐 반쯤 지운 폴더를 옮기지 않게)
    pub fn trash_restore(&self, key: &str) -> Result<TrashRestoreResult, Fault> {
        let _one = self.deletion.trash_one();
        let dir = self.trash_find(key)?;
        let mut meta = match store::read_meta(&dir) {
            Ok(m) if m.format == SESSION_FORMAT => m,
            Ok(m) => return Err(Kind::TrashRestoreFailed { error: t!("hub.trash_format", format = m.format, max = SESSION_FORMAT).into_owned() }.into()),
            Err(e) => return Err(Kind::TrashRestoreFailed { error: format!("{e:#}") }.into()),
        };
        let id = meta.session_id.clone();
        let dest = self.paths.sessions_dir().join(&id);
        // 목록을 보고 옮기기까지 한 잠금 안에서: 같은 세션 id의 다른 항목을 같이 되살리지 않게 (rename은 같은 파일 시스템 안이라 바로 끝난다)
        {
            let sessions = self.sessions.lock().unwrap();
            if sessions.contains_key(&id) || dest.exists() {
                return Err(Kind::TrashRestoreTaken { id }.into());
            }
            std::fs::rename(&dir, &dest).map_err(|e| Fault::from(Kind::TrashRestoreFailed { error: e.to_string() }))?;
        }
        // 지우는 중 표시가 남은 기록(옮긴 뒤 지우지 못했다)은 지운다: 되살린 세션을 다음 코어가 다시 지우지 않게
        if meta.deleting {
            meta.deleting = false;
            if let Err(e) = store::write_meta(&dest, &meta) {
                let back = std::fs::rename(&dest, &dir);
                plog!("{}", t!("hub.trash_restore_open_failed", id = id, error = format!("{e:#}"), back = back.is_ok()));
                return Err(Kind::TrashRestoreFailed { error: format!("{e:#}") }.into());
            }
        }
        self.fill_restored(&dest, &mut meta);
        let s = match Session::open(meta, dest.clone(), &self.channels(), self.index.clone()) {
            Ok(s) => s,
            Err(e) => {
                // 열지 못했으면 휴지통으로 되돌린다 (목록에 없는 세션 폴더가 sessions/에 남아 다음 코어가 열지 않게, 쪽지는 그대로)
                let back = std::fs::rename(&dest, &dir);
                plog!("{}", t!("hub.trash_restore_open_failed", id = id, error = format!("{e:#}"), back = back.is_ok()));
                return Err(Kind::TrashRestoreFailed { error: format!("{e:#}") }.into());
            }
        };
        // 부모를 보고 목록에 넣기는 한 잠금 안에서 (지우는 중 표시를 보고 세션을 넣는 일, `hub.rs` 머리 주석). 올리기를 적는 것은 잠금 밖에서
        let promoted_from = {
            let mut sessions = self.sessions.lock().unwrap();
            if sessions.contains_key(&id) {
                // 그사이 같은 세션 id가 다른 길로 들어왔다: 휴지통으로 되돌린다
                drop(sessions);
                let back = std::fs::rename(&dest, &dir);
                plog!("{}", t!("hub.trash_restore_open_failed", id = id, error = "taken", back = back.is_ok()));
                return Err(Kind::TrashRestoreTaken { id }.into());
            }
            let lost = s.parent_id().filter(|p| sessions.get(p).is_none_or(|ps| ps.parent_id().is_some() || ps.deleting()));
            sessions.insert(id.clone(), s.clone());
            lost
        };
        let _ = std::fs::remove_file(dest.join(NOTE));
        if let Some(p) = &promoted_from {
            s.set_parent(None);
            plog!("{}", t!("hub.parent_lost", id = id, parent = p));
        }
        self.tag_flow_sessions();
        self.note_parent_launch_mode(&s);
        let _ = self.log_overlaps();
        if let Err(e) = s.index_search() {
            plog!("{}", t!("hub.search_catch_up_failed", id = id, error = format!("{e:#}")));
        }
        plog!("{}", t!("hub.trash_restored", id = id, path = dest.display()));
        let _ = self.changes_tx.send(SessionChange::Updated(Box::new(s.info())));
        Ok(TrashRestoreResult { session_id: id, promoted_from })
    }

    /// 되살린 세션의 기록을 코어가 뜰 때처럼 채운다 ([`Hub::load`]: 출처·토큰·압축 횟수를 모르던 옛 코어가 지운 세션). 못 채우면 기록만
    fn fill_restored(&self, dir: &Path, meta: &mut store::SessionMeta) {
        if !meta.origins_filled {
            if let Err(e) = store::fill_origins(dir, meta) {
                plog!("{}", t!("hub.origins_fill_failed", id = meta.session_id, error = format!("{e:#}")));
            }
        }
        if !meta.tokens_filled {
            if let Some(a) = self.adapters.get(meta.agent.as_str()) {
                if let Err(e) = crate::tokens::fill(dir, meta, a.as_ref()) {
                    plog!("{}", t!("hub.tokens_fill_failed", id = meta.session_id, error = format!("{e:#}")));
                }
            }
        }
        if !meta.compactions_filled {
            if let Err(e) = crate::compactions::fill(dir, meta) {
                plog!("{}", t!("hub.compactions_fill_failed", id = meta.session_id, error = format!("{e:#}")));
            }
        }
    }

    /// `trash.empty`: 항목 하나(`entry`)나 전부(`all`). 하나를 지우지 못해도 나머지는 지운다
    pub fn trash_empty(&self, p: &TrashEmptyParams) -> Result<TrashEmptyResult, Fault> {
        let _one = self.deletion.trash_one();
        let dirs = match (&p.entry, p.all) {
            (Some(key), false) => vec![self.trash_find(key)?],
            (None, true) => self.trash_dirs(),
            _ => return Err(Kind::TrashEmptyWhich.into()),
        };
        let mut r = TrashEmptyResult::default();
        for d in dirs {
            let entry = d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let bytes = dir_size(&d);
            match std::fs::remove_dir_all(&d) {
                Ok(()) => {
                    r.removed.push(entry);
                    r.bytes += bytes;
                }
                Err(e) => r.failed.push(TrashEmptyFailed { entry, message: e.to_string() }),
            }
        }
        plog!("{}", t!("hub.trash_emptied", n = r.removed.len(), bytes = r.bytes, failed = r.failed.len()));
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_counts_files_below_and_not_symlinked_ones() {
        let dirs = crate::testdir::TestDirs::new("porchr-trash");
        let d = dirs.dir();
        std::fs::create_dir_all(d.join("a/b")).unwrap();
        std::fs::write(d.join("x"), "12345").unwrap();
        std::fs::write(d.join("a/b/y"), "123").unwrap();
        std::os::unix::fs::symlink(d.join("x"), d.join("a/link")).unwrap();
        let link_len = d.join("a/link").symlink_metadata().unwrap().len();
        assert_eq!(dir_size(&d), 8 + link_len, "링크는 따라가지 않고 링크 자신의 크기만");
        let e = read_entry(&d);
        assert_eq!((e.session_id.as_str(), e.cwd.as_deref(), e.deleted_ts), (d.file_name().unwrap().to_str().unwrap(), None, None), "기록이 없으면 폴더 이름");
    }
}
