//! Look and placement of the playback rate menu of an audio attachment. The expected values
//! are those that Chrome computes for the `0.27.5` `AudioPlayer` menu.

use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use ui::{CursorStyle, Hsla, Rgba, point, px, size};

use crate::{
    DocState, HOME_PAGE_ID, PlaygroundTheme,
    block_flow::{AUDIO_PLAYBACK_RATES, FlowRect},
    overlays::{
        AudioOverlayAction, BlockToolbarSubmenu, MockAudioPlaybackHost, OverlayEvent,
        tests_audio_block::{AudioHostGuard, AudioSession, audio_doc},
    },
    test_scene::{
        has_quad_fill, move_pointer_and_cursor, scaled_rect, snapshot_rect as rect, with_scene,
    },
    theme::Palette,
};

const MENU: &str = "overlay.audio_rate_menu";
const TRIGGER: &str = "page.block.b-audio.audio_rate";
const THEMES: [PlaygroundTheme; 2] = [PlaygroundTheme::Light, PlaygroundTheme::Dark];

/// `--affine-menu-shadow`, which is the same in both themes: offset, blur radius, and alpha of
/// each black layer.
const SHADOW: [([f32; 2], f32, f32); 2] = [([0.0, 10.0], 18.0, 0.14), ([0.0, -1.0], 12.0, 0.08)];

fn toggle_menu(session: &AudioSession) {
    session.overlay(OverlayEvent::ToggleBlockSubmenu(
        BlockToolbarSubmenu::AudioRate("b-audio".into()),
    ));
}

fn image(session: &AudioSession) -> image::RgbaImage {
    session.draw();
    session
        .app
        .update(|cx| session.window.update(cx, |_, w, _| w.render_to_image()))
        .expect("window")
        .expect("image")
}

fn rgb(color: Hsla) -> [u8; 3] {
    let c = Rgba::from(color);
    [c.r, c.g, c.b].map(|v| (v * 255.0).round() as u8)
}

/// Drop shadows of the element at `rect` in the last frame, in paint order.
fn shadows_at(session: &AudioSession, rect: &FlowRect) -> Vec<ui::Shadow> {
    let bounds = |b: &ui::Bounds<ui::ScaledPixels>| {
        [b.origin.x, b.origin.y, b.size.width, b.size.height].map(ui::ScaledPixels::as_f32)
    };
    with_scene(&session.app, session.window, |scene, scale| {
        let wanted = scaled_rect(*rect, scale);
        scene
            .shadows
            .iter()
            .filter(|s| s.inset == 0 && bounds(&s.element_bounds) == wanted)
            .cloned()
            .collect()
    })
}

