use affine_i18n::Key;
use ui::{
    AnyElement, App, Context, Div, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, RenderOnce, Stateful, Styled, Window, div, px, svg,
};

use super::{TrashControls, TrashPart};
use crate::{DesktopFlexExt, DesktopPalette, TRASH_ICON_SVG, workbench::DesktopShellView};

impl DesktopShellView {
    pub(crate) fn trash_header(
        frame: Stateful<Div>,
        trailing: [Option<AnyElement>; 4],
        pane_idx: usize,
        palette: DesktopPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        ui::ViewElement::new(TrashPart::Header(TrashHeader {
            frame,
            trailing,
            pane_idx,
            palette,
            shell: cx.entity(),
        }))
        .into_any_element()
    }
}

pub(super) struct TrashHeader {
    frame: Stateful<Div>,
    trailing: [Option<AnyElement>; 4],
    pane_idx: usize,
    palette: DesktopPalette,
    shell: Entity<DesktopShellView>,
}

impl RenderOnce for TrashHeader {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let Some((controls, keys, focus)) =
            TrashControls::keyed(self.shell, self.pane_idx, window, app)
        else {
            return self.frame.children(self.trailing.into_iter().flatten());
        };
        let shell = controls.shell.read(app);
        let locale = shell.state.locale();
        let palette = self.palette;
        let mut title = div()
            .flex()
            .items_center()
            .min_w_0()
            .flex_1()
            .gap(px(8.0))
            .px(px(8.0))
            .font_weight(FontWeight::SEMIBOLD)
            .child(
                svg()
                    .data(TRASH_ICON_SVG)
                    .size(px(20.0))
                    .flex_shrink(0.0)
                    .text_color(palette.text_secondary),
            )
            .child(div().truncate().child(Key::ShellWorkbenchTrash.t(locale)));
        let selection = controls.selection.read(app);
        if selection.select_mode && !shell.is_workspace_readonly() && !keys.is_empty() {
            let label = if selection.visible_count(&keys) == keys.len() {
                Key::ShellWorkbenchClear.t(locale)
            } else {
                Key::ShellWorkbenchSelectAll.t(locale)
            };
            let parent = match self.pane_idx {
                0 => "desktop.workbench.topbar",
                1 => "desktop.pane.1.topbar",
                _ => "desktop.pane.2.topbar",
            };
            let snapshot = if self.pane_idx == 0 {
                ui::snap_id!("desktop.trash.select_all")
            } else {
                ui::snap_id!("desktop.pane.{}.trash.select_all", self.pane_idx)
            };
            let toggle = controls.action(move |selection, _| {
                if selection.visible_count(&keys) == keys.len() {
                    selection.selected.clear();
                } else {
                    selection.selected = keys.iter().map(|key| key.id.clone()).collect();
                }
                None
            });
            let button = div()
                .id("desktop.trash.select_all")
                .snapshot(snapshot, Some(ui::snap_id!("{parent}")))
                .snapshot_text(label)
                .flex()
                .items_center()
                .h(px(24.0))
                .px(px(4.0))
                .rounded(px(4.0))
                .truncate()
                .text_size(px(12.0))
                .line_height(px(20.0))
                .font_weight(FontWeight::NORMAL)
                .text_color(palette.text_secondary)
                .block_mouse_except_scroll()
                .cursor_pointer()
                .hover(move |style| style.bg(palette.hover_color))
                .child(label);
            title = title.child(super::action_button(
                button,
                palette,
                move |event, window, app| {
                    toggle(event, window, app);
                    window.focus(&focus, app);
                },
            ));
        }
        self.frame
            .child(title)
            .children(self.trailing.into_iter().flatten())
    }
}
