//! Mobile shell visual evidence offscreen gallery (`mobile-harness shell-gallery --out <dir>`).
//!
//! Renders Phone (`390×844 @ 2x`) and Tablet (`1024×768 @ 2x`) Light & Dark screenshots covering:
//! - Workspace selector with local and cloud workspaces and their sync status
//! - Document switch before (`doc-arch`) and after (`doc-sync`) via `open_document`
//! - Inserted `affine:image` and `affine:attachment` blocks with upload badges
//! - Settings, Doc Info, All Docs, and the journal calendar
//! - `Search` with title hits and the block hits of the host's block search
//!
//! `--only <pattern>` renders the shots whose file name contains the pattern, `--jobs <n>`
//! sets the thread count (default: the available cores, at most 4; the phone and the tablet
//! shots use one thread each), and `--fast-png` writes the same pixels with a faster PNG
//! filter for local viewing.

use std::path::PathBuf;

use affine_client::{
    BlobUploadState, DirectKind, Origin, WorkspaceSyncStatus,
    search::{BlockSearchHit, SnippetPart},
};
use affine_mobile::{
    ExperimentalFlag, MobileAppState, MobileDocBlock, MobileLocale, MobileSheet, MobileTab,
    SettingsGroupId, seed_showcase_state,
};
use anyhow::{Context as _, Result};
use ui_tokens::ThemeMode;

use super::{
    cloud_fixtures::{
        seed_signed_in_alice, setup_account_sheet, setup_confirm_sign_out, setup_enable_cloud,
        setup_multi_server_selector, setup_reauth_collaborators, setup_sign_in_code,
        setup_sign_in_email,
    },
    default_jobs, open_doclink_multi, parse_jobs, run_in_order, start_session,
};

/// Options of `gallery` and `shell-gallery`.
pub(crate) struct GalleryArgs {
    pub(crate) out_dir: PathBuf,
    pub(crate) only: Option<String>,
    pub(crate) jobs: usize,
    pub(crate) fast_png: bool,
}

/// Parses `--out <dir>`, `--fast-png`, and, with `select`, `--only <pattern>` and
/// `--jobs <n>`.
pub(crate) fn parse_gallery_args(
    args: &mut std::iter::Skip<std::env::Args>,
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
            "--jobs" if select => parsed.jobs = parse_jobs(args.next())?,
            other => anyhow::bail!("unknown gallery flag `{other}`"),
        }
    }
    Ok(parsed)
}

fn attach_sample_media_blocks(state: &mut MobileAppState) {
    state.set_sync_status(WorkspaceSyncStatus::Syncing { pending_updates: 2 });
    state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
    if let Some(doc) = state.active_workspace_mut().doc_mut("doc-arch") {
        doc.blocks.push(MobileDocBlock::Image {
            id: "media-img-1".into(),
            blob_key: "sha256-sample-diagram".into(),
            caption: "Architecture overview diagram".into(),
            width: 1280,
            height: 720,
            byte_size: 248_320,
            mime_type: "image/png".into(),
            upload_state: BlobUploadState::Uploaded,
        });
        doc.blocks.push(MobileDocBlock::Attachment {
            id: "media-att-1".into(),
            blob_key: "sha256-sample-spec".into(),
            name: "offline-sync-protocol-v1.pdf".into(),
            mime_type: "application/pdf".into(),
            byte_size: 1_420_000,
            upload_state: BlobUploadState::Queued,
        });
    }
}

