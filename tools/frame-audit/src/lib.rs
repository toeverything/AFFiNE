//! Renderer-independent frame snapshots and UI audit rules.
//!
//! A renderer records one laid-out frame as a [`FrameSnapshot`]: every
//! element's post-layout bounds, clip (`content_mask`), opacity,
//! interactivity, radii and `#[track_caller]` callsite, plus optional
//! evidence (text metrics, roles, cursors, footer slots, real hit-test
//! receivers). [`audit_frame_snapshot`] checks it against deterministic
//! geometry and interaction rules ([`rules`]). The crate depends on `serde`
//! only, so the native UI crate, headless harnesses and server-side tooling
//! share one schema and one engine.
//!
//! Rules that need evidence only run on elements that opt in (a baseline
//! group, a footer slot, a role, a cursor), and an opted-in element without
//! the evidence its rule needs is itself a violation.
//!
//! A host can draw several surfaces in one frame (side-by-side panes, a
//! centered peek, overlays). Each element keeps the ID it gave
//! (`local_id`) and the ordered surface segments around it (`surface`), and
//! the frame keys it by `<segment>/.../<local_id>` (just `local_id` outside
//! every surface). A key that one frame records twice is a fault
//! ([`rules::DUPLICATE_SNAPSHOT_ID`]), never a silent overwrite.
//! [`FrameSnapshot::resolve`] finds an element by its key, or by a local ID
//! that exactly one surface holds.

use std::{
  collections::{BTreeMap, btree_map},
  fmt,
  ops::Index,
  panic::Location,
};

use serde::{Deserialize, Serialize};

mod audit;
mod evidence;
mod state;

pub use audit::{audit_frame_snapshot, rules};
pub use evidence::ElementEvidence;
pub use state::StateValue;

/// Separates the surface segments and the local ID in a frame key.
pub const SURFACE_SEPARATOR: char = '/';

/// Logical pixel rectangle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SnapshotRect {
  pub x: f32,
  pub y: f32,
  pub width: f32,
  pub height: f32,
}

impl SnapshotRect {
  #[inline]
  pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
    Self { x, y, width, height }
  }

  #[inline]
  pub fn right(&self) -> f32 {
    self.x + self.width
  }

  #[inline]
  pub fn bottom(&self) -> f32 {
    self.y + self.height
  }

  #[inline]
  pub fn center_y(&self) -> f32 {
    self.y + self.height / 2.0
  }

  #[inline]
  pub fn is_empty(&self) -> bool {
    self.width <= 0.0 || self.height <= 0.0
  }

  #[inline]
  pub fn contains_point(&self, px: f32, py: f32) -> bool {
    px >= self.x && px <= self.right() && py >= self.y && py <= self.bottom()
  }
}

/// A violation reported by [`audit_frame_snapshot`]; `rule` is one of
/// [`rules::ALL`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditViolation {
  pub rule: String,
  pub element_id: String,
  pub callsite: String,
  pub message: String,
}

/// What an element is, for the rules that depend on it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElementRole {
  #[default]
  Generic,
  Divider,
  /// Popover, menu, tooltip or hover card floating above the page.
  Overlay,
  /// Editable text field (justifies a text cursor).
  Input,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CursorStyle {
  Default,
  Pointer,
  Text,
  Grab,
  NotAllowed,
  /// Drags a vertical edge sideways (a column or pane resize handle).
  ResizeColumn,
  /// Drags a horizontal edge up or down (a row resize handle).
  ResizeRow,
}

/// Laid-out text evidence in absolute logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TextMetrics {
  /// Y of the first line's baseline.
  pub first_baseline: f32,
  /// Box of the first line.
  pub first_line: SnapshotRect,
  pub line_count: u32,
  /// The text did not fit its box (clipped or ellipsized).
  #[serde(default)]
  pub overflowed: bool,
  /// Ellipsis is the intended presentation.
  #[serde(default)]
  pub ellipsis_allowed: bool,
}

/// Membership in a wrapping footer button row.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FooterSlot {
  pub group: String,
  /// 0 is the primary action; larger is less important.
  pub priority: u32,
}

