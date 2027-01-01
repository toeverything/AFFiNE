use y_octo::{TextDeltaOp, TextInsert};

use super::{Slice, SliceBlock, compat_bs_slice_clipboard, markdown};

impl SliceBlock {
    pub(super) fn clipboard_plain(&self) -> String {
        self.delta()
            .into_iter()
            .filter_map(|op| match op {
                TextDeltaOp::Insert {
                    insert: TextInsert::Text(s),
                    format,
                } => {
                    if let Some(attrs) = format.as_ref()
                        && let Some(y_octo::Any::String(tex)) = attrs.get("latex")
                        && s.trim().is_empty()
                    {
                        return Some(tex.clone());
                    }
                    Some(s.replace('\u{fffc}', ""))
                }
                TextDeltaOp::Insert { format, .. } => {
                    format.as_ref().and_then(|attrs| match attrs.get("latex") {
                        Some(y_octo::Any::String(tex)) => Some(tex.clone()),
                        _ => None,
                    })
                }
                _ => None,
            })
            .collect()
    }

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
                    } else if let Some(attrs) = format.as_ref()
                        && let Some(y_octo::Any::String(tex)) = attrs.get("latex")
                        && s.trim().is_empty()
                    {
                        out.push_str(tex);
                    } else {
                        out.push_str(&s.replace('\u{fffc}', ""));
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
    pub(super) fn clipboard_plain(&self) -> String {
        self.content
            .iter()
            .flat_map(SliceBlock::walk)
            .map(SliceBlock::clipboard_plain)
            .collect::<Vec<_>>()
            .join("\n")
    }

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
    let plain = slice
        .plain_with_mentions(resolve_mention, locale)
        .replace('\u{fffc}', "");
    let md = markdown::slice_to_markdown_with_mentions(slice, &|_| None, resolve_mention, locale);
    #[cfg(target_family = "wasm")]
    super::browser::write_with_text(slice, &envelope, &plain, &md);
    #[cfg(not(target_family = "wasm"))]
    _cx.write_to_clipboard(compat_bs_slice_clipboard::item_with_text(
        slice, &envelope, plain, md,
    ));
    skipped
}
