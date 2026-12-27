//! Edit a page header property with the menu of the properties sidebar.

use affine_store::workspace_db::DocCustomPropertyInfoRow;
use ui::{
    App, Entity, EntityId, FocusHandle, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    Window,
};

use super::{
    Properties, PropertiesLocation, PropertyFocusStop, PropertyTarget,
    custom_rows::{Controls, Menu, Panel, Row, discard_menu},
};
use crate::{
    DesktopPalette,
    workbench::{DesktopShellView, page_header::PageHeaderOverlay},
};

pub(crate) fn render_page_header_property_editor(
    shell: Entity<DesktopShellView>,
    overlay: &PageHeaderOverlay,
    focus: FocusHandle,
    palette: DesktopPalette,
    definition: Option<DocCustomPropertyInfoRow>,
) -> impl IntoElement {
    let target = PropertyTarget {
        workspace: overlay.workspace_id.clone(),
        pane: Some((overlay.pane_id, overlay.tab_id)),
        doc: overlay.doc_id.clone(),
    };
    ui::ViewElement::new(PropertyEditor {
        properties: Properties::new(
            shell,
            target.doc.clone(),
            target.workspace.clone(),
            "page-header-property-editor".into(),
            PropertiesLocation::PageHeader,
            true,
            palette,
        ),
        target,
        instance: overlay.instance_id(),
        focus,
        definition,
    })
}

struct PropertyEditor {
    properties: Properties,
    target: PropertyTarget,
    instance: EntityId,
    focus: FocusHandle,
    definition: Option<DocCustomPropertyInfoRow>,
}

impl RenderOnce for PropertyEditor {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let locale = self.properties.shell.read(app).state.locale();
        let controls = window.use_keyed_state(
            super::keyed_id("page-header-property-editor", self.instance),
            app,
            |_, cx| {
                let mut anchor = PropertyFocusStop::new(cx);
                anchor.handle = self.focus.clone();
                let mut state = Controls::default();
                state.menu = self
                    .definition
                    .as_ref()
                    .map(|definition| (Menu::Edit(definition.id.clone()), anchor));
                state
            },
        );
        let open = controls.read(app).menu.clone();
        let mut stops = Vec::new();
        let mut panel = Panel {
            properties: &self.properties,
            target: &self.target,
            controls: controls.clone(),
            stops: &mut stops,
            window,
            app,
        };
        let row = self
            .definition
            .as_ref()
            .and_then(|info| Row::new(info, "", locale));
        let content = row.and_then(|row| match open {
            Some((Menu::Edit(_), _)) => Some(panel.edit_menu(row)),
            Some((Menu::Delete(_), _)) => Some(panel.delete_menu(row)),
            _ => None,
        });
        let content = content.map(|menu| {
            super::visibility_menu::attach_menu_arrow_keys(menu.track_focus(&self.focus), stops)
        });
        if content.is_none() {
            if row.is_none() {
                discard_menu(&controls, app);
            }
            let shell = self.properties.shell.clone();
            let instance = self.instance;
            window.defer(app, move |window, app| {
                shell.update(app, |shell, cx| {
                    if shell
                        .page_header_overlay
                        .as_ref()
                        .is_some_and(|overlay| overlay.instance_id() == instance)
                    {
                        shell.close_page_header_overlay(window, cx);
                    }
                });
            });
        }
        ui::div().children(content)
    }
}
