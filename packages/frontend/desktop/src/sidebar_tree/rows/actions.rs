//! The hover buttons and the context menu of a sidebar row.

use ui::{
    InteractiveElement, MouseButton, ParentElement, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder as _, px,
};
use ui_tokens::icons;

use super::{RowPresentation, SidebarRowKey, add_button_el, add_target_action};
use crate::{
    sidebar::{Popup, TreeMenu, TreeTarget},
    sidebar_tree::row_shell::icon_view,
};

impl RowPresentation<'_, '_> {
    pub(super) fn actions(
        &self,
        row: ui::Stateful<ui::Div>,
        key: &SidebarRowKey,
        target: TreeTarget,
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
            let add_child = !matches!(target, TreeTarget::Doc { .. })
                || self.sidebar.show_linked_doc_in_sidebar();
            el.when(add_child, |el| {
                let button = add_button_el(24.0, icons::PLUS, self.palette).snapshot(
                    ui::snap_id!("desktop.sidebar.node.add"),
                    Some("desktop.sidebar.scroll"),
                );
                el.child(add_target_action(
                    self.cx.entity(),
                    button,
                    target.clone(),
                    self.palette.hover_overlay,
                ))
            })
            .child(
                self.more_button(target)
                    .size(px(24.0))
                    .snapshot("desktop.sidebar.node.more", Some("desktop.sidebar.scroll")),
            )
        })
    }

    fn more_button(&self, target: TreeTarget) -> ui::Stateful<ui::Div> {
        let palette = self.palette;
        let icon = icons::MORE_HORIZONTAL.svg.as_bytes();
        div()
            .id("more")
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .size(px(22.0))
            .rounded(px(4.0))
            .child(icon_view(icon, palette).size(px(14.0)))
            .cursor_pointer()
            .hover(move |s| s.bg(palette.hover_overlay))
            .on_click(
                self.cx
                    .listener(move |this, event: &ui::ClickEvent, _, cx| {
                        this.state.sidebar.dismiss_popups();
                        this.state.sidebar.popup = Some(Popup::Tree(TreeMenu::new(
                            target.clone(),
                            event.position(),
                            &this.state,
                        )));
                        cx.stop_propagation();
                        cx.notify();
                    }),
            )
    }
}
