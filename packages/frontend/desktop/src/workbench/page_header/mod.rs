//! Unified Page Header inline property slot (icon + `Add icon`, bound tag pills + `+ Tag`,
//! collapsible key properties drawer, and `Use this template` banner) for Page-mode documents.

mod icon_picker;
mod shell_ops;
mod tag_picker;

pub(in crate::workbench) use shell_ops::render_topbar_lock_control;

use std::{cell::Cell, rc::Rc};

use affine_store::directory::DocMode;
use ui::{
    AnyElement, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, canvas, div, prelude::FluentBuilder as _, px,
    svg,
};
use ui_tokens::icons;

use super::DesktopShellView;
use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::{DesktopDocStore, PageWidth},
    split_view::PaneId,
    theme_color, theme_tokens_for,
};

pub(crate) const TEMPLATE_BANNER_HEIGHT: f32 = 40.0;
pub(crate) const INLINE_SLOT_HEIGHT: f32 = 36.0;
pub(crate) const PROPERTIES_DRAWER_HEIGHT: f32 = 52.0;

pub(super) fn emoji_font() -> ui::Font {
    let mut font = ui::font(ui_tokens::FONT_SANS);
    font.fallbacks = Some(blocksuite_editor::default_font_fallbacks());
    font
}

/// Overlay popover opened from the Page Header (Icon Picker or Tag Picker).
pub(crate) struct PageHeaderOverlay {
    pub(crate) workspace_id: String,
    pub(crate) pane_id: PaneId,
    pub(crate) tab_id: u64,
    pub(crate) doc_id: String,
    pub(crate) anchor_x: f32,
    pub(crate) anchor_y: f32,
    kind: PageHeaderOverlayKind,
    search: Entity<icon_picker::PickerSearch>,
}

enum PageHeaderOverlayKind {
    Icon,
    Tag,
}

impl PageHeaderOverlay {
    fn new(
        kind: PageHeaderOverlayKind,
        workspace_id: String,
        pane_id: PaneId,
        tab_id: u64,
        doc_id: String,
        (anchor_x, anchor_y): (f32, f32),
        search: Entity<icon_picker::PickerSearch>,
    ) -> Self {
        Self {
            workspace_id,
            pane_id,
            tab_id,
            doc_id,
            anchor_x,
            anchor_y,
            kind,
            search,
        }
    }

    pub(crate) fn is_current(&self, shell: &DesktopShellView) -> bool {
        shell.state.store.active_workspace().id == self.workspace_id
            && shell.state.is_openable_doc(&self.doc_id)
            && !shell.is_pane_readonly(self.pane_id, self.tab_id, &self.doc_id)
            && shell.state.split.panes.iter().any(|pane| {
                pane.id == self.pane_id
                    && pane.active_tab().id == self.tab_id
                    && pane.active_route().doc_id() == Some(self.doc_id.as_str())
            })
    }
}

/// Deterministic height reserved above the Page editor for the unified Page Header.
pub(crate) fn page_header_height(is_template: bool, trashed: bool, expanded: bool) -> f32 {
    let banner = if is_template && !trashed {
        TEMPLATE_BANNER_HEIGHT
    } else {
        0.0
    };
    let drawer = if expanded {
        PROPERTIES_DRAWER_HEIGHT
    } else {
        0.0
    };
    banner + INLINE_SLOT_HEIGHT + drawer
}

/// Parameters for rendering one Page document's unified inline header.
pub(crate) struct PageHeaderProps<'a> {
    pub pane_idx: usize,
    pub pane_id: PaneId,
    pub tab_id: u64,
    pub doc_id: &'a str,
    pub pane_width: f32,
    pub origin_x: f32,
    pub origin_y: f32,
    pub full_width: bool,
    pub readonly: bool,
    pub workspace_readonly: bool,
    pub expanded: bool,
    pub palette: DesktopPalette,
}

