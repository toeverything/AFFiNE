//! Side-by-side comparison images, made on the CPU.
//!
//! Each pair becomes one row: a title bar, then the left and right images
//! with a colored label badge each, and an optional difference panel. The
//! images are copied byte for byte and never scaled. Two images of different
//! sizes are an error, so a size regression cannot hide behind a scale.
//! Only `keep_2x` puts images of different sizes side by side, each at its
//! own size, and a difference panel always needs two images of one size.
//! Rows stack into one image of any size, with no GPU texture limit.

use std::{
    borrow::Cow,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, bail};
use cosmic_text::{Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, fontdb};
use image::{Rgba, RgbaImage, imageops};
use serde::{Deserialize, Serialize};

const CANVAS: [u8; 3] = [0x0f, 0x17, 0x2a];
const BORDER: [u8; 3] = [0x64, 0x74, 0x8b];
const LEFT_BADGE: [u8; 3] = [0x1e, 0x40, 0xaf];
const RIGHT_BADGE: [u8; 3] = [0x16, 0x65, 0x34];
const DIFF_BADGE: [u8; 3] = [0x99, 0x1b, 0x1b];
const DIFF_MARK: [u8; 3] = [0xff, 0x2d, 0x55];
const TEXT: [u8; 3] = [0xf8, 0xfa, 0xfc];

const MARGIN: u32 = 16;
const GAP: u32 = 16;
const TITLE_H: u32 = 36;
const TITLE_SIZE: f32 = 18.0;
const BADGE_H: u32 = 24;
const BADGE_SIZE: f32 = 13.0;
const BADGE_PAD: u32 = 8;
const BADGE_GAP: u32 = 6;

/// System fonts with CJK glyphs, loaded only when a label needs them.
const CJK_FONTS: &[&str] = &[
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
    "/System/Library/Fonts/PingFang.ttc",
    "/System/Library/Fonts/Hiragino Sans GB.ttc",
    "/System/Library/Fonts/STHeiti Medium.ttc",
];

fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF | 0x20000..=0x3134F)
}

/// Shapes and draws label text with the bundled fonts.
pub struct LabelFonts {
    fonts: FontSystem,
    cache: SwashCache,
}

impl LabelFonts {
    /// Loads the bundled fonts, and a system CJK font when one of `texts`
    /// has CJK characters.
    pub fn for_texts<'a>(texts: impl IntoIterator<Item = &'a str>) -> Self {
        let mut db = fontdb::Database::new();
        for bytes in ui_tokens::bundled_font_bytes() {
            db.load_font_data(bytes.to_vec());
        }
        if texts.into_iter().any(|text| text.chars().any(is_cjk))
            && let Some(path) = CJK_FONTS.iter().map(Path::new).find(|p| p.exists())
        {
            // A font that does not load leaves the glyphs as boxes.
            db.load_font_file(path).ok();
        }
        Self {
            fonts: FontSystem::new_with_locale_and_db("en-US".into(), db),
            cache: SwashCache::new(),
        }
    }

    fn shape(&mut self, text: &str, size: f32) -> (Buffer, u32) {
        let mut buffer = Buffer::new(&mut self.fonts, Metrics::new(size, size * 1.25));
        buffer.set_size(None, None);
        let attrs = Attrs::new().family(Family::Name(ui_tokens::FONT_SANS));
        buffer.set_text(text, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.fonts, false);
        let width = buffer
            .layout_runs()
            .map(|run| run.line_w)
            .fold(0.0, f32::max);
        (buffer, width.ceil() as u32)
    }

    /// The width of `text` in pixels.
    pub fn measure(&mut self, text: &str, size: f32) -> u32 {
        self.shape(text, size).1
    }

    /// Draws `text` with its line box at `(x, y)` and returns its width.
    pub fn draw(
        &mut self,
        image: &mut RgbaImage,
        x: i64,
        y: i64,
        text: &str,
        size: f32,
        rgb: [u8; 3],
    ) -> u32 {
        let (mut buffer, width) = self.shape(text, size);
        let color = Color::rgb(rgb[0], rgb[1], rgb[2]);
        buffer.draw(
            &mut self.fonts,
            &mut self.cache,
            color,
            |gx, gy, w, h, c| {
                blend_rect(image, x + i64::from(gx), y + i64::from(gy), w, h, c);
            },
        );
        width
    }
}

