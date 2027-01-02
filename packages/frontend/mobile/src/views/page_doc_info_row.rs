//! Collapsible `Info` trigger row placed below the document title in mobile Page mode.
//!
//! Mirrors JS `0.27.5` `BlocksuiteDocEditor` + `WorkspacePropertiesTableHeader` (`table.tsx` /
//! `table.css.ts`), opening [`MobileSheet::DocInfo`] on tap or accessibility activation as an
//! intentional mobile shell departure from JS's inline collapsible properties table.

use std::sync::LazyLock;

use affine_client::{
    AccessibilityBounds, AccessibilityNode, AccessibilityRole, AccessibilityState,
};
use affine_i18n::Key;
use playground::{
    PageSlot, PlaygroundView,
    block_flow::{FlowLayout, FlowRect, FormFactor, title_spec},
};
use ui::{
    Context, Direction, EntityId, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, svg,
};
use ui_i18n::Locale;
use ui_kit::hairline_h;
use ui_tokens::icons;

use super::{MobileFlexExt, MobilePalette, MobileShellView, palette_for, row_dir};
use crate::state::{DocMode, MobileAppState, MobileSheet};

/// Element, snapshot, and accessibility ID of the Page-mode Info row below the title.
pub(crate) const PAGE_INFO_ROW_ID: &str = "mobile.page.info_row";

const ROW_HEIGHT: f32 = 30.0;
const ROW_PADDING: f32 = 4.0;
const ROW_GAP: f32 = 8.0;
const DIVIDER_HEIGHT: f32 = 1.0;
const BOTTOM_PADDING: f32 = 18.0;
/// `tableHeader` (30) + collapsed `marginBottom` / `marginTop` (8) + `divider` (1) + `marginBottom` (8).
pub(crate) const INFO_ROW_TRIGGER_H: f32 = ROW_HEIGHT + ROW_GAP + DIVIDER_HEIGHT + ROW_GAP;
const SLOT_HEIGHT: f32 = INFO_ROW_TRIGGER_H + BOTTOM_PADDING;

static TOGGLE_CLOSED: LazyLock<String> = LazyLock::new(|| {
    icons::TOGGLE_DOWN
        .svg
        .replacen("<path ", "<path transform=\"rotate(-90 12 12)\" ", 1)
});

/// Tracks the last `below_title` slot pushed to `PlaygroundView` so steady frames skip updates.
#[derive(Default)]
pub(super) struct InfoSlotCache {
    last_doc_id: Option<String>,
    last_key: Option<(EntityId, Option<u64>)>,
}

fn v2_text_secondary(palette: MobilePalette) -> Hsla {
    ui_tokens::tokens::theme(palette.mode)
        .color("--affine-v2-text-secondary")
        .map_or(palette.text_secondary, |c| ui::rgba(c.to_u32()).into())
}

impl MobileShellView {
    pub(super) fn sync_page_info_slot(
        &mut self,
        editor: Option<&ui::Entity<PlaygroundView>>,
        doc_id: &str,
        window: &ui::Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = editor else {
            return;
        };
        let is_page = self.state.page_view_mode(doc_id) == DocMode::Page
            && self.state.doc_by_id(doc_id).is_some();
        let theme = self.state.resolved_theme();
        let locale = self.state.locale();
        let font_scale = self.state.font_scale.max(0.5);
        // `pv.canvas_rect(window)` and `flow_layout()` still reflect the previous document until
        // `editor_host` prepaints on the first frame of a document switch (e.g. `doc-arch` ->
        // `doc-journal` in `audit-matrix`), so defer `.snapshot()` until frame 2.
        let same_doc = self.page_info_slot.last_doc_id.as_deref() == Some(doc_id);
        let snapshot_visible =
            is_page && same_doc && info_row_fits_viewport(editor.read(cx), font_scale, window);
        let desired_key = is_page.then(|| {
            ui::hash(&(
                doc_id,
                theme == ui_tokens::ThemeMode::Dark,
                locale,
                font_scale.to_bits(),
                snapshot_visible,
            ))
        });

        let entity_id = editor.entity_id();
        if same_doc && self.page_info_slot.last_key == Some((entity_id, desired_key)) {
            return;
        }
        self.page_info_slot.last_doc_id = Some(doc_id.to_owned());
        self.page_info_slot.last_key = Some((entity_id, desired_key));

        let below_title = desired_key.map(|content_key| {
            let shell = cx.weak_entity();
            let palette = palette_for(theme);
            let dir = crate::locale_format::direction(locale);
            let expected_h = (SLOT_HEIGHT * font_scale).ceil();
            PageSlot::new(expected_h, content_key, move |_, _| {
                render_info_row(
                    palette,
                    dir,
                    locale,
                    font_scale,
                    snapshot_visible,
                    shell.clone(),
                )
                .into_any_element()
            })
        });
        editor.update(cx, |pv, _| pv.set_page_slots(None, below_title));
    }
}

