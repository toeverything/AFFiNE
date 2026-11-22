use std::{borrow::Cow, collections::BTreeMap, fmt::Write};

use serde_json::json;
use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

use super::{
    BlockSpec, ListType, ParagraphType, Slice, SliceBlock, escape,
    html_entities::{decode_html_entities, decode_html_entities_attr},
    sanitize::{sanitize_url, split_html_tag, strip_dangerous_html},
    table_html::TableBlock,
    text_value,
};

fn inline_delta_html(block: &SliceBlock) -> String {
    let mut inner = String::new();
    for op in block.delta() {
        let TextDeltaOp::Insert {
            insert: TextInsert::Text(s),
            format,
        } = op
        else {
            continue;
        };
        let mut s = escape(&s);
        if let Some(attrs) = format {
            for (mark, tag) in [
                ("bold", "strong"),
                ("italic", "em"),
                ("underline", "u"),
                ("strike", "s"),
                ("code", "code"),
            ] {
                if attrs.get(mark) == Some(&Any::True) {
                    s = format!("<{tag}>{s}</{tag}>");
                }
            }
            if let Some(Any::String(link)) = attrs.get("link")
                && let Some(clean) = sanitize_url(link)
            {
                s = format!("<a href=\"{}\">{s}</a>", escape(&clean));
            }
        }
        inner += &s;
    }
    inner
}

fn list_container_tag(block: &SliceBlock) -> Option<&'static str> {
    match block.spec() {
        BlockSpec::List { list_type, .. } => Some(if list_type == ListType::Numbered {
            "ol"
        } else {
            "ul"
        }),
        _ => None,
    }
}

/// Serialize a tree of `SliceBlock`s into HTML, grouping consecutive sibling list items
/// of the same type into one `<ul>`/`<ol>` and nesting child lists inside their parent `<li>`.
pub(super) fn blocks_html(blocks: &[SliceBlock]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < blocks.len() {
        if let Some(tag) = list_container_tag(&blocks[i]) {
            let _ = write!(out, "<{tag}>");
            while i < blocks.len() && list_container_tag(&blocks[i]) == Some(tag) {
                let inner = inline_delta_html(&blocks[i]);
                let children = blocks_html(&blocks[i].children);
                let _ = write!(out, "<li>{inner}{children}</li>");
                i += 1;
            }
            let _ = write!(out, "</{tag}>");
            continue;
        }
        let block = &blocks[i];
        let inner = inline_delta_html(block);
        let rendered = match block.spec() {
            BlockSpec::Code { .. } => format!("<pre><code>{inner}</code></pre>"),
            BlockSpec::Divider => "<hr>".into(),
            BlockSpec::Paragraph { paragraph_type, .. } => {
                let tag = match paragraph_type {
                    ParagraphType::Text => "p",
                    ParagraphType::Quote => "blockquote",
                    h => h.as_str(),
                };
                format!("<{tag}>{inner}</{tag}>")
            }
            _ => inner,
        };
        out.push_str(&rendered);
        if !block.children.is_empty() {
            out.push_str(&blocks_html(&block.children));
        }
        i += 1;
    }
    out
}

const URI_ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+-$";

struct Width {
    bits: usize,
    left: usize,
}

impl Width {
    fn consume(&mut self) {
        self.left -= 1;
        if self.left == 0 {
            self.left = 1 << self.bits;
            self.bits += 1;
        }
    }
}

struct LiteralTable {
    ascii: [u32; 128],
    // Open-addressed table for `u >= 128`. `code == 0` marks an empty slot.
    extra: Vec<(u16, u32)>,
    extra_len: usize,
}

impl LiteralTable {
    fn new() -> Self {
        Self {
            ascii: [0; 128],
            extra: Vec::new(),
            extra_len: 0,
        }
    }

    #[inline(always)]
    fn get_or_insert(&mut self, unit: u16, next: &mut u32) -> (u32, bool) {
        if unit < 128 {
            let slot = &mut self.ascii[unit as usize];
            if *slot != 0 {
                return (*slot, false);
            }
            let code = *next;
            *next += 1;
            *slot = code;
            return (code, true);
        }
        self.get_or_insert_non_ascii(unit, next)
    }

