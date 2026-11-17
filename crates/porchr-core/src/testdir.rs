//! 시험 임시 폴더 (시험에서만): 시험이 다 지나면 지우고, 실패하면(패닉 중이면) 남긴다 (실패한 회차를 들여다보게).
//! 돌 때마다 남기면 임시 폴더가 쌓여 디스크를 채운다

use std::cell::RefCell;
use std::path::PathBuf;

/// 한 시험이 만드는 임시 폴더들. [`Self::dir`]마다 새 폴더 자리를 주고, 이것이 사라질 때(시험 끝) 모두 지운다
pub(crate) struct TestDirs {
    prefix: &'static str,
    dirs: RefCell<Vec<PathBuf>>,
}

impl TestDirs {
    /// `prefix`: 폴더 이름 앞머리 (`porchr-session-test` 등, 남았을 때 어느 시험 것인지 알게)
    pub(crate) fn new(prefix: &'static str) -> Self {
        Self { prefix, dirs: RefCell::default() }
    }

    /// 새 폴더 자리 (만들지는 않는다)
    pub(crate) fn dir(&self) -> PathBuf {
        let d = std::env::temp_dir().join(format!("{}-{}", self.prefix, uuid::Uuid::new_v4()));
        self.dirs.borrow_mut().push(d.clone());
        d
    }
}

impl Drop for TestDirs {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        for d in self.dirs.borrow().iter() {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirs_are_removed_when_the_test_passes_and_kept_when_it_panics() {
        let kept = std::thread::spawn(|| {
            let t = TestDirs::new("porchr-testdir-test");
            let d = t.dir();
            std::fs::create_dir_all(d.join("a")).unwrap();
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _moved = t;
                panic!("실패한 시험");
            }));
            assert!(r.is_err());
            d
        })
        .join()
        .unwrap();
        assert!(kept.exists(), "패닉 중이면 남긴다");
        std::fs::remove_dir_all(&kept).unwrap();

        let t = TestDirs::new("porchr-testdir-test");
        let (a, b) = (t.dir(), t.dir());
        std::fs::create_dir_all(a.join("x")).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        drop(t);
        assert!(!a.exists() && !b.exists(), "다 지나면 지운다");
    }
}
