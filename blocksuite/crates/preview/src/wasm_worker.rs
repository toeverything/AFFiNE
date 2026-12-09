//! Linear-memory request ABI of the preview Web Workers.
//!
//! The host calls `prepare(len)` and writes one request frame `[opcode, ...payload]` into the
//! returned buffer, then calls `invoke()` and reads `invoke()` bytes at `output_ptr()`. The frame
//! starts with `0x01` and a binary payload on success, or `0x00` and UTF-8 error text on failure.
//! Rust only gives out the addresses of its own buffers and never reads an address from the host.

use wasm_bindgen::prelude::*;

use crate::cache::CacheLimits;
use crate::engine::PreviewEngine;

#[cfg(feature = "typst")]
use crate::PreviewDate;
#[cfg(feature = "math")]
use crate::math::{MathDisplayMode, MathRenderOptions};
#[cfg(feature = "mermaid")]
use crate::mermaid::{MermaidOptions, MermaidTheme};
#[cfg(feature = "pdf")]
use crate::pdf::PdfRenderRequest;

std::thread_local! {
    static WORKER_STATE: std::cell::RefCell<RawWorkerState> =
        std::cell::RefCell::new(RawWorkerState::new());
}

/// Largest request frame that `prepare` accepts: a 256 MiB PDF plus its request header.
const MAX_REQUEST_BYTES: u32 = 256 * 1024 * 1024 + 64;
/// Buffers larger than this go back to the allocator after each request.
const RETAINED_BUFFER_BYTES: usize = 1024 * 1024;

const OPCODE_PDF_OPEN: u8 = 5;
const OPCODE_PDF_RENDER: u8 = 6;
const OPCODE_PDF_CLOSE: u8 = 7;

struct RawWorkerState {
    engine: PreviewEngine,
    input: Vec<u8>,
    output: Vec<u8>,
}

impl RawWorkerState {
    fn new() -> Self {
        #[cfg_attr(not(feature = "typst"), allow(unused_mut))]
        let mut engine = PreviewEngine::new(CacheLimits::MOBILE_DEFAULT);
        #[cfg(feature = "typst")]
        {
            let _ = engine.register_font(crate::NEW_CM_MATH_OTF.to_vec());
        }
        Self {
            engine,
            input: Vec::new(),
            output: Vec::new(),
        }
    }

