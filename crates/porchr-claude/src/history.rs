//! Claude Code 자기 기록 읽기 (이어받기 목록, 이어 가기 전의 문). **읽기만 한다** (에이전트의 파일을 고쳐 쓰지 않는다). 문서에 없는 형식이라
//! 못 읽으면 물러선다: 목록은 비고(`unreadable`)·센다(`skipped`), 있나·열림은 "모름".
//!
//! 자리 ([`Store::for_child`]): 띄우는 claude가 보는 곳과 같게. 자식 환경에 `CLAUDE_CONFIG_DIR`가 남으면(`[claude] pass_env`, 기본은
//! `CLAUDE*`라 뺀다) 그것, 아니면 자식의 `HOME` 아래 `.claude`. Claude Code 2.1.325로 본 것:
//! - `projects/<폴더 이름>/<uuid>.jsonl`: 대화 기록. 폴더 이름은 시작 폴더의 realpath를 NFC로 바꾼 뒤 영문·숫자 밖의 UTF-16 글자마다 `-`,
//!   200자를 넘으면 앞 200자 + `-` + 해시 ([`dir_name`]). 다른 폴더에서 `--resume`해도 찾는다 (지금 폴더 → `projects/*`)
//! - 목록 (Claude Code·Agent SDK `listSessions`가 하는 것): 기록 폴더 바로 아래 `<uuid>.jsonl` 보통 파일만, 파일마다 앞 64KB·뒤 64KB.
//!   시작 폴더 = 앞부분 첫 `cwd`, 이름 = 마지막 `custom-title`, 없으면 마지막 `ai-title`, 브랜치 = 뒤부분 마지막 `gitBranch`(없으면 앞부분),
//!   고친 때 = (마지막 메시지 시각, mtime) 중 이른 쪽, 대화 줄(user·assistant)이 없는 파일은 "없음". 빼는 것: `isSidechain`, `teamName`.
//!   `entrypoint`가 `sdk-cli`인 세션(porchr가 만든 세션)은 빼지 않는다
//! - `sessions/<pid>.json`: 도는 프로세스 (`-p`도 쓴다). Claude Code처럼 `kill(pid, 0)`이 되고 `procStart`가 지금 `ps -o lstart=` 글과 같을
//!   때만 살아 있다고 본다 ([`Store::open_sessions`])

use porchr_core::adapter::{HistoryEntry, HistoryFind, HistoryList, Presence, RecordedMode};
use porchr_proto::rpc::AgentSessionOpen;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

/// 기록 파일마다 읽는 앞·뒤 크기 (Claude Code와 같다)
pub const EDGE: u64 = 64 * 1024;
/// 기록을 끝에서부터 읽을 때 한 번에 읽는 크기 ([`find_from_end`])
const TAIL_BLOCK: usize = 256 * 1024;
/// 첫 글의 길이 (넘으면 자르고 `…`)
const PROMPT_MAX: usize = 200;
/// 폴더 이름이 이보다 길면 자르고 해시를 붙인다
const DIR_NAME_MAX: usize = 200;

/// 첫 글에서 대체 후보로만 보는 Claude Code 내장 명령 (그 밖의 명령은 `/명령 인자`가 첫 글이다)
const BUILTIN_COMMANDS: &[&str] = &[
    "clear", "compact", "config", "context", "cost", "effort", "exit", "export", "help", "init", "login", "logout", "mcp", "memory", "model",
    "permissions", "rename", "resume", "review", "status",
];

