//! The `Add property` menu of the page header table: `CreatePropertyMenuItems` with the sizes of
//! `create-doc-property.css.ts` and the `Menu` of `@affine/component` (`ui/menu/styles.css.ts`).

use affine_client::WorkspaceSession;
use affine_i18n::Key;
use affine_store::workspace_db::DocCustomPropertyInfoRow;
use ui::{
    AnyElement, Context, ElementId, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder as _, px, svg,
};

use super::{PageHeaderOverlay, PageHeaderOverlayKind};
use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::SYSTEM_PROPERTIES,
    locale_format::PROPERTY_KINDS,
    theme_color, theme_tokens_for,
    views_extra::{PageHeaderMenuScroll, render_page_header_property_editor},
    workbench::DesktopShellView,
};

/// `menuContent` min width and padding, and the min width of `menuHeader` and `propertyItem`.
const MENU_MIN_WIDTH: f32 = 180.0;
const MENU_PADDING: f32 = 8.0;
const ITEM_MIN_WIDTH: f32 = 200.0;
/// `menuItem`: 4 px padding around a 22 px line.
const ITEM_HEIGHT: f32 = 30.0;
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
    let tokens = theme_tokens_for(shell.state.theme);
    let color = |name, fallback| theme_color(tokens, name, fallback);
    let text_secondary = color("--affine-v2-text-secondary", tokens.text_secondary);
    let icon_primary = color("--affine-v2-icon-primary", tokens.text_secondary);
    let icon_disable = color("--affine-v2-icon-disable", tokens.text_secondary);
    let separator = color("--affine-v2-layer-insideBorder-border", tokens.border);
    let background = color(
        "--affine-v2-layer-background-overlayPanel",
        tokens.background_primary,
    );

    let content_height =
        MENU_PADDING * 2.0 + 38.0 + 4.0 + 8.0 + items.len() as f32 * (ITEM_HEIGHT + 4.0);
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
        .snapshot(ui::snap_id!("{ROOT}.header"), Some(ROOT))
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
        .text_color(text_secondary)
        .child(title);
    let line = div()
        .h(px(8.0))
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .child(div().w_full().h(px(1.0)).bg(separator));

    let mut menu = div()
        .id(ROOT)
        .track_focus(&shell.page_header_focus)
        .min_w(px(MENU_MIN_WIDTH))
        .p(px(MENU_PADDING))
        .rounded(px(8.0))
        .bg(background)
        .shadow(crate::theme_shadow(
            shell.state.theme,
            "--affine-menu-shadow",
        ))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .text_size(px(14.0))
        .line_height(px(22.0))
        .occlude()
        .on_key_down(cx.listener(|this, event: &ui::KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                this.close_page_header_overlay(window, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
        }))
        .child(header)
        .child(line);
    for (kind, added) in items {
        let name = DesktopShellView::workspace_property_name(locale, kind).unwrap_or(kind);
        let icon = DesktopShellView::workspace_property_icon(kind);
        let (pane_id, tab_id, doc_id) = (overlay.pane_id, overlay.tab_id, overlay.doc_id.clone());
        let workspace = overlay.workspace_id.clone();
        let hover = palette.hover_color;
        let item = div()
            .id(ElementId::from(SharedString::from(format!(
                "{ROOT}.{kind}"
            ))))
            .snapshot(ui::snap_id!("{ROOT}.{kind}"), Some(ROOT))
            .snapshot_text(name)
            .flex()
            .flex_shrink(0.0)
            .items_center()
            .gap(px(8.0))
            .p(px(4.0))
            .rounded(px(4.0))
            .text_color(if added {
                text_secondary
            } else {
                palette.text_primary
            })
            .child(
                svg()
                    .data(icon.svg.as_bytes())
                    .size(px(20.0))
                    .flex_shrink(0.0)
                    .text_color(if added { icon_disable } else { icon_primary }),
            )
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
                item.cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.state.store.active_workspace().id != workspace
                            || this.is_pane_readonly(pane_id, tab_id, &doc_id)
                        {
                            this.close_page_header_overlay(window, cx);
                            return;
                        }
                        if let Some(id) = this.create_page_header_property(name, kind, cx)
                            && matches!(
                                kind,
                                "text" | "number" | "checkbox" | "date" | "template" | "updatedBy"
                            )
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
            .snapshot(ui::snap_id!("{ROOT}"), Some("desktop.shell.root"))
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
        .track_focus(&focus)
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
    /// Add a property of type `kind` named `name` to the workspace, as `CreatePropertyMenuItems`
    /// with `at="after"` does for custom fields and templates.
    fn create_page_header_property(
        &mut self,
        name: &str,
        kind: &str,
        cx: &mut Context<DesktopShellView>,
    ) -> Option<String> {
        self.sync_editors(cx);
        let store = &mut self.state.store;
        let created =
            if kind != "template" && SYSTEM_PROPERTIES.iter().any(|(id, _, _)| *id == kind) {
                store.create_workspace_property_before(name, kind)
            } else {
                store.create_workspace_custom_property(name, kind)
            };
        let id = created?;
        self.flush_persistence();
        cx.notify();
        Some(id)
    }
}
