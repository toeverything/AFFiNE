//! Domain-neutral Edgeless surface card renderer slot, registry, cache key, and resize math.

use std::{
    collections::BTreeMap,
    fmt,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

use blocksuite_playground_doc::read::BlockNode;
use ui::{Bounds, BoxShadow, Direction, Hsla, Pixels, SharedString, Window};
use ui_i18n::Locale;
use ui_tokens::icons::IconDef;

use crate::theme::{Palette, PlaygroundTheme};

use super::{HandleKind, WorldRect, rotate_point_around};

static NEXT_REGISTRY_GEN: AtomicU64 = AtomicU64::new(1);

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

#[inline]
fn hash_u64(h: &mut u64, v: u64) {
    *h = (*h ^ v).wrapping_mul(FNV_PRIME);
}

#[inline]
fn hash_bytes(h: &mut u64, bytes: &[u8]) {
    hash_u64(h, bytes.len() as u64);
    for &b in bytes {
        hash_u64(h, u64::from(b));
    }
}

/// Reason a [`SurfaceCardRegistry::register`] call was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceCardRegistrationErrorKind {
    EmptyFlavour,
    BuiltInFlavour,
    DuplicateFlavour,
}

/// Typed error returned when registering an invalid or conflicting surface card flavour.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfaceCardRegistrationError {
    pub flavour: String,
    pub reason: SurfaceCardRegistrationErrorKind,
}

impl fmt::Display for SurfaceCardRegistrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.reason {
            SurfaceCardRegistrationErrorKind::EmptyFlavour => {
                write!(f, "surface card flavour cannot be empty")
            }
            SurfaceCardRegistrationErrorKind::BuiltInFlavour => {
                write!(
                    f,
                    "cannot override built-in block flavour `{}`",
                    self.flavour
                )
            }
            SurfaceCardRegistrationErrorKind::DuplicateFlavour => {
                write!(
                    f,
                    "surface card flavour `{}` is already registered",
                    self.flavour
                )
            }
        }
    }
}

impl std::error::Error for SurfaceCardRegistrationError {}

/// Returns whether `flavour` is a built-in BlockSuite block flavour that cannot be overridden.
pub fn is_builtin_block_flavour(flavour: &str) -> bool {
    matches!(
        flavour,
        "affine:page"
            | "affine:surface"
            | "affine:note"
            | "affine:frame"
            | "affine:edgeless-text"
            | "affine:paragraph"
            | "affine:list"
            | "affine:code"
            | "affine:divider"
            | "affine:image"
            | "affine:attachment"
            | "affine:bookmark"
            | "affine:embed-linked-doc"
            | "affine:embed-synced-doc"
            | "affine:embed-youtube"
            | "affine:embed-loom"
            | "affine:embed-figma"
            | "affine:embed-github"
            | "affine:embed-html"
            | "affine:embed-iframe"
            | "affine:embed-web"
            | "affine:database"
            | "affine:table"
            | "affine:latex"
            | "affine:callout"
            | "affine:data-view"
            | "affine:surface-ref"
    )
}

/// Read-only context passed to [`SurfaceCardRenderer::prepare`] during Edgeless scene preparation.
pub struct SurfaceCardPrepareContext<'a> {
    pub block: &'a BlockNode,
    pub logical_width: f32,
    pub logical_height: f32,
    pub scale: f32,
    pub theme: PlaygroundTheme,
    pub palette: &'a Palette,
    pub direction: Direction,
    pub locale: Locale,
    pub readonly: bool,
}

/// Paint callback produced by [`SurfaceCardRenderer::prepare`].
///
/// The closure is pre-laid out against `&ui::Window` during `prepare` and captures no `Window`,
/// view entity, or writable session handle.
pub type SurfaceCardPaintFn = Rc<dyn Fn(Bounds<Pixels>, &mut Window, &mut ui::App)>;

/// Pre-laid-out surface card ready to paint in logical card coordinates.
#[derive(Clone)]
pub struct PreparedSurfaceCard {
    pub corner_radius: Pixels,
    pub shadows: Vec<BoxShadow>,
    pub background: Option<Hsla>,
    pub border: Option<(Pixels, Hsla)>,
    pub paint: SurfaceCardPaintFn,
}

/// Geometry input passed to [`SurfaceCardRenderer::constrain_resize`].
#[derive(Clone, Copy, Debug)]
pub struct SurfaceCardResizeInput<'a> {
    pub block_id: &'a str,
    pub flavour: &'a str,
    pub handle: HandleKind,
    pub shift: bool,
    pub initial_rect: WorldRect,
    pub initial_scale: f32,
    pub proposed_rect: WorldRect,
    pub rotate_deg: f32,
}