fn info_row_fits_viewport(pv: &PlaygroundView, font_scale: f32, window: &ui::Window) -> bool {
    let Some(layout) = pv.flow_layout() else {
        return false;
    };
    let Some(title) = layout.blocks.first().filter(|b| b.is_title_block) else {
        return false;
    };
    let (origin, rect_size) = pv.canvas_rect(window);
    let origin_y: f32 = origin.y.into();
    let rect_h: f32 = rect_size.height.into();
    if rect_h <= 0.0 {
        return false;
    }
    let vp_h: f32 = window.viewport_size().height.into();
    let top =
        origin_y + title.y + title.body.height + title.body.margin_bottom - pv.scroll_offset();
    let bottom = top + INFO_ROW_TRIGGER_H * font_scale;
    top >= origin_y - 0.5 && bottom <= (origin_y + rect_h).min(vp_h) + 0.5
}

fn render_info_row(
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    font_scale: f32,
    snapshot_visible: bool,
    shell: ui::WeakEntity<MobileShellView>,
) -> impl IntoElement {
    let label = Key::DocPageHeaderInfo.t(locale);
    let text_secondary = v2_text_secondary(palette);
    let toggle_icon = svg()
        .data(TOGGLE_CLOSED.as_bytes())
        .mirror_in_rtl(true)
        .size(px(20.0))
        .flex_shrink(0.0)
        .text_color(text_secondary);

    div()
        .w_full()
        .flex()
        .flex_col()
        .pb(px(BOTTOM_PADDING))
        .child(
            div()
                .id(PAGE_INFO_ROW_ID)
                .when(snapshot_visible, |el| {
                    el.snapshot(
                        ui::snap_id!("{PAGE_INFO_ROW_ID}"),
                        Some(ui::snap_id!("mobile.shell.root")),
                    )
                    .snapshot_text(label)
                })
                .w_full()
                .flex()
                .flex_col()
                .cursor_pointer()
                .on_click(move |_, _, app| {
                    let _ = shell.update(app, |this, cx| {
                        let t = this.now_ms(cx);
                        this.state
                            .open_sheet_from(MobileSheet::DocInfo, Some(PAGE_INFO_ROW_ID), t);
                        cx.notify();
                    });
                })
                .child(
                    row_dir(dir)
                        .w_full()
                        .h(px(ROW_HEIGHT * font_scale))
                        .p(px(ROW_PADDING))
                        .mb(px(ROW_GAP))
                        .items_center()
                        .justify_between()
                        .text_size(px(16.0 * font_scale))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(text_secondary)
                        .child(label)
                        .child(toggle_icon),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(DIVIDER_HEIGHT))
                        .mb(px(ROW_GAP))
                        .child(hairline_h(palette.mobile_border)),
                ),
        )
}

/// Insert the initial `mobile.page.info_row` accessibility node when in Page mode.
pub(crate) fn insert_info_a11y(
    state: &MobileAppState,
    doc_id: &str,
    viewport_width: f32,
    nodes: &mut std::collections::BTreeMap<String, AccessibilityNode>,
    main_children: &mut Vec<String>,
) {
    if state.page_view_mode(doc_id) != DocMode::Page {
        return;
    }
    let Some(title_bounds) = nodes.get("mobile.page.title").map(|n| n.bounds) else {
        return;
    };
    let y = title_bounds.y
        + title_bounds.height
        + title_spec(FormFactor::Phone, viewport_width).margin_bottom;
    let height = INFO_ROW_TRIGGER_H * state.font_scale.max(0.5);
    let id = PAGE_INFO_ROW_ID.to_string();
    nodes.insert(
        id.clone(),
        AccessibilityNode {
            id: id.clone(),
            role: AccessibilityRole::Button,
            name: Key::DocPageHeaderInfo.t(state.locale()).to_string(),
            value: None,
            state: AccessibilityState::default(),
            focused: false,
            bounds: AccessibilityBounds {
                x: title_bounds.x,
                y,
                width: title_bounds.width.max(44.0),
                height,
            },
            children: Vec::new(),
        },
    );
    main_children.push(id);
}

