//! Deterministic headless tests for shared `ToolbarChrome`, `Tooltip`, Image 500 ms hover inner
//! toolbar + 4-corner handles, LinkedDoc single-click select vs double-click open, FormatToolbar
//! `Align ▾` / `Highlight ▾` / `Create Table` / `⋮ More`, Bookmark/Callout toolbars, and Simple
//! Table hover add-bars & three-dot axis pills, and the mobile `More` panel grid.

use std::time::Duration;

use blocksuite_playground_doc::{
    read::TextAlign,
    schema::{BlockSpec, ParagraphType},
};
use ui::{
    DebugElementSnapshot, FrameSnapshot, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PlatformInput, point, px,
};

use crate::{
    HOME_PAGE_ID, PlaygroundTheme,
    overlays::{ActiveSelection, FormatAction, OverlayEvent},
    room_client::DocState,
};

use super::tests::MobileSession;

fn by_id<'a>(snap: &'a FrameSnapshot, id: &str) -> Option<&'a DebugElementSnapshot> {
    snap.elements.get(id)
}

fn load_state(s: &MobileSession, state: DocState) {
    s.app.update(|cx| {
        s.window
            .update(cx, |v, _, cx| v.set_document(state, cx))
            .expect("set_document");
    });
    s.platform.run_until_parked();
}

fn save_evidence_png(s: &MobileSession, filename: &str) {
    let Ok(dir) = std::env::var("TOOLBAR_EVIDENCE_DIR") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join(filename);
    let img = s
        .app
        .update(|cx| s.window.update(cx, |_, window, _| window.render_to_image()));
    if let Ok(Ok(image)) = img {
        let _ = image.save(&path);
    }
}

fn make_png_240x160() -> Vec<u8> {
    let mut img = image::RgbaImage::new(240, 160);
    for (x, y, px_out) in img.enumerate_pixels_mut() {
        let r = (48 + (x * 160 / 240)) as u8;
        let g = (110 + (y * 110 / 160)) as u8;
        let b = (210 - (x * 70 / 240)) as u8;
        *px_out = image::Rgba([r, g, b, 255]);
    }
    let mut out = Vec::new();
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .expect("png encode");
    out
}

fn click_at(s: &MobileSession, x: f32, y: f32, click_count: usize) {
    s.headless
        .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(x), px(y)),
            modifiers: ui::Modifiers::default(),
            click_count,
            first_mouse: false,
        }));
    s.platform.run_until_parked();
    s.headless
        .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: point(px(x), px(y)),
            modifiers: ui::Modifiers::default(),
            click_count,
        }));
    s.platform.run_until_parked();
}

fn move_to(s: &MobileSession, x: f32, y: f32, pressed: bool) {
    s.headless
        .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(x), px(y)),
            pressed_button: pressed.then_some(MouseButton::Left),
            modifiers: ui::Modifiers::default(),
        }));
    s.platform.run_until_parked();
}

#[test]
fn format_toolbar_highlight_vertical_list_and_table_selection_gate() {
    let s = MobileSession::open(1280, 800, PlaygroundTheme::Light);
    let mut state = DocState::new("fmt-chrome", 11).expect("doc");
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Fmt", 1)
        .expect("page");
    {
        let p = state.workspace.page_mut(HOME_PAGE_ID).expect("page");
        p.add_block(
            "root",
            BlockSpec::Page {
                title: "Fmt".into(),
            },
            None,
            None,
            1,
        )
        .expect("root");
        p.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .expect("note");
        p.add_block(
            "p1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::H2,
                text: "Hello world".into(),
            },
            Some("note"),
            None,
            3,
        )
        .expect("p1");
    }
    load_state(&s, state);
    let _ = s.frame();

    s.overlay(OverlayEvent::SetSelection(Some(ActiveSelection {
        block_id: "p1".into(),
        start_utf16: 0,
        end_utf16: 5,
    })));
    let _ = s.frame();
    s.platform.advance_clock(Duration::from_millis(200));
    s.platform.run_until_parked();
    let f = s.frame();
    assert!(by_id(&f, "overlay.format_toolbar").is_some());
    assert!(by_id(&f, "overlay.format_toolbar.align").is_some());
    assert!(by_id(&f, "overlay.format_toolbar.create_table").is_none());
    assert!(by_id(&f, "overlay.format_toolbar.more").is_some());

    // Open Highlight vertical dual-section labelled list.
    s.overlay(OverlayEvent::Format(FormatAction::Highlight));
    let _ = s.frame();
    s.platform.advance_clock(Duration::from_millis(200));
    s.platform.run_until_parked();
    let f_hl = s.frame();
    save_evidence_png(&s, "after_format_highlight.png");
    assert!(by_id(&f_hl, "overlay.format_toolbar.highlight_menu").is_some());
    assert!(by_id(&f_hl, "overlay.format_toolbar.highlight.color.default").is_some());
    assert!(by_id(&f_hl, "overlay.format_toolbar.highlight.background.blue").is_some());

    s.overlay(OverlayEvent::SelectBlock("p1".into()));
    s.platform.advance_clock(Duration::from_millis(200));
    s.platform.run_until_parked();
    assert!(by_id(&s.frame(), "overlay.format_toolbar.create_table").is_some());
}

