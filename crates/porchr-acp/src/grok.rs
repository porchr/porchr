//! Grok (xAI의 Grok Build, `grok agent stdio`). Grok 1.0.116을 실제로 띄워 본 것만 적는다.
//!
//! **권한 모드는 띄울 때의 인자로만 정한다.** ACP로 바꾸는 길도, 지금 모드를 묻는 길도 없다 (`session/new` 답에 `modes`가 없다).
//! - `--permission-mode`는 `~/.grok/config.toml`의 `permission_mode`를 이긴다
//! - Grok은 Claude Code의 설정 파일도 읽는다. `defaultMode: "auto"`면 `default`로 띄워도 분류기가 대신 허용한다: manual이면 auto를 끄는
//!   환경 변수([`AUTO_OFF`])를 같이 넘긴다. **그 변수는 새 대화에서만 듣는다** (1.0.122): 있던 대화를 다시 열면(`session/resume`·`session/load`)
//!   그래도 auto로 돌고, `_meta`의 `autoMode: false`도 듣지 않는다. 그래서 다시 여는 manual은 그 설정이 있으면 띄우지 않고 알린다. `acceptEdits`·`bypassPermissions`는 허용 규칙이 되고 끄는 인자가 없다: 고른 모드를 지키지
//!   못하는 것이면 띄우지 않고 알린다 ([`beaten_by`]). `acceptEdits`는 manual에서 편집을 묻지 않게 하고, `bypassPermissions`는 auto에서도
//!   MCP 도구가 분류기를 거치지 않게 한다 (편집은 auto가 원래 묻지 않고, 셸 명령은 그래도 분류기를 거친다)
//! - 세션 안에서 친 `/always-approve`는 정말 묻지 않게 하는데 알림(`_x.ai/sessions/changed`의 `yolo`)은 그대로다: 머리줄이 거짓이 되므로
//!   보내지 않는다. porchr의 모드 바꾸기가 다시 띄운다
//! - 공유 leader에 붙으면 인자가 닿지 않는다: 늘 `--no-leader`
//!
//! 그 밖: 토큰은 `session/prompt` 답의 `_meta.usage`에 그 턴의 몫으로 온다(표준 `usage`는 없다). 하위 에이전트의 글은 다른 `sessionId`로 온다.
//! 묻지 않는 porchr 도구는 `--allow 'MCPTool(<서버>__<도구>)'`로 넘긴다

use crate::{Flavor, Loose, SubAgent};
use porchr_proto::BackgroundTask;
use porchr_core::adapter::SpawnSpec;
use porchr_core::child::ChildEnv;
use porchr_proto::{AgentModel, AgentWarning, LaunchArgs, ModelTokens, PermissionChoice, TurnEnded, TurnTokens, UsageUpdate};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Claude Code 설정의 auto를 따르지 않게 한다 (manual로 띄울 때). 새 대화에서만 듣는다
const AUTO_OFF: (&str, &str) = ("GROK_AUTO_PERMISSION_MODE", "0");
/// 비용의 단위: 1달러 (실제 턴의 토큰과 공개 가격으로 맞췄다)
const TICKS_PER_USD: f64 = 1e10;
/// 회사가 관리하는 Claude Code 설정 (Grok도 읽는다)
const MANAGED: [&str; 2] = ["/Library/Application Support/ClaudeCode/managed-settings.json", "/etc/claude-code/managed-settings.json"];

pub struct Grok {
    bin: String,
}

impl Grok {
    /// `PORCHR_GROK_BIN`이 있으면 그것 (시험에서 가짜를 쓴다), 없으면 PATH의 `grok`
    pub fn from_env() -> Self {
        Self { bin: std::env::var("PORCHR_GROK_BIN").unwrap_or_else(|_| "grok".into()) }
    }
}

fn group(name: &str, args: impl IntoIterator<Item = String>) -> LaunchArgs {
    LaunchArgs { group: name.into(), args: args.into_iter().collect(), origin: None }
}

