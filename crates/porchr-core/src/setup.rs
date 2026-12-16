//! 처음 실행 창의 답.
//!
//! - 답은 `<state>/setup.json`에 둔다. 코어만 읽고 쓴다 (`setup.get`·`setup.set`·`setup.keymap.set`). `~/.config`에는 쓰지 않는다
//! - 답은 둘: 에이전트마다 새 세션의 권한 모드, 그리고 조작 플러그인(UI의 키 조작을 맡는 플러그인) 이름 하나. 한쪽을 남겨도 다른 쪽은 그대로다.
//!   조작 플러그인은 이름만 둔다: 깔렸는지·이름을 어떻게 찾는지는 UI가 안다
//! - 매번 읽는다 (설정 파일과 같다): 손으로 고치거나 지워도 다음 세션부터 바로 맞는다
//! - 새 세션에 넘길 모드는 세션 옵션 → 설정 파일 → 이 답 → 없음 순서로 정한다. 세션 옵션은 세션이 이미 갖고 있어서
//!   여기서는 뒤의 셋만 본다 ([`effective`])
//! - 아직 모드를 정하지 않은 세션은 띄우기 전에도 지금 처음 띄우면 넘길 모드를 보인다 ([`LaunchModes`]: 설정 파일·답 파일이 바뀌면 코어가 맞춘다)

use crate::adapter::AgentAdapter;
use crate::config::Config;
use anyhow::{Context, Result};
use porchr_proto::{valid_keymap_name, AgentSetup, EffectiveMode, ValueOrigin, SETUP_CHOICES};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};

pub const FILE_NAME: &str = "setup.json";
const FORMAT: u32 = 1;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetupFile {
    #[serde(default)]
    format: u32,
    #[serde(default)]
    agents: BTreeMap<String, Answer>,
    /// 조작 플러그인 답. 없으면 아직 고르지 않았다 (이 칸이 없는 옛 파일도 그대로 읽는다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    keymap: Option<KeymapAnswer>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeymapAnswer {
    /// 조작 플러그인 이름 (`porchr-nvim`, `porchr-code.keymap` …: [`porchr_proto::SetupResult::keymap`])
    name: String,
    /// 답한 시각 (유닉스 밀리초). 손으로 쓴 파일에는 없을 수 있다
    #[serde(default)]
    ts: u64,
}

/// 읽고 고쳐 쓰기를 하나씩: 권한 모드 답과 조작 플러그인 답이 같은 때 와도(처음 실행 창이 둘을 잇달아 보낸다) 한쪽이 다른 쪽을
/// 지우지 않게, 같은 임시 파일을 둘이 같이 쓰지 않게
static WRITE: Mutex<()> = Mutex::new(());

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
    update(path, |f| {
        f.agents.insert(agent.into(), Answer { permission_mode: choice.into(), ts });
    })
}

/// 조작 플러그인 답. 받을 수 없는 이름(손으로 고친 파일 등)이면 기록에 남기고 없는 것으로 본다 (다시 묻는다)
pub fn keymap(path: &Path) -> Result<Option<String>> {
    let f = read(path)?;
    Ok(f.keymap.and_then(|k| {
        if valid_keymap_name(&k.name) {
            Some(k.name)
        } else {
            plog!("{}", t!("setup.unknown_keymap", value = shown_name(&k.name)));
            None
        }
    }))
}

/// 조작 플러그인 답을 남긴다. 이름은 부르는 쪽이 [`valid_keymap_name`]으로 본 것. 읽지 못하는 파일이면 [`save`]처럼 새로 쓴다
pub fn save_keymap(path: &Path, name: &str, ts: u64) -> Result<()> {
    update(path, |f| f.keymap = Some(KeymapAnswer { name: name.into(), ts }))
}

/// 파일을 읽어 고치고 바꿔 쓴다 (임시 파일 → 이름 바꾸기). 고치지 않은 답은 그대로 남는다
fn update(path: &Path, change: impl FnOnce(&mut SetupFile)) -> Result<()> {
    let _one = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut f = read(path).unwrap_or_default();
    f.format = FORMAT;
    change(&mut f);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&f)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// 기록·오류 글에 보일 이름: 따옴표 안에 제어 문자·앞뒤 공백이 보이게, 너무 길면 앞부분만
pub fn shown_name(name: &str) -> String {
    const MAX: usize = 80;
    if name.chars().count() <= MAX {
        return format!("{name:?}");
    }
    let head: String = name.chars().take(MAX).collect();
    format!("{head:?}…")
}

/// 설정 파일의 조건 없는 기본 모드: agent만 적은 `[[defaults]]`의 `permission_mode` (뒤에 적은 것) → `[claude] default_permission_mode`.
/// 폴더·세션 종류를 적은 항목은 여기 없다 (그 세션을 띄울 때 먼저 본다): 처음 실행 창은 이 값이 없을 때 묻는다
pub fn config_value(cfg: &Config, agent: &str) -> Option<String> {
    crate::spec::config_default(cfg, agent).permission_mode
}

/// 세션 옵션이 없을 때 넘길 모드: 설정 파일 → 처음 실행 답 → 없음
pub fn effective(adapter: &dyn AgentAdapter, config_value: Option<&str>, answer: Option<&str>) -> Option<EffectiveMode> {
    if let Some(m) = config_value {
        return Some(EffectiveMode { mode: m.into(), origin: ValueOrigin::Config });
    }
    let choice = answer?;
    adapter.setup_choices().into_iter().find(|c| c.choice == choice).map(|c| EffectiveMode { mode: c.mode, origin: ValueOrigin::Setup })
}

