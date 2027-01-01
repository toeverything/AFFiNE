use std::{borrow::Cow, ops::Range};

use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

use super::{
    SliceBlock, escape, html,
    sanitize::{decode_html_entities, is_drop_content_tag, sanitize_url, split_html_tag},
    table_slice_block,
};

fn trim_cell_delta(ops: &mut Vec<TextDeltaOp>) {
    while let Some(TextDeltaOp::Insert {
        insert: TextInsert::Text(s),
        ..
    }) = ops.first_mut()
    {
        let trimmed = s.trim_start();
        if trimmed.is_empty() {
            ops.remove(0);
        } else {
            if trimmed.len() != s.len() {
                *s = trimmed.to_owned();
            }
            break;
        }
    }
    while let Some(TextDeltaOp::Insert {
        insert: TextInsert::Text(s),
        ..
    }) = ops.last_mut()
    {
        let trimmed = s.trim_end();
        if trimmed.is_empty() {
            ops.pop();
        } else {
            if trimmed.len() != s.len() {
                *s = trimmed.to_owned();
            }
            break;
        }
    }
    if ops.is_empty() {
        ops.push(TextDeltaOp::Insert {
            insert: TextInsert::Text(String::new()),
            format: None,
        });
    }
}

/// Collect a table block during rich HTML paste, preserving inline marks inside cells.
#[derive(Default)]
pub(super) struct TableBlock {
    inside: bool,
    rows: Vec<Vec<Vec<TextDeltaOp>>>,
    row: Vec<Vec<TextDeltaOp>>,
    cell: Option<Vec<TextDeltaOp>>,
    marks: Vec<(String, Any)>,
}

impl TableBlock {
    pub(super) fn push_text(&mut self, text: &str) -> bool {
        let Some(cell) = self.cell.as_mut() else {
            return false;
        };
        let decoded = decode_html_entities(text);
        if decoded.is_empty() {
            return true;
        }
        let format = (!self.marks.is_empty())
            .then(|| self.marks.iter().cloned().collect::<TextAttributes>());
        if let Some(TextDeltaOp::Insert {
            insert: TextInsert::Text(prev),
            format: prev_fmt,
        }) = cell.last_mut()
            && *prev_fmt == format
        {
            prev.push_str(&decoded);
        } else {
            cell.push(TextDeltaOp::Insert {
                insert: TextInsert::Text(decoded),
                format,
            });
        }
        true
    }

    pub(super) fn boundary(&mut self, close: bool, index: usize) -> Option<SliceBlock> {
        self.inside = !close;
        self.marks.clear();
        if self.inside {
            self.rows.clear();
        } else if !self.rows.is_empty() {
            return Some(table_slice_block(std::mem::take(&mut self.rows), index));
        }
        None
    }

    pub(super) fn read_tag(&mut self, tag: &str, attrs: &str, close: bool) -> bool {
        if !self.inside {
            return false;
        }
        match (tag, close) {
            ("tr", false) => self.row.clear(),
            ("tr", true) if !self.row.is_empty() => {
                self.rows.push(std::mem::take(&mut self.row));
            }
            ("tr", true) => {}
            ("td" | "th", false) => {
                self.cell = Some(Vec::new());
                self.marks.clear();
            }
            ("td" | "th", true) => {
                self.marks.clear();
                if let Some(mut cell) = self.cell.take() {
                    trim_cell_delta(&mut cell);
                    self.row.push(cell);
                }
            }
            (
                "p" | "div" | "br" | "li" | "blockquote" | "pre" | "h1" | "h2" | "h3" | "h4" | "h5"
                | "h6",
                _,
            ) if self.cell.is_some() => {
                if (tag == "br" || close)
                    && let Some(cell) = self.cell.as_mut()
                {
                    let ends_space = match cell.last() {
                        Some(TextDeltaOp::Insert {
                            insert: TextInsert::Text(s),
                            ..
                        }) => s.ends_with(' '),
                        _ => true,
                    };
                    if !cell.is_empty() && !ends_space {
                        cell.push(TextDeltaOp::Insert {
                            insert: TextInsert::Text(" ".into()),
                            format: None,
                        });
                    }
                }
            }
            _ if self.cell.is_some() => {
                let key = match tag {
                    "b" | "strong" => Some("bold"),
                    "em" | "i" => Some("italic"),
                    "u" => Some("underline"),
                    "s" | "del" => Some("strike"),
                    "code" => Some("code"),
                    "a" => Some("link"),
                    _ => None,
                };
                if let Some(key) = key {
                    if close {
                        if let Some(idx) = self.marks.iter().rposition(|(k, _)| k == key) {
                            self.marks.remove(idx);
                        }
                    } else if key == "link" {
                        if let Some(href) = html::attr(attrs, "href")
                            && let Some(clean) = sanitize_url(&href)
                        {
                            self.marks.push((key.into(), Any::String(clean)));
                        }
                    } else {
                        self.marks.push((key.into(), Any::True));
                    }
                }
            }
            _ => {}
        }
        true
    }
}

