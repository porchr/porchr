//! 세션별 토큰 (porchr#28): porchr에서 돈 턴마다 에이전트 CLI가 그 턴 끝에 알린 몫(`turn_ended.tokens`)을 세션마다 모델마다 더해
//! `session.json`(`tokens`)에 두고 `SessionInfo.tokens`로 준다.
//!
//! - 세는 범위: 그 세션의 `turn_ended`만 (porchr에서 돈 턴). 이어받은 앞 대화·fork한 앞 대화의 몫은 그 턴들이 이 세션에 없어 들지 않고,
//!   `/clear`로 갈린 세션은 갈린 뒤의 턴 끝이 새 세션에 남아 따로 센다
//! - 턴이 끝날 때마다 더하고 `tokensSeq`(더한 마지막 `turn_ended`의 seq)와 같이 쓴다. 코어가 다시 뜨면 그 뒤의 `turn_ended`(몫을 적은 뒤
//!   `session.json`을 쓰기 전에 꺼졌다)만 마저 더한다 ([`catch_up`])
//! - 이 칸을 모르던 코어가 쓴 세션(`tokensFilled`가 없다)은 코어가 뜰 때 원본(`raw*`, 압축 조각도)에서 그 에이전트 어댑터의 같은 셈으로
//!   한 번 세어 채운다 ([`fill`]). 옛 코어의 이벤트에는 턴의 몫이 없어서다. 원본이 처음부터 다 있으니 앞의 합은 버리고 새로 센다
//!   (두 번 세지 않는다)
//! - 비용은 에이전트 CLI가 정가로 어림한 값이다 (구독 로그인이어도 청구액이 아니다)

use crate::adapter::{AgentAdapter, RawTokens};
use crate::raw::Record;
use anyhow::Result;
use porchr_proto::store::{RawDir, SessionMeta};
use porchr_proto::{Event, EventBody, SessionTokens, TurnEnded, TurnTokens};
use std::path::Path;

/// 세션의 합에 한 턴의 몫을 더한다: 모델마다(처음 쓴 차례), 비용은 그 모델의 비용을 알린 턴만, `mainLoopOnly`는 하나라도 있으면.
/// 모델이 없는 몫은 세지 않는다. 더했으면 true
pub fn add(sum: &mut Option<SessionTokens>, turn: &TurnTokens) -> bool {
    if turn.models.is_empty() {
        return false;
    }
    let s = sum.get_or_insert_with(SessionTokens::default);
    s.turns += 1;
    s.main_loop_only |= turn.main_loop_only;
    for m in &turn.models {
        match s.models.iter_mut().find(|x| x.model == m.model) {
            Some(x) => {
                x.input_tokens = x.input_tokens.saturating_add(m.input_tokens);
                x.output_tokens = x.output_tokens.saturating_add(m.output_tokens);
                x.cache_read_tokens = x.cache_read_tokens.saturating_add(m.cache_read_tokens);
                x.cache_write_tokens = x.cache_write_tokens.saturating_add(m.cache_write_tokens);
                x.cost_usd = match (x.cost_usd, m.cost_usd) {
                    (Some(a), Some(b)) => Some(a + b),
                    (a, b) => a.or(b),
                };
            }
            None => s.models.push(m.clone()),
        }
    }
    true
}

/// 턴 끝 이벤트 하나를 메타에 더한다 (`tokensSeq` 뒤의 것만). 더했으면 true
pub fn note_turn_end(meta: &mut SessionMeta, ev: &Event) -> bool {
    let EventBody::TurnEnded(TurnEnded { tokens: Some(t), .. }) = &ev.body else { return false };
    if ev.seq <= meta.tokens_seq || !add(&mut meta.tokens, t) {
        return false;
    }
    meta.tokens_seq = ev.seq;
    true
}

/// 코어가 다시 뜰 때: `tokensSeq` 뒤의 턴 끝을 마저 더한다 (`events`는 그 뒤를 다 든 것). 더했으면 true
pub fn catch_up(meta: &mut SessionMeta, events: &[Event]) -> bool {
    let mut changed = false;
    for ev in events {
        changed |= note_turn_end(meta, ev);
    }
    changed
}

/// 세션 폴더의 원본 전부에서 턴마다의 몫을 다시 센 합 (원본을 쓴 차례대로 넘긴다: 실행 머리줄과 CLI 표준 출력 줄)
pub fn count_raw(dir: &Path, counter: &mut dyn RawTokens) -> Result<Option<SessionTokens>> {
    let mut sum = None;
    crate::raw::read(dir, |rec| match rec {
        Record::Run(h) => counter.run(&h),
        Record::Line { line, .. } if line.dir == RawDir::Out => {
            if let Some(t) = counter.out(line.msg.get()) {
                add(&mut sum, &t);
            }
        }
        Record::Line { .. } => {}
    })?;
    Ok(sum)
}

