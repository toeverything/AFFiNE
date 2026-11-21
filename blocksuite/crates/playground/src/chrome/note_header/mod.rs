//! Edgeless `EdgelessNoteHeader`, Active Note `20px` halo shadow, bottom `MoreIndicator`
//! fold/unfold control, and canvas `EmbedSyncedDoc` card top header bar.

mod paint;

use ui::{AnyElement, Bounds, Context, FontWeight, MouseButton, div, point, prelude::*, px, size};

use crate::{
    DocPanelTab, PlaygroundTheme, PlaygroundView,
    edgeless::{self, EDGELESS_VIEWPORT_ID, NOTE_CARD_PADDING, SpatialItemKind, WorldRect},
    theme::Palette,
};

use paint::{
    ActiveNoteFrameStyle, HeaderBarSpec, NoteScreenGeometry, chevron_canvas, docked_header_bar,
    header_element_id, header_icon_button, header_title, icon_canvas, note_resolved_fill,
    paint_active_note_frame, paint_note_collapse_fade,
};

const HEADER_HEIGHT: f32 = 26.0;
const HEADER_GAP: f32 = 4.0;
const HEADER_BTN_SIZE: f32 = 24.0;
const MORE_BTN_SIZE: f32 = 28.0;

// Keep the shifted header inside the card when the UI snaps its absolute bounds.
fn shifted_header_span(note_left: f32, note_width: f32, header_left: f32, dpr: f32) -> (f32, f32) {
    let right = ((note_left + note_width) * dpr).floor() / dpr;
    let left = (header_left * dpr).ceil() / dpr;
    (left, (right - left).max(0.0))
}

impl PlaygroundView {
    /// BlockSuite `0.27.5` Active Note expanded outer frame padding (`20px` unscaled world units).
    pub(crate) const ACTIVE_NOTE_EXTRA_PADDING: f32 = 20.0;

