//! 세션 기록(이벤트)을 사람·에이전트가 읽는 대화로: 턴마다 조각 (`session.read`), 도는 턴의 마지막 글 ([`TurnText`]).
//!
//! 무엇이 작업 과정이고 무엇이 턴의 마지막 글인지는 porchr-proto의 경계 규칙 하나다 ([`porchr_proto::work_spans`], 화면이 작업 과정을
//! 접고 숨기는 것과 같다). 서브에이전트 안쪽의 것은 부모 도구 호출 안의 것이라 조각이 아니다. 글은 기록 그대로 준다.

use porchr_proto::rpc::TurnEnd;
use porchr_proto::{
    work_spans, AgentOutputKind, AutoContinueState, ContentBlock, ContentChunk, ElicitationProperty, ElicitationRequest, ElicitationResolved, Event, EventBody,
    PermissionResolved, Plan, PlanEntryStatus, ReadPiece, ReadPieceKind, ReadTurn, WorkCount, WorkRole,
};
use std::collections::BTreeMap;

/// 한 번에 읽는 턴 수: 기본과 가장 많이
pub const READ_TURNS: u32 = 5;
pub const READ_TURNS_MAX: u32 = 50;

/// 이번 턴의 마지막 에이전트 글 (`session.wait`·sub의 끝 보고): 마지막 작업 과정 조각(생각·도구 호출) 뒤의 글. 이벤트가 올 때마다 본다.
/// 같은 메시지 id의 조각은 잇고 (id가 없으면 이어 온 조각끼리), 메시지가 여럿이면 빈 줄로 나눈다
#[derive(Debug, Default)]
pub(crate) struct TurnText {
    parts: Vec<(Option<String>, String)>,
    /// 이 턴에 이미 있는 생각의 메시지 id·도구 호출의 id: 또 오면 새 조각이 아니라 그 조각에 잇거나 바꾸는 것이다
    thoughts: Vec<String>,
    tools: Vec<String>,
    /// 바로 앞 조각이 id 없는 글이었다 (이어 붙일 수 있다)
    open: bool,
    /// 본 에이전트가 낸 것(글·생각·도구 호출)이 있었다
    own: bool,
}

impl TurnText {
    pub(crate) fn feed(&mut self, body: &EventBody) {
        // 서브에이전트 안쪽: 부모 도구 호출 안의 것이라 이 턴의 글을 끊지 않는다 (백그라운드 서브에이전트는 마지막 글 사이에도 낸다)
        if body.parent_tool_call_id().is_some() {
            return;
        }
        self.own |= matches!(body.work_role(), WorkRole::Text | WorkRole::Work);
        match body.work_role() {
            WorkRole::Text => {
                if let EventBody::AgentMessageChunk(c) = body {
                    self.add(c);
                }
            }
            WorkRole::Work => {
                // 앞의 글은 중간 글이었다 (이미 있는 조각의 이어짐이면 아니다)
                if self.new_work(body) {
                    self.parts.clear();
                }
                self.open = false;
            }
            WorkRole::Skip => {}
            WorkRole::Notice | WorkRole::Opener | WorkRole::Outside | WorkRole::TurnEnd => self.open = false,
        }
    }

    /// 본 에이전트가 이 턴에 낸 것이 있나 (하위 에이전트 안쪽의 것은 아니다)
    pub(crate) fn has_own_output(&self) -> bool {
        self.own
    }

    /// 새 작업 과정 조각인가
    fn new_work(&mut self, body: &EventBody) -> bool {
        let (seen, id) = match body {
            EventBody::AgentThoughtChunk(c) => (&mut self.thoughts, c.message_id.as_ref()),
            EventBody::ToolCall(t) => (&mut self.tools, Some(&t.tool_call_id)),
            _ => return true,
        };
        let Some(id) = id else { return true };
        let new = !seen.contains(id);
        if new {
            seen.push(id.clone());
        }
        new
    }

    fn add(&mut self, c: &ContentChunk) {
        let Some(t) = c.as_text() else { return };
        match same_message(self.parts.iter().map(|(id, _)| id), &c.message_id, self.open) {
            Some(i) => self.parts[i].1.push_str(t),
            None => self.parts.push((c.message_id.clone(), t.to_string())),
        }
        self.open = c.message_id.is_none();
    }

