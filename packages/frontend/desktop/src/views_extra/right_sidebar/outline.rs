use std::{cell::Cell, collections::HashMap, rc::Rc};

use affine_i18n::Key;
use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use blocksuite_playground_doc::read::{BlockContent, BlockNode, NoteDisplayMode};
use ui::{
    App, ElementId, Entity, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    ParentElement, RenderOnce, SharedString, StatefulInteractiveElement, Styled, Window, canvas,
    div, px, svg,
};
use ui_i18n::Locale;
use ui_kit::{VirtualList, VirtualWindow};
use ui_tokens::icons;

use super::{ReorderList, section_title};
use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::OutlineHeading,
    motion::anchored_overlay::{OverlayPlacement, TriggerBounds},
    sidebar::popover::{measure_trigger, menu_popover},
    workbench::DesktopShellView,
    workbench::page_footer::expand_rich_text_plain,
};

const HEADING_ROW_HEIGHT: f32 = 28.0;
const HEADING_ROW_GAP: f32 = 10.0;
const HEADING_ROW_STRIDE: f32 = HEADING_ROW_HEIGHT + HEADING_ROW_GAP;
const HEADINGS_OVERSCAN: f32 = 360.0;

#[derive(Clone)]
struct CachedHeading {
    block_id: SharedString,
    level: u8,
    text: SharedString,
}

#[derive(Default)]
struct OutlineCache {
    workspace: String,
    doc: String,
    rev: Option<u64>,
    headings: Rc<[OutlineHeading]>,
    rows: Rc<[CachedHeading]>,
}

#[derive(Default)]
struct OutlineScrollState {
    offset: f32,
    viewport_height: Rc<Cell<Option<f32>>>,
    headings_top: Rc<Cell<Option<f32>>>,
    non_headings_height: Rc<Cell<Option<f32>>>,
}

struct OutlineHeaderState {
    preview_settings_open: bool,
    focus: FocusHandle,
    enable_card_preview: bool,
    sorting_enabled: bool,
}

#[derive(Default)]
struct OutlineScrollMap {
    entries: HashMap<(String, String), OutlineScrollState>,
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
    pub(super) shell: Entity<DesktopShellView>,
    pub(super) doc: String,
    pub(super) workspace: String,
    pub(super) scroll_key: ElementId,
    pub(super) palette: DesktopPalette,
}

impl RenderOnce for OutlinePanel {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let palette = self.palette;
        let cache = window.use_keyed_state(
            ElementId::NamedInteger(
                SharedString::new_static("inspector-outline-cache"),
                ui::hash(&(&self.workspace, &self.doc)),
            ),
            app,
            |_, _| OutlineCache::default(),
        );
        let scroll_map = window.use_keyed_state(
            SharedString::new_static("inspector-outline-scroll-map"),
            app,
            |_, _| OutlineScrollMap::default(),
        );
        let doc_rev = self
            .shell
            .read(app)
            .state
            .store
            .get_doc(&self.doc)
            .map(|entry| entry.revision);
        let rows = {
            let cached = cache.read(app);
            if doc_rev.is_some()
                && cached.workspace == self.workspace
                && cached.doc == self.doc
                && cached.rev == doc_rev
            {
                Rc::clone(&cached.rows)
            } else {
                let shell = &self.shell;
                let doc = &self.doc;
                cache.update(app, |cache, cx| {
                    let store = &shell.read(cx).state.store;
                    if store.sync_outline_headings(
                        doc,
                        &mut cache.workspace,
                        &mut cache.doc,
                        &mut cache.rev,
                        &mut cache.headings,
                    ) {
                        cache.rows = cache
                            .headings
                            .iter()
                            .map(|h| CachedHeading {
                                block_id: SharedString::new(&h.block_id),
                                level: h.level,
                                text: SharedString::new(&h.text),
                            })
                            .collect::<Vec<_>>()
                            .into();
                    }
                    Rc::clone(&cache.rows)
                })
            }
        };

