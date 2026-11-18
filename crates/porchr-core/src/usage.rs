//! 구독 사용량 모으기 (로드맵 U-c).
//!
//! 에이전트 CLI는 API 응답마다 구독 사용률을 알린다 (Claude: `rate_limit_event`, 어댑터가 `rate_limit` 이벤트로 남긴다). 어느 세션이
//! 알렸든 에이전트마다 가장 최근 값을 모아 `usage.get`으로 준다: 머리줄·한도 패널이 아직 턴을 돌지 않은 세션에서도 지금 사용률을 보인다.
//! porchr는 회사 API를 직접 부르지 않는다: 값은 에이전트 CLI가 준 것뿐이다.
//!
//! 내용(`rate_limit`)이 앞 값과 다를 때만 모든 연결에 `usage.changed`를 보낸다. 같은 값이면 받은 때·세션만 고친다 (같은 값이 API 응답마다
//! 온다). 모으는 것은 에이전트가 알린 이벤트뿐이다 (`AgentSink::event`): `/clear`로 가른 새 세션 머리줄에 코어가 다시 내는 앞 세션의 값은
//! 받은 값이 아니다 (그사이 다른 세션이 알린 새 값을 옛 값으로 되돌리지 않게).
//!
//! 새로 고침 (로드맵 U-g, porchr#14): 에이전트가 알리는 것은 그 CLI가 API를 부를 때뿐이라 porchr 세션이 다 쉬는 동안 바깥(터미널·claude.ai·다른
//! 기기)에서 쓴 몫은 안 보인다. 그래서 UI가 세션을 구독할 때·`usage.get` 때 코어가 떠 있는 CLI에 묻고([`crate::hub`]의 `refresh_usage`)
//! 답을 앞 값과 합친다 ([`merge`]: CLI가 주지 않는 창 상태·추가 사용량은 앞 값). 에이전트마다 간격 안에는 다시 묻지 않는다 ([`UsageStore::claim_ask`]).
//!
//! 코어가 다시 떠도 남게 `<state>/usage.json`에 둔다 (`usage.get` 결과 모양). 내용이 바뀔 때만 쓴다: 그래서 다시 뜬 코어의 받은 때·세션은
//! 그 값이 처음 온 때·세션이다. 쓰지 못했으면 다음에 받을 때(같은 값이어도) 다시 쓴다. 다시 만들 수 있는 것이라 읽지 못하면 비우고
//! 시작한다 (`commands.json`과 같은 대접): 파일이 없는 것만 조용히, 다른 읽기 오류·깨진 내용은 코어 기록에 남긴다.

use porchr_proto::rpc::{AgentUsage, UsageResult, UsageSource};
use porchr_proto::{RateLimit, RateWindow};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub struct UsageStore {
    /// 없으면 메모리에만 둔다 (시험)
    path: Option<PathBuf>,
    agents: Mutex<Agents>,
}

#[derive(Default)]
struct Agents {
    /// 에이전트 이름 → 가장 최근 값
    latest: BTreeMap<String, AgentUsage>,
    /// 바뀐 값을 아직 `usage.json`에 쓰지 못했다: 다음에 받을 때 같은 값이어도 다시 쓴다
    unsaved: bool,
    /// 에이전트마다 코어가 마지막으로 CLI에 사용률을 물은 때 (밀리초, 로드맵 U-g). 코어가 다시 뜨면 비어 있다
    asked: BTreeMap<String, u64>,
    /// 묻기가 실패해 코어 기록에 남긴 에이전트 (코어가 뜬 동안 한 번만 남긴다)
    warned: BTreeSet<String>,
}

impl UsageStore {
    pub fn open(path: PathBuf) -> Self {
        let (saved, warning) = load(&path);
        if let Some(w) = warning {
            plog!("{w}");
        }
        let latest = saved.agents.into_iter().map(|u| (u.agent.clone(), u)).collect();
        Self { path: Some(path), agents: Mutex::new(Agents { latest, ..Default::default() }) }
    }

    pub fn memory() -> Self {
        Self { path: None, agents: Mutex::new(Agents::default()) }
    }

    /// 지금 값: 에이전트 이름순. 받은 적이 없으면 빈 목록
    pub fn get(&self) -> UsageResult {
        UsageResult { agents: self.agents.lock().unwrap().latest.values().cloned().collect() }
    }

