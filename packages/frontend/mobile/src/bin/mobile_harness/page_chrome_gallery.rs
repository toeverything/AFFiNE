//! Offscreen evidence of the page chrome (`mobile-harness page-chrome-gallery --out <dir>`):
//! the header before and after the page scrolls past its title (with `Share` and the
//! `Read-only` eye), `Doc Info` with its properties, `+ Add property`, the field and the
//! calendar of a value, the database rows that link to the page with the editors of their
//! cells, and expanded outgoing links,
//! `Today's activity` of a journal, the immersive chrome of a landscape Edgeless page, and
//! the keyboard toolbar that holds the bottom edge without the tab bar (its `+` panel open, and
//! the toolbar after `Dismiss` took the keyboard down), in light and dark. `Doc Info` shows its
//! `Backlinks` and `Outgoing links` expanded.

use std::time::Duration;

use affine_client::domain::PropertyKind;
use affine_mobile::{
    Locale, MobileSheet, MobileShellView, seed_showcase_state,
    state::{DocMode, MobileDocProperty},
};
use anyhow::{Context as _, Result, ensure};
use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use playground::overlays::{KeyboardToolbarAction, OverlayEvent};
use ui::{Context, Edges, WindowInsets, px};
use ui_tokens::ThemeMode;

use super::{
    MobileSession,
    collab_gallery::{DOC, ViewSetup, cloud_view},
    shell_gallery::GalleryArgs,
    start_session,
};

/// A page long enough to scroll past its title.
fn long_page() -> Result<Vec<u8>> {
    let mut page = PageDocSession::new(DOC, 7)?;
    let title = BlockSpec::Page {
        title: "Product Cloud Q4 Roadmap".into(),
    };
    page.add_block("root", title, None, None, 1)?;
    page.add_block(
        "note",
        BlockSpec::Note { xywh: None },
        Some("root"),
        None,
        1,
    )?;
    for index in 0..24 {
        let (paragraph_type, text) = if index % 6 == 0 {
            (ParagraphType::H2, format!("Milestone {}", index / 6 + 1))
        } else {
            (
                ParagraphType::Text,
                format!("Step {index}: sync rollout, passkey vault states, and awareness."),
            )
        };
        let spec = BlockSpec::Paragraph {
            paragraph_type,
            text,
        };
        page.add_block(&format!("p{index}"), spec, Some("note"), None, 1)?;
    }
    Ok(page.encode_update_v1()?)
}

fn cloud_page(view: &mut MobileShellView) -> Result<()> {
    cloud_view(view);
    let update = long_page()?;
    let state = &mut view.state;
    state
        .active_workspace_mut()
        .set_doc_crdt_update(DOC, update);
    state.open_document(DOC, 0.0);
    Ok(())
}

fn header_top(view: &mut MobileShellView, _: &mut Context<MobileShellView>) -> Result<()> {
    cloud_page(view)
}

fn header_scrolled(view: &mut MobileShellView, _: &mut Context<MobileShellView>) -> Result<()> {
    cloud_page(view)?;
    view.state.toggle_page_readonly();
    Ok(())
}

fn scroll_page(view: &mut MobileShellView, cx: &mut Context<MobileShellView>) -> Result<()> {
    let editor = view
        .page_editor()
        .context("the page shows no editor")?
        .clone();
    editor.update(cx, |editor, cx| editor.scroll_to_block("p12", cx));
    Ok(())
}

