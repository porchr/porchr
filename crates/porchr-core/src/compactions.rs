//! 세션마다 대화 맥락이 압축된 횟수 (`SessionInfo.compactions`): 에이전트 CLI의 압축 줄을 이 세션의 이벤트로 남길 때마다 하나씩 더해
//! `session.json`(`compactions`)에 둔다.
//!
//! - 압축 줄: 에이전트 CLI가 대화를 압축했다고 알린 줄 (사용자의 `/compact`와 자동 압축 모두). Claude Code는 `system/compact_boundary`이고
//!   porchr는 이것을 받은 그대로 `agent_output`으로 남긴다 (출력은 편집하지 않는다). 그 원래 종류(`source`)로 가른다
//! - 세는 범위: 이 세션에 남은 압축 줄만. 이어받은 앞 대화의 압축은 들지 않고, `/clear`로 갈린 세션은 갈린 뒤의 압축을 새 세션이 센다
//! - 남길 때마다 더하고 `compactionsSeq`(센 마지막 압축 줄의 seq)와 같이 바로 쓴다. 코어가 다시 뜨면 마지막 턴에서 그 뒤의 압축 줄
//!   (센 뒤 `session.json`을 쓰기 전에 꺼졌다)만 마저 센다 ([`catch_up`])
//! - 이 칸을 모르던 코어가 쓴 세션(`compactionsFilled`가 없다)은 코어가 뜰 때 `events.jsonl`에서 한 번 세어 채운다 ([`fill`])

use anyhow::Result;
use porchr_proto::store::SessionMeta;
use porchr_proto::{AgentOutput, Event, EventBody};
use std::io::BufRead;
use std::path::Path;

/// 압축 줄의 원래 종류 (Claude Code `system/compact_boundary`, Codex `contextCompaction`)
const SOURCES: &[&str] = &["system/compact_boundary", "contextCompaction"];

/// 대화 맥락을 압축했다는 에이전트 CLI의 줄인가
pub fn is_compaction(body: &EventBody) -> bool {
    matches!(body, EventBody::AgentOutput(AgentOutput { source, .. }) if SOURCES.contains(&source.as_str()))
}

/// 남긴 이벤트 하나를 센다 (`compactionsSeq` 뒤의 압축 줄만). 더했으면 true
pub fn note(meta: &mut SessionMeta, ev: &Event) -> bool {
    if ev.seq <= meta.compactions_seq || !is_compaction(&ev.body) {
        return false;
    }
    meta.compactions = meta.compactions.saturating_add(1);
    meta.compactions_seq = ev.seq;
    true
}

/// 코어가 다시 뜰 때: 읽은 이벤트에서 `compactionsSeq` 뒤의 압축 줄을 마저 센다. 더했으면 true
pub fn catch_up(meta: &mut SessionMeta, events: &[Event]) -> bool {
    let mut changed = false;
    for ev in events {
        changed |= note(meta, ev);
    }
    changed
}

/// 세지 않은 세션(`compactionsFilled`가 없다)이면 `events.jsonl` 전부에서 세어 채우고 `session.json`에 쓴다 (한 번만). 기록은 수십 MB일 수
/// 있어 압축 줄의 이름이 든 줄만 JSON으로 푼다. 채웠으면 true. 읽지 못하면 메타는 그대로 (다음에 다시), 쓰지 못하면 메모리의 메타는 채운 채로
/// 오류
pub fn fill(dir: &Path, meta: &mut SessionMeta) -> Result<bool> {
    if meta.compactions_filled {
        return Ok(false);
    }
    let (count, last) = count_in(&dir.join("events.jsonl"))?;
    meta.compactions = count;
    meta.compactions_seq = last;
    meta.compactions_filled = true;
    crate::store::write_meta(dir, meta)?;
    Ok(true)
}

