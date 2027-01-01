use blocksuite_editor::{
    clipboard::{
        decode_html_snapshot, encode_html_snapshot, sanitize::decode_html_entities_attr,
        table_area_html, write_text_and_html,
    },
    database::{self, TableClipboardCell},
    i18n,
};
use ui::{ClipboardEntry, ClipboardItem, Context};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::PlaygroundView;

impl PlaygroundView {
    pub(super) fn database_clipboard_key(
        &mut self,
        block_id: &str,
        key: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(data) = self.database_data(block_id) else {
            return false;
        };
        let expected = self.flow.database_state.state_for(block_id);
        if !expected.selected_rows.is_empty() {
            return false;
        }
        if matches!(key, "c" | "x") {
            let Some(page) = self.page() else {
                return false;
            };
            let offset = self.utc_offset_resolver();
            if let Some(rows) = database::copy_table_cells(
                page.guid(),
                &self.flow.database_state,
                block_id,
                data,
                &self.page_titles,
                &offset,
            ) {
                let (plain, html) = TableClipboard::encode(rows);
                write_text_and_html(plain, html, cx);
                if key == "x" && !self.is_database_block_write_readonly(block_id) {
                    self.clear_focused_database_cells(block_id, cx);
                }
            }
        } else if let Some(item) = cx.read_from_clipboard() {
            self.paste_database_cells(block_id, &item, cx);
        } else {
            // The Web clipboard reads only in a `paste` event, which brings the
            // item to `paste_into_focused_database_cell`.
            return false;
        }
        true
    }

    /// Copy every shown cell of the rows of the Table row selection of `block_id` and show
    /// how many rows were copied (`0.27.5` `Copy` of the multi-row menu).
    pub(super) fn copy_database_row_selection(&mut self, block_id: &str, cx: &mut Context<Self>) {
        let (Some(data), Some(page)) = (self.database_data(block_id), self.page()) else {
            return;
        };
        let offset = self.utc_offset_resolver();
        let Some(rows) = database::copy_table_cells(
            page.guid(),
            &self.flow.database_state,
            block_id,
            data,
            &self.page_titles,
            &offset,
        ) else {
            return;
        };
        let message = i18n::editor_database_rows_copied(self.locale, rows.len() as u64);
        let (plain, html) = TableClipboard::encode(rows);
        write_text_and_html(plain, html, cx);
        self.show_timed_context_toast(&message, cx);
    }

    /// Paste into the focused Table cell of the active database. Return false
    /// when no Table cell has the focus.
    pub(crate) fn paste_into_focused_database_cell(
        &mut self,
        item: &ClipboardItem,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(block_id) = self.active_database_authoring_block() else {
            return false;
        };
        if self.database_input.is_some()
            || !self.database_navigation_ready(&block_id)
            || self.database_focused_cell(&block_id).is_none()
            || !self
                .flow
                .database_state
                .state_for(&block_id)
                .selected_rows
                .is_empty()
        {
            return false;
        }
        self.paste_database_cells(&block_id, item, cx);
        true
    }

    fn paste_database_cells(
        &mut self,
        block_id: &str,
        item: &ClipboardItem,
        cx: &mut Context<Self>,
    ) {
        if self.is_database_block_write_readonly(block_id) {
            return;
        }
        let Some(rows) = TableClipboard::from_item(item) else {
            return;
        };
        let snap = self.snapshot.clone();
        let Some(data) = snap
            .as_deref()
            .and_then(|snap| super::snapshot_database(snap, block_id))
        else {
            return;
        };
        let before = self
            .page()
            .and_then(|page| page.encode_state_vector_v1().ok());
        let now_ms = self.now_ms(cx) as u64;
        let offset = self.utc_offset_resolver();
        let changed = self
            .page_id
            .as_deref()
            .and_then(|id| self.state.workspace.page_mut(id))
            .is_some_and(|page| {
                database::paste_table_cells(
                    page,
                    &self.flow.database_state,
                    block_id,
                    data,
                    &self.page_titles,
                    &offset,
                    &rows,
                    now_ms,
                )
                .unwrap_or_default()
            });
        if changed {
            self.sync_after_database_mutation(before, cx);
        }
    }

