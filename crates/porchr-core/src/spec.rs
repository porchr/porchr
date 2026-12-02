//! 세션 agent spec: porchr가 그 세션의 에이전트 CLI에 넘기는 모델·effort (권한 모드는 따로, `setup.rs`).
//!
//! - 무엇이 이기나: 세션에서 고른 값(`session.create`의 `model`·`effort`, `session.spec.set`, 출처 `session`) → 설정 파일
//!   (`[claude] default_model`·`default_effort`, 출처 `config`) → 없음 (넘기지 않는다: CLI 자기 설정과 모델 기본값)
//! - 설정 파일 값은 그 세션의 에이전트를 처음 띄울 때 세션에 남긴다 (`session.json` `specDecided`). 그 전에는 띄울 때 쓸 설정 파일 값을
//!   보인다 ([`SpecDefaults`]: 설정 감시가 고친다)
//! - sub·흐름 다음 단계·fork·`/clear`로 갈린 세션은 만들 때 앞 세션의 spec을 물려받는다 ([`SpecFields::inherit`]). 새 main은 아니다
//! - 모델 목록: 에이전트가 알린 마지막 목록을 에이전트마다 `<state>/models.json`에 두고 새 세션에 낸다 ([`ModelCache`])
//! - 맞대기: 에이전트가 알린 모델·effort가 spec과 다르면 다르다고만 보인다 ([`model_differs`], [`effort_differs`]). 덮어쓰지 않는다

use crate::config::Config;
use porchr_proto::store::SessionMeta;
use porchr_proto::{AgentModel, ValueOrigin};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

/// 설정 파일의 spec 기본값 (에이전트 하나)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpecDefault {
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// 설정 파일의 그 에이전트 기본값. 다른 에이전트는 아직 칸이 없다
pub fn config_default(cfg: &Config, agent: &str) -> SpecDefault {
    match agent {
        "claude" => SpecDefault { model: cfg.claude.default_model.clone(), effort: cfg.claude.default_effort.clone() },
        _ => SpecDefault::default(),
    }
}

/// 모든 세션이 같이 보는 설정 파일 기본값 (띄우기 전 세션의 `SessionInfo.spec`). 설정 감시가 1초마다 맞춘다. 읽지 못하면 없다
#[derive(Clone, Default)]
pub struct SpecDefaults(Arc<RwLock<BTreeMap<String, SpecDefault>>>);

impl SpecDefaults {
    pub fn get(&self, agent: &str) -> SpecDefault {
        self.0.read().unwrap().get(agent).cloned().unwrap_or_default()
    }

    /// 설정 파일을 (다시) 읽었다 (읽지 못했으면 None). 바뀌었나
    pub fn set(&self, cfg: Option<&Config>, agents: &[&str]) -> bool {
        let now: BTreeMap<String, SpecDefault> = match cfg {
            Some(c) => agents.iter().map(|a| (a.to_string(), config_default(c, a))).filter(|(_, d)| *d != SpecDefault::default()).collect(),
            None => BTreeMap::new(),
        };
        let mut g = self.0.write().unwrap();
        if *g == now {
            return false;
        }
        *g = now;
        true
    }
}

/// 세션의 spec 칸 (값과 정한 곳)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpecFields {
    pub model: Option<(String, ValueOrigin)>,
    pub effort: Option<(String, ValueOrigin)>,
}

impl SpecFields {
    pub fn of(m: &SessionMeta) -> Self {
        let pair = |v: &Option<String>, o: Option<ValueOrigin>| v.clone().map(|v| (v, o.unwrap_or(ValueOrigin::Session)));
        Self { model: pair(&m.model, m.model_origin), effort: pair(&m.effort, m.effort_origin) }
    }

    pub fn write(&self, m: &mut SessionMeta) {
        (m.model, m.model_origin) = split(&self.model);
        (m.effort, m.effort_origin) = split(&self.effort);
    }

    /// 세션에서 고른 값 (만들 때)
    pub fn chosen(model: Option<String>, effort: Option<String>) -> Self {
        Self { model: model.map(|v| (v, ValueOrigin::Session)), effort: effort.map(|v| (v, ValueOrigin::Session)) }
    }

