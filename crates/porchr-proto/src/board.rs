//! 맥락 보드 (porchr 확장, ADR-0020). 세션마다 하나. 원본은 세션 폴더의 `board.md`이고, 이 타입은 그것을 읽은 모양이다.

use crate::Lang;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// 보드 항목의 칸. 기본 넷(결정·정할 것·할 일·메모)과 사용자 칸(ADR-0021: 설정 파일 `[board] sections`, 세션의 board.md 제목).
/// 통신에서는 글 하나다: 기본 넷은 영어 이름(`decision` …), 사용자 칸은 그 이름(`요구사항`). 받는 쪽은 모르는 이름도 사용자 칸으로 받는다
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BoardKind {
    /// 결정 (정한 것)
    Decision,
    /// 정할 것 (사용자에게 물을 것). 정해지면 결정으로 옮긴다
    Question,
    /// 할 일
    Todo,
    /// 메모 (알게 된 것). 형식을 벗어난 줄도 여기로 온다
    Note,
    /// 사용자 칸 (이름 그대로)
    Custom(String),
}

impl BoardKind {
    /// 기본 칸, 보드에 보이는 순서
    pub const ALL: [BoardKind; 4] = [BoardKind::Decision, BoardKind::Question, BoardKind::Todo, BoardKind::Note];

    /// 통신·도구에서 쓰는 이름: 기본 넷은 snake_case 영어, 사용자 칸은 그 이름
    pub fn name(&self) -> &str {
        match self {
            Self::Decision => "decision",
            Self::Question => "question",
            Self::Todo => "todo",
            Self::Note => "note",
            Self::Custom(n) => n,
        }
    }

    /// `board.md`의 칸 제목 (사용자 칸은 이름). 보드 파일은 처음 만들 때의 언어로 쓴다 (ADR-0028 결정 4)
    pub fn title(&self, lang: Lang) -> &str {
        match (self, lang) {
            (Self::Decision, Lang::Ko) => "결정",
            (Self::Question, Lang::Ko) => "정할 것",
            (Self::Todo, Lang::Ko) => "할 일",
            (Self::Note, Lang::Ko) => "메모",
            (Self::Decision, Lang::En) => "Decisions",
            (Self::Question, Lang::En) => "Open questions",
            (Self::Todo, Lang::En) => "To do",
            (Self::Note, Lang::En) => "Notes",
            (Self::Custom(n), _) => n,
        }
    }

    /// 기본 칸을 영어 이름이나 칸 제목(어느 언어든)으로 찾는다 (대소문자 무시). 사용자 칸이면 None
    pub fn parse(s: &str) -> Option<Self> {
        let t = s.trim();
        Self::ALL.into_iter().find(|k| k.name().eq_ignore_ascii_case(t) || Lang::ALL.iter().any(|l| k.title(*l).eq_ignore_ascii_case(t)))
    }

    /// 기본 칸 제목이 어느 언어인가 (보드 파일의 언어를 알아볼 때). 사용자 칸·영어 이름이면 None
    pub fn title_lang(s: &str) -> Option<Lang> {
        let t = s.trim();
        Lang::ALL.into_iter().find(|l| Self::ALL.iter().any(|k| k.title(*l).eq_ignore_ascii_case(t)))
    }

    /// 기본 칸이면 그것, 아니면 사용자 칸 (앞뒤 빈칸은 뺀다)
    pub fn from_name(s: &str) -> Self {
        Self::parse(s).unwrap_or_else(|| Self::Custom(s.trim().to_string()))
    }

    /// 한 언어의 보드 파일에서 칸 제목을 읽는다: 영어 이름(decision …)이나 그 언어의 칸 제목이면 기본 칸, 아니면 사용자 칸.
    /// 다른 언어의 제목은 사용자 칸이다 (옛 한국어 보드에는 `Notes` 같은 사용자 칸이 있을 수 있다)
    pub fn from_heading(s: &str, lang: Lang) -> Self {
        let t = s.trim();
        Self::ALL
            .into_iter()
            .find(|k| k.name().eq_ignore_ascii_case(t) || k.title(lang).eq_ignore_ascii_case(t))
            .unwrap_or_else(|| Self::Custom(t.to_string()))
    }

    pub fn is_custom(&self) -> bool {
        matches!(self, Self::Custom(_))
    }

    /// 끝 표시(`[ ]`·`[x]`)를 늘 쓰는 칸. 사용자 칸은 끝난 항목만 `[x]`를 쓴다 (끝 표시는 늘 할 수 있다)
    pub fn has_checkbox(&self) -> bool {
        matches!(self, Self::Question | Self::Todo)
    }
}