    /// 에이전트가 알린 `rate_limit` 이벤트 하나. 내용이 앞 값과 다르면 파일에 쓰고 `changed`를 부른다. 같은 값이면 앞에 쓰지 못한
    /// 것만 다시 쓴다. 잠금 안에서 불러서 알림 차례가 바뀐 차례와 같다 (두 세션이 같이 남겨도)
    pub fn note(&self, agent: &str, rate_limit: &RateLimit, ts: u64, session_id: &str, changed: impl FnOnce(&AgentUsage)) {
        let mut g = self.agents.lock().unwrap();
        let now = AgentUsage { agent: agent.to_string(), rate_limit: rate_limit.clone(), ts, session_id: session_id.to_string(), source: UsageSource::Event };
        self.put(&mut g, now, changed);
    }

    /// 코어가 CLI에 물어 받은 값 (로드맵 U-g): 앞 값과 합친다 ([`merge`]). 받은 때·세션은 답을 받은 때와 답한 프로세스의 세션. 나머지는
    /// [`Self::note`]와 같다 (내용이 앞 값과 다를 때만 쓰고 `changed`). 물은 뒤(`asked_at` 뒤)에 에이전트가 알린 값이 이미 왔으면 그것이 더
    /// 새롭다: 답은 버린다 (도는 턴의 이벤트를 늦게 온 답이 되돌리지 않게, 합치기 전 검토 R4)
    pub fn note_asked(&self, agent: &str, got: &RateLimit, ts: u64, asked_at: u64, session_id: &str, changed: impl FnOnce(&AgentUsage)) {
        let mut g = self.agents.lock().unwrap();
        if g.latest.get(agent).is_some_and(|u| u.source == UsageSource::Event && u.ts >= asked_at) {
            return;
        }
        let rate_limit = merge(g.latest.get(agent).map(|u| &u.rate_limit), got);
        let now = AgentUsage { agent: agent.to_string(), rate_limit, ts, session_id: session_id.to_string(), source: UsageSource::GetUsage };
        self.put(&mut g, now, changed);
    }

    /// 지금 그 에이전트에 물어도 되나 (로드맵 U-g): 마지막으로 물은 때와 마지막으로 받은 값의 때 모두에서 `gap_ms`가 지났으면 물은 때를
    /// `now_ms`로 적고 true. 받은 적도 물은 적도 없으면 묻는다
    pub fn claim_ask(&self, agent: &str, now_ms: u64, gap_ms: u64) -> bool {
        let mut g = self.agents.lock().unwrap();
        let last = g.asked.get(agent).copied().into_iter().chain(g.latest.get(agent).map(|u| u.ts)).max();
        if last.is_some_and(|t| now_ms.saturating_sub(t) < gap_ms) {
            return false;
        }
        g.asked.insert(agent.to_string(), now_ms);
        true
    }

    /// 물으려다 아무 프로세스에도 보내지 못했다: `claim_ask`가 적은 그 물은 때를 지운다 (다음 계기에 다시 묻게, 합치기 전 검토 R5)
    pub fn release_ask(&self, agent: &str, asked_at: u64) {
        let mut g = self.agents.lock().unwrap();
        if g.asked.get(agent) == Some(&asked_at) {
            g.asked.remove(agent);
        }
    }

    /// 그 에이전트에 묻기가 실패했다: 코어가 뜬 동안 처음이면 true (코어 기록에 한 번만 남긴다)
    pub fn first_failure(&self, agent: &str) -> bool {
        self.agents.lock().unwrap().warned.insert(agent.to_string())
    }

    /// 잠금 안에서 값 하나를 넣는다: 내용이 앞 값과 다르면 파일에 쓰고 `changed`, 같으면 앞에 쓰지 못한 것만 다시 쓴다
    fn put(&self, g: &mut Agents, now: AgentUsage, changed: impl FnOnce(&AgentUsage)) {
        let same = g.latest.get(&now.agent).is_some_and(|u| u.rate_limit == now.rate_limit);
        g.latest.insert(now.agent.clone(), now.clone());
        if same && !g.unsaved {
            return;
        }
        if let Some(path) = &self.path {
            let file = UsageResult { agents: g.latest.values().cloned().collect() };
            let written = crate::commands::write_atomic(path, &serde_json::to_vec(&file).unwrap_or_default());
            if let Err(e) = &written {
                plog!("{}", t!("usage.write_failed", path = path.display(), error = e));
            }
            g.unsaved = written.is_err();
        }
        if !same {
            changed(&now);
        }
    }
}

