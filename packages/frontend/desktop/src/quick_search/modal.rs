use std::rc::Rc;

use affine_i18n::Key;
use affine_store::directory::DocMode;
use blocksuite_editor::inline_input::Utf16ImeBuffer;
use ui::{
    AnyElement, App, Context, CursorStyle, ElementId, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, MouseButton, ParentElement, RenderOnce, StatefulInteractiveElement, Styled,
    Window, div, px, svg,
};
use ui_tokens::FONT_SANS;

use crate::{
    COLLECTION_ICON_SVG, DesktopFlexExt, DesktopPalette, TAG_ICON_SVG, rgba_to_hsla,
    workbench::{DesktopShellView, search_input_handler},
};

use super::{
    INPUT_HEIGHT, LIST_PAD, LabelContext, QuickSearchItem, RESULT_ROW, SECTION_HEADER,
    ShellCommand, list_height,
    modal_helpers::{
        Leading, RowTrailing, command_icon, hashed_id, highlighted, highlighted_snippet,
        resolve_tag_dot_color, search_doc_icon, updated_time,
    },
    modal_top,
};
use crate::motion::{OverlayPresenceStyle, OverlayTransform, overlay_presence_slot, policy};
use ui_kit::motion::QUICK_PANEL_FADE_SCALE;

#[derive(Clone)]
struct QuickSearchSnapshot {
    size: (f32, f32),
    query: String,
    tag_filter_mode: bool,
    labels: LabelContext,
    selected_index: usize,
    scroll_y: f32,
    generation: u64,
    items: Rc<[QuickSearchItem]>,
    ends: Rc<[f32]>,
}

/// Render the desktop command palette with enter/exit presence motion.
pub(crate) fn render_quick_search_modal(
    shell_view: &DesktopShellView,
    size: (f32, f32),
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    let qs = &shell_view.state.quick_search;
    let sidebar_open = shell_view.state.sidebar.open;
    let (focus, input, shell) = (
        shell_view.quick_search_focus.clone(),
        shell_view.search_input.buffer.clone(),
        cx.entity(),
    );
    let snap = qs.open.then(|| {
        qs.set_sidebar_open(sidebar_open);
        let (items, ends) = shell_view.state.quick_search_items().into_parts();
        QuickSearchSnapshot {
            size,
            query: qs.query.clone(),
            tag_filter_mode: qs.tag_filter_mode,
            labels: qs.label_context(),
            selected_index: qs.selected_index,
            scroll_y: qs.scroll_y,
            generation: qs.block_query.generation,
            items,
            ends,
        }
    });
    if policy(cx).resolve_duration_ms(QUICK_PANEL_FADE_SCALE.duration_ms) == 0.0 {
        return snap.map(|snap| {
            ui::ViewElement::new(QuickSearchModal {
                snap,
                focus,
                input,
                palette,
                shell,
                presence: OverlayPresenceStyle::STATIC,
            })
            .into_any_element()
        });
    }
    Some(overlay_presence_slot(
        ("quick-search-presence", cx.entity_id()),
        snap,
        QUICK_PANEL_FADE_SCALE,
        cx.entity(),
        move |_, snap, presence, _| {
            ui::ViewElement::new(QuickSearchModal {
                snap: snap.clone(),
                focus: focus.clone(),
                input: input.clone(),
                palette,
                shell: shell.clone(),
                presence,
            })
            .into_any_element()
        },
    ))
}

struct QuickSearchModal {
    snap: QuickSearchSnapshot,
    focus: FocusHandle,
    input: Utf16ImeBuffer,
    palette: DesktopPalette,
    shell: ui::Entity<DesktopShellView>,
    presence: OverlayPresenceStyle,
}

