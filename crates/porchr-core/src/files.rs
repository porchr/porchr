//! 세션 폴더의 파일 후보 (`session.file_suggestions`의 `source: folder`, 로드맵 U-b): 에이전트 프로세스가 없거나 CLI의 답이 비었을 때
//! 코어가 찾는다. 모델 호출도, CLI를 띄우는 일도 없다.
//!
//! - Claude Code의 `@` 후보와 같게: 폴더 기준 상대 경로, 폴더는 끝 `/`, git 폴더면 `.gitignore`를 따른다, 숨은 것·`.git`은 뺀다, [`LIMIT`]개까지
//! - 빈 글이면 폴더 맨 위 항목 (이름순). 아니면 대소문자 없이 경로에 맞춘다: 앞부분 > 가운데 > 띄엄띄엄 (글자가 차례대로 들었다),
//!   같은 단계면 짧은 경로가 먼저, 그다음 이름순
//! - 큰 폴더에서 막히지 않게 [`SCAN_MAX`]개까지만 훑고, 훑은 목록은 [`CACHE_FOR`] 동안 다시 쓴다 (글자를 칠 때마다 묻는다)

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 후보 수 (Claude Code `file_suggestions`와 같다)
pub const LIMIT: usize = 15;
/// 한 번에 훑는 항목 수 상한
pub const SCAN_MAX: usize = 20_000;
/// 훑은 목록을 다시 쓰는 동안
pub const CACHE_FOR: Duration = Duration::from_secs(5);

/// 폴더 아래 항목 (폴더 기준 상대 경로, 폴더는 끝 `/`, 훑은 차례). 폴더 자신은 빼고 [`SCAN_MAX`]개까지
pub fn scan(root: &Path) -> Vec<String> {
    let mut out = vec![];
    // 숨은 것 빼기(.git도 숨은 것이다)·.gitignore는 기본으로 켜져 있다. git 폴더가 아니면 .gitignore를 보지 않는다 (Claude Code와 같다)
    let walk = ignore::WalkBuilder::new(root).sort_by_file_name(|a, b| a.cmp(b)).build();
    for ent in walk.flatten() {
        if out.len() >= SCAN_MAX {
            break;
        }
        let Ok(rel) = ent.path().strip_prefix(root) else { continue };
        if rel.as_os_str().is_empty() {
            continue;
        }
        let mut p = rel.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
        if ent.file_type().is_some_and(|t| t.is_dir()) {
            p.push('/');
        }
        out.push(p);
    }
    out
}

/// 맞는 단계 (작을수록 먼저). 맞지 않으면 None
fn rank(path: &str, q: &str) -> Option<u8> {
    let p = path.to_lowercase();
    if p.starts_with(q) {
        return Some(0);
    }
    if p.contains(q) {
        return Some(1);
    }
    let mut it = p.chars();
    q.chars().all(|c| it.any(|x| x == c)).then_some(2)
}

/// `query`에 맞는 후보 [`LIMIT`]개까지 (모듈 설명의 차례)
pub fn suggest(paths: &[String], query: &str) -> Vec<String> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        let mut top: Vec<&String> = paths.iter().filter(|p| !p.trim_end_matches('/').contains('/')).collect();
        top.sort_by_key(|p| (p.to_lowercase(), (*p).clone()));
        return top.into_iter().take(LIMIT).cloned().collect();
    }
    let mut hits: Vec<(u8, usize, &String)> = paths.iter().filter_map(|p| rank(p, &q).map(|r| (r, p.chars().count(), p))).collect();
    hits.sort();
    hits.into_iter().take(LIMIT).map(|(_, _, p)| p.clone()).collect()
}

/// 훑은 때와 훑은 목록
type Scan = (Instant, Arc<Vec<String>>);

/// 폴더마다 훑은 목록 (짧게 다시 쓴다)
#[derive(Default)]
pub struct FolderCache {
    scans: Mutex<HashMap<PathBuf, Scan>>,
}