    /// 빈 칸은 설정 파일 값으로 (출처 `config`)
    pub fn with_defaults(mut self, d: &SpecDefault) -> Self {
        if self.model.is_none() {
            self.model = d.model.clone().map(|v| (v, ValueOrigin::Config));
        }
        if self.effort.is_none() {
            self.effort = d.effort.clone().map(|v| (v, ValueOrigin::Config));
        }
        self
    }

    /// sub·흐름 단계·fork: 준 칸은 그 값, 빈 칸은 앞 세션의 값과 출처 그대로
    pub fn inherit(self, from: &SpecFields) -> Self {
        Self { model: self.model.or_else(|| from.model.clone()), effort: self.effort.or_else(|| from.effort.clone()) }
    }

    pub fn model(&self) -> Option<&str> {
        self.model.as_ref().map(|(v, _)| v.as_str())
    }

    pub fn effort(&self) -> Option<&str> {
        self.effort.as_ref().map(|(v, _)| v.as_str())
    }
}

fn split(v: &Option<(String, ValueOrigin)>) -> (Option<String>, Option<ValueOrigin>) {
    match v {
        Some((v, o)) => (Some(v.clone()), Some(*o)),
        None => (None, None),
    }
}

/// spec 칸 (에이전트에 따로 보내는 것)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Model,
    Effort,
}

impl Field {
    /// `agent_spec`의 `failed`에 쓰는 이름
    pub fn name(self) -> &'static str {
        match self {
            Field::Model => "model",
            Field::Effort => "effort",
        }
    }
}

/// spec을 정했나: 정한 표시대로, 표시가 없으면(표시가 생기기 전 세션) 띄운 적이 있나
pub fn decided(m: &SessionMeta) -> bool {
    m.spec_decided.unwrap_or(m.started)
}

/// 턴이 도는 동안 바꿔서 아직 보내지 않은 칸 (`spec.pending`): 바꾸기 전 값(거절하면 되돌린다)과 바꾼 사람. 한 칸을 여러 번 바꾸면 처음 값을 둔다
#[derive(Debug, Clone, PartialEq)]
pub struct PendingSpec {
    /// 모델을 바꿨으면 바꾸기 전 값
    pub model: Option<Option<(String, ValueOrigin)>>,
    /// effort를 바꿨으면 바꾸기 전 값
    pub effort: Option<Option<(String, ValueOrigin)>>,
    /// 마지막으로 바꾼 사람 (보내는 제어 요청의 보낸 이)
    pub by: crate::adapter::Author,
}

impl PendingSpec {
    pub fn merge(self, newer: PendingSpec) -> PendingSpec {
        PendingSpec { model: self.model.or(newer.model), effort: self.effort.or(newer.effort), by: newer.by }
    }
}

/// 끝의 `[…]`(Claude `opus[1m]`처럼 문맥 창을 고르는 꼬리)를 뗀 모델 이름
fn base(model: &str) -> &str {
    model.split('[').next().unwrap_or(model).trim()
}

/// 맞대기 (모델): spec 모델을 모델 목록의 `value` → `resolvedModel`로 풀어 에이전트가 알린 모델과 맞댄다 (끝의 `[…]`는 떼고).
/// 목록에 없어 풀 수 없으면 알린 모델과 그대로 같을 때만 같고, 아니면 다르다고 하지 않는다 (모른다: 틀린 경고를 내지 않는다)
pub fn model_differs(spec: &str, reported: &str, models: &[AgentModel]) -> bool {
    let (spec, reported) = (base(spec), base(reported));
    if spec == reported {
        return false;
    }
    match find_model(spec, models).and_then(|m| m.resolved_model.as_deref()) {
        Some(resolved) => base(resolved) != reported,
        None => false,
    }
}

/// 모델 목록에서 그 모델의 칸: `value`로 먼저, 없으면 푼 id(`resolvedModel`)로 (끝의 `[…]`는 떼고)
pub fn find_model<'a>(model: &str, models: &'a [AgentModel]) -> Option<&'a AgentModel> {
    let model = base(model);
    models.iter().find(|m| base(&m.value) == model).or_else(|| models.iter().find(|m| m.resolved_model.as_deref().map(base) == Some(model)))
}

/// 그 모델이 알린 effort 단계. 목록에 없는 모델이거나 단계를 알리지 않았으면 None (어댑터의 단계로 본다)
pub fn model_effort_levels<'a>(model: &str, models: &'a [AgentModel]) -> Option<&'a [String]> {
    find_model(model, models).map(|m| m.effort_levels.as_slice()).filter(|l| !l.is_empty())
}