#[test]
fn linked_doc_single_click_selects_and_double_click_opens() {
    let s = MobileSession::open(1280, 800, PlaygroundTheme::Light);
    let mut state = DocState::new("linked-click", 12).expect("doc");
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Home", 1)
        .expect("home page");
    state
        .workspace
        .create_page("doc:target", "Target Page", 1_795_731_000_000)
        .expect("child page");
    {
        let p = state.workspace.page_mut(HOME_PAGE_ID).expect("page");
        p.add_block(
            "root",
            BlockSpec::Page {
                title: "Home".into(),
            },
            None,
            None,
            1,
        )
        .expect("root");
        p.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .expect("note");
        p.add_block(
            "emb1",
            BlockSpec::EmbedLinkedDoc {
                page_id: "doc:target".into(),
                style: "vertical".into(),
                caption: String::new(),
            },
            Some("note"),
            None,
            3,
        )
        .expect("emb1");
    }
    load_state(&s, state);
    let f0 = s.frame();
    let card = by_id(&f0, "page.block.emb1.embed_card").expect("embed card hit target");
    let cx_pt = card.bounds.x + card.bounds.width * 0.5;
    let cy_pt = card.bounds.y + card.bounds.height * 0.5;

    // Single click selects and mounts embed toolbar without navigating away.
    click_at(&s, cx_pt, cy_pt, 1);
    let f1 = s.frame();
    save_evidence_png(&s, "after_linked_doc_bar.png");
    assert_eq!(s.view(|v| v.page_id.clone()).as_deref(), Some(HOME_PAGE_ID));
    assert!(
        by_id(&f1, "overlay.embed_toolbar").is_some(),
        "single-click on linked doc should mount overlay.embed_toolbar"
    );

    // Double click opens the target document.
    click_at(&s, cx_pt, cy_pt, 2);
    let _ = s.frame();
    assert_eq!(s.view(|v| v.page_id.clone()).as_deref(), Some("doc:target"));
}

