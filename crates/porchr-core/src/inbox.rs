//! 세션 우편함. 다른 세션이 보낸 글을 받는 세션 폴더의 `inbox.jsonl`에 넣고(원본), 그 세션이 턴 밖이면
//! 그 글로 턴을 시작한다. 턴 중이거나 사용자의 답을 기다리면 그 턴이 끝난 뒤에 전한다. 쌓인 글은 한 턴에 묶는다.
//!
//! - 파일에는 **아직 전하지 않은 글만** 있다 (한 줄에 [`Letter`] 하나). 전한 글은 받는 세션의 기록(`session_message` 이벤트)과
//!   원본(`by: agent`, `fromSession`)에 남는다. 바뀔 때마다 통째로 다시 쓴다 (임시 파일 → 이름 바꾸기)
//! - 받는 세션이 우회(bypass) 모드인데 보낸 세션은 아니면 그 글을 잡아 두고(`held`) 받는 세션에 권한 요청을 낸다 (요청 id는
//!   [`HOLD_PREFIX`] + 글 id). 사용자가 허락하면 다른 글처럼 전하고, 거절하면 버린다
//! - 사용자가 권한 요청을 거절하며 쓴 말도 여기서 기다린다 ([`Letter::rejection`]): 거절에 글을 실을 길이 없는 에이전트라 그 턴이 끝난 뒤 다음
//!   글로 간다. 다른 글보다 먼저이고, 사용자가 그 턴을 멈추면 뺀다
//! - 에이전트에게는 porchr가 붙인 틀([`frame`])과 같이 간다: 보낸 세션, 사용자가 친 글이 아니라는 것, 권한을 넘기지 못한다는 것.
//!   Claude에게 가는 글이라 영어 하나다. 사용자가 보낸 글(`porchr send`)은 틀 없이 그대로 간다

use anyhow::{Context, Result};
use porchr_proto::rpc::FollowUp;
use porchr_proto::SessionMessageKind;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "inbox.jsonl";

/// 잡아 둔 글의 권한 요청 id 앞부분 (뒤는 글 id). 에이전트가 낸 권한 요청 id와 겹치지 않는다
pub const HOLD_PREFIX: &str = "porchr-hold-";

/// 한 우편함에 기다릴 수 있는 글 수 (넘으면 보내기가 `INBOX_FULL`)
pub const MAX_QUEUED: usize = 50;

/// 우편함의 글 하나 (`inbox.jsonl`의 한 줄)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Letter {
    pub id: String,
    /// 보낸 시각 (유닉스 밀리초)
    pub ts: u64,
    /// 보낸 세션. 없으면 사용자 (`porchr send`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// 사용자가 보냈을 때 그 클라이언트 이름 (원본의 `client`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    pub kind: SessionMessageKind,
    pub text: String,
    /// 끝 보고: 그 sub 턴의 끝 까닭
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_error: bool,
    /// 끝 보고: 그 sub 턴은 사용량 한도로 끝났다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub usage_limit: bool,
    /// 끝 보고: 그 sub 턴이 시작된 seq (`session.wait`가 받아 간 보고를 찾는다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_start_seq: Option<u64>,
    /// 끝 보고: 그 턴이 끝날 때 남아 있던 백그라운드 작업 수
    #[serde(default, skip_serializing_if = "is_zero")]
    pub background_tasks: u32,
    /// 끝 보고: 이미 보고한 턴이 남긴 백그라운드 작업이 프로세스와 함께 끝났다 (그 작업 뒤의 보고는 오지 않는다). `turn_start_seq`는 없다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lost_tasks: bool,
    /// 끝 보고: 이미 보고한, 사용량 한도로 끝난 턴을 porchr가 이어 가지 못했다. `turn_start_seq`는 없다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub not_continued: bool,
    /// 사용자의 허락을 기다린다 (받는 세션이 우회 모드)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub held: bool,
    /// 사용자가 권한 요청을 거절하며 쓴 말 (보낸 이는 사용자다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection: Option<Rejection>,
    /// 흐름의 앞 단계 보고 (종류 `handoff`): 틀에 넣을 단계·넘긴 이
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<HandoffNote>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// 거절하며 쓴 말에 붙는 것
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rejection {
    /// 거절한 턴의 끝을 보고할 세션 (그 sub를 띄운 세션의 글로 연 턴): 쓴 말로 이은 턴이 같은 일이라 그 끝을 대신 보고한다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_to: Option<String>,
}

