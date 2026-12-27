use std::{
    collections::{BTreeMap, HashMap},
    rc::Rc,
};

use blocksuite_playground_doc::{read::PageSnapshot, schema::BlockSpec, session::PageDocSession};
use ui::{
    Application, Bounds, Direction, HeadlessPlatform, WindowBounds, WindowOptions, div, prelude::*,
};

use crate::{
    block_flow::{BlockFlow, FlowInput, FormFactor, page_elements, page_geometry},
    theme::{PlaygroundTheme, register_bundled_fonts},
};

use super::{
    Context, OverlayEvent, OverlayHost, OverlayScene, Overlays, PageViewport, TableCellHit,
    TableCells, Window, point, px, size, table_cell_candidates,
};

const WIDTH: u32 = 480;
const HEIGHT: u32 = 320;

fn table_page(rows: usize, window: &Window) -> (PageSnapshot, Rc<crate::block_flow::FlowLayout>) {
    let mut page = PageDocSession::new("page", 17).expect("page");
    page.add_block(
        "root",
        BlockSpec::Page {
            title: "Table".into(),
        },
        None,
        None,
        1,
    )
    .expect("root");
    page.add_block(
        "note",
        BlockSpec::Note { xywh: None },
        Some("root"),
        None,
        2,
    )
    .expect("note");
    let rows = (0..rows)
        .map(|row| {
            let middle = if row % 7 == 0 {
                "First line\nSecond line"
            } else {
                "Text"
            };
            vec![format!("Row {row}"), middle.into(), "End".into()]
        })
        .collect();
    page.add_block("table", BlockSpec::Table { rows }, Some("note"), None, 3)
        .expect("table");
    let snapshot = page.read_page_snapshot().expect("snapshot");
    let layout = BlockFlow::new().layout(
        &FlowInput {
            typography: Default::default(),
            snapshot: &snapshot,
            width: page_geometry(WIDTH as f32).column_width,
            theme: PlaygroundTheme::Light,
            page_titles: &BTreeMap::new(),
            images: &HashMap::new(),
            pdf_previews: None,
            doc_directory: None,
            equation_draft: None,
            env_rev: 0,
            direction: Direction::Ltr,
            locale: ui_i18n::Locale::En,
            form_factor: FormFactor::Desktop,
            default_code_line_numbers: None,
            utc_offset_minutes: 0,
            utc_offset_at: None,
        },
        window,
    );
    (snapshot, Rc::new(layout))
}

fn window_options() -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(WIDTH as f32), px(HEIGHT as f32)),
        ))),
        ..Default::default()
    }
}

fn intersecting_cells(
    cells: &[TableCellHit],
    viewport: PageViewport,
    table_y: f32,
) -> Vec<(&str, &str)> {
    cells
        .iter()
        .filter(|cell| viewport.intersects(&cell.rect.translated(0.0, table_y)))
        .map(|cell| (cell.row_id.as_str(), cell.column_id.as_str()))
        .collect()
}

#[test]
fn large_table_cell_candidates_keep_intersections_and_limit_work() {
    let platform = HeadlessPlatform::new(WIDTH, HEIGHT, 1.0);
    let app = Application::with_platform(platform).run_embedded(|cx| {
        register_bundled_fonts(cx).expect("fonts");
        cx.open_window(window_options(), |window, cx| {
            let (_, layout) = table_page(10_000, window);
            let block = layout.block("table").expect("table");
            let table = block.rect();
            let cells = &block.body.table_cells;
            assert_eq!(cells.len(), 30_000);
            let midpoint = cells[15_000].rect.y + table.y;
            let height = HEIGHT as f32;
            for (table, top, height, scale_factor, full_scan) in [
                (table, table.y, height, 1.0, false),
                (table, midpoint - height + 1.0, height, 1.5, false),
                (table, midpoint - 1.0, height, 2.0, false),
                (table, table.bottom() - height, height, 2.0, false),
                (table, midpoint, height, 0.75, true),
                (table, midpoint, height, 0.5, true),
                (table, midpoint, height, 0.1875, true),
                (table, midpoint + 1.0, 0.0, 1.0, true),
                (
                    table.translated(0.0, 67_108_864.0),
                    midpoint + 67_108_864.0,
                    height,
                    1.0,
                    false,
                ),
            ] {
                let viewport = PageViewport {
                    column_x: 0.0,
                    height,
                    scroll_y: top,
                };
                let candidates = table_cell_candidates(cells, table, viewport, scale_factor);
                let exact = intersecting_cells(cells, viewport, table.y);
                assert_eq!(intersecting_cells(candidates, viewport, table.y), exact);
                if full_scan {
                    assert_eq!(candidates.len(), cells.len());
                } else {
                    assert!(!exact.is_empty());
                    assert!(
                        candidates.len() <= exact.len() + 12,
                        "{} candidates for {} cells at {top}",
                        candidates.len(),
                        exact.len()
                    );
                    assert!(candidates.len() < 100);
                }
            }

            let unindexed = TableCells::from(cells.to_vec());
            let viewport = PageViewport {
                column_x: 0.0,
                height,
                scroll_y: midpoint,
            };
            assert_eq!(
                table_cell_candidates(&unindexed, table, viewport, 2.0).len(),
                30_000
            );
            cx.new(|_| ui::EmptyView)
        })
        .expect("window");
    });
    drop(app);
}

struct OverlayPage {
    snapshot: PageSnapshot,
    indexed: Rc<crate::block_flow::FlowLayout>,
    full_scan: Rc<crate::block_flow::FlowLayout>,
    use_index: bool,
    scroll_y: f32,
}

