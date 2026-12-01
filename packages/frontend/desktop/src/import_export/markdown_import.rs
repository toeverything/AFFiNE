use anyhow::{Result, ensure};
use blocksuite_editor::clipboard::{Slice, SliceBlock};
use blocksuite_playground_doc::read::MAX_BLOCK_DEPTH;

use super::{markdown_escape::digit_prefix_len, markdown_inline};

pub(super) fn parse(source: &str) -> Result<Slice> {
    let normalized = source.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<_> = normalized.split('\n').collect();
    Ok(Slice::new("", "", parse_blocks(&lines, 0)?))
}

fn parse_blocks(lines: &[&str], depth: usize) -> Result<Vec<SliceBlock>> {
    ensure!(
        depth + 2 < MAX_BLOCK_DEPTH,
        "The lists are nested too deeply."
    );
    let mut blocks = Vec::new();
    let mut remaining = lines;
    while let Some((line, tail)) = remaining.split_first() {
        let trimmed = line.trim_start_matches(' ');
        let indent = line.len() - trimmed.len();
        if let Some(fence) = Fence::parse(trimmed) {
            let end = tail.iter().position(|line| fence.closes(line));
            let code = tail[..end.unwrap_or(tail.len())]
                .iter()
                .map(|line| {
                    let available = line.len() - line.trim_start_matches(' ').len();
                    &line[available.min(indent)..]
                })
                .collect::<Vec<_>>()
                .join("\n");
            let mut block = SliceBlock::plain_block(&code, blocks.len());
            block.flavour = "affine:code".into();
            if !fence.language.is_empty() {
                block.props.insert("language".into(), fence.language.into());
            }
            blocks.push(block);
            remaining = end.map_or(&[][..], |end| &tail[end + 1..]);
        } else if trimmed.trim_end() == "$$" {
            let count = tail
                .iter()
                .position(|line| line.trim() == "$$")
                .map_or(remaining.len(), |end| end + 2);
            if let Some(parsed) = Slice::from_markdown(&remaining[..count].join("\n")) {
                blocks.extend(parsed.content);
            }
            remaining = &remaining[count..];
        } else if let Some((mut parent, used)) = parse_list_item(remaining, indent) {
            let rest = &remaining[used..];
            let end = rest
                .iter()
                .position(|line| {
                    !line.trim().is_empty()
                        && line.len() - line.trim_start_matches(' ').len() <= indent
                })
                .unwrap_or(rest.len());
            if let Some(child_indent) = rest[..end]
                .iter()
                .filter(|line| !line.trim().is_empty())
                .map(|line| line.len() - line.trim_start_matches(' ').len())
                .min()
            {
                let children: Vec<_> = rest[..end]
                    .iter()
                    .map(|line| {
                        let available = line.len() - line.trim_start_matches(' ').len();
                        &line[available.min(child_indent)..]
                    })
                    .collect();
                parent.children = parse_blocks(&children, depth + 1)?;
            }
            blocks.push(parent);
            remaining = &rest[end..];
        } else {
            let count = 1 + tail
                .iter()
                .take_while(|line| {
                    let line = line.trim_start_matches(' ');
                    list_prefix_len(line).is_none()
                        && Fence::parse(line).is_none()
                        && line.trim_end() != "$$"
                })
                .count();
            blocks.extend(parse_paragraphs(&remaining[..count]));
            remaining = &remaining[count..];
        }
    }
    Ok(blocks)
}

fn list_prefix_len(line: &str) -> Option<usize> {
    if matches!(line.as_bytes().get(..2), Some(b"- " | b"+ " | b"* ")) {
        let task = matches!(line.as_bytes().get(2..6), Some(b"[ ] " | b"[x] " | b"[X] "));
        return Some(if task { 6 } else { 2 });
    }
    let digits = digit_prefix_len(line);
    (digits > 0 && line.as_bytes().get(digits..digits + 2) == Some(b". ")).then_some(digits + 2)
}

