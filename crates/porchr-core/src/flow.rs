//! 흐름 파일: 흐름마다 상태 폴더의 `flows/<id>/`에 흐름 파일(`flow.json`)과 단계마다 보고 Markdown(`NN-이름.md`).
//! 이것이 원본이다 (UI가 없어도 읽고 고칠 수 있다). 코어는 뜰 때 읽고, 바뀔 때마다 통째로 다시 쓴다 (임시 파일 → 이름 바꾸기).
//!
//! - 단계 하나 = main 세션 하나. 단계 이름은 넘길 때 붙인다: 넘기는 쪽이 준 이름, 없으면 흐름 틀(설정 `[flow] steps`)의 차례, 틀이 없거나
//!   끝났으면 "Step N" (porchr가 붙이는 이름은 Claude에게 가는 글에 들어가서 영어 하나). 기본 틀은 없다: 지난 흐름의 단계 이름은 모두
//!   넘기는 쪽이 붙인 작업 이름이었다
//! - 문을 껐을 때 묻지 않는 넘기기는 [`limit_without_allow`] 단계에서 멈춘다 (끝없이 이어지지 않게, 사용자가 `"unlimited"`로 열면 멈추지 않는다)
//! - 보고 파일은 넘기기를 청할 때 쓴다 (사용자가 승인 전에 고칠 수 있다). 다음 단계를 띄울 때 다시 읽어 그 글을 첫 글로 넣는다
//! - 사용자의 문은 그 세션의 권한 요청(id [`GATE_PREFIX`] + 넘기기 id)이다: 답 창을 그대로 쓴다

use anyhow::{Context, Result};
use porchr_proto::{FlowHandoffInfo, FlowInfo, FlowStepInfo, FlowTemplateStep, HandoffBy, HandoffState, PermissionRequest};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "flow.json";

/// 흐름 파일 형식 번호
pub const FORMAT: u32 = 1;

/// 사용자의 문(권한 요청) id 앞부분 (뒤는 넘기기 id). 에이전트가 낸 권한 요청 id와 겹치지 않는다
pub const GATE_PREFIX: &str = "porchr-flow-";

/// 사용자의 문이면 넘기기 id
pub fn gate_handoff(request_id: &str) -> Option<&str> {
    request_id.strip_prefix(GATE_PREFIX)
}

/// 흐름 파일 (`flow.json`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowFile {
    pub format: u32,
    pub flow_id: String,
    pub cwd: PathBuf,
    pub created_ts: u64,
    pub steps: Vec<StepRec>,
    /// 사용자가 흐름을 끝낸 시각 (`flow.end`). 다시 열면(사용자가 넘기면) 없어진다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_ts: Option<u64>,
}

/// 단계 하나
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepRec {
    pub index: u32,
    pub name: String,
    pub session_id: String,
    pub started_ts: u64,
    /// 이 단계가 `/clear` 앞에 쓰던 세션들 (갈린 새 세션이 단계를 잇는다, 오래된 차례)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub earlier_sessions: Vec<String>,
    /// 이 단계의 보고 파일 이름 (흐름 폴더 안)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<HandoffRec>,
}

impl StepRec {
    /// 이 단계의 세션인가 (지금 세션이거나 `/clear` 앞에 쓰던 세션)
    pub fn has(&self, session_id: &str) -> bool {
        self.session_id == session_id || self.earlier_sessions.iter().any(|e| e == session_id)
    }
}