impl Flavor for Grok {
    fn name(&self) -> &'static str {
        "grok"
    }

    fn display_name(&self) -> &'static str {
        "Grok"
    }

    fn bin(&self) -> String {
        self.bin.clone()
    }

    /// 전역 인자가 `agent` 앞이어야 한다
    fn args(&self, spec: &SpawnSpec) -> Vec<LaunchArgs> {
        let mut args = vec![];
        if let Some(mode) = &spec.permission_mode {
            let theirs = self.permission_modes().iter().find(|(ours, _)| ours == mode).map_or(mode.as_str(), |(_, theirs)| theirs);
            args.push(LaunchArgs { origin: spec.permission_origin, ..group("permission_mode", ["--permission-mode".into(), theirs.into()]) });
        }
        let rule = |server: &str, tool: &str| ["--allow".to_string(), format!("MCPTool({server}__{tool})")];
        let allowed: Vec<String> = spec.mcp.iter().flat_map(|m| m.allowed_tools.iter().flat_map(|t| rule(&m.name, t))).collect();
        if !allowed.is_empty() {
            args.push(group("allowed_tools", allowed));
        }
        args.push(group("run", ["agent", "--no-leader", "stdio"].map(String::from)));
        args
    }

    fn permission_modes(&self) -> &'static [(&'static str, &'static str)] {
        &[("manual", "default"), ("auto", "auto"), ("bypassPermissions", "bypassPermissions")]
    }

    fn permission_mode_at_launch(&self, _: Option<&str>) -> bool {
        true
    }

    fn setup_choices(&self) -> Vec<PermissionChoice> {
        let choice = |choice: &str, mode: &str, description: String| PermissionChoice { choice: choice.into(), mode: mode.into(), description, agent_warning: None };
        vec![
            choice("manual", "manual", t!("grok.choice_manual").into_owned()),
            choice("auto", "auto", t!("grok.choice_auto").into_owned()),
            PermissionChoice {
                // Grok은 켤 때 따로 경고하지 않는다: 설정 화면과 공식 문서의 글 그대로
                agent_warning: Some(AgentWarning {
                    source: t!("grok.bypass_warning_source").into_owned(),
                    title: "Always approve grants all permissions automatically.".into(),
                    lines: vec!["Skips ordinary permission prompts so tools run without waiting for a click.".into()],
                    url: None,
                }),
                ..choice("bypass", "bypassPermissions", t!("grok.choice_bypass").into_owned())
            },
        ]
    }

    fn effort_levels(&self) -> &'static [&'static str] {
        &["minimal", "low", "medium", "high", "xhigh"]
    }

    /// API 키(있으면 로그인한 계정 대신 그 키로 돈다)와, 코어를 Grok 안에서 띄웠을 때 물려 들어오는 것. `GROK_HOME`은 로그인과 설정의
    /// 자리라 넘긴다
    fn is_blocked_env(&self, key: &str) -> bool {
        key.starts_with("XAI_") || (key.starts_with("GROK_") && key != "GROK_HOME")
    }

    fn env_set(&self, spec: &SpawnSpec) -> Vec<(&'static str, &'static str)> {
        if spec.permission_mode.as_deref() == Some("manual") { vec![AUTO_OFF] } else { vec![] }
    }

    fn check_mode(&self, mode: &str, cwd: &Path, env: &ChildEnv, reopening: bool) -> Result<(), Loose> {
        let (beaten, others) = beaten_by(mode);
        // 다시 여는 대화에서는 auto를 막는 환경 변수([`AUTO_OFF`])가 듣지 않는다
        let auto: &[&str] = if mode == "manual" && reopening { &["auto"] } else { &[] };
        if beaten.is_empty() && auto.is_empty() {
            return Ok(());
        }
        let var = |name: &str| env.vars.iter().find(|(k, _)| k == name).map(|(_, v)| PathBuf::from(v)).filter(|p| !p.as_os_str().is_empty());
        let home = var("HOME").unwrap_or_default();
        let grok_home = var("GROK_HOME").unwrap_or_else(|| home.join(".grok"));
        let find = |modes: &[&str]| claude_default(&home, &grok_home, cwd, &MANAGED.map(PathBuf::from), modes);
        // 새 세션에서도 막히는 것이 먼저다: auto의 안내는 새 세션을 열라고 한다
        let why = match (find(beaten), find(auto)) {
            (Some((path, found)), _) => t!("grok.loosened", path = path.display(), found = found, mode = mode, others = others),
            (None, Some((path, _))) => t!("grok.auto_on_reopen", path = path.display(), mode = mode),
            (None, None) => return Ok(()),
        };
        Err(Loose { why: why.into_owned(), instead: None })
    }

    /// 세션 안에서 권한 모드를 바꾸는 Grok의 명령
    fn mode_command<'a>(&self, text: &'a str) -> Option<&'a str> {
        let word = text.split_whitespace().next()?;
        ["/always-approve", "/yolo", "/auto-review", "/auto"].contains(&word).then_some(word)
    }

    fn option_sets_mode(&self, option_id: &str) -> Option<&'static str> {
        (option_id == "enable-always-approve").then_some("bypassPermissions")
    }

    /// `yolo: false`는 묻는 모드인지 auto인지 알려 주지 않는다
    fn reported_mode(&self, method: &str, params: &Value, session: &str) -> Option<&'static str> {
        if method != "_x.ai/sessions/changed" {
            return None;
        }
        let mine = params["upserted"].as_array()?.iter().find(|s| s["sessionId"] == session)?;
        (mine["yolo"] == true).then_some("bypassPermissions")
    }

    fn child_session(&self, method: &str, params: &Value) -> Option<SubAgent> {
        let u = &params["update"];
        if method != "_x.ai/session_notification" || u["sessionUpdate"] != "subagent_spawned" {
            return None;
        }
        Some(SubAgent { session: u["child_session_id"].as_str()?.into(), title: u["description"].as_str().map(String::from) })
    }

    /// 뒤에서 돌던 하위 에이전트는 [`Self::background_tasks`]의 목록에 없다: 띄움과 끝남으로만 안다
    fn child_ended(&self, method: &str, params: &Value) -> Option<String> {
        let u = &params["update"];
        (method == "_x.ai/session_notification" && u["sessionUpdate"] == "subagent_finished").then(|| u["child_session_id"].as_str().map(String::from))?
    }

    fn background_tasks(&self, method: &str, params: &Value, session: &str) -> Option<Vec<BackgroundTask>> {
        let u = &params["update"];
        if method != "_x.ai/session_notification" || u["sessionUpdate"] != "background_tasks" || params["sessionId"] != session {
            return None;
        }
        let text = |v: &Value| v.as_str().map(String::from);
        let one = |t: &Value| {
            Some(BackgroundTask {
                task_id: text(&t["task_id"])?,
                task_type: text(&t["kind"]).unwrap_or_default(),
                description: text(&t["description"]).or_else(|| text(&t["command"])),
                subagent_type: text(&t["subagent_type"]),
                parent_task_id: None,
                tool_call_id: None,
                progress: None,
            })
        };
        let running = |t: &&Value| t["status"].as_str().is_none_or(|s| s == "running");
        Some(u["tasks"].as_array()?.iter().filter(running).filter_map(one).collect())
    }

    /// 줄에서 꺼내 돌리기 시작한 질문. 사용자의 질문도, 뒤에서 돌던 일이 끝나 Grok이 스스로 넣은 것(`task-completed-…`·`subagent-completed-…`)도 온다
    fn turn_running(&self, method: &str, params: &Value, session: &str) -> Option<Option<String>> {
        (method == "_x.ai/queue/changed" && params["sessionId"] == session).then(|| params["runningPromptId"].as_str().map(String::from))
    }

    fn turn_ended(&self, method: &str, params: &Value, session: &str) -> Option<(String, TurnEnded)> {
        let u = &params["update"];
        if method != "_x.ai/session_notification" || u["sessionUpdate"] != "turn_completed" || params["sessionId"] != session {
            return None;
        }
        let end = match u.get("error").filter(|e| !e.is_null()) {
            Some(e) => TurnEnded { errors: Some(vec![crate::convert::error_text(e)]), ..TurnEnded::new("error", true) },
            None => TurnEnded::new(u["stop_reason"].as_str().unwrap_or("end_turn"), false),
        };
        Some((u["prompt_id"].as_str()?.to_string(), TurnEnded { tokens: tokens_of(&u["usage"]), ..end }))
    }

    /// 진행 신호만 적는다: 여기 없는 것은 대화에 보인다 (재시도 등)
    fn is_signal(&self, method: &str, params: &Value) -> bool {
        const METHODS: [&str; 13] = [
            "_x.ai/session/setup",
            "_x.ai/session/prompt_complete",
            "_x.ai/sessions/changed",
            "_x.ai/queue/changed",
            "_x.ai/models/update",
            "_x.ai/settings/update",
            "_x.ai/announcements/update",
            "_x.ai/mcp/servers_updated",
            "_x.ai/mcp/init_progress",
            "_x.ai/mcp/server_status",
            "_x.ai/mcp_initialized",
            "_x.ai/task_backgrounded",
            "_x.ai/task_completed",
        ];
        const UPDATES: [&str; 14] = [
            "hook_run_started",
            "hook_execution",
            "tool_call_delta_chunk",
            "response_completed",
            "turn_completed",
            "model_changed",
            "pending_interaction",
            "interaction_resolved",
            "session_summary_generated",
            "last_turn_summary",
            "background_tasks",
            "subagent_spawned",
            "subagent_progress",
            "subagent_finished",
        ];
        if METHODS.contains(&method) {
            // 준비되지 못한 MCP 서버는 보인다
            return method != "_x.ai/mcp/server_status" || matches!(params["status"].as_str(), Some("ready" | "connecting" | "starting" | "initializing"));
        }
        let u = &params["update"];
        let kind = u["sessionUpdate"].as_str().unwrap_or_default();
        let hooks_ok = || u["runs"].as_array().is_none_or(|runs| runs.iter().all(|r| r["status"]["status"] == "success"));
        method == "_x.ai/session_notification" && UPDATES.contains(&kind) && (kind != "hook_execution" || hooks_ok())
    }

    /// 스킬을 다시 읽은 답 (`{"result": {"reloaded": 1}}`)이 표준 출력으로 온다
    fn is_own_answer(&self, id: &Value) -> bool {
        id == "skills-reload"
    }

    fn agent_version(&self, initialize: &Value) -> Option<String> {
        initialize["_meta"]["agentVersion"].as_str().map(String::from)
    }

    fn probe_args(&self) -> Option<&'static [&'static str]> {
        Some(&["agent", "--no-leader", "stdio"])
    }

    /// 쓸 수 있는 로그인이 있으면 `defaultAuthMethodId`가 그 이름, 없으면 `null`이다
    fn login(&self, initialize: &Value) -> Option<bool> {
        initialize["_meta"].get("defaultAuthMethodId").map(|m| !m.is_null())
    }

    fn login_args(&self) -> Option<&'static [&'static str]> {
        Some(&["login"])
    }

    fn models(&self, initialize: &Value) -> Vec<AgentModel> {
        let text = |v: &Value| v.as_str().map(String::from);
        let one = |m: &Value| {
            let about = &m["_meta"];
            Some(AgentModel {
                value: text(&m["modelId"])?,
                display_name: text(&m["name"]),
                description: text(&m["description"]),
                resolved_model: None,
                supports_effort: about["supportsReasoningEffort"].as_bool(),
                effort_levels: about["reasoningEfforts"].as_array().into_iter().flatten().filter_map(|e| text(&e["value"])).collect(),
            })
        };
        initialize["_meta"]["modelState"]["availableModels"].as_array().into_iter().flatten().filter_map(one).collect()
    }

    fn turn_tokens(&self, result: &Value) -> Option<TurnTokens> {
        tokens_of(&result["_meta"]["usage"])
    }

    /// `_meta.totalTokens`는 마지막 모델 호출의 토큰 (= 지금 맥락), 창의 크기는 모델 목록에
    fn context(&self, result: &Value, initialize: &Value) -> Option<UsageUpdate> {
        let (used, model) = (result["_meta"]["totalTokens"].as_u64()?, &result["_meta"]["modelId"]);
        let known = initialize["_meta"]["modelState"]["availableModels"].as_array()?;
        let size = known.iter().find(|m| m["modelId"] == *model)?["_meta"]["totalContextTokens"].as_u64()?;
        Some(UsageUpdate { used, size, cost: None })
    }
}

