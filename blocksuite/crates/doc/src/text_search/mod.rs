mod case_fold;

use std::ops::Range;

use case_fold::{fold_cherokee, fold_override};

/// A literal query that yields source UTF-16 ranges. Scratch space is reused across blocks.
pub struct TextSearch {
    needle: String,
    literal: bool,
    folded: String,
    offsets: Vec<usize>,
}

impl TextSearch {
    pub fn new(query: &str, match_case: bool) -> Self {
        let mut needle = String::with_capacity(query.len());
        if match_case {
            needle.push_str(query);
        } else {
            for ch in query.chars() {
                fold(ch, &mut needle);
            }
        }
        let literal = match_case || needle.chars().all(outside_case_folds);
        Self {
            needle,
            literal,
            folded: String::new(),
            offsets: Vec::new(),
        }
    }

    pub fn matches(&mut self, source: &str, mut found: impl FnMut(Range<usize>)) {
        self.matches_where(source, |range| {
            found(range);
            true
        });
    }

    /// Skip past accepted matches. Test overlapping starts when a candidate is rejected.
    pub fn matches_where(&mut self, source: &str, mut accept: impl FnMut(Range<usize>) -> bool) {
        if self.needle.is_empty() || source.is_empty() {
            return;
        }
        if source.is_ascii() {
            let text = if self.literal || !source.bytes().any(|c| c.is_ascii_uppercase()) {
                source
            } else {
                self.folded.clear();
                self.folded.push_str(source);
                self.folded.make_ascii_lowercase();
                &self.folded
            };
            literal_matches(text, &self.needle, true, accept);
            return;
        }
        if self.literal {
            literal_matches(source, &self.needle, false, accept);
            return;
        }
        if source
            .chars()
            .all(|ch| ch.is_ascii() || outside_case_folds(ch))
        {
            self.folded.clear();
            self.folded.push_str(source);
            self.folded.make_ascii_lowercase();
            literal_matches(&self.folded, &self.needle, false, accept);
            return;
        }

        self.folded.clear();
        self.offsets.clear();
        let mut utf16 = 0;
        for ch in source.chars() {
            fold(ch, &mut self.folded);
            self.offsets.push(utf16);
            self.offsets.resize(self.folded.len(), usize::MAX);
            utf16 += ch.len_utf16();
        }
        self.offsets.push(utf16);

        let mut cursor = 0;
        while let Some(tail) = self.folded.get(cursor..)
            && let Some(relative) = tail.find(&self.needle)
        {
            let start = cursor + relative;
            let end = start + self.needle.len();
            if let (Some(&from), Some(&to)) = (self.offsets.get(start), self.offsets.get(end))
                && from != usize::MAX
                && to != usize::MAX
                && accept(from..to)
            {
                cursor = end;
            } else if let Some(ch) = self
                .folded
                .get(start..)
                .and_then(|rest| rest.chars().next())
            {
                // Skip only the first scalar. The next valid match can overlap this candidate.
                cursor = start + ch.len_utf8();
            } else {
                break;
            }
        }
    }
}

fn literal_matches(
    text: &str,
    needle: &str,
    ascii: bool,
    mut accept: impl FnMut(Range<usize>) -> bool,
) {
    let len = if ascii {
        needle.len()
    } else {
        needle.encode_utf16().count()
    };
    let mut cursor = 0;
    let mut offset = 0;
    'restart: loop {
        let mut previous_end = cursor;
        for (relative, matched) in text[cursor..].match_indices(needle) {
            let start = cursor + relative;
            let gap = &text[previous_end..start];
            offset += if ascii {
                gap.len()
            } else {
                gap.encode_utf16().count()
            };
            if accept(offset..offset + len) {
                previous_end = start + matched.len();
                offset += len;
            } else {
                let Some(first) = matched.chars().next() else {
                    break 'restart;
                };
                cursor = start + first.len_utf8();
                offset += first.len_utf16();
                continue 'restart;
            }
        }
        break;
    }
}

// These ranges contain no source or destination of a non-identity case fold.
fn outside_case_folds(ch: char) -> bool {
    matches!(ch,  '0'..='9'
        | '\u{3000}'..='\u{30ff}'
        | '\u{3400}'..='\u{9fff}'
        | '\u{ac00}'..='\u{d7af}'
        | '\u{f900}'..='\u{faff}'
        | '\u{1f000}'..='\u{1faff}' )
}

fn fold(ch: char, out: &mut String) {
    if ch.is_ascii() {
        out.push(ch.to_ascii_lowercase());
    } else if let Some(mapped) = fold_cherokee(ch) {
        out.push(mapped);
    } else if let Some(mapped) = fold_override(ch) {
        out.push_str(mapped);
    } else {
        out.extend(ch.to_lowercase());
    }
}

#[cfg(test)]
mod tests;
