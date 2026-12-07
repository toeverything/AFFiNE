use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, ensure};
use ui::{App, PathPromptOptions, Pixels, Point, Size, Window};

use super::{
    ExportFile, ExportFormat, ImportFormat, MAX_FILE_BYTES, SourceFile, check_file_count, pdf,
    show_error,
};

pub(crate) fn choose_files(
    format: ImportFormat,
    window: &Window,
    cx: &App,
    done: impl FnOnce(Result<Vec<SourceFile>>, &mut Window, &mut App) + 'static,
) {
    let description = match format {
        ImportFormat::Markdown => "Select Markdown files",
        ImportFormat::Html => "Select HTML files",
        ImportFormat::Snapshot => "Select BlockSuite ZIP snapshots",
    };
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some(description.into()),
    });
    let executor = cx.background_executor().clone();
    window
        .spawn(cx, async move |cx| {
            let result = match picked.await {
                Ok(Ok(Some(paths))) => {
                    executor
                        .spawn(async move { read_files(paths, format) })
                        .await
                }
                Ok(Ok(None)) => Ok(Vec::new()),
                Ok(Err(error)) => Err(error),
                Err(_) => Ok(Vec::new()),
            };
            let _ = cx.update(|window, cx| done(result, window, cx));
        })
        .detach();
}

fn read_files(paths: Vec<PathBuf>, format: ImportFormat) -> Result<Vec<SourceFile>> {
    check_file_count(paths.len())?;
    let mut remaining = MAX_FILE_BYTES;
    paths
        .into_iter()
        .map(|path| {
            let name = path
                .file_name()
                .context("The file has no name.")?
                .to_string_lossy()
                .into_owned();
            let extension = path
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            let valid = match format {
                ImportFormat::Markdown => matches!(extension.as_str(), "md" | "markdown"),
                ImportFormat::Html => matches!(extension.as_str(), "html" | "htm"),
                ImportFormat::Snapshot => true,
            };
            ensure!(valid, "{name} has an unsupported file extension.");
            let mut bytes = Vec::new();
            File::open(&path)?
                .take(remaining as u64 + 1)
                .read_to_end(&mut bytes)?;
            ensure!(
                bytes.len() <= remaining,
                "Select files totaling no more than 64 MB."
            );
            remaining -= bytes.len();
            Ok(SourceFile { name, bytes })
        })
        .collect()
}

/// Save an export. PNG and PDF hold the next rendered frame of the editor area `region`.
pub(crate) fn deliver(
    format: ExportFormat,
    file: ExportFile,
    region: Option<(Point<Pixels>, Size<Pixels>)>,
    window: &mut Window,
    cx: &mut App,
) {
    if !matches!(format, ExportFormat::Png | ExportFormat::Pdf) {
        return save(format, file, window, cx);
    }
    // Draw outside the update that runs the menu action, as the frame renders the shell.
    window.defer(cx, move |window, cx| {
        match capture(region, window, cx).and_then(|image| visual_file(format, file, image)) {
            Ok(file) => save(format, file, window, cx),
            Err(error) => show_error("Export failed", error, window, cx),
        }
    });
}

fn capture(
    region: Option<(Point<Pixels>, Size<Pixels>)>,
    window: &mut Window,
    cx: &mut App,
) -> Result<image::RgbaImage> {
    let (origin, size) = region.context("Open the document in a pane to export it.")?;
    window.refresh();
    let frame = window.draw(cx);
    let image = window.render_to_image();
    frame.clear(cx);
    let image = image?;
    let (x, y, width, height) = crop_rect(
        [f32::from(origin.x), f32::from(origin.y)],
        [f32::from(size.width), f32::from(size.height)],
        window.scale_factor(),
        (image.width(), image.height()),
    )
    .context("The document is not visible.")?;
    Ok(image::imageops::crop_imm(&image, x, y, width, height).to_image())
}

/// The device pixels of a logical rectangle, clipped to the frame.
fn crop_rect(
    origin: [f32; 2],
    size: [f32; 2],
    scale: f32,
    (frame_width, frame_height): (u32, u32),
) -> Option<(u32, u32, u32, u32)> {
    let edge = |value: f32, limit: u32| (value * scale).round().clamp(0.0, limit as f32) as u32;
    let (x0, y0) = (edge(origin[0], frame_width), edge(origin[1], frame_height));
    let x1 = edge(origin[0] + size[0], frame_width);
    let y1 = edge(origin[1] + size[1], frame_height);
    (x1 > x0 && y1 > y0).then_some((x0, y0, x1 - x0, y1 - y0))
}