/// 창 차례: `five_hour`, `seven_day`, 나머지 이름순 (어댑터가 이벤트에 정한 차례와 같다)
fn window_rank(name: &str) -> (u8, &str) {
    match name {
        "five_hour" => (0, name),
        "seven_day" => (1, name),
        _ => (2, name),
    }
}

/// 코어가 물은 답(`got`)을 앞 값(`prev`)과 합친다 (로드맵 U-g). 답의 창(쓴 비율·풀리는 때)이 이긴다. 받는 창은 `five_hour`·`seven_day`와 앞 값에
/// 이미 있는 창뿐이다 (그 밖은 실험 엔드포인트의 다른 칸일 수 있다: 이벤트가 알린 창 목록이 기준, 합치기 전 검토 R6). 답이 주지 않는 것은 앞 값에서:
/// - 창마다 상태: 같은 창이고 풀리는 때가 같을 때만 (창이 풀려 새로 시작했으면 앞 상태는 낡았다)
/// - 답에 없는 창: 앞 값 그대로 (다음 이벤트가 통째로 바꾼다)
/// - 맨 위 상태·풀리는 때: 가장 가까운 한도(`limitType`)의 창이 답에 있고 풀리는 때가 바뀌었으면 상태는 비우고 풀리는 때는 그 창의 새 값,
///   아니면 앞 값
/// - 가장 가까운 한도의 종류·추가 사용량: 앞 값
fn merge(prev: Option<&RateLimit>, got: &RateLimit) -> RateLimit {
    let known = |name: &str| matches!(name, "five_hour" | "seven_day") || prev.is_some_and(|p| p.windows.iter().any(|w| w.name == name));
    let mut got = got.clone();
    got.windows.retain(|w| known(&w.name));
    let Some(prev) = prev else { return got };
    let before = |name: &str| prev.windows.iter().find(|p| p.name == name);
    let renewed = |w: &RateWindow| before(&w.name).is_some_and(|p| p.resets_at != w.resets_at);
    let mut windows: Vec<RateWindow> = got
        .windows
        .iter()
        .map(|w| {
            let status = w.status.clone().or_else(|| before(&w.name).filter(|_| !renewed(w)).and_then(|p| p.status.clone()));
            RateWindow { status, ..w.clone() }
        })
        .collect();
    windows.extend(prev.windows.iter().filter(|p| !got.windows.iter().any(|w| w.name == p.name)).cloned());
    windows.sort_by(|a, b| window_rank(&a.name).cmp(&window_rank(&b.name)));
    let nearest = prev.limit_type.as_deref().and_then(|l| got.windows.iter().find(|w| w.name == l));
    let (status, resets_at) = match nearest {
        Some(w) if renewed(w) => (None, w.resets_at),
        _ => (prev.status.clone(), prev.resets_at),
    };
    let of = |name: &str| windows.iter().find(|w| w.name == name).and_then(|w| w.utilization);
    RateLimit {
        status,
        five_hour: of("five_hour").or(prev.five_hour),
        seven_day: of("seven_day").or(prev.seven_day),
        resets_at,
        windows: windows.clone(),
        limit_type: prev.limit_type.clone(),
        overage_status: prev.overage_status.clone(),
        overage_disabled_reason: prev.overage_disabled_reason.clone(),
        using_overage: prev.using_overage,
    }
}

