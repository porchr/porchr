//! 질문에 붙인 그림 (`session.prompt`의 `images`, porchr#30): 받을 수 있나 보고, 세션 폴더 `images/`에 받은 바이트 그대로 쓰고, 기록에
//! 남길 `resource_link`를 만든다. 그림 바이트는 이벤트에 넣지 않는다 (기록은 그 파일을 가리킨다). 에이전트에는 받은 base64 그대로 간다
//! (줄이거나 다시 인코딩하지 않는다)

use crate::hub::rpc_err;
use base64::Engine;
use porchr_proto::rpc::{code, PromptImage, RpcError, PROMPT_IMAGE_MAX_BYTES, PROMPT_IMAGE_TYPES};
use porchr_proto::ResourceLink;
use std::io::Write;
use std::path::{Path, PathBuf};

/// 세션 폴더 안 그림 폴더 이름
pub const DIR: &str = "images";

/// 바이트 머리(파일 형식 표시)로 본 그림 형식 ([`PROMPT_IMAGE_TYPES`] 가운데). 모르는 머리면 없다
pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// 그 형식의 그림 파일 확장자 (세션 폴더 `images/<n>.<확장자>`)
pub fn extension(mime_type: &str) -> Option<&'static str> {
    match mime_type {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        _ => None,
    }
}

/// 받아들인 그림의 바이트 (붙인 차례). 하나라도 받을 수 없으면(형식이 목록 밖, base64가 아니다, 한도 넘음, 바이트 머리가 `mimeType`과
/// 다르다) `INVALID_PARAMS`: 몇째 그림이 왜인지
pub(crate) fn accept(images: &[PromptImage]) -> Result<Vec<Vec<u8>>, RpcError> {
    images.iter().enumerate().map(|(i, img)| accept_one(i + 1, img)).collect()
}

fn accept_one(n: usize, img: &PromptImage) -> Result<Vec<u8>, RpcError> {
    let bad = |msg: std::borrow::Cow<str>| rpc_err(code::INVALID_PARAMS, msg);
    let mime = img.mime_type.as_str();
    if !PROMPT_IMAGE_TYPES.contains(&mime) {
        return Err(bad(t!("images.unsupported_type", n = n, mime = mime, types = PROMPT_IMAGE_TYPES.join(", "))));
    }
    let too_big = || bad(t!("images.too_big", n = n, max = PROMPT_IMAGE_MAX_BYTES / (1024 * 1024)));
    // 푼 바이트가 한도를 넘을 만큼 긴 글은 풀지 않는다 (base64는 3바이트를 4글자로)
    if img.data.len() > PROMPT_IMAGE_MAX_BYTES.div_ceil(3) * 4 {
        return Err(too_big());
    }
    let bytes = base64::engine::general_purpose::STANDARD.decode(&img.data).map_err(|e| bad(t!("images.not_base64", n = n, error = e.to_string())))?;
    if bytes.len() > PROMPT_IMAGE_MAX_BYTES {
        return Err(too_big());
    }
    match sniff(&bytes) {
        Some(found) if found == mime => Ok(bytes),
        found => Err(bad(t!("images.type_mismatch", n = n, mime = mime, found = found.unwrap_or("?")))),
    }
}

