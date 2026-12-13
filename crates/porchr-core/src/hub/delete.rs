//! 세션 지우기 (porchr#25): 받기(지우는 중 표시, 옮길 곳, sub를 같이 지우나 main으로 올리나)와 뒤 작업(에이전트 멈추기·닫기, 휴지통으로
//! 옮기기, 색인에서 빼기, 목록에서 빼기). sub를 어떻게 하나는 [`crate::domain::delete`], 같이 닫는 수와 옮길 곳은 지우기 서브시스템
//! [`Deletion`]. 지우는 중 표시는 세션 목록 잠금 안에서 켠다 (sub 만들기·`/clear` 가르기·흐름 넘기기가 같은 잠금 안에서 본다)

use super::{deleting_err, rpc_err, wait_turn_end, Hub};
use crate::adapter::Author;
use crate::domain::delete;
use crate::session::{Session, SessionChange};
use porchr_proto::rpc::{code, RpcError};
use std::path::PathBuf;
use std::sync::Arc;

mod deletion;
pub(crate) use deletion::Deletion;

/// `Hub::delete`의 결과. 받은 때는 옮길 곳·같이 지울 sub, 다 지운 뒤([`Hub::delete_and_wait`])에는 옮긴 곳·같이 지운 sub
pub struct Deleted {
    /// 세션 폴더를 옮길 곳 (옮긴 곳)
    pub trash: PathBuf,
    /// 같이 지울 sub와 옮길 곳 (만든 차례)
    pub deleted_subs: Vec<(String, PathBuf)>,
    /// main으로 올린 sub (받을 때 바로 올린다)
    pub promoted: Vec<String>,
}

/// 받은 지우기 하나를 뒤 작업에 넘긴다 (porchr#25)
pub(super) struct DeleteJob {
    main: Arc<Session>,
    /// main을 옮길 곳 (받을 때 정했다)
    dest: PathBuf,
    /// 같이 지울 sub와 옮길 곳 (만든 차례, `children: with`)
    subs: Vec<(Arc<Session>, PathBuf)>,
}

/// 지우는 세션의 에이전트 멈추기·닫기를 같이 하는 수 (porchr#25, `Deletion`이 쓴다). 세션마다 claude가 끝나기를 몇 초(길면 약 10초) 기다리는데, 여럿을 지우면
/// 그 기다리기를 겹친다. 한꺼번에 수십 개를 끝내면 claude(node)가 같이 끝나며 CPU를 몰아 쓰니 이만큼씩
pub const DELETE_CLOSE_AT_ONCE: usize = 8;


impl Hub {
    /// 세션을 지운다 (porchr#25): 지우는 중으로 표시하고(`session.json`에 적고 목록에 알린다) 바로 돌아간다. 턴 멈추기·에이전트 프로세스 닫기·
    /// 휴지통으로 옮기기·색인에서 빼기는 뒤 작업이 한다: 다 지우면 `sessions.removed`(옮긴 곳), 못 지우면 표시를 풀고 `sessions.delete_failed`.
    /// Claude Code 자신의 기록(`~/.claude/projects`)은 건드리지 않는다.
    /// main이면 그 sub를 `children`대로: 같이 지운다(sub도 지우는 중, 뒤 작업이 sub 먼저) / main만 지우고 sub는 받을 때
    /// 바로 부모를 지워 main으로 올린다. 같이 지우다 sub 하나를 옮기지 못하면 거기서 멈추고 main과 남은 sub의 표시를 푼다 (남은 sub는 그 main
    /// 아래 그대로). 이미 지우는 중이면 `SESSION_DELETING`
    pub fn delete(&self, s: &Arc<Session>, children: porchr_proto::rpc::DeleteChildren) -> Result<Deleted, RpcError> {
        let (accepted, job) = self.accept_delete(s, children)?;
        // 허브가 없어지는 중이면(코어를 끈다) 띄우지 않는다: 지우는 중 표시가 남아 다음 코어가 마저 지운다
        if let Some(hub) = self.me.upgrade() {
            tokio::spawn(async move {
                let _ = hub.run_delete(job).await;
            });
        }
        Ok(accepted)
    }

    /// [`Self::delete`]를 하고 다 지울 때까지 기다린다 (띄우다 만 sub를 지울 때·시험). 결과는 옮긴 곳, 못 지웠으면 그 까닭 (그때 표시는 풀었다)
    pub(crate) async fn delete_and_wait(&self, s: &Arc<Session>, children: porchr_proto::rpc::DeleteChildren) -> Result<Deleted, RpcError> {
        let (accepted, job) = self.accept_delete(s, children)?;
        let done = self.run_delete(job).await?;
        Ok(Deleted { promoted: accepted.promoted, ..done })
    }

