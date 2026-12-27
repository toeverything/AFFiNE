//! A finished scene puts sprites in the order of a stable sort by draw order
//! and texture, and splits its primitives into the batches of one merge
//! of all kinds by draw order and then kind.
#![cfg(not(any(target_os = "macos", target_os = "ios")))]

use std::ops::Range;
use ui::{
    AtlasTextureId, AtlasTextureKind, AtlasTile, Background, Bounds, ContentMask, Corners, Hsla,
    MonochromeSprite, PaddedBool32, PaintSurface, PathId, PathVertices, PolychromeSprite,
    PrimitiveBatch, Quad, ScaledPixels, Scene, ScenePath, Shadow, SubpixelSprite, TileId,
    TransformationMatrix, Underline,
};

const CLIP_TEXTURE_BASE: u32 = 0xF100_0000;
const KINDS: usize = 8;
const SPRITE_KINDS: Range<usize> = 4..7;

/// A draw order, an atlas texture index and a tile id.
type SpriteKey = (u32, u32, u32);

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as u32
    }

    fn below(&mut self, bound: u32) -> u32 {
        self.next() % bound
    }
}

fn tile((_, texture, tile): SpriteKey, kind: AtlasTextureKind) -> AtlasTile {
    AtlasTile {
        texture_id: AtlasTextureId {
            index: texture,
            kind,
        },
        tile_id: TileId(tile),
        padding: 0,
        bounds: Bounds::default(),
    }
}

/// Puts a primitive of kind `kind` (in `PrimitiveKind` order) into `scene`,
/// marked with `mark` where the kind has a field for it.
fn push(scene: &mut Scene, kind: usize, key: SpriteKey, mark: u32) {
    let order = key.0;
    let mask = ContentMask::<ScaledPixels>::default();
    let transformation = TransformationMatrix::unit();
    match kind {
        0 => scene.shadows.push(Shadow {
            order,
            blur_radius: ScaledPixels(0.0),
            bounds: Bounds::default(),
            corner_radii: Corners::default(),
            content_mask: mask,
            color: Hsla::default(),
            element_bounds: Bounds::default(),
            element_corner_radii: Corners::default(),
            inset: 0,
            pad: mark,
            transformation,
            local_content_mask: mask,
            pad2: [0; 2],
        }),
        1 => scene.quads.push(Quad {
            order,
            ..Quad::default()
        }),
        2 => scene.paths.push(ScenePath {
            id: PathId(mark as usize),
            order,
            bounds: Bounds::default(),
            content_mask: mask,
            local_content_mask: mask,
            color: Background::default(),
            scale_factor: 1.0,
            transformation,
            vertices: PathVertices::default(),
        }),
        3 => scene.underlines.push(Underline {
            order,
            pad: mark,
            bounds: Bounds::default(),
            content_mask: mask,
            color: Hsla::default(),
            thickness: ScaledPixels(1.0),
            wavy: PaddedBool32::from(false),
            transformation,
            local_content_mask: mask,
            pad2: [0; 2],
        }),
        4 => scene.monochrome_sprites.push(MonochromeSprite {
            order,
            pad: mark,
            tile: tile(key, AtlasTextureKind::Monochrome),
            bounds: Bounds::default(),
            content_mask: mask,
            color: Hsla::default(),
            transformation,
            local_content_mask: mask,
        }),
        5 => scene.subpixel_sprites.push(SubpixelSprite {
            order,
            pad: mark,
            tile: tile(key, AtlasTextureKind::Subpixel),
            bounds: Bounds::default(),
            content_mask: mask,
            color: Hsla::default(),
            transformation,
            local_content_mask: mask,
        }),
        6 => scene.polychrome_sprites.push(PolychromeSprite {
            order,
            pad: mark,
            tile: tile(key, AtlasTextureKind::Polychrome),
            grayscale: PaddedBool32::from(false),
            opacity: 1.0,
            bounds: Bounds::default(),
            content_mask: mask,
            corner_radii: Corners::default(),
            transformation,
            local_content_mask: mask,
            pad2: [0; 2],
        }),
        _ => scene.surfaces.push(PaintSurface {
            order,
            bounds: Bounds::default(),
            content_mask: mask,
        }),
    }
}