/// Claude Code 기록 폴더 하나 (`~/.claude` 자리)
#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// 자식 claude가 보는 자리: 자식 환경의 `CLAUDE_CONFIG_DIR`, 없으면 그 `HOME`의 `.claude`. 둘 다 없으면 없다 ("모름")
    pub fn for_child(env: &[(OsString, OsString)]) -> Option<Self> {
        let get = |k: &str| env.iter().find(|(n, v)| n == k && !v.is_empty()).map(|(_, v)| PathBuf::from(v));
        get("CLAUDE_CONFIG_DIR").or_else(|| get("HOME").map(|h| h.join(".claude"))).map(Self::at)
    }

    fn projects(&self) -> PathBuf {
        self.root.join("projects")
    }

    /// 목록 (차례는 아무렇게나)
    pub fn list(&self) -> HistoryList {
        let rd = match std::fs::read_dir(self.projects()) {
            Ok(rd) => rd,
            Err(e) => return HistoryList { entries: vec![], skipped: 0, unreadable: Some(format!("{}: {e}", self.projects().display())) },
        };
        let mut out = HistoryList::default();
        for dir in rd.flatten() {
            let Ok(files) = std::fs::read_dir(dir.path()) else { continue };
            for f in files.flatten() {
                let name = f.file_name();
                let Some(id) = name.to_str().and_then(|n| n.strip_suffix(".jsonl")).filter(|id| is_uuid(id)) else { continue };
                // 보통 파일만 (하위 폴더·symlink는 빼고)
                if !f.file_type().is_ok_and(|t| t.is_file()) {
                    continue;
                }
                match read_record(&f.path(), id) {
                    Record::Entry(e, meta) if !meta.excluded => out.entries.push(e),
                    Record::Entry(..) | Record::Empty => {}
                    Record::Unreadable => out.skipped += 1,
                }
            }
        }
        out
    }

    /// id(uuid)면 그 기록, 아니면 이름 (Claude Code `--resume <이름>`처럼 `custom-title`, 없으면 `ai-title`과 대소문자·앞뒤 공백 없이)
    pub fn find(&self, key: &str) -> HistoryFind {
        let key = key.trim();
        if is_uuid(key) {
            return match self.locate(key, None) {
                Located::Found(p) => match read_record_deep(&p, key) {
                    Record::Entry(e, _) => HistoryFind::Found(e),
                    Record::Empty => HistoryFind::NotFound,
                    Record::Unreadable => HistoryFind::Unreadable(format!("{}: unknown format", p.display())),
                },
                Located::Missing => HistoryFind::NotFound,
                Located::Unknown(why) => HistoryFind::Unreadable(why),
            };
        }
        let list = self.list();
        if let Some(why) = list.unreadable {
            return HistoryFind::Unreadable(why);
        }
        let want = fold_title(key);
        let mut hits: Vec<HistoryEntry> = list.entries.into_iter().filter(|e| e.title.as_deref().map(fold_title).as_deref() == Some(want.as_str())).collect();
        match hits.len() {
            0 => HistoryFind::NotFound,
            1 => HistoryFind::Found(hits.remove(0)),
            _ => {
                hits.sort_by(|a, b| b.modified_ts.cmp(&a.modified_ts));
                HistoryFind::Ambiguous(hits)
            }
        }
    }

    /// 그 대화의 기록(대화 줄이 있는)이 있나. `cwd`의 기록 폴더 먼저, 없으면 `projects/*`. `projects/`를 읽지 못하면 "모름"
    pub fn presence(&self, id: &str, cwd: &Path) -> Presence {
        match self.locate(id, Some(cwd)) {
            Located::Unknown(_) => Presence::Unknown,
            Located::Missing => Presence::Absent,
            Located::Found(p) => match has_conversation(&p) {
                Some(true) => Presence::Present,
                Some(false) => Presence::Absent,
                None => Presence::Unknown,
            },
        }
    }

    /// 그 대화 기록 파일의 지금 길이 (바이트). 파일이 없으면 0, `projects/`를 읽지 못하면 없다
    pub fn record_len(&self, id: &str, cwd: &Path) -> Option<u64> {
        match self.locate(id, Some(cwd)) {
            Located::Found(p) => std::fs::metadata(&p).ok().map(|m| m.len()),
            Located::Missing => Some(0),
            Located::Unknown(_) => None,
        }
    }

    /// 기록의 `since` 바이트 뒤로 porchr가 띄우는 claude가 아닌 곳에서 대화 줄(`user`·`assistant`)을 덧붙였나와, 다음에 볼 자리 (다 쓰인 마지막
    /// 줄의 끝: 반만 쓰인 줄은 다음에 처음부터 본다). porchr의 claude는 기록 줄의 `entrypoint`가 `own`이다 (보통 [`PORCHR_ENTRYPOINT`]).
    /// Claude Code는 떠 있는 `-p` 프로세스가 기록 파일을 다시 읽지 않아, 터미널에서 같은 대화에 더한 턴을 모른다 (2.1.326 [조사]).
    /// 파일이 줄었으면(다시 쓰였다) 더한 것으로 본다. 파일이 없으면 더하지 않았다. 읽지 못하면 없다. 줄마다 읽고 찾으면 멈춘다, porchr의
    /// 줄(`own`이 든 줄)·`entrypoint`가 없는 줄은 풀지 않는다. 다른 `claude -p`(같은 `entrypoint`)가 더한 턴은 가르지 못한다
    pub fn outside_turns_since(&self, id: &str, cwd: &Path, since: u64, own: &str) -> Option<(bool, u64)> {
        use std::io::{BufRead, Seek, SeekFrom};
        let p = match self.locate(id, Some(cwd)) {
            Located::Found(p) => p,
            Located::Missing => return Some((false, 0)),
            Located::Unknown(_) => return None,
        };
        let mut f = std::fs::File::open(&p).ok()?;
        let len = f.metadata().ok()?.len();
        if len < since {
            return Some((true, len));
        }
        f.seek(SeekFrom::Start(since)).ok()?;
        let mut r = std::io::BufReader::new(f.take(len - since));
        let own_mark = format!("\"{own}\"");
        let (mut at, mut line) = (since, Vec::new());
        loop {
            line.clear();
            let n = r.read_until(b'\n', &mut line).ok()?;
            if n == 0 || line.last() != Some(&b'\n') {
                // 끝, 또는 아직 다 쓰이지 않은 줄: 그 앞까지 봤다
                return Some((false, at));
            }
            at += n as u64;
            let has = |w: &[u8]| line.windows(w.len()).any(|x| x == w);
            if !has(b"entrypoint") || has(own_mark.as_bytes()) {
                continue;
            }
            let Ok(v) = serde_json::from_slice::<Value>(&line) else { continue };
            if matches!(v["type"].as_str(), Some("user" | "assistant")) && v["entrypoint"].as_str().is_some_and(|e| e != own) {
                return Some((true, at));
            }
        }
    }

    /// 이어 띄울 모드를 정하려고 읽는 그 대화 기록의 모드 ([`RecordedMode`]): 마지막 글 질문 줄의 모드와, `since` 바이트(porchr가 마지막으로
    /// 본 길이) 뒤에 porchr 밖에서 고른 모드. Claude Code는 글 질문 user 줄마다 그때의 `permissionMode`를 적고(도구 결과·로컬 명령 줄에는
    /// 없다), 터미널의 claude는 모드를 바꾸면(질문 없이 바꾸고 끝내도) `permission-mode` 줄도 적는다. 그런데 그 줄은 다음에 이어 띄운 claude가
    /// (porchr의 `-p`도) 턴마다 옛 값 그대로 기록 끝에 다시 붙인다 (2.1.335: 지금 모드가 아니다). 그래서 `since` 뒤의 줄만 본다: porchr는 띄울 때와
    /// 턴이 끝날 때 길이를 적으니, 그 뒤의 `permission-mode` 줄은 닫은 사이 밖에서 쓴 것이다. `since` 뒤의 마지막 질문 줄이 밖의 것이면 그 뒤의
    /// 마지막 모드 줄이나 그 질문 줄의 모드, porchr의 것이면(그 턴 뒤에 끊겼다) 밖에서 바꾼 모드는 없다. 질문 줄이 `since` 앞이면 그 뒤
    /// 마지막 모드 줄. user 줄은 `entrypoint`가 `own`(porchr의 claude)이 아니면 밖의 것이다. 그 대화 id가 아닌 `sessionId`의 모드 줄,
    /// 서브에이전트 줄(`isSidechain`)은 보지 않는다. 기록이 `since`보다 짧으면(다시 쓰였다) 처음부터 본다. 끝에서부터 읽고 마지막 질문 줄에서
    /// 멈춘다 (그림이 든 기록은 100MB도 넘는다). 기록이 없거나 읽지 못하면 없다
    pub fn recorded_permission_mode(&self, id: &str, cwd: &Path, own: &str, since: u64) -> Option<RecordedMode> {
        let Located::Found(p) = self.locate(id, Some(cwd)) else { return None };
        let len = std::fs::metadata(&p).ok()?.len();
        let since = if since > len { 0 } else { since };
        const KEY: &[u8] = b"\"permissionMode\"";
        let mut rec = RecordedMode::default();
        // 마지막 질문 줄 뒤(끝에서 그 줄까지)의 `since` 뒤 모드 줄 중 가장 뒤의 것
        let mut mode_line: Option<String> = None;
        let turn = find_from_end(&p, TAIL_BLOCK, |line, at| {
            if !line.windows(KEY.len()).any(|w| w == KEY) {
                return None;
            }
            let v: Value = serde_json::from_slice(line).ok()?;
            let mode = v["permissionMode"].as_str()?.to_string();
            match v["type"].as_str() {
                Some("user") if v["isSidechain"] != true => Some((mode, v["entrypoint"].as_str() != Some(own), at >= since)),
                Some("permission-mode") if v["sessionId"].as_str().is_none_or(|s| s == id) => {
                    if at >= since && mode_line.is_none() {
                        mode_line = Some(mode);
                    }
                    None
                }
                _ => None,
            }
        })
        .ok()?;
        rec.outside = match &turn {
            Some((mode, true, true)) => mode_line.or(Some(mode.clone())),
            Some((_, false, true)) => None,
            _ => mode_line,
        };
        rec.turn = turn.map(|(mode, ..)| mode);
        Some(rec)
    }

    /// 그 id의 기록 파일 (대화 줄이 있는 것을 먼저: 같은 id가 두 폴더에 있으면). `projects/`를 읽지 못하면 모름
    fn locate(&self, id: &str, cwd: Option<&Path>) -> Located {
        let file = format!("{id}.jsonl");
        let first = cwd.map(|c| self.projects().join(project_dir_name(c)).join(&file));
        if let Some(p) = first.as_ref().filter(|p| p.is_file()) {
            if has_conversation(p) == Some(true) {
                return Located::Found(p.clone());
            }
        }
        let rd = match std::fs::read_dir(self.projects()) {
            Ok(rd) => rd,
            Err(e) => return Located::Unknown(format!("{}: {e}", self.projects().display())),
        };
        let mut seen = None;
        for dir in rd.flatten() {
            let p = dir.path().join(&file);
            if !p.is_file() {
                continue;
            }
            if has_conversation(&p) == Some(true) {
                return Located::Found(p);
            }
            seen.get_or_insert(p);
        }
        match seen.or(first.filter(|p| p.is_file())) {
            Some(p) => Located::Found(p),
            None => Located::Missing,
        }
    }

    /// porchr 밖에서 대화를 열고 있는 프로세스, 대화 id마다 (`own`: 이 어댑터가 띄운 살아 있는 자식 pid는 뺀다). `only`면 그 대화의 파일만
    /// 프로세스를 살펴본다 (`kill 0`·`ps`). 같은 대화를 여럿이 열면 pid가 작은 것. 파일마다 읽지 못하면 그 파일은 건너뛴다.
    /// `sessions/`가 없으면 빈 것, 읽지 못하면 없다 ("모름")
    pub fn open_sessions(&self, own: &HashSet<u32>, only: Option<&str>) -> Option<BTreeMap<String, AgentSessionOpen>> {
        let dir = self.root.join("sessions");
        let rd = match std::fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(BTreeMap::new()),
            Err(_) => return None,
        };
        let mut found: Vec<(u32, String, AgentSessionOpen)> = vec![];
        for f in rd.flatten() {
            let name = f.file_name();
            // `<숫자>.json`만 (옆의 `<pid>.<hex>.key` 등은 빼고)
            let Some(stem) = name.to_str().and_then(|n| n.strip_suffix(".json")) else { continue };
            if stem.is_empty() || !stem.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let Some(v) = std::fs::read(f.path()).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { continue };
            let (Some(pid), Some(sid)) = (v["pid"].as_u64().and_then(|p| u32::try_from(p).ok()), v["sessionId"].as_str()) else { continue };
            if only.is_some_and(|o| o != sid) || own.contains(&pid) || !alive(pid, v["procStart"].as_str()) {
                continue;
            }
            let s = |k: &str| v[k].as_str().map(String::from);
            found.push((pid, sid.to_string(), AgentSessionOpen { pid, kind: s("kind"), entrypoint: s("entrypoint"), cwd: s("cwd") }));
        }
        found.sort_by_key(|(pid, ..)| *pid);
        let mut by = BTreeMap::new();
        for (_, sid, at) in found {
            by.entry(sid).or_insert(at);
        }
        Some(by)
    }
}