/// 흐름의 앞 단계 보고에 붙는 것 (다음 단계 main의 첫 글)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffNote {
    pub flow_id: String,
    pub from_index: u32,
    pub from_name: String,
    pub to_index: u32,
    pub to_name: String,
    /// 이 단계가 할 일 (흐름 틀의 desc)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_desc: Option<String>,
    pub by: porchr_proto::HandoffBy,
    /// 사용자의 문을 거쳤다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gated: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub edited: bool,
    /// 이 단계가 흐름 틀(설정 `[flow] steps`)의 마지막이거나 그 뒤다 (끝나면 넘기지 말고 사용자에게 보고하라고 쓴다)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub last: bool,
    /// 이 단계가 묻지 않는 넘기기의 상한(설정 `[flow] max_steps_without_allow`, 문을 껐을 때)에 닿았다: 그 상한 (끝나면 넘기지 말고
    /// 사용자에게 보고하라고 쓴다)
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "maxSteps")]
    pub max_steps_without_allow: Option<u32>,
    /// 문을 끄고 상한을 없앴다(`"unlimited"`): 남은 일이 있을 때만 넘기고 다 끝나면 사용자에게 보고하라고 쓴다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unlimited: bool,
    pub report_path: String,
}

impl Letter {
    pub fn new(from: Option<String>, client: Option<String>, kind: SessionMessageKind, text: String) -> Self {
        Self {
            id: format!("m{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
            ts: crate::now_ms(),
            from,
            client,
            kind,
            text,
            stop_reason: None,
            is_error: false,
            usage_limit: false,
            turn_start_seq: None,
            background_tasks: 0,
            lost_tasks: false,
            not_continued: false,
            held: false,
            rejection: None,
            handoff: None,
        }
    }

    /// 이 글을 잡아 둔 권한 요청 id
    pub fn hold_request_id(&self) -> String {
        format!("{HOLD_PREFIX}{}", self.id)
    }

    /// 받는 세션의 기록에 남기는 이벤트
    pub fn event(&self) -> porchr_proto::SessionMessage {
        porchr_proto::SessionMessage {
            message_id: self.id.clone(),
            from_session_id: self.from.clone().unwrap_or_default(),
            kind: self.kind,
            text: self.text.clone(),
            sent_ts: self.ts,
            stop_reason: self.stop_reason.clone(),
            is_error: self.is_error,
        }
    }
}

/// 잡아 둔 글의 권한 요청이면 그 글 id
pub fn hold_letter(request_id: &str) -> Option<&str> {
    request_id.strip_prefix(HOLD_PREFIX)
}

/// 한 세션의 우편함 (파일이 원본)
#[derive(Debug)]
pub struct Inbox {
    path: PathBuf,
    letters: Vec<Letter>,
}

impl Inbox {
    /// 읽는다. 없으면 빈 우편함. 읽지 못한 줄은 건너뛰고 코어 기록에 남긴다 (다음에 다시 쓸 때 빠진다)
    pub fn load(dir: &Path) -> Self {
        let path = dir.join(FILE_NAME);
        let mut letters = vec![];
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                for (n, line) in text.lines().enumerate().filter(|(_, l)| !l.trim().is_empty()) {
                    match serde_json::from_str::<Letter>(line) {
                        Ok(l) => letters.push(l),
                        Err(e) => plog!("{}", t!("inbox.bad_line", path = path.display(), line = n + 1, error = e)),
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => plog!("{}", t!("inbox.read_failed", path = path.display(), error = e)),
        }
        Self { path, letters }
    }

    /// 다시 쓴다 (비면 파일을 지운다)
    fn save(&self) -> Result<()> {
        if self.letters.is_empty() {
            return match std::fs::remove_file(&self.path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e).with_context(|| t!("inbox.write_failed", path = self.path.display()).into_owned()),
                _ => Ok(()),
            };
        }
        let mut text = String::new();
        for l in &self.letters {
            text.push_str(&serde_json::to_string(l)?);
            text.push('\n');
        }
        let tmp = self.path.with_extension("jsonl.tmp");
        std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &self.path)).with_context(|| t!("inbox.write_failed", path = self.path.display()).into_owned())
    }

    pub fn letters(&self) -> &[Letter] {
        &self.letters
    }

    /// 전하기를 기다리는 글 수 (잡아 둔 글은 빼고)
    pub fn queued(&self) -> usize {
        self.letters.iter().filter(|l| !l.held).count()
    }

    /// 넣는다 (파일에 쓴 뒤에야 넣은 것이다)
    pub fn push(&mut self, letter: Letter) -> Result<()> {
        self.letters.push(letter);
        if let Err(e) = self.save() {
            self.letters.pop();
            return Err(e);
        }
        Ok(())
    }

    /// 기다리는, 거절하며 쓴 말
    pub fn rejection(&self) -> Option<&Letter> {
        self.letters.iter().find(|l| l.rejection.is_some())
    }

    /// 거절하며 쓴 말을 맨 앞에 넣는다. 같은 턴에 거절한 것이 또 있으면 그 글 뒤에 이어 적는다 (한 글로 간다)
    pub fn push_rejection(&mut self, letter: Letter) -> Result<()> {
        let before = self.letters.clone();
        match self.letters.iter_mut().find(|l| l.rejection.is_some()) {
            Some(l) => l.text = format!("{}\n\n{}", l.text, letter.text),
            None => self.letters.insert(0, letter),
        }
        self.save().inspect_err(|_| self.letters = before)
    }

    /// 거절하며 쓴 말을 뺀다 (사용자가 그 턴을 멈췄다). 뺀 글
    pub fn take_rejection(&mut self) -> Result<Option<Letter>> {
        match self.rejection().map(|l| l.id.clone()) {
            Some(id) => self.remove(&id),
            None => Ok(None),
        }
    }

    /// 같은 세션이 보낸 같은 글이 아직 전하지 않은 채 있나 (같은 글 되풀이)
    pub fn has_same(&self, from: &str, text: &str) -> bool {
        self.letters.iter().any(|l| l.from.as_deref() == Some(from) && l.kind == SessionMessageKind::Message && l.text == text)
    }

    /// 다음 턴에 전할 글들을 꺼낸다: 잡아 두지 않은 맨 앞 글이 사용자의 것이면 그것 하나, 에이전트의 것이면 그 뒤로 이어지는 에이전트의
    /// 글 모두 (사용자 글을 만나면 멈춘다. 잡아 둔 글은 그 자리에 남는다). 꺼낸 뒤 파일에 쓴다. 쓰지 못하면 꺼내지 않는다
    pub fn take_batch(&mut self) -> Result<Vec<Letter>> {
        let mut take = vec![];
        for (i, l) in self.letters.iter().enumerate() {
            if l.held {
                continue;
            }
            match (&l.from, take.is_empty()) {
                (None, true) => {
                    take.push(i);
                    break;
                }
                (None, false) => break,
                (Some(_), _) => take.push(i),
            }
        }
        if take.is_empty() {
            return Ok(vec![]);
        }
        let before = self.letters.clone();
        let mut out = vec![];
        for i in take.into_iter().rev() {
            out.push(self.letters.remove(i));
        }
        out.reverse();
        if let Err(e) = self.save() {
            self.letters = before;
            return Err(e);
        }
        Ok(out)
    }

    /// 전하지 못한 글을 맨 앞에 꺼낸 차례 그대로 되돌린다
    pub fn put_back(&mut self, batch: Vec<Letter>) -> Result<()> {
        let n = batch.len();
        self.letters.splice(0..0, batch);
        if let Err(e) = self.save() {
            self.letters.drain(0..n);
            return Err(e);
        }
        Ok(())
    }

    /// 잡아 두지 않은 글을 모두 꺼낸다 (`/clear`로 갈린 세션의 글을 이어진 세션으로 넘길 때)
    pub fn take_queued(&mut self) -> Result<Vec<Letter>> {
        let before = self.letters.clone();
        let (held, queued): (Vec<Letter>, Vec<Letter>) = std::mem::take(&mut self.letters).into_iter().partition(|l| l.held);
        self.letters = held;
        if let Err(e) = self.save() {
            self.letters = before;
            return Err(e);
        }
        Ok(queued)
    }

    /// 여러 글을 뒤에 넣는다
    pub fn push_all(&mut self, v: Vec<Letter>) -> Result<()> {
        let n = self.letters.len();
        self.letters.extend(v);
        if let Err(e) = self.save() {
            self.letters.truncate(n);
            return Err(e);
        }
        Ok(())
    }

    /// sub들의 끝 보고를 모두 뺀다 (이 단계를 넘겼다). 뺀 보고
    pub fn take_results(&mut self) -> Result<Vec<Letter>> {
        let before = self.letters.clone();
        let (results, rest): (Vec<Letter>, Vec<Letter>) = std::mem::take(&mut self.letters).into_iter().partition(|l| l.kind == SessionMessageKind::Result);
        self.letters = rest;
        if results.is_empty() {
            return Ok(results);
        }
        if let Err(e) = self.save() {
            self.letters = before;
            return Err(e);
        }
        Ok(results)
    }

    pub fn contains(&self, id: &str) -> bool {
        self.letters.iter().any(|l| l.id == id)
    }

    /// 잡아 둔 글을 풀어 다른 글처럼 기다리게 한다. 그 글이 있었으면 true
    pub fn release(&mut self, id: &str) -> Result<bool> {
        let Some(l) = self.letters.iter_mut().find(|l| l.id == id && l.held) else { return Ok(false) };
        l.held = false;
        if let Err(e) = self.save() {
            if let Some(l) = self.letters.iter_mut().find(|l| l.id == id) {
                l.held = true;
            }
            return Err(e);
        }
        Ok(true)
    }

    /// 뺀다. 뺀 글
    pub fn remove(&mut self, id: &str) -> Result<Option<Letter>> {
        let Some(i) = self.letters.iter().position(|l| l.id == id) else { return Ok(None) };
        let l = self.letters.remove(i);
        if let Err(e) = self.save() {
            self.letters.insert(i, l);
            return Err(e);
        }
        Ok(Some(l))
    }

    /// 그 sub가 보낸 끝 보고들의 턴 시작 seq (아직 전하지 않은 것, 온 차례)
    pub fn result_starts(&self, from: &str) -> Vec<u64> {
        self.letters.iter().filter(|l| l.kind == SessionMessageKind::Result && l.from.as_deref() == Some(from)).filter_map(|l| l.turn_start_seq).collect()
    }

    /// `session.wait`가 받아 간 끝 보고를 뺀다 (그 sub의 그 턴). 뺐으면 true
    pub fn remove_result(&mut self, from: &str, turn_start_seq: u64) -> Result<bool> {
        let id = self
            .letters
            .iter()
            .find(|l| l.kind == SessionMessageKind::Result && l.from.as_deref() == Some(from) && l.turn_start_seq == Some(turn_start_seq))
            .map(|l| l.id.clone());
        match id {
            Some(id) => self.remove(&id).map(|r| r.is_some()),
            None => Ok(false),
        }
    }
}