/// The marks and keys of a sprite kind's sprites, in the order they are in.
fn sprites(scene: &Scene, kind: usize) -> Vec<(u32, SpriteKey)> {
    let key = |order, tile: &AtlasTile| (order, tile.texture_id.index, tile.tile_id.0);
    match kind {
        4 => scene
            .monochrome_sprites
            .iter()
            .map(|s| (s.pad, key(s.order, &s.tile)))
            .collect(),
        5 => scene
            .subpixel_sprites
            .iter()
            .map(|s| (s.pad, key(s.order, &s.tile)))
            .collect(),
        _ => scene
            .polychrome_sprites
            .iter()
            .map(|s| (s.pad, key(s.order, &s.tile)))
            .collect(),
    }
}

#[test]
fn sprite_sort_matches_stable_sort_by_order_and_texture() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut random = |len: usize, orders: u32, textures: u32, tiles: &dyn Fn(&mut Rng) -> u32| {
        let mut rng = Rng(rng.next() as u64 | 1);
        (0..len)
            .map(|_| {
                let order = rng.below(orders);
                let texture = rng.below(textures);
                (order, texture, tiles(&mut rng))
            })
            .collect::<Vec<_>>()
    };
    let high_tile = |rng: &mut Rng| rng.next() | 0xFF00_0000;
    let any_tile = |rng: &mut Rng| rng.next();
    let few_tiles = |rng: &mut Rng| rng.below(3);
    let mut sorted = random(4_000, 300, 4, &any_tile);
    sorted.sort();
    let cases: Vec<(&str, Vec<SpriteKey>)> = vec![
        ("one order, high tile ids", random(4_000, 1, 2, &high_tile)),
        (
            "spread orders, any tile id",
            random(4_000, 9_000, 16, &any_tile),
        ),
        (
            "equal keys keep their order",
            random(3_000, 4, 3, &few_tiles),
        ),
        ("already in order", sorted),
        (
            "tile id u32::MAX",
            vec![(3, 1, u32::MAX), (3, 1, 0), (2, 0, u32::MAX), (3, 0, 7)],
        ),
        (
            "order u32::MAX",
            vec![
                (u32::MAX, 0, 1),
                (0, 0, 2),
                (u32::MAX, 0, 0),
                (1 << 28, 0, 0),
            ],
        ),
        ("orders below 1 << 28", random(500, 1 << 28, 2, &any_tile)),
        (
            "orders on both sides of 1 << 28",
            vec![
                ((1 << 28) - 1, 0, 5),
                (1 << 28, 0, 9),
                ((1 << 28) - 1, 0, 1),
                (1 << 28, 0, 2),
                (0, 0, 7),
            ],
        ),
        ("clip textures", {
            let mut keys = random(1_000, 50, 3, &any_tile);
            keys.iter_mut()
                .step_by(3)
                .for_each(|key| key.1 += CLIP_TEXTURE_BASE);
            keys
        }),
        ("texture past 4 bits", random(1_000, 50, 40, &any_tile)),
        ("16,385 sprites", random((1 << 14) + 1, 200, 4, &any_tile)),
        (
            "tiles falling in one order and texture",
            (0..2_000).map(|i| (1, 0, 2_000 - i)).collect(),
        ),
        (
            "tiles falling in one order and a wide texture",
            (0..2_000).map(|i| (1, 20, 2_000 - i)).collect(),
        ),
        ("two sprites out of order", vec![(1, 0, 0), (0, 0, 0)]),
    ];
    for (name, keys) in cases {
        let mut expected: Vec<(u32, SpriteKey)> = (0..).zip(keys.iter().copied()).collect();
        expected.sort_by_key(|&(_, (order, texture, _))| (order, texture));
        for kind in SPRITE_KINDS {
            let mut scene = Scene::default();
            for (mark, &key) in (0..).zip(&keys) {
                push(&mut scene, kind, key, mark);
            }
            scene.finish();
            assert_eq!(sprites(&scene, kind), expected, "{name}, kind {kind}");
        }
    }
}

/// The batches of a scene as (kind, texture, range).
type Batch = (usize, Option<u32>, Range<usize>);