    #[cold]
    fn get_or_insert_non_ascii(&mut self, unit: u16, next: &mut u32) -> (u32, bool) {
        if self.extra.is_empty() {
            self.extra.resize(64, (0, 0));
        } else if (self.extra_len + 1) * 10 >= self.extra.len() * 7 {
            let new_cap = self.extra.len() * 2;
            let mut grown = vec![(0u16, 0u32); new_cap];
            let mask = new_cap - 1;
            for &(k, v) in &self.extra {
                if v == 0 {
                    continue;
                }
                let mut idx = (k as usize).wrapping_mul(0x9e37) & mask;
                while grown[idx].1 != 0 {
                    idx = (idx + 1) & mask;
                }
                grown[idx] = (k, v);
            }
            self.extra = grown;
        }
        let mask = self.extra.len() - 1;
        let mut idx = (unit as usize).wrapping_mul(0x9e37) & mask;
        loop {
            let (k, v) = self.extra[idx];
            if v == 0 {
                let code = *next;
                *next += 1;
                self.extra[idx] = (unit, code);
                self.extra_len += 1;
                return (code, true);
            }
            if k == unit {
                return (v, false);
            }
            idx = (idx + 1) & mask;
        }
    }
}

trait CodeDict {
    fn probe(&self, previous: u32, unit: u16) -> Result<u32, usize>;
    fn insert_at(&mut self, idx: usize, previous: u32, unit: u16, code: u32);
}

#[inline(always)]
fn hash_code_pair(previous: u32, unit: u16, shift: u32) -> usize {
    let key = (u64::from(previous) << 16) | u64::from(unit);
    (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> shift) as usize
}

/// Compact 8-byte/slot open-addressed dictionary for inputs with `< 2^24` codes.
/// Layout: `[previous: 24b | unit: 16b | code: 24b]`. `previous >= 3` makes `0` an empty sentinel.
struct PackedCodeTable {
    slots: Vec<u64>,
    len: usize,
    threshold: usize,
    shift: u32,
}

impl PackedCodeTable {
    const CODE_MASK: u64 = 0x00ff_ffff;
    const KEY_MASK: u64 = !Self::CODE_MASK;

    fn with_capacity(initial_cap: usize) -> Self {
        let cap = initial_cap.max(64).next_power_of_two();
        Self {
            slots: vec![0; cap],
            len: 0,
            threshold: (cap * 7) / 10,
            shift: 64 - cap.trailing_zeros(),
        }
    }

    #[cold]
    fn grow(&mut self) {
        let new_cap = self.slots.len() * 2;
        let new_shift = self.shift - 1;
        let mask = new_cap - 1;
        let mut grown = vec![0u64; new_cap];
        for &slot in &self.slots {
            if slot == 0 {
                continue;
            }
            let key = slot >> 24;
            let mut idx = (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> new_shift) as usize;
            while grown[idx] != 0 {
                idx = (idx + 1) & mask;
            }
            grown[idx] = slot;
        }
        self.slots = grown;
        self.shift = new_shift;
        self.threshold = (new_cap * 7) / 10;
    }
}

impl CodeDict for PackedCodeTable {
    #[inline(always)]
    fn probe(&self, previous: u32, unit: u16) -> Result<u32, usize> {
        let key_bits = (u64::from(previous) << 40) | (u64::from(unit) << 24);
        let mask = self.slots.len() - 1;
        let mut idx = hash_code_pair(previous, unit, self.shift);
        loop {
            let slot = self.slots[idx];
            if (slot & Self::KEY_MASK) == key_bits {
                return Ok((slot & Self::CODE_MASK) as u32);
            }
            if slot == 0 {
                return Err(idx);
            }
            idx = (idx + 1) & mask;
        }
    }

    #[inline(always)]
    fn insert_at(&mut self, idx: usize, previous: u32, unit: u16, code: u32) {
        let key_bits = (u64::from(previous) << 40) | (u64::from(unit) << 24);
        self.slots[idx] = key_bits | u64::from(code);
        self.len += 1;
        if self.len >= self.threshold {
            self.grow();
        }
    }
}

#[derive(Clone, Copy)]
struct WideCodeSlot {
    key: u64,
    code: u32,
}

