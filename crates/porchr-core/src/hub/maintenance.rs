//! 정리: 원본 정리(지금 조각 닫기·압축, 오래된 압축 조각 지우기)와 코어가 뜰 때의 검색 색인 따라잡기. 멈춤·깨우기·따라잡는 중 표시는
//! 정리 서브시스템 [`Maintenance`]

use super::Hub;
use crate::config;
use std::sync::Arc;

mod state;
pub(crate) use state::Maintenance;

impl Hub {
    /// 세션마다 검색 색인에 넣은 마지막 seq 뒤를 넣는다 (코어가 시작할 때. 색인을 처음 만들거나 스키마가 바뀌었으면 전부).
    /// 돌려주는 값: (세션 수, 넣은 문서 수)
    pub fn catch_up_search(&self) -> (usize, usize) {
        let all = self.live_sessions();
        let mut docs = 0;
        for s in &all {
            match s.index_search() {
                Ok(n) => docs += n,
                Err(e) => plog!("{}", t!("hub.search_catch_up_failed", id = s.id, error = format!("{e:#}"))),
            }
        }
        (all.len(), docs)
    }

    /// 원본 정리: 하루 넘게 쓰지 않은 지금 조각을 닫고 압축하고, `[store] raw_keep_days`가 있으면 마지막으로 쓴 지 그보다
    /// 오래된 압축 조각을 지운다. 목록에 있는 세션만 (읽지 못하는 형식의 세션·지우는 중인 세션은 손대지 않는다)
    pub fn maintain_raw(&self, now: std::time::SystemTime) {
        let keep = match config::load(&self.paths.config) {
            Ok(c) => match c.store.raw_keep_days {
                Some(0) => {
                    plog!("{}", t!("hub.raw_keep_days_zero"));
                    None
                }
                d => d,
            },
            Err(e) => {
                plog!("{}", t!("hub.raw_config_failed", error = format!("{e:#}")));
                None
            }
        };
        let sessions = self.live_sessions();
        let name = |p: &std::path::Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        for s in sessions {
            // 코어를 끄는 중이면 세션 사이에서 멈춘다 (도는 조각 하나는 마친다)
            if self.maintenance.raw_stopped() {
                return;
            }
            s.seal_raw_if_idle(now, crate::raw::SEAL_AFTER);
            let stopping = || self.maintenance.raw_stopped();
            let (done, errors) = crate::raw::compress_sealed(s.dir(), &stopping);
            for d in done {
                plog!("{}", t!("hub.raw_compressed", id = s.id, file = name(&d)));
            }
            if stopping() {
                if !errors.is_empty() {
                    plog!("{}", t!("hub.raw_compress_stopped", id = s.id));
                }
                return;
            }
            for e in errors {
                plog!("{}", t!("hub.raw_compress_failed", id = s.id, error = format!("{e:#}")));
            }
            if let Some(days) = keep {
                match crate::raw::prune(s.dir(), days, now) {
                    Ok(gone) => {
                        for g in gone {
                            plog!("{}", t!("hub.raw_pruned", id = s.id, days = days, file = name(&g)));
                        }
                    }
                    Err(e) => plog!("{}", t!("hub.raw_prune_failed", id = s.id, error = format!("{e:#}"))),
                }
            }
        }
    }

    /// 코어가 뜰 때와 그 뒤 한 시간마다 [`Self::maintain_raw`]. 코어를 끌 때는 [`Self::stop_raw_maintenance`]로 멈추고 기다린다
    pub fn spawn_raw_maintenance(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let hub = self.clone();
        tokio::spawn(async move {
            loop {
                let h = hub.clone();
                let _ = tokio::task::spawn_blocking(move || h.maintain_raw(std::time::SystemTime::now())).await;
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_secs(3600)) => {}
                    _ = hub.maintenance.raw_woken() => {}
                }
                if hub.maintenance.raw_stopped() {
                    return;
                }
            }
        })
    }

    /// 원본 정리를 멈추고, 도는 정리(조각 하나)가 끝날 때까지 기다린다. 코어 잠금을 놓기 전에 부른다:
    /// 그래야 꺼진 코어의 정리가 새 코어와 같은 폴더를 같이 압축하지 않는다
    pub async fn stop_raw_maintenance(&self, task: tokio::task::JoinHandle<()>) {
        self.maintenance.stop_raw();
        let _ = task.await;
    }

    /// [`Self::catch_up_search`]를 뒤에서 돌린다 (코어를 막지 않게). 그동안 `search.query`는 `indexing`을 알린다
    pub fn spawn_search_catch_up(self: &Arc<Self>) {
        self.maintenance.set_catching_up(true);
        let hub = self.clone();
        tokio::task::spawn_blocking(move || {
            let t = std::time::Instant::now();
            let (sessions, docs) = hub.catch_up_search();
            hub.maintenance.set_catching_up(false);
            if docs > 0 {
                plog!("{}", t!("hub.search_caught_up", sessions = sessions, docs = docs, ms = t.elapsed().as_millis()));
            }
        });
    }

    /// 코어가 시작하며 검색 색인을 따라잡는 중 (`search.query`·`prompt_history.list` 결과의 `indexing`)
    pub fn search_catching_up(&self) -> bool {
        self.maintenance.catching_up()
    }
}