/// 이 칸을 모르던 코어가 쓴 세션(`tokensFilled`가 없다)이면 원본에서 세어 채우고 `session.json`에 쓴다 (한 번만). `tokensSeq`는 지금의
/// 마지막 이벤트: 그때까지의 턴은 원본으로 셌다. 셀 길이가 없는 어댑터면 그대로 (false). 원본을 읽지 못하면 메타는 그대로 (다음에 다시),
/// 쓰지 못하면 메모리의 메타는 채운 채로 오류
pub fn fill(dir: &Path, meta: &mut SessionMeta, adapter: &dyn AgentAdapter) -> Result<bool> {
    if meta.tokens_filled {
        return Ok(false);
    }
    let Some(mut counter) = adapter.raw_tokens() else { return Ok(false) };
    let tokens = count_raw(dir, counter.as_mut())?;
    let seq = crate::store::last_seq(dir)?;
    (meta.tokens, meta.tokens_seq, meta.tokens_filled) = (tokens, seq, true);
    crate::store::write_meta(dir, meta)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use porchr_proto::ModelTokens;

    fn m(model: &str, n: u64, cost: Option<f64>) -> ModelTokens {
        ModelTokens { model: model.into(), input_tokens: n, output_tokens: n * 10, cache_read_tokens: n * 100, cache_write_tokens: n * 1000, cost_usd: cost }
    }

    fn turn(models: Vec<ModelTokens>, main_loop_only: bool) -> TurnTokens {
        TurnTokens { models, main_loop_only }
    }

    #[test]
    fn adds_per_model_in_first_used_order() {
        let mut sum = None;
        assert!(add(&mut sum, &turn(vec![m("opus", 1, Some(0.5))], false)));
        assert!(add(&mut sum, &turn(vec![m("haiku", 2, Some(0.25)), m("opus", 3, Some(1.0))], false)));
        // 비용을 모르는 턴(옛 판의 본 고리만): 토큰만 더하고 비용은 알린 턴의 합 그대로, 본 고리만 센 턴이 있다
        assert!(add(&mut sum, &turn(vec![m("opus", 4, None), m("sonnet", 5, None)], true)));
        assert!(!add(&mut sum, &turn(vec![], false)), "모델이 없는 몫은 세지 않는다");
        let s = sum.unwrap();
        assert_eq!(s.turns, 3);
        assert!(s.main_loop_only);
        assert_eq!(s.models, vec![m("opus", 8, Some(1.5)), m("haiku", 2, Some(0.25)), m("sonnet", 5, None)]);
        // 본 고리만 센 턴이 없으면 표시가 없다
        let mut sum = None;
        add(&mut sum, &turn(vec![m("opus", 1, None)], false));
        assert!(!sum.unwrap().main_loop_only);
    }

    /// 칸이 늘어도 고치지 않게 session.json 모양에서
    pub(crate) fn meta() -> SessionMeta {
        serde_json::from_value(serde_json::json!({"format": 1, "sessionId": "s", "agent": "claude", "cwd": "/w", "createdTs": 0, "started": true, "tokensFilled": true}))
            .unwrap()
    }

    fn ended(seq: u64, tokens: Option<TurnTokens>) -> Event {
        Event { seq, session_id: "s".into(), ts: 1, body: EventBody::TurnEnded(TurnEnded { tokens, ..TurnEnded::new("end_turn", false) }) }
    }

    #[test]
    fn catch_up_adds_only_after_tokens_seq() {
        let mut meta = meta();
        let one = || Some(turn(vec![m("opus", 1, Some(0.5))], false));
        assert!(note_turn_end(&mut meta, &ended(3, one())));
        assert_eq!(meta.tokens_seq, 3);
        // 다시 뜬 코어: 3까지는 이미 셌다. 몫이 없는 턴 끝·다른 이벤트는 넘긴다
        let other = Event { seq: 6, session_id: "s".into(), ts: 1, body: EventBody::TurnEnded(TurnEnded::new("core_restarted", true)) };
        assert!(catch_up(&mut meta, &[ended(2, one()), ended(3, one()), ended(5, one()), other]));
        let s = meta.tokens.clone().unwrap();
        assert_eq!((s.turns, meta.tokens_seq), (2, 5), "3 뒤의 하나만 더했다");
        assert_eq!(s.models, vec![m("opus", 2, Some(1.0))]);
        assert!(!catch_up(&mut meta, &[ended(5, one())]), "두 번 세지 않는다");
    }
}