struct WideCodeTable {
    slots: Vec<WideCodeSlot>,
    len: usize,
    threshold: usize,
    shift: u32,
}

impl WideCodeTable {
    fn with_capacity(initial_cap: usize) -> Self {
        let cap = initial_cap.max(64).next_power_of_two();
        Self {
            slots: vec![WideCodeSlot { key: 0, code: 0 }; cap],
            len: 0,
            threshold: (cap * 7) / 10,
            shift: 64 - cap.trailing_zeros(),
        }
    }

    #[cold]
    fn grow(&mut self) {
        let new_cap = self.slots.len() * 2;
        let new_shift = self.shift - 1;
        let mask = new_cap - 1;
        let mut grown = vec![WideCodeSlot { key: 0, code: 0 }; new_cap];
        for &slot in &self.slots {
            if slot.key == 0 {
                continue;
            }
            let mut idx = (slot.key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> new_shift) as usize;
            while grown[idx].key != 0 {
                idx = (idx + 1) & mask;
            }
            grown[idx] = slot;
        }
        self.slots = grown;
        self.shift = new_shift;
        self.threshold = (new_cap * 7) / 10;
    }
}

impl CodeDict for WideCodeTable {
    #[inline(always)]
    fn probe(&self, previous: u32, unit: u16) -> Result<u32, usize> {
        let key = (u64::from(previous) << 16) | u64::from(unit);
        let mask = self.slots.len() - 1;
        let mut idx = hash_code_pair(previous, unit, self.shift);
        loop {
            let slot = self.slots[idx];
            if slot.key == key {
                return Ok(slot.code);
            }
            if slot.key == 0 {
                return Err(idx);
            }
            idx = (idx + 1) & mask;
        }
    }

    #[inline(always)]
    fn insert_at(&mut self, idx: usize, previous: u32, unit: u16, code: u32) {
        let key = (u64::from(previous) << 16) | u64::from(unit);
        self.slots[idx] = WideCodeSlot { key, code };
        self.len += 1;
        if self.len >= self.threshold {
            self.grow();
        }
    }
}

fn encode_utf16_units(
    units: impl Iterator<Item = u16>,
    len_hint: usize,
    mut codes: impl CodeDict,
) -> String {
    let mut out = String::with_capacity((len_hint / 8).clamp(16, 65536));
    let mut bit_buf = 0u64;
    let mut used = 0u32;
    let mut write = |count: usize, code: usize| {
        let count = count as u32;
        let rev = (code as u32).reverse_bits().wrapping_shr(32 - count);
        bit_buf = (bit_buf << count) | u64::from(rev);
        used += count;
        while used >= 6 {
            used -= 6;
            out.push(URI_ALPHABET[((bit_buf >> used) & 0x3f) as usize] as char);
        }
    };
    let mut width = Width { bits: 2, left: 2 };
    let mut literals = LiteralTable::new();
    let mut next = 3u32;
    let mut last: Option<u32> = None;
    // A newly created literal cannot match any prior phrase, so it is always emitted on the next step or at EOF.
    let mut pending_fresh: Option<(u32, u16)> = None;
    let mut emit = |code: u32, width: &mut Width, pending_fresh: &mut Option<(u32, u16)>| {
        if let Some((fresh_code, unit)) = *pending_fresh
            && fresh_code == code
        {
            *pending_fresh = None;
            let wide = unit > 255;
            write(width.bits, usize::from(wide));
            write(if wide { 16 } else { 8 }, unit as usize);
            width.consume();
        } else {
            write(width.bits, code as usize);
        }
        width.consume();
    };
    for u in units {
        let (literal, is_fresh) = literals.get_or_insert(u, &mut next);
        let Some(previous) = last else {
            last = Some(literal);
            if is_fresh {
                pending_fresh = Some((literal, u));
            }
            continue;
        };
        match codes.probe(previous, u) {
            Ok(code) => {
                last = Some(code);
            }
            Err(slot_idx) => {
                emit(previous, &mut width, &mut pending_fresh);
                codes.insert_at(slot_idx, previous, u, next);
                next += 1;
                last = Some(literal);
                if is_fresh {
                    pending_fresh = Some((literal, u));
                }
            }
        }
    }
    if let Some(code) = last {
        emit(code, &mut width, &mut pending_fresh);
    }
    write(width.bits, 2);
    write(6, 0);
    out
}