    /// Dispatches `[opcode, ...payload]` and returns a binary response frame:
    /// - `0x01` + binary payload on success
    /// - `0x00` + UTF-8 error text on failure
    fn dispatch(&mut self) -> Result<Vec<u8>, String> {
        let (&opcode, payload) = self
            .input
            .split_first()
            .ok_or_else(|| "empty worker request".to_string())?;
        match opcode {
            1 => {
                let faces = self
                    .engine
                    .register_font(payload.to_vec())
                    .map_err(|e| e.to_string())?;
                let mut frame = Vec::with_capacity(5);
                frame.push(1);
                frame.extend_from_slice(&(faces as u32).to_le_bytes());
                Ok(frame)
            }
            2 => {
                #[cfg(feature = "mermaid")]
                {
                    let (&theme_tag, src_bytes) = payload
                        .split_first()
                        .ok_or_else(|| "missing mermaid theme header".to_string())?;
                    let theme = match theme_tag {
                        0 => None,
                        1 => Some(MermaidTheme::Light),
                        2 => Some(MermaidTheme::Dark),
                        other => return Err(format!("invalid mermaid theme tag {other}")),
                    };
                    let source =
                        std::str::from_utf8(src_bytes).map_err(|e| format!("invalid utf8: {e}"))?;
                    let opts = MermaidOptions {
                        theme,
                        ..MermaidOptions::default()
                    };
                    let svg = self
                        .engine
                        .render_mermaid_svg(source, &opts)
                        .map_err(|e| e.to_string())?;
                    let mut frame = Vec::with_capacity(1 + svg.len());
                    frame.push(1);
                    frame.extend_from_slice(svg.as_bytes());
                    Ok(frame)
                }
                #[cfg(not(feature = "mermaid"))]
                {
                    Err("mermaid feature disabled in this worker".to_string())
                }
            }
            3 => {
                #[cfg(feature = "math")]
                {
                    let latex =
                        std::str::from_utf8(payload).map_err(|e| format!("invalid utf8: {e}"))?;
                    let out = self
                        .engine
                        .render_latex_svg(latex, &MathRenderOptions::default())
                        .map_err(|e| e.to_string())?;
                    let mut frame = Vec::with_capacity(1 + out.svg.len());
                    frame.push(1);
                    frame.extend_from_slice(out.svg.as_bytes());
                    Ok(frame)
                }
                #[cfg(not(feature = "math"))]
                {
                    Err("math feature disabled in this worker".to_string())
                }
            }
            4 => {
                #[cfg(feature = "typst")]
                {
                    if payload.len() < 4 {
                        return Err("missing typst page_index header".to_string());
                    }
                    let page_index =
                        u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]])
                            as usize;
                    let source = std::str::from_utf8(&payload[4..])
                        .map_err(|e| format!("invalid utf8: {e}"))?;
                    let (page_count, page) = self
                        .engine
                        .compile_typst_page_svg_with_count(source, PreviewDate::DEFAULT, page_index)
                        .map_err(|e| match e {
                            crate::PreviewError::PageOutOfRange { index, page_count } => {
                                format!("typst page_index {index} out of range ({page_count})")
                            }
                            other => other.to_string(),
                        })?;
                    let mut frame = Vec::with_capacity(5 + page.svg.len());
                    frame.push(1);
                    frame.extend_from_slice(&(page_count as u32).to_le_bytes());
                    frame.extend_from_slice(page.svg.as_bytes());
                    Ok(frame)
                }
                #[cfg(not(feature = "typst"))]
                {
                    Err("typst feature disabled in this worker".to_string())
                }
            }
            OPCODE_PDF_OPEN => {
                #[cfg(feature = "pdf")]
                {
                    let doc_id = read_doc_id(payload)?;
                    // Reuses the request buffer: the PDF bytes move to its start in place, so no
                    // second buffer is allocated.
                    let mut pdf_bytes = std::mem::take(&mut self.input);
                    pdf_bytes.drain(..5);
                    self.engine
                        .load_pdf_with_handle(doc_id, pdf_bytes)
                        .map_err(|e| e.to_string())?;
                    let page_count = self
                        .engine
                        .pdf_page_count(doc_id)
                        .map_err(|e| e.to_string())?;
                    let mut frame = Vec::with_capacity(5);
                    frame.push(1);
                    frame.extend_from_slice(&(page_count as u32).to_le_bytes());
                    Ok(frame)
                }
                #[cfg(not(feature = "pdf"))]
                {
                    Err("pdf feature disabled in this worker".to_string())
                }
            }
            OPCODE_PDF_RENDER => {
                #[cfg(feature = "pdf")]
                {
                    if payload.len() != 12 {
                        return Err("pdf render request needs doc_id, page_index and scale".into());
                    }
                    let doc_id = read_doc_id(payload)?;
                    let page_index =
                        u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]])
                            as usize;
                    let raw_scale =
                        f32::from_le_bytes([payload[8], payload[9], payload[10], payload[11]]);
                    let scale = if raw_scale.is_finite() && raw_scale > 0.0 {
                        raw_scale.clamp(0.25, 4.0)
                    } else {
                        1.0
                    };
                    let (page_count, buf) = self
                        .engine
                        .render_pdf_page(doc_id, PdfRenderRequest::for_page(page_index, scale))
                        .map_err(|e| e.to_string())?;
                    let mut frame = Vec::with_capacity(13 + buf.pixels.len());
                    frame.push(1);
                    frame.extend_from_slice(&(page_count as u32).to_le_bytes());
                    frame.extend_from_slice(&buf.width_px.to_le_bytes());
                    frame.extend_from_slice(&buf.height_px.to_le_bytes());
                    frame.extend_from_slice(&buf.pixels);
                    Ok(frame)
                }
                #[cfg(not(feature = "pdf"))]
                {
                    Err("pdf feature disabled in this worker".to_string())
                }
            }
            OPCODE_PDF_CLOSE => {
                #[cfg(feature = "pdf")]
                {
                    let doc_id = read_doc_id(payload)?;
                    self.engine.unload_pdf(doc_id);
                    Ok(vec![1])
                }
                #[cfg(not(feature = "pdf"))]
                {
                    Err("pdf feature disabled in this worker".to_string())
                }
            }
            8 => {
                #[cfg(feature = "math")]
                {
                    if payload.len() < 15 {
                        return Err("missing math rgba header".to_string());
                    }
                    let mode = match payload[0] {
                        0 => MathDisplayMode::Inline,
                        1 => MathDisplayMode::Display,
                        other => return Err(format!("invalid math display mode tag {other}")),
                    };
                    let raw_fs =
                        f32::from_le_bytes([payload[1], payload[2], payload[3], payload[4]]);
                    let raw_pad =
                        f32::from_le_bytes([payload[5], payload[6], payload[7], payload[8]]);
                    let raw_scale =
                        f32::from_le_bytes([payload[9], payload[10], payload[11], payload[12]]);
                    let color_len = u16::from_le_bytes([payload[13], payload[14]]) as usize;
                    if payload.len() < 15 + color_len {
                        return Err("truncated math rgba color_css".to_string());
                    }
                    let color_css = std::str::from_utf8(&payload[15..15 + color_len])
                        .map_err(|e| format!("invalid color_css utf8: {e}"))?
                        .to_string();
                    let latex = std::str::from_utf8(&payload[15 + color_len..])
                        .map_err(|e| format!("invalid latex utf8: {e}"))?;
                    let font_size_pt = if raw_fs.is_finite() && raw_fs > 0.0 {
                        f64::from(raw_fs.clamp(6.0, 96.0))
                    } else {
                        16.0
                    };
                    let padding_pt = if raw_pad.is_finite() && raw_pad >= 0.0 {
                        f64::from(raw_pad.min(32.0))
                    } else {
                        0.0
                    };
                    let scale = if raw_scale.is_finite() && raw_scale > 0.0 {
                        raw_scale.clamp(1.0, 4.0)
                    } else {
                        2.0
                    };
                    let opts = MathRenderOptions {
                        mode,
                        font_size_pt,
                        padding_pt,
                        color_css,
                    };
                    let (width_pt, ascent_pt, descent_pt, image) = self
                        .engine
                        .render_latex_rgba_arc(latex, &opts, scale)
                        .map_err(|e| e.to_string())?;
                    let mut frame = Vec::with_capacity(21 + image.pixels.len());
                    frame.push(1);
                    frame.extend_from_slice(&(width_pt as f32).to_le_bytes());
                    frame.extend_from_slice(&(ascent_pt as f32).to_le_bytes());
                    frame.extend_from_slice(&(descent_pt as f32).to_le_bytes());
                    frame.extend_from_slice(&image.width_px.to_le_bytes());
                    frame.extend_from_slice(&image.height_px.to_le_bytes());
                    frame.extend_from_slice(&image.pixels);
                    Ok(frame)
                }
                #[cfg(not(feature = "math"))]
                {
                    Err("math feature disabled in this worker".to_string())
                }
            }
            other => Err(format!("unknown worker opcode {other}")),
        }
    }
}

