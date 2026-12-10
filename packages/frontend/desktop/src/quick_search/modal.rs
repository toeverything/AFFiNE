use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    rc::Rc,
};

use affine_i18n::Key;
use blocksuite_editor::{
    database::format_database_created_time,
    inline_input::{Utf16ImeBuffer, utf16_to_byte},
    match_exact_substring_utf16,
};
use ui::{
    AnyElement, App, Context, CursorStyle, ElementId, FocusHandle, FontWeight, HighlightStyle,
    InteractiveElement, IntoElement, MouseButton, ParentElement, RenderOnce,
    StatefulInteractiveElement, Styled, StyledText, Window, div, px, svg,
};
use ui_tokens::{FONT_SANS, ThemeMode};

use crate::{
    COLLECTION_ICON_SVG, DOC_ICON_SVG, DesktopAppState, DesktopFlexExt, DesktopPalette,
    JOURNAL_ICON_SVG, PLUS_ICON_SVG, SETTINGS_ICON_SVG, SIDEBAR_TOGGLE_SVG, TAG_ICON_SVG,
    doc_store::DesktopDocStore,
    rgba_to_hsla,
    workbench::{DesktopShellView, page_header::doc_icon::DocFallbackIcon, search_input_handler},
};

use super::{
    INPUT_HEIGHT, LIST_PAD, QuickCommandId, QuickSearchItem, QuickSearchState, RESULT_ROW,
    SECTION_HEADER, ShellCommand, list_height, modal_top,
};