#[test]
fn image_500ms_hover_inner_bar_and_all_four_corner_handles() {
    let s = MobileSession::open(1280, 800, PlaygroundTheme::Light);
    let mut state = DocState::new("img-hover", 13).expect("doc");
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Img", 1)
        .expect("page");
    state
        .blobs
        .insert("blob-1".into(), make_png_240x160().into());
    {
        let p = state.workspace.page_mut(HOME_PAGE_ID).expect("page");
        p.add_block(
            "root",
            BlockSpec::Page {
                title: "Img".into(),
            },
            None,
            None,
            1,
        )
        .expect("root");
        p.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .expect("note");
        p.add_block(
            "img1",
            BlockSpec::Image {
                source_id: "blob-1".into(),
                caption: String::new(),
                width: 320.0,
                height: 200.0,
                xywh: None,
            },
            Some("note"),
            None,
            3,
        )
        .expect("img1");
        p.set_block_prop(
            "img1",
            "prop:textAlign",
            y_octo::SessionValue::Any(y_octo::Any::String(TextAlign::Left.as_str().into())),
            4,
        )
        .expect("align left");
    }
    load_state(&s, state);
    // A host with a download channel shows `Download` on images with bytes.
    s.app.update(|cx| {
        s.window
            .update(cx, |v, _, _| {
                v.set_on_blob_download(Some(Box::new(|_, _, _| ui::Task::ready(false))))
            })
            .expect("register download callback")
    });
    let f0 = s.frame();
    let img_card = by_id(&f0, "page.block.img1.image_card").expect("image card bounds");

    // Hover image: not visible at 300ms, visible after 500ms inside image bounds.
    move_to(
        &s,
        img_card.bounds.x + img_card.bounds.width * 0.5,
        img_card.bounds.y + img_card.bounds.height * 0.5,
        false,
    );
    s.platform.advance_clock(Duration::from_millis(300));
    s.platform.run_until_parked();
    let f_early = s.frame();
    assert!(by_id(&f_early, "overlay.image_toolbar").is_none());

    s.platform.advance_clock(Duration::from_millis(250));
    s.platform.run_until_parked();
    let f_hover = s.frame();
    let bar = by_id(&f_hover, "overlay.image_toolbar")
        .expect("500ms hover should mount inner image toolbar");
    assert!(
        bar.bounds.y >= img_card.bounds.y
            && (bar.bounds.x + bar.bounds.width)
                <= (img_card.bounds.x + img_card.bounds.width + 2.0),
        "desktop image toolbar should be placed inner top-right of image"
    );
    assert!(by_id(&f_hover, "overlay.image_toolbar.download").is_some());
    assert!(by_id(&f_hover, "overlay.image_toolbar.more").is_some());

    // Select left-aligned image: all 4 corner resize handles must be present.
    s.overlay(OverlayEvent::SelectBlock("img1".into()));
    let f_sel = s.frame();
    save_evidence_png(&s, "after_image_inner_hover.png");
    for corner in ["resize_nw", "resize_ne", "resize_sw", "resize_se"] {
        assert!(
            by_id(&f_sel, &format!("page.block.img1.{corner}")).is_some(),
            "left-aligned image must show all 4 corner handles (missing {corner})"
        );
    }
}

#[test]
fn simple_table_hover_affordances_and_axis_pills_replace_text_bar() {
    let s = MobileSession::open(1280, 800, PlaygroundTheme::Light);
    let mut state = DocState::new("tbl-hover", 14).expect("doc");
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Tbl", 1)
        .expect("page");
    {
        let p = state.workspace.page_mut(HOME_PAGE_ID).expect("page");
        p.add_block(
            "root",
            BlockSpec::Page {
                title: "Tbl".into(),
            },
            None,
            None,
            1,
        )
        .expect("root");
        p.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .expect("note");
        p.add_block(
            "t1",
            BlockSpec::Table {
                rows: vec![
                    vec!["Alpha".into(), "Beta".into()],
                    vec!["Gamma".into(), "Delta".into()],
                ],
            },
            Some("note"),
            None,
            3,
        )
        .expect("table");
    }
    load_state(&s, state);
    let f0 = s.frame();
    let tbl = by_id(&f0, "page.block.t1").expect("table block");
    // The first cell: neither in the last row nor in the last column. The table is only as
    // wide as its columns, so a point beside it would hover the last column.
    move_to(
        &s,
        tbl.bounds.x + 24.0,
        tbl.bounds.y + tbl.bounds.height * 0.25,
        false,
    );
    s.platform.advance_clock(Duration::from_millis(250));
    s.platform.run_until_parked();
    let f_hover = s.frame();
    assert!(
        by_id(&f_hover, "overlay.table_toolbar").is_none(),
        "desktop Simple Table must not mount legacy +Row/-Col text toolbar"
    );
    let active = ["add_col", "add_row", "add_corner"]
        .into_iter()
        .filter(|id| by_id(&f_hover, &format!("overlay.table_hover.{id}")).is_some())
        .count();
    assert_eq!(
        active, 0,
        "only a cell of the last row or column shows an add bar"
    );
    let col_pill = by_id(&f_hover, "overlay.table_hover.col_pill").expect("top 28x16 col pill");
    assert!(by_id(&f_hover, "overlay.table_hover.row_pill").is_some());

    // Clicking the column pill opens the axis menu.
    click_at(
        &s,
        col_pill.bounds.x + col_pill.bounds.width * 0.5,
        col_pill.bounds.y + col_pill.bounds.height * 0.5,
        1,
    );
    let f_menu = s.frame();
    save_evidence_png(&s, "after_table_hover.png");
    assert!(by_id(&f_menu, "overlay.table_toolbar.axis_menu").is_some());
}

