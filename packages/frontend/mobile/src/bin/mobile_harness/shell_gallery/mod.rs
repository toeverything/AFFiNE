//! Mobile route and shell visual evidence offscreen galleries (`mobile-harness gallery`
//! and `mobile-harness shell-gallery`).
//!
//! Renders Phone (`390×844 @ 2x`), narrow (`320×568 @ 2x`), and Tablet (`1024×768 @ 2x`)
//! Light & Dark screenshots in parallel chunks across up to 4 worker threads. Each chunk
//! replays earlier shots of its viewport via `session.draw()` (skipping GPU readback and PNG
//! encoding) so `search_focus`, `page_editor`, and the GPU glyph atlas match serial execution
//! byte-for-byte.
//!
//! `--only <pattern>` renders the shots whose file name contains the pattern, `--jobs <n>`
//! sets the thread count (default: the available cores, at most 4), and `--fast-png` writes
//! the same pixels with a faster PNG filter for local viewing.

mod shots;

use std::path::PathBuf;

use affine_mobile::{Locale, seed_showcase_state};
use anyhow::{Context as _, Result};
use ui_tokens::ThemeMode::Light;

use self::shots::{ShotSpec, shell_shots};
use super::{default_jobs, parse_jobs, run_in_order, start_session};

/// Options of `gallery` and `shell-gallery`.
pub(crate) struct GalleryArgs {
    pub(crate) out_dir: PathBuf,
    pub(crate) only: Option<String>,
    pub(crate) jobs: usize,
    pub(crate) fast_png: bool,
}

/// Parses `--out <dir>`, `--fast-png`, `--jobs <n>`, and, with `select`, `--only <pattern>`.
pub(crate) fn parse_gallery_args(
    args: &mut std::iter::Skip<std::env::Args>,
    default_dir: &str,
    select: bool,
) -> Result<GalleryArgs> {
    parse_gallery_args_from(args, default_dir, select)
}

fn parse_gallery_args_from(
    args: &mut impl Iterator<Item = String>,
    default_dir: &str,
    select: bool,
) -> Result<GalleryArgs> {
    let mut parsed = GalleryArgs {
        out_dir: PathBuf::from(default_dir),
        only: None,
        jobs: default_jobs(),
        fast_png: false,
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--out" => {
                parsed.out_dir = PathBuf::from(args.next().context("--out requires a directory")?)
            }
            "--fast-png" => parsed.fast_png = true,
            "--only" if select => {
                parsed.only = Some(args.next().context("--only requires a pattern")?)
            }
            "--jobs" => parsed.jobs = parse_jobs(args.next())?,
            other => anyhow::bail!("unknown gallery flag `{other}`"),
        }
    }
    Ok(parsed)
}

struct ShotChunk {
    size: (u32, u32),
    date: &'static str,
    specs: Vec<ShotSpec>,
    render_mask: Vec<bool>,
    render_range: std::ops::Range<usize>,
}

/// Partition `targets` (indices into a single-viewport `group`) into `worker_count` chunks,
/// giving earlier chunks more `render_png` calls to offset the prefix `draw()` work of later
/// chunks.
fn split_weighted_ranges(targets: &[usize], worker_count: usize) -> Vec<std::ops::Range<usize>> {
    let total = targets.len();
    let chunks = worker_count.clamp(1, total.max(1));
    if chunks <= 1 {
        return vec![0..total];
    }
    // Weight each target i roughly as (render=5, prefix_draw=1) across the viewport slice.
    // Divide the target slice into balanced sub-ranges where earlier slices take slightly more
    // rendered shots and later slices take fewer rendered shots.
    let mut ranges = Vec::with_capacity(chunks);
    let mut start = 0usize;
    let first_prefix = targets[0];
    let last_end = targets[total - 1] + 1;
    let total_work = total * 5 + (last_end - first_prefix);
    let target_per_chunk = total_work.div_ceil(chunks);
    for c in 0..chunks {
        if c + 1 == chunks {
            if start < total {
                ranges.push(start..total);
            }
            break;
        }
        let remaining_chunks = chunks - c;
        let max_end = total - (remaining_chunks - 1);
        let mut end = start + 1;
        let prefix = targets[start];
        while end < max_end {
            let renders = end - start;
            let draws = targets[end - 1] + 1 - prefix - renders;
            let cost = renders * 5 + draws + targets[start] / chunks;
            if cost >= target_per_chunk {
                break;
            }
            end += 1;
        }
        ranges.push(start..end);
        start = end;
    }
    ranges
}

