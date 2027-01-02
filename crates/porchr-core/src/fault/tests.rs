use super::*;
use porchr_proto::Lang;
use std::collections::BTreeMap;

fn s() -> String {
    "x".into()
}

fn io_error() -> anyhow::Error {
    anyhow::Error::new(std::io::Error::from_raw_os_error(28)).context("세션 폴더에 쓰지 못했다")
}

/// 모든 종류 하나씩
fn samples() -> Vec<Kind> {
    use Kind::*;
    let inner = || Box::new(Fault::from(SessionNotFound { key: s() }));
    vec![
        SessionNotFound { key: s() },
        SessionNotFoundShort { key: s() },
        SessionAmbiguous { key: s() },
        AlreadyDeleted { id: s() },
        Deleting { id: s() },
        Busy,
        NotInTurn { state: s() },
        NoProcess,
        ExitedAtOnce,
        UnknownAgent { name: s(), agents: s() },
        UnknownMode { mode: s(), modes: s() },
        SubModeFixed { mode: Some(s()) },
        CwdNotDir { path: s() },
        CwdNotAbsolute { path: s() },
        CreateFailed(Cause::io(&io_error())),
        ParentNotFound(inner()),
        ParentDeleting { id: s() },
        ParentGone { id: s() },
        ParentIsSub { id: s(), main: s() },
        SubCwdOutside { cwd: s(), parent: s() },
        BadConfig { error: s(), path: s() },
        SetupAnswerBad { error: s() },
        BadSetupChoice { choice: s() },
        BadSetupKeymap { name: s() },
        SetupWriteFailed { error: s() },
        SpecNothing,
        SpecEmpty { field: s() },
        SpecBadEffort { effort: s(), agent: s(), levels: s() },
        SpecEffortNotForModel { model: s(), effort: s(), levels: s() },
        SpecRefused { unsupported: false, why: s() },
        AgentNoAnswer { what: s() },
        AgentUnsupported { agent: s(), what: s() },
        ModeNoCycle { agent: s() },
        ModeRefused { why: s() },
        PermissionNotPending { id: s() },
        NoPermissionPending,
        ManyPending { ids: s() },
        QuestionNotPending { id: s() },
        NoQuestionPending,
        ManyQuestions { ids: s() },
        BadAction,
        UnknownOption { id: s() },
        NoOption,
        AnswerRequired { key: s() },
        NoSuchQuestion { key: s() },
        AnswerNotListed { key: s(), value: s() },
        NumberOutOfRange { key: s(), value: s() },
        CountOutOfRange { key: s(), n: 3 },
        AnswerShape { key: s() },
        ImageUnsupportedType { n: 1, mime: s(), types: s() },
        ImageTooBig { n: 1, max_mb: 5 },
        ImageNotBase64 { n: 1, error: s() },
        ImageTypeMismatch { n: 1, mime: s(), found: s() },
        ImagesWriteFailed { error: s() },
        EmptyQuery,
        SearchFailed { error: s() },
        AdoptNotFound { key: s() },
        AdoptAmbiguous { key: s(), list: s() },
        AdoptUnsupported { agent: s() },
        AdoptUnreadable { key: s(), why: s() },
        AdoptDeleting { id: s(), session: s() },
        AdoptLeaving { id: s(), session: s() },
        AdoptCwdGone { id: s(), cwd: s() },
        ForkBusy { id: s() },
        ForkNoConversation { id: s() },
        ForkSourceMissing { id: s() },
        RenameFailed { error: s() },
        ReorderSame { id: s() },
        ReorderOtherGroup { a: s(), b: s() },
        OrderSaveFailed { error: s() },
        FolderReorderSame { cwd: s() },
        FolderNoMain { cwd: s() },
        FolderOrderSaveFailed { error: s() },
        TrashFailed { error: s() },
        TrashNotFound { key: s() },
        TrashAmbiguous { key: s() },
        TrashRestoreTaken { id: s() },
        TrashRestoreFailed { error: s() },
        TrashEmptyWhich,
        MailEmpty,
        MailToSelf,
        InboundRefused,
        RateLimited,
        Duplicate,
        InboxFull,
        MailWriteFailed(Cause::io(&io_error())),
        SubCannotSpawn { id: s(), main: s() },
        SubLimit { n: 4, max: 4 },
        LaunchFailed(inner()),
        FlowNotFound { key: s() },
        HandoffNotFound { id: s() },
        SessionNotInFlow { id: s() },
        FlowEndWhich,
        FlowEndPending { index: 2, name: s() },
        FlowSaveFailed(Cause::any(&io_error())),
        ReportWriteFailed { path: s(), error: s() },
        ReportReadFailed { path: s(), error: s() },
        ReportEmpty { path: s() },
        HandoffSubCannot { id: s(), main: s() },
        HandoffEmptyReport,
        HandoffNotInTurn,
        HandoffBusy { subs: 1, queued: 2 },
        HandoffBackground { tasks: s() },
        HandoffClearedAway { id: s() },
        HandoffAlreadyDone { index: 2, name: s(), id: s() },
        HandoffPending { id: s() },
        HandoffFlowEnded,
        HandoffPastTemplate { n: 3 },
        HandoffPastLimit { index: 10, n: 10 },
        BadParams { error: s() },
        UnknownMethod { method: s() },
        WaitNothing,
        WaitSelf,
        CanvasNotFound { name: s(), dir: s(), list: s() },
        UiRequestNotFound { id: s() },
        Internal { error: s() },
        Recorded { code: code::AGENT_SESSION_OPEN, name: "agent_session_open", text: s() },
    ]
}

