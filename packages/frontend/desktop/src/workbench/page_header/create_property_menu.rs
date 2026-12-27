//! The `Add property` menu of the page header table: `CreatePropertyMenuItems` with the sizes of
//! `create-doc-property.css.ts` and the `Menu` of `@affine/component` (`ui/menu/styles.css.ts`).

use affine_client::WorkspaceSession;
use affine_i18n::Key;
use affine_store::workspace_db::DocCustomPropertyInfoRow;
use ui::{
    AnyElement, Context, ElementId, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder as _, px,
};

use super::{PageHeaderOverlay, PageHeaderOverlayKind};
use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::SYSTEM_PROPERTIES,
    locale_format::PROPERTY_KINDS,
    views_extra::{PageHeaderMenuScroll, render_page_header_property_editor},
    widgets::menu_item::{
        MENU_GAP, MENU_PADDING, MENU_ROW_HEIGHT, MENU_SEPARATOR_HEIGHT, MenuRowKind, menu_divider,
        menu_row_box, menu_surface,
    },
    workbench::DesktopShellView,
};

/// Min width of `menuHeader` and `propertyItem`.
const ITEM_MIN_WIDTH: f32 = 200.0;
/// Space that the menu keeps from the edges of the window.
const MARGIN: f32 = 8.0;
const ROOT: &str = "desktop.page_header.create_property";

/// The property types, in the `WorkspacePropertyTypes` order, with whether a workspace that
/// keeps one property of the type (`uniqueId`) already has it.
pub(super) fn create_items(shell: &mut DesktopShellView, doc: &str) -> Vec<(&'static str, bool)> {
    let cache = shell
        .page_header_property_rows
        .entry(doc.to_owned())
        .or_default();
    let (definitions, _) = cache.resolve(&shell.state.store, doc);
    PROPERTY_KINDS
        .iter()
        .filter(|(kind, _)| WorkspaceSession::can_create_workspace_property(kind))
        .map(|&(kind, _)| {
            let added = WorkspaceSession::workspace_property_unique_id(kind).is_some_and(|id| {
                definitions
                    .iter()
                    .find(|(row, _)| row.id == id)
                    .map_or_else(
                        || SYSTEM_PROPERTIES.iter().any(|(system, _, _)| *system == id),
                        |(row, _)| row.is_deleted != Some(true),
                    )
            });
            (kind, added)
        })
        .collect()
}