/// `usage`의 모델마다의 몫. 입력에는 캐시가, 출력에는 생각이 들어 있다
fn tokens_of(usage: &Value) -> Option<TurnTokens> {
    let one = |(model, u): (&String, &Value)| {
        let n = |k: &str| u[k].as_u64();
        let (read, write) = (n("cachedReadTokens").unwrap_or(0), n("cacheCreationTokens").unwrap_or(0));
        Some(ModelTokens {
            model: model.clone(),
            input_tokens: n("inputTokens")?.saturating_sub(read + write),
            output_tokens: n("outputTokens")?,
            cache_read_tokens: read,
            cache_write_tokens: write,
            cost_usd: u["costUsdTicks"].as_f64().map(|t| t / TICKS_PER_USD),
        })
    };
    let models: Vec<_> = usage["modelUsage"].as_object()?.iter().filter_map(one).collect();
    (!models.is_empty()).then_some(TurnTokens { models, main_loop_only: false })
}

/// 고른 모드를 이기는 Claude Code의 `defaultMode`와, 그때 고를 수 있는 다른 모드
fn beaten_by(mode: &str) -> (&'static [&'static str], &'static str) {
    match mode {
        "manual" => (&["acceptEdits", "bypassPermissions"], "auto (acceptEdits), bypassPermissions"),
        "auto" => (&["bypassPermissions"], "bypassPermissions"),
        _ => (&[], ""),
    }
}

