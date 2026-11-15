//! 슬래시 명령 목록 기억 (비공개 설계 기록 `ui-overhaul.md` 17장 1번, 사용자 결정 2026-11-04).
//!
//! 새 세션은 첫 질문을 보낼 때 에이전트 프로세스를 띄운다. 그래서 첫 질문 전에는 명령 목록이 없다.
//! (에이전트, 폴더)마다 마지막으로 받은 목록을 `<state>/commands.json`에 두고, 새 세션을 만들 때 그 목록을 낸다.
//! 처음 보는 폴더면 그 에이전트의 가장 최근 목록을 낸다. 프로세스가 뜨면 에이전트가 새 목록을 낸다.
//!
//! 다시 만들 수 있는 것이라 읽지 못하면 비우고 시작한다 (ADR-0013의 색인과 같은 대접).

use porchr_proto::AvailableCommand;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// 에이전트마다 기억하는 폴더 수. 넘으면 가장 오래 안 쓴 폴더를 뺀다
const MAX_CWDS: usize = 32;

#[derive(Debug, Default, Serialize, Deserialize)]
struct CacheFile {
    #[serde(default)]
    agents: BTreeMap<String, Vec<Entry>>,
}

/// 폴더 하나의 목록. 에이전트마다 최근 것이 앞이다
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    cwd: PathBuf,
    commands: Vec<AvailableCommand>,
}

pub struct CommandCache {
    /// 없으면 메모리에만 둔다 (시험)
    path: Option<PathBuf>,
    file: Mutex<CacheFile>,
}

impl CommandCache {
    pub fn open(path: PathBuf) -> Self {
        let file = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
                plog!("{}", t!("commands.read_failed", path = path.display(), error = e));
                CacheFile::default()
            }),
            Err(_) => CacheFile::default(),
        };
        Self { path: Some(path), file: Mutex::new(file) }
    }

    pub fn memory() -> Self {
        Self { path: None, file: Mutex::new(CacheFile::default()) }
    }

    /// 그 폴더의 목록, 없으면 그 에이전트의 가장 최근 목록
    pub fn get(&self, agent: &str, cwd: &Path) -> Option<Vec<AvailableCommand>> {
        let g = self.file.lock().unwrap();
        let entries = g.agents.get(agent)?;
        entries.iter().find(|e| e.cwd == cwd).or(entries.first()).map(|e| e.commands.clone())
    }

    /// 에이전트가 낸 목록을 기억한다. 빈 목록은 기억하지 않는다. 바뀐 것이 없으면 파일을 쓰지 않는다
    pub fn put(&self, agent: &str, cwd: &Path, commands: &[AvailableCommand]) {
        if commands.is_empty() {
            return;
        }
        let mut g = self.file.lock().unwrap();
        let entries = g.agents.entry(agent.to_string()).or_default();
        if entries.first().is_some_and(|e| e.cwd == cwd && e.commands == commands) {
            return;
        }
        entries.retain(|e| e.cwd != cwd);
        entries.insert(0, Entry { cwd: cwd.to_path_buf(), commands: commands.to_vec() });
        entries.truncate(MAX_CWDS);
        if let Some(path) = &self.path {
            if let Err(e) = write_atomic(path, &serde_json::to_vec(&*g).unwrap_or_default()) {
                plog!("{}", t!("commands.write_failed", path = path.display(), error = format!("{e:#}")));
            }
        }
    }
}

/// 임시 파일에 쓰고 옮긴다 (읽는 쪽이 반쯤 쓴 파일을 보지 않게). `usage.json`도 쓴다
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmds(names: &[&str]) -> Vec<AvailableCommand> {
        names.iter().map(|n| AvailableCommand::named(*n)).collect()
    }

    #[test]
    fn same_cwd_first_then_latest_of_agent() {
        let c = CommandCache::memory();
        assert!(c.get("claude", Path::new("/a")).is_none());
        c.put("claude", Path::new("/a"), &cmds(&["compact", "a-skill"]));
        c.put("claude", Path::new("/b"), &cmds(&["compact", "b-skill"]));
        assert_eq!(c.get("claude", Path::new("/a")).unwrap(), cmds(&["compact", "a-skill"]));
        // 처음 보는 폴더: 가장 최근 목록
        assert_eq!(c.get("claude", Path::new("/c")).unwrap(), cmds(&["compact", "b-skill"]));
        assert!(c.get("grok", Path::new("/a")).is_none());
        c.put("claude", Path::new("/a"), &[]);
        assert_eq!(c.get("claude", Path::new("/a")).unwrap(), cmds(&["compact", "a-skill"]), "빈 목록은 기억하지 않는다");
    }

    #[test]
    fn persists_and_caps_folders() {
        let dir = std::env::temp_dir().join(format!("porchr-commands-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("commands.json");
        {
            let c = CommandCache::open(path.clone());
            for i in 0..(MAX_CWDS + 3) {
                c.put("claude", &PathBuf::from(format!("/p{i}")), &cmds(&["compact"]));
            }
        }
        let c = CommandCache::open(path.clone());
        assert_eq!(c.file.lock().unwrap().agents["claude"].len(), MAX_CWDS);
        assert!(c.get("claude", Path::new("/p0")).is_some(), "없는 폴더는 최근 목록");
        assert_eq!(c.file.lock().unwrap().agents["claude"][0].cwd, PathBuf::from(format!("/p{}", MAX_CWDS + 2)));
        std::fs::write(&path, b"not json").unwrap();
        assert!(CommandCache::open(path).get("claude", Path::new("/p1")).is_none(), "깨진 파일은 비운다");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
