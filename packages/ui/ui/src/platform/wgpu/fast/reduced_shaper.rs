use cosmic_text::{Font, FontSystem, ShapeGlyph, ShapeLine};
use smallvec::SmallVec;
use std::collections::BTreeMap;
use unicode_normalization::char::{compose, decompose_canonical};
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory as _};

use crate::SharedString;

/// The text, family, and font of a part of a line.
pub(crate) type Run<'a> = (&'a str, &'a SharedString, &'a Font);

const MAX_SYSTEMS: usize = 8;

/// Shapes text that no loaded font has without a try of each loaded font.
///
/// Cosmic shapes each word with a missing glyph again with every other font. When no font has the
/// character, all of them give the same missing glyph.
#[derive(Default)]
pub(crate) struct ReducedShaper {
    /// Font systems with the faces of these families only. The faces keep their IDs.
    systems: BTreeMap<Vec<SharedString>, FontSystem>,
    /// One bit for each code point that a loaded font maps. Empty until the first use.
    covered: Vec<u64>,
}

impl ReducedShaper {
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn ensure_covered(&mut self, full: &mut FontSystem) -> &[u64] {
        if self.covered.is_empty() {
            self.covered = covered_code_points(full);
        }
        &self.covered
    }

    /// A font system with the families of `runs` only, for text with characters that no font has.
    /// `None` when another font can show a character that the font of its run does not have.
    /// The result of the shaping is right only if `is_exact` accepts it.
    pub(crate) fn font_system(
        &mut self,
        full: &mut FontSystem,
        runs: &[Run],
    ) -> Option<&mut FontSystem> {
        // Without a missing character, do not load the other fonts.
        runs.iter().find_map(|run| unmapped(run).next())?;
        self.ensure_covered(full);
        let mut families = Vec::new();
        for run in runs {
            let (text, family, _) = *run;
            for (i, ch) in unmapped(run) {
                let is_missing = match is_replaced(ch) {
                    true => !is_covered(&self.covered, ch),
                    false => is_missing_in_all(&self.covered, &text[i..]),
                };
                if !is_missing {
                    return None;
                }
            }
            if !families.contains(family) {
                families.push(family.clone());
            }
        }
        families.sort_unstable();
        if !self.systems.contains_key(&families) && self.systems.len() >= MAX_SYSTEMS {
            return None;
        }
        Some(self.systems.entry(families).or_insert_with_key(|families| {
            let mut db = full.db().clone();
            let others: Vec<_> = db
                .faces()
                .filter(|face| {
                    !(face.families.iter()).any(|(name, _)| families.iter().any(|f| f == name))
                })
                .map(|face| face.id)
                .collect();
            for id in others {
                db.remove_face(id);
            }
            FontSystem::new_with_locale_and_db(full.locale().to_owned(), db)
        }))
    }

    /// Whether the full font system gives the same `line` for `text`, which is the text of `runs`.
    /// Each glyph must be of the font of its run: when that font has no glyph, the full font system
    /// can take one from a family that is not in `runs`.
    pub(crate) fn is_exact(&self, line: &ShapeLine, text: &str, runs: &[Run]) -> bool {
        let is_own_font = |glyph: &ShapeGlyph| {
            let mut end = 0;
            let mut run = runs.iter().skip_while(|(text, ..)| {
                end += text.len();
                end <= glyph.start
            });
            run.next().is_some_and(|run| run.2.id() == glyph.font_id)
        };
        line.spans.iter().all(|span| {
            span.words
                .iter()
                .flat_map(|word| &word.glyphs)
                .all(|glyph| {
                    is_own_font(glyph)
                        && (glyph.glyph_id != 0
                        // In right-to-left text, the shaper can use the mirror character of another
                        // font.
                        || !span.level.is_rtl()
                            && is_missing_in_all(&self.covered, &text[glyph.start..]))
                })
        })
    }
}

/// The characters after ASCII that the font of `run` does not map, with their places in its text.
fn unmapped<'a>(run: &Run<'a>) -> impl Iterator<Item = (usize, char)> + use<'a> {
    let charmap = run.2.as_swash().charmap();
    (run.0.char_indices()).filter(move |(_, ch)| !ch.is_ascii() && charmap.map(*ch) == 0)
}

fn covered_code_points(system: &mut FontSystem) -> Vec<u64> {
    let mut covered = vec![0; (char::MAX as usize + 1) / 64];
    let faces: Vec<_> = (system.db().faces())
        .map(|face| (face.id, face.weight))
        .collect();
    for (id, weight) in faces {
        if let Some(font) = system.get_font(id, weight) {
            font.as_swash().charmap().enumerate(|code, glyph| {
                if glyph != 0
                    && let Some(bits) = covered.get_mut(code as usize / 64)
                {
                    *bits |= 1 << (code % 64);
                }
            });
        }
    }
    covered
}

fn is_covered(covered: &[u64], ch: char) -> bool {
    covered[ch as usize / 64] >> (ch as u32 % 64) & 1 != 0
}

