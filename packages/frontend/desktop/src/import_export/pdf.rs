//! A minimal PDF 1.4 writer that places a rendered RGB image on A4-wide pages.

use std::io::Write as _;

use anyhow::{Result, ensure};
use flate2::{Compression, write::ZlibEncoder};

/// A4 width and height in points.
const PAGE: (f64, f64) = (595.0, 842.0);

/// Encode the document image in row bands. The final page can be shorter than A4.
pub(super) fn encode(image: &image::RgbaImage) -> Result<Vec<u8>> {
    let (width, height) = image.dimensions();
    ensure!(width > 0 && height > 0, "The rendered page is empty.");
    let row = width as usize * 4;
    let scale = PAGE.0 / f64::from(width);
    let band = ((PAGE.1 / scale).floor() as usize).clamp(1, height as usize);
    let bands = image.as_raw().chunks(row * band);
    let mut out = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut offsets = Vec::new();
    let mut object = |out: &mut Vec<u8>, body: &[u8]| {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n", offsets.len()).as_bytes());
        out.extend(body);
        out.extend(b"\nendobj\n");
    };
    let kids: Vec<_> = (0..bands.len())
        .map(|index| format!("{} 0 R", 3 + index * 3))
        .collect();
    object(&mut out, b"<< /Type /Catalog /Pages 2 0 R >>");
    object(
        &mut out,
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            bands.len()
        )
        .as_bytes(),
    );
    let mut rgb_row = Vec::with_capacity(width as usize * 3);
    for (index, pixels) in bands.enumerate() {
        let rows = pixels.len() / row;
        let page_height = rows as f64 * scale;
        let first = 3 + index * 3;
        object(
            &mut out,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {page_height:.2}] /Resources << /XObject << /Im0 {} 0 R >> >> /Contents {} 0 R >>",
                PAGE.0,
                first + 2,
                first + 1
            )
            .as_bytes(),
        );
        let content = format!("q {} 0 0 {page_height:.2} 0 0 cm /Im0 Do Q", PAGE.0);
        object(
            &mut out,
            &[
                format!("<< /Length {} >>\nstream\n", content.len()).as_bytes(),
                content.as_bytes(),
                b"\nendstream",
            ]
            .concat(),
        );
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        // Composite over white, as the PDF image has no alpha channel.
        for rgba_row in pixels.chunks_exact(row) {
            rgb_row.clear();
            for pixel in rgba_row.chunks_exact(4) {
                let alpha = u16::from(pixel[3]);
                rgb_row.extend(
                    pixel[..3].iter().map(|&value| {
                        ((u16::from(value) * alpha + 255 * (255 - alpha)) / 255) as u8
                    }),
                );
            }
            encoder.write_all(&rgb_row)?;
        }
        let data = encoder.finish()?;
        object(
            &mut out,
            &[
                format!(
                    "<< /Type /XObject /Subtype /Image /Width {width} /Height {rows} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode /Length {} >>\nstream\n",
                    data.len()
                )
                .as_bytes(),
                &data,
                b"\nendstream",
            ]
            .concat(),
        );
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
    for offset in &offsets {
        out.extend(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            offsets.len() + 1
        )
        .as_bytes(),
    );
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;

    use super::*;

    fn text(bytes: &[u8]) -> String {
        String::from_utf8_lossy(bytes).into_owned()
    }

    #[test]
    fn pdf_pages_split_tall_renders_and_keep_a_valid_cross_reference_table() -> Result<()> {
        // 100 px wide: one A4 page holds 141 rows, so 300 rows need three pages.
        for (height, pages) in [(1, 1), (141, 1), (142, 2), (300, 3)] {
            let rgb: Vec<u8> = (0..100 * height * 3).map(|i| (i % 251) as u8).collect();
            let image = image::RgbaImage::from_fn(100, height, |x, y| {
                let offset = ((y * 100 + x) * 3) as usize;
                image::Rgba([rgb[offset], rgb[offset + 1], rgb[offset + 2], 255])
            });
            let pdf = encode(&image)?;
            let body = text(&pdf);
            assert!(pdf.starts_with(b"%PDF-1.4\n"));
            assert!(pdf.ends_with(b"%%EOF\n"));
            assert!(body.contains(&format!("/Count {pages} ")));
            assert_eq!(body.matches("/Type /Page ").count(), pages as usize);

            let start: usize = body
                .rsplit("startxref\n")
                .next()
                .and_then(|tail| tail.lines().next())
                .and_then(|line| line.parse().ok())
                .expect("startxref offset");
            assert!(pdf[start..].starts_with(b"xref\n"));
            let entries: Vec<usize> = text(&pdf[start..])
                .lines()
                .skip(3)
                .take_while(|line| line.ends_with(" n "))
                .map(|line| line[..10].parse().expect("offset"))
                .collect();
            assert_eq!(entries.len(), 2 + pages as usize * 3);
            for (index, offset) in entries.iter().enumerate() {
                assert!(pdf[*offset..].starts_with(format!("{} 0 obj\n", index + 1).as_bytes()));
            }

            let find = |from: usize, needle: &[u8]| {
                pdf[from..]
                    .windows(needle.len())
                    .position(|window| window == needle)
                    .map(|at| from + at)
            };
            let mut decoded = Vec::new();
            let mut at = 0;
            while let Some(found) = find(at, b"/FlateDecode /Length ") {
                let digits = found + b"/FlateDecode /Length ".len();
                let length: usize = text(&pdf[digits..])
                    .split(' ')
                    .next()
                    .expect("length")
                    .parse()?;
                let data = find(digits, b"stream\n").expect("stream") + 7;
                let mut pixels = Vec::new();
                flate2::read::ZlibDecoder::new(&pdf[data..data + length])
                    .read_to_end(&mut pixels)?;
                decoded.extend(pixels);
                at = data + length;
            }
            assert_eq!(decoded, rgb);
        }
        assert!(encode(&image::RgbaImage::new(0, 1)).is_err());
        Ok(())
    }
}
