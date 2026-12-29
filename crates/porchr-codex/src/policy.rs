//! 권한 모드 셋과 Codex의 설정 셋(승인 정책, 누가 승인하나, 샌드박스). Codex에는 이 셋을 묶은 이름이 없다. codex 0.180.0을 가짜 모델 서버에 물려
//! 실제로 돌려 본 것만 적는다.
//!
//! - manual: 샌드박스가 아무 데도 쓰지 못하게 한다. 쓰려면 모델이 샌드박스 밖에서 돌리겠다고 청하고, 그것이 사용자에게 온다. 청하지 않고 쓰면
//!   실패한다. 파일 고치기(`apply_patch`)는 늘 묻는다. 읽기만 하는 명령은 묻지 않는다
//! - auto: 작업 폴더(와 사용자가 `[sandbox_workspace_write]`에 더한 폴더, 임시 폴더)에는 묻지 않고 쓴다. 그 밖은 위와 같다
//! - bypass: 샌드박스도 승인도 없다
//!
//! 넘긴 것은 사용자의 `config.toml`(`approval_policy`·`sandbox_mode`·`approvals_reviewer`·`default_permissions`)을 이긴다. 승인하는 쪽은 늘 넘긴다:
//! 넘기지 않으면 계정에 따라 Codex의 자동 심사가 사용자 대신 답한다. 사용자가 적은 허용 규칙(`rules/`)과 MCP 도구의 `approval_mode`는 그대로 통한다.
//! MCP 도구는 Codex가 도구의 말로 가린다: 읽기만 한다고 하거나, 파괴적이지 않고 바깥에 닿지도 않는다고 하면 어느 모드에서도 묻지 않는다

use serde_json::{json, Value};
use std::path::PathBuf;

/// 샌드박스와 승인을 모두 끄는 모드의 porchr 이름. 화면이 이 이름을 위험한 모드로 보인다
pub const BYPASS: &str = "bypassPermissions";
/// 엄한 것부터
pub const MODES: &[&str] = &["manual", "auto", BYPASS];

/// 이 모드의 승인 정책
fn approval(mode: &str) -> &'static str {
    if mode == BYPASS {
        "never"
    } else {
        "on-request"
    }
}

/// 대화를 열 때의 샌드박스: 설정의 이름과 답의 이름. 새 대화(`thread/start`)는 어느 모드든 읽기만으로 열고 고른 것은 턴마다 싣는다
/// ([`turn_settings`]): 쓸 수 있는 샌드박스로 열면 Codex가 그 폴더를 믿는 폴더로 사용자의 `config.toml`에 적는다. 이어 가기(`thread/resume`)는
/// 적지 않으니 고른 것으로 연다: 목표가 있던 대화는 잇자마자 Codex가 스스로 턴을 여는데, 그 턴은 연 설정으로 돈다
fn open_sandbox(mode: &str, resume: bool) -> (&'static str, &'static str) {
    match mode {
        BYPASS if resume => ("danger-full-access", "dangerFullAccess"),
        "auto" if resume => ("workspace-write", "workspaceWrite"),
        _ => ("read-only", "readOnly"),
    }
}

/// 대화를 여는 요청에 싣는 것
pub fn open_settings(mode: &str, resume: bool) -> Value {
    json!({"approvalPolicy": approval(mode), "approvalsReviewer": "user", "sandbox": open_sandbox(mode, resume).0})
}