/// Update `mobile.page.info_row` accessibility bounds from the live Page layout, clipped to
/// the visible editor viewport (matching `mobile.page.title`).
pub(crate) fn clip_info_row_a11y(
    tree: &mut affine_client::AccessibilityTree,
    state: &MobileAppState,
    doc_id: &str,
    layout: &FlowLayout,
    measure: &dyn Fn(FlowRect) -> AccessibilityBounds,
) {
    if state.page_view_mode(doc_id) != DocMode::Page {
        return;
    }
    let Some(title) = layout.blocks.first().filter(|b| b.is_title_block) else {
        return;
    };
    let Some(node) = tree.nodes.get_mut(PAGE_INFO_ROW_ID) else {
        return;
    };
    let rect = FlowRect::new(
        title.x,
        title.y + title.body.height + title.body.margin_bottom,
        layout.width,
        INFO_ROW_TRIGGER_H * state.font_scale.max(0.5),
    );
    node.bounds = measure(rect);
}

#[cfg(test)]
mod tests {
    use ui::{AppContext, Application, HeadlessPlatform, WindowOptions, px};
    use ui_i18n::Locale;
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        a11y::{MobileA11yAction, build_accessibility_tree, perform_a11y_action},
        showcase::seed_showcase_state,
    };

    #[test]
    fn info_row_a11y_visibility_and_activation_follow_doc_mode_and_state() {
        let cases = [
            ("page", DocMode::Page, false, false, false, true),
            ("edgeless", DocMode::Edgeless, false, false, false, false),
            ("journal", DocMode::Page, true, false, false, true),
            ("trash", DocMode::Page, false, true, false, true),
            ("readonly", DocMode::Page, false, false, true, true),
        ];
        for (label, mode, is_journal, trashed, readonly, expected_visible) in cases {
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
            let doc_id = "doc-arch";
            state.open_document(doc_id, 0.0);
            state.set_page_view_mode(doc_id, mode, 0.0);
            if is_journal {
                state
                    .active_workspace_mut()
                    .doc_mut(doc_id)
                    .unwrap()
                    .journal_date = Some("2026-11-25".into());
            }
            if trashed {
                state
                    .active_workspace_mut()
                    .doc_mut(doc_id)
                    .unwrap()
                    .trashed = true;
            }
            if readonly {
                state.toggle_page_readonly();
            }

            let tree = build_accessibility_tree(&mut state, 390.0, 844.0);
            assert_eq!(
                tree.nodes.contains_key(PAGE_INFO_ROW_ID),
                expected_visible,
                "{label}: node presence"
            );
            let activated = perform_a11y_action(
                &mut state,
                PAGE_INFO_ROW_ID,
                MobileA11yAction::Activate,
                10.0,
            );
            assert_eq!(activated, expected_visible, "{label}: activate result");
            assert_eq!(
                state.active_sheet == MobileSheet::DocInfo,
                expected_visible,
                "{label}: opens DocInfo sheet"
            );
        }
    }

    #[test]
    fn info_row_renders_below_title_in_page_mode_and_hides_in_edgeless() {
        let platform = HeadlessPlatform::new(390, 844, 2.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            let _ = playground::register_bundled_fonts(cx);
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
                    state.open_document("doc-arch", 0.0);
                    cx.new(|cx| MobileShellView::new(state, cx))
                })
            })
            .expect("open mobile window");
        let headless = platform.windows().into_iter().next().unwrap();
        for _ in 0..3 {
            headless.request_frame();
            platform.run_until_parked();
        }

        let snap = app.update(|cx| {
            win.update(cx, |_, window, _| window.frame_snapshot().clone())
                .unwrap()
        });
        let info_el = snap
            .elements
            .get(PAGE_INFO_ROW_ID)
            .expect("info row must render in Page mode");
        let title_el = snap
            .elements
            .get("page.title_block")
            .expect("title block must render");
        assert!(
            info_el.bounds.y >= title_el.bounds.bottom(),
            "info row ({:?}) must sit below title ({:?})",
            info_el.bounds,
            title_el.bounds
        );
        assert!(
            info_el.bounds.height >= 44.0,
            "info row hit target height {} must be >= 44pt",
            info_el.bounds.height
        );

        let center = ui::point(
            px(info_el.bounds.x + info_el.bounds.width * 0.5),
            px(info_el.bounds.y + info_el.bounds.height * 0.5),
        );
        headless.simulate_click(center);
        platform.run_until_parked();
        headless.request_frame();
        platform.run_until_parked();

        let opened = app
            .update(|cx| {
                win.update(cx, |shell, _, _| {
                    let opened = shell.state.active_sheet == MobileSheet::DocInfo;
                    shell.state.close_sheet(10.0);
                    shell
                        .state
                        .set_page_view_mode("doc-arch", DocMode::Edgeless, 10.0);
                    opened
                })
            })
            .unwrap();
        assert!(opened, "clicking info row must open MobileSheet::DocInfo");

        for _ in 0..2 {
            headless.request_frame();
            platform.run_until_parked();
        }
        let edgeless_snap = app.update(|cx| {
            win.update(cx, |_, window, _| window.frame_snapshot().clone())
                .unwrap()
        });
        assert!(
            !edgeless_snap.elements.contains_key(PAGE_INFO_ROW_ID),
            "info row must hide in Edgeless mode"
        );
    }

    #[test]
    fn info_row_a11y_bounds_clip_when_partially_occluded_by_scroll() {
        use ui::{Modifiers, PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase};

        let platform = HeadlessPlatform::new(390, 844, 2.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            let _ = playground::register_bundled_fonts(cx);
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
                    let doc = state.active_workspace_mut().doc_mut("doc-arch").unwrap();
                    for idx in 0..20 {
                        doc.blocks.push(crate::state::MobileDocBlock::Paragraph {
                            id: format!("extra-p-{idx}"),
                            text: "Scrollable body paragraph for clipping verification.".into(),
                        });
                    }
                    state.open_document("doc-arch", 0.0);
                    cx.new(|cx| MobileShellView::new(state, cx))
                })
            })
            .expect("open mobile window");
        let headless = platform.windows().into_iter().next().unwrap();
        for _ in 0..3 {
            headless.request_frame();
            platform.run_until_parked();
        }

        let (editor_top, editor_bottom, scroll_target) = app.update(|cx| {
            win.update(cx, |shell, window, cx| {
                let editor = shell.page_editor().expect("page editor").read(cx);
                let (origin, rect_size) = editor.canvas_rect(window);
                let origin_y: f32 = origin.y.into();
                let rect_h: f32 = rect_size.height.into();
                let info_bounds = shell.published_a11y_tree().nodes[PAGE_INFO_ROW_ID].bounds;
                let scroll = (info_bounds.y - origin_y) + info_bounds.height * 0.5;
                (origin_y, origin_y + rect_h, scroll)
            })
            .unwrap()
        });

        headless.dispatch_input(PlatformInput::Scroll(ScrollEvent {
            position: ui::point(px(195.0), px(editor_top + 100.0)),
            delta: ScrollDelta::Pixels(ui::point(px(0.0), px(-scroll_target))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::default(),
        }));
        platform.run_until_parked();
        for _ in 0..2 {
            headless.request_frame();
            platform.run_until_parked();
        }

        let clipped = app.update(|cx| {
            win.update(cx, |shell, _, _| {
                shell.published_a11y_tree().nodes[PAGE_INFO_ROW_ID].bounds
            })
            .unwrap()
        });
        assert!(
            clipped.y >= editor_top - 0.5,
            "clipped top {} must not extend above editor top {}",
            clipped.y,
            editor_top
        );
        assert!(
            clipped.y + clipped.height <= editor_bottom + 0.5,
            "clipped bottom {} must not extend below editor bottom {}",
            clipped.y + clipped.height,
            editor_bottom
        );
        assert!(
            clipped.height > 0.0 && clipped.height < INFO_ROW_TRIGGER_H - 1.0,
            "partially scrolled info row height {} must be clipped below {}",
            clipped.height,
            INFO_ROW_TRIGGER_H
        );
    }

    #[test]
    fn closed_toggle_rotates_counter_clockwise_to_point_right_in_ltr() {
        assert!(
            TOGGLE_CLOSED.contains("rotate(-90 12 12)"),
            "TOGGLE_CLOSED must rotate -90 deg so TOGGLE_DOWN points right in LTR: {}",
            *TOGGLE_CLOSED
        );
    }
}