pub fn table_area_html(rows: &[Vec<String>]) -> String {
    let escaped: Vec<Vec<String>> = rows
        .iter()
        .map(|row| row.iter().map(|cell| escape(cell)).collect())
        .collect();
    table_area_rich_html(&escaped)
}

pub(super) fn table_area_rich_html(rows: &[Vec<String>]) -> String {
    let mut html = String::from("<table style=\"border-collapse: collapse;\"><tbody>");
    for row in rows {
        html.push_str("<tr>");
        for cell_html in row {
            html.push_str(concat!(
                "<td style=\"border: 1px solid var(--affine-border-color); ",
                "padding: 8px 12px; min-width: 120px; min-height: 22px;\">"
            ));
            html.push_str(cell_html);
            html.push_str("</td>");
        }
        html.push_str("</tr>");
    }
    html.push_str("</tbody></table>");
    html
}

#[derive(Default)]
struct TableFrame<'a> {
    row: Option<usize>,
    cell: Option<(&'a str, usize)>,
    group: &'a str,
    nested_text: Option<String>,
    fostered_text: String,
}

impl TableFrame<'_> {
    fn close_cell(&mut self, cells: &[String]) {
        if let Some((_, index)) = self.cell.take()
            && let Some(text) = self.nested_text.as_mut()
        {
            text.push_str(&cells[index]);
        }
    }

    fn close_row(&mut self, rows: &mut [Range<usize>], cells: &[String]) {
        self.close_cell(cells);
        if let Some(index) = self.row.take() {
            rows[index].end = cells.len();
        }
    }
}

fn is_html_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

/// Find the closing angle bracket after the name of a text element's end tag.
fn text_end_tag_len(tail: &str) -> Option<usize> {
    enum Attribute {
        BeforeName,
        Name,
        AfterName,
        BeforeValue,
        Unquoted,
        Quoted(u8),
    }

    use Attribute::*;
    let mut state = BeforeName;
    for (index, byte) in tail.bytes().enumerate() {
        state = match (state, byte) {
            (Quoted(quote), byte) if byte == quote => BeforeName,
            (Quoted(quote), _) => Quoted(quote),
            (_, b'>') => return Some(index + 1),
            (BeforeValue, b'\'' | b'"') => Quoted(byte),
            (BeforeValue, byte) if is_html_space(byte) => BeforeValue,
            (BeforeValue, _) => Unquoted,
            (Unquoted, byte) if is_html_space(byte) => BeforeName,
            (Unquoted, _) => Unquoted,
            (_, b'/') => BeforeName,
            (Name | AfterName, b'=') => BeforeValue,
            (Name | AfterName, byte) if is_html_space(byte) => AfterName,
            (BeforeName, byte) if is_html_space(byte) => BeforeName,
            _ => Name,
        };
    }
    None
}

/// Split text at the start of its matching end tag.
fn end_text_element<'a>(html: &'a str, name: &str) -> (&'a str, &'a str) {
    for (start, _) in html.match_indices("</") {
        let Some((tag, tail)) = html[start + 2..].split_at_checked(name.len()) else {
            continue;
        };
        if tag.eq_ignore_ascii_case(name)
            && tail
                .bytes()
                .next()
                .is_some_and(|byte| is_html_space(byte) || matches!(byte, b'>' | b'/'))
        {
            if let Some(len) = text_end_tag_len(tail) {
                return (&html[..start], &tail[len..]);
            }
            return (&html[..start], "");
        }
    }
    (html, "")
}