#[test]
fn bookmark_toolbar_uses_shared_chrome_with_hostname_and_dropdowns() {
    let s = MobileSession::open(1280, 800, PlaygroundTheme::Light);
    let mut state = DocState::new("bm-chrome", 15).expect("doc");
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Bm", 1)
        .expect("page");
    {
        let p = state.workspace.page_mut(HOME_PAGE_ID).expect("page");
        p.add_block(
            "root",
            BlockSpec::Page { title: "Bm".into() },
            None,
            None,
            1,
        )
        .expect("root");
        p.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .expect("note");
        p.add_block(
            "bm1",
            BlockSpec::Bookmark {
                url: "https://www.affine.pro/docs".into(),
                title: Some("AFFiNE Docs".into()),
                description: Some("Workspace docs".into()),
            },
            Some("note"),
            None,
            3,
        )
        .expect("bm1");
    }
    load_state(&s, state);
    let _ = s.frame();
    s.overlay(OverlayEvent::SelectBlock("bm1".into()));
    let f = s.frame();
    save_evidence_png(&s, "after_bookmark_bar.png");
    assert!(by_id(&f, "overlay.bookmark_toolbar").is_some());
    assert!(by_id(&f, "overlay.bookmark_toolbar.open").is_some());
    assert!(by_id(&f, "overlay.bookmark_toolbar.card").is_some());
    assert!(by_id(&f, "overlay.bookmark_toolbar.style").is_some());
    assert!(by_id(&f, "overlay.bookmark_toolbar.more").is_some());
}

#[test]
fn more_panel_uses_web_four_column_grid_and_reaches_its_last_row() {
    for (width, height, theme, evidence) in [
        (320, 640, PlaygroundTheme::Light, Some("more-320-light.png")),
        (320, 640, PlaygroundTheme::Dark, Some("more-320-dark.png")),
        (390, 844, PlaygroundTheme::Light, Some("more-390-light.png")),
        (390, 844, PlaygroundTheme::Dark, Some("more-390-dark.png")),
        (568, 844, PlaygroundTheme::Light, None),
    ] {
        let s = MobileSession::open(width, height, theme);
        s.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
            "showcase-intro",
            0,
        ))));
        let f0 = s.frame();
        s.click_id(&f0, "overlay.keyboard_toolbar.more_panel");
        let f = s.frame();
        if let Some(name) = evidence {
            save_evidence_png(&s, name);
        }
        let tile = |f: &FrameSnapshot, id: &str| {
            by_id(f, &format!("overlay.keyboard_toolbar.panel.{id}"))
                .unwrap_or_else(|| panic!("{width}px: missing {id}"))
                .bounds
        };
        let panel = by_id(&f, "overlay.keyboard_toolbar.panel")
            .expect("More panel")
            .bounds;
        let row: Vec<_> = ["text", "h1", "h2", "h3", "h4"]
            .iter()
            .map(|id| tile(&f, &format!("basic.{id}")))
            .collect();
        let step = row[0].width + 12.0;
        for (col, b) in row[..4].iter().enumerate() {
            assert_eq!(b.y, row[0].y, "{width}px: first row shares one top");
            assert_eq!(
                b.x,
                row[0].x + col as f32 * step,
                "{width}px: 12 px column gap"
            );
            assert_eq!(
                b.height, 86.0,
                "{width}px: 64 px button, 4 px gap, 18 px label"
            );
        }
        assert!(
            row[3].x + row[3].width <= panel.x + panel.width,
            "{width}px: four columns fit the panel"
        );
        assert_eq!(row[4].x, row[0].x, "{width}px: the fifth item wraps");
        assert_eq!(row[4].y, row[0].y + 86.0 + 12.0, "{width}px: 12 px row gap");

        let before = s.block_count("showcase-note");
        s.overlay(OverlayEvent::KeyboardToolbarPanelScroll(-10_000.0));
        let end = s.frame();
        let last = tile(&end, "database.database_kanban");
        assert!(
            last.y + last.height <= panel.y + panel.height,
            "{width}px: the last row scrolls fully into view"
        );
        s.click_id(
            &end,
            "overlay.keyboard_toolbar.panel.database.database_kanban",
        );
        assert_eq!(s.block_count("showcase-note"), before + 1, "{width}px");
    }
}