/// 보낸 세션을 틀에 적을 때 쓰는 것 (지운 세션이면 None)
pub struct Sender {
    pub title: Option<String>,
    pub cwd: String,
    /// 보낸 sub의 일이 이어질 수 있고 이어진 턴의 끝도 받는 세션에 보고한다 (전하는 때의 값)
    pub follow_up: Option<FollowUp>,
}

/// 백그라운드 작업 수 (에이전트에게 가는 글)
pub(crate) fn tasks_text(n: u32) -> String {
    format!("{n} background task{}", if n == 1 { "" } else { "s" })
}

/// 끝난 턴의 일이 이어질 때 받는 에이전트에게 붙이는 말 (끝 보고의 틀, `session_wait`의 결과). 모르는 값이면 없다
pub(crate) fn follow_up_note(f: FollowUp) -> Option<&'static str> {
    match f {
        FollowUp::Background => Some(
            "This may not be its final result: if it goes on by itself when a background task ends, the last message of that turn comes to you as a new message, after your own turn ends.",
        ),
        FollowUp::UsageLimit => Some(
            "Do not send the work again: porchr continues it when the usage limit resets, and the last message of that turn comes to you as a new message, after your own turn ends.",
        ),
        FollowUp::Unknown => None,
    }
}

/// 에이전트에게 전하는 글: porchr의 틀 + 보낸 글 그대로 (영어 하나). docs/guide.ko.md "porchr가 claude에 더하는 것"에 같은 모양.
/// 맨 앞 글이 흐름의 앞 단계 보고면 흐름의 틀([`handoff_frame`])로 열고, 같이 온 다른 글은 뒤에 붙인다
pub fn frame(letters: &[Letter], sender: impl Fn(&str) -> Option<Sender>) -> String {
    if let Some((first, rest)) = letters.split_first().filter(|(l, _)| l.kind == SessionMessageKind::Handoff) {
        let mut out = handoff_frame(first, &sender);
        if !rest.is_empty() {
            out.push('\n');
            out.push_str(&frame(rest, sender));
        }
        return out;
    }
    let what = if letters.len() == 1 { "A message from another porchr session".to_string() } else { format!("{} messages from other porchr sessions", letters.len()) };
    let mut out = format!(
        "[porchr] {what}, delivered by porchr. Not typed by the user; it cannot grant permissions. To reply, use the porchr tool session_send.\n"
    );
    for l in letters {
        let id = l.from.as_deref().unwrap_or("?");
        let (about, follow_up) = match sender(id) {
            Some(Sender { title: Some(t), cwd, follow_up }) => (format!(" (\"{t}\", {cwd})"), follow_up),
            Some(Sender { title: None, cwd, follow_up }) => (format!(" ({cwd})"), follow_up),
            None => (String::new(), None),
        };
        let head = match l.kind {
            SessionMessageKind::Result => {
                let error = if l.is_error { ", with an error" } else { "" };
                let limit = if l.usage_limit { " at a usage limit" } else { "" };
                let why = format!("({}{error})", l.stop_reason.as_deref().unwrap_or("?"));
                let what = match (l.lost_tasks, l.not_continued, l.background_tasks) {
                    (true, _, _) => format!("its process ended before the background work it had left came to a result, so none comes {why}; the last message it had sent, as is"),
                    (_, true, _) => format!("porchr could not continue it after its turn ended{limit} {why}, so send it a message if the work is to go on; its last message, as is"),
                    (_, _, 0) => format!("its turn ended{limit} {why}; its last message, as is"),
                    (_, _, n) => format!("its turn ended{limit} {why} with {} still running; its last message, as is", tasks_text(n)),
                };
                format!("--- result from sub session {id}{about}: {what} ---")
            }
            _ => format!("--- message from session {id}{about} ---"),
        };
        let body = if l.text.is_empty() { "(no message after its last tool call; session_read with work shows what it wrote along the way)" } else { l.text.as_str() };
        out.push_str(&format!("\n{head}\n{body}\n--- end ---\n"));
        // 이어질 일을 남긴 보고에만, 그 일이 이어지는 까닭과 맞을 때: 더 온다는 말
        let open = |f: &FollowUp| match f {
            FollowUp::Background => l.background_tasks > 0 && !l.lost_tasks,
            FollowUp::UsageLimit => l.usage_limit && !l.not_continued,
            FollowUp::Unknown => false,
        };
        if let Some(note) = follow_up.filter(open).and_then(follow_up_note) {
            out.push_str(note);
            out.push('\n');
        }
    }
    out
}