    /// 지우기를 받는다: 표시하고([`Self::mark_deleting`]), 옮길 곳을 정하고, 표시를 적고 알리고, main만 지우면 sub를 main으로 올린다
    pub(super) fn accept_delete(&self, s: &Arc<Session>, children: porchr_proto::rpc::DeleteChildren) -> Result<(Deleted, DeleteJob), RpcError> {
        let (with, orphans) = self.mark_deleting(s, children)?;
        let dest = self.deletion.trash_dest(&s.id);
        let job_subs: Vec<(Arc<Session>, PathBuf)> = with.iter().map(|c| (c.clone(), self.deletion.trash_dest(&c.id))).collect();
        // 적지 못해도 지운다 (그 까닭은 기록에): 그때 다 지우기 전에 코어가 꺼지면 다음 코어가 보통 세션으로 연다
        for c in std::iter::once(s).chain(job_subs.iter().map(|(c, _)| c)) {
            if let Err(e) = c.save_deleting() {
                plog!("{}", t!("hub.deleting_save_failed", id = c.id, error = format!("{e:#}")));
            }
        }
        let mut promoted = vec![];
        for c in orphans {
            c.set_parent(None);
            plog!("{}", t!("hub.promoted", id = c.id, parent = s.id));
            promoted.push(c.id.clone());
        }
        plog!("{}", t!("hub.delete_started", id = s.id, path = dest.display()));
        let accepted = Deleted { trash: dest.clone(), deleted_subs: job_subs.iter().map(|(c, d)| (c.id.clone(), d.clone())).collect(), promoted };
        Ok((accepted, DeleteJob { main: s.clone(), dest, subs: job_subs }))
    }

    /// 지우기의 첫걸음 (세션 목록 잠금 하나 안에서): main을 지우는 중으로 표시하고 그 sub를 [`delete::plan`]대로 가른다 (같이 지울 sub, main으로
    /// 올릴 sub: 만든 차례). 같이 지우면 sub도 표시한다:
    /// 차례를 기다리는 sub가 그사이 `/clear`로 갈려 새 main이 남거나 새 질문을 받지 않게. 그 뒤로는 이 세션 아래에 sub가 생기지
    /// 않는다 (`create_in`·`split`이 같은 잠금 안에서 부모가 지우는 중인지 본다). 이미 따로 지우는 중인 sub는 그 지우기에 맡긴다 (그 지우기가
    /// 실패해 표시가 풀렸는데 부모가 없어졌으면 main으로 올린다)
    pub(super) fn mark_deleting(&self, s: &Arc<Session>, children: porchr_proto::rpc::DeleteChildren) -> Result<(Vec<Arc<Session>>, Vec<Arc<Session>>), RpcError> {
        let sessions = self.sessions.lock().unwrap();
        if !sessions.get(&s.id).is_some_and(|x| Arc::ptr_eq(x, s)) {
            return Err(rpc_err(code::SESSION_NOT_FOUND, t!("hub.already_deleted", id = s.id)));
        }
        if s.deleting() {
            return Err(deleting_err(&s.id, porchr_client::lang::current()));
        }
        let subs: Vec<&Arc<Session>> = sessions.values().filter(|c| c.parent_id().as_deref() == Some(s.id.as_str())).collect();
        let facts: Vec<delete::Sub<'_>> = subs.iter().map(|c| delete::Sub { id: &c.id, created_ts: c.created_ts, deleting: c.deleting() }).collect();
        let plan = delete::plan(children, &facts);
        let pick = |ids: &[&str]| -> Vec<Arc<Session>> { ids.iter().filter_map(|id| subs.iter().find(|c| c.id == *id).map(|c| (*c).clone())).collect() };
        let (with, orphans) = (pick(&plan.delete), pick(&plan.promote));
        s.set_deleting(true);
        for c in &with {
            c.set_deleting(true);
        }
        Ok((with, orphans))
    }

