//! Edgeless `EdgelessNoteHeader`, Active Note `20px` halo shadow, bottom `MoreIndicator`
//! fold/unfold control, and canvas `EmbedSyncedDoc` card top header bar.

mod paint;

use blocksuite_editor::i18n::Key;
use std::rc::Rc;
use ui::{
    AnyElement, Bounds, ClipboardItem, Context, FontWeight, MouseButton, SharedString, Window, div,
    point, prelude::*, px, size,
};

use crate::{
    DocPanelTab, PlaygroundTheme, PlaygroundView,
    edgeless::{
        self, EDGELESS_VIEWPORT_ID, EMBED_SYNCED_HEADER_HEIGHT, NOTE_CARD_PADDING, SpatialItemKind,
        WorldRect,
    },
    theme::{Palette, icons},
};

use paint::{
    ActiveNoteFrameStyle, HeaderHover, NoteScreenGeometry, chevron_canvas, header_control,
    header_element_id, header_icon_button, header_title, icon_canvas, inline_header_row,
    note_resolved_fill, paint_active_note_frame, paint_note_collapse_fade,
};

const MORE_BTN_SIZE: f32 = 28.0;

fn page_note_action_capacity(width: f32, folded: bool, can_fold: bool) -> usize {
    // Outer padding and title margins use 32 px. Each control has a 4 px gap.
    let control_width = page_note_control_width(width);
    let title_space = if folded { 16.0 } else { 0.0 };
    let controls = ((width - 32.0 - title_space) / (control_width + 4.0)).floor() as usize;
    controls.saturating_sub(usize::from(can_fold))
}

fn page_note_control_width(width: f32) -> f32 {
    if width < 176.0 { 28.0 } else { 32.0 }
}

impl PlaygroundView {
    /// BlockSuite `0.27.5` Active Note expanded outer frame padding (`20px` unscaled world units).
    pub(crate) const ACTIVE_NOTE_EXTRA_PADDING: f32 =
        edgeless::EdgelessCanvasState::ACTIVE_NOTE_EXTRA_PADDING;

    /// Route header Info actions to the host, using the target document ID.
    pub fn set_on_open_doc_info(&mut self, callback: Box<dyn FnMut(&str)>) {
        self.on_open_doc_info = Some(callback);
    }

    fn open_header_doc_info(&mut self, doc_id: &str, cx: &mut Context<Self>) {
        if let Some(callback) = self.on_open_doc_info.as_mut() {
            callback(doc_id);
        } else {
            self.set_doc_panel_tab(Some(DocPanelTab::Info), cx);
        }
    }

    fn copy_header_link(
        &mut self,
        doc_id: &str,
        mode: Option<&str>,
        blocks: &[&str],
        cx: &mut Context<Self>,
    ) {
        let url = self.workspace_link_url(doc_id, mode, blocks, &[] as &[&str]);
        cx.write_to_clipboard(ClipboardItem::new_string(url));
        self.show_timed_context_toast(Key::EditorCommonCopiedLinkToClipboard.t(self.locale), cx);
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn build_more_indicator(
        &self,
        note_id: &str,
        id_hash: u64,
        geom: NoteScreenGeometry,
        hover: Option<&Rc<HeaderHover>>,
        collapsed: bool,
        palette: &Palette,
        vp: (f32, f32),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let bx = (geom.sx + (geom.sw - MORE_BTN_SIZE) * 0.5).round();
        let by = (geom.sy + geom.sh - MORE_BTN_SIZE - 4.0).round();
        let fully_visible =
            bx >= 0.0 && by >= 0.0 && bx + MORE_BTN_SIZE <= vp.0 && by + MORE_BTN_SIZE <= vp.1;
        let note_id_owned = note_id.to_string();
        let shadows = palette.theme.shadows("--affine-toolbar-shadow");
        let listener = cx.listener(move |this, event: &ui::MouseDownEvent, window, cx| {
            if !geom.accepts_press(this, event.position) {
                return;
            }
            cx.stop_propagation();
            this.toggle_note_more_collapse(&note_id_owned, Some(window), cx);
        });
        let mut pill = div()
            .id(header_element_id("note-more", id_hash))
            .absolute()
            .left(px(bx))
            .top(px(by))
            .w(px(MORE_BTN_SIZE))
            .h(px(MORE_BTN_SIZE));
        pill = pill
            .rounded(px(MORE_BTN_SIZE * 0.5))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.border)
            .flex()
            .items_center()
            .justify_center();
        pill = pill
            .child(chevron_canvas(collapsed, 16.0, palette.icon))
            .on_mouse_down(MouseButton::Left, listener);
        if !shadows.is_empty() {
            pill = pill.shadow(shadows.into());
        }
        if fully_visible {
            pill = pill.snapshot(
                ui::snap_id!("edgeless.note.{note_id}.more_indicator"),
                Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
            );
        }
        header_control(pill, geom, hover, palette, None)
    }

