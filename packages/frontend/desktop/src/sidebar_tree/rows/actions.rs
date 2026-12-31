//! The hover buttons and the context menu of a sidebar row.

use std::time::Duration;

use affine_i18n::Key;
use ui::{
    Anchor, AnyElement, App, AvailableSpace, InteractiveElement, IntoElement, MouseButton,
    ParentElement, RenderOnce, StatefulInteractiveElement, Styled, Task, Window, anchored, canvas,
    div, point, prelude::FluentBuilder as _, px,
};
use ui_tokens::icons;

use super::{RowPresentation, SidebarRowKey, add_button_el, add_target_action};
use crate::{
    peek_view::{TOOLTIP_GAP, tooltip_bubble},
    sidebar::{Popup, TreeMenu, TreeTarget},
    sidebar_tree::row_shell::icon_view,
};

impl RowPresentation<'_> {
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
                    Some(ui::snap_id!("desktop.sidebar.scroll")),
                );
                // `doc-add-tooltip` and the `New doc` tooltips of `0.27.5` collection, folder,
                // and tag nodes.
                let label = match target {
                    TreeTarget::Doc { .. } => Key::DesktopSidebarAddLinkedDocTooltip,
                    _ => Key::DesktopSidebarAddDocTooltip,
                }
                .t(self.locale);
                let add_readonly = self.readonly
                    || matches!(
                        &target,
                        TreeTarget::Doc { id, .. }
                            if self.store.get_doc(id).is_none_or(|d| d.meta.trashed)
                    );
                let button = add_target_action(
                    self.cx,
                    add_readonly,
                    button.snapshot_text(label),
                    target.clone(),
                    self.palette.hover_overlay,
                );
                if !add_readonly && self.sidebar.popup.is_none() {
                    el.child(ui::ViewElement::new(AddDocTooltip {
                        button,
                        label,
                        theme: self.theme_mode(),
                        snapshot_id: ui::snap_id!("desktop.sidebar.node.add.tooltip"),
                    }))
                } else {
                    el.child(button)
                }
            })
            .child(self.more_button(target).size(px(24.0)).snapshot(
                ui::snap_id!("desktop.sidebar.node.more"),
                Some(ui::snap_id!("desktop.sidebar.scroll")),
            ))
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

pub(super) struct AddDocTooltip {
    pub(super) button: AnyElement,
    pub(super) label: &'static str,
    pub(super) theme: ui_tokens::ThemeMode,
    pub(super) snapshot_id: ui::SnapshotId,
}

#[derive(Default)]
struct TooltipState {
    visible: bool,
    timer: Option<Task<()>>,
}

impl RenderOnce for AddDocTooltip {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let state = window.use_state(app, |_, _| TooltipState::default());
        let visible = state.read(app).visible;
        let (label, theme, snapshot_id) = (self.label, self.theme, self.snapshot_id);
        let mut trigger = div()
            .id("add-tooltip-anchor")
            .relative()
            .flex_shrink(0.0)
            .child(self.button);
        // Notify the sidebar when the timer fires so a tooltip can skip the shell render.
        let down_state = state.clone();
        trigger
            .interactivity()
            .on_mouse_down(ui::MouseButton::Left, move |_, _, app| {
                down_state.update(app, |state, cx| {
                    state.timer = None;
                    if state.visible {
                        state.visible = false;
                        cx.notify();
                    }
                });
            });
        trigger.interactivity().on_hover(move |hover, _, app| {
            state.update(app, |state, cx| {
                if *hover {
                    let timer = cx.background_executor().timer(Duration::from_millis(500));
                    state.timer = Some(cx.spawn(async move |state, cx| {
                        timer.await;
                        let _ = state.update(cx, |state, cx| {
                            state.visible = true;
                            cx.notify();
                        });
                    }));
                } else {
                    state.timer = None;
                    if state.visible {
                        state.visible = false;
                        cx.notify();
                    }
                }
            });
        });
        trigger.when(visible, |el| {
            el.child(
                canvas(
                    move |bounds, window, app| {
                        let hit = bounds.intersect(&window.content_mask().bounds);
                        if hit.is_empty() || !hit.contains(&window.mouse_position()) {
                            return;
                        }
                        let mut bubble = anchored()
                            .anchor(Anchor::BottomCenter)
                            .attach(bounds, Anchor::TopCenter)
                            .offset(point(px(0.0), px(-TOOLTIP_GAP)))
                            .child(
                                tooltip_bubble(label, theme)
                                    .shadow(crate::theme_shadow(theme, "--affine-shadow-1"))
                                    .snapshot(
                                        snapshot_id.clone(),
                                        Some(ui::snap_id!("desktop.shell.root")),
                                    )
                                    .snapshot_text(label),
                            )
                            .into_any_element();
                        bubble.layout_as_root(AvailableSpace::min_size(), window, app);
                        window.defer_draw(bubble, point(px(0.0), px(0.0)), 0, None);
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            )
        })
    }
}