#[test]
fn audio_rate_menu_matches_js_size_colors_shadow_and_selected_row() {
    for theme in THEMES {
        let _guard = AudioHostGuard::with(MockAudioPlaybackHost::new());
        let palette = Palette::new(theme);
        let session = AudioSession::open(audio_doc(true, false), theme);
        session.overlay(OverlayEvent::Audio {
            block_id: "b-audio".into(),
            action: AudioOverlayAction::SetRate(1.5),
        });
        let closed = image(&session);
        toggle_menu(&session);
        let open = image(&session);
        let frame = session.draw();

        let (menu, trigger) = (rect(&frame, MENU), rect(&frame, TRIGGER));
        assert_eq!((menu.w, menu.h), (180.0, 250.0), "{theme:?}: size");
        assert_eq!(
            (menu.x, menu.y),
            (trigger.x.round(), (trigger.bottom() + 4.0).round()),
            "{theme:?}: start edge, 4 px below the trigger"
        );
        let paint = frame.elements[MENU].paint.as_ref().expect("menu paint");
        assert_eq!(paint.corner_radii, Some([8.0; 4]), "{theme:?}: radius");
        assert!(
            paint.border_widths.is_none_or(|w| w == [0.0; 4]),
            "{theme:?}: border {:?}",
            paint.border_widths
        );
        let panel = theme.css_var("--affine-v2-layer-background-overlayPanel");
        assert_eq!(
            paint.bg_rgba.map(|c| [c[0], c[1], c[2]]),
            panel.map(rgb),
            "{theme:?}: fill of the menu"
        );

        let shadows = shadows_at(&session, &menu);
        assert_eq!(shadows.len(), SHADOW.len(), "{theme:?}: shadow layers");
        for (layer, (offset, _, alpha)) in shadows.iter().zip(SHADOW) {
            let moved = layer.bounds.origin - layer.element_bounds.origin;
            assert_eq!(
                [moved.x, moved.y].map(ui::ScaledPixels::as_f32),
                offset,
                "{theme:?}: shadow offset"
            );
            assert_eq!(
                layer.bounds.size, layer.element_bounds.size,
                "{theme:?}: shadow size"
            );
            let color = Rgba::from(layer.color);
            assert_eq!(rgb(layer.color), [0; 3], "{theme:?}: shadow color");
            assert!(
                (color.a - alpha).abs() < 1e-3,
                "{theme:?}: shadow {color:?}"
            );
            let radii = &layer.corner_radii;
            assert_eq!(
                [
                    radii.top_left,
                    radii.top_right,
                    radii.bottom_right,
                    radii.bottom_left
                ]
                .map(ui::ScaledPixels::as_f32),
                [8.0; 4],
                "{theme:?}: shadow radius"
            );
        }
        // The window sets the scale from a CSS blur radius to the scene, so only the ratio of
        // the two layers is fixed.
        let blur = [0, 1].map(|i| shadows[i].blur_radius.as_f32());
        assert!(
            blur.iter().all(|b| *b > 0.0)
                && (blur[0] * SHADOW[1].1 - blur[1] * SHADOW[0].1).abs() < 1e-2,
            "{theme:?}: shadow blur {blur:?}"
        );
        // One light pixel on the empty page below the menu shows that the shadow is painted. The
        // dark page has too few levels under its own color for this check.
        if theme == PlaygroundTheme::Light {
            let (x, y) = ((menu.x + 90.0) as u32, (menu.bottom() + 6.0) as u32);
            assert!(
                open.get_pixel(x, y)[0] < closed.get_pixel(x, y)[0],
                "{theme:?}: page below the menu is not darker"
            );
        }

        for (idx, rate) in AUDIO_PLAYBACK_RATES.iter().enumerate() {
            let id = format!("{MENU}.item.{idx}");
            let row = rect(&frame, &id);
            assert_eq!(
                (row.x, row.y, row.w, row.h),
                (menu.x + 8.0, menu.y + 8.0 + 34.0 * idx as f32, 164.0, 30.0),
                "{theme:?}: row {rate}"
            );
            let paint = frame.elements[&id].paint.as_ref().expect("row paint");
            assert_eq!(
                paint.fg_rgba.map(|c| [c[0], c[1], c[2]]),
                Some(rgb(palette.text_primary)),
                "{theme:?}: text of {rate}"
            );
            assert_eq!(paint.bg_rgba, None, "{theme:?}: fill of {rate}");
            // The end of a row is gray without a check mark, so its blue pixels are the check mark.
            let blue: Vec<u32> = (row.y as u32..row.bottom() as u32)
                .flat_map(|y| (row.right() as u32 - 60..row.right() as u32).map(move |x| (x, y)))
                .filter(|&(x, y)| {
                    let [r, _, b, _] = open.get_pixel(x, y).0;
                    b.saturating_sub(r) > 40
                })
                .map(|(x, _)| x)
                .collect();
            if *rate == 1.5 {
                // The check mark takes 3.5..16.3 px of a 20 px box 4 px before the row end.
                let icon_x = row.right() as u32 - 24;
                let (first, last) = (blue.iter().min(), blue.iter().max());
                assert!(
                    first.is_some_and(|x| (icon_x + 3..=icon_x + 5).contains(x))
                        && last.is_some_and(|x| (icon_x + 14..=icon_x + 16).contains(x)),
                    "{theme:?}: check mark at {first:?}..{last:?}, icon box at {icon_x}"
                );
            } else {
                assert!(blue.is_empty(), "{theme:?}: check mark on {rate}");
            }
        }
    }
}

/// Move the pointer to `(x, y)`, draw, and give the cursor that the elements under it set.
fn cursor_at(session: &AudioSession, x: f32, y: f32) -> Option<CursorStyle> {
    move_pointer_and_cursor(
        &session.headless,
        &session.platform,
        &session.app,
        session.window,
        point(px(x), px(y)),
    )
}

/// Whether a quad with the bounds of `rect` has the fill `fill`.
fn has_fill(session: &AudioSession, rect: &FlowRect, fill: Hsla) -> bool {
    has_quad_fill(&session.app, session.window, *rect, fill, 0.5)
}

