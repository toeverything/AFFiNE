use std::{cell::Cell, collections::HashMap, rc::Rc};

use ui::{
    App, Bounds, Context, Entity, EntityId, FocusHandle, Global, IntoElement, Pixels, Styled,
    WeakEntity, Window, canvas, px,
};

use super::PropertiesScrollState;
use crate::workbench::DesktopShellView;

#[derive(Clone)]
pub(super) struct PropertyFocusStop {
    pub(super) handle: FocusHandle,
    pub(super) bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(super) enabled: Rc<Cell<bool>>,
}

impl PropertyFocusStop {
    pub(super) const BORDER_WIDTH: f32 = 1.0;

    pub(super) fn new(app: &App) -> Self {
        Self {
            handle: app.focus_handle().tab_stop(true),
            bounds: Rc::default(),
            enabled: Rc::new(Cell::new(true)),
        }
    }

    pub(super) fn set_tab_stop(&self, enabled: bool) -> FocusHandle {
        self.enabled.set(enabled);
        self.handle.clone().tab_stop(enabled)
    }

    pub(super) fn effective_handle(&self) -> FocusHandle {
        self.handle.clone().tab_stop(self.enabled.get())
    }

    pub(super) fn measure(&self) -> impl IntoElement + use<> {
        let position = self.bounds.clone();
        canvas(
            move |bounds, _, _| position.set(Some(bounds)),
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0()
        // The probe starts inside the control border. Measure its outer edges.
        .top(px(-Self::BORDER_WIDTH))
        .bottom(px(-Self::BORDER_WIDTH))
    }
}

struct MountedProperties {
    scroll: WeakEntity<PropertiesScrollState>,
    stops: Vec<PropertyFocusStop>,
}

#[derive(Default)]
struct PropertiesFocus(HashMap<(EntityId, bool), MountedProperties>);

impl Global for PropertiesFocus {}

impl DesktopShellView {
    pub(crate) fn move_properties_focus(
        &self,
        anchor: &FocusHandle,
        dialog: bool,
        reverse: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !cx.has_global::<PropertiesFocus>() {
            return false;
        }
        let Some(properties) = cx
            .global::<PropertiesFocus>()
            .0
            .get(&(cx.entity_id(), dialog))
        else {
            return false;
        };
        let stops = &properties.stops;
        // Check the current frame so a closed dialog cannot keep its old stops.
        if stops.is_empty() || !anchor.contains(&stops[0].handle, window) {
            return false;
        }
        let current = dialog
            .then(|| stops.iter().position(|stop| stop.handle.is_focused(window)))
            .flatten();
        let target = match (current, reverse) {
            (Some(index), false) => stops.get(index + 1),
            (Some(index), true) => index.checked_sub(1).and_then(|index| stops.get(index)),
            (None, false) => stops.first(),
            (None, true) => stops.last(),
        };
        target
            .map_or(anchor, |stop| &stop.handle)
            .clone()
            .focus(window, cx);
        true
    }
}

pub(super) fn mount_properties_focus(
    shell: EntityId,
    dialog: bool,
    scroll: &Entity<PropertiesScrollState>,
    stops: Vec<PropertyFocusStop>,
    app: &mut App,
) {
    let mounted = &mut app.default_global::<PropertiesFocus>().0;
    mounted.retain(|_, properties| properties.scroll.upgrade().is_some());
    mounted.insert(
        (shell, dialog),
        MountedProperties {
            scroll: scroll.downgrade(),
            stops,
        },
    );
}