    #[allow(clippy::too_many_arguments)]
    fn build_more_indicator(
        &self,
        note_id: &str,
        id_hash: u64,
        geom: NoteScreenGeometry,
        collapsed: bool,
        palette: &Palette,
        vp: (f32, f32),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let bx = (geom.sx + (geom.sw - MORE_BTN_SIZE) * 0.5).round();
        let by = (geom.sy + geom.sh - MORE_BTN_SIZE - 4.0).round();
        let fully_visible =
            bx >= 0.0 && by >= 0.0 && bx + MORE_BTN_SIZE <= vp.0 && by + MORE_BTN_SIZE <= vp.1;
        let hover_bg = palette.hover;
        let note_id_owned = note_id.to_string();
        let shadows = palette.theme.shadows("--affine-toolbar-shadow");
        let listener = cx.listener(move |this, _, window, cx| {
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
            .justify_center()
            .cursor_pointer();
        pill = pill
            .hover(move |s| s.bg(hover_bg))
            .child(chevron_canvas(collapsed, 16.0, palette.icon))
            .on_mouse_down(MouseButton::Left, listener);
        if !shadows.is_empty() {
            pill = pill.shadow(shadows.into());
        }
        if fully_visible {
            pill = pill.snapshot(
                format_args!("edgeless.note.{note_id}.more_indicator"),
                Some(EDGELESS_VIEWPORT_ID),
            );
        }
        pill.into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn build_page_note_header(
        &self,
        note_id: &str,
        id_hash: u64,
        geom: NoteScreenGeometry,
        flags: (bool, bool, bool),
        can_fold: bool,
        readonly: bool,
        doc_title: &str,
        frame_pills: &[(f32, f32, f32, f32)],
        palette: &Palette,
        vp: (f32, f32),
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (folded_only, is_active, _) = flags;
        let (mut hx, hy, mut hw, hh) = Self::compute_page_note_header_bounds(
            (geom.sx, geom.sy, geom.sw, geom.sh),
            geom.scale,
            geom.zoom,
            flags,
            frame_pills,
        )?;
        let shifted = hx > geom.sx;
        if shifted {
            (hx, hw) = shifted_header_span(geom.sx, geom.sw, hx, self.last_scale_factor);
            if hw < hh {
                return None;
            }
        }

        let vis = hx >= 0.0 && hy >= 0.0 && hx + hw <= vp.0 && hy + hh <= vp.1;
        let scale = hh / Self::PAGE_NOTE_HEADER_HEIGHT;
        let model_width = hw / scale;
        let leading = can_fold.then(|| {
            let id_fold = note_id.to_string();
            let mut btn = header_icon_button(
                header_element_id("note-hdr-toggle", id_hash),
                (
                    if folded_only {
                        "ToggleRightIcon"
                    } else {
                        "ToggleDownIcon"
                    },
                    palette.icon,
                ),
                palette,
                scale,
                move |this, window, cx| {
                    this.toggle_note_header_collapse(&id_fold, Some(window), cx);
                },
                cx,
            );
            if vis {
                btn = btn.snapshot(
                    format_args!("edgeless.note.{note_id}.header.toggle"),
                    Some(EDGELESS_VIEWPORT_ID),
                );
            }
            btn.into_any_element()
        });
        let mut trailing = Vec::new();
        if model_width >= 156.0 {
            let mut btn = header_icon_button(
                header_element_id("note-hdr-info", id_hash),
                ("InformationIcon", palette.icon),
                palette,
                scale,
                move |this, _, cx| {
                    this.set_doc_panel_tab(Some(DocPanelTab::Info), cx);
                },
                cx,
            );
            if vis {
                btn = btn.snapshot(
                    format_args!("edgeless.note.{note_id}.header.info"),
                    Some(EDGELESS_VIEWPORT_ID),
                );
            }
            trailing.push(btn.into_any_element());
        }
        if model_width >= 120.0 {
            let id_page = note_id.to_string();
            let mut btn = header_icon_button(
                header_element_id("note-hdr-page", id_hash),
                (
                    "LinkedPageIcon",
                    if is_active {
                        palette.brand
                    } else {
                        palette.icon
                    },
                ),
                palette,
                scale,
                move |this, window, cx| {
                    this.open_note_in_page(&id_page, window, cx);
                },
                cx,
            );
            if vis {
                btn = btn.snapshot(
                    format_args!("edgeless.note.{note_id}.header.view_in_page"),
                    Some(EDGELESS_VIEWPORT_ID),
                );
            }
            trailing.push(btn.into_any_element());
        }
        let mut bar = docked_header_bar(
            HeaderBarSpec {
                id: header_element_id("note-hdr-bar", id_hash),
                block_id: note_id,
                readonly,
                bounds: (hx, hy, hw, hh),
                scale,
                px_pad: 7.0,
                title_size: 16.0,
                icon_size: 20.0,
                border_col: if is_active {
                    palette.brand.opacity(0.65)
                } else {
                    palette.border
                },
                icon_name: "PageIcon",
                title: doc_title,
                title_color: if is_active || folded_only {
                    palette.text_primary
                } else {
                    palette.text_secondary
                },
                bold: is_active || folded_only,
                leading,
                trailing,
            },
            palette,
            cx,
        );
        if vis {
            bar = bar
                .snapshot(
                    format_args!("edgeless.note.{note_id}.header"),
                    Some(EDGELESS_VIEWPORT_ID),
                )
                .snapshot_text(header_title(doc_title));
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
        readonly: bool,
        palette: &Palette,
        vp: (f32, f32),
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if geom.sw < 96.0 {
            return None;
        }
        let hx = geom.sx.round();
        let hw = geom.sw.round();
        let hh = HEADER_HEIGHT;
        let hy = if geom.sy >= hh + HEADER_GAP {
            (geom.sy - hh - HEADER_GAP).round()
        } else {
            (geom.sy + 4.0).round()
        };
        let vis = hx >= 0.0 && hy >= 0.0 && hx + hw <= vp.0 && hy + hh <= vp.1;
        let title = self.resolve_embed_doc_title(page_id);
        let compact = hw < 170.0;
        let open_w = if compact { HEADER_BTN_SIZE } else { 56.0 };
        let target_id = page_id.to_string();
        let hover_bg = palette.hover;
        let listener = cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.open_embed_header_doc(&target_id, Some(window), cx);
        });
        let mut open_btn = div()
            .id(header_element_id("embed-hdr-open", id_hash))
            .w(px(open_w))
            .h(px(HEADER_BTN_SIZE))
            .flex_none();
        open_btn = open_btn
            .rounded(px(4.0))
            .px(px(if compact { 0.0 } else { 6.0 }))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(4.0))
            .cursor_pointer();
        open_btn = open_btn
            .hover(move |s| s.bg(hover_bg))
            .child(icon_canvas("LinkIcon", 12.0, palette.brand))
            .on_mouse_down(MouseButton::Left, listener);
        if !compact {
            open_btn = open_btn.child(
                div()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.brand)
                    .child("Open"),
            );
        }
        if vis {
            open_btn = open_btn.snapshot(
                format_args!("edgeless.block.{block_id}.header.open"),
                Some(EDGELESS_VIEWPORT_ID),
            );
        }

        let mut bar = docked_header_bar(
            HeaderBarSpec {
                id: header_element_id("embed-hdr-bar", id_hash),
                block_id,
                readonly,
                bounds: (hx, hy, hw, hh),
                scale: 1.0,
                px_pad: 6.0,
                title_size: 12.0,
                icon_size: 14.0,
                border_col: palette.border,
                icon_name: "LinkedPageIcon",
                title: &title,
                title_color: palette.text_secondary,
                bold: false,
                leading: None,
                trailing: vec![open_btn.into_any_element()],
            },
            palette,
            cx,
        );
        if vis {
            bar = bar
                .snapshot(
                    format_args!("edgeless.block.{block_id}.header"),
                    Some(EDGELESS_VIEWPORT_ID),
                )
                .snapshot_text(header_title(&title));
        }
        Some(bar.into_any_element())
    }

