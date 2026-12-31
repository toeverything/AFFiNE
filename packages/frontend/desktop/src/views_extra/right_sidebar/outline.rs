use std::{cell::Cell, collections::HashMap, rc::Rc};

use affine_i18n::Key;
use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use blocksuite_playground_doc::read::{BlockContent, NoteDisplayMode};
use ui::{
    App, ElementId, FocusHandle, FontWeight, InteractiveElement, IntoElement, ParentElement,
    RenderOnce, SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window, canvas, div,
    prelude::FluentBuilder as _, px, svg,
};
use ui_i18n::Locale;
use ui_kit::{VirtualList, VirtualWindow};
use ui_tokens::{ThemeMode, icons};

use super::{
    ReorderList,
    outline_notes::{note_card, note_preview_excerpt},
    section_title,
};
use crate::{
    DesktopFlexExt, DesktopPalette,
    motion::anchored_overlay::{OverlayPlacement, TriggerBounds},
    sidebar::popover::{measure_trigger, menu_popover},
    split_view::PaneId,
    widgets::menu_item::menu_surface_base,
    workbench::DesktopShellView,
};

const HEADING_ROW_HEIGHT: f32 = 28.0;
const HEADING_ROW_GAP: f32 = 10.0;
const HEADING_ROW_STRIDE: f32 = HEADING_ROW_HEIGHT + HEADING_ROW_GAP;
const HEADINGS_OVERSCAN: f32 = 360.0;

#[derive(Clone)]
pub(super) struct CachedHeading {
    pub(super) block_id: SharedString,
    pub(super) level: u8,
    pub(super) text: SharedString,
}

#[derive(Default)]
struct OutlineScrollState {
    offset: f32,
    viewport_height: Rc<Cell<Option<f32>>>,
    headings_top: Rc<Cell<Option<f32>>>,
    non_headings_height: Rc<Cell<Option<f32>>>,
}

pub(crate) struct OutlineHeaderState {
    preview_settings_open: bool,
    focus: FocusHandle,
    show_icons: bool,
    sorting_enabled: Rc<Cell<bool>>,
}

impl OutlineHeaderState {
    pub(crate) fn new(sorting_enabled: Rc<Cell<bool>>, cx: &mut ui::Context<Self>) -> Self {
        Self {
            preview_settings_open: false,
            focus: cx.focus_handle(),
            show_icons: false,
            sorting_enabled,
        }
    }

    pub(crate) fn sorting_enabled(&self) -> bool {
        self.sorting_enabled.get()
    }

    pub(super) fn toggle_show_icons(&mut self) {
        self.show_icons = !self.show_icons;
    }
}

#[derive(Default)]
pub(crate) struct OutlineScrollMap {
    entries: HashMap<(String, String), OutlineScrollState>,
}

impl OutlineScrollMap {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub(crate) fn offset(&self, workspace: &str, doc: &str) -> f32 {
        self.entries
            .get(&(workspace.to_owned(), doc.to_owned()))
            .map_or(0.0, |state| state.offset)
    }
}

fn headings_window(
    count: usize,
    scroll_y: f32,
    viewport_height: f32,
    headings_top: f32,
) -> VirtualWindow {
    let vis_top = (scroll_y - headings_top).max(0.0);
    let vis_bottom = (scroll_y + viewport_height - headings_top).max(0.0);
    let vis_height = (vis_bottom - vis_top).max(0.0);
    VirtualList::fixed(count, HEADING_ROW_STRIDE).window(vis_height, vis_top, HEADINGS_OVERSCAN)
}

pub(super) struct OutlinePanel {
    pub(super) shell: WeakEntity<DesktopShellView>,
    pub(super) doc: String,
    pub(super) workspace: String,
    pub(super) pane_id: PaneId,
    pub(super) tab_id: u64,
    pub(super) writable: bool,
    pub(super) rows: Rc<[CachedHeading]>,
    pub(super) header_state: ui::Entity<OutlineHeaderState>,
    pub(super) scroll_map: ui::Entity<OutlineScrollMap>,
    pub(super) locale: Locale,
    pub(super) theme: ThemeMode,
    pub(super) scroll_key: ElementId,
    pub(super) palette: DesktopPalette,
}

