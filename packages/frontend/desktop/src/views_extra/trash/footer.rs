//! Bar below a trashed document that restores it or deletes it permanently.

use std::{collections::HashMap, rc::Rc};

use affine_i18n::Key;
use ui::{
    Anchor, AnyElement, App, ClickEvent, Context, Entity, EntityId, FocusHandle, Focusable,
    FontWeight, Global, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    StatefulInteractiveElement, Styled, WeakEntity, Window, anchored, deferred, div, point, px,
    svg,
};
use ui_i18n::Locale;
use ui_tokens::FONT_SANS;

use super::{TrashConfirmations, TrashControls, TrashSelection, is_activation_key};
use crate::{
    DesktopFlexExt, DesktopPalette,
    confirm_modal::{ConfirmIds, ConfirmModal, float_confirm},
    peek_view::{TOOLTIP_GAP, tooltip_bubble},
    views_extra::PaneLocation,
    workbench::DesktopShellView,
};

/// Height of the bar: a 1 px top border, 14 px padding and 36 px buttons.
pub(crate) const TRASH_FOOTER_HEIGHT: f32 = 65.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FooterAction {
    Restore,
    Delete,
}

struct TrashFooterUi {
    restore_focus: FocusHandle,
    delete_focus: FocusHandle,
    hovered: Option<FooterAction>,
}

impl TrashFooterUi {
    fn new(app: &mut App) -> Self {
        Self {
            restore_focus: app.focus_handle().tab_stop(true),
            delete_focus: app.focus_handle().tab_stop(true),
            hovered: None,
        }
    }
}

#[derive(Default)]
struct TrashFooterFocus(HashMap<EntityId, (PaneLocation, WeakEntity<TrashFooterUi>)>);

impl Global for TrashFooterFocus {}

impl DesktopShellView {
    pub(crate) fn move_trash_footer_focus(
        &self,
        reverse: bool,
        from_preview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !cx.has_global::<TrashFooterFocus>() {
            return false;
        }
        let Some((location, footer)) = cx.global::<TrashFooterFocus>().0.get(&cx.entity_id())
        else {
            return false;
        };
        if location.pane_index(self) != Some(self.state.split.active_pane)
            || !super::can_manage_trash(self)
            || !location
                .route
                .doc_id()
                .and_then(|doc| self.state.store.get_doc(doc))
                .is_some_and(|entry| entry.meta.trashed)
        {
            return false;
        }
        let Some(footer) = footer.upgrade() else {
            return false;
        };

        let footer = footer.read(cx);
        let target = if from_preview {
            if reverse {
                footer.delete_focus.clone()
            } else {
                footer.restore_focus.clone()
            }
        } else if footer.restore_focus.is_focused(window) {
            if reverse {
                self.focus_handle(cx)
            } else {
                footer.delete_focus.clone()
            }
        } else if footer.delete_focus.is_focused(window) && reverse {
            footer.restore_focus.clone()
        } else {
            return false;
        };
        window.focus(&target, cx);
        true
    }
}