    pub fn set_edgeless_inside_peek(&mut self, inside_peek: bool) {
        self.edgeless_runtime.inside_peek = inside_peek;
    }

    #[allow(clippy::too_many_arguments)]
    fn build_page_note_header(
        &self,
        note_id: &str,
        id_hash: u64,
        geom: NoteScreenGeometry,
        hover: Option<&Rc<HeaderHover>>,
        folded: bool,
        can_fold: bool,
        active: bool,
        doc_title: &str,
        palette: &Palette,
        vp: (f32, f32),
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let extra = if active {
            Self::ACTIVE_NOTE_EXTRA_PADDING * geom.scale * geom.zoom
        } else {
            0.0
        };
        let (x, y, width, height) = Self::compute_page_note_header_bounds(
            (
                geom.sx - extra,
                geom.sy - extra,
                geom.sw + 2.0 * extra,
                geom.sh,
            ),
            geom.scale,
            geom.zoom,
        )?;
        let visible = x >= 0.0 && y >= 0.0 && x + width <= vp.0 && y + height <= vp.1;
        let unit = height / Self::PAGE_NOTE_HEADER_HEIGHT;
        let color = palette
            .theme
            .css_var("--affine-v2-icon-transparentBlack")
            .unwrap_or(palette.icon);
        let control_width = page_note_control_width(width / unit) * unit;
        let locale = self.locale;
        let mut buttons = Vec::new();
        let mut button =
            |name: &'static str,
             icon: &'static str,
             label: &'static str,
             action: fn(&mut Self, &str, &mut ui::Window, &mut Context<Self>)| {
                let target = note_id.to_owned();
                let mut element = header_icon_button(
                    header_element_id(name, id_hash),
                    geom,
                    (icon, color),
                    unit,
                    move |view, window, cx| action(view, &target, window, cx),
                    cx,
                )
                .w(px(control_width));
                if visible {
                    element = element.snapshot(
                        ui::snap_id!("edgeless.note.{note_id}.header.{name}"),
                        Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
                    );
                }
                header_control(element, geom, hover, palette, Some(label))
            };
        let toggle = can_fold.then(|| {
            button(
                "toggle",
                if folded {
                    icons::TOGGLE_RIGHT.name
                } else {
                    icons::TOGGLE_DOWN.name
                },
                Key::EditorNoteHeaderFold.t(locale),
                |view, note, window, cx| {
                    view.toggle_note_header_collapse(note, Some(window), cx);
                },
            )
        });
        let actions = page_note_action_capacity(width / unit, folded, can_fold);
        let info_available = !self.edgeless_runtime.inside_peek;
        if actions >= 1 {
            buttons.push(button(
                "view_in_page",
                icons::EXPAND_FULL.name,
                Key::EditorNoteHeaderOpenInPage.t(locale),
                |view, note, window, cx| {
                    view.open_note_in_page(note, window, cx);
                },
            ));
            if actions >= 2 && info_available {
                buttons.push(button(
                    "info",
                    icons::INFORMATION.name,
                    Key::EditorNoteHeaderViewInfo.t(locale),
                    |view, _, _, cx| {
                        if let Some(doc) = view.active_doc_id().map(str::to_owned) {
                            view.open_header_doc_info(&doc, cx);
                        }
                    },
                ));
            }
        }
        if actions >= 3 || (actions >= 2 && !info_available) {
            buttons.push(button(
                "link",
                icons::LINK.name,
                Key::EditorNoteHeaderCopyLink.t(locale),
                |view, note, _, cx| {
                    if let Some(doc) = view.active_doc_id().map(str::to_owned) {
                        view.copy_header_link(&doc, Some("edgeless"), &[note], cx);
                    }
                },
            ));
        }

        let title = folded.then(|| header_title(doc_title, locale));
        let label = div()
            .flex_1()
            .min_w(px(0.0))
            .px(px(4.0 * unit))
            .mr(px(8.0 * unit))
            .text_size(px(16.0 * unit))
            .line_height(px(30.0 * unit))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(palette.text_primary)
            .truncate()
            .children(title.map(SharedString::from));
        let mut bar = inline_header_row(
            header_element_id("note-hdr-bar", id_hash),
            (x, y, width, height),
            unit,
        )
        .when(active, |bar| {
            bar.on_mouse_down(MouseButton::Left, geom.block_press(cx))
        })
        .children(toggle)
        .child(label)
        .children(buttons);
        if visible {
            bar = bar.snapshot(
                ui::snap_id!("edgeless.note.{note_id}.header"),
                Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
            );
            if let Some(title) = title {
                bar = bar.snapshot_text(title);
            }
        }
        Some(bar.into_any_element())
    }

