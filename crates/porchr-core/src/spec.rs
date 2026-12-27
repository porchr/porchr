//! 세션 agent spec: porchr가 그 세션의 에이전트 CLI에 넘기는 모델·effort (권한 모드는 따로, `setup.rs`·`hub.rs`. 설정 파일 기본값은 같이
//! [`Rules`]).
//!
//! - 무엇이 이기나 (칸마다 따로): 세션에서 고른 값(`session.create`의 `model`·`effort`, `session.spec.set`, 출처 `session`) → 설정 파일
//!   `[[defaults]]`의 조건 있는 항목 (path·kind가 다 맞는 것 → kind만 → path만, path는 깊은 폴더가, 조건까지 같으면 뒤에 적은 것이 먼저) →
//!   (sub·흐름 단계) 부모·앞 단계의 값 → agent만 적은 `[[defaults]]` (뒤가 이긴다) → `[claude] default_model`·`default_effort` → 없음
//!   (넘기지 않는다: CLI 자기 설정과 모델 기본값). 설정 파일 값의 출처는 `config`
//! - main은 설정 파일 값을 그 세션의 에이전트를 처음 띄울 때 세션에 남긴다 (`session.json` `specDecided`). 그 전에는 띄울 때 쓸 설정 파일
//!   값을 보인다 ([`SpecDefaults`]: 설정 감시가 고친다). sub·흐름 다음 단계는 만들 때 정한다 (부모·앞 단계의 spec을 그때 물려받는다)
//! - 띄운 에이전트가 고른 값 ([`Pick`], 출처 `agent_pick`)은 세션에서 고른 값의 자리다. 흐름 단계에서는 그 단계에만 쓴다
//!   ([`SpecFields::for_next_step`])
//! - fork·`/clear`로 갈린 세션은 만들 때 앞 세션의 spec을 그대로 물려받는다 ([`SpecFields::inherit`]: 같은 대화를 잇는다)
//! - 모델 목록: 에이전트가 알린 마지막 목록을 에이전트마다 `<state>/models.json`에 두고 새 세션에 낸다 ([`ModelCache`])
//! - 맞대기: 에이전트가 알린 모델·effort가 spec과 다르면 다르다고만 보인다 ([`model_differs`], [`effort_differs`]). 덮어쓰지 않는다

use crate::config::{Config, SessionKind};
use porchr_proto::store::SessionMeta;
use porchr_proto::{AgentModel, ValueOrigin};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

/// 설정 파일의 기본값 칸들 (값만: 출처는 늘 `config`)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpecDefault {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
}

impl SpecDefault {
    /// 빈 칸은 `other`의 값으로
    pub fn or(self, other: &SpecDefault) -> SpecDefault {
        SpecDefault {
            model: self.model.or_else(|| other.model.clone()),
            effort: self.effort.or_else(|| other.effort.clone()),
            permission_mode: self.permission_mode.or_else(|| other.permission_mode.clone()),
        }
    }
}

/// 조건 없는 그 에이전트 기본값: agent만 적은 `[[defaults]]` (뒤에 적은 것이 이긴다) → `[claude] default_*`
pub fn config_default(cfg: &Config, agent: &str) -> SpecDefault {
    Rules::of(cfg).base(agent)
}

/// 실제 경로 (세션 폴더와 설정 파일의 폴더를 맞댈 때, symlink를 푼다). 없는 폴더면 있는 가장 깊은 조상까지 풀고 나머지를 붙인다: 설정에
/// 적어 둔 폴더를 나중에 만들어도 같은 경로가 되게. 풀 수 있는 조상이 없으면 그대로
pub fn real_path(p: &Path) -> PathBuf {
    if let Ok(r) = std::fs::canonicalize(p) {
        return r;
    }
    let mut rest = vec![];
    let mut at = p;
    while let (Some(parent), Some(name)) = (at.parent(), at.file_name()) {
        rest.push(name.to_owned());
        if let Ok(r) = std::fs::canonicalize(parent) {
            return rest.iter().rev().fold(r, |acc, n| acc.join(n));
        }
        at = parent;
    }
    p.to_path_buf()
}