#[cfg(feature = "pdf")]
fn read_doc_id(payload: &[u8]) -> Result<u32, String> {
    payload
        .first_chunk::<4>()
        .map(|bytes| u32::from_le_bytes(*bytes))
        .ok_or_else(|| "missing pdf doc_id header".to_string())
}

/// Sizes the request buffer to `len` bytes and returns its address in linear memory.
/// Returns `0` when `len` is larger than the request limit.
#[wasm_bindgen(js_name = prepare)]
pub fn affine_worker_prepare(len: u32) -> u32 {
    if len > MAX_REQUEST_BYTES {
        return 0;
    }
    WORKER_STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        if st.output.capacity() > RETAINED_BUFFER_BYTES {
            st.output = Vec::new();
        } else {
            st.output.clear();
        }
        st.input.clear();
        st.input.resize(len as usize, 0);
        st.input.as_ptr() as usize as u32
    })
}

/// Executes the request frame that the host wrote after `prepare` and returns the response
/// frame length.
#[wasm_bindgen(js_name = invoke)]
pub fn affine_worker_invoke() -> u32 {
    WORKER_STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        let response = match st.dispatch() {
            Ok(ok) => ok,
            Err(err) => {
                let mut frame = Vec::with_capacity(1 + err.len());
                frame.push(0);
                frame.extend_from_slice(err.as_bytes());
                frame
            }
        };
        if st.input.capacity() > RETAINED_BUFFER_BYTES {
            st.input = Vec::new();
        } else {
            st.input.clear();
        }
        st.output = response;
        st.output.len() as u32
    })
}