fn doc_info(view: &mut MobileShellView, _: &mut Context<MobileShellView>) -> Result<()> {
    let state = &mut view.state;
    let property =
        |id: &str, name: &str, kind, show: &str, value: Option<&str>| MobileDocProperty {
            id: id.into(),
            name: name.into(),
            kind,
            property_type: String::new(),
            show: show.into(),
            values: value
                .map(|v| [("doc-arch".to_string(), v.to_string())].into())
                .unwrap_or_default(),
        };
    state.active_workspace_mut().doc_properties = vec![
        property(
            "p-status",
            "Status",
            PropertyKind::Text,
            "always-show",
            Some("In review"),
        ),
        property(
            "p-done",
            "Shipped",
            PropertyKind::Checkbox,
            "always-show",
            Some("true"),
        ),
        property(
            "p-due",
            "Due",
            PropertyKind::Date,
            "always-show",
            Some("2026-12-20"),
        ),
        property(
            "p-points",
            "",
            PropertyKind::Number,
            "hide-when-empty",
            None,
        ),
    ];
    // `doc-arch` has two backlinks in the showcase; give it an outgoing link too.
    let ws = state.active_workspace_mut();
    ws.doc_created_ms
        .insert("doc-arch".into(), 1_763_712_000_000);
    let link = ws
        .doc("doc-sync")
        .and_then(|doc| doc.outgoing_edges.first().cloned());
    if let (Some(mut link), Some(doc)) = (link, ws.doc_mut("doc-arch")) {
        link.source_doc_id = "doc-arch".into();
        link.target_doc_id = "doc-journal".into();
        doc.outgoing_edges.push(link);
    }
    // A `Roadmap` database in `doc-sync` has a row that links to `doc-arch`.
    affine_mobile::seed_showcase_database_backlink(state, "doc-sync", "doc-arch")?;
    state.open_document("doc-arch", 0.0);
    state.open_sheet(MobileSheet::DocInfo, 0.0);
    state.settle_animations(500.0);
    Ok(())
}

/// `Doc Info` with the type list of `+ Add property` and the calendar of `Due` open.
fn doc_info_add_and_date(
    view: &mut MobileShellView,
    cx: &mut Context<MobileShellView>,
) -> Result<()> {
    doc_info(view, cx)?;
    ensure!(view.state.toggle_doc_info_add_property(), "add property");
    ensure!(view.state.toggle_doc_property_edit("p-due"), "edit Due");
    Ok(())
}

/// `Doc Info` with `Status` in its field and the database row expanded.
fn doc_info_field_and_database(
    view: &mut MobileShellView,
    cx: &mut Context<MobileShellView>,
) -> Result<()> {
    doc_info(view, cx)?;
    ensure!(
        view.state.toggle_doc_property_edit("p-status"),
        "edit Status"
    );
    ensure!(view.state.toggle_doc_info_database_row(0), "expand the row");
    Ok(())
}

/// `Doc Info` with the database row expanded and the option list of its `Status` cell open.
fn doc_info_database_options(
    view: &mut MobileShellView,
    cx: &mut Context<MobileShellView>,
) -> Result<()> {
    doc_info(view, cx)?;
    ensure!(view.state.toggle_doc_info_database_row(0), "expand the row");
    let cell = "mobile.sheet.doc_info.database.0.cell.col-status";
    ensure!(
        view.perform_a11y_action(cell, affine_mobile::MobileA11yAction::Activate, cx),
        "open the options of Status"
    );
    Ok(())
}

/// `Doc Info` with the database row expanded and its `Notes` cell in the field.
fn doc_info_database_field(
    view: &mut MobileShellView,
    cx: &mut Context<MobileShellView>,
) -> Result<()> {
    doc_info(view, cx)?;
    ensure!(view.state.toggle_doc_info_database_row(0), "expand the row");
    let cell = "mobile.sheet.doc_info.database.0.cell.col-notes";
    ensure!(
        view.perform_a11y_action(cell, affine_mobile::MobileA11yAction::Activate, cx),
        "edit Notes"
    );
    Ok(())
}

fn scroll_sheet(view: &mut MobileShellView, _: &mut Context<MobileShellView>) -> Result<()> {
    let state = &mut view.state;
    state.sheet_scroll_y = state.sheet_extent.max_scroll();
    Ok(())
}

