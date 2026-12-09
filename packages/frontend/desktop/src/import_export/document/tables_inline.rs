use std::fmt::Write;

use blocksuite_editor::{
    clipboard::sanitize::sanitize_url,
    database::{format_database_date, format_database_number, format_database_progress},
};
use blocksuite_playground_doc::read::{
    DatabaseCellValue, DatabaseColumn, DatabaseData, DatabaseSelectOption, RichText, TableData,
};
use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

use super::{Document, markdown_escape};

impl<'a> Document<'a> {
    pub(super) fn simple_rows(self, data: &TableData) -> Vec<Vec<String>> {
        data.rows
            .iter()
            .map(|row| {
                data.columns
                    .iter()
                    .map(|col| {
                        data.cell(&row.row_id, &col.column_id)
                            .map_or_else(String::new, |cell| self.inline(&cell.text))
                    })
                    .collect()
            })
            .collect()
    }

    pub(super) fn database_rows(self, data: &DatabaseData) -> Vec<Vec<String>> {
        let has_title = data
            .columns
            .iter()
            .any(|column| column.column_type == "title");
        let select_options: Vec<Vec<DatabaseSelectOption>> = data
            .columns
            .iter()
            .map(DatabaseColumn::select_options)
            .collect();
        let mut rows = vec![
            (!has_title)
                .then(|| self.text("Title"))
                .into_iter()
                .chain(data.columns.iter().map(|column| self.text(&column.name)))
                .collect(),
        ];
        rows.extend(data.rows.iter().map(|row| {
            (!has_title)
                .then(|| self.inline(&row.title))
                .into_iter()
                .chain(
                    data.columns
                        .iter()
                        .zip(&select_options)
                        .map(|(column, options)| {
                            if column.column_type == "title" {
                                return self.inline(&row.title);
                            }
                            let cell = data.cell(&row.row_id, &column.id);
                            match cell {
                                Some(cell)
                                    if matches!(
                                        column.column_type.as_str(),
                                        "date" | "number" | "progress"
                                    ) =>
                                {
                                    self.text(&database_number(column, cell))
                                }
                                Some(DatabaseCellValue::RichText(text)) => self.inline(text),
                                Some(DatabaseCellValue::Text(text))
                                    if column.column_type == "select" =>
                                {
                                    self.text(
                                        options
                                            .iter()
                                            .find(|option| option.id == *text)
                                            .map_or(text.as_str(), |option| option.value.as_str()),
                                    )
                                }
                                Some(DatabaseCellValue::Text(text)) => self.text(text),
                                Some(DatabaseCellValue::MultiSelect(ids)) => self.text(
                                    &ids.iter()
                                        .map(|id| {
                                            options
                                                .iter()
                                                .find(|option| option.id == *id)
                                                .map_or(id.as_str(), |option| option.value.as_str())
                                        })
                                        .collect::<Vec<_>>()
                                        .join(", "),
                                ),
                                Some(DatabaseCellValue::Number(n)) => n.to_string(),
                                Some(DatabaseCellValue::Integer(n)) => n.to_string(),
                                Some(DatabaseCellValue::Bool(value)) => value.to_string(),
                                Some(DatabaseCellValue::Json(value)) => {
                                    self.text(&value.to_string())
                                }
                                _ => String::new(),
                            }
                        }),
                )
                .collect()
        }));
        rows
    }

    pub(super) fn table(self, rows: Vec<Vec<String>>, out: &mut String) {
        let Some(header) = rows.first().filter(|row| !row.is_empty()) else {
            return;
        };
        if self.html {
            out.push_str("<table>\n");
        }
        for (index, row) in rows.iter().enumerate() {
            if self.html {
                let tag = if index == 0 { "th" } else { "td" };
                out.push_str(if index == 0 { "<thead><tr>" } else { "<tr>" });
                for cell in row {
                    let _ = write!(out, "<{tag}>{cell}</{tag}>");
                }
                out.push_str(match index {
                    0 if rows.len() > 1 => "</tr></thead><tbody>\n",
                    0 => "</tr></thead>\n",
                    _ => "</tr>\n",
                });
            } else {
                out.push('|');
                for cell in row {
                    out.push(' ');
                    let mut escaped = false;
                    for ch in cell.chars() {
                        match ch {
                            '\n' => out.push_str("<br>"),
                            '|' if !escaped => out.push_str("\\|"),
                            _ => out.push(ch),
                        }
                        escaped = ch == '\\' && !escaped;
                    }
                    out.push_str(" |");
                }
                out.push('\n');
                if index == 0 {
                    let _ = writeln!(out, "|{}", " --- |".repeat(header.len()));
                }
            }
        }
        out.push_str(if !self.html {
            "\n"
        } else if rows.len() > 1 {
            "</tbody></table>\n"
        } else {
            "</table>\n"
        });
    }