fn parse_list_item(lines: &[&str], indent: usize) -> Option<(SliceBlock, usize)> {
    let first = lines.first()?.get(indent..)?;
    let prefix_len = list_prefix_len(first)?;
    let (marker, mut text) = first.split_at(prefix_len);
    let is_task = matches!(
        marker.as_bytes().get(2..6),
        Some(b"[ ] " | b"[x] " | b"[X] ")
    );
    let continuation_indent = indent + if is_task { 2 } else { prefix_len };
    let mut source = if is_task && marker.starts_with('+') {
        format!("-{}", &marker[1..])
    } else {
        marker.to_owned()
    };
    let mut used = 1;
    for next in &lines[1..] {
        let Some(body) = text.strip_suffix("  ") else {
            break;
        };
        let Some(next) = next.get(continuation_indent..).filter(|tail| {
            next[..continuation_indent].bytes().all(|byte| byte == b' ')
                && (!tail.trim().is_empty() || tail.ends_with("  "))
        }) else {
            break;
        };
        let protected = markdown_inline::protect(body);
        if used == 1
            && !body.trim().is_empty()
            && !Slice::from_markdown(&format!("{source}{protected}")).is_some_and(|parsed| {
                parsed
                    .content
                    .first()
                    .is_some_and(|block| block.flavour == "affine:list")
            })
        {
            return None;
        }
        if Fence::parse(next.trim_start()).is_some()
            || !is_paragraph_line(&markdown_inline::protect(next))
        {
            break;
        }
        source.push_str(&protected);
        source.push_str(markdown_inline::HARD_BREAK);
        text = next;
        used += 1;
    }
    source.push_str(&markdown_inline::protect(text));
    let mut blocks = read_protected(&source);
    let block = blocks.pop()?;
    (block.flavour == "affine:list").then_some((block, used))
}

fn parse_paragraphs(lines: &[&str]) -> Vec<SliceBlock> {
    let lines: Vec<_> = lines
        .iter()
        .map(|line| markdown_inline::protect(line))
        .collect();
    let mut source = lines.first().cloned().unwrap_or_default();
    for (index, pair) in lines.windows(2).enumerate() {
        let [previous, next] = pair else { continue };
        if previous.ends_with("  ")
            && !is_table_start(&lines[index..])
            && !is_table_start(&lines[index + 1..])
            && is_paragraph_line(previous)
            && is_paragraph_line(next)
        {
            source.truncate(source.len() - 2);
            source.push_str(markdown_inline::HARD_BREAK);
        } else {
            source.push('\n');
        }
        source.push_str(next);
    }
    read_protected(&source)
}

fn is_table_start(lines: &[String]) -> bool {
    let [first, second, ..] = lines else {
        return false;
    };
    first.trim_start().starts_with('|')
        && second.trim_start().starts_with('|')
        && Slice::from_markdown(&format!("{first}\n{second}")).is_some_and(|parsed| {
            parsed
                .content
                .iter()
                .any(|block| block.flavour == "affine:table")
        })
}

fn is_paragraph_line(line: &str) -> bool {
    if line.trim().is_empty() {
        return line.ends_with("  ");
    }
    Slice::from_markdown(line).is_some_and(|parsed| {
        matches!(parsed.content.as_slice(), [block]
            if block.flavour == "affine:paragraph"
                && block.props.get("type").and_then(serde_json::Value::as_str) == Some("text"))
    })
}

fn read_protected(source: &str) -> Vec<SliceBlock> {
    let Some(parsed) = Slice::from_markdown(source) else {
        return Vec::new();
    };
    fn restore(block: &mut SliceBlock) {
        block.props.values_mut().for_each(markdown_inline::restore);
        block.children.iter_mut().for_each(restore);
    }
    let mut blocks = parsed.content;
    blocks.iter_mut().for_each(restore);
    blocks
}

struct Fence<'a> {
    marker: u8,
    count: usize,
    language: &'a str,
}

impl<'a> Fence<'a> {
    fn parse(line: &'a str) -> Option<Self> {
        let marker = *line.as_bytes().first()?;
        if !matches!(marker, b'`' | b'~') {
            return None;
        }
        let count = line.bytes().take_while(|byte| *byte == marker).count();
        if count < 3 {
            return None;
        }
        let info = &line[count..];
        if marker == b'`' && info.contains('`') {
            return None;
        }
        let language = info.split_whitespace().next().unwrap_or_default();
        Some(Self {
            marker,
            count,
            language,
        })
    }