        let pane = self.shell.read(app).state.split.active();
        let pane_id = pane.id;
        let tab_id = pane.active_tab().id;
        let editor = self.shell.read(app).editor_host().pane_entity(pane_id);
        let writable = editor.as_ref().is_some_and(|editor| {
            let view = editor.read(app);
            view.active_doc_id() == Some(self.doc.as_str())
                && view.mode() == playground::PlaygroundMode::Page
                && !view.page_readonly()
        }) && !self.shell.read(app).state.store.is_readonly_sqlite();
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

        let header_state = window.use_keyed_state(
            SharedString::new_static("inspector-outline-header-state"),
            app,
            |_, cx| OutlineHeaderState {
                preview_settings_open: false,
                focus: cx.focus_handle(),
                enable_card_preview: false,
                sorting_enabled: false,
            },
        );
        let (preview_open, card_preview, sorting_enabled) = {
            let hs = header_state.read(app);
            (
                hs.preview_settings_open,
                hs.enable_card_preview,
                hs.sorting_enabled,
            )
        };
        let shell = self.shell.read(app);
        let language = &shell.state.display_language;
        let empty_outline = Key::ShellSurfaceOutlineEmpty.t(Locale::parse(language));
        let theme = shell.state.theme;
        let locale = Locale::parse(language);
        let bounds = TriggerBounds::default();
        let focus = header_state.read(app).focus.clone();
        let menu_focus = focus.clone();
        let settings_toggle = header_state.clone();
        let sort_toggle = header_state.clone();
        let preview_toggle = header_state.clone();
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
                    .child(
                        div()
                            .id("desktop.inspector.outline.settings")
                            .snapshot(
                                ui::snap_id!("desktop.inspector.outline.settings"),
                                Some("desktop.inspector"),
                            )
                            .snapshot_text(Key::DocPageHeaderPreviewSettings.t(locale))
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
                            }),
                    ),
            )
            .child(
                div()
                    .id("desktop.inspector.outline.sort")
                    .snapshot(
                        ui::snap_id!("desktop.inspector.outline.sort"),
                        Some("desktop.inspector"),
                    )
                    .snapshot_text(Key::DocPageHeaderVisibilityAndSort.t(locale))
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
                            .data(icons::VIEW_LAYERS.svg.as_bytes())
                            .size(px(18.0))
                            .text_color(if sorting_enabled {
                                palette.accent
                            } else {
                                palette.text_secondary
                            }),
                    )
                    .on_click(move |_, _, app| {
                        sort_toggle.update(app, |s, cx| {
                            s.sorting_enabled = !s.sorting_enabled;
                            cx.notify();
                        });
                    }),
            );

        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(HEADING_ROW_GAP))
            .w_full()
            .p(px(16.0))
            .child(outline_header);

        if preview_open {
            let preview_bg = if card_preview {
                palette.accent
            } else {
                palette.border_strong
            };
            let switch = div()
                .w(px(30.0))
                .h(px(16.0))
                .rounded(px(8.0))
                .bg(preview_bg)
                .p(px(2.0))
                .pl(px(if card_preview { 16.0 } else { 2.0 }))
                .flex()
                .items_center();
            let panel = div()
                .id("desktop.inspector.outline.settings_menu")
                .w(px(220.0))
                .snapshot(
                    ui::snap_id!("desktop.inspector.outline.settings_menu"),
                    Some("desktop.inspector"),
                )
                .p(px(8.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(palette.border)
                .bg(palette.bg_elevated)
                .shadow(crate::theme_shadow(theme, "--affine-menu-shadow"))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .cursor_pointer()
                .hover(move |s| s.bg(palette.hover_overlay))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_primary)
                        .child(Key::DocPageHeaderCardPreview.t(locale)),
                )
                .child(switch.child(div().size(px(12.0)).rounded(px(6.0)).bg(ui::white())))
                .on_click(move |_, _, app| {
                    preview_toggle.update(app, |s, cx| {
                        s.enable_card_preview = !s.enable_card_preview;
                        cx.notify();
                    });
                });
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
                        Some("desktop.inspector"),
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
                        Some("desktop.inspector"),
                    )
                    .h(px(HEADING_ROW_HEIGHT))
                    .flex_shrink(0.0)
                    .flex()
                    .items_center()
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
                    .child(h.text.clone());
                if writable && sorting_enabled {
                    let id = reorder_target.clone();
                    row = reorder.row(row, &id, palette.accent, move |source, after, _, app| {
                        let shell = reorder_shell.read(app);
                        let pane = shell.state.split.active();
                        if pane.id != pane_id
                            || pane.active_tab().id != tab_id
                            || pane.active_route().doc_id() != Some(reorder_doc.as_ref())
                            || shell.state.store.active_workspace().id != reorder_workspace.as_ref()
                            || shell.state.store.is_readonly_sqlite()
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

        if card_preview || sorting_enabled {
            let shell_read = self.shell.read(app);
            let untitled = Key::DocPageHeaderUntitled.t(shell_read.state.locale());
            if let Some(entry) = shell_read.state.store.get_doc(&self.doc)
                && let Some(root) = entry.snapshot.root.as_ref()
            {
                let mut note_cards = Vec::new();
                for child in &root.children {
                    if let BlockContent::Note {
                        display_mode,
                        hidden,
                        ..
                    } = child.content
                    {
                        let edgeless_only = display_mode == NoteDisplayMode::EdgelessOnly;
                        if !sorting_enabled && edgeless_only {
                            continue;
                        }
                        let preview_text =
                            note_preview_excerpt(&shell_read.state.store, child, untitled);
                        note_cards.push((child.id.clone(), edgeless_only, hidden, preview_text));
                    }
                }
                if !note_cards.is_empty() {
                    let mut notes_box = div()
                        .snapshot(
                            ui::snap_id!("desktop.inspector.outline.notes"),
                            Some("desktop.inspector"),
                        )
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .pt(px(8.0))
                        .border_t_1()
                        .border_color(palette.border);
                    for (note_id, edgeless_only, hidden, excerpt) in note_cards {
                        let title_label = if edgeless_only {
                            "Edgeless Note"
                        } else {
                            "Page Note"
                        };
                        let mut card = div()
                            .id(ElementId::NamedInteger(
                                SharedString::new_static("inspector-outline-note"),
                                ui::hash(&note_id),
                            ))
                            .snapshot(
                                ui::snap_id!("desktop.inspector.outline.note.{note_id}"),
                                Some("desktop.inspector"),
                            )
                            .snapshot_text(excerpt.clone())
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .p(px(8.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(palette.border)
                            .bg(palette.bg_surface)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(4.0))
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text_muted)
                                    .child(title_label)
                                    .children((edgeless_only || hidden).then(|| {
                                        div()
                                            .px(px(5.0))
                                            .rounded(px(4.0))
                                            .bg(palette.bg_pill)
                                            .child(if hidden { "Hidden" } else { "Edgeless" })
                                    })),
                            );
                        if card_preview && !excerpt.is_empty() {
                            card = card.child(
                                div()
                                    .snapshot(
                                        ui::snap_id!("desktop.inspector.outline.card.{note_id}"),
                                        Some("desktop.inspector"),
                                    )
                                    .snapshot_text(excerpt.clone())
                                    .text_size(px(12.0))
                                    .text_color(palette.text_secondary)
                                    .truncate()
                                    .child(excerpt),
                            );
                        }
                        notes_box = notes_box.child(card);
                    }
                    body = body.child(notes_box);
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

fn note_preview_excerpt(
    store: &crate::doc_store::DesktopDocStore,
    note: &BlockNode,
    untitled: &str,
) -> String {
    for child in &note.children {
        let text = match &child.content {
            BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                expand_rich_text_plain(store, text, untitled)
            }
            BlockContent::Code { text, .. } => text.lines().next().unwrap_or_default().to_owned(),
            BlockContent::Database(db) => expand_rich_text_plain(store, &db.title, untitled),
            _ => String::new(),
        };
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            return trimmed.chars().take(120).collect();
        }
    }
    String::new()
}