/// 모든 세션이 같이 보는, 아직 권한 모드를 정하지 않은 세션을 지금 처음 띄우면 넘길 모드 (에이전트마다 [`effective`]: 띄우기 전
/// `SessionInfo.launchPermissionMode`). 코어가 설정 파일·답 파일을 다시 읽을 때 맞춘다. 넘기지 않을 에이전트(설정 값도 답도 없다), 띄울 때
/// 거절될 에이전트(설정 파일·답 파일을 읽지 못한다, 모르는 모드)는 없다
#[derive(Clone, Default)]
pub struct LaunchModes(Arc<RwLock<BTreeMap<String, EffectiveMode>>>);

impl LaunchModes {
    pub fn get(&self, agent: &str) -> Option<EffectiveMode> {
        self.0.read().unwrap().get(agent).cloned()
    }

    /// 다시 읽은 값으로. 바뀌었나
    pub fn set(&self, now: BTreeMap<String, EffectiveMode>) -> bool {
        let mut g = self.0.write().unwrap();
        if *g == now {
            return false;
        }
        *g = now;
        true
    }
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
    fn keymap_answer_roundtrips_and_the_two_answers_keep_each_other() {
        let t = dirs();
        let p = t.dir().join("state/setup.json");
        assert_eq!(keymap(&p).unwrap(), None, "파일이 없으면 아직 고르지 않았다");
        save_keymap(&p, "porchr-nvim", 5).unwrap();
        assert_eq!(keymap(&p).unwrap().as_deref(), Some("porchr-nvim"));
        assert_eq!(answer(&p, "claude").unwrap(), None, "조작 플러그인 답만 남기면 권한 모드 답은 없다");
        save(&p, "claude", "auto", 6).unwrap();
        assert_eq!(keymap(&p).unwrap().as_deref(), Some("porchr-nvim"), "권한 모드 답을 남겨도 조작 플러그인 답이 남는다");
        save_keymap(&p, "porchr-code.keymap", 7).unwrap();
        assert_eq!(answer(&p, "claude").unwrap().as_deref(), Some("auto"), "조작 플러그인 답을 남겨도 권한 모드 답이 남는다");
        assert_eq!(keymap(&p).unwrap().as_deref(), Some("porchr-code.keymap"), "다시 고르면 바꾼다");
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"format": 1, "agents": {"claude": {"permissionMode": "auto", "ts": 6}}, "keymap": {"name": "porchr-code.keymap", "ts": 7}})
        );
        assert!(!p.with_extension("json.tmp").exists());
    }

    #[test]
    fn answers_written_at_the_same_time_both_stay() {
        let t = dirs();
        let p = t.dir().join("setup.json");
        for round in 0..20u64 {
            let (a, b) = (p.clone(), p.clone());
            let x = std::thread::spawn(move || save(&a, "claude", "manual", round).unwrap());
            let y = std::thread::spawn(move || save_keymap(&b, "porchr-nvim", round).unwrap());
            x.join().unwrap();
            y.join().unwrap();
            assert_eq!(answer(&p, "claude").unwrap().as_deref(), Some("manual"), "{round}번째");
            assert_eq!(keymap(&p).unwrap().as_deref(), Some("porchr-nvim"), "{round}번째");
            std::fs::remove_file(&p).unwrap();
        }
    }

    #[test]
    fn an_old_file_without_keymap_and_names_it_cannot_take() {
        let t = dirs();
        let d = t.dir();
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("setup.json");
        std::fs::write(&p, r#"{"format":1,"agents":{"claude":{"permissionMode":"auto","ts":1}}}"#).unwrap();
        assert_eq!(keymap(&p).unwrap(), None, "칸이 없는 옛 파일: 아직 고르지 않았다");
        assert_eq!(answer(&p, "claude").unwrap().as_deref(), Some("auto"));
        save_keymap(&p, "porchr-nvim", 2).unwrap();
        assert_eq!(answer(&p, "claude").unwrap().as_deref(), Some("auto"), "옛 파일에 더해도 권한 모드 답은 그대로");
        for bad in ["", " porchr-nvim", "porchr-nvim\n", "a\u{7}b", "x".repeat(porchr_proto::SETUP_KEYMAP_MAX + 1).as_str()] {
            let body = serde_json::json!({"format": 1, "agents": {"claude": {"permissionMode": "auto"}}, "keymap": {"name": bad}});
            std::fs::write(&p, body.to_string()).unwrap();
            assert_eq!(keymap(&p).unwrap(), None, "받을 수 없는 이름은 없는 것으로 (다시 묻는다): {bad:?}");
            assert_eq!(answer(&p, "claude").unwrap().as_deref(), Some("auto"), "권한 모드 답은 그대로 읽는다");
        }
        std::fs::write(&p, r#"{"format":1,"keymap":{"name":"porchr-nvim"}}"#).unwrap();
        assert_eq!(keymap(&p).unwrap().as_deref(), Some("porchr-nvim"), "손으로 쓴 파일에 ts가 없어도 읽는다");
        std::fs::write(&p, "{망가짐").unwrap();
        assert!(keymap(&p).is_err(), "읽지 못하면 오류 (권한 모드 답과 같다)");
        save_keymap(&p, "porchr-nvim", 3).unwrap();
        assert_eq!(keymap(&p).unwrap().as_deref(), Some("porchr-nvim"), "망가진 파일도 새 답으로 덮는다");
    }

    #[test]
    fn shown_name_shows_hidden_characters_and_cuts_long_names() {
        assert_eq!(shown_name("porchr-nvim"), "\"porchr-nvim\"");
        assert_eq!(shown_name(" a\n"), "\" a\\n\"");
        let long = shown_name(&"가".repeat(300));
        assert!(long.ends_with("\"…") && long.chars().count() == 80 + 3, "{long}");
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