/// Grok이 같이 읽는 Claude Code 설정에서 `defaultMode`가 `modes` 가운데 하나인 것: 그 파일과 모드. 회사 관리 설정, 홈의 `.claude`,
/// 세션 폴더부터 저장소 맨 위까지의 `.claude`를 본다. 사용자가 Grok에서 `/import-claude`를 했으면(`[claude_compat] imported`) 홈과 프로젝트의
/// 것은 읽지 않는다. 여럿이 서로 다르면 어느 것이 이기는지는 폴더 신뢰에도 달려 있어, 하나라도 있으면 있는 것으로 본다. 폴더는 적힌 경로와
/// 실제 경로 둘 다 본다 (symlink로 연 세션)
fn claude_default(home: &Path, grok_home: &Path, cwd: &Path, managed: &[PathBuf], modes: &[&str]) -> Option<(PathBuf, String)> {
    let mut files = managed.to_vec();
    let imported = std::fs::read_to_string(grok_home.join("config.toml")).ok().and_then(|t| t.parse::<toml::Table>().ok());
    if imported.and_then(|t| t.get("claude_compat")?.get("imported")?.as_bool()) != Some(true) {
        let real = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
        let up = |cwd: &Path| {
            let repo = cwd.ancestors().position(|d| d.join(".git").exists()).unwrap_or(0);
            cwd.ancestors().take(repo + 1).map(PathBuf::from).collect::<Vec<_>>()
        };
        for dir in std::iter::once(home.to_path_buf()).chain(up(cwd)).chain(up(&real)) {
            files.extend(["settings.json", "settings.local.json"].map(|f| dir.join(".claude").join(f)));
        }
    }
    files.into_iter().find_map(|path| {
        let v: Value = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
        let mode = v["permissions"]["defaultMode"].as_str().or_else(|| v["defaultMode"].as_str())?;
        modes.contains(&mode).then(|| (path, mode.to_string()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn grok() -> Grok {
        Grok { bin: "grok".into() }
    }

    #[test]
    fn mode_commands_are_recognised_by_their_first_word() {
        assert_eq!(grok().mode_command("  /always-approve on"), Some("/always-approve"));
        assert_eq!(grok().mode_command("/auto"), Some("/auto"));
        for other in ["/autofix", "say /always-approve", "/always-approved", "", "/plan"] {
            assert_eq!(grok().mode_command(other), None, "{other}");
        }
    }

    /// 실제 턴 (2026-12-27, grok-4.7): 모델 호출 둘
    #[test]
    fn tokens_of_a_real_turn() {
        let one = json!({"inputTokens": 38574, "outputTokens": 122, "totalTokens": 38696, "cachedReadTokens": 18944, "cacheCreationTokens": 0, "reasoningTokens": 72, "costUsdTicks": 494640000});
        let r = json!({"stopReason": "end_turn", "_meta": {"totalTokens": 19619, "modelId": "grok-4.7", "usage": {"inputTokens": 38574, "modelUsage": {"grok-4.7": one}}}});
        let t = &grok().turn_tokens(&r).unwrap().models[0];
        assert_eq!((t.input_tokens, t.output_tokens, t.cache_read_tokens, t.cost_usd), (19630, 122, 18944, Some(0.049464)));
        let about = json!({"_meta": {"modelState": {"availableModels": [{"modelId": "grok-4.7", "_meta": {"totalContextTokens": 256000}}]}}});
        assert_eq!(grok().context(&r, &about), Some(UsageUpdate { used: 19619, size: 256000, cost: None }));
        assert!(grok().turn_tokens(&json!({"stopReason": "cancelled"})).is_none());
    }

    #[test]
    fn login_and_version_come_from_the_handshake() {
        let r = json!({"_meta": {"agentVersion": "1.0.116", "defaultAuthMethodId": "cached_token"}});
        assert_eq!((grok().agent_version(&r).as_deref(), grok().login(&r)), (Some("1.0.116"), Some(true)));
        assert_eq!(grok().login(&json!({"_meta": {"defaultAuthMethodId": null}})), Some(false));
        assert_eq!(grok().login(&json!({})), None, "그 칸이 없는 판은 모른다");
    }

    #[test]
    fn running_background_work_of_this_conversation() {
        let p = json!({"sessionId": "s", "update": {"sessionUpdate": "background_tasks", "tasks": [
            {"task_id": "t1", "command": "sleep 9", "description": "기다린다", "kind": "bash", "status": "running"},
            {"task_id": "t2", "command": "true", "kind": "bash", "status": "completed"}]}});
        let got = grok().background_tasks("_x.ai/session_notification", &p, "s").unwrap();
        assert_eq!(got.iter().map(|t| (t.task_id.as_str(), t.task_type.as_str(), t.description.as_deref())).collect::<Vec<_>>(), [("t1", "bash", Some("기다린다"))]);
        assert!(grok().background_tasks("_x.ai/session_notification", &p, "다른 대화").is_none());
    }

    #[test]
    fn only_known_progress_is_hidden() {
        let note = |u: Value| json!({"sessionId": "s", "update": u});
        let g = grok();
        assert!(g.is_signal("_x.ai/session/setup", &json!({})));
        assert!(g.is_signal("_x.ai/session_notification", &note(json!({"sessionUpdate": "hook_execution", "runs": [{"status": {"status": "success"}}]}))));
        assert!(!g.is_signal("_x.ai/session_notification", &note(json!({"sessionUpdate": "hook_execution", "runs": [{"status": {"status": "denied"}}]}))), "막은 훅은 보인다");
        assert!(!g.is_signal("_x.ai/session_notification", &note(json!({"sessionUpdate": "retry_state", "type": "retrying"}))));
        assert!(!g.is_signal("_x.ai/mcp/server_status", &json!({"status": "failed"})));
        assert!(!g.is_signal("_x.ai/brand/new", &json!({})));
    }

    #[test]
    fn claude_settings_that_loosen_manual() {
        let dir = std::env::temp_dir().join(format!("porchr-grok-{}", std::process::id()));
        let (home, repo) = (dir.join("home"), dir.join("repo"));
        let (grok_home, deep) = (home.join(".grok"), repo.join("a/b"));
        for d in [home.join(".claude"), grok_home.clone(), repo.join(".claude"), repo.join(".git"), deep.clone(), dir.join(".claude")] {
            std::fs::create_dir_all(d).unwrap();
        }
        let set = |p: PathBuf, mode: &str| std::fs::write(p, json!({"permissions": {"defaultMode": mode}}).to_string()).unwrap();
        let manual = beaten_by("manual").0;
        let found = |managed: &[PathBuf]| claude_default(&home, &grok_home, &deep, managed, manual).map(|(p, m)| (p.strip_prefix(&dir).unwrap().to_path_buf(), m));
        assert_eq!(found(&[]), None);
        set(home.join(".claude/settings.json"), "auto");
        set(dir.join(".claude/settings.json"), "acceptEdits");
        assert_eq!(found(&[]), None, "새 대화에서 auto는 환경 변수가 막고, 저장소 밖의 것은 읽지 않는다");
        let env = ChildEnv { vars: vec![("HOME".into(), home.clone().into())], removed: vec![], passed: vec![] };
        let why = |mode: &str, reopening: bool| grok().check_mode(mode, &deep, &env, reopening).err().map(|l| l.why);
        assert_eq!((why("manual", false), why("auto", true)), (None, None), "새 대화와, auto를 고른 세션은 그대로다");
        assert!(why("manual", true).unwrap().contains("home/.claude/settings.json"), "다시 여는 대화에는 그 변수가 듣지 않는다");
        set(repo.join(".claude/settings.local.json"), "bypassPermissions");
        assert_eq!(found(&[]), Some(("repo/.claude/settings.local.json".into(), "bypassPermissions".into())), "저장소 맨 위까지");
        assert!(why("manual", true).unwrap().contains("bypassPermissions"), "새 세션에서도 막히는 것을 먼저 말한다");
        let link = dir.join("link");
        std::os::unix::fs::symlink(&deep, &link).unwrap();
        assert!(claude_default(&home, &grok_home, &link, &[], manual).is_some(), "symlink로 연 폴더도 실제 저장소를 본다");
        assert!(claude_default(&home, &grok_home, &deep, &[], beaten_by("auto").0).is_some(), "bypassPermissions는 auto도 이긴다");
        assert!(beaten_by("bypassPermissions").0.is_empty());
        std::fs::remove_file(repo.join(".claude/settings.local.json")).unwrap();
        set(home.join(".claude/settings.json"), "acceptEdits");
        assert_eq!(found(&[]).unwrap().1, "acceptEdits", "홈의 것");
        assert!(claude_default(&home, &grok_home, &deep, &[], beaten_by("auto").0).is_none(), "auto는 원래 편집을 묻지 않는다");
        std::fs::write(grok_home.join("config.toml"), "[claude_compat]\nimported = true\n").unwrap();
        assert_eq!(found(&[]), None, "Grok이 더는 읽지 않는다");
        set(home.join(".claude/settings.json"), "auto");
        assert_eq!(why("manual", true), None, "다시 열 때의 auto도");
        set(dir.join("managed.json"), "acceptEdits");
        assert_eq!(found(&[dir.join("managed.json")]).unwrap().1, "acceptEdits", "회사 관리 설정은 그래도 읽는다");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
