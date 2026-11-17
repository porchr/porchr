//! 처음 실행 창의 답 (ADR-0024, 비공개 설계 기록 `first-run.md` 3장).
//!
//! - 답은 `<state>/setup.json`에 둔다. 코어만 읽고 쓴다 (`setup.get`·`setup.set`). `~/.config`에는 쓰지 않는다 (ADR-0009)
//! - 매번 읽는다 (설정 파일과 같다): 손으로 고치거나 지워도 다음 세션부터 바로 맞는다
//! - 새 세션에 넘길 모드는 세션 옵션 → 설정 파일 → 이 답 → 없음 순서로 정한다. 세션 옵션은 세션이 이미 갖고 있어서
//!   여기서는 뒤의 셋만 본다 ([`effective`])

use crate::adapter::AgentAdapter;
use crate::config::Config;
use anyhow::{Context, Result};
use porchr_proto::{AgentSetup, EffectiveMode, ValueOrigin, SETUP_CHOICES};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

pub const FILE_NAME: &str = "setup.json";
const FORMAT: u32 = 1;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetupFile {
    #[serde(default)]
    format: u32,
    #[serde(default)]
    agents: BTreeMap<String, Answer>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Answer {
    /// `manual` | `auto` | `bypass` (창의 답 이름. CLI 값은 어댑터가 바꾼다)
    permission_mode: String,
    /// 답한 시각 (유닉스 밀리초). 손으로 쓴 파일에는 없을 수 있다
    #[serde(default)]
    ts: u64,
}

fn read(path: &Path) -> Result<SetupFile> {
    match std::fs::read(path) {
        Ok(b) => serde_json::from_slice(&b).with_context(|| t!("setup.read_failed", path = path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(SetupFile::default()),
        Err(e) => Err(e).with_context(|| t!("setup.open_failed", path = path.display())),
    }
}

/// 에이전트의 답. 창에 없는 값(손으로 고친 파일 등)이면 기록에 남기고 없는 것으로 본다 (다시 묻는다)
pub fn answer(path: &Path, agent: &str) -> Result<Option<String>> {
    let f = read(path)?;
    Ok(f.agents.get(agent).and_then(|a| {
        if SETUP_CHOICES.contains(&a.permission_mode.as_str()) {
            Some(a.permission_mode.clone())
        } else {
            plog!("{}", t!("setup.unknown_answer", agent = agent, value = a.permission_mode));
            None
        }
    }))
}

/// 답을 남긴다. 읽지 못하는 파일이면 새로 쓴다 (`porchr setup`·처음 실행 창에서 다시 고르면 고쳐진다)
pub fn save(path: &Path, agent: &str, choice: &str, ts: u64) -> Result<()> {
    let mut f = read(path).unwrap_or_default();
    f.format = FORMAT;
    f.agents.insert(agent.into(), Answer { permission_mode: choice.into(), ts });
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&f)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// 설정 파일의 기본 모드 (`[claude] default_permission_mode`). 다른 에이전트는 아직 칸이 없다
pub fn config_value(cfg: &Config, agent: &str) -> Option<String> {
    match agent {
        "claude" => cfg.claude.default_permission_mode.clone(),
        _ => None,
    }
}

/// 세션 옵션이 없을 때 넘길 모드: 설정 파일 → 처음 실행 답 → 없음
pub fn effective(adapter: &dyn AgentAdapter, config_value: Option<&str>, answer: Option<&str>) -> Option<EffectiveMode> {
    if let Some(m) = config_value {
        return Some(EffectiveMode { mode: m.into(), origin: ValueOrigin::Config });
    }
    let choice = answer?;
    adapter.setup_choices().into_iter().find(|c| c.choice == choice).map(|c| EffectiveMode { mode: c.mode, origin: ValueOrigin::Setup })
}

/// `setup.get`의 에이전트 한 줄
pub fn agent_setup(adapter: &dyn AgentAdapter, config_value: Option<String>, answer: Option<String>) -> AgentSetup {
    let effective = effective(adapter, config_value.as_deref(), answer.as_deref());
    AgentSetup {
        agent: adapter.name().into(),
        choices: adapter.setup_choices(),
        needs_choice: config_value.is_none() && answer.is_none(),
        answer,
        config_value,
        effective,
        errors: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::{AgentProcess, AgentSink, SpawnSpec};
    use porchr_proto::PermissionChoice;
    use std::sync::Arc;

    struct Fake;
    impl AgentAdapter for Fake {
        fn name(&self) -> &'static str {
            "fake"
        }
        fn version(&self) -> &'static str {
            "0"
        }
        fn permission_modes(&self) -> &'static [&'static str] {
            &["ask", "yolo", "smart"]
        }
        fn setup_choices(&self) -> Vec<PermissionChoice> {
            [("manual", "ask"), ("auto", "smart"), ("bypass", "yolo")]
                .into_iter()
                .map(|(c, m)| PermissionChoice { choice: c.into(), mode: m.into(), description: String::new(), agent_warning: None })
                .collect()
        }
        fn spawn(&self, _: SpawnSpec, _: Arc<dyn AgentSink>) -> Result<Box<dyn AgentProcess>> {
            unreachable!()
        }
    }

    fn dirs() -> crate::testdir::TestDirs {
        crate::testdir::TestDirs::new("porchr-setup-test")
    }

    #[test]
    fn missing_file_means_no_answer_and_save_roundtrips() {
        let t = dirs();
        let d = t.dir();
        let p = d.join("state/setup.json");
        assert_eq!(answer(&p, "claude").unwrap(), None);
        save(&p, "claude", "auto", 7).unwrap();
        assert_eq!(answer(&p, "claude").unwrap().as_deref(), Some("auto"));
        assert_eq!(answer(&p, "other").unwrap(), None, "에이전트마다");
        save(&p, "claude", "manual", 8).unwrap();
        assert_eq!(answer(&p, "claude").unwrap().as_deref(), Some("manual"), "다시 고르면 바꾼다");
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!(v, serde_json::json!({"format": 1, "agents": {"claude": {"permissionMode": "manual", "ts": 8}}}));
        assert!(!p.with_extension("json.tmp").exists());
    }

    #[test]
    fn unknown_answer_is_no_answer_and_broken_file_is_an_error_but_can_be_overwritten() {
        let t = dirs();
        let d = t.dir();
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("setup.json");
        std::fs::write(&p, r#"{"format":1,"agents":{"claude":{"permissionMode":"plan","ts":1}}}"#).unwrap();
        assert_eq!(answer(&p, "claude").unwrap(), None, "창에 없는 값은 없는 것으로 (다시 묻는다)");
        std::fs::write(&p, "{망가짐").unwrap();
        assert!(answer(&p, "claude").is_err(), "읽지 못하면 오류 (조용히 넘기지 않는다)");
        save(&p, "claude", "bypass", 2).unwrap();
        assert_eq!(answer(&p, "claude").unwrap().as_deref(), Some("bypass"), "망가진 파일도 새 답으로 덮는다");
    }

    #[test]
    fn effective_order_is_config_then_answer_then_none() {
        let a = Fake;
        assert_eq!(effective(&a, None, None), None, "둘 다 없으면 넘기지 않는다");
        assert_eq!(effective(&a, None, Some("bypass")), Some(EffectiveMode { mode: "yolo".into(), origin: ValueOrigin::Setup }), "답은 어댑터가 CLI 값으로");
        assert_eq!(effective(&a, Some("ask"), Some("bypass")), Some(EffectiveMode { mode: "ask".into(), origin: ValueOrigin::Config }), "설정 파일이 먼저다");
    }

    #[test]
    fn needs_choice_only_without_config_and_answer() {
        let a = Fake;
        assert!(agent_setup(&a, None, None).needs_choice);
        assert!(!agent_setup(&a, Some("ask".into()), None).needs_choice, "설정 파일에 값이 있으면 창을 띄우지 않는다");
        assert!(!agent_setup(&a, None, Some("auto".into())).needs_choice);
        let s = agent_setup(&a, None, Some("auto".into()));
        assert_eq!(s.agent, "fake");
        assert_eq!(s.choices.iter().map(|c| c.choice.as_str()).collect::<Vec<_>>(), SETUP_CHOICES);
        assert_eq!(s.effective.unwrap().mode, "smart");
    }
}