#[test]
fn every_kind_has_text_in_both_languages() {
    // 값을 넘기지 않은 %{이름}은 글에 그대로 남는다 (아래 검사가 기대는 것)
    assert!(t!("mail.sub_limit", locale = "en").contains("%{"));
    for k in samples() {
        let f = Fault::from(k);
        for lang in [Lang::En, Lang::Ko] {
            let text = f.text(lang, Lang::Ko);
            assert!(!text.trim().is_empty(), "{lang:?} {f:?}");
            // 번역 파일의 %{이름}에 맞는 값을 넘겼나 (못 넘기면 그대로 남는다)
            assert!(!text.contains("%{"), "{lang:?} {f:?}: {text}");
        }
    }
}

#[test]
fn kind_names_are_unique_and_codes_fixed() {
    // code가 그때마다 다른 종류: 기록 글(code를 받는다), 띄우지 못함(안쪽 까닭의 code·이름), spec 거절(하지 못한다·거절했다)
    let varies = |k: &Kind| matches!(k, Kind::Recorded { .. } | Kind::LaunchFailed(_) | Kind::SpecRefused { .. });
    let mut seen: BTreeMap<&str, i64> = BTreeMap::new();
    let all = samples();
    for k in all.iter().filter(|k| !varies(k)) {
        assert!(seen.insert(k.name(), k.code()).is_none(), "종류 이름이 겹친다: {}", k.name());
    }
    assert_eq!(seen.len(), all.iter().filter(|k| !varies(k)).count());
}

#[test]
fn code_follows_kind() {
    let refused = |unsupported| Fault::from(Kind::SpecRefused { unsupported, why: s() }).code;
    assert_eq!((refused(true), refused(false)), (code::AGENT_UNSUPPORTED, code::AGENT_REFUSED));
    let inner = Fault::recorded(code::AGENT_SESSION_TAKEN, "agent_session_taken", "가졌다".into());
    assert_eq!(Fault::from(Kind::LaunchFailed(Box::new(inner))).code, code::AGENT_SESSION_TAKEN);
    assert_eq!(Fault::from(Kind::Deleting { id: s() }).code, code::SESSION_DELETING);
}

#[test]
fn rpc_carries_code_text_and_kind() {
    let f = Fault::from(Kind::ParentIsSub { id: "a".into(), main: "b".into() });
    let e = f.rpc(Lang::En, Lang::Ko);
    assert_eq!(e.code, code::BAD_PARENT);
    assert_eq!(e.message, f.text(Lang::En, Lang::Ko));
    assert_eq!(e.data, Some(serde_json::json!({ "kind": "parent_is_sub" })));
}

