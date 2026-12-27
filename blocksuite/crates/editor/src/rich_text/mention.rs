//! Inline `@mention` parsing, resolution labels, and visual styling matching
//! BlockSuite `0.27.5` `affine-mention.ts` / `inline-spec.ts`.

use ui::Hsla;
use y_octo::{Any, TextAttributes};

use crate::directory::MentionUserState;
use crate::i18n::{Key, Locale};
use crate::theme::PlaygroundTheme;

use super::RichParagraphStyle;

/// Parsed `attributes.mention` payload on a 1 UTF-16 code unit inline embed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineMention {
    pub member: String,
    pub notification: Option<String>,
}

/// Visual state of a rendered `@mention` chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MentionVisualState {
    Default,
    Removed,
    Unknown,
    Loading,
}

/// Parse `attributes.mention` when `member` is a non-empty string.
pub(crate) fn parse_mention_attr(attrs: &TextAttributes) -> Option<InlineMention> {
    let Any::Object(obj) = attrs.get("mention")? else {
        return None;
    };
    let Any::String(member) = obj.get("member")? else {
        return None;
    };
    if member.is_empty() {
        return None;
    }
    let notification = match obj.get("notification") {
        Some(Any::String(s)) => Some(s.clone()),
        _ => None,
    };
    Some(InlineMention {
        member: member.clone(),
        notification,
    })
}

/// Format the display label (`@Name`, `@Inactive Member`, `@Unknown Member`, `@loading...`)
/// and visual state for a resolved [`MentionUserState`].
pub(crate) fn mention_label(
    state: &MentionUserState,
    locale: Locale,
) -> (String, MentionVisualState) {
    match state {
        MentionUserState::Found { name } => {
            let cleaned = name.replace(['\r', '\n'], " ");
            let trimmed = cleaned.trim();
            let text = if trimmed.is_empty() {
                Key::EditorMentionUnknown.t(locale)
            } else {
                trimmed
            };
            (format!("@{text}"), MentionVisualState::Default)
        }
        MentionUserState::Removed => (
            format!("@{}", Key::EditorMentionInactiveMember.t(locale)),
            MentionVisualState::Removed,
        ),
        MentionUserState::Unknown => (
            format!("@{}", Key::EditorMentionUnknownMember.t(locale)),
            MentionVisualState::Unknown,
        ),
        MentionUserState::Loading => (
            format!("@{}", Key::EditorMentionLoading.t(locale)),
            MentionVisualState::Loading,
        ),
    }
}

/// Foreground color for each `@mention` visual state (`affine-mention.ts`).
pub(crate) fn mention_text_color(style: &RichParagraphStyle, state: MentionVisualState) -> Hsla {
    match state {
        MentionVisualState::Default => style
            .theme
            .css_var("--affine-v2-text-primary")
            .unwrap_or(style.text_color),
        MentionVisualState::Removed | MentionVisualState::Unknown => style
            .theme
            .css_var("--affine-v2-text-disable")
            .unwrap_or(style.icon_color),
        MentionVisualState::Loading => style
            .theme
            .css_var("--affine-v2-text-placeholder")
            .unwrap_or(style.icon_color),
    }
}

