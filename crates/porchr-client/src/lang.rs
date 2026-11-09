//! 글의 언어 (ADR-0028·0032). 설정 파일 맨 위 `lang = "ko" | "en"` 하나만 보고, 없으면 영어다 (로케일은 보지 않는다).
//! 코어·CLI·porchr-ui가 이 값을 같이 쓴다. 고른 언어는 프로세스 하나에 하나다 (`rust_i18n`의 전역 값).
//! 번역 파일은 crate마다 `locales/*.yml` (`_version: 2`, 키 하나에 en·ko를 같이) 이고 `t!("키")`로 읽는다.
//! Claude에게 가는 글(MCP 안내 글·도구 설명·거절 글)은 번역하지 않고 영어 하나다 (ADR-0028 결정 4)

use std::path::Path;

pub use porchr_proto::Lang;

/// 시험이 언어를 못 박았나 ([`pin`]). 묻기와 바꾸기를 한 잠금 안에서 해서, 다른 스레드의 `set`이 `pin` 사이에 끼지 않는다 (검토 R6)
static PINNED: std::sync::Mutex<bool> = std::sync::Mutex::new(false);

fn pinned() -> std::sync::MutexGuard<'static, bool> {
    PINNED.lock().unwrap_or_else(|e| e.into_inner())
}

/// 이 프로세스의 글 언어를 바꾼다
pub fn set(l: Lang) {
    let pinned = pinned();
    if !*pinned {
        rust_i18n::set_locale(l.code());
    }
}

/// 시험용: 언어를 정하고 그 뒤로는 [`set`]·[`apply`]가 바꾸지 않는다. 시험은 한 프로세스에서 같이 돌고,
/// 코어를 띄우는 시험은 설정 파일(`lang` 없음 → 영어)을 읽는다. 글을 맞대는 시험은 모두 `pin(Lang::Ko)`를 부른다
#[doc(hidden)]
pub fn pin(l: Lang) {
    let mut pinned = pinned();
    rust_i18n::set_locale(l.code());
    *pinned = true;
}

/// 지금 글 언어
pub fn current() -> Lang {
    Lang::parse(&rust_i18n::locale()).unwrap_or_default()
}

/// 설정 값 → 언어. 없으면 영어, 모르는 값이면 영어와 알릴 글 (알릴 글은 영어: 고른 언어를 알 수 없으니)
pub fn from_setting(v: Option<&toml::Value>) -> (Lang, Option<String>) {
    match v {
        None => (Lang::En, None),
        Some(toml::Value::String(s)) => match Lang::parse(s) {
            Some(l) => (l, None),
            None => (Lang::En, Some(t!("lang.unknown", locale = "en", value = format!("{s:?}")).into_owned())),
        },
        Some(other) => (Lang::En, Some(t!("lang.unknown", locale = "en", value = other.to_string()).into_owned())),
    }
}

/// 설정 파일에서 맨 위 `lang`만 읽는다. 파일이 없거나 TOML이 깨졌으면 영어 (깨진 설정은 그 칸을 읽는 쪽이 따로 알린다)
pub fn read(config: &Path) -> (Lang, Option<String>) {
    let Ok(text) = std::fs::read_to_string(config) else { return (Lang::En, None) };
    let Ok(table) = text.parse::<toml::Table>() else { return (Lang::En, None) };
    from_setting(table.get("lang"))
}

/// 설정 파일을 읽어 이 프로세스의 언어로 한다. 알릴 글이 있으면 돌려준다
pub fn apply(config: &Path) -> Option<String> {
    let (l, warn) = read(config);
    set(l);
    warn
}

/// 번역 파일 검사 (각 crate의 시험이 [`i18n_check_tests!`]로 부른다)
#[doc(hidden)]
pub mod check {
    use std::collections::BTreeSet;
    use std::path::Path;

    /// `locales/*.yml`의 맨 위 키 (들여 쓰지 않은 `키:` 줄). 번역 파일은 이 모양만 쓴다:
    /// `키:` 다음 줄에 `  en: "…"`, `  ko: "…"`
    pub fn yaml_keys(dir: &Path) -> Vec<(String, String)> {
        let mut out = vec![];
        let mut files: Vec<_> = std::fs::read_dir(dir).map(|r| r.flatten().map(|e| e.path()).collect()).unwrap_or_default();
        files.sort();
        for f in files.into_iter().filter(|p| p.extension().is_some_and(|e| e == "yml")) {
            let text = std::fs::read_to_string(&f).unwrap_or_default();
            for line in text.lines() {
                if line.starts_with([' ', '#', '\t']) || line.starts_with("_version") || line.trim().is_empty() {
                    continue;
                }
                if let Some(k) = line.strip_suffix(':') {
                    out.push((k.trim_matches('"').to_string(), f.display().to_string()));
                }
            }
        }
        out
    }

