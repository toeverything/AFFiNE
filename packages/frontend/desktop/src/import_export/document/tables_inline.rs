use std::fmt::Write;

use blocksuite_editor::{
    clipboard::sanitize::sanitize_url,
    database::{format_database_date, format_database_progress, format_number_cell},
};
use blocksuite_playground_doc::read::{
    DatabaseCellValue, DatabaseColumn, DatabaseData, DatabaseRow, DatabaseSelectOption, RichText,
    TableData,
};
use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

use super::{Document, markdown_escape};

const MARKS: [(&str, &str, &str); 4] = [
    ("bold", "strong", "**"),
    ("italic", "em", "*"),
    ("strike", "s", "~~"),
    ("underline", "u", ""),
];

impl<'a> Document<'a> {
    pub(super) fn write_simple_table(self, data: &TableData, out: &mut String) {
        if data.rows.is_empty() || data.columns.is_empty() {
            return;
        }
        let has_body_rows = data.rows.len() > 1;
        let col_count = data.columns.len();
        let mut cell_buf = String::new();
        if self.html {
            out.push_str("<table>\n");
        }
        for (index, row) in data.rows.iter().enumerate() {
            let header = index == 0;
            out.push_str(if !self.html {
                "|"
            } else if header {
                "<thead><tr>"
            } else {
                "<tr>"
            });
            for col in &data.columns {
                write_table_cell(self.html, header, out, &mut cell_buf, |dst| {
                    if let Some(cell) = data.cell(&row.row_id, &col.column_id) {
                        self.write_inline(&cell.text, dst);
                    }
                });
            }
            write_table_row_end(self.html, header, col_count, has_body_rows, out);
        }
        write_table_end(self.html, has_body_rows, out);
    }

    pub(super) fn write_database_table(self, data: &DatabaseData, out: &mut String) {
        let has_title = data
            .columns
            .iter()
            .any(|column| column.column_type == "title");
        let col_count = usize::from(!has_title) + data.columns.len();
        if col_count == 0 {
            return;
        }
        let mut cell_buf = String::new();
        if self.html {
            out.push_str("<table>\n");
        }
        out.push_str(if self.html { "<thead><tr>" } else { "|" });
        if !has_title {
            write_table_cell(self.html, true, out, &mut cell_buf, |dst| {
                self.write_text("Title", dst);
            });
        }
        for column in &data.columns {
            write_table_cell(self.html, true, out, &mut cell_buf, |dst| {
                self.write_text(&column.name, dst);
            });
        }
        if data.rows.is_empty() {
            write_table_row_end(self.html, true, col_count, false, out);
            write_table_end(self.html, false, out);
            return;
        }
        write_table_row_end(self.html, true, col_count, true, out);

        let select_options: Vec<Vec<DatabaseSelectOption>> = data
            .columns
            .iter()
            .map(|column| {
                let mut opts = column.select_options();
                if opts.len() > 1 {
                    affine_client::sort_slice_by(&mut opts, |a, b| a.id.cmp(&b.id));
                    opts.dedup_by(|a, b| a.id == b.id);
                }
                opts
            })
            .collect();
        let mut col_slots: Vec<(&str, usize)> = data
            .columns
            .iter()
            .enumerate()
            .map(|(idx, col)| (col.id.as_str(), idx))
            .collect();
        affine_client::sort_slice_by(&mut col_slots, |a, b| a.0.cmp(b.0));
        let mut row_vals: Vec<Option<&DatabaseCellValue>> = vec![None; data.columns.len()];

        for row in &data.rows {
            row_vals.fill(None);
            let mut cursor = 0;
            for (cell_col_id, val) in data.row_cells(&row.row_id) {
                while cursor < col_slots.len() && col_slots[cursor].0 < cell_col_id {
                    cursor += 1;
                }
                while cursor < col_slots.len() && col_slots[cursor].0 == cell_col_id {
                    row_vals[col_slots[cursor].1] = Some(val);
                    cursor += 1;
                }
                if cursor >= col_slots.len() {
                    break;
                }
            }

            out.push_str(if self.html { "<tr>" } else { "|" });
            if !has_title {
                write_table_cell(self.html, false, out, &mut cell_buf, |dst| {
                    self.write_inline(&row.title, dst);
                });
            }
            for ((column, options), cell) in data
                .columns
                .iter()
                .zip(&select_options)
                .zip(row_vals.iter().copied())
            {
                write_table_cell(self.html, false, out, &mut cell_buf, |dst| {
                    self.write_database_cell(row, column, options, cell, dst);
                });
            }
            write_table_row_end(self.html, false, col_count, true, out);
        }
        write_table_end(self.html, true, out);
    }