/// 이벤트 파일의 압축 줄 수와 마지막 압축 줄의 seq. 파일이 없으면 0. 읽을 수 없는 줄은 건너뛴다
fn count_in(path: &Path) -> Result<(u32, u64)> {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((0, 0)),
        Err(e) => return Err(e.into()),
    };
    let finders: Vec<_> = SOURCES.iter().map(|s| memchr::memmem::Finder::new(s.as_bytes()).into_owned()).collect();
    let mut rd = std::io::BufReader::with_capacity(1 << 20, file);
    let mut line = Vec::new();
    let (mut count, mut last) = (0u32, 0u64);
    loop {
        line.clear();
        if rd.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        if !finders.iter().any(|f| f.find(&line).is_some()) {
            continue;
        }
        if let Ok(ev) = serde_json::from_slice::<Event>(&line) {
            if is_compaction(&ev.body) && ev.seq > last {
                count = count.saturating_add(1);
                last = ev.seq;
            }
        }
    }
    Ok((count, last))
}

#[cfg(test)]
mod tests {
    use super::*;
    use porchr_proto::{AgentOutputKind, ContentChunk};

    fn output(source: &str) -> EventBody {
        EventBody::AgentOutput(AgentOutput { kind: AgentOutputKind::Unlisted, source: source.into(), text: None, raw: serde_json::json!({}), meta: None })
    }

    fn meta() -> SessionMeta {
        serde_json::from_value(serde_json::json!({ "sessionId": "s", "agent": "claude", "cwd": "/", "createdTs": 0, "started": true, "turns": 0, "turnStartSeq": 0 })).unwrap()
    }

    fn ev(seq: u64, body: EventBody) -> Event {
        Event { seq, session_id: "s".into(), ts: seq, body }
    }

    /// 압축 줄만 센다: 같은 seq를 두 번 세지 않고, 다시 떠서 마저 셀 때도 센 것 뒤만
    #[test]
    fn counts_compaction_lines_once() {
        let mut meta = meta();
        assert!(!note(&mut meta, &ev(1, output("system/task_notification"))));
        assert!(!note(&mut meta, &ev(2, EventBody::AgentMessageChunk(ContentChunk::text("system/compact_boundary", None)))), "글 안의 이름은 아니다");
        assert!(note(&mut meta, &ev(3, output("system/compact_boundary"))));
        assert!(!note(&mut meta, &ev(3, output("system/compact_boundary"))), "센 seq는 다시 세지 않는다");
        assert_eq!((meta.compactions, meta.compactions_seq), (1, 3));
        let tail = [ev(2, output("system/compact_boundary")), ev(5, output("system/compact_boundary")), ev(6, output("stderr"))];
        assert!(catch_up(&mut meta, &tail));
        assert_eq!((meta.compactions, meta.compactions_seq), (2, 5));
    }

    /// 옛 세션: events.jsonl에서 한 번 세어 채우고 쓴다. 이미 채웠으면 읽지 않는다
    #[test]
    fn fill_counts_the_event_file_once() {
        let dir = std::env::temp_dir().join(format!("porchr-compactions-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut meta = meta();
        let lines: Vec<String> = [ev(1, output("system/compact_boundary")), ev(2, EventBody::AgentMessageChunk(ContentChunk::text("x", None))), ev(4, output("system/compact_boundary"))]
            .iter()
            .map(|e| serde_json::to_string(e).unwrap())
            .collect();
        std::fs::write(dir.join("events.jsonl"), lines.join("\n") + "\n{not json system/compact_boundary\n").unwrap();
        assert!(fill(&dir, &mut meta).unwrap());
        assert_eq!((meta.compactions, meta.compactions_seq, meta.compactions_filled), (2, 4, true));
        let disk = crate::store::read_meta(&dir).unwrap();
        assert_eq!((disk.compactions, disk.compactions_filled), (2, true));
        std::fs::remove_file(dir.join("events.jsonl")).unwrap();
        assert!(!fill(&dir, &mut meta).unwrap(), "채운 세션은 다시 세지 않는다");
        assert_eq!(meta.compactions, 2);
        let _ = std::fs::remove_dir_all(dir);
    }
}
