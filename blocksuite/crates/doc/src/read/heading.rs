use y_octo::{Any, SessionReadValue};

use crate::schema::{ListType, ParagraphType};

use super::{BlockContent, BlockNode, TextAlign};

impl BlockNode {
    /// Heading level (`1..=6`) when this block is an `affine:paragraph` heading (`H1`–`H6`).
    pub fn heading_level(&self) -> Option<u8> {
        match &self.content {
            BlockContent::Paragraph { kind, .. } => kind.heading_level(),
            _ => None,
        }
    }
}

/// Child index immediately after `parent.children[slot]`, skipping any siblings hidden under
/// `parent.children[slot]` when it is a collapsed heading (`H1`–`H6` with `collapsed == true`).
pub fn slot_after_collapsed_heading(parent: &BlockNode, slot: usize) -> usize {
    let mut index = slot + 1;
    let Some(node) = parent.children.get(slot) else {
        return index;
    };
    let BlockContent::Paragraph {
        kind,
        collapsed: true,
        ..
    } = &node.content
    else {
        return index;
    };
    let Some(level) = kind.heading_level() else {
        return index;
    };
    while let Some(sib) = parent.children.get(index) {
        if sib.heading_level().is_some_and(|next| next <= level) {
            break;
        }
        index += 1;
    }
    index
}

pub(super) fn parse_paragraph_type(value: Option<&str>) -> ParagraphType {
    match value {
        Some("h1") => ParagraphType::H1,
        Some("h2") => ParagraphType::H2,
        Some("h3") => ParagraphType::H3,
        Some("h4") => ParagraphType::H4,
        Some("h5") => ParagraphType::H5,
        Some("h6") => ParagraphType::H6,
        Some("quote") => ParagraphType::Quote,
        _ => ParagraphType::Text,
    }
}

pub(super) fn parse_list_type(value: Option<&str>) -> ListType {
    match value {
        Some("numbered") => ListType::Numbered,
        Some("todo") => ListType::Todo,
        Some("toggle") => ListType::Toggle,
        _ => ListType::Bulleted,
    }
}

pub(super) fn any_as_f64(any: &Any) -> Option<f64> {
    match any {
        Any::Integer(value) => Some(f64::from(*value)),
        Any::BigInt64(value) => Some(*value as f64),
        Any::Float32(value) => Some(f64::from(value.0)),
        Any::Float64(value) => Some(value.0),
        _ => None,
    }
}

pub(super) fn str_ref(value: Option<&SessionReadValue>) -> Option<&str> {
    match value {
        Some(SessionReadValue::Any(Any::String(s))) => Some(s.as_str()),
        _ => None,
    }
}

pub(super) fn string(value: Option<&SessionReadValue>) -> Option<String> {
    match value {
        Some(SessionReadValue::Any(Any::String(s))) => Some(s.clone()),
        _ => None,
    }
}

pub(super) fn text_align(value: Option<&SessionReadValue>) -> Option<TextAlign> {
    str_ref(value).and_then(TextAlign::parse)
}

pub(super) fn boolean(value: Option<&SessionReadValue>) -> bool {
    matches!(value, Some(SessionReadValue::Any(Any::True)))
}

pub(super) fn number(value: Option<&SessionReadValue>) -> Option<f64> {
    match value {
        Some(SessionReadValue::Any(any)) => any_as_f64(any).filter(|v| v.is_finite()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use y_octo::{Any, SessionReadValue};

    use super::*;

    #[test]
    fn borrowed_string_parsers_cover_valid_invalid_and_non_string_values() {
        let s = |v: &str| SessionReadValue::Any(Any::String(v.into()));
        assert_eq!(str_ref(None), None);
        assert_eq!(str_ref(Some(&SessionReadValue::Any(Any::Null))), None);
        assert_eq!(str_ref(Some(&SessionReadValue::Any(Any::True))), None);
        assert_eq!(
            str_ref(Some(&SessionReadValue::Any(Any::Integer(42)))),
            None
        );
        let sample = s("h2");
        assert_eq!(str_ref(Some(&sample)), Some("h2"));

        for (raw, expected) in [
            (None, ParagraphType::Text),
            (Some("text"), ParagraphType::Text),
            (Some("h1"), ParagraphType::H1),
            (Some("h2"), ParagraphType::H2),
            (Some("h3"), ParagraphType::H3),
            (Some("h4"), ParagraphType::H4),
            (Some("h5"), ParagraphType::H5),
            (Some("h6"), ParagraphType::H6),
            (Some("quote"), ParagraphType::Quote),
            (Some("unknown"), ParagraphType::Text),
        ] {
            let val = raw.map(&s);
            assert_eq!(parse_paragraph_type(str_ref(val.as_ref())), expected);
        }

        for (raw, expected) in [
            (None, ListType::Bulleted),
            (Some("bulleted"), ListType::Bulleted),
            (Some("numbered"), ListType::Numbered),
            (Some("todo"), ListType::Todo),
            (Some("toggle"), ListType::Toggle),
            (Some("unknown"), ListType::Bulleted),
        ] {
            let val = raw.map(&s);
            assert_eq!(parse_list_type(str_ref(val.as_ref())), expected);
        }

        for (val, expected) in [
            (None, None),
            (Some(SessionReadValue::Any(Any::Integer(1))), None),
            (Some(s("left")), Some(TextAlign::Left)),
            (Some(s("center")), Some(TextAlign::Center)),
            (Some(s("right")), Some(TextAlign::Right)),
            (Some(s("justify")), None),
        ] {
            assert_eq!(text_align(val.as_ref()), expected);
        }
    }
}
