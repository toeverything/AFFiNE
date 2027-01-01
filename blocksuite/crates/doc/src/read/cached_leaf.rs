//! Compact 32-byte cached leaf block layout for [`super::cache::SnapshotReadCache`].

use std::collections::BTreeMap;

use serde_json::Value as JsonValue;
use y_octo::TypeIdentity;

use super::BlockContent;

pub(super) struct CachedSurfaceElements {
    pub(super) value_map_id: TypeIdentity,
    pub(super) order: Vec<String>,
}

pub(super) struct OwnedLeafPayload {
    pub(super) props: BTreeMap<String, JsonValue>,
    pub(super) content: BlockContent,
}

pub(super) enum LeafPayload {
    Owned(Box<OwnedLeafPayload>),
    InAssembled,
}

#[derive(Default)]
struct RareLeafExtras {
    surface: Option<CachedSurfaceElements>,
    sys_created_at: Option<i64>,
    unknown_flavour: Option<Box<str>>,
    large_version: Option<i64>,
    large_seed_clock: Option<u64>,
}

const FLAVOUR_MASK: u8 = 0x1F;
const FLAG_IRREGULAR_CHILDREN: u8 = 1 << 5;
const FLAG_HAS_VERSION: u8 = 1 << 6;
const FLAG_IS_SEED: u8 = 1 << 7;

const KNOWN_FLAVOURS: [&str; 27] = [
    "affine:attachment",
    "affine:bookmark",
    "affine:callout",
    "affine:code",
    "affine:database",
    "affine:divider",
    "affine:edgeless-text",
    "affine:embed-figma",
    "affine:embed-github",
    "affine:embed-html",
    "affine:embed-iframe",
    "affine:embed-linked-doc",
    "affine:embed-loom",
    "affine:embed-synced-doc",
    "affine:embed-web",
    "affine:embed-youtube",
    "affine:frame",
    "affine:image",
    "affine:latex",
    "affine:list",
    "affine:note",
    "affine:page",
    "affine:paragraph",
    "affine:surface",
    "affine:surface-ref",
    "affine:table",
    "affine:transcription",
];

fn encode_known_flavour(flavour: &str) -> u8 {
    match flavour {
        "affine:paragraph" => 23,
        "affine:list" => 20,
        "affine:note" => 21,
        "affine:page" => 22,
        "affine:surface" => 24,
        "affine:code" => 4,
        "affine:divider" => 6,
        "affine:image" => 18,
        "affine:callout" => 3,
        "affine:database" => 5,
        "affine:table" => 26,
        "affine:bookmark" => 2,
        "affine:attachment" => 1,
        "affine:latex" => 19,
        "affine:surface-ref" => 25,
        "affine:frame" => 17,
        "affine:edgeless-text" => 7,
        "affine:embed-linked-doc" => 12,
        "affine:embed-synced-doc" => 14,
        "affine:embed-youtube" => 16,
        "affine:embed-figma" => 8,
        "affine:embed-github" => 9,
        "affine:embed-html" => 10,
        "affine:embed-iframe" => 11,
        "affine:embed-loom" => 13,
        "affine:embed-web" => 15,
        "affine:transcription" => 27,
        _ => 0,
    }
}

pub(crate) struct CachedLeafBlock {
    pub(super) payload: LeafPayload,
    #[allow(clippy::box_collection)]
    children: Option<Box<Vec<String>>>,
    rare: Option<Box<RareLeafExtras>>,
    inline_version_or_clock: u32,
    pub(super) visited_mark: u16,
    pub(super) trimmed_flags: u8,
    flavour_and_flags: u8,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<CachedLeafBlock>() <= 32);

impl CachedLeafBlock {
    pub(super) fn new(
        flavour: &str,
        version: Option<i64>,
        children: Vec<String>,
        irregular_children: bool,
        sys_created_at: Option<i64>,
        payload: LeafPayload,
        surface: Option<CachedSurfaceElements>,
        trimmed_flags: u8,
    ) -> Self {
        let tag = encode_known_flavour(flavour);
        let mut flavour_and_flags = tag;
        if irregular_children {
            flavour_and_flags |= FLAG_IRREGULAR_CHILDREN;
        }
        let mut inline_version_or_clock = 0u32;
        let mut large_version = None;
        if let Some(v) = version {
            flavour_and_flags |= FLAG_HAS_VERSION;
            if let Ok(narrow) = i32::try_from(v) {
                inline_version_or_clock = narrow as u32;
            } else {
                large_version = Some(v);
            }
        }
        let unknown_flavour = (tag == 0).then(|| flavour.into());
        let rare = (surface.is_some()
            || sys_created_at.is_some()
            || unknown_flavour.is_some()
            || large_version.is_some())
        .then(|| {
            Box::new(RareLeafExtras {
                surface,
                sys_created_at,
                unknown_flavour,
                large_version,
                large_seed_clock: None,
            })
        });
        let children = (!children.is_empty()).then(|| Box::new(children));
        Self {
            payload,
            children,
            rare,
            inline_version_or_clock,
            visited_mark: 0,
            trimmed_flags,
            flavour_and_flags,
        }
    }