/// Which element the renderer's own hit test delivered a point to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HitProbe {
  pub x: f32,
  pub y: f32,
  /// Topmost element receiving pointer events at `(x, y)`, if any.
  pub receiver: Option<String>,
}

/// What an element looks like on screen, apart from its layout box.
///
/// Each optional value is `None` when the renderer did not measure it or the
/// style of the element does not set it. `None` never means zero. Compare
/// renderers through this struct and not through the layout fields.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PaintSnapshot {
  /// Window-space box around the painted element: the layout box through
  /// the paint transformation. Equal to the layout box without one.
  pub bounds: SnapshotRect,
  /// 2D paint transformation `[a, b, c, d, tx, ty]`, which maps
  /// `(x, y)` to `(a * x + c * y + tx, b * x + d * y + ty)`. `None` for the
  /// identity.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub transform: Option<[f32; 6]>,
  /// Opacity after all enclosing opacities.
  pub opacity: f32,
  /// `[top, right, bottom, left]` in logical pixels.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub padding: Option<[f32; 4]>,
  /// `[top_left, top_right, bottom_right, bottom_left]` in logical pixels.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub corner_radii: Option<[f32; 4]>,
  /// `[top, right, bottom, left]` in logical pixels.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub border_widths: Option<[f32; 4]>,
  /// Solid background color as RGBA.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub bg_rgba: Option<[u8; 4]>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub border_rgba: Option<[u8; 4]>,
  /// Text color as RGBA.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub fg_rgba: Option<[u8; 4]>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub font_size: Option<f32>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub font_weight: Option<u16>,
  /// Line height in logical pixels.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub line_height: Option<f32>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub has_shadow: Option<bool>,
}

impl PaintSnapshot {
  /// The paint of a `layout` box under `transform` with no style values.
  pub fn new(layout: SnapshotRect, transform: Option<[f32; 6]>, opacity: f32) -> Self {
    Self {
      bounds: transform.map_or(layout, |m| transformed_bounds(layout, m)),
      transform,
      opacity,
      ..Self::default()
    }
  }
}

/// The axis-aligned box around the four corners of `rect` mapped through
/// the 2D transform `[a, b, c, d, tx, ty]`.
pub fn transformed_bounds(rect: SnapshotRect, [a, b, c, d, tx, ty]: [f32; 6]) -> SnapshotRect {
  let corners = [
    (rect.x, rect.y),
    (rect.right(), rect.y),
    (rect.right(), rect.bottom()),
    (rect.x, rect.bottom()),
  ]
  .map(|(x, y)| (a * x + c * y + tx, b * x + d * y + ty));
  let (mut x0, mut y0, mut x1, mut y1) = (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
  for (x, y) in corners {
    x0 = x0.min(x);
    y0 = y0.min(y);
    x1 = x1.max(x);
    y1 = y1.max(y);
  }
  SnapshotRect::new(x0, y0, x1 - x0, y1 - y0)
}

/// Structured element snapshot with its `#[track_caller]` origin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DebugElementSnapshot {
  /// Frame key: `<surface segments>/<local_id>`, or `local_id` outside
  /// every surface.
  pub id: String,
  /// The surface segments around the element, outermost first.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub surface: Vec<String>,
  /// The ID that the element gave, unique within its surface.
  #[serde(default)]
  pub local_id: String,
  /// Frame key of the surface that opened the overlay holding the element:
  /// the owner that the host declared, or `"unknown"` when it declared none.
  /// `None` outside overlays.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub owner: Option<String>,
  pub parent_id: Option<String>,
  pub callsite: String,
  /// Layout box. The rules and the renderer's own comparisons read it.
  pub bounds: SnapshotRect,
  pub content_mask: SnapshotRect,
  pub opacity: f32,
  pub interactive: bool,
  pub focused: bool,
  /// Top-left layout radius for the concentric radius rule. Compare
  /// renderers through `paint` instead.
  pub corner_radius: f32,
  /// Top layout padding for the concentric radius rule. Compare renderers
  /// through `paint` instead.
  pub padding: f32,
  pub text: Option<String>,
  #[serde(default)]
  pub role: ElementRole,
  #[serde(default)]
  pub cursor: Option<CursorStyle>,
  /// Text can be selected (justifies a text cursor).
  #[serde(default)]
  pub selectable: bool,
  #[serde(default)]
  pub text_metrics: Option<TextMetrics>,
  /// Elements sharing a group align to the group's main text line.
  #[serde(default)]
  pub baseline_group: Option<String>,
  #[serde(default)]
  pub footer: Option<FooterSlot>,
  /// Where the clips and scroll containers above the element can bring it
  /// into view, when that differs from `content_mask`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub reachable_mask: Option<SnapshotRect>,
  /// What the element looks like on screen, when the renderer measured it.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub paint: Option<PaintSnapshot>,
  /// Semantic states that the host reported, by name. A state that is not
  /// here is unmeasured, never `false`.
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub state: BTreeMap<String, StateValue>,
}