/// Render the desktop command palette.
pub(crate) fn render_quick_search_modal(
    _qs: &QuickSearchState,
    _store: &DesktopDocStore,
    focus: &FocusHandle,
    input: &Utf16ImeBuffer,
    (width, height): (f32, f32),
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement {
    ui::ViewElement::new(QuickSearchModal {
        width,
        height,
        focus: focus.clone(),
        input: input.clone(),
        palette,
        shell: cx.entity(),
    })
}

struct QuickSearchModal {
    width: f32,
    height: f32,
    focus: FocusHandle,
    input: Utf16ImeBuffer,
    palette: DesktopPalette,
    shell: ui::Entity<DesktopShellView>,
}

impl RenderOnce for QuickSearchModal {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let state = self.shell.read(app).state();
        let locale = state.locale();
        let qs = &state.quick_search;
        qs.set_sidebar_open(state.sidebar.open);
        let store = &state.store;
        let (items, ends) = qs.items_with_split(store, &state.split).into_parts();
        let palette = self.palette;
        let mode = state.theme;
        let tokens = crate::theme_tokens_for(mode);
        let selected_bg = rgba_to_hsla(tokens.background_secondary);
        let keycap_bg = rgba_to_hsla(tokens.background_tertiary);
        let selected = qs.selected_index.min(items.len().saturating_sub(1));
        let is_mac = app.platform_info().is_mac();
        let viewport = window.viewport_size();
        let (vp_w, vp_h) = (f32::from(viewport.width), f32::from(viewport.height));
        let compact = vp_w < 640.0;
        let query = qs.query.trim();
        let has_query = qs.has_query();
        let needle = if qs.tag_filter_mode {
            query.strip_prefix('#').unwrap_or(query).trim()
        } else {
            query
        };
        let content_height = ends.last().copied().unwrap_or(RESULT_ROW);
        let height = list_height(&ends, content_height, vp_w, vp_h, self.height);
        let max_scroll = (content_height - height).max(0.0);
        let scroll_y = qs.scroll_y.clamp(0.0, max_scroll);
        let viewport_end = scroll_y + height;
        let first = if height > 0.0 {
            ends.partition_point(|&end| end <= scroll_y)
        } else {
            items.len()
        };

        let mut rows = Vec::new();
        for (index, item) in items.iter().enumerate().skip(first) {
            let Some(&end) = ends.get(index) else {
                break;
            };
            let offset = end - RESULT_ROW;
            let group_top = if index == 0 { 0.0 } else { ends[index - 1] };
            if group_top >= viewport_end {
                break;
            }
            if group_top < offset && offset > scroll_y {
                rows.push((
                    group_top,
                    offset,
                    div()
                        .h(px(SECTION_HEADER))
                        .flex_shrink(0.0)
                        .flex()
                        .items_center()
                        .px(px(8.0))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text_muted)
                        .child(item.localized_group_for_query(locale, has_query))
                        .into_any_element(),
                ));
            }
            if offset >= viewport_end {
                break;
            }
            let (id, snapshot, leading, title, subtitle, trailing) = match item {
                QuickSearchItem::Doc {
                    doc_id,
                    title,
                    summary,
                    ..
                } => (
                    hashed_id("quick-search-document", doc_id),
                    ui::snap_id!("desktop.qs.doc.{doc_id}"),
                    Leading::Svg(search_doc_icon(state, doc_id)),
                    if title.is_empty() {
                        Key::ShellWorkbenchUntitled.t(locale)
                    } else {
                        title
                    }
                    .to_owned(),
                    if query.is_empty() {
                        String::new()
                    } else {
                        summary.clone()
                    },
                    RowTrailing::Timestamp(
                        store
                            .get_doc(doc_id)
                            .map(|entry| updated_time(entry.meta.updated_at_ms))
                            .unwrap_or_default(),
                    ),
                ),
                QuickSearchItem::Block {
                    hit,
                    title,
                    updated_at_ms,
                    ..
                } => (
                    hashed_id("quick-search-block", (&hit.doc_id, &hit.block_id)),
                    ui::snap_id!("desktop.qs.block.{}.{}", hit.doc_id, hit.block_id),
                    Leading::Svg(search_doc_icon(state, &hit.doc_id)),
                    if title.is_empty() {
                        Key::ShellWorkbenchUntitled.t(locale)
                    } else {
                        title
                    }
                    .to_owned(),
                    String::new(),
                    RowTrailing::Timestamp(updated_time(*updated_at_ms)),
                ),
                QuickSearchItem::Collection {
                    collection_id,
                    name,
                    ..
                } => (
                    ElementId::from(("quick-search-collection", index)),
                    ui::snap_id!("desktop.qs.collection.{collection_id}"),
                    Leading::Svg(COLLECTION_ICON_SVG),
                    name.clone(),
                    String::new(),
                    RowTrailing::Empty,
                ),
                QuickSearchItem::Tag { tag_name, .. } => (
                    ElementId::from(("quick-search-tag", index)),
                    ui::snap_id!("desktop.qs.tag.{tag_name}"),
                    Leading::TagDot(resolve_tag_dot_color(tag_name, store, mode)),
                    store.tag_label(tag_name),
                    String::new(),
                    RowTrailing::Empty,
                ),
                QuickSearchItem::ShellCommand(command) => {
                    let (icon, trailing) = match command {
                        ShellCommand::Settings => (
                            ui_tokens::icons::ARROW_RIGHT_BIG,
                            RowTrailing::Keycaps("$mod+,", is_mac),
                        ),
                        _ => (ui_tokens::icons::ARROW_RIGHT_BIG, RowTrailing::Empty),
                    };
                    (
                        ElementId::from(("quick-search-command", index)),
                        ui::snap_id!("desktop.qs.cmd.{index}"),
                        Leading::Svg(icon.svg.as_bytes()),
                        command.label(locale).into(),
                        String::new(),
                        trailing,
                    )
                }
                QuickSearchItem::Command(cmd) => {
                    let create_mode =
                        matches!(cmd, QuickCommandId::NewPage | QuickCommandId::NewEdgeless);
                    let title = if create_mode && has_query {
                        crate::locale_format::create_new_doc_as(
                            locale,
                            query,
                            matches!(cmd, QuickCommandId::NewEdgeless),
                        )
                    } else {
                        cmd.label_for_sidebar(locale, state.sidebar.open).into()
                    };
                    let icon = if create_mode && has_query {
                        if matches!(cmd, QuickCommandId::NewEdgeless) {
                            ui_tokens::icons::NEW_XXX_EDGELESS.svg.as_bytes()
                        } else {
                            ui_tokens::icons::NEW_XXX_PAGE.svg.as_bytes()
                        }
                    } else {
                        command_icon(*cmd)
                    };
                    let trailing = if cmd.shortcut().is_empty() {
                        RowTrailing::Empty
                    } else {
                        RowTrailing::Keycaps(cmd.shortcut(), is_mac)
                    };
                    (
                        ElementId::from(("quick-search-command", index)),
                        ui::snap_id!("desktop.qs.cmd.{index}"),
                        Leading::Svg(icon),
                        title,
                        String::new(),
                        trailing,
                    )
                }
            };
            let title = highlighted(title, needle, palette);
            let subtitle = (!subtitle.is_empty()).then(|| highlighted(subtitle, needle, palette));
            let subtitle = match item {
                QuickSearchItem::Block { hit, .. } => {
                    Some(highlighted_snippet(&hit.snippet, palette))
                }
                _ => subtitle,
            };
            let hover_shell = self.shell.clone();
            let shell = self.shell.clone();
            let click_items = Rc::clone(&items);
            let leading: AnyElement = match leading {
                Leading::Svg(icon) => svg()
                    .data(icon)
                    .size(px(20.0))
                    .mr(px(4.0))
                    .flex_shrink(0.0)
                    .text_color(palette.text_secondary)
                    .into_any_element(),
                Leading::TagDot(rgb) => div()
                    .size(px(20.0))
                    .mr(px(4.0))
                    .flex_shrink(0.0)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .size(px(8.0))
                            .flex_shrink(0.0)
                            .rounded(px(4.0))
                            .bg(ui::rgb(rgb & 0x00ff_ffff)),
                    )
                    .into_any_element(),
            };
            rows.push((
                offset,
                end,
                div()
                    .id(id)
                    .snapshot(snapshot, Some("desktop.qs.modal"))
                    .w_full()
                    .h(px(RESULT_ROW))
                    .flex_shrink(0.0)
                    .flex()
                    .items_center()
                    .px(px(12.0))
                    .gap(px(12.0))
                    .rounded(px(4.0))
                    .bg(if index == selected {
                        selected_bg
                    } else {
                        ui::transparent_black()
                    })
                    .cursor_pointer()
                    .on_mouse_move(move |event, _, app| {
                        hover_shell.update(app, |shell, cx| {
                            let qs = &mut shell.state.quick_search;
                            if qs.last_pointer_pos != Some(event.position) {
                                qs.last_pointer_pos = Some(event.position);
                                if qs.selected_index != index {
                                    qs.block_query.selection_moved = true;
                                    qs.selected_index = index;
                                    cx.notify();
                                }
                            }
                        });
                    })
                    .on_click(move |event, window, app| {
                        if let Some(item) = click_items.get(index).cloned() {
                            shell.update(app, |shell, cx| {
                                shell.submit_search_item(item, event.modifiers(), window, cx);
                            });
                        }
                    })
                    .child(leading)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .line_height(px(20.0))
                                    .text_color(palette.text_primary)
                                    .text_ellipsis()
                                    .child(title),
                            )
                            .children(subtitle.map(|text| {
                                div()
                                    .text_size(px(12.0))
                                    .line_height(px(16.0))
                                    .text_color(palette.text_secondary)
                                    .text_ellipsis()
                                    .child(text)
                            })),
                    )
                    .children(trailing.into_element(keycap_bg, palette))
                    .into_any_element(),
            ));
        }

        if ends.is_empty() && height > 0.0 {
            rows.push((
                0.0,
                RESULT_ROW,
                div()
                    .h(px(RESULT_ROW))
                    .flex_shrink(0.0)
                    .flex()
                    .items_center()
                    .px(px(12.0))
                    .text_size(px(14.0))
                    .text_color(palette.text_secondary)
                    .child(Key::ShellWorkbenchQsNoMatches.t(locale))
                    .into_any_element(),
            ));
        }

        let input_shell = self.shell.clone();
        let pill_shell = self.shell.clone();
        let focus = self.focus;
        let empty = qs.query.is_empty();
        let tag_filter_mode = qs.tag_filter_mode;
        let input = div()
            .id("desktop.qs.input")
            .snapshot(ui::snap_id!("desktop.qs.input"), Some("desktop.qs.modal"))
            .snapshot_text(qs.query.clone())
            .snapshot_focused(true)
            .track_focus(&focus)
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(MouseButton::Left, move |event, window, app| {
                input_shell.update(app, |shell, cx| shell.click_search_input(event, window, cx));
            })
            .flex()
            .items_center()
            .gap(px(if tag_filter_mode { 8.0 } else { 0.0 }))
            .px(px(16.0))
            .h(px(INPUT_HEIGHT))
            .flex_shrink(0.0)
            .border_b_1()
            .border_color(palette.border)
            .children(tag_filter_mode.then(|| {
                div()
                    .id("desktop.qs.tag_pill")
                    .snapshot(
                        ui::snap_id!("desktop.qs.tag_pill"),
                        Some("desktop.qs.input"),
                    )
                    .flex_shrink(0.0)
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .rounded(px(4.0))
                    .px(px(8.0))
                    .py(px(2.0))
                    .bg(palette.bg_pill)
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .line_height(px(20.0))
                    .text_color(palette.text_secondary)
                    .cursor_pointer()
                    .hover(move |s| s.bg(selected_bg))
                    .on_mouse_down(MouseButton::Left, |_, _, app| {
                        app.stop_propagation();
                    })
                    .on_click(move |_, window, app| {
                        pill_shell.update(app, |shell, cx| shell.exit_tag_filter_mode(window, cx));
                        app.stop_propagation();
                    })
                    .child(
                        svg()
                            .data(TAG_ICON_SVG)
                            .size(px(14.0))
                            .flex_shrink(0.0)
                            .text_color(palette.text_secondary),
                    )
                    .child(Key::ShellLabelsTagSingular.t(locale))
            }))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h(px(28.0))
                    .overflow_hidden()
                    .children(empty.then(|| {
                        div()
                            .absolute()
                            .inset_0()
                            .text_color(palette.text_muted)
                            .text_ellipsis()
                            .text_size(px(18.0))
                            .line_height(px(28.0))
                            .child(if tag_filter_mode {
                                Key::ShellWorkbenchQsFilterTagPlaceholder.t(locale)
                            } else {
                                Key::ShellWorkbenchQsPlaceholder.t(locale)
                            })
                    }))
                    .child(search_input_handler(
                        &self.input,
                        focus,
                        palette,
                        self.shell.clone(),
                    )),
            )
            .into_any_element();

        let width = if compact {
            self.width
        } else {
            self.width.min(vp_w - 50.0)
        };
        let top = if compact {
            ((vp_h - INPUT_HEIGHT - height - LIST_PAD - 2.0) * 0.5).max(0.0)
        } else {
            modal_top(vp_h)
        };
        let panel = rgba_to_hsla(tokens.background_overlay_panel);
        let before = rows.first().map_or(0.0, |(start, _, _)| *start);
        let after = content_height - rows.last().map_or(0.0, |(_, end, _)| *end);
        let scroll_shell = self.shell.clone();
        let shell = self.shell;
        div()
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .items_center()
            .pt(px(top))
            .child(
                div()
                    .id("desktop.qs.backdrop")
                    .snapshot(
                        ui::snap_id!("desktop.qs.backdrop"),
                        Some("desktop.shell.root"),
                    )
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_click(move |_, window, app| {
                        shell.update(app, |shell, cx| shell.dismiss_modal(window, cx));
                    }),
            )
            .child(
                div()
                    .id("desktop.qs.modal")
                    .snapshot(ui::snap_id!("desktop.qs.modal"), Some("desktop.shell.root"))
                    .w(px(width))
                    .flex()
                    .flex_col()
                    .occlude()
                    .rounded(px(12.0))
                    .bg(panel)
                    .border_1()
                    .border_color(palette.border)
                    .shadow(crate::theme_shadow(mode, "--affine-popover-shadow"))
                    .font_family(FONT_SANS)
                    .child(input)
                    .child(
                        div()
                            .id("desktop.qs.results")
                            .relative()
                            .mx(px(5.0))
                            .mb(px(LIST_PAD))
                            .h(px(height))
                            .overflow_hidden()
                            .snapshot_scroll_range(
                                ui::point(px(0.0), px(scroll_y)),
                                ui::point(px(0.0), px(max_scroll)),
                            )
                            .on_scroll(move |event: &ui::ScrollEvent, _, app| {
                                let delta = f32::from(event.delta.pixel_delta(px(20.0)).y);
                                let next = (scroll_y - delta).clamp(0.0, max_scroll);
                                if next != scroll_y {
                                    scroll_shell.update(app, |shell, cx| {
                                        shell.state.quick_search.scroll_y = next;
                                        cx.notify();
                                    });
                                }
                                app.stop_propagation();
                            })
                            .child(
                                div()
                                    .absolute()
                                    .top(px(-scroll_y))
                                    .w_full()
                                    .pr(px(8.0))
                                    .flex()
                                    .flex_col()
                                    .child(div().h(px(before)).flex_shrink(0.0))
                                    .children(rows.into_iter().map(|(_, _, row)| row))
                                    .child(div().h(px(after)).flex_shrink(0.0)),
                            )
                            .children((max_scroll > 0.0 && height > 0.0).then(|| {
                                let thumb = (height * height / content_height)
                                    .clamp(16.0_f32.min(height), height);
                                div()
                                    .absolute()
                                    .right(px(0.0))
                                    .top(px((height - thumb) * scroll_y / max_scroll))
                                    .w(px(4.0))
                                    .h(px(thumb))
                                    .rounded(px(2.0))
                                    .bg(palette.border_strong)
                            })),
                    ),
            )
    }
}