    /// 지금까지의 마지막 글 (없으면 None)
    pub(crate) fn text(&self) -> Option<String> {
        joined(self.parts.iter().map(|(_, t)| t.as_str()))
    }
}

/// 글 조각이 이을 메시지의 자리: 같은 id, id가 없으면 바로 앞에 이어 온(`open`) id 없는 글
fn same_message<'a>(ids: impl DoubleEndedIterator<Item = &'a Option<String>> + ExactSizeIterator, id: &Option<String>, open: bool) -> Option<usize> {
    match id {
        Some(_) => ids.enumerate().rev().find(|(_, x)| *x == id).map(|(i, _)| i),
        None if open => ids.enumerate().next_back().filter(|(_, x)| x.is_none()).map(|(i, _)| i),
        None => None,
    }
}

/// 빈 글을 빼고 빈 줄로 잇는다 (하나면 그대로)
fn joined<'a>(texts: impl Iterator<Item = &'a str>) -> Option<String> {
    let v: Vec<&str> = texts.filter(|t| !t.trim().is_empty()).collect();
    (!v.is_empty()).then(|| v.join("\n\n"))
}

/// 만드는 중인 조각
#[derive(Debug)]
struct Piece {
    role: WorkRole,
    out: ReadPiece,
    /// 글 조각을 이을 메시지 id
    message_id: Option<String>,
    /// 답·바뀐 것을 맞출 요청 id나 도구 호출 id
    key: Option<String>,
}

#[derive(Debug, Default)]
struct Turn {
    start_seq: u64,
    end: Option<(u64, TurnEnd, String)>,
    pieces: Vec<Piece>,
    /// 사용자가 멈추고 되감은 턴이다 (에이전트는 그 글을 모른다)
    rewound: bool,
    /// 바로 앞 조각이 이어 붙일 수 있는 글이다 (id 없는 글·생각, 사용자 글 뒤의 그림)
    open: bool,
}

impl Turn {
    fn push(&mut self, role: WorkRole, kind: ReadPieceKind, seq: u64, text: String) -> &mut Piece {
        self.open = false;
        let out = ReadPiece { kind, seq, text, work: false, from: None, answer: None, closed: false, status: None };
        self.pieces.push(Piece { role, out, message_id: None, key: None });
        self.pieces.last_mut().expect("방금 넣었다")
    }

    /// 에이전트 글·생각 조각: 마지막 작업 과정 조각 뒤(생각이면 어디든)의 같은 메시지에 잇는다
    fn chunk(&mut self, c: &ContentChunk, role: WorkRole, kind: ReadPieceKind, seq: u64) {
        let Some(t) = c.as_text() else { return };
        let from = match kind {
            ReadPieceKind::Agent => self.pieces.iter().rposition(|p| p.role == WorkRole::Work).map_or(0, |i| i + 1),
            _ => 0,
        };
        let same: Vec<usize> = (from..self.pieces.len()).filter(|&i| self.pieces[i].out.kind == kind).collect();
        // id 없는 조각은 바로 앞 조각에만 잇는다
        let open = self.open && same.last() == self.pieces.len().checked_sub(1).as_ref();
        match same_message(same.iter().map(|&i| &self.pieces[i].message_id), &c.message_id, open) {
            Some(k) => self.pieces[same[k]].out.text.push_str(t),
            None => self.push(role, kind, seq, t.to_string()).message_id = c.message_id.clone(),
        }
        self.open = c.message_id.is_none();
    }

    fn keyed(&mut self, kind: ReadPieceKind, key: &str) -> Option<&mut Piece> {
        self.pieces.iter_mut().rev().find(|p| p.out.kind == kind && p.key.as_deref() == Some(key))
    }

    /// 권한 요청·질문의 답이면 그 요청에 적는다. 이 턴의 요청이 아니면 false
    fn answer(&mut self, body: &EventBody) -> bool {
        let (kind, id, text, by) = match body {
            EventBody::PermissionResolved(r) => (ReadPieceKind::Permission, &r.request_id, permission_answer(r), &r.by),
            EventBody::ElicitationResolved(r) => (ReadPieceKind::Question, &r.request_id, question_answer(r), &r.by),
            _ => return false,
        };
        let Some(p) = self.keyed(kind, id) else { return false };
        p.out.answer = Some(text);
        p.out.closed = matches!(by.as_str(), "core" | "agent");
        true
    }