/// 맞대기 (effort): spec에 effort가 있고 에이전트가 알렸는데(effort가 없다고 알린 것도) 다르면
pub fn effort_differs(spec: Option<&str>, reported: Option<Option<&str>>) -> bool {
    match (spec, reported) {
        (Some(s), Some(r)) => r != Some(s),
        _ => false,
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ModelsFile {
    #[serde(default)]
    agents: BTreeMap<String, Vec<AgentModel>>,
}

/// 모델 목록 기억. 새 세션은 첫 질문을 보낼 때 에이전트를 띄워서 그 전에는 목록이 없다: 에이전트마다 마지막으로 받은 목록을
/// `<state>/models.json`에 두고 새 세션을 만들 때 낸다 (코어가 다시 떠도). 다시 만들 수 있는 것이라 읽지 못하면 비우고 시작한다
pub struct ModelCache {
    /// 없으면 메모리에만 둔다 (시험)
    path: Option<PathBuf>,
    file: Mutex<ModelsFile>,
}

impl ModelCache {
    pub fn open(path: PathBuf) -> Self {
        let file = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
                plog!("{}", t!("spec.models_read_failed", path = path.display(), error = e));
                ModelsFile::default()
            }),
            Err(_) => ModelsFile::default(),
        };
        Self { path: Some(path), file: Mutex::new(file) }
    }

    pub fn memory() -> Self {
        Self { path: None, file: Mutex::new(ModelsFile::default()) }
    }

    pub fn get(&self, agent: &str) -> Option<Vec<AgentModel>> {
        self.file.lock().unwrap().agents.get(agent).cloned()
    }

    /// 에이전트가 알린 목록을 기억한다. 빈 목록은 기억하지 않는다. 바뀐 것이 없으면 파일을 쓰지 않는다
    pub fn put(&self, agent: &str, models: &[AgentModel]) {
        if models.is_empty() {
            return;
        }
        let mut g = self.file.lock().unwrap();
        if g.agents.get(agent).is_some_and(|m| m == models) {
            return;
        }
        g.agents.insert(agent.to_string(), models.to_vec());
        if let Some(path) = &self.path {
            if let Err(e) = crate::commands::write_atomic(path, &serde_json::to_vec(&*g).unwrap_or_default()) {
                plog!("{}", t!("spec.models_write_failed", path = path.display(), error = format!("{e:#}")));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(value: &str, resolved: Option<&str>) -> AgentModel {
        AgentModel {
            value: value.into(),
            display_name: None,
            description: None,
            resolved_model: resolved.map(String::from),
            supports_effort: None,
            effort_levels: vec![],
        }
    }

    #[test]
    fn model_compare_resolves_aliases_and_stays_quiet_when_unknown() {
        let list = vec![model("default", Some("claude-opus-5-5")), model("sonnet", Some("claude-sonnet-5-5")), model("claude-sonnet-4-6", Some("claude-sonnet-4-6"))];
        assert!(!model_differs("sonnet", "claude-sonnet-5-5", &list), "별칭은 푼 id로 맞댄다");
        assert!(model_differs("sonnet", "claude-haiku-5-5", &list), "푼 id와 다르면 다르다");
        assert!(!model_differs("claude-sonnet-4-6", "claude-sonnet-4-6", &list));
        assert!(!model_differs("sonnet[1m]", "claude-sonnet-5-5[1m]", &list), "끝의 [1m]은 떼고 맞댄다");
        assert!(!model_differs("my-proxy-model", "claude-opus-5-5", &list), "목록에 없어 풀 수 없으면 다르다고 하지 않는다");
        assert!(!model_differs("sonnet", "claude-haiku-5-5", &[]), "목록이 없으면 모른다");
        assert!(!model_differs("claude-opus-5-5", "claude-opus-5-5", &[]), "그대로 같으면 같다");
        assert!(model_differs("claude-sonnet-5-5", "claude-haiku-5-5", &list), "목록의 풀린 id로 준 값도 맞댄다");
    }

    /// 모델이 알린 단계 (Claude `supportedEffortLevels`): 이름이나 푼 id로 찾는다. 단계를 알리지 않은 모델(effort를 받지 않는
    /// 모델 포함)과 목록에 없는 모델은 모른다
    #[test]
    fn effort_levels_come_from_the_model_list() {
        let mut sonnet46 = model("claude-sonnet-4-6", Some("claude-sonnet-4-6"));
        sonnet46.effort_levels = vec!["low".into(), "medium".into(), "high".into(), "max".into()];
        let mut opus = model("opus", Some("claude-opus-5-5"));
        opus.effort_levels = vec!["low".into(), "medium".into(), "high".into(), "xhigh".into(), "max".into()];
        let list = vec![sonnet46, opus, model("claude-haiku-4-5-20251001", Some("claude-haiku-4-5-20251001"))];
        assert_eq!(model_effort_levels("claude-sonnet-4-6", &list).map(|l| l.contains(&"xhigh".to_string())), Some(false));
        assert_eq!(model_effort_levels("claude-opus-5-5[1m]", &list).map(|l| l.len()), Some(5), "푼 id로도, 꼬리는 떼고");
        assert_eq!(model_effort_levels("claude-haiku-4-5-20251001", &list), None, "단계를 알리지 않았다");
        assert_eq!(model_effort_levels("my-proxy-model", &list), None, "목록에 없다");
    }

    #[test]
    fn effort_compare_only_when_both_known() {
        assert!(!effort_differs(Some("high"), Some(Some("high"))));
        assert!(effort_differs(Some("xhigh"), Some(Some("high"))), "잘린 effort");
        assert!(effort_differs(Some("high"), Some(None)), "effort를 받지 않는 모델");
        assert!(!effort_differs(Some("high"), None), "알리지 않았으면 모른다");
        assert!(!effort_differs(None, Some(Some("high"))), "spec에 없으면 맞대지 않는다");
    }

    #[test]
    fn fields_defaults_and_inherit() {
        let d = SpecDefault { model: Some("sonnet".into()), effort: Some("medium".into()) };
        let f = SpecFields::chosen(Some("opus".into()), None).with_defaults(&d);
        assert_eq!(f.model, Some(("opus".into(), ValueOrigin::Session)));
        assert_eq!(f.effort, Some(("medium".into(), ValueOrigin::Config)));
        let sub = SpecFields::chosen(None, Some("low".into())).inherit(&f);
        assert_eq!(sub.model, Some(("opus".into(), ValueOrigin::Session)), "빈 칸은 부모의 값과 출처");
        assert_eq!(sub.effort, Some(("low".into(), ValueOrigin::Session)));
        let defaults = SpecDefaults::default();
        let cfg: Config = toml::from_str("[claude]\ndefault_model = \"haiku\"\n").unwrap();
        assert!(defaults.set(Some(&cfg), &["claude"]));
        assert!(!defaults.set(Some(&cfg), &["claude"]), "같으면 바뀌지 않았다");
        assert_eq!(defaults.get("claude").model.as_deref(), Some("haiku"));
        assert!(defaults.set(None, &["claude"]), "읽지 못하면 없다");
        assert_eq!(defaults.get("claude"), SpecDefault::default());
    }

    #[test]
    fn pending_keeps_first_base() {
        let by = crate::adapter::Author::user(Some("a".into()));
        let first = PendingSpec { model: Some(None), effort: None, by: by.clone() };
        let second = PendingSpec { model: Some(Some(("sonnet".into(), ValueOrigin::Session))), effort: Some(Some(("high".into(), ValueOrigin::Config))), by: crate::adapter::Author::user(Some("b".into())) };
        let m = first.merge(second);
        assert_eq!(m.model, Some(None), "처음 바꾸기 전 값으로 되돌린다");
        assert_eq!(m.effort, Some(Some(("high".into(), ValueOrigin::Config))));
        assert_eq!(m.by.client.as_deref(), Some("b"));
    }

    #[test]
    fn model_cache_persists() {
        let dir = std::env::temp_dir().join(format!("porchr-models-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("models.json");
        {
            let c = ModelCache::open(path.clone());
            assert!(c.get("claude").is_none());
            c.put("claude", &[]);
            assert!(!path.exists(), "빈 목록은 기억하지 않는다");
            c.put("claude", &[model("opus", Some("claude-opus-5-5"))]);
        }
        let c = ModelCache::open(path.clone());
        assert_eq!(c.get("claude").unwrap()[0].value, "opus", "코어가 다시 떠도 남는다");
        std::fs::write(&path, "not json").unwrap();
        assert!(ModelCache::open(path).get("claude").is_none(), "읽지 못하면 비우고 시작한다");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