impl Serialize for BoardKind {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.name())
    }
}

impl<'de> Deserialize<'de> for BoardKind {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        // 기본 넷은 영어 이름으로만 온다 (칸 제목 "결정"은 사용자 칸 이름과 겹치지 않게 막아 두었다)
        Ok(match s.as_str() {
            "decision" => Self::Decision,
            "question" => Self::Question,
            "todo" => Self::Todo,
            "note" => Self::Note,
            _ => Self::Custom(s),
        })
    }
}

impl JsonSchema for BoardKind {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "BoardKind".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        // 기본 넷(과 옛 받는 쪽만 쓰던 unknown)을 적어 두고, 그 밖의 글(사용자 칸 이름)도 받는다.
        // 열거에서 값을 지우지 않았으니 더하기만 한 변경이다 (ADR-0012)
        schemars::json_schema!({
            "description": "칸: decision·question·todo·note(기본 넷), 그 밖의 글은 사용자 칸 이름 (ADR-0021). unknown은 옛 받는 쪽이 모르는 값을 부르던 이름이라 보내지 않는다",
            "anyOf": [
                {"type": "string", "enum": ["decision", "question", "todo", "note", "unknown"]},
                {"type": "string"}
            ]
        })
    }
}

/// 칸이 어디서 왔나
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SectionSource {
    /// 기본 넷
    Builtin,
    /// 설정 파일 `[board] sections` (모든 세션)
    Config,
    /// 이 세션의 board.md 제목 (이 세션만)
    Session,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값 (ADR-0012)
    #[serde(other)]
    Unknown,
}

/// 보드의 칸 하나
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BoardSection {
    pub kind: BoardKind,
    /// 칸 제목 (기본 넷은 "결정" 등, 사용자 칸은 이름)
    pub title: String,
    /// 언제 쓰는 칸인가 (사용자 칸. Claude 안내 글에 들어간다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desc: Option<String>,
    pub source: SectionSource,
}

impl BoardSection {
    pub fn builtin(kind: BoardKind, lang: Lang) -> Self {
        Self { title: kind.title(lang).to_string(), kind, desc: None, source: SectionSource::Builtin }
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
    /// 원래 메시지가 다른 세션에 있으면 그 세션 id (`seq`는 그 세션의 이벤트). 앞 세션에서 복사한 항목 (`board.copy`, ADR-0033).
    /// 없으면 이 세션
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq_session: Option<String>,
}

/// 보드 전체. 항목은 칸 순서(`sections`), 칸 안에서는 파일 순서다
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Board {
    pub items: Vec<BoardItem>,
    /// 칸 (기본 넷 → 설정 칸 → 세션 칸, ADR-0021). 비어 있으면(옛 코어) 기본 넷
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sections: Vec<BoardSection>,
}

impl Board {
    pub fn get(&self, id: &str) -> Option<&BoardItem> {
        self.items.iter().find(|i| i.id == id)
    }

    pub fn of_kind<'a>(&'a self, kind: &'a BoardKind) -> impl Iterator<Item = &'a BoardItem> + 'a {
        self.items.iter().filter(move |i| &i.kind == kind)
    }

    /// 칸 목록 (옛 코어처럼 비어 있으면 기본 넷. 다국어화 전 코어라 한국어 제목)
    pub fn sections(&self) -> Vec<BoardSection> {
        if self.sections.is_empty() {
            BoardKind::ALL.into_iter().map(|k| BoardSection::builtin(k, Lang::Ko)).collect()
        } else {
            self.sections.clone()
        }
    }

    /// 이 칸이 있나
    pub fn section(&self, kind: &BoardKind) -> Option<BoardSection> {
        self.sections().into_iter().find(|s| &s.kind == kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_in_both_languages_read_as_builtin() {
        for k in BoardKind::ALL {
            assert_eq!(BoardKind::parse(k.name()), Some(k.clone()));
            for l in Lang::ALL {
                assert_eq!(BoardKind::parse(k.title(l)), Some(k.clone()), "{l:?}");
                assert_eq!(BoardKind::title_lang(k.title(l)), Some(l));
            }
        }
        assert_eq!(BoardKind::parse(" open QUESTIONS "), Some(BoardKind::Question), "영어 제목은 대소문자 무시");
        assert_eq!(BoardKind::parse("요구사항"), None);
        assert_eq!(BoardKind::title_lang("todo"), None, "영어 이름은 언어가 아니다");
        assert_eq!(BoardKind::title_lang("To do"), Some(Lang::En));
        assert_eq!(BoardKind::Custom("위험".into()).title(Lang::En), "위험");
    }
}