    fn feed(&mut self, seq: u64, body: &EventBody) {
        use ReadPieceKind as K;
        if self.start_seq == 0 {
            self.start_seq = seq;
        }
        if body.parent_tool_call_id().is_some() {
            return;
        }
        let role = body.work_role();
        match body {
            EventBody::UserMessageChunk(c) => {
                let t = block_text(&c.content);
                // 한 글과 붙인 그림은 잇달아 온다 (조각마다 seq가 하나씩)
                match self.pieces.last_mut().filter(|p| self.open && p.out.kind == K::User) {
                    Some(p) => {
                        p.out.text.push('\n');
                        p.out.text.push_str(&t);
                    }
                    None => drop(self.push(role, K::User, seq, t)),
                }
                self.open = true;
            }
            EventBody::SessionMessage(m) => self.push(role, K::SessionMessage, seq, m.text.clone()).out.from = Some(m.from_session_id.clone()),
            EventBody::AutoContinue(a) if a.state == AutoContinueState::Continued => drop(self.push(role, K::AutoContinue, seq, a.text.clone().unwrap_or_default())),
            EventBody::AgentMessageChunk(c) => self.chunk(c, role, K::Agent, seq),
            EventBody::AgentThoughtChunk(c) => self.chunk(c, role, K::Thought, seq),
            EventBody::ToolCall(t) => {
                let status = t.status;
                self.open = false;
                match self.keyed(K::Tool, &t.tool_call_id) {
                    Some(p) => (p.out.text, p.out.status) = (t.title.clone(), status),
                    None => {
                        let p = self.push(role, K::Tool, seq, t.title.clone());
                        (p.key, p.out.status) = (Some(t.tool_call_id.clone()), status);
                    }
                }
            }
            EventBody::ToolCallUpdate(u) => {
                if let Some(p) = self.keyed(K::Tool, &u.tool_call_id) {
                    p.out.status = u.status.or(p.out.status);
                    if let Some(t) = &u.title {
                        p.out.text.clone_from(t);
                    }
                }
            }
            EventBody::Plan(p) => drop(self.push(role, K::Plan, seq, plan_text(p))),
            EventBody::AgentOutput(o) => {
                let text = o.text.clone().unwrap_or_else(|| o.source.clone());
                let from = o.meta.as_ref().and_then(|m| m.pointer("/porchr/peer")).and_then(|p| p["name"].as_str().or(p["from"].as_str())).map(String::from);
                let peer = role == WorkRole::Opener;
                let interrupted = o.kind == AgentOutputKind::Interrupted;
                let p = self.push(role, if peer { K::PeerMessage } else { K::Output }, seq, text);
                p.out.from = from.filter(|_| peer);
                p.key = interrupted.then(|| INTERRUPTED.into());
            }
            EventBody::PermissionRequest(r) => {
                let text = r.tool_call.title.clone().unwrap_or_else(|| r.tool_call.tool_call_id.clone());
                self.push(role, K::Permission, seq, text).key = Some(r.request_id.clone());
            }
            EventBody::ElicitationRequest(r) => self.push(role, K::Question, seq, question_text(r)).key = Some(r.request_id.clone()),
            EventBody::Error(e) => drop(self.push(role, K::Error, seq, e.message.clone())),
            _ if role == WorkRole::Skip => {}
            // porchr가 남긴 줄 (spec 바꿈, `/clear`·fork·흐름 이어짐, 이어받기 …): 대화가 아니다
            _ => self.open = false,
        }
    }

    /// 턴으로 센다: 되감아 남은 대화가 없는 것은 세지 않고, 아직 끝나지 않은 것은 여는 글이나 에이전트의 일이 있을 때만
    /// (마지막 턴 뒤에 온 표준 에러·spec 바꿈만으로는 턴이 아니다)
    fn counts(&self) -> bool {
        let talk = self.pieces.iter().any(|p| matches!(p.role, WorkRole::Opener | WorkRole::Text | WorkRole::Work));
        talk || (self.end.is_some() && !self.rewound)
    }