/// porchr가 띄우는 claude(`claude -p`, `CLAUDE_CODE_ENTRYPOINT`를 넘기지 않으면)가 기록 줄에 적는 `entrypoint`. 터미널은 `cli` [조사, 2.1.326]
pub const PORCHR_ENTRYPOINT: &str = "sdk-cli";

enum Located {
    Found(PathBuf),
    Missing,
    Unknown(String),
}

/// 기록 파일 하나를 읽은 것
enum Record {
    Entry(HistoryEntry, Meta),
    /// 대화 줄이 없다 ("없음")
    Empty,
    /// 읽지 못했다 (파일 오류, 대화 줄은 있는데 시작 폴더가 없다 등)
    Unreadable,
}

struct Meta {
    /// 목록에서 빼는 세션 (서브에이전트·팀)
    excluded: bool,
}

/// 첫 글을 찾을 때 보는 user 줄 수 (앞에서부터)
const USERS_KEPT: usize = 64;

/// 기록 줄에서 모은 것 (앞에서부터 차례대로 넣는다: 앞의 것 = 처음 나온 것, 뒤의 것 = 마지막 것)
#[derive(Default)]
struct Summary {
    cwd: Option<String>,
    has_message: bool,
    first_is_sidechain: Option<bool>,
    team: bool,
    custom_title: Option<String>,
    ai_title: Option<String>,
    git_branch: Option<String>,
    last_ts: Option<u64>,
    users: Vec<Value>,
    /// 읽은 줄 수, 읽지 못한 줄이 있었다
    parsed: usize,
    garbled: bool,
}

impl Summary {
    /// `front`: 기록의 앞부분 줄 (첫 글·팀은 앞부분에서만 본다, Claude Code 목록처럼)
    fn feed(&mut self, v: &Value, front: bool) {
        self.parsed += 1;
        let ty = v["type"].as_str();
        if self.cwd.is_none() {
            self.cwd = v["cwd"].as_str().map(String::from);
        }
        if let Some(b) = v["gitBranch"].as_str().filter(|b| !b.is_empty()) {
            self.git_branch = Some(b.to_string());
        }
        match ty {
            Some("user" | "assistant") => {
                self.has_message = true;
                self.first_is_sidechain.get_or_insert(v["isSidechain"].as_bool() == Some(true));
                if let Some(ts) = v["timestamp"].as_str().and_then(parse_iso_ms) {
                    self.last_ts = Some(ts);
                }
                if front && ty == Some("user") && self.users.len() < USERS_KEPT {
                    self.users.push(v.clone());
                }
            }
            Some("custom-title") => {
                if let Some(t) = v["customTitle"].as_str().filter(|t| !t.trim().is_empty()) {
                    self.custom_title = Some(t.to_string());
                }
            }
            Some("ai-title") => {
                if let Some(t) = v["aiTitle"].as_str().filter(|t| !t.trim().is_empty()) {
                    self.ai_title = Some(t.to_string());
                }
            }
            _ => {}
        }
        if front && v["teamName"].as_str().is_some_and(|t| !t.is_empty()) {
            self.team = true;
        }
    }

    /// 한 줄 (JSON이 아니면 센다)
    fn feed_line(&mut self, line: &[u8], front: bool) {
        if line.iter().all(u8::is_ascii_whitespace) {
            return;
        }
        match serde_json::from_slice::<Value>(line) {
            Ok(v) => self.feed(&v, front),
            Err(_) => self.garbled = true,
        }
    }

    fn record(self, id: &str, meta: &std::fs::Metadata) -> Record {
        if !self.has_message {
            // 줄이 하나도 읽히지 않았다(깨졌다)면 센다, 읽혔는데 대화가 없으면 "없음"
            return if self.garbled && self.parsed == 0 { Record::Unreadable } else { Record::Empty };
        }
        let Some(cwd) = self.cwd else { return Record::Unreadable };
        let mtime = meta.modified().ok().and_then(ms_of);
        let modified_ts = match (self.last_ts, mtime) {
            (Some(a), Some(b)) => a.min(b),
            (a, b) => a.or(b).unwrap_or(0),
        };
        let entry = HistoryEntry {
            agent_session_id: id.to_string(),
            cwd,
            title: self.custom_title.clone().or(self.ai_title),
            custom_title: self.custom_title,
            first_prompt: first_prompt(&self.users),
            git_branch: self.git_branch,
            created_ts: meta.created().ok().and_then(ms_of),
            modified_ts,
        };
        Record::Entry(entry, Meta { excluded: self.first_is_sidechain == Some(true) || self.team })
    }
}

/// 앞·뒤 64KB만 읽어 모은다 (Claude Code 목록과 같다: 잘린 앞·뒤 줄은 버린다). 파일이 128KB 이하면 한 번에. 일부만 읽었으면 `partial`
fn edges(path: &Path) -> std::io::Result<(Summary, std::fs::Metadata, bool)> {
    let mut f = std::fs::File::open(path)?;
    let meta = f.metadata()?;
    let len = meta.len();
    let mut sum = Summary::default();
    if len <= 2 * EDGE {
        let mut buf = Vec::with_capacity(len as usize);
        f.read_to_end(&mut buf)?;
        for line in buf.split(|b| *b == b'\n') {
            sum.feed_line(line, true);
        }
        return Ok((sum, meta, false));
    }
    let mut head = vec![0; EDGE as usize];
    f.read_exact(&mut head)?;
    let mut tail = vec![0; EDGE as usize];
    f.seek(SeekFrom::Start(len - EDGE))?;
    f.read_exact(&mut tail)?;
    let mut parts: Vec<&[u8]> = head.split(|b| *b == b'\n').collect();
    parts.pop();
    for line in parts {
        sum.feed_line(line, true);
    }
    for line in tail.split(|b| *b == b'\n').skip(1) {
        sum.feed_line(line, false);
    }
    Ok((sum, meta, true))
}

/// 줄 단위로 끝까지 (큰 기록의 앞·뒤에 대화 줄이나 시작 폴더가 없을 때만). `f`가 true면 그만
fn each_line(path: &Path, mut f: impl FnMut(&[u8]) -> bool) -> std::io::Result<()> {
    use std::io::BufRead;
    let mut rd = std::io::BufReader::with_capacity(1 << 16, std::fs::File::open(path)?);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        if rd.read_until(b'\n', &mut buf)? == 0 {
            return Ok(());
        }
        if f(buf.strip_suffix(b"\n").unwrap_or(&buf)) {
            return Ok(());
        }
    }
}

/// 목록용: 앞·뒤 64KB만
fn read_record(path: &Path, id: &str) -> Record {
    match edges(path) {
        Ok((sum, meta, _)) => sum.record(id, &meta),
        Err(_) => Record::Unreadable,
    }
}

/// id로 찾기: 앞·뒤로 모자라면(큰 기록의 앞·뒤가 큰 줄뿐이다) 줄 단위로 끝까지
fn read_record_deep(path: &Path, id: &str) -> Record {
    let Ok((sum, meta, partial)) = edges(path) else { return Record::Unreadable };
    if !partial || (sum.has_message && sum.cwd.is_some()) {
        return sum.record(id, &meta);
    }
    let mut all = Summary::default();
    match each_line(path, |line| {
        all.feed_line(line, true);
        false
    }) {
        Ok(()) => all.record(id, &meta),
        Err(_) => Record::Unreadable,
    }
}

/// 대화 줄(user·assistant)이 있나: 앞·뒤에 없고 일부만 읽었으면 대화 줄이 나올 때까지 줄 단위로. 읽지 못했거나 깨진 줄뿐이면 모름
fn has_conversation(path: &Path) -> Option<bool> {
    let (sum, _, partial) = edges(path).ok()?;
    if sum.has_message {
        return Some(true);
    }
    if !partial {
        return (!(sum.garbled && sum.parsed == 0)).then_some(false);
    }
    let mut found = false;
    each_line(path, |line| {
        // 대화 줄일 수 있는 것만 읽어 본다 (큰 그림·도구 결과 줄을 다 풀지 않게)
        let maybe = |w: &[u8]| line.windows(w.len()).any(|x| x == w);
        if maybe(b"\"user\"") || maybe(b"\"assistant\"") {
            found = serde_json::from_slice::<Value>(line).is_ok_and(|v| matches!(v["type"].as_str(), Some("user" | "assistant")));
        }
        found
    })
    .ok()?;
    Some(found)
}

