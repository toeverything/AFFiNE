//! Evidence that a host adds to a recorded frame: text metrics and semantic
//! states. The key, the surfaces, and the box of an element stay as the
//! renderer recorded them.

use std::collections::BTreeMap;

use crate::{DebugElementSnapshot, FrameElements, SnapshotRect, StateValue, TextMetrics, frame_key};

/// The parts of one element that evidence can change.
pub struct ElementEvidence<'a> {
  pub bounds: SnapshotRect,
  pub text_metrics: &'a mut Option<TextMetrics>,
  pub state: &'a mut BTreeMap<String, StateValue>,
}

impl FrameElements {
  /// The evidence of the element with `local_id` in exactly the surfaces
  /// `surface`, or `None` when the frame has no such element.
  pub fn evidence_mut(&mut self, surface: &[String], local_id: &str) -> Option<ElementEvidence<'_>> {
    let el = self.entries.get_mut(&frame_key(surface, local_id))?;
    Some(ElementEvidence {
      bounds: el.bounds,
      text_metrics: &mut el.text_metrics,
      state: &mut el.state,
    })
  }

  /// Removes the elements whose local ID starts with `prefix` and returns
  /// them in key order. A repeated key stays in the repeated keys.
  pub fn take_local_prefix(&mut self, prefix: &str) -> Vec<DebugElementSnapshot> {
    let keys: Vec<String> = self
      .entries
      .iter()
      .filter(|(_, el)| el.local_id().starts_with(prefix))
      .map(|(key, _)| key.clone())
      .collect();
    keys.iter().filter_map(|key| self.entries.remove(key)).collect()
  }
}