/// Optional pill background color for `@mention` (`Loading` always uses skeleton fill;
/// other states are transparent at rest and use `--affine-hover-color` when hovered or selected).
pub(crate) fn mention_bg_color(
    theme: PlaygroundTheme,
    state: MentionVisualState,
    active: bool,
) -> Option<Hsla> {
    match state {
        MentionVisualState::Loading => theme.css_var("--affine-v2-skeleton-skeleton"),
        MentionVisualState::Default | MentionVisualState::Removed | MentionVisualState::Unknown => {
            if active {
                theme.css_var("--affine-hover-color")
            } else {
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Locale;
    use crate::rich_text::{
        DecorationKind, ReferenceResolution, RichParagraph, RichParagraphStyle,
    };
    use crate::theme::PlaygroundTheme;
    use std::collections::BTreeMap;
    use y_octo::{Any, TextDeltaOp, TextInsert};

    fn mention_attrs(member: &str, notification: Option<&str>) -> BTreeMap<String, Any> {
        let mut entries = vec![("member".to_string(), Any::String(member.to_string()))];
        if let Some(n) = notification {
            entries.push(("notification".to_string(), Any::String(n.to_string())));
        }
        let mut attrs = BTreeMap::new();
        attrs.insert(
            "mention".to_string(),
            Any::Object(Box::new(entries.into_iter().collect())),
        );
        attrs
    }

    fn mention_op(member: &str, notification: Option<&str>) -> TextDeltaOp {
        TextDeltaOp::Insert {
            insert: TextInsert::Text(" ".to_string()),
            format: Some(mention_attrs(member, notification)),
        }
    }

    #[test]
    fn parse_mention_attr_validates_member_and_preserves_notification() {
        let parsed =
            parse_mention_attr(&mention_attrs("member-lin", Some("notif-42"))).expect("valid");
        assert_eq!(parsed.member, "member-lin");
        assert_eq!(parsed.notification.as_deref(), Some("notif-42"));

        assert!(parse_mention_attr(&mention_attrs("", None)).is_none());
        let mut null_attrs = BTreeMap::new();
        null_attrs.insert("mention".to_string(), Any::Null);
        assert!(parse_mention_attr(&null_attrs).is_none());
    }

    #[test]
    fn mention_labels_and_colors_match_js_four_states() {
        assert_eq!(
            mention_label(
                &MentionUserState::Found {
                    name: "Lin Chen".into()
                },
                Locale::En
            ),
            ("@Lin Chen".into(), MentionVisualState::Default)
        );
        assert_eq!(
            mention_label(&MentionUserState::Found { name: "   ".into() }, Locale::En),
            ("@Unknown".into(), MentionVisualState::Default)
        );
        assert_eq!(
            mention_label(
                &MentionUserState::Found {
                    name: "Alex\nRivera\r".into()
                },
                Locale::En
            ),
            ("@Alex Rivera".into(), MentionVisualState::Default)
        );
        assert_eq!(
            mention_label(&MentionUserState::Removed, Locale::En),
            ("@Inactive Member".into(), MentionVisualState::Removed)
        );
        assert_eq!(
            mention_label(&MentionUserState::Unknown, Locale::En),
            ("@Unknown Member".into(), MentionVisualState::Unknown)
        );
        assert_eq!(
            mention_label(&MentionUserState::Loading, Locale::En),
            ("@loading...".into(), MentionVisualState::Loading)
        );

        let theme = PlaygroundTheme::Light;
        let style = RichParagraphStyle::from_theme(ui_tokens::ThemeMode::Light);
        assert!(mention_bg_color(theme, MentionVisualState::Default, false).is_none());
        assert!(mention_bg_color(theme, MentionVisualState::Removed, false).is_none());
        assert!(mention_bg_color(theme, MentionVisualState::Unknown, false).is_none());
        assert!(mention_bg_color(theme, MentionVisualState::Loading, false).is_some());

        let hover = theme.css_var("--affine-hover-color");
        assert_eq!(
            mention_bg_color(theme, MentionVisualState::Default, true),
            hover
        );
        assert_eq!(
            mention_bg_color(theme, MentionVisualState::Removed, true),
            hover
        );
        assert_eq!(
            mention_bg_color(theme, MentionVisualState::Unknown, true),
            hover
        );

        assert_eq!(
            Some(mention_text_color(&style, MentionVisualState::Default)),
            theme.css_var("--affine-v2-text-primary")
        );
        assert_eq!(
            Some(mention_text_color(&style, MentionVisualState::Removed)),
            theme.css_var("--affine-v2-text-disable")
        );
        assert_eq!(
            Some(mention_text_color(&style, MentionVisualState::Unknown)),
            theme.css_var("--affine-v2-text-disable")
        );
        assert_eq!(
            Some(mention_text_color(&style, MentionVisualState::Loading)),
            theme.css_var("--affine-v2-text-placeholder")
        );
    }

    #[test]
    fn rich_paragraph_renders_four_mention_states_without_icon_or_strikethrough() {
        let delta = vec![
            TextDeltaOp::Insert {
                insert: TextInsert::Text("Hi ".to_string()),
                format: None,
            },
            mention_op("member-lin", Some("notif-1")),
            TextDeltaOp::Insert {
                insert: TextInsert::Text(" ".to_string()),
                format: None,
            },
            mention_op("member-gone", None),
            TextDeltaOp::Insert {
                insert: TextInsert::Text(" ".to_string()),
                format: None,
            },
            mention_op("member-missing", None),
            TextDeltaOp::Insert {
                insert: TextInsert::Text(" ".to_string()),
                format: None,
            },
            mention_op("member-wait", None),
        ];

        let prepared = RichParagraph::prepare_from_delta(
            &delta,
            Locale::En,
            |_| ReferenceResolution::Unknown,
            |uid| match uid {
                "member-lin" => MentionUserState::Found {
                    name: "Lin Chen".into(),
                },
                "member-gone" => MentionUserState::Removed,
                "member-wait" => MentionUserState::Loading,
                _ => MentionUserState::Unknown,
            },
        )
        .expect("prepare_from_delta");

        assert_eq!(
            prepared.view().display_text(),
            "Hi @Lin Chen @Inactive Member @Unknown Member @loading..."
        );
        for span in prepared.view().spans {
            if span.marks.mention.is_some() {
                assert!(!span.marks.strike);
            }
        }
        let lin_span = prepared
            .view()
            .spans
            .iter()
            .find(|sp| {
                sp.marks
                    .mention
                    .as_ref()
                    .is_some_and(|m| m.member == "member-lin")
            })
            .expect("lin mention span");
        assert_eq!(
            lin_span
                .marks
                .mention
                .as_ref()
                .unwrap()
                .notification
                .as_deref(),
            Some("notif-1")
        );
        let _ = DecorationKind::MentionChip(
            lin_span.marks.mention.as_deref().unwrap().clone(),
            MentionVisualState::Default,
        );
    }

    #[test]
    fn clipboard_single_source_double_space_non_space_empty_para_and_embed() {
        use crate::clipboard::markdown::slice_to_markdown_with_mentions;
        use crate::clipboard::{Slice, SliceBlock};
        use crate::directory::MentionUserState;
        use serde_json::json;

        let resolver = |uid: &str| match uid {
            "u-lin" => MentionUserState::Found {
                name: "Lin Chen".into(),
            },
            _ => MentionUserState::Unknown,
        };

        let make_block = |id: &str, delta: serde_json::Value| {
            let mut props = BTreeMap::new();
            props.insert(
                "text".into(),
                json!({
                    "$blocksuite:internal:text$": true,
                    "delta": delta
                }),
            );
            SliceBlock {
                kind: "block".into(),
                id: id.into(),
                flavour: "affine:paragraph".into(),
                version: Some(1),
                props,
                children: Vec::new(),
            }
        };

        // Merged double-space "  " with mention attr expands to two mentions in both plain & md;
        // non-space "x" with mention attr is NOT replaced; Embed preserves U+FFFC; empty para kept.
        let b1 = make_block(
            "b1",
            json!([
                { "insert": "  ", "attributes": { "mention": { "member": "u-lin" } } },
                { "insert": "x", "attributes": { "mention": { "member": "u-lin" } } },
                { "insert": { "image": "blob-1" } }
            ]),
        );
        let b_empty = make_block("b2", json!([]));
        let b3 = make_block("b3", json!([{ "insert": "B" }]));

        let slice = Slice {
            kind: "slice".into(),
            content: vec![b1, b_empty, b3],
            workspace_id: "ws-test".into(),
            page_id: "doc-test".into(),
        };

        let plain = slice.plain_with_mentions(&resolver, Locale::En);
        assert_eq!(plain, "@Lin Chen@Lin Chenx\u{fffc}\n\nB");

        let md = slice_to_markdown_with_mentions(&slice, &|_| None, &resolver, Locale::En);
        assert!(
            md.contains("@Lin Chen@Lin Chenx"),
            "double-space mention parity & non-space guard failed: {md}"
        );
    }
}