/// 넘기기 하나 (거절하면 지운다: 청한 보고는 그 세션의 도구 호출 기록에 남는다)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffRec {
    pub id: String,
    pub state: HandoffState,
    pub by: HandoffBy,
    /// 사용자가 넘겼으면 그 클라이언트 (원본의 `client`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    /// 사용자의 문을 거쳤나 (에이전트가 넘겼고 문이 켜져 있었다)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gated: bool,
    pub requested_ts: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_ts: Option<u64>,
    pub next_step: String,
    /// 다음 단계가 할 일 (흐름 틀의 desc)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_desc: Option<String>,
    /// 넘기는 쪽이 고른 다음 단계의 에이전트·모델·effort (고르지 않은 칸은 없다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_effort: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub edited: bool,
    /// 다음 단계 세션 id: 띄우기 전에 먼저 적어 둔다 (띄우다 코어가 죽으면 다시 뜰 때 그 세션을 잇는다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_session_id: Option<String>,
}

impl HandoffRec {
    pub fn pick(&self) -> crate::spec::Pick {
        crate::spec::Pick { agent: self.next_agent.clone(), model: self.next_model.clone(), effort: self.next_effort.clone() }
    }
}

/// 흐름 하나 (파일과 폴더)
#[derive(Debug, Clone)]
pub struct Flow {
    pub dir: PathBuf,
    pub file: FlowFile,
}

impl Flow {
    pub fn new(root: &Path, cwd: PathBuf, now: u64) -> Self {
        let flow_id = uuid::Uuid::new_v4().to_string();
        Self { dir: root.join(&flow_id), file: FlowFile { format: FORMAT, flow_id, cwd, created_ts: now, steps: vec![], ended_ts: None } }
    }

    pub fn id(&self) -> &str {
        &self.file.flow_id
    }

    /// 다시 쓴다 (폴더가 없으면 만든다)
    pub fn save(&self) -> Result<()> {
        std::fs::create_dir_all(&self.dir).with_context(|| t!("flow.write_failed", path = self.dir.display()).into_owned())?;
        let path = self.dir.join(FILE_NAME);
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(&self.file)?;
        std::fs::write(&tmp, text + "\n").and_then(|_| std::fs::rename(&tmp, &path)).with_context(|| t!("flow.write_failed", path = path.display()).into_owned())
    }

    /// 그 세션의 단계 (`/clear` 앞에 쓰던 세션도)
    pub fn step_of(&self, session_id: &str) -> Option<&StepRec> {
        self.file.steps.iter().find(|s| s.has(session_id))
    }

    pub fn step_of_mut(&mut self, session_id: &str) -> Option<&mut StepRec> {
        self.file.steps.iter_mut().find(|s| s.has(session_id))
    }

    pub fn last(&self) -> Option<&StepRec> {
        self.file.steps.last()
    }

    /// 보고 파일의 경로
    pub fn report_path(&self, step: &StepRec) -> Option<PathBuf> {
        step.report.as_ref().map(|r| self.dir.join(r))
    }

    pub fn info(&self) -> FlowInfo {
        FlowInfo {
            flow_id: self.file.flow_id.clone(),
            cwd: self.file.cwd.to_string_lossy().into_owned(),
            created_ts: self.file.created_ts,
            path: self.dir.to_string_lossy().into_owned(),
            steps: self
                .file
                .steps
                .iter()
                .map(|s| FlowStepInfo {
                    index: s.index,
                    name: s.name.clone(),
                    session_id: s.session_id.clone(),
                    earlier_session_ids: s.earlier_sessions.clone(),
                    started_ts: s.started_ts,
                    report_path: self.report_path(s).map(|p| p.to_string_lossy().into_owned()),
                    handoff: s.handoff.as_ref().map(|h| FlowHandoffInfo {
                        handoff_id: h.id.clone(),
                        state: h.state,
                        by: h.by,
                        requested_ts: h.requested_ts,
                        approved_ts: h.approved_ts,
                        next_step: h.next_step.clone(),
                        edited: h.edited,
                    }),
                })
                .collect(),
            ended_ts: self.file.ended_ts,
        }
    }
}

/// 상태 폴더의 흐름들 (`flows/`)
#[derive(Debug, Default)]
pub struct Flows {
    pub root: PathBuf,
    pub map: BTreeMap<String, Flow>,
}