pub(crate) fn render_trash_footer(
    pane_idx: usize,
    doc: &str,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement {
    ui::ViewElement::new(TrashFooter {
        pane_idx,
        doc: doc.to_owned(),
        palette,
        shell: cx.entity(),
    })
}

struct TrashFooter {
    pane_idx: usize,
    doc: String,
    palette: DesktopPalette,
    shell: Entity<DesktopShellView>,
}

impl RenderOnce for TrashFooter {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let Some(location) = PaneLocation::read(self.shell.read(app), self.pane_idx) else {
            return div().into_any_element();
        };
        let selection =
            window.use_keyed_state(location.key("desktop.trash.footer.state"), app, |_, _| {
                TrashSelection::default()
            });
        let ui_state =
            window.use_keyed_state(location.key("desktop.trash.footer.ui"), app, |_, app| {
                TrashFooterUi::new(app)
            });
        super::ensure_trash_role_loaded(&self.shell, app);
        let shell = self.shell.read(app);
        let writable = super::can_manage_trash(shell);
        if writable && self.pane_idx == shell.state.split.active_pane {
            let footers = &mut app.default_global::<TrashFooterFocus>().0;
            footers.retain(|_, (_, footer)| footer.upgrade().is_some());
            footers.insert(
                self.shell.entity_id(),
                (location.clone(), ui_state.downgrade()),
            );
        }
        let controls = TrashControls {
            shell: self.shell.clone(),
            location,
            selection,
        };
        let palette = self.palette;
        let shell = self.shell.read(app);
        let locale = shell.state.locale();
        let theme = shell.state.theme;
        let pending = controls.selection.read(app).pending.is_some();
        let show_confirm = pending
            && self.pane_idx == shell.state.split.active_pane
            && app.has_global::<TrashConfirmations>()
            && app
                .global::<TrashConfirmations>()
                .owns(self.shell.entity_id(), &controls.selection);

        let (restore_focus, delete_focus, hovered) = {
            let state = ui_state.read(app);
            (
                state.restore_focus.clone(),
                state.delete_focus.clone(),
                state.hovered,
            )
        };
        let active_tooltip = if show_confirm {
            None
        } else {
            hovered.or_else(|| {
                if !writable {
                    None
                } else if restore_focus.is_focused(window) {
                    Some(FooterAction::Restore)
                } else if delete_focus.is_focused(window) {
                    Some(FooterAction::Delete)
                } else {
                    None
                }
            })
        };

        let build_button =
            |kind: FooterAction,
             (id, snapshot): (&'static str, ui::SnapshotId),
             (tooltip_id, tooltip_snapshot): (&'static str, ui::SnapshotId),
             label: &'static str,
             icon: &'static [u8],
             fill,
             focus: FocusHandle,
             action: Option<Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>>| {
                let ui_hover = ui_state.clone();
                let mut button = div()
                    .id(id)
                    .snapshot(snapshot, Some(ui::snap_id!("desktop.trash.footer")))
                    .relative()
                    .flex()
                    .flex_shrink(0.0)
                    .items_center()
                    .justify_center()
                    .h(px(36.0))
                    .px(px(16.0))
                    .py(px(6.0))
                    .border_2()
                    .border_color(ui::transparent_black())
                    .rounded(px(8.0))
                    .bg(fill)
                    .child(
                        svg()
                            .data(icon)
                            .size(px(20.0))
                            .flex_shrink(0.0)
                            .text_color(ui::white()),
                    );
                button.interactivity().on_hover(move |inside, _, app| {
                    ui_hover.update(app, |state, cx| {
                        let next = if *inside {
                            Some(kind)
                        } else if state.hovered == Some(kind) {
                            None
                        } else {
                            return;
                        };
                        if state.hovered != next {
                            state.hovered = next;
                            cx.notify();
                        }
                    });
                });
                if writable {
                    let focus_ring = palette.text_primary;
                    button = button
                        .track_focus(&focus)
                        .tab_stop(true)
                        .snapshot_focused(focus.is_focused(window))
                        .focus_visible(move |style| style.border_color(focus_ring))
                        .cursor_pointer()
                        .hover(move |style| style.bg(fill).opacity(0.9));
                    if let Some(action) = action {
                        let on_click = Rc::clone(&action);
                        let on_key = Rc::clone(&action);
                        button = button
                            .on_click(move |event, window, app| on_click(event, window, app))
                            .on_key_down(move |event, window, app| {
                                if is_activation_key(event) {
                                    window.prevent_default();
                                    app.stop_propagation();
                                    if !event.is_held {
                                        on_key(&ClickEvent::default(), window, app);
                                    }
                                } else if event.keystroke.key == "tab"
                                    && event.keystroke.modifiers.number_of_modifiers() == 0
                                {
                                    window.focus_next(app);
                                    window.prevent_default();
                                    app.stop_propagation();
                                }
                            });
                    }
                } else {
                    button = button.opacity(0.55);
                }
                if active_tooltip == Some(kind) {
                    button = button.child(
                        div()
                            .absolute()
                            .top(px(-2.0))
                            .left(ui::relative(0.5))
                            .child(deferred(
                                anchored()
                                    .anchor(Anchor::BottomCenter)
                                    .offset(point(px(0.0), px(-TOOLTIP_GAP)))
                                    .child(
                                        tooltip_bubble(label, theme)
                                            .id(tooltip_id)
                                            .snapshot(
                                                tooltip_snapshot,
                                                Some(ui::snap_id!("desktop.shell.root")),
                                            )
                                            .snapshot_text(label),
                                    ),
                            )),
                    );
                }
                button
            };

        let restore_action: Option<Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>> =
            writable.then(|| {
                let id = self.doc.clone();
                Rc::new(controls.restore(move |_| vec![id.clone()], true))
                    as Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>
            });
        let delete_action: Option<Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>> =
            writable.then(|| {
                Rc::new(controls.action(move |selection, _| {
                    selection.pending = Some(vec![self.doc.clone()]);
                    None
                })) as Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>
            });

        let restore = build_button(
            FooterAction::Restore,
            (
                "desktop.trash.footer.restore",
                ui::snap_id!("desktop.trash.footer.restore"),
            ),
            (
                "desktop.trash.footer.restore.tooltip",
                ui::snap_id!("desktop.trash.footer.restore.tooltip"),
            ),
            Key::ShellWorkbenchRestoreIt.t(locale),
            ui_tokens::icons::RESET.svg.as_bytes(),
            palette.accent,
            restore_focus,
            restore_action,
        );
        let delete = build_button(
            FooterAction::Delete,
            (
                "desktop.trash.footer.delete",
                ui::snap_id!("desktop.trash.footer.delete"),
            ),
            (
                "desktop.trash.footer.delete.tooltip",
                ui::snap_id!("desktop.trash.footer.delete.tooltip"),
            ),
            Key::ShellWorkbenchDeletePermanently.t(locale),
            ui_tokens::icons::DELETE_PERMANENTLY.svg.as_bytes(),
            palette.danger,
            delete_focus,
            delete_action,
        );

        let mut footer = div()
            .id("desktop.trash.footer")
            .snapshot(
                ui::snap_id!("desktop.trash.footer"),
                Some(ui::snap_id!("desktop.workbench")),
            )
            .flex()
            .flex_shrink(0.0)
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .w_full()
            .h(px(TRASH_FOOTER_HEIGHT))
            .px(px(20.0))
            .overflow_hidden()
            .border_t_1()
            .border_color(palette.border)
            .bg(palette.bg_canvas)
            .font_family(FONT_SANS)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(15.0))
                    .line_height(px(24.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_secondary)
                    .child(Key::ShellLabelsTrashFooterHint.t(locale)),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink(0.0)
                    .items_center()
                    .justify_center()
                    .gap(px(16.0))
                    .child(restore)
                    .child(delete),
            );
        if show_confirm {
            footer = footer.child(confirmation(window, app, &controls, palette));
        }
        footer.into_any_element()
    }
}

pub(super) fn confirmation(
    window: &mut Window,
    app: &mut App,
    controls: &TrashControls,
    palette: DesktopPalette,
) -> AnyElement {
    let writable = super::can_manage_trash(controls.shell.read(app));
    let buttons = controls
        .selection
        .read(app)
        .confirmation_focus
        .as_ref()
        .map(|f| f.buttons.clone());
    if let Some(buttons) = buttons {
        buttons.settle(writable, window, app);
    }
    let shell = controls.shell.read(app);
    let theme = shell.state.theme;
    let language = &shell.state.display_language;
    let locale = Locale::parse(language);
    let state = controls.selection.read(app);
    let (Some(ids), Some(focus)) = (&state.pending, &state.confirmation_focus) else {
        return div().into_any_element();
    };
    let dismiss = controls.resolve(false);
    let viewport = window.viewport_size();
    let card = ConfirmModal {
        ids: ConfirmIds {
            dialog: "desktop.trash.confirm",
            close: "desktop.trash.confirm.close",
            cancel: "desktop.trash.confirm.cancel",
            confirm: "desktop.trash.confirm.delete",
            close_icon: ui::snap_id!("desktop.trash.confirm.close.icon"),
            title: ui::snap_id!("desktop.trash.confirm.title"),
            body: ui::snap_id!("desktop.trash.confirm.body"),
            description: ui::snap_id!("desktop.trash.confirm.description"),
        },
        title: Key::ShellLabelsTrashDeleteConfirmTitle.t(locale).into(),
        description: crate::locale_format::permanent_delete_description(locale, ids.len()).into(),
        confirm_label: Key::ShellLabelsTrashDeleteConfirmAction.t(locale).into(),
        language,
        writable,
        focus: &focus.buttons,
        scroll: &focus.scroll,
        entity: controls.shell.entity_id(),
        viewport: (viewport.width.into(), viewport.height.into()),
        theme,
        palette,
        dismiss: dismiss.clone(),
        confirm: controls.resolve(true),
    }
    .render(Some(window));
    float_confirm(
        div().id("desktop.trash.confirm.layer"),
        "desktop.trash.confirm.backdrop",
        card,
        (palette, viewport),
        (&dismiss, false),
    )
}
