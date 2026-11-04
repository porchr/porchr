//! 맥락 보드 (porchr 확장, ADR-0020). 세션마다 하나. 원본은 세션 폴더의 `board.md`이고, 이 타입은 그것을 읽은 모양이다.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// 보드 항목의 칸
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BoardKind {
    /// 결정 (정한 것)
    Decision,
    /// 정할 것 (사용자에게 물을 것). 정해지면 결정으로 옮긴다
    Question,
    /// 할 일
    Todo,
    /// 메모 (알게 된 것). 형식을 벗어난 줄도 여기로 온다
    Note,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값 (더 새 코어가 보낸 것). 보내는 쪽은 쓰지 않는다 (ADR-0012)
    #[serde(other)]
    Unknown,
}

impl BoardKind {
    /// 보드에 보이는 순서
    pub const ALL: [BoardKind; 4] = [BoardKind::Decision, BoardKind::Question, BoardKind::Todo, BoardKind::Note];

    /// 줄 위의 이름 (snake_case)
    pub fn name(self) -> &'static str {
        match self {
            Self::Decision => "decision",
            Self::Question => "question",
            Self::Todo => "todo",
            Self::Note => "note",
            Self::Unknown => "unknown",
        }
    }

    /// `board.md`의 칸 제목
    pub fn title(self) -> &'static str {
        match self {
            Self::Decision => "결정",
            Self::Question => "정할 것",
            Self::Todo => "할 일",
            Self::Note => "메모",
            Self::Unknown => "메모",
        }
    }

    /// 줄 위의 이름 또는 칸 제목으로 찾는다 (대소문자 무시)
    pub fn parse(s: &str) -> Option<Self> {
        let t = s.trim();
        Self::ALL.into_iter().find(|k| k.name().eq_ignore_ascii_case(t) || k.title() == t)
    }

    /// 끝 표시(`[ ]`·`[x]`)를 늘 쓰는 칸
    pub fn has_checkbox(self) -> bool {
        matches!(self, Self::Question | Self::Todo)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BoardItem {
    /// 보드 안에서 겹치지 않는 id (예: `b3`)
    pub id: String,
    pub kind: BoardKind,
    /// 한 줄
    pub text: String,
    /// 자세히 (여러 줄일 수 있다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// 끝났다 (할 일), 정해졌다 (정할 것)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub done: bool,
    /// 원래 메시지: 이 세션 이벤트의 seq. 사용자가 손으로 더한 항목에는 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
}

/// 보드 전체. 항목은 칸 순서([`BoardKind::ALL`]), 칸 안에서는 파일 순서다
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Board {
    pub items: Vec<BoardItem>,
}

impl Board {
    pub fn get(&self, id: &str) -> Option<&BoardItem> {
        self.items.iter().find(|i| i.id == id)
    }

    pub fn of_kind(&self, kind: BoardKind) -> impl Iterator<Item = &BoardItem> {
        self.items.iter().filter(move |i| i.kind == kind)
    }
}
