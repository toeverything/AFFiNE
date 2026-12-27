use blocksuite_playground_doc::{
    DocResult,
    read::{BlockContent, RichText},
    schema::{BlockSpec, ListType, ParagraphType},
    session::{SelectionSnapshot, insertion_marks_at},
};
use ui::{Context, Window};
use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

use super::*;
use crate::rich_text::TextBiIndex;

pub(super) fn markdown_block(input: &str) -> Option<BlockSpec> {
    let trimmed = input.strip_suffix([' ', '\n'])?;
    let spec = match trimmed {
        "#" => ParagraphType::H1,
        "##" => ParagraphType::H2,
        "###" => ParagraphType::H3,
        "####" => ParagraphType::H4,
        "#####" => ParagraphType::H5,
        "######" => ParagraphType::H6,
        ">" => ParagraphType::Quote,
        "-" | "*" => return Some(list(ListType::Bulleted, false, None)),
        s if s.ends_with('.') => {
            let digits = s.strip_suffix('.')?;
            if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let order = digits.parse::<i32>().ok().filter(|n| *n >= 0)?;
            return Some(list(ListType::Numbered, false, Some(order)));
        }
        "[]" | "[ ]" => return Some(list(ListType::Todo, false, None)),
        "[x]" => return Some(list(ListType::Todo, true, None)),
        s if s.len() >= 3
            && matches!(s.as_bytes()[0], b'-' | b'*' | b'_')
            && s.bytes().all(|b| b == s.as_bytes()[0]) =>
        {
            return Some(BlockSpec::Divider);
        }
        s if s.starts_with("```") => {
            let language = &s[3..];
            if !language
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '#' | '.' | '-'))
            {
                return None;
            }
            return Some(BlockSpec::Code {
                text: String::new(),
                language: (!language.is_empty()).then(|| language.into()),
                caption: String::new(),
            });
        }
        _ => return None,
    };
    Some(BlockSpec::Paragraph {
        paragraph_type: spec,
        text: String::new(),
    })
}

struct InlineMatch {
    /// Byte offset of the match start within `line`.
    start_byte: usize,
    /// Opening delimiter byte length.
    open_bytes: usize,
    /// Inner target byte length.
    target_bytes: usize,
    /// Closing delimiter byte length.
    close_bytes: usize,
    /// Attributes to apply.
    attrs: TextAttributes,
    /// If true, replaces the whole match with a single `" "` carrying `attrs` (inline latex).
    replace_with_embed_space: bool,
}

fn match_delimited(line: &str, delim: &str, ch: char) -> Option<(usize, usize)> {
    let before_close = line.strip_suffix(delim)?;
    let mut search_end = before_close.len();
    while let Some(open) = before_close[..search_end].rfind(delim) {
        let preceded_by_same = before_close[..open].ends_with(ch);
        if !preceded_by_same {
            let target = &before_close[open + delim.len()..];
            if !target.is_empty() && !target.contains(ch) {
                let first = target.chars().next()?;
                let last = target.chars().next_back()?;
                if !first.is_whitespace() && first != ch && !last.is_whitespace() && last != ch {
                    return Some((open, target.len()));
                }
            }
        }
        if open == 0 {
            break;
        }
        search_end = open;
    }
    None
}

/// The link rule of BlockSuite `inlines/link/src/markdown.ts` (`.*\[(.+?)\]\((.+?)\)\s$`),
/// which BlockSuite 0.27.5 does not register. The editor keeps it for real links only.
fn match_inline_link(line: &str) -> Option<InlineMatch> {
    let without_close = line.strip_suffix(')')?;
    // The greedy `.*` tries the last `[` first; the lazy label ends at the first `](`.
    let (open, sep) = without_close
        .match_indices('[')
        .rev()
        .find_map(|(open, _)| {
            let label_start = open + 1;
            let first_char = without_close[label_start..].chars().next()?;
            let search_from = label_start + first_char.len_utf8();
            let sep = search_from + without_close[search_from..].find("](")?;
            (sep + 2 < without_close.len()).then_some((open, sep))
        })?;
    let url = &without_close[sep + 2..];
    valid_link_url(url)?;
    Some(InlineMatch {
        start_byte: open,
        open_bytes: 1,
        target_bytes: sep - open - 1,
        close_bytes: 2 + url.len() + 1,
        attrs: TextAttributes::from([("link".into(), Any::String(url.to_string()))]),
        replace_with_embed_space: false,
    })
}

/// A link target that is a real link: a web URL with a valid host and port, as for a bare URL,
/// with balanced parentheses. `mailto:`, `tel:`, anchors, and other schemes stay literal.
fn valid_link_url(url: &str) -> Option<()> {
    let mut depth = 0usize;
    for byte in url.bytes() {
        match byte {
            b'(' => depth += 1,
            b')' => depth = depth.checked_sub(1)?,
            _ => {}
        }
    }
    if depth > 0 {
        return None;
    }
    valid_web_url(url)
}

fn match_inline_latex_content(line: &str) -> Option<(usize, usize)> {
    let before_close = line.strip_suffix("$$")?;
    let open = before_close.rfind("$$")?;
    let content = &before_close[open + 2..];
    if content.is_empty() || content.contains('$') {
        return None;
    }
    Some((open, content.len()))
}

fn match_inline_markdown(line: &str) -> Option<InlineMatch> {
    if let Some((open, target_len)) = match_delimited(line, "***", '*') {
        return Some(InlineMatch {
            start_byte: open,
            open_bytes: 3,
            target_bytes: target_len,
            close_bytes: 3,
            attrs: TextAttributes::from([("bold".into(), Any::True), ("italic".into(), Any::True)]),
            replace_with_embed_space: false,
        });
    }
    if let Some((open, target_len)) = match_delimited(line, "**", '*') {
        return Some(InlineMatch {
            start_byte: open,
            open_bytes: 2,
            target_bytes: target_len,
            close_bytes: 2,
            attrs: TextAttributes::from([("bold".into(), Any::True)]),
            replace_with_embed_space: false,
        });
    }
    if let Some((open, target_len)) = match_delimited(line, "*", '*') {
        return Some(InlineMatch {
            start_byte: open,
            open_bytes: 1,
            target_bytes: target_len,
            close_bytes: 1,
            attrs: TextAttributes::from([("italic".into(), Any::True)]),
            replace_with_embed_space: false,
        });
    }
    if let Some((open, target_len)) = match_delimited(line, "~~", '~') {
        return Some(InlineMatch {
            start_byte: open,
            open_bytes: 2,
            target_bytes: target_len,
            close_bytes: 2,
            attrs: TextAttributes::from([("strike".into(), Any::True)]),
            replace_with_embed_space: false,
        });
    }
    if let Some((open, target_len)) = match_delimited(line, "~", '~') {
        return Some(InlineMatch {
            start_byte: open,
            open_bytes: 1,
            target_bytes: target_len,
            close_bytes: 1,
            attrs: TextAttributes::from([("underline".into(), Any::True)]),
            replace_with_embed_space: false,
        });
    }
    if let Some((open, target_len)) = match_delimited(line, "`", '`') {
        return Some(InlineMatch {
            start_byte: open,
            open_bytes: 1,
            target_bytes: target_len,
            close_bytes: 1,
            attrs: TextAttributes::from([("code".into(), Any::True)]),
            replace_with_embed_space: false,
        });
    }
    if let Some(link) = match_inline_link(line) {
        return Some(link);
    }
    // Align with BlockSuite `inlines/latex/src/markdown.ts:12-13`:
    // 1. `$$(?<content>[^$]+)$$` (allows leading/trailing spaces inside `content`).
    if let Some((open, target_len)) = match_inline_latex_content(line) {
        let content = &line[open + 2..open + 2 + target_len];
        return Some(InlineMatch {
            start_byte: open,
            open_bytes: 2,
            target_bytes: target_len,
            close_bytes: 2,
            attrs: TextAttributes::from([("latex".into(), Any::String(content.to_string()))]),
            replace_with_embed_space: true,
        });
    }
    // 3. Trailing `$$` (empty inline equation; `$$$` consumes only the last two `$`).
    if line.ends_with("$$") {
        return Some(InlineMatch {
            start_byte: line.len() - 2,
            open_bytes: 2,
            target_bytes: 0,
            close_bytes: 0,
            attrs: TextAttributes::from([("latex".into(), Any::String(String::new()))]),
            replace_with_embed_space: true,
        });
    }
    None
}