impl RenderOnce for OutlinePanel {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let palette = self.palette;
        let scroll_map = self.scroll_map;
        let rows = self.rows;
        let pane_id = self.pane_id;
        let tab_id = self.tab_id;
        let writable = self.writable;
        let reorder = window.use_keyed_state(
            ElementId::NamedInteger(
                SharedString::new_static("inspector-outline-reorder"),
                ui::hash(&(&self.workspace, &self.doc, pane_id, tab_id)),
            ),
            app,
            |_, cx| ReorderList::new(cx),
        );
        let reorder = reorder.read(app).clone();

        let count = rows.len();
        let headings_height = if count == 0 {
            0.0
        } else {
            count as f32 * HEADING_ROW_STRIDE - HEADING_ROW_GAP
        };
        let has_entry = scroll_map
            .read(app)
            .entries
            .contains_key(&(self.workspace.clone(), self.doc.clone()));
        if !has_entry {
            scroll_map.update(app, |map, _| {
                map.entries
                    .entry((self.workspace.clone(), self.doc.clone()))
                    .or_default();
            });
        }
        let (
            raw_offset,
            measured_viewport,
            measured_headings_top,
            measured_non_headings,
            viewport_cell,
            headings_top_cell,
            non_headings_cell,
        ) = {
            let map = scroll_map.read(app);
            let scroll_read = &map.entries[&(self.workspace.clone(), self.doc.clone())];
            (
                scroll_read.offset,
                scroll_read.viewport_height.get(),
                scroll_read.headings_top.get(),
                scroll_read.non_headings_height.get(),
                Rc::clone(&scroll_read.viewport_height),
                Rc::clone(&scroll_read.headings_top),
                Rc::clone(&scroll_read.non_headings_height),
            )
        };

        let offset = match (measured_viewport, measured_non_headings) {
            (Some(vp), Some(non_headings)) => {
                raw_offset.min((non_headings + headings_height - vp).max(0.0))
            }
            _ => raw_offset,
        };
        let viewport_height = measured_viewport
            .unwrap_or_else(|| f32::from(window.viewport_size().height).max(800.0));
        let headings_top = measured_headings_top.unwrap_or(0.0);