    pub(super) fn inline(self, text: &RichText) -> String {
        if text.delta.is_empty() {
            return self.text(&text.plain);
        }
        let mut out = String::new();
        for op in &text.delta {
            let TextDeltaOp::Insert {
                insert: TextInsert::Text(raw),
                format,
            } = op
            else {
                continue;
            };
            let Some(attrs) = format else {
                out.push_str(&self.text(raw));
                continue;
            };
            let reference = self.reference(attrs);
            let content = reference.as_ref().map_or(raw.as_str(), |(title, _)| title);
            let marks = [
                ("bold", "strong", "**"),
                ("italic", "em", "*"),
                ("strike", "s", "~~"),
                ("underline", "u", ""),
            ];
            let (leading, content, trailing) = if !self.html
                && attrs.get("code") != Some(&Any::True)
                && !content.trim().is_empty()
                && marks
                    .iter()
                    .any(|(mark, ..)| attrs.get(*mark) == Some(&Any::True))
            {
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
            let mut rendered = self.text(content);
            let url = reference
                .as_ref()
                .map(|(_, url)| url.as_str())
                .or_else(|| string(attrs.get("link")));
            if attrs.get("code") == Some(&Any::True) {
                if self.html {
                    rendered = format!("<code>{rendered}</code>");
                } else {
                    let delim = fence(content, 1);
                    let pad = if content.starts_with('`')
                        || content.ends_with('`')
                        || content.starts_with(' ')
                        || content.ends_with(' ')
                    {
                        " "
                    } else {
                        ""
                    };
                    rendered = format!("{delim}{pad}{content}{pad}{delim}");
                }
            }
            for (mark, tag, md) in marks {
                if !content.trim().is_empty() && attrs.get(mark) == Some(&Any::True) {
                    rendered = if self.html || md.is_empty() {
                        format!("<{tag}>{rendered}</{tag}>")
                    } else {
                        format!("{md}{rendered}{md}")
                    };
                }
            }
            if let Some(tex) = string(attrs.get("latex")) {
                rendered = if self.html {
                    format!("<code>{}</code>", escape(tex))
                } else {
                    format!("${tex}$")
                };
            }
            if let Some(url) = url {
                rendered = self.link(&rendered, url);
            }
            out.push_str(leading);
            out.push_str(&rendered);
            out.push_str(trailing);
        }
        out
    }

    pub(super) fn text(self, value: &str) -> String {
        if self.html {
            escape(value)
        } else {
            markdown_escape::text(value)
        }
    }

    pub(super) fn link(self, label: &str, url: &str) -> String {
        match sanitize_url(url) {
            Some(url) if self.html => format!("<a href=\"{}\">{label}</a>", escape(&url)),
            Some(url) => format!("[{label}]({})", markdown_url(&url)),
            None => label.to_owned(),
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

fn string(value: Option<&Any>) -> Option<&str> {
    match value? {
        Any::String(value) => Some(value),
        _ => None,
    }
}

pub(super) fn fence(text: &str, min: usize) -> String {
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
    "`".repeat(min.max(longest + 1))
}

fn markdown_url(url: &str) -> String {
    let mut escaped = String::new();
    for ch in url.chars() {
        if ch.is_whitespace() || matches!(ch, '(' | ')' | '<' | '>') {
            for byte in ch.encode_utf8(&mut [0; 4]).bytes() {
                let _ = write!(escaped, "%{byte:02X}");
            }
        } else {
            escaped.push(ch);
        }
    }
    escaped
}

fn database_number(column: &DatabaseColumn, cell: &DatabaseCellValue) -> String {
    let formatted = match column.column_type.as_str() {
        "date" => cell.as_i64().map(|ms| format_database_date(ms, 0)),
        "progress" => cell.as_i64().map(|raw| format_database_progress(raw).1),
        "number" => cell.as_f64().map(|value| {
            let format = column.data["format"].as_str().unwrap_or("number");
            let decimal = column.data["decimal"]
                .as_u64()
                .map(|digits| digits.min(20) as usize);
            format_database_number(value, format, decimal)
        }),
        _ => None,
    };
    formatted
        .unwrap_or_default()
        .trim_matches(['\u{2066}', '\u{2069}'])
        .to_owned()
}

pub(super) fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