/// An absolute `http` or `https` URL with a valid host and port, as `autoIdentifyLink` links.
fn valid_web_url(candidate: &str) -> Option<()> {
    let (scheme, rest) = candidate.split_once("://")?;
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        || rest.is_empty()
        || rest.starts_with(['/', '?', '#'])
        || candidate.chars().any(char::is_whitespace)
        || candidate.contains(['\\', '<', '>', '"'])
    {
        return None;
    }
    crate::clipboard::sanitize::sanitize_url(candidate)?;
    let host = {
        #[cfg(target_family = "wasm")]
        {
            web_sys::Url::new(candidate).ok()?.hostname()
        }
        #[cfg(not(target_family = "wasm"))]
        {
            url::Url::parse(candidate).ok()?.host_str()?.to_owned()
        }
    };
    if host.parse::<std::net::Ipv4Addr>().is_ok() {
        // The URL parser expands abbreviated, octal and hexadecimal IPv4 addresses, so the
        // written address must be four decimal octets without leading zeros.
        let authority = rest.split(['/', '?', '#']).next()?;
        let address = authority.rsplit('@').next()?.split(':').next()?;
        let octets: Vec<&str> = address.split('.').collect();
        let decimal = |octet: &&str| {
            octet.bytes().all(|byte| byte.is_ascii_digit())
                && octet.parse::<u8>().is_ok()
                && !(octet.len() > 1 && octet.starts_with('0'))
        };
        return (octets.len() == 4 && octets.iter().all(decimal)).then_some(());
    }
    if host == "localhost" {
        return Some(());
    }
    let (_, tld) = host.rsplit_once('.')?;
    let valid_labels = host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    });
    let valid_tld = tld.len() >= 2
        && (tld.bytes().all(|byte| byte.is_ascii_alphabetic())
            || tld
                .strip_prefix("xn--")
                .is_some_and(|payload| payload.len() >= 2 && !payload.starts_with('-')));
    (valid_labels && valid_tld).then_some(())
}

fn match_bare_url(line: &str, delta: &[TextDeltaOp]) -> Option<InlineMatch> {
    let token = line.rsplit(' ').next()?;
    let trimmed = token.trim_start_matches(['-', '(', '[', '{', '<', '\'', '"', '~']);
    let mut candidate =
        trimmed.trim_end_matches([')', ']', '}', '>', '.', ',', ';', ':', '!', '?', '\'', '"']);
    if trimmed[candidate.len()..].contains(')') {
        // Keep the closing parentheses that pair with an opening parenthesis in the URL.
        let mut opens = 0usize;
        let mut end = candidate.len();
        for (index, byte) in trimmed.bytes().enumerate() {
            match byte {
                b'(' => opens += 1,
                b')' if opens > 0 => {
                    opens -= 1;
                    end = end.max(index + 1);
                }
                _ => {}
            }
        }
        candidate = &trimmed[..end];
    }
    valid_web_url(candidate)?;

    let start_byte = line.len() - trimmed.len();
    let start = line[..start_byte].encode_utf16().count() as u64;
    let length = candidate.encode_utf16().count() as u64;
    let (_, tail) = blocksuite_playground_doc::session::split_delta(delta, start).ok()?;
    let (target, _) = blocksuite_playground_doc::session::split_delta(&tail, length).ok()?;
    if target.iter().any(|op| match op {
        TextDeltaOp::Insert {
            insert: TextInsert::Text(_),
            format,
        } => format.as_ref().is_some_and(|marks| {
            marks.get("code") == Some(&Any::True)
                || matches!(marks.get("link"), Some(Any::String(_)))
        }),
        _ => true,
    }) {
        return None;
    }
    Some(InlineMatch {
        start_byte,
        open_bytes: 0,
        target_bytes: candidate.len(),
        close_bytes: 0,
        attrs: TextAttributes::from([("link".into(), Any::String(candidate.into()))]),
        replace_with_embed_space: false,
    })
}

pub(super) fn bare_url_at_caret(
    text: &RichText,
    offset: u64,
) -> Option<(u64, u64, TextAttributes)> {
    let end = TextBiIndex::new(&text.plain).utf16_to_utf8_clamped(offset);
    let before_caret = &text.plain[..end];
    if before_caret.contains('\n') {
        return None;
    }
    let matched = match_bare_url(before_caret, &text.delta)?;
    let start = before_caret[..matched.start_byte].encode_utf16().count() as u64;
    let length = before_caret[matched.start_byte..][..matched.target_bytes]
        .encode_utf16()
        .count() as u64;
    Some((start, length, matched.attrs))
}

/// What an inline Markdown rule does when an input that ends in a space, or Enter, goes in at a
/// caret.
#[derive(Debug, PartialEq)]
struct InlineMarkdownEdit {
    /// Text to write at the caret first as ordinary input (the input with a space for Enter),
    /// so that one Undo after the rule restores it.
    typed: String,
    typed_marks: TextAttributes,
    /// Delta that applies the rule to the text after `typed` is in it.
    rule: Vec<TextDeltaOp>,
    /// UTF-16 caret after the rule. The next character takes `insertion_marks_at` there, with
    /// no pending marks: it keeps the new mark, except inline code and links at the end.
    caret: u64,
    /// UTF-16 offset of the empty inline equation that the rule made, to open its editor.
    empty_equation_at: Option<u64>,
}

/// The rule that an input ending in an ASCII space, or the Enter key, starts. BlockSuite
/// (`event.ts`, `rich-text.ts`) runs the rules only for an input of exactly one space; the editor
/// also runs them for a longer input or an input method commit that ends in a space, which
/// mobile keyboards send for a word and its space.
enum TypedTrigger {
    /// A prefix rule at the start of the first line turns the block into `spec`.
    Block(BlockSpec),
    /// `$$$$` at this UTF-16 offset becomes an `affine:latex` block below.
    BlockEquation {
        start: u64,
        marks: TextAttributes,
    },
    Inline(InlineMarkdownEdit),
}

fn typed_trigger(text: &RichText, caret: u64, typed: &str) -> Option<TypedTrigger> {
    let typed_body = typed.strip_suffix([' ', '\n'])?;
    let before_caret = format!(
        "{}{typed_body}",
        &text.plain[..TextBiIndex::new(&text.plain).utf16_to_utf8_clamped(caret)]
    );
    let line_start_byte = before_caret.rfind('\n').map_or(0, |pos| pos + 1);
    let line = &before_caret[line_start_byte..];
    if line_start_byte == 0
        && let Some(spec) = markdown_block(&format!("{line}{}", &typed[typed_body.len()..]))
    {
        return Some(TypedTrigger::Block(spec));
    }
    if insertion_marks_at(&text.delta, caret).get("code") == Some(&Any::True) {
        return None;
    }
    let utf16 = |bytes: &str| bytes.encode_utf16().count() as u64;
    if match_inline_latex_content(line).is_none() && line.ends_with("$$$$") {
        let start = utf16(&before_caret[..before_caret.len() - 4]);
        let marks = insertion_marks_at(&text.delta, start.min(caret));
        return Some(TypedTrigger::BlockEquation { start, marks });
    }
    let inline = match_inline_markdown(line);
    // The rules remove the typed space; a bare URL link (`autoIdentifyLink`) keeps it.
    let typed_space = u64::from(inline.is_some());
    let matched = inline.or_else(|| {
        if typed == " " && line_start_byte == 0 {
            match_bare_url(line, &text.delta)
        } else {
            None
        }
    })?;
    let start_byte = line_start_byte + matched.start_byte;
    let target_byte = start_byte + matched.open_bytes;
    let close_byte = target_byte + matched.target_bytes;
    let start = utf16(&before_caret[..start_byte]);
    let open = utf16(&before_caret[start_byte..target_byte]);
    let target = utf16(&before_caret[target_byte..close_byte]);
    let close = utf16(&before_caret[close_byte..close_byte + matched.close_bytes]);
    let mut typed_marks = insertion_marks_at(&text.delta, start.min(caret));
    for key in matched.attrs.keys() {
        typed_marks.remove(key);
    }
    let mut rule = Vec::new();
    if start > 0 {
        rule.push(TextDeltaOp::Retain {
            retain: start,
            format: None,
        });
    }
    let typed = format!("{typed_body} ");
    let (caret, empty_equation_at) = if matched.replace_with_embed_space {
        rule.push(TextDeltaOp::Delete {
            delete: open + target + close + typed_space,
        });
        rule.push(TextDeltaOp::Insert {
            insert: TextInsert::Text(" ".into()),
            format: Some(matched.attrs.clone()),
        });
        let empty = matched.attrs.get("latex") == Some(&Any::String(String::new()));
        (start + 1, empty.then_some(start))
    } else {
        if open > 0 {
            rule.push(TextDeltaOp::Delete { delete: open });
        }
        rule.push(TextDeltaOp::Retain {
            retain: target,
            format: Some(matched.attrs.clone()),
        });
        if close + typed_space > 0 {
            rule.push(TextDeltaOp::Delete {
                delete: close + typed_space,
            });
        }
        (caret + utf16(&typed) - typed_space - open - close, None)
    };
    Some(TypedTrigger::Inline(InlineMarkdownEdit {
        typed,
        typed_marks,
        rule,
        caret,
        empty_equation_at,
    }))
}