/// `Search` for `mobile`: the title hits and the block hits that a host source answered.
fn open_search_blocks(state: &mut MobileAppState) {
    state.switch_tab(MobileTab::Search, 0.0);
    state.search_query = "mobile".into();
    let hit = |doc: &str, block: &str, parts: &[(&str, bool)]| BlockSearchHit {
        doc_id: doc.into(),
        block_id: block.into(),
        snippet: parts
            .iter()
            .map(|(text, matched)| SnippetPart {
                text: (*text).into(),
                matched: *matched,
            })
            .collect(),
    };
    let hits = vec![
        hit(
            "doc-arch",
            "b-arch-1",
            &[
                ("Pure Rust ", false),
                ("mobile", true),
                (" shell with logical RTL", false),
            ],
        ),
        hit(
            "doc-sync",
            "b-sync-1",
            &[
                ("SpaceSync engine for zero-loss ", false),
                ("mobile", true),
                (" upgrades.", false),
            ],
        ),
    ];
    let workspace = state.active_workspace().scope.workspace_id.clone();
    state
        .block_search
        .apply_answer(workspace, "mobile".into(), hits);
}

/// One shell gallery shot: its file, its logical window size, and the state it shows.
struct ShellShot {
    filename: &'static str,
    size: (u32, u32),
    theme: ThemeMode,
    setup: fn(&mut MobileAppState),
}

const PHONE: (u32, u32) = (390, 844);
const TABLET: (u32, u32) = (1024, 768);

