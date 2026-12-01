//! The date value of the page header and the shared properties calendar.

use affine_i18n::Key;
use ui::{
    Anchor, App, Entity, EntityId, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, RenderOnce, Styled, Window, anchored, deferred, div, point, px,
};

use crate::{
    DesktopFlexExt, DesktopPalette,
    workbench::{DesktopShellView, page_header::PageHeaderOverlay},
};

use super::{
    Properties, PropertiesLocation, PropertyFocusStop, PropertyTarget,
    custom_rows::{ControlKey, Controls, Menu, Panel, activate, close_menu, date_month},
    property_input::Commit,
};

pub(crate) fn render_page_header_journal_calendar(
    shell: Entity<DesktopShellView>,
    overlay: &PageHeaderOverlay,
    focus: FocusHandle,
    palette: DesktopPalette,
    value: String,
    commit: Commit,
) -> impl IntoElement {
    let target = PropertyTarget {
        workspace: overlay.workspace_id.clone(),
        pane: Some((overlay.pane_id, overlay.tab_id)),
        doc: overlay.doc_id.clone(),
    };
    ui::ViewElement::new(JournalCalendar {
        properties: Properties::new(
            shell,
            target.doc.clone(),
            target.workspace.clone(),
            "page-header-journal-calendar".into(),
            PropertiesLocation::PageHeader,
            true,
            palette,
        ),
        target,
        instance: overlay.instance_id(),
        focus,
        value,
        commit,
    })
}

struct JournalCalendar {
    properties: Properties,
    target: PropertyTarget,
    instance: EntityId,
    focus: FocusHandle,
    value: String,
    commit: Commit,
}

impl RenderOnce for JournalCalendar {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let controls = window.use_keyed_state(
            super::keyed_id("page-header-journal-calendar", (self.instance, &self.value)),
            app,
            |_, cx| {
                let today = &self.properties.shell.read(cx).state.today_date;
                let month = date_month(&self.value)
                    .or_else(|| date_month(today))
                    .unwrap_or_default();
                let mut anchor = PropertyFocusStop::new(cx);
                anchor.handle = self.focus;
                let mut controls = Controls::default();
                controls.menu = Some((Menu::Journal(month), anchor));
                controls
            },
        );
        let mut stops = Vec::new();
        let Some((Menu::Journal(month), _)) = controls.read(app).menu.as_ref() else {
            return div().into_any_element();
        };
        let month = *month;
        Panel {
            properties: &self.properties,
            target: &self.target,
            controls,
            stops: &mut stops,
            window,
            app,
        }
        .date_menu(&self.value, self.commit, month)
        .into_any_element()
    }
}

pub(super) struct DateValue {
    pub(super) properties: Properties,
    pub(super) target: PropertyTarget,
    pub(super) id: String,
    pub(super) value: String,
    pub(super) commit: Commit,
}

impl RenderOnce for DateValue {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let Self {
            properties,
            target,
            id,
            value,
            commit,
        } = self;
        let state = &properties.shell.read(app).state;
        let locale = state.locale();
        let month = date_month(&value)
            .or_else(|| date_month(&state.today_date))
            .unwrap_or_default();
        let date = crate::locale_format::calendar_date(locale, &value);
        let color = if date.is_some() {
            properties.palette.text_primary
        } else {
            properties.palette.text_muted
        };
        let label = date.unwrap_or_else(|| Key::DocPageHeaderEmpty.t(locale).to_owned());
        let controls = window.use_keyed_state(
            properties.custom_key(&target, ControlKey::Field(&id, "calendar.state")),
            app,
            |_, _| Controls::default(),
        );
        let open = controls.read(app).menu.clone();
        let mut stops = Vec::new();
        let mut panel = Panel {
            properties: &properties,
            target: &target,
            controls: controls.clone(),
            stops: &mut stops,
            window,
            app,
        };
        let (button, stop) = panel.control(ControlKey::Field(&id, "date"), label.clone(), None);
        let open_controls = controls.clone();
        let anchor = stop.clone();
        let button = activate(
            button.w_full().text_color(color).snapshot_text(label),
            stop,
            move |_, app| {
                open_controls.update(app, |state, cx| {
                    state.menu = state.menu.is_none().then(|| {
                        (
                            Menu::Date {
                                id: id.clone(),
                                month,
                            },
                            anchor.clone(),
                        )
                    });
                    cx.notify();
                });
            },
        );
        let mut root = div().flex_1().min_w_0().child(button);
        if let Some((Menu::Date { month, .. }, anchor)) = open
            && let Some(bounds) = anchor.bounds.get()
        {
            let outside = controls.clone();
            let popup = panel
                .custom_date_menu(&value, commit, month)
                .on_mouse_down_out(move |event, window, app| {
                    if !anchor
                        .bounds
                        .get()
                        .is_some_and(|b| b.contains(&event.position))
                    {
                        close_menu(&outside, window, app);
                    }
                });
            root = root.child(
                deferred(
                    anchored()
                        .attach(bounds, Anchor::BottomLeft)
                        .offset(point(px(0.0), px(4.0)))
                        .child(popup),
                )
                .priority(2),
            );
        }
        root.on_key_down(move |event: &KeyDownEvent, window, app| {
            if event.keystroke.key == "escape" && close_menu(&controls, window, app) {
                window.prevent_default();
                app.stop_propagation();
            }
        })
    }
}
