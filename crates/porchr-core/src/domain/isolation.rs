//! domain 모듈은 파일·잠금·프로세스·tokio·번역 글을 모른다 (ADR-0038 결정 10). 이 파일만 빼고 `src/domain/`의 소스를 읽어
//! 주석을 뗀 코드에 그런 것을 쓰는 말이 있으면 실패한다 (새 파일도 저절로 본다)

/// 쓰면 안 되는 것: 코어의 다른 층(허브·저장·세션·원본·설정·RPC), 비동기·잠금·스레드·파일·프로세스·환경, 번역 글·코어 기록
const BANNED: &[&str] = &[
    "crate::hub",
    "crate::store",
    "crate::session",
    "crate::raw",
    "crate::config",
    "crate::rpc",
    "crate::route",
    "crate::adapter",
    "porchr_client",
    "tokio",
    "std::fs",
    "std::process",
    "std::sync",
    "std::thread",
    "std::io",
    "std::env",
    "std::net",
    "std::time",
    "Mutex",
    "t!(",
    "plog!(",
];

/// `word`가 낱말로 든다 (앞 글자가 이름 글자가 아니다: `assert!(`는 `t!(`가 아니다)
fn has_word(code: &str, word: &str) -> bool {
    code.match_indices(word).any(|(i, _)| !code[..i].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_'))
}

/// 줄 주석(`//`, `///`, `//!`)을 뗀 코드
fn code_only(src: &str) -> String {
    src.lines().map(|l| l.split_once("//").map_or(l, |(code, _)| code)).collect::<Vec<_>>().join("\n")
}

#[test]
fn domain_knows_no_files_locks_processes_or_texts() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/domain");
    let mut seen = 0;
    for ent in std::fs::read_dir(&dir).unwrap().flatten() {
        let path = ent.path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !name.ends_with(".rs") || name == "isolation.rs" {
            continue;
        }
        seen += 1;
        let code = code_only(&std::fs::read_to_string(&path).unwrap());
        for word in BANNED {
            assert!(!has_word(&code, word), "src/domain/{name}이 `{word}`를 쓴다: domain은 파일·잠금·프로세스·tokio·번역 글을 모른다 (ADR-0038 결정 10)");
        }
    }
    assert!(seen >= 4, "mod·pair·claim·gate를 읽었다: {seen}");
}

#[test]
fn words_are_whole_words() {
    assert!(has_word("let x = t!(\"a\");", "t!("));
    assert!(!has_word("assert!(a);", "t!("));
    assert!(has_word("use tokio::sync;", "tokio"));
    assert!(!has_word("my_tokio", "tokio"));
}

#[test]
fn comments_are_not_code() {
    assert_eq!(code_only("let a = 1; // tokio\n/// std::fs\nfn f() {}"), "let a = 1; \n\nfn f() {}");
}