impl OverlayHost for OverlayPage {
    fn block_url(&self, _: &str, _: &str) -> String {
        String::new()
    }

    fn code_toolbar_target_is_current(&self, _: u64, _: &str, _: &str) -> bool {
        false
    }

    fn code_menu_target_is_current(&self, _: u64, _: &str, _: &str, _: u64) -> bool {
        false
    }

    fn callout_picker_target_is_current(&self, _: (u64, u64), _: &str, _: &str) -> bool {
        false
    }

    fn code_menu_source(&self, _: u64, _: &str, _: &str) -> Option<(&str, &str)> {
        None
    }

    fn dispatch_overlay(&mut self, _: OverlayEvent, _: &mut Window, _: &mut Context<Self>) {}
}

impl ui::Render for OverlayPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let layout = if self.use_index {
            &self.indexed
        } else {
            &self.full_scan
        };
        let scene = OverlayScene {
            snapshot: &self.snapshot,
            surface_ref_owner: None,
            layout,
            geometry: page_geometry(WIDTH as f32),
            window: (WIDTH as f32, HEIGHT as f32),
            pane_origin: point(px(0.0), px(0.0)),
            bottom_inset: 0.0,
            bottom_toolbar_inset: 0.0,
            scroll_y: self.scroll_y,
            direction: Direction::Ltr,
            locale: ui_i18n::Locale::En,
            form_factor: FormFactor::Desktop,
            default_code_line_numbers: None,
            is_touch: false,
            focused_code_block: None,
            selected_code_block: None,
            selected_image_block: None,
            can_download_blobs: false,
            can_reload_attachment: false,
            selected_attachment_block: None,
            selected_bookmark_block: None,
            selected_embed_block: None,
            selected_callout_block: None,
            selected_latex_block: None,
            selection: None,
            selection_inside_callout: false,
            screen_transform: None,
            suppress_floating_format_buttons: false,
            page_readonly: false,
            local_collapsed: &Default::default(),
            topbar_height: 0.0,
            audio_ui: None,
        };
        let palette = PlaygroundTheme::Light.palette();
        let mut overlays = Overlays::default();
        overlays.hovered = Some("table".into());
        let viewport = scene.page_viewport();
        let (paint, controls) = overlays.page_layer(&scene, &palette, 0.0, window, cx);
        div()
            .size_full()
            .overflow_hidden()
            .bg(palette.background)
            .children(page_elements(layout, Vec::new(), viewport, &paint))
            .children(controls)
    }
}

#[test]
fn table_overlay_frames_match_the_full_scan_across_scroll_and_scale() {
    for scale in [0.1875, 0.5, 0.75, 1.0, 1.5, 2.0] {
        let platform = HeadlessPlatform::new(WIDTH, HEIGHT, scale);
        let app = Application::with_platform(platform.clone())
            .run_embedded(|cx| register_bundled_fonts(cx).expect("fonts"));
        let win = app.update(|cx| {
            cx.open_window(window_options(), |window, cx| {
                let (snapshot, indexed) = table_page(80, window);
                let mut blocks = indexed.blocks.clone();
                let table = blocks
                    .iter_mut()
                    .find(|block| block.block_id == "table")
                    .expect("table");
                let body = Rc::make_mut(&mut table.body);
                body.table_cells = body.table_cells.to_vec().into();
                let full_scan = Rc::new(crate::block_flow::FlowLayout {
                    blocks,
                    width: indexed.width,
                    height: indexed.height,
                    direction: indexed.direction,
                    stats: indexed.stats,
                    lookup: Default::default(),
                });
                cx.new(|_| OverlayPage {
                    snapshot,
                    indexed,
                    full_scan,
                    use_index: true,
                    scroll_y: 0.0,
                })
            })
            .expect("window")
        });
        let (max_scroll, reach_edge_scroll) = app
            .update(|cx| {
                win.update(cx, |view, _, _| {
                    let table = view.indexed.block("table").expect("table");
                    let first_row_bottom = table.y + table.body.table_cells[0].rect.bottom();
                    let reach = table.body.table_cells.ink_reach().unwrap_or(2.0);
                    (
                        view.indexed.height - HEIGHT as f32,
                        first_row_bottom + reach,
                    )
                })
            })
            .expect("read layout");
        for scroll_y in [0.0, reach_edge_scroll, max_scroll / 2.0 + 0.375, max_scroll] {
            let capture = |use_index| {
                app.update(|cx| {
                    win.update(cx, |view, _, cx| {
                        view.use_index = use_index;
                        view.scroll_y = scroll_y;
                        cx.notify();
                    })
                })
                .expect("set viewport");
                platform.windows()[0].request_frame();
                app.update(|cx| {
                    win.update(cx, |_, window, _| {
                        let hit_targets = window.frame_snapshot().clone();
                        let quads = format!("{:?}", window.rendered_scene().quads);
                        let pixels = window.render_to_image().expect("overlay pixels");
                        (hit_targets, quads, pixels)
                    })
                })
                .expect("capture viewport")
            };
            let (indexed_hits, indexed_quads, indexed_pixels) = capture(true);
            let (full_hits, full_quads, full_pixels) = capture(false);
            assert!(
                indexed_hits
                    .debug_element_snapshots()
                    .iter()
                    .any(|cell| cell.id.starts_with("page.block.table.cell."))
            );
            assert_eq!(
                indexed_hits, full_hits,
                "hit targets at scale {scale}, scroll {scroll_y}"
            );
            assert_eq!(
                indexed_quads, full_quads,
                "quads at scale {scale}, scroll {scroll_y}"
            );
            assert!(
                indexed_pixels == full_pixels,
                "pixels at scale {scale}, scroll {scroll_y}"
            );
        }
    }
}