    fn clear_focused_database_cells(&mut self, block_id: &str, cx: &mut Context<Self>) {
        if self.is_database_block_write_readonly(block_id) {
            return;
        }
        let snap = self.snapshot.clone();
        let Some(data) = snap
            .as_deref()
            .and_then(|snap| super::snapshot_database(snap, block_id))
        else {
            return;
        };
        let before = self
            .page()
            .and_then(|page| page.encode_state_vector_v1().ok());
        let now_ms = self.now_ms(cx) as u64;
        let offset = self.utc_offset_resolver();
        let changed = self
            .page_id
            .as_deref()
            .and_then(|id| self.state.workspace.page_mut(id))
            .is_some_and(|page| {
                let _ = page.stop_capturing();
                let res = database::clear_table_cells(
                    page,
                    &self.flow.database_state,
                    block_id,
                    data,
                    &self.page_titles,
                    &offset,
                    now_ms,
                )
                .unwrap_or_default();
                let _ = page.stop_capturing();
                res
            });
        if changed {
            self.sync_after_database_mutation(before, cx);
        }
    }
}

/// The `text/html` attribute that keeps the copied cells. A `Select` label
/// that contains a comma then stays one label. Text that another app wrote has
/// no such attribute and follows the BlockSuite `fromString` comma rule.
const TABLE_ATTR: &str = "data-affine-database-table";

#[derive(Deserialize, Serialize)]
struct TableClipboard {
    database_table: Vec<Vec<TableClipboardCell>>,
}

impl TableClipboard {
    /// Encode the cells as TSV `text/plain` and as an HTML table that keeps
    /// the cells in [`TABLE_ATTR`].
    fn encode(database_table: Vec<Vec<TableClipboardCell>>) -> (String, String) {
        let text = encode_tsv(&database_table);
        let plain: Vec<Vec<String>> = database_table
            .iter()
            .map(|row| {
                row.iter()
                    .map(|cell| cell.plain_text().into_owned())
                    .collect()
            })
            .collect();
        let json = serde_json::to_string(&Self { database_table }).unwrap_or_default();
        let html = format!(
            "<div {TABLE_ATTR}=\"{}\">{}</div>",
            encode_html_snapshot(&json),
            table_area_html(&plain)
        );
        (text, html)
    }

    fn from_item(item: &ClipboardItem) -> Option<Vec<Vec<TableClipboardCell>>> {
        let text = item.text().or_else(|| {
            item.entries()
                .iter()
                .any(|entry| matches!(entry, ClipboardEntry::String(_)))
                .then(String::new)
        })?;
        let html = item
            .metadata()
            .and_then(|metadata| serde_json::from_str::<Value>(metadata).ok())
            .and_then(|metadata| Some(metadata.get("text/html")?.as_str()?.to_owned()));
        Some(
            html.and_then(|html| Self::from_html(&html, &text))
                .unwrap_or_else(|| decode_tsv(&text)),
        )
    }

    /// Read the cells from [`TABLE_ATTR`] when they still give `text`.
    fn from_html(html: &str, text: &str) -> Option<Vec<Vec<TableClipboardCell>>> {
        let value = decode_html_entities_attr(table_attribute(html)?);
        let decoded;
        let json = if value.trim_start().starts_with('{') {
            value.as_ref()
        } else {
            decoded = decode_html_snapshot(&value)?;
            &decoded
        };
        let Self { database_table } = serde_json::from_str(json).ok()?;
        let width = database_table.first().map(Vec::len)?;
        (width > 0
            && database_table.iter().all(|row| row.len() == width)
            && encode_tsv(&database_table) == text)
            .then_some(database_table)
    }
}

#[derive(Clone, Copy)]
enum ForeignNamespace {
    Svg,
    Math,
}

enum Integration {
    None,
    Html,
    MathText,
}