enum Leading {
    Svg(&'static [u8]),
    TagDot(u32),
}

enum RowTrailing {
    Empty,
    Timestamp(String),
    Keycaps(&'static str, bool),
}

impl RowTrailing {
    fn into_element(self, keycap_bg: ui::Hsla, palette: DesktopPalette) -> Option<AnyElement> {
        match self {
            Self::Empty => None,
            Self::Timestamp(text) => (!text.is_empty()).then(|| {
                div()
                    .flex_shrink(0.0)
                    .text_size(px(11.0))
                    .text_color(palette.text_secondary)
                    .child(text)
                    .into_any_element()
            }),
            Self::Keycaps(shortcut, is_mac) => Some({
                div()
                    .flex_shrink(0.0)
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .text_size(px(12.0))
                    .children(shortcut.split('+').map(|fragment| {
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .px(px(4.0))
                            .min_w(px(24.0))
                            .h(px(20.0))
                            .rounded(px(4.0))
                            .bg(keycap_bg)
                            .text_color(palette.text_secondary)
                            .child(keybinding_fragment(fragment, is_mac))
                    }))
                    .into_any_element()
            }),
        }
    }
}

fn search_doc_icon(state: &DesktopAppState, id: &str) -> &'static [u8] {
    state.store.get_doc(id).map_or(DOC_ICON_SVG, |entry| {
        DocFallbackIcon::from_doc(&entry.meta, &state.today_date).icon_svg()
    })
}

fn keybinding_fragment(fragment: &str, is_mac: bool) -> String {
    match fragment {
        "$mod" => if is_mac { "⌘" } else { "CTRL" }.into(),
        "Alt" => if is_mac { "⌥" } else { "ALT" }.into(),
        "ArrowUp" => "↑".into(),
        "ArrowDown" => "↓".into(),
        "ArrowLeft" => "←".into(),
        "ArrowRight" => "→".into(),
        other => other.strip_prefix("Key").unwrap_or(other).to_uppercase(),
    }
}

fn hashed_id(prefix: &'static str, key: impl Hash) -> ElementId {
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    ElementId::from((prefix, hasher.finish()))
}

fn database_tag_color_to_affine_label(name: &str) -> &str {
    match name {
        "--affine-tag-red" | "--affine-v2-chip-label-red" => "--affine-palette-line-red",
        "--affine-tag-teal" | "--affine-v2-chip-label-teal" => "--affine-palette-line-teal",
        "--affine-tag-blue" | "--affine-v2-chip-label-blue" => "--affine-palette-line-blue",
        "--affine-tag-yellow" | "--affine-v2-chip-label-yellow" => "--affine-palette-line-yellow",
        "--affine-tag-pink" | "--affine-v2-chip-label-magenta" => "--affine-palette-line-magenta",
        "--affine-tag-white" | "--affine-v2-chip-label-white" => "--affine-palette-line-white",
        "--affine-tag-gray" | "--affine-v2-chip-label-grey" => "--affine-palette-line-grey",
        "--affine-tag-orange" | "--affine-v2-chip-label-orange" => "--affine-palette-line-orange",
        "--affine-tag-purple" | "--affine-v2-chip-label-purple" => "--affine-palette-line-purple",
        "--affine-tag-green" | "--affine-v2-chip-label-green" => "--affine-palette-line-green",
        _ => name,
    }
}

fn resolve_tag_dot_color(tag: &str, store: &DesktopDocStore, theme: ThemeMode) -> u32 {
    if let Some(visible) = store.views().tag(tag) {
        let color = visible.definition.color.trim();
        if let Some(hex) = color.strip_prefix('#')
            && hex.len() == 6
            && let Ok(rgb) = u32::from_str_radix(hex, 16)
        {
            return rgb;
        }
        let name = color
            .strip_prefix("var(")
            .and_then(|inner| inner.strip_suffix(')'))
            .map_or(color, str::trim);
        let mapped = database_tag_color_to_affine_label(name);
        return crate::theme_tokens_for(theme)
            .color(mapped)
            .map_or(0x1e96eb, |rgba| rgba.to_u32() >> 8);
    }
    store.tag_colors.get(tag).copied().unwrap_or(0x1e96eb)
}

fn updated_time(timestamp_ms: i64) -> String {
    // Some older local documents store Unix seconds in the millisecond field.
    let timestamp_ms = if (1_000_000_000..=4_102_444_800).contains(&timestamp_ms) {
        timestamp_ms * 1_000
    } else {
        timestamp_ms
    };
    format_database_created_time(timestamp_ms, 0)
}

fn command_icon(command: QuickCommandId) -> &'static [u8] {
    match command {
        QuickCommandId::NewPage | QuickCommandId::NewEdgeless => PLUS_ICON_SVG,
        QuickCommandId::FilterDocsByTag => TAG_ICON_SVG,
        QuickCommandId::OpenTodayJournal => JOURNAL_ICON_SVG,
        QuickCommandId::ToggleSidebar => SIDEBAR_TOGGLE_SVG,
        QuickCommandId::SetPageWidth(_) => DOC_ICON_SVG,
        QuickCommandId::ColorMode(_) => SETTINGS_ICON_SVG,
    }
}

fn match_highlight(palette: DesktopPalette) -> HighlightStyle {
    HighlightStyle {
        font_weight: Some(FontWeight::SEMIBOLD),
        color: Some(palette.accent),
        ..HighlightStyle::default()
    }
}

fn highlighted(text: String, query: &str, palette: DesktopPalette) -> StyledText {
    let spans = if query.is_empty() {
        Vec::new()
    } else {
        match_exact_substring_utf16(&text, query).map_or_else(Vec::new, |(_, spans)| spans)
    };
    let style = match_highlight(palette);
    let highlights: Vec<_> = spans
        .into_iter()
        .map(|span| {
            (
                utf16_to_byte(&text, span.start)..utf16_to_byte(&text, span.end),
                style,
            )
        })
        .collect();
    StyledText::new(text).with_highlights(highlights)
}

fn highlighted_snippet(
    parts: &[affine_client::search::SnippetPart],
    palette: DesktopPalette,
) -> StyledText {
    let mut text = String::new();
    let mut highlights = Vec::new();
    let style = match_highlight(palette);
    for part in parts {
        let start = text.len();
        text.extend(
            part.text
                .chars()
                .map(|c| if c.is_whitespace() { ' ' } else { c }),
        );
        if part.matched {
            highlights.push((start..text.len(), style));
        }
    }
    StyledText::new(text).with_highlights(highlights)
}

#[cfg(test)]
mod tests {
    use affine_store::{
        directory::DocMode,
        workspace_db::{NavigationEdit, WorkspaceTag},
    };
    use ui::{
        AnyWindowHandle, AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform,
        HeadlessWindow, Keystroke, PlatformInput, PlatformWindow, ScrollDelta, ScrollEvent,
        WindowBounds, WindowHandle, WindowOptions, point, size,
    };
    use ui_tokens::ThemeMode;

    use crate::{DesktopRoute, EDGELESS_ICON_SVG, register_desktop_fonts};

    use super::*;