fn is_mark(ch: char) -> bool {
    matches!(
        ch.general_category(),
        GeneralCategory::NonspacingMark
            | GeneralCategory::SpacingMark
            | GeneralCategory::EnclosingMark
    )
}

/// Whether the shaper hides or replaces `ch`, or joins it to the character before it, so that a
/// font without `ch` can still give no missing glyph.
fn is_replaced(ch: char) -> bool {
    is_mark(ch)
        || ch.is_whitespace()
        || matches!(
            ch.general_category(),
            GeneralCategory::Format | GeneralCategory::Control
        )
        // The non-breaking hyphen and the Hangul fillers.
        || matches!(ch, '\u{2011}' | '\u{115f}' | '\u{1160}' | '\u{3164}' | '\u{ffa0}')
}

/// Whether every font gives a missing glyph for the first character of `text`. This is `false`
/// when the shaper can use a character of a font instead, and in each case that is not certain.
pub(crate) fn is_missing_in_all(covered: &[u64], text: &str) -> bool {
    let mut chars = text.chars();
    let Some(ch) = chars.next() else {
        return false;
    };
    if is_covered(covered, ch)
        || is_replaced(ch)
        // `unicode-properties` has Unicode 16. Newer characters are `Unassigned`.
        || ch.general_category() == GeneralCategory::Unassigned
        // Symbol fonts show their own glyphs for Latin-1. Right-to-left shapers have presentation
        // forms as a fallback.
        || matches!(ch, '\0'..='\u{ff}' | '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}'
            | '\u{fe70}'..='\u{fefe}' | '\u{10800}'..='\u{10fff}' | '\u{1e800}'..='\u{1efff}')
    {
        return false;
    }
    // The shaper composes the character with a mark after it if the font has the result. It also
    // composes jamos, and can map a variation sequence in a font that does not map the base alone.
    for next in chars {
        if matches!(
            next,
            '\u{1160}'..='\u{11ff}' | '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}'
        ) || next.general_category() == GeneralCategory::Unassigned
        {
            return false;
        }
        if !is_mark(next) {
            break;
        }
        let mut composed = false;
        decompose_canonical(next, |part| {
            let whole = match (ch, part) {
                // The Indic shaper composes this pair, but Unicode does not.
                ('\u{9af}', '\u{9bc}') => Some('\u{9df}'),
                _ => compose(ch, part),
            };
            if whole.is_some_and(|w| is_covered(covered, w)) {
                composed = true;
            }
        });
        if composed {
            return false;
        }
    }
    // The shaper splits a character into a first part and one mark or jamo, then splits the first
    // part again, until the font has the parts. Without any of the first parts it cannot.
    let mut parts: SmallVec<[char; 4]> = SmallVec::new();
    match ch {
        // The Thai shaper splits the Thai and Lao AM, but Unicode does not.
        '\u{e33}' => parts.push('\u{e4d}'),
        '\u{eb3}' => parts.push('\u{ecd}'),
        _ => decompose_canonical(ch, |c| parts.push(c)),
    }
    let mut iter = parts.into_iter().peekable();
    let mut first = iter.next().unwrap_or(ch);
    while !is_covered(covered, first) {
        let Some(part) = iter.next() else {
            return true;
        };
        match compose(first, part) {
            Some(whole) => first = whole,
            // Unicode does not compose some pairs. `ch` itself can be such a pair.
            None => return iter.peek().is_none(),
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic_text::{Attrs, AttrsList, Family, Shaping, Weight, fontdb};

    const INTER: &str = "../tokens/fonts/inter/Inter-VariableFont_slnt,wght.ttf";
    const MONO: &str = "../tokens/fonts/ibm-plex-mono/IBMPlexMono-Regular.ttf";
    const SERIF: &str =
        "../../frontend/component/src/fonts/source-serif-4/SourceSerif4-VariableFont_opsz,wght.ttf";
    const HEBREW: &str = "../tokens/fonts/noto/NotoSansHebrew-Regular.ttf";
    const DEVANAGARI: &str = "../../frontend/component/src/fonts/kalam/Kalam-Regular.ttf";

    fn load(system: &mut FontSystem, path: &str) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
        system.db_mut().load_font_file(path).unwrap();
    }

    #[test]
    fn exact_lines_match_the_full_font_system() {
        let texts = [
            // The text, and whether the reduced system shapes it exactly without and with the
            // Devanagari font.
            ("中文和 English 混排，标点。", Some((true, true))),
            ("ภาษาไทย", Some((true, true))),
            ("한국어 텍스트", Some((true, true))),
            // Characters that a shaper can split or compose: voiced kana, AM, and nukta letters,
            // each as one character and as its parts.
            ("がんばって、ジュースを", Some((true, true))),
            ("か\u{3099}ハ\u{309a}", Some((true, true))),
            ("สำหรับ ทำน้ำ", Some((true, true))),
            ("ำ ຳ", Some((true, true))),
            ("\u{95c}\u{95b}", Some((true, false))),
            ("\u{921}\u{93c}\u{91c}\u{93c}", Some((true, false))),
            ("हिन्दी में लिखें", Some((true, false))),
            ("中文 हिन्दी", Some((true, false))),
            // No character is missing in all fonts, or another font shows one.
            ("English é", Some((false, false))),
            ("中文 שלום", Some((false, false))),
            // U+2E56 is in Unicode 16. Unicode 17 characters stay on the full path.
            ("\u{2e56}中", Some((true, true))),
            ("\u{323b0}中", Some((false, false))),
            ("中\u{1acf}", Some((false, false))),
            // Variation selectors stay on the full font system.
            ("中\u{fe00}", Some((false, false))),
            ("中\u{e0100}", Some((false, false))),
            // The shaper composes, replaces, or hides these, so only the glyphs count.
            ("中\u{2011}文", None),
            ("中\u{200d}文", None),
            ("\u{1112}\u{1161}\u{11ab}", None),
            // Right-to-left spans with missing glyphs stay on the full font system.
            ("\u{202e}中\u{29f5}", Some((false, false))),
            ("中\u{301}", None),
        ];
        let mut full = FontSystem::new_with_locale_and_db("en-US".into(), fontdb::Database::new());
        for path in [INTER, MONO, SERIF, HEBREW] {
            load(&mut full, path);
        }
        let covered = covered_code_points(&mut full);
        assert!(!is_missing_in_all(&covered, "中\u{1acf}"));
        assert!(!is_missing_in_all(&covered, "中\u{fe00}"));
        assert!(!is_missing_in_all(&covered, "中\u{e0100}"));
        let mut reduced = ReducedShaper::default();
        let borrowed = [
            ("A中b", Some((false, false))),
            ("e\u{331}中", Some((false, false))),
        ];
        let cases = [
            (["Inter", "IBM Plex Mono"], &texts[..]),
            (["Noto Sans Hebrew", "IBM Plex Mono"], &borrowed[..1]),
            (["IBM Plex Mono", "Source Serif 4"], &borrowed[1..]),
        ];
        for with_devanagari in [false, true] {
            if with_devanagari {
                load(&mut full, DEVANAGARI);
                reduced.clear();
            }
            for (names, texts) in cases {
                let families = names.map(SharedString::from);
                let fonts = names.map(|name| {
                    let query = fontdb::Query {
                        families: &[Family::Name(name)],
                        ..Default::default()
                    };
                    let id = full.db().query(&query).unwrap();
                    full.get_font(id, Weight::NORMAL).unwrap()
                });
                for &(text, expected) in texts {
                    let middle = text.char_indices().nth(1).unwrap().0;
                    for split in [text.len(), middle] {
                        let mut attrs = AttrsList::new(&Attrs::new());
                        let mut runs = Vec::new();
                        for (range, i) in [(0..split, 0), (split..text.len(), 1)] {
                            if !range.is_empty() {
                                runs.push((&text[range.clone()], &families[i], &*fonts[i]));
                                attrs.add_span(range, &Attrs::new().family(Family::Name(names[i])));
                            }
                        }
                        let shape = |system: &mut FontSystem| {
                            ShapeLine::new(system, text, &attrs, Shaping::Advanced, 4)
                        };
                        let line = reduced.font_system(&mut full, &runs).map(shape);
                        let line = line.filter(|line| reduced.is_exact(line, text, &runs));
                        if let Some((without, with)) = expected {
                            let exact = if with_devanagari { with } else { without };
                            assert_eq!(line.is_some(), exact, "{text}, split at {split}");
                        }
                        if let Some(line) = line {
                            let all = shape(&mut full);
                            assert_eq!(format!("{line:?}"), format!("{all:?}"), "{text}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn systems_cache_stays_within_limit() {
        let mut full = FontSystem::new_with_locale_and_db("en-US".into(), fontdb::Database::new());
        for path in [INTER, MONO, SERIF, HEBREW] {
            load(&mut full, path);
        }
        let query = fontdb::Query {
            families: &[Family::Name("Inter")],
            ..Default::default()
        };
        let id = full.db().query(&query).unwrap();
        let font = full.get_font(id, Weight::NORMAL).unwrap();
        let mut reduced = ReducedShaper::default();
        let families: Vec<SharedString> = (0..=MAX_SYSTEMS)
            .map(|i| SharedString::from(format!("Family-{i}")))
            .collect();
        for family in &families[..MAX_SYSTEMS] {
            let runs = [("中文", family, &*font)];
            assert!(reduced.font_system(&mut full, &runs).is_some());
        }
        assert_eq!(reduced.systems.len(), MAX_SYSTEMS);
        // Existing family sets still hit the cache when full.
        assert!(
            reduced
                .font_system(&mut full, &[("中文", &families[0], &*font)])
                .is_some()
        );
        // A new family set above the limit falls back to the full font system.
        assert!(
            reduced
                .font_system(&mut full, &[("中文", &families[MAX_SYSTEMS], &*font)])
                .is_none()
        );
        assert_eq!(reduced.systems.len(), MAX_SYSTEMS);
    }
}