    #[allow(clippy::too_many_arguments)]
    fn build_embed_synced_header(
        &self,
        block_id: &str,
        id_hash: u64,
        page_id: &str,
        geom: NoteScreenGeometry,
        hover: Option<&Rc<HeaderHover>>,
        folded: bool,
        can_fold: bool,
        palette: &Palette,
        vp: (f32, f32),
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let unit = geom.scale * geom.zoom;
        let width = geom.sw;
        let height = (EMBED_SYNCED_HEADER_HEIGHT * unit).min(geom.sh);
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        let visible =
            geom.sx >= 0.0 && geom.sy >= 0.0 && geom.sx + width <= vp.0 && geom.sy + height <= vp.1;
        let title = self.resolve_embed_doc_title(page_id);
        let title = header_title(&title, self.locale);
        let color = palette
            .theme
            .css_var("--affine-v2-icon-transparentBlack")
            .unwrap_or(palette.icon);
        let secondary_text = palette
            .theme
            .css_var("--affine-v2-text-secondary")
            .unwrap_or(palette.text_secondary);
        let control_width = page_note_control_width(width / unit) * unit;
        let mut button =
            |name: &'static str,
             icon: &'static str,
             target: &str,
             action: fn(&mut Self, &str, &mut Window, &mut Context<Self>)| {
                let target = target.to_owned();
                let mut element = header_icon_button(
                    header_element_id(name, id_hash),
                    geom,
                    (icon, color),
                    unit,
                    move |view, window, cx| action(view, &target, window, cx),
                    cx,
                )
                .w(px(control_width));
                if visible {
                    element = element.snapshot(
                        ui::snap_id!("edgeless.block.{block_id}.header.{name}"),
                        Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
                    );
                }
                element
            };
        let toggle = can_fold.then(|| {
            let icon = if folded {
                icons::TOGGLE_RIGHT
            } else {
                icons::TOGGLE_DOWN
            };
            button("toggle", icon.name, block_id, |view, id, _, cx| {
                view.toggle_embed_synced_doc_fold(id, cx);
            })
        });
        let actions = page_note_action_capacity(width / unit, true, can_fold);
        let open = (actions >= 1).then(|| {
            let mut open = button(
                "open",
                icons::EXPAND_FULL.name,
                page_id,
                |view, doc, window, cx| {
                    view.open_embed_header_doc(doc, Some(window), cx);
                },
            );
            if width / unit >= 260.0 {
                open = open.w(px(68.0 * unit)).gap(px(4.0 * unit)).child(
                    div()
                        .text_size(px(15.0 * unit))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(secondary_text)
                        .child(Key::EditorCommonOpen.t(self.locale)),
                );
            }
            open
        });
        let info_available = !self.edgeless_runtime.inside_peek && self.on_open_doc_info.is_some();
        let info = (actions >= 2 && info_available).then(|| {
            button(
                "info",
                icons::INFORMATION.name,
                page_id,
                |view, doc, _, cx| {
                    view.open_header_doc_info(doc, cx);
                },
            )
        });
        let link = (actions >= 3 || (actions >= 2 && !info_available)).then(|| {
            button("link", icons::LINK.name, page_id, |view, doc, _, cx| {
                view.copy_header_link(doc, None, &[], cx);
            })
        });
        let label = div()
            .flex_1()
            .min_w(px(0.0))
            .px(px(4.0 * unit))
            .mr(px(8.0 * unit))
            .flex()
            .items_center()
            .gap(px(4.0 * unit))
            .overflow_hidden()
            .child(icon_canvas(
                icons::LINKED_PAGE.name,
                24.0 * unit,
                palette.icon,
            ))
            .child(
                div()
                    .min_w(px(0.0))
                    .text_size(px(15.0 * unit))
                    .line_height(px(24.0 * unit))
                    .font_weight(if folded {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if folded {
                        palette.text_primary
                    } else {
                        secondary_text
                    })
                    .truncate()
                    .child(SharedString::from(title)),
            );
        let mut bar = inline_header_row(
            header_element_id("embed-hdr-bar", id_hash),
            (geom.sx, geom.sy, width, height),
            unit,
        )
        .children(toggle.map(|button| header_control(button, geom, hover, palette, None)))
        .child(label)
        .children(
            [open, info, link]
                .into_iter()
                .flatten()
                .map(|button| header_control(button, geom, hover, palette, None)),
        );
        if visible {
            bar = bar
                .snapshot(
                    ui::snap_id!("edgeless.block.{block_id}.header"),
                    Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
                )
                .snapshot_text(title);
        }
        Some(bar.into_any_element())
    }

    pub(super) fn render_edgeless_note_headers(
        &mut self,
        palette: &Palette,
        viewport_width: f32,
        viewport_height: f32,
        cx: &mut Context<Self>,
    ) -> Vec<(String, AnyElement)> {
        let Some(snap) = self.snapshot.as_ref() else {
            return Vec::new();
        };
        let page_id = self.page_id.as_deref().unwrap_or_default();
        self.edgeless
            .note_headers
            .sync(self.doc_epoch, page_id, self.doc_rev, snap);
        let this = &*self;
        let index = &this.edgeless.note_headers;
        let Some(root) = snap.root.as_ref().filter(|_| !index.is_empty()) else {
            return Vec::new();
        };
        let page_note = index.first_page_note().and_then(|i| root.children.get(i));
        let doc_title = snap.title();
        let active_edit_id = this
            .edgeless
            .authoring
            .editing_spatial_block()
            .and_then(|(id, is_note)| is_note.then_some(id));
        let zoom = this.edgeless.camera.zoom.max(0.05);
        let vis = this
            .edgeless
            .camera
            .visible_world_bounds(size(px(viewport_width), px(viewport_height)));
        let margin = 80.0 / zoom;
        let cull = WorldRect::new(
            vis.x - margin,
            vis.y - margin,
            vis.w + margin * 2.0,
            vis.h + margin * 2.0,
        );
        let readonly = this.is_edgeless_write_readonly();
        let dark = this.theme == PlaygroundTheme::Dark;

        let mut headers = Vec::new();
        let authoring = &this.edgeless.authoring;
        let hover = authoring.gesture.is_none().then(|| {
            Rc::new(HeaderHover::new(
                cx.weak_entity(),
                Bounds::new(
                    this.canvas_origin(),
                    size(px(viewport_width), px(viewport_height)),
                ),
            ))
        });
        for (slot, item) in authoring.painted_items.iter().enumerate() {
            if !item.rect.intersects(cull) {
                continue;
            }
            let mut elements = Vec::new();
            match item.kind {
                SpatialItemKind::Note => {
                    let Some(entry) = index.note(&item.id) else {
                        continue;
                    };
                    let Some(node) = root.children.get(entry.child_index) else {
                        continue;
                    };
                    let geom =
                        this.note_screen_geometry(slot, item, edgeless::note_border_radius(node));
                    let note_bg = note_resolved_fill(node, this.theme, palette);
                    let is_active = active_edit_id == Some(item.id.as_str());
                    let collapse = edgeless::note_collapse(node);
                    let collapsed_h = edgeless::note_collapsed_height(node);
                    let can_fold = !readonly && !item.locked;
                    let has_header = page_note.is_some_and(|note| note.id == item.id);
                    let folded_only = has_header && Self::note_is_title_only(collapse, collapsed_h);
                    let layout_content_h = this
                        .edgeless
                        .cached_note_layout(&item.id)
                        .map(|l| l.height + 2.0 * NOTE_CARD_PADDING)
                        .unwrap_or(0.0);

                    if is_active {
                        let extra = Self::ACTIVE_NOTE_EXTRA_PADDING * geom.scale * geom.zoom;
                        let card_inset = if has_header { extra } else { 0.0 };
                        elements.push(paint_active_note_frame(ActiveNoteFrameStyle {
                            bounds: Bounds::new(
                                point(px(geom.sx - card_inset), px(geom.sy - card_inset)),
                                size(
                                    px((geom.sw + 2.0 * card_inset).max(1.0)),
                                    px((geom.sh + 2.0 * card_inset).max(1.0)),
                                ),
                            ),
                            card_r: geom.radius * geom.scale * geom.zoom,
                            extra,
                            dark,
                        }));
                    }
                    let show_fade =
                        !folded_only && collapse && layout_content_h > geom.world_h + 2.0;
                    if show_fade && geom.sh >= 48.0 && geom.sw >= 60.0 {
                        elements.push(paint_note_collapse_fade(geom, note_bg));
                    }
                    if can_fold
                        && !has_header
                        && collapsed_h.is_some_and(|h| h != f64::from(layout_content_h))
                        && geom.sh >= 36.0
                        && geom.sw >= 64.0
                    {
                        elements.push(this.build_more_indicator(
                            &item.id,
                            entry.id_hash,
                            geom,
                            hover.as_ref(),
                            if collapse {
                                layout_content_h >= geom.world_h
                            } else {
                                collapsed_h.is_some_and(|h| h >= f64::from(geom.world_h))
                            },
                            palette,
                            (viewport_width, viewport_height),
                            cx,
                        ));
                    }
                    if has_header
                        && !folded_only
                        && let Some(layout) = this.edgeless.cached_note_layout(&item.id)
                        && let Some(title) =
                            layout.blocks.first().filter(|block| block.is_title_block)
                    {
                        let unit = geom.scale * geom.zoom;
                        let bounds = title.rect();
                        let x = geom.sx + (NOTE_CARD_PADDING + bounds.x) * unit;
                        let y = geom.sy + (NOTE_CARD_PADDING + bounds.y) * unit;
                        let w = bounds.w * unit;
                        let h = bounds.h * unit;
                        if x >= 0.0
                            && y >= 0.0
                            && x + w <= viewport_width
                            && y + h <= viewport_height
                            && y + h <= geom.sy + geom.sh - NOTE_CARD_PADDING * unit
                        {
                            elements.push(
                                div()
                                    .absolute()
                                    .left(px(x))
                                    .top(px(y))
                                    .w(px(w))
                                    .h(px(h))
                                    .snapshot(
                                        ui::snap_id!("edgeless.note.{}.document_title", item.id),
                                        Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
                                    )
                                    .snapshot_text(title.body.plain.as_str())
                                    .into_any_element(),
                            );
                        }
                    }
                    if has_header
                        && let Some(hdr) = this.build_page_note_header(
                            &item.id,
                            entry.id_hash,
                            geom,
                            hover.as_ref(),
                            folded_only,
                            can_fold,
                            is_active,
                            doc_title,
                            palette,
                            (viewport_width, viewport_height),
                            cx,
                        )
                    {
                        elements.push(hdr);
                    }
                }
                SpatialItemKind::SurfaceBlock => {
                    let Some(embed) = index.surface_embed(&item.id) else {
                        continue;
                    };
                    let geom = this.note_screen_geometry(slot, item, 8.0);
                    if let Some(hdr) = this.build_embed_synced_header(
                        &item.id,
                        embed.id_hash,
                        &embed.target_page_id,
                        geom,
                        hover.as_ref(),
                        if matches!(
                            this.edgeless.authoring.gesture,
                            Some(edgeless::EdgelessGesture::ResizeSelection { ref initial, .. })
                                if initial.iter().any(|initial| initial.id == item.id)
                        ) {
                            geom.world_h <= EMBED_SYNCED_HEADER_HEIGHT
                        } else {
                            embed.folded
                        },
                        !readonly && !item.locked,
                        palette,
                        (viewport_width, viewport_height),
                        cx,
                    ) {
                        elements.push(hdr);
                    }
                }
                _ => {}
            }
            if !elements.is_empty() {
                let layer = div().relative().size_full().children(elements);
                headers.push((item.id.clone(), layer.into_any_element()));
            }
        }
        headers
    }
}

#[cfg(test)]
mod tests {
    use super::page_note_action_capacity;