impl Flows {
    /// 읽는다. 읽지 못한 흐름은 건너뛰고 코어 기록에 남긴다 (폴더는 그대로 둔다)
    pub fn load(root: PathBuf) -> Self {
        let mut map = BTreeMap::new();
        if let Ok(rd) = std::fs::read_dir(&root) {
            for ent in rd.flatten() {
                let dir = ent.path();
                let path = dir.join(FILE_NAME);
                if !path.is_file() {
                    continue;
                }
                let read = std::fs::read_to_string(&path).map_err(anyhow::Error::from).and_then(|t| Ok(serde_json::from_str::<FlowFile>(&t)?));
                match read {
                    Ok(f) if f.format > FORMAT => plog!("{}", t!("flow.newer_format", path = path.display(), format = f.format, max = FORMAT)),
                    Ok(f) => {
                        map.insert(f.flow_id.clone(), Flow { dir, file: f });
                    }
                    Err(e) => plog!("{}", t!("flow.read_failed", path = path.display(), error = format!("{e:#}"))),
                }
            }
        }
        Self { root, map }
    }

    /// 그 세션이 단계인 흐름
    pub fn of_session(&self, session_id: &str) -> Option<&Flow> {
        self.map.values().find(|f| f.step_of(session_id).is_some())
    }

    pub fn of_session_mut(&mut self, session_id: &str) -> Option<&mut Flow> {
        self.map.values_mut().find(|f| f.step_of(session_id).is_some())
    }

    /// 그 넘기기가 든 흐름과 그 단계의 세션
    pub fn of_handoff(&self, handoff_id: &str) -> Option<(&Flow, &StepRec)> {
        self.map.values().find_map(|f| f.file.steps.iter().find(|s| s.handoff.as_ref().is_some_and(|h| h.id == handoff_id)).map(|s| (f, s)))
    }

    /// 흐름 id나 겹치지 않는 앞부분(4글자 이상)으로 찾는다
    pub fn find(&self, key: &str) -> Option<&Flow> {
        if let Some(f) = self.map.get(key) {
            return Some(f);
        }
        if key.len() < 4 {
            return None;
        }
        let found: Vec<&Flow> = self.map.values().filter(|f| f.id().starts_with(key)).collect();
        match found.as_slice() {
            [one] => Some(one),
            _ => None,
        }
    }

    /// 만든 차례
    pub fn infos(&self) -> Vec<FlowInfo> {
        let mut v: Vec<FlowInfo> = self.map.values().map(Flow::info).collect();
        v.sort_by_key(|f| f.created_ts);
        v
    }
}

/// 흐름 틀: 설정 `[flow] steps` (빈 이름은 뺀다). 정하지 않았으면 비었다
pub fn template(config: &crate::config::FlowConfig) -> Vec<FlowTemplateStep> {
    config
        .steps
        .iter()
        .filter(|s| !s.name.trim().is_empty())
        .map(|s| FlowTemplateStep { name: s.name.trim().to_string(), desc: s.desc.clone().filter(|d| !d.trim().is_empty()) })
        .collect()
}

/// 묻지 않는 넘기기 상한의 기본 (설정 `[flow] max_steps_without_allow`도 `[flow] steps`도 없을 때): 가장 길게 계획한 지난 흐름의 단계 수
pub const DEFAULT_STEPS_WITHOUT_ALLOW: u32 = 10;

/// 문을 껐을 때 묻지 않고 넘기는 흐름의 단계 수 상한 (None: 상한 없음): 이 단계에 닿은 흐름에서는 에이전트가 넘기지 못한다.
/// `[flow] max_steps_without_allow`(수는 1 이상으로, `"unlimited"`면 상한 없음) > 흐름 틀(`[flow] steps`)의 단계 수 >
/// [`DEFAULT_STEPS_WITHOUT_ALLOW`]. 수와 틀을 둘 다 정했으면 작은 것
pub fn limit_without_allow(config: &crate::config::FlowConfig, template: &[FlowTemplateStep]) -> Option<u32> {
    use porchr_proto::StepLimit;
    let steps = (!template.is_empty()).then_some(template.len() as u32);
    match (config.max_steps_without_allow, steps) {
        (Some(StepLimit::Unlimited(_)), _) => None,
        (Some(StepLimit::Steps(m)), Some(t)) => Some(m.max(1).min(t)),
        (Some(StepLimit::Steps(m)), None) => Some(m.max(1)),
        (None, Some(t)) => Some(t),
        (None, None) => Some(DEFAULT_STEPS_WITHOUT_ALLOW),
    }
}