fn ms_of(t: std::time::SystemTime) -> Option<u64> {
    t.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_millis() as u64)
}

/// `2026-11-15T06:25:21.647Z`·`2026-11-18T19:50:00.647499+00:00` → 유닉스 밀리초 (끝이 `Z`이거나 `±HH:MM`, 밀리초 아래는 버린다)
pub(crate) fn parse_iso_ms(s: &str) -> Option<u64> {
    let (s, offset_min) = match s.strip_suffix('Z') {
        Some(body) => (body, 0),
        None => {
            let at = s.len().checked_sub(6).filter(|i| s.is_char_boundary(*i))?;
            let (body, off) = s.split_at(at);
            let ob = off.as_bytes();
            if !matches!(ob[0], b'+' | b'-') || ob[3] != b':' {
                return None;
            }
            let hm = off.get(1..3)?.parse::<i64>().ok()? * 60 + off.get(4..6)?.parse::<i64>().ok()?;
            (body, if ob[0] == b'-' { -hm } else { hm })
        }
    };
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r).and_then(|x| x.parse::<i64>().ok());
    let (y, mo, d, h, mi, sec) = (n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?);
    let frac = s.get(19..).filter(|f| f.starts_with('.')).map(|f| &f[1..]).unwrap_or("");
    let ms = frac.get(..frac.len().min(3)).map(|f| format!("{f:0<3}")).and_then(|f| f.parse::<i64>().ok()).unwrap_or(0);
    // 날짜 → 날 수 (Howard Hinnant days_from_civil)
    let (y2, m2) = if mo <= 2 { (y - 1, mo + 9) } else { (y, mo - 3) };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * m2 + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let total = ((days * 24 + h) * 60 + mi - offset_min) * 60 + sec;
    u64::try_from(total * 1000 + ms).ok()
}

/// 첫 사용자 글 (Claude Code 목록의 규칙): `tool_result`·`isMeta`·`isCompactSummary`는 건너뛰고, 명령(`<command-name>`)은 내장 명령이거나
/// 인자가 없으면 대체 후보, 그 밖은 `/명령 인자`, `<bash-input>`이면 `! 명령`, 다른 `<소문자태그`·`[Request interrupted by user`는 건너뛴다.
/// 줄바꿈은 공백, 200자에서 자르고 `…`
fn first_prompt(head: &[Value]) -> Option<String> {
    let mut fallback = None;
    for v in head.iter().filter(|v| v["type"].as_str() == Some("user")) {
        if v["isMeta"].as_bool() == Some(true) || v["isCompactSummary"].as_bool() == Some(true) {
            continue;
        }
        let content = &v["message"]["content"];
        let text = match content {
            Value::String(s) => s.clone(),
            Value::Array(blocks) => {
                if blocks.iter().any(|b| b["type"].as_str() == Some("tool_result")) {
                    continue;
                }
                blocks.iter().filter(|b| b["type"].as_str() == Some("text")).filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join(" ")
            }
            _ => continue,
        };
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        if let Some(name) = between(text, "<command-name>", "</command-name>") {
            let name = name.trim().trim_start_matches('/');
            let args = between(text, "<command-args>", "</command-args>").map(str::trim).unwrap_or("");
            if args.is_empty() || BUILTIN_COMMANDS.contains(&name) {
                fallback.get_or_insert_with(|| format!("/{name}{}", if args.is_empty() { String::new() } else { format!(" {args}") }));
                continue;
            }
            return Some(shorten(&format!("/{name} {args}")));
        }
        if let Some(cmd) = between(text, "<bash-input>", "</bash-input>") {
            return Some(shorten(&format!("! {}", cmd.trim())));
        }
        let tagged = text.strip_prefix('<').and_then(|r| r.chars().next()).is_some_and(|c| c.is_ascii_lowercase());
        if tagged || text.starts_with("[Request interrupted by user") {
            continue;
        }
        return Some(shorten(text));
    }
    fallback.map(|f| shorten(&f))
}

fn between<'a>(s: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = s.find(open)? + open.len();
    let end = s[start..].find(close)? + start;
    Some(&s[start..end])
}

/// 줄바꿈을 공백으로, 200자에서 자르고 `…`
fn shorten(s: &str) -> String {
    let one: String = s.split(['\n', '\r']).map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
    if one.chars().count() <= PROMPT_MAX {
        return one;
    }
    let cut: String = one.chars().take(PROMPT_MAX).collect();
    format!("{}…", cut.trim_end())
}

/// 이름 맞대기: 앞뒤 공백을 떼고 대소문자를 보지 않는다
fn fold_title(s: &str) -> String {
    s.trim().to_lowercase()
}

/// Claude Code 세션 id 모양 (8-4-4-4-12 16진수)
pub fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36 && b.iter().enumerate().all(|(i, c)| if [8, 13, 18, 23].contains(&i) { *c == b'-' } else { c.is_ascii_hexdigit() })
}

/// 시작 폴더 → 기록 폴더 이름 (realpath를 못 하면 받은 그대로)
pub fn project_dir_name(cwd: &Path) -> String {
    let real = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    dir_name(&real.to_string_lossy())
}

/// 경로 글 → 기록 폴더 이름: NFC → 영문·숫자 밖의 UTF-16 글자마다 `-` → 200자를 넘으면 앞 200자 + `-` + 해시
/// (경로 전체 UTF-16 값으로 `h = (h << 5) - h + c | 0`, 절댓값을 36진법)
pub fn dir_name(path: &str) -> String {
    let units: Vec<u16> = path.nfc().collect::<String>().encode_utf16().collect();
    let name: String = units.iter().map(|&u| if u < 128 && (u as u8).is_ascii_alphanumeric() { u as u8 as char } else { '-' }).collect();
    if name.len() <= DIR_NAME_MAX {
        return name;
    }
    let h = units.iter().fold(0i32, |h, &c| (h << 5).wrapping_sub(h).wrapping_add(c as i32));
    format!("{}-{}", &name[..DIR_NAME_MAX], base36((h as i64).unsigned_abs()))
}

fn base36(mut n: u64) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = vec![];
    loop {
        out.push(DIGITS[(n % 36) as usize]);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// Claude Code처럼: `kill(pid, 0)`이 되고(권한이 없어도 있는 프로세스), `procStart`가 지금 `LC_ALL=C TZ=UTC ps -o lstart= -p <pid>` 글과
/// 같으면 살아 있다. `procStart`가 없으면(옛 판) pid만 본다
fn alive(pid: u32, proc_start: Option<&str>) -> bool {
    let Ok(p) = libc::pid_t::try_from(pid) else { return false };
    if p <= 0 {
        return false;
    }
    // SAFETY: 신호 0은 보내지 않고 있는지만 본다
    let r = unsafe { libc::kill(p, 0) };
    if r != 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EPERM) {
        return false;
    }
    match proc_start {
        None => true,
        Some(want) => ps_start(pid).is_some_and(|now| now.trim() == want.trim()),
    }
}

/// 그 프로세스가 시작한 때 (`ps -o lstart=` 글)
pub fn ps_start(pid: u32) -> Option<String> {
    let out = std::process::Command::new("ps")
        .args(["-o", "lstart=", "-p", &pid.to_string()])
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !s.is_empty()).then_some(s)
}