pub(super) fn render(
    shell: &mut DesktopShellView,
    overlay: &PageHeaderOverlay,
    (vp_w, vp_h): (f32, f32),
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> AnyElement {
    let items = create_items(shell, &overlay.doc_id);
    let locale = shell.state.locale();

    let content_height = MENU_PADDING * 2.0
        + 38.0
        + MENU_GAP
        + MENU_SEPARATOR_HEIGHT
        + items.len() as f32 * (MENU_ROW_HEIGHT + MENU_GAP);
    let height = content_height.min((vp_h - 2.0 * MARGIN).max(0.0));
    let width = ITEM_MIN_WIDTH + MENU_PADDING * 2.0 + 8.0 + 20.0 + 8.0;
    let left = overlay
        .anchor_x
        .clamp(MARGIN, (vp_w - width - MARGIN).max(MARGIN));
    let top = overlay
        .anchor_y
        .clamp(MARGIN, (vp_h - height - MARGIN).max(MARGIN));

    let title = Key::SettingsWorkspacePropertyType.t(locale).to_uppercase();
    let header = div()
        .snapshot(ui::snap_id!("{ROOT}.header"), Some(ui::snap_id!("{ROOT}")))
        .snapshot_text(title.clone())
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .min_w(px(ITEM_MIN_WIDTH))
        .px(px(16.0))
        .py(px(8.0))
        .text_size(px(12.0))
        .line_height(px(22.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.text_secondary)
        .child(title);

    let mut menu = menu_surface(ROOT, shell.state.theme, palette)
        .track_focus(&shell.page_header_focus)
        .on_key_down(cx.listener(|this, event: &ui::KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                this.close_page_header_overlay(window, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
        }))
        .child(header)
        .child(menu_divider(palette));
    for (kind, added) in items {
        let name = DesktopShellView::workspace_property_name(locale, kind).unwrap_or(kind);
        let icon = DesktopShellView::workspace_property_icon(kind);
        let (pane_id, tab_id, doc_id) = (overlay.pane_id, overlay.tab_id, overlay.doc_id.clone());
        let workspace = overlay.workspace_id.clone();
        let row_kind = MenuRowKind::Normal.enabled(!added);
        let item = menu_row_box(
            ElementId::from(SharedString::from(format!("{ROOT}.{kind}"))),
            row_kind,
            palette,
        )
        .snapshot(ui::snap_id!("{ROOT}.{kind}"), Some(ui::snap_id!("{ROOT}")))
        .snapshot_text(name)
        .child(row_kind.icon(icon.svg.as_bytes(), palette))
        .child(
            div()
                .flex()
                .flex_1()
                .min_w(px(ITEM_MIN_WIDTH))
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(name)
                .children(added.then(|| Key::SettingsWorkspaceAdded.t(locale))),
        )
        .when(!added, |item| {
            item.on_click(cx.listener(move |this, _, window, cx| {
                if this.state.store.active_workspace().id != workspace
                    || this.is_pane_readonly(pane_id, tab_id, &doc_id)
                {
                    this.close_page_header_overlay(window, cx);
                    return;
                }
                if let Some(id) = this.create_page_header_property(name, kind, cx)
                    && let Some(overlay) = &mut this.page_header_overlay
                {
                    overlay.kind = PageHeaderOverlayKind::EditProperty(id.into());
                } else {
                    this.close_page_header_overlay(window, cx);
                }
            }))
        });
        menu = menu.child(item);
    }

    let menu = if height < content_height {
        ui::ViewElement::new(PageHeaderMenuScroll {
            id: ElementId::NamedInteger(
                SharedString::new_static("page-header-create-property-scroll"),
                ui::hash(&overlay.instance_id()),
            ),
            content: menu,
            width: px(width),
            max_height: px(height),
        })
        .into_any_element()
    } else {
        menu.into_any_element()
    };
    dismiss_layer(
        div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .snapshot(
                ui::snap_id!("{ROOT}"),
                Some(ui::snap_id!("desktop.shell.root")),
            )
            .child(menu)
            .into_any_element(),
        cx,
    )
}

pub(super) fn render_editor(
    shell: &DesktopShellView,
    overlay: &PageHeaderOverlay,
    info: Option<DocCustomPropertyInfoRow>,
    (vp_w, vp_h): (f32, f32),
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> AnyElement {
    let focus = shell.page_header_focus.clone();
    let left = overlay
        .anchor_x
        .clamp(MARGIN, (vp_w - 220.0 - MARGIN).max(MARGIN));
    let top = overlay
        .anchor_y
        .clamp(MARGIN, (vp_h - 242.0 - MARGIN).max(MARGIN));
    let menu = div()
        .absolute()
        .left(px(left))
        .top(px(top))
        .on_key_down(cx.listener(|this, event: &ui::KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                this.close_page_header_overlay(window, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
        }))
        .child(render_page_header_property_editor(
            cx.entity(),
            overlay,
            focus,
            palette,
            info,
        ));
    dismiss_layer(menu.into_any_element(), cx)
}

fn dismiss_layer(content: AnyElement, cx: &Context<DesktopShellView>) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .child(
            div()
                .id("desktop.page_header.create_property.dismiss")
                .absolute()
                .inset_0()
                .occlude()
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_page_header_overlay(window, cx);
                })),
        )
        .child(content)
        .into_any_element()
}

impl DesktopShellView {
    /// Add a property of type `kind` named `name` at the end of the workspace property list,
    /// as `CreatePropertyMenuItems` with `at="after"` does in the page header.
    fn create_page_header_property(
        &mut self,
        name: &str,
        kind: &str,
        cx: &mut Context<DesktopShellView>,
    ) -> Option<String> {
        self.sync_editors(cx);
        let id = self
            .state
            .store
            .create_workspace_custom_property(name, kind)?;
        self.flush_persistence();
        cx.notify();
        Some(id)
    }
}
