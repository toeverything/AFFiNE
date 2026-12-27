//! The floating drag preview with the drop indicator of an editor, and the split view drop
//! indicator. Neither takes pointer input.

use playground::overlays::{ExternalDocDrop, ExternalDropPlace};
use ui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, Pixels, Point,
    Render, SharedString, Styled, Window, div, px, svg,
};
use ui_tokens::ThemeMode;

use super::{DndState, DragEntity, DragSource, DropZone, dispatch::DropEffect};
use crate::{
    COLLECTION_ICON_SVG, DOC_ICON_SVG, DesktopAppState, DesktopFlexExt, DesktopPalette,
    FOLDER_ICON_SVG, TAG_ICON_SVG, palette_for, split_view::SplitEdge, theme_shadow,
    workbench::page_header::doc_icon::DocFallbackIcon,
};

/// The preview sits below and to the right of the pointer.
const POINTER_OFFSET: (f32, f32) = (12.0, 8.0);
/// The room right of the pointer that the preview needs, else it goes to the left.
const FLIP_MARGIN: f32 = 300.0;
/// The longest title that the preview shows in full.
const TITLE_CHARS: usize = 36;
const SPLIT_BAND_WIDTH: f32 = 48.0;
const SPLIT_BAR_WIDTH: f32 = 3.0;

/// The capsule that follows the pointer: the icon and title of the entity and the effect of
/// the drop. It renders on its own, so a pointer move does not build the shell again.
pub(crate) struct DragPreview {
    pub(super) visible: bool,
    #[cfg(not(target_arch = "wasm32"))]
    shell: Option<ui::WeakEntity<crate::workbench::DesktopShellView>>,
    position: Point<Pixels>,
    icon: &'static [u8],
    title: SharedString,
    effect: Option<DropEffect>,
    /// The drop that the editor under the pointer takes.
    pub(super) editor_drop: Option<ExternalDocDrop>,
    theme: ThemeMode,
}

impl Default for DragPreview {
    fn default() -> Self {
        Self {
            visible: false,
            #[cfg(not(target_arch = "wasm32"))]
            shell: None,
            position: Point::default(),
            icon: DOC_ICON_SVG,
            title: SharedString::default(),
            effect: None,
            editor_drop: None,
            theme: ThemeMode::Light,
        }
    }
}

impl DragPreview {
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn with_shell(shell: ui::WeakEntity<crate::workbench::DesktopShellView>) -> Self {
        Self {
            shell: Some(shell),
            ..Self::default()
        }
    }

    pub(super) fn show_external(
        &mut self,
        drop: Option<ExternalDocDrop>,
        theme: ThemeMode,
        cx: &mut Context<Self>,
    ) {
        self.theme = theme;
        self.set_editor_drop(drop, cx);
    }

    pub(super) fn show(
        &mut self,
        state: &DesktopAppState,
        source: &DragSource,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let store = &state.store;
        let (icon, title) = match &source.entity {
            DragEntity::Doc(id) => (
                doc_icon(state, id),
                state.route_title(&crate::split_view::DesktopRoute::Doc(id.clone())),
            ),
            DragEntity::Folder(id) => (
                FOLDER_ICON_SVG,
                store
                    .folder_rows
                    .iter()
                    .find(|row| &row.id == id)
                    .map(|row| row.data.clone())
                    .unwrap_or_default(),
            ),
            DragEntity::Collection(id) => (
                COLLECTION_ICON_SVG,
                store
                    .collections
                    .iter()
                    .find(|c| &c.id == id)
                    .map(|c| c.name.clone())
                    .unwrap_or_default(),
            ),
            DragEntity::Tag(id) => (TAG_ICON_SVG, store.tag_label(id)),
        };
        self.visible = true;
        self.position = position;
        self.icon = icon;
        self.title = if title.trim().is_empty() {
            SharedString::new_static("Untitled")
        } else if title.chars().count() > TITLE_CHARS {
            let short: String = title.chars().take(TITLE_CHARS - 1).collect();
            format!("{}…", short.trim_end()).into()
        } else {
            title.into()
        };
        self.effect = None;
        self.theme = state.theme;
        cx.notify();
    }

    pub(super) fn hide(&mut self, cx: &mut Context<Self>) {
        if self.visible {
            self.visible = false;
            self.effect = None;
            self.editor_drop = None;
            cx.notify();
        }
    }

    pub(super) fn move_to(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if self.visible && self.position != position {
            self.position = position;
            cx.notify();
        }
    }

    pub(super) fn set_editor_drop(
        &mut self,
        drop: Option<ExternalDocDrop>,
        cx: &mut Context<Self>,
    ) {
        if self.editor_drop != drop {
            self.editor_drop = drop;
            cx.notify();
        }
    }

    pub(super) fn set_effect(&mut self, effect: Option<DropEffect>, cx: &mut Context<Self>) {
        if self.effect != effect {
            self.effect = effect;
            cx.notify();
        }
    }
}

