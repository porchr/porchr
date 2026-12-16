//! 입력창 `@` 파일 후보 (`session.file_suggestions`). 모델 호출도, CLI를 띄우는 일도 없다. 기준은 세션 폴더다 (에이전트가 셸에서 `cd`해도).
//!
//! - **세션 폴더 안** ([`suggest`]·[`FolderCache`]): Claude Code의 `@` 후보와 같게 폴더 기준 상대 경로, 폴더는 끝 `/`, git 폴더면
//!   `.gitignore`를 따른다, [`LIMIT`]개까지
//!   - 숨은 것(`.`으로 시작하는 것, `.git`)은 git이 추적해도 뺀다 (Claude Code의 빈 글 후보에는 `.git/`도 든다: 고를 일이 드물다)
//!   - 빈 글이면 폴더 맨 위 항목 (이름순). 아니면 대소문자 없이 경로에 맞춘다: 앞부분 > 가운데 > 띄엄띄엄 (글자가 차례대로 들었다),
//!     같은 단계면 짧은 경로가 먼저, 그다음 이름순. 물은 폴더 자신(`docs/`를 물으면 `docs/`)은 뺀다. 앞 `./`는 뗀다
//!   - 큰 폴더에서 막히지 않게 맨 위부터(넓이 우선) [`SCAN_MAX`]개까지만 훑고, 훑은 목록은 [`CACHE_FOR`] 동안 다시 쓴다 (글자를 칠 때마다
//!     묻는다). 훑기는 한 번에 하나: 캐시가 지난 순간 여러 요청이 와도 한 번만 훑는다
//! - **세션 폴더 밖** ([`level`]·[`list_level`]): `../`(세션 폴더 기준)·`/`·`~/`로 시작하면 그 폴더를 한 단계씩 연다 (루트 전체를 훑는
//!   퍼지 찾기는 하지 않는다). 마지막 `/` 뒤 글로 그 폴더 안 이름을 거른다 (앞부분 > 가운데 > 띄엄띄엄, 다음 이름순). `..`·`~` 하나만이나
//!   끝 조각이 `..`면 그 폴더로 본다 (`../..`는 `../../`). `.gitignore`는 보지 않고, 숨은 것은 거를 글이 `.`으로 시작할 때만
//! - 맞추기는 대소문자 없이, 이름과 친 글을 모두 NFC로 맞춰서 (macOS 파일 이름은 한글이 풀어 쓴 꼴(NFD)일 수 있다). 내는 경로는 이름 그대로

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use unicode_normalization::UnicodeNormalization;

/// 후보 수 (Claude Code `file_suggestions`와 같다)
pub const LIMIT: usize = 15;
/// 한 번에 훑는 항목 수 상한
pub const SCAN_MAX: usize = 20_000;
/// 훑은 목록을 다시 쓰는 동안
pub const CACHE_FOR: Duration = Duration::from_secs(5);
/// 이보다 깊은 곳은 훑지 않는다
const DEPTH_MAX: usize = 64;

/// 폴더 아래 항목 (폴더 기준 상대 경로, 폴더는 끝 `/`). 폴더 자신은 빼고 [`SCAN_MAX`]개까지
pub fn scan(root: &Path) -> Vec<String> {
    scan_up_to(root, SCAN_MAX)
}

/// 맨 위부터 한 깊이씩 (넓이 우선): 큰 하위 폴더가 상한을 먼저 채워 그 뒤의 맨 위 항목이 빠지지 않게. 깊이마다 처음부터 그 깊이까지 다시
/// 훑는다 (`.gitignore`는 위 폴더의 것을 이어 따라야 해서 한 번에 한 폴더씩 읽지 않는다). 그 깊이에 폴더가 없으면 멈춘다.
/// 읽을 수 없는 폴더는 건너뛴다
pub fn scan_up_to(root: &Path, max: usize) -> Vec<String> {
    let mut out = vec![];
    for depth in 1..=DEPTH_MAX {
        let mut dirs_here = false;
        // 숨은 것 빼기(.git도 숨은 것이다)·.gitignore는 기본으로 켜져 있다. git 폴더가 아니면 .gitignore를 보지 않는다 (Claude Code와 같다)
        let walk = ignore::WalkBuilder::new(root).max_depth(Some(depth)).sort_by_file_name(|a, b| a.cmp(b)).build();
        for ent in walk.flatten() {
            if ent.depth() != depth {
                continue;
            }
            if out.len() >= max {
                return out;
            }
            let Ok(rel) = ent.path().strip_prefix(root) else { continue };
            let mut p = rel.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
            if ent.file_type().is_some_and(|t| t.is_dir()) {
                p.push('/');
                dirs_here = true;
            }
            out.push(p);
        }
        if !dirs_here {
            break;
        }
    }
    out
}

