use std::{
    hash::{BuildHasher, Hash, Hasher},
    sync::{Arc, OnceLock},
};

use blocksuite_playground_doc::read::TextAlign as BlockAlign;
use ui::{Hsla, TextAlign};

use crate::{
    block_flow::TextSpec,
    rich_text::{LaidOutRichParagraph, RichParagraphStyle},
    theme::PlaygroundTheme,
};

const SEEN_SLOTS: usize = 512;
const INDEX_SLOTS: usize = 512;
pub(in crate::block_flow) const MAX_PLAIN_CACHE_ENTRIES: usize = 256;

fn plain_cache_hash_state() -> &'static ahash::RandomState {
    static STATE: OnceLock<ahash::RandomState> = OnceLock::new();
    STATE.get_or_init(|| {
        let mut bytes = [0u8; 32];
        if getrandom::fill(&mut bytes).is_ok() {
            let mut k = [0u64; 4];
            for (dst, chunk) in k.iter_mut().zip(bytes.chunks_exact(8)) {
                *dst = u64::from_ne_bytes([
                    chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
                ]);
            }
            ahash::RandomState::with_seeds(k[0], k[1], k[2], k[3])
        } else {
            let fallback = std::collections::hash_map::RandomState::new();
            ahash::RandomState::with_seeds(
                fallback.hash_one(0u64),
                fallback.hash_one(1u64),
                fallback.hash_one(2u64),
                fallback.hash_one(3u64),
            )
        }
    })
}

#[inline]
fn text_align_tag(align: TextAlign) -> u8 {
    match align {
        TextAlign::Left => 0,
        TextAlign::Center => 1,
        TextAlign::Right => 2,
    }
}