/// 받아들인 그림([`accept`])을 세션 폴더 `images/`에 쓴다: `<n>.<확장자>`, `n`은 폴더의 가장 큰 번호 + 1부터 (세션마다 1부터, 질문을 넘어
/// 이어진다). 기록에 남길 `resource_link` (붙인 차례: `uri`는 그 파일의 `file://` 주소, 이름이 없으면 그 질문 안 차례로 `Image #k`).
/// 하나라도 못 쓰면 이번에 쓴 파일을 지우고 오류
pub(crate) fn save(session_dir: &Path, images: &[PromptImage], bytes: &[Vec<u8>]) -> std::io::Result<Vec<ResourceLink>> {
    let dir = std::path::absolute(session_dir.join(DIR))?;
    std::fs::create_dir_all(&dir)?;
    let mut n = next_number(&dir)?;
    let mut written: Vec<PathBuf> = vec![];
    let undo = |written: &[PathBuf]| {
        for w in written {
            let _ = std::fs::remove_file(w);
        }
    };
    let mut links = vec![];
    for (k, (img, b)) in images.iter().zip(bytes).enumerate() {
        let ext = extension(&img.mime_type).expect("받아들인 형식");
        let path = loop {
            let p = dir.join(format!("{n}.{ext}"));
            n += 1;
            // 있는 파일은 덮어쓰지 않는다 (다른 확장자로 같은 번호가 있어도 다음 번호로)
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&p) {
                Ok(mut f) => match f.write_all(b) {
                    Ok(()) => break p,
                    Err(e) => {
                        let _ = std::fs::remove_file(&p);
                        undo(&written);
                        return Err(e);
                    }
                },
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    undo(&written);
                    return Err(e);
                }
            }
        };
        let name = img.name.as_deref().filter(|s| !s.trim().is_empty()).map_or_else(|| format!("Image #{}", k + 1), String::from);
        links.push(ResourceLink { uri: file_uri(&path), name, mime_type: Some(img.mime_type.clone()) });
        written.push(path);
    }
    Ok(links)
}

/// 그림 폴더의 다음 번호: 이름이 `<번호>.<확장자>`인 파일의 가장 큰 번호 + 1 (없으면 1)
fn next_number(dir: &Path) -> std::io::Result<u64> {
    let mut max = 0;
    for e in std::fs::read_dir(dir)? {
        let name = e?.file_name();
        let Some(name) = name.to_str() else { continue };
        if let Some(n) = name.split_once('.').and_then(|(stem, _)| stem.parse::<u64>().ok()) {
            max = max.max(n);
        }
    }
    Ok(max + 1)
}