#[test]
fn audio_rate_menu_fills_the_hovered_row_and_covers_the_controls_under_it() {
    for theme in THEMES {
        let _guard = AudioHostGuard::with(MockAudioPlaybackHost::new());
        // The menu of the first player covers the buttons of the second one.
        let mut state = audio_doc(true, false);
        let page = state.workspace.ensure_page(HOME_PAGE_ID).expect("page");
        let audio = BlockSpec::Attachment {
            name: "sample.mp3".into(),
            size: 93_286,
            mime_type: "audio/mpeg".into(),
            source_id: "blob-audio-1".into(),
            caption: String::new(),
            embed: true,
        };
        page.add_block("b-next", audio, Some("p-note"), None, 20)
            .expect("second player");
        let session = AudioSession::open(state, theme);
        toggle_menu(&session);
        let frame = session.draw();
        let menu = rect(&frame, MENU);
        let rows: Vec<FlowRect> = (0..AUDIO_PLAYBACK_RATES.len())
            .map(|idx| rect(&frame, &format!("{MENU}.item.{idx}")))
            .collect();
        let play = rect(&frame, "page.block.b-next.audio_play");
        let rate = rect(&frame, "page.block.b-next.audio_rate");
        let gap = rows
            .iter()
            .map(|row| row.bottom() + 2.0)
            .find(|y| (play.y + 1.0..play.bottom() - 1.0).contains(y))
            .expect("a row gap over the play button");
        let covered = [
            ("row gap", play.x + play.w * 0.5, gap),
            ("menu padding", menu.x + 4.0, rate.y + rate.h * 0.5),
        ];
        for (place, x, y) in covered {
            assert_ne!(
                cursor_at(&session, x, y),
                Some(CursorStyle::PointingHand),
                "{theme:?}: a button under the {place} got the pointer"
            );
        }

        let fill = Palette::new(theme).hover;
        for (hovered, row) in rows.iter().enumerate() {
            let cursor = cursor_at(&session, row.x + 40.0, row.y + 15.0);
            assert_eq!(
                cursor,
                Some(CursorStyle::PointingHand),
                "{theme:?}: cursor on row {hovered}"
            );
            for (idx, row) in rows.iter().enumerate() {
                assert_eq!(
                    has_fill(&session, row, fill),
                    idx == hovered,
                    "{theme:?}: hover fill of row {idx} with the pointer on row {hovered}"
                );
            }
        }

        toggle_menu(&session);
        for (place, x, y) in covered {
            assert_eq!(
                cursor_at(&session, x, y),
                Some(CursorStyle::PointingHand),
                "{theme:?}: no button under the {place}"
            );
        }
    }
}

/// The audio document with empty lines above the player, so the menu has room above it.
fn doc_with_lines_above() -> DocState {
    let mut state = audio_doc(true, false);
    let page = state.workspace.ensure_page(HOME_PAGE_ID).expect("page");
    for i in 0..10 {
        page.add_block(
            format!("line-{i}"),
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: format!("Line {i}"),
            },
            Some("p-note"),
            Some(0),
            20 + i,
        )
        .expect("line");
    }
    state
}

#[test]
fn audio_rate_menu_flips_above_the_trigger_when_it_does_not_fit_below() {
    for theme in THEMES {
        let _guard = AudioHostGuard::with(MockAudioPlaybackHost::new());
        let session = AudioSession::open(doc_with_lines_above(), theme);
        let trigger = rect(&session.draw(), TRIGGER);
        // 4 px gap, 250 px menu, and the 8 px margin of every popover.
        let fits = (trigger.bottom() + 4.0 + 250.0 + 8.0).ceil();
        toggle_menu(&session);
        for (height, above) in [(fits + 40.0, false), (fits, false), (fits - 1.0, true)] {
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |_, window, _| {
                        window.resize(size(px(1280.0), px(height)))
                    })
                    .expect("resize");
            });
            session.platform.run_until_parked();
            let frame = session.draw();
            let (menu, trigger) = (rect(&frame, MENU), rect(&frame, TRIGGER));
            let expected = if above {
                (trigger.y - 4.0 - 250.0).round()
            } else {
                (trigger.bottom() + 4.0).round()
            };
            assert_eq!(menu.y, expected, "{theme:?}: height {height}");
            assert!(menu.bottom() <= height - 8.0, "{theme:?}: {menu:?}");
            let last = rect(
                &frame,
                &format!("{MENU}.item.{}", AUDIO_PLAYBACK_RATES.len() - 1),
            );
            assert_eq!(
                last.bottom() + 8.0,
                menu.bottom(),
                "{theme:?}: last row at height {height}"
            );
        }
    }
}
