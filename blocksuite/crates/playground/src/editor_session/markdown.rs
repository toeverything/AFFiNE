use blocksuite_playground_doc::{
    DocResult,
    read::{BlockContent, RichText},
    schema::{BlockSpec, ListType, ParagraphType},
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
        "-" | "*" | "+" => return Some(list(ListType::Bulleted, false, None)),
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

fn match_inline_link(line: &str) -> Option<InlineMatch> {
    let without_close = line.strip_suffix(')')?;
    let sep = without_close.rfind("](")?;
    let url = &without_close[sep + 2..];
    if url.is_empty() || url.contains(')') {
        return None;
    }
    let before_sep = &without_close[..sep];
    let open = before_sep.rfind('[')?;
    let label = &before_sep[open + 1..];
    if label.is_empty() || label.contains('[') || label.contains(']') {
        return None;
    }
    Some(InlineMatch {
        start_byte: open,
        open_bytes: 1,
        target_bytes: label.len(),
        close_bytes: 2 + url.len() + 1,
        attrs: TextAttributes::from([("link".into(), Any::String(url.to_string()))]),
        replace_with_embed_space: false,
    })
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
        let authority = rest.split(['/', '?', '#']).next()?;
        let address = authority.rsplit('@').next()?.split(':').next()?;
        // The URL parser expands abbreviated and hexadecimal IPv4 addresses.
        if address.split('.').count() != 4
            || !address.split('.').all(|octet| {
                octet.bytes().all(|byte| byte.is_ascii_digit()) && octet.parse::<u8>().is_ok()
            })
        {
            return None;
        }
    } else if host != "localhost" {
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
        if !valid_labels || !valid_tld {
            return None;
        }
    }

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

impl PlaygroundView {
    pub(super) fn apply_markdown(
        &mut self,
        sel: &DocumentSelection,
        typed: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        if !sel.empty()
            || self.editor.preedit.is_some()
            || (!typed.ends_with(' ') && !typed.ends_with('\n'))
        {
            return Ok(false);
        }
        let is_enter = typed.ends_with('\n');
        let typed_body = &typed[..typed.len() - 1];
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
        let index = TextBiIndex::new(&rich.plain);
        let byte = index.utf16_to_utf8_clamped(offset);
        let before_caret = &rich.plain[..byte];

        // 1. Block-level Markdown prefix (only on the first line of the block).
        if !before_caret.contains('\n') && !typed_body.contains('\n') {
            let mut prefix = before_caret.to_owned();
            prefix.push_str(typed);
            if let Some(spec) = markdown_block(&prefix) {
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
                if allowed && let Some((parent, slot)) = parent_of(&snapshot, id) {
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
                    let page = self.page_mut()?;
                    let before = sel.snapshot(page)?;
                    let commit = page.structural_edit(now, |page| {
                        if offset > 0 {
                            page.remove_text(id, "prop:text", 0, offset, now)?;
                        }
                        if divider || code {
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
                        } else {
                            page.convert_markdown_block(id, &replacement, spec, now)?;
                        }
                        Ok(())
                    })?;
                    if commit.is_some() {
                        page.set_undo_selection_snapshot(before)?;
                    }
                    self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(focus, 0)));
                    self.editor.pending_marks.clear();
                    self.editor.last_typing = None;
                    self.did_edit(commit, None, w, cx);
                    return Ok(true);
                }
            }
        }

        // 2. Inline Markdown rules (ASCII space or Enter, outside inline code).
        let caret_marks = self.insertion_marks(&sel.focus)?;
        if caret_marks.get("code") == Some(&Any::True) {
            return Ok(false);
        }
        let mut combined = before_caret.to_owned();
        combined.push_str(typed_body);
        let combined_index = TextBiIndex::new(&combined);
        let line_start_byte = combined.rfind('\n').map_or(0, |pos| pos + 1);
        let line = &combined[line_start_byte..];

        // 2a. Block equation trigger: `$$$$` + Space or Enter inserts an `affine:latex` block below
        // and opens the equation editor immediately.
        if match_inline_latex_content(line).is_none()
            && line.ends_with("$$$$")
            && let Some((parent, slot)) = parent_of(&snapshot, id)
        {
            let match_start_byte = line_start_byte + line.len() - 4;
            let match_start_utf16 = combined_index.utf8_to_utf16(match_start_byte);
            let outer_marks =
                self.insertion_marks(&DocPoint::new(id, match_start_utf16.min(offset)))?;
            let now_ms = self.now_ms(cx);
            let now = now_ms as u64;
            let pre_insert = if is_enter { typed_body } else { typed };
            let pre_insert_utf16 = pre_insert.encode_utf16().count() as u64;
            if !pre_insert.is_empty() {
                let page = self.page_mut()?;
                let mut pre_delta = Vec::new();
                if offset > 0 {
                    pre_delta.push(TextDeltaOp::Retain {
                        retain: offset,
                        format: None,
                    });
                }
                pre_delta.push(TextDeltaOp::Insert {
                    insert: TextInsert::Text(pre_insert.into()),
                    format: (!outer_marks.is_empty()).then(|| outer_marks.clone()),
                });
                let pre_commit = page.apply_text_delta(id, "prop:text", &pre_delta, now)?;
                if let (Some(c), Some(page_id)) = (pre_commit, self.page_id.clone()) {
                    self.send_page_update(&page_id, c.update);
                }
            }
            let latex_block_id = self.fresh_block_id();
            let remove_len = 4 + u64::from(!is_enter);
            let page = self.page_mut()?;
            let undo_sel = page.capture_selection_snapshot(
                id,
                offset + pre_insert_utf16,
                id,
                offset + pre_insert_utf16,
            )?;
            page.stop_capturing()?;
            let commit = page.structural_edit(now, |page| {
                page.remove_text(id, "prop:text", match_start_utf16, remove_len, now)?;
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
            self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(
                id,
                match_start_utf16,
            )));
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

        let Some(matched) = match_inline_markdown(line).or_else(|| {
            if typed == " " && line_start_byte == 0 {
                match_bare_url(line, &rich.delta)
            } else {
                None
            }
        }) else {
            return Ok(false);
        };
        let match_start_byte = line_start_byte + matched.start_byte;
        let match_start_utf16 = combined_index.utf8_to_utf16(match_start_byte);
        let open_utf16 = combined[match_start_byte..match_start_byte + matched.open_bytes]
            .encode_utf16()
            .count() as u64;
        let target_start_byte = match_start_byte + matched.open_bytes;
        let target_utf16 = combined[target_start_byte..target_start_byte + matched.target_bytes]
            .encode_utf16()
            .count() as u64;
        let close_start_byte = target_start_byte + matched.target_bytes;
        let close_utf16 = combined[close_start_byte..close_start_byte + matched.close_bytes]
            .encode_utf16()
            .count() as u64;

        let mut outer_marks =
            self.insertion_marks(&DocPoint::new(id, match_start_utf16.min(offset)))?;
        for key in matched.attrs.keys() {
            outer_marks.remove(key);
        }

        let now = self.now_ms(cx) as u64;
        let pre_insert = if is_enter { typed_body } else { typed };
        let pre_insert_utf16 = pre_insert.encode_utf16().count() as u64;

        // Commit any newly typed characters (and trailing ASCII space) before `stop_capturing`,
        // so one Undo restores the raw markdown with its trailing space (e.g. `**bold** `),
        // and the trailing space already carries `outer_marks` without the newly added mark.
        if !pre_insert.is_empty() {
            let page = self.page_mut()?;
            let mut pre_delta = Vec::new();
            if offset > 0 {
                pre_delta.push(TextDeltaOp::Retain {
                    retain: offset,
                    format: None,
                });
            }
            pre_delta.push(TextDeltaOp::Insert {
                insert: TextInsert::Text(pre_insert.into()),
                format: (!outer_marks.is_empty()).then(|| outer_marks.clone()),
            });
            let pre_commit = page.apply_text_delta(id, "prop:text", &pre_delta, now)?;
            if let (Some(c), Some(page_id)) = (pre_commit, self.page_id.clone()) {
                self.send_page_update(&page_id, c.update);
            }
        }

        let page = self.page_mut()?;
        let undo_sel = page.capture_selection_snapshot(
            id,
            offset + pre_insert_utf16,
            id,
            offset + pre_insert_utf16,
        )?;
        page.stop_capturing()?;

        let mut delta = Vec::new();
        if match_start_utf16 > 0 {
            delta.push(TextDeltaOp::Retain {
                retain: match_start_utf16,
                format: None,
            });
        }
        let new_caret = if matched.replace_with_embed_space {
            let total_del = open_utf16 + target_utf16 + close_utf16;
            delta.push(TextDeltaOp::Delete { delete: total_del });
            delta.push(TextDeltaOp::Insert {
                insert: TextInsert::Text(" ".into()),
                format: Some(matched.attrs.clone()),
            });
            match_start_utf16 + 1 + u64::from(!is_enter)
        } else {
            if open_utf16 > 0 {
                delta.push(TextDeltaOp::Delete { delete: open_utf16 });
            }
            delta.push(TextDeltaOp::Retain {
                retain: target_utf16,
                format: Some(matched.attrs.clone()),
            });
            if close_utf16 > 0 {
                delta.push(TextDeltaOp::Delete {
                    delete: close_utf16,
                });
            }
            offset + pre_insert_utf16 - open_utf16 - close_utf16
        };

        let commit = page.apply_text_delta(id, "prop:text", &delta, now)?;
        if commit.is_some() {
            page.set_undo_selection_snapshot(undo_sel)?;
        }
        page.stop_capturing()?;

        let is_empty_inline_latex = matched.replace_with_embed_space
            && matched.attrs.get("latex") == Some(&Any::String(String::new()));
        self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(id, new_caret)));
        self.editor.pending_marks.clear();
        if is_enter {
            for key in matched.attrs.keys() {
                self.editor.pending_marks.insert(key.clone(), None);
            }
        }
        self.editor.last_typing = None;
        if is_empty_inline_latex {
            let before_input = self.link_input_state();
            let now_ms = self.now_ms(cx);
            self.overlays.open_equation_editor(
                crate::overlays::EquationTarget::Inline {
                    block_id: id.clone(),
                    utf16_offset: match_start_utf16,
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
