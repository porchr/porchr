//! 에이전트가 porchr-ui 화면에 청하는 길 (porchr#53): 붙은 porchr-ui마다 알림 `ui.requested`를 보내고 답(`ui.respond`)을 모아 준다.
//! 화면 상태(탭·window)는 porchr-ui 안에만 있다: 코어는 열 것을 풀고(캔버스 이름 → 파일, 세션 앞부분 → id) 전하고 모으기만 한다.
//! 어느 porchr-ui가 따르는지(지금 탭에 그 세션이 보이나)도 porchr-ui가 안다.

use super::{Hub, UiConn};
use crate::config;
use crate::fault::{Fault, Kind};
use crate::session::Session;
use porchr_proto::rpc::notify;
use porchr_proto::{UiOpen, UiPlace, UiRequestKind, UiRequestParams, UiRequestResult, UiRequested, UiRespondParams};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

mod desk;
pub(crate) use desk::Desk;

/// 붙은 porchr-ui의 답을 기다리는 가장 긴 시간
pub const ANSWER_WAIT: Duration = Duration::from_secs(3);

/// 없는 캔버스를 청했을 때 알려 주는 있는 캔버스 이름 수
const LISTED_CANVASES: usize = 30;

impl UiConn {
    /// 이 porchr-ui 연결의 답. 이미 끝났거나 이 연결에 보낸 청이 아니면 거절한다
    pub fn respond(&self, p: UiRespondParams) -> Result<(), Fault> {
        match self.hub().desk.answer(self.id(), &p.request_id, p.answer) {
            true => Ok(()),
            false => Err(Kind::UiRequestNotFound { id: p.request_id }.into()),
        }
    }
}

impl Hub {
    /// `ui.request`: 붙은 porchr-ui가 모두 답하거나 [`ANSWER_WAIT`]가 지나면 모은 답. 붙은 porchr-ui가 없으면 바로
    pub async fn ui_request(&self, s: &Arc<Session>, p: UiRequestParams) -> Result<UiRequestResult, Fault> {
        let open = match p.kind {
            UiRequestKind::Open => Some(self.ui_open_target(s, p.open)?),
            _ => None,
        };
        let expires_ts = Some(crate::now_ms() + ANSWER_WAIT.as_millis() as u64);
        let asked = self.desk.ask(|request_id| {
            let params = UiRequested { request_id: request_id.into(), session_id: s.id.clone(), kind: p.kind, open: open.clone(), expires_ts };
            crate::rpc::notification(notify::UI_REQUESTED, &params)
        });
        // 다 답했나를 먼저 보고 기다린다 (그사이 온 답은 `Notify`가 하나 기억한다)
        let deadline = tokio::time::Instant::now() + ANSWER_WAIT;
        while !self.desk.settled(&asked.id) {
            if tokio::time::timeout_at(deadline, asked.changed.notified()).await.is_err() {
                break;
            }
        }
        let (answers, unanswered) = self.desk.finish(&asked.id);
        Ok(UiRequestResult { attached: asked.attached, answers, unanswered, open })
    }

    /// 열 것과 자리를 본다: 하나만 주었나, 캔버스 이름 → 절대 경로, 세션 앞부분 → id. 보낼 모양
    fn ui_open_target(&self, s: &Session, open: Option<UiOpen>) -> Result<UiOpen, Fault> {
        let bad = |why: &str| Fault::from(Kind::BadParams { error: why.into() });
        let o = open.ok_or_else(|| bad("open is missing"))?;
        match (o.place, o.window) {
            (UiPlace::Unknown, _) => return Err(bad("unknown open.place")),
            (UiPlace::Window, None) => return Err(bad("open.window is missing")),
            (UiPlace::Window, _) | (_, None) => {}
            _ => return Err(bad("open.window goes with place \"window\" only")),
        }
        match (o.canvas.as_deref(), o.session_id.as_deref()) {
            (Some(c), None) => Ok(UiOpen { canvas: Some(self.find_canvas(s, c)?.to_string_lossy().into_owned()), ..o }),
            (None, Some(id)) => {
                let t = self.resolve(id)?;
                if t.deleting() {
                    return Err(Kind::Deleting { id: t.id.clone() }.into());
                }
                Ok(UiOpen { session_id: Some(t.id.clone()), ..o })
            }
            _ => Err(bad("give either open.canvas or open.sessionId")),
        }
    }

    /// 에이전트가 적은 캔버스 → 그 파일. 이름(`f-1/계획`, `.md`는 있어도 된다)은 그 세션의 캔버스 폴더에서, 세션 폴더에서의 상대 경로도 된다.
    /// 절대 경로(`~/`도)는 porchr가 아는 세션의 캔버스 폴더 안이면 어느 프로젝트의 것이든 된다 (porchr-ui가 여는 규칙과 같다)
    fn find_canvas(&self, s: &Session, given: &str) -> Result<PathBuf, Fault> {
        let own = self.canvas_dir(s);
        let given = given.trim();
        let path = config::expand_home(given);
        let canvas_in = |dir: &Path, p: &Path| p.is_file() && crate::canvas::name_in(dir, p).is_some();
        let found = if path.is_absolute() {
            let sessions: Vec<Arc<Session>> = self.sessions.lock().unwrap().values().cloned().collect();
            let mut dirs: Vec<PathBuf> = sessions.iter().map(|s| self.canvas_dir(s)).collect();
            dirs.sort();
            dirs.dedup();
            dirs.iter().any(|d| canvas_in(d, &path)).then_some(path)
        } else {
            let name = given.strip_suffix(".md").unwrap_or(given);
            [own.join(format!("{name}.md")), s.cwd.join(given), self.main_cwd(s).join(given)].into_iter().find(|p| canvas_in(&own, p))
        };
        found.ok_or_else(|| {
            let mut names = crate::canvas::list(&own, LISTED_CANVASES + 1);
            let more = names.len() > LISTED_CANVASES;
            names.truncate(LISTED_CANVASES);
            let mut list = if names.is_empty() { "-".into() } else { names.join(", ") };
            if more {
                list.push_str(", …");
            }
            Kind::CanvasNotFound { name: given.into(), dir: own.to_string_lossy().into_owned(), list }.into()
        })
    }
}

#[cfg(test)]
mod tests;