impl DebugElementSnapshot {
  /// A snapshot whose callsite is the caller's `file:line`.
  #[track_caller]
  pub fn new(id: impl Into<String>, bounds: SnapshotRect, content_mask: SnapshotRect) -> Self {
    Self::from_location(id, Location::caller(), bounds, content_mask)
  }

  /// A snapshot whose callsite is a previously captured location.
  pub fn from_location(
    id: impl Into<String>,
    loc: &'static Location<'static>,
    bounds: SnapshotRect,
    content_mask: SnapshotRect,
  ) -> Self {
    let id = id.into();
    Self {
      local_id: id.clone(),
      id,
      surface: Vec::new(),
      owner: None,
      parent_id: None,
      callsite: format!("{}:{}", loc.file(), loc.line()),
      bounds,
      content_mask,
      opacity: 1.0,
      interactive: false,
      focused: false,
      corner_radius: 0.0,
      padding: 0.0,
      text: None,
      role: ElementRole::Generic,
      cursor: None,
      selectable: false,
      text_metrics: None,
      baseline_group: None,
      footer: None,
      reachable_mask: None,
      paint: None,
      state: BTreeMap::new(),
    }
  }

  /// Places the element in `surface` (outermost segment first) and keys it
  /// by the surface and its local ID.
  pub fn with_surface(mut self, surface: Vec<String>) -> Self {
    if self.local_id.is_empty() {
      self.local_id = std::mem::take(&mut self.id);
    }
    self.id = frame_key(&surface, &self.local_id);
    self.surface = surface;
    self
  }

  pub fn with_owner(mut self, owner: impl Into<String>) -> Self {
    self.owner = Some(owner.into());
    self
  }

  pub fn with_paint(mut self, paint: PaintSnapshot) -> Self {
    self.paint = Some(paint);
    self
  }

  /// The ID that the element gave. Snapshots written before surfaces existed
  /// carry no `local_id`, and their key is their local ID.
  pub fn local_id(&self) -> &str {
    if self.local_id.is_empty() {
      &self.id
    } else {
      &self.local_id
    }
  }

  pub fn with_parent(mut self, parent_id: impl Into<String>) -> Self {
    self.parent_id = Some(parent_id.into());
    self
  }

  pub fn with_opacity(mut self, opacity: f32) -> Self {
    self.opacity = opacity;
    self
  }

  pub fn with_interactive(mut self, interactive: bool) -> Self {
    self.interactive = interactive;
    self
  }

  pub fn with_focused(mut self, focused: bool) -> Self {
    self.focused = focused;
    self
  }

  pub fn with_corner_radius(mut self, radius: f32) -> Self {
    self.corner_radius = radius;
    self
  }

  pub fn with_padding(mut self, padding: f32) -> Self {
    self.padding = padding;
    self
  }

  pub fn with_text(mut self, text: impl Into<String>) -> Self {
    self.text = Some(text.into());
    self
  }

  pub fn with_role(mut self, role: ElementRole) -> Self {
    self.role = role;
    self
  }

  pub fn with_cursor(mut self, cursor: CursorStyle) -> Self {
    self.cursor = Some(cursor);
    self
  }