/// Constrained size and absolute scale returned by [`SurfaceCardRenderer::constrain_resize`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceCardResizeOutput {
    pub width: f32,
    pub height: f32,
    pub scale: f32,
}

/// Neutral toolbar action descriptor exposed by a registered surface card.
#[derive(Clone, Debug)]
pub struct SurfaceCardAction {
    pub id: String,
    pub label: SharedString,
    pub icon: Option<&'static IconDef>,
}

/// Domain-neutral renderer and interaction contract for registered `affine:surface` leaf cards.
pub trait SurfaceCardRenderer: 'static {
    /// Monotonic revision bumped when renderer-external visual state changes.
    fn revision(&self) -> u64 {
        0
    }

    /// Whether the card exposes rotation handles and writes `prop:rotate`. Defaults to `false`.
    fn rotatable(&self) -> bool {
        false
    }

    /// Optional resize constraint returning finite positive `(width, height, scale)`.
    fn constrain_resize(
        &self,
        _input: SurfaceCardResizeInput<'_>,
    ) -> Option<SurfaceCardResizeOutput> {
        None
    }

    /// Optional action id dispatched on a true double-click.
    fn double_click_action(&self, _block: &BlockNode, _readonly: bool) -> Option<String> {
        None
    }

    /// Optional toolbar actions shown when this card is single-selected.
    fn toolbar_actions(&self, _block: &BlockNode, _readonly: bool) -> Vec<SurfaceCardAction> {
        Vec::new()
    }

    /// Pre-layout the card content in logical coordinates `(logical_width, logical_height)`.
    fn prepare(&self, ctx: &SurfaceCardPrepareContext<'_>, window: &Window) -> PreparedSurfaceCard;
}

/// Registry of custom Edgeless surface card renderers keyed by block flavour.
#[derive(Clone)]
pub struct SurfaceCardRegistry {
    generation: u64,
    by_flavour: BTreeMap<String, Rc<dyn SurfaceCardRenderer>>,
}