    fn closes(&self, line: &str) -> bool {
        let line = line.trim_start_matches(' ');
        let count = line.bytes().take_while(|byte| *byte == self.marker).count();
        count >= self.count && line[count..].trim().is_empty()
    }
}

#[cfg(test)]
mod tests {
    use anyhow::{Context as _, Result};

    use super::parse;

    #[test]
    fn escaped_punctuation_stays_literal_in_block_math() -> Result<()> {
        let blocks = parse("$$\n- x\n1. x\n```\n\\# x\n$$\n\n\\# Text")?.content;
        let [math, paragraph] = blocks.as_slice() else {
            anyhow::bail!("Expected a math block and a paragraph.");
        };
        assert_eq!(math.flavour, "affine:latex");
        assert_eq!(
            math.props.get("latex").context("Math source")?.as_str(),
            Some("- x\n1. x\n```\n\\# x")
        );
        assert_eq!(paragraph.plain(), "# Text");
        Ok(())
    }

    #[test]
    fn task_continuation_keeps_leading_break_and_nested_child() -> Result<()> {
        let blocks = parse("- [x]   \n  \\# Title  \n  - Child")?.content;
        let [task] = blocks.as_slice() else {
            anyhow::bail!("Expected one task item.");
        };
        assert_eq!(task.flavour, "affine:list");
        assert_eq!(task.plain(), "\n# Title");
        let [child] = task.children.as_slice() else {
            anyhow::bail!("Expected one nested list item.");
        };
        assert_eq!(child.flavour, "affine:list");
        assert_eq!(child.plain(), "Child");
        Ok(())
    }

    #[test]
    fn escaped_inline_text_avoids_markup_and_preserves_verbatim_spans() -> Result<()> {
        use y_octo::{Any, TextDeltaOp, TextInsert};

        let source = format!(
            "{}\n\n{}\n\n{}\n\n{}",
            r"\[draft\] \*note\* \_private\_ \~fine\~ \` \| \$ \\ \a",
            format_args!("{} \u{e000}\u{e001}", r"\# marker"),
            "+ [X] \\# Task\n* [ ] \\+ Task",
            r"> **\[bold\]** [\[link\]](https://example.com/a) `\*code\*` $\alpha_\{1\}$"
        );
        let blocks = parse(&source)?.content;
        let [plain, private, checked, unchecked, quote] = blocks.as_slice() else {
            anyhow::bail!("Expected two paragraphs, two task items, and one quote.");
        };
        assert_eq!(
            plain.plain(),
            "[draft] *note* _private_ ~fine~ \x60 | $ \\ \\a"
        );
        assert_eq!(private.plain(), "# marker \u{e000}\u{e001}");
        for (item, text, checked) in [(checked, "# Task", true), (unchecked, "+ Task", false)] {
            assert_eq!(item.flavour, "affine:list");
            assert_eq!(
                item.props.get("type").and_then(serde_json::Value::as_str),
                Some("todo")
            );
            assert_eq!(
                item.props
                    .get("checked")
                    .and_then(serde_json::Value::as_bool),
                Some(checked)
            );
            assert_eq!(item.plain(), text);
        }
        let delta = quote.delta();
        for (label, mark, expected) in [
            ("[bold]", "bold", Any::True),
            (
                "[link]",
                "link",
                Any::String("https://example.com/a".into()),
            ),
            (r"\*code\*", "code", Any::True),
            (" ", "latex", Any::String(r"\alpha_\{1\}".into())),
        ] {
            assert!(
                delta.iter().any(|op| matches!(op,
                    TextDeltaOp::Insert { insert: TextInsert::Text(text), format: Some(attrs) }
                        if text == label && attrs.get(mark) == Some(&expected)
                )),
                "{label}: {delta:?}"
            );
        }
        Ok(())
    }
}