    fn read(self, turn: u32, work: bool) -> ReadTurn {
        let roles: Vec<WorkRole> = self.pieces.iter().map(|p| p.role).collect();
        let spans = work_spans(&roles);
        let opened = self.pieces.iter().find(|p| p.role == WorkRole::Opener).map(|p| p.out.seq);
        let mut left_out = WorkCount::default();
        let mut pieces = vec![];
        for (i, p) in self.pieces.into_iter().enumerate() {
            let inside = spans.iter().any(|s| s.contains(&i));
            let blank = p.out.text.trim().is_empty() && matches!(p.out.kind, ReadPieceKind::Agent | ReadPieceKind::Thought);
            if blank {
                continue;
            }
            if inside && !work {
                *match p.out.kind {
                    ReadPieceKind::Thought => &mut left_out.thoughts,
                    ReadPieceKind::Tool => &mut left_out.tools,
                    ReadPieceKind::Agent => &mut left_out.messages,
                    _ => &mut left_out.others,
                } += 1;
                continue;
            }
            pieces.push(ReadPiece { work: inside, ..p.out });
        }
        let (seq, end, stop_reason) = match self.end {
            Some((seq, end, stop)) => (Some(seq), Some(end), Some(stop)),
            None => (None, None, None),
        };
        ReadTurn { turn, turn_start_seq: opened.unwrap_or(self.start_seq), seq, end, stop_reason, pieces, left_out }
    }
}

/// CLI가 넣은 중단 글 (되감은 턴에서 뺀다)
const INTERRUPTED: &str = "interrupted";

/// 이벤트 전부 → 턴들과, 마지막 턴 뒤에 남은 것 (아직 턴이 아니다: 오류, 쉬는 동안 온 요청)
fn turns(events: &[Event]) -> (Vec<Turn>, Vec<ReadPiece>) {
    let mut out: Vec<Turn> = vec![];
    let mut cur = Turn::default();
    for e in events {
        match &e.body {
            EventBody::TurnEnded(t) => {
                cur.end = Some((e.seq, TurnEnd::of(t), t.stop_reason.clone()));
                if cur.start_seq == 0 {
                    cur.start_seq = e.seq;
                }
                out.push(std::mem::take(&mut cur));
            }
            EventBody::TurnRewound(r) => {
                if let Some(t) = out.iter_mut().rev().find(|t| t.pieces.iter().any(|p| p.out.seq == r.prompt_seq && p.out.kind == ReadPieceKind::User)) {
                    rewind(t, r.prompt_seq);
                }
            }
            // 답은 턴이 끝난 뒤에 올 수도 있다: 코어는 턴 끝을 남긴 뒤 남은 요청을 닫고, 잡아 둔 우편함 글은 턴과 상관없이 기다린다
            body @ (EventBody::PermissionResolved(_) | EventBody::ElicitationResolved(_)) => {
                if !cur.answer(body) {
                    out.iter_mut().rev().any(|t| t.answer(body));
                }
            }
            body => cur.feed(e.seq, body),
        }
    }
    out.retain(Turn::counts);
    let mut after = vec![];
    if cur.counts() {
        out.push(cur);
    } else {
        after.extend(cur.pieces.into_iter().map(|p| p.out).filter(|p| matches!(p.kind, ReadPieceKind::Permission | ReadPieceKind::Question | ReadPieceKind::Error)));
    }
    (out, after)
}

/// 되감은 턴의 대화를 뺀다 (화면과 같다): 그 사용자 글과 그 뒤의 생각, 빈 글, CLI가 넣은 중단 글. CLI의 다른 출력은 남는다
fn rewind(t: &mut Turn, prompt_seq: u64) {
    t.rewound = true;
    t.pieces.retain(|p| {
        p.out.seq < prompt_seq
            || !match p.out.kind {
                ReadPieceKind::User => p.out.seq == prompt_seq,
                ReadPieceKind::Thought => true,
                ReadPieceKind::Agent => p.out.text.trim().is_empty(),
                ReadPieceKind::Output => p.key.as_deref() == Some(INTERRUPTED),
                _ => false,
            }
    });
}