    fn write_database_cell(
        self,
        row: &DatabaseRow,
        column: &DatabaseColumn,
        options: &[DatabaseSelectOption],
        cell: Option<&DatabaseCellValue>,
        dst: &mut String,
    ) {
        if column.column_type == "title" {
            self.write_inline(&row.title, dst);
            return;
        }
        match cell {
            Some(cell) if matches!(column.column_type.as_str(), "date" | "number" | "progress") => {
                let formatted = database_number(column, cell);
                self.write_text(formatted.trim_matches(['\u{2066}', '\u{2069}']), dst);
            }
            Some(DatabaseCellValue::RichText(text)) => self.write_inline(text, dst),
            Some(DatabaseCellValue::Text(text)) if column.column_type == "select" => {
                self.write_text(lookup_option(options, text), dst);
            }
            Some(DatabaseCellValue::Text(text)) => self.write_text(text, dst),
            Some(DatabaseCellValue::MultiSelect(ids)) => {
                for (index, id) in ids.iter().enumerate() {
                    if index > 0 {
                        dst.push_str(", ");
                    }
                    self.write_text(lookup_option(options, id), dst);
                }
            }
            Some(DatabaseCellValue::Number(n)) => {
                let _ = write!(dst, "{n}");
            }
            Some(DatabaseCellValue::Integer(n)) => {
                let _ = write!(dst, "{n}");
            }
            Some(DatabaseCellValue::Bool(v)) => dst.push_str(if *v { "true" } else { "false" }),
            Some(DatabaseCellValue::Json(value)) => self.write_text(&value.to_string(), dst),
            _ => {}
        }
    }

    pub(super) fn write_inline(self, text: &RichText, out: &mut String) {
        if text.delta.is_empty() {
            self.write_text(&text.plain, out);
            return;
        }
        for op in &text.delta {
            let TextDeltaOp::Insert {
                insert: TextInsert::Text(raw),
                format,
            } = op
            else {
                continue;
            };
            let Some(attrs) = format else {
                self.write_text(raw, out);
                continue;
            };
            self.write_formatted_span(raw, attrs, out);
        }
    }

    fn write_formatted_span(self, raw: &str, attrs: &TextAttributes, out: &mut String) {
        let reference = self.reference(attrs);
        let content = reference.as_ref().map_or(raw, |(title, _)| title.as_str());
        let has_code = attrs.get("code") == Some(&Any::True);
        let mut mark_mask = 0u8;
        if !content.trim().is_empty() {
            for (i, (key, ..)) in MARKS.iter().enumerate() {
                if attrs.get(*key) == Some(&Any::True) {
                    mark_mask |= 1 << i;
                }
            }
        }
        let (leading, content, trailing) = if !self.html && !has_code && mark_mask != 0 {
            let without_leading = content.trim_start();
            let core = without_leading.trim_end();
            (
                &content[..content.len() - without_leading.len()],
                core,
                &without_leading[core.len()..],
            )
        } else {
            ("", content, "")
        };
        let url = reference
            .as_ref()
            .map(|(_, url)| url.as_str())
            .or_else(|| string(attrs.get("link")));
        let latex = string(attrs.get("latex"));

        out.push_str(leading);
        let write_body = |dst: &mut String| {
            if let Some(tex) = latex {
                if self.html {
                    dst.push_str("<code>");
                    write_html_escaped(dst, tex);
                    dst.push_str("</code>");
                } else {
                    dst.push('$');
                    dst.push_str(tex);
                    dst.push('$');
                }
                return;
            }
            write_marks(dst, self.html, mark_mask, false);
            if has_code && self.html {
                dst.push_str("<code>");
                write_html_escaped(dst, content);
                dst.push_str("</code>");
            } else if has_code {
                let pad = if content.starts_with(['`', ' ']) || content.ends_with(['`', ' ']) {
                    " "
                } else {
                    ""
                };
                write_fence(dst, content, 1);
                dst.push_str(pad);
                dst.push_str(content);
                dst.push_str(pad);
                write_fence(dst, content, 1);
            } else {
                self.write_text(content, dst);
            }
            write_marks(dst, self.html, mark_mask, true);
        };
        if let Some(url) = url {
            self.write_link_with(url, out, write_body);
        } else {
            write_body(out);
        }
        out.push_str(trailing);
    }