/// Render the Page Header strip (template banner + inline icon/tags/properties bar + optional
/// expanded key properties drawer). Only mounted for Page-mode documents.
pub(crate) fn render_page_header(
    shell: &DesktopShellView,
    props: PageHeaderProps<'_>,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    let entry = shell.state.store.get_doc(props.doc_id)?;
    let trashed = entry.meta.trashed;
    let is_template = shell.state.store.doc_is_template(props.doc_id);
    let doc_icon = shell.state.store.doc_icon(props.doc_id);
    let workspace_id = shell.state.store.active_workspace().id.clone();
    let doc_id_owned = props.doc_id.to_owned();
    let palette = props.palette;
    let theme = shell.state.theme;

    let side_padding = if props.full_width || props.pane_width < 640.0 {
        24.0
    } else {
        96.0
    };
    let inner_max_width = if props.full_width {
        props.pane_width
    } else {
        props.pane_width.min(944.0)
    };
    let snap_root = || {
        if props.pane_idx == 0 {
            String::from("desktop.page_header")
        } else {
            format!("desktop.pane.{}.page_header", props.pane_idx)
        }
    };

    let mut root = div()
        .id(("desktop.page_header", props.pane_id))
        .snapshot(ui::snap_id!("{}", snap_root()), Some("desktop.workbench"))
        .w_full()
        .flex_shrink(0.0)
        .flex()
        .flex_col()
        .bg(palette.bg_canvas)
        .text_color(palette.text_primary);

    // 1. Template banner ("Use this template") — only when isTemplate == true and not in Trash.
    if is_template && !trashed {
        let tokens = theme_tokens_for(theme);
        let banner_bg = theme_color(
            tokens,
            "--affine-v2-button-templateLabelBackground",
            tokens.background_secondary,
        );
        let tpl_doc_id = doc_id_owned.clone();
        let can_use = !props.workspace_readonly;
        let use_btn = div()
            .id(("desktop.page_header.use_template", props.pane_id))
            .snapshot(
                ui::snap_id!("{}.use_template", snap_root()),
                Some("desktop.workbench"),
            )
            .snapshot_text("Use this template")
            .h(px(26.0))
            .px(px(10.0))
            .rounded(px(6.0))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .bg(palette.accent)
            .text_color(ui::white())
            .when(!can_use, |el| el.opacity(0.45))
            .when(can_use, |el| {
                el.occlude()
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.accent.opacity(0.88)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.use_template_doc(&tpl_doc_id, cx);
                    }))
            })
            .child("Use this template");

        let banner_inner = div()
            .w(px(inner_max_width))
            .h(px(TEMPLATE_BANNER_HEIGHT))
            .px(px(side_padding))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_primary)
                    .truncate()
                    .child("This document is a template."),
            )
            .child(use_btn);

        root = root.child(
            div()
                .id(("desktop.page_header.template_banner", props.pane_id))
                .snapshot(
                    ui::snap_id!("{}.template_banner", snap_root()),
                    Some("desktop.workbench"),
                )
                .w_full()
                .h(px(TEMPLATE_BANNER_HEIGHT))
                .flex()
                .justify_center()
                .bg(banner_bg)
                .border_b(px(0.5))
                .border_color(palette.border)
                .child(banner_inner),
        );
    }

    // 2. Compact inline slot: icon / Add icon + bound tags / + Tag + Properties toggle.
    let mut left_group = div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .min_w_0()
        .flex_1()
        .overflow_hidden();

    let icon_anchor_x = Rc::new(Cell::new(props.origin_x + side_padding));
    let icon_anchor_y = Rc::new(Cell::new(
        props.origin_y
            + if is_template && !trashed {
                TEMPLATE_BANNER_HEIGHT
            } else {
                0.0
            }
            + INLINE_SLOT_HEIGHT,
    ));

    if let Some(icon) = &doc_icon {
        let glyph_text = icon.display_glyph().unwrap_or("📄").to_owned();
        let ws = workspace_id.clone();
        let doc = doc_id_owned.clone();
        let pane_id = props.pane_id;
        let tab_id = props.tab_id;
        let ax = icon_anchor_x.clone();
        let ay = icon_anchor_y.clone();
        let ax_probe = icon_anchor_x.clone();
        let ay_probe = icon_anchor_y.clone();
        let mut icon_el = div()
            .id(("desktop.page_header.icon", pane_id))
            .snapshot(
                ui::snap_id!("{}.icon", snap_root()),
                Some("desktop.workbench"),
            )
            .snapshot_text(glyph_text.clone())
            .relative()
            .h(px(26.0))
            .min_w(px(26.0))
            .px(px(5.0))
            .rounded(px(6.0))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .font(emoji_font())
            .text_size(px(16.0))
            .child(glyph_text)
            .child(
                canvas(
                    move |bounds, _, _| {
                        ax_probe.set(f32::from(bounds.left()));
                        ay_probe.set(f32::from(bounds.bottom()) + 4.0);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            );
        if !props.readonly {
            icon_el = icon_el
                .occlude()
                .cursor_pointer()
                .hover(move |s| s.bg(palette.bg_hover))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_page_header_overlay(
                        PageHeaderOverlay::new(
                            PageHeaderOverlayKind::Icon,
                            ws.clone(),
                            pane_id,
                            tab_id,
                            doc.clone(),
                            (ax.get(), ay.get()),
                            this.new_page_header_search(cx),
                        ),
                        window,
                        cx,
                    );
                }));
        }
        left_group = left_group.child(icon_el);
    } else if !props.readonly {
        let ws = workspace_id.clone();
        let doc = doc_id_owned.clone();
        let pane_id = props.pane_id;
        let tab_id = props.tab_id;
        let ax = icon_anchor_x.clone();
        let ay = icon_anchor_y.clone();
        let ax_probe = icon_anchor_x.clone();
        let ay_probe = icon_anchor_y.clone();
        left_group = left_group.child(
            div()
                .id(("desktop.page_header.add_icon", pane_id))
                .snapshot(
                    ui::snap_id!("{}.add_icon", snap_root()),
                    Some("desktop.workbench"),
                )
                .snapshot_text("Add icon")
                .relative()
                .h(px(24.0))
                .px(px(6.0))
                .rounded(px(5.0))
                .flex_shrink(0.0)
                .flex()
                .items_center()
                .gap(px(4.0))
                .occlude()
                .cursor_pointer()
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .hover(move |s| s.bg(palette.bg_hover))
                .child("☺")
                .child("Add icon")
                .child(
                    canvas(
                        move |bounds, _, _| {
                            ax_probe.set(f32::from(bounds.left()));
                            ay_probe.set(f32::from(bounds.bottom()) + 4.0);
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_page_header_overlay(
                        PageHeaderOverlay::new(
                            PageHeaderOverlayKind::Icon,
                            ws.clone(),
                            pane_id,
                            tab_id,
                            doc.clone(),
                            (ax.get(), ay.get()),
                            this.new_page_header_search(cx),
                        ),
                        window,
                        cx,
                    );
                })),
        );
    }

    // Bound tag pills (show up to 5 inline, plus overflow badge).
    let views = shell.state.store.views();
    let max_inline_tags = 5usize;
    let total_tags = entry.meta.tags.len();
    for tag_id in entry.meta.tags.iter().take(max_inline_tags) {
        let label = views.tag_label(tag_id).to_owned();
        let color_rgb = views
            .tag(tag_id)
            .map(|t| t.color(theme_tokens_for(theme)))
            .or_else(|| shell.state.store.tag_colors.get(tag_id).copied())
            .unwrap_or(DesktopDocStore::FALLBACK_TAG_RGB);
        let dot_color = ui::rgb(color_rgb);
        let mut pill = div()
            .id(SharedString::from(format!(
                "desktop.page_header.tag.{}.{tag_id}",
                props.pane_id
            )))
            .snapshot(
                ui::snap_id!("{}.tag.{tag_id}", snap_root()),
                Some("desktop.workbench"),
            )
            .h(px(24.0))
            .pl(px(8.0))
            .pr(px(if props.readonly { 8.0 } else { 2.0 }))
            .rounded(px(12.0))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .gap(px(4.0))
            .occlude()
            .bg(palette.bg_pill)
            .text_size(px(11.0))
            .text_color(palette.text_primary)
            .child(
                div()
                    .size(px(6.0))
                    .rounded(px(3.0))
                    .flex_shrink(0.0)
                    .bg(dot_color),
            )
            .child(div().truncate().child(label));
        if !props.readonly {
            let doc = doc_id_owned.clone();
            let remove_tag = tag_id.clone();
            let rm_pane = props.pane_id;
            let rm_tab = props.tab_id;
            pill = pill.child(
                div()
                    .id(SharedString::from(format!(
                        "desktop.page_header.tag.remove.{}.{tag_id}",
                        props.pane_id
                    )))
                    .snapshot(
                        ui::snap_id!("{}.tag.remove.{tag_id}", snap_root()),
                        Some("desktop.workbench"),
                    )
                    .size(px(24.0))
                    .rounded(px(12.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .occlude()
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .text_color(palette.text_secondary)
                    .hover(move |s| s.bg(palette.bg_hover))
                    .child("×")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.is_pane_readonly(rm_pane, rm_tab, &doc)
                            && this.toggle_doc_tag(&doc, &remove_tag)
                        {
                            this.flush_persistence();
                            cx.notify();
                        }
                    })),
            );
        }
        left_group = left_group.child(pill);
    }
    if total_tags > max_inline_tags {
        left_group = left_group.child(
            div()
                .id(("desktop.page_header.tag_overflow", props.pane_id))
                .occlude()
                .h(px(22.0))
                .px(px(6.0))
                .rounded(px(11.0))
                .flex_shrink(0.0)
                .flex()
                .items_center()
                .bg(palette.bg_pill)
                .text_size(px(11.0))
                .text_color(palette.text_secondary)
                .child(format!("+{}", total_tags - max_inline_tags)),
        );
    }

    if !props.readonly {
        let tag_ax = Rc::new(Cell::new(props.origin_x + side_padding + 90.0));
        let tag_ay = Rc::new(Cell::new(icon_anchor_y.get()));
        let tag_ax_probe = tag_ax.clone();
        let tag_ay_probe = tag_ay.clone();
        let ws = workspace_id.clone();
        let doc = doc_id_owned.clone();
        let pane_id = props.pane_id;
        let tab_id = props.tab_id;
        left_group = left_group.child(
            div()
                .id(("desktop.page_header.add_tag", pane_id))
                .snapshot(
                    ui::snap_id!("{}.add_tag", snap_root()),
                    Some("desktop.workbench"),
                )
                .snapshot_text("+ Tag")
                .relative()
                .h(px(24.0))
                .px(px(8.0))
                .rounded(px(12.0))
                .flex_shrink(0.0)
                .flex()
                .items_center()
                .gap(px(3.0))
                .occlude()
                .cursor_pointer()
                .text_size(px(11.0))
                .text_color(palette.text_secondary)
                .hover(move |s| s.bg(palette.bg_hover))
                .child("+ Tag")
                .child(
                    canvas(
                        move |bounds, _, _| {
                            tag_ax_probe.set(f32::from(bounds.left()));
                            tag_ay_probe.set(f32::from(bounds.bottom()) + 4.0);
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_page_header_overlay(
                        PageHeaderOverlay::new(
                            PageHeaderOverlayKind::Tag,
                            ws.clone(),
                            pane_id,
                            tab_id,
                            doc.clone(),
                            (tag_ax.get(), tag_ay.get()),
                            this.new_page_header_search(cx),
                        ),
                        window,
                        cx,
                    );
                })),
        );
    }

    // Properties expand/collapse toggle.
    let toggle_doc = doc_id_owned.clone();
    let toggle_pane = props.pane_id;
    let toggle_tab = props.tab_id;
    let props_toggle = div()
        .id(("desktop.page_header.properties_toggle", props.pane_id))
        .snapshot(
            ui::snap_id!("{}.properties_toggle", snap_root()),
            Some("desktop.workbench"),
        )
        .h(px(24.0))
        .px(px(8.0))
        .rounded(px(5.0))
        .flex_shrink(0.0)
        .flex()
        .items_center()
        .gap(px(4.0))
        .occlude()
        .cursor_pointer()
        .text_size(px(12.0))
        .text_color(palette.text_secondary)
        .hover(move |s| s.bg(palette.bg_hover))
        .child("Properties")
        .child(
            svg()
                .data(if props.expanded {
                    icons::ARROW_UP_BIG.svg.as_bytes()
                } else {
                    icons::ARROW_DOWN_SMALL.svg.as_bytes()
                })
                .size(px(14.0))
                .text_color(palette.text_secondary),
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.toggle_page_header_expanded(toggle_pane, toggle_tab, &toggle_doc);
            cx.notify();
        }));

    let slot_inner = div()
        .w(px(inner_max_width))
        .h(px(INLINE_SLOT_HEIGHT))
        .px(px(side_padding))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(left_group)
        .child(props_toggle);

    root = root.child(
        div()
            .w_full()
            .h(px(INLINE_SLOT_HEIGHT))
            .flex()
            .justify_center()
            .border_b(px(0.5))
            .border_color(palette.border)
            .child(slot_inner),
    );

    // 3. Collapsible key properties drawer.
    if props.expanded {
        let width_label = if props.full_width {
            "Full width"
        } else {
            "Standard"
        };
        let next_width = if props.full_width {
            PageWidth::Standard
        } else {
            PageWidth::Full
        };
        let width_doc = doc_id_owned.clone();
        let width_pane = props.pane_id;
        let width_tab = props.tab_id;
        let width_chip = div()
            .id(("desktop.page_header.prop.width", props.pane_id))
            .snapshot(
                ui::snap_id!("{}.prop.width", snap_root()),
                Some("desktop.workbench"),
            )
            .h(px(26.0))
            .px(px(8.0))
            .rounded(px(6.0))
            .bg(palette.bg_pill)
            .flex()
            .items_center()
            .gap(px(6.0))
            .text_size(px(12.0))
            .when(!props.readonly, |el| {
                el.occlude()
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.bg_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.is_pane_readonly(width_pane, width_tab, &width_doc)
                            && this.can_edit_doc(&width_doc)
                            && this.state.store.set_doc_page_width(&width_doc, next_width)
                        {
                            this.flush_persistence();
                            cx.notify();
                        }
                    }))
            })
            .child(div().text_color(palette.text_secondary).child("Width"))
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_primary)
                    .child(width_label),
            );

        let mode_label = match entry.meta.default_mode {
            DocMode::Page => "Page",
            DocMode::Edgeless => "Edgeless",
        };
        let mode_chip = prop_chip("Default mode", mode_label, palette);

        let mut drawer_inner = div()
            .w(px(inner_max_width))
            .h(px(PROPERTIES_DRAWER_HEIGHT))
            .px(px(side_padding))
            .flex()
            .items_center()
            .gap(px(8.0))
            .overflow_hidden()
            .child(width_chip)
            .child(mode_chip);

        if let Some(date) = &entry.meta.journal_date {
            drawer_inner = drawer_inner.child(prop_chip("Journal", date, palette));
        }
        if is_template {
            drawer_inner = drawer_inner.child(prop_chip("Kind", "Template", palette));
        }

        root = root.child(
            div()
                .id(("desktop.page_header.properties_drawer", props.pane_id))
                .snapshot(
                    ui::snap_id!("{}.properties_drawer", snap_root()),
                    Some("desktop.workbench"),
                )
                .w_full()
                .h(px(PROPERTIES_DRAWER_HEIGHT))
                .flex()
                .justify_center()
                .bg(palette.bg_sidebar.opacity(0.45))
                .border_b(px(0.5))
                .border_color(palette.border)
                .child(drawer_inner),
        );
    }

    Some(root.into_any_element())
}

fn prop_chip(label: &'static str, value: &str, palette: DesktopPalette) -> ui::Div {
    div()
        .h(px(26.0))
        .px(px(8.0))
        .rounded(px(6.0))
        .bg(palette.bg_pill)
        .flex_shrink(0.0)
        .flex()
        .items_center()
        .gap(px(6.0))
        .text_size(px(12.0))
        .child(div().text_color(palette.text_secondary).child(label))
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_primary)
                .child(value.to_owned()),
        )
}

/// Render the floating Icon Picker or Tag Picker overlay at the shell root.
pub(crate) fn render_page_header_overlay(
    shell: &DesktopShellView,
    viewport: (f32, f32),
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    let overlay = shell.page_header_overlay.as_ref()?;
    if !overlay.is_current(shell) {
        return None;
    }
    Some(match overlay.kind {
        PageHeaderOverlayKind::Icon => icon_picker::render(shell, overlay, viewport, palette, cx),
        PageHeaderOverlayKind::Tag => tag_picker::render(shell, overlay, viewport, palette, cx),
    })
}