impl FolderCache {
    /// 그 폴더의 후보. 훑는 것은 막히는 일이라 따로 도는 작업에서 한다
    pub async fn suggest(&self, root: &Path, query: &str) -> Vec<String> {
        let cached = self.scans.lock().unwrap().get(root).filter(|(at, _)| at.elapsed() < CACHE_FOR).map(|(_, l)| l.clone());
        let list = match cached {
            Some(l) => l,
            None => {
                let dir = root.to_path_buf();
                let l = Arc::new(tokio::task::spawn_blocking(move || scan(&dir)).await.unwrap_or_default());
                let mut g = self.scans.lock().unwrap();
                // 오래된 것은 치운다 (폴더가 많아도 커지지 않게)
                g.retain(|_, (at, _)| at.elapsed() < CACHE_FOR);
                g.insert(root.to_path_buf(), (Instant::now(), l.clone()));
                l
            }
        };
        suggest(&list, query)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_tree() -> PathBuf {
        let root = std::env::temp_dir().join(format!("porchr-files-{}", uuid::Uuid::new_v4().simple()));
        for d in ["src/core", "docs", ".secret", ".git"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        for f in ["src/main.rs", "src/core/mod1.rs", "README.md", "ignored.log", ".secret/key", "docs/Main-guide.md", ".gitignore"] {
            std::fs::write(root.join(f), "x").unwrap();
        }
        std::fs::write(root.join(".gitignore"), "ignored.log\n").unwrap();
        root
    }

    #[test]
    fn scan_follows_gitignore_and_skips_hidden() {
        let root = temp_tree();
        let all = scan(&root);
        assert_eq!(all, ["README.md", "docs/", "docs/Main-guide.md", "src/", "src/core/", "src/core/mod1.rs", "src/main.rs"], "숨은 것·.git·.gitignore에 든 것은 없다");
        // git 폴더가 아니면 .gitignore를 보지 않는다
        std::fs::remove_dir_all(root.join(".git")).unwrap();
        assert!(scan(&root).contains(&"ignored.log".to_string()));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn empty_query_is_the_top_and_others_rank_prefix_middle_scattered() {
        let paths: Vec<String> = ["README.md", "docs/", "docs/Main-guide.md", "src/", "src/core/", "src/core/mod1.rs", "src/main.rs", "mains.txt"]
            .map(String::from)
            .to_vec();
        assert_eq!(suggest(&paths, ""), ["docs/", "mains.txt", "README.md", "src/"], "맨 위 항목만, 대소문자 없이 이름순");
        assert_eq!(suggest(&paths, "MAIN"), ["mains.txt", "src/main.rs", "docs/Main-guide.md"], "앞부분 > 가운데 (같으면 짧은 것)");
        assert_eq!(suggest(&paths, "smr"), ["src/main.rs", "src/core/mod1.rs"], "띄엄띄엄");
        assert!(suggest(&paths, "zz").is_empty());
        let many: Vec<String> = (0..40).map(|i| format!("f{i:02}.rs")).collect();
        assert_eq!(suggest(&many, "f").len(), LIMIT);
    }

    #[tokio::test]
    async fn scans_are_reused_for_a_short_while() {
        let root = temp_tree();
        let cache = FolderCache::default();
        assert_eq!(cache.suggest(&root, "mod1").await, ["src/core/mod1.rs"]);
        std::fs::write(root.join("src/mod2.rs"), "x").unwrap();
        assert!(cache.suggest(&root, "mod2").await.is_empty(), "짧은 동안은 훑은 목록을 다시 쓴다");
        cache.scans.lock().unwrap().values_mut().for_each(|(at, _)| *at -= CACHE_FOR);
        assert_eq!(cache.suggest(&root, "mod2").await, ["src/mod2.rs"], "지나면 다시 훑는다");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