/// The batches one merge of the finished `scene`'s kinds gives: runs of one
/// kind (and for sprites one texture) in the order of (draw order, kind).
fn merged_runs(scene: &Scene) -> Vec<Batch> {
    let plain = |orders: Vec<u32>| orders.into_iter().map(|order| (order, None)).collect();
    let sprites = |kind| {
        sprites(scene, kind)
            .into_iter()
            .map(|(_, (order, texture, _))| (order, Some(texture)))
            .collect()
    };
    let kinds: [Vec<(u32, Option<u32>)>; KINDS] = [
        plain(scene.shadows.iter().map(|p| p.order).collect()),
        plain(scene.quads.iter().map(|p| p.order).collect()),
        plain(scene.paths.iter().map(|p| p.order).collect()),
        plain(scene.underlines.iter().map(|p| p.order).collect()),
        sprites(4),
        sprites(5),
        sprites(6),
        plain(scene.surfaces.iter().map(|p| p.order).collect()),
    ];
    let mut merged: Vec<(u32, usize, usize, Option<u32>)> = kinds
        .iter()
        .enumerate()
        .flat_map(|(kind, items)| {
            (0..)
                .zip(items)
                .map(move |(index, &(order, texture))| (order, kind, index, texture))
        })
        .collect();
    merged.sort();
    let mut runs: Vec<Batch> = Vec::new();
    for (_, kind, index, texture) in merged {
        match runs.last_mut() {
            Some((k, t, range)) if *k == kind && *t == texture => range.end = index + 1,
            _ => runs.push((kind, texture, index..index + 1)),
        }
    }
    runs
}

fn batches(scene: &Scene) -> Vec<Batch> {
    scene
        .batches()
        .map(|batch| match batch {
            PrimitiveBatch::Shadows(range) => (0, None, range),
            PrimitiveBatch::Quads(range) => (1, None, range),
            PrimitiveBatch::Paths(range) => (2, None, range),
            PrimitiveBatch::Underlines(range) => (3, None, range),
            PrimitiveBatch::MonochromeSprites { texture_id, range } => {
                (4, Some(texture_id.index), range)
            }
            PrimitiveBatch::SubpixelSprites { texture_id, range } => {
                (5, Some(texture_id.index), range)
            }
            PrimitiveBatch::PolychromeSprites { texture_id, range } => {
                (6, Some(texture_id.index), range)
            }
            PrimitiveBatch::Surfaces(range) => (7, None, range),
        })
        .collect()
}

#[test]
fn batches_match_runs_of_merge_by_order_and_kind() {
    let every_kind =
        |keys: &[SpriteKey]| -> [Vec<SpriteKey>; KINDS] { std::array::from_fn(|_| keys.to_vec()) };
    let only = |kind: usize, keys: &[SpriteKey]| -> [Vec<SpriteKey>; KINDS] {
        std::array::from_fn(|k| if k == kind { keys.to_vec() } else { Vec::new() })
    };
    let mut cases: Vec<(String, [Vec<SpriteKey>; KINDS])> = vec![
        ("empty".into(), Default::default()),
        ("every kind at one order".into(), every_kind(&[(5, 0, 0)])),
        (
            "every kind at two orders".into(),
            every_kind(&[(5, 0, 0), (5, 1, 0), (6, 0, 0)]),
        ),
        (
            "every kind at u32::MAX".into(),
            every_kind(&[(u32::MAX, 0, 0), (u32::MAX, 0, 1)]),
        ),
        (
            "textures alternate".into(),
            every_kind(&[(1, 0, 0), (1, 1, 0), (1, 0, 1), (2, 1, 0)]),
        ),
    ];
    for kind in 0..KINDS {
        let keys = [(0, 0, 0), (3, 0, 0), (3, 1, 0), (u32::MAX, 0, 0)];
        cases.push((format!("only kind {kind}"), only(kind, &keys)));
        let mut last = only(kind, &[(u32::MAX, 0, 0)]);
        last[(kind + 1) % KINDS].push((u32::MAX, 0, 0));
        cases.push((format!("kind {kind} and the next at u32::MAX"), last));
    }
    let mut rng = Rng(0xD1B5_4A32_D192_ED03);
    for seed in 0..200 {
        let orders = 1 + rng.below(40);
        let kinds = std::array::from_fn(|_| {
            let len = rng.below(30) as usize;
            (0..len)
                .map(|_| (rng.below(orders), rng.below(3), rng.below(4)))
                .collect()
        });
        cases.push((format!("random {seed}"), kinds));
    }
    for (name, kinds) in cases {
        let mut scene = Scene::default();
        for (kind, keys) in kinds.iter().enumerate() {
            for (mark, &key) in (0..).zip(keys) {
                push(&mut scene, kind, key, mark);
            }
        }
        scene.finish();
        assert_eq!(batches(&scene), merged_runs(&scene), "{name}");
    }
}