/// 이름 없는 단계의 이름 (틀 밖)
/// porchr가 붙이는 이름은 영어 하나: 다음 단계의 첫 글·도구 결과(Claude에게 가는 글)에 들어간다
pub fn numbered(index: u32) -> String {
    format!("Step {index}")
}

/// 첫 단계(아직 흐름에 없는 세션)의 이름: 준 이름 > 틀의 첫 단계 > "Step 1"
pub fn first_name(template: &[FlowTemplateStep], given: Option<&str>) -> String {
    given.map(str::trim).filter(|g| !g.is_empty()).map(String::from).or_else(|| template.first().map(|s| s.name.clone())).unwrap_or_else(|| numbered(1))
}

/// 다음 단계의 이름과 할 일. 준 이름이 있으면 그것(틀에 같은 이름이 있으면 그 할 일). 없으면 틀에서 지금 단계 다음:
/// 지금 단계 이름이 틀에 있으면 그 다음, 없으면 번호 차례(단계 n → 틀의 n+1째), 틀이 끝났으면 "Step n+1"
pub fn next_step(template: &[FlowTemplateStep], current_name: &str, current_index: u32, given: Option<&str>) -> (String, Option<String>) {
    let desc_of = |name: &str| template.iter().find(|s| s.name == name).and_then(|s| s.desc.clone());
    if let Some(g) = given.map(str::trim).filter(|g| !g.is_empty()) {
        return (g.to_string(), desc_of(g));
    }
    let pos = template.iter().position(|s| s.name == current_name).map(|p| p + 1).unwrap_or(current_index as usize);
    match template.get(pos) {
        Some(s) => (s.name.clone(), s.desc.clone()),
        None => (numbered(current_index + 1), None),
    }
}

/// 보고 파일 이름: `NN-이름.md` (이름의 띄어쓰기는 `-`, 경로·파일 시스템에 쓸 수 없는 글자는 뺀다, 길면 자른다)
pub fn report_file_name(index: u32, name: &str) -> String {
    let mut slug = String::new();
    for c in name.trim().chars() {
        if c.is_whitespace() || c == '-' || c == '_' {
            if !slug.ends_with('-') && !slug.is_empty() {
                slug.push('-');
            }
        } else if c.is_alphanumeric() {
            slug.push(c);
        }
        if slug.chars().count() >= 40 {
            break;
        }
    }
    let slug = slug.trim_end_matches('-');
    let slug = if slug.is_empty() { "step" } else { slug };
    format!("{index:02}-{slug}.md")
}