        let header_state = self.header_state;
        let (preview_open, show_icons, sorting_enabled) = {
            let hs = header_state.read(app);
            (
                hs.preview_settings_open,
                hs.show_icons,
                hs.sorting_enabled(),
            )
        };
        let locale = self.locale;
        let theme = self.theme;
        let empty_outline = Key::ShellSurfaceOutlineEmpty.t(locale);
        let bounds = TriggerBounds::default();
        let focus = header_state.read(app).focus.clone();
        let menu_focus = focus.clone();
        let settings_toggle = header_state.clone();
        let sort_toggle = header_state.clone();
        let sort_shell = self.shell.clone();
        let preview_toggle = header_state.clone();
        let settings_label = Key::DocPageHeaderPreviewSettings.t(locale);
        let mut settings_button = div()
            .id((
                "desktop.inspector.outline.settings",
                usize::from(preview_open),
            ))
            .snapshot(
                ui::snap_id!("desktop.inspector.outline.settings"),
                Some(ui::snap_id!("desktop.inspector")),
            )
            .snapshot_text(settings_label)
            .relative()
            .child(measure_trigger(bounds.clone()))
            .tab_stop(true)
            .cursor_pointer()
            .size(px(24.0))
            .flex()
            .flex_shrink(0.0)
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .bg(if preview_open {
                palette.hover_color
            } else {
                ui::transparent_black()
            })
            .hover(move |s| s.bg(palette.hover_color))
            .child(
                svg()
                    .data(icons::SETTINGS.svg.as_bytes())
                    .size(px(18.0))
                    .text_color(if preview_open {
                        palette.text_primary
                    } else {
                        palette.text_secondary
                    }),
            )
            .on_click(move |_, window, app| {
                settings_toggle.update(app, |s, cx| {
                    s.preview_settings_open = !s.preview_settings_open;
                    if s.preview_settings_open {
                        window.focus(&focus, cx);
                    }
                    cx.notify();
                });
            });
        if !preview_open {
            settings_button = crate::peek_view::anchored_tooltip(
                settings_button,
                settings_label,
                theme,
                ui::snap_id!("desktop.inspector.outline.settings.tooltip"),
                Some(ui::snap_id!("desktop.inspector")),
            );
        }
        let sort_label = Key::DocPageHeaderVisibilityAndSort.t(locale);
        let mut sort_button = div()
            .id(("desktop.inspector.outline.sort", usize::from(preview_open)))
            .snapshot(
                ui::snap_id!("desktop.inspector.outline.sort"),
                Some(ui::snap_id!("desktop.inspector")),
            )
            .snapshot_text(sort_label)
            .tab_stop(true)
            .cursor_pointer()
            .size(px(24.0))
            .flex()
            .flex_shrink(0.0)
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .hover(move |s| s.bg(palette.hover_color))
            .child(
                svg()
                    .data(icons::SORT.svg.as_bytes())
                    .size(px(18.0))
                    .text_color(if sorting_enabled {
                        palette.accent
                    } else {
                        palette.text_secondary
                    }),
            )
            .on_click(move |_, _, app| {
                sort_toggle.update(app, |s, cx| {
                    s.sorting_enabled.set(!s.sorting_enabled());
                    cx.notify();
                });
                if let Some(shell) = sort_shell.upgrade() {
                    shell.update(app, |_, cx| cx.notify());
                }
            });
        if !preview_open {
            sort_button = crate::peek_view::anchored_tooltip(
                sort_button,
                sort_label,
                theme,
                ui::snap_id!("desktop.inspector.outline.sort.tooltip"),
                Some(ui::snap_id!("desktop.inspector")),
            );
        }
        let outline_header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(4.0))
            .w_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(section_title(Key::ShellMenuOutline.t(locale), palette))
                    .child(settings_button),
            )
            .child(sort_button);

        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(HEADING_ROW_GAP))
            .w_full()
            .p(px(16.0))
            .child(outline_header);

        if preview_open {
            let track = if show_icons {
                palette.accent
            } else {
                palette.border_strong
            };
            let switch = div()
                .w(px(30.0))
                .h(px(16.0))
                .rounded(px(8.0))
                .bg(track)
                .p(px(2.0))
                .pl(px(if show_icons { 16.0 } else { 2.0 }))
                .flex()
                .items_center()
                .child(div().size(px(12.0)).rounded(px(6.0)).bg(ui::white()));
            let menu_row = || div().h(px(28.0)).px(px(12.0)).flex().items_center();
            let label = |text: &'static str, color| {
                div()
                    .px(px(4.0))
                    .text_size(px(12.0))
                    .line_height(px(20.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(color)
                    .child(text)
            };
            let show_icons_label = Key::DocPageHeaderShowTypeIcon.t(locale);
            // `OutlineNotePreviewSettingMenu`: a `Settings` caption over the `Show type icon` switch.
            let panel = menu_surface_base("desktop.inspector.outline.settings_menu", theme)
                .shadow(crate::theme_shadow(theme, "--affine-shadow-2"))
                .w(px(220.0))
                .snapshot(
                    ui::snap_id!("desktop.inspector.outline.settings_menu"),
                    Some(ui::snap_id!("desktop.inspector")),
                )
                .p(px(8.0))
                .child(menu_row().child(label(
                    Key::ShellWorkbenchSettings.t(locale),
                    palette.text_secondary,
                )))
                .child(
                    menu_row()
                        .id("desktop.inspector.outline.setting.show_icons")
                        .snapshot(
                            ui::snap_id!("desktop.inspector.outline.setting.show_icons"),
                            Some(ui::snap_id!("desktop.inspector.outline.settings_menu")),
                        )
                        .snapshot_text(show_icons_label)
                        .gap(px(4.0))
                        .justify_between()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(palette.hover_overlay))
                        .child(label(show_icons_label, palette.text_primary))
                        .child(switch)
                        .on_click(move |_, _, app| {
                            preview_toggle.update(app, |s, cx| {
                                s.toggle_show_icons();
                                cx.notify();
                            });
                        }),
                );
            body = body.child(menu_popover(
                bounds,
                OverlayPlacement::End,
                panel,
                menu_focus,
                move |_, app| {
                    header_state.update(app, |state, cx| {
                        state.preview_settings_open = false;
                        cx.notify();
                    })
                },
            ));
        }

        if count == 0 {
            headings_top_cell.set(None);
            non_headings_cell.set(None);
            body = body.child(
                div()
                    .id("desktop.inspector.outline.empty")
                    .snapshot(
                        ui::snap_id!("desktop.inspector.outline.empty"),
                        Some(ui::snap_id!("desktop.inspector")),
                    )
                    .snapshot_text(empty_outline)
                    .text_color(palette.text_muted)
                    .child(empty_outline),
            );
        } else {
            let slice = headings_window(count, offset, viewport_height, headings_top);
            let rendered_range = slice.visible_range.clone();
            let mut items = div().relative().flex().flex_col().w_full();
            if slice.leading_spacer > 0.0 {
                items = items.child(div().h(px(slice.leading_spacer)).flex_shrink(0.0));
            }
            let doc_id: Rc<str> = Rc::from(self.doc.as_str());
            let workspace_id: Rc<str> = Rc::from(self.workspace.as_str());
            for (idx_in_slice, h) in rows[slice.visible_range.clone()].iter().enumerate() {
                let index = slice.visible_range.start + idx_in_slice;
                let shell = self.shell.clone();
                let doc_id = Rc::clone(&doc_id);
                let workspace_id = Rc::clone(&workspace_id);
                let block_id = h.block_id.clone();
                let reorder_target = block_id.clone();
                let reorder_doc = doc_id.clone();
                let reorder_workspace = workspace_id.clone();
                let reorder_shell = shell.clone();
                let indent = (h.level.saturating_sub(1) as f32) * 12.0;
                let mut row = div()
                    .id(ElementId::NamedInteger(
                        SharedString::new_static("inspector-heading"),
                        ui::hash(&block_id),
                    ))
                    .snapshot(
                        ui::snap_id!("desktop.inspector.heading.{block_id}"),
                        Some(ui::snap_id!("desktop.inspector")),
                    )
                    .h(px(HEADING_ROW_HEIGHT))
                    .flex_shrink(0.0)
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .pl(px(indent))
                    .truncate()
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.hover_overlay))
                    .text_size(px(12.5))
                    .font_weight(if h.level == 1 {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(palette.text_primary)
                    .on_click(move |_, _, app| {
                        let Some(shell) = shell.upgrade() else {
                            return;
                        };
                        shell.update(app, |this, cx| {
                            let pane = this.state.split.active();
                            if pane.active_route().doc_id() != Some(doc_id.as_ref())
                                || this.state.store.active_workspace().id != workspace_id.as_ref()
                            {
                                return;
                            }
                            let origin = this
                                .editor_host()
                                .workspace_origins
                                .get(workspace_id.as_ref())
                                .cloned()
                                .unwrap_or_else(playground::default_block_link_origin);
                            this.open_block_link(
                                playground::BlockLink {
                                    origin,
                                    workspace_id: workspace_id.as_ref().to_owned(),
                                    doc_id: doc_id.as_ref().to_owned(),
                                    block_id: block_id.as_ref().to_owned(),
                                },
                                cx,
                            );
                        });
                    })
                    .child(div().flex_1().min_w_0().truncate().child(h.text.clone()))
                    .when(show_icons, |row| {
                        let id = &h.block_id;
                        row.child(type_icon(heading_icon(h.level), palette).snapshot(
                            ui::snap_id!("desktop.inspector.heading.{id}.type_icon"),
                            Some(ui::snap_id!("desktop.inspector")),
                        ))
                    });
                if writable && sorting_enabled {
                    let id = reorder_target.clone();
                    row = reorder.row(row, &id, palette.accent, move |source, after, _, app| {
                        let Some(reorder_shell) = reorder_shell.upgrade() else {
                            return;
                        };
                        let shell = reorder_shell.read(app);
                        let pane = shell.state.split.active();
                        if pane.id != pane_id
                            || pane.active_tab().id != tab_id
                            || pane.active_route().doc_id() != Some(reorder_doc.as_ref())
                            || shell.state.store.active_workspace().id != reorder_workspace.as_ref()
                            || shell.is_pane_readonly(pane_id, tab_id, reorder_doc.as_ref())
                        {
                            return;
                        }
                        if let Some(editor) = shell.editor_host().pane_entity(pane_id)
                            && editor.read(app).active_doc_id() == Some(reorder_doc.as_ref())
                        {
                            editor.update(app, |view, cx| {
                                view.move_outline_heading(source, &reorder_target, after, cx);
                            });
                        }
                    });
                }
                if index + 1 < count {
                    row = row.mb(px(HEADING_ROW_GAP));
                }
                items = items.child(row);
            }
            let trailing_spacer = if slice.visible_range.end < count {
                ((count - slice.visible_range.end) as f32 * HEADING_ROW_STRIDE - HEADING_ROW_GAP)
                    .max(0.0)
            } else {
                0.0
            };
            if trailing_spacer > 0.0 {
                items = items.child(div().h(px(trailing_spacer)).flex_shrink(0.0));
            }

            let scroll_for_top = scroll_map.clone();
            let viewport_cell = Rc::clone(&viewport_cell);
            let headings_top_cell = Rc::clone(&headings_top_cell);
            let measure_top = canvas(
                move |bounds, window, app| {
                    let mask = window.content_mask().bounds;
                    let actual_top = f32::from(bounds.origin.y) - f32::from(mask.origin.y) + offset;
                    let actual_viewport = f32::from(mask.size.height);
                    headings_top_cell.set(Some(actual_top));
                    viewport_cell.set(Some(actual_viewport));
                    let new_range =
                        headings_window(count, offset, actual_viewport, actual_top).visible_range;
                    if new_range != rendered_range {
                        window.defer(app, move |_, app| {
                            scroll_for_top.update(app, |_, cx| cx.notify());
                        });
                    }
                },
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0();
            body = body.child(reorder.container(items.child(measure_top)));
        }

        if sorting_enabled && let Some(shell) = self.shell.upgrade() {
            let shell_read = shell.read(app);
            if let Some(root) = shell_read
                .state
                .store
                .get_doc(&self.doc)
                .and_then(|entry| entry.snapshot().root.as_ref())
            {
                let notes = root
                    .children
                    .iter()
                    .filter_map(|child| match child.content {
                        BlockContent::Note { display_mode, .. } => Some((child, display_mode)),
                        _ => None,
                    });
                let cards = notes
                    .scan(0, |visible, (note, mode)| {
                        let number = (mode != NoteDisplayMode::EdgelessOnly).then(|| {
                            *visible += 1;
                            *visible
                        });
                        let excerpt = note_preview_excerpt(&shell_read.state.store, note, locale);
                        Some(note_card(&note.id, number, mode, excerpt, locale, palette))
                    })
                    .collect::<Vec<_>>();
                if !cards.is_empty() {
                    body = body.child(
                        div()
                            .snapshot(
                                ui::snap_id!("desktop.inspector.outline.notes"),
                                Some(ui::snap_id!("desktop.inspector")),
                            )
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .pt(px(8.0))
                            .border_t_1()
                            .border_color(palette.border)
                            .children(cards),
                    );
                }
            }
        }

        let measured_limit = Rc::new(Cell::new(0.0_f32));
        let wheel_scroll = scroll_map.clone();
        let wheel_limit = Rc::clone(&measured_limit);
        let scroll_for_limit = scroll_map;
        let ws_wheel = self.workspace.clone();
        let doc_wheel = self.doc.clone();
        let ws_limit = self.workspace;
        let doc_limit = self.doc;
        let measure = canvas(
            move |bounds, window, app| {
                let visible_height: f32 = window.content_mask().bounds.size.height.into();
                let content_height: f32 = bounds.size.height.into();
                if count > 0 {
                    non_headings_cell.set(Some((content_height - headings_height).max(0.0)));
                }
                viewport_cell.set(Some(visible_height));
                let limit = (content_height - visible_height).max(0.0);
                measured_limit.set(limit);
                if raw_offset > limit {
                    let ws = ws_limit.clone();
                    let doc = doc_limit.clone();
                    window.defer(app, move |_, app| {
                        scroll_for_limit.update(app, |map, cx| {
                            if let Some(state) = map.entries.get_mut(&(ws, doc))
                                && state.offset > limit
                            {
                                state.offset = limit;
                                cx.notify();
                            }
                        });
                    });
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0();

        div()
            .id(self.scroll_key)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .relative()
            .overflow_hidden()
            .on_scroll(move |event, _, app| {
                wheel_scroll.update(app, |map, cx| {
                    let state = map
                        .entries
                        .entry((ws_wheel.clone(), doc_wheel.clone()))
                        .or_default();
                    let (_, dy) = wheel_delta(event, 0.0);
                    let mut axis = ScrollAxis::new(state.offset, wheel_limit.get());
                    if axis.apply(dy) {
                        state.offset = axis.offset;
                        cx.stop_propagation();
                        cx.notify();
                    }
                });
            })
            .child(
                div()
                    .relative()
                    .top(px(-offset))
                    .flex_shrink(0.0)
                    .w_full()
                    .child(body)
                    .child(measure),
            )
    }
}

/// The `previewIconMap` icon of a heading of `level`.
fn heading_icon(level: u8) -> &'static [u8] {
    match level {
        1 => icons::HEADING_1,
        2 => icons::HEADING_2,
        3 => icons::HEADING_3,
        4 => icons::HEADING_4,
        5 => icons::HEADING_5,
        _ => icons::HEADING_6,
    }
    .svg
    .as_bytes()
}

/// A 16px block type icon in the 22px box of `affine-outline-block-preview`.
fn type_icon(icon: &'static [u8], palette: DesktopPalette) -> ui::Div {
    div()
        .size(px(22.0))
        .p(px(3.0))
        .flex_shrink(0.0)
        .rounded(px(4.0))
        .bg(palette.bg_pill)
        .child(
            svg()
                .data(icon)
                .size(px(16.0))
                .text_color(palette.text_primary),
        )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use ui::{
        AppContext as _, Application, Bounds, HeadlessPlatform, MouseButton, MouseDownEvent,
        MouseMoveEvent, MouseUpEvent, PlatformInput, WindowBounds, WindowOptions, point, px, size,
    };
    use ui_tokens::ThemeMode;

    use crate::{
        DesktopAppState, register_desktop_fonts,
        workbench::{DesktopShellView, DocInspectorTab},
    };

    #[test]
    fn hovering_right_sidebar_frame_and_outline_header_buttons_shows_anchored_tooltips_and_suppresses_when_open()
     {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).unwrap();
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-10");
            state.open_doc_in_active_pane("doc-sync");
            state.inspector_tab = Some(DocInspectorTab::Frame);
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
            .unwrap()
        });
        let headless = platform.windows().into_iter().next().unwrap();
        headless.request_frame();
        platform.run_until_parked();

        let center_of = |target: &str| {
            let bounds = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        window
                            .frame_snapshot()
                            .elements
                            .get(target)
                            .unwrap_or_else(|| panic!("missing snapshot element {target}"))
                            .bounds
                    })
                    .unwrap()
            });
            point(
                px(bounds.x + bounds.width / 2.0),
                px(bounds.y + bounds.height / 2.0),
            )
        };

        let hover = |pos| {
            headless.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: pos,
                ..Default::default()
            }));
            platform.run_until_parked();
            platform.advance_clock(Duration::from_millis(900));
            platform.run_until_parked();
            headless.request_frame();
        };

        let click = |pos| {
            headless.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: pos,
                click_count: 1,
                ..Default::default()
            }));
            headless.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: pos,
                click_count: 1,
                ..Default::default()
            }));
            platform.run_until_parked();
            headless.request_frame();
        };

        let assert_tip = |target_id: &str, tip_id: &str, expected: &str| {
            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        let els = &window.frame_snapshot().elements;
                        let target = els[target_id].bounds;
                        let tip = els
                            .get(tip_id)
                            .unwrap_or_else(|| panic!("expected tooltip {tip_id}"));
                        assert_eq!(tip.text.as_deref(), Some(expected));
                        let tb = tip.bounds;
                        assert!(tb.width > 0.0 && tb.height > 0.0);
                        assert!(tb.x >= -0.5 && tb.right() <= 1280.5);
                        assert!(tb.y >= -0.5 && tb.bottom() <= 800.5);
                        let overlaps = tb.x < target.x + target.width
                            && tb.x + tb.width > target.x
                            && tb.y < target.y + target.height
                            && tb.y + tb.height > target.y;
                        assert!(
                            !overlaps,
                            "{tip_id} {tb:?} must not overlap {target_id} {target:?}"
                        );
                        let gap_below = tb.y - (target.y + target.height);
                        let gap_above = target.y - (tb.y + tb.height);
                        assert!(
                            gap_below >= 4.0 || gap_above >= 4.0,
                            "{tip_id} must sit >= 4px outside {target_id}: tip={tb:?}, target={target:?}"
                        );
                    })
                    .unwrap();
            });
        };

        let assert_no_tip = |tip_id: &str| {
            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        assert!(
                            !window.frame_snapshot().elements.contains_key(tip_id),
                            "tooltip {tip_id} must be suppressed while settings popover is open"
                        );
                    })
                    .unwrap();
            });
        };

        // 1. Frame panel: 100ms in-flight hover click opens popover without stale tooltip;
        //    closing restores hover tooltip.
        let frame_gear = center_of("desktop.inspector.frame.settings");
        headless.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: frame_gear,
            ..Default::default()
        }));
        platform.run_until_parked();
        platform.advance_clock(Duration::from_millis(100));
        platform.run_until_parked();
        click(frame_gear);
        platform.advance_clock(Duration::from_millis(650));
        platform.run_until_parked();
        headless.request_frame();
        assert_no_tip("desktop.inspector.frame.settings.tooltip");
        // Close popover and verify normal hover tooltip works, then re-open and verify suppression.
        click(frame_gear);
        hover(point(px(10.0), px(10.0)));
        hover(frame_gear);
        assert_tip(
            "desktop.inspector.frame.settings",
            "desktop.inspector.frame.settings.tooltip",
            "All Frames Settings",
        );
        click(frame_gear);
        hover(point(px(10.0), px(10.0)));
        hover(frame_gear);
        assert_no_tip("desktop.inspector.frame.settings.tooltip");

        // 2. Outline panel: 100ms in-flight hover click opens Preview Settings without stale
        //    tooltip; closing restores hover tooltip; Visibility and sort always shows tooltip.
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    shell.state.inspector_tab = Some(DocInspectorTab::Outline);
                    cx.notify();
                })
                .unwrap();
        });
        headless.request_frame();
        platform.run_until_parked();

        let outline_gear = center_of("desktop.inspector.outline.settings");
        headless.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: outline_gear,
            ..Default::default()
        }));
        platform.run_until_parked();
        platform.advance_clock(Duration::from_millis(100));
        platform.run_until_parked();
        click(outline_gear);
        platform.advance_clock(Duration::from_millis(650));
        platform.run_until_parked();
        headless.request_frame();
        assert_no_tip("desktop.inspector.outline.settings.tooltip");
        click(outline_gear);
        hover(point(px(10.0), px(10.0)));
        hover(outline_gear);
        assert_tip(
            "desktop.inspector.outline.settings",
            "desktop.inspector.outline.settings.tooltip",
            "Preview Settings",
        );
        click(outline_gear);
        hover(point(px(10.0), px(10.0)));
        hover(outline_gear);
        assert_no_tip("desktop.inspector.outline.settings.tooltip");
        // While Preview Settings popover is open, sibling sort button also suppresses its tooltip.
        let outline_sort = center_of("desktop.inspector.outline.sort");
        hover(outline_sort);
        assert_no_tip("desktop.inspector.outline.sort.tooltip");

        // Close popover -> sort button tooltip renders again.
        click(outline_gear);
        hover(point(px(10.0), px(10.0)));
        hover(outline_sort);
        assert_tip(
            "desktop.inspector.outline.sort",
            "desktop.inspector.outline.sort.tooltip",
            "Visibility and sort",
        );
    }
}