static SHELL_SHOTS: &[ShellShot] = &[
    ShellShot {
        filename: "mobile-phone-workspace-selector-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: open_workspace_selector,
    },
    ShellShot {
        filename: "mobile-phone-workspace-selector-dark.png",
        size: PHONE,
        theme: ThemeMode::Dark,
        setup: open_workspace_selector,
    },
    ShellShot {
        filename: "mobile-phone-doc-before-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: |s| s.open_document("doc-arch", 0.0),
    },
    ShellShot {
        filename: "mobile-phone-doc-after-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: |s| {
            s.open_document("doc-arch", 0.0);
            s.open_document("doc-sync", 10.0);
        },
    },
    ShellShot {
        filename: "mobile-phone-media-blocks-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: attach_sample_media_blocks,
    },
    ShellShot {
        filename: "mobile-phone-media-blocks-dark.png",
        size: PHONE,
        theme: ThemeMode::Dark,
        setup: attach_sample_media_blocks,
    },
    ShellShot {
        filename: "mobile-phone-experimental-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: open_experimental_sheet,
    },
    ShellShot {
        filename: "mobile-phone-experimental-dark.png",
        size: PHONE,
        theme: ThemeMode::Dark,
        setup: open_experimental_sheet,
    },
    ShellShot {
        filename: "mobile-phone-doc-info-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: open_doc_info_sheet,
    },
    ShellShot {
        filename: "mobile-phone-doc-info-dark.png",
        size: PHONE,
        theme: ThemeMode::Dark,
        setup: open_doc_info_sheet,
    },
    ShellShot {
        filename: "mobile-phone-journal-strip-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: open_journal_strip,
    },
    ShellShot {
        filename: "mobile-phone-journal-strip-dark.png",
        size: PHONE,
        theme: ThemeMode::Dark,
        setup: open_journal_strip,
    },
    ShellShot {
        filename: "mobile-phone-all-docs-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: open_all_docs,
    },
    ShellShot {
        filename: "mobile-phone-all-docs-dark.png",
        size: PHONE,
        theme: ThemeMode::Dark,
        setup: open_all_docs,
    },
    ShellShot {
        filename: "mobile-phone-doc-actions-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: |s| {
            s.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
            s.open_sheet(MobileSheet::DocActions, 0.0);
            s.settle_animations(500.0);
        },
    },
    ShellShot {
        filename: "mobile-tablet-workspace-selector-light.png",
        size: TABLET,
        theme: ThemeMode::Light,
        setup: open_workspace_selector,
    },
    ShellShot {
        filename: "mobile-tablet-workspace-selector-dark.png",
        size: TABLET,
        theme: ThemeMode::Dark,
        setup: open_workspace_selector,
    },
    ShellShot {
        filename: "mobile-tablet-media-sync-light.png",
        size: TABLET,
        theme: ThemeMode::Light,
        setup: attach_sample_media_blocks,
    },
    ShellShot {
        filename: "mobile-tablet-media-sync-dark.png",
        size: TABLET,
        theme: ThemeMode::Dark,
        setup: attach_sample_media_blocks,
    },
    ShellShot {
        filename: "cloud-sign-in-email-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: setup_sign_in_email,
    },
    ShellShot {
        filename: "cloud-sign-in-email-dark.png",
        size: PHONE,
        theme: ThemeMode::Dark,
        setup: setup_sign_in_email,
    },
    ShellShot {
        filename: "cloud-sign-in-code-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: setup_sign_in_code,
    },
    ShellShot {
        filename: "cloud-sign-in-code-dark.png",
        size: PHONE,
        theme: ThemeMode::Dark,
        setup: setup_sign_in_code,
    },
    ShellShot {
        filename: "cloud-multi-server-workspace-selector-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: setup_multi_server_selector,
    },
    ShellShot {
        filename: "cloud-multi-server-workspace-selector-dark.png",
        size: PHONE,
        theme: ThemeMode::Dark,
        setup: setup_multi_server_selector,
    },
    ShellShot {
        filename: "cloud-account-settings-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: setup_account_sheet,
    },
    ShellShot {
        filename: "cloud-account-settings-dark.png",
        size: PHONE,
        theme: ThemeMode::Dark,
        setup: setup_account_sheet,
    },
    ShellShot {
        filename: "cloud-confirm-sign-out-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: setup_confirm_sign_out,
    },
    ShellShot {
        filename: "cloud-confirm-sign-out-dark.png",
        size: PHONE,
        theme: ThemeMode::Dark,
        setup: setup_confirm_sign_out,
    },
    ShellShot {
        filename: "cloud-enable-cloud-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: setup_enable_cloud,
    },
    ShellShot {
        filename: "cloud-enable-cloud-dark.png",
        size: PHONE,
        theme: ThemeMode::Dark,
        setup: setup_enable_cloud,
    },
    ShellShot {
        filename: "cloud-reauth-collaborators-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: setup_reauth_collaborators,
    },
    ShellShot {
        filename: "cloud-reauth-collaborators-dark.png",
        size: PHONE,
        theme: ThemeMode::Dark,
        setup: setup_reauth_collaborators,
    },
    ShellShot {
        filename: "mobile-phone-doc-before-dark.png",
        size: PHONE,
        theme: ThemeMode::Dark,
        setup: |s| s.open_document("doc-arch", 0.0),
    },
    ShellShot {
        filename: "mobile-phone-journal-month-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: open_journal_month,
    },
    ShellShot {
        filename: "mobile-phone-journal-month-dark.png",
        size: PHONE,
        theme: ThemeMode::Dark,
        setup: open_journal_month,
    },
    ShellShot {
        filename: "m2b-home-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: open_workspace_selector,
    },
    ShellShot {
        filename: "m2b-home-dark.png",
        size: PHONE,
        theme: ThemeMode::Dark,
        setup: open_workspace_selector,
    },
    ShellShot {
        filename: "m2b-page-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: |s| s.open_document("doc-arch", 0.0),
    },
    ShellShot {
        filename: "m2b-page-dark.png",
        size: PHONE,
        theme: ThemeMode::Dark,
        setup: |s| s.open_document("doc-arch", 0.0),
    },
    ShellShot {
        filename: "m2b-doc-info-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: open_doc_info_sheet,
    },
    ShellShot {
        filename: "m2b-doc-info-dark.png",
        size: PHONE,
        theme: ThemeMode::Dark,
        setup: open_doc_info_sheet,
    },
    ShellShot {
        filename: "m2b-all-docs-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: open_all_docs,
    },
    ShellShot {
        filename: "m2b-all-docs-dark.png",
        size: PHONE,
        theme: ThemeMode::Dark,
        setup: open_all_docs,
    },
    ShellShot {
        filename: "m2b-journals-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: open_journal_month,
    },
    ShellShot {
        filename: "m2b-journals-dark.png",
        size: PHONE,
        theme: ThemeMode::Dark,
        setup: open_journal_month,
    },
    ShellShot {
        filename: "m2b-home-cloud-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: open_cloud_workspace_selector,
    },
    ShellShot {
        filename: "m2b-home-cloud-dark.png",
        size: PHONE,
        theme: ThemeMode::Dark,
        setup: open_cloud_workspace_selector,
    },
    ShellShot {
        filename: "mobile-phone-search-blocks-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: open_search_blocks,
    },
    ShellShot {
        filename: "mobile-phone-search-blocks-dark.png",
        size: PHONE,
        theme: ThemeMode::Dark,
        setup: open_search_blocks,
    },
    ShellShot {
        filename: "mobile-phone-search-blocks-rtl-light.png",
        size: PHONE,
        theme: ThemeMode::Light,
        setup: |s| {
            s.settings.locale = MobileLocale::Ar;
            open_search_blocks(s);
        },
    },
];