#[test]
fn text_is_the_translation_of_the_same_key() {
    // 옛 자리의 글과 같다: 같은 키, 같은 값
    let f = Fault::from(Kind::SubLimit { n: 4, max: 4 });
    assert_eq!(f.text(Lang::Ko, Lang::Ko), t!("mail.sub_limit", locale = "ko", n = 4, max = 4));
    assert_eq!(f.text(Lang::En, Lang::Ko), t!("mail.sub_limit", locale = "en", n = 4, max = 4));
    assert_ne!(f.text(Lang::Ko, Lang::Ko), f.text(Lang::En, Lang::Ko));
}

#[test]
fn io_cause_gives_only_the_os_error_in_another_language() {
    let c = Cause::io(&io_error());
    let own = Fault::from(Kind::MailWriteFailed(c.clone())).text(Lang::Ko, Lang::Ko);
    assert!(own.contains("세션 폴더에 쓰지 못했다") && own.contains("os error 28"), "{own}");
    let other = Fault::from(Kind::MailWriteFailed(c)).text(Lang::En, Lang::Ko);
    assert!(!other.contains("세션 폴더") && other.contains("os error 28"), "{other}");
    // 늘 사슬 전체
    let any = Fault::from(Kind::FlowSaveFailed(Cause::any(&io_error()))).text(Lang::En, Lang::Ko);
    assert!(any.contains("세션 폴더에 쓰지 못했다"), "{any}");
    // OS 오류가 아니면 다른 언어로는 싣지 않는다
    let plain = Cause::io(&anyhow::anyhow!("글 언어로 만든 문맥"));
    assert!(!Fault::from(Kind::CreateFailed(plain)).text(Lang::En, Lang::Ko).contains("문맥"));
}

#[test]
fn launch_failed_shows_the_inner_text_only_in_its_language() {
    let inner = Fault::recorded(code::AGENT_SESSION_OPEN, "agent_session_open", "터미널에서 열려 있다".into());
    let f = Fault::from(Kind::LaunchFailed(Box::new(inner)));
    assert_eq!(f.text(Lang::Ko, Lang::Ko), "터미널에서 열려 있다");
    let en = f.text(Lang::En, Lang::Ko);
    assert_eq!(en, t!("mail.launch_failed", locale = "en", code = code::AGENT_SESSION_OPEN));
    // 종류는 안쪽 까닭 그대로: 질문으로 와도 우편함으로 와도 같은 까닭은 같은 이름
    assert_eq!(f.rpc(Lang::En, Lang::Ko).data, Some(serde_json::json!({ "kind": "agent_session_open" })));
}

#[test]
fn parent_not_found_wraps_the_inner_text_in_the_same_language() {
    let f = Fault::from(Kind::ParentNotFound(Box::new(Kind::SessionAmbiguous { key: "ab".into() }.into())));
    for lang in [Lang::En, Lang::Ko] {
        let inner = t!("hub.session_ambiguous", locale = lang.code(), key = "ab").into_owned();
        assert_eq!(f.text(lang, Lang::Ko), t!("hub.parent_not_found", locale = lang.code(), error = inner));
    }
    assert_eq!(f.code, code::BAD_PARENT);
}

#[test]
fn internal_and_recorded_texts_are_as_given() {
    assert_eq!(Fault::internal("join error").text(Lang::En, Lang::Ko), "join error");
    let r = Fault::recorded(code::INTERNAL, "spawn_failed", "띄우지 못했다".into());
    assert_eq!(r.text(Lang::En, Lang::Ko), "띄우지 못했다", "기록에 남긴 글 그대로 (다른 언어로 줄 때 감추는 것은 LaunchFailed)");
}

#[test]
fn bad_config_shows_the_read_error_only_in_its_language() {
    let f = Fault::from(Kind::BadConfig { error: "줄 3: 모르는 설정".into(), path: "/c.toml".into() });
    assert_eq!(f.text(Lang::Ko, Lang::Ko), "줄 3: 모르는 설정");
    assert_eq!(f.text(Lang::En, Lang::Ko), t!("hub.config_unreadable", locale = "en", path = "/c.toml"));
}

#[test]
fn sub_mode_fixed_without_a_mode_names_the_first_launch() {
    let f = Fault::from(Kind::SubModeFixed { mode: None });
    for lang in [Lang::En, Lang::Ko] {
        let first = t!("hub.mode_at_first_launch", locale = lang.code()).into_owned();
        assert_eq!(f.text(lang, Lang::Ko), t!("hub.sub_mode_fixed", locale = lang.code(), mode = first));
    }
}