    /// 뒤 작업: sub 먼저 (에이전트 닫기는 같이 기다리고, 옮기기는 만든 차례로 하다 하나를 못 옮기면 멈춘다), 그다음 main.
    /// 멈추면 남은 sub와 main도 표시를 풀고 `sessions.delete_failed`
    async fn run_delete(&self, job: DeleteJob) -> Result<Deleted, RpcError> {
        let DeleteJob { main, dest, subs } = job;
        let all: Vec<Arc<Session>> = subs.iter().map(|(c, _)| c.clone()).collect();
        self.stop_all_for_delete(&all).await;
        let mut deleted_subs = vec![];
        for (n, (c, planned)) in subs.iter().enumerate() {
            match self.finish_delete(c, planned).await {
                Ok(d) => deleted_subs.push((c.id.clone(), d)),
                Err(e) => {
                    // 표시를 푼 세션은 모두 끝 알림(delete_failed)을 받는다: 못 지운 sub, 남은 sub(그 sub의 코드), main 차례로
                    self.fail_delete(c, e.code, e.message.clone());
                    for (rest, _) in &subs[n + 1..] {
                        self.fail_delete(rest, e.code, t!("hub.sub_delete_stopped", id = c.id).into_owned());
                    }
                    let msg = t!("hub.sub_delete_failed", id = c.id, error = e.message).into_owned();
                    self.fail_delete(&main, e.code, msg.clone());
                    return Err(rpc_err(e.code, msg));
                }
            }
        }
        self.stop_for_delete(&main).await;
        match self.finish_delete(&main, &dest).await {
            Ok(trash) => Ok(Deleted { trash, deleted_subs, promoted: vec![] }),
            Err(e) => {
                self.fail_delete(&main, e.code, e.message.clone());
                Err(e)
            }
        }
    }

    /// 지울 세션들의 에이전트를 같이 멈춘다 ([`Self::stop_for_delete`], 한 번에 [`DELETE_CLOSE_AT_ONCE`]까지)
    async fn stop_all_for_delete(&self, list: &[Arc<Session>]) {
        let Some(hub) = self.me.upgrade() else {
            for s in list {
                self.stop_for_delete(s).await;
            }
            return;
        };
        let mut set = tokio::task::JoinSet::new();
        for s in list {
            let (hub, s) = (hub.clone(), s.clone());
            set.spawn(async move { hub.stop_for_delete(&s).await });
        }
        while set.join_next().await.is_some() {}
    }

    /// 지울 세션의 에이전트를 멈춘다: 도는 fork·질문을 기다리고, 턴이 돌면 멈추고, 프로세스를 닫는다 (안 끝나면 강제로)
    async fn stop_for_delete(&self, s: &Arc<Session>) {
        let _slot = self.deletion.slot().await;
        // 도는 fork·질문이 끝나기를 기다린다: fork는 질문 잠금 안에서 이 세션 끝에 session_forked를 쓰고 forkedTo에 더한다. 옮긴 뒤에 쓰면
        // 이벤트만 휴지통에 남고 session.json에는 빠진다 (porchr#10). 지우는 중 표시를 켠 뒤라 그 뒤의 fork·질문은 받지 않는다 (잠금 안에서
        // 본다, porchr#11). 이 잠금은 띄우기·보내기 동안만 쥔다. 기다리는 동안 async 스레드를 막지 않게
        let s2 = s.clone();
        let _ = tokio::task::spawn_blocking(move || drop(s2.prompt_lock.lock())).await;
        // 턴이 돌고 있으면 먼저 멈춘다. 입력만 닫으면 claude는 지금 턴을 끝까지 마친 뒤에야 끝난다
        // (실제 claude로 잼: 4초 넘게 걸리고 그동안 사용량도 쓴다, 2026-11-03)
        // 사용자는 지우라고 했고, 멈추는 것은 porchr가 정한 것이다 (원본 by: porchr)
        // 되감기 답을 기다리는 세션은 턴이 이미 끝났다: 멈추지 않고 닫는다 (답은 오지 않는다)
        if s.state().in_turn() && !s.turn_end_held() && s.with_process(|p| p.interrupt(&Author::porchr())).is_some_and(|r| r.is_ok()) {
            wait_turn_end(s, 60).await;
        }
        self.close(s).await;
    }

    /// 휴지통으로 옮기고, 색인에서 지우고(async 스레드 밖에서), 목록에서 빼고 알린다(`sessions.removed`, 옮긴 곳: 다 지웠다). 돌려주는 값:
    /// 옮긴 곳. 옮기지 못하면 그 까닭 (목록에 그대로, 표시는 부른 쪽이 푼다)
    async fn finish_delete(&self, s: &Arc<Session>, planned: &std::path::Path) -> Result<PathBuf, RpcError> {
        // 받은 뒤 그 이름이 생겼으면 (휴지통에서 되돌린 같은 세션을 또 지웠다 등) 다른 이름으로
        let dest = if planned.exists() { self.deletion.trash_dest(&s.id) } else { planned.to_path_buf() };
        s.move_to_trash(&dest).map_err(|e| rpc_err(code::TRASH_FAILED, t!("hub.trash_failed", error = format!("{e:#}"))))?;
        // 둘은 따로 한다 (하나가 실패해도 다른 하나는 뺀다). SQLite는 블로킹이라 async 스레드 밖에서: 그동안 다른 요청을 막지 않게
        let (index, s2) = (self.index.clone(), s.clone());
        let _ = tokio::task::spawn_blocking(move || {
            if let Err(e) = index.remove_session(&s2.id) {
                plog!("{}", t!("hub.index_remove_failed", id = s2.id, error = format!("{e:#}")));
            }
            if let Err(e) = s2.remove_search_docs() {
                plog!("{}", t!("hub.search_remove_failed", id = s2.id, error = format!("{e:#}")));
            }
        })
        .await;
        let left: Vec<Arc<Session>> = {
            let mut sessions = self.sessions.lock().unwrap();
            if sessions.get(&s.id).is_some_and(|x| Arc::ptr_eq(x, s)) {
                sessions.remove(&s.id);
            }
            // 따로 지우다 실패해 표시를 푼 sub: 부모가 없어졌으니 main으로
            sessions.values().filter(|c| c.parent_id().as_deref() == Some(s.id.as_str()) && !c.deleting()).cloned().collect()
        };
        let _ = self.changes_tx.send(SessionChange::Removed { session_id: s.id.clone(), trash: Some(dest.display().to_string()) });
        for c in left {
            c.set_parent(None);
            plog!("{}", t!("hub.promoted", id = c.id, parent = s.id));
        }
        plog!("{}", t!("hub.deleted", id = s.id, path = dest.display()));
        Ok(dest)
    }