fn open_workspace_selector(s: &mut MobileAppState) {
    s.open_sheet(MobileSheet::WorkspaceSelector, 0.0);
    s.settle_animations(500.0);
}

fn open_cloud_workspace_selector(s: &mut MobileAppState) {
    seed_signed_in_alice(s);
    if let Some(index) = s
        .workspace_store
        .iter()
        .position(|ws| ws.summary.id == "ws-cloud-team")
    {
        s.select_workspace(index, 0.0);
    }
    open_workspace_selector(s);
}

fn open_experimental_sheet(s: &mut MobileAppState) {
    s.open_settings();
    s.activate_setting(SettingsGroupId::Experimental, 0.0);
    s.toggle_experimental_flag(ExperimentalFlag::MobileEdgelessEditing);
    s.settle_animations(500.0);
}

fn open_doc_info_sheet(s: &mut MobileAppState) {
    s.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
    let ws = s.active_workspace_mut();
    ws.doc_created_ms
        .insert("doc-arch".into(), 1_763_712_000_000);
    if let Some(doc) = ws.doc_mut("doc-arch") {
        doc.updated_at_ms = 1_764_317_400_000;
    }
    s.open_sheet(MobileSheet::DocInfo, 0.0);
    s.settle_animations(500.0);
}

fn open_journal_strip(s: &mut MobileAppState) {
    s.open_doc("doc-journal", Origin::Journal);
}

fn open_journal_month(s: &mut MobileAppState) {
    s.switch_tab(MobileTab::Journals, 0.0);
    open_journal_strip(s);
    affine_mobile::perform_a11y_action(
        s,
        "mobile.page.journal_strip.calendar_btn",
        affine_mobile::MobileA11yAction::Activate,
        0.0,
    );
}

fn open_all_docs(s: &mut MobileAppState) {
    s.switch_tab(MobileTab::Explorer, 0.0);
}

/// Renders the selected shots at 2x with one session for each window size, the phone and
/// the tablet sessions on parallel threads. Each session renders its shots in list order,
/// because a shot can depend on the shots that its session rendered before it.
pub(super) fn run_shell_gallery(args: GalleryArgs) -> Result<()> {
    let matches = |shot: &ShellShot| {
        args.only
            .as_deref()
            .is_none_or(|pattern| shot.filename.contains(pattern))
    };
    let mut sizes = Vec::new();
    for (index, shot) in SHELL_SHOTS
        .iter()
        .enumerate()
        .filter(|(_, shot)| matches(shot))
    {
        if let Some((_, last)) = sizes.iter_mut().find(|(size, _)| *size == shot.size) {
            *last = index;
        } else {
            sizes.push((shot.size, index));
        }
    }
    anyhow::ensure!(
        !sizes.is_empty(),
        "--only {:?} matches none of the {} items",
        args.only.as_deref().unwrap_or_default(),
        SHELL_SHOTS.len()
    );
    std::fs::create_dir_all(&args.out_dir)?;
    let rendered = run_in_order(&sizes, args.jobs, |&((width, height), last)| {
        let session = start_session(
            width,
            height,
            2.0,
            seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-28"),
        )?;
        let mut shots = Vec::new();
        for shot in SHELL_SHOTS[..=last]
            .iter()
            .filter(|shot| shot.size == (width, height))
        {
            let mut next = seed_showcase_state(MobileLocale::En, shot.theme, "2026-11-28");
            (shot.setup)(&mut next);
            session.update_state(|s| *s = next)?;
            if matches(shot) {
                let glyphs =
                    session.render_png(&args.out_dir.join(shot.filename), args.fast_png)?;
                shots.push((shot, glyphs));
            } else {
                session.frame()?;
            }
        }
        Ok::<_, anyhow::Error>(shots)
    });
    for shots in rendered {
        for (shot, glyphs) in shots? {
            let (width, height) = shot.size;
            println!(
                "shell-gallery: rendered {} ({}x{}, {glyphs} glyphs)",
                args.out_dir.join(shot.filename).display(),
                width * 2,
                height * 2
            );
        }
    }
    Ok(())
}