  pub fn with_selectable(mut self, selectable: bool) -> Self {
    self.selectable = selectable;
    self
  }

  pub fn with_text_metrics(mut self, metrics: TextMetrics) -> Self {
    self.text_metrics = Some(metrics);
    self
  }

  pub fn with_baseline_group(mut self, group: impl Into<String>) -> Self {
    self.baseline_group = Some(group.into());
    self
  }

  pub fn with_footer(mut self, group: impl Into<String>, priority: u32) -> Self {
    self.footer = Some(FooterSlot {
      group: group.into(),
      priority,
    });
    self
  }

  pub fn with_reachable_mask(mut self, mask: SnapshotRect) -> Self {
    self.reachable_mask = Some(mask);
    self
  }

  /// Visible to the eye: opacity above [`audit::INVISIBLE_OPACITY`] and a
  /// non-empty box.
  pub fn is_visible(&self) -> bool {
    self.opacity > audit::INVISIBLE_OPACITY && !self.bounds.is_empty()
  }
}

/// The frame key of `local_id` inside `surface`.
pub fn frame_key(surface: &[String], local_id: &str) -> String {
  let mut key = String::with_capacity(surface.iter().map(|s| s.len() + 1).sum::<usize>() + local_id.len());
  for segment in surface {
    key.push_str(segment);
    key.push(SURFACE_SEPARATOR);
  }
  key.push_str(local_id);
  key
}

/// The local ID at the end of frame key `key`, for local IDs that hold no
/// [`SURFACE_SEPARATOR`]. Read [`DebugElementSnapshot::local_id`] when the
/// element is at hand.
pub fn local_id_of(key: &str) -> &str {
  key.rsplit_once(SURFACE_SEPARATOR).map_or(key, |(_, local)| local)
}

/// Why [`FrameSnapshot::resolve`] found no single element.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolveError {
  /// The frame recorded the key `count` times.
  DuplicateSnapshotId {
    key: String,
    count: usize,
  },
  /// A local ID without a surface matches an element in more than one
  /// surface. `candidates` lists their full keys in order.
  AmbiguousTarget {
    target: String,
    candidates: Vec<String>,
  },
  TargetNotFound {
    target: String,
  },
}

impl fmt::Display for ResolveError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::DuplicateSnapshotId { key, count } => {
        write!(f, "DuplicateSnapshotId: the frame recorded {key} {count} times")
      }
      Self::AmbiguousTarget { target, candidates } => {
        write!(
          f,
          "AmbiguousTarget: {target} is in more than one surface; use a full key:"
        )?;
        for key in candidates {
          write!(f, "\n  {key}")?;
        }
        Ok(())
      }
      Self::TargetNotFound { target } => write!(f, "TargetNotFound: {target} is not in the current frame"),
    }
  }
}

impl std::error::Error for ResolveError {}

/// The element snapshots of one frame by frame key, in key order.
///
/// Lookups by target (`[]`, [`Self::get`], [`Self::contains_key`]) follow
/// [`FrameSnapshot::resolve`]: a full key, or a local ID that one surface
/// holds. [`Self::get_key`] reads one exact key. The collection also keeps
/// each key that the frame recorded more than once, with its count; it keeps
/// the last record of such a key.
#[derive(Clone, Debug, Default)]
pub struct FrameElements {
  entries: BTreeMap<String, DebugElementSnapshot>,
  repeated: BTreeMap<String, usize>,
}

impl PartialEq for FrameElements {
  fn eq(&self, other: &Self) -> bool {
    self.entries == other.entries && self.repeated == other.repeated
  }
}

impl Serialize for FrameElements {
  fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
    self.entries.serialize(serializer)
  }
}

impl<'de> Deserialize<'de> for FrameElements {
  fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    Ok(Self {
      entries: BTreeMap::deserialize(deserializer)?,
      repeated: BTreeMap::new(),
    })
  }
}

impl FrameElements {
  /// The element at exactly frame key `key`.
  pub fn get_key(&self, key: &str) -> Option<&DebugElementSnapshot> {
    self.entries.get(key)
  }