fn journal_activity(view: &mut MobileShellView, _: &mut Context<MobileShellView>) -> Result<()> {
    let state = &mut view.state;
    let ws = state.active_workspace_mut();
    // The showcase stores Unix seconds of 2025-11-24 UTC as update times.
    ws.doc_created_ms
        .insert("doc-sync".into(), 1_763_990_000_000);
    ws.doc_created_ms
        .insert("doc-journal".into(), 1_763_942_400_000);
    state.open_document("doc-journal", 0.0);
    state.open_journal_activity(0.0);
    state.settle_animations(500.0);
    Ok(())
}

fn immersive(view: &mut MobileShellView, _: &mut Context<MobileShellView>) -> Result<()> {
    let state = &mut view.state;
    state.open_document("doc-arch", 0.0);
    state.set_page_view_mode("doc-arch", DocMode::Edgeless, 0.0);
    Ok(())
}

fn show_chrome(view: &mut MobileShellView, _: &mut Context<MobileShellView>) -> Result<()> {
    view.state.toggle_immersive_chrome();
    Ok(())
}

fn journals_selected_with_entry(
    view: &mut MobileShellView,
    _: &mut Context<MobileShellView>,
) -> Result<()> {
    view.state
        .switch_tab(affine_mobile::MobileTab::Journals, 0.0);
    Ok(())
}

fn journals_selected_empty(
    view: &mut MobileShellView,
    _: &mut Context<MobileShellView>,
) -> Result<()> {
    view.state
        .switch_tab(affine_mobile::MobileTab::Journals, 0.0);
    view.state.select_journal_date("2026-12-05");
    Ok(())
}

/// `(name, width, height, showcase date, setup, step after the first frame)`.
type Shot = (
    &'static str,
    u32,
    u32,
    &'static str,
    ViewSetup,
    Option<ViewSetup>,
);

const SHOTS: [Shot; 15] = [
    ("page-header-top", 390, 844, "2026-12-06", header_top, None),
    (
        "page-header-scrolled",
        390,
        844,
        "2026-12-06",
        header_scrolled,
        Some(scroll_page),
    ),
    (
        "doc-info-links-properties",
        390,
        844,
        "2026-12-06",
        doc_info,
        None,
    ),
    (
        "doc-info-links-properties-end",
        390,
        844,
        "2026-12-06",
        doc_info,
        Some(scroll_sheet),
    ),
    (
        "doc-info-add-property-date",
        390,
        844,
        "2026-12-06",
        doc_info_add_and_date,
        None,
    ),
    (
        "doc-info-add-property-date-end",
        390,
        844,
        "2026-12-06",
        doc_info_add_and_date,
        Some(scroll_sheet),
    ),
    (
        "doc-info-text-field-database",
        390,
        844,
        "2026-12-06",
        doc_info_field_and_database,
        None,
    ),
    (
        "doc-info-text-field-database-end",
        390,
        844,
        "2026-12-06",
        doc_info_field_and_database,
        Some(scroll_sheet),
    ),
    (
        "doc-info-database-options-end",
        390,
        844,
        "2026-12-06",
        doc_info_database_options,
        Some(scroll_sheet),
    ),
    (
        "doc-info-database-field-end",
        390,
        844,
        "2026-12-06",
        doc_info_database_field,
        Some(scroll_sheet),
    ),
    (
        "journal-activity",
        390,
        844,
        "2025-11-24",
        journal_activity,
        None,
    ),
    ("immersive-hidden", 844, 390, "2026-12-06", immersive, None),
    (
        "immersive-shown",
        844,
        390,
        "2026-12-06",
        immersive,
        Some(show_chrome),
    ),
    (
        "journals-selected-with-entry",
        390,
        844,
        "2026-12-06",
        journals_selected_with_entry,
        None,
    ),
    (
        "journals-selected-empty",
        390,
        844,
        "2026-12-06",
        journals_selected_empty,
        None,
    ),
];

/// Report the safe area of a 390 × 844 phone and a `keyboard` software keyboard.
fn set_keyboard(session: &MobileSession, keyboard: f32) -> Result<()> {
    session.update_view(|view, _| {
        view.set_insets_override(Some(WindowInsets {
            safe_area: Edges {
                top: px(47.0),
                bottom: px(34.0),
                ..Edges::default()
            },
            ime: Edges {
                bottom: px(keyboard),
                ..Edges::default()
            },
            ..WindowInsets::default()
        }));
    })?;
    session.draw();
    Ok(())
}