/// 남겨 둔 값과 코어 기록에 남길 말 (읽지 못했으면 빈 값)
fn load(path: &Path) -> (UsageResult, Option<String>) {
    match std::fs::read(path) {
        Ok(b) => match serde_json::from_slice::<UsageResult>(&b) {
            Ok(saved) => (saved, None),
            Err(e) => (UsageResult::default(), Some(t!("usage.read_failed", path = path.display(), error = e).into_owned())),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (UsageResult::default(), None),
        Err(e) => (UsageResult::default(), Some(t!("usage.read_failed", path = path.display(), error = e).into_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rate(five: f64) -> RateLimit {
        RateLimit {
            status: Some("allowed".into()),
            five_hour: Some(five),
            seven_day: Some(0.22),
            resets_at: Some(1794733800),
            windows: vec![
                RateWindow { name: "five_hour".into(), utilization: Some(five), resets_at: Some(1794733800), status: Some("allowed".into()) },
                RateWindow { name: "seven_day".into(), utilization: Some(0.22), resets_at: Some(1795021200), status: Some("allowed".into()) },
            ],
            limit_type: Some("five_hour".into()),
            overage_status: Some("rejected".into()),
            overage_disabled_reason: Some("org_level_disabled_until".into()),
            using_overage: Some(false),
        }
    }

    /// 부른 `changed`의 값들
    fn note(u: &UsageStore, agent: &str, r: &RateLimit, ts: u64, session: &str) -> Vec<AgentUsage> {
        let mut seen = vec![];
        u.note(agent, r, ts, session, |a| seen.push(a.clone()));
        seen
    }

    #[test]
    fn latest_per_agent_and_changed_only_when_the_value_differs() {
        let u = UsageStore::memory();
        assert_eq!(u.get(), UsageResult { agents: vec![] }, "받은 적 없으면 빈 목록");
        let first = note(&u, "claude", &rate(0.09), 10, "s1");
        assert_eq!(first, [AgentUsage { agent: "claude".into(), rate_limit: rate(0.09), ts: 10, session_id: "s1".into(), source: UsageSource::Event }], "처음 값은 바뀐 것");
        // 다른 세션이 같은 값: 알리지 않고 받은 때·세션만 고친다
        assert!(note(&u, "claude", &rate(0.09), 20, "s2").is_empty());
        assert_eq!(u.get().agents, [AgentUsage { agent: "claude".into(), rate_limit: rate(0.09), ts: 20, session_id: "s2".into(), source: UsageSource::Event }]);
        // 값이 다르면 알린다 (창 하나의 상태만 달라도)
        let mut warn = rate(0.09);
        warn.windows[1].status = Some("allowed_warning".into());
        assert_eq!(note(&u, "claude", &warn, 30, "s1").len(), 1);
        assert_eq!(note(&u, "claude", &rate(0.10), 40, "s1").len(), 1);
        // 에이전트마다 따로, 이름순
        assert_eq!(note(&u, "codex", &rate(0.5), 50, "s3").len(), 1);
        assert_eq!(note(&u, "aider", &rate(0.10), 60, "s4").len(), 1, "다른 에이전트의 같은 값은 그 에이전트에는 처음");
        let names: Vec<String> = u.get().agents.into_iter().map(|a| a.agent).collect();
        assert_eq!(names, ["aider", "claude", "codex"]);
    }

    /// 로드맵 U-g: CLI에 물은 값(`get_usage`)은 창마다 쓴 비율·풀리는 때만 온다. 앞 값과 합친다
    fn asked(windows: &[(&str, f64, u64)]) -> RateLimit {
        let windows: Vec<RateWindow> = windows.iter().map(|(n, u, t)| RateWindow { name: (*n).into(), utilization: Some(*u), resets_at: Some(*t), status: None }).collect();
        let of = |name: &str| windows.iter().find(|w| w.name == name).and_then(|w| w.utilization);
        RateLimit { five_hour: of("five_hour"), seven_day: of("seven_day"), windows: windows.clone(), ..Default::default() }
    }

    #[test]
    fn asked_values_keep_what_the_cli_does_not_give() {
        let mut prev = rate(0.09);
        prev.windows[1].status = Some("allowed_warning".into());
        prev.windows.push(RateWindow { name: "seven_day_opus".into(), utilization: Some(0.5), resets_at: Some(1795021200), status: Some("allowed".into()) });
        // 같은 풀리는 때: 창 상태·맨 위 값·추가 사용량은 앞 값, 쓴 비율은 답. 답에 없는 창은 앞 값 그대로, 차례는 정해진 차례
        let got = merge(Some(&prev), &asked(&[("seven_day", 0.25, 1795021200), ("five_hour", 0.45, 1794733800)]));
        let mut want = prev.clone();
        (want.five_hour, want.seven_day) = (Some(0.45), Some(0.25));
        (want.windows[0].utilization, want.windows[1].utilization) = (Some(0.45), Some(0.25));
        assert_eq!(got, want);
        // 5시간 창이 풀려 새로 시작했다 (풀리는 때가 바뀌었다): 그 창의 상태와 맨 위 상태는 낡았다. 맨 위 풀리는 때는 그 창의 새 값
        let mut limited = prev.clone();
        (limited.status, limited.windows[0].status) = (Some("rejected".into()), Some("rejected".into()));
        let got = merge(Some(&limited), &asked(&[("five_hour", 0.02, 1794751800), ("seven_day", 0.25, 1795021200)]));
        assert_eq!((got.status, got.resets_at, got.limit_type.as_deref()), (None, Some(1794751800), Some("five_hour")));
        assert_eq!(got.windows[0], RateWindow { name: "five_hour".into(), utilization: Some(0.02), resets_at: Some(1794751800), status: None });
        assert_eq!(got.windows[1].status.as_deref(), Some("allowed_warning"), "7일 창은 그대로라 상태도 그대로");
        assert_eq!((got.overage_status.as_deref(), got.using_overage), (Some("rejected"), Some(false)));
        // 앞 값이 없으면 답 그대로 (상태 없이)
        let only = asked(&[("five_hour", 0.1, 1794733800)]);
        assert_eq!(merge(None, &only), only);
    }

    #[test]
    fn asked_values_are_noted_with_their_source_and_notify_only_on_change() {
        let u = UsageStore::memory();
        note(&u, "claude", &rate(0.09), 10, "s1");
        let mut seen = vec![];
        // 이벤트와 같은 값(같은 계정 값): 알리지 않고 받은 때·세션·출처만
        u.note_asked("claude", &asked(&[("five_hour", 0.09, 1794733800), ("seven_day", 0.22, 1795021200)]), 20, 15, "s2", |a| seen.push(a.clone()));
        assert!(seen.is_empty());
        let now = &u.get().agents[0];
        assert_eq!((now.ts, now.session_id.as_str(), now.source, &now.rate_limit), (20, "s2", UsageSource::GetUsage, &rate(0.09)));
        // 바깥에서 쓴 몫: 알린다
        u.note_asked("claude", &asked(&[("five_hour", 0.45, 1794733800), ("seven_day", 0.22, 1795021200)]), 30, 25, "s2", |a| seen.push(a.clone()));
        assert_eq!(seen.iter().map(|a| (a.rate_limit.five_hour, a.source)).collect::<Vec<_>>(), [(Some(0.45), UsageSource::GetUsage)]);
        assert_eq!(seen[0].rate_limit.windows[0].status.as_deref(), Some("allowed"), "창 상태는 앞 값");
        // 그 뒤 이벤트는 통째로 바꾼다
        note(&u, "claude", &rate(0.46), 40, "s1");
        assert_eq!(u.get().agents[0].source, UsageSource::Event);
        // 물은 뒤(35)에 이벤트(40)가 이미 왔으면 늦게 온 답은 버린다 (합치기 전 검토 R4)
        u.note_asked("claude", &asked(&[("five_hour", 0.44, 1794733800)]), 50, 35, "s2", |a| seen.push(a.clone()));
        assert_eq!((u.get().agents[0].rate_limit.five_hour, u.get().agents[0].ts), (Some(0.46), 40));
        assert_eq!(seen.len(), 1);
    }

    /// 합치기 전 검토 R6: 답의 창은 five_hour·seven_day와 앞 값에 이미 있는 창만 받는다 (실험 엔드포인트의 다른 칸이 들락날락하지 않게)
    #[test]
    fn asked_values_only_refresh_known_windows() {
        let got = asked(&[("five_hour", 0.1, 1794733800), ("tangelo", 0.3, 1795021200)]);
        assert_eq!(merge(None, &got).windows.iter().map(|w| w.name.as_str()).collect::<Vec<_>>(), ["five_hour"]);
        let mut prev = rate(0.09);
        prev.windows.push(RateWindow { name: "tangelo".into(), utilization: Some(0.2), resets_at: Some(1795021200), status: None });
        let names: Vec<(String, Option<f64>)> = merge(Some(&prev), &got).windows.into_iter().map(|w| (w.name, w.utilization)).collect();
        assert_eq!(names, [("five_hour".into(), Some(0.1)), ("seven_day".into(), Some(0.22)), ("tangelo".into(), Some(0.3))], "이벤트가 알린 창이면 받는다");
    }

    #[test]
    fn asks_once_per_gap_counting_from_the_last_value_too() {
        let u = UsageStore::memory();
        assert!(u.claim_ask("claude", 1_000_000, 30_000), "물은 적도 받은 적도 없으면 묻는다");
        assert!(!u.claim_ask("claude", 1_029_999, 30_000), "간격 안에는 다시 묻지 않는다");
        assert!(u.claim_ask("claude", 1_030_000, 30_000));
        assert!(u.claim_ask("codex", 1_030_000, 30_000), "에이전트마다 따로");
        // 받은 값이 새로우면(이벤트) 묻지 않는다
        note(&u, "claude", &rate(0.1), 1_100_000, "s1");
        assert!(!u.claim_ask("claude", 1_110_000, 30_000));
        assert!(u.claim_ask("claude", 1_130_000, 30_000));
        // 보내지 못했으면 그 차례를 되돌린다 (다른 때 적은 것은 그대로, 합치기 전 검토 R5)
        assert!(u.claim_ask("codex", 1_200_000, 30_000));
        u.release_ask("codex", 1_199_999);
        assert!(!u.claim_ask("codex", 1_200_001, 30_000), "다른 때의 되돌리기는 하지 않는다");
        u.release_ask("codex", 1_200_000);
        assert!(u.claim_ask("codex", 1_200_002, 30_000));
        // 실패는 에이전트마다 한 번만 기록에
        assert!(u.first_failure("claude"));
        assert!(!u.first_failure("claude"));
        assert!(u.first_failure("codex"));
    }

    /// 합치기 전 검토 R2: `usage.json`을 쓰지 못했으면 같은 값이 다시 와도 그때 다시 쓴다 (알림은 없다)
    #[test]
    fn a_failed_write_is_retried_on_the_next_report() {
        let dir = std::env::temp_dir().join(format!("porchr-usage-test-{}", uuid::Uuid::new_v4()));
        let path = dir.join("state").join("usage.json");
        std::fs::create_dir_all(&dir).unwrap();
        let u = UsageStore::open(path.clone());
        assert_eq!(note(&u, "claude", &rate(0.09), 10, "s1").len(), 1, "쓰지 못해도 알린다");
        assert!(!path.exists(), "폴더가 없어 쓰지 못했다");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        assert!(note(&u, "claude", &rate(0.09), 20, "s2").is_empty(), "같은 값: 알리지 않는다");
        let saved: UsageResult = serde_json::from_slice(&std::fs::read(&path).expect("다음에 받을 때 다시 쓴다")).unwrap();
        assert_eq!(saved.agents, [AgentUsage { agent: "claude".into(), rate_limit: rate(0.09), ts: 20, session_id: "s2".into(), source: UsageSource::Event }]);
        // 쓴 뒤에는 같은 값이면 다시 쓰지 않는다
        note(&u, "claude", &rate(0.09), 30, "s3");
        let saved: UsageResult = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved.agents[0].ts, 20);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 합치기 전 검토 R2: 파일이 없는 것만 조용히, 다른 읽기 오류·깨진 내용은 코어 기록에 남기고 비운다
    #[test]
    fn read_errors_other_than_a_missing_file_are_logged() {
        let dir = std::env::temp_dir().join(format!("porchr-usage-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("usage.json")).unwrap();
        let (none, warn) = load(&dir.join("missing.json"));
        assert!(none.agents.is_empty() && warn.is_none(), "없는 파일은 조용히: {warn:?}");
        let (empty, warn) = load(&dir.join("usage.json"));
        assert!(empty.agents.is_empty() && warn.is_some(), "폴더라 읽지 못한다: 기록에 남긴다");
        std::fs::write(dir.join("broken.json"), b"{").unwrap();
        assert!(load(&dir.join("broken.json")).1.is_some(), "깨진 내용");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn persists_on_change_only_and_survives_a_broken_file() {
        let dir = std::env::temp_dir().join(format!("porchr-usage-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("usage.json");
        {
            let u = UsageStore::open(path.clone());
            assert!(u.get().agents.is_empty(), "파일이 없으면 비어 있다");
            note(&u, "claude", &rate(0.09), 10, "s1");
            // 같은 값은 쓰지 않는다: 파일의 받은 때·세션은 그 값이 처음 온 때
            note(&u, "claude", &rate(0.09), 20, "s2");
            assert_eq!(u.get().agents[0].ts, 20);
        }
        let u = UsageStore::open(path.clone());
        assert_eq!(u.get().agents, [AgentUsage { agent: "claude".into(), rate_limit: rate(0.09), ts: 10, session_id: "s1".into(), source: UsageSource::Event }]);
        assert!(note(&u, "claude", &rate(0.09), 30, "s3").is_empty(), "다시 뜬 코어도 같은 값은 알리지 않는다");
        assert!(!dir.join("usage.json.tmp").exists(), "임시 파일을 남기지 않는다");
        std::fs::write(&path, b"not json").unwrap();
        assert!(UsageStore::open(path).get().agents.is_empty(), "깨진 파일은 비운다");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