/// 턴마다 싣는 것. 그 턴이 띄우는 하위 에이전트도 잇는다. 한 프로세스는 끝까지 한 모드다: 이미 띄운 하위 에이전트는 새 값을 따르지 않는다. `user`는 사용자의 `[sandbox_workspace_write]`
pub fn turn_settings(mode: &str, user: &Value, add_dirs: &[PathBuf]) -> Value {
    let on = |k: &str| user[k].as_bool().unwrap_or(false);
    let sandbox = match mode {
        BYPASS => json!({"type": "dangerFullAccess"}),
        "auto" => {
            let mut roots: Vec<Value> = user["writable_roots"].as_array().cloned().unwrap_or_default();
            roots.extend(add_dirs.iter().map(|d| json!(d)));
            json!({"type": "workspaceWrite", "writableRoots": roots, "networkAccess": on("network_access"),
                "excludeTmpdirEnvVar": on("exclude_tmpdir_env_var"), "excludeSlashTmp": on("exclude_slash_tmp")})
        }
        _ => json!({"type": "readOnly", "networkAccess": false}),
    };
    json!({"approvalPolicy": approval(mode), "approvalsReviewer": "user", "sandboxPolicy": sandbox})
}

/// 연 대화가 알린 설정이 [`open_settings`] 그대로인가. 아니면 그 설정 (관리자가 묶어 둔 정책 등)
pub fn check_open(mode: &str, resume: bool, opened: &Value) -> Result<(), String> {
    let same = opened["approvalPolicy"] == approval(mode) && opened["approvalsReviewer"] == "user" && opened["sandbox"]["type"] == open_sandbox(mode, resume).1;
    same.then_some(()).ok_or_else(|| described(opened))
}

/// 모드를 고르지 않고 연 대화의 모드: Codex가 알린 설정이 셋 가운데 하나와 같으면 그 이름, 아니면 그 설정 그대로
pub fn reported(opened: &Value) -> String {
    let text = |k: &str| opened[k].as_str().unwrap_or_default();
    let sandbox = &opened["sandbox"];
    match (text("approvalPolicy"), text("approvalsReviewer"), sandbox["type"].as_str().unwrap_or_default()) {
        _ if own_profile(opened).is_some() => described(opened),
        ("never", _, "dangerFullAccess") => BYPASS.into(),
        ("on-request", "user", "readOnly") if sandbox["networkAccess"] != true => "manual".into(),
        ("on-request", "user", "workspaceWrite") => "auto".into(),
        _ => described(opened),
    }
}

/// 사용자가 만든 권한 묶음(`[permissions.<이름>]`)의 이름. 그때 `sandbox`는 옛 모양으로 어림한 값이라 믿을 수 없다: 디스크 전체에 쓰는 묶음도
/// `workspaceWrite`로 온다. 내장 묶음의 이름은 `:`로 시작한다
fn own_profile(opened: &Value) -> Option<&str> {
    opened["activePermissionProfile"]["id"].as_str().filter(|id| !id.starts_with(':'))
}

/// `on-request/workspace-write/auto_review`처럼, Codex가 설정 파일에서 쓰는 이름으로. 사용자가 만든 권한 묶음은 `profile:<이름>`
fn described(opened: &Value) -> String {
    // 갈래마다 정하는 정책은 이름이 없다: `{"granular": {…}}`
    let approval = opened["approvalPolicy"].as_str().map(String::from).or_else(|| opened["approvalPolicy"].as_object()?.keys().next().cloned());
    let sandbox = match (own_profile(opened), opened["sandbox"]["type"].as_str().unwrap_or("?")) {
        (Some(id), _) => format!("profile:{id}"),
        (_, "readOnly") => "read-only".into(),
        (_, "workspaceWrite") => "workspace-write".into(),
        (_, "dangerFullAccess") => "danger-full-access".into(),
        (_, other) => other.into(),
    };
    format!("{}/{sandbox}/{}", approval.as_deref().unwrap_or("?"), opened["approvalsReviewer"].as_str().unwrap_or("?"))
}