fn encode_with_dict(s: &str, codes: impl CodeDict) -> String {
    if s.is_ascii() {
        encode_utf16_units(s.bytes().map(u16::from), s.len(), codes)
    } else {
        encode_utf16_units(s.encode_utf16(), s.len(), codes)
    }
}

/// LZ-String's URI component format uses UTF-16 symbols and writes code bits
/// least-significant first into six-bit, most-significant-first characters.
pub fn encode_html_snapshot(s: &str) -> String {
    if s.is_empty() {
        return "Q".to_owned();
    }
    let init_cap = (s.len() / 16).clamp(64, 65536);
    if s.len() <= 16_000_000 {
        encode_with_dict(s, PackedCodeTable::with_capacity(init_cap))
    } else {
        encode_with_dict(s, WideCodeTable::with_capacity(init_cap))
    }
}

pub fn decode_html_snapshot(s: &str) -> Option<String> {
    let mut bits = s
        .bytes()
        .map(|b| URI_ALPHABET.iter().position(|v| *v == b))
        .flat_map(|v| (0..6).rev().map(move |n| v.map(|v| v >> n & 1)));
    let mut read = |count| -> Option<usize> {
        let mut value = 0;
        for bit in 0..count {
            value |= bits.next()?? << bit;
        }
        Some(value)
    };
    let first = match read(2)? {
        0 => read(8)?,
        1 => read(16)?,
        2 => return Some(String::new()),
        _ => return None,
    };
    let mut out = vec![first as u16];
    let mut dict = vec![(0, 0); 3];
    dict.push((0, 1));
    let mut previous = (0, 1);
    let mut width = Width { bits: 3, left: 4 };
    loop {
        let start = out.len();
        let code = read(width.bits)?;
        if code == 2 {
            return String::from_utf16(&out).ok();
        }
        let entry = if code < 2 {
            out.push(read(if code == 0 { 8 } else { 16 })? as u16);
            dict.push((start, 1));
            width.consume();
            (start, 1)
        } else {
            let special = code == dict.len();
            let (pos, len) = if special { previous } else { *dict.get(code)? };
            if len == 0 || start.checked_add(len + 1)? > 16 * 1024 * 1024 {
                return None;
            }
            out.extend_from_within(pos..pos + len);
            if special {
                out.push(out[pos]);
            }
            (start, out.len() - start)
        };
        dict.push((previous.0, previous.1 + 1));
        width.consume();
        previous = entry;
    }
}

fn attr<'a>(mut attrs: &'a str, key: &str) -> Option<Cow<'a, str>> {
    while !attrs.trim().is_empty() {
        attrs = attrs.trim_start();
        let end = attrs
            .find(|c: char| c.is_whitespace() || c == '=')
            .unwrap_or(attrs.len());
        let name = &attrs[..end];
        attrs = attrs[end..].trim_start();
        let Some(after) = attrs.strip_prefix('=') else {
            continue;
        };
        attrs = after.trim_start();
        let quote = attrs.chars().next()?;
        let (value, rest) = if matches!(quote, '\'' | '"') {
            attrs[1..].split_once(quote)?
        } else {
            let end = attrs.find(char::is_whitespace).unwrap_or(attrs.len());
            attrs.split_at(end)
        };
        if name.eq_ignore_ascii_case(key) {
            return Some(decode_html_entities_attr(value));
        }
        attrs = rest;
    }
    None
}

fn delta_is_whitespace_only(delta: &[TextDeltaOp]) -> bool {
    delta.iter().all(|op| match op {
        TextDeltaOp::Insert {
            insert: TextInsert::Text(t),
            ..
        } => t.chars().all(char::is_whitespace),
        _ => false,
    })
}

