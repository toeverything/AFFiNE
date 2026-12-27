use affine_store::directory::DocMode;
use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use ui_tokens::ThemeMode;

use super::{DesktopAppState, DesktopRoute, HIDDEN_MAX_PANE_WIDTH, Shell};

fn outline_state(count: usize) -> (DesktopAppState, Vec<String>) {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let ids = add_outline_headings(&mut state, "doc-arch", count);
    (state, ids)
}

/// Adds `count` H2 headings `outline-heading-<i>` to the document.
fn add_outline_headings(state: &mut DesktopAppState, doc: &str, count: usize) -> Vec<String> {
    let entry = state.store.docs.get_mut(doc).unwrap();
    let note_id = entry.note_id.clone();
    let ids: Vec<String> = (0..count).map(|i| format!("outline-heading-{i}")).collect();
    entry
        .try_session_mut()
        .unwrap()
        .structural_edit(100, |page| {
            for (i, id) in ids.iter().enumerate() {
                page.add_block(
                    id,
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::H2,
                        text: format!("Section {i}"),
                    },
                    Some(&note_id),
                    None,
                    101 + i as u64,
                )?;
            }
            Ok(())
        })
        .unwrap();
    {
        let snap = entry
            .try_session()
            .unwrap()
            .read_page_snapshot_arc()
            .unwrap();
        entry.set_snapshot(snap);
    }
    entry.revision = entry.try_session_mut().unwrap().revision();
    ids
}

#[test]
fn outline_rail_shows_only_above_640_pixel_panes_at_web_edge_insets() {
    for (width, visible) in [
        (HIDDEN_MAX_PANE_WIDTH as u32, false),
        (HIDDEN_MAX_PANE_WIDTH as u32 + 1, true),
        (1280, true),
    ] {
        let (state, _) = outline_state(4);
        let pane_id = state.split.active().id;
        let app = Shell::with_state(width, state);
        let rail = format!("desktop.outline.rail.{pane_id}");
        let panel = format!("desktop.outline.rail.panel.{pane_id}");
        let pane = app.bounds("desktop.pane.0");
        let pane_right = pane.x + pane.width;
        if width < 700 {
            assert_eq!(pane.width, width as f32, "pane fills the compact window");
        }
        assert_eq!(app.contains(&rail), visible, "rail at {width} px");
        if !visible {
            continue;
        }
        // `top: 204px; right: 22px` below the 52 px header of the pane.
        let rail_top = pane.y + 52.0 + 204.0;
        let ticks = app.bounds(&rail);
        assert_eq!(
            (ticks.x + ticks.width, ticks.y),
            (pane_right - 22.0, rail_top)
        );
        assert_eq!(ticks.width, 24.0);
        // The open panel is 200 px wide, moves 10 px away from the ticks, and keeps the
        // `max-height: calc(100% - 204px - 76px)` limit.
        app.hover(&rail);
        let open = app.bounds(&panel);
        assert_eq!((open.width, open.y), (200.0, rail_top));
        assert_eq!(open.x + open.width, pane_right - 32.0);
        assert!(open.y + open.height <= pane.y + pane.height - 76.0);
    }
}