pub(super) fn first_html_table_rows(input: &str) -> Option<Vec<Vec<String>>> {
    let normalized = if input.contains('\r') {
        Cow::Owned(input.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(input)
    };
    let mut html = normalized.as_ref();
    let mut ignore_next_lf = false;
    let mut tables = Vec::<TableFrame>::new();
    // A row's descendant cells are a contiguous range in document order.
    let mut rows = Vec::<Range<usize>>::new();
    let mut cells = Vec::<String>::new();
    while !html.is_empty() {
        let ignore_lf = std::mem::take(&mut ignore_next_lf);
        let (raw, decode, ignore_lf) = if let Some(comment) = html.strip_prefix("<!--") {
            html = comment.split_once("-->").map_or("", |(_, rest)| rest);
            continue;
        } else if let Some((head, rest)) = html.strip_prefix('<').and_then(split_html_tag) {
            html = rest;
            let close = head.starts_with('/');
            let head = head.strip_prefix('/').unwrap_or(head);
            let name_end = head
                .bytes()
                .position(|byte| is_html_space(byte) || byte == b'/');
            let name = &head[..name_end.unwrap_or(head.len())];
            let tag = name.to_ascii_lowercase();
            let drop = is_drop_content_tag(&tag);
            let rcdata = matches!(tag.as_str(), "textarea" | "title");
            if !close
                && (drop
                    || rcdata
                    || matches!(tag.as_str(), "xmp" | "noembed" | "noframes" | "plaintext"))
            {
                if drop && (tag == "embed" || head.trim_end().ends_with('/')) {
                    continue;
                }
                let (text, rest) = if tag == "plaintext" {
                    (html, "")
                } else {
                    end_text_element(html, name)
                };
                html = rest;
                if drop {
                    continue;
                }
                (text, rcdata, tag == "textarea")
            } else {
                ignore_next_lf = !close && matches!(tag.as_str(), "pre" | "listing");
                if tag == "table" {
                    let replace = tables
                        .last()
                        .is_some_and(|table| table.cell.is_none() && table.group != "caption");
                    if close || replace {
                        if tables.len() == 1 {
                            break;
                        }
                        finish_html_table(&mut tables, &mut rows, &mut cells);
                    }
                    if !close {
                        tables.push(TableFrame {
                            nested_text: (!tables.is_empty()).then(String::new),
                            ..TableFrame::default()
                        });
                    }
                } else if let Some(table) = tables.last_mut() {
                    match (tag.as_str(), close) {
                        ("td" | "th", false) => {
                            if matches!(table.group, "" | "caption") {
                                table.group = "tbody";
                            }
                            table.close_cell(&cells);
                            table.row.get_or_insert_with(|| {
                                rows.push(cells.len()..cells.len());
                                rows.len() - 1
                            });
                            table.cell = Some((name, cells.len()));
                            cells.push(String::new());
                        }
                        ("td" | "th", true)
                            if table
                                .cell
                                .is_some_and(|(cell, _)| cell.eq_ignore_ascii_case(name)) =>
                        {
                            table.close_cell(&cells);
                        }
                        ("tr", true) => table.close_row(&mut rows, &cells),
                        (
                            "tr" | "thead" | "tbody" | "tfoot" | "caption" | "colgroup" | "col",
                            false,
                        ) => {
                            table.close_row(&mut rows, &cells);
                            table.group = match tag.as_str() {
                                "tr" if matches!(table.group, "" | "caption") => "tbody",
                                "tr" => table.group,
                                "caption" => "caption",
                                "colgroup" | "col" => "",
                                _ => name,
                            };
                        }
                        ("thead" | "tbody" | "tfoot" | "caption", true)
                            if table.group.eq_ignore_ascii_case(name) =>
                        {
                            table.close_row(&mut rows, &cells);
                            table.group = "";
                        }
                        _ => {}
                    }
                }
                continue;
            }
        } else {
            let skip = usize::from(html.starts_with('<'));
            let len = html[skip..]
                .find('<')
                .map_or(html.len(), |next| skip + next);
            let (text, rest) = html.split_at(len);
            html = rest;
            (text, true, ignore_lf)
        };
        if let Some(table) = tables.last_mut() {
            let text = if decode {
                Cow::Owned(decode_html_entities(raw))
            } else {
                Cow::Borrowed(raw)
            };
            let text = if ignore_lf {
                text.strip_prefix('\n').unwrap_or(&text)
            } else {
                text.as_ref()
            };
            if let Some((_, index)) = table.cell {
                cells[index].push_str(text);
            } else if let Some(nested_text) = table.nested_text.as_mut() {
                // HTML moves non-whitespace text outside cells and captions before the table.
                if table.group == "caption" || text.bytes().all(is_html_space) {
                    nested_text.push_str(text);
                } else {
                    table.fostered_text.push_str(text);
                }
            }
        }
    }
    while !tables.is_empty() {
        finish_html_table(&mut tables, &mut rows, &mut cells);
    }
    let rows: Vec<_> = rows
        .into_iter()
        .filter(|range| !range.is_empty())
        .map(|range| {
            cells[range]
                .iter()
                .map(|cell| cell.trim().to_owned())
                .collect()
        })
        .collect();
    (!rows.is_empty()).then_some(rows)
}

fn finish_html_table(
    tables: &mut Vec<TableFrame>,
    rows: &mut [Range<usize>],
    cells: &mut [String],
) {
    let Some(mut table) = tables.pop() else {
        return;
    };
    table.close_row(rows, cells);
    let Some((parent, text)) = tables.last_mut().zip(table.nested_text) else {
        return;
    };
    let parent_text = match parent.cell {
        Some((_, index)) => Some(&mut cells[index]),
        None => parent.nested_text.as_mut(),
    };
    if let Some(parent_text) = parent_text {
        parent_text.push_str(&table.fostered_text);
        parent_text.push_str(&text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Chromium DOMParser, first table, descendant rows and cells, and trimmed textContent.
    const CHROMIUM_CASES: &str = r#"[
["br","<table><tr><td>a<br>b</td></tr></table>",[["ab"]]],
["p","<table><tr><td><p>a</p><p>b</p></td></tr></table>",[["ab"]]],
["nested","<table><tr><td>outer<table><tr><td>inner</td></tr></table>tail</td><td>last</td></tr></table>",[["outerinnertail","inner","last"],["inner"]]],
["space","<table><tr><td>  foo  </td><td>&nbsp;x&nbsp;</td></tr></table>",[["foo","x"]]],
["span","<table><tr><td rowspan='2'>A</td><td>B</td></tr><tr><td>C</td></tr></table>",[["A","B"],["C"]]],
["th","<table><tr><th>A</th><td>B</td></tr></table>",[["A","B"]]],
["entity","<table><tr><td>A &amp; B</td></tr></table>",[["A & B"]]],
["comment","<table><tr><td>a<!-- hello -->b</td></tr></table>",[["ab"]]],
["escaped","<table><tr><td>&lt;br&gt;</td></tr></table>",[["<br>"]]],
["blocks","<table><tr><td><div>one</div><div>two</div></td></tr></table>",[["onetwo"]]],
["semicolonless","<table><tr><td>Tom &amp Jerry</td></tr></table>",[["Tom & Jerry"]]],
["malformed","<table><td>one</td><td>two</td></table>",[["one","two"]]],
["pre","<table><tr><td><textarea>a&lt;b</textarea></td></tr></table>",[["a<b"]]],
["numeric","<table><tr><td>&#x80;</td></tr></table>",[["€"]]],
["unknown","<table><tr><td>1 < 2 and 4 > 3</td></tr></table>",[["1 < 2 and 4 > 3"]]],
["comment-gt","<table><tr><td>a<!-- x > y -->b</td></tr></table>",[["ab"]]],
["empty-then-plain","<table><tr><td> </td></tr></table>",[[""]]],
["commit-1","<table><tr><td>outer<table><tr><td>inner</td></tr></table>tail</td><td>last</td></tr><tr><td>next</td></tr></table>",[["outerinnertail","inner","last"],["inner"],["next"]]],
["commit-2","<table><tr><th>outer<table><tr><th>middle<table><tr><td> deep </td></tr></table>midtail</th><td>midlast</td></tr></table>tail</th><td>last</td></tr></table>",[["outermiddle deep midtailmidlasttail","middle deep midtail","deep","midlast","last"],["middle deep midtail","deep","midlast"],["deep"]]],
["commit-3","<table><tr><td>outer<table><tr><td>inner</table>tail<td>last<tr><td>next</table>",[["outerinnertail","inner","last"],["inner"],["next"]]],
["commit-4","<table><tr><td>outer<table><tr><td>inner",[["outerinner","inner"],["inner"]]],
["commit-5","<table><tr><td>outer<table><tr><td>inner</td></tr>tail</td><td>last</td></tr><tr><td>next</td></tr></table>",[["outertailinnerlastnext","inner","last","next"],["inner"],["last"],["next"]]],
["commit-6","<table><tr><td>outer<table><tr><td>one</td></tr><table><tr><td>two</td></tr></table>tail</td><td>last</td></tr></table>",[["outeronetwotail","one","two","last"],["one"],["two"]]],
["commit-7","<table><tr><td>outer<table><caption>before<table><tr><td>deep</td></tr></table>after</caption><tr><td>inner</td></tr></table>tail</td><td>last</td></tr></table>",[["outerbeforedeepafterinnertail","deep","inner","last"],["deep"],["inner"]]],
["br-p","<table><tr><td>Line1<br>Line2</td><td><p>A</p><p>B</p></td></tr></table>",[["Line1Line2","AB"]]],
["siblings","<table><tr><td>before<table><tr><td>a</td></tr></table>after</td><td>last</td></tr></table><table><tr><td>ignored</td></tr></table>",[["beforeaafter","a","last"],["a"]]],
["three-tables","<table><tr><td>before<table><tr><td>x<table><tr><td>y</table>z<td>m</tr></table>after</td><td>last</td></tr></table>",[["beforexyzmafter","xyz","y","m","last"],["xyz","y","m"],["y"]]],
["eof-foster","<table><tr><td>before<table>head<tr><td>1</td></tr>tail<tr><td>2",[["beforeheadtail12","1","2"],["1"],["2"]]],
["caption","<table><tr><td>before<table><caption>Title</caption><tbody><tr><td>A</td></tr></tbody></table>after</td><td>last</td></tr></table>",[["beforeTitleAafter","A","last"],["A"]]],
["table-sections","<table><tr><td>before<table><thead><tr><th>A<tbody><tr><td>B<tfoot><tr><td>C</table>after</td><td>last</td></tr></table>",[["beforeABCafter","A","B","C","last"],["A"],["B"],["C"]]],
["header-in-body","<table><tr><td>before<table><tbody><tr><td>A</thead>B</td></tr></tbody></table>after</td><td>last</td></tr></table>",[["beforeABafter","AB","last"],["AB"]]],
["unmatched-tfoot","<table><tbody><tr><td>A</tfoot>B</td><td>C</td></tr></tbody></table>",[["AB","C"]]],
["stray-caption-end","<table><tr><td>A</caption>B</td><td>C</td></tr></table>",[["AB","C"]]],
["stray-th-end","<table><tr><td>A</th>B</td></tr></table>",[["AB"]]],
["textarea-table","<table><tr><td>before<table><tr><td><textarea>formula <table> is literal</textarea></td></tr></table>after</td><td>last</td></tr></table>",[["beforeformula <table> is literalafter","formula <table> is literal","last"],["formula <table> is literal"]]],
["textarea-blank","<table><tr><td><textarea>\n a\nb</textarea></td></tr></table>",[["a\nb"]]],
["normal-textarea","<table><tr><td>before<table><tr><td><textarea>note</textarea></td></tr></table>after</td><td>last</td></tr></table>",[["beforenoteafter","note","last"],["note"]]],
["wellformed-image","<table><tr><td>before<table><tr><td>one<img alt=\"alt\">two</td></tr></table>after</td><td>last</td></tr></table>",[["beforeonetwoafter","onetwo","last"],["onetwo"]]],
["foster-format","<table><tr><td>before<table>top<tr><td>x</td></tr><b>middle</b><tr><td>y</td></tr>end</table>after</td><td>last</td></tr></table>",[["beforetopmiddleendxyafter","x","y","last"],["x"],["y"]]],
["colgroup-in-cell","<table><tr><td>A<colgroup><col></colgroup>B<td>C</table>",[["A"],["C"]]],
["caption-cell","<table><tr><td>before<table><caption>name <em>x</em></caption><tr><td>middle</td></tr></table>after</td><td>last</td></tr></table>",[["beforename xmiddleafter","middle","last"],["middle"]]],
["nested-row-header","<table><thead><tr><th>outer<table><tbody><tr><td>A</td></tr></tbody></table>tail</th></tr></thead></table>",[["outerAtail","A"],["A"]]],
["embedded-text","<table><tr><td>before<table><tr><td>Use <textarea><tr><td>examples</td></tr></textarea> here</td></tr></table>after</td><td>last</td></tr></table>",[["beforeUse <tr><td>examples</td></tr> hereafter","Use <tr><td>examples</td></tr> here","last"],["Use <tr><td>examples</td></tr> here"]]],
["cell-textarea-lf-ref","<table><tbody><tr><td>before<textarea>&#10;note</textarea>after</td><td>last</td></tr></tbody></table>",[["beforenoteafter","last"]]],
["nest-textarea-lf-ref","<table><tbody><tr><td>outer<table><tr><td>before<textarea>&#10;note</textarea>after</td></tr></table>end</td><td>last</td></tr></tbody></table>",[["outerbeforenoteafterend","beforenoteafter","last"],["beforenoteafter"]]],
["cell-textarea-lf-literal","<table><tbody><tr><td>before<textarea>\nnote</textarea>after</td><td>last</td></tr></tbody></table>",[["beforenoteafter","last"]]],
["nest-textarea-lf-literal","<table><tbody><tr><td>outer<table><tr><td>before<textarea>\nnote</textarea>after</td></tr></table>end</td><td>last</td></tr></tbody></table>",[["outerbeforenoteafterend","beforenoteafter","last"],["beforenoteafter"]]],
["cell-textarea-windows","<table><tbody><tr><td>before<textarea>\r\nX\r\nY\rZ</textarea>after</td><td>last</td></tr></tbody></table>",[["beforeX\nY\nZafter","last"]]],
["nest-textarea-windows","<table><tbody><tr><td>outer<table><tr><td>before<textarea>\r\nX\r\nY\rZ</textarea>after</td></tr></table>end</td><td>last</td></tr></tbody></table>",[["outerbeforeX\nY\nZafterend","beforeX\nY\nZafter","last"],["beforeX\nY\nZafter"]]],
["cell-raw-spelling","<table><tbody><tr><td>x<textarea>&lt;tr&gt; + </textarea-other> !</TEXTAREA   >y</td><td>last</td></tr></tbody></table>",[["x<tr> + </textarea-other> !y","last"]]],
["nest-raw-spelling","<table><tbody><tr><td>outer<table><tr><td>x<textarea>&lt;tr&gt; + </textarea-other> !</TEXTAREA   >y</td></tr></table>end</td><td>last</td></tr></tbody></table>",[["outerx<tr> + </textarea-other> !yend","x<tr> + </textarea-other> !y","last"],["x<tr> + </textarea-other> !y"]]],
["cell-raw-multibyte","<table><tbody><tr><td>入<textarea>一</té>二</t>三</textarea>尾</td><td>last</td></tr></tbody></table>",[["入一</té>二</t>三尾","last"]]],
["nest-raw-multibyte","<table><tbody><tr><td>outer<table><tr><td>入<textarea>一</té>二</t>三</textarea>尾</td></tr></table>end</td><td>last</td></tr></tbody></table>",[["outer入一</té>二</t>三尾end","入一</té>二</t>三尾","last"],["入一</té>二</t>三尾"]]],
["cell-inert-template","<table><tbody><tr><td>a<template><table><tr><td>draft</td></tr></table></template>b</td><td>last</td></tr></tbody></table>",[["ab","last"]]],
["nest-inert-template","<table><tbody><tr><td>outer<table><tr><td>a<template><table><tr><td>draft</td></tr></table></template>b</td></tr></table>end</td><td>last</td></tr></tbody></table>",[["outerabend","ab","last"],["ab"]]],
["cell-select-real","<table><tbody><tr><td>a<select><option>one</option><option>two</option></select>b</td><td>last</td></tr></tbody></table>",[["aonetwob","last"]]],
["nest-select-real","<table><tbody><tr><td>outer<table><tr><td>a<select><option>one</option><option>two</option></select>b</td></tr></table>end</td><td>last</td></tr></tbody></table>",[["outeraonetwobend","aonetwob","last"],["aonetwob"]]],
["cell-stray-sections","<table><tbody><tr><td>a</tFooT>b</cAPtion>c</thead>d</td><td>last</td></tr></tbody></table>",[["abcd","last"]]],
["nest-stray-sections","<table><tbody><tr><td>outer<table><tr><td>a</tFooT>b</cAPtion>c</thead>d</td></tr></table>end</td><td>last</td></tr></tbody></table>",[["outerabcdend","abcd","last"],["abcd"]]],
["cell-quoted-end","<table><tbody><tr><td>a<textarea>value</textarea title=\">\">b</td><td>last</td></tr></tbody></table>",[["avalueb","last"]]],
["nest-quoted-end","<table><tbody><tr><td>outer<table><tr><td>a<textarea>value</textarea title=\">\">b</td></tr></table>end</td><td>last</td></tr></tbody></table>",[["outeravaluebend","avalueb","last"],["avalueb"]]],
["cell-title-raw","<table><tbody><tr><td>a<title>use <th>x</th> &amp; y</title>b</td><td>last</td></tr></tbody></table>",[["ause <th>x</th> & yb","last"]]],
["nest-title-raw","<table><tbody><tr><td>outer<table><tr><td>a<title>use <th>x</th> &amp; y</title>b</td></tr></table>end</td><td>last</td></tr></tbody></table>",[["outerause <th>x</th> & ybend","ause <th>x</th> & yb","last"],["ause <th>x</th> & yb"]]],
["cell-pre-lf","<table><tbody><tr><td>a<pre>\nexample</pre>b</td><td>last</td></tr></tbody></table>",[["aexampleb","last"]]],
["nest-pre-lf","<table><tbody><tr><td>outer<table><tr><td>a<pre>\nexample</pre>b</td></tr></table>end</td><td>last</td></tr></tbody></table>",[["outeraexamplebend","aexampleb","last"],["aexampleb"]]],
["cell-two-tables","<table><tbody><tr><td>a<table><tr><td>1</table>m<table><tr><td>2</table>b</td><td>last</td></tr></tbody></table>",[["a1m2b","1","2","last"],["1"],["2"]]],
["nest-two-tables","<table><tbody><tr><td>outer<table><tr><td>a<table><tr><td>1</table>m<table><tr><td>2</table>b</td></tr></table>end</td><td>last</td></tr></tbody></table>",[["outera1m2bend","a1m2b","1","2","last"],["a1m2b","1","2"],["1"],["2"]]],
["cell-raw-fragment-end","<table><tbody><tr><td>a<textarea>one</textarea x=<b>two</textarea>z</td><td>last</td></tr></tbody></table>",[["aonetwoz","last"]]],
["nest-raw-fragment-end","<table><tbody><tr><td>outer<table><tr><td>a<textarea>one</textarea x=<b>two</textarea>z</td></tr></table>end</td><td>last</td></tr></tbody></table>",[["outeraonetwozend","aonetwoz","last"],["aonetwoz"]]],
["cell-controls","<table><tbody><tr><td>A<br><p>B</p><p>C</p>D</td><td>last</td></tr></tbody></table>",[["ABCD","last"]]],
["nest-controls","<table><tbody><tr><td>outer<table><tr><td>A<br><p>B</p><p>C</p>D</td></tr></table>end</td><td>last</td></tr></tbody></table>",[["outerABCDend","ABCD","last"],["ABCD"]]],
["cell-span-nesting","<table><tbody><tr><td>a<span>before<strong>bold</strong>after</span>b</td><td>last</td></tr></tbody></table>",[["abeforeboldafterb","last"]]],
["nest-span-nesting","<table><tbody><tr><td>outer<table><tr><td>a<span>before<strong>bold</strong>after</span>b</td></tr></table>end</td><td>last</td></tr></tbody></table>",[["outerabeforeboldafterbend","abeforeboldafterb","last"],["abeforeboldafterb"]]],
["textarea-cutoff","<table><tr><td>before<textarea>tail</textarea",[["beforetail</textarea"]]],
["textarea-cutoff-prefix","<table><tr><td>before<textarea>tail</textare",[["beforetail</textare"]]],
["title-cutoff","<table><tr><td>before<title>tail</title",[["beforetail</title"]]],
["title-cutoff-prefix","<table><tr><td>before<title>tail</titl",[["beforetail</titl"]]],
["xmp-cutoff","<table><tr><td>before<xmp>tail</xmp",[["beforetail</xmp"]]],
["xmp-cutoff-prefix","<table><tr><td>before<xmp>tail</xm",[["beforetail</xm"]]],
["depth-1","<table><tbody><tr><td><TABLE><TBODY><TR><TH>Avalue</tbody>loose</TABLE></td><td>last</td></tr></tbody></table>",[["looseAvalue","Avalue","last"],["Avalue"]]],
["depth-2","<table><tbody><tr><td><TABLE><TBODY><TR><TH>A<TABLE><TBODY><TR><TH>Avalue</tbody>loose</TABLE></tbody>loose</TABLE></td><td>last</td></tr></tbody></table>",[["looseAlooseAvalue","AlooseAvalue","Avalue","last"],["AlooseAvalue","Avalue"],["Avalue"]]],
["depth-3","<table><tbody><tr><td><TABLE><TBODY><TR><TH>A<TABLE><TBODY><TR><TH>A<TABLE><TBODY><TR><TH>Avalue</tbody>loose</TABLE></tbody>loose</TABLE></tbody>loose</TABLE></td><td>last</td></tr></tbody></table>",[["looseAlooseAlooseAvalue","AlooseAlooseAvalue","AlooseAvalue","Avalue","last"],["AlooseAlooseAvalue","AlooseAvalue","Avalue"],["AlooseAvalue","Avalue"],["Avalue"]]],
["depth-4","<table><tbody><tr><td><TABLE><TBODY><TR><TH>A<TABLE><TBODY><TR><TH>A<TABLE><TBODY><TR><TH>A<TABLE><TBODY><TR><TH>Avalue</tbody>loose</TABLE></tbody>loose</TABLE></tbody>loose</TABLE></tbody>loose</TABLE></td><td>last</td></tr></tbody></table>",[["looseAlooseAlooseAlooseAvalue","AlooseAlooseAlooseAvalue","AlooseAlooseAvalue","AlooseAvalue","Avalue","last"],["AlooseAlooseAlooseAvalue","AlooseAlooseAvalue","AlooseAvalue","Avalue"],["AlooseAlooseAvalue","AlooseAvalue","Avalue"],["AlooseAvalue","Avalue"],["Avalue"]]],
["textarea-end-0","<table><tr><td>alpha<textarea>beta</textarea",[["alphabeta</textarea"]]],
["textarea-end-1","<table><tr><td>alpha<textarea>beta</textarea ",[["alphabeta"]]],
["textarea-end-2","<table><tr><td>alpha<textarea>beta</textarea/",[["alphabeta"]]],
["textarea-end-3","<table><tr><td>alpha<textarea>beta</textarea class",[["alphabeta"]]],
["textarea-end-4","<table><tr><td>alpha<textarea>beta</textarea x=",[["alphabeta"]]],
["textarea-end-5","<table><tr><td>alpha<textarea>beta</textarea x=\"unfinished",[["alphabeta"]]],
["textarea-end-6","<table><tr><td>alpha<textarea>beta</textarea x=unfinished",[["alphabeta"]]],
["textarea-end-7","<table><tr><td>alpha<textarea>beta</textarea x=\"a>b\">tail",[["alphabetatail"]]],
["textarea-end-8","<table><tr><td>alpha<textarea>beta</textarea x=bare>tail",[["alphabetatail"]]],
["textarea-end-9","<table><tr><td>alpha<textarea>beta</textareaY>tail",[["alphabeta</textareaY>tail"]]],
["title-end-0","<table><tr><td>alpha<title>beta</title",[["alphabeta</title"]]],
["title-end-1","<table><tr><td>alpha<title>beta</title ",[["alphabeta"]]],
["title-end-2","<table><tr><td>alpha<title>beta</title/",[["alphabeta"]]],
["title-end-3","<table><tr><td>alpha<title>beta</title class",[["alphabeta"]]],
["title-end-4","<table><tr><td>alpha<title>beta</title x=",[["alphabeta"]]],
["title-end-5","<table><tr><td>alpha<title>beta</title x=\"unfinished",[["alphabeta"]]],
["title-end-6","<table><tr><td>alpha<title>beta</title x=unfinished",[["alphabeta"]]],
["title-end-7","<table><tr><td>alpha<title>beta</title x=\"a>b\">tail",[["alphabetatail"]]],
["title-end-8","<table><tr><td>alpha<title>beta</title x=bare>tail",[["alphabetatail"]]],
["title-end-9","<table><tr><td>alpha<title>beta</titleY>tail",[["alphabeta</titleY>tail"]]],
["xmp-end-0","<table><tr><td>alpha<xmp>beta</xmp",[["alphabeta</xmp"]]],
["xmp-end-1","<table><tr><td>alpha<xmp>beta</xmp ",[["alphabeta"]]],
["xmp-end-2","<table><tr><td>alpha<xmp>beta</xmp/",[["alphabeta"]]],
["xmp-end-3","<table><tr><td>alpha<xmp>beta</xmp class",[["alphabeta"]]],
["xmp-end-4","<table><tr><td>alpha<xmp>beta</xmp x=",[["alphabeta"]]],
["xmp-end-5","<table><tr><td>alpha<xmp>beta</xmp x=\"unfinished",[["alphabeta"]]],
["xmp-end-6","<table><tr><td>alpha<xmp>beta</xmp x=unfinished",[["alphabeta"]]],
["xmp-end-7","<table><tr><td>alpha<xmp>beta</xmp x=\"a>b\">tail",[["alphabetatail"]]],
["xmp-end-8","<table><tr><td>alpha<xmp>beta</xmp x=bare>tail",[["alphabetatail"]]],
["xmp-end-9","<table><tr><td>alpha<xmp>beta</xmpY>tail",[["alphabeta</xmpY>tail"]]],
["line-0","<table><tr><td>A<textarea>\rté</textarea>Z</td><td>last</td></tr></table>",[["AtéZ","last"]]],
["line-1","<table><tr><td>A<textarea>\r\nté</textarea>Z</td><td>last</td></tr></table>",[["AtéZ","last"]]],
["line-2","<table><tr><td>A<textarea>\nté</textarea>Z</td><td>last</td></tr></table>",[["AtéZ","last"]]],
["line-3","<table><tr><td>A<textarea>&#xA;té</textarea>Z</td><td>last</td></tr></table>",[["AtéZ","last"]]],
["line-4","<table><tr><td>A<textarea>&#10;té</textarea>Z</td><td>last</td></tr></table>",[["AtéZ","last"]]],
["line-5","<table><tr><td>A<textarea>&NewLine;té</textarea>Z</td><td>last</td></tr></table>",[["AtéZ","last"]]]
]"#;

    // Chromium rows after TSV conversion, for cases where conversion changes the rows.
    const CHROMIUM_TSV_OVERRIDES: &str = r#"{
"empty-then-plain":null,
"textarea-blank":[["a"],["b"]],
"cell-textarea-windows":[["beforeX"],["Y"],["Zafter","last"]],
"nest-textarea-windows":[["outerbeforeX"],["Y"],["Zafterend","beforeX"],["Y"],["Zafter","last"],["beforeX"],["Y"],["Zafter"]]
}"#;

    #[test]
    fn table_rows_and_clipboard_paste_match_chromium() {
        use crate::clipboard::read_table_area;
        use serde_json::json;
        use std::collections::HashMap;
        use ui::ClipboardItem;

        let cases: Vec<(&str, String, Vec<Vec<String>>)> =
            serde_json::from_str(CHROMIUM_CASES).expect("Chromium table fixtures");
        let tsv_overrides: HashMap<&str, Option<Vec<Vec<String>>>> =
            serde_json::from_str(CHROMIUM_TSV_OVERRIDES).expect("Chromium TSV fixtures");
        assert_eq!(cases.len(), 119);
        for (name, html, expected) in &cases {
            assert_eq!(
                first_html_table_rows(html).as_ref(),
                Some(expected),
                "{name}: HTML table rows"
            );

            let item = ClipboardItem::new_string_with_json_metadata(
                String::new(),
                json!({"text/html": html}),
            );
            let expected_tsv = tsv_overrides
                .get(name)
                .map_or(Some(expected), Option::as_ref);
            assert_eq!(
                read_table_area(&item).as_ref(),
                expected_tsv,
                "{name}: clipboard paste rows"
            );
        }
        eprintln!(
            "Chromium HTML and clipboard paste cases: {0}/{0} each",
            cases.len()
        );
    }
}