    #[test]
    fn note_header_hover_notifies_only_when_crossing_cover_without_a_gesture() {
        use crate::{
            PlaygroundOptions, PlaygroundView,
            edgeless::{EdgelessGesture, SpatialItemInfo, SpatialItemKind, WorldRect},
        };
        use std::{cell::Cell, rc::Rc};
        use ui::{AppContext, WindowOptions};

        let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| PlaygroundView::with_options(PlaygroundOptions::default(), cx))
                })
            })
            .unwrap();
        let notifications = Rc::new(Cell::new(0));
        let _observer = app.update(|cx| {
            let counter = Rc::clone(&notifications);
            let entity = win.entity(cx).unwrap();
            cx.observe(&entity, move |_, _| counter.set(counter.get() + 1))
        });
        let note = SpatialItemInfo {
            id: "note".into(),
            kind: SpatialItemKind::Note,
            shape_type: None,
            surface_id: None,
            rect: WorldRect::new(0., 0., 200., 100.),
            rotate_deg: 0.,
            index: "a0".into(),
            scale: 1.,
            stroke_width: 0.,
            polyline: Vec::new(),
            frame_children: Vec::new(),
            group_children: Vec::new(),
            parent_group_id: None,
            title_pill_rect: None,
            locked: false,
            in_mindmap: false,
            is_mindmap_container: false,
        };
        let front = SpatialItemInfo {
            id: "front".into(),
            kind: SpatialItemKind::SurfaceBlock,
            rect: WorldRect::new(100., 0., 200., 100.),
            index: "a1".into(),
            ..note.clone()
        };
        for (had_cursor, x, dragging, expected) in [
            (true, 96., false, 0),
            (false, 104., false, 0),
            (true, 104., false, 1),
            (false, 96., false, 1),
            (false, 96., true, 0),
            (false, 84., false, 0),
        ] {
            let before = notifications.get();
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    view.edgeless.authoring.painted_items =
                        vec![note.clone(), front.clone()].into();
                    view.edgeless.authoring.gesture =
                        dragging.then_some(EdgelessGesture::Marquee {
                            start_world: (0., 0.),
                            current_world: (0., 0.),
                        });
                    let geom = view.note_screen_geometry(0, &note, 8.);
                    let position = view
                        .edgeless
                        .camera
                        .world_to_screen(ui::point(ui::px(x), ui::px(20.)), view.canvas_origin());
                    let corner = view
                        .edgeless
                        .camera
                        .world_to_screen(ui::point(ui::px(90.), ui::px(10.)), view.canvas_origin());
                    let visible = ui::Bounds::new(corner, ui::size(ui::px(20.), ui::px(32.)));
                    geom.sync_hover(view, position, visible, had_cursor, cx);
                })
            })
            .unwrap();
            assert_eq!(
                notifications.get() - before,
                expected,
                "{had_cursor}, {x}, {dragging}"
            );
        }
    }

    #[test]
    fn page_note_header_reserves_space_for_title_and_retains_core_actions() {
        for (width, folded, can_fold, expected) in [
            (80.0, true, true, 0),
            (120.0, true, true, 1),
            (160.0, false, true, 3),
            (160.0, true, true, 2),
            (160.0, true, false, 3),
            (192.0, true, true, 3),
        ] {
            assert_eq!(page_note_action_capacity(width, folded, can_fold), expected);
        }
    }
}
