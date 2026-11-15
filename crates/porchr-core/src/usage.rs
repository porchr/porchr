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
//! 코어가 다시 떠도 남게 `<state>/usage.json`에 둔다 (`usage.get` 결과 모양). 내용이 바뀔 때만 쓴다: 그래서 다시 뜬 코어의 받은 때·세션은
//! 그 값이 처음 온 때·세션이다. 다시 만들 수 있는 것이라 읽지 못하면 비우고 시작한다 (`commands.json`과 같은 대접).

use porchr_proto::rpc::{AgentUsage, UsageResult};
use porchr_proto::RateLimit;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

pub struct UsageStore {
    /// 없으면 메모리에만 둔다 (시험)
    path: Option<PathBuf>,
    /// 에이전트 이름 → 가장 최근 값
    agents: Mutex<BTreeMap<String, AgentUsage>>,
}

impl UsageStore {
    pub fn open(path: PathBuf) -> Self {
        let saved = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice::<UsageResult>(&b).unwrap_or_else(|e| {
                plog!("{}", t!("usage.read_failed", path = path.display(), error = e));
                UsageResult::default()
            }),
            Err(_) => UsageResult::default(),
        };
        let agents = saved.agents.into_iter().map(|u| (u.agent.clone(), u)).collect();
        Self { path: Some(path), agents: Mutex::new(agents) }
    }

    pub fn memory() -> Self {
        Self { path: None, agents: Mutex::new(BTreeMap::new()) }
    }

    /// 지금 값: 에이전트 이름순. 받은 적이 없으면 빈 목록
    pub fn get(&self) -> UsageResult {
        UsageResult { agents: self.agents.lock().unwrap().values().cloned().collect() }
    }

    /// 세션이 남긴 `rate_limit` 이벤트 하나. 내용이 앞 값과 다르면 파일에 쓰고 `changed`를 부른다.
    /// 잠금 안에서 불러서 알림 차례가 바뀐 차례와 같다 (두 세션이 같이 남겨도)
    pub fn note(&self, agent: &str, rate_limit: &RateLimit, ts: u64, session_id: &str, changed: impl FnOnce(&AgentUsage)) {
        let mut g = self.agents.lock().unwrap();
        let same = g.get(agent).is_some_and(|u| u.rate_limit == *rate_limit);
        let now = AgentUsage { agent: agent.to_string(), rate_limit: rate_limit.clone(), ts, session_id: session_id.to_string() };
        g.insert(agent.to_string(), now.clone());
        if same {
            return;
        }
        if let Some(path) = &self.path {
            let file = UsageResult { agents: g.values().cloned().collect() };
            if let Err(e) = crate::commands::write_atomic(path, &serde_json::to_vec(&file).unwrap_or_default()) {
                plog!("{}", t!("usage.write_failed", path = path.display(), error = e));
            }
        }
        changed(&now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use porchr_proto::RateWindow;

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
        assert_eq!(first, [AgentUsage { agent: "claude".into(), rate_limit: rate(0.09), ts: 10, session_id: "s1".into() }], "처음 값은 바뀐 것");
        // 다른 세션이 같은 값: 알리지 않고 받은 때·세션만 고친다
        assert!(note(&u, "claude", &rate(0.09), 20, "s2").is_empty());
        assert_eq!(u.get().agents, [AgentUsage { agent: "claude".into(), rate_limit: rate(0.09), ts: 20, session_id: "s2".into() }]);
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
        assert_eq!(u.get().agents, [AgentUsage { agent: "claude".into(), rate_limit: rate(0.09), ts: 10, session_id: "s1".into() }]);
        assert!(note(&u, "claude", &rate(0.09), 30, "s3").is_empty(), "다시 뜬 코어도 같은 값은 알리지 않는다");
        assert!(!dir.join("usage.json.tmp").exists(), "임시 파일을 남기지 않는다");
        std::fs::write(&path, b"not json").unwrap();
        assert!(UsageStore::open(path).get().agents.is_empty(), "깨진 파일은 비운다");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
