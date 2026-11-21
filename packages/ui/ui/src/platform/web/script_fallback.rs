//! Scripts whose graphemes the browser can draw one at a time.
//!
//! These scripts stay out, because a glyph for each grapheme draws them wrong:
//! - Arabic, Syriac, Mongolian, and N'Ko join letters across graphemes.
//! - Arabic, Hebrew, Syriac, Thaana, and N'Ko run from right to left.
//! - Myanmar vowel signs are graphemes of their own that attach to the letter before them.

/// Whether `grapheme` belongs to a script that a glyph for each grapheme draws correctly.
pub(crate) fn draws_alone(grapheme: &str) -> bool {
    matches!(
        grapheme.chars().next(),
        Some(
            // Armenian
            '\u{530}'..='\u{58f}'
            // Devanagari, Bengali, Gurmukhi, Gujarati, Oriya, Tamil, Telugu, Kannada,
            // Malayalam, Sinhala, Thai, Lao, and Tibetan, with the shared danda signs
            | '\u{900}'..='\u{fff}'
            // Georgian, with its capital letters
            | '\u{10a0}'..='\u{10ff}' | '\u{1c90}'..='\u{1cbf}'
            // Ethiopic
            | '\u{1200}'..='\u{139f}'
            // Khmer
            | '\u{1780}'..='\u{17ff}'
        )
    )
}

/// Whether `next` forms one conjunct with `previous`, so that one glyph must draw both.
///
/// Unicode keeps the conjuncts of most Indic scripts in one grapheme, but it splits these
/// conjuncts after the virama.
pub(crate) fn joins_next(previous: &str, next: &str) -> bool {
    let stem = previous.trim_end_matches('\u{200d}');
    let mut stem_chars = stem.chars();
    let (Some(virama), Some(next)) = (stem_chars.next_back(), next.chars().next()) else {
        return false;
    };
    let before = stem_chars.next_back();
    // RA with a virama is a sign (reph) on the next letter. Unicode joins it only to consonants,
    // but it also goes on an independent vowel. The Indic blocks have the same order, so the
    // distance to the virama identifies a letter in each of them.
    let letter = |c: char| (c as u32 + 0x4d).wrapping_sub(virama as u32);
    let reph = before == Some('\u{9f0}') || before.map(letter) == Some(0x30);
    let reph_on_vowel = reph && matches!(letter(next), 0x05..=0x14 | 0x60..=0x61);
    match virama {
        // Devanagari has more independent vowels than the other scripts.
        '\u{94d}' => reph_on_vowel || reph && matches!(next, '\u{904}' | '\u{972}'..='\u{977}'),
        // Bengali writes a reph on KHANDA TA too, and YA under an independent vowel.
        '\u{9cd}' => reph_on_vowel || reph && next == '\u{9ce}' || next == '\u{9af}',
        // Gurmukhi
        '\u{a4d}' => matches!(next, '\u{a15}'..='\u{a39}' | '\u{a59}'..='\u{a5e}'),
        // Gujarati and Oriya
        '\u{acd}' | '\u{b4d}' => reph_on_vowel,
        // Tamil has only the conjuncts KSSA and SHRI. Other viramas show as a dot.
        '\u{bcd}' => matches!(
            (before, next),
            (Some('\u{b95}'), '\u{bb7}') | (Some('\u{bb6}' | '\u{bb8}'), '\u{bb0}')
        ),
        // Kannada
        '\u{ccd}' => reph_on_vowel || matches!(next, '\u{c95}'..='\u{cb9}' | '\u{cde}'),
        // Malayalam writes RRA under the chillu N.
        '\u{d4d}' => before == Some('\u{d7b}') && next == '\u{d31}',
        // Sinhala joins letters only with a zero width joiner before or after the virama.
        '\u{dca}' => {
            (before == Some('\u{200d}') || stem.len() < previous.len())
                && matches!(next, '\u{d9a}'..='\u{dc6}')
        }
        _ => false,
    }
}