fn visual_file(
    format: ExportFormat,
    file: ExportFile,
    image: image::RgbaImage,
) -> Result<ExportFile> {
    let stem = file.name.strip_suffix(".html").unwrap_or(&file.name);
    let (suffix, bytes) = if format == ExportFormat::Png {
        let mut bytes = Vec::new();
        image.write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )?;
        ("png", bytes)
    } else {
        // Composite over white, as PDF images here carry no alpha channel.
        let rgb: Vec<u8> = image
            .pixels()
            .flat_map(|pixel| {
                let [r, g, b, a] = pixel.0;
                [r, g, b].map(|c| {
                    ((u32::from(c) * u32::from(a) + 255 * (255 - u32::from(a))) / 255) as u8
                })
            })
            .collect();
        ("pdf", pdf::encode_rgb(image.width(), image.height(), &rgb)?)
    };
    Ok(ExportFile {
        name: format!("{stem}.{suffix}"),
        bytes,
    })
}

fn save(format: ExportFormat, mut file: ExportFile, window: &mut Window, cx: &mut App) {
    let directory = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let picked = cx.prompt_for_new_path(&directory, Some(&file.name));
    let executor = cx.background_executor().clone();
    let print = format == ExportFormat::Print;
    if print {
        file.bytes.extend_from_slice(
            b"<script>addEventListener('load', () => print(), { once: true })</script>",
        );
    }
    window
        .spawn(cx, async move |cx| {
            let path = match picked.await {
                Ok(Ok(Some(path))) => path,
                Ok(Err(error)) => {
                    let _ = cx.update(|window, cx| show_error("Export failed", error, window, cx));
                    return;
                }
                _ => return,
            };
            let result = executor
                .spawn(async move {
                    write_file(&path, &file)?;
                    Ok::<_, anyhow::Error>(path)
                })
                .await;
            let _ = cx.update(|window, cx| match result {
                Ok(path) if print => cx.open_with_system(&path),
                Err(error) => show_error("Export failed", error, window, cx),
                _ => {}
            });
        })
        .detach();
}

pub(super) fn write_file(path: &Path, file: &ExportFile) -> Result<()> {
    std::fs::write(path, &file.bytes).with_context(|| format!("Cannot write {}.", file.name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_crop_scales_to_device_pixels_and_clips_to_the_frame() {
        for (origin, size, scale, expected) in [
            ([10.0, 20.0], [100.0, 50.0], 2.0, Some((20, 40, 200, 100))),
            ([-5.0, 0.0], [50.0, 50.0], 1.0, Some((0, 0, 45, 50))),
            ([300.0, 0.0], [100.0, 50.0], 1.0, Some((300, 0, 20, 50))),
            ([400.0, 0.0], [10.0, 10.0], 1.0, None),
            ([0.0, 0.0], [0.0, 10.0], 1.0, None),
        ] {
            assert_eq!(crop_rect(origin, size, scale, (320, 240)), expected);
        }
    }

    #[test]
    fn visual_files_use_png_and_pdf_magic_and_the_document_name() -> Result<()> {
        let image = image::RgbaImage::from_fn(4, 3, |x, _| {
            image::Rgba([0, 0, 0, if x == 0 { 0 } else { 255 }])
        });
        let html = || ExportFile {
            name: "Plan.html".into(),
            bytes: Vec::new(),
        };
        let png = visual_file(ExportFormat::Png, html(), image.clone())?;
        assert_eq!(png.name, "Plan.png");
        assert!(png.bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(image::load_from_memory(&png.bytes)?.to_rgba8(), image);
        let pdf = visual_file(ExportFormat::Pdf, html(), image)?;
        assert_eq!(pdf.name, "Plan.pdf");
        assert!(pdf.bytes.starts_with(b"%PDF-1.4\n") && pdf.bytes.ends_with(b"%%EOF\n"));
        Ok(())
    }
}