/// 사용자의 문: 그 세션의 권한 요청 (답 창을 그대로 쓴다). 제목·답 이름은 사용자 글 언어, 보고는 그대로 보인다
pub fn gate_request(flow: &Flow, step: &StepRec, h: &HandoffRec, report: &str, next_index: u32, left: Option<&str>) -> PermissionRequest {
    use porchr_proto::{ContentBlock, PermissionOption, PermissionOptionKind, ToolCallContent, ToolCallUpdate, ToolKind};
    let request_id = format!("{GATE_PREFIX}{}", h.id);
    let path = flow.report_path(step).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let title = t!("flow.gate_title", from = step.index, from_name = step.name, to = next_index, to_name = h.next_step).into_owned();
    // 에이전트가 고른 모델·effort도 승인할 것이다
    let title = match h.pick() {
        p if p.is_empty() => title,
        p => t!("flow.gate_picked", title = title, spec = p.text()).into_owned(),
    };
    // 남은 백그라운드 작업을 두고 넘기는 것도 승인할 것이다
    let title = match left {
        Some(tasks) => t!("flow.gate_leaves", title = title, tasks = tasks).into_owned(),
        None => title,
    };
    let about = serde_json::json!({
        "flowId": flow.id(),
        "handoffId": h.id,
        "reportPath": path,
        "from": {"index": step.index, "name": step.name, "sessionId": step.session_id},
        "next": {"index": next_index, "name": h.next_step},
    });
    PermissionRequest {
        request_id: request_id.clone(),
        tool_call: ToolCallUpdate {
            tool_call_id: request_id,
            kind: Some(ToolKind::Other),
            title: Some(title),
            content: Some(vec![ToolCallContent::Content { content: ContentBlock::text(report.to_string()) }]),
            raw_input: Some(serde_json::json!({"flowId": flow.id(), "handoffId": h.id, "reportPath": path, "nextStep": h.next_step, "report": report})),
            ..Default::default()
        },
        options: vec![
            PermissionOption { option_id: "approve".into(), name: t!("flow.gate_approve").into_owned(), kind: PermissionOptionKind::AllowOnce },
            PermissionOption { option_id: "edit".into(), name: t!("flow.gate_edit").into_owned(), kind: PermissionOptionKind::AllowOnce },
            PermissionOption { option_id: "reject".into(), name: t!("flow.gate_reject").into_owned(), kind: PermissionOptionKind::RejectOnce },
        ],
        meta: Some(serde_json::json!({"porchr": {"flowHandoff": about}})),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tpl(names: &[(&str, Option<&str>)]) -> Vec<FlowTemplateStep> {
        names.iter().map(|(n, d)| FlowTemplateStep { name: n.to_string(), desc: d.map(String::from) }).collect()
    }

    #[test]
    fn there_is_no_default_template_and_steps_are_numbered() {
        let cfg = crate::config::FlowConfig::default();
        let t = template(&cfg);
        assert!(t.is_empty(), "기본 틀은 없다");
        assert_eq!(first_name(&t, None), "Step 1");
        assert_eq!(first_name(&t, Some("조사")), "조사");
        assert_eq!(next_step(&t, "Step 1", 1, None), ("Step 2".to_string(), None), "준 이름이 없으면 Step N (영어 하나)");
        assert_eq!(next_step(&t, "조사", 1, None), ("Step 2".to_string(), None));
        assert_eq!(next_step(&t, "조사", 1, Some(" 설계 ")), ("설계".to_string(), None), "준 이름이 먼저");
        let blank = crate::config::FlowConfig { steps: vec![crate::config::FlowStepDef { name: " ".into(), desc: Some("x".into()) }], ..Default::default() };
        assert!(template(&blank).is_empty(), "빈 이름은 뺀다");
    }

    #[test]
    fn the_unasked_handoff_limit() {
        use crate::config::FlowConfig;
        use porchr_proto::StepLimit;
        let with = |l: StepLimit| FlowConfig { max_steps_without_allow: Some(l), ..Default::default() };
        let three = tpl(&[("a", None), ("b", None), ("c", None)]);
        assert_eq!(limit_without_allow(&FlowConfig::default(), &[]), Some(10), "기본 10");
        assert_eq!(limit_without_allow(&FlowConfig::default(), &three), Some(3), "틀을 정하면 그 단계 수 (지금까지처럼)");
        assert_eq!(limit_without_allow(&with(StepLimit::Steps(2)), &[]), Some(2));
        assert_eq!(limit_without_allow(&with(StepLimit::Steps(2)), &three), Some(2), "둘 다 정하면 작은 것");
        assert_eq!(limit_without_allow(&with(StepLimit::Steps(12)), &three), Some(3));
        assert_eq!(limit_without_allow(&with(StepLimit::Steps(0)), &[]), Some(1), "0은 1로");
        assert_eq!(limit_without_allow(&with(StepLimit::UNLIMITED), &[]), None, "상한 없음");
        assert_eq!(limit_without_allow(&with(StepLimit::UNLIMITED), &three), None, "틀을 정해도 상한 없음 (틀 뒤는 Step N)");
    }

    #[test]
    fn steps_are_named_from_the_template_or_given() {
        let t = tpl(&[("조사", Some("찾기")), ("설계", None), ("구현", Some("만들기"))]);
        assert_eq!(first_name(&t, None), "조사");
        assert_eq!(first_name(&t, Some(" 따로 ")), "따로");
        assert_eq!(first_name(&[], None), "Step 1");
        assert_eq!(next_step(&t, "조사", 1, None), ("설계".to_string(), None), "틀에서 다음");
        assert_eq!(next_step(&t, "설계", 2, None), ("구현".to_string(), Some("만들기".to_string())));
        assert_eq!(next_step(&t, "구현", 3, None), ("Step 4".to_string(), None), "틀이 끝나면 번호");
        assert_eq!(next_step(&t, "엉뚱한 이름", 1, None), ("설계".to_string(), None), "틀에 없는 이름이면 번호 차례");
        assert_eq!(next_step(&t, "조사", 1, Some("구현")), ("구현".to_string(), Some("만들기".to_string())), "준 이름이 틀에 있으면 그 할 일");
        assert_eq!(next_step(&t, "조사", 1, Some("마무리")), ("마무리".to_string(), None));
    }

    #[test]
    fn report_file_names_are_safe() {
        assert_eq!(report_file_name(1, "요청 파악"), "01-요청-파악.md");
        assert_eq!(report_file_name(12, "a/b: c?"), "12-ab-c.md");
        assert_eq!(report_file_name(3, " ../.. "), "03-step.md");
        assert_eq!(report_file_name(2, "Orchestration plan"), "02-Orchestration-plan.md");
        assert!(report_file_name(4, &"가".repeat(100)).chars().count() < 50);
    }

    #[test]
    fn the_flow_file_is_the_source() {
        let root = std::env::temp_dir().join(format!("porchr-flow-test-{}", uuid::Uuid::new_v4()));
        let mut f = Flow::new(&root, PathBuf::from("/w"), 1);
        f.file.steps.push(StepRec { index: 1, name: "요청 파악".into(), session_id: "s1".into(), started_ts: 1, earlier_sessions: vec!["s0".into()], report: Some("01-요청-파악.md".into()), handoff: None });
        f.file.ended_ts = Some(7);
        f.save().unwrap();
        std::fs::create_dir_all(root.join("broken")).unwrap();
        std::fs::write(root.join("broken").join(FILE_NAME), "{망가짐").unwrap();
        let flows = Flows::load(root.clone());
        assert_eq!(flows.map.len(), 1, "읽지 못한 흐름은 건너뛴다");
        let again = flows.of_session("s1").unwrap();
        assert_eq!(again.file, f.file);
        assert!(flows.of_session("s0").is_some(), "/clear 앞 세션도 그 단계");
        assert_eq!(flows.find(&f.id()[..6]).map(Flow::id), Some(f.id()), "앞부분으로 찾는다");
        let info = again.info();
        assert_eq!(info.steps[0].report_path.as_deref(), Some(root.join(f.id()).join("01-요청-파악.md").to_str().unwrap()));
        assert_eq!(info.ended_ts, Some(7), "끝난 시각도 흐름 파일에서");
        // 옛 흐름 파일(끝난 시각 칸이 없다)도 읽는다
        let old: FlowFile = serde_json::from_str(r#"{"format":1,"flowId":"x","cwd":"/w","createdTs":1,"steps":[]}"#).unwrap();
        assert_eq!(old.ended_ts, None);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