/// Returns the address of the response frame of the last `invoke` in linear memory.
#[wasm_bindgen(js_name = output_ptr)]
pub fn affine_worker_output_ptr() -> u32 {
    WORKER_STATE.with(|cell| cell.borrow().output.as_ptr() as usize as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "mermaid")]
    #[test]
    fn mermaid_opcode_theme_tags_render_distinct_light_dark_svg() {
        let mut state = RawWorkerState::new();
        for blob in crate::test_support::build_test_font_pool().font_blobs() {
            state.engine.register_font(blob.to_vec()).unwrap();
        }
        let mut render = |theme_tag: u8| {
            state.input = [&[2, theme_tag][..], b"flowchart TD\n  A[Start] --> B[End]"].concat();
            state.dispatch()
        };
        let default = render(0).unwrap();
        let light = render(1).unwrap();
        let dark = render(2).unwrap();
        assert_eq!(render(3), Err("invalid mermaid theme tag 3".to_string()));
        for frame in [&default, &light, &dark] {
            assert_eq!(frame[0], 1);
            assert!(frame[1..].starts_with(b"<svg"));
        }
        assert_ne!(light, dark);
    }

    #[cfg(feature = "typst")]
    #[test]
    fn typst_opcode_renders_math_equations_with_bundled_new_cm_math_font() {
        let mut state = RawWorkerState::new();
        for blob in crate::test_support::build_test_font_pool().font_blobs() {
            state.engine.register_font(blob.to_vec()).unwrap();
        }
        let src = b"#set page(width: auto, height: auto, margin: 8pt)\n$ sum_(i=1)^n x_i^2 = frac(a + b, sqrt(c)) $";
        state.input = [&[4_u8, 0, 0, 0, 0][..], &src[..]].concat();
        let frame = state
            .dispatch()
            .expect("typst worker must shape bare $...$ math equations");
        assert_eq!(frame[0], 1);
        assert_eq!(
            u32::from_le_bytes([frame[1], frame[2], frame[3], frame[4]]),
            1
        );
        let svg = std::str::from_utf8(&frame[5..]).unwrap();
        assert!(svg.contains("<svg") && svg.contains("<path"));
    }

    #[cfg(feature = "typst")]
    #[test]
    fn typst_opcode_renders_single_page_matching_full_compile_and_reports_out_of_range() {
        let mut state = RawWorkerState::new();
        for blob in crate::test_support::build_test_font_pool().font_blobs() {
            state.engine.register_font(blob.to_vec()).unwrap();
        }
        let source = "#set page(width: 120pt, height: 50pt, margin: 4pt)\nPage 1\n#pagebreak()\nPage 2\n#pagebreak()\nPage 3\n#pagebreak()\nPage 4";
        let expected_pages = state
            .engine
            .compile_typst_pages(source, PreviewDate::DEFAULT)
            .unwrap();
        assert_eq!(expected_pages.len(), 4);

        for (page_index, expected) in expected_pages.iter().enumerate() {
            state.input = [
                &[4_u8][..],
                &(page_index as u32).to_le_bytes(),
                source.as_bytes(),
            ]
            .concat();
            let frame = state.dispatch().unwrap();
            assert_eq!(frame[0], 1);
            assert_eq!(
                u32::from_le_bytes([frame[1], frame[2], frame[3], frame[4]]),
                4
            );
            assert_eq!(&frame[5..], expected.svg.as_bytes());
        }

        state.input = [&[4_u8][..], &4_u32.to_le_bytes(), source.as_bytes()].concat();
        let err = state.dispatch().expect_err("out-of-range page must fail");
        assert_eq!(err, "typst page_index 4 out of range (4)");
    }

    #[cfg(feature = "math")]
    #[test]
    fn math_rgba_opcode_hit_and_miss_frames_are_byte_identical() {
        let mut state = RawWorkerState::new();
        let color = b"#222222";
        let latex = br"\sum_{i=1}^{n} \frac{x_i^2}{\sqrt{y_i + 1}}";
        let request = [
            &[8_u8, 1][..],
            &18.0_f32.to_le_bytes(),
            &2.0_f32.to_le_bytes(),
            &2.0_f32.to_le_bytes(),
            &(color.len() as u16).to_le_bytes(),
            &color[..],
            &latex[..],
        ]
        .concat();

        state.input = request.clone();
        let cold_frame = state.dispatch().unwrap();
        assert_eq!(cold_frame[0], 1);
        let width_px = u32::from_le_bytes(cold_frame[13..17].try_into().unwrap());
        let height_px = u32::from_le_bytes(cold_frame[17..21].try_into().unwrap());
        assert!(width_px > 0 && height_px > 0);
        assert_eq!(cold_frame.len(), 21 + (width_px * height_px * 4) as usize);
        assert_eq!(state.engine.cache_mut().len(), 1);

        state.input = request;
        let warm_frame = state.dispatch().unwrap();
        assert_eq!(cold_frame, warm_frame);
        assert_eq!(state.engine.cache_mut().len(), 1);
    }

    #[test]
    fn prepare_rejects_oversized_requests_and_invoke_releases_large_buffers() {
        assert_eq!(affine_worker_prepare(MAX_REQUEST_BYTES + 1), 0);
        let len = RETAINED_BUFFER_BYTES as u32 * 2;
        assert_ne!(affine_worker_prepare(len), 0);
        WORKER_STATE.with(|cell| assert_eq!(cell.borrow().input.len(), len as usize));
        let out_len = affine_worker_invoke();
        WORKER_STATE.with(|cell| {
            let st = cell.borrow();
            assert_eq!(st.input.capacity(), 0);
            assert_eq!(st.output.len(), out_len as usize);
            assert_eq!(st.output[0], 0, "a zero opcode is an unknown request");
        });
    }

    #[cfg(feature = "pdf")]
    fn two_page_pdf() -> Vec<u8> {
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 40 80] >>",
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (idx, body) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", idx + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
        );
        for offset in offsets {
            out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        out
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn pdf_opcodes_keep_documents_by_doc_id_until_close() {
        fn open(doc_id: u32, bytes: &[u8]) -> Vec<u8> {
            [&[OPCODE_PDF_OPEN][..], &doc_id.to_le_bytes(), bytes].concat()
        }
        fn render(doc_id: u32, page: u32, scale: f32) -> Vec<u8> {
            [
                &[OPCODE_PDF_RENDER][..],
                &doc_id.to_le_bytes(),
                &page.to_le_bytes(),
                &scale.to_le_bytes(),
            ]
            .concat()
        }
        fn close(doc_id: u32) -> Vec<u8> {
            [&[OPCODE_PDF_CLOSE][..], &doc_id.to_le_bytes()].concat()
        }
        enum Expect {
            Ok(&'static [u32]),
            Err(&'static str),
        }
        let pdf = two_page_pdf();
        let steps = [
            (open(7, &pdf), Expect::Ok(&[2])),
            (open(7, &pdf), Expect::Err("pdf handle 7 is already loaded")),
            (open(8, b"not a pdf"), Expect::Err("")),
            (render(7, 0, 1.0), Expect::Ok(&[2, 100, 50])),
            (render(7, 1, 2.0), Expect::Ok(&[2, 80, 160])),
            (render(8, 0, 1.0), Expect::Err("unknown pdf handle 8")),
            (close(7), Expect::Ok(&[])),
            (render(7, 0, 1.0), Expect::Err("unknown pdf handle 7")),
            (open(7, &pdf), Expect::Ok(&[2])),
        ];
        let mut state = RawWorkerState::new();
        for (idx, (request, expect)) in steps.into_iter().enumerate() {
            state.input = request;
            let result = state.dispatch();
            match expect {
                Expect::Ok(words) => {
                    let frame = result.unwrap_or_else(|e| panic!("step {idx}: {e}"));
                    assert_eq!(frame[0], 1, "step {idx}");
                    for (w, want) in words.iter().enumerate() {
                        let at = 1 + w * 4;
                        let got = u32::from_le_bytes(frame[at..at + 4].try_into().unwrap());
                        assert_eq!(got, *want, "step {idx} word {w}");
                    }
                    if words.len() == 3 {
                        assert_eq!(frame.len(), 13 + (words[1] * words[2] * 4) as usize);
                    }
                }
                Expect::Err(text) => {
                    let err = result.expect_err(&format!("step {idx} must fail"));
                    assert!(err.contains(text), "step {idx}: {err}");
                }
            }
        }
    }
}