  /// The element that `target` resolves to, or `None` when no element
  /// matches it.
  ///
  /// # Panics
  ///
  /// When `target` is ambiguous or the frame recorded its key more than once,
  /// as `[]` does.
  pub fn get<Q: AsRef<str> + ?Sized>(&self, target: &Q) -> Option<&DebugElementSnapshot> {
    match self.resolve(target.as_ref()) {
      Ok(element) => Some(element),
      Err(ResolveError::TargetNotFound { .. }) => None,
      Err(error) => panic!("{error}"),
    }
  }

  /// Whether an element matches `target` (its full key or its local ID).
  pub fn contains_key<Q: AsRef<str> + ?Sized>(&self, target: &Q) -> bool {
    let target = target.as_ref();
    self.entries.contains_key(target) || self.local(target).next().is_some()
  }

  pub fn len(&self) -> usize {
    self.entries.len()
  }

  pub fn is_empty(&self) -> bool {
    self.entries.is_empty()
  }

  pub fn iter(&self) -> btree_map::Iter<'_, String, DebugElementSnapshot> {
    self.entries.iter()
  }

  pub fn keys(&self) -> btree_map::Keys<'_, String, DebugElementSnapshot> {
    self.entries.keys()
  }

  pub fn values(&self) -> btree_map::Values<'_, String, DebugElementSnapshot> {
    self.entries.values()
  }

  fn local<'a>(&'a self, local_id: &str) -> impl Iterator<Item = &'a DebugElementSnapshot> {
    self
      .entries
      .values()
      .filter(move |el| !el.surface.is_empty() && el.local_id == local_id)
  }

  fn resolve(&self, target: &str) -> Result<&DebugElementSnapshot, ResolveError> {
    // A local ID can hold the separator, so a target is a full key and a
    // local ID at once; an element that matches both counts once.
    let exact = self.entries.get(target);
    let mut matches = exact.into_iter().chain(
      self
        .local(target)
        .filter(|el| exact.is_none_or(|exact| exact.id != el.id)),
    );
    let found = match (matches.next(), matches.next()) {
      (Some(element), None) => element,
      (None, _) => {
        return Err(ResolveError::TargetNotFound {
          target: target.to_owned(),
        });
      }
      (Some(first), Some(second)) => {
        let mut candidates: Vec<String> = [first, second]
          .into_iter()
          .chain(matches)
          .map(|el| el.id.clone())
          .collect();
        candidates.sort();
        return Err(ResolveError::AmbiguousTarget {
          target: target.to_owned(),
          candidates,
        });
      }
    };
    match self.repeated.get(&found.id) {
      Some(&count) => Err(ResolveError::DuplicateSnapshotId {
        key: found.id.clone(),
        count,
      }),
      None => Ok(found),
    }
  }
}

impl<Q: AsRef<str> + ?Sized> Index<&Q> for FrameElements {
  type Output = DebugElementSnapshot;

  fn index(&self, target: &Q) -> &DebugElementSnapshot {
    match self.resolve(target.as_ref()) {
      Ok(element) => element,
      Err(error) => panic!("{error}"),
    }
  }
}

impl<'a> IntoIterator for &'a FrameElements {
  type Item = (&'a String, &'a DebugElementSnapshot);
  type IntoIter = btree_map::Iter<'a, String, DebugElementSnapshot>;

  fn into_iter(self) -> Self::IntoIter {
    self.entries.iter()
  }
}

/// Deterministic ordered collection of element snapshots for one frame.
///
/// The JSON form also lists `repeated_ids`, each key that the frame recorded
/// more than once with its count, when there is one.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(from = "FrameSnapshotWire")]
pub struct FrameSnapshot {
  pub viewport: SnapshotRect,
  pub scale_factor: f32,
  pub elements: FrameElements,
  /// Points the renderer hit-tested, with the element that received each.
  pub hit_probes: Vec<HitProbe>,
}