/// 절대 경로의 `file://` 주소: 경로 바이트 가운데 영문·숫자·`-._~/` 밖은 퍼센트 인코딩 (UTF-8 바이트마다 `%XX`)
pub fn file_uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut s = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDirs;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

    fn b64(b: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(b)
    }

    fn img(data: &[u8], mime: &str, name: Option<&str>) -> PromptImage {
        PromptImage { data: b64(data), mime_type: mime.into(), name: name.map(String::from) }
    }

    #[test]
    fn every_accepted_type_has_a_header_and_an_extension() {
        let heads: [&[u8]; 4] = [PNG, b"\xff\xd8\xff\xe0", b"GIF87a..", b"RIFF\0\0\0\0WEBPVP8 "];
        for (mime, head) in PROMPT_IMAGE_TYPES.iter().zip(heads) {
            assert_eq!(sniff(head), Some(*mime));
            assert!(extension(mime).is_some(), "{mime}");
        }
        assert_eq!(sniff(b"GIF89a"), Some("image/gif"));
        assert_eq!(sniff(b"RIFF\0\0\0\0WAVE"), None, "RIFF라도 WEBP가 아니면");
        assert_eq!(sniff(b"BM"), None);
        assert_eq!(sniff(b""), None);
    }

    #[test]
    fn accepts_only_listed_types_whose_bytes_match_within_the_limit() {
        let ok = accept(&[img(PNG, "image/png", None), img(b"GIF89a\x01", "image/gif", Some("x"))]).unwrap();
        assert_eq!(ok, vec![PNG.to_vec(), b"GIF89a\x01".to_vec()], "받은 바이트 그대로");
        assert!(accept(&[]).unwrap().is_empty());
        let err = |images: &[PromptImage]| {
            let e = accept(images).unwrap_err();
            assert_eq!(e.code, code::INVALID_PARAMS, "{e:?}");
            e.message
        };
        assert!(err(&[img(b"BM\0\0", "image/bmp", None)]).contains("image/bmp"), "목록 밖 형식");
        assert!(err(&[img(PNG, "image/jpeg", None)]).contains("image/jpeg"), "머리가 mimeType과 다르다");
        assert!(err(&[img(b"", "image/png", None)]).contains("image/png"), "빈 바이트");
        let not_b64 = |data: &str| PromptImage { data: data.into(), mime_type: "image/png".into(), name: None };
        err(&[not_b64("%%%%")]);
        err(&[not_b64(&b64(PNG).replace('=', ""))]);
        err(&[not_b64(&format!("{}\n", b64(PNG)))]);
        // 하나라도 받을 수 없으면 전체를: 몇째 그림인지 글에 든다
        assert!(err(&[img(PNG, "image/png", None), not_b64("%%%%")]).contains('2'));
        // 한도: 푼 바이트 PROMPT_IMAGE_MAX_BYTES까지
        let mut big = PNG.to_vec();
        big.resize(PROMPT_IMAGE_MAX_BYTES, 0);
        assert_eq!(accept(&[img(&big, "image/png", None)]).unwrap()[0].len(), PROMPT_IMAGE_MAX_BYTES);
        big.push(0);
        err(&[img(&big, "image/png", None)]);
        // 푸는 것만으로 한도를 넘는 긴 글은 풀어 보지 않는다
        err(&[not_b64(&"A".repeat(PROMPT_IMAGE_MAX_BYTES / 3 * 4 + 8))]);
    }

    #[test]
    fn saves_bytes_as_numbered_files_continuing_from_the_folder() {
        let t = TestDirs::new("porchr-images-test");
        let dir = t.dir().join("세션 폴더");
        let images = [img(PNG, "image/png", None), img(b"\xff\xd8\xff\xe0", "image/jpeg", Some("다른 그림")), img(b"GIF89a", "image/gif", Some(" "))];
        let bytes = accept(&images).unwrap();
        let links = save(&dir, &images, &bytes).unwrap();
        let names: Vec<(&str, Option<&str>)> = links.iter().map(|l| (l.name.as_str(), l.mime_type.as_deref())).collect();
        assert_eq!(names, [("Image #1", Some("image/png")), ("다른 그림", Some("image/jpeg")), ("Image #3", Some("image/gif"))], "이름이 없거나 빈 글이면 그 질문 안 차례로");
        let img_dir = dir.join(DIR);
        for (l, (f, b)) in links.iter().zip([("1.png", PNG), ("2.jpg", b"\xff\xd8\xff\xe0".as_slice()), ("3.gif", b"GIF89a".as_slice())]) {
            assert_eq!(l.uri, file_uri(&img_dir.join(f)));
            assert_eq!(std::fs::read(img_dir.join(f)).unwrap(), b);
        }
        assert!(links[0].uri.starts_with("file:///") && links[0].uri.contains("/%EC%84%B8%EC%85%98%20%ED%8F%B4%EB%8D%94/images/1.png"), "{}", links[0].uri);
        // 다음 질문은 폴더의 가장 큰 번호 다음부터 (모르는 파일은 세지 않는다, 같은 번호의 다른 확장자는 덮어쓰지 않는다)
        std::fs::write(img_dir.join("note.txt"), "x").unwrap();
        std::fs::write(img_dir.join("4.webp"), "x").unwrap();
        let links = save(&dir, &images[..1], &bytes[..1]).unwrap();
        assert!(links[0].uri.ends_with("/images/5.png"), "{}", links[0].uri);
        assert_eq!(links[0].name, "Image #1", "차례는 질문마다");
    }

    #[test]
    fn a_failed_write_leaves_no_files() {
        let t = TestDirs::new("porchr-images-test");
        let dir = t.dir();
        // 그림 폴더 자리에 파일이 있어 쓰지 못한다
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(DIR), "x").unwrap();
        assert!(save(&dir, &[img(PNG, "image/png", None)], &[PNG.to_vec()]).is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[test]
    fn file_uri_percent_encodes_everything_but_unreserved_and_slashes() {
        assert_eq!(file_uri(Path::new("/a b/한/x#1?.png")), "file:///a%20b/%ED%95%9C/x%231%3F.png");
        assert_eq!(file_uri(Path::new("/A-z_0.9~/")), "file:///A-z_0.9~/");
    }

    // ── 질문에 붙이기 (Hub) ────────────────────────

    use crate::adapter::{AgentAdapter, AgentProcess, AgentSink, Answer, Author, ElicitationAnswer, Pending, SpawnSpec};
    use crate::hub::Hub;
    use porchr_proto::{ContentBlock, EventBody, SessionState};
    use std::sync::{Arc, Mutex};

    type Sent = Arc<Mutex<Vec<(String, Vec<PromptImage>)>>>;

    /// 받은 질문(글·그림)을 적는 에이전트. `images`를 끄면 그림 받는 길을 구현하지 않은 어댑터 (기본 구현)
    struct Recorder {
        sent: Sent,
        images: bool,
    }
    struct Proc {
        sent: Sent,
    }
    struct TextOnly {
        sent: Sent,
    }
    macro_rules! quiet_process {
        () => {
            fn respond_permission(&self, _: &Pending, _: &Answer, _: &Author) -> anyhow::Result<Option<String>> {
                Ok(None)
            }
            fn respond_elicitation(&self, _: &Pending, _: &ElicitationAnswer, _: &Author) -> anyhow::Result<Option<String>> {
                Ok(None)
            }
            fn interrupt(&self, _: &Author) -> anyhow::Result<()> {
                Ok(())
            }
            fn close_input(&self) {}
            fn kill(&self) {}
        };
    }
    impl AgentProcess for Proc {
        fn prompt(&self, text: &str, _: &Author) -> anyhow::Result<()> {
            self.sent.lock().unwrap().push((text.into(), vec![]));
            Ok(())
        }
        fn prompt_with_images(&self, text: &str, images: &[PromptImage], _: &Author) -> anyhow::Result<()> {
            self.sent.lock().unwrap().push((text.into(), images.to_vec()));
            Ok(())
        }
        quiet_process!();
    }
    impl AgentProcess for TextOnly {
        fn prompt(&self, text: &str, _: &Author) -> anyhow::Result<()> {
            self.sent.lock().unwrap().push((text.into(), vec![]));
            Ok(())
        }
        quiet_process!();
    }
    impl AgentAdapter for Recorder {
        fn name(&self) -> &'static str {
            "claude"
        }
        fn version(&self) -> &'static str {
            "1"
        }
        fn permission_modes(&self) -> &'static [&'static str] {
            &["manual"]
        }
        fn setup_choices(&self) -> Vec<porchr_proto::PermissionChoice> {
            vec![]
        }
        fn spawn(&self, _: SpawnSpec, _: Arc<dyn AgentSink>) -> anyhow::Result<Box<dyn AgentProcess>> {
            Ok(if self.images { Box::new(Proc { sent: self.sent.clone() }) } else { Box::new(TextOnly { sent: self.sent.clone() }) })
        }
    }

    fn hub(t: &TestDirs, images: bool) -> (Arc<Hub>, Sent, String) {
        let root = t.dir();
        let paths = porchr_client::paths::Paths { socket: root.join("core.sock"), state: root.join("state"), config: root.join("config.toml"), data: root.join("data") };
        std::fs::create_dir_all(root.join("w")).unwrap();
        let sent = Sent::default();
        let hub = Hub::load(paths, vec![Arc::new(Recorder { sent: sent.clone(), images })], Arc::new(crate::index::NoIndex)).unwrap();
        (hub, sent, root.join("w").to_str().unwrap().to_string())
    }

    fn user_chunks(s: &crate::session::Session) -> Vec<ContentBlock> {
        s.read_after(0).unwrap().into_iter().filter_map(|e| if let EventBody::UserMessageChunk(c) = e.body { Some(c.content) } else { None }).collect()
    }

    #[test]
    fn a_prompt_with_images_writes_files_then_records_links_after_the_text() {
        let t = TestDirs::new("porchr-images-test");
        let (hub, sent, cwd) = hub(&t, true);
        let s = hub.create("claude", &cwd, None).unwrap();
        let images = [img(PNG, "image/png", Some("Image #1")), img(b"GIF89a", "image/gif", None)];
        hub.prompt_with_images(&s, "[Image #1] 무엇?".into(), &images, &Author::user(None)).unwrap();
        assert_eq!(sent.lock().unwrap().as_slice(), [("[Image #1] 무엇?".to_string(), images.to_vec())], "에이전트에는 받은 그림 그대로");
        let dir = std::path::absolute(s.dir().join(DIR)).unwrap();
        assert_eq!(
            user_chunks(&s),
            [
                ContentBlock::text("[Image #1] 무엇?"),
                ContentBlock::ResourceLink(ResourceLink { uri: file_uri(&dir.join("1.png")), name: "Image #1".into(), mime_type: Some("image/png".into()) }),
                ContentBlock::ResourceLink(ResourceLink { uri: file_uri(&dir.join("2.gif")), name: "Image #2".into(), mime_type: Some("image/gif".into()) }),
            ]
        );
        assert_eq!(std::fs::read(dir.join("1.png")).unwrap(), PNG);
        assert_eq!(s.state(), SessionState::Running);
        // 그림 없는 질문은 그대로 (글 조각 하나, 그림 폴더는 건드리지 않는다)
        AgentSink::event(&*s, EventBody::TurnEnded(porchr_proto::TurnEnded::new("end_turn", false)));
        hub.prompt(&s, "글만".into(), &Author::user(None)).unwrap();
        assert_eq!(user_chunks(&s).len(), 4);
        assert_eq!(sent.lock().unwrap()[1], ("글만".to_string(), vec![]));
    }

    #[test]
    fn an_unacceptable_image_opens_no_turn_and_leaves_no_file() {
        let t = TestDirs::new("porchr-images-test");
        let (hub, sent, cwd) = hub(&t, true);
        let s = hub.create("claude", &cwd, None).unwrap();
        let images = [img(PNG, "image/png", None), img(PNG, "image/webp", None)];
        let e = hub.prompt_with_images(&s, "둘째가 틀렸다".into(), &images, &Author::user(None)).unwrap_err();
        assert_eq!(e.code, code::INVALID_PARAMS);
        assert!(sent.lock().unwrap().is_empty() && user_chunks(&s).is_empty());
        assert!(!s.dir().join(DIR).exists(), "파일도 폴더도 없다");
        assert_ne!(s.state(), SessionState::Running);
    }

    #[test]
    fn an_adapter_without_images_refuses_a_prompt_with_images() {
        let t = TestDirs::new("porchr-images-test");
        let (hub, sent, cwd) = hub(&t, false);
        let s = hub.create("claude", &cwd, None).unwrap();
        let e = hub.prompt_with_images(&s, "그림".into(), &[img(PNG, "image/png", None)], &Author::user(None)).unwrap_err();
        assert_eq!(e.code, code::INTERNAL);
        assert!(e.message.contains(&*t!("adapter.images_unsupported")), "{}", e.message);
        assert!(sent.lock().unwrap().is_empty());
        assert_eq!(s.state(), SessionState::Idle, "보내지 못했으면 쉼");
        // 그림 없는 질문은 기본 구현이 글로 보낸다
        hub.prompt(&s, "글".into(), &Author::user(None)).unwrap();
        assert_eq!(sent.lock().unwrap().as_slice(), [("글".to_string(), vec![])]);
    }
}
