//! 화면 청 서브시스템의 상태: 붙은 porchr-ui 연결과 아직 답을 모으는 청. 잠금은 끝 잠금 (쥔 채 아무것도 잡지 않는다, 차례 전체는
//! `hub.rs` 머리 주석)

use porchr_proto::UiAnswer;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, Notify};

#[derive(Default)]
pub(crate) struct Desk {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    next: u64,
    /// 붙은 porchr-ui 연결의 보낼 줄 (붙은 차례). 약하게 쥔다: 연결은 자기 보낼 줄이 다 닫혀야 끝난다
    conns: BTreeMap<u64, mpsc::WeakSender<String>>,
    open: HashMap<String, Open>,
}

/// 답을 모으는 청 하나
struct Open {
    /// 아직 답하지 않은 연결
    waiting: BTreeSet<u64>,
    answers: BTreeMap<u64, UiAnswer>,
    /// 보내지 못한(떨어진) 연결 수
    lost: u32,
    changed: Arc<Notify>,
}

/// 보낸 청 하나
pub(crate) struct Asked {
    pub id: String,
    /// 청할 때 붙어 있던 porchr-ui 수
    pub attached: u32,
    /// 답이 왔거나 연결이 떨어졌다
    pub changed: Arc<Notify>,
}

impl Desk {
    pub(crate) fn attach(&self, tx: mpsc::WeakSender<String>) -> u64 {
        let mut g = self.inner.lock().unwrap();
        g.next += 1;
        let id = g.next;
        g.conns.insert(id, tx);
        id
    }

    /// 연결이 떨어졌다: 그 답은 더 기다리지 않는다
    pub(crate) fn detach(&self, conn: u64) {
        let mut g = self.inner.lock().unwrap();
        g.conns.remove(&conn);
        for o in g.open.values_mut() {
            if o.waiting.remove(&conn) {
                o.lost += 1;
                o.changed.notify_one();
            }
        }
    }

    /// 붙은 porchr-ui 모두에 보낸다 (`line`: 청 id → 보낼 줄). 보낼 줄이 꽉 찬 연결은 기다리지 않는다 (답하지 않은 것으로 센다)
    pub(crate) fn ask(&self, line: impl Fn(&str) -> String) -> Asked {
        let id = uuid::Uuid::new_v4().to_string();
        let text = line(&id);
        let changed = Arc::new(Notify::new());
        let mut g = self.inner.lock().unwrap();
        let attached = g.conns.len() as u32;
        let waiting: BTreeSet<u64> = g.conns.iter().filter(|(_, tx)| tx.upgrade().is_some_and(|tx| tx.try_send(text.clone()).is_ok())).map(|(c, _)| *c).collect();
        let lost = attached - waiting.len() as u32;
        g.open.insert(id.clone(), Open { waiting, answers: BTreeMap::new(), lost, changed: changed.clone() });
        Asked { id, attached, changed }
    }

    /// 연결 하나의 답. 그 연결이 아직 답하지 않은 청이 아니면 false
    pub(crate) fn answer(&self, conn: u64, request: &str, a: UiAnswer) -> bool {
        let mut g = self.inner.lock().unwrap();
        let Some(o) = g.open.get_mut(request).filter(|o| o.waiting.contains(&conn)) else { return false };
        o.waiting.remove(&conn);
        o.answers.insert(conn, a);
        o.changed.notify_one();
        true
    }

    /// 더 기다릴 답이 없다
    pub(crate) fn settled(&self, request: &str) -> bool {
        self.inner.lock().unwrap().open.get(request).is_none_or(|o| o.waiting.is_empty())
    }

    /// 청을 닫고 모은 답(붙은 차례)과 답하지 않은 수
    pub(crate) fn finish(&self, request: &str) -> (Vec<UiAnswer>, u32) {
        match self.inner.lock().unwrap().open.remove(request) {
            Some(o) => (o.answers.into_values().collect(), o.waiting.len() as u32 + o.lost),
            None => (vec![], 0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use porchr_proto::UiAnswerStatus;

    #[test]
    fn collects_answers_in_order_and_counts_the_rest() {
        let d = Desk::default();
        let (tx1, mut rx1) = mpsc::channel(4);
        let (tx2, mut rx2) = mpsc::channel(4);
        let (tx3, _rx3) = mpsc::channel(1);
        tx3.try_send("꽉 찼다".into()).unwrap();
        let (a, b, _c) = (d.attach(tx1.downgrade()), d.attach(tx2.downgrade()), d.attach(tx3.downgrade()));
        let asked = d.ask(|id| format!("청 {id}"));
        assert_eq!((asked.attached, rx1.try_recv().unwrap(), rx2.try_recv().unwrap()), (3, format!("청 {}", asked.id), format!("청 {}", asked.id)));
        assert!(!d.settled(&asked.id));
        assert!(d.answer(b, &asked.id, UiAnswer::new(UiAnswerStatus::NotShown)));
        assert!(!d.answer(b, &asked.id, UiAnswer::new(UiAnswerStatus::Done)), "한 번만 답한다");
        assert!(!d.answer(99, &asked.id, UiAnswer::new(UiAnswerStatus::Done)), "받지 않은 연결");
        assert!(d.answer(a, &asked.id, UiAnswer::new(UiAnswerStatus::Done)));
        assert!(d.settled(&asked.id));
        let (answers, unanswered) = d.finish(&asked.id);
        assert_eq!(answers.iter().map(|a| a.status).collect::<Vec<_>>(), vec![UiAnswerStatus::Done, UiAnswerStatus::NotShown], "붙은 차례");
        assert_eq!(unanswered, 1, "보내지 못한 연결");
        assert!(!d.answer(a, &asked.id, UiAnswer::new(UiAnswerStatus::Done)), "끝난 청");
    }

    #[test]
    fn a_leaving_ui_is_not_waited_for() {
        let d = Desk::default();
        let (tx, _rx) = mpsc::channel(4);
        let a = d.attach(tx.downgrade());
        let asked = d.ask(|_| "x".into());
        d.detach(a);
        assert!(d.settled(&asked.id));
        assert_eq!(d.finish(&asked.id), (vec![], 1));
        assert_eq!(d.ask(|_| "x".into()).attached, 0);
    }
}