    pub(super) fn cold_seed(clock: u64) -> Self {
        let (inline_version_or_clock, rare) = match u32::try_from(clock) {
            Ok(narrow) => (narrow, None),
            Err(_) => (
                0,
                Some(Box::new(RareLeafExtras {
                    large_seed_clock: Some(clock),
                    ..Default::default()
                })),
            ),
        };
        Self {
            payload: LeafPayload::InAssembled,
            children: None,
            rare,
            inline_version_or_clock,
            visited_mark: 0,
            trimmed_flags: 0,
            flavour_and_flags: FLAG_IS_SEED,
        }
    }

    pub(super) fn is_seed(&self) -> bool {
        (self.flavour_and_flags & FLAG_IS_SEED) != 0
    }

    pub(super) fn seed_clock(&self) -> Option<u64> {
        if !self.is_seed() {
            return None;
        }
        Some(
            self.rare
                .as_deref()
                .and_then(|r| r.large_seed_clock)
                .unwrap_or_else(|| u64::from(self.inline_version_or_clock)),
        )
    }

    pub(super) fn flavour(&self) -> &str {
        let tag = (self.flavour_and_flags & FLAVOUR_MASK) as usize;
        if tag == 0 {
            self.rare
                .as_deref()
                .and_then(|r| r.unknown_flavour.as_deref())
                .unwrap_or("")
        } else {
            KNOWN_FLAVOURS[tag - 1]
        }
    }

    pub(super) fn version(&self) -> Option<i64> {
        if self.is_seed() || (self.flavour_and_flags & FLAG_HAS_VERSION) == 0 {
            return None;
        }
        Some(
            self.rare
                .as_deref()
                .and_then(|r| r.large_version)
                .unwrap_or_else(|| i64::from(self.inline_version_or_clock as i32)),
        )
    }

    pub(crate) fn irregular_children(&self) -> bool {
        (self.flavour_and_flags & FLAG_IRREGULAR_CHILDREN) != 0
    }

    pub(crate) fn children(&self) -> &[String] {
        self.children.as_deref().map_or(&[], Vec::as_slice)
    }

    pub(super) fn take_children(&mut self) -> Vec<String> {
        self.children.take().map_or_else(Vec::new, |b| *b)
    }

    pub(super) fn set_children(&mut self, children: Vec<String>) {
        self.children = (!children.is_empty()).then(|| Box::new(children));
    }

    pub(super) fn children_mut(&mut self) -> &mut Vec<String> {
        self.children.get_or_insert_with(|| Box::new(Vec::new()))
    }

    pub(super) fn compact_children(&mut self) {
        if self.children.as_deref().is_some_and(Vec::is_empty) {
            self.children = None;
        }
    }

    #[cfg(test)]
    pub(super) fn children_capacity(&self) -> usize {
        self.children.as_deref().map_or(0, Vec::capacity)
    }

    pub(super) fn sys_created_at(&self) -> Option<i64> {
        self.rare.as_deref().and_then(|r| r.sys_created_at)
    }

    pub(super) fn surface(&self) -> Option<&CachedSurfaceElements> {
        self.rare.as_deref().and_then(|r| r.surface.as_ref())
    }

    pub(super) fn payload_and_surface_mut(
        &mut self,
    ) -> (&mut LeafPayload, Option<&mut CachedSurfaceElements>) {
        (
            &mut self.payload,
            self.rare.as_deref_mut().and_then(|r| r.surface.as_mut()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_flavour_table_roundtrips_every_entry() {
        for (idx, &flavour) in KNOWN_FLAVOURS.iter().enumerate() {
            let tag = encode_known_flavour(flavour);
            assert_eq!(tag as usize, idx + 1, "tag mismatch for {flavour}");
            let leaf = CachedLeafBlock::new(
                flavour,
                Some(1),
                Vec::new(),
                false,
                None,
                LeafPayload::InAssembled,
                None,
                0,
            );
            assert_eq!(leaf.flavour(), flavour);
            assert!(
                leaf.rare.is_none(),
                "known flavour {flavour} should not allocate rare"
            );
        }
    }

    #[test]
    fn compact_leaf_roundtrips_edge_versions_clocks_and_unknown_flavours() {
        for version in [
            None,
            Some(-42),
            Some(0),
            Some(i64::from(i32::MIN)),
            Some(i64::from(i32::MAX)),
            Some(i64::MAX),
            Some(i64::MIN),
        ] {
            let leaf = CachedLeafBlock::new(
                "custom:unknown",
                version,
                Vec::new(),
                true,
                Some(1_700_000_000_000),
                LeafPayload::InAssembled,
                None,
                7,
            );
            assert_eq!(leaf.flavour(), "custom:unknown");
            assert_eq!(leaf.version(), version);
            assert!(leaf.irregular_children());
            assert_eq!(leaf.sys_created_at(), Some(1_700_000_000_000));
            assert_eq!(leaf.seed_clock(), None);
        }
        for clock in [
            0u64,
            1,
            u64::from(u32::MAX),
            u64::from(u32::MAX) + 1,
            u64::MAX,
        ] {
            let seed = CachedLeafBlock::cold_seed(clock);
            assert!(seed.is_seed());
            assert_eq!(seed.seed_clock(), Some(clock));
            assert_eq!(seed.version(), None);
        }
    }
}