#[inline]
fn block_to_text_align(align: BlockAlign) -> TextAlign {
    match align {
        BlockAlign::Left => TextAlign::Left,
        BlockAlign::Center => TextAlign::Center,
        BlockAlign::Right => TextAlign::Right,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(in crate::block_flow) struct HslaBits(u32, u32, u32, u32);

impl HslaBits {
    #[inline]
    pub(in crate::block_flow) fn from_hsla(c: Hsla) -> Self {
        Self(c.h.to_bits(), c.s.to_bits(), c.l.to_bits(), c.a.to_bits())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(in crate::block_flow) struct PlainParagraphStyleBits {
    theme: PlaygroundTheme,
    align: (u8, BlockAlign),
    metrics: (u32, u32, bool, u32, Option<u32>, u32),
    colors: (HslaBits, HslaBits, u32, u32),
    env: (u32, u32, (u64, usize), usize),
}

impl PlainParagraphStyleBits {
    #[cfg(test)]
    #[inline]
    pub(in crate::block_flow) fn from_style(
        s: &RichParagraphStyle,
        width: u32,
        block_align: BlockAlign,
        font_cache_key: (u64, usize),
        text_system_ptr: usize,
    ) -> Self {
        Self {
            theme: s.theme,
            align: (text_align_tag(s.align), block_align),
            metrics: (
                s.font_size.to_bits(),
                s.base_weight.0.to_bits(),
                s.base_italic,
                s.line_height.to_bits(),
                s.baseline_offset.map(f32::to_bits),
                s.letter_spacing.to_bits(),
            ),
            colors: (
                HslaBits::from_hsla(s.text_color),
                HslaBits::from_hsla(s.code_border),
                s.code_border_width.to_bits(),
                s.code_radius.to_bits(),
            ),
            env: (s.dpr.to_bits(), width, font_cache_key, text_system_ptr),
        }
    }

    #[inline]
    #[allow(clippy::too_many_arguments)]
    pub(in crate::block_flow) fn from_template_and_spec(
        template: &RichParagraphStyle,
        container_weight: Option<f32>,
        spec: &TextSpec,
        ink: Hsla,
        width: u32,
        block_align: BlockAlign,
        dpr: f32,
        font_cache_key: (u64, usize),
        text_system_ptr: usize,
    ) -> Self {
        let base_weight = match container_weight {
            Some(weight) if spec.font_weight <= 400.0 => weight,
            _ => spec.font_weight,
        };
        Self {
            theme: template.theme,
            align: (
                text_align_tag(block_to_text_align(block_align)),
                block_align,
            ),
            metrics: (
                spec.font_size.to_bits(),
                base_weight.to_bits(),
                template.base_italic,
                spec.line_height.to_bits(),
                Some(spec.baseline.to_bits()),
                spec.letter_spacing.to_bits(),
            ),
            colors: (
                HslaBits::from_hsla(ink),
                HslaBits::from_hsla(template.code_border),
                template.code_border_width.to_bits(),
                template.code_radius.to_bits(),
            ),
            env: (dpr.to_bits(), width, font_cache_key, text_system_ptr),
        }
    }
}

#[inline]
fn compute_fingerprint(plain: &str, font_family: &str, bits: &PlainParagraphStyleBits) -> u64 {
    let mut hasher = plain_cache_hash_state().build_hasher();
    plain.hash(&mut hasher);
    font_family.hash(&mut hasher);
    bits.hash(&mut hasher);
    let raw = hasher.finish();
    if raw == 0 { 1 } else { raw }
}

struct PlainParagraphEntry {
    fingerprint: u64,
    text: ui::SharedString,
    font_family: ui::SharedString,
    bits: PlainParagraphStyleBits,
    plain_utf16_len: usize,
    layout: Arc<LaidOutRichParagraph>,
}

impl PlainParagraphEntry {
    #[inline]
    fn matches(
        &self,
        fingerprint: u64,
        plain: &str,
        font_family: &ui::SharedString,
        bits: PlainParagraphStyleBits,
    ) -> bool {
        self.fingerprint == fingerprint
            && self.bits == bits
            && self.text.as_str() == plain
            && (std::ptr::eq(self.font_family.as_str(), font_family.as_str())
                || self.font_family == *font_family)
    }
}

pub(in crate::block_flow) enum PlainCacheLookup {
    Hit {
        layout: Arc<LaidOutRichParagraph>,
        shared_plain: ui::SharedString,
        plain_utf16_len: usize,
    },
    Miss {
        admit: bool,
        fingerprint: u64,
    },
}

pub(in crate::block_flow) struct PlainParagraphCache {
    seen: [u64; SEEN_SLOTS],
    index: [u16; INDEX_SLOTS],
    entries: Vec<PlainParagraphEntry>,
}

impl PlainParagraphCache {
    pub(in crate::block_flow) fn new() -> Self {
        Self {
            seen: [0; SEEN_SLOTS],
            index: [0; INDEX_SLOTS],
            entries: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(in crate::block_flow) fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub(in crate::block_flow) fn lookup_or_mark_seen(
        &mut self,
        plain: &str,
        font_family: &ui::SharedString,
        bits: PlainParagraphStyleBits,
    ) -> PlainCacheLookup {
        let fingerprint = compute_fingerprint(plain, font_family.as_str(), &bits);
        if !self.entries.is_empty() {
            let mask = INDEX_SLOTS - 1;
            let mut slot_idx = (fingerprint as usize) & mask;
            for _ in 0..INDEX_SLOTS {
                let raw = self.index[slot_idx];
                if raw == 0 {
                    break;
                }
                let entry_idx = usize::from(raw - 1);
                if let Some(entry) = self.entries.get(entry_idx)
                    && entry.matches(fingerprint, plain, font_family, bits)
                {
                    return PlainCacheLookup::Hit {
                        layout: Arc::clone(&entry.layout),
                        shared_plain: entry.text.clone(),
                        plain_utf16_len: entry.plain_utf16_len,
                    };
                }
                slot_idx = (slot_idx + 1) & mask;
            }
        }
        if self.entries.len() >= MAX_PLAIN_CACHE_ENTRIES {
            return PlainCacheLookup::Miss {
                admit: false,
                fingerprint,
            };
        }
        let seen_slot = &mut self.seen[(fingerprint as usize) & (SEEN_SLOTS - 1)];
        if *seen_slot == fingerprint {
            PlainCacheLookup::Miss {
                admit: true,
                fingerprint,
            }
        } else {
            *seen_slot = fingerprint;
            PlainCacheLookup::Miss {
                admit: false,
                fingerprint,
            }
        }
    }

    #[inline]
    pub(in crate::block_flow) fn store(
        &mut self,
        fingerprint: u64,
        text: ui::SharedString,
        font_family: ui::SharedString,
        bits: PlainParagraphStyleBits,
        plain_utf16_len: usize,
        layout: Arc<LaidOutRichParagraph>,
    ) {
        if self.entries.len() >= MAX_PLAIN_CACHE_ENTRIES {
            return;
        }
        let mask = INDEX_SLOTS - 1;
        let mut slot_idx = (fingerprint as usize) & mask;
        for _ in 0..INDEX_SLOTS {
            let raw = self.index[slot_idx];
            if raw == 0 {
                let Some(encoded) = u16::try_from(self.entries.len() + 1).ok() else {
                    return;
                };
                self.entries.push(PlainParagraphEntry {
                    fingerprint,
                    text,
                    font_family,
                    bits,
                    plain_utf16_len,
                    layout,
                });
                self.index[slot_idx] = encoded;
                return;
            }
            let entry_idx = usize::from(raw - 1);
            if let Some(entry) = self.entries.get_mut(entry_idx)
                && entry.matches(fingerprint, text.as_str(), &font_family, bits)
            {
                entry.text = text;
                entry.plain_utf16_len = plain_utf16_len;
                entry.layout = layout;
                return;
            }
            slot_idx = (slot_idx + 1) & mask;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use blocksuite_playground_doc::read::TextAlign as BlockAlign;
    use ui::{
        AppContext as _, Application, Bounds, HeadlessPlatform, SharedString, WindowBounds,
        WindowOptions, point, px, size,
    };

    use super::{
        INDEX_SLOTS, MAX_PLAIN_CACHE_ENTRIES, PlainCacheLookup, PlainParagraphCache,
        PlainParagraphStyleBits, SEEN_SLOTS,
    };
    use crate::{
        rich_text::{LaidOutRichParagraph, RichParagraph, RichParagraphStyle},
        theme::register_bundled_fonts,
    };

    impl PlainParagraphCache {
        fn lookup_or_mark_seen_with_fp(
            &mut self,
            fingerprint: u64,
            plain: &str,
            font_family: &SharedString,
            bits: PlainParagraphStyleBits,
        ) -> PlainCacheLookup {
            if !self.entries.is_empty() {
                let mask = INDEX_SLOTS - 1;
                let mut slot_idx = (fingerprint as usize) & mask;
                for _ in 0..INDEX_SLOTS {
                    let raw = self.index[slot_idx];
                    if raw == 0 {
                        break;
                    }
                    let entry_idx = usize::from(raw - 1);
                    if let Some(entry) = self.entries.get(entry_idx)
                        && entry.matches(fingerprint, plain, font_family, bits)
                    {
                        return PlainCacheLookup::Hit {
                            layout: Arc::clone(&entry.layout),
                            shared_plain: entry.text.clone(),
                            plain_utf16_len: entry.plain_utf16_len,
                        };
                    }
                    slot_idx = (slot_idx + 1) & mask;
                }
            }
            if self.entries.len() >= MAX_PLAIN_CACHE_ENTRIES {
                return PlainCacheLookup::Miss {
                    admit: false,
                    fingerprint,
                };
            }
            let seen_slot = &mut self.seen[(fingerprint as usize) & (SEEN_SLOTS - 1)];
            if *seen_slot == fingerprint {
                PlainCacheLookup::Miss {
                    admit: true,
                    fingerprint,
                }
            } else {
                *seen_slot = fingerprint;
                PlainCacheLookup::Miss {
                    admit: false,
                    fingerprint,
                }
            }
        }
    }

    #[test]
    fn plain_cache_deterministic_fp_covers_alternating_collisions_wraparound_and_text_equality() {
        let platform = HeadlessPlatform::new(400, 200, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            register_bundled_fonts(cx).expect("fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(400.0), px(200.0)),
                    ))),
                    ..Default::default()
                },
                |window, cx| {
                    let style = RichParagraphStyle::default();
                    let ts = window.text_system();
                    let bits = PlainParagraphStyleBits::from_style(
                        &style,
                        400.0f32.to_bits(),
                        BlockAlign::Left,
                        ts.font_cache_key(),
                        std::ptr::from_ref(ts) as usize,
                    );
                    let family = style.font_family.clone();
                    let make_layout = |text: &str| -> Arc<LaidOutRichParagraph> {
                        let delta = vec![y_octo::TextDeltaOp::Insert {
                            insert: y_octo::TextInsert::Text(text.into()),
                            format: None,
                        }];
                        let para = RichParagraph::from_delta(delta).expect("para");
                        Arc::new(para.layout(ts, &style, 400.0))
                    };

                    // 1. ABC x 3 with distinct seen slots: round 1 seen, round 2 admitted,
                    // round 3 all hit with exact Arc sharing.
                    let mut cache = PlainParagraphCache::new();
                    let items = [
                        (11u64, "alpha", make_layout("alpha")),
                        (22u64, "beta", make_layout("beta")),
                        (33u64, "gamma", make_layout("gamma")),
                    ];
                    for (fp, text, _) in &items {
                        assert!(matches!(
                            cache.lookup_or_mark_seen_with_fp(*fp, text, &family, bits),
                            PlainCacheLookup::Miss { admit: false, .. }
                        ));
                    }
                    assert_eq!(cache.len(), 0);
                    for (fp, text, layout) in &items {
                        assert!(matches!(
                            cache.lookup_or_mark_seen_with_fp(*fp, text, &family, bits),
                            PlainCacheLookup::Miss { admit: true, .. }
                        ));
                        cache.store(
                            *fp,
                            SharedString::from(*text),
                            family.clone(),
                            bits,
                            text.encode_utf16().count(),
                            Arc::clone(layout),
                        );
                    }
                    assert_eq!(cache.len(), 3);
                    for (fp, text, layout) in &items {
                        match cache.lookup_or_mark_seen_with_fp(*fp, text, &family, bits) {
                            PlainCacheLookup::Hit {
                                layout: got,
                                shared_plain,
                                plain_utf16_len,
                            } => {
                                assert!(Arc::ptr_eq(&got, layout));
                                assert_eq!(shared_plain.as_str(), *text);
                                assert_eq!(plain_utf16_len, text.encode_utf16().count());
                            }
                            PlainCacheLookup::Miss { .. } => {
                                panic!("expected hit for {text} in round 3");
                            }
                        }
                    }

                    // 2. ABC x 3 colliding on the same seen slot: each entry overwrites seen[1]
                    // so alternating never falsely admits.
                    let mut collide = PlainParagraphCache::new();
                    let colliding = [
                        (1u64, "c-alpha"),
                        (1u64 + SEEN_SLOTS as u64, "c-beta"),
                        (1u64 + 2 * SEEN_SLOTS as u64, "c-gamma"),
                    ];
                    for _ in 0..3 {
                        for (fp, text) in &colliding {
                            assert!(matches!(
                                collide.lookup_or_mark_seen_with_fp(*fp, text, &family, bits),
                                PlainCacheLookup::Miss { admit: false, .. }
                            ));
                        }
                    }
                    assert_eq!(collide.len(), 0);

                    // 3. Open-addressing wraparound from index slot 511 -> 0.
                    let mut wrap = PlainParagraphCache::new();
                    let fp_last = (INDEX_SLOTS - 1) as u64;
                    let fp_wrap = fp_last + INDEX_SLOTS as u64;
                    let l_last = make_layout("slot-511");
                    let l_wrap = make_layout("slot-wrap-0");
                    wrap.store(
                        fp_last,
                        SharedString::from("slot-511"),
                        family.clone(),
                        bits,
                        8,
                        Arc::clone(&l_last),
                    );
                    wrap.store(
                        fp_wrap,
                        SharedString::from("slot-wrap-0"),
                        family.clone(),
                        bits,
                        11,
                        Arc::clone(&l_wrap),
                    );
                    assert_ne!(wrap.index[INDEX_SLOTS - 1], 0);
                    assert_ne!(wrap.index[0], 0);
                    for (fp, text, want) in [
                        (fp_last, "slot-511", &l_last),
                        (fp_wrap, "slot-wrap-0", &l_wrap),
                    ] {
                        match wrap.lookup_or_mark_seen_with_fp(fp, text, &family, bits) {
                            PlainCacheLookup::Hit { layout, .. } => {
                                assert!(Arc::ptr_eq(&layout, want));
                            }
                            PlainCacheLookup::Miss { .. } => {
                                panic!("expected wraparound hit for {text}");
                            }
                        }
                    }

                    // 4. Identical 64-bit fingerprint with different full text must never collide.
                    assert!(matches!(
                        wrap.lookup_or_mark_seen_with_fp(fp_last, "other-text", &family, bits),
                        PlainCacheLookup::Miss { .. }
                    ));

                    cx.new(|_| ui::Empty)
                },
            )
            .expect("open headless window");
        });
        drop(app);
    }
}
