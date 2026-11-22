use y_octo::{TextDeltaOp, TextInsert};

use super::{Slice, SliceBlock, compat_bs_slice_clipboard, markdown};

impl SliceBlock {
    pub fn plain_with_mentions(
        &self,
        resolve_mention: &dyn Fn(&str) -> crate::directory::MentionUserState,
        locale: crate::i18n::Locale,
    ) -> String {
        let mut out = String::new();
        for op in self.delta() {
            match op {
                TextDeltaOp::Insert {
                    insert: TextInsert::Text(s),
                    format,
                } => {
                    if !s.is_empty()
                        && s.bytes().all(|b| b == b' ')
                        && let Some(attrs) = format.as_ref()
                        && let Some(mention) = crate::rich_text::mention::parse_mention_attr(attrs)
                    {
                        let (label, _) = crate::rich_text::mention::mention_label(
                            &resolve_mention(&mention.member),
                            locale,
                        );
                        for _ in s.bytes() {
                            out.push_str(&label);
                        }
                    } else {
                        out.push_str(&s);
                    }
                }
                TextDeltaOp::Insert { .. } => out.push('\u{fffc}'),
                _ => {}
            }
        }
        out
    }
}

impl Slice {
    pub fn plain_with_mentions(
        &self,
        resolve_mention: &dyn Fn(&str) -> crate::directory::MentionUserState,
        locale: crate::i18n::Locale,
    ) -> String {
        self.content
            .iter()
            .flat_map(SliceBlock::walk)
            .map(|block| block.plain_with_mentions(resolve_mention, locale))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

pub fn write_slice_with_blobs_and_mentions<'a>(
    slice: &Slice,
    mut lookup: impl Fn(&str) -> Option<&'a [u8]>,
    resolve_mention: &dyn Fn(&str) -> crate::directory::MentionUserState,
    locale: crate::i18n::Locale,
    _cx: &mut ui::App,
) -> usize {
    let (envelope, skipped) = compat_bs_slice_clipboard::envelope(slice, &mut lookup);
    let plain = slice.plain_with_mentions(resolve_mention, locale);
    let md = markdown::slice_to_markdown_with_mentions(slice, &|_| None, resolve_mention, locale);
    #[cfg(target_family = "wasm")]
    super::browser::write_with_text(slice, &envelope, &plain, &md);
    #[cfg(not(target_family = "wasm"))]
    _cx.write_to_clipboard(compat_bs_slice_clipboard::item_with_text(
        slice, &envelope, plain, md,
    ));
    skipped
}
