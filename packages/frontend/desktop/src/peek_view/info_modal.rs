use affine_i18n::Key;
use ui::{
    AnyElement, App, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    RenderOnce, StatefulInteractiveElement, Styled, Window, div, px, svg,
};

use crate::{
    CLOSE_ICON_SVG, DesktopFlexExt, DesktopPalette,
    motion::{OverlayPresenceStyle, OverlayTransform, overlay_presence_slot, policy},
    views_extra::render_doc_info_body,
    workbench::{DesktopShellView, backdrop},
};

const DOC_INFO_MAX_WIDTH: f32 = 504.0;

pub(crate) fn render_peek_doc_info_modal(
    shell: &DesktopShellView,
    viewport: (f32, f32),
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    let current = shell
        .state
        .peek_view
        .info_open
        .then(|| shell.state.peek_view.doc_id.clone())
        .flatten()
        .filter(|doc_id| shell.state.store.get_doc(doc_id).is_some());
    let preset = ui_kit::motion::MODAL_FADE_SCALE;
    if policy(cx).resolve_duration_ms(preset.duration_ms) == 0.0 {
        return current.map(|doc_id| {
            ui::ViewElement::new(PeekDocInfoLayer {
                shell: cx.entity(),
                doc_id,
                viewport,
                presence: OverlayPresenceStyle::STATIC,
                palette,
            })
            .into_any_element()
        });
    }
    Some(overlay_presence_slot(
        ("peek-doc-info-presence", cx.entity_id()),
        current,
        preset,
        cx.entity(),
        move |_, doc_id, presence, cx| {
            ui::ViewElement::new(PeekDocInfoLayer {
                shell: cx.entity(),
                doc_id: doc_id.clone(),
                viewport,
                presence,
                palette,
            })
            .into_any_element()
        },
    ))
}

struct PeekDocInfoLayer {
    shell: Entity<DesktopShellView>,
    doc_id: String,
    viewport: (f32, f32),
    presence: OverlayPresenceStyle,
    palette: DesktopPalette,
}

impl RenderOnce for PeekDocInfoLayer {
    fn render(self, _window: &mut Window, app: &mut App) -> impl IntoElement {
        let palette = self.palette;
        let shell_ref = self.shell.read(app);
        if shell_ref.state.store.get_doc(&self.doc_id).is_none() {
            return ui::Empty.into_any_element();
        }
        let (width, height) = self.viewport;
        let workspace = shell_ref.state.store.active_workspace().id.clone();
        let locale = shell_ref.state.locale();
        let theme = shell_ref.state.theme;
        let info_focus = shell_ref.peek_focus.info_focus.clone();

        let accepts_input = self.presence.accepts_input;
        let mut close_button = div()
            .id("desktop.header.dialog.close")
            .snapshot(
                ui::snap_id!("desktop.header.dialog.close"),
                Some(ui::snap_id!("desktop.header.dialog")),
            )
            .w(px(32.0))
            .h(px(32.0))
            .flex_shrink(0.0)
            .rounded(px(4.0))
            .flex()
            .items_center()
            .justify_center()
            .child(
                svg()
                    .data(CLOSE_ICON_SVG)
                    .w(px(18.0))
                    .h(px(18.0))
                    .text_color(palette.text_secondary),
            );
        if accepts_input {
            let close_shell = self.shell.clone();
            close_button = close_button
                .tab_index(0)
                .cursor_pointer()
                .hover(move |s| s.bg(palette.hover_overlay))
                .focus_visible(move |s| s.bg(palette.bg_active))
                .on_click(move |_, window, app| {
                    close_shell.update(app, |shell, cx| shell.close_peek_info(window, cx));
                });
        }

        let heading = div()
            .flex()
            .flex_shrink(0.0)
            .items_center()
            .justify_between()
            .text_size(px(18.0))
            .font_weight(FontWeight::SEMIBOLD)
            .child(Key::DocHeaderMenuPageInformation.t(locale))
            .child(close_button);

        let body = render_doc_info_body(
            self.shell.clone(),
            self.doc_id,
            workspace,
            info_focus.clone(),
            accepts_input,
            palette,
        );

        let mut card = div().id("desktop.header.dialog").snapshot(
            ui::snap_id!("desktop.header.dialog"),
            Some(ui::snap_id!("desktop.shell.root")),
        );
        if accepts_input {
            card = card.track_focus(&info_focus);
        }
        let mut card = card
            .w(px((width - 32.0).clamp(0.0, DOC_INFO_MAX_WIDTH)))
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .p(px(20.0))
            .rounded(px(12.0))
            .bg(palette.bg_elevated)
            .shadow(crate::theme_shadow(theme, "--affine-popover-shadow"))
            .text_color(palette.text_primary)
            .occlude()
            .child(heading)
            .child(body);
        card.style().max_size.height = Some(px((height - 32.0).max(0.0)).into());

        let mask = if accepts_input {
            backdrop(
                (
                    "desktop.header.dialog.backdrop",
                    ui::snap_id!("desktop.header.dialog.backdrop"),
                ),
                palette,
            )
            .into_any_element()
        } else {
            div()
                .id("desktop.header.dialog.backdrop")
                .absolute()
                .inset_0()
                .snapshot(
                    ui::snap_id!("desktop.header.dialog.backdrop"),
                    Some(ui::snap_id!("desktop.shell.root")),
                )
                .occlude()
                .bg(palette.scrim)
                .into_any_element()
        };

        let layer = div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .child(self.presence.wrap(mask, OverlayTransform::MASK_FADE))
            .child(
                self.presence
                    .wrap(card.into_any_element(), OverlayTransform::MODAL_FADE_SCALE),
            );
        let shell = self.shell;
        ui_kit::dismiss_layer("desktop.header.dialog.layer", layer, move |window, app| {
            shell.update(app, |shell, cx| shell.close_peek_info(window, cx));
        })
        .blocking(true)
        .accepts_input(accepts_input)
        .restore_focus(false)
        .into_any_element()
    }
}