impl RenderOnce for QuickSearchModal {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let shell_view = self.shell.read(app);
        let state = shell_view.state();
        let locale = state.locale();
        let timestamp = |ms| updated_time(ms, &shell_view.local_zone, locale);
        let store = &state.store;
        let snap = &self.snap;
        let (items, ends) = (Rc::clone(&snap.items), Rc::clone(&snap.ends));
        let (raw_query, tag_filter_mode) = (snap.query.as_str(), snap.tag_filter_mode);
        let palette = self.palette;
        let mode = state.theme;
        let tokens = crate::theme_tokens_for(mode);
        let selected_bg = rgba_to_hsla(tokens.background_secondary);
        let keycap_bg = rgba_to_hsla(tokens.background_tertiary);
        let selected = snap.selected_index.min(items.len().saturating_sub(1));
        let is_mac = app.platform_info().is_mac();
        let viewport = window.viewport_size();
        let (vp_w, vp_h) = (f32::from(viewport.width), f32::from(viewport.height));
        let compact = vp_w < 640.0;
        let query = raw_query.trim();
        let needle = if tag_filter_mode {
            query.strip_prefix('#').unwrap_or(query).trim()
        } else {
            query
        };
        let content_height = ends.last().copied().unwrap_or(RESULT_ROW);
        let height = list_height(&ends, content_height, vp_w, vp_h, snap.size.1);
        let max_scroll = (content_height - height).max(0.0);
        let scroll_y = snap.scroll_y.clamp(0.0, max_scroll);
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
                        .child(item.group().label(locale, raw_query, tag_filter_mode))
                        .into_any_element(),
                ));
            }
            if offset >= viewport_end {
                break;
            }
            let doc_title = |title: &str| {
                if title.is_empty() {
                    Key::ShellWorkbenchUntitled.t(locale)
                } else {
                    title
                }
                .to_owned()
            };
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
                    doc_title(title),
                    if query.is_empty() {
                        String::new()
                    } else {
                        summary.clone()
                    },
                    RowTrailing::Timestamp(
                        store
                            .get_doc(doc_id)
                            .map(|entry| timestamp(entry.meta.updated_at_ms))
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
                    doc_title(title),
                    String::new(),
                    RowTrailing::Timestamp(timestamp(*updated_at_ms)),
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
                QuickSearchItem::ShellCommand(command) => (
                    ElementId::from(("quick-search-command", index)),
                    ui::snap_id!("desktop.qs.cmd.{index}"),
                    Leading::Svg(ui_tokens::icons::ARROW_RIGHT_BIG.svg.as_bytes()),
                    command.label(locale).into(),
                    String::new(),
                    if matches!(command, ShellCommand::Settings) {
                        RowTrailing::Keycaps("$mod+,", is_mac)
                    } else {
                        RowTrailing::Empty
                    },
                ),
                QuickSearchItem::Command(cmd) => (
                    ElementId::from(("quick-search-command", index)),
                    ui::snap_id!("desktop.qs.cmd.{index}"),
                    Leading::Svg(command_icon(*cmd)),
                    cmd.label(locale, snap.labels).into_owned(),
                    String::new(),
                    if cmd.shortcut().is_empty() {
                        RowTrailing::Empty
                    } else {
                        RowTrailing::Keycaps(cmd.shortcut(), is_mac)
                    },
                ),
                QuickSearchItem::Create(mode) => {
                    let edgeless = *mode == DocMode::Edgeless;
                    (
                        ElementId::from(("quick-search-command", index)),
                        ui::snap_id!("desktop.qs.cmd.{index}"),
                        Leading::Svg(if edgeless {
                            ui_tokens::icons::NEW_XXX_EDGELESS.svg.as_bytes()
                        } else {
                            ui_tokens::icons::NEW_XXX_PAGE.svg.as_bytes()
                        }),
                        crate::locale_format::create_new_doc_as(locale, query, edgeless),
                        String::new(),
                        RowTrailing::Empty,
                    )
                }
            };
            let raw_cmd_title = matches!(
                item,
                QuickSearchItem::Command(_)
                    | QuickSearchItem::ShellCommand(_)
                    | QuickSearchItem::Create(_)
            )
            .then(|| title.clone());
            // `0.27.5` marks no match in the rows that create a document.
            let title = highlighted(
                title,
                if matches!(item, QuickSearchItem::Create(_)) {
                    ""
                } else {
                    needle
                },
                palette,
            );
            let subtitle = (!subtitle.is_empty()).then(|| highlighted(subtitle, needle, palette));
            let subtitle = match item {
                QuickSearchItem::Block { hit, .. } => {
                    Some(highlighted_snippet(&hit.snippet, palette))
                }
                _ => subtitle,
            };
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
            let mut row = div()
                .id(id)
                .snapshot(snapshot, Some(ui::snap_id!("desktop.qs.modal")))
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
                });
            if let Some(cmd_text) = raw_cmd_title {
                row = row.snapshot_text(cmd_text);
            }
            if self.presence.accepts_input {
                let hover_shell = self.shell.clone();
                let shell = self.shell.clone();
                let click_items = Rc::clone(&items);
                let generation = self.snap.generation;
                row = row
                    .cursor_pointer()
                    .on_mouse_move(move |event, _, app| {
                        hover_shell.update(app, |shell, cx| {
                            let qs = &mut shell.state.quick_search;
                            if qs.open
                                && qs.block_query.generation == generation
                                && qs.last_pointer_pos != Some(event.position)
                            {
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
                                let qs = &shell.state.quick_search;
                                if qs.open && qs.block_query.generation == generation {
                                    shell.submit_search_item(item, event.modifiers(), window, cx);
                                }
                            });
                        }
                    });
            }
            rows.push((
                offset,
                end,
                row.child(leading)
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

        let focus = self.focus;
        let empty = raw_query.is_empty();
        let input_element = if self.presence.accepts_input {
            search_input_handler(&self.input, focus.clone(), palette, self.shell.clone())
                .into_any_element()
        } else {
            div()
                .text_size(px(18.0))
                .line_height(px(28.0))
                .text_color(palette.text_primary)
                .text_ellipsis()
                .child(raw_query.to_owned())
                .into_any_element()
        };
        let mut input = div()
            .id("desktop.qs.input")
            .snapshot(
                ui::snap_id!("desktop.qs.input"),
                Some(ui::snap_id!("desktop.qs.modal")),
            )
            .snapshot_text(raw_query.to_owned())
            .snapshot_focused(self.presence.accepts_input);
        if self.presence.accepts_input {
            let input_shell = self.shell.clone();
            input = input
                .track_focus(&focus)
                .cursor(CursorStyle::IBeam)
                .on_mouse_down(MouseButton::Left, move |event, window, app| {
                    input_shell
                        .update(app, |shell, cx| shell.click_search_input(event, window, cx));
                });
        }
        let input = input
            .flex()
            .items_center()
            .gap(px(if tag_filter_mode { 8.0 } else { 0.0 }))
            .px(px(16.0))
            .h(px(INPUT_HEIGHT))
            .flex_shrink(0.0)
            .border_b_1()
            .border_color(palette.border)
            .children(tag_filter_mode.then(|| {
                let mut pill = div()
                    .id("desktop.qs.tag_pill")
                    .snapshot(
                        ui::snap_id!("desktop.qs.tag_pill"),
                        Some(ui::snap_id!("desktop.qs.input")),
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
                    .text_color(palette.text_secondary);
                if self.presence.accepts_input {
                    let pill_shell = self.shell.clone();
                    pill = pill
                        .cursor_pointer()
                        .hover(move |s| s.bg(selected_bg))
                        .on_mouse_down(MouseButton::Left, |_, _, app| {
                            app.stop_propagation();
                        })
                        .on_click(move |_, window, app| {
                            pill_shell
                                .update(app, |shell, cx| shell.exit_tag_filter_mode(window, cx));
                            app.stop_propagation();
                        });
                }
                pill.child(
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
                                Key::DesktopQsPlaceholder.t(locale)
                            })
                    }))
                    .child(input_element),
            )
            .into_any_element();

        let width = if compact {
            snap.size.0
        } else {
            snap.size.0.min(vp_w - 50.0)
        };
        let top = if compact {
            ((vp_h - INPUT_HEIGHT - height - LIST_PAD - 2.0) * 0.5).max(0.0)
        } else {
            modal_top(vp_h)
        };
        let panel = rgba_to_hsla(tokens.background_overlay_panel);
        let before = rows.first().map_or(0.0, |(start, _, _)| *start);
        let after = content_height - rows.last().map_or(0.0, |(_, end, _)| *end);
        let mut mask = div()
            .id("desktop.qs.backdrop")
            .snapshot(
                ui::snap_id!("desktop.qs.backdrop"),
                Some(ui::snap_id!("desktop.shell.root")),
            )
            .absolute()
            .inset_0()
            .occlude();
        if self.presence.accepts_input {
            // A press beside the palette closes it, also in the tag filter.
            let shell = self.shell.clone();
            mask = mask.on_mouse_down(ui::MouseButton::Left, move |_, window, app| {
                app.stop_propagation();
                shell.update(app, |shell, cx| shell.dismiss_modal(window, cx));
            });
        }
        let mask = mask.into_any_element();
        let mut results = div()
            .id("desktop.qs.results")
            .relative()
            .mx(px(5.0))
            .mb(px(LIST_PAD))
            .h(px(height))
            .overflow_hidden()
            .snapshot_scroll_range(
                ui::point(px(0.0), px(scroll_y)),
                ui::point(px(0.0), px(max_scroll)),
            );
        if self.presence.accepts_input {
            let scroll_shell = self.shell.clone();
            results = results.on_scroll(move |event: &ui::ScrollEvent, _, app| {
                let delta = f32::from(event.delta.pixel_delta(px(20.0)).y);
                let next = (scroll_y - delta).clamp(0.0, max_scroll);
                if next != scroll_y {
                    scroll_shell.update(app, |shell, cx| {
                        shell.state.quick_search.scroll_y = next;
                        cx.notify();
                    });
                }
                app.stop_propagation();
            });
        }
        let modal = div()
            .id("desktop.qs.modal")
            .snapshot(
                ui::snap_id!("desktop.qs.modal"),
                Some(ui::snap_id!("desktop.shell.root")),
            )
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
                results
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
                        let thumb =
                            (height * height / content_height).clamp(16.0_f32.min(height), height);
                        div()
                            .absolute()
                            .right(px(0.0))
                            .top(px((height - thumb) * scroll_y / max_scroll))
                            .w(px(4.0))
                            .h(px(thumb))
                            .rounded(px(2.0))
                            .bg(palette.border_strong)
                    })),
            )
            .into_any_element();
        let layer = div()
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .items_center()
            .pt(px(top))
            .child(self.presence.wrap(mask, OverlayTransform::MASK_FADE))
            .child(
                self.presence
                    .wrap(modal, OverlayTransform::MODAL_FADE_SCALE),
            );
        // `Escape` leaves the tag filter first, as `CMDKQuickSearchService` does.
        let shell = self.shell;
        ui_kit::dismiss_layer("desktop.qs.layer", layer, move |window, app| {
            shell.update(app, |shell, cx| {
                if shell.state.quick_search.tag_filter_mode {
                    shell.exit_tag_filter_mode(window, cx);
                } else {
                    shell.dismiss_modal(window, cx);
                }
            });
        })
        .blocking(true)
        .accepts_input(self.presence.accepts_input)
        .restore_focus(false)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::hash_map::DefaultHasher,
        hash::{Hash, Hasher},
    };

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

    use crate::{
        DesktopAppState, DesktopDocStore, DesktopRoute, EDGELESS_ICON_SVG, Locale,
        QuickSearchState,
        quick_search::{
            CommandGroup, ItemGroup, QuickCommandId,
            modal_helpers::{keybinding_fragment, search_doc_icon},
        },
        register_desktop_fonts,
    };

    use super::*;

    #[test]
    fn command_list_follows_the_0275_registry_the_settings_and_the_active_document() {
        use crate::{
            ThemePreference,
            doc_store::PageWidth,
            quick_search::{DocCommand, DocExport},
            split_view::DocViewMode,
        };
        use playground::EditorFontStyle;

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
        let favorite = state.store.get_doc("doc-arch").unwrap().meta.is_favorite;
        let page = |command| QuickCommandId::Doc(command, DocViewMode::Page);
        let mut expected = vec![
            QuickCommandId::FilterDocsByTag,
            QuickCommandId::ColorMode(ThemePreference::System),
            QuickCommandId::ColorMode(ThemePreference::Dark),
            QuickCommandId::FontStyle(EditorFontStyle::Serif),
            QuickCommandId::FontStyle(EditorFontStyle::Mono),
            QuickCommandId::DefaultPageWidth(PageWidth::Full),
        ];
        expected.extend(
            Locale::ALL[1..]
                .iter()
                .map(|locale| QuickCommandId::DisplayLanguage(*locale)),
        );
        expected.extend([
            QuickCommandId::ToggleSidebar,
            QuickCommandId::NewPage,
            QuickCommandId::NewEdgeless,
            QuickCommandId::NewWorkspace,
            QuickCommandId::WhatsNew,
            QuickCommandId::ContactUs,
            page(DocCommand::SwitchMode),
            page(DocCommand::ViewInfo),
            page(DocCommand::Favorite(!favorite)),
            page(DocCommand::Convert),
            QuickCommandId::SetPageWidth(PageWidth::Full),
            page(DocCommand::Duplicate),
            page(DocCommand::Export(DocExport::Html)),
            page(DocCommand::Export(DocExport::Png)),
            page(DocCommand::Export(DocExport::Markdown)),
            page(DocCommand::Export(DocExport::Snapshot)),
            page(DocCommand::MoveToTrash),
        ]);
        assert_eq!(commands(&state), expected);
        assert_eq!(command_icon(QuickCommandId::FilterDocsByTag), TAG_ICON_SVG);
        assert!(state.store.set_doc_page_width("doc-arch", PageWidth::Full));
        assert!(state.effective_page_full_width("doc-arch"));
        state.open_quick_search();
        assert!(commands(&state).contains(&QuickCommandId::SetPageWidth(PageWidth::Standard)));

        // Edgeless views move the document commands to their own group and drop the page-only
        // ones; routes without a document have none.
        state.split.active_mut().set_mode(DocViewMode::Edgeless);
        let edgeless = commands(&state);
        assert!(!edgeless.iter().any(|c| matches!(
            c,
            QuickCommandId::SetPageWidth(_)
                | QuickCommandId::Doc(DocCommand::Export(DocExport::Png), _)
        )));
        assert_eq!(
            QuickCommandId::Doc(DocCommand::SwitchMode, DocViewMode::Edgeless).group(),
            CommandGroup::DocCommands
        );
        assert_eq!(
            QuickCommandId::Doc(DocCommand::ViewInfo, DocViewMode::Edgeless).group(),
            CommandGroup::EdgelessCommands
        );
        state.navigate_active_pane(DesktopRoute::AllDocs);
        assert!(
            !commands(&state)
                .iter()
                .any(|c| matches!(c, QuickCommandId::SetPageWidth(_) | QuickCommandId::Doc(..)))
        );

        // A trashed document keeps only its restore command.
        state.open_doc_in_active_pane("doc-arch");
        assert!(state.trash_doc("doc-arch"));
        state.navigate_active_pane(DesktopRoute::Doc("doc-arch".into()));
        let docs: Vec<_> = commands(&state)
            .into_iter()
            .filter(|c| matches!(c, QuickCommandId::Doc(..) | QuickCommandId::SetPageWidth(_)))
            .collect();
        assert_eq!(docs, [page(DocCommand::RestoreFromTrash)]);

        state.set_theme_preference(ThemePreference::System);
        state.editor_font.style = EditorFontStyle::Custom;
        state.open_quick_search();
        let settings: Vec<_> = commands(&state)
            .into_iter()
            .filter(|c| {
                matches!(
                    c,
                    QuickCommandId::ColorMode(_) | QuickCommandId::FontStyle(_)
                )
            })
            .collect();
        assert_eq!(
            settings,
            [
                QuickCommandId::ColorMode(ThemePreference::Dark),
                QuickCommandId::ColorMode(ThemePreference::Light),
                QuickCommandId::FontStyle(EditorFontStyle::Sans),
                QuickCommandId::FontStyle(EditorFontStyle::Serif),
                QuickCommandId::FontStyle(EditorFontStyle::Mono),
            ]
        );
        assert_eq!(
            command_icon(QuickCommandId::ColorMode(ThemePreference::Dark)),
            crate::SETTINGS_ICON_SVG
        );
    }

    #[test]
    fn today_journal_shows_only_for_a_matching_query_and_names_its_creation() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let has_journal = |state: &DesktopAppState| {
            state
                .quick_search
                .items(&state.store)
                .contains(&QuickSearchItem::Command(QuickCommandId::OpenTodayJournal))
        };
        let label = |state: &DesktopAppState| {
            QuickCommandId::OpenTodayJournal
                .label(Locale::En, state.quick_search.label_context())
                .into_owned()
        };
        // The showcase has the journal of today: every workspace opens it.
        for readonly in [false, true] {
            state.open_quick_search();
            state.quick_search.workspace_readonly = readonly;
            assert!(state.quick_search.today_journal_exists);
            assert!(!has_journal(&state), "an empty query lists no journal");
            state.quick_search.set_query("journal");
            assert!(has_journal(&state), "readonly={readonly}");
            assert_eq!(label(&state), "Open today's journal");
            state.quick_search.set_query("calendar");
            assert!(!has_journal(&state));
        }

        // Without it, a writable workspace offers to create it and a read-only one hides it.
        assert!(state.trash_doc("doc-journal-today"));
        for (readonly, shown) in [(false, true), (true, false)] {
            state.open_quick_search();
            state.quick_search.workspace_readonly = readonly;
            state.quick_search.set_query("journal");
            assert!(!state.quick_search.today_journal_exists);
            assert_eq!(has_journal(&state), shown, "readonly={readonly}");
            assert_eq!(label(&state), "New today's journal");
        }
    }

    #[test]
    fn quick_search_keeps_hash_literal_in_main_mode_and_filters_tags_in_submode() {
        let store = DesktopDocStore::seed_showcase("2026-12-02");
        let mut qs = QuickSearchState::default();
        for query in ["#architecture", "tags."] {
            qs.set_query(query);
            let items = qs.items(&store);
            assert!(items.ends_with(&[
                QuickSearchItem::Create(DocMode::Page),
                QuickSearchItem::Create(DocMode::Edgeless),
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
        let zone = crate::views_extra::LocalZone::from_tz(Some("UTC"));
        for ms in [1_764_300_950, 1_764_300_950_000] {
            assert_eq!(
                updated_time(ms, &zone, Locale::En),
                "Nov 28, 2025, 3:35:50 AM"
            );
        }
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
            // `Up` wraps to the last row, which the block hits move down.
            key("up");
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        let state = &mut shell.state;
                        let qs = &mut state.quick_search;
                        let second = qs.selected_index;
                        let items = qs.items_with_split(&state.store, &state.split);
                        assert_eq!(second, items.len() - 1);
                        assert_eq!(items[second], QuickSearchItem::Create(DocMode::Edgeless));
                        let scroll_y = qs.scroll_y;
                        let hits = has_hits
                            .then(|| BlockSearchHit {
                                doc_id: "doc-arch".into(),
                                block_id: "p-1".into(),
                                snippet: Vec::new(),
                            })
                            .into_iter()
                            .collect();
                        qs.apply_block_hits(
                            &state.store,
                            &state.split,
                            &state.store.active_workspace().id,
                            hits,
                        );
                        assert_eq!(qs.selected_index, second + usize::from(has_hits));
                        assert_eq!(qs.scroll_y, scroll_y);
                        cx.notify();
                    })
                    .unwrap();
            });
            window.request_frame();
            key("enter");
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| {
                        let route = shell.state.split.active().active_route();
                        let entry = route
                            .doc_id()
                            .and_then(|id| shell.state.store.get_doc(id))
                            .expect("created document");
                        assert_eq!(
                            (entry.meta.title.as_str(), entry.meta.default_mode),
                            ("radar", DocMode::Edgeless)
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
        for (click, mode) in [(false, DocMode::Page), (true, DocMode::Edgeless)] {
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
                                    .position(|item| *item == QuickSearchItem::Create(mode))
                                    .expect("create action"),
                            )
                        } else {
                            shell.submit_search_create(mode, window, cx);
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
                                .try_session()
                                .unwrap()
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
                            .filter(|item| item.group() == ItemGroup::Tags)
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
                        // The scene holds sigma, which is half of the CSS blur radius.
                        let expected_sigma = f32::from(expected_shadows[0].blur_radius) / 2.0;
                        assert!(
                            scene
                                .shadows
                                .iter()
                                .any(|s| (s.blur_radius.as_f32() - expected_sigma).abs() < 0.01),
                            "{theme:?}: modal must use --affine-popover-shadow"
                        );
                        assert!(
                            scene.shadows.iter().all(|s| s.blur_radius.as_f32() < 30.0),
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
                                items[cmd_idx].group(),
                                ItemGroup::Command(CommandGroup::Layout),
                                "ToggleSidebar sits in Layout controls"
                            );
                            assert_eq!(
                                items.last().map(QuickSearchItem::group),
                                Some(ItemGroup::Creation),
                                "the rows that create a document close the list"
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

                        for (mode, icon) in [
                            (DocMode::Page, ui_tokens::icons::NEW_XXX_PAGE.svg),
                            (DocMode::Edgeless, ui_tokens::icons::NEW_XXX_EDGELESS.svg),
                        ] {
                            let index = items
                                .iter()
                                .position(|item| *item == QuickSearchItem::Create(mode))
                                .expect("Creation row");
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

                        for (doc, block, icon, updated_at_ms) in [
                            (&edgeless_id, "blk-e", EDGELESS_ICON_SVG, 1_764_520_000_000),
                            (
                                &journal_id,
                                "blk-j",
                                ui_tokens::icons::TOMORROW.svg.as_bytes(),
                                1_764_530_000_000,
                            ),
                        ] {
                            let row_id = format!("desktop.qs.block.{doc}.{block}");
                            let row = assert_icon(&row_id, icon);
                            let timestamp_glyphs = glyph_centers_above(scene, panel_order)
                                .filter(|center| row.contains(center) && center.x > row.center().x)
                                .count();
                            // `Dec 1, 2025, 4:26:40 PM` paints one glyph for each character
                            // that is not a space.
                            let text = updated_time(updated_at_ms, &shell.local_zone, Locale::En);
                            assert_eq!(
                                timestamp_glyphs,
                                text.chars().filter(|c| !c.is_whitespace()).count(),
                                "{row_id}: timestamp {text}"
                            );
                        }
                    })
                    .expect("desktop view");
            });
        }
    }
}
