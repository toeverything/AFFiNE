//! Extract page-scoped Edgeless remote collaborator cursors and element selections
//! from pre-decoded `RoomAwareness` payloads (zero JSON parsing per paint frame).

use crate::{PlaygroundView, theme::Palette};

use super::EdgelessRemotePeer;

impl PlaygroundView {
    /// Build deterministic Edgeless remote presence snapshots from the current room awareness.
    /// Reads BlockSuite `selectionV2` entries of type `"cursor"` (`{ x, y }`) and `"surface"`
    /// (`{ elements: [...] }`) strictly scoped to `self.page_id`, so peers on another page
    /// never leak onto the active canvas.
    pub(crate) fn edgeless_remote_peers(&self, palette: &Palette) -> Vec<EdgelessRemotePeer> {
        const FALLBACK_COLORS: [&str; 8] = [
            "--affine-multi-players-purple",
            "--affine-multi-players-magenta",
            "--affine-multi-players-red",
            "--affine-multi-players-orange",
            "--affine-multi-players-green",
            "--affine-multi-players-blue",
            "--affine-multi-players-brown",
            "--affine-multi-players-grey",
        ];
        let Some(page_id) = self.page_id.as_deref() else {
            return Vec::new();
        };
        let awareness = &self.state.awareness;
        awareness
            .active_remote_clients()
            .into_iter()
            .filter_map(|client_id| {
                let payload = awareness.get_payload_ref(client_id)?;
                let color = self.theme.css_color(&payload.color).unwrap_or_else(|| {
                    let fallback = FALLBACK_COLORS[(client_id % 8) as usize];
                    self.theme.css_var(fallback).unwrap_or(palette.brand)
                });
                let mut cursor_world: Option<(f32, f32)> = None;
                let mut selected_ids: Vec<String> = Vec::new();

                for (key, selections) in &payload.selection_v2 {
                    let matches_page = key.as_str() == page_id
                        || key
                            .rsplit_once(':')
                            .is_some_and(|(store, id)| store == page_id && !id.is_empty());
                    if !matches_page {
                        continue;
                    }
                    for val in selections {
                        match val.get("type").and_then(|t| t.as_str()) {
                            Some("cursor") => {
                                if let (Some(x), Some(y)) = (
                                    val.get("x").and_then(|v| v.as_f64()),
                                    val.get("y").and_then(|v| v.as_f64()),
                                ) && x.is_finite()
                                    && y.is_finite()
                                {
                                    cursor_world = Some((x as f32, y as f32));
                                }
                            }
                            Some("surface") => {
                                if let Some(elems) = val.get("elements").and_then(|e| e.as_array())
                                {
                                    for id in elems.iter().filter_map(|v| v.as_str()) {
                                        if !selected_ids.iter().any(|s| s == id) {
                                            selected_ids.push(id.to_string());
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }

                if cursor_world.is_none() && selected_ids.is_empty() {
                    return None;
                }
                Some(EdgelessRemotePeer {
                    client_id,
                    name: payload.user.name.clone(),
                    color,
                    cursor_world,
                    selected_ids,
                })
            })
            .collect()
    }
}
