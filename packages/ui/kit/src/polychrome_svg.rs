//! Cache raster images for built-in color SVGs.

use std::{
    cell::RefCell,
    collections::HashMap,
    hash::{Hash, Hasher},
    rc::{Rc, Weak},
    sync::Arc,
};

use ui::{
    App, DevicePixels, ImageFrame, ImageId, RenderImage, RgbaImage, SvgRenderer, SvgSize, Window,
};

const MAX_ENTRIES: usize = 64;
const MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Eq)]
struct Svg(&'static str);

impl PartialEq for Svg {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self.0, other.0)
    }
}

impl Hash for Svg {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::ptr::hash(self.0, state);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    svg: Svg,
    width: u32,
    height: u32,
    skip_px: u32,
}

struct Entry {
    image: Arc<RenderImage>,
    bytes: usize,
    older: Option<Key>,
    newer: Option<Key>,
}

#[derive(Default)]
struct Cache {
    entries: HashMap<Key, Entry>,
    oldest: Option<Key>,
    newest: Option<Key>,
    bytes: usize,
    pending_dropped: Vec<ImageId>,
    drain_scheduled: Weak<()>,
}

impl Cache {
    fn unlink(&mut self, older: Option<Key>, newer: Option<Key>) {
        if let Some(entry) = older.and_then(|key| self.entries.get_mut(&key)) {
            entry.newer = newer;
        } else {
            self.oldest = newer;
        }
        if let Some(entry) = newer.and_then(|key| self.entries.get_mut(&key)) {
            entry.older = older;
        } else {
            self.newest = older;
        }
    }

    fn append(&mut self, key: Key, mut entry: Entry) {
        entry.older = self.newest;
        entry.newer = None;
        if let Some(newest) = self.newest.and_then(|key| self.entries.get_mut(&key)) {
            newest.newer = Some(key);
        } else {
            self.oldest = Some(key);
        }
        self.newest = Some(key);
        self.entries.insert(key, entry);
    }

    fn get(&mut self, key: Key) -> Option<Arc<RenderImage>> {
        let entry = self.entries.remove(&key)?;
        self.unlink(entry.older, entry.newer);
        let image = entry.image.clone();
        self.append(key, entry);
        Some(image)
    }

    /// Iterate from the least recent entry to the most recent entry.
    fn oldest_first(&self) -> impl Iterator<Item = (Key, &Entry)> {
        std::iter::successors(
            self.oldest
                .and_then(|key| Some((key, self.entries.get(&key)?))),
            |(_, entry)| {
                let key = entry.newer?;
                Some((key, self.entries.get(&key)?))
            },
        )
    }

    /// Tell if evicting the images that only this cache holds makes room for `bytes`.
    fn can_admit(&self, bytes: usize) -> bool {
        if bytes > MAX_BYTES {
            return false;
        }
        let (count, held) = self
            .oldest_first()
            .filter(|(_, entry)| Arc::strong_count(&entry.image) == 1)
            .fold((0, 0), |(count, held), (_, entry)| {
                (count + 1, held + entry.bytes)
            });
        self.entries.len() - count < MAX_ENTRIES && self.bytes - held + bytes <= MAX_BYTES
    }

    /// Evict the least recent image that only this cache holds, and keep its ID until a window
    /// removes its atlas tile.
    fn evict_unused(&mut self) -> Option<()> {
        let (key, _) = self
            .oldest_first()
            .find(|(_, entry)| Arc::strong_count(&entry.image) == 1)?;
        let entry = self.entries.remove(&key)?;
        self.unlink(entry.older, entry.newer);
        match Arc::try_unwrap(entry.image) {
            Ok(image) => {
                self.bytes -= entry.bytes;
                self.pending_dropped.push(image.id);
                Some(())
            }
            Err(image) => {
                self.append(key, Entry { image, ..entry });
                None
            }
        }
    }

    fn insert(&mut self, key: Key, image: Arc<RenderImage>) -> Option<Arc<RenderImage>> {
        let bytes = image.as_bytes(0)?.len();
        if !self.can_admit(bytes) {
            return None;
        }
        while self.entries.len() >= MAX_ENTRIES || self.bytes + bytes > MAX_BYTES {
            self.evict_unused()?;
        }
        self.bytes += bytes;
        self.append(
            key,
            Entry {
                image: image.clone(),
                bytes,
                older: None,
                newer: None,
            },
        );
        Some(image)
    }

    fn full_image(&mut self, key: Key) -> Option<Arc<RenderImage>> {
        if let Some(image) = self.get(key) {
            return Some(image);
        }
        if !self.can_admit(key.width as usize * key.height as usize * 4) {
            return None;
        }
        let renderer = SvgRenderer::new(Arc::new(()));
        let svg = renderer.parse_svg(key.svg.0.as_bytes()).ok()?;
        let size = SvgSize::ExactSize(ui::size(
            DevicePixels::from(key.width),
            DevicePixels::from(key.height),
        ));
        self.insert(key, renderer.render_parsed(&svg, size).ok()?)
    }
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::default();
}

fn dpr_tenths(scale_factor: f32) -> u8 {
    match scale_factor {
        scale if scale >= 2.5 => 30,
        scale if scale >= 1.75 => 20,
        scale if scale >= 1.25 => 15,
        _ => 10,
    }
}

/// Get the device pixel size of a logical size at a supported device scale.
fn device_size(logical_width: f32, logical_height: f32, scale_factor: f32) -> Option<(u32, u32)> {
    let scale = f32::from(dpr_tenths(scale_factor)) / 10.0;
    let dimension = |logical: f32| {
        let value = (logical * scale).ceil();
        (value.is_finite() && value > 0.0 && value <= 8192.0).then_some(value as u32)
    };
    let (width, height) = (dimension(logical_width)?, dimension(logical_height)?);
    (u64::from(width) * u64::from(height) * 4 <= MAX_BYTES as u64).then_some((width, height))
}

