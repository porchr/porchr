//! domain 모듈은 파일·잠금·프로세스·tokio·시계·번역 글을 모른다. 이 파일만 빼고 `src/domain/`의 소스(하위 폴더까지)를 읽어
//! 주석을 뗀 코드에 그런 것을 쓰는 말이 있으면 실패한다 (새 파일도 저절로 본다). 문자열 안의 `//`도 주석으로 보고 뗀다: domain 코드에
//! `//`가 든 문자열을 두지 않는다

/// 쓰면 안 되는 것: 코어의 다른 층(허브·저장·세션·원본·설정·RPC, 파일·잠금을 가진 기능 모듈), 비동기·잠금·스레드·파일·프로세스·
/// 환경·시계(경로의 파일 읽기 메서드 포함), 번역 글·코어 기록
const BANNED: &[&str] = &[
    "crate::hub",
    "crate::store",
    "crate::session",
    "crate::raw",
    "crate::config",
    "crate::rpc",
    "crate::route",
    "crate::adapter",
    "crate::log",
    "crate::flow",
    "crate::inbox",
    "crate::index",
    "crate::mcp",
    "crate::spec",
    "crate::setup",
    "crate::usage",
    "crate::agents",
    "crate::images",
    "crate::files",
    "crate::search",
    "crate::commands",
    "crate::canvas",
    "porchr_client",
    "tokio",
    "parking_lot",
    "rusqlite",
    "std::fs",
    "std::process",
    "std::sync",
    "core::sync",
    "std::thread",
    "std::io",
    "std::env",
    "std::net",
    "std::time",
    "Mutex",
    "now_ms",
    ".exists(",
    ".is_file(",
    ".is_dir(",
    ".metadata(",
    ".canonicalize(",
    ".read_dir(",
    "t!(",
    "plog!(",
];

/// `dir` 아래 `.rs` 파일 (하위 폴더까지)
fn sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    for ent in std::fs::read_dir(dir).unwrap().flatten() {
        let path = ent.path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// `word`가 낱말로 든다: 이름 글자로 시작하는 말은 앞 글자가 이름 글자가 아니어야 한다 (`assert!(`는 `t!(`가 아니다). `.`으로 시작하는
/// 메서드(`.exists(`)는 어디서든 (`path.exists(`)
fn has_word(code: &str, word: &str) -> bool {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let starts_ident = word.chars().next().is_some_and(ident);
    code.match_indices(word).any(|(i, _)| !starts_ident || !code[..i].chars().next_back().is_some_and(ident))
}

/// 줄 주석(`//`, `///`, `//!`)을 뗀 코드
fn code_only(src: &str) -> String {
    src.lines().map(|l| l.split_once("//").map_or(l, |(code, _)| code)).collect::<Vec<_>>().join("\n")
}

#[test]
fn domain_knows_no_files_locks_processes_or_texts() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/domain");
    let mut files = vec![];
    sources(&dir, &mut files);
    let mut seen = 0;
    for path in files {
        let name = path.strip_prefix(&dir).unwrap().to_string_lossy().into_owned();
        if name == "isolation.rs" {
            continue;
        }
        seen += 1;
        let code = code_only(&std::fs::read_to_string(&path).unwrap());
        for word in BANNED {
            assert!(!has_word(&code, word), "src/domain/{name}이 `{word}`를 쓴다: domain은 파일·잠금·프로세스·tokio·번역 글을 모른다");
        }
    }
    assert!(seen >= 8, "mod·pair·claim·gate·state·sub·clear·delete를 읽었다: {seen}");
}

#[test]
fn words_are_whole_words() {
    assert!(has_word("let x = t!(\"a\");", "t!("));
    assert!(!has_word("assert!(a);", "t!("));
    assert!(has_word("use tokio::sync;", "tokio"));
    assert!(!has_word("my_tokio", "tokio"));
    assert!(has_word("p.exists()", ".exists("));
    assert!(has_word("dir.read_dir()", ".read_dir("));
}

#[test]
fn comments_are_not_code() {
    assert_eq!(code_only("let a = 1; // tokio\n/// std::fs\nfn f() {}"), "let a = 1; \n\nfn f() {}");
}