/// Send `event` to the page editor, as a tap on its keyboard toolbar does.
fn editor_event(session: &MobileSession, event: Option<OverlayEvent>) -> Result<()> {
    session.app.update(|cx| {
        session.window_handle.update(cx, |view, window, cx| {
            let editor = view
                .page_editor()
                .context("the page shows no editor")?
                .clone();
            editor.update(cx, |editor, cx| match event {
                Some(event) => editor.dispatch_overlay(event, window, cx),
                None => editor.focus_first_text_block(window, cx),
            });
            anyhow::Ok(())
        })
    })??;
    session.platform.run_until_parked();
    session.draw();
    Ok(())
}

/// The page with the keyboard down after `action`: the `+` panel or `Dismiss`.
fn keyboard_shots(args: &GalleryArgs) -> Result<()> {
    for (name, action) in [
        (
            "page-keyboard-panel",
            KeyboardToolbarAction::ToggleMorePanel,
        ),
        ("page-keyboard-dismissed", KeyboardToolbarAction::Dismiss),
    ] {
        if args
            .only
            .as_deref()
            .is_some_and(|only| !name.contains(only))
        {
            continue;
        }
        for (theme, suffix) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            let state = seed_showcase_state(Locale::En, theme, "2026-12-06");
            let session = start_session(390, 844, 2.0, state)?;
            session.update_state(|state| state.open_document("doc-arch", 0.0))?;
            set_keyboard(&session, 0.0)?;
            editor_event(&session, None)?;
            set_keyboard(&session, 336.0)?;
            editor_event(&session, Some(OverlayEvent::KeyboardToolbar(action)))?;
            set_keyboard(&session, 0.0)?;
            session.platform.advance_clock(Duration::from_millis(500));
            session.draw();
            let frame = session.frame()?;
            ensure!(
                !frame.elements.contains_key("mobile.tab.home"),
                "{name}: the tab bar shows under the keyboard toolbar"
            );
            // The panel, or else the toolbar, docks on the bottom edge. The editor reads the
            // safe area from the window, which has none offscreen.
            let bottom = ["overlay.keyboard_toolbar.panel", "overlay.keyboard_toolbar"]
                .into_iter()
                .find_map(|id| frame.elements.get(id))
                .context("the keyboard toolbar is down")?;
            ensure!(
                (bottom.bounds.y + bottom.bounds.height).round() == 844.0,
                "{name}: the keyboard toolbar leaves the bottom edge"
            );
            let path = args.out_dir.join(format!("{name}-{suffix}.png"));
            let glyphs = session.render_png(&path, args.fast_png)?;
            println!(
                "page-chrome-gallery: rendered {} (780x1688, {glyphs} glyphs)",
                path.display()
            );
        }
    }
    Ok(())
}

pub(super) fn run_page_chrome_gallery(args: GalleryArgs) -> Result<()> {
    std::fs::create_dir_all(&args.out_dir)?;
    keyboard_shots(&args)?;
    for (name, width, height, date, setup, step) in SHOTS {
        if args
            .only
            .as_deref()
            .is_some_and(|only| !name.contains(only))
        {
            continue;
        }
        for (theme, suffix) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            let state = seed_showcase_state(Locale::En, theme, date);
            let session = start_session(width, height, 2.0, state)?;
            session.update_view(setup)??;
            session.draw();
            if let Some(step) = step {
                session.update_view(step)??;
                session.draw();
            }
            let path = args.out_dir.join(format!("{name}-{suffix}.png"));
            let glyphs = session.render_png(&path, args.fast_png)?;
            println!(
                "page-chrome-gallery: rendered {} ({}x{}, {glyphs} glyphs)",
                path.display(),
                width * 2,
                height * 2
            );
        }
    }
    Ok(())
}
