use std::collections::BTreeMap;

use affine_client::{
    AccessibilityBounds, AccessibilityNode, AccessibilityRole, AccessibilityState,
};
use playground::{
    PlaygroundView,
    block_flow::{FlowBlock, FlowRect},
    database::{DatabaseAccessibility, DatabaseHitKind},
};

pub(crate) const DATABASE_PREFIX: &str = "mobile.page.database.";

pub(crate) fn database_id(editor_id: u64, generation: u64, block_id: &str) -> String {
    format!(
        "{DATABASE_PREFIX}{editor_id}.{generation}.{}:{block_id}",
        block_id.len()
    )
}

pub(crate) fn database_action(
    id: &str,
    editor_id: u64,
    generation: u64,
) -> Option<(&str, DatabaseHitKind)> {
    let id = id.strip_prefix(DATABASE_PREFIX)?;
    let (editor, id) = id.split_once('.')?;
    let (visit, id) = id.split_once('.')?;
    if editor.parse::<u64>().ok()? != editor_id || visit.parse::<u64>().ok()? != generation {
        return None;
    }
    let (len, id) = id.split_once(':')?;
    let (block, suffix) = id.split_at_checked(len.parse().ok()?)?;
    let action = if suffix == ".add" {
        DatabaseHitKind::AddRow
    } else if let Some(add) = suffix.strip_prefix(".calendar-add.") {
        let (day_index, view_id) = add.split_once('.')?;
        DatabaseHitKind::CalendarNewRow {
            view_id: view_id.into(),
            day_index: day_index.parse().ok()?,
        }
    } else {
        DatabaseHitKind::SwitchView {
            view_id: suffix.strip_prefix(".tab.")?.into(),
        }
    };
    Some((block, action))
}

fn intersect(a: FlowRect, b: FlowRect) -> Option<FlowRect> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let w = a.right().min(b.right()) - x;
    let h = a.bottom().min(b.bottom()) - y;
    (w > 0.0 && h > 0.0).then(|| FlowRect::new(x, y, w, h))
}

pub(crate) struct DatabaseViewport {
    origin: (f32, f32),
    clip: FlowRect,
    scrolled_clip: Option<FlowRect>,
    scroll_x: f32,
}

impl DatabaseViewport {
    pub(crate) fn new(
        editor: &PlaygroundView,
        block: &FlowBlock,
        page_origin: (f32, f32),
        clip: FlowRect,
        scale: f32,
    ) -> Self {
        let origin = (page_origin.0 + block.x, page_origin.1 + block.y);
        let clip = clip.translated(-origin.0, -origin.1);
        let (scrolled_clip, scroll_x) = block.body.code_scroll.map_or((None, 0.0), |scroll| {
            let x = editor
                .overlays()
                .code_scroll_x_for(&block.block_id, scroll)
                .clamp(0.0, scroll.max_x);
            (Some(scroll.area), (x * scale).round() / scale)
        });
        Self {
            origin,
            clip,
            scrolled_clip,
            scroll_x,
        }
    }

    fn local_clip(&self, scrolls_x: bool) -> Option<FlowRect> {
        if scrolls_x && let Some(area) = self.scrolled_clip {
            return intersect(self.clip, area);
        }
        Some(self.clip)
    }

    fn bounds(&self, mut rect: FlowRect, scrolls_x: bool) -> Option<AccessibilityBounds> {
        if scrolls_x {
            rect.x -= self.scroll_x;
        }
        let visible = intersect(rect, self.local_clip(scrolls_x)?)?;
        Some(AccessibilityBounds {
            x: visible.x + self.origin.0,
            y: visible.y + self.origin.1,
            width: visible.w,
            height: visible.h,
        })
    }