fn plan_chunks(
    specs: Vec<ShotSpec>,
    only: Option<&str>,
    date: &'static str,
    jobs: usize,
) -> Result<Vec<ShotChunk>> {
    let total_specs = specs.len();
    let workers = jobs.clamp(1, 4);
    let mut sizes: Vec<(u32, u32)> = Vec::new();
    for spec in &specs {
        if !sizes.contains(&spec.size) {
            sizes.push(spec.size);
        }
    }

    let mut groups: Vec<((u32, u32), Vec<ShotSpec>, Vec<bool>, Vec<usize>)> = Vec::new();
    let mut total_selected = 0usize;
    for size in sizes {
        let group: Vec<ShotSpec> = specs
            .iter()
            .filter(|shot| shot.size == size)
            .cloned()
            .collect();
        let mask: Vec<bool> = group
            .iter()
            .map(|shot| only.is_none_or(|pattern| shot.filename.contains(pattern)))
            .collect();
        let targets: Vec<usize> = mask
            .iter()
            .enumerate()
            .filter_map(|(idx, &keep)| keep.then_some(idx))
            .collect();
        if !targets.is_empty() {
            total_selected += targets.len();
            groups.push((size, group, mask, targets));
        }
    }

    anyhow::ensure!(
        total_selected > 0,
        "--only {:?} matches none of the {} items",
        only.unwrap_or_default(),
        total_specs
    );

    let mut chunks = Vec::new();
    for (size, group, mask, targets) in groups {
        let len = targets.len();
        let target_chunks = if workers <= 1 {
            1
        } else if len <= 4 && total_selected > len {
            1
        } else {
            workers.min(len)
        };
        for target_range in split_weighted_ranges(&targets, target_chunks) {
            let start_idx = targets[target_range.start];
            let end_idx = targets[target_range.end - 1] + 1;
            let mut chunk_mask = vec![false; end_idx];
            for &idx in &targets[target_range.clone()] {
                chunk_mask[idx] = mask[idx];
            }
            chunks.push(ShotChunk {
                size,
                date,
                specs: group[..end_idx].to_vec(),
                render_mask: chunk_mask,
                render_range: start_idx..end_idx,
            });
        }
    }
    // Schedule smaller/lighter chunks (like TABLET or NARROW) first alongside heavy PHONE chunks.
    chunks.sort_by_key(|chunk| chunk.render_range.len());
    Ok(chunks)
}

fn run_gallery_specs(
    label: &str,
    specs: Vec<ShotSpec>,
    date: &'static str,
    args: GalleryArgs,
) -> Result<()> {
    let chunks = plan_chunks(specs, args.only.as_deref(), date, args.jobs)?;
    std::fs::create_dir_all(&args.out_dir)?;
    let workers = args.jobs.clamp(1, 4);
    let rendered = run_in_order(&chunks, workers, |chunk| {
        let (width, height) = chunk.size;
        let session = start_session(
            width,
            height,
            2.0,
            seed_showcase_state(Locale::En, Light, chunk.date),
        )?;
        let mut results = Vec::new();
        for (idx, spec) in chunk.specs.iter().enumerate() {
            let mut next = seed_showcase_state(spec.locale, spec.theme, chunk.date);
            next.font_scale = spec.font_scale;
            (spec.setup)(&mut next);
            session.update_state(|s| *s = next)?;
            if idx >= chunk.render_range.start && chunk.render_mask[idx] {
                let glyphs = session
                    .render_png(&args.out_dir.join(spec.filename.as_ref()), args.fast_png)?;
                results.push((spec.filename.clone(), spec.size, glyphs));
            } else {
                session.draw();
            }
        }
        Ok::<_, anyhow::Error>(results)
    });

    for chunk_shots in rendered {
        for (filename, (width, height), glyphs) in chunk_shots? {
            println!(
                "{label}: rendered {} ({}x{}, {glyphs} glyphs)",
                args.out_dir.join(filename.as_ref()).display(),
                width * 2,
                height * 2
            );
        }
    }
    Ok(())
}

/// Renders the selected shell gallery shots at 2x across up to 4 parallel workers while
/// preserving serial `MobileSession` state and GPU atlas parity.
pub(super) fn run_shell_gallery(args: GalleryArgs) -> Result<()> {
    run_gallery_specs("shell-gallery", shell_shots(), "2026-11-28", args)
}

/// Renders the route gallery and narrow-viewport gallery into `out_dir` across up to 4
/// parallel workers while preserving serial `MobileSession` state and GPU atlas parity.
pub(super) fn run_gallery(args: GalleryArgs) -> Result<()> {
    run_gallery_specs("gallery", gallery_shots(), "2026-11-25", args)
}