pub(crate) fn run_narrow_gallery(
    out_dir: &std::path::Path,
    open_doclink_multi: fn(&mut MobileAppState),
    fast_png: bool,
) -> Result<()> {
    let narrow_session = start_session(
        320,
        568,
        2.0,
        seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25"),
    )?;
    let narrow_shots: [(&str, MobileLocale, f32, fn(&mut MobileAppState)); 3] = [
        ("journals-320-ltr.png", MobileLocale::En, 1.0, |s| {
            s.switch_tab(MobileTab::Journals, 0.0);
        }),
        ("journals-320-rtl.png", MobileLocale::Ar, 1.0, |s| {
            s.switch_tab(MobileTab::Journals, 0.0);
        }),
        (
            "mobile-page-doclink-multi-zh-320-135x.png",
            MobileLocale::ZhHans,
            1.35,
            open_doclink_multi,
        ),
    ];
    for (filename, locale, font_scale, setup) in narrow_shots {
        let mut next_state = seed_showcase_state(locale, ThemeMode::Light, "2026-11-25");
        next_state.font_scale = font_scale;
        setup(&mut next_state);
        narrow_session.update_state(|s| *s = next_state)?;
        let out_path = out_dir.join(filename);
        let glyphs = narrow_session.render_png(&out_path, fast_png)?;
        println!(
            "gallery: rendered {} (640x1136, {glyphs} glyphs)",
            out_path.display()
        );
    }
    Ok(())
}