    pub(super) fn render_edgeless_note_headers(
        &mut self,
        palette: &Palette,
        viewport_width: f32,
        viewport_height: f32,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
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
        let mut frame_pills: Option<Vec<(f32, f32, f32, f32)>> = None;
        let readonly = this.is_edgeless_write_readonly();
        let dark = this.theme == PlaygroundTheme::Dark;

        let mut elements = Vec::new();
        for item in this.edgeless.authoring.painted_items.iter() {
            if !item.rect.intersects(cull) {
                continue;
            }
            match item.kind {
                SpatialItemKind::Note => {
                    let Some(entry) = index.note(&item.id) else {
                        continue;
                    };
                    let Some(node) = root.children.get(entry.child_index) else {
                        continue;
                    };
                    let geom = this.note_screen_geometry(item, edgeless::note_border_radius(node));
                    let note_bg = note_resolved_fill(node, this.theme, palette);
                    let is_active = active_edit_id == Some(item.id.as_str());
                    let is_selected = this.edgeless.authoring.selection.contains(&item.id);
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
                        elements.push(paint_active_note_frame(ActiveNoteFrameStyle {
                            bounds: Bounds::new(
                                point(px(geom.sx), px(geom.sy)),
                                size(px(geom.sw.max(1.0)), px(geom.sh.max(1.0))),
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
                    if !has_header {
                        continue;
                    }
                    let pills: &[(f32, f32, f32, f32)] = if folded_only {
                        &[]
                    } else {
                        frame_pills.get_or_insert_with(|| this.frame_title_pill_rects(zoom))
                    };
                    if let Some(hdr) = this.build_page_note_header(
                        &item.id,
                        entry.id_hash,
                        geom,
                        (folded_only, is_active, is_selected),
                        can_fold,
                        readonly,
                        doc_title,
                        pills,
                        palette,
                        (viewport_width, viewport_height),
                        cx,
                    ) {
                        elements.push(hdr);
                    }
                }
                SpatialItemKind::SurfaceBlock => {
                    let Some(embed) = index.surface_embed(&item.id) else {
                        continue;
                    };
                    let geom = this.note_screen_geometry(item, 8.0);
                    if let Some(hdr) = this.build_embed_synced_header(
                        &item.id,
                        embed.id_hash,
                        &embed.target_page_id,
                        geom,
                        readonly,
                        palette,
                        (viewport_width, viewport_height),
                        cx,
                    ) {
                        elements.push(hdr);
                    }
                }
                _ => {}
            }
        }
        elements
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shifted_note_header_stays_inside_the_card_after_pixel_snapping() {
        let (note_left, note_top, note_width, note_height) = (30.25, 100.0, 210.5, 125.0);
        let note = (note_left, note_top, note_width, note_height);
        for dpr in [1.0, 1.25, 2.0] {
            for pill_width in [55.0, 80.0, 150.0] {
                let ((left, _, width, height), pill_right) = {
                    let pill = (note_left, 60.0, pill_width, 32.0);
                    (
                        PlaygroundView::compute_page_note_header_bounds(
                            note,
                            1.0,
                            1.0,
                            (false, false, false),
                            &[pill],
                        )
                        .unwrap(),
                        pill.0 + pill.2,
                    )
                };
                assert!(left > pill_right);
                assert!(left + width <= note_left + note_width);
                let (x, w) = shifted_header_span(note_left, note_width, left, dpr);
                assert!(x >= left);
                assert!(w >= height);
                assert!(x + w <= note_left + note_width);
            }

            let (x, w) =
                shifted_header_span(note_left, note_width, note_left + note_width - 48.0, dpr);
            assert!(x >= note_left + note_width - 48.0);
            assert!((0.0..48.0).contains(&w));
            assert!(x + w <= note_left + note_width);
        }
    }
}