    pub(crate) fn action_visible(
        &self,
        data: &DatabaseAccessibility,
        action: &DatabaseHitKind,
    ) -> bool {
        match action {
            DatabaseHitKind::AddRow | DatabaseHitKind::CalendarNewRow { .. } => data
                .new_record
                .as_ref()
                .filter(|hit| &hit.kind == action)
                .and_then(|hit| self.bounds(hit.rect, hit.scrolls_x))
                .is_some(),
            DatabaseHitKind::SwitchView { view_id } => data
                .tabs
                .iter()
                .any(|tab| &tab.id == view_id && self.bounds(tab.rect, false).is_some()),
            _ => false,
        }
    }

    pub(super) fn insert_nodes(
        &self,
        nodes: &mut BTreeMap<String, AccessibilityNode>,
        block: &FlowBlock,
        data: &DatabaseAccessibility,
        root_id: String,
        locale: ui_i18n::Locale,
        focused: Option<&str>,
    ) -> Option<String> {
        let bounds = self.bounds(
            FlowRect::new(0.0, 0.0, block.body.width, block.body.height),
            false,
        )?;
        let mut children = Vec::new();
        let mut insert = |id: String, role, name: String, bounds: AccessibilityBounds, state| {
            children.push(id.clone());
            nodes.insert(
                id.clone(),
                AccessibilityNode {
                    focused: focused == Some(id.as_str()),
                    id,
                    role,
                    name,
                    value: None,
                    state,
                    bounds,
                    children: Vec::new(),
                },
            );
        };
        for tab in &data.tabs {
            if let Some(bounds) = self.bounds(tab.rect, false) {
                insert(
                    format!("{root_id}.tab.{}", tab.id),
                    AccessibilityRole::Tab,
                    tab.label.clone(),
                    bounds,
                    AccessibilityState {
                        selected: tab.selected,
                        ..AccessibilityState::default()
                    },
                );
            }
        }
        if let Some(clip) = self.local_clip(true) {
            let unscrolled = clip.translated(self.scroll_x, 0.0);
            data.visit_table_cells(unscrolled, |cell| {
                let Some(bounds) = self.bounds(cell.rect, true) else {
                    return;
                };
                let (id, name, checked) = if let Some(row) = cell.row_id {
                    let (name, checked) = block.body.database_cell_accessibility(&cell);
                    if name.trim().is_empty() && checked.is_none() {
                        return;
                    }
                    let group = cell.group.unwrap_or_default();
                    let id = format!(
                        "{root_id}.cell.{}:{group}{}:{row}{}",
                        group.len(),
                        row.len(),
                        cell.column_id
                    );
                    let name = if checked.is_some() {
                        cell.header.into()
                    } else {
                        name
                    };
                    (id, name, checked)
                } else {
                    (
                        format!("{root_id}.column.{}", cell.column_id),
                        cell.header.into(),
                        None,
                    )
                };
                insert(
                    id,
                    AccessibilityRole::Document,
                    name,
                    bounds,
                    AccessibilityState {
                        checked,
                        ..AccessibilityState::default()
                    },
                );
            });
        }
        if let Some(hit) = data.new_record.as_ref()
            && let Some(bounds) = self.bounds(hit.rect, hit.scrolls_x)
        {
            let id = match &hit.kind {
                DatabaseHitKind::CalendarNewRow { view_id, day_index } => {
                    format!("{root_id}.calendar-add.{day_index}.{view_id}")
                }
                _ => format!("{root_id}.add"),
            };
            insert(
                id,
                AccessibilityRole::Button,
                DatabaseAccessibility::new_record_name(&hit.kind, locale).into(),
                bounds,
                AccessibilityState::default(),
            );
        }
        let name = self
            .bounds(data.title_rect, false)
            .map_or_else(String::new, |_| data.title.clone());
        nodes.insert(
            root_id.clone(),
            AccessibilityNode {
                id: root_id.clone(),
                role: AccessibilityRole::Region,
                name,
                value: None,
                state: AccessibilityState::default(),
                focused: focused == Some(root_id.as_str()),
                bounds,
                children,
            },
        );
        Some(root_id)
    }
}
