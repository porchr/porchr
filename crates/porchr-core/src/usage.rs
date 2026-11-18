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
//! 그 값이 처음 온 때·세션이다. 쓰지 못했으면 다음에 받을 때(같은 값이어도) 다시 쓴다. 다시 만들 수 있는 것이라 읽지 못하면 비우고
//! 시작한다 (`commands.json`과 같은 대접): 파일이 없는 것만 조용히, 다른 읽기 오류·깨진 내용은 코어 기록에 남긴다.

use porchr_proto::rpc::{AgentUsage, UsageResult, UsageSource};
use porchr_proto::RateLimit;
use std::collections::BTreeMap;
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
}

impl UsageStore {
    pub fn open(path: PathBuf) -> Self {
        let (saved, warning) = load(&path);
        if let Some(w) = warning {
            plog!("{w}");
        }
        let latest = saved.agents.into_iter().map(|u| (u.agent.clone(), u)).collect();
        Self { path: Some(path), agents: Mutex::new(Agents { latest, unsaved: false }) }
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
        let same = g.latest.get(agent).is_some_and(|u| u.rate_limit == *rate_limit);
        let now = AgentUsage { agent: agent.to_string(), rate_limit: rate_limit.clone(), ts, session_id: session_id.to_string(), source: UsageSource::Event };
        g.latest.insert(agent.to_string(), now.clone());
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