enum Scope<'a> {
    Div(Option<&'a str>),
    Template,
    Html(&'a str),
    Foreign {
        tag: &'a str,
        namespace: ForeignNamespace,
        integration: Integration,
    },
}

fn tag_is(tag: &str, names: &[&str]) -> bool {
    names.iter().any(|name| tag.eq_ignore_ascii_case(name))
}

fn exits_foreign_content(tag: &str, closing: bool, font_format: bool) -> bool {
    if closing {
        tag_is(tag, &["br", "p"])
    } else {
        font_format
            || tag_is(
                tag,
                &[
                    "b",
                    "big",
                    "blockquote",
                    "body",
                    "br",
                    "center",
                    "code",
                    "dd",
                    "div",
                    "dl",
                    "dt",
                    "em",
                    "embed",
                    "h1",
                    "h2",
                    "h3",
                    "h4",
                    "h5",
                    "h6",
                    "head",
                    "hr",
                    "i",
                    "img",
                    "li",
                    "listing",
                    "menu",
                    "meta",
                    "nobr",
                    "ol",
                    "p",
                    "pre",
                    "ruby",
                    "s",
                    "small",
                    "span",
                    "strong",
                    "strike",
                    "sub",
                    "sup",
                    "table",
                    "tt",
                    "u",
                    "ul",
                    "var",
                ],
            )
    }
}

fn table_attribute(mut html: &str) -> Option<&str> {
    let space = |ch| matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0c');
    let mut scopes = Vec::new();
    'tags: while let Some((_, head)) = html.split_once('<') {
        html = head;
        if let Some(comment) = head.strip_prefix("!--") {
            html = comment.split_once("-->")?.1;
            continue;
        }
        if matches!(scopes.last(), Some(Scope::Foreign { .. }))
            && let Some(cdata) = head.strip_prefix("![CDATA[")
        {
            html = cdata.split_once("]]>")?.1;
            continue;
        }
        if head.starts_with(['!', '?']) {
            html = head.split_once('>')?.1;
            continue;
        }
        let closing = head.starts_with('/');
        let head = head.strip_prefix('/').unwrap_or(head);
        if !head.starts_with(|ch: char| ch.is_ascii_alphabetic()) {
            continue;
        }
        let end = head.find(|ch| space(ch) || matches!(ch, '/' | '>' | '<'))?;
        let (tag, mut attrs) = head.split_at(end);
        let table = tag.eq_ignore_ascii_case("table");
        let div = tag.eq_ignore_ascii_case("div");
        let template = tag.eq_ignore_ascii_case("template");
        let svg = tag.eq_ignore_ascii_case("svg");
        let math = tag.eq_ignore_ascii_case("math");
        let annotation = tag.eq_ignore_ascii_case("annotation-xml");
        let font = tag.eq_ignore_ascii_case("font");
        let mut value = None;
        let mut encoding = None;
        let mut font_format = false;
        let mut self_closing = false;
        loop {
            attrs = attrs.trim_start_matches(space);
            if let Some(rest) = attrs.strip_prefix('/') {
                attrs = rest;
                self_closing = attrs.starts_with('>');
                continue;
            }
            if let Some(rest) = attrs.strip_prefix('>') {
                html = rest;
                break;
            }
            if attrs.starts_with('<') {
                html = attrs;
                continue 'tags;
            }
            let name_start = usize::from(attrs.starts_with('='));
            let end = name_start
                + attrs[name_start..]
                    .find(|ch| space(ch) || matches!(ch, '=' | '/' | '>' | '<'))?;
            let (name, rest) = attrs.split_at(end);
            attrs = rest.trim_start_matches(space);
            let attr = if let Some(rest) = attrs.strip_prefix('=') {
                attrs = rest.trim_start_matches(space);
                let (raw, rest) = match *attrs.as_bytes().first()? {
                    quote @ (b'\'' | b'"') => attrs[1..].split_once(char::from(quote))?,
                    _ => attrs.split_at(attrs.find(|ch| space(ch) || ch == '>')?),
                };
                attrs = rest;
                raw
            } else {
                ""
            };
            if !closing && (table || div) && name.eq_ignore_ascii_case(TABLE_ATTR) {
                value.get_or_insert(attr);
            }
            if annotation && name.eq_ignore_ascii_case("encoding") {
                encoding.get_or_insert(attr);
            }
            font_format |= font && tag_is(name, &["color", "face", "size"]);
        }
        let mut foreign = match scopes.last() {
            Some(Scope::Foreign {
                namespace,
                integration,
                ..
            }) if closing
                || matches!(integration, Integration::None)
                || (matches!(integration, Integration::MathText)
                    && tag_is(tag, &["mglyph", "malignmark"])) =>
            {
                Some(*namespace)
            }
            _ => None,
        };
        // The HTML parser can pop foreign elements before it inserts a tag.
        if foreign.is_some() && exits_foreign_content(tag, closing, font_format) {
            while matches!(
                scopes.last(),
                Some(Scope::Foreign {
                    integration: Integration::None,
                    ..
                })
            ) {
                scopes.pop();
            }
            foreign = None;
        }
        if closing {
            let mut scan_foreign = foreign.is_some();
            let mut integration_boundary = false;
            for (index, scope) in scopes.iter().enumerate().rev() {
                let matches = match scope {
                    Scope::Foreign {
                        tag: open,
                        integration,
                        ..
                    } if scan_foreign => {
                        integration_boundary |= !matches!(integration, Integration::None);
                        open.eq_ignore_ascii_case(tag)
                    }
                    Scope::Foreign { .. } => break,
                    _ if integration_boundary => break,
                    Scope::Div(_) => div,
                    Scope::Template if !template => break,
                    Scope::Template => true,
                    Scope::Html(open) => open.eq_ignore_ascii_case(tag),
                };
                if matches {
                    scopes.truncate(index);
                    break;
                }
                scan_foreign &= matches!(scope, Scope::Foreign { .. });
            }
            continue;
        }
        let namespace = match foreign {
            Some(ForeignNamespace::Math)
                if svg
                    && matches!(scopes.last(), Some(Scope::Foreign { tag, .. })
                        if tag.eq_ignore_ascii_case("annotation-xml")) =>
            {
                Some(ForeignNamespace::Svg)
            }
            Some(namespace) => Some(namespace),
            None if svg => Some(ForeignNamespace::Svg),
            None if math => Some(ForeignNamespace::Math),
            None => None,
        };
        if let Some(namespace) = namespace {
            if !self_closing {
                let integration = match namespace {
                    ForeignNamespace::Svg if tag_is(tag, &["foreignobject", "desc", "title"]) => {
                        Integration::Html
                    }
                    ForeignNamespace::Math if tag_is(tag, &["mi", "mo", "mn", "ms", "mtext"]) => {
                        Integration::MathText
                    }
                    ForeignNamespace::Math
                        if annotation
                            && encoding.is_some_and(|encoding| {
                                let encoding = decode_html_entities_attr(encoding);
                                tag_is(&encoding, &["text/html", "application/xhtml+xml"])
                            }) =>
                    {
                        Integration::Html
                    }
                    _ => Integration::None,
                };
                scopes.push(Scope::Foreign {
                    tag,
                    namespace,
                    integration,
                });
            }
            continue;
        }
        if tag.eq_ignore_ascii_case("plaintext") {
            return None;
        }
        if tag_is(
            tag,
            &[
                "script", "style", "title", "textarea", "xmp", "iframe", "noembed", "noframes",
            ],
        ) {
            html = html.match_indices("</").find_map(|(start, close)| {
                let tail = &html[start + close.len()..];
                let name = tail.get(..tag.len())?;
                let boundary =
                    tail[tag.len()..].starts_with(|ch| space(ch) || matches!(ch, '/' | '>'));
                (name.eq_ignore_ascii_case(tag) && boundary).then_some(&html[start..])
            })?;
            continue;
        }
        if template {
            scopes.push(Scope::Template);
        } else if div {
            scopes.push(Scope::Div(value));
        } else if table && !scopes.iter().any(|scope| matches!(scope, Scope::Template)) {
            return value.or_else(|| {
                scopes.iter().rev().find_map(|scope| match scope {
                    Scope::Div(value) => *value,
                    _ => None,
                })
            });
        } else if scopes
            .iter()
            .any(|scope| matches!(scope, Scope::Foreign { .. }))
            && !tag_is(
                tag,
                &[
                    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta",
                    "param", "source", "track", "wbr",
                ],
            )
        {
            scopes.push(Scope::Html(tag));
        }
    }
    None
}