impl PlaygroundView {
    pub(super) fn apply_markdown(
        &mut self,
        sel: &DocumentSelection,
        typed: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        // Ordinary characters return here, before the snapshot clone and the block lookup.
        if !sel.empty() || self.editor.preedit.is_some() || !typed.ends_with([' ', '\n']) {
            return Ok(false);
        }
        let Some(snapshot) = self.snapshot.as_ref().cloned() else {
            return Ok(false);
        };
        let id = &sel.focus.block_id;
        let Some(node) = snapshot.block(id) else {
            return Ok(false);
        };
        let (rich, paragraph_kind, is_list) = match &node.content {
            BlockContent::Paragraph { kind, text, .. } => (text, Some(*kind), false),
            BlockContent::List { text, .. } => (text, None, true),
            _ => return Ok(false),
        };
        let offset = sel.focus.offset();
        let Some(trigger) = typed_trigger(rich, offset, typed) else {
            return Ok(false);
        };
        let written = format!("{} ", &typed[..typed.len() - 1]);
        let edit = match trigger {
            TypedTrigger::Block(spec) => {
                let allowed = if is_list {
                    matches!(
                        spec,
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::H1
                                | ParagraphType::H2
                                | ParagraphType::H3
                                | ParagraphType::H4
                                | ParagraphType::H5
                                | ParagraphType::H6
                                | ParagraphType::Quote,
                            ..
                        } | BlockSpec::Code { .. }
                    )
                } else if paragraph_kind == Some(ParagraphType::Quote) {
                    !matches!(
                        spec,
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Quote,
                            ..
                        }
                    )
                } else {
                    !matches!(
                        spec,
                        BlockSpec::Paragraph { paragraph_type, .. }
                            if Some(paragraph_type) == paragraph_kind
                    )
                };
                let Some((parent, slot)) = parent_of(&snapshot, id).filter(|_| allowed) else {
                    return Ok(false);
                };
                let now = self.now_ms(cx) as u64;
                let replacement = self.fresh_block_id();
                let trailing = self.fresh_block_id();
                let divider = matches!(spec, BlockSpec::Divider);
                let code = matches!(spec, BlockSpec::Code { .. });
                let focus = if divider || spec.flavour() == node.flavour {
                    id.clone()
                } else {
                    replacement.clone()
                };
                let splice =
                    self.paragraph_kind_splice_candidate(&snapshot, &spec, || Some((parent, slot)));
                let divider_splice = divider
                    .then(|| {
                        self.divider_splice_candidate(
                            &snapshot,
                            parent,
                            slot,
                            true,
                            vec![replacement.clone()],
                        )
                    })
                    .flatten();
                let marks = insertion_marks_at(&rich.delta, offset);
                let undo_sel = self.write_typed_trigger(id, offset, &written, &marks, now)?;
                let end = offset + written.encode_utf16().count() as u64;
                let page = self.page_mut()?;
                let commit = if divider {
                    page.insert_markdown_divider(id, &parent.id, slot, end, &replacement, now)?
                } else if !code {
                    page.remove_prefix_and_convert_markdown_block(id, end, &replacement, spec, now)?
                } else {
                    page.structural_edit(now, |page| {
                        page.remove_text(id, "prop:text", 0, end, now)?;
                        page.add_block(
                            &replacement,
                            spec,
                            Some(&parent.id),
                            Some(slot as u64),
                            now,
                        )?;
                        if code {
                            let remaining = page.read_editable_text(id)?.0;
                            if !remaining.is_empty() {
                                page.add_block(
                                    &trailing,
                                    paragraph(),
                                    Some(&parent.id),
                                    Some(slot as u64 + 1),
                                    now,
                                )?;
                                page.apply_text_delta(
                                    &trailing,
                                    "prop:text",
                                    &remaining.delta,
                                    now,
                                )?;
                            }
                            page.remove_lifting_children(id, now)?;
                        }
                        Ok(())
                    })?
                };
                if commit.is_some() {
                    page.set_undo_selection_snapshot(undo_sel)?;
                }
                page.stop_capturing()?;
                self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(focus, 0)));
                self.editor.pending_marks.clear();
                self.editor.last_typing = None;
                let committed = commit.is_some();
                drop(snapshot);
                self.did_edit(commit, None, w, cx);
                self.arm_paragraph_kind_splice(splice, committed);
                self.arm_divider_splice(divider_splice, committed);
                return Ok(true);
            }
            TypedTrigger::BlockEquation { start, marks } => {
                let Some((parent, slot)) = parent_of(&snapshot, id) else {
                    return Ok(false);
                };
                let now_ms = self.now_ms(cx);
                let now = now_ms as u64;
                let undo_sel = self.write_typed_trigger(id, offset, &written, &marks, now)?;
                let latex_block_id = self.fresh_block_id();
                let page = self.page_mut()?;
                let commit = page.structural_edit(now, |page| {
                    page.remove_text(id, "prop:text", start, 5, now)?;
                    page.add_block(
                        &latex_block_id,
                        BlockSpec::Latex {
                            latex: String::new(),
                        },
                        Some(&parent.id),
                        Some(slot as u64 + 1),
                        now,
                    )?;
                    Ok(())
                })?;
                if commit.is_some() {
                    page.set_undo_selection_snapshot(undo_sel)?;
                }
                page.stop_capturing()?;
                self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(id, start)));
                self.editor.pending_marks.clear();
                self.editor.last_typing = None;
                let before_input = self.link_input_state();
                self.overlays.open_equation_editor(
                    crate::overlays::EquationTarget::Block {
                        block_id: latex_block_id,
                    },
                    String::new(),
                    now_ms,
                );
                self.capture_equation_snapshot();
                self.sync_link_input(before_input, w, cx);
                self.did_edit(commit, None, w, cx);
                return Ok(true);
            }
            TypedTrigger::Inline(edit) => edit,
        };
        let now = self.now_ms(cx) as u64;
        let undo_sel = self.write_typed_trigger(id, offset, &edit.typed, &edit.typed_marks, now)?;
        let page = self.page_mut()?;
        let commit = page.apply_text_delta(id, "prop:text", &edit.rule, now)?;
        if commit.is_some() {
            page.set_undo_selection_snapshot(undo_sel)?;
        }
        page.stop_capturing()?;
        self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(id, edit.caret)));
        self.editor.pending_marks.clear();
        self.editor.last_typing = None;
        if let Some(utf16_offset) = edit.empty_equation_at {
            let before_input = self.link_input_state();
            let now_ms = self.now_ms(cx);
            self.overlays.open_equation_editor(
                crate::overlays::EquationTarget::Inline {
                    block_id: id.clone(),
                    utf16_offset,
                },
                String::new(),
                now_ms,
            );
            self.capture_equation_snapshot();
            self.sync_link_input(before_input, w, cx);
        }
        self.did_edit(commit, Some(id), w, cx);
        Ok(true)
    }

    /// Writes the input that starts a rule as ordinary input (Enter writes a space, as
    /// BlockSuite does) and ends the undo step there, so one Undo after the rule restores it.
    /// Returns the caret after it for the rule's undo step.
    fn write_typed_trigger(
        &mut self,
        id: &str,
        offset: u64,
        text: &str,
        marks: &TextAttributes,
        now: u64,
    ) -> DocResult<SelectionSnapshot> {
        let mut delta = Vec::new();
        if offset > 0 {
            delta.push(TextDeltaOp::Retain {
                retain: offset,
                format: None,
            });
        }
        delta.push(TextDeltaOp::Insert {
            insert: TextInsert::Text(text.into()),
            format: (!marks.is_empty()).then(|| marks.clone()),
        });
        let end = offset + text.encode_utf16().count() as u64;
        let page = self.page_mut()?;
        let commit = page.apply_text_delta(id, "prop:text", &delta, now)?;
        let undo_sel = page.capture_selection_snapshot(id, end, id, end)?;
        page.stop_capturing()?;
        if let (Some(c), Some(page_id)) = (commit, self.page_id.clone()) {
            self.send_page_update(&page_id, c.update);
        }
        Ok(undo_sel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_divider_space_and_enter_match_structural_edits_and_history() {
        use crate::{
            DocState, HOME_PAGE_ID, PlaygroundOptions,
            tests::{open, send_key, set_caret, type_text},
        };

        let session = open(1280, 800, PlaygroundOptions::default());
        for (prefix, slot, suffix, marked, numbered) in [
            ("---", 0, "", false, false),
            ("***", 1, "tail", true, false),
            ("___", 2, "🦀tail", true, false),
            ("----", 1, "tail", false, true),
        ] {
            let paragraph = |text: &str| BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: text.into(),
            };
            let mut seed =
                blocksuite_playground_doc::session::PageDocSession::new(HOME_PAGE_ID, 7).unwrap();
            seed.add_block(
                "root",
                BlockSpec::Page {
                    title: "Title".into(),
                },
                None,
                None,
                0,
            )
            .unwrap();
            seed.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                0,
            )
            .unwrap();
            seed.add_block("a", paragraph("a"), Some("note"), None, 0)
                .unwrap();
            seed.add_block("b", paragraph("b"), Some("note"), None, 0)
                .unwrap();
            let text = format!("{prefix}{suffix}");
            seed.add_block("p0", paragraph(&text), Some("note"), Some(slot as u64), 0)
                .unwrap();
            seed.add_block("child", paragraph("child"), Some("p0"), None, 0)
                .unwrap();
            if numbered {
                seed.convert_block_flavour(
                    "a",
                    "number",
                    list(ListType::Numbered, false, Some(1)),
                    0,
                )
                .unwrap();
            }
            if marked {
                seed.format_text(
                    "p0",
                    "prop:text",
                    0,
                    text.encode_utf16().count() as u64,
                    TextAttributes::from([("bold".into(), Any::True)]),
                    0,
                )
                .unwrap();
            }
            let base = seed.encode_update_v1().unwrap();

            for warm in [false, true] {
                for enter in [false, true] {
                    let mut results = Vec::new();
                    for force_structural in [false, true] {
                        let mut doc = DocState::new("markdown-divider", 8).unwrap();
                        doc.workspace.create_page(HOME_PAGE_ID, "Title", 0).unwrap();
                        let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
                        page.apply_remote_update_v1(&base).unwrap();
                        if force_structural {
                            // Keep the same V1 state and require structural validation.
                            let _ = page.inner_mut();
                        }
                        if warm {
                            page.structural_edit(0, |_| Ok(())).unwrap();
                        }
                        session.view(|view, cx| view.set_document(doc, cx));
                        let start = prefix.len() as u64;
                        set_caret(&session, "p0", start);
                        if enter {
                            send_key(&session, "enter", ui::Modifiers::default());
                        } else {
                            type_text(&session, " ");
                        }
                        let capture = |view: &PlaygroundView| {
                            let page = view.page().unwrap();
                            (
                                page.encode_update_v1().unwrap(),
                                view.document_selection().cloned(),
                            )
                        };
                        let after = session.view(|view, _| {
                            let page = view.page().unwrap();
                            assert_eq!(page.local_commits(), 2);
                            assert_eq!(page.has_validation_shadow(), warm || force_structural);
                            assert_eq!(view.editor.next_id, 2);
                            let snap = view.page_snapshot().unwrap();
                            let siblings = &snap.block("note").unwrap().children;
                            assert!(matches!(siblings[slot].content, BlockContent::Divider));
                            assert_eq!(siblings[slot + 1].id, "p0");
                            assert_eq!(siblings[slot + 1].children[0].id, "child");
                            assert_eq!(view.block_text("p0"), Some(suffix));
                            assert_eq!(
                                view.document_selection().unwrap().focus,
                                DocPoint::new("p0", 0)
                            );
                            capture(view)
                        });
                        let mut steps = vec![after];
                        for (redo, expected) in [
                            (false, None),
                            (false, Some(text.as_str())),
                            (true, None),
                            (true, Some(suffix)),
                        ] {
                            session.app.update(|cx| {
                                session
                                    .window
                                    .update(cx, |view, w, cx| {
                                        view.history(redo, w, cx).unwrap();
                                        if let Some(expected) = expected {
                                            assert_eq!(view.block_text("p0"), Some(expected));
                                        } else {
                                            let restored = format!("{prefix} {suffix}");
                                            assert_eq!(
                                                view.block_text("p0"),
                                                Some(restored.as_str())
                                            );
                                            assert_eq!(
                                                view.document_selection().unwrap().focus,
                                                DocPoint::new("p0", start + 1)
                                            );
                                        }
                                        steps.push(capture(view));
                                    })
                                    .unwrap();
                            });
                        }
                        results.push(steps);
                    }
                    assert!(
                        results[0] == results[1],
                        "{prefix}, warm={warm}, enter={enter}"
                    );
                }
            }
        }
    }

    #[test]
    fn bare_url_links_http_hosts_and_keeps_delimiters_out_of_the_mark() {
        for (text, expected) in [
            ("https://claude.ai", Some("https://claude.ai")),
            ("https://linear.app", Some("https://linear.app")),
            ("https://notion.so", Some("https://notion.so")),
            ("https://example.cn", Some("https://example.cn")),
            ("https://example.dev/", Some("https://example.dev/")),
            ("HTTPS://EXAMPLE.IO", Some("HTTPS://EXAMPLE.IO")),
            ("https://xn--i-7iq.ws", Some("https://xn--i-7iq.ws")),
            ("https://example.xn--p1ai", Some("https://example.xn--p1ai")),
            ("https://example.xn--", None),
            ("https://example.xn--a", None),
            ("https://example.xn---abc", None),
            ("https://example.xn--abc-", None),
            ("https://.com", None),
            ("https://foo..com", None),
            ("https://-a.com", None),
            ("https://a-.com", None),
            ("https://a_b.com", None),
            ("https://新华网.cn/東京", Some("https://新华网.cn/東京")),
            ("http://127.0.0.1:8080/a", Some("http://127.0.0.1:8080/a")),
            (
                "http://255.255.255.255:80",
                Some("http://255.255.255.255:80"),
            ),
            ("http://999.0.0.1", None),
            ("http://127.1", None),
            ("http://010.0.0.1", None),
            ("http://10.0.0.01", None),
            (
                "http://localhost:3000/docs",
                Some("http://localhost:3000/docs"),
            ),
            ("https://localhost", Some("https://localhost")),
            ("https://localhost:65536", None),
            (
                "😀 (https://example.org?q=one),",
                Some("https://example.org?q=one"),
            ),
            (
                "https://en.wikipedia.org/wiki/Rust_(programming_language)",
                Some("https://en.wikipedia.org/wiki/Rust_(programming_language)"),
            ),
            (
                "(https://example.org/a_(b)),",
                Some("https://example.org/a_(b)"),
            ),
            (
                "https://example.org/a)_(b).",
                Some("https://example.org/a)_(b)"),
            ),
            (
                "https://example.org/a_(b_(c.)))!",
                Some("https://example.org/a_(b_(c.))"),
            ),
            ("see https://example.app...?!", Some("https://example.app")),
            ("https://foo.a", None),
            ("foo.a", None),
            ("1.2", None),
            ("http://1.2", None),
            ("http://[invalid", None),
            ("https:///example.com", None),
            ("https://example.com/path<fragment", None),
            ("ftp://example.com", None),
            ("example.com", None),
            ("ordinary word", None),
        ] {
            let delta = [TextDeltaOp::Insert {
                insert: TextInsert::Text(text.into()),
                format: None,
            }];
            let linked = match_bare_url(text, &delta).map(|matched| {
                let label = &text[matched.start_byte..][..matched.target_bytes];
                assert_eq!(matched.attrs.get("link"), Some(&Any::String(label.into())));
                assert_eq!(matched.start_byte, text.find(label).unwrap());
                label
            });
            assert_eq!(linked, expected, "{text}");
        }
    }

    #[test]
    fn bare_url_rejects_dns_labels_longer_than_63_bytes() {
        for (label_len, accepted) in [(63, true), (64, false)] {
            let url = format!("https://{}.com", "a".repeat(label_len));
            let delta = [TextDeltaOp::Insert {
                insert: TextInsert::Text(url.clone()),
                format: None,
            }];
            assert_eq!(match_bare_url(&url, &delta).is_some(), accepted, "{url}");
        }
    }

    #[test]
    fn bare_url_keeps_existing_links_and_inline_code() {
        let text = "https://example.app";
        for (mark, value) in [
            ("code", Any::True),
            ("link", Any::String("https://elsewhere.com".into())),
        ] {
            let delta = [TextDeltaOp::Insert {
                insert: TextInsert::Text(text.into()),
                format: Some(TextAttributes::from([(mark.into(), value)])),
            }];
            assert!(match_bare_url(text, &delta).is_none(), "{mark}");
        }
    }

    #[test]
    fn inline_link_takes_the_blocksuite_match_and_only_safe_urls() {
        for (line, expected) in [
            ("[t](https://a.io)", Some(("t", "https://a.io"))),
            ("a [t](http://a.io/x?y=1)", Some(("t", "http://a.io/x?y=1"))),
            (
                "[r](https://en.wikipedia.org/wiki/Rust_(lang))",
                Some(("r", "https://en.wikipedia.org/wiki/Rust_(lang)")),
            ),
            ("[a]b](https://a.io)", Some(("a]b", "https://a.io"))),
            ("[x [t](https://a.io)", Some(("t", "https://a.io"))),
            ("[t](https://a.io/[x])", Some(("t", "https://a.io/[x]"))),
            (
                "[t](https://a.io:8080/x)",
                Some(("t", "https://a.io:8080/x")),
            ),
            ("[t](https://)", None),
            ("[t](https://a.io:bad)", None),
            ("[t](https://a.io:8080/x))", None),
            ("[t](https://-a.io)", None),
            ("[a](#)", None),
            ("[m](mailto:a@b.io)", None),
            ("[c](tel:+1-555-0100)", None),
            ("[t](https://10.0.0.1/)", Some(("t", "https://10.0.0.1/"))),
            ("[t](https://010.0.0.1/)", None),
            ("[a](#sec)", None),
            ("[x](affine:foo)", None),
            ("[t](http://)", None),
            ("[t](note)", None),
            ("[t](备注)", None),
            ("[t]()", None),
            ("[](https://a.io)", None),
            ("[t](javascript:alert(1))", None),
            ("[t](https://a.io b)", None),
            ("[t](https://a.io)x", None),
            ("t](https://a.io)", None),
        ] {
            let found = match_inline_link(line).map(|matched| {
                let label = &line[matched.start_byte + 1..][..matched.target_bytes];
                let Some(Any::String(url)) = matched.attrs.get("link") else {
                    panic!("link mark for {line}");
                };
                assert_eq!(
                    matched.start_byte + 1 + matched.target_bytes + matched.close_bytes,
                    line.len(),
                    "{line}"
                );
                (label, url.clone())
            });
            let expected = expected.map(|(label, url)| (label, url.to_string()));
            assert_eq!(found, expected, "{line}");
        }
    }

    fn inline_markdown_edit(
        text: &RichText,
        caret: u64,
        typed: &str,
    ) -> Option<InlineMarkdownEdit> {
        match typed_trigger(text, caret, typed)? {
            TypedTrigger::Inline(edit) => Some(edit),
            TypedTrigger::Block(_) | TypedTrigger::BlockEquation { .. } => None,
        }
    }

    fn marks_text(marks: &TextAttributes) -> String {
        let mut keys: Vec<String> = marks
            .iter()
            .map(|(key, value)| match value {
                Any::True => key.to_string(),
                Any::String(value) => format!("{key}={value}"),
                other => format!("{key}={other:?}"),
            })
            .collect();
        keys.sort();
        keys.join(",")
    }

    /// Each row: text (all of it under `mark` when given), caret, typed input, and the
    /// expected text to write, its marks, the rule as `r<n>{marks}` / `d<n>` / `i<text>{marks}`,
    /// the caret after the rule and the offset of a new empty equation.
    #[test]
    fn inline_markdown_edit_plans_the_typed_text_and_the_rule() {
        type Expected<'a> = Option<(&'a str, &'a str, &'a str, u64, Option<u64>)>;
        let rows: &[(&str, Option<&str>, u64, &str, Expected)] = &[
            (
                "**b**",
                None,
                5,
                " ",
                Some((" ", "", "d2 r1{bold} d3", 1, None)),
            ),
            (
                "**b**",
                None,
                5,
                "\n",
                Some((" ", "", "d2 r1{bold} d3", 1, None)),
            ),
            (
                "**b**xy",
                None,
                5,
                " ",
                Some((" ", "", "d2 r1{bold} d3", 1, None)),
            ),
            (
                "a **b**",
                None,
                7,
                " ",
                Some((" ", "", "r2 d2 r1{bold} d3", 3, None)),
            ),
            (
                "a\n**b**",
                None,
                7,
                " ",
                Some((" ", "", "r2 d2 r1{bold} d3", 3, None)),
            ),
            (
                "a **b**",
                Some("italic"),
                7,
                " ",
                Some((" ", "italic", "r2 d2 r1{bold} d3", 3, None)),
            ),
            (
                "***b***",
                None,
                7,
                " ",
                Some((" ", "", "d3 r1{bold,italic} d4", 1, None)),
            ),
            (
                "~~s~~",
                None,
                5,
                " ",
                Some((" ", "", "d2 r1{strike} d3", 1, None)),
            ),
            (
                "~u~",
                None,
                3,
                " ",
                Some((" ", "", "d1 r1{underline} d2", 1, None)),
            ),
            (
                "`c`",
                None,
                3,
                " ",
                Some((" ", "", "d1 r1{code} d2", 1, None)),
            ),
            (
                "$$e$$",
                None,
                5,
                " ",
                Some((" ", "", "d6 i {latex=e}", 1, None)),
            ),
            (
                "$$",
                None,
                2,
                " ",
                Some((" ", "", "d3 i {latex=}", 1, Some(0))),
            ),
            (
                "$$",
                None,
                2,
                "\n",
                Some((" ", "", "d3 i {latex=}", 1, Some(0))),
            ),
            (
                "[t](https://a.io)",
                None,
                17,
                " ",
                Some((" ", "", "d1 r1{link=https://a.io} d16", 1, None)),
            ),
            (
                "[t](https://a.io:8080/x)",
                None,
                24,
                "\n",
                Some((" ", "", "d1 r1{link=https://a.io:8080/x} d23", 1, None)),
            ),
            ("[m](mailto:a@b.io)", None, 18, " ", None),
            (
                "https://a.io",
                None,
                12,
                " ",
                Some((" ", "", "r12{link=https://a.io}", 13, None)),
            ),
            ("https://a.io", None, 12, "\n", None),
            ("[t](https://)", None, 13, " ", None),
            ("[t](https://)", None, 13, "\n", None),
            ("[t](https://a.io:bad)", None, 21, " ", None),
            ("[t](https://a.io:bad)", None, 21, "\n", None),
            ("[t](https://a.io:8080/x))", None, 25, " ", None),
            ("$$$$", None, 4, " ", None),
            ("- ", None, 1, " ", None),
            ("[t](note)", None, 9, " ", None),
            ("**b**x", Some("code"), 5, " ", None),
            ("**b**", None, 5, "\u{3000}", None),
            (
                "**b*",
                None,
                4,
                "* ",
                Some(("* ", "", "d2 r1{bold} d3", 1, None)),
            ),
            ("**b**", None, 5, "z", None),
            ("__b__", None, 5, " ", None),
        ];
        for (plain, mark, caret, typed, expected) in rows {
            let text = RichText {
                plain: plain.to_string(),
                delta: vec![TextDeltaOp::Insert {
                    insert: TextInsert::Text(plain.to_string()),
                    format: mark.map(|key| TextAttributes::from([(key.into(), Any::True)])),
                }],
            };
            let found = inline_markdown_edit(&text, *caret, typed).map(|edit| {
                let rule: Vec<String> = edit
                    .rule
                    .iter()
                    .map(|op| match op {
                        TextDeltaOp::Retain { retain, format } => match format {
                            Some(marks) => format!("r{retain}{{{}}}", marks_text(marks)),
                            None => format!("r{retain}"),
                        },
                        TextDeltaOp::Delete { delete } => format!("d{delete}"),
                        TextDeltaOp::Insert {
                            insert: TextInsert::Text(text),
                            format,
                        } => format!(
                            "i{text}{{{}}}",
                            format.as_ref().map(marks_text).unwrap_or_default()
                        ),
                        other => format!("{other:?}"),
                    })
                    .collect();
                (
                    edit.typed,
                    marks_text(&edit.typed_marks),
                    rule.join(" "),
                    edit.caret,
                    edit.empty_equation_at,
                )
            });
            let expected = expected.map(|(typed, marks, rule, caret, equation)| {
                (
                    typed.to_string(),
                    marks.to_string(),
                    rule.to_string(),
                    caret,
                    equation,
                )
            });
            assert_eq!(found, expected, "{plain:?} {typed:?}");
        }
    }

    mod typed {
        use blocksuite_playground_doc::{
            client_id_from_seed,
            read::BlockContent,
            schema::{BlockSpec, ParagraphType},
        };
        use y_octo::{Any, TextDeltaOp, TextInsert};

        use crate::{
            DocState, HOME_PAGE_ID, PlaygroundOptions,
            showcase::ShowcaseSeed,
            tests::{Session, cmd_mod, open, send_key, set_caret, type_text},
        };

        fn paragraph(text: &str) -> BlockSpec {
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: text.into(),
            }
        }

        fn code(text: &str) -> BlockSpec {
            BlockSpec::Code {
                text: text.into(),
                language: None,
                caption: String::new(),
            }
        }

        /// Shows a page whose only note holds `blocks`.
        fn show(session: &Session, blocks: Vec<(&str, BlockSpec)>) {
            let mut state = DocState::new("markdown", client_id_from_seed(0x3d)).expect("state");
            state.workspace.initialize_meta().expect("meta");
            state
                .workspace
                .create_page(HOME_PAGE_ID, "", 1)
                .expect("page");
            {
                let page = state.workspace.ensure_page(HOME_PAGE_ID).expect("page");
                let mut seed = ShowcaseSeed { page, now_ms: 0 };
                let title = String::new();
                seed.add("page", BlockSpec::Page { title }, None)
                    .expect("page block");
                seed.add("note", BlockSpec::Note { xywh: None }, Some("page"))
                    .expect("note");
                for (id, spec) in blocks {
                    seed.add(id, spec, Some("note")).expect("block");
                }
            }
            session.view(|view, cx| view.set_document(state, cx));
            let _ = session.frame();
        }

        /// Types `keys` one character at a time; `\n` is the Enter key.
        fn type_keys(session: &Session, keys: &str) {
            for ch in keys.chars() {
                if ch == '\n' {
                    send_key(session, "enter", ui::Modifiers::default());
                } else {
                    type_text(session, ch.encode_utf8(&mut [0; 4]));
                }
            }
        }

        fn compose(session: &Session, text: &str) {
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |view, window, cx| {
                        ui::EntityInputHandler::replace_and_mark_text_in_range(
                            view, None, text, None, window, cx,
                        );
                    })
                    .expect("compose");
            });
        }

        fn commit_composition(session: &Session) {
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |view, window, cx| {
                        ui::EntityInputHandler::unmark_text(view, window, cx);
                    })
                    .expect("commit");
            });
        }

        /// The note's blocks as `<type>|<text>`.
        fn blocks(session: &Session) -> Vec<String> {
            session.view(|view, _| {
                let snapshot = view.page().expect("page").read_page_snapshot();
                let snapshot = snapshot.expect("snapshot");
                let note = snapshot.block("note").expect("note");
                note.children
                    .iter()
                    .map(|node| match &node.content {
                        BlockContent::Paragraph { kind, text, .. } => {
                            format!("{kind:?}|{}", text.plain)
                        }
                        BlockContent::List {
                            kind,
                            checked,
                            text,
                            ..
                        } => format!(
                            "{kind:?}{}|{}",
                            if *checked { "+x" } else { "" },
                            text.plain
                        ),
                        BlockContent::Code { text, .. } => format!("Code|{text}"),
                        _ => node.flavour.clone(),
                    })
                    .collect()
            })
        }

        /// The text runs of `id` with their marks (`key` or `key=value`, sorted).
        fn runs(session: &Session, id: &str) -> Vec<(String, String)> {
            session.view(|view, _| {
                let (rich, _) = view.page().unwrap().read_editable_text(id).unwrap();
                let mut runs: Vec<(String, String)> = Vec::new();
                for op in rich.delta {
                    let TextDeltaOp::Insert {
                        insert: TextInsert::Text(text),
                        format,
                    } = op
                    else {
                        continue;
                    };
                    let mut marks: Vec<String> = format
                        .iter()
                        .flatten()
                        .filter_map(|(key, value)| match value {
                            Any::Null => None,
                            Any::True => Some(key.to_string()),
                            Any::String(value) => Some(format!("{key}={value}")),
                            other => Some(format!("{key}={other:?}")),
                        })
                        .collect();
                    marks.sort();
                    let marks = marks.join(",");
                    match runs.last_mut() {
                        Some(last) if last.1 == marks => last.0.push_str(&text),
                        _ => runs.push((text, marks)),
                    }
                }
                runs
            })
        }

        fn owned(runs: &[(&str, &str)]) -> Vec<(String, String)> {
            runs.iter()
                .map(|(text, marks)| (text.to_string(), marks.to_string()))
                .collect()
        }

        /// Each row types into a new empty paragraph; the expected blocks are what
        /// BlockSuite 0.27.5 leaves in the note.
        #[test]
        fn block_prefixes_typed_into_an_empty_paragraph_follow_blocksuite() {
            let session = open(1280, 800, PlaygroundOptions::default());
            let rows: [(&str, &[&str]); 32] = [
                ("- ", &["Bulleted|"]),
                ("* ", &["Bulleted|"]),
                ("+ ", &["Text|+ "]),
                ("1. ", &["Numbered|"]),
                ("2. ", &["Numbered|"]),
                ("[] ", &["Todo|"]),
                ("[ ] ", &["Todo|"]),
                ("[x] ", &["Todo+x|"]),
                ("# ", &["H1|"]),
                ("## ", &["H2|"]),
                ("### ", &["H3|"]),
                ("#### ", &["H4|"]),
                ("##### ", &["H5|"]),
                ("###### ", &["H6|"]),
                ("####### ", &["Text|####### "]),
                ("> ", &["Quote|"]),
                ("``` ", &["Code|"]),
                ("```\n", &["Code|"]),
                ("--- ", &["affine:divider", "Text|"]),
                ("---", &["Text|---"]),
                ("*** ", &["affine:divider", "Text|"]),
                ("***", &["Text|***"]),
                ("___ ", &["affine:divider", "Text|"]),
                (">> ", &["Text|>> "]),
                ("$$ ", &["Text| "]),
                ("$$$$ ", &["Text|", "affine:latex"]),
                ("a. ", &["Text|a. "]),
                ("1) ", &["Text|1) "]),
                ("-- ", &["Text|-- "]),
                ("• ", &["Text|• "]),
                ("<> ", &["Text|<> "]),
                ("/", &["Text|/"]),
            ];
            for (keys, expected) in rows {
                show(&session, vec![("p", paragraph(""))]);
                set_caret(&session, "p", 0);
                type_keys(&session, keys);
                assert_eq!(blocks(&session), expected, "{keys:?}");
                // BlockSuite writes the space (Enter adds one) before a rule converts the
                // block, so one Undo restores the typed prefix with its space.
                let typed = format!("Text|{}", keys.replace('\n', " "));
                if expected != [format!("Text|{keys}")] {
                    if keys.contains("$$") {
                        send_key(&session, "escape", ui::Modifiers::default());
                    }
                    send_key(&session, "z", cmd_mod());
                    assert_eq!(blocks(&session), [typed], "undo {keys:?}");
                }
                send_key(&session, "escape", ui::Modifiers::default());
            }
        }

        /// Each row types into a new empty paragraph. The six BlockSuite rules remove the
        /// delimiters and the typed space or Enter, and the next character keeps the mark,
        /// except after inline code. Every other input stays literal text.
        #[test]
        fn inline_markdown_typed_into_an_empty_paragraph_follows_blocksuite() {
            let session = open(1280, 800, PlaygroundOptions::default());
            let rows: &[(&str, &str, Option<&[(&str, &str)]>)] = &[
                ("**b** z", "bz", Some(&[("bz", "bold")])),
                ("**b**\nz", "bz", Some(&[("bz", "bold")])),
                ("__b__ z", "__b__ z", Some(&[("__b__ z", "")])),
                ("*i* z", "iz", Some(&[("iz", "italic")])),
                ("*i*\nz", "iz", Some(&[("iz", "italic")])),
                ("_i_ z", "_i_ z", Some(&[("_i_ z", "")])),
                ("~~s~~ z", "sz", Some(&[("sz", "strike")])),
                ("`c` z", "cz", Some(&[("c", "code"), ("z", "")])),
                ("`c`\nz", "cz", Some(&[("c", "code"), ("z", "")])),
                ("==h== z", "==h== z", Some(&[("==h== z", "")])),
                ("$e$ z", "$e$ z", Some(&[("$e$ z", "")])),
                ("$$e$$ z", " z", Some(&[(" ", "latex=e"), ("z", "")])),
                ("$$e$$\nz", " z", Some(&[(" ", "latex=e"), ("z", "")])),
                (
                    "[t](https://a.io) z",
                    "tz",
                    Some(&[("t", "link=https://a.io"), ("z", "")]),
                ),
                ("[t](note) z", "[t](note) z", Some(&[("[t](note) z", "")])),
                ("***bi*** z", "biz", Some(&[("biz", "bold,italic")])),
                ("~u~ z", "uz", Some(&[("uz", "underline")])),
                ("~u~\nz", "uz", Some(&[("uz", "underline")])),
                ("<u>u</u> z", "<u>u</u> z", Some(&[("<u>u</u> z", "")])),
                ("^s^ z", "^s^ z", Some(&[("^s^ z", "")])),
                ("https://a.io z", "https://a.io z", None),
                ("www.a.io z", "www.a.io z", None),
                ("a@b.io z", "a@b.io z", None),
                ("-> z", "-> z", Some(&[("-> z", "")])),
                ("<- z", "<- z", Some(&[("<- z", "")])),
                ("=> z", "=> z", Some(&[("=> z", "")])),
                ("... z", "... z", Some(&[("... z", "")])),
                ("(c) z", "(c) z", Some(&[("(c) z", "")])),
                ("\"q\" z", "\"q\" z", Some(&[("\"q\" z", "")])),
                (":smile: z", ":smile: z", Some(&[(":smile: z", "")])),
                ("[[ z", "@ z", None),
                ("@ z", "@ z", None),
                (
                    "**b**\u{3000}z",
                    "**b**\u{3000}z",
                    Some(&[("**b**\u{3000}z", "")]),
                ),
                (
                    "*i*\u{3000}z",
                    "*i*\u{3000}z",
                    Some(&[("*i*\u{3000}z", "")]),
                ),
                (
                    "~~s~~\u{3000}z",
                    "~~s~~\u{3000}z",
                    Some(&[("~~s~~\u{3000}z", "")]),
                ),
                (
                    "~u~\u{3000}z",
                    "~u~\u{3000}z",
                    Some(&[("~u~\u{3000}z", "")]),
                ),
                (
                    "`c`\u{3000}z",
                    "`c`\u{3000}z",
                    Some(&[("`c`\u{3000}z", "")]),
                ),
                (
                    "***bi***\u{3000}z",
                    "***bi***\u{3000}z",
                    Some(&[("***bi***\u{3000}z", "")]),
                ),
                (
                    "$$e$$\u{3000}z",
                    "$$e$$\u{3000}z",
                    Some(&[("$$e$$\u{3000}z", "")]),
                ),
                (
                    "[t](https://a.io)\u{3000}z",
                    "[t](https://a.io)\u{3000}z",
                    Some(&[("[t](https://a.io)\u{3000}z", "")]),
                ),
            ];
            for (keys, plain, expected_runs) in rows {
                show(&session, vec![("p", paragraph(""))]);
                set_caret(&session, "p", 0);
                type_keys(&session, keys);
                assert_eq!(blocks(&session), [format!("Text|{plain}")], "{keys:?}");
                if let Some(expected) = expected_runs {
                    assert_eq!(runs(&session, "p"), owned(expected), "{keys:?}");
                }
                send_key(&session, "escape", ui::Modifiers::default());
            }
        }

        /// One Undo after a rule restores the typed Markdown with its space, as in BlockSuite.
        /// A composing space writes nothing; a committed space, a whole input, and an input
        /// method commit that end in a space start the rule. Text typed after a moved caret
        /// beside an inline equation takes no `latex` mark.
        #[test]
        fn inline_markdown_undo_input_methods_and_equation_caret() {
            let session = open(1280, 800, PlaygroundOptions::default());
            show(&session, vec![("p", paragraph(""))]);
            set_caret(&session, "p", 0);
            type_keys(&session, "**b** ");
            assert_eq!(runs(&session, "p"), owned(&[("b", "bold")]));
            send_key(&session, "z", cmd_mod());
            assert_eq!(runs(&session, "p"), owned(&[("**b** ", "")]));

            show(&session, vec![("p", paragraph(""))]);
            set_caret(&session, "p", 0);
            type_keys(&session, "[t](https://a.io) ");
            assert_eq!(runs(&session, "p"), owned(&[("t", "link=https://a.io")]));
            send_key(&session, "z", cmd_mod());
            assert_eq!(runs(&session, "p"), owned(&[("[t](https://a.io) ", "")]));

            show(&session, vec![("p", paragraph("**b**"))]);
            set_caret(&session, "p", 5);
            compose(&session, " ");
            assert_eq!(runs(&session, "p"), owned(&[("**b**", "")]));
            commit_composition(&session);
            assert_eq!(runs(&session, "p"), owned(&[("b", "bold")]));

            // A whole input and an input method commit that end in a space start the rule.
            show(&session, vec![("p", paragraph(""))]);
            set_caret(&session, "p", 0);
            type_text(&session, "**b** ");
            assert_eq!(runs(&session, "p"), owned(&[("b", "bold")]));
            send_key(&session, "z", cmd_mod());
            assert_eq!(runs(&session, "p"), owned(&[("**b** ", "")]));

            show(&session, vec![("p", paragraph(""))]);
            set_caret(&session, "p", 0);
            compose(&session, "**b** ");
            assert_eq!(runs(&session, "p"), Vec::new());
            commit_composition(&session);
            assert_eq!(runs(&session, "p"), owned(&[("b", "bold")]));
            send_key(&session, "z", cmd_mod());
            assert_eq!(runs(&session, "p"), owned(&[("**b** ", "")]));

            show(&session, vec![("p", paragraph(""))]);
            set_caret(&session, "p", 0);
            type_text(&session, "**b**");
            type_text(&session, " ");
            assert_eq!(runs(&session, "p"), owned(&[("b", "bold")]));

            show(&session, vec![("p", paragraph(""))]);
            set_caret(&session, "p", 0);
            type_keys(&session, "a$$e$$ ");
            set_caret(&session, "p", 1);
            set_caret(&session, "p", 2);
            type_text(&session, "x");
            assert_eq!(
                runs(&session, "p"),
                owned(&[("a", ""), (" ", "latex=e"), ("x", "")])
            );
        }

        /// Each row puts the caret after text that a test wrote and types the rest, so `@`
        /// in a URL opens no menu. Only web URLs convert: `mailto:`, `tel:`, an empty host, a bad
        /// port, an IPv4 octet with a leading zero, or an unpaired parenthesis keeps the text
        /// literal on a space and on Enter.
        #[test]
        fn inline_link_converts_only_safe_urls_on_space_and_enter() {
            let session = open(1280, 800, PlaygroundOptions::default());
            let rows: &[(&str, &str, &[(&str, &str)])] = &[
                (
                    "[t](https://a.io)",
                    " z",
                    &[("t", "link=https://a.io"), ("z", "")],
                ),
                (
                    "[t](https://a.io)",
                    "\nz",
                    &[("t", "link=https://a.io"), ("z", "")],
                ),
                (
                    "a [r](https://a.io/R_(x))",
                    " z",
                    &[("a ", ""), ("r", "link=https://a.io/R_(x)"), ("z", "")],
                ),
                ("[t](备注)", " z", &[("[t](备注) z", "")]),
                ("[t]()", " z", &[("[t]() z", "")]),
                ("[](https://a.io)", " z", &[("[](https://a.io) z", "")]),
                (
                    "[t](javascript:alert(1))",
                    " z",
                    &[("[t](javascript:alert(1)) z", "")],
                ),
                (
                    "[t](https://a.io b)",
                    " z",
                    &[("[t](https://a.io b) z", "")],
                ),
                ("[t](https://a.io)x", " z", &[("[t](https://a.io)x z", "")]),
                ("[t](https://)", " z", &[("[t](https://) z", "")]),
                ("[t](https://)", "\n", &[("[t](https://)", "")]),
                (
                    "[t](https://a.io:bad)",
                    " z",
                    &[("[t](https://a.io:bad) z", "")],
                ),
                (
                    "[t](https://a.io:bad)",
                    "\n",
                    &[("[t](https://a.io:bad)", "")],
                ),
                ("[m](mailto:a@b.io)", " z", &[("[m](mailto:a@b.io) z", "")]),
                ("[m](mailto:a@b.io)", "\n", &[("[m](mailto:a@b.io)", "")]),
                (
                    "[c](tel:+1-555-0100)",
                    " z",
                    &[("[c](tel:+1-555-0100) z", "")],
                ),
                (
                    "[c](tel:+1-555-0100)",
                    "\n",
                    &[("[c](tel:+1-555-0100)", "")],
                ),
                (
                    "[t](https://010.0.0.1/)",
                    " z",
                    &[("[t](https://010.0.0.1/) z", "")],
                ),
                (
                    "[t](https://010.0.0.1/)",
                    "\n",
                    &[("[t](https://010.0.0.1/)", "")],
                ),
                (
                    "[t](https://a.io:8080/x))",
                    " z",
                    &[("[t](https://a.io:8080/x)) z", "")],
                ),
            ];
            for (written, keys, expected) in rows {
                show(&session, vec![("p", paragraph(written))]);
                set_caret(&session, "p", written.encode_utf16().count() as u64);
                type_keys(&session, keys);
                // An Enter that starts no rule splits the block as usual.
                let split = usize::from(*keys == "\n");
                assert_eq!(blocks(&session).len(), 1 + split, "{written:?} {keys:?}");
                assert_eq!(runs(&session, "p"), owned(expected), "{written:?} {keys:?}");
            }
        }

        /// BlockSuite `code-block.ts`: Backspace at the start of a code block selects the
        /// block, typing then writes nothing, and a second Backspace deletes it with no caret
        /// left behind. Inside the text, Backspace deletes a character.
        #[test]
        fn code_block_backspace_at_start_selects_then_deletes_the_block() {
            let session = open(1280, 800, PlaygroundOptions::default());
            let backspace = |session: &Session| {
                send_key(session, "backspace", ui::Modifiers::default());
            };
            let state = |session: &Session| {
                let selected = session.view(|view, _| view.block_selection().to_vec());
                let caret = session.view(|view, _| {
                    view.document_selection()
                        .map(|sel| (sel.focus.block_id.clone(), sel.focus.offset()))
                });
                (blocks(session), selected, caret)
            };
            type Row<'a> = (
                &'a str,
                Vec<(&'a str, BlockSpec)>,
                u64,
                &'a [&'a str],
                &'a [&'a str],
                &'a [&'a str],
            );
            let rows: Vec<Row> = vec![
                (
                    "empty, middle",
                    vec![
                        ("a", paragraph("a")),
                        ("c", code("")),
                        ("b", paragraph("b")),
                    ],
                    0,
                    &["Text|a", "Code|", "Text|b"],
                    &["c"],
                    &["Text|a", "Text|b"],
                ),
                (
                    "text, caret at start",
                    vec![
                        ("a", paragraph("a")),
                        ("c", code("xy")),
                        ("b", paragraph("b")),
                    ],
                    0,
                    &["Text|a", "Code|xy", "Text|b"],
                    &["c"],
                    &["Text|a", "Text|b"],
                ),
                (
                    "first block",
                    vec![("c", code("")), ("b", paragraph("b"))],
                    0,
                    &["Code|", "Text|b"],
                    &["c"],
                    &["Text|b"],
                ),
                (
                    "last block",
                    vec![("a", paragraph("a")), ("c", code(""))],
                    0,
                    &["Text|a", "Code|"],
                    &["c"],
                    &["Text|a"],
                ),
            ];
            for (name, doc, caret, first, selected, second) in rows {
                show(&session, doc);
                set_caret(&session, "c", caret);
                backspace(&session);
                type_keys(&session, "z");
                let blocks_first: Vec<String> = first.iter().map(|s| s.to_string()).collect();
                let selected: Vec<String> = selected.iter().map(|s| s.to_string()).collect();
                assert_eq!(state(&session), (blocks_first, selected, None), "{name}");
                backspace(&session);
                let blocks_second: Vec<String> = second.iter().map(|s| s.to_string()).collect();
                assert_eq!(state(&session), (blocks_second, Vec::new(), None), "{name}");
            }

            show(
                &session,
                vec![
                    ("a", paragraph("a")),
                    ("c", code("xy")),
                    ("b", paragraph("b")),
                ],
            );
            set_caret(&session, "c", 1);
            backspace(&session);
            assert_eq!(
                state(&session),
                (
                    vec!["Text|a".into(), "Code|y".into(), "Text|b".into()],
                    Vec::new(),
                    Some(("c".to_string(), 0)),
                ),
            );
            backspace(&session);
            let (_, selected, caret) = state(&session);
            assert_eq!((selected, caret), (vec!["c".to_string()], None));
        }
    }
}
