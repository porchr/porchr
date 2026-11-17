//! 이어 가거나 fork하기 전의 문 (ADR-0038 결정 4·6), 떠 있는 프로세스에 보내기 전의 문 (ADR-0038 "추가 (2026-11-18)"). 에이전트 기록(그
//! 대화의 기록 파일이 있나)과 도는 프로세스(porchr 밖에서 그 대화를 열고 있나)를 읽은 것을 받는다. 모르면(파일을 못 읽는다) 띄운다·보낸다:
//! 그 CLI가 알린다
//!
//! | 기록 | 다른 곳에서 | 이어 가기 | fork (원래 대화를 읽기만 한다) |
//! |---|---|---|---|
//! | 없음 | (어느 것이든) | 막는다 `MISSING` | 막는다 `MISSING` |
//! | 있음·모름 | 열림 | 막는다 `OPEN` | 띄운다 |
//! | 있음·모름 | 아님·모름 | 띄운다 | 띄운다 |
//!
//! 이미 떠 있는 프로세스에 보내기 ([`send`]): 다른 곳에서 열림이면 막는다 `OPEN`, 아님·모름이면 보낸다 (기록은 보지 않는다: 그 프로세스가
//! 쓰고 있다). Claude Code는 porchr의 claude가 떠 있는 동안 다른 곳에서 같은 대화를 `--resume`해도 막지 않는다 (2.1.326 [조사])

/// 그 대화의 기록 파일
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Record {
    Present,
    /// 기록 폴더는 읽히는데 어느 폴더에도 그 id의 기록이 없다 (그 CLI가 오래된 기록을 지웠다 등)
    Absent,
    /// 읽지 못했다 (폴더가 없다, 형식을 모른다)
    Unknown,
}

/// porchr 밖에서 그 대화를 열고 있는 프로세스 (`T`: 어디서)
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Elsewhere<T> {
    Open(T),
    Closed,
    Unknown,
}

/// 문이 정한 것
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Gate<T> {
    Launch,
    /// 기록이 없어 이어 가지 못한다
    Missing,
    /// 다른 곳에서 열려 있다 (같이 이으면 대화가 섞인다): 닫고 다시, fork, 그만
    Open(T),
}

/// 이어 가기 (`--resume`)
pub(crate) fn resume<T>(record: Record, open: Elsewhere<T>) -> Gate<T> {
    match (record, open) {
        (Record::Absent, _) => Gate::Missing,
        (Record::Present | Record::Unknown, Elsewhere::Open(at)) => Gate::Open(at),
        (Record::Present | Record::Unknown, Elsewhere::Closed | Elsewhere::Unknown) => Gate::Launch,
    }
}

/// 이미 떠 있는 프로세스에 질문·글을 보내기 (`Launch` = 보낸다)
pub(crate) fn send<T>(open: Elsewhere<T>) -> Gate<T> {
    match open {
        Elsewhere::Open(at) => Gate::Open(at),
        Elsewhere::Closed | Elsewhere::Unknown => Gate::Launch,
    }
}

/// fork (원래 대화는 읽기만 한다: 다른 곳에서 열려 있어도 된다)
pub(crate) fn fork<T>(source: Record) -> Gate<T> {
    match source {
        Record::Absent => Gate::Missing,
        Record::Present | Record::Unknown => Gate::Launch,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_gate_table() {
        use Record::*;
        let open = || Elsewhere::Open(42);
        assert_eq!(resume(Present, Elsewhere::<u32>::Closed), Gate::Launch);
        assert_eq!(resume(Present, open()), Gate::Open(42));
        assert_eq!(resume(Present, Elsewhere::<u32>::Unknown), Gate::Launch, "열렸는지 모르면 띄운다");
        assert_eq!(resume(Absent, Elsewhere::<u32>::Closed), Gate::Missing);
        assert_eq!(resume(Absent, open()), Gate::Missing, "기록이 없으면 닫아도 이어 가지 못한다");
        assert_eq!(resume(Absent, Elsewhere::<u32>::Unknown), Gate::Missing);
        assert_eq!(resume(Unknown, Elsewhere::<u32>::Closed), Gate::Launch, "기록을 모르면 띄운다: CLI가 알린다");
        assert_eq!(resume(Unknown, open()), Gate::Open(42));
        assert_eq!(resume(Unknown, Elsewhere::<u32>::Unknown), Gate::Launch);
    }

    #[test]
    fn send_gate_only_looks_elsewhere() {
        assert_eq!(send(Elsewhere::Open(7)), Gate::Open(7));
        assert_eq!(send(Elsewhere::<u32>::Closed), Gate::Launch);
        assert_eq!(send(Elsewhere::<u32>::Unknown), Gate::Launch, "열렸는지 모르면 보낸다");
    }

    #[test]
    fn fork_gate_only_needs_the_source_record() {
        assert_eq!(fork::<u32>(Record::Present), Gate::Launch);
        assert_eq!(fork::<u32>(Record::Unknown), Gate::Launch);
        assert_eq!(fork::<u32>(Record::Absent), Gate::Missing);
    }
}
