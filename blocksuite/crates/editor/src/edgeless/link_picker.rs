//! Linked document picker of the Edgeless `Link` tool and the canvas `@` key (BlockSuite
//! `0.27.5` `insertLinkByQuickSearchCommand`): a filtered document list. The chosen document
//! goes on the canvas as an `affine:embed-linked-doc` card.

use ui::{
    AnyElement, Context, FontWeight, MouseButton, ScrollEvent, SharedString, Window, canvas, div,
    prelude::*, px,
};

use crate::{
    block_flow::FlowRect,
    directory::{EditorDocMode, EditorDocSummary},
    i18n::{self, Key, Locale},
    inline_input::{Utf16ImeBuffer, utf16_to_byte},
    theme::{FONT_SANS, IconPaint, Palette, PlaygroundTheme},
};

use super::EDGELESS_VIEWPORT_ID;

/// Rows the picker lists at most.
pub const LINK_PICKER_LIMIT: usize = 8;
const PANEL_MAX_W: f32 = 480.0;
const PANEL_TOP: f32 = 72.0;
const PANEL_BORDER: f32 = 1.0;
const PANEL_PAD: f32 = 8.0;
const QUERY_H: f32 = 40.0;
const ROW_H: f32 = 32.0;
const DIVIDER_H: f32 = 8.0;
/// Room the panel leaves under itself at the bottom of the canvas.
const PANEL_BOTTOM_GAP: f32 = 8.0;

/// Selectable row of [`LinkPicker`], shared by rendering, keyboard navigation, and selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkPickerRow {
    Doc {
        id: String,
        title: String,
        mode: EditorDocMode,
    },
    CreatePage,
    CreateEdgeless,
}

/// Open picker state: the single-line filter field with its caret and input method composition,
/// the matching documents, whether new-document rows may be created, the row that
/// `Enter` takes, and how far a list taller than its room is scrolled.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LinkPicker {
    pub input: Utf16ImeBuffer,
    pub docs: Vec<EditorDocSummary>,
    pub can_create: bool,
    pub intent_id: Option<String>,
    pub selected: usize,
    pub scroll_y: f32,
    /// Set by the keys, so the next frame scrolls the selected row into view.
    pub reveal_selected: bool,
}

impl LinkPicker {
    /// The filter as shown, with a running composition spliced in.
    pub fn query(&self) -> String {
        self.input.display_text()
    }

    pub fn composing(&self) -> bool {
        self.input.composing()
    }

    /// The filter field (`edgeless.link_picker.query`) in the coordinates of a canvas
    /// `viewport_width` wide, where input method candidates open.
    pub fn query_rect(viewport_width: f32) -> FlowRect {
        let (left, width) = panel_span(viewport_width);
        let inset = PANEL_PAD + PANEL_BORDER;
        FlowRect::new(
            left + inset,
            PANEL_TOP + inset,
            width - 2.0 * inset,
            QUERY_H,
        )
    }

    /// Whether creation rows (`CreatePage`, `CreateEdgeless`) are shown for the current query.
    /// Matches Web `0.27.5` `CreationQuickSearchSession`: hidden when `query.trim().is_empty()`.
    pub fn shows_creation_rows(&self) -> bool {
        self.can_create && !self.query().trim().is_empty()
    }

    /// Ordered selectable rows: matching documents followed by `CreatePage` and `CreateEdgeless`
    /// when `shows_creation_rows()` is enabled.
    pub fn rows(&self) -> Vec<LinkPickerRow> {
        let show_create = self.shows_creation_rows();
        let mut out = Vec::with_capacity(self.docs.len() + if show_create { 2 } else { 0 });
        out.extend(self.docs.iter().map(|doc| LinkPickerRow::Doc {
            id: doc.id.as_str().to_owned(),
            title: doc.title.clone(),
            mode: doc.mode,
        }));
        if show_create {
            out.push(LinkPickerRow::CreatePage);
            out.push(LinkPickerRow::CreateEdgeless);
        }
        out
    }