impl Render for DragPreview {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let root = div().absolute().top_0().left_0().size_full();
        #[cfg(not(target_arch = "wasm32"))]
        let root = super::native_file_drop::receive(root, self.shell.clone());
        let palette = palette_for(self.theme);
        let capsule = self.visible.then(|| {
            let badge = self.effect.map(|effect| {
                let label = match effect {
                    DropEffect::Move => "Move",
                    DropEffect::Link => "Link",
                };
                div()
                    .id("dnd-preview-badge")
                    .snapshot(
                        ui::snap_id!("desktop.dnd.preview.badge"),
                        Some(ui::snap_id!("desktop.dnd.preview")),
                    )
                    .snapshot_text(label)
                    .flex_shrink(0.0)
                    .h(px(18.0))
                    .px(px(6.0))
                    .rounded(px(4.0))
                    .flex()
                    .items_center()
                    .bg(palette.accent_soft)
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.accent)
                    .child(label)
            });
            let capsule = div()
                .id("dnd-preview")
                .snapshot(
                    ui::snap_id!("desktop.dnd.preview"),
                    Some(ui::snap_id!("desktop.shell.root")),
                )
                .absolute()
                .top(self.position.y + px(POINTER_OFFSET.1));
            // Near the right window edge the preview goes to the left of the pointer.
            let width = window.viewport_size().width;
            let capsule = if self.position.x + px(POINTER_OFFSET.0 + FLIP_MARGIN) > width {
                capsule.right(width - self.position.x + px(POINTER_OFFSET.0))
            } else {
                capsule.left(self.position.x + px(POINTER_OFFSET.0))
            };
            capsule
                .h(px(30.0))
                .pl(px(8.0))
                .pr(px(6.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .rounded(px(8.0))
                .bg(palette.bg_elevated)
                .border(px(0.5))
                .border_color(palette.border)
                .shadow(theme_shadow(self.theme, "--affine-popover-shadow"))
                .child(
                    svg()
                        .data(self.icon)
                        .size(px(16.0))
                        .flex_shrink(0.0)
                        .text_color(palette.text_secondary),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.0))
                        .text_color(palette.text_primary)
                        .child(self.title.clone()),
                )
                .children(badge)
        });
        let indicator = self.editor_drop.as_ref().map(|drop| {
            let area = drop.viewport;
            let mark = drop.indicator;
            let mark = div()
                .id("dnd-editor-drop-indicator")
                .snapshot(
                    ui::snap_id!("desktop.dnd.editor_drop.indicator"),
                    Some(ui::snap_id!("desktop.dnd.editor_drop")),
                )
                .absolute()
                .left(mark.left() - area.left())
                .top(mark.top() - area.top())
                .w(mark.size.width)
                .h(mark.size.height);
            let mark = match drop.place {
                ExternalDropPlace::Flow { .. } => mark.rounded(px(1.0)).bg(palette.accent),
                ExternalDropPlace::Canvas { .. } => mark
                    .rounded(px(8.0))
                    .border(px(2.0))
                    .border_color(palette.accent)
                    .bg(palette.accent_soft),
            };
            // A card frame on the canvas can reach past the editor: the editor clips it.
            div()
                .id("dnd-editor-drop")
                .snapshot(
                    ui::snap_id!("desktop.dnd.editor_drop"),
                    Some(ui::snap_id!("desktop.shell.root")),
                )
                .absolute()
                .left(area.left())
                .top(area.top())
                .w(area.size.width)
                .h(area.size.height)
                .overflow_hidden()
                .child(mark)
        });
        root.children(indicator)
            .children(capsule)
            .into_any_element()
    }
}

/// The icon of document `id`, as the sidebar rows show it: a journal, an Edgeless document,
/// or a page.
fn doc_icon(state: &DesktopAppState, id: &str) -> &'static [u8] {
    state.store.get_doc(id).map_or(DOC_ICON_SVG, |entry| {
        DocFallbackIcon::from_doc(&entry.meta, &state.today_date).icon_svg()
    })
}

/// The drop indicator of a split view: a bar on the pane edge where the new view opens. A seam
/// between two panes is one target, so it shows one indicator.
pub(crate) fn render_split_indicator(
    dnd: &DndState,
    palette: DesktopPalette,
) -> Option<AnyElement> {
    let session = dnd.session.as_ref()?;
    let target = session.target.as_ref()?;
    if matches!(session.source.entity, DragEntity::Folder(_)) {
        return None;
    }
    let (DropZone::Pane(_), Some(edge)) = (&target.zone, target.split) else {
        return None;
    };
    let bounds = session.split_area?;
    let (band, bar) = match edge {
        SplitEdge::Left => (bounds.left(), bounds.left()),
        SplitEdge::Right => (
            bounds.right() - px(SPLIT_BAND_WIDTH),
            bounds.right() - px(SPLIT_BAR_WIDTH),
        ),
    };
    let column = |left: Pixels, width: f32| {
        div()
            .absolute()
            .left(left)
            .top(bounds.top())
            .w(px(width))
            .h(bounds.size.height)
    };
    Some(
        div()
            .id("dnd-split-indicator")
            .snapshot(
                ui::snap_id!("desktop.dnd.split_indicator"),
                Some(ui::snap_id!("desktop.shell.root")),
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .child(column(band, SPLIT_BAND_WIDTH).bg(palette.accent_soft))
            .child(
                column(bar, SPLIT_BAR_WIDTH)
                    .rounded(px(SPLIT_BAR_WIDTH))
                    .bg(palette.accent),
            )
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use crate::{
        DOC_ICON_SVG, EDGELESS_ICON_SVG, JOURNAL_ICON_SVG,
        dnd::tests::{Ui, list, row},
    };

    #[test]
    fn a_document_drag_shows_the_icon_of_its_sidebar_row() {
        let ui = Ui::new();
        let tag = ui.bounds(&row("tag", "design")).center();
        for (doc, icon) in [
            ("doc-arch", DOC_ICON_SVG),
            ("doc-board", EDGELESS_ICON_SVG),
            ("doc-journal-today", JOURNAL_ICON_SVG),
        ] {
            ui.hover_drag(&list(doc), tag);
            let shown = ui.shell(|shell, _, cx| shell.dnd.preview.read(cx).icon);
            assert_eq!(shown, icon, "{doc}");
            ui.key("escape");
            ui.up(tag);
        }
        assert_eq!(ui.writes(), 0);
    }
}
