//! 화면·CLI 글의 언어 (ADR-0028·0032). 고르는 곳은 설정 파일 맨 위 `lang` 하나이고, 없으면 영어다 (로케일은 보지 않는다).
//! 통신 메시지에는 들어가지 않는다. 코어·CLI·UI가 같은 설정 파일을 읽어 각자 맞춘다

/// porchr가 쓰는 글의 언어. 에이전트 출력은 번역하지 않는다 (PHILOSOPHY.md 1번)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Lang {
    #[default]
    En,
    Ko,
}

impl Lang {
    pub const ALL: [Lang; 2] = [Lang::En, Lang::Ko];

    /// 설정 파일과 번역 파일(YAML)의 이름
    pub fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Ko => "ko",
        }
    }

    /// 설정 값 `"en"`·`"ko"` (앞뒤 빈칸·대소문자는 본다: 정확히 그 둘만)
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|l| l.code() == s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_round_trip() {
        for l in Lang::ALL {
            assert_eq!(Lang::parse(l.code()), Some(l));
        }
        assert_eq!(Lang::default(), Lang::En, "없으면 영어 (ADR-0032)");
        for bad in ["", "KO", "ko_KR", "ko-KR", " ko", "kr", "english"] {
            assert_eq!(Lang::parse(bad), None, "{bad:?}");
        }
    }
}