    #[test]
    fn color_mode_and_page_width_commands_follow_the_theme_and_the_active_page() {
        use crate::{ThemePreference, doc_store::PageWidth, split_view::DocViewMode};

        let commands = |state: &DesktopAppState| -> Vec<QuickCommandId> {
            state
                .quick_search
                .items_with_split(&state.store, &state.split)
                .into_iter()
                .filter_map(|item| match item {
                    QuickSearchItem::Command(command) => Some(command),
                    _ => None,
                })
                .collect()
        };
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.open_doc_in_active_pane("doc-arch");
        state.open_quick_search();
        assert_eq!(
            commands(&state),
            [
                QuickCommandId::NewPage,
                QuickCommandId::NewEdgeless,
                QuickCommandId::SetPageWidth(PageWidth::Full),
                QuickCommandId::ColorMode(ThemePreference::System),
                QuickCommandId::ColorMode(ThemePreference::Dark),
                QuickCommandId::FilterDocsByTag,
                QuickCommandId::OpenTodayJournal,
                QuickCommandId::ToggleSidebar,
            ]
        );
        assert_eq!(command_icon(QuickCommandId::FilterDocsByTag), TAG_ICON_SVG);
        state.execute_quick_command(QuickCommandId::SetPageWidth(PageWidth::Full));
        assert!(state.effective_page_full_width("doc-arch"));
        state.open_quick_search();
        assert!(commands(&state).contains(&QuickCommandId::SetPageWidth(PageWidth::Standard)));

        // Edgeless views, routes without a page, and Trash previews have no width command.
        state.split.active_mut().set_mode(DocViewMode::Edgeless);
        assert!(
            !commands(&state)
                .iter()
                .any(|c| matches!(c, QuickCommandId::SetPageWidth(_)))
        );
        state.navigate_active_pane(DesktopRoute::AllDocs);
        assert!(
            !commands(&state)
                .iter()
                .any(|c| matches!(c, QuickCommandId::SetPageWidth(_)))
        );

        state.set_theme_preference(ThemePreference::System);
        state.open_quick_search();
        let modes: Vec<_> = commands(&state)
            .into_iter()
            .filter(|c| matches!(c, QuickCommandId::ColorMode(_)))
            .collect();
        assert_eq!(
            modes,
            [
                QuickCommandId::ColorMode(ThemePreference::Dark),
                QuickCommandId::ColorMode(ThemePreference::Light),
            ]
        );
        assert_eq!(
            command_icon(QuickCommandId::ColorMode(ThemePreference::Dark)),
            crate::SETTINGS_ICON_SVG
        );
    }

    #[test]
    fn quick_search_keeps_hash_literal_in_main_mode_and_filters_tags_in_submode() {
        let store = DesktopDocStore::seed_showcase("2026-12-02");
        let mut qs = QuickSearchState::default();
        for query in ["#architecture", "tags."] {
            qs.set_query(query);
            let items = qs.items(&store);
            assert!(items.ends_with(&[
                QuickSearchItem::Command(QuickCommandId::NewPage),
                QuickSearchItem::Command(QuickCommandId::NewEdgeless),
            ]));
            assert!(!items.iter().any(|item| matches!(
                item,
                QuickSearchItem::Doc { summary, .. } if summary.contains("#architecture")
            )));
        }

        qs.enter_tag_filter_mode();
        for query in ["architecture", "#architecture"] {
            qs.set_query(query);
            let items = qs.items(&store);
            assert!(
                !items
                    .iter()
                    .any(|item| matches!(item, QuickSearchItem::Command(_)))
            );
            assert!(items.iter().any(|item| matches!(
                item,
                QuickSearchItem::Doc { summary, .. } if summary.contains("#architecture")
            )));
        }
    }

    #[test]
    fn quick_search_formats_legacy_and_current_update_times_consistently() {
        assert_eq!(updated_time(1_764_300_950), updated_time(1_764_300_950_000));
    }

    fn open_test_shell(
        theme: ThemeMode,
    ) -> (
        ApplicationHandle,
        WindowHandle<DesktopShellView>,
        HeadlessWindow,
    ) {
        open_test_shell_with_state(DesktopAppState::seed_showcase(theme, "2026-12-02"))
    }

