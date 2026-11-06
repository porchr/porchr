//! 세션을 넘는 검색 (ADR-0026): 검색어 풀기, 앞뒤 글 자르기.
//!
//! - 글자 그대로 찾는다 (낱말 가운데도). 대소문자는 [`fold`]로 접어서 가리지 않는다 (porchr-ui `/` 찾기와 같은 접기)
//! - 저장·찾기는 [`crate::index::SearchIndex`]가 한다. 이 모듈은 색인 구현과 상관없는 순수 함수다

use porchr_proto::rpc::SearchSpan;

/// 대소문자 접기: 글자 하나를 글자 하나로 (자리가 바뀌지 않는다). 소문자가 여러 글자인 것(`İ`)은 그대로 둔다
pub fn fold(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    let mut l = c.to_lowercase();
    match (l.next(), l.next()) {
        (Some(x), None) => x,
        _ => c,
    }
}

/// 글 전체를 [`fold`]로 접는다. 글자 수가 같다
pub fn fold_str(s: &str) -> String {
    s.chars().map(fold).collect()
}

/// 검색어를 찾을 말들로 푼다 (접은 글). 띄어 쓴 말은 따로, `"…"`로 묶은 것은 띄어쓰기까지 한 말이다.
/// 빈 말은 뺀다. 아무 말도 없으면 빈 목록
pub fn parse_query(q: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut flush = |cur: &mut String| {
        let t = fold_str(std::mem::take(cur).as_str());
        if !t.trim().is_empty() && !out.contains(&t) {
            out.push(t);
        }
    };
    for c in q.chars() {
        match c {
            '"' => {
                flush(&mut cur);
                quoted = !quoted;
            }
            c if c.is_whitespace() && !quoted => flush(&mut cur),
            c => cur.push(c),
        }
    }
    flush(&mut cur);
    out
}

/// 글에 찾을 말(접은 글)이 모두 들어 있나. 색인 없이 찾는 가장 단순한 구현이고, 색인 시험의 기준이다
pub fn matches_all(text: &str, terms: &[String]) -> bool {
    let folded = fold_str(text);
    !terms.is_empty() && terms.iter().all(|t| folded.contains(t.as_str()))
}

/// 결과 줄의 앞뒤 글: 처음 찾은 곳 앞 [`SNIPPET_BEFORE`]글자부터 [`SNIPPET_LEN`]글자. 잘린 쪽에 `…`를 붙이고,
/// 줄바꿈·탭은 빈칸으로, 이어진 빈칸은 하나로 줄인다. 돌려주는 값: (글, 그 글 안에서 찾은 말의 자리)
pub fn snippet(text: &str, terms: &[String]) -> (String, Vec<SearchSpan>) {
    let chars: Vec<char> = text.chars().collect();
    let folded: Vec<char> = chars.iter().map(|&c| fold(c)).collect();
    // 찾은 곳 전부 (글자 자리)
    let mut found: Vec<(usize, usize)> = Vec::new();
    for t in terms {
        let t: Vec<char> = t.chars().collect();
        if t.is_empty() || t.len() > folded.len() {
            continue;
        }
        for i in 0..=folded.len() - t.len() {
            if folded[i..i + t.len()] == t[..] {
                found.push((i, i + t.len()));
            }
        }
    }
    found.sort_unstable();
    let first = found.first().map(|f| f.0).unwrap_or(0);
    let start = first.saturating_sub(SNIPPET_BEFORE);
    let end = (start + SNIPPET_LEN).min(chars.len());
    // 자른 글: 빈칸 갈래(줄바꿈·탭 포함)는 빈칸 하나로. at[i] = 원래 자리 start+i가 든 글자의 새 자리
    let mut out: Vec<char> = Vec::new();
    if start > 0 {
        out.push('…');
    }
    let mut at: Vec<usize> = Vec::with_capacity(end - start);
    for &c in &chars[start..end] {
        if c.is_whitespace() {
            if out.last() == Some(&' ') {
                at.push(out.len() - 1);
                continue;
            }
            out.push(' ');
        } else {
            out.push(c);
        }
        at.push(out.len() - 1);
    }
    if end < chars.len() {
        out.push('…');
    }
    // 칠할 자리: 자른 글 안에 든 만큼, 겹치거나 붙은 것은 하나로
    let mut spans: Vec<SearchSpan> = Vec::new();
    for (a, b) in found {
        let (a, b) = (a.max(start), b.min(end));
        if a >= b {
            continue;
        }
        let span = SearchSpan { start: at[a - start], end: at[b - 1 - start] + 1 };
        match spans.last_mut() {
            Some(last) if span.start <= last.end => last.end = last.end.max(span.end),
            _ => spans.push(span),
        }
    }
    (out.into_iter().collect(), spans)
}

/// 앞뒤 글에서 처음 찾은 곳 앞에 둘 글자 수
pub const SNIPPET_BEFORE: usize = 20;
/// 앞뒤 글의 글자 수 (`…` 빼고)
pub const SNIPPET_LEN: usize = 80;

#[cfg(test)]
mod tests {
    use super::*;