    /// Total selectable rows across existing documents and creation actions.
    pub fn row_count(&self) -> usize {
        self.docs.len() + if self.shows_creation_rows() { 2 } else { 0 }
    }

    /// Clamp `selected` into the current row range after the list updates.
    pub fn clamp_selection(&mut self) {
        let count = self.row_count();
        self.selected = if count == 0 {
            0
        } else {
            self.selected.min(count - 1)
        };
    }

    /// Move the selected row by `step`, wrapping at both ends.
    pub fn step(&mut self, step: isize) {
        let len = self.row_count() as isize;
        if len > 0 {
            self.selected = (self.selected as isize + step).rem_euclid(len) as usize;
            self.reveal_selected = true;
        } else {
            self.selected = 0;
        }
    }

    fn layout_rows(&self) -> (Vec<(LinkPickerRow, f32)>, Option<f32>, f32) {
        let rows = self.rows();
        let mut out = Vec::with_capacity(rows.len());
        let mut y = 0.0_f32;
        let mut divider_y = None;
        for row in rows {
            if matches!(row, LinkPickerRow::CreatePage) && !self.docs.is_empty() {
                divider_y = Some(y);
                y += DIVIDER_H;
            }
            out.push((row, y));
            y += ROW_H;
        }
        (out, divider_y, y)
    }

    /// The scroll offset of a list that shows `list_h` pixels of its rows.
    fn scroll_for(&self, list_h: f32) -> f32 {
        let (rows, _, content_h) = self.layout_rows();
        let max_scroll = (content_h - list_h).max(0.0);
        let scroll = if self.reveal_selected && !rows.is_empty() {
            let selected = self.selected.min(rows.len() - 1);
            let top = rows[selected].1;
            self.scroll_y.clamp(top + ROW_H - list_h, top)
        } else {
            self.scroll_y
        };
        scroll.clamp(0.0, max_scroll)
    }
}

/// Host callbacks: insert the document of a picker row, and keep the wheel scroll of the list.
pub trait EdgelessLinkPickerHost: 'static + Sized {
    fn edgeless_link_picker_choose(
        &mut self,
        row: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    );

    fn edgeless_link_picker_scroll(&mut self, scroll_y: f32, cx: &mut Context<Self>);
}

/// Left edge and width of the panel in a canvas `viewport_width` wide.
fn panel_span(viewport_width: f32) -> (f32, f32) {
    let width = PANEL_MAX_W.min(viewport_width - 32.0).max(160.0);
    (((viewport_width - width) * 0.5).round().max(8.0), width)
}

fn truncate_with_ellipsis(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let mut out = String::new();
    for _ in 0..max_chars {
        match chars.next() {
            Some(ch) => out.push(ch),
            None => return out,
        }
    }
    if chars.next().is_some() {
        out.pop();
        out.push('\u{2026}');
    }
    out
}

fn picker_row_presentation(
    row: &LinkPickerRow,
    trimmed_query: &str,
    locale: Locale,
) -> (&'static str, String) {
    match row {
        LinkPickerRow::Doc { title, mode, .. } => (
            match mode {
                EditorDocMode::Page => ui_tokens::icons::PAGE.name,
                EditorDocMode::Edgeless => ui_tokens::icons::EDGELESS.name,
            },
            if title.trim().is_empty() {
                Key::EditorCommonUntitled.t(locale).to_string()
            } else {
                title.clone()
            },
        ),
        LinkPickerRow::CreatePage => (ui_tokens::icons::NEW_XXX_PAGE.name, {
            let q = truncate_with_ellipsis(trimmed_query, 18);
            i18n::editor_edgeless_link_picker_create_named(locale, &q)
        }),
        LinkPickerRow::CreateEdgeless => (ui_tokens::icons::NEW_XXX_EDGELESS.name, {
            let q = truncate_with_ellipsis(trimmed_query, 14);
            i18n::editor_edgeless_link_picker_new_edgeless_named(locale, &q)
        }),
    }
}