fn blend_rect(image: &mut RgbaImage, x: i64, y: i64, w: u32, h: u32, c: Color) {
    let alpha = u32::from(c.a());
    if alpha == 0 {
        return;
    }
    let src = [c.r(), c.g(), c.b()];
    let (iw, ih) = (i64::from(image.width()), i64::from(image.height()));
    for py in y.max(0)..(y + i64::from(h)).min(ih) {
        for px in x.max(0)..(x + i64::from(w)).min(iw) {
            let dst = image.get_pixel_mut(px as u32, py as u32);
            for (d, s) in dst.0.iter_mut().zip(src) {
                *d = ((u32::from(s) * alpha + u32::from(*d) * (255 - alpha)) / 255) as u8;
            }
            dst.0[3] = 255;
        }
    }
}

fn fill(image: &mut RgbaImage, x: u32, y: u32, w: u32, h: u32, rgb: [u8; 3]) {
    let color = Rgba([rgb[0], rgb[1], rgb[2], 255]);
    for py in y..(y + h).min(image.height()) {
        for px in x..(x + w).min(image.width()) {
            image.put_pixel(px, py, color);
        }
    }
}

/// How two images differ.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct DiffStats {
    pub diff_pixels: u64,
    pub total_pixels: u64,
    pub diff_pct: f64,
}

/// Marks each pixel whose largest channel difference is above `tolerance`
/// (and each pixel that only one image covers) in `#ff2d55` over a 25%
/// grayscale copy of `left`.
pub fn diff_images(left: &RgbaImage, right: &RgbaImage, tolerance: u8) -> (RgbaImage, DiffStats) {
    let (w, h) = (
        left.width().max(right.width()),
        left.height().max(right.height()),
    );
    let mut out = RgbaImage::new(w, h);
    let mut diff_pixels = 0u64;
    let mark = Rgba([DIFF_MARK[0], DIFF_MARK[1], DIFF_MARK[2], 255]);
    for (x, y, px) in out.enumerate_pixels_mut() {
        let a = left.get_pixel_checked(x, y);
        let b = right.get_pixel_checked(x, y);
        let differs = match (a, b) {
            (Some(a), Some(b)) => a.0.iter().zip(b.0).any(|(p, q)| p.abs_diff(q) > tolerance),
            _ => true,
        };
        *px = if differs {
            diff_pixels += 1;
            mark
        } else {
            let [r, g, b, _] = a.map_or([0; 4], |a| a.0);
            let luma = (u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114) / 1000;
            let gray = (luma / 4) as u8;
            Rgba([gray, gray, gray, 255])
        };
    }
    let total_pixels = u64::from(w) * u64::from(h);
    let diff_pct = if total_pixels == 0 {
        0.0
    } else {
        diff_pixels as f64 * 100.0 / total_pixels as f64
    };
    (
        out,
        DiffStats {
            diff_pixels,
            total_pixels,
            diff_pct,
        },
    )
}

/// Labels and switches for one comparison row.
#[derive(Clone, Debug, PartialEq)]
pub struct CompareOptions {
    pub title: Option<String>,
    pub left_label: String,
    pub right_label: String,
    pub diff: bool,
    pub tolerance: u8,
    pub keep_2x: bool,
}

impl Default for CompareOptions {
    fn default() -> Self {
        Self {
            title: None,
            left_label: "JS 0.27.5".into(),
            right_label: "Native".into(),
            diff: false,
            tolerance: 0,
            keep_2x: false,
        }
    }
}

impl CompareOptions {
    fn texts(&self) -> [&str; 3] {
        [
            self.title.as_deref().unwrap_or(""),
            &self.left_label,
            &self.right_label,
        ]
    }
}

/// What one row shows, for the JSON report.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PairReport {
    pub title: String,
    pub left_label: String,
    pub right_label: String,
    pub left: [u32; 2],
    pub right: [u32; 2],
    #[serde(flatten)]
    pub diff: Option<DiffStats>,
}