    fn terms(q: &str) -> Vec<String> {
        parse_query(q)
    }

    fn span(start: usize, end: usize) -> SearchSpan {
        SearchSpan { start, end }
    }

    #[test]
    fn spaced_words_are_separate_terms() {
        assert_eq!(parse_query("보드  작업"), vec!["보드", "작업"]);
    }

    #[test]
    fn quoted_words_are_one_term_with_spaces() {
        assert_eq!(parse_query(r#""오른쪽 창" 보드"#), vec!["오른쪽 창", "보드"]);
        assert_eq!(parse_query(r#"보드 "오른쪽 창"#), vec!["보드", "오른쪽 창"], "닫지 않은 따옴표는 끝까지 한 말");
    }

    #[test]
    fn empty_query_and_empty_quotes_give_no_terms() {
        assert!(parse_query("").is_empty());
        assert!(parse_query("  \t ").is_empty());
        assert!(parse_query(r#""" "  ""#).is_empty());
    }

    #[test]
    fn terms_are_folded_and_not_repeated() {
        assert_eq!(parse_query("UpdatedTs updatedts ÉCOLE"), vec!["updatedts", "école"]);
    }

    #[test]
    fn fold_keeps_one_char_per_char() {
        assert_eq!(fold('A'), 'a');
        assert_eq!(fold('É'), 'é');
        assert_eq!(fold('한'), '한');
        assert_eq!(fold('İ'), 'İ', "소문자가 두 글자인 것은 그대로");
        assert_eq!(fold_str("İA").chars().count(), 2);
    }

    #[test]
    fn matches_inside_words_and_ignores_case() {
        // search.md 2장 표: 조사가 붙은 말, 낱말 가운데, 대소문자
        assert!(matches_all("맥락 보드를 오른쪽 창에", &terms("보드")));
        assert!(matches_all("확인작업 항목", &terms("작업")));
        assert!(matches_all("오른쪽 창에 둔다", &terms(r#""오른쪽 창""#)));
        assert!(matches_all("SessionInfo.updatedTs", &terms("UPDATEDTS")));
    }

    #[test]
    fn all_terms_must_be_found() {
        assert!(matches_all("보드 칸 넷", &terms("넷 보드")));
        assert!(!matches_all("보드 칸 넷", &terms("보드 다섯")));
        assert!(!matches_all("오른쪽에 있는 창", &terms(r#""오른쪽 창""#)), "묶은 말은 띄어쓰기까지 같아야 한다");
        assert!(!matches_all("아무 글", &[]), "찾을 말이 없으면 찾지 않는다");
    }

    #[test]
    fn short_text_snippet_is_whole_text_with_all_matches() {
        let (s, m) = snippet("맥락 보드를 보드 창에", &terms("보드"));
        assert_eq!(s, "맥락 보드를 보드 창에");
        assert_eq!(m, vec![span(3, 5), span(7, 9)], "자리는 바이트가 아니라 글자");
    }

    #[test]
    fn snippet_keeps_original_case_and_marks_every_term() {
        let (s, m) = snippet("Board 창과 BOARD", &terms("board 창"));
        assert_eq!(s, "Board 창과 BOARD");
        assert_eq!(m, vec![span(0, 5), span(6, 7), span(9, 14)]);
    }

    #[test]
    fn long_text_snippet_starts_before_first_match() {
        let text = format!("{}찾는말{}", "가".repeat(100), "나".repeat(100));
        let (s, m) = snippet(&text, &terms("찾는말"));
        let want = format!("…{}찾는말{}…", "가".repeat(SNIPPET_BEFORE), "나".repeat(SNIPPET_LEN - SNIPPET_BEFORE - 3));
        assert_eq!(s, want);
        assert_eq!(m, vec![span(1 + SNIPPET_BEFORE, 1 + SNIPPET_BEFORE + 3)], "앞의 …도 한 글자로 센다");
    }

    #[test]
    fn snippet_near_the_start_is_not_cut_in_front() {
        let text = format!("앞 찾는말 {}", "뒤".repeat(200));
        let (s, m) = snippet(&text, &terms("찾는말"));
        assert!(s.starts_with("앞 찾는말 ") && s.ends_with('…'), "{s}");
        assert_eq!(s.chars().count(), SNIPPET_LEN + 1);
        assert_eq!(m, vec![span(2, 5)]);
    }

    #[test]
    fn snippet_turns_line_breaks_into_one_space() {
        let (s, m) = snippet("첫 줄\n\n  둘째\t줄 보드", &terms("보드"));
        assert_eq!(s, "첫 줄 둘째 줄 보드");
        assert_eq!(m, vec![span(9, 11)]);
    }

    #[test]
    fn snippet_without_a_match_is_the_start() {
        let (s, m) = snippet(&"가".repeat(200), &terms("없음"));
        assert_eq!(s, format!("{}…", "가".repeat(SNIPPET_LEN)));
        assert!(m.is_empty());
    }

    #[test]
    fn overlapping_matches_become_one_span() {
        let (_, m) = snippet("확인작업", &terms("확인작 인작업"));
        assert_eq!(m, vec![span(0, 4)]);
    }
}