pub(super) fn parse_html_blocks(raw_html: &str) -> Option<Slice> {
    let cleaned = strip_dangerous_html(raw_html);
    let mut html = cleaned.as_str();
    let mut blocks = Vec::new();
    let mut li_stack: Vec<SliceBlock> = Vec::new();
    let mut current: Option<SliceBlock> = None;
    let mut li_has_p = false;
    let mut in_li_p = false;
    let mut delta = Vec::new();
    let mut marks: Vec<(String, Any)> = Vec::new();
    let mut lists = Vec::new();
    let mut pre = false;
    let mut table = TableBlock::default();
    let finalize_current = |current: &mut Option<SliceBlock>, delta: &mut Vec<TextDeltaOp>| {
        let block = current.take().map(|mut b| {
            if !matches!(
                b.flavour.as_str(),
                "affine:divider" | "affine:latex" | "affine:table"
            ) {
                b.props.insert("text".into(), text_value(delta));
            }
            b
        });
        delta.clear();
        block
    };
    let push_finished =
        |b: SliceBlock, li_stack: &mut Vec<SliceBlock>, blocks: &mut Vec<SliceBlock>| {
            if let Some(parent_li) = li_stack.last_mut() {
                parent_li.children.push(b);
            } else {
                blocks.push(b);
            }
        };
    let flush = |current: &mut Option<SliceBlock>,
                 delta: &mut Vec<TextDeltaOp>,
                 li_stack: &mut Vec<SliceBlock>,
                 blocks: &mut Vec<SliceBlock>| {
        if let Some(b) = finalize_current(current, delta) {
            push_finished(b, li_stack, blocks);
        }
    };
    while !html.is_empty() {
        let Some((head, rest)) = html.strip_prefix('<').and_then(split_html_tag) else {
            let len = html.find('<').unwrap_or(html.len()).max(1);
            let (raw, rest) = html.split_at(len);
            html = rest;
            if table.push_text(raw) {
                continue;
            }
            if raw.trim().is_empty()
                && (current.is_none()
                    || (li_has_p
                        && !in_li_p
                        && current.as_ref().is_some_and(|b| b.flavour == "affine:list")))
            {
                continue;
            }
            current.get_or_insert_with(|| SliceBlock::plain_block("", blocks.len()));
            delta.push(TextDeltaOp::Insert {
                insert: TextInsert::Text(decode_html_entities(raw).into_owned()),
                format: (!marks.is_empty())
                    .then(|| marks.iter().cloned().collect::<TextAttributes>()),
            });
            continue;
        };
        html = rest;
        let close = head.starts_with('/');
        let head = head.trim_start_matches('/').trim().trim_end_matches('/');
        let (tag, attrs) = head.split_once(char::is_whitespace).unwrap_or((head, ""));
        let tag = tag.to_ascii_lowercase();
        if tag == "table" {
            flush(&mut current, &mut delta, &mut li_stack, &mut blocks);
            if let Some(block) = table.boundary(close, blocks.len()) {
                push_finished(block, &mut li_stack, &mut blocks);
            }
            continue;
        }
        if table.read_tag(&tag, close) {
            continue;
        }
        match tag.as_str() {
            "input" if !close => {
                if let Some(cur) = current.as_mut()
                    && cur.flavour == "affine:list"
                    && attr(attrs, "type").is_some_and(|t| t.eq_ignore_ascii_case("checkbox"))
                {
                    cur.props.insert("type".into(), json!("todo"));
                    let checked = attrs.to_ascii_lowercase().contains("checked");
                    cur.props.insert("checked".into(), json!(checked));
                }
            }
            "li" => {
                li_has_p = false;
                in_li_p = false;
                if close {
                    if current.is_some() {
                        flush(&mut current, &mut delta, &mut li_stack, &mut blocks);
                    } else if let Some(done_li) = li_stack.pop() {
                        push_finished(done_li, &mut li_stack, &mut blocks);
                    }
                    continue;
                }
                if current.is_some() {
                    if lists.len() > li_stack.len() + 1 {
                        li_stack.extend(finalize_current(&mut current, &mut delta));
                    } else {
                        flush(&mut current, &mut delta, &mut li_stack, &mut blocks);
                    }
                }
                let mut b = SliceBlock::plain_block("", blocks.len());
                b.flavour = "affine:list".into();
                let list_type = if lists.last() == Some(&true) {
                    "numbered"
                } else {
                    "bulleted"
                };
                b.props.insert("type".into(), json!(list_type));
                current = Some(b);
            }
            "p" | "div" | "aside" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "pre"
            | "blockquote" | "hr" => {
                if tag == "p" && close && in_li_p {
                    in_li_p = false;
                    continue;
                }
                if tag == "p"
                    && !close
                    && current.as_ref().is_some_and(|b| b.flavour == "affine:list")
                {
                    if !li_has_p && delta_is_whitespace_only(&delta) {
                        delta.clear();
                        li_has_p = true;
                        in_li_p = true;
                        continue;
                    }
                    li_stack.extend(finalize_current(&mut current, &mut delta));
                }
                if tag == "div"
                    && !close
                    && let Some(latex) = attr(attrs, "data-latex")
                {
                    flush(&mut current, &mut delta, &mut li_stack, &mut blocks);
                    let mut b = SliceBlock {
                        kind: "block".into(),
                        id: blocks.len().to_string(),
                        flavour: "affine:latex".into(),
                        version: Some(1),
                        props: BTreeMap::new(),
                        children: Vec::new(),
                    };
                    b.props.insert("latex".into(), json!(latex));
                    push_finished(b, &mut li_stack, &mut blocks);
                    continue;
                }
                if tag == "div" && current.is_none() {
                    continue;
                }
                flush(&mut current, &mut delta, &mut li_stack, &mut blocks);
                if close {
                    if tag == "pre" {
                        pre = false;
                    }
                    continue;
                }
                let mut b = SliceBlock::plain_block("", blocks.len());
                match tag.as_str() {
                    "pre" => {
                        b.flavour = "affine:code".into();
                        pre = true;
                    }
                    "hr" => b.flavour = "affine:divider".into(),
                    "aside" => {
                        b = super::callout_slice_block("💡", "grey", &[], Vec::new(), blocks.len())
                    }
                    "blockquote" => {
                        b.props.insert("type".into(), json!("quote"));
                    }
                    h if h.starts_with('h') => {
                        b.props.insert("type".into(), json!(h));
                    }
                    _ => {}
                }
                current = Some(b);
            }
            "ol" | "ul" => {
                if !close && current.as_ref().is_some_and(|b| b.flavour == "affine:list") {
                    li_stack.extend(finalize_current(&mut current, &mut delta));
                } else {
                    flush(&mut current, &mut delta, &mut li_stack, &mut blocks);
                }
                if close {
                    lists.pop();
                    while li_stack.len() > lists.len() {
                        if let Some(done_li) = li_stack.pop() {
                            push_finished(done_li, &mut li_stack, &mut blocks);
                        }
                    }
                } else {
                    lists.push(tag == "ol");
                }
            }
            "br" => {
                current.get_or_insert_with(|| SliceBlock::plain_block("", blocks.len()));
                delta.push(TextDeltaOp::Insert {
                    insert: TextInsert::Text("\n".into()),
                    format: None,
                });
            }
            "code" if pre && !close => {
                if let Some(cur) = current.as_mut()
                    && let Some(class) = attr(attrs, "class")
                    && let Some(lang) = class
                        .split_whitespace()
                        .find_map(|c| c.strip_prefix("language-"))
                {
                    cur.props.insert("language".into(), json!(lang));
                }
            }
            _ => {
                let key = match tag.as_str() {
                    "b" | "strong" => "bold",
                    "em" | "i" => "italic",
                    "u" => "underline",
                    "s" | "del" => "strike",
                    "code" if !pre => "code",
                    "a" => "link",
                    _ => continue,
                };
                if close {
                    if let Some(i) = marks.iter().rposition(|(k, _)| k == key) {
                        marks.remove(i);
                    }
                } else if key == "link" {
                    if let Some(href) = attr(attrs, "href")
                        && let Some(clean) = sanitize_url(&href)
                    {
                        marks.push((key.into(), Any::String(clean)));
                    }
                } else {
                    marks.push((key.into(), Any::True));
                }
            }
        }
    }
    flush(&mut current, &mut delta, &mut li_stack, &mut blocks);
    while let Some(done_li) = li_stack.pop() {
        push_finished(done_li, &mut li_stack, &mut blocks);
    }
    (!blocks.is_empty()).then(|| Slice::new("", "", blocks))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_snapshot_matches_lz_string_javascript() {
        let input = "LinkedPage 中文 🪶";
        let golden = "DISwdg1gpgJgCgQwOZQASFo5Q4aasHwbg2vaA";
        assert_eq!(encode_html_snapshot(input), golden);
        assert_eq!(decode_html_snapshot(golden).as_deref(), Some(input));
    }

    fn encode_html_snapshot_reference(s: &str) -> String {
        let mut out = String::new();
        let mut pending = 0u8;
        let mut used = 0;
        let mut write = |count: usize, mut code: usize| {
            for _ in 0..count {
                pending = (pending << 1) | (code as u8 & 1);
                code >>= 1;
                used += 1;
                if used == 6 {
                    out.push(URI_ALPHABET[pending as usize] as char);
                    used = 0;
                    pending = 0;
                }
            }
        };
        let mut width = Width { bits: 2, left: 2 };
        let mut literals = BTreeMap::new();
        let mut codes = BTreeMap::new();
        let mut fresh = BTreeMap::new();
        let mut next = 3usize;
        let mut last = None;
        let mut emit = |code, width: &mut Width, fresh: &mut BTreeMap<usize, u16>| {
            if let Some(unit) = fresh.remove(&code) {
                let wide = unit > 255;
                write(width.bits, usize::from(wide));
                write(if wide { 16 } else { 8 }, unit as usize);
                width.consume();
            } else {
                write(width.bits, code);
            }
            width.consume();
        };
        for u in s.encode_utf16() {
            let literal = *literals.entry(u).or_insert_with(|| {
                let code = next;
                next += 1;
                fresh.insert(code, u);
                code
            });
            let Some(previous) = last else {
                last = Some(literal);
                continue;
            };
            if let Some(&code) = codes.get(&(previous, u)) {
                last = Some(code);
                continue;
            }
            emit(previous, &mut width, &mut fresh);
            codes.insert((previous, u), next);
            next += 1;
            last = Some(literal);
        }
        if let Some(code) = last {
            emit(code, &mut width, &mut fresh);
        }
        write(width.bits, 2);
        write(6, 0);
        out
    }

    #[test]
    fn encode_html_snapshot_matches_reference_wire_and_roundtrips() {
        let repetitive = "The quick brown fox jumps over the lazy dog. 0123456789 ".repeat(1200);
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut mixed_entropy = String::with_capacity(4096);
        let non_ascii = ['é', 'ü', '中', '文', 'α', '€', '🪶', '😀'];
        for i in 0..4096 {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            if i % 17 == 0 {
                mixed_entropy.push(non_ascii[((state >> 32) as usize) % non_ascii.len()]);
            } else {
                let b = (0x20 + ((state >> 32) as u8 % 95)) as char;
                mixed_entropy.push(b);
            }
        }
        for sample in [
            "",
            "a",
            "aa",
            "ab",
            "ababababa",
            "éüñ©",
            "LinkedPage 中文 🪶",
            r#"{"BLOCKSUITE/SNAPSHOT":"{\"type\":\"slice\",\"content\":[]}"}"#,
            repetitive.as_str(),
            mixed_entropy.as_str(),
        ] {
            let expected = encode_html_snapshot_reference(sample);
            let actual = encode_html_snapshot(sample);
            assert_eq!(actual, expected, "wire mismatch for len={}", sample.len());
            assert_eq!(decode_html_snapshot(&actual).as_deref(), Some(sample));
        }
    }

    #[test]
    fn wide_code_table_matches_reference_wire() {
        let sample = "LinkedPage 中文 🪶 {\"type\":\"slice\",\"content\":[]} ".repeat(8);
        assert_eq!(
            encode_with_dict(&sample, WideCodeTable::with_capacity(64)),
            encode_html_snapshot_reference(&sample)
        );
    }

    #[test]
    fn html_paste_decodes_text_and_keeps_legacy_link_parameters() {
        let html = concat!(
            "<p>&#0000000000233;clair &amp; &check; &notin; &notin text &#65 text</p>",
            "<ul><li>&copy=2 &amp;notin; &#9999999999999999999;</li></ul>",
            r#"<p><a href="https://example.com/?a=1&copy=2&notin=3&amp;b=4">link</a></p>"#,
        );
        let parsed = Slice::from_html(html).expect("HTML slice");
        assert_eq!(parsed.content.len(), 3);
        assert_eq!(parsed.content[0].plain(), "éclair & ✓ ∉ ¬in text A text");
        assert_eq!(parsed.content[1].plain(), "©=2 &notin; �");
        assert_eq!(parsed.content[2].plain(), "link");
        assert_eq!(
            parsed.content[2].delta(),
            vec![TextDeltaOp::Insert {
                insert: TextInsert::Text("link".into()),
                format: Some(TextAttributes::from([(
                    "link".into(),
                    Any::String("https://example.com/?a=1&copy=2&notin=3&b=4".into()),
                )])),
            }]
        );
    }

    #[test]
    fn html_table_paste_uses_text_character_references() {
        let parsed = Slice::from_html(concat!(
            "<table><tr><td>&#00000000065;</td><td>&#65 text</td>",
            "<td>&notin text</td><td>&#0000000000233;clair</td>",
            "<td>&copy2026</td></tr></table>",
        ))
        .expect("table slice");
        assert_eq!(parsed.content.len(), 1);
        let table = &parsed.content[0];
        assert_eq!(table.flavour, "affine:table");
        for (key, expected) in [
            ("row-0:col-0", "A"),
            ("row-0:col-1", "A text"),
            ("row-0:col-2", "¬in text"),
            ("row-0:col-3", "éclair"),
            ("row-0:col-4", "©2026"),
        ] {
            let cell = &table.props["cells"][key];
            assert_eq!(cell["text"]["delta"][0]["insert"], expected, "{key}");
        }
    }

    #[test]
    fn html_nested_lists_group_siblings_and_roundtrip_hierarchy() {
        let html = concat!(
            "<ol><li>First</li><li>Second",
            "<ul><li>Nested A</li><li>Nested B</li></ul>",
            "</li><li>Third</li></ol>"
        );
        let parsed = parse_html_blocks(html).expect("nested list slice");
        assert_eq!(parsed.content.len(), 3);
        let p_wrapped = "<ol><li><p>First</p><ul><li><p>Nested</p></li></ul></li></ol>";
        let parsed_p = parse_html_blocks(p_wrapped).expect("p-wrapped nested list");
        assert_eq!(parsed_p.content.len(), 1);
        assert_eq!(parsed_p.content[0].flavour, "affine:list");
        assert_eq!(parsed_p.content[0].plain(), "First");
        assert_eq!(parsed_p.content[0].children.len(), 1);
        assert_eq!(parsed_p.content[0].children[0].flavour, "affine:list");
        assert_eq!(parsed_p.content[0].children[0].plain(), "Nested");

        let compact = "<ol><li><p>Parent</p><ul><li><p>Child</p></li></ul></li></ol>";
        let formatted = "<ol>\n  <li>\n    <p>Parent</p>\n    <ul>\n      <li>\n        <p>Child</p>\n      </li>\n    </ul>\n  </li>\n</ol>";
        let parsed_compact = parse_html_blocks(compact).expect("compact nested list");
        let parsed_fmt = parse_html_blocks(formatted).expect("formatted nested list");
        assert_eq!(parsed_fmt.content.len(), parsed_compact.content.len());
        assert_eq!(parsed_fmt.content[0].flavour, "affine:list");
        assert_eq!(parsed_fmt.content[0].plain(), "Parent");
        assert_eq!(parsed_fmt.content[0].children.len(), 1);
        assert_eq!(parsed_fmt.content[0].children[0].flavour, "affine:list");
        assert_eq!(parsed_fmt.content[0].children[0].plain(), "Child");
        assert_eq!(parsed.content[0].plain(), "First");
        assert_eq!(parsed.content[1].plain(), "Second");
        assert_eq!(parsed.content[1].children.len(), 2);
        assert_eq!(parsed.content[1].children[0].plain(), "Nested A");
        assert_eq!(parsed.content[1].children[1].plain(), "Nested B");
        assert_eq!(parsed.content[2].plain(), "Third");

        let exported = blocks_html(&parsed.content);
        assert_eq!(
            exported,
            "<ol><li>First</li><li>Second<ul><li>Nested A</li><li>Nested B</li></ul></li><li>Third</li></ol>"
        );
    }
}