/// Composes one comparison row. Images of different sizes are an error,
/// except side by side with `keep_2x` and no difference panel.
pub fn compose_pair(
    fonts: &mut LabelFonts,
    left: &RgbaImage,
    right: &RgbaImage,
    options: &CompareOptions,
) -> Result<(RgbaImage, PairReport)> {
    let (ld, rd) = (left.dimensions(), right.dimensions());
    if ld != rd && (options.diff || !options.keep_2x) {
        bail!(
            "{} is {}×{} and {} is {}×{}: compare needs images of one size{}",
            options.left_label,
            ld.0,
            ld.1,
            options.right_label,
            rd.0,
            rd.1,
            if options.diff {
                ""
            } else {
                " (--keep-2x shows them side by side at their own sizes)"
            }
        );
    }
    let diff = options
        .diff
        .then(|| diff_images(left, right, options.tolerance));
    let stats = diff.as_ref().map(|(_, stats)| *stats);
    let mut panels = vec![
        (options.left_label.clone(), LEFT_BADGE, Cow::Borrowed(left)),
        (
            options.right_label.clone(),
            RIGHT_BADGE,
            Cow::Borrowed(right),
        ),
    ];
    let mut title = options
        .title
        .clone()
        .unwrap_or_else(|| format!("{} vs {}", options.left_label, options.right_label));
    let report_title = title.clone();
    if let Some((image, stats)) = diff {
        let counts = format!("{} px ({:.3}%)", stats.diff_pixels, stats.diff_pct);
        title = format!("{title}  ·  diff {counts}");
        panels.push((format!("Diff  {counts}"), DIFF_BADGE, Cow::Owned(image)));
    }

    let widths: Vec<u32> = panels
        .iter()
        .map(|(label, _, image)| {
            (image.width() + 2).max(fonts.measure(label, BADGE_SIZE) + 2 * BADGE_PAD)
        })
        .collect();
    let content_h = panels
        .iter()
        .map(|(_, _, image)| image.height() + 2)
        .max()
        .unwrap_or(0);
    let panels_w = widths.iter().sum::<u32>() + GAP * (widths.len() as u32 - 1);
    let width = 2 * MARGIN + panels_w.max(fonts.measure(&title, TITLE_SIZE));
    let height = MARGIN + TITLE_H + BADGE_H + BADGE_GAP + content_h + MARGIN;
    let mut canvas =
        RgbaImage::from_pixel(width, height, Rgba([CANVAS[0], CANVAS[1], CANVAS[2], 255]));

    fonts.draw(
        &mut canvas,
        i64::from(MARGIN),
        i64::from(MARGIN + 4),
        &title,
        TITLE_SIZE,
        TEXT,
    );
    let badge_y = MARGIN + TITLE_H;
    let image_y = badge_y + BADGE_H + BADGE_GAP;
    let mut x = MARGIN;
    for ((label, badge, image), panel_w) in panels.iter().zip(&widths) {
        let badge_w = fonts.measure(label, BADGE_SIZE) + 2 * BADGE_PAD;
        fill(&mut canvas, x, badge_y, badge_w, BADGE_H, *badge);
        let text_y = i64::from(badge_y) + (i64::from(BADGE_H) - (BADGE_SIZE * 1.25) as i64) / 2;
        fonts.draw(
            &mut canvas,
            i64::from(x + BADGE_PAD),
            text_y,
            label,
            BADGE_SIZE,
            TEXT,
        );
        fill(
            &mut canvas,
            x,
            image_y,
            image.width() + 2,
            image.height() + 2,
            BORDER,
        );
        imageops::replace(
            &mut canvas,
            &**image,
            i64::from(x + 1),
            i64::from(image_y + 1),
        );
        x += panel_w + GAP;
    }
    let report = PairReport {
        title: report_title,
        left_label: options.left_label.clone(),
        right_label: options.right_label.clone(),
        left: [left.width(), left.height()],
        right: [right.width(), right.height()],
        diff: stats,
    };
    Ok((canvas, report))
}

/// Stacks rows top to bottom on the canvas color.
pub fn stack_rows(rows: &[RgbaImage]) -> RgbaImage {
    let width = rows.iter().map(RgbaImage::width).max().unwrap_or(0);
    let height = rows.iter().map(RgbaImage::height).sum();
    let mut canvas =
        RgbaImage::from_pixel(width, height, Rgba([CANVAS[0], CANVAS[1], CANVAS[2], 255]));
    let mut y = 0;
    for row in rows {
        imageops::replace(&mut canvas, row, 0, i64::from(y));
        y += row.height();
    }
    canvas
}

/// One pair of a `--grid` file. Paths are relative to the file.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GridPair {
    pub left: PathBuf,
    pub right: PathBuf,
    pub title: Option<String>,
    pub left_label: Option<String>,
    pub right_label: Option<String>,
}

const COMPARE_USAGE: &str = "usage: compare <left.png> <right.png> --out <out.png> [--title <text>] \
[--left-label <text>] [--right-label <text>] [--diff] [--tolerance <0-255>] [--keep-2x]\n       \
compare --grid <pairs.json> --out <out.png> [--diff] [--tolerance <0-255>] [--keep-2x]";