    /// 소스에서 `t!("키"`로 쓴 키 (하위 폴더까지)
    pub fn used_keys(src: &Path) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut stack = vec![src.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    let text = std::fs::read_to_string(&p).unwrap_or_default();
                    let mut rest = text.as_str();
                    while let Some(i) = rest.find("t!(\"") {
                        // `format!("`의 끝도 `t!("`이다: 앞 글자가 이름 글자면 `t!`가 아니다
                        let word_before = rest[..i].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_');
                        rest = &rest[i + 4..];
                        match rest.find('"') {
                            Some(end) if !word_before && is_key(&rest[..end]) => {
                                out.insert(rest[..end].to_string());
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        out
    }

    /// 번역 키 모양: 영어 소문자·숫자·`_`·`.`
    pub fn is_key(s: &str) -> bool {
        !s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.')
    }

    /// 글 안의 `%{이름}`들
    pub fn placeholders(s: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut rest = s;
        while let Some(i) = rest.find("%{") {
            rest = &rest[i + 2..];
            if let Some(end) = rest.find('}') {
                out.insert(rest[..end].to_string());
            }
        }
        out
    }
}

/// 번역 파일 시험을 이 crate에 만든다: 모든 키에 en·ko가 다 있고 `%{이름}`이 같다, 소스가 쓰는 키가 다 있다,
/// 쓰지 않는 키가 없다, 같은 키가 두 번 나오지 않는다. 그 crate의 맨 위에 `rust_i18n::i18n!`이 있어야 한다
#[macro_export]
#[allow(clippy::crate_in_macro_def)] // 부른 crate의 번역을 본다
macro_rules! i18n_check_tests {
    () => {
        #[test]
        fn i18n_every_key_has_both_languages() {
            use $crate::lang::{check, Lang};
            let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
            let keys = check::yaml_keys(&root.join("locales"));
            let mut seen = std::collections::BTreeSet::new();
            let mut problems = vec![];
            for (k, file) in &keys {
                if !seen.insert(k.clone()) {
                    problems.push(format!("두 번 나온 키 {k} ({file})"));
                }
                let mut marks = None;
                for l in Lang::ALL {
                    match crate::_rust_i18n_backend_translate(l.code(), k) {
                        None => problems.push(format!("{k}: {} 없음 ({file})", l.code())),
                        Some(v) => {
                            let p = check::placeholders(&v);
                            match &marks {
                                None => marks = Some(p),
                                Some(m) if *m != p => problems.push(format!("{k}: 언어마다 %{{…}}가 다르다 {m:?} {p:?}")),
                                _ => {}
                            }
                        }
                    }
                }
            }
            let used = check::used_keys(&root.join("src"));
            for k in &used {
                if !seen.contains(k) {
                    problems.push(format!("소스가 쓰는데 번역 파일에 없는 키 {k}"));
                }
            }
            for k in &seen {
                if !used.contains(k) {
                    problems.push(format!("쓰지 않는 키 {k}"));
                }
            }
            assert!(problems.is_empty(), "번역 파일 문제:\n{}", problems.join("\n"));
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    crate::i18n_check_tests!();

    #[test]
    fn setting_values() {
        assert_eq!(from_setting(None), (Lang::En, None), "없으면 영어 (ADR-0032)");
        assert_eq!(from_setting(Some(&toml::Value::String("ko".into()))), (Lang::Ko, None));
        assert_eq!(from_setting(Some(&toml::Value::String("en".into()))), (Lang::En, None));
        let (l, w) = from_setting(Some(&toml::Value::String("ko_KR".into())));
        assert_eq!(l, Lang::En);
        assert_eq!(w.as_deref(), Some("lang must be \"ko\" or \"en\": \"ko_KR\" (using en)"));
        let (l, w) = from_setting(Some(&toml::Value::Boolean(true)));
        assert_eq!((l, w.as_deref()), (Lang::En, Some("lang must be \"ko\" or \"en\": true (using en)")));
    }

    #[test]
    fn reads_only_top_level_lang() {
        let dir = std::env::temp_dir().join(format!("porchr-lang-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("config.toml");
        assert_eq!(read(&f), (Lang::En, None), "파일이 없으면 영어");
        std::fs::write(&f, "lang = \"ko\"\n[ui]\ntheme = \"x\"\n").unwrap();
        assert_eq!(read(&f), (Lang::Ko, None));
        std::fs::write(&f, "[ui]\nlang = \"ko\"\n").unwrap();
        assert_eq!(read(&f), (Lang::En, None), "맨 위만 본다");
        std::fs::write(&f, "lang = \"ko\"\n[[[깨진").unwrap();
        assert_eq!(read(&f), (Lang::En, None), "깨진 TOML이면 영어 (그 오류는 칸을 읽는 쪽이 알린다)");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn placeholders_of() {
        assert_eq!(check::placeholders("a %{x} b %{y}%{x}").into_iter().collect::<Vec<_>>(), vec!["x", "y"]);
    }
}