/// 파일의 줄을 끝에서부터 `pick`에 준다 (마지막 줄부터, 줄바꿈 빼고, 그 줄의 첫 바이트 자리와 같이). `pick`이 `Some`을 내면 거기서 멈추고 그것. 끝의 줄바꿈 없는 줄(아직
/// 쓰는 중)도 주고, 빈 줄도 준다: 풀리지 않는 줄은 `pick`이 건너뛴다. 한 번에 `block` 바이트씩 읽고, 블록을 넘는 줄은 조각을 모았다가 한 번에
/// 잇는다
fn find_from_end<T>(path: &Path, block: usize, mut pick: impl FnMut(&[u8], u64) -> Option<T>) -> std::io::Result<Option<T>> {
    let mut f = std::fs::File::open(path)?;
    let mut end = f.metadata()?.len();
    // 앞을 아직 읽지 못한 줄의 뒷조각들 (나중에 넣은 것이 파일에서 앞이다)
    let mut parts: Vec<Vec<u8>> = Vec::new();
    let join = |head: &[u8], parts: &mut Vec<Vec<u8>>| {
        let mut line = head.to_vec();
        for p in parts.drain(..).rev() {
            line.extend_from_slice(&p);
        }
        line
    };
    while end > 0 {
        let start = end.saturating_sub(block.max(1) as u64);
        let mut buf = vec![0u8; (end - start) as usize];
        f.seek(SeekFrom::Start(start))?;
        f.read_exact(&mut buf)?;
        end = start;
        let mut cut = buf.len();
        while let Some(nl) = buf[..cut].iter().rposition(|&b| b == b'\n') {
            let line = join(&buf[nl + 1..cut], &mut parts);
            if let Some(v) = pick(&line, start + nl as u64 + 1) {
                return Ok(Some(v));
            }
            cut = nl;
        }
        buf.truncate(cut);
        parts.push(buf);
    }
    Ok(pick(&join(&[], &mut parts), 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 임시 폴더의 `~/.claude` 흉내 (진짜 `~/.claude`는 읽지 않는다)
    struct Lab {
        root: PathBuf,
    }

    impl Lab {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("porchr-claude-history-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&root).unwrap();
            Self { root }
        }
        fn store(&self) -> Store {
            Store::at(self.root.join(".claude"))
        }
        fn record(&self, dir: &str, id: &str, lines: &[Value]) -> PathBuf {
            let d = self.root.join(".claude/projects").join(dir);
            std::fs::create_dir_all(&d).unwrap();
            let p = d.join(format!("{id}.jsonl"));
            std::fs::write(&p, lines.iter().map(|l| l.to_string() + "\n").collect::<String>()).unwrap();
            p
        }
    }

    impl Drop for Lab {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn user(text: Value, cwd: &str, ts: &str) -> Value {
        json!({"type": "user", "message": {"role": "user", "content": text}, "cwd": cwd, "timestamp": ts, "isSidechain": false, "gitBranch": "main", "entrypoint": "cli"})
    }

    fn answer(ts: &str) -> Value {
        json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "text", "text": "답"}]}, "timestamp": ts, "isSidechain": false})
    }

    const A: &str = "aaaaaaaa-1111-4111-8111-cbbd7ed18bd5";
    const B: &str = "bbbbbbbb-3333-4333-8333-37f50068523c";

    /// Claude Code 2.1.325가 만든 폴더 이름 (조사 폴더 셋): 한글 NFC, NFD → NFC, 263자 경로(앞 200자 + 해시)
    #[test]
    fn dir_names_follow_claude_code() {
        assert_eq!(dir_name("/private/tmp/ud1-lab/a"), "-private-tmp-ud1-lab-a");
        assert_eq!(dir_name("/private/tmp/ud1-lab/한글 폴더"), "-private-tmp-ud1-lab------");
        assert_eq!(dir_name("/private/tmp/ud1-lab/\u{110c}\u{1161}\u{1106}\u{1169}D"), "-private-tmp-ud1-lab---D", "NFD는 NFC로 바꾼 뒤 센다");
        let long = format!("/private/tmp/ud1-lab/long/{}", (0..14).map(|i| format!("seg{i:02}-abcdefghij")).collect::<Vec<_>>().join("/"));
        assert_eq!(long.len(), 263);
        let want = format!("{}-21oevf", &dir_name(&long)[..200]);
        assert_eq!(dir_name(&long), want);
        assert!(want.starts_with("-private-tmp-ud1-lab-long-seg00-abcdefghij-") && want.contains("-seg09-abcdefghij-seg1-21oevf"), "{want}");
        assert_eq!(dir_name("/a/😀"), "-a---", "UTF-16 글자(서로게이트 둘)마다");
    }

    #[test]
    fn uuids_and_iso_times() {
        assert!(is_uuid(A) && !is_uuid("바깥 세션") && !is_uuid("aaaaaaaa-1111-4111-8111-cbbd7ed18bd") && !is_uuid("aaaaaaaa_1111-4111-8111-cbbd7ed18bd5"));
        assert_eq!(parse_iso_ms("1970-01-01T00:00:01.5Z"), Some(1500));
        assert_eq!(parse_iso_ms("2026-11-15T06:25:21.647Z"), Some(1_794_723_921_647));
        assert_eq!(parse_iso_ms("2026-11-15 06:25:21"), None);
        // 시간대가 붙은 글 (get_usage 답): 마이크로초는 밀리초까지
        assert_eq!(parse_iso_ms("2026-11-18T19:50:00.647499+00:00"), Some(1_795_031_400_647));
        assert_eq!(parse_iso_ms("2026-11-19T04:50:00+09:00"), Some(1_795_031_400_000));
        assert_eq!(parse_iso_ms("2026-11-18T14:20:00-05:30"), Some(1_795_031_400_000));
        assert_eq!(parse_iso_ms("2026-11-18T19:50:00"), None, "시간대가 없으면 모른다");
        assert_eq!(parse_iso_ms("2026-11-18T19:50:00*00:00"), None);
        assert_eq!(parse_iso_ms("시각 없음"), None);
    }

    #[test]
    fn the_list_reads_names_prompts_branches_and_skips_what_claude_skips() {
        let lab = Lab::new();
        let cwd = "/w/proj";
        lab.record("-w-proj", A, &[
            json!({"type": "session-owner", "sessionId": A}),
            user(json!("첫 질문\n둘째 줄"), cwd, "2026-11-15T01:00:00.000Z"),
            answer("2026-11-15T01:00:05.000Z"),
            json!({"type": "ai-title", "aiTitle": "자동 제목"}),
            json!({"type": "custom-title", "customTitle": "붙인 이름"}),
        ]);
        lab.record("-w-proj", B, &[user(json!("둘째 세션"), cwd, "2026-11-15T02:00:00.000Z"), json!({"type": "ai-title", "aiTitle": "자동만"})]);
        // 빼는 것: uuid가 아닌 이름, 고아, 하위 폴더, 대화 줄이 없는 것, 서브에이전트·팀
        lab.record("-w-proj", "not-a-uuid", &[user(json!("x"), cwd, "2026-11-15T01:00:00.000Z")]);
        let orphan = lab.root.join(".claude/projects/-w-proj").join(format!("{A}.jsonl.orphaned-1"));
        std::fs::write(&orphan, "x").unwrap();
        lab.record(&format!("-w-proj/{A}/subagents"), "cccccccc-0000-4000-8000-000000000001", &[user(json!("sub"), cwd, "2026-11-15T01:00:00.000Z")]);
        lab.record("-w-proj", "cccccccc-0000-4000-8000-000000000002", &[json!({"type": "custom-title", "customTitle": "빈"})]);
        lab.record("-w-proj", "cccccccc-0000-4000-8000-000000000003", &[json!({"type": "user", "message": {"content": "s"}, "cwd": cwd, "isSidechain": true})]);
        lab.record("-w-proj", "cccccccc-0000-4000-8000-000000000004", &[json!({"type": "x", "teamName": "t"}), user(json!("팀"), cwd, "2026-11-15T01:00:00.000Z")]);
        // 못 읽는 것은 센다: 깨진 파일, 대화는 있는데 시작 폴더가 없는 것
        let broken = lab.root.join(".claude/projects/-w-proj/cccccccc-0000-4000-8000-000000000005.jsonl");
        std::fs::write(&broken, b"\xff\xfe broken\n").unwrap();
        lab.record("-w-proj", "cccccccc-0000-4000-8000-000000000006", &[json!({"type": "user", "message": {"content": "폴더 없음"}})]);

        let l = lab.store().list();
        assert_eq!((l.skipped, l.unreadable.as_deref()), (2, None));
        let mut ids: Vec<&str> = l.entries.iter().map(|e| e.agent_session_id.as_str()).collect();
        ids.sort();
        assert_eq!(ids, [A, B]);
        let a = l.entries.iter().find(|e| e.agent_session_id == A).unwrap();
        assert_eq!((a.cwd.as_str(), a.title.as_deref(), a.custom_title.as_deref()), (cwd, Some("붙인 이름"), Some("붙인 이름")), "custom-title이 이긴다");
        assert_eq!((a.first_prompt.as_deref(), a.git_branch.as_deref()), (Some("첫 질문 둘째 줄"), Some("main")));
        assert!(a.modified_ts <= parse_iso_ms("2026-11-15T01:00:05.000Z").unwrap(), "마지막 메시지 시각과 mtime 중 이른 쪽");
        let b = l.entries.iter().find(|e| e.agent_session_id == B).unwrap();
        assert_eq!((b.title.as_deref(), b.custom_title.as_deref()), (Some("자동만"), None), "없으면 ai-title");

        let none = Store::at(lab.root.join("없는 곳")).list();
        assert!(none.entries.is_empty() && none.unreadable.is_some(), "기록 폴더가 없으면 unreadable");
    }

    /// 큰 파일은 앞·뒤 64KB만: 제목은 뒤에서, 첫 글·시작 폴더는 앞에서, 가운데는 읽지 않는다 (잘린 줄은 버린다)
    #[test]
    fn big_records_are_read_at_the_edges_only() {
        let lab = Lab::new();
        let pad = "x".repeat(1000);
        let mut lines = vec![user(json!("처음 질문"), "/w", "2026-11-15T01:00:00.000Z")];
        lines.extend((0..300).map(|i| json!({"type": "attachment", "pad": pad, "custom": if i == 150 { "가운데" } else { "" }})));
        lines.push(json!({"type": "custom-title", "customTitle": "가운데 이름"}));
        lines.extend((0..300).map(|_| json!({"type": "attachment", "pad": pad})));
        lines.push(answer("2026-11-15T03:00:00.000Z"));
        lines.push(json!({"type": "custom-title", "customTitle": "끝 이름"}));
        let p = lab.record("-w", A, &lines);
        assert!(std::fs::metadata(&p).unwrap().len() > 4 * EDGE);
        let l = lab.store().list();
        let e = &l.entries[0];
        assert_eq!((e.title.as_deref(), e.first_prompt.as_deref(), e.cwd.as_str(), l.skipped), (Some("끝 이름"), Some("처음 질문"), "/w", 0));
    }

    #[test]
    fn first_prompts_skip_what_claude_code_skips() {
        let u = |c: Value| json!({"type": "user", "message": {"content": c}});
        let fp = |lines: Vec<Value>| first_prompt(&lines);
        assert_eq!(fp(vec![u(json!([{"type": "tool_result", "content": "x"}])), u(json!([{"type": "text", "text": "블록 글"}]))]).as_deref(), Some("블록 글"));
        assert_eq!(fp(vec![json!({"type": "user", "isMeta": true, "message": {"content": "meta"}}), u(json!("진짜"))]).as_deref(), Some("진짜"));
        assert_eq!(fp(vec![u(json!("<local-command-stdout>x</local-command-stdout>")), u(json!("[Request interrupted by user]")), u(json!("그다음"))]).as_deref(), Some("그다음"));
        assert_eq!(fp(vec![u(json!("<command-name>/clear</command-name><command-args></command-args>")), u(json!("<command-name>/review</command-name><command-args>PR 3</command-args>"))]).as_deref(), Some("/clear"), "내장 명령은 대체 후보 (review도 내장)");
        assert_eq!(fp(vec![u(json!("<command-name>/fix</command-name><command-args>로그인</command-args>"))]).as_deref(), Some("/fix 로그인"));
        assert_eq!(fp(vec![u(json!("<command-name>/model</command-name><command-args>opus</command-args>")), u(json!("글"))]).as_deref(), Some("글"), "대체 후보는 뒤에 글이 없을 때만");
        assert_eq!(fp(vec![u(json!("<bash-input>ls -la</bash-input>"))]).as_deref(), Some("! ls -la"));
        let long = "가".repeat(250);
        assert_eq!(fp(vec![u(json!(long))]), Some(format!("{}…", "가".repeat(200))));
        assert_eq!(fp(vec![]), None);
    }

    #[test]
    fn find_by_id_or_by_name_like_resume() {
        let lab = Lab::new();
        lab.record("-w", A, &[user(json!("q"), "/w", "2026-11-15T01:00:00.000Z"), json!({"type": "custom-title", "customTitle": "Login Fix"})]);
        lab.record("-x", B, &[user(json!("q"), "/x", "2026-11-15T02:00:00.000Z"), json!({"type": "ai-title", "aiTitle": "같은 이름"})]);
        lab.record("-y", "cccccccc-0000-4000-8000-000000000001", &[user(json!("q"), "/y", "2026-11-15T03:00:00.000Z"), json!({"type": "ai-title", "aiTitle": "같은 이름"})]);
        let s = lab.store();
        assert!(matches!(s.find(A), HistoryFind::Found(e) if e.cwd == "/w"));
        assert!(matches!(s.find(&format!("  {A} ")), HistoryFind::Found(_)), "앞뒤 공백");
        assert!(matches!(s.find("  login FIX "), HistoryFind::Found(e) if e.agent_session_id == A), "대소문자·앞뒤 공백을 보지 않는다");
        match s.find("같은 이름") {
            HistoryFind::Ambiguous(v) => assert_eq!(v.iter().map(|e| e.cwd.as_str()).collect::<Vec<_>>(), ["/y", "/x"], "고친 때가 늦은 것부터"),
            other => panic!("{other:?}"),
        }
        assert_eq!(s.find("dddddddd-0000-4000-8000-000000000001"), HistoryFind::NotFound);
        assert_eq!(s.find("없는 이름"), HistoryFind::NotFound);
        assert!(matches!(Store::at(lab.root.join("없음")).find(A), HistoryFind::Unreadable(_)));
    }

    /// 지금 폴더의 기록 폴더 먼저, 없으면 projects/* (다른 폴더에서 이어 가기). 대화 줄이 없으면 없음, projects를 읽지 못하면 모름
    #[test]
    fn presence_looks_in_the_folder_then_everywhere() {
        let lab = Lab::new();
        let work = lab.root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        lab.record(&project_dir_name(&work), A, &[user(json!("q"), "/w", "2026-11-15T01:00:00.000Z")]);
        lab.record("-elsewhere", B, &[user(json!("q"), "/e", "2026-11-15T01:00:00.000Z")]);
        lab.record("-elsewhere", "cccccccc-0000-4000-8000-000000000001", &[json!({"type": "mode", "mode": "x"})]);
        let s = lab.store();
        assert_eq!(s.presence(A, &work), Presence::Present);
        assert_eq!(s.presence(B, &work), Presence::Present, "다른 폴더에서 시작한 대화");
        assert_eq!(s.presence("cccccccc-0000-4000-8000-000000000001", &work), Presence::Absent, "정보 줄만 있는 기록은 없음 (첫 턴 없이 끝난 fork)");
        assert_eq!(s.presence("dddddddd-0000-4000-8000-000000000001", &work), Presence::Absent);
        assert_eq!(Store::at(lab.root.join("없음")).presence(A, &work), Presence::Unknown);
    }

    /// 바깥에서 더한 턴: `since` 뒤의 `user`·`assistant` 줄 가운데 entrypoint가 porchr의 claude(`sdk-cli`)가 아닌 것. 정보 줄·porchr 줄·
    /// entrypoint가 없는 줄은 아니다. 지금 길이를 같이 준다, 줄었으면 더한 것, 파일이 없으면 0
    #[test]
    fn outside_turns_are_conversation_lines_not_from_porchr_claude() {
        let lab = Lab::new();
        let work = lab.root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let ours = |t: &str, text: &str| json!({"type": t, "message": {"role": t, "content": text}, "entrypoint": "sdk-cli", "uuid": text});
        let p = lab.record(&project_dir_name(&work), A, &[ours("user", "질문"), ours("assistant", "답")]);
        let s = lab.store();
        let at_launch = s.record_len(A, &work).unwrap();
        assert_eq!(at_launch, std::fs::metadata(&p).unwrap().len());
        assert_eq!(s.record_len(B, &work), Some(0), "기록이 아직 없다");
        assert_eq!(s.outside_turns_since(B, &work, 0, PORCHR_ENTRYPOINT), Some((false, 0)));
        let append = |v: Value| {
            use std::io::Write;
            writeln!(std::fs::OpenOptions::new().append(true).open(&p).unwrap(), "{v}").unwrap();
        };
        append(json!({"type": "system", "subtype": "stop_hook_summary", "entrypoint": "cli"}));
        append(json!({"type": "ai-title", "aiTitle": "제목"}));
        append(ours("user", "porchr 둘째"));
        append(answer("2026-11-18T03:00:00.000Z"));
        let (outside, now) = s.outside_turns_since(A, &work, at_launch, PORCHR_ENTRYPOINT).unwrap();
        assert!(!outside, "정보 줄, porchr의 줄, entrypoint 없는 줄은 바깥 턴이 아니다");
        assert_eq!(now, std::fs::metadata(&p).unwrap().len());
        append(user(json!("암호는 파인애플이야"), "/w", "2026-11-18T03:01:00.000Z"));
        let ow = PORCHR_ENTRYPOINT;
        assert_eq!(s.outside_turns_since(A, &work, now, ow).map(|r| r.0), Some(true), "터미널(cli)에서 더한 턴");
        assert_eq!(s.outside_turns_since(A, &work, at_launch, ow).map(|r| r.0), Some(true));
        assert_eq!(s.outside_turns_since(A, &work, now, "cli").map(|r| r.0), Some(false), "porchr의 claude가 다른 entrypoint로 뜨면 그것이 제 줄");
        let len = std::fs::metadata(&p).unwrap().len();
        assert_eq!(s.outside_turns_since(A, &work, len, ow), Some((false, len)), "그 뒤로는 없다");
        assert_eq!(s.outside_turns_since(A, &work, len + 10, ow).map(|r| r.0), Some(true), "줄었으면 다시 쓰였다");
        assert_eq!(s.outside_turns_since(A, &work, 3, ow).map(|r| r.0), Some(true), "줄 가운데서 시작해도 그 조각은 건너뛴다");
        // 반만 쓰인 바깥 줄: 지금은 못 보고, 다음 자리는 그 줄의 처음이라 다 쓰인 뒤에 본다
        std::fs::OpenOptions::new().append(true).open(&p).map(|mut f| std::io::Write::write_all(&mut f, br#"{"type":"user","entrypoint":"cli","mess"#)).unwrap().unwrap();
        assert_eq!(s.outside_turns_since(A, &work, len, ow), Some((false, len)), "반만 쓰인 줄은 다음에");
        std::fs::OpenOptions::new().append(true).open(&p).map(|mut f| std::io::Write::write_all(&mut f, b"age\":\"x\"}\n")).unwrap().unwrap();
        assert_eq!(s.outside_turns_since(A, &work, len, ow).map(|r| r.0), Some(true), "다 쓰인 뒤에 본다");
        assert_eq!(Store::at(lab.root.join("없음")).outside_turns_since(A, &work, 0, ow), None, "읽지 못하면 모름");
    }

    /// 이어 띄울 모드를 정하려고 읽는 기록의 모드: 마지막 글 질문 줄의 모드(도구 결과 줄(글 속의 "permissionMode"도)·서브에이전트 줄은
    /// 아니다)와 `since` 뒤에 porchr 밖에서 고른 모드 (밖의 질문 줄, 그 뒤 모드만 바꾼 `permission-mode` 줄, 질문 줄이 `since` 앞이면
    /// 그 뒤 모드 줄). `since` 앞의 줄과 다른 sessionId의 모드 줄은 보지 않는다. `since` 뒤 마지막 질문 줄이 porchr의 것이면 밖은 없다.
    /// 기록이 짧아졌으면 처음부터. 기록이 없거나 읽지 못하면 모름
    #[test]
    fn the_recorded_mode_is_the_last_turn_and_what_was_chosen_outside_since() {
        let lab = Lab::new();
        let work = lab.root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let ow = PORCHR_ENTRYPOINT;
        let prompt = |text: &str, mode: &str, side: bool, entry: &str| {
            json!({"type": "user", "message": {"role": "user", "content": text}, "permissionMode": mode, "isSidechain": side, "entrypoint": entry})
        };
        let tool_result = json!({"type": "user", "isSidechain": false, "entrypoint": ow, "message": {"role": "user", "content": [{"type": "tool_result",
            "tool_use_id": "t1", "content": "{\"type\":\"user\",\"permissionMode\":\"bypassPermissions\"}"}]}});
        let p = lab.record(&project_dir_name(&work), A, &[
            prompt("처음", "default", false, ow),
            answer("2026-12-09T01:00:00.000Z"),
            prompt("계획만 세워줘", "plan", false, ow),
            prompt("서브에이전트", "acceptEdits", true, ow),
            tool_result,
            answer("2026-12-09T01:01:00.000Z"),
        ]);
        let s = lab.store();
        let len = || std::fs::metadata(&p).unwrap().len();
        let rec = |turn: &str, outside: Option<&str>| Some(RecordedMode { turn: Some(turn.into()), outside: outside.map(String::from) });
        assert_eq!(s.recorded_permission_mode(A, &work, ow, len()), rec("plan", None), "porchr의 claude가 쓴 질문 줄");
        assert_eq!(s.recorded_permission_mode(A, &work, ow, 0), rec("plan", None), "since 뒤 마지막 질문 줄이 porchr의 것이면 밖은 없다");
        let append = |v: Value| {
            use std::io::Write;
            writeln!(std::fs::OpenOptions::new().append(true).open(&p).unwrap(), "{v}").unwrap();
        };
        let seen = len();
        // porchr의 -p가 턴 중에 다시 붙인 옛 모드 줄 (porchr가 본 길이 앞)
        append(json!({"type": "permission-mode", "permissionMode": "acceptEdits", "sessionId": A}));
        assert_eq!(s.recorded_permission_mode(A, &work, ow, len()), rec("plan", None), "본 길이 앞의 모드 줄은 보지 않는다");
        assert_eq!(s.recorded_permission_mode(A, &work, ow, seen), rec("plan", Some("acceptEdits")), "본 길이 뒤의 모드 줄은 밖에서 바꾼 것");
        let seen = len();
        append(json!({"type": "permission-mode", "permissionMode": "auto", "sessionId": "dddddddd-0000-4000-8000-000000000009"}));
        assert_eq!(s.recorded_permission_mode(A, &work, ow, seen), rec("plan", None), "다른 대화 id의 모드 줄은 보지 않는다");
        append(json!({"type": "permission-mode", "permissionMode": "auto", "sessionId": A}));
        append(json!({"type": "permission-mode", "permissionMode": "acceptEdits", "sessionId": A}));
        assert_eq!(s.recorded_permission_mode(A, &work, ow, seen), rec("plan", Some("acceptEdits")), "질문 없이 바꾼 모드: 가장 뒤의 모드 줄");
        let seen = len();
        append(prompt("터미널에서", "auto", false, "cli"));
        append(answer("2026-12-09T01:02:00.000Z"));
        assert_eq!(s.recorded_permission_mode(A, &work, ow, seen), rec("auto", Some("auto")), "밖의 질문 줄은 그 모드");
        append(json!({"type": "permission-mode", "permissionMode": "plan", "sessionId": A}));
        assert_eq!(s.recorded_permission_mode(A, &work, ow, seen), rec("auto", Some("plan")), "밖의 질문 뒤 모드만 바꿨으면 그 모드");
        assert_eq!(s.recorded_permission_mode(A, &work, "cli", seen), rec("auto", None), "pass_env로 넘긴 CLAUDE_CODE_ENTRYPOINT가 porchr의 것");
        assert_eq!(s.recorded_permission_mode(A, &work, ow, len()), rec("auto", None), "porchr가 그 뒤에 띄웠으면 밖은 없다 (본 길이 앞)");
        assert_eq!(s.recorded_permission_mode(A, &work, ow, len() + 10), rec("auto", Some("plan")), "기록이 짧아졌으면 처음부터 본다");
        append(prompt("다시 porchr", "manual", false, ow));
        assert_eq!(s.recorded_permission_mode(A, &work, ow, seen), rec("manual", None), "그 뒤 porchr의 질문 줄 (턴 중에 끊겼다): 밖은 없다");
        lab.record("-elsewhere", B, &[user(json!("모드 없는 옛 기록"), "/e", "2026-12-09T01:00:00.000Z"), answer("2026-12-09T01:00:01.000Z")]);
        assert_eq!(s.recorded_permission_mode(B, &work, ow, 0), Some(RecordedMode::default()), "모드 줄이 없다 (다른 폴더에서 시작한 대화도 찾는다)");
        assert_eq!(s.recorded_permission_mode("cccccccc-0000-4000-8000-000000000001", &work, ow, 0), None, "기록이 없다");
        assert_eq!(Store::at(lab.root.join("없음")).recorded_permission_mode(A, &work, ow, 0), None, "읽지 못하면 모름");
    }

    /// 끝에서부터 줄 읽기: 블록 크기가 어떻든(줄이 블록을 넘어도) 줄을 그대로 마지막 줄부터 그 첫 바이트 자리와 같이 주고, 찾으면 멈춘다. 끝의 줄바꿈 없는 줄,
    /// 빈 줄, 빈 파일도
    #[test]
    fn lines_from_the_end_are_whole_lines_whatever_the_block() {
        let lab = Lab::new();
        let p = lab.root.join("lines.txt");
        let long = "가".repeat(40);
        let text = format!("첫째\n\n{long}\nab\n끝 줄바꿈 없음");
        std::fs::write(&p, &text).unwrap();
        let want: Vec<String> = text.split('\n').rev().map(String::from).collect();
        for block in [1, 2, 3, 5, 7, 64, 4096] {
            let mut seen = vec![];
            let none: Option<()> = find_from_end(&p, block, |l, at| {
                assert_eq!(&text.as_bytes()[at as usize..at as usize + l.len()], l, "블록 {block}: 줄의 첫 바이트 자리");
                seen.push(String::from_utf8(l.to_vec()).unwrap());
                None
            })
            .unwrap();
            assert_eq!((none, &seen), (None, &want), "블록 {block}");
            let mut n = 0;
            let found = find_from_end(&p, block, |l, _| {
                n += 1;
                (l == b"ab").then_some(n)
            })
            .unwrap();
            assert_eq!(found, Some(2), "블록 {block}: 찾으면 멈춘다");
        }
        std::fs::write(&p, "").unwrap();
        let mut calls = 0;
        assert_eq!(find_from_end(&p, 3, |_, _| -> Option<()> { calls += 1; None }).unwrap(), None);
        assert_eq!(calls, 1, "빈 파일은 빈 줄 하나");
        assert!(find_from_end(&lab.root.join("없음"), 3, |_, _| Some(())).is_err());
    }

    /// sessions/<pid>.json: 살아 있고 procStart가 같은 것만, 이 어댑터가 띄운 자식은 빼고, `<숫자>.json`만, 읽지 못하는 파일은 건너뛴다
    #[test]
    fn open_sessions_are_live_processes_outside_porchr() {
        let lab = Lab::new();
        let d = lab.root.join(".claude/sessions");
        std::fs::create_dir_all(&d).unwrap();
        let mut live = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let mut ours = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let (pid, own) = (live.id(), ours.id());
        let start = ps_start(pid).expect("ps -o lstart");
        let write = |name: &str, v: Value| std::fs::write(d.join(name), v.to_string()).unwrap();
        write(&format!("{pid}.json"), json!({"pid": pid, "sessionId": A, "cwd": "/w", "procStart": start, "kind": "interactive", "entrypoint": "cli"}));
        write(&format!("{own}.json"), json!({"pid": own, "sessionId": B, "procStart": ps_start(own).unwrap(), "kind": "interactive", "entrypoint": "sdk-cli"}));
        write("999999.json", json!({"pid": 999999, "sessionId": "dead", "procStart": "x"}));
        write("1.json", json!({"pid": pid, "sessionId": "reused", "procStart": "Thu Jan  1 00:00:00 1970"}));
        write(&format!("{pid}.0123456789abcdef.key"), json!({"pid": pid, "sessionId": "key"}));
        std::fs::write(d.join("2.json"), "깨진").unwrap();
        let by = lab.store().open_sessions(&[own].into_iter().collect(), None).unwrap();
        assert_eq!(by.keys().collect::<Vec<_>>(), [A], "{by:?}");
        assert_eq!(by[A], AgentSessionOpen { pid, kind: Some("interactive".into()), entrypoint: Some("cli".into()), cwd: Some("/w".into()) });
        assert!(Store::at(lab.root.join("없음")).open_sessions(&HashSet::new(), None).unwrap().is_empty(), "sessions/가 없으면 아무도 열지 않았다");
        let _ = (live.kill(), ours.kill(), live.wait(), ours.wait());
        assert!(lab.store().open_sessions(&HashSet::new(), None).unwrap().is_empty(), "끝난 프로세스는 열림이 아니다");
    }

    #[test]
    fn the_store_is_where_the_child_claude_looks() {
        let env = |v: &[(&str, &str)]| v.iter().map(|(k, v)| (OsString::from(k), OsString::from(v))).collect::<Vec<_>>();
        assert_eq!(Store::for_child(&env(&[("HOME", "/h")])).unwrap().root, PathBuf::from("/h/.claude"));
        assert_eq!(Store::for_child(&env(&[("HOME", "/h"), ("CLAUDE_CONFIG_DIR", "/c")])).unwrap().root, PathBuf::from("/c"));
        assert_eq!(Store::for_child(&env(&[("HOME", "/h"), ("CLAUDE_CONFIG_DIR", "")])).unwrap().root, PathBuf::from("/h/.claude"));
        assert!(Store::for_child(&env(&[])).is_none());
    }

    /// 128KB 넘는 기록의 앞·뒤 64KB에 대화 줄이 없어도(앞뒤가 큰 그림·도구 결과 줄) 대화가 있으면 "없음"이 아니다:
    /// 있나·id로 찾기는 대화 줄이 나올 때까지 줄 단위로 읽는다. 목록은 Claude Code처럼 앞뒤만
    #[test]
    fn big_records_with_huge_edge_lines_are_not_missing() {
        let lab = Lab::new();
        let work = lab.root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let big = "x".repeat(100 * 1024);
        let ts = "2026-11-15T01:00:00.000Z";
        let lines = vec![
            json!({"type": "file-history-snapshot", "messageId": "m", "snapshot": {}}),
            user(json!([{"type": "text", "text": "이 그림 봐"}, {"type": "image", "source": {"type": "base64", "data": big}}]), "/w", ts),
            answer(ts),
            user(json!("다음 질문"), "/w", ts),
            answer(ts),
            json!({"type": "custom-title", "customTitle": "큰 기록"}),
            json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t", "content": big}]}, "cwd": "/w", "timestamp": ts}),
        ];
        let p = lab.record(&project_dir_name(&work), A, &lines);
        assert!(std::fs::metadata(&p).unwrap().len() > 2 * EDGE);
        let s = lab.store();
        assert_eq!(s.presence(A, &work), Presence::Present);
        assert_eq!(s.presence(A, &lab.root.join("다른 곳")), Presence::Present, "훑어 찾아도");
        match s.find(A) {
            HistoryFind::Found(e) => assert_eq!((e.cwd.as_str(), e.first_prompt.as_deref()), ("/w", Some("이 그림 봐"))),
            other => panic!("{other:?}"),
        }
        // 정말 대화가 없는 큰 기록은 다 읽고 없음
        let q = lab.record(&project_dir_name(&work), B, &[json!({"type": "attachment", "pad": big}), json!({"type": "attachment", "pad": big}), json!({"type": "mode", "mode": "x"})]);
        assert!(std::fs::metadata(&q).unwrap().len() > 2 * EDGE);
        assert_eq!(s.presence(B, &work), Presence::Absent);
    }

    /// 물은 대화만 본다 (다른 대화의 파일은 pid를 살펴보지 않는다)
    #[test]
    fn open_sessions_can_look_at_one_conversation() {
        let lab = Lab::new();
        let d = lab.root.join(".claude/sessions");
        std::fs::create_dir_all(&d).unwrap();
        let mut live = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let pid = live.id();
        let start = ps_start(pid).unwrap();
        std::fs::write(d.join(format!("{pid}.json")), json!({"pid": pid, "sessionId": A, "procStart": start}).to_string()).unwrap();
        std::fs::write(d.join("1.json"), json!({"pid": pid, "sessionId": B, "procStart": start}).to_string()).unwrap();
        let s = lab.store();
        assert_eq!(s.open_sessions(&HashSet::new(), Some(A)).unwrap().keys().collect::<Vec<_>>(), [A]);
        assert_eq!(s.open_sessions(&HashSet::new(), None).unwrap().len(), 2);
        assert!(s.open_sessions(&HashSet::new(), Some("cccccccc-0000-4000-8000-000000000001")).unwrap().is_empty());
        let _ = (live.kill(), live.wait());
    }
}