/// The picker panel (`edgeless.link_picker`) and its screen rectangle, centered under the top of
/// the canvas. A list taller than the canvas leaves room for scrolls inside the panel.
pub fn build_link_picker<V: EdgelessLinkPickerHost>(
    picker: &LinkPicker,
    viewport_width: f32,
    viewport_height: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
    locale: Locale,
    cx: &mut Context<V>,
) -> (AnyElement, FlowRect) {
    let (left, width) = panel_span(viewport_width);
    let (rows, divider_y, content_h) = picker.layout_rows();
    let rows_h = content_h.max(ROW_H);
    let room = viewport_height - PANEL_TOP - PANEL_BOTTOM_GAP - 2.0 * PANEL_PAD - QUERY_H;
    let list_h = rows_h.min(room.max(ROW_H));
    let scroll_y = picker.scroll_for(list_h);
    let max_scroll = (rows_h - list_h).max(0.0);
    let height = 2.0 * PANEL_PAD + QUERY_H + list_h;
    let rect = FlowRect::new(left, PANEL_TOP, width, height);
    let hover_bg = palette.hover;
    let query = picker.query();
    let trimmed_query = query.trim().to_string();
    let selected = picker.selected.min(rows.len().saturating_sub(1));
    let query_color = if query.is_empty() {
        palette.text_secondary
    } else {
        palette.text_primary
    };
    let query_display_text = if query.is_empty() {
        Key::EditorEdgelessLinkPickerSearchDocs.t(locale).to_owned()
    } else {
        query.clone()
    };
    // A running composition shows underlined between the committed text around it.
    let query_text = match picker.input.marked_range() {
        Some(marked) => {
            let (start, end) = (
                utf16_to_byte(&query, marked.start),
                utf16_to_byte(&query, marked.end),
            );
            div()
                .flex()
                .whitespace_nowrap()
                .child(query[..start].to_string())
                .child(div().underline().child(query[start..end].to_string()))
                .child(query[end..].to_string())
                .into_any_element()
        }
        None => div()
            .whitespace_nowrap()
            .child(query_display_text.clone())
            .into_any_element(),
    };
    let mut panel = div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(width))
        .p(px(PANEL_PAD))
        .rounded(px(12.0))
        .bg(palette.panel)
        .border(px(PANEL_BORDER))
        .border_color(palette.border)
        .font_family(FONT_SANS)
        .flex()
        .flex_col()
        .cursor_default()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .snapshot(
            ui::snap_id!("edgeless.link_picker"),
            Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
        )
        .child(
            div()
                .h(px(QUERY_H))
                .px(px(8.0))
                .flex()
                .items_center()
                .overflow_hidden()
                .border_b_1()
                .border_color(palette.border)
                .text_size(px(15.0))
                .text_color(query_color)
                .snapshot(
                    ui::snap_id!("edgeless.link_picker.query"),
                    Some(ui::snap_id!("edgeless.link_picker")),
                )
                .snapshot_text(query_display_text.as_str())
                .child(query_text),
        );
    let shadows = theme.shadows("--affine-overlay-shadow");
    if !shadows.is_empty() {
        panel = panel.shadow(shadows.into());
    }
    let mut list = div()
        .id("edgeless-link-picker-list")
        .absolute()
        .left(px(0.0))
        .top(px(-scroll_y))
        .w_full()
        .flex()
        .flex_col();
    if max_scroll > 0.0 {
        list = list.on_scroll(cx.listener(move |this, event: &ScrollEvent, window, cx| {
            cx.stop_propagation();
            let dy = f32::from(event.delta.pixel_delta(window.line_height()).y);
            let next = (scroll_y - dy).clamp(0.0, max_scroll);
            if next != scroll_y {
                this.edgeless_link_picker_scroll(next, cx);
            }
        }));
    }
    if rows.is_empty() {
        list = list.child(
            div()
                .h(px(ROW_H))
                .px(px(8.0))
                .flex()
                .items_center()
                .text_size(px(14.0))
                .text_color(palette.text_secondary)
                .snapshot(
                    ui::snap_id!("edgeless.link_picker.empty"),
                    Some(ui::snap_id!("edgeless.link_picker")),
                )
                .snapshot_text(Key::EditorEdgelessLinkPickerNoResults.t(locale))
                .child(Key::EditorEdgelessLinkPickerNoResults.t(locale)),
        );
    }
    let icon_color = palette.icon;
    for (row, (kind, _)) in rows.iter().enumerate() {
        if matches!(kind, LinkPickerRow::CreatePage) && divider_y.is_some() {
            list = list.child(
                div()
                    .h(px(DIVIDER_H))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .child(div().w_full().h(px(1.0)).bg(palette.border)),
            );
        }
        let (icon_name, label) = picker_row_presentation(kind, &trimmed_query, locale);
        let elem_id: SharedString = match kind {
            LinkPickerRow::Doc { .. } => format!("edgeless-link-picker-{row}").into(),
            LinkPickerRow::CreatePage => "edgeless-link-picker-create-page".into(),
            LinkPickerRow::CreateEdgeless => "edgeless-link-picker-create-edgeless".into(),
        };
        let snap_id = match kind {
            LinkPickerRow::Doc { .. } => ui::snap_id!("edgeless.link_picker.item.{row}"),
            LinkPickerRow::CreatePage => ui::snap_id!("edgeless.link_picker.create"),
            LinkPickerRow::CreateEdgeless => ui::snap_id!("edgeless.link_picker.create_edgeless"),
        };
        let is_selected = row == selected;
        list = list.child(
            div()
                .id(elem_id)
                .h(px(ROW_H))
                .px(px(8.0))
                .gap(px(8.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .cursor_pointer()
                .text_size(px(14.0))
                .font_weight(FontWeight::NORMAL)
                .text_color(palette.text_primary)
                .hover(move |s| s.bg(hover_bg))
                .when(is_selected, |el| el.bg(hover_bg))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.edgeless_link_picker_choose(row, window, cx);
                    }),
                )
                .snapshot(snap_id, Some(ui::snap_id!("edgeless.link_picker")))
                .snapshot_focused(is_selected)
                .snapshot_text(label.as_str())
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, cx| {
                            IconPaint::named(icon_name).paint(bounds, icon_color, window, cx);
                        },
                    )
                    .size(px(20.0))
                    .flex_none(),
                )
                .child(
                    div()
                        .flex_1()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(label),
                ),
        );
    }
    let frame = div().relative().h(px(list_h)).overflow_hidden().child(list);
    (panel.child(frame).into_any_element(), rect)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_picker_step_wraps_and_ignores_empty_lists() {
        let docs = |n: usize| {
            (0..n)
                .map(|i| EditorDocSummary {
                    id: format!("d{i}").into(),
                    title: String::new(),
                    mode: EditorDocMode::Page,
                    updated_at_ms: 0,
                })
                .collect()
        };
        let cases: &[(usize, bool, &str, usize, isize, usize)] = &[
            (3, false, "", 0, 1, 1),
            (3, false, "", 2, 1, 0),
            (3, false, "", 0, -1, 2),
            (0, false, "", 0, 1, 0),
            (0, true, "", 0, 1, 0),
            (0, true, "   ", 0, 1, 0),
            (0, true, "plan", 0, 1, 1),
            (0, true, "plan", 1, 1, 0),
            (0, true, "plan", 0, -1, 1),
            (2, true, "plan", 1, 1, 2),
            (2, true, "plan", 3, 1, 0),
        ];
        for &(len, can_create, query, from, step, to) in cases {
            let mut picker = LinkPicker {
                docs: docs(len),
                can_create,
                selected: from,
                ..LinkPicker::default()
            };
            if !query.is_empty() {
                picker.input.replace(None, query);
            }
            picker.step(step);
            assert_eq!(
                picker.selected, to,
                "{len} {can_create} {query:?} {from} {step}"
            );
        }
    }

    #[test]
    fn link_picker_rows_and_presentation_gate_create_rows_by_can_create_and_query() {
        assert_eq!(
            Key::EditorEdgelessLinkPickerSearchDocs.t(Locale::En),
            "Search docs or paste link..."
        );

        let mut picker = LinkPicker {
            docs: vec![EditorDocSummary {
                id: crate::directory::EditorDocId::from("d1"),
                title: "Alpha".into(),
                mode: EditorDocMode::Page,
                updated_at_ms: 0,
            }],
            can_create: true,
            selected: 5,
            ..LinkPicker::default()
        };
        // Empty and whitespace-only queries hide creation rows even when `can_create` is true.
        assert!(!picker.shows_creation_rows());
        assert_eq!(
            picker.rows(),
            vec![LinkPickerRow::Doc {
                id: "d1".into(),
                title: "Alpha".into(),
                mode: EditorDocMode::Page,
            }]
        );
        picker.clamp_selection();
        assert_eq!(picker.selected, 0);

        picker.input.replace(None, "   ");
        assert!(!picker.shows_creation_rows());
        assert_eq!(picker.row_count(), 1);

        // Non-empty query with `can_create: false` still hides creation rows.
        picker.input.replace(Some(0..3), "新規計画-37");
        picker.can_create = false;
        assert!(!picker.shows_creation_rows());
        assert_eq!(picker.row_count(), 1);

        // Non-empty query with `can_create: true` appends both creation rows.
        picker.can_create = true;
        assert!(picker.shows_creation_rows());
        assert_eq!(
            picker.rows(),
            vec![
                LinkPickerRow::Doc {
                    id: "d1".into(),
                    title: "Alpha".into(),
                    mode: EditorDocMode::Page,
                },
                LinkPickerRow::CreatePage,
                LinkPickerRow::CreateEdgeless,
            ]
        );
        assert_eq!(
            picker_row_presentation(&LinkPickerRow::CreatePage, "新規計画-37", Locale::En),
            (
                ui_tokens::icons::NEW_XXX_PAGE.name,
                "New \"新規計画-37\" page".to_string()
            )
        );
        assert_eq!(
            picker_row_presentation(&LinkPickerRow::CreateEdgeless, "新規計画-37", Locale::En),
            (
                ui_tokens::icons::NEW_XXX_EDGELESS.name,
                "New \"新規計画-37\" edgeless".to_string()
            )
        );

        for (mode, icon) in [
            (EditorDocMode::Page, ui_tokens::icons::PAGE),
            (EditorDocMode::Edgeless, ui_tokens::icons::EDGELESS),
        ] {
            picker.docs[0].mode = mode;
            assert_eq!(
                picker_row_presentation(&picker.rows()[0], "", Locale::En),
                (icon.name, "Alpha".to_owned()),
            );
        }
        picker.docs.clear();
        picker.selected = 1;
        picker.reveal_selected = true;
        assert_eq!(picker.scroll_for(32.0), 32.0);
        picker.can_create = false;
        picker.clamp_selection();
        assert_eq!(picker.selected, 0);
        assert!(picker.rows().is_empty());

        // IME preedit with non-whitespace text counts as non-empty for `shows_creation_rows`.
        let mut ime_picker = LinkPicker {
            can_create: true,
            ..LinkPicker::default()
        };
        ime_picker.input.mark(None, "nihon", None);
        assert!(ime_picker.shows_creation_rows());
        assert_eq!(ime_picker.row_count(), 2);
    }

    #[test]
    fn link_picker_query_splices_composition_and_field_sits_in_the_panel() {
        let mut picker = LinkPicker::default();
        picker.input.replace(None, "a");
        picker.input.mark(None, "nihon", None);
        assert!(picker.composing());
        assert_eq!(picker.query(), "anihon");
        picker.input.replace(None, "日本");
        assert!(!picker.composing());
        assert_eq!(picker.query(), "a日本");
        for viewport in [320.0, 1280.0] {
            let (left, width) = panel_span(viewport);
            let field = LinkPicker::query_rect(viewport);
            let inset = PANEL_PAD + PANEL_BORDER;
            assert_eq!(field.x, left + inset, "{viewport}");
            assert_eq!(field.w, width - 2.0 * inset, "{viewport}");
            assert_eq!((field.y, field.h), (PANEL_TOP + inset, QUERY_H));
        }
    }
}