/// 맞출 글: NFC로 모아 쓰고 소문자로 (ASCII면 그대로 소문자만: 글자를 칠 때마다 2만 경로를 접는다)
fn fold(s: &str) -> String {
    if s.is_ascii() {
        return s.to_ascii_lowercase();
    }
    s.nfc().collect::<String>().to_lowercase()
}

/// 맞는 단계 (작을수록 먼저). 맞지 않으면 None. `q`는 [`fold`]한 글
fn rank(path: &str, q: &str) -> Option<u8> {
    let p = fold(path);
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
    let q = fold(query.trim());
    if q.is_empty() {
        let mut top: Vec<&String> = paths.iter().filter(|p| !p.trim_end_matches('/').contains('/')).collect();
        top.sort_by_key(|p| (p.to_lowercase(), (*p).clone()));
        return top.into_iter().take(LIMIT).cloned().collect();
    }
    // 물은 폴더 자신은 고를 것이 아니다 (`docs/`를 물으면 그 안의 것)
    let itself = |p: &String| p.ends_with('/') && fold(p) == q;
    let mut hits: Vec<(u8, usize, &String)> =
        paths.iter().filter(|p| !itself(p)).filter_map(|p| rank(p, &q).map(|r| (r, p.chars().count(), p))).collect();
    hits.sort();
    hits.into_iter().take(LIMIT).map(|(_, _, p)| p.clone()).collect()
}

/// 세션 폴더 밖으로 가는 `@` 글 ([`level`])
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Level {
    /// 목록에 보일 앞부분: 물은 글의 마지막 `/`까지 그대로 (`../`, `~/dev/`, `/Users/`)
    pub shown: String,
    /// 그 폴더의 절대 경로 (`..`·`~`를 풀었다, 링크는 풀지 않는다)
    pub dir: PathBuf,
    /// 그 폴더 안 이름을 거를 글 (마지막 `/` 뒤)
    pub partial: String,
}

/// `query`가 `../`·`/`·`~/`로 시작하면 그 폴더 (`..`·`~` 하나만이면 `../`·`~/`). 아니면(세션 폴더 안) 없다. `home`이 없으면 `~/`는 안으로 본다
pub fn level(query: &str, session_dir: &Path, home: Option<&Path>) -> Option<Level> {
    let q = match query {
        ".." => "../",
        "~" => "~/",
        q => q,
    };
    let (base, rest) = if let Some(r) = q.strip_prefix("~/") {
        (home?.to_path_buf(), r)
    } else if let Some(r) = q.strip_prefix('/') {
        (PathBuf::from("/"), r)
    } else if q.starts_with("../") {
        (session_dir.to_path_buf(), q)
    } else {
        return None;
    };
    let cut = rest.rfind('/').map(|i| i + 1).unwrap_or(0);
    let (sub, partial) = rest.split_at(cut);
    let shown = &q[..q.len() - partial.len()];
    // 끝 조각이 `..`면 그 위 폴더 (`../..`를 치면 `/`를 치기 전에도 그 폴더를 연다)
    if partial == ".." {
        return Some(Level { shown: format!("{shown}../"), dir: normalize(&base.join(sub).join("..")), partial: String::new() });
    }
    Some(Level { shown: shown.to_string(), dir: normalize(&base.join(sub)), partial: partial.to_string() })
}

/// 경로의 `.`·`..`를 글자로 푼다 (파일을 보지 않는다: 링크는 그대로). 루트 위로는 가지 않는다
pub fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

/// 폴더 안 이름 가운데 `partial`에 맞는 것 [`LIMIT`]개까지 (이름, 폴더인가): 맞는 단계(앞부분 > 가운데 > 띄엄띄엄) 다음 이름순 (대소문자
/// 없이). 숨은 것은 `partial`이 `.`으로 시작할 때만, 이름이 UTF-8이 아니면 뺀다. 폴더인지는 링크를 따라 본다. 읽을 수 없는 폴더는 빈 목록.
/// 큰 폴더에서 막히지 않게 [`SCAN_MAX`]개까지만 읽는다
pub fn list_level(dir: &Path, partial: &str) -> Vec<(String, bool)> {
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let q = fold(partial);
    let hidden = partial.starts_with('.');
    let mut hits: Vec<(u8, String, String, bool)> = vec![];
    for ent in rd.flatten().take(SCAN_MAX) {
        let Ok(name) = ent.file_name().into_string() else { continue };
        if name.starts_with('.') && !hidden {
            continue;
        }
        let Some(r) = (if q.is_empty() { Some(0) } else { rank(&name, &q) }) else { continue };
        let is_dir = match ent.file_type() {
            Ok(t) if t.is_symlink() => std::fs::metadata(ent.path()).is_ok_and(|m| m.is_dir()),
            Ok(t) => t.is_dir(),
            Err(_) => false,
        };
        hits.push((r, fold(&name), name, is_dir));
    }
    hits.sort();
    hits.into_iter().take(LIMIT).map(|(_, _, n, d)| (n, d)).collect()
}