/// `[[defaults]]` 하나 (폴더는 실제 경로로 푼 것)
#[derive(Debug, Clone, PartialEq, Eq)]
struct Rule {
    agent: String,
    path: Option<PathBuf>,
    kind: Option<SessionKind>,
    values: SpecDefault,
}

impl Rule {
    /// 조건 있는 층에서의 앞섬 (클수록 먼저): path·kind 둘 다 > kind만 > path만, 같으면 깊은 폴더. 조건이 없으면(agent만) None
    fn rank(&self) -> Option<(u8, usize)> {
        let depth = self.path.as_ref().map_or(0, |p| p.components().count());
        match (self.path.is_some(), self.kind.is_some()) {
            (true, true) => Some((3, depth)),
            (false, true) => Some((2, 0)),
            (true, false) => Some((1, depth)),
            (false, false) => None,
        }
    }

    fn matches(&self, agent: &str, cwd: &Path, kind: SessionKind) -> bool {
        self.agent == agent && self.kind.is_none_or(|k| k == kind) && self.path.as_ref().is_none_or(|p| cwd.starts_with(p))
    }
}

/// 설정 파일의 agent spec·권한 모드 기본값 전체 (`[[defaults]]`와 `[claude] default_*`). 권한 모드의 처음 실행 답은 여기 없다 (`setup.rs`)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rules {
    rules: Vec<Rule>,
    /// `[claude] default_*` (에이전트마다)
    table: BTreeMap<String, SpecDefault>,
}

impl Rules {
    pub fn of(cfg: &Config) -> Self {
        let rules = cfg
            .defaults
            .iter()
            .map(|r| Rule {
                agent: r.agent.trim().to_string(),
                path: r.path.as_deref().map(|p| real_path(&crate::config::expand_home(p))),
                kind: r.kind,
                values: SpecDefault { model: r.model.clone(), effort: r.effort.clone(), permission_mode: r.permission_mode.clone() },
            })
            .collect();
        let own = |agent: &str| {
            let a = cfg.agent(agent);
            SpecDefault { model: a.default_model, effort: a.default_effort, permission_mode: a.default_permission_mode }
        };
        let table = crate::config::AGENT_SECTIONS.iter().map(|a| (a.to_string(), own(a))).filter(|(_, d)| *d != SpecDefault::default()).collect();
        Self { rules, table }
    }

    /// 조건(path·kind) 있는 항목 가운데 맞는 것의 값: 칸마다 가장 앞서는 항목 ([`Rule::rank`], 같으면 뒤에 적은 것). `cwd`는 실제 경로
    pub fn conditional(&self, agent: &str, cwd: &Path, kind: SessionKind) -> SpecDefault {
        let mut hits: Vec<(&Rule, (u8, usize), usize)> = self
            .rules
            .iter()
            .enumerate()
            .filter(|(_, r)| r.matches(agent, cwd, kind))
            .filter_map(|(i, r)| r.rank().map(|k| (r, k, i)))
            .collect();
        hits.sort_by_key(|(_, k, i)| std::cmp::Reverse((*k, *i)));
        let first = |f: fn(&SpecDefault) -> &Option<String>| hits.iter().find_map(|(r, _, _)| f(&r.values).clone());
        SpecDefault { model: first(|v| &v.model), effort: first(|v| &v.effort), permission_mode: first(|v| &v.permission_mode) }
    }

    /// 조건 없는 값: agent만 적은 항목 (뒤에 적은 것이 이긴다) → `[claude] default_*`
    pub fn base(&self, agent: &str) -> SpecDefault {
        let only = self.rules.iter().rev().filter(|r| r.agent == agent && r.rank().is_none());
        let pick = |f: fn(&SpecDefault) -> &Option<String>| only.clone().find_map(|r| f(&r.values).clone());
        let rules = SpecDefault { model: pick(|v| &v.model), effort: pick(|v| &v.effort), permission_mode: pick(|v| &v.permission_mode) };
        rules.or(&self.table.get(agent).cloned().unwrap_or_default())
    }

    /// 부모 없이 정하는 세션의 값 (main, 흐름 단계·sub의 앞 세션 값이 없는 칸): 조건 있는 항목 → 조건 없는 값
    pub fn own(&self, agent: &str, cwd: &Path, kind: SessionKind) -> SpecDefault {
        self.conditional(agent, cwd, kind).or(&self.base(agent))
    }
}