fn gallery_shots() -> Vec<ShotSpec> {
    use affine_client::{DirectKind, Origin};
    use affine_mobile::{
        Locale::{Ar, En, ZhHans},
        MobileAppState, MobileDocRecord, MobileSheet, MobileTab,
        state::DocMode,
    };
    use ui_tokens::ThemeMode::Dark;

    use self::shots::{PHONE, open_all_docs, shot_spec};
    use super::open_doclink_multi;

    const NARROW: (u32, u32) = (320, 568);
    let p = |name: &'static str, loc, setup| shot_spec(name, PHONE, loc, Light, 1.0, setup);
    let n =
        |name: &'static str, loc, scale, setup| shot_spec(name, NARROW, loc, Light, scale, setup);
    vec![
        p("mobile-home-light.png", En, |_| {}),
        p("mobile-explorer-light.png", En, open_all_docs),
        p("mobile-page-breadcrumb-multi.png", En, |s| {
            s.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
        }),
        p("mobile-location-trail-sheet.png", En, |s| {
            open_doclink_multi(s);
            s.open_sheet(MobileSheet::LocationAndTrail, 0.0);
            s.settle_animations(500.0);
        }),
        p("mobile-search-exact.png", En, |s| {
            s.switch_tab(MobileTab::Search, 0.0)
        }),
        shot_spec("mobile-settings-dark.png", PHONE, En, Dark, 1.0, |s| {
            s.open_settings()
        }),
        p("mobile-page-rtl-ar.png", Ar, |s| {
            s.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
        }),
        p("mobile-page-zh-hans.png", ZhHans, open_doclink_multi),
        p("mobile-page-doclink-multi-en.png", En, open_doclink_multi),
        p("mobile-page-doclink-multi-ar.png", Ar, open_doclink_multi),
        p("mobile-page-blank-untitled.png", En, |s| {
            s.create_doc(None, 0.0);
        }),
        p("search-empty-no-results.png", En, |s| {
            s.switch_tab(MobileTab::Search, 0.0);
            s.search_query = "NonexistentQuery".to_string();
        }),
        p("journals-today-and-other-day.png", En, |s| {
            s.switch_tab(MobileTab::Journals, 0.0);
            s.select_journal_date("2026-11-26");
        }),
        p("trash-doc-actions.png", En, |s| {
            s.open_doc("doc-trash", Origin::Direct(DirectKind::AllDocs));
        }),
        p("trash-delete-confirm-sheet.png", En, |s| {
            s.open_doc("doc-trash", Origin::Direct(DirectKind::AllDocs));
            let delete_id = format!(
                "mobile.page.trash_delete_btn.{}",
                affine_mobile::encode_scoped_doc_target("ws-mobile-rust", "doc-trash")
            );
            s.request_delete_doc_scoped("ws-mobile-rust", "doc-trash", Some(&delete_id), 0.0);
            s.settle_animations(500.0);
        }),
        p(
            "explorer-30-docs-scrolled.png",
            En,
            |s: &mut MobileAppState| {
                let docs = s.active_workspace_mut().docs_mut();
                for i in 1..=30 {
                    docs.push(MobileDocRecord {
                        id: format!("doc-bulk-{i}"),
                        title: format!("Spec Document #{i:02}"),
                        body_preview: format!("Body preview for document #{i:02}."),
                        tags: Vec::new(),
                        updated_date_ms: Some(1_764_000_000 + i as i64),
                        updated_at_ms: 1_764_000_000 + i as i64,
                        is_favorite: false,
                        trashed: false,
                        journal_date: None,
                        primary_mode: DocMode::Page,
                        clock: 1,
                        outgoing_edges: Vec::new(),
                        blocks: Vec::new(),
                    });
                }
                s.switch_tab(MobileTab::Explorer, 0.0);
                s.explorer_scroll_y = 2000.0;
            },
        ),
        n("journals-320-ltr.png", En, 1.0, |s| {
            s.switch_tab(MobileTab::Journals, 0.0);
        }),
        n("journals-320-rtl.png", Ar, 1.0, |s| {
            s.switch_tab(MobileTab::Journals, 0.0);
        }),
        n(
            "mobile-page-doclink-multi-zh-320-135x.png",
            ZhHans,
            1.35,
            open_doclink_multi,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_gallery_args_accepts_jobs_for_gallery_and_shell_gallery() {
        let mut gallery_args = ["--jobs", "4", "--out", "/tmp/out", "--fast-png"]
            .into_iter()
            .map(str::to_string);
        let parsed = parse_gallery_args_from(&mut gallery_args, "evidence/mobile-gallery", false)
            .expect("gallery --jobs should parse");
        assert_eq!(parsed.jobs, 4);
        assert_eq!(parsed.out_dir, PathBuf::from("/tmp/out"));
        assert!(parsed.fast_png);
        assert!(parsed.only.is_none());

        let mut bad_only = ["--only", "search"].into_iter().map(str::to_string);
        assert!(parse_gallery_args_from(&mut bad_only, "evidence/mobile-gallery", false).is_err());

        let mut shell_args = ["--only", "search", "--jobs", "2"]
            .into_iter()
            .map(str::to_string);
        let shell_parsed = parse_gallery_args_from(&mut shell_args, "evidence/mobile-shell", true)
            .expect("shell-gallery args should parse");
        assert_eq!(shell_parsed.only.as_deref(), Some("search"));
        assert_eq!(shell_parsed.jobs, 2);
    }

    #[test]
    fn plan_chunks_covers_every_selected_shot_once_with_prefix() {
        let shell = shell_shots();
        let total = shell.len();
        let chunks = plan_chunks(shell, None, "2026-11-28", 4).expect("plan all shell");
        let rendered: Vec<_> = chunks
            .iter()
            .flat_map(|c| {
                c.specs
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i >= c.render_range.start && c.render_mask[*i])
                    .map(|(_, s)| s.filename.as_ref().to_owned())
            })
            .collect();
        assert_eq!(rendered.len(), total);
        let unique: std::collections::BTreeSet<_> = rendered.iter().collect();
        assert_eq!(unique.len(), total);
    }
}