/// 훑은 때와 훑은 목록
type Scan = (Instant, Arc<Vec<String>>);

/// 폴더마다 훑은 목록 (짧게 다시 쓴다)
#[derive(Default)]
pub struct FolderCache {
    scans: Mutex<HashMap<PathBuf, Scan>>,
    /// 훑기는 한 번에 하나 (기다린 쪽은 그사이 훑은 목록을 쓴다)
    scanning: tokio::sync::Mutex<()>,
    /// 훑은 수 (시험이 본다)
    #[cfg(test)]
    scanned: std::sync::atomic::AtomicUsize,
}

impl FolderCache {
    /// 그 폴더의 후보. 훑는 것은 막히는 일이라 따로 도는 작업에서 한다
    pub async fn suggest(&self, root: &Path, query: &str) -> Vec<String> {
        let list = match self.fresh(root) {
            Some(l) => l,
            None => {
                let _one = self.scanning.lock().await;
                // 기다리는 사이 다른 요청이 훑었으면 그것을 쓴다
                match self.fresh(root) {
                    Some(l) => l,
                    None => {
                        #[cfg(test)]
                        self.scanned.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let dir = root.to_path_buf();
                        let l = Arc::new(tokio::task::spawn_blocking(move || scan(&dir)).await.unwrap_or_default());
                        let mut g = self.scans.lock().unwrap();
                        // 오래된 것은 치운다 (폴더가 많아도 커지지 않게)
                        g.retain(|_, (at, _)| at.elapsed() < CACHE_FOR);
                        g.insert(root.to_path_buf(), (Instant::now(), l.clone()));
                        l
                    }
                }
            }
        };
        suggest(&list, query)
    }

    fn fresh(&self, root: &Path) -> Option<Arc<Vec<String>>> {
        self.scans.lock().unwrap().get(root).filter(|(at, _)| at.elapsed() < CACHE_FOR).map(|(_, l)| l.clone())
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
        assert_eq!(all, ["README.md", "docs/", "src/", "docs/Main-guide.md", "src/core/", "src/main.rs", "src/core/mod1.rs"], "맨 위부터 한 깊이씩, 숨은 것·.git·.gitignore에 든 것은 없다");
        // git 폴더가 아니면 .gitignore를 보지 않는다
        std::fs::remove_dir_all(root.join(".git")).unwrap();
        assert!(scan(&root).contains(&"ignored.log".to_string()));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// 상한은 맨 위부터 채운다 (큰 하위 폴더가 먼저 와도 그 뒤의 맨 위 항목이 빠지지 않는다). 읽을 수 없는 폴더는 건너뛴다
    #[test]
    fn the_cap_fills_from_the_top_and_unreadable_folders_are_skipped() {
        let root = temp_tree();
        std::fs::create_dir_all(root.join("a_big/deep")).unwrap();
        for i in 0..50 {
            std::fs::write(root.join(format!("a_big/f{i:02}.txt")), "x").unwrap();
        }
        let got = scan_up_to(&root, 10);
        assert_eq!(got.len(), 10);
        assert!(got.starts_with(&["README.md", "a_big/", "docs/", "src/"].map(String::from)), "맨 위 항목이 먼저: {got:?}");
        std::fs::create_dir_all(root.join("locked/inner")).unwrap();
        std::fs::write(root.join("locked/secret.txt"), "x").unwrap();
        let mut perm = std::fs::metadata(root.join("locked")).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perm, 0o000);
        std::fs::set_permissions(root.join("locked"), perm.clone()).unwrap();
        let all = scan(&root);
        std::os::unix::fs::PermissionsExt::set_mode(&mut perm, 0o755);
        std::fs::set_permissions(root.join("locked"), perm).unwrap();
        assert!(all.contains(&"locked/".to_string()) && all.contains(&"src/core/mod1.rs".to_string()), "{all:?}");
        assert!(!all.iter().any(|p| p.starts_with("locked/") && p != "locked/"), "읽을 수 없는 폴더 안은 없다: {all:?}");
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
        assert_eq!(suggest(&paths, "docs/"), ["docs/Main-guide.md"], "물은 폴더 자신은 빼고 그 안의 것");
        assert_eq!(suggest(&paths, "DOCS"), ["docs/", "docs/Main-guide.md"], "끝 /가 없으면 그 폴더도 후보");
        let many: Vec<String> = (0..40).map(|i| format!("f{i:02}.rs")).collect();
        assert_eq!(suggest(&many, "f").len(), LIMIT);
    }