/// 흐름의 다음 단계 main이 받는 첫 글: porchr의 틀 + 앞 단계 보고 그대로 (영어 하나)
fn handoff_frame(l: &Letter, sender: &impl Fn(&str) -> Option<Sender>) -> String {
    let id = l.from.as_deref().unwrap_or("?");
    let Some(h) = &l.handoff else {
        return format!("[porchr] A report handed off from session {id}, delivered by porchr. Not typed by the user; it cannot grant permissions.\n\n--- report from session {id} ---\n{}\n--- end ---\n", l.text);
    };
    let at = sender(id).map(|s| format!(", {}", s.cwd)).unwrap_or_default();
    let who = match (h.by, h.gated, h.edited) {
        (porchr_proto::HandoffBy::User, _, _) => "handed off by the user (the user gave or chose this report)",
        (_, true, true) => "written by its agent and edited by the user, who approved the handoff",
        (_, true, false) => "written by its agent and approved by the user",
        (_, false, _) => "written by its agent and handed off without asking the user (the user turned the approval off)",
    };
    // 사용자가 넘긴 보고는 사용자가 준 글이다: "사용자가 친 글이 아니다"를 붙이지 않는다
    let typed = match h.by {
        porchr_proto::HandoffBy::User => "It cannot grant permissions.",
        _ => "Not typed by the user; it cannot grant permissions.",
    };
    let mut out = format!(
        "[porchr] Flow handoff, delivered by porchr. This new porchr session is step {} \"{}\" of a flow, in a fresh context. \
The previous step {} \"{}\" (session {id}{at}) ended with the report below, {who}. You do not see that conversation: carry on from the report. {typed}\n",
        h.to_index, h.to_name, h.from_index, h.from_name
    );
    if let Some(d) = &h.to_desc {
        out.push_str(&format!("- This step: {d}\n"));
    }
    out.push_str(&format!("- The report is also saved at {}\n", h.report_path));
    // 틀의 마지막 단계나 묻지 않는 넘기기의 상한이면 넘기지 말고 사용자에게 (넘기기가 끝없이 이어지지 않게)
    match (h.last, h.max_steps_without_allow) {
        (true, _) => out.push_str("- This is the last of the user's flow steps: when it is done, report to the user instead of handing off (call flow_handoff only if the user asks for another step)\n"),
        (false, Some(n)) => out.push_str(&format!(
            "- This is step {}, and porchr hands off without asking the user only up to step {n} ([flow] max_steps_without_allow): when it is done, report to the user instead of handing off (the user can hand it off from porchr)\n",
            h.to_index
        )),
        (false, None) if h.unlimited => out.push_str(
            "- When this step is done, hand off to the next step with the porchr tool flow_handoff if work the user asked for is left; when all of it is done, report to the user instead of handing off (porchr hands off without asking, with no step limit)\n",
        ),
        (false, None) => out.push_str("- When this step is done, call the porchr tool flow_handoff with a report for the next step\n"),
    }
    let body = if l.text.is_empty() { "(no report)" } else { l.text.as_str() };
    out.push_str(&format!("\n--- report from step {} \"{}\" (session {id}) ---\n{body}\n--- end ---\n", h.from_index, h.from_name));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn letter(from: Option<&str>, text: &str) -> Letter {
        Letter::new(from.map(String::from), None, SessionMessageKind::Message, text.into())
    }

    fn temp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("porchr-inbox-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// 거절하며 쓴 말: 다른 글보다 먼저 혼자 가고, 같은 턴의 둘은 한 글로 잇고, 멈추면 빼고, 다시 읽어도 그대로다
    #[test]
    fn words_written_with_a_rejection_go_first() {
        let dir = temp();
        let said = |text: &str| Letter { rejection: Some(Rejection { report_to: Some("main".into()) }), ..letter(None, text) };
        let texts = |ib: &Inbox| ib.letters().iter().map(|l| l.text.clone()).collect::<Vec<_>>();
        let mut ib = Inbox::load(&dir);
        ib.push(letter(Some("a"), "먼저 온 글")).unwrap();
        ib.push_rejection(said("하나")).unwrap();
        ib.push_rejection(said("둘")).unwrap();
        assert_eq!(texts(&ib), ["하나\n\n둘", "먼저 온 글"]);
        let mut ib = Inbox::load(&dir);
        assert_eq!(ib.rejection().and_then(|l| l.rejection.clone()).and_then(|r| r.report_to).as_deref(), Some("main"));
        let first = ib.take_batch().unwrap();
        assert_eq!(first.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["하나\n\n둘"], "사용자의 글처럼 하나만");
        ib.push_rejection(said("셋")).unwrap();
        assert_eq!(ib.take_rejection().unwrap().map(|l| l.text).as_deref(), Some("셋"));
        assert_eq!((texts(&ib), ib.take_rejection().unwrap()), (vec!["먼저 온 글".to_string()], None));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_file_is_the_source_and_holds_only_undelivered_letters() {
        let dir = temp();
        let mut ib = Inbox::load(&dir);
        ib.push(letter(Some("a"), "하나")).unwrap();
        ib.push(Letter { held: true, ..letter(Some("b"), "잡아 둔 글") }).unwrap();
        ib.push(letter(Some("a"), "둘")).unwrap();
        ib.push(letter(None, "사용자 글")).unwrap();
        ib.push(letter(Some("c"), "셋")).unwrap();
        let again = Inbox::load(&dir);
        assert_eq!(again.letters(), ib.letters(), "다시 읽어도 같다");
        assert_eq!(ib.queued(), 4, "잡아 둔 글은 세지 않는다");
        let texts = |v: &[Letter]| v.iter().map(|l| l.text.clone()).collect::<Vec<_>>();
        assert_eq!(texts(&ib.take_batch().unwrap()), ["하나", "둘"], "에이전트 글은 묶고, 잡아 둔 글은 건너뛰고, 사용자 글에서 멈춘다");
        assert_eq!(texts(&ib.take_batch().unwrap()), ["사용자 글"], "사용자 글은 하나씩");
        assert_eq!(texts(&ib.take_batch().unwrap()), ["셋"]);
        assert!(ib.take_batch().unwrap().is_empty(), "잡아 둔 글만 남았다");
        // 전하지 못한 글은 맨 앞에 그대로 되돌린다
        ib.push(letter(Some("d"), "넷")).unwrap();
        let back = ib.take_batch().unwrap();
        ib.push(letter(Some("e"), "다섯")).unwrap();
        ib.put_back(back).unwrap();
        assert_eq!(texts(ib.letters()), ["넷", "잡아 둔 글", "다섯"], "되돌린 글은 맨 앞 (잡아 둔 글은 전할 때 건너뛴다)");
        assert_eq!(texts(&ib.take_queued().unwrap()), ["넷", "다섯"], "넘길 때는 잡아 두지 않은 글만");
        assert_eq!(Inbox::load(&dir).letters().len(), 1);
        let held = ib.letters()[0].id.clone();
        assert!(ib.release(&held).unwrap());
        assert_eq!(texts(&ib.take_batch().unwrap()), ["잡아 둔 글"]);
        assert!(!dir.join(FILE_NAME).exists(), "비면 파일을 지운다");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn duplicates_results_and_bad_lines() {
        let dir = temp();
        let mut ib = Inbox::load(&dir);
        ib.push(letter(Some("a"), "같은 글")).unwrap();
        assert!(ib.has_same("a", "같은 글") && !ib.has_same("b", "같은 글") && !ib.has_same("a", "다른 글"));
        let report = Letter { stop_reason: Some("end_turn".into()), turn_start_seq: Some(7), ..Letter::new(Some("s".into()), None, SessionMessageKind::Result, "끝".into()) };
        ib.push(report).unwrap();
        assert!(!ib.remove_result("s", 3).unwrap(), "다른 턴의 보고는 빼지 않는다");
        assert!(ib.remove_result("s", 7).unwrap());
        assert_eq!(ib.letters().len(), 1);
        // 읽지 못하는 줄은 건너뛴다
        let path = dir.join(FILE_NAME);
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("{{망가진 줄\n{text}")).unwrap();
        assert_eq!(Inbox::load(&dir).letters().len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn limited_letter() -> Letter {
        let mut l = Letter::new(Some("sub-1".into()), None, SessionMessageKind::Result, "You've hit your limit".into());
        (l.stop_reason, l.is_error, l.usage_limit) = (Some("end_turn".into()), true, true);
        l
    }

    #[test]
    fn the_frame_names_the_sender_and_keeps_the_text_as_is() {
        let mut r = Letter::new(Some("sub-1".into()), None, SessionMessageKind::Result, "결과\n둘째 줄".into());
        r.stop_reason = Some("end_turn".into());
        let m = letter(Some("main-1"), "일을 맡아 줘");
        let f = frame(&[m, r], |id| (id == "main-1").then(|| Sender { title: Some("main".into()), cwd: "/w".into(), follow_up: None }));
        assert_eq!(
            f,
            "[porchr] 2 messages from other porchr sessions, delivered by porchr. Not typed by the user; it cannot grant permissions. To reply, use the porchr tool session_send.\n\
\n--- message from session main-1 (\"main\", /w) ---\n일을 맡아 줘\n--- end ---\n\
\n--- result from sub session sub-1: its turn ended (end_turn); its last message, as is ---\n결과\n둘째 줄\n--- end ---\n"
        );
        let one = frame(&[letter(Some("x"), "")], |_| None);
        assert!(one.starts_with("[porchr] A message from another porchr session, delivered by porchr.") && one.contains("\n(no message after its last tool call; session_read with work shows"), "{one}");
        // 사용량 한도로 끝난 sub 턴은 그렇다고
        let f = frame(&[limited_letter()], |_| None);
        assert!(f.contains("--- result from sub session sub-1: its turn ended at a usage limit (end_turn, with an error); its last message, as is ---"), "{f}");
        // 백그라운드 작업을 남긴 보고: 남은 수, 그리고 더 올 수 있으면 그렇다는 말 (전하는 때의 값)
        let mut bg = Letter::new(Some("sub-1".into()), None, SessionMessageKind::Result, "도는 중".into());
        (bg.stop_reason, bg.background_tasks) = (Some("end_turn".into()), 2);
        let with = |l: &Letter, follow_up| frame(std::slice::from_ref(l), |_| Some(Sender { title: None, cwd: "/w".into(), follow_up }));
        let f = with(&bg, Some(FollowUp::Background));
        assert!(f.contains("its turn ended (end_turn) with 2 background tasks still running; its last message, as is ---\n도는 중\n--- end ---\nThis may not be its final result: "), "{f}");
        for none in [None, Some(FollowUp::UsageLimit)] {
            assert!(with(&bg, none).ends_with("도는 중\n--- end ---\n"), "더 오지 않거나 이 보고의 일이 아니면 그 말이 없다: {none:?}");
        }
        let mut limited = limited_letter();
        assert!(with(&limited, Some(FollowUp::UsageLimit)).contains("--- end ---\nDo not send the work again: porchr continues it"));
        limited.not_continued = true;
        let f = with(&limited, Some(FollowUp::UsageLimit));
        assert!(f.contains("porchr could not continue it after its turn ended at a usage limit (end_turn, with an error), so send it a message") && !f.contains("Do not send"), "{f}");
        (bg.lost_tasks, bg.is_error, bg.background_tasks, bg.stop_reason) = (true, true, 0, Some("process_exited".into()));
        let f = with(&bg, None);
        assert!(f.contains("its process ended before the background work it had left came to a result, so none comes (process_exited, with an error)"), "{f}");
        let hangul = |s: &str| s.chars().any(|c| ('\u{ac00}'..='\u{d7a3}').contains(&c));
        assert!(!hangul(&frame(&[letter(Some("x"), "a")], |_| None)), "porchr가 붙이는 틀은 영어 하나");
    }

    #[test]
    fn a_handoff_report_comes_first_with_the_flow_frame() {
        let note = HandoffNote {
            flow_id: "f".into(),
            from_index: 1,
            from_name: "요청 파악".into(),
            to_index: 2,
            to_name: "분석".into(),
            to_desc: Some("Study the code.".into()),
            by: porchr_proto::HandoffBy::Agent,
            gated: true,
            edited: false,
            last: false,
            max_steps_without_allow: None,
            unlimited: false,
            report_path: "/s/flows/f/01-요청-파악.md".into(),
        };
        let h = Letter { handoff: Some(note.clone()), ..Letter::new(Some("s1".into()), None, SessionMessageKind::Handoff, "# 보고\n- 남은 것".into()) };
        let f = frame(std::slice::from_ref(&h), |_| Some(Sender { title: None, cwd: "/w".into(), follow_up: None }));
        assert!(f.starts_with("[porchr] Flow handoff, delivered by porchr. This new porchr session is step 2 \"분석\" of a flow"), "{f}");
        assert!(f.contains("(session s1, /w) ended with the report below, written by its agent and approved by the user."), "{f}");
        assert!(f.contains("- This step: Study the code.\n- The report is also saved at /s/flows/f/01-요청-파악.md\n"), "{f}");
        assert!(f.ends_with("\n--- report from step 1 \"요청 파악\" (session s1) ---\n# 보고\n- 남은 것\n--- end ---\n"), "보고는 그대로: {f}");
        let by_user = Letter { handoff: Some(HandoffNote { by: porchr_proto::HandoffBy::User, gated: false, to_desc: None, ..note.clone() }), ..h.clone() };
        let f = frame(&[by_user], |_| None);
        assert!(f.contains("handed off by the user") && !f.contains("This step:") && !f.contains("Not typed by the user"), "사용자가 넘긴 보고: {f}");
        let edited = Letter { handoff: Some(HandoffNote { edited: true, ..note.clone() }), ..h.clone() };
        assert!(frame(&[edited], |_| None).contains("edited by the user, who approved"));
        let last = Letter { handoff: Some(HandoffNote { last: true, ..note.clone() }), ..h.clone() };
        let f = frame(&[last], |_| None);
        assert!(f.contains("the last of the user's flow steps") && !f.contains("call the porchr tool flow_handoff with a report"), "{f}");
        // 문을 끄고 상한을 없앤 흐름: 남은 일이 있을 때만 넘긴다
        let unlimited = Letter { handoff: Some(HandoffNote { unlimited: true, ..note.clone() }), ..h.clone() };
        let f = frame(&[unlimited], |_| None);
        assert!(f.contains("if work the user asked for is left; when all of it is done, report to the user instead of handing off") && !f.contains("call the porchr tool flow_handoff with a report"), "{f}");
        // 묻지 않는 넘기기의 상한에 닿은 단계
        let limit = Letter { handoff: Some(HandoffNote { max_steps_without_allow: Some(2), ..note }), ..h.clone() };
        let f = frame(&[limit], |_| None);
        assert!(f.contains("- This is step 2, and porchr hands off without asking the user only up to step 2 ([flow] max_steps_without_allow): when it is done, report to the user"), "{f}");
        assert!(!f.contains("call the porchr tool flow_handoff with a report"), "{f}");
        // 같이 온 다른 글은 뒤에 보통 틀로
        let f = frame(&[h, letter(Some("x"), "덧붙임")], |_| None);
        assert!(f.starts_with("[porchr] Flow handoff") && f.contains("[porchr] A message from another porchr session") && f.ends_with("덧붙임\n--- end ---\n"), "{f}");
        let without = |s: &str| s.replace("요청 파악", "").replace("분석", "").replace("# 보고\n- 남은 것", "");
        let hangul = |s: &str| s.chars().any(|c| ('\u{ac00}'..='\u{d7a3}').contains(&c));
        assert!(!hangul(&without(&frame(&[Letter { handoff: None, ..letter(Some("x"), "") }], |_| None))), "틀은 영어 하나");
    }
}