    fn open_test_shell_with_state(
        state: DesktopAppState,
    ) -> (
        ApplicationHandle,
        WindowHandle<DesktopShellView>,
        HeadlessWindow,
    ) {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
            .expect("desktop window")
        });
        let window = platform
            .windows()
            .into_iter()
            .next()
            .expect("headless window");
        (app, handle, window)
    }

    #[test]
    fn quick_search_block_results_open_and_reveal_on_click_or_enter() {
        use affine_client::search::{BlockSearchHit, SnippetPart};

        for (click, stale) in [(true, false), (false, false), (false, true)] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            state.open_doc_in_active_pane("doc-sync");
            let doc_id = state
                .store
                .create_doc("Observatory notes", DocMode::Page, None, 10);
            for index in 0..28 {
                let text = format!("Observation {}: Record sky conditions.", index + 1);
                state
                    .store
                    .append_paragraph(&doc_id, &text, 11 + index)
                    .unwrap();
            }
            let live_block = state
                .store
                .append_paragraph(&doc_id, "Observe the violet quasar tonight.", 39)
                .unwrap();
            state
                .store
                .append_paragraph(&doc_id, "Check the telescope before sunset.", 40)
                .unwrap();
            let block_id = if stale { "removed-block" } else { &live_block };
            let (app, handle, window) = open_test_shell_with_state(state);
            let evidence = |name| {
                if click && let Some(dir) = std::env::var_os("AFFINE_P3_D3_EVIDENCE_DIR") {
                    let dir = std::path::PathBuf::from(dir);
                    std::fs::create_dir_all(&dir).unwrap();
                    app.update(|cx| {
                        handle
                            .update(cx, |_, window, _| {
                                window
                                    .render_to_image()
                                    .unwrap()
                                    .save(dir.join(name))
                                    .unwrap();
                            })
                            .unwrap();
                    });
                }
            };
            app.update(|cx| {
                handle
                    .update(cx, |shell, window, cx| {
                        shell.open_search(window, cx);
                        shell.state.quick_search.set_query("quasar");
                    })
                    .expect("desktop view");
            });
            window.request_frame();
            evidence("p3-d3-before.png");
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        let state = &mut shell.state;
                        let ws_id = state.store.active_workspace().id.clone();
                        state.quick_search.apply_block_hits(
                            &state.store,
                            &state.split,
                            &ws_id,
                            vec![BlockSearchHit {
                                doc_id: doc_id.clone(),
                                block_id: block_id.into(),
                                snippet: [
                                    ("Observe the violet ", false),
                                    ("quasar", true),
                                    (" tonight.", false),
                                ]
                                .into_iter()
                                .map(|(text, matched)| SnippetPart {
                                    text: text.into(),
                                    matched,
                                })
                                .collect(),
                            }],
                        );
                        cx.notify();
                    })
                    .expect("desktop view");
            });
            window.request_frame();
            evidence("p3-d3-search.png");
            let id = format!("desktop.qs.block.{doc_id}.{block_id}");
            if click {
                let point = app.update(|cx| {
                    handle
                        .update(cx, |_, window, _| {
                            let b = window.frame_snapshot().elements[&id].bounds;
                            point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0))
                        })
                        .expect("block result")
                });
                window.simulate_click(point);
            } else {
                app.update(|cx| {
                    AnyWindowHandle::from(handle)
                        .update(cx, |_, window, cx| {
                            window.dispatch_keystroke(Keystroke::parse("enter").unwrap(), cx);
                        })
                        .expect("desktop window");
                });
            }
            window.request_frame();
            window.request_frame();
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        let pane = shell.state.split.active();
                        assert_eq!(pane.active_route().doc_id(), Some(doc_id.as_str()));
                        assert!(!shell.state.quick_search.open);
                        let editor = shell.editor_host().pane_entity(pane.id).unwrap();
                        let editor = editor.read(cx);
                        if stale {
                            assert!(editor.block_selection().is_empty());
                        } else {
                            assert_eq!(editor.block_selection(), [live_block.as_str()]);
                            assert!(editor.scroll_offset() > 0.0);
                        }
                    })
                    .expect("desktop view");
            });
            evidence("p3-d3-reveal.png");
        }
    }

    #[test]
    fn quick_search_keeps_keyboard_target_when_block_results_arrive() {
        use affine_client::search::BlockSearchHit;

        for has_hits in [false, true] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            state
                .store
                .create_doc("Radar notes", DocMode::Page, None, 10);
            assert!(
                state
                    .store
                    .rename_collection("col-rust-core", "Radar projects")
            );
            let (app, handle, window) = open_test_shell_with_state(state);
            app.update(|cx| {
                handle
                    .update(cx, |shell, window, cx| {
                        shell.open_search(window, cx);
                        shell.state.quick_search.set_query("radar");
                    })
                    .unwrap();
            });
            window.request_frame();
            let key = |key| {
                app.update(|cx| {
                    AnyWindowHandle::from(handle)
                        .update(cx, |_, window, cx| {
                            window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx);
                        })
                        .unwrap();
                });
            };
            key("down");
            app.update(|cx| {
                handle.update(cx, |shell, _, cx| {
                    let state = &mut shell.state;
                    let qs = &mut state.quick_search;
                    let second = qs.selected_index;
                    assert_eq!(second, 1);
                    assert!(matches!(
                        &qs.items_with_split(&state.store, &state.split)[second],
                        QuickSearchItem::Collection { collection_id, .. } if collection_id == "col-rust-core"
                    ));
                    let scroll_y = qs.scroll_y;
                    let hits = has_hits.then(|| BlockSearchHit {
                        doc_id: "doc-arch".into(),
                        block_id: "p-1".into(),
                        snippet: Vec::new(),
                    }).into_iter().collect();
                    qs.apply_block_hits(&state.store, &state.split, &state.store.active_workspace().id, hits);
                    assert_eq!(qs.selected_index, second + usize::from(has_hits));
                    assert_eq!(qs.scroll_y, scroll_y);
                    cx.notify();
                }).unwrap();
            });
            window.request_frame();
            key("enter");
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| {
                        assert_eq!(
                            shell.state.split.active().active_route(),
                            &DesktopRoute::Collection("col-rust-core".into())
                        );
                        assert!(!shell.state.quick_search.open);
                    })
                    .unwrap();
            });
        }
    }

    #[test]
    fn quick_search_desktop_modal_uses_640_pixels_and_13_percent_top_inset() {
        let (app, handle, window) = open_test_shell(ThemeMode::Light);
        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| shell.open_search(window, cx))
                .expect("desktop view");
        });
        window.request_frame();
        app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let modal = window.frame_snapshot().elements["desktop.qs.modal"].bounds;
                    assert_eq!(modal.width, 640.0);
                    assert_eq!(modal.y, 104.0);
                })
                .expect("desktop view");
        });
    }

    #[test]
    fn quick_search_selected_row_and_keycaps_use_secondary_and_tertiary_backgrounds() {
        use ui::Background;
        use ui_tokens::Rgba;

        for (theme, selected, keycap) in [
            (
                ThemeMode::Light,
                Rgba::new(244, 244, 245, 255),
                Rgba::new(238, 238, 238, 255),
            ),
            (
                ThemeMode::Dark,
                Rgba::new(37, 37, 37, 255),
                Rgba::new(48, 48, 48, 255),
            ),
        ] {
            let (app, handle, window) = open_test_shell(theme);
            app.update(|cx| {
                handle
                    .update(cx, |shell, window, cx| {
                        shell.open_search(window, cx);
                        shell.state.quick_search.set_query("Collapse left sidebar");
                    })
                    .expect("desktop view");
            });
            window.request_frame();
            app.update(|cx| {
                handle
                    .update(cx, |shell, window, _| {
                        let state = shell.state();
                        let items = state
                            .quick_search
                            .items_with_split(&state.store, &state.split);
                        let index = state.quick_search.selected_index;
                        let id = match &items[index] {
                            QuickSearchItem::Doc { doc_id, .. } => {
                                format!("desktop.qs.doc.{doc_id}")
                            }
                            QuickSearchItem::Command(_) => format!("desktop.qs.cmd.{index}"),
                            other => {
                                panic!("unexpected result for Collapse left sidebar: {other:?}")
                            }
                        };
                        let elements = &window.frame_snapshot().elements;
                        let scaled = |id: &str| {
                            let b = elements[id].bounds;
                            Bounds::new(point(px(b.x), px(b.y)), size(px(b.width), px(b.height)))
                                .scale(1.0)
                        };
                        let quads = &window.rendered_scene().quads;
                        let row = scaled(&id);
                        let selected = Background::from(rgba_to_hsla(selected));
                        assert!(
                            quads
                                .iter()
                                .any(|quad| quad.bounds == row && quad.background == selected),
                            "{theme:?}: the selected row must paint the secondary background"
                        );
                        let command_rows: Vec<_> = elements
                            .keys()
                            .filter(|id| id.starts_with("desktop.qs.cmd."))
                            .map(|id| scaled(id))
                            .collect();
                        let keycap = Background::from(rgba_to_hsla(keycap));
                        assert!(
                            quads.iter().any(|quad| {
                                quad.background == keycap
                                    && command_rows
                                        .iter()
                                        .any(|row| row.contains(&quad.bounds.center()))
                            }),
                            "{theme:?}: command keycaps must paint the tertiary background"
                        );
                    })
                    .expect("desktop view");
            });
        }
    }

    #[test]
    fn quick_search_submit_and_click_persist_the_query_as_document_title() {
        let (app, handle, window) = open_test_shell(ThemeMode::Light);
        for (click, command, mode) in [
            (false, QuickCommandId::NewPage, DocMode::Page),
            (true, QuickCommandId::NewEdgeless, DocMode::Edgeless),
        ] {
            let row = app.update(|cx| {
                handle
                    .update(cx, |shell, window, cx| {
                        shell.open_search(window, cx);
                        shell.state.quick_search.set_query("  tags.  ");
                        if click {
                            let items = shell.state.quick_search.items(&shell.state.store);
                            Some(
                                items
                                    .iter()
                                    .position(|item| *item == QuickSearchItem::Command(command))
                                    .expect("create action"),
                            )
                        } else {
                            shell.submit_search_command(command, window, cx);
                            None
                        }
                    })
                    .expect("desktop view")
            });
            if let Some(row) = row {
                window.request_frame();
                let click_at = app.update(|cx| {
                    handle
                        .update(cx, |_, window, _| {
                            let id = format!("desktop.qs.cmd.{row}");
                            let bounds = window.frame_snapshot().elements[id.as_str()].bounds;
                            point(
                                px(bounds.x + bounds.width * 0.5),
                                px(bounds.y + bounds.height * 0.5),
                            )
                        })
                        .expect("desktop view")
                });
                window.simulate_click(click_at);
                window.request_frame();
            }

            app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| {
                        let route = shell.state.split.active().active_route();
                        let id = route.doc_id().expect("new document route");
                        let entry = shell.state.store.get_doc(id).expect("new document");
                        assert_eq!(entry.meta.title, "tags.");
                        assert_eq!(entry.meta.default_mode, mode);
                        assert_eq!(
                            entry
                                .session
                                .read_page_snapshot()
                                .expect("document snapshot")
                                .title(),
                            "tags."
                        );
                        assert!(!shell.state.quick_search.open);
                    })
                    .expect("desktop view");
            });
        }
    }

    const SCALE_TAGS: u32 = 1024;

    fn scale_search_state(theme: ThemeMode) -> DesktopAppState {
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
        let store = &mut state.store;
        let mut active = String::new();
        store.docs.clear();
        for index in 0..SCALE_TAGS {
            let tag = format!("scale-{index:04}");
            assert!(
                store
                    .directory
                    .db_mut()
                    .edit_navigation(
                        &NavigationEdit::CreateTag(WorkspaceTag {
                            id: tag.clone(),
                            name: format!("Scale {index:04}"),
                            color: String::new(),
                        }),
                        1,
                    )
                    .expect("create scale tag")
                    .is_some()
            );
            let id = store.create_doc(
                format!("Scale Doc {index:04}"),
                DocMode::Page,
                None,
                1_764_400_000_000 + i64::from(index),
            );
            store.docs.get_mut(&id).expect("scale doc").meta.tags = vec![tag];
            if index == 0 {
                active = id;
            }
        }
        store.reindex_all();
        state.navigate_active_pane(DesktopRoute::Doc(active));
        state
    }

    #[test]
    fn thousand_tag_results_mount_only_viewport_rows_and_click_the_visible_half() {
        let (app, handle, mut window) =
            open_test_shell_with_state(scale_search_state(ThemeMode::Light));
        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    shell.open_search(window, cx);
                    shell.enter_tag_filter_mode(window, cx);
                })
                .expect("desktop view");
        });
        window.request_frame();
        let mut input = window.take_input_handler().expect("search input");
        input.replace_text_in_range(None, "scale");
        window.set_input_handler(input);
        window.request_frame();
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    let items = shell.state.quick_search.items(&shell.state.store);
                    assert_eq!(
                        items
                            .iter()
                            .filter(|item| item.group_for_query(true) == "Tags")
                            .count(),
                        SCALE_TAGS as usize
                    );
                })
                .expect("desktop view");
        });
        let bounds = |id: &str| {
            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        window.frame_snapshot().elements[id].bounds
                    })
                    .expect("desktop view")
            })
        };
        let modal = bounds("desktop.qs.modal");
        let list_top = bounds("desktop.qs.input").y + 66.0;
        let scroll = |delta| {
            window.dispatch_input(PlatformInput::Scroll(ScrollEvent {
                position: point(px(modal.x + 24.0), px(list_top + 12.0)),
                delta: ScrollDelta::Pixels(point(px(0.0), px(delta))),
                touch_phase: ui::TouchPhase::Moved,
                ..ScrollEvent::default()
            }));
            window.request_frame();
        };
        let middle = 36.0 + 512.0 * 44.0 + 22.0;
        for (delta, expected_count, first_tag) in [
            (0.0, 6, Some(0)),
            (-middle, 8, Some(512)),
            (-100_000.0, 7, None),
            (100_000.0, 6, Some(0)),
            (-middle, 8, Some(512)),
        ] {
            scroll(delta);
            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        let rows: Vec<_> = window
                            .frame_snapshot()
                            .elements
                            .iter()
                            .filter(|(id, _)| {
                                ["desktop.qs.tag.", "desktop.qs.doc.", "desktop.qs.cmd."]
                                    .iter()
                                    .any(|prefix| id.starts_with(prefix))
                            })
                            .collect();
                        assert_eq!(rows.len(), expected_count, "{delta}");
                        assert!(rows.iter().all(|(_, row)| {
                            row.bounds.x == modal.x + 6.0
                                && row.bounds.width == 620.0
                                && row.bounds.height == 44.0
                        }));
                        if let Some(first_tag) = first_tag {
                            for tag in first_tag..first_tag + expected_count {
                                let id = format!("desktop.qs.tag.scale-{tag:04}");
                                assert!(rows.iter().any(|(row, _)| row.as_str() == id));
                            }
                        } else {
                            assert!(
                                rows.iter()
                                    .all(|(id, _)| !id.starts_with("desktop.qs.tag."))
                            );
                            assert!(rows.iter().all(|(id, _)| id.starts_with("desktop.qs.doc.")));
                        }
                    })
                    .expect("desktop view");
            });
        }

        let row = bounds("desktop.qs.tag.scale-0512");
        assert_eq!(row.y, list_top - 22.0);
        window.simulate_click(point(px(row.x + 24.0), px(list_top - 1.0)));
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| assert!(shell.state.quick_search.open))
                .expect("desktop view");
        });
        window.simulate_click(point(px(row.x + 24.0), px(list_top + 1.0)));
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    assert!(!shell.state.quick_search.open);
                    assert_eq!(
                        shell.state.split.active().active_route(),
                        &DesktopRoute::Tag("scale-0512".into())
                    );
                })
                .expect("desktop view");
        });
    }

    #[test]
    fn thousand_tag_results_reveal_documents_for_enter_split_and_peek_after_preedit() {
        let (app, handle, mut window) =
            open_test_shell_with_state(scale_search_state(ThemeMode::Light));
        let key = |window: &HeadlessWindow, key| {
            app.update(|cx| {
                AnyWindowHandle::from(handle)
                    .update(cx, |_, window, cx| {
                        window.dispatch_event(
                            PlatformInput::KeyDown(ui::KeyDownEvent {
                                keystroke: Keystroke::parse(key).expect("key"),
                                is_held: false,
                                prefer_character_input: false,
                            }),
                            cx,
                        );
                    })
                    .expect("desktop window");
            });
            window.request_frame();
        };
        for (enter, split, peek) in [
            ("enter", false, false),
            ("shift-enter", false, true),
            ("alt-enter", true, false),
        ] {
            app.update(|cx| {
                handle
                    .update(cx, |shell, window, cx| {
                        shell.open_search(window, cx);
                        shell.enter_tag_filter_mode(window, cx);
                    })
                    .expect("desktop view");
            });
            window.request_frame();
            let mut input = window.take_input_handler().expect("search input");
            input.replace_and_mark_text_in_range(None, "scale", Some(5..5));
            window.set_input_handler(input);
            key(&window, "down");
            key(&window, "enter");
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| {
                        assert_eq!(shell.state.quick_search.selected_index, 0);
                        assert_eq!(shell.state.quick_search.query, "scale");
                        assert!(shell.state.quick_search.open);
                        assert!(shell.state.quick_search.tag_filter_mode);
                    })
                    .expect("desktop view");
            });
            let mut input = window.take_input_handler().expect("search input");
            input.unmark_text();
            window.set_input_handler(input);
            let target = app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        let qs = &mut shell.state.quick_search;
                        let items = qs.items(&shell.state.store);
                        let index = SCALE_TAGS as usize;
                        let QuickSearchItem::Doc { doc_id, .. } = &items[index] else {
                            panic!("first document follows the tag group");
                        };
                        qs.selected_index = index - 1;
                        cx.notify();
                        doc_id.clone()
                    })
                    .expect("desktop view")
            });
            key(&window, "down");
            key(&window, "up");
            key(&window, "down");
            app.update(|cx| {
                handle
                    .update(cx, |shell, window, _| {
                        assert_eq!(shell.state.quick_search.selected_index, SCALE_TAGS as usize);
                        assert!(shell.state.quick_search.scroll_y > 40_000.0);
                        let id = format!("desktop.qs.doc.{target}");
                        let row = &window.frame_snapshot().elements[id.as_str()];
                        assert!(row.bounds.y >= row.content_mask.y);
                        assert!(
                            row.bounds.y + row.bounds.height
                                <= row.content_mask.y + row.content_mask.height
                        );
                    })
                    .expect("desktop view");
            });
            key(&window, enter);
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| {
                        assert!(!shell.state.quick_search.open);
                        assert_eq!(shell.state.split.is_split(), split);
                        if peek {
                            assert_eq!(
                                shell.state.peek_view.doc_id.as_deref(),
                                Some(target.as_str())
                            );
                        } else {
                            assert_eq!(
                                shell.state.split.active().active_route().doc_id(),
                                Some(target.as_str())
                            );
                        }
                    })
                    .expect("desktop view");
            });
            if peek {
                key(&window, "escape");
            }
        }
    }

    #[test]
    fn quick_search_transparent_backdrop_popover_shadow_and_scrollbar_clearance() {
        use ui::Background;

        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let (app, handle, window) = open_test_shell(theme);
            app.update(|cx| {
                handle
                    .update(cx, |shell, window, cx| shell.open_search(window, cx))
                    .expect("desktop view");
            });
            window.request_frame();
            app.update(|cx| {
                handle
                    .update(cx, |shell, window, _| {
                        let state = shell.state();
                        let qs = &state.quick_search;
                        let items = qs.items_with_split(&state.store, &state.split);
                        let ends = items.row_ends();
                        let content_height = ends.last().copied().unwrap_or(0.0);
                        let visible_height = list_height(ends, content_height, 1280.0, 800.0, 422.0);
                        assert!(content_height > visible_height);

                        let palette = crate::palette_for(theme);
                        let snapshot = window.frame_snapshot();
                        let backdrop = snapshot.elements["desktop.qs.backdrop"].bounds;
                        let modal = snapshot.elements["desktop.qs.modal"].bounds;
                        let scene = window.rendered_scene();

                        let backdrop_bounds = Bounds::new(
                            point(px(backdrop.x), px(backdrop.y)),
                            size(px(backdrop.width), px(backdrop.height)),
                        )
                        .scale(1.0);
                        assert!(
                            !scene.quads.iter().any(|q| {
                                q.bounds == backdrop_bounds
                                    && q.background == Background::from(palette.scrim)
                            }),
                            "{theme:?}: desktop.qs.backdrop must be transparent"
                        );

                        let expected_shadows: Vec<ui::BoxShadow> =
                            crate::theme_shadow(theme, "--affine-popover-shadow");
                        let expected_blur = f32::from(expected_shadows[0].blur_radius);
                        assert!(
                            scene
                                .shadows
                                .iter()
                                .any(|s| (s.blur_radius.as_f32() - expected_blur).abs() < 0.01),
                            "{theme:?}: modal must use --affine-popover-shadow"
                        );
                        assert!(
                            scene.shadows.iter().all(|s| s.blur_radius.as_f32() < 60.0),
                            "{theme:?}: modal must not use 80px --affine-cmd-shadow halo"
                        );

                        let scrollbar_color = Background::from(palette.border_strong);
                        let scrollbar_x = modal.x + modal.width - 10.0;
                        assert!(
                            scene.quads.iter().any(|q| {
                                q.background == scrollbar_color
                                    && (q.bounds.size.width.as_f32() - 4.0).abs() < 0.01
                                    && (q.bounds.origin.x.as_f32() - scrollbar_x).abs() < 0.5
                            }),
                            "{theme:?}: expected 4px scrollbar at x={scrollbar_x}"
                        );

                        let doc_rows: Vec<_> = snapshot
                            .elements
                            .iter()
                            .filter(|(id, _)| id.starts_with("desktop.qs.doc."))
                            .collect();
                        assert!(!doc_rows.is_empty());
                        for (id, el) in doc_rows {
                            let row_right = el.bounds.x + el.bounds.width;
                            assert!(
                                row_right <= scrollbar_x - 4.0,
                                "{theme:?}: row {id} right={row_right} must clear scrollbar_x={scrollbar_x}"
                            );
                            // Timestamp sits inside the row's 12px right padding.
                            assert!(
                                scrollbar_x - (row_right - 12.0) >= 8.0,
                                "{theme:?}: timestamp in {id} must keep >= 8px clearance from scrollbar"
                            );
                        }
                    })
                    .expect("desktop view");
            });
        }
    }

    #[test]
    fn quick_search_saves_evidence_when_requested() {
        let Some(dir) = std::env::var_os("AFFINE_34E1_EVIDENCE_DIR") else {
            return;
        };
        let phase = std::env::var("AFFINE_34E1_EVIDENCE_PHASE").unwrap_or_else(|_| "after".into());
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("create evidence dir");
        for (theme, tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            let (app, handle, window) = open_test_shell(theme);
            app.update(|cx| {
                handle
                    .update(cx, |shell, window, cx| {
                        shell.open_search(window, cx);
                    })
                    .expect("desktop view");
            });
            window.request_frame();
            let image = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| window.render_to_image().expect("render"))
                    .expect("desktop view")
            });
            image
                .save(dir.join(format!("{phase}-qs-{tag}.png")))
                .expect("save quick search evidence");
        }
    }

    #[test]
    fn quick_search_saves_tag_filter_evidence_when_requested() {
        let Some(dir) = std::env::var_os("AFFINE_QS_TAG_EVIDENCE_DIR") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("create evidence dir");

        for (theme, tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            let (app, handle, mut window) = open_test_shell(theme);
            let set_query = |window: &mut HeadlessWindow, text: &str| {
                let mut input = window.take_input_handler().expect("search input");
                input.replace_text_in_range(None, text);
                window.set_input_handler(input);
                window.request_frame();
            };
            let render = |name: &str| {
                let image = app.update(|cx| {
                    handle
                        .update(cx, |_, window, _| window.render_to_image().expect("render"))
                        .expect("desktop view")
                });
                image
                    .save(dir.join(format!("{name}-{tag}.png")))
                    .expect("save evidence image");
            };

            app.update(|cx| {
                handle
                    .update(cx, |shell, window, cx| {
                        shell.state.store.create_doc(
                            "Issue #123",
                            DocMode::Page,
                            None,
                            1_764_320_000_000,
                        );
                        shell.open_search(window, cx);
                    })
                    .expect("desktop view");
            });
            window.request_frame();
            set_query(&mut window, "#123");
            render("literal-hash");

            app.update(|cx| {
                handle
                    .update(cx, |shell, window, cx| shell.open_search(window, cx))
                    .expect("desktop view");
            });
            window.request_frame();
            set_query(&mut window, "filter");
            render("cmd-tag-filter");

            app.update(|cx| {
                handle
                    .update(cx, |shell, window, cx| {
                        shell.enter_tag_filter_mode(window, cx);
                    })
                    .expect("desktop view");
            });
            window.request_frame();
            render("submode-tag-filter");
            set_query(&mut window, "arch");
            render("submode-tag-filter-typed");
        }
    }

    #[test]
    fn quick_search_single_source_hover_tag_dots_and_journal_icon() {
        use ui::{Background, MouseMoveEvent, PlatformInput};

        let (app, handle, window) = open_test_shell(ThemeMode::Light);
        // Tag dot color resolution: named token, var(), literal #RRGGBB, and fallback.
        let red_expected = crate::theme_tokens_for(ThemeMode::Light)
            .color("--affine-palette-line-red")
            .expect("red token")
            .to_u32()
            >> 8;
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    let store = &mut shell.state.store;
                    for (id, color) in [
                        ("t-red", "var(--affine-v2-chip-label-red)"),
                        ("t-hex", "#12ab34"),
                        ("t-fallback", ""),
                    ] {
                        let _ = store.directory.db_mut().edit_navigation(
                            &NavigationEdit::CreateTag(WorkspaceTag {
                                id: id.into(),
                                name: format!("Tag {id}"),
                                color: color.into(),
                            }),
                            1,
                        );
                    }
                    store.reindex_all();
                    assert_eq!(
                        resolve_tag_dot_color("t-red", store, ThemeMode::Light),
                        red_expected
                    );
                    assert_eq!(
                        resolve_tag_dot_color("t-hex", store, ThemeMode::Light),
                        0x12ab34
                    );
                    assert_eq!(
                        resolve_tag_dot_color("t-fallback", store, ThemeMode::Light),
                        0x1e96eb
                    );

                    let j_id = store.create_doc(
                        "2026-12-05",
                        DocMode::Edgeless,
                        Some("2026-12-05".into()),
                        1_764_320_000_000,
                    );
                    let mut search = QuickSearchState::default();
                    search.set_query("2026-12-05");
                    let items = search.items(store);
                    assert!(items.iter().any(|item| matches!(
                        item,
                        QuickSearchItem::Doc { doc_id, .. } if doc_id == &j_id
                    )));
                    assert_eq!(
                        search_doc_icon(&shell.state, &j_id),
                        ui_tokens::icons::TOMORROW.svg.as_bytes()
                    );
                })
                .expect("desktop view");
        });

        // Open QuickSearch in tag filter mode, verify single-source hover + 8x8 colored dots.
        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    shell.open_search(window, cx);
                    shell.enter_tag_filter_mode(window, cx);
                    shell.state.quick_search.set_query("t-");
                    cx.notify();
                })
                .expect("desktop view");
        });
        window.request_frame();

        let row2_center = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let b = window.frame_snapshot().elements["desktop.qs.tag.t-red"].bounds;
                    point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
                })
                .expect("desktop view")
        });
        window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: row2_center,
            pressed_button: None,
            modifiers: ui::Modifiers::default(),
        }));
        window.request_frame();

        let hovered_index = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| shell.state.quick_search.selected_index)
                .expect("desktop view")
        });
        assert!(
            hovered_index > 0,
            "mouse move onto tag row must update selected_index"
        );

        // Pressing up updates selected_index, and stationary mouse re-renders must NOT steal it back.
        app.update(|cx| {
            AnyWindowHandle::from(handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(Keystroke::parse("up").expect("key"), cx);
                })
                .expect("desktop window");
        });
        window.request_frame();
        app.update(|cx| {
            handle
                .update(cx, |shell, window, _| {
                    assert_eq!(shell.state.quick_search.selected_index, hovered_index - 1);
                    let scene = window.rendered_scene();
                    let dot_bg = Background::from(ui::rgb(red_expected));
                    let dot_bounds =
                        window.frame_snapshot().elements["desktop.qs.tag.t-red"].bounds;
                    assert!(
                        scene.quads.iter().any(|q| {
                            (q.bounds.size.width.as_f32() - 8.0).abs() < 0.01
                                && (q.bounds.size.height.as_f32() - 8.0).abs() < 0.01
                                && q.background == dot_bg
                                && dot_bounds.y <= q.bounds.origin.y.as_f32()
                        }),
                        "tag row must paint an 8x8 colored dot"
                    );
                })
                .expect("desktop view");
        });
    }

    #[test]
    fn keybinding_fragments_follow_cmdk_display_rules() {
        for (fragment, is_mac, expected) in [
            ("$mod", true, "⌘"),
            ("$mod", false, "CTRL"),
            ("Alt", true, "⌥"),
            ("Alt", false, "ALT"),
            ("KeyK", false, "K"),
            ("ArrowUp", false, "↑"),
        ] {
            assert_eq!(keybinding_fragment(fragment, is_mac), expected);
        }
    }

    fn glyph_centers_above(
        scene: &ui::Scene,
        background_order: ui::DrawOrder,
    ) -> impl Iterator<Item = ui::Point<ui::ScaledPixels>> + '_ {
        scene
            .monochrome_sprites
            .iter()
            .map(|sprite| (sprite.order, sprite.bounds))
            .chain(
                scene
                    .subpixel_sprites
                    .iter()
                    .map(|sprite| (sprite.order, sprite.bounds)),
            )
            .filter(move |(order, _)| *order > background_order)
            .map(|(_, bounds)| bounds.center())
    }

    #[test]
    fn quick_search_creation_icons_block_meta_sidebar_copy_and_split_keycaps() {
        use affine_client::search::{BlockSearchHit, SnippetPart};
        use ui::Background;

        let bounds_for = |window: &Window, id: &str| {
            let b = window.frame_snapshot().elements[id].bounds;
            Bounds::new(point(px(b.x), px(b.y)), size(px(b.width), px(b.height))).scale(1.0)
        };

        // Dynamic Collapse/Expand labels and split keycaps in both themes.
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let tokens = crate::theme_tokens_for(theme);
            let keycap_bg = Background::from(rgba_to_hsla(tokens.background_tertiary));
            let (app, handle, mut window) = open_test_shell(theme);

            for (sidebar_open, positive_query, negative_query) in [
                (true, "Collapse left sidebar", "Expand left sidebar"),
                (false, "Expand left sidebar", "Collapse left sidebar"),
            ] {
                app.update(|cx| {
                    handle
                        .update(cx, |shell, window, cx| {
                            shell.state.sidebar.open = sidebar_open;
                            shell.open_search(window, cx);
                        })
                        .expect("desktop view");
                });
                window.request_frame();

                let mut input = window.take_input_handler().expect("search input");
                input.replace_text_in_range(None, positive_query);
                window.set_input_handler(input);
                window.request_frame();

                app.update(|cx| {
                    handle
                        .update(cx, |shell, window, cx| {
                            let state = shell.state();
                            let items = state
                                .quick_search
                                .items_with_split(&state.store, &state.split);
                            let cmd_idx = items
                                .iter()
                                .position(|item| {
                                    *item == QuickSearchItem::Command(QuickCommandId::ToggleSidebar)
                                })
                                .expect("ToggleSidebar must match active sidebar label");
                            assert_eq!(
                                items[cmd_idx].group_for_query(true),
                                "Actions",
                                "ToggleSidebar stays in Actions"
                            );
                            let new_page_idx = items
                                .iter()
                                .position(|item| {
                                    *item == QuickSearchItem::Command(QuickCommandId::NewPage)
                                })
                                .expect("NewPage must appear for non-empty query");
                            assert_eq!(
                                items[new_page_idx].group_for_query(true),
                                "Creation",
                                "NewPage belongs to Creation group"
                            );

                            let row_id = format!("desktop.qs.cmd.{cmd_idx}");
                            let row_bounds = bounds_for(window, &row_id);
                            let scene = window.rendered_scene();
                            let mut keycaps: Vec<_> = scene
                                .quads
                                .iter()
                                .filter(|q| {
                                    q.background == keycap_bg
                                        && row_bounds.contains(&q.bounds.center())
                                })
                                .collect();
                            keycaps.sort_by(|a, b| {
                                a.bounds.origin.x.as_f32().total_cmp(&b.bounds.origin.x.as_f32())
                            });
                            assert_eq!(
                                keycaps.len(),
                                2,
                                "{theme:?} sidebar_open={sidebar_open}: expected 2 split keycap pills, got {keycaps:?}"
                            );
                            for keycap in &keycaps {
                                let w = keycap.bounds.size.width.as_f32();
                                let h = keycap.bounds.size.height.as_f32();
                                assert!(w >= 24.0, "keycap min_w 24px, got {w}");
                                assert!((h - 20.0).abs() < 0.01, "keycap height 20px, got {h}");
                            }
                            let mac = cx.platform_info().is_mac();
                            assert_eq!(keybinding_fragment("$mod", mac), if mac { "⌘" } else { "CTRL" });
                            let modifier = keycaps[0];
                            let modifier_glyphs = glyph_centers_above(scene, modifier.order)
                                .filter(|center| modifier.bounds.contains(center))
                                .count();
                            assert_eq!(modifier_glyphs, if mac { 1 } else { 4 });
                            let gap = (keycaps[1].bounds.origin.x - modifier.bounds.right()).as_f32();
                            assert!(
                                (gap - 2.0).abs() < 0.5,
                                "expected 2px gap between split keycaps, got {gap}"
                            );
                        })
                        .expect("desktop view");
                });

                let mut input = window.take_input_handler().expect("search input");
                input.replace_text_in_range(
                    Some(0..positive_query.encode_utf16().count()),
                    negative_query,
                );
                window.set_input_handler(input);
                window.request_frame();

                app.update(|cx| {
                    handle
                        .update(cx, |shell, _, _| {
                            let state = shell.state();
                            let items = state
                                .quick_search
                                .items_with_split(&state.store, &state.split);
                            assert!(
                                !items.iter().any(|item| {
                                    *item == QuickSearchItem::Command(QuickCommandId::ToggleSidebar)
                                }),
                                "sidebar_open={sidebar_open} must not match opposite label {negative_query:?}"
                            );
                        })
                        .expect("desktop view");
                });
            }

            // Block and Creation rows paint their icons and Block rows show the updated time.
            let (edgeless_id, journal_id) = app.update(|cx| {
                handle
                    .update(cx, |shell, window, cx| {
                        let e_id = shell.state.store.create_doc(
                            "Board Notes",
                            DocMode::Edgeless,
                            None,
                            1_764_520_000_000,
                        );
                        let j_id = shell.state.store.create_doc(
                            "2026-12-08",
                            DocMode::Page,
                            Some("2026-12-08".into()),
                            1_764_530_000_000,
                        );
                        shell.open_search(window, cx);
                        shell.state.quick_search.set_query("quasar");
                        let ws_id = shell.state.store.active_workspace().id.clone();
                        shell.state.quick_search.apply_block_hits(
                            &shell.state.store,
                            &shell.state.split,
                            &ws_id,
                            vec![
                                BlockSearchHit {
                                    doc_id: e_id.clone(),
                                    block_id: "blk-e".into(),
                                    snippet: vec![SnippetPart {
                                        text: "quasar".into(),
                                        matched: true,
                                    }],
                                },
                                BlockSearchHit {
                                    doc_id: j_id.clone(),
                                    block_id: "blk-j".into(),
                                    snippet: vec![SnippetPart {
                                        text: "quasar".into(),
                                        matched: true,
                                    }],
                                },
                            ],
                        );
                        cx.notify();
                        (e_id, j_id)
                    })
                    .expect("desktop view")
            });
            window.request_frame();
            let atlas = window.sprite_atlas();
            app.update(|cx| {
                handle
                    .update(cx, |shell, window, _| {
                        let state = shell.state();
                        let items = state
                            .quick_search
                            .items_with_split(&state.store, &state.split);
                        let scene = window.rendered_scene();
                        let assert_icon = |row_id: &str, icon: &[u8]| {
                            let row = bounds_for(window, row_id);
                            let mut hasher = DefaultHasher::new();
                            icon.hash(&mut hasher);
                            let edge =
                                ui::DevicePixels::from((20.0 * ui::SMOOTH_SVG_SCALE_FACTOR) as i32);
                            let params = ui::RenderSvgParams {
                                path: format!("__binary_svg__{}", hasher.finish()).into(),
                                size: size(edge, edge),
                            };
                            let tile = atlas
                                .get_or_insert_with(params.into(), &mut || Ok(None))
                                .expect("SVG atlas lookup")
                                .expect("expected icon rendered");
                            assert!(
                                scene
                                    .monochrome_sprites
                                    .iter()
                                    .any(|sprite| sprite.tile == tile
                                        && row.contains(&sprite.bounds.center())),
                                "{row_id}: wrong icon"
                            );
                            row
                        };

                        for (command, icon) in [
                            (QuickCommandId::NewPage, ui_tokens::icons::NEW_XXX_PAGE.svg),
                            (
                                QuickCommandId::NewEdgeless,
                                ui_tokens::icons::NEW_XXX_EDGELESS.svg,
                            ),
                        ] {
                            let index = items
                                .iter()
                                .position(|item| *item == QuickSearchItem::Command(command))
                                .expect("Creation command");
                            assert_icon(&format!("desktop.qs.cmd.{index}"), icon.as_bytes());
                        }

                        let panel = Background::from(rgba_to_hsla(tokens.background_overlay_panel));
                        let modal = bounds_for(window, "desktop.qs.modal");
                        let panel_order = scene
                            .quads
                            .iter()
                            .find(|quad| quad.bounds == modal && quad.background == panel)
                            .expect("Quick Search panel background")
                            .order;

                        for (doc, block, icon) in [
                            (&edgeless_id, "blk-e", EDGELESS_ICON_SVG),
                            (
                                &journal_id,
                                "blk-j",
                                ui_tokens::icons::TOMORROW.svg.as_bytes(),
                            ),
                        ] {
                            let row_id = format!("desktop.qs.block.{doc}.{block}");
                            let row = assert_icon(&row_id, icon);
                            let timestamp_glyphs = glyph_centers_above(scene, panel_order)
                                .filter(|center| row.contains(center) && center.x > row.center().x)
                                .count();
                            // Twelve digits and three separators in yyyy/MM/dd HH:mm.
                            assert_eq!(timestamp_glyphs, 15, "{row_id}: timestamp");
                        }
                    })
                    .expect("desktop view");
            });
        }
    }
}