    /// 캐시가 지난 순간 여러 요청이 같이 와도 한 번만 훑는다
    #[tokio::test]
    async fn concurrent_requests_scan_once() {
        let root = temp_tree();
        let cache = Arc::new(FolderCache::default());
        let runs: Vec<_> = (0..8).map(|_| (cache.clone(), root.clone())).map(|(c, r)| tokio::spawn(async move { c.suggest(&r, "mod1").await })).collect();
        for r in runs {
            assert_eq!(r.await.unwrap(), ["src/core/mod1.rs"]);
        }
        assert_eq!(cache.scanned.load(std::sync::atomic::Ordering::SeqCst), 1, "여덟 요청에 한 번");
        cache.suggest(&root, "main").await;
        assert_eq!(cache.scanned.load(std::sync::atomic::Ordering::SeqCst), 1, "그 뒤로는 캐시");
        std::fs::remove_dir_all(&root).unwrap();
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

    fn lv(shown: &str, dir: &str, partial: &str) -> Option<Level> {
        Some(Level { shown: shown.into(), dir: dir.into(), partial: partial.into() })
    }

    /// 밖으로 가는 글: `../`는 세션 폴더 기준, `~/`는 집, `/`는 루트. 앞부분은 마지막 `/`까지 물은 그대로, 폴더는 글자로 푼 절대 경로
    #[test]
    fn level_reads_queries_that_leave_the_session_folder() {
        let (s, h) = (Path::new("/w/proj"), Some(Path::new("/Users/me")));
        assert_eq!(level("src/ma", s, h), None);
        assert_eq!(level("./src", s, h), None);
        assert_eq!(level("", s, h), None);
        assert_eq!(level("..", s, h), lv("../", "/w", ""), "..만이면 ../");
        assert_eq!(level("../po", s, h), lv("../", "/w", "po"));
        assert_eq!(level("../../other/sr", s, h), lv("../../other/", "/other", "sr"));
        assert_eq!(level("../../../../x", s, h), lv("../../../../", "/", "x"), "루트 위로는 가지 않는다");
        assert_eq!(level("../..", s, h), lv("../../", "/", ""), "끝 조각이 ..면 그 위 폴더");
        assert_eq!(level("~/dev/..", s, h), lv("~/dev/../", "/Users/me", ""));
        assert_eq!(level("~", s, h), lv("~/", "/Users/me", ""), "~만이면 ~/");
        assert_eq!(level("~/dev/p", s, h), lv("~/dev/", "/Users/me/dev", "p"));
        assert_eq!(level("~/dev/../x/", s, h), lv("~/dev/../x/", "/Users/me/x", ""));
        assert_eq!(level("/", s, h), lv("/", "/", ""));
        assert_eq!(level("/us", s, h), lv("/", "/", "us"));
        assert_eq!(level("/tmp/./a/", s, h), lv("/tmp/./a/", "/tmp/a", ""));
        assert_eq!(level("~/x", s, None), None, "집을 모르면 안으로 본다");
        assert_eq!(level("~other/x", s, h), None, "다른 사람의 집은 모른다");
    }

    /// 한 단계만: 거를 글에 맞는 단계 다음 이름순, 숨은 것은 `.`으로 물을 때만, .gitignore는 보지 않는다, 링크는 따라 폴더인지 본다
    #[test]
    fn list_level_opens_one_folder() {
        let root = temp_tree();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("src"), root.join("lnk")).unwrap();
        let names = |q: &str| list_level(&root, q).into_iter().map(|(n, d)| if d { format!("{n}/") } else { n }).collect::<Vec<_>>();
        assert_eq!(names(""), ["docs/", "ignored.log", "lnk/", "README.md", "src/"]);
        assert_eq!(names("RE"), ["README.md", "ignored.log"], "앞부분 > 가운데, 대소문자 없이");
        assert_eq!(names("."), [".git/", ".gitignore", ".secret/", "ignored.log", "README.md"], "숨은 것은 .으로 물을 때");
        assert_eq!(names("zzz"), Vec::<String>::new());
        assert!(list_level(&root.join("README.md"), "").is_empty(), "폴더가 아니면 빈 목록");
        // macOS가 풀어 쓴 꼴(NFD)로 둔 한글 이름도 모아 쓴 꼴로 친 글에 맞는다 (내는 이름은 그대로)
        let nfd: String = "한글.md".nfd().collect();
        std::fs::write(root.join(&nfd), "x").unwrap();
        assert_eq!(list_level(&root, "한"), [(nfd.clone(), false)]);
        assert_eq!(suggest(&[nfd.clone()], "한글"), [nfd.clone()]);
        let nfd_dir = format!("{nfd}/");
        assert!(suggest(&[nfd_dir.clone()], "한글.md/").is_empty(), "물은 폴더 자신은 풀어 쓴 꼴이어도 뺀다");
        assert!(list_level(&root.join("없다"), "").is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