/// Render the 390×844 route gallery and the narrow-viewport gallery into `out_dir`.
pub(super) fn run_gallery(args: GalleryArgs) -> Result<()> {
    let GalleryArgs {
        out_dir, fast_png, ..
    } = args;
    std::fs::create_dir_all(&out_dir)?;

    type ShotSetup = Box<dyn Fn(&mut MobileAppState)>;
    let shots: Vec<(&str, MobileLocale, ThemeMode, ShotSetup)> = vec![
        (
            "mobile-home-light.png",
            MobileLocale::En,
            ThemeMode::Light,
            Box::new(|_| {}),
        ),
        (
            "mobile-explorer-light.png",
            MobileLocale::En,
            ThemeMode::Light,
            Box::new(|s| s.switch_tab(MobileTab::Explorer, 0.0)),
        ),
        (
            "mobile-page-breadcrumb-multi.png",
            MobileLocale::En,
            ThemeMode::Light,
            Box::new(|s| s.open_doc("doc-arch", Origin::Direct(DirectKind::Home))),
        ),
        (
            "mobile-location-trail-sheet.png",
            MobileLocale::En,
            ThemeMode::Light,
            Box::new(|s| {
                open_doclink_multi(s);
                s.open_sheet(MobileSheet::LocationAndTrail, 0.0);
                s.settle_animations(500.0);
            }),
        ),
        (
            "mobile-search-exact.png",
            MobileLocale::En,
            ThemeMode::Light,
            Box::new(|s| s.switch_tab(MobileTab::Search, 0.0)),
        ),
        (
            "mobile-settings-dark.png",
            MobileLocale::En,
            ThemeMode::Dark,
            Box::new(|s| s.open_settings()),
        ),
        (
            "mobile-page-rtl-ar.png",
            MobileLocale::Ar,
            ThemeMode::Light,
            Box::new(|s| s.open_doc("doc-arch", Origin::Direct(DirectKind::Home))),
        ),
        (
            "mobile-page-zh-hans.png",
            MobileLocale::ZhHans,
            ThemeMode::Light,
            Box::new(open_doclink_multi),
        ),
        (
            "mobile-page-doclink-multi-en.png",
            MobileLocale::En,
            ThemeMode::Light,
            Box::new(open_doclink_multi),
        ),
        (
            "mobile-page-doclink-multi-ar.png",
            MobileLocale::Ar,
            ThemeMode::Light,
            Box::new(open_doclink_multi),
        ),
        (
            "mobile-page-blank-untitled.png",
            MobileLocale::En,
            ThemeMode::Light,
            Box::new(|s| {
                s.create_doc(None, 0.0);
            }),
        ),
        (
            "search-empty-no-results.png",
            MobileLocale::En,
            ThemeMode::Light,
            Box::new(|s| {
                s.switch_tab(MobileTab::Search, 0.0);
                s.search_query = "NonexistentQuery".to_string();
            }),
        ),
        (
            "journals-today-and-other-day.png",
            MobileLocale::En,
            ThemeMode::Light,
            Box::new(|s| {
                s.switch_tab(MobileTab::Journals, 0.0);
                s.select_journal_date("2026-11-26");
            }),
        ),
        (
            "trash-doc-actions.png",
            MobileLocale::En,
            ThemeMode::Light,
            Box::new(|s| {
                s.open_doc("doc-trash", Origin::Direct(DirectKind::AllDocs));
            }),
        ),
        (
            "trash-delete-confirm-sheet.png",
            MobileLocale::En,
            ThemeMode::Light,
            Box::new(|s| {
                s.open_doc("doc-trash", Origin::Direct(DirectKind::AllDocs));
                let delete_id = format!(
                    "mobile.page.trash_delete_btn.{}",
                    affine_mobile::encode_scoped_doc_target("ws-mobile-rust", "doc-trash")
                );
                s.request_delete_doc_scoped("ws-mobile-rust", "doc-trash", Some(&delete_id), 0.0);
                s.settle_animations(500.0);
            }),
        ),
        (
            "explorer-30-docs-scrolled.png",
            MobileLocale::En,
            ThemeMode::Light,
            Box::new(|s| {
                let docs = s.active_workspace_mut().docs_mut();
                for i in 1..=30 {
                    docs.push(affine_mobile::MobileDocRecord {
                        id: format!("doc-bulk-{i}"),
                        title: format!("Spec Document #{i:02}"),
                        body_preview: format!("Body preview for document #{i:02}."),
                        tags: Vec::new(),
                        updated_at_ms: 1_764_000_000 + i as i64,
                        is_favorite: false,
                        trashed: false,
                        journal_date: None,
                        primary_mode: affine_mobile::state::DocMode::Page,
                        clock: 1,
                        outgoing_edges: Vec::new(),
                        blocks: Vec::new(),
                    });
                }
                s.switch_tab(MobileTab::Explorer, 0.0);
                s.explorer_scroll_y = 2000.0;
            }),
        ),
    ];

    // Reuse one HeadlessPlatform + GPU surface across all 390x844 shots.
    let initial = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
    let session = start_session(390, 844, 2.0, initial)?;

    for (filename, locale, theme, setup) in shots {
        let mut next_state = seed_showcase_state(locale, theme, "2026-11-25");
        setup(&mut next_state);
        session.update_state(|s| *s = next_state)?;
        let out_path = out_dir.join(filename);
        let glyphs = session.render_png(&out_path, fast_png)?;
        println!(
            "gallery: rendered {} (780x1688, {glyphs} glyphs)",
            out_path.display()
        );
    }

    run_narrow_gallery(&out_dir, open_doclink_multi, fast_png)?;
    Ok(())
}
