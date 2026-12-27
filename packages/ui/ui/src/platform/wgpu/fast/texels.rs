//! Writes into the `Rgba32Uint` textures that carry instance data and path
//! triangles on WebGL2, which has no storage buffers.
//!
//! The data of a texture is its texels in row-major order, 16 bytes each. A
//! run of bytes that spans many rows is written with at most four
//! `Queue::write_texture` calls: the rest of its first row, all its whole
//! rows as one block, the start of its last row, and a last partial texel
//! padded with zeros. Each call is a `texSubImage2D` on WebGL2, which costs
//! the same for a row as for a block of rows.

use std::ops::Range;

/// The bytes of one texel.
pub(crate) const TEXEL_SIZE: u64 = 16;

/// A block of texels that one `write_texture` call fills, from `bytes` of the
/// data, `width * 16` bytes a row.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TexelCopy {
    pub(crate) x: u32,
    pub(crate) y: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) bytes: Range<usize>,
}

/// The copies that write `len` bytes at byte `offset` of a texture `width`
/// texels wide and `height` tall: whole texels first, then the bytes of a
/// last partial texel, which the caller pads with zeros to a whole texel.
/// Returns `None` if the bytes go past the texture's last texel.
pub(crate) fn plan(offset: u64, len: usize, width: u32, height: u32) -> Option<Vec<TexelCopy>> {
    let width64 = u64::from(width);
    let first = offset / TEXEL_SIZE;
    let texels = (len as u64).div_ceil(TEXEL_SIZE);
    if first + texels > width64 * u64::from(height) {
        return None;
    }
    let mut copies = Vec::with_capacity(4);
    let (mut x, mut y) = ((first % width64) as u32, (first / width64) as u32);
    let mut byte = 0usize;
    let mut whole = len as u64 / TEXEL_SIZE;
    let mut push = |x: u32, y: u32, width: u32, height: u32, byte: &mut usize, count: usize| {
        copies.push(TexelCopy {
            x,
            y,
            width,
            height,
            bytes: *byte..*byte + count,
        });
        *byte += count;
    };
    if x > 0 && whole > 0 {
        let head = whole.min(u64::from(width - x)) as u32;
        push(
            x,
            y,
            head,
            1,
            &mut byte,
            head as usize * TEXEL_SIZE as usize,
        );
        whole -= u64::from(head);
        x += head;
        if x == width {
            (x, y) = (0, y + 1);
        }
    }
    let rows = (whole / width64) as u32;
    if rows > 0 {
        let count = (u64::from(rows) * width64 * TEXEL_SIZE) as usize;
        push(0, y, width, rows, &mut byte, count);
        whole -= u64::from(rows) * width64;
        y += rows;
    }
    if whole > 0 {
        let tail = whole as u32;
        push(
            x,
            y,
            tail,
            1,
            &mut byte,
            tail as usize * TEXEL_SIZE as usize,
        );
        x += tail;
    }
    if byte < len {
        let rest = len - byte;
        push(x, y, 1, 1, &mut byte, rest);
    }
    Some(copies)
}

/// Writes `data` at byte `offset` of `texture`, `width` texels wide and
/// `height` tall. Returns the number of `write_texture` calls.
pub(crate) fn write(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    (width, height): (u32, u32),
    offset: u64,
    data: &[u8],
) -> usize {
    let Some(copies) = plan(offset, data.len(), width, height) else {
        log::error!(
            "texture write out of bounds; dropping {} bytes at byte {offset}",
            data.len()
        );
        return 0;
    };
    let mut padded = [0u8; TEXEL_SIZE as usize];
    for copy in &copies {
        let bytes = &data[copy.bytes.clone()];
        let bytes = if bytes.len() < TEXEL_SIZE as usize {
            padded[..bytes.len()].copy_from_slice(bytes);
            &padded[..]
        } else {
            bytes
        };
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: copy.x,
                    y: copy.y,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(copy.width * TEXEL_SIZE as u32),
                rows_per_image: Some(copy.height),
            },
            wgpu::Extent3d {
                width: copy.width,
                height: copy.height,
                depth_or_array_layers: 1,
            },
        );
    }
    copies.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The texture after writing `data` at byte `offset` one row at a time,
    /// as the instance texture was written before.
    fn by_rows(texture: &mut [u8], width: u32, offset: u64, data: &[u8]) -> usize {
        let mut calls = 0;
        let (mut byte, mut texel) = (0usize, offset / TEXEL_SIZE);
        while byte < data.len() {
            let x = texel % u64::from(width);
            let complete = (data.len() - byte) as u64 / TEXEL_SIZE;
            let texels = complete.min(u64::from(width) - x);
            let start = (texel * TEXEL_SIZE) as usize;
            calls += 1;
            if texels > 0 {
                let count = (texels * TEXEL_SIZE) as usize;
                texture[start..start + count].copy_from_slice(&data[byte..byte + count]);
                byte += count;
                texel += texels;
                continue;
            }
            let rest = data.len() - byte;
            texture[start..start + 16].fill(0);
            texture[start..start + rest].copy_from_slice(&data[byte..]);
            byte = data.len();
        }
        calls
    }

    /// The texture after the planned copies, each writing its block of rows.
    fn by_plan(texture: &mut [u8], width: u32, height: u32, offset: u64, data: &[u8]) -> usize {
        let copies = plan(offset, data.len(), width, height).expect("in bounds");
        for copy in &copies {
            let mut source = data[copy.bytes.clone()].to_vec();
            source.resize(source.len().next_multiple_of(16), 0);
            let row_bytes = copy.width as usize * 16;
            for row in 0..copy.height as usize {
                let texel = (copy.y as usize + row) * width as usize + copy.x as usize;
                texture[texel * 16..texel * 16 + row_bytes]
                    .copy_from_slice(&source[row * row_bytes..(row + 1) * row_bytes]);
            }
        }
        copies.len()
    }

    #[test]
    fn texel_plan_writes_the_bytes_rows_do_in_at_most_four_copies() {
        let (width, height) = (7u32, 9u32);
        // (first texel, bytes): within a row, from a row's start, from its
        // middle, whole rows, a partial last texel, the texture's last texel.
        let cases = [
            (0, 16),
            (0, 7 * 16),
            (3, 4 * 16),
            (3, 2 * 16),
            (0, 3 * 7 * 16),
            (5, 3 * 7 * 16 + 5),
            (2, 40 * 16 + 9),
            (6, 9),
            (0, 7),
            (7 * 9 - 1, 16),
            (10, 0),
        ];
        for (first, len) in cases {
            let data: Vec<u8> = (0..len).map(|i| (i % 251) as u8 + 1).collect();
            let size = (width * height) as usize * 16;
            let (mut rows, mut planned) = (vec![0xAAu8; size], vec![0xAAu8; size]);
            let offset = first * TEXEL_SIZE;
            let row_calls = by_rows(&mut rows, width, offset, &data);
            let calls = by_plan(&mut planned, width, height, offset, &data);
            assert!(
                rows == planned,
                "bytes differ at texel {first}, {len} bytes"
            );
            assert!(
                calls <= 4 && calls <= row_calls,
                "{calls} copies for {len} bytes"
            );
        }
        assert_eq!(plan(7 * 9 * 16 - 16, 17, width, height), None);
    }
}