impl Serialize for FrameSnapshot {
  fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeStruct;
    let repeated = &self.elements.repeated;
    let mut out = serializer.serialize_struct("FrameSnapshot", 4 + usize::from(!repeated.is_empty()))?;
    out.serialize_field("viewport", &self.viewport)?;
    out.serialize_field("scale_factor", &self.scale_factor)?;
    out.serialize_field("elements", &self.elements)?;
    if !repeated.is_empty() {
      out.serialize_field("repeated_ids", repeated)?;
    }
    out.serialize_field("hit_probes", &self.hit_probes)?;
    out.end()
  }
}

#[derive(Deserialize)]
struct FrameSnapshotWire {
  viewport: SnapshotRect,
  scale_factor: f32,
  elements: FrameElements,
  #[serde(default)]
  repeated_ids: BTreeMap<String, usize>,
  #[serde(default)]
  hit_probes: Vec<HitProbe>,
}

impl From<FrameSnapshotWire> for FrameSnapshot {
  fn from(wire: FrameSnapshotWire) -> Self {
    let mut elements = wire.elements;
    elements.repeated = wire.repeated_ids;
    Self {
      viewport: wire.viewport,
      scale_factor: wire.scale_factor,
      elements,
      hit_probes: wire.hit_probes,
    }
  }
}

impl FrameSnapshot {
  pub fn new(width: f32, height: f32, scale_factor: f32) -> Self {
    Self {
      viewport: SnapshotRect::new(0.0, 0.0, width, height),
      scale_factor,
      elements: FrameElements::default(),
      hit_probes: Vec::new(),
    }
  }

  pub fn reset(&mut self, width: f32, height: f32, scale_factor: f32) {
    self.viewport = SnapshotRect::new(0.0, 0.0, width, height);
    self.scale_factor = scale_factor;
    self.clear();
  }

  pub fn clear(&mut self) {
    self.elements.entries.clear();
    self.elements.repeated.clear();
    self.hit_probes.clear();
  }

  pub fn record(&mut self, snapshot: DebugElementSnapshot) {
    if let Some(previous) = self.elements.entries.insert(snapshot.id.clone(), snapshot) {
      *self.elements.repeated.entry(previous.id).or_insert(1) += 1;
    }
  }

  /// Each key that the frame recorded more than once, with its count. The
  /// frame keeps the last record of such a key.
  pub fn repeated_ids(&self) -> &BTreeMap<String, usize> {
    &self.elements.repeated
  }

  /// Number of times the frame recorded `target`: its full key, or its
  /// local ID in every surface.
  pub fn record_count(&self, target: &str) -> usize {
    let count = |el: &DebugElementSnapshot| self.elements.repeated.get(&el.id).copied().unwrap_or(1);
    let exact = self.elements.get_key(target);
    exact.map_or(0, count)
      + self
        .elements
        .local(target)
        .filter(|el| exact.is_none_or(|exact| exact.id != el.id))
        .map(count)
        .sum::<usize>()
  }

  /// The one element whose frame key or local ID is `target`.
  pub fn resolve(&self, target: &str) -> Result<&DebugElementSnapshot, ResolveError> {
    self.elements.resolve(target)
  }

  /// The element that `el` names as its parent: the nearest one with that
  /// local ID in the surfaces around `el`, from the innermost outward.
  pub fn parent_of(&self, el: &DebugElementSnapshot) -> Option<&DebugElementSnapshot> {
    let parent = el.parent_id.as_deref()?;
    (0..=el.surface.len())
      .rev()
      .find_map(|depth| self.elements.get_key(&frame_key(&el.surface[..depth], parent)))
  }

  pub fn record_hit_probe(&mut self, x: f32, y: f32, receiver: Option<String>) {
    self.hit_probes.push(HitProbe { x, y, receiver });
  }

  /// All recorded element snapshots in lexicographic id order.
  pub fn debug_element_snapshots(&self) -> Vec<&DebugElementSnapshot> {
    self.elements.values().collect()
  }

  /// Callsites (`id @ file:line`) of all elements covering `(x, y)`.
  pub fn sources_at(&self, x: f32, y: f32) -> Vec<String> {
    self
      .elements
      .values()
      .filter(|el| el.bounds.contains_point(x, y))
      .map(|el| format!("{} @ {}", el.id, el.callsite))
      .collect()
  }
}

#[cfg(test)]
mod tests;