fn raster_size(svg: &str, scale_factor: f32) -> Option<(u32, u32)> {
    let (_, svg) = svg.split_once("<svg")?;
    let (root, _) = svg.split_once('>')?;
    let (_, view_box) = root.split_once("viewBox")?;
    let view_box = view_box.trim_start().strip_prefix('=')?.trim_start();
    let quote = view_box.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let (view_box, _) = view_box.strip_prefix(quote)?.split_once(quote)?;
    let mut values = view_box
        .split(|ch: char| ch.is_ascii_whitespace() || ch == ',')
        .filter(|value| !value.is_empty());
    values.nth(1)?;
    let mut dimension = || values.next()?.parse::<f32>().ok();
    let (width, height) = (dimension()?, dimension()?);
    device_size(width, height, scale_factor)
}

fn full_image(svg: &'static str, (width, height): (u32, u32)) -> Option<Arc<RenderImage>> {
    let key = Key {
        svg: Svg(svg),
        width,
        height,
        skip_px: 0,
    };
    CACHE.with_borrow_mut(|cache| cache.full_image(key))
}

/// Get a color SVG at its view box size and the nearest supported device scale.
pub fn svg_render_image_at_scale(svg: &'static str, scale_factor: f32) -> Option<Arc<RenderImage>> {
    full_image(svg, raster_size(svg, scale_factor)?)
}

/// Get a color SVG that fills a logical size at the nearest supported device scale.
/// Images of the same SVG and the same device pixel size share one cache entry.
pub fn svg_render_image_at_size(
    svg: &'static str,
    logical_width: f32,
    logical_height: f32,
    scale_factor: f32,
) -> Option<Arc<RenderImage>> {
    full_image(
        svg,
        device_size(logical_width, logical_height, scale_factor)?,
    )
}

/// Get a color SVG that fills a logical size at the window scale and release evicted atlas
/// tiles.
pub fn svg_render_image_sized(
    svg: &'static str,
    logical_width: f32,
    logical_height: f32,
    window: &mut Window,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let image = svg_render_image_at_size(svg, logical_width, logical_height, window.scale_factor());
    drain_dropped_polychrome_svgs(window, cx);
    image
}

/// Get a color SVG at the window scale and release evicted atlas tiles.
pub fn svg_render_image(
    svg: &'static str,
    window: &mut Window,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let image = svg_render_image_at_scale(svg, window.scale_factor());
    drain_dropped_polychrome_svgs(window, cx);
    image
}

/// Get a color SVG with its inline start columns removed to fit the visible width.
pub fn svg_render_image_cropped_start(
    svg: &'static str,
    scale_factor: f32,
    full_width: f32,
    visible_width: f32,
) -> Option<Arc<RenderImage>> {
    if !full_width.is_finite() || !visible_width.is_finite() || visible_width <= 0.0 {
        return None;
    }
    if visible_width >= full_width {
        return svg_render_image_at_scale(svg, scale_factor);
    }
    let (width, height) = raster_size(svg, scale_factor)?;
    let skip_px = ((1.0 - visible_width / full_width) * width as f32).round() as u32;
    let skip_px = skip_px.min(width - 1);
    let full_key = Key {
        svg: Svg(svg),
        width,
        height,
        skip_px: 0,
    };
    let key = Key {
        skip_px,
        ..full_key
    };
    CACHE.with_borrow_mut(|cache| {
        if let Some(image) = cache.get(key) {
            return Some(image);
        }
        let full = cache.full_image(full_key)?;
        if skip_px == 0 {
            return Some(full);
        }
        let pixels = full
            .as_bytes(0)?
            .chunks_exact(width as usize * 4)
            .flat_map(|row| row.iter().skip(skip_px as usize * 4))
            .copied()
            .collect();
        // The cache can evict the full image to make room for the crop.
        drop(full);
        let buffer = RgbaImage::from_raw(width - skip_px, height, pixels)?;
        if !cache.can_admit(buffer.as_raw().len()) {
            return None;
        }
        cache.insert(key, Arc::new(RenderImage::new([ImageFrame::new(buffer)])))
    })
}

/// Schedule one drain after layout at call sites that only have a window.
pub fn schedule_dropped_polychrome_svgs(window: &Window) {
    let scheduled = CACHE.with_borrow_mut(|cache| {
        if cache.pending_dropped.is_empty() || cache.drain_scheduled.strong_count() != 0 {
            return None;
        }
        // Closing the window drops the callback and its token.
        let scheduled = Rc::new(());
        cache.drain_scheduled = Rc::downgrade(&scheduled);
        Some(scheduled)
    });
    if let Some(scheduled) = scheduled {
        window.on_next_frame(move |window, cx| {
            drop(scheduled);
            drain_dropped_polychrome_svgs(window, cx);
        });
    }
}

/// Remove the atlas tiles of evicted images from all windows.
/// The cache evicts only images that nothing else holds, so it keeps only their IDs.
pub fn drain_dropped_polychrome_svgs(window: &mut Window, cx: &mut App) {
    let dropped = CACHE.with_borrow_mut(|cache| std::mem::take(&mut cache.pending_dropped));
    for id in dropped {
        // Each color SVG has one frame, and removing a tile reads only the ID and the frame count.
        let mut tile_key = RenderImage::new([ImageFrame::new(RgbaImage::new(1, 1))]);
        tile_key.id = id;
        cx.drop_image(Arc::new(tile_key), Some(window));
    }
}