fn encode_tsv(rows: &[Vec<TableClipboardCell>]) -> String {
    let mut text = String::new();
    for (r, row) in rows.iter().enumerate() {
        if r > 0 {
            text.push('\n');
        }
        for (c, cell) in row.iter().enumerate() {
            if c > 0 {
                text.push('\t');
            }
            let cell = cell.plain_text();
            if (row.len() == 1 && cell.is_empty()) || cell.contains(['\t', '\n', '\r', '"']) {
                text.push('"');
                text.push_str(&cell.replace('"', "\"\""));
                text.push('"');
            } else {
                text.push_str(&cell);
            }
        }
    }
    text
}

fn decode_tsv(text: &str) -> Vec<Vec<TableClipboardCell>> {
    let mut chars = text.chars().peekable();
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut at_start = true;
    while let Some(ch) = chars.next() {
        match ch {
            '"' if quoted => {
                if chars.next_if_eq(&'"').is_some() {
                    cell.push('"');
                } else {
                    quoted = false;
                }
            }
            '"' if at_start => quoted = true,
            '\t' | '\n' | '\r' if !quoted => {
                row.push(TableClipboardCell::Text(std::mem::take(&mut cell)));
                at_start = true;
                if ch != '\t' {
                    if ch == '\r' {
                        chars.next_if_eq(&'\n');
                    }
                    rows.push(std::mem::take(&mut row));
                }
                continue;
            }
            _ => cell.push(ch),
        }
        at_start = false;
    }
    if !at_start || !row.is_empty() || rows.is_empty() {
        row.push(TableClipboardCell::Text(cell));
        rows.push(row);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::{
        TABLE_ATTR, TableClipboard, TableClipboardCell, decode_tsv, encode_html_snapshot,
        encode_tsv,
    };
    use serde_json::json;
    use ui::ClipboardItem;

    fn html_item(text: &str, html: &str) -> ClipboardItem {
        ClipboardItem::new_string_with_json_metadata(text.into(), json!({ "text/html": html }))
    }

    fn plain(rows: &[Vec<TableClipboardCell>]) -> Vec<Vec<String>> {
        rows.iter()
            .map(|row| {
                row.iter()
                    .map(|cell| cell.plain_text().into_owned())
                    .collect()
            })
            .collect()
    }

    #[test]
    fn tsv_and_clipboard_metadata_preserve_empty_fields() {
        for (text, expected) in [
            ("", vec![vec![""]]),
            ("A\n\n", vec![vec!["A"], vec![""]]),
            ("a\tb\r\n\tc\r\n", vec![vec!["a", "b"], vec!["", "c"]]),
            (
                "\"Tab\tvalue\"\t\"Line\nbreak\"\t\"Quote \"\"value\"\"\"",
                vec![vec!["Tab\tvalue", "Line\nbreak", "Quote \"value\""]],
            ),
        ] {
            assert_eq!(plain(&decode_tsv(text)), expected);
        }

        for (input, expected_text) in [
            (vec![vec!["Ready"]], "Ready"),
            (vec![vec![""]], "\"\""),
            (vec![vec!["A"], vec![""]], "A\n\"\""),
            (vec![vec![""], vec!["B"]], "\"\"\nB"),
            (vec![vec!["A"], vec![""], vec![""]], "A\n\"\"\n\"\""),
            (vec![vec![""], vec![""]], "\"\"\n\"\""),
            (vec![vec!["", ""], vec!["", ""]], "\t\n\t"),
            (vec![vec!["A", ""], vec!["", ""]], "A\t\n\t"),
            (vec![vec!["A", "B"], vec!["C", "D"]], "A\tB\nC\tD"),
        ] {
            let rows: Vec<_> = input
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|text| TableClipboardCell::Text((*text).to_string()))
                        .collect()
                })
                .collect();
            let text = encode_tsv(&rows);
            assert_eq!(text, expected_text);
            let plain_item = ClipboardItem::new_string(text.clone());
            assert_eq!(
                plain(&TableClipboard::from_item(&plain_item).unwrap()),
                input
            );
            let (encoded, html) = TableClipboard::encode(rows);
            assert_eq!(encoded, text);
            let item = html_item(&text, &html);
            assert_eq!(plain(&TableClipboard::from_item(&item).unwrap()), input);
            assert_eq!(
                plain(&TableClipboard::from_item(&html_item("New text", &html)).unwrap()),
                [["New text"]]
            );
        }
    }

    #[test]
    fn html_cells_keep_comma_labels_and_other_html_follows_the_text() {
        let label = TableClipboardCell::Options {
            ids: vec!["o1".into()],
            labels: vec!["Sales, APAC".into()],
            source: None,
        };
        let (text, html) = TableClipboard::encode(vec![vec![label]]);
        assert_eq!(text, "Sales, APAC");
        let corrupt = html.replacen(
            "data-affine-database-table=\"",
            "data-affine-database-table=\"!",
            1,
        );
        // (item, expected cells: `Options` labels or `Text`)
        for (item, expected) in [
            (html_item(&text, &html), Ok(vec!["Sales, APAC"])),
            (ClipboardItem::new_string(text.clone()), Err("Sales, APAC")),
            (html_item(&text, "<p>Sales, APAC</p>"), Err("Sales, APAC")),
            (html_item(&text, &corrupt), Err("Sales, APAC")),
            (html_item("Sales", &html), Err("Sales")),
        ] {
            let rows = TableClipboard::from_item(&item).unwrap();
            let actual = match &rows[..] {
                [row] => match &row[..] {
                    [TableClipboardCell::Options { labels, .. }] => {
                        Ok(labels.iter().map(String::as_str).collect())
                    }
                    [TableClipboardCell::Text(text)] => Err(text.as_str()),
                    _ => panic!("one cell"),
                },
                _ => panic!("one row"),
            };
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn html_attribute_syntax_preserves_one_comma_label() {
        let payload = encode_html_snapshot(
            r#"{"database_table":[[{"ids":["o1"],"labels":["Sales, APAC"],"source":null}]]}"#,
        );
        for head in [
            format!("<table {TABLE_ATTR}='{payload}'>"),
            format!("<TABLE DATA-AFFINE-DATABASE-TABLE \n=\t \"{payload}\">"),
            format!("<table {TABLE_ATTR}={payload}>"),
            format!("<DIV DATA-AFFINE-DATABASE-TABLE = '{payload}'><table>"),
            format!("<div {TABLE_ATTR}=fake><table {TABLE_ATTR}='{payload}'>"),
            format!(
                "<div title=\"<table {TABLE_ATTR}='fake'>\"><table hidden data-other=\"{TABLE_ATTR}='fake' >\" x-{TABLE_ATTR}=fake {TABLE_ATTR}-extra=fake {TABLE_ATTR}='{payload}'>"
            ),
            format!(
                "<!-- <table {TABLE_ATTR}=fake> --><title><table></title><table {TABLE_ATTR}='{payload}'>"
            ),
        ] {
            let rows = TableClipboard::from_item(&html_item("Sales, APAC", &head)).unwrap();
            assert!(
                matches!(&rows[..], [row] if matches!(&row[..],
                    [TableClipboardCell::Options { labels, .. }] if labels == &["Sales, APAC"])),
                "{head}"
            );
        }
    }

    #[test]
    fn html_attribute_uses_the_first_body_table_and_its_open_divs() {
        let text = "Sales, APAC";
        let payload = encode_html_snapshot(
            r#"{"database_table":[[{"ids":["o1"],"labels":["Sales, APAC"]}]]}"#,
        );
        let wrapper = format!("<div {TABLE_ATTR}='{payload}'>");
        let table = "<table><tr><td>Sales, APAC</td></tr></table>";
        for html in [
            format!(
                "<template><table {TABLE_ATTR}='decoy'><tr><td>draft</td></tr></table></template>{wrapper}{table}</div>"
            ),
            format!(
                "<template><table><tr><td>draft</td></tr></table></template>{wrapper}{table}</div>"
            ),
            format!(
                "{wrapper}<style>td {{ color: red; }}</style><meta charset=\"utf-8\">{table}</div>"
            ),
            format!("{wrapper}<template></template>{table}</div>"),
            format!(
                "<!DOCTYPE html><!-- comment -->{wrapper}<!-- inner --><div class=\"inner\">{table}</div></div>"
            ),
            format!(
                "{wrapper}<template/><template></template><script>'</template>'</script><style>/* </template> */</style><textarea></template></textarea><div {TABLE_ATTR}='decoy'>{table}</div></template>{table}</div>"
            ),
            format!("{wrapper}<?ignore?><div {TABLE_ATTR}='decoy'></div>{table}</div>"),
            format!("<div {TABLE_ATTR}='decoy'>{wrapper}{table}</div></div>"),
        ] {
            let rows = TableClipboard::from_item(&html_item(text, &html)).unwrap();
            assert!(
                matches!(&rows[..], [row] if matches!(&row[..],
                    [TableClipboardCell::Options { labels, .. }] if labels == &[text])),
                "{html}"
            );
        }
    }

    #[test]
    fn database_paste_uses_the_body_table_after_foreign_content() {
        use super::super::tests_title_menus_and_keys::{Table, fixture};
        use blocksuite_playground_doc::schema::DatabaseColumnSpec;

        let (mut doc, db) = fixture();
        let page = doc.workspace.page_mut(crate::HOME_PAGE_ID).unwrap();
        page.add_database_column(
            &db,
            Some("v-table"),
            DatabaseColumnSpec {
                id: "target".into(),
                column_type: "multi-select".into(),
                name: "Region".into(),
                data: json!({ "options": [] }),
            },
            Some(1),
            24,
        )
        .unwrap();
        page.stop_capturing().unwrap();
        let table = Table::open(doc, db, 800);
        let before = table.read();

        let (text, body) = TableClipboard::encode(vec![vec![TableClipboardCell::Options {
            ids: vec!["o1".into()],
            labels: vec!["Sales, APAC".into()],
            source: None,
        }]]);
        for prefix in [
            r#"<svg xmlns="http://www.w3.org/2000/svg"><title/><path d="M0 0"/></svg>"#,
            r#"<svg><title></title><path d="M0 0"></path></svg>"#,
            "<svg/><math/>",
            "<svg data-x=a/b><title/></svg>",
            "<svg data-x=a/><title/></svg>",
            r#"<svg data-x="a/" ><title/></svg>"#,
            r#"<svg data-x="a/b"/><title/><table>decoy</table></title>"#,
            "<svg data-x=a /><title/><table>decoy</table></title>",
            "<math><mrow><math:table data-affine-database-table=decoy/></mrow></math>",
            "<svg><![CDATA[<table data-affine-database-table=decoy></table></svg>]]><title/></svg>",
            "<svg><style><![CDATA[/* <table> */]]></style></svg>",
            "<svg><foreignObject/><plaintext/><style/><template/><svg:div/></svg>",
            "<math><annotation-xml encoding='text/html'/><title/><math:div><math:table/></math:div></math>",
            "<template><svg><title/></svg><table>decoy</table></template>",
            "<svg><foreignObject><div data-affine-database-table=decoy></div></foreignObject></svg>",
        ] {
            table.select_cell("r2", "target");
            table.paste_event(html_item(&text, &format!("{prefix}{body}")));
            let data = table.read();
            let options = data
                .columns
                .iter()
                .find(|column| column.id == "target")
                .unwrap()
                .select_options();
            let [option] = options.as_slice() else {
                panic!("{prefix}: expected one option, got {}", options.len());
            };
            assert_eq!(option.value, "Sales, APAC", "{prefix}");
            assert_eq!(
                data.cells[&("r2".into(), "target".into())].as_string_list(),
                [option.id.as_str()],
                "{prefix}"
            );
            table.undo();
            let restored = table.read();
            assert_eq!(restored.cells, before.cells, "{prefix}");
            assert_eq!(restored.columns, before.columns, "{prefix}");
        }
    }

    #[test]
    fn html_integration_points_keep_tables_and_their_html_ancestors() {
        use super::table_attribute;

        for (html, expected) in [
            (
                "<svg><g><foreignObject><div data-affine-database-table=inner><table></table></div></foreignObject></g></svg>",
                Some("inner"),
            ),
            (
                "<div data-affine-database-table=outer><svg><foreignObject></div><table></table></foreignObject></svg></div>",
                Some("outer"),
            ),
            (
                "<svg><title><table data-affine-database-table=inner></table></title></svg>",
                Some("inner"),
            ),
            (
                "<svg><desc><title/><table>decoy</table></title><table data-affine-database-table=inner></table></desc></svg>",
                Some("inner"),
            ),
            (
                "<math><annotation-xml encoding='TEXT/HTML'><table data-affine-database-table=inner/></annotation-xml></math>",
                Some("inner/"),
            ),
            (
                "<math><annotation-xml encoding='application&#47;xhtml+xml'><svg><title/></svg><table data-affine-database-table=inner></table></annotation-xml></math>",
                Some("inner"),
            ),
            (
                "<math><annotation-xml encoding='text/plain'><svg><foreignObject><table data-affine-database-table=inner></table></foreignObject></svg></annotation-xml></math>",
                Some("inner"),
            ),
            (
                "<svg><foreignObject><template><table data-affine-database-table=decoy></table></template></foreignObject><svg:div data-affine-database-table=decoy><svg:table></svg:table></svg:div></svg><table></table>",
                None,
            ),
            (
                "<math><annotation-xml encoding='text/plain' encoding='text/html'><title/><table data-affine-database-table=first></table></annotation-xml></math><table></table>",
                Some("first"),
            ),
        ] {
            assert_eq!(table_attribute(html), expected, "{html}");
        }
        for name in ["mi", "mo", "mn", "ms", "mtext"] {
            let html = format!(
                "<math><{name}><title/><table>decoy</table></title><table data-affine-database-table=first></table></{name}></math>"
            );
            assert_eq!(table_attribute(&html), Some("first"), "{html}");
        }
        for name in ["mglyph", "malignmark"] {
            let html = format!(
                "<math><mtext><{name}><title/></{name}><table data-affine-database-table=first></table></mtext></math>"
            );
            assert_eq!(table_attribute(&html), Some("first"), "{html}");
        }
    }

    #[test]
    fn html_tables_can_end_foreign_content() {
        use super::table_attribute;

        let table = "<table data-affine-database-table=first></table>";
        for html in [
            format!("<math><mrow>{table}</mrow></math>"),
            format!("<svg><g>{table}</g></svg>"),
            format!("<svg><style>/* {table} */</style></svg>"),
            format!("<svg><g><b><title/><table>ignored</table></title>{table}</b></g></svg>"),
            format!(
                "<svg><g><font color=red><title/><table>ignored</table></title>{table}</font></g></svg>"
            ),
        ] {
            assert_eq!(table_attribute(&html), Some("first"), "{html}");
        }
    }

    #[test]
    fn html_attribute_entities_restore_labels_and_keep_text_validation() {
        let text = r#""Sales, APAC & <team> 'A' ""B""""#;
        let label = r#"Sales, APAC & <team> 'A' "B""#;
        for quote in ["&quot;", "&#34;", "&#x22;"] {
            let json = r#"{"database_table":[[{"ids":["o1"],"labels":["Sales, APAC &amp; &lt;team&gt; &apos;A&#39; \"B\""],"source":null}]]}"#;
            let html = format!("<table {TABLE_ATTR}='{}'>", json.replace('"', quote));
            let rows = TableClipboard::from_item(&html_item(text, &html)).unwrap();
            assert!(
                matches!(&rows[..], [row] if matches!(&row[..],
                    [TableClipboardCell::Options { labels, .. }] if labels == &[label])),
                "{quote}"
            );
            let rows = TableClipboard::from_item(&html_item("Edited", &html)).unwrap();
            assert!(matches!(&rows[..], [row] if matches!(&row[..],
                [TableClipboardCell::Text(value)] if value == "Edited")));
        }
    }

    #[test]
    fn html_attribute_ignores_decoys_and_invalid_cells() {
        let text = "Sales, APAC";
        let payload = encode_html_snapshot(
            r#"{"database_table":[[{"ids":["o1"],"labels":["Sales, APAC"]}]]}"#,
        );
        for html in [
            format!("<table x-{TABLE_ATTR}=\"{payload}\" {TABLE_ATTR}-extra='{payload}'>"),
            format!("<table data-note='{TABLE_ATTR}=\"{payload}\"'>"),
            format!("<div {TABLE_ATTR}=\"{payload}\"></div><table>"),
            format!("<table><tr><td>{TABLE_ATTR}=\"{payload}\"</td></tr></table>"),
            format!("<table><tr><td><div {TABLE_ATTR}=\"{payload}\"></div></td></tr></table>"),
            format!("<table {TABLE_ATTR}=\"{payload}\""),
            format!("<table {TABLE_ATTR}='{{\"database_table\":[[],[]]}}'>"),
            format!("<table {TABLE_ATTR}='{{\"database_table\":true}}'>"),
        ] {
            let rows = TableClipboard::from_item(&html_item(text, &html)).unwrap();
            assert!(
                matches!(&rows[..], [row] if matches!(&row[..],
                    [TableClipboardCell::Text(value)] if value == text)),
                "{html}"
            );
        }
    }
}