/// 모든 세션이 같이 보는 설정 파일 기본값 (띄우기 전 세션의 `SessionInfo.spec`·`launchPermissionMode`). 설정 감시가 1초마다 맞춘다.
/// 읽지 못하면 없다
#[derive(Clone, Default)]
pub struct SpecDefaults(Arc<RwLock<Rules>>);

impl SpecDefaults {
    pub fn get(&self) -> Rules {
        self.0.read().unwrap().clone()
    }

    /// [`Rules::own`]
    pub fn own(&self, agent: &str, cwd: &Path, kind: SessionKind) -> SpecDefault {
        self.0.read().unwrap().own(agent, cwd, kind)
    }

    /// [`Rules::conditional`]
    pub fn conditional(&self, agent: &str, cwd: &Path, kind: SessionKind) -> SpecDefault {
        self.0.read().unwrap().conditional(agent, cwd, kind)
    }

    /// 설정 파일을 (다시) 읽었다 (읽지 못했으면 None). 바뀌었나
    pub fn set(&self, cfg: Option<&Config>) -> bool {
        let now = cfg.map(Rules::of).unwrap_or_default();
        let mut g = self.0.write().unwrap();
        if *g == now {
            return false;
        }
        *g = now;
        true
    }
}

/// 다른 세션을 띄우며 고른 에이전트·모델·effort (sub 띄우기, 흐름 넘기기). 고르지 않은 칸은 없다
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pick {
    pub agent: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

impl Pick {
    pub fn is_empty(&self) -> bool {
        self.agent.is_none() && self.model.is_none() && self.effort.is_none()
    }

    /// 사람이 읽는 글: `grok · haiku · effort low` (고르지 않았으면 빈 글)
    pub fn text(&self) -> String {
        let effort = self.effort.as_ref().map(|e| format!("effort {e}"));
        self.agent.iter().chain(&self.model).cloned().chain(effort).collect::<Vec<_>>().join(" · ")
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

    /// 고른 값 (`origin`: 세션 옵션, 또는 그 세션을 띄운 에이전트)
    pub fn picked(pick: &Pick, origin: ValueOrigin) -> Self {
        Self { model: pick.model.clone().map(|v| (v, origin)), effort: pick.effort.clone().map(|v| (v, origin)) }
    }

    /// 흐름의 다음 단계가 물려받을 spec: 에이전트가 이 단계에만 고른 칸(과 고른 모델이 받지 않아 뺀 effort)은 고르지 않았으면 썼을 값
    /// (`unpicked`)으로 되돌린다. 그 뒤 사용자가 바꾼 칸은 바꾼 값 그대로
    pub fn for_next_step(self, unpicked: Option<&SpecFields>) -> Self {
        let Some(u) = unpicked else { return self };
        let field = |now: Option<(String, ValueOrigin)>, before: &Option<(String, ValueOrigin)>| match now {
            Some((v, o)) if o != ValueOrigin::AgentPick => Some((v, o)),
            _ => before.clone(),
        };
        Self { model: field(self.model, &u.model), effort: field(self.effort, &u.effort) }
    }

    pub fn of_spec(s: &porchr_proto::AgentSpec) -> Self {
        let pair = |v: &Option<String>, o: Option<ValueOrigin>| v.clone().map(|v| (v, o.unwrap_or(ValueOrigin::Session)));
        Self { model: pair(&s.model, s.model_origin), effort: pair(&s.effort, s.effort_origin) }
    }

    pub fn to_spec(&self) -> porchr_proto::AgentSpec {
        let ((model, model_origin), (effort, effort_origin)) = (split(&self.model), split(&self.effort));
        porchr_proto::AgentSpec { model, model_origin, effort, effort_origin, ..Default::default() }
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

/// 에이전트 하나의 기억 (`models.json`의 `agents.<이름>`)
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgentModels {
    /// 마지막으로 안 로그인 (에이전트 상태 `login`: 코어가 다시 뜨면 확인이 끝날 때까지 이 값). 없으면 모른다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    login: Option<bool>,
    /// 세션 없이 목록을 받은 때의 CLI 판 (판이 바뀌면 다시 받는다). 세션의 CLI가 알린 목록은 판을 건드리지 않는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    /// 마지막으로 받은 목록 (로그인하지 않은 CLI가 알린 줄어든 목록은 넣지 않는다). 그 CLI가 준 차례 그대로
    #[serde(default)]
    models: Vec<AgentModel>,
}

#[derive(Debug, Default, Serialize)]
struct ModelsFile {
    agents: BTreeMap<String, AgentModels>,
}

/// 읽을 때: 에이전트마다 지금 모양이나 옛 모양(에이전트 → 목록)
#[derive(Deserialize)]
#[serde(untagged)]
enum StoredAgent {
    Old(Vec<AgentModel>),
    Now(AgentModels),
}

#[derive(Deserialize)]
struct StoredFile {
    #[serde(default)]
    agents: BTreeMap<String, StoredAgent>,
}

impl<'de> Deserialize<'de> for ModelsFile {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let f = StoredFile::deserialize(d)?;
        let agents = f
            .agents
            .into_iter()
            .map(|(name, a)| {
                let a = match a {
                    StoredAgent::Old(models) => AgentModels { models, ..Default::default() },
                    StoredAgent::Now(a) => a,
                };
                (name, a)
            })
            .collect();
        Ok(Self { agents })
    }
}

/// 모델 목록 기억. 새 세션은 첫 질문을 보낼 때 에이전트를 띄워서 그 전에는 목록이 없다: 에이전트마다 마지막으로 받은 목록을
/// `<state>/models.json`에 두고 새 세션을 만들 때 낸다 (코어가 다시 떠도). 목록과 같이 로그인과, 세션 없이 목록을 받은 때의 CLI 판을 둔다
/// (`{"agents": {"claude": {"login": true, "version": "2.1.335", "models": [...]}}}`, 옛 모양 `{"agents": {"claude": [...]}}`도 읽는다).
/// 다시 만들 수 있는 것이라 읽지 못하면 비우고 시작한다 (목록이 없으니 다시 받는다). 쓰지 못하면 코어 기록에 남긴다 (판도 남지 않으니 다음
/// 코어 시작 때 다시 받는다)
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

    /// 기억한 목록. 없거나 비었으면 None
    pub fn get(&self, agent: &str) -> Option<Vec<AgentModel>> {
        self.file.lock().unwrap().agents.get(agent).map(|a| a.models.clone()).filter(|m| !m.is_empty())
    }

    /// 마지막으로 안 로그인. 모르면 None
    pub fn login(&self, agent: &str) -> Option<bool> {
        self.file.lock().unwrap().agents.get(agent).and_then(|a| a.login)
    }

    /// 세션 없이 목록을 받은 때의 CLI 판. 받은 적이 없거나 그때 판을 몰랐으면 None
    pub fn version(&self, agent: &str) -> Option<String> {
        self.file.lock().unwrap().agents.get(agent).and_then(|a| a.version.clone())
    }

    /// 로그인한 CLI가 알린 목록 (세션의 CLI): 목록을 바꾸고 로그인을 true로. 판은 건드리지 않는다. 빈 목록은 기억하지 않는다 (로그인도).
    /// 목록이 바뀌었나
    pub fn put(&self, agent: &str, models: &[AgentModel]) -> bool {
        if models.is_empty() {
            return false;
        }
        self.change(agent, |a| {
            a.login = Some(true);
            replace_models(a, models)
        })
    }

    /// 세션 없이 받은 목록: 목록을 바꾸고(비었으면 그대로) 로그인을 true로, 그때의 판을 적는다 (목록이 비어도: 같은 판에서 매번 받지 않게).
    /// 목록이 바뀌었나
    pub fn put_fetched(&self, agent: &str, models: &[AgentModel], version: Option<&str>) -> bool {
        self.change(agent, |a| {
            a.login = Some(true);
            // 판을 모르면(늦거나 모양이 다른 답, 판 확인 전) 적어 둔 판을 그대로 둔다: 지우면 다음 코어 시작 때 또 받는다
            if let Some(v) = version {
                a.version = Some(v.to_string());
            }
            replace_models(a, models)
        })
    }

    /// 로그인만 바꾼다 (로그인하지 않은 CLI가 알린 목록, 로그인 확인). 목록은 그대로
    pub fn set_login(&self, agent: &str, login: bool) {
        self.change(agent, |a| {
            a.login = Some(login);
            false
        });
    }

    /// 한 에이전트를 고치고 바뀌었으면 파일에 쓴다. `f`가 돌려준 값 (목록이 바뀌었나)
    fn change(&self, agent: &str, f: impl FnOnce(&mut AgentModels) -> bool) -> bool {
        let mut g = self.file.lock().unwrap();
        let before = g.agents.get(agent).cloned();
        let mut a = before.clone().unwrap_or_default();
        let models_changed = f(&mut a);
        if before.as_ref() == Some(&a) {
            return false;
        }
        g.agents.insert(agent.to_string(), a);
        if let Some(path) = &self.path {
            if let Err(e) = crate::commands::write_atomic(path, &serde_json::to_vec(&*g).unwrap_or_default()) {
                plog!("{}", t!("spec.models_write_failed", path = path.display(), error = format!("{e:#}")));
            }
        }
        models_changed
    }
}

/// 비지 않은 목록이면 바꾼다. 바뀌었나
fn replace_models(a: &mut AgentModels, models: &[AgentModel]) -> bool {
    if models.is_empty() || a.models == models {
        return false;
    }
    a.models = models.to_vec();
    true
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
        let d = SpecDefault { model: Some("sonnet".into()), effort: Some("medium".into()), permission_mode: None };
        let f = SpecFields::chosen(Some("opus".into()), None).with_defaults(&d);
        assert_eq!(f.model, Some(("opus".into(), ValueOrigin::Session)));
        assert_eq!(f.effort, Some(("medium".into(), ValueOrigin::Config)));
        let sub = SpecFields::chosen(None, Some("low".into())).inherit(&f);
        assert_eq!(sub.model, Some(("opus".into(), ValueOrigin::Session)), "빈 칸은 부모의 값과 출처");
        assert_eq!(sub.effort, Some(("low".into(), ValueOrigin::Session)));
        let defaults = SpecDefaults::default();
        let cfg: Config = toml::from_str("[claude]\ndefault_model = \"haiku\"\n").unwrap();
        assert!(defaults.set(Some(&cfg)));
        assert!(!defaults.set(Some(&cfg)), "같으면 바뀌지 않았다");
        assert_eq!(defaults.get().base("claude").model.as_deref(), Some("haiku"));
        assert!(defaults.set(None), "읽지 못하면 없다");
        assert_eq!(defaults.get().base("claude"), SpecDefault::default());
    }

    fn rules(toml: &str) -> Rules {
        let cfg: Config = toml::from_str(toml).unwrap();
        cfg.validate().unwrap();
        Rules::of(&cfg)
    }

    fn sd(model: Option<&str>, effort: Option<&str>, mode: Option<&str>) -> SpecDefault {
        SpecDefault { model: model.map(String::from), effort: effort.map(String::from), permission_mode: mode.map(String::from) }
    }

    /// 우선 순서 (칸마다): path·kind 둘 다 > kind만 > path만 (깊은 폴더 먼저) > agent만 > [claude] default_*. 조건까지 같으면 뒤에 적은 것
    #[test]
    fn rules_pick_the_most_specific_entry_per_field() {
        use SessionKind::*;
        let r = rules(
            r#"
[claude]
default_model = "haiku"
default_effort = "low"
default_permission_mode = "manual"
[[defaults]]
agent = "claude"
path = "/w/a"
model = "opus"
[[defaults]]
agent = "claude"
kind = "sub"
model = "sonnet"
effort = "medium"
[[defaults]]
agent = "claude"
path = "/w"
kind = "sub"
permission_mode = "plan"
[[defaults]]
agent = "claude"
path = "/w/a"
kind = "sub"
permission_mode = "auto"
[[defaults]]
agent = "claude"
effort = "high"
[[defaults]]
agent = "claude"
effort = "xhigh"
[[defaults]]
agent = "other"
model = "x"
"#,
        );
        let a = Path::new("/w/a/b");
        // main: path만 맞는 항목 (opus), 나머지는 조건 없는 값 (agent만 적은 것의 뒤 xhigh, [claude]의 manual)
        assert_eq!(r.own("claude", a, Main), sd(Some("opus"), Some("xhigh"), Some("manual")));
        assert_eq!(r.conditional("claude", a, Main), sd(Some("opus"), None, None), "조건 있는 층만");
        // sub: kind만 맞는 항목이 path만 맞는 항목보다 먼저 (sonnet), 둘 다 맞는 항목 사이에는 깊은 폴더 (/w/a → auto)
        assert_eq!(r.own("claude", a, Sub), sd(Some("sonnet"), Some("medium"), Some("auto")));
        assert_eq!(r.own("claude", Path::new("/w/c"), Sub).permission_mode.as_deref(), Some("plan"), "/w만 맞으면 /w 항목");
        // 흐름 단계: kind가 sub인 항목은 맞지 않는다
        assert_eq!(r.own("claude", a, Flow), sd(Some("opus"), Some("xhigh"), Some("manual")));
        // 폴더 밖: 조건 없는 값만
        assert_eq!(r.own("claude", Path::new("/elsewhere"), Main), sd(Some("haiku"), Some("xhigh"), Some("manual")));
        assert_eq!(r.base("other"), sd(Some("x"), None, None), "에이전트마다");
        assert_eq!(r.own("claude", Path::new("/w/ab"), Main).model.as_deref(), Some("haiku"), "/w/a는 /w/ab의 위가 아니다 (경로 마디로)");
    }

    #[test]
    fn same_conditions_later_wins_and_home_paths_expand() {
        use SessionKind::*;
        let r = rules("[[defaults]]\nagent = \"claude\"\npath = \"/w\"\nmodel = \"a\"\n[[defaults]]\nagent = \"claude\"\npath = \"/w\"\nmodel = \"b\"\neffort = \"low\"\n[[defaults]]\nagent = \"claude\"\npath = \"/w\"\nmodel = \"c\"\n");
        assert_eq!(r.own("claude", Path::new("/w"), Main), sd(Some("c"), Some("low"), None), "칸마다 뒤에 적은 항목, 그 칸이 없으면 그 앞");
        let home = std::env::var("HOME").unwrap();
        let r = rules("[[defaults]]\nagent = \"claude\"\npath = \"~/x-porchr-test\"\nmodel = \"h\"\n");
        assert_eq!(r.own("claude", &Path::new(&home).join("x-porchr-test/y"), Main).model.as_deref(), Some("h"), "~/는 홈 폴더");
    }

    /// 없는 폴더도 있는 조상의 실제 경로 아래로 (symlink 경로로 적은 폴더를 나중에 만들어도 같게)
    #[test]
    fn real_path_resolves_the_existing_ancestor() {
        let dir = std::env::temp_dir().join(format!("porchr-realpath-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("real")).unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join("link")).unwrap();
        let real = std::fs::canonicalize(dir.join("real")).unwrap();
        assert_eq!(real_path(&dir.join("link/new/deeper")), real.join("new/deeper"), "없는 폴더");
        std::fs::create_dir_all(dir.join("real/new/deeper")).unwrap();
        assert_eq!(real_path(&dir.join("link/new/deeper")), real.join("new/deeper"), "만든 뒤에도 같다");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn config_rejects_bad_defaults_and_pinned() {
        let bad = |t: &str| toml::from_str::<Config>(t).map_err(|e| e.to_string()).and_then(|c| c.validate().map_err(|e| e.to_string())).unwrap_err();
        assert!(bad("[[defaults]]\nmodel = \"opus\"\n").contains("agent"), "agent는 꼭");
        assert!(bad("[[defaults]]\nagent = \" \"\n").contains("agent"));
        assert!(bad("[[defaults]]\nagent = \"claude\"\npath = \"dev/a\"\n").contains("dev/a"), "상대 경로는 받지 않는다");
        assert!(bad("[[defaults]]\nagent = \"claude\"\nkind = \"subs\"\n").contains("subs"), "모르는 종류");
        assert!(bad("[[defaults]]\nagent = \"claude\"\nmodle = \"x\"\n").contains("modle"), "모르는 칸");
        assert!(bad("[[pinned]]\nagent = \"claude\"\nmodel = \"opus\"\n").contains("name"), "pinned에 이름");
        assert!(bad("[[pinned]]\nname = \"x\"\n").contains("agent"));
        let c: Config = toml::from_str("[[pinned]]\nname = \"코딩용\"\nagent = \"claude\"\nmodel = \"opus\"\neffort = \"xhigh\"\npermission_mode = \"auto\"\n[[pinned]]\nname = \"계획\"\nagent = \"codex\"\npermission_mode = \"plan\"\n").unwrap();
        c.validate().unwrap();
        assert_eq!(c.pinned.iter().map(|p| (p.name.as_str(), p.agent.as_str())).collect::<Vec<_>>(), [("코딩용", "claude"), ("계획", "codex")], "적은 차례, 모르는 에이전트도");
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
        assert_eq!(c.login("claude"), Some(true), "목록을 알린 CLI는 로그인했다");
        assert_eq!(c.version("claude"), None, "세션의 CLI가 알린 목록은 판을 적지 않는다");
        std::fs::write(&path, "not json").unwrap();
        assert!(ModelCache::open(path).get("claude").is_none(), "읽지 못하면 비우고 시작한다");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 옛 모양(에이전트 → 목록)도 읽고, 쓸 때는 지금 모양 `{"agents": {"claude": {"login", "version", "models"}}}`
    #[test]
    fn model_cache_reads_the_old_shape_and_writes_the_new_one() {
        let dir = std::env::temp_dir().join(format!("porchr-models-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("models.json");
        std::fs::write(&path, r#"{"agents":{"claude":[{"value":"opus","resolvedModel":"claude-opus-5-5"}],"other":[]}}"#).unwrap();
        let c = ModelCache::open(path.clone());
        assert_eq!(c.get("claude").unwrap()[0].resolved_model.as_deref(), Some("claude-opus-5-5"), "옛 모양의 목록");
        assert_eq!((c.login("claude"), c.version("claude")), (None, None), "옛 모양은 로그인·판을 모른다");
        assert!(c.get("other").is_none(), "빈 목록은 없는 것");
        c.set_login("claude", false);
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(v["agents"]["claude"]["login"], false);
        assert_eq!(v["agents"]["claude"]["models"][0]["value"], "opus", "로그인만 바꾸면 목록은 그대로");
        assert!(v["agents"]["claude"].get("version").is_none(), "모르는 판은 쓰지 않는다");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 세션 없이 받은 목록: 로그인 true와 판을 적는다. 빈 목록이면 목록은 그대로 두고 판은 적는다. 로그인만 바꾸면 목록·판은 그대로
    #[test]
    fn fetched_lists_record_the_version_and_login_changes_keep_the_list() {
        let c = ModelCache::memory();
        assert!(c.put_fetched("claude", &[model("opus", None)], Some("2.1.335")));
        assert_eq!((c.login("claude"), c.version("claude").as_deref()), (Some(true), Some("2.1.335")));
        assert!(!c.put_fetched("claude", &[], Some("2.1.336")), "빈 목록은 목록을 바꾸지 않는다");
        assert_eq!((c.get("claude").unwrap().len(), c.version("claude").as_deref()), (1, Some("2.1.336")), "판은 적는다");
        c.put_fetched("claude", &[model("opus", None)], None);
        assert_eq!(c.version("claude").as_deref(), Some("2.1.336"), "판을 모르면 적어 둔 판 그대로");
        c.set_login("claude", false);
        assert_eq!((c.login("claude"), c.get("claude").unwrap().len(), c.version("claude").as_deref()), (Some(false), 1, Some("2.1.336")));
        assert!(!c.put("claude", &[model("opus", None)]), "같은 목록이면 바뀌지 않았다");
        assert_eq!((c.login("claude"), c.version("claude").as_deref()), (Some(true), Some("2.1.336")), "세션의 CLI가 알리면 로그인 true, 판은 그대로");
        assert!(c.put("claude", &[model("sonnet", None)]));
        assert_eq!(c.get("claude").unwrap()[0].value, "sonnet");
    }
}
