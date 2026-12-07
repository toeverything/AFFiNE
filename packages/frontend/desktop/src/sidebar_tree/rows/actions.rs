//! The hover buttons and the context menu of a sidebar row.

use ui::{
    InteractiveElement, MouseButton, ParentElement, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder as _, px,
};

use super::{RowPresentation, SidebarRowKey};
use crate::{
    PLUS_ICON_SVG,
    sidebar::{Popup, TreeMenu, TreeTarget, add_doc_or_folder},
    sidebar_tree::row_shell::icon_view,
};

impl RowPresentation<'_, '_> {
    pub(super) fn actions(
        &self,
        row: ui::Stateful<ui::Div>,
        key: &SidebarRowKey,
        target: TreeTarget,
        add_child: bool,
    ) -> ui::Stateful<ui::Div> {
        let menu = target.clone();
        row.on_mouse_down(
            MouseButton::Right,
            self.cx
                .listener(move |this, event: &ui::MouseDownEvent, _, cx| {
                    this.state.sidebar.dismiss_popups();
                    this.state.sidebar.popup = Some(Popup::Tree(TreeMenu::new(
                        menu.clone(),
                        event.position,
                        &this.state,
                    )));
                    cx.stop_propagation();
                    cx.notify();
                }),
        )
        .when(self.show_actions(key), |el| {
            el.when(add_child, |el| {
                el.child(
                    self.action_button("add", target.clone(), true)
                        .size(px(24.0))
                        .snapshot("desktop.sidebar.node.add", Some("desktop.sidebar.scroll")),
                )
            })
            .child(
                self.action_button("more", target, false)
                    .size(px(24.0))
                    .snapshot("desktop.sidebar.node.more", Some("desktop.sidebar.scroll")),
            )
        })
    }

    pub(super) fn action_button(
        &self,
        id: &'static str,
        target: TreeTarget,
        add: bool,
    ) -> ui::Stateful<ui::Div> {
        let palette = self.palette;
        let disabled = add && self.readonly;
        let icon = if add {
            PLUS_ICON_SVG
        } else {
            ui_tokens::icons::MORE_HORIZONTAL.svg.as_bytes()
        };
        div()
            .id(id)
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .size(px(22.0))
            .rounded(px(4.0))
            .child(icon_view(icon, palette).size(px(14.0)))
            .when(disabled, |el| el.opacity(0.3))
            .when(!disabled, |el| {
                el.cursor_pointer()
                    .hover(move |s| s.bg(palette.hover_overlay))
                    .on_click(
                        self.cx
                            .listener(move |this, event: &ui::ClickEvent, window, cx| {
                                this.state.sidebar.dismiss_popups();
                                if add {
                                    add_doc_or_folder(this, &target, event.position(), window, cx);
                                } else {
                                    this.state.sidebar.popup = Some(Popup::Tree(TreeMenu::new(
                                        target.clone(),
                                        event.position(),
                                        &this.state,
                                    )));
                                }
                                cx.stop_propagation();
                                cx.notify();
                            }),
                    )
            })
    }
}