#[test]
fn outline_rail_mounts_a_bounded_window_of_512_headings_while_it_scrolls_and_reveals() {
    const ROW: f32 = 24.0;
    const MAX_MOUNTED: usize = 24;
    let (state, ids) = outline_state(512);
    let pane = state.split.active().id;
    let app = Shell::with_state(1280, state);
    let rail = format!("desktop.outline.rail.{pane}");
    let panel = format!("desktop.outline.rail.panel.{pane}");
    let heading = |i: usize| format!("desktop.outline.rail.heading.{pane}.{}", ids[i]);
    let prefix = format!("desktop.outline.rail.heading.{pane}.");
    let mounted = || {
        app.update(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .keys()
                .filter(|id| ui::harness::local_id_of(id).starts_with(&prefix))
                .count()
        })
    };

    app.hover(&rail);
    let open = app.bounds(&panel);
    // 1 px border and 8 px padding around the panel, and the 32 px header above the list.
    let list_top = open.y + 9.0 + 32.0;
    let list_bottom = open.y + open.height - 9.0;
    // The pane body starts below the 52 px header; the panel keeps 204 px above it and
    // 76 px below it, less its border, padding, and header.
    let body = app.bounds("desktop.pane.0");
    let list_height = body.height - 52.0 - 204.0 - 76.0 - 18.0 - 32.0;
    assert_eq!(list_bottom - list_top, list_height);
    // The showcase document has headings of its own above the added ones.
    let base = ((app.bounds(&heading(0)).y - list_top) / ROW) as usize;
    let max_scroll = (base + 512) as f32 * ROW - list_height;
    let (x, y) = (open.x + open.width / 2.0, open.y + open.height / 2.0);

    for (delta, offset) in [
        (0.0, 0.0),
        (-5952.0, 5952.0),
        (-1.0e6, max_scroll),
        (ROW, max_scroll - ROW),
        (-1.0e6, max_scroll),
        (1.0e6, 0.0),
    ] {
        app.scroll(x, y, delta);
        let count = mounted();
        assert!(
            (16..=MAX_MOUNTED).contains(&count),
            "{count} rows mounted at offset {offset}"
        );
        // The first added heading at or below the top edge of the list.
        let first = ((offset / ROW) as usize).max(base) - base;
        assert_eq!(
            app.bounds(&heading(first)).y,
            list_top + (base + first) as f32 * ROW - offset,
            "offset {offset}"
        );
        if offset == max_scroll {
            let last = app.bounds(&heading(511));
            assert_eq!(last.y + last.height, list_bottom);
        }
    }

    for (delta, target) in [(-5952.0, 250), (-1.0e6, 511)] {
        app.scroll(x, y, delta);
        let block = format!("page.block.{}", ids[target]);
        assert!(!app.contains(&block));
        app.click(&heading(target));
        assert!(app.contains(&block), "heading {target} revealed");
        assert_eq!(app.route(), DesktopRoute::Doc("doc-arch".into()));
        app.hover(&rail);
    }
}

#[test]
fn outline_rail_keeps_first_visible_heading_when_the_list_shrinks_and_grows() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let doc = state.store.create_doc("Outline", DocMode::Page, None, 10);
    let ids = add_outline_headings(&mut state, &doc, 90);
    state.open_doc_in_active_pane(&doc);
    let pane = state.split.active().id;
    let app = Shell::with_state(1280, state);
    let prefix = format!("desktop.outline.rail.heading.{pane}.");
    let first_visible_heading = || {
        app.update(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .iter()
                .filter(|(id, row)| {
                    ui::harness::local_id_of(id).starts_with(&prefix)
                        && row.bounds.y + row.bounds.height > row.content_mask.y
                        && row.bounds.y < row.content_mask.y + row.content_mask.height
                })
                .min_by(|(_, a), (_, b)| a.bounds.y.total_cmp(&b.bounds.y))
                .expect("visible outline heading")
                .0
                .clone()
        })
    };
    let set_tail_type = |kind: &str, now| {
        app.update(|shell, _, cx| {
            let entry = shell.state.store.docs.get_mut(&doc).unwrap();
            entry
                .try_session_mut()
                .unwrap()
                .structural_edit(now, |page| {
                    for id in &ids[40..] {
                        page.set_block_prop(
                            id,
                            "prop:type",
                            y_octo::SessionValue::Any(y_octo::Any::String(kind.into())),
                            now,
                        )?;
                    }
                    Ok(())
                })
                .unwrap();
            {
                let snap = entry
                    .try_session()
                    .unwrap()
                    .read_page_snapshot_arc()
                    .unwrap();
                entry.set_snapshot(snap);
            }
            entry.revision = entry.try_session_mut().unwrap().revision();
            cx.notify();
        });
        app.window.request_frame();
    };

    app.hover(&format!("desktop.outline.rail.{pane}"));
    let center = app.position(&format!("desktop.outline.rail.panel.{pane}"));
    app.scroll(center.x.into(), center.y.into(), -1.0e6);
    let bottom = first_visible_heading();
    let last = format!("{prefix}{}", ids[89]);
    assert!(app.contains(&last));

    set_tail_type("text", 1000);
    let shortened = first_visible_heading();
    assert_ne!(shortened, bottom);
    assert!(!app.contains(&last));
    assert!(app.contains(&format!("{prefix}{}", ids[39])));

    set_tail_type("h2", 2000);
    assert_eq!(first_visible_heading(), shortened);
    assert!(app.contains(&format!("{prefix}{}", ids[40])));
}
