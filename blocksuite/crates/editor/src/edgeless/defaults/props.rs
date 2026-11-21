//! The properties new elements get: recent > setting > default.

use blocksuite_playground_doc::read::ConnectorMode;
use serde_json::{Map, Value};

use super::{EdgelessColor, EdgelessDefaults, EdgelessPropsKey, ShapePreset, merge::merge_into};

/// Default properties of new Edgeless elements for one view.
///
/// `recent` holds the properties changed on the canvas in this session (the toolbar pens,
/// the connector mode, element style edits). It never writes back into `settings`, the
/// persisted [`EdgelessDefaults`] a host injects; `resolved` is `settings` with `recent`
/// over it and is what creation reads.
#[derive(Clone, Debug)]
pub struct EdgelessProps {
    settings: EdgelessDefaults,
    recent: Value,
    resolved: EdgelessDefaults,
    /// The shape the shape tool used last.
    last_shape: Option<ShapePreset>,
}

impl Default for EdgelessProps {
    fn default() -> Self {
        Self {
            settings: EdgelessDefaults::default(),
            recent: Value::Object(Map::new()),
            resolved: EdgelessDefaults::default(),
            last_shape: None,
        }
    }
}

impl EdgelessProps {
    pub fn settings(&self) -> &EdgelessDefaults {
        &self.settings
    }

    pub fn resolved(&self) -> &EdgelessDefaults {
        &self.resolved
    }

    /// Replace the persisted settings. Properties changed in this session stay on top.
    pub fn set_settings(&mut self, settings: EdgelessDefaults) {
        self.settings = settings;
        self.resolved = self.settings.patched(&self.recent);
    }

    /// Remember properties used on the canvas (`recordLastProps`). `patch` is a partial
    /// group JSON; leaves that fail the schema are ignored when resolving.
    pub fn record(&mut self, key: EdgelessPropsKey, patch: Value) {
        if !patch.as_object().is_some_and(|fields| !fields.is_empty()) {
            return;
        }
        let mut wrapped = Map::new();
        wrapped.insert(key.as_str().to_owned(), patch);
        merge_into(&mut self.recent, &Value::Object(wrapped));
        self.resolved = self.settings.patched(&self.recent);
    }

    pub fn last_shape(&self) -> Option<ShapePreset> {
        self.last_shape
    }

    pub fn record_shape(&mut self, shape: ShapePreset) {
        self.last_shape = Some(shape);
    }

    pub fn connector_mode(&self) -> ConnectorMode {
        self.resolved.connector.mode
    }

    pub fn record_connector_mode(&mut self, mode: ConnectorMode) {
        self.record(
            EdgelessPropsKey::Connector,
            serde_json::json!({ "mode": mode as u8 }),
        );
    }

    /// Color and line width of the brush or the highlighter.
    pub fn pen(&self, highlighter: bool) -> (&EdgelessColor, f64) {
        if highlighter {
            let props = &self.resolved.highlighter;
            (&props.color, props.line_width.get())
        } else {
            let props = &self.resolved.brush;
            (&props.color, props.line_width.get())
        }
    }

    pub fn record_pen(&mut self, highlighter: bool, patch: Value) {
        let key = if highlighter {
            EdgelessPropsKey::Highlighter
        } else {
            EdgelessPropsKey::Brush
        };
        self.record(key, patch);
    }
}