/// 이 모드([`reported`]의 이름도)로 돌면 샌드박스 밖의 일도 묻지 않고 하나. 사용자가 만든 권한 묶음은 무엇을 허용하는지 모르니 그렇다고 본다
pub fn asks_nothing(mode: &str) -> bool {
    let open = mode.contains("/danger-full-access/") || mode.contains("/profile:");
    mode == BYPASS || (open && !mode.starts_with("untrusted/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_user_always_answers_and_auto_keeps_the_users_folders() {
        let user = json!({"writable_roots": ["/extra"], "network_access": true});
        for mode in MODES {
            let t = turn_settings(mode, &user, &["/main/.porchr/canvas".into()]);
            assert_eq!(t["approvalsReviewer"], "user", "{mode}");
            let new = open_settings(mode, false);
            assert_eq!((&new["sandbox"], &new["approvalPolicy"]), (&json!("read-only"), &t["approvalPolicy"]), "{mode}");
        }
        assert_eq!(turn_settings("auto", &user, &["/main/.porchr/canvas".into()])["sandboxPolicy"],
            json!({"type": "workspaceWrite", "writableRoots": ["/extra", "/main/.porchr/canvas"], "networkAccess": true, "excludeTmpdirEnvVar": false, "excludeSlashTmp": false}));
        assert_eq!(turn_settings("manual", &user, &["/x".into()])["sandboxPolicy"], json!({"type": "readOnly", "networkAccess": false}), "manual은 사용자의 폴더에도 쓰지 않는다");
        assert_eq!(turn_settings("auto", &Value::Null, &[])["sandboxPolicy"]["writableRoots"], json!([]));
    }

    #[test]
    fn settings_have_a_name_only_when_they_are_the_same() {
        let o = |a: Value, r: &str, s: &str| json!({"approvalPolicy": a, "approvalsReviewer": r, "sandbox": {"type": s}});
        let cases = [
            (o(json!("on-request"), "user", "readOnly"), "manual", false),
            (o(json!("on-request"), "user", "workspaceWrite"), "auto", false),
            (o(json!("never"), "user", "dangerFullAccess"), BYPASS, true),
            (o(json!("on-request"), "user", "dangerFullAccess"), "on-request/danger-full-access/user", true),
            (o(json!("untrusted"), "user", "dangerFullAccess"), "untrusted/danger-full-access/user", false),
            (o(json!("on-request"), "auto_review", "readOnly"), "on-request/read-only/auto_review", false),
            (o(json!({"granular": {"rules": true}}), "user", "readOnly"), "granular/read-only/user", false),
            (json!({"approvalPolicy": "on-request", "approvalsReviewer": "user", "sandbox": {"type": "readOnly", "networkAccess": true}}), "on-request/read-only/user", false),
            // 디스크 전체에 쓰는 묶음: sandbox만 보면 auto다
            (json!({"approvalPolicy": "on-request", "approvalsReviewer": "user", "sandbox": {"type": "workspaceWrite"}, "activePermissionProfile": {"id": "wide"}}), "on-request/profile:wide/user", true),
            (json!({"approvalPolicy": "on-request", "approvalsReviewer": "user", "sandbox": {"type": "readOnly"}, "activePermissionProfile": {"id": ":read-only"}}), "manual", false),
        ];
        for (opened, name, free) in cases {
            assert_eq!((reported(&opened).as_str(), asks_nothing(&reported(&opened))), (name, free));
        }
        assert_eq!(check_open("manual", false, &o(json!("on-request"), "user", "readOnly")), Ok(()));
        assert_eq!(check_open("auto", false, &o(json!("on-request"), "user", "readOnly")), Ok(()), "새 대화는 auto도 읽기만으로 연다");
        assert_eq!(check_open("auto", true, &o(json!("on-request"), "user", "workspaceWrite")), Ok(()));
        assert_eq!(check_open(BYPASS, true, &o(json!("never"), "user", "dangerFullAccess")), Ok(()));
        assert!(check_open("manual", true, &o(json!("on-request"), "user", "workspaceWrite")).is_err());
        for loose in [o(json!("never"), "user", "readOnly"), o(json!("on-request"), "auto_review", "readOnly"), o(json!("on-request"), "user", "workspaceWrite")] {
            assert!(check_open("manual", false, &loose).is_err(), "{loose}");
        }
    }
}