    /// 지우지 못했다: 표시를 풀고(`sessions.changed`) `sessions.delete_failed`
    fn fail_delete(&self, s: &Arc<Session>, code: i64, message: String) {
        self.unmark_deleting(s);
        plog!("{}", t!("hub.delete_failed", id = s.id, error = message));
        let _ = self.changes_tx.send(SessionChange::DeleteFailed(porchr_proto::rpc::SessionDeleteFailed { session_id: s.id.clone(), code, message }));
    }

    /// 지우는 중 표시를 푼다 (적고 알린다). 부모가 그사이 없어졌으면 main으로 올린다
    fn unmark_deleting(&self, s: &Arc<Session>) {
        let orphan = {
            let sessions = self.sessions.lock().unwrap();
            s.set_deleting(false);
            s.parent_id().filter(|p| !sessions.contains_key(p))
        };
        if let Err(e) = s.save_deleting() {
            plog!("{}", t!("session.meta_save_failed", id = s.id, error = format!("{e:#}")));
        }
        if let Some(parent) = orphan {
            s.set_parent(None);
            plog!("{}", t!("hub.promoted", id = s.id, parent = parent));
        }
    }

    /// 지난 코어가 지우다 꺼진 세션(`session.json` `deleting`)을 마저 지운다 (코어가 뜰 때, porchr#25). 받을 때와 같은 차례로: 지우는 중인 main과
    /// 그 아래 지우는 중인 sub를 한 묶음으로 sub 먼저(만든 차례) 지우고, sub 하나를 못 지우면 거기서 멈춰 남은 sub와 main의 표시를 푼다
    /// ([`Self::run_delete`]). 부모가 지우는 중이 아닌 sub는 따로. 묶음은 하나씩 (프로세스가 없어 빠르다). 못 지우면 표시를 풀고 코어 기록과
    /// `sessions.delete_failed`로 알린다. 돌려주는 값: 마저 지울 세션 수
    pub fn resume_deletes(&self) -> usize {
        let left: Vec<Arc<Session>> = self.sessions.lock().unwrap().values().filter(|s| s.deleting()).cloned().collect();
        let n = left.len();
        let Some(hub) = self.me.upgrade().filter(|_| n > 0) else { return n };
        // 코어가 뜰 때 부모는 늘 목록의 main이다 (없거나 sub인 부모는 [`Self::load`]가 지웠다)
        let deleting = |id: &str| left.iter().any(|x| x.id == id);
        let mut mains: Vec<Arc<Session>> = left.iter().filter(|s| s.parent_id().is_none_or(|p| !deleting(&p))).cloned().collect();
        mains.sort_by_key(|s| s.created_ts);
        let jobs: Vec<DeleteJob> = mains
            .into_iter()
            .map(|main| {
                let mut subs: Vec<Arc<Session>> = left.iter().filter(|c| c.parent_id().as_deref() == Some(main.id.as_str())).cloned().collect();
                subs.sort_by_key(|c| c.created_ts);
                let subs = subs.into_iter().map(|c| {
                    let dest = self.deletion.trash_dest(&c.id);
                    (c, dest)
                });
                DeleteJob { dest: self.deletion.trash_dest(&main.id), subs: subs.collect(), main }
            })
            .collect();
        tokio::spawn(async move {
            for job in jobs {
                for s in job.subs.iter().map(|(c, _)| c).chain(std::iter::once(&job.main)) {
                    plog!("{}", t!("hub.delete_resumed", id = s.id));
                }
                let _ = hub.run_delete(job).await;
            }
        });
        n
    }
}
