use super::TextSearch;

#[test]
fn literal_matches_preserve_source_utf16_boundaries() {
    for (text, query, match_case, expected) in [
        ("😀中😀中", "😀中", false, &[0..3, 3..6][..]),
        ("😀İi\u{307}", "i\u{307}", false, &[2..3, 3..5]),
        ("İ i", "i", false, std::slice::from_ref(&(2..3))),
        ("sß ss ẞ", "ss", false, &[1..2, 3..5, 6..7]),
        ("😀Ꭰ", "ꭰ", false, std::slice::from_ref(&(2..3))),
        ("😀ꭰ", "Ꭰ", false, std::slice::from_ref(&(2..3))),
        ("😀Ᏽᏽ", "ᏽ", false, &[2..3, 3..4]),
        ("Σςσ", "σ", false, &[0..1, 1..2, 2..3]),
        ("字[.*] [.*]", "[.*]", false, &[1..5, 6..10]),
        ("😀AaA", "A", true, &[2..3, 4..5]),
        ("AbAB", "ab", false, &[0..2, 2..4]),
        ("a", "", false, &[]),
    ] {
        let mut actual = Vec::new();
        TextSearch::new(query, match_case).matches(text, |range| actual.push(range));
        assert_eq!(actual, expected, "{text:?} / {query:?}");
    }
}

#[test]
fn rejected_candidates_keep_overlapping_utf16_starts() {
    for (text, query, match_case, rejected, expected) in [
        ("xcat cat cat cat", "cat cat", false, 1..8, 5..12),
        ("🚀中中中中", "中中", true, 2..4, 3..5),
        ("ß ß ß ß", "SS SS", false, 0..3, 2..5),
    ] {
        let mut seen = Vec::new();
        let mut actual = Vec::new();
        TextSearch::new(query, match_case).matches_where(text, |range| {
            seen.push(range.clone());
            if range == rejected {
                false
            } else {
                actual.push(range);
                true
            }
        });
        assert_eq!(seen, [rejected, expected.clone()], "{text:?}");
        assert_eq!(actual, [expected], "{text:?}");
    }
}