/// 읽은 것: 세션의 턴 수와 고른 턴들
pub struct Read {
    pub total: u32,
    pub turns: Vec<ReadTurn>,
    /// 마지막 턴 뒤에 남은 것 (가장 최근 턴까지 읽을 때만)
    pub after: Vec<ReadPiece>,
    /// porchr 밖의 대화를 이어받은 세션이다
    pub prior_conversation: bool,
}

/// 이벤트 전부에서 고른 턴들 (`count`턴, `before` 번호 앞까지). `max_chars`면 오래된 턴부터 통째로 뺀다 (가장 최근 것 하나는 늘 준다)
pub fn read(events: &[Event], count: u32, before: Option<u32>, work: bool, max_chars: Option<u32>) -> Read {
    let (all, mut after) = turns(events);
    let total = all.len() as u32;
    let to = before.map_or(total, |b| b.saturating_sub(1).min(total));
    if to < total {
        after.clear();
    }
    let from = to.saturating_sub(count);
    let mut picked: Vec<ReadTurn> = all.into_iter().enumerate().skip(from as usize).take((to - from) as usize).map(|(i, t)| t.read(i as u32 + 1, work)).collect();
    if let Some(max) = max_chars {
        let mut left = max as usize;
        let mut keep = 0;
        for t in picked.iter().rev() {
            let chars: usize = t.pieces.iter().map(|p| p.text.chars().count() + p.answer.as_ref().map_or(0, |a| a.chars().count())).sum();
            if keep > 0 && chars > left {
                break;
            }
            left = left.saturating_sub(chars);
            keep += 1;
        }
        picked.drain(..picked.len() - keep);
    }
    let prior_conversation = events.iter().any(|e| matches!(&e.body, EventBody::PriorConversation(_) | EventBody::AgentSessionAdopted(_)));
    Read { total, turns: picked, after, prior_conversation }
}

fn block_text(c: &ContentBlock) -> String {
    match c {
        ContentBlock::Text(t) => t.text.clone(),
        ContentBlock::ResourceLink(l) => format!("[{}]", l.name),
        ContentBlock::Image(_) => "[image]".into(),
        ContentBlock::Unknown => String::new(),
    }
}

fn plan_text(p: &Plan) -> String {
    let line = |e: &porchr_proto::PlanEntry| {
        let mark = match e.status {
            PlanEntryStatus::Completed => "x",
            PlanEntryStatus::InProgress => ">",
            _ => " ",
        };
        format!("- [{mark}] {}", e.content)
    };
    p.entries.iter().map(line).collect::<Vec<_>>().join("\n")
}

fn permission_answer(r: &PermissionResolved) -> String {
    // 다음 글로 간 말은 그 글로 읽는다
    match r.message.as_deref().map(str::trim).filter(|m| !m.is_empty() && !r.sent_after_turn) {
        Some(m) => format!("{}: {m}", r.decision.name()),
        None => r.decision.name().to_string(),
    }
}

/// 질문마다 한 줄: 질문과 고를 것. 여럿이면 속성 이름을 앞에 (답과 맞추게)
fn question_text(r: &ElicitationRequest) -> String {
    let props: &BTreeMap<String, ElicitationProperty> = &r.requested_schema.properties;
    if props.is_empty() {
        return r.message.clone();
    }
    let line = |(key, p): (&String, &ElicitationProperty)| {
        let q = p.description().or(p.title()).unwrap_or(&r.message);
        let options: Vec<&str> = p.options().iter().map(|o| o.title.as_str()).collect();
        let options = if options.is_empty() { String::new() } else { format!(" ({})", options.join(" / ")) };
        if props.len() > 1 {
            format!("{key}: {q}{options}")
        } else {
            format!("{q}{options}")
        }
    };
    props.iter().map(line).collect::<Vec<_>>().join("\n")
}

fn question_answer(r: &ElicitationResolved) -> String {
    match r.content.as_ref().filter(|c| !c.is_empty()) {
        Some(c) if c.len() == 1 && c.keys().next().is_some_and(|k| k == "q1") => c.values().map(|v| v.display()).collect(),
        Some(c) => c.iter().map(|(k, v)| format!("{k}: {}", v.display())).collect::<Vec<_>>().join("\n"),
        None => match r.message.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
            Some(m) => format!("{}: {m}", r.action.name()),
            None => r.action.name().to_string(),
        },
    }
}

#[cfg(test)]
mod tests;