fn open_png(path: &Path) -> Result<RgbaImage> {
    Ok(image::open(path)
        .with_context(|| format!("reading {}", path.display()))?
        .into_rgba8())
}

/// Runs the `compare` command and prints a JSON report.
pub fn run_compare_cli(args: &[String]) -> Result<()> {
    let report = run_compare_report(args)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn run_compare_report(args: &[String]) -> Result<serde_json::Value> {
    let mut options = CompareOptions::default();
    let (mut out, mut grid, mut inputs) = (None, None, Vec::new());
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .with_context(|| format!("{arg} needs a value\n{COMPARE_USAGE}"))
        };
        match arg.as_str() {
            "--out" => out = Some(PathBuf::from(value()?)),
            "--grid" => grid = Some(PathBuf::from(value()?)),
            "--title" => options.title = Some(value()?.clone()),
            "--left-label" => options.left_label = value()?.clone(),
            "--right-label" => options.right_label = value()?.clone(),
            "--tolerance" => {
                options.tolerance = value()?.parse().context("--tolerance takes 0-255")?
            }
            "--diff" => options.diff = true,
            "--keep-2x" => options.keep_2x = true,
            flag if flag.starts_with("--") => bail!("unknown flag {flag}\n{COMPARE_USAGE}"),
            path => inputs.push(PathBuf::from(path)),
        }
    }
    let out = out.with_context(|| format!("--out is required\n{COMPARE_USAGE}"))?;
    let pairs = match (grid, inputs.as_slice()) {
        (Some(grid), []) => {
            let text = std::fs::read_to_string(&grid)
                .with_context(|| format!("reading {}", grid.display()))?;
            let base = grid.parent().unwrap_or(Path::new(""));
            serde_json::from_str::<Vec<GridPair>>(&text)
                .with_context(|| format!("parsing {}", grid.display()))?
                .into_iter()
                .map(|pair| GridPair {
                    left: base.join(pair.left),
                    right: base.join(pair.right),
                    ..pair
                })
                .collect()
        }
        (None, [left, right]) => vec![GridPair {
            left: left.clone(),
            right: right.clone(),
            title: None,
            left_label: None,
            right_label: None,
        }],
        _ => bail!("give two images or --grid\n{COMPARE_USAGE}"),
    };
    if pairs.is_empty() {
        bail!("the grid file lists no pairs");
    }
    let rows_options: Vec<CompareOptions> = pairs
        .iter()
        .map(|pair| CompareOptions {
            title: pair.title.clone().or_else(|| options.title.clone()),
            left_label: pair
                .left_label
                .clone()
                .unwrap_or_else(|| options.left_label.clone()),
            right_label: pair
                .right_label
                .clone()
                .unwrap_or_else(|| options.right_label.clone()),
            ..options.clone()
        })
        .collect();
    let mut fonts = LabelFonts::for_texts(rows_options.iter().flat_map(CompareOptions::texts));
    let mut rows = Vec::with_capacity(pairs.len());
    let mut reports = Vec::with_capacity(pairs.len());
    for (pair, row_options) in pairs.iter().zip(&rows_options) {
        let (row, report) = compose_pair(
            &mut fonts,
            &open_png(&pair.left)?,
            &open_png(&pair.right)?,
            row_options,
        )
        .with_context(|| format!("{} and {}", pair.left.display(), pair.right.display()))?;
        rows.push(row);
        reports.push(report);
    }
    let image = match rows.len() {
        1 => rows.swap_remove(0),
        _ => stack_rows(&rows),
    };
    if let Some(dir) = out.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    image
        .save(&out)
        .with_context(|| format!("writing {}", out.display()))?;
    let report = serde_json::json!({
        "out": out,
        "width": image.width(),
        "height": image.height(),
        "pairs": reports,
    });
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(w: u32, h: u32, seed: u8) -> RgbaImage {
        RgbaImage::from_fn(w, h, |x, y| {
            Rgba([
                (x % 251) as u8,
                (y % 241) as u8,
                seed.wrapping_add((x ^ y) as u8),
                200,
            ])
        })
    }

    fn region(image: &RgbaImage, x: u32, y: u32, w: u32, h: u32) -> RgbaImage {
        imageops::crop_imm(image, x, y, w, h).to_image()
    }

    #[test]
    fn same_size_pair_copies_pixels_byte_for_byte_inside_borders() {
        let mut fonts = LabelFonts::for_texts([]);
        let (left, right) = (gradient(120, 80, 1), gradient(120, 80, 9));
        let (row, report) =
            compose_pair(&mut fonts, &left, &right, &CompareOptions::default()).unwrap();
        let image_y = MARGIN + TITLE_H + BADGE_H + BADGE_GAP;
        let right_x = MARGIN + 122 + GAP;
        assert_eq!(region(&row, MARGIN + 1, image_y + 1, 120, 80), left);
        assert_eq!(region(&row, right_x + 1, image_y + 1, 120, 80), right);
        assert_eq!(
            row.get_pixel(MARGIN, image_y).0,
            [BORDER[0], BORDER[1], BORDER[2], 255]
        );
        assert_eq!(
            row.get_pixel(0, 0).0,
            [CANVAS[0], CANVAS[1], CANVAS[2], 255]
        );
        assert_eq!(
            (report.left, report.right, report.diff),
            ([120, 80], [120, 80], None)
        );
        assert_eq!(report.title, "JS 0.27.5 vs Native");
        let title_ink = region(&row, MARGIN, MARGIN, 120, TITLE_H)
            .pixels()
            .filter(|p| p.0[..3] != CANVAS)
            .count();
        assert!(title_ink > 50, "title drew {title_ink} pixels");
    }

    #[test]
    fn mixed_sizes_fail_unless_keep_2x_shows_them_unscaled_without_diff() {
        let mut fonts = LabelFonts::for_texts([]);
        let (wide, narrow) = (gradient(200, 100, 1), gradient(100, 60, 2));
        let cases = [
            // (keep_2x, diff, accepted)
            (false, false, false),
            (false, true, false),
            (true, true, false),
            (true, false, true),
        ];
        for (keep_2x, diff, accepted) in cases {
            let options = CompareOptions {
                keep_2x,
                diff,
                ..CompareOptions::default()
            };
            for (left, right) in [(&wide, &narrow), (&narrow, &wide)] {
                match compose_pair(&mut fonts, left, right, &options) {
                    Ok((row, report)) => {
                        assert!(accepted, "keep_2x={keep_2x} diff={diff}");
                        assert_eq!(
                            [report.left, report.right],
                            [
                                [left.width(), left.height()],
                                [right.width(), right.height()]
                            ]
                        );
                        let image_y = MARGIN + TITLE_H + BADGE_H + BADGE_GAP;
                        let (w, h) = left.dimensions();
                        assert_eq!(region(&row, MARGIN + 1, image_y + 1, w, h), *left);
                    }
                    Err(error) => {
                        assert!(!accepted, "keep_2x={keep_2x} diff={diff}: {error}");
                        let text = error.to_string();
                        assert!(
                            text.contains("200×100") && text.contains("100×60"),
                            "{text}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn diff_counts_pixels_above_tolerance_and_uncovered_area() {
        let left = RgbaImage::from_pixel(10, 10, Rgba([100, 100, 100, 255]));
        let mut right = left.clone();
        for (i, delta) in [3u8, 3, 3, 3, 3, 3, 3, 2, 2, 1].into_iter().enumerate() {
            right.put_pixel(i as u32, 0, Rgba([100 + delta, 100, 100, 255]));
        }
        let cases = [(2, 7), (0, 10), (3, 0)];
        for (tolerance, expected) in cases {
            let (panel, stats) = diff_images(&left, &right, tolerance);
            assert_eq!(stats.diff_pixels, expected, "tolerance={tolerance}");
            assert_eq!(stats.total_pixels, 100);
            assert!((stats.diff_pct - expected as f64).abs() < 1e-9);
            let marked = panel.pixels().filter(|p| p.0[..3] == DIFF_MARK).count();
            assert_eq!(marked as u64, expected);
        }
        let (panel, _) = diff_images(&left, &right, 255);
        assert_eq!(panel.get_pixel(5, 5).0, [25, 25, 25, 255]);
        let taller = RgbaImage::from_pixel(10, 12, Rgba([100, 100, 100, 255]));
        assert_eq!(diff_images(&left, &taller, 0).1.diff_pixels, 20);
    }

    #[test]
    fn wide_rows_and_grid_stack_exceed_gpu_texture_limits() {
        let mut fonts = LabelFonts::for_texts([]);
        let (left, right) = (gradient(4600, 30, 1), gradient(4600, 30, 2));
        let options = CompareOptions {
            diff: true,
            ..CompareOptions::default()
        };
        let (row, report) = compose_pair(&mut fonts, &left, &right, &options).unwrap();
        assert!(row.width() > 3 * 4600, "row width {}", row.width());
        assert_eq!(report.diff.map(|d| d.total_pixels), Some(4600 * 30));
        let grid = stack_rows(&[row.clone(), row.clone(), RgbaImage::new(10, 10)]);
        assert_eq!(grid.dimensions(), (row.width(), 2 * row.height() + 10));
        assert_eq!(
            region(&grid, 0, row.height(), row.width(), row.height()),
            row
        );
    }

    #[test]
    fn cjk_labels_render_without_panic() {
        let options = CompareOptions {
            title: Some("斜杠菜单 · 中文标题".into()),
            left_label: "原版".into(),
            right_label: "Native 原生".into(),
            ..CompareOptions::default()
        };
        let mut fonts = LabelFonts::for_texts(options.texts());
        let image = gradient(40, 20, 3);
        let (row, report) = compose_pair(&mut fonts, &image, &image, &options).unwrap();
        assert_eq!(report.title, "斜杠菜单 · 中文标题");
        let has_cjk_font = CJK_FONTS.iter().any(|p| Path::new(p).exists());
        let ink = region(&row, MARGIN, MARGIN, row.width() - 2 * MARGIN, TITLE_H)
            .pixels()
            .filter(|p| p.0[..3] != CANVAS)
            .count();
        assert!(!has_cjk_font || ink > 100, "CJK title drew {ink} pixels");
    }

    #[test]
    fn compare_cli_writes_pair_and_grid_reports() {
        let dir = std::env::temp_dir().join(format!("ui-harness-compare-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        gradient(1280, 800, 1).save(dir.join("js.png")).unwrap();
        gradient(2560, 1600, 3).save(dir.join("js@2x.png")).unwrap();
        gradient(1280, 800, 2).save(dir.join("native.png")).unwrap();
        std::fs::write(
            dir.join("pairs.json"),
            r#"[{"left": "js.png", "right": "native.png", "title": "a"},
                {"left": "native.png", "right": "native.png", "right_label": "B"}]"#,
        )
        .unwrap();
        let arg = |s: &str| s.to_string();
        let path = |name: &str| dir.join(name).display().to_string();
        let pair = [
            path("js.png"),
            path("native.png"),
            arg("--out"),
            path("pair.png"),
            arg("--diff"),
        ];
        let pair_report = run_compare_report(&pair).unwrap();
        assert_eq!(pair_report["pairs"][0]["left_label"], "JS 0.27.5");
        assert_eq!(pair_report["pairs"][0]["right_label"], "Native");
        assert_eq!(pair_report["pairs"][0]["title"], "JS 0.27.5 vs Native");

        let custom_labels = [
            path("js.png"),
            path("native.png"),
            arg("--out"),
            path("before-after.png"),
            arg("--left-label"),
            arg("Native before"),
            arg("--right-label"),
            arg("Native after"),
            arg("--diff"),
        ];
        let custom_report = run_compare_report(&custom_labels).unwrap();
        assert_eq!(custom_report["pairs"][0]["left_label"], "Native before");
        assert_eq!(custom_report["pairs"][0]["right_label"], "Native after");
        assert_eq!(
            custom_report["pairs"][0]["title"],
            "Native before vs Native after"
        );

        let grid = [
            arg("--grid"),
            path("pairs.json"),
            arg("--out"),
            path("out/grid.png"),
            arg("--left-label"),
            arg("Before"),
            arg("--right-label"),
            arg("After"),
            arg("--diff"),
        ];
        let grid_report = run_compare_report(&grid).unwrap();
        assert_eq!(grid_report["pairs"][0]["left_label"], "Before");
        assert_eq!(grid_report["pairs"][0]["right_label"], "After");
        assert_eq!(grid_report["pairs"][1]["left_label"], "Before");
        assert_eq!(grid_report["pairs"][1]["right_label"], "B");
        let pair_image = image::open(dir.join("pair.png")).unwrap();
        let grid_image = image::open(dir.join("out/grid.png")).unwrap();
        assert_eq!(pair_image.width(), 2 * MARGIN + 3 * 1282 + 2 * GAP);
        assert_eq!(grid_image.height(), 2 * pair_image.height());
        for bad in [
            &pair[..2],
            &[arg("--out"), path("x.png")][..],
            &[arg("--bogus")][..],
            &[
                path("js@2x.png"),
                path("native.png"),
                arg("--out"),
                path("mismatch.png"),
            ][..],
        ] {
            assert!(run_compare_cli(bad).is_err(), "{bad:?}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}