    pub(super) fn write_text(self, value: &str, out: &mut String) {
        if self.html {
            write_html_escaped(out, value);
        } else {
            markdown_escape::write_text(out, value);
        }
    }

    pub(super) fn write_link_with(
        self,
        url: &str,
        out: &mut String,
        write_label: impl FnOnce(&mut String),
    ) {
        match sanitize_url(url) {
            Some(url) if self.html => {
                out.push_str("<a href=\"");
                write_html_escaped(out, &url);
                out.push_str("\">");
                write_label(out);
                out.push_str("</a>");
            }
            Some(url) => {
                out.push('[');
                write_label(out);
                out.push_str("](");
                write_markdown_url(out, &url);
                out.push(')');
            }
            None => write_label(out),
        }
    }

    fn reference(self, attrs: &TextAttributes) -> Option<(String, String)> {
        let Any::Object(reference) = attrs.get("reference")? else {
            return None;
        };
        let page = string(reference.get("pageId"))?;
        let title = string(reference.get("title"))
            .or_else(|| self.document_title(page))
            .filter(|title| !title.is_empty())
            .unwrap_or("Untitled");
        let params = match reference.get("params") {
            Some(Any::Object(params)) => Some(params),
            _ => None,
        };
        let ids = |key| match params.and_then(|params| params.get(key)) {
            Some(Any::Array(ids)) => ids
                .iter()
                .filter_map(|value| string(Some(value)))
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        let mode = params.and_then(|params| string(params.get("mode")));
        let url = playground::BlockLink::document_url(
            self.origin,
            self.workspace,
            page,
            mode,
            &ids("blockIds"),
            &ids("elementIds"),
            false,
        );
        Some((title.to_owned(), url))
    }
}

fn lookup_option<'a>(options: &'a [DatabaseSelectOption], id: &'a str) -> &'a str {
    options
        .binary_search_by(|option| option.id.as_str().cmp(id))
        .map_or(id, |idx| options[idx].value.as_str())
}

fn write_marks(dst: &mut String, html: bool, mark_mask: u8, close: bool) {
    if mark_mask == 0 {
        return;
    }
    let indices: [usize; 4] = if close { [0, 1, 2, 3] } else { [3, 2, 1, 0] };
    for idx in indices {
        if mark_mask & (1 << idx) != 0 {
            let (_, tag, md) = MARKS[idx];
            if html || md.is_empty() {
                dst.push_str(if close { "</" } else { "<" });
                dst.push_str(tag);
                dst.push('>');
            } else {
                dst.push_str(md);
            }
        }
    }
}

fn write_table_cell(
    html: bool,
    header: bool,
    out: &mut String,
    cell_buf: &mut String,
    write_cell: impl FnOnce(&mut String),
) {
    if html {
        let (open, close) = if header {
            ("<th>", "</th>")
        } else {
            ("<td>", "</td>")
        };
        out.push_str(open);
        write_cell(out);
        out.push_str(close);
    } else {
        out.push(' ');
        cell_buf.clear();
        write_cell(cell_buf);
        write_markdown_table_cell(out, cell_buf);
        out.push_str(" |");
    }
}

fn write_table_row_end(
    html: bool,
    header: bool,
    col_count: usize,
    has_body_rows: bool,
    out: &mut String,
) {
    if html {
        out.push_str(match (header, has_body_rows) {
            (true, true) => "</tr></thead><tbody>\n",
            (true, false) => "</tr></thead>\n",
            (false, _) => "</tr>\n",
        });
    } else if header {
        out.push_str("\n|");
        for _ in 0..col_count {
            out.push_str(" --- |");
        }
        out.push('\n');
    } else {
        out.push('\n');
    }
}

fn write_table_end(html: bool, has_body_rows: bool, out: &mut String) {
    out.push_str(if !html {
        "\n"
    } else if has_body_rows {
        "</tbody></table>\n"
    } else {
        "</table>\n"
    });
}

fn write_markdown_table_cell(out: &mut String, cell: &str) {
    let mut last = 0;
    let mut escaped = false;
    for (index, &byte) in cell.as_bytes().iter().enumerate() {
        match byte {
            b'\n' => {
                out.push_str(&cell[last..index]);
                out.push_str("<br>");
                last = index + 1;
                escaped = false;
            }
            b'|' => {
                if !escaped {
                    out.push_str(&cell[last..index]);
                    out.push_str("\\|");
                    last = index + 1;
                }
                escaped = false;
            }
            b'\\' => escaped = !escaped,
            _ => escaped = false,
        }
    }
    out.push_str(&cell[last..]);
}

fn string(value: Option<&Any>) -> Option<&str> {
    match value? {
        Any::String(value) => Some(value),
        _ => None,
    }
}

pub(super) fn write_fence(out: &mut String, text: &str, min: usize) {
    let mut longest = 0;
    let mut run = 0;
    for ch in text.chars() {
        if ch == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    for _ in 0..min.max(longest + 1) {
        out.push('`');
    }
}

fn write_markdown_url(out: &mut String, url: &str) {
    let mut last = 0;
    for (index, ch) in url.char_indices() {
        if ch.is_whitespace() || matches!(ch, '(' | ')' | '<' | '>') {
            out.push_str(&url[last..index]);
            for byte in ch.encode_utf8(&mut [0; 4]).bytes() {
                let _ = write!(out, "%{byte:02X}");
            }
            last = index + ch.len_utf8();
        }
    }
    out.push_str(&url[last..]);
}

fn database_number(column: &DatabaseColumn, cell: &DatabaseCellValue) -> String {
    let formatted = match column.column_type.as_str() {
        "date" => cell.as_i64().map(|ms| format_database_date(ms, 0)),
        "progress" => cell.as_i64().map(|raw| format_database_progress(raw).1),
        "number" => cell
            .as_f64()
            .map(|value| format_number_cell(value, &column.data)),
        _ => None,
    };
    formatted.unwrap_or_default()
}

pub(super) fn write_html_escaped(out: &mut String, text: &str) {
    let mut last = 0;
    for (index, &byte) in text.as_bytes().iter().enumerate() {
        let replacement = match byte {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            b'\'' => "&#39;",
            _ => continue,
        };
        out.push_str(&text[last..index]);
        out.push_str(replacement);
        last = index + 1;
    }
    out.push_str(&text[last..]);
}

pub(super) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    write_html_escaped(&mut out, text);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn database_number_uses_format_number_cell_when_decimal_is_omitted() {
        let missing_decimal = DatabaseColumn {
            id: "cost".into(),
            column_type: "number".into(),
            name: "Cost".into(),
            data: json!({ "format": "currencyUSD" }),
        };
        assert_eq!(
            database_number(&missing_decimal, &DatabaseCellValue::Number(1200.25)),
            "\u{2066}$1,200\u{2069}"
        );

        let one_decimal = DatabaseColumn {
            id: "cost".into(),
            column_type: "number".into(),
            name: "Cost".into(),
            data: json!({ "format": "currencyUSD", "decimal": 1 }),
        };
        assert_eq!(
            database_number(&one_decimal, &DatabaseCellValue::Number(1200.25)),
            "\u{2066}$1,200.3\u{2069}"
        );
    }
}