impl Default for SurfaceCardRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for SurfaceCardRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SurfaceCardRegistry")
            .field("generation", &self.generation)
            .field("flavours", &self.by_flavour.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl SurfaceCardRegistry {
    pub fn new() -> Self {
        Self {
            generation: NEXT_REGISTRY_GEN.fetch_add(1, Ordering::Relaxed),
            by_flavour: BTreeMap::new(),
        }
    }

    fn bump_generation(&mut self) {
        self.generation = NEXT_REGISTRY_GEN.fetch_add(1, Ordering::Relaxed);
    }

    /// Register a renderer for `flavour`. Rejects empty, built-in, and duplicate flavours.
    pub fn register(
        &mut self,
        flavour: impl Into<String>,
        renderer: Rc<dyn SurfaceCardRenderer>,
    ) -> Result<(), SurfaceCardRegistrationError> {
        let flavour = flavour.into();
        if flavour.is_empty() {
            return Err(SurfaceCardRegistrationError {
                flavour,
                reason: SurfaceCardRegistrationErrorKind::EmptyFlavour,
            });
        }
        if is_builtin_block_flavour(&flavour) {
            return Err(SurfaceCardRegistrationError {
                flavour,
                reason: SurfaceCardRegistrationErrorKind::BuiltInFlavour,
            });
        }
        if self.by_flavour.contains_key(&flavour) {
            return Err(SurfaceCardRegistrationError {
                flavour,
                reason: SurfaceCardRegistrationErrorKind::DuplicateFlavour,
            });
        }
        self.by_flavour.insert(flavour, renderer);
        self.bump_generation();
        Ok(())
    }

    /// Remove a registered renderer by flavour, returning whether one was present.
    pub fn unregister(&mut self, flavour: &str) -> bool {
        let removed = self.by_flavour.remove(flavour).is_some();
        if removed {
            self.bump_generation();
        }
        removed
    }

    /// Remove all registered renderers.
    pub fn clear(&mut self) {
        if !self.by_flavour.is_empty() {
            self.by_flavour.clear();
            self.bump_generation();
        }
    }

    pub fn get(&self, flavour: &str) -> Option<&Rc<dyn SurfaceCardRenderer>> {
        self.by_flavour.get(flavour)
    }

    pub fn contains(&self, flavour: &str) -> bool {
        self.by_flavour.contains_key(flavour)
    }

    pub fn is_empty(&self) -> bool {
        self.by_flavour.is_empty()
    }

    pub fn len(&self) -> usize {
        self.by_flavour.len()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Deterministic hash combining registry generation and all live renderer revisions.
    pub fn combined_revision(&self) -> u64 {
        let mut h = FNV_OFFSET;
        hash_u64(&mut h, self.generation);
        hash_u64(&mut h, self.by_flavour.len() as u64);
        for (flavour, renderer) in &self.by_flavour {
            hash_bytes(&mut h, flavour.as_bytes());
            hash_u64(&mut h, renderer.revision());
        }
        h
    }
}

/// Full-dimensional cache key for a prepared surface card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SurfaceCardCacheKey {
    pub(crate) registry_gen: u64,
    pub(crate) renderer_rev: u64,
    pub(crate) doc_rev: u64,
    pub(crate) logical_w_bits: u32,
    pub(crate) logical_h_bits: u32,
    pub(crate) scale_bits: u32,
    pub(crate) theme: PlaygroundTheme,
    pub(crate) env_rev: u64,
    pub(crate) font_cache_key: (u64, usize),
    pub(crate) scale_factor_bits: u32,
    pub(crate) direction: Direction,
    pub(crate) locale: Locale,
    pub(crate) readonly: bool,
}

/// Reconstruct `(x, y, clamped_w, clamped_h)` keeping the opposite anchor of `handle` pinned
/// in world space across arbitrary `rotate_deg` (exact 0.0 px anchor drift).
pub fn anchor_clamped_rect(
    initial: WorldRect,
    handle: HandleKind,
    clamped_w: f32,
    clamped_h: f32,
    rotate_deg: f32,
) -> WorldRect {
    let (u, v) = match handle {
        HandleKind::NW => (1.0_f32, 1.0_f32),
        HandleKind::N => (0.5, 1.0),
        HandleKind::NE => (0.0, 1.0),
        HandleKind::E => (0.0, 0.5),
        HandleKind::SE => (0.0, 0.0),
        HandleKind::S => (0.5, 0.0),
        HandleKind::SW => (1.0, 0.0),
        HandleKind::W => (1.0, 0.5),
        _ => (0.5, 0.5),
    };
    if rotate_deg.abs() > 1e-3 {
        let (cx0, cy0) = initial.center();
        let anchor_local_0 = (initial.x + initial.w * u, initial.y + initial.h * v);
        let anchor_world =
            rotate_point_around(anchor_local_0.0, anchor_local_0.1, cx0, cy0, rotate_deg);
        let off_local = ((u - 0.5) * clamped_w, (v - 0.5) * clamped_h);
        let off_world = rotate_point_around(off_local.0, off_local.1, 0.0, 0.0, rotate_deg);
        let new_cx = anchor_world.0 - off_world.0;
        let new_cy = anchor_world.1 - off_world.1;
        WorldRect::new(
            new_cx - clamped_w * 0.5,
            new_cy - clamped_h * 0.5,
            clamped_w,
            clamped_h,
        )
    } else {
        let anchor_x = initial.x + initial.w * u;
        let anchor_y = initial.y + initial.h * v;
        WorldRect::new(
            anchor_x - u * clamped_w,
            anchor_y - v * clamped_h,
            clamped_w,
            clamped_h,
        )
    }
}

/// Pure card resize resolution shared by live preview and commit paths.
///
/// For single-card resize (`!preserve_group_position`), the opposite anchor of `handle` is pinned
/// via [`anchor_clamped_rect`]. For multi-selection (`preserve_group_position`), the group bbox
/// position of `proposed_rect` is preserved.
#[allow(clippy::too_many_arguments)]
pub fn resolve_card_resize(
    registry: &SurfaceCardRegistry,
    block_id: &str,
    flavour: &str,
    handle: HandleKind,
    shift: bool,
    initial_rect: WorldRect,
    initial_scale: f32,
    proposed_rect: WorldRect,
    rotate_deg: f32,
    preserve_group_position: bool,
) -> (WorldRect, Option<f32>) {
    let Some(renderer) = registry.get(flavour) else {
        return (proposed_rect, None);
    };
    let Some(out) = renderer.constrain_resize(SurfaceCardResizeInput {
        block_id,
        flavour,
        handle,
        shift,
        initial_rect,
        initial_scale,
        proposed_rect,
        rotate_deg,
    }) else {
        return (proposed_rect, None);
    };
    if !out.width.is_finite()
        || !out.height.is_finite()
        || !out.scale.is_finite()
        || out.width <= 0.0
        || out.height <= 0.0
        || out.scale <= 0.0
    {
        return (proposed_rect, None);
    }
    let rect = if preserve_group_position {
        WorldRect::new(proposed_rect.x, proposed_rect.y, out.width, out.height)
    } else {
        anchor_clamped_rect(initial_rect, handle, out.width, out.height, rotate_deg)
    };
    (rect, Some(out.scale))
}
