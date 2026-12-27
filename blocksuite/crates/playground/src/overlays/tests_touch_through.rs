//! Touch strokes that start on a menu or a toolbar leave the content below them alone.

use std::time::Duration;

use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{BlockSpec, ListType, ParagraphType},
};
use ui::{
    AppContext as _, Application, Bounds, HeadlessPlatform, PlatformInput, TouchEvent, TouchId,
    TouchPhase, WindowBounds, WindowOptions, point, px, size,
};

use crate::{
    DocState, HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundView,
    block_flow::{AudioProbeResult, FormFactor},
    overlays::{
        BlockToolbarSubmenu, MockAudioPlaybackHost, OverlayEvent,
        tests_audio_block::{AudioHostGuard, AudioSession, audio_doc},
    },
};

const LINK: &str = "open this link and read all of this long line of plain example words";

pub(super) fn doc() -> DocState {
    let mut state = audio_doc(true, false);
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    let mut now = 50;
    let mut add =
        |page: &mut blocksuite_playground_doc::session::PageDocSession, id: &str, spec| {
            now += 1;
            page.add_block(id, spec, Some("p-note"), None, now).unwrap();
        };
    for i in 0..40 {
        let id = format!("l{i}");
        if i % 2 == 1 {
            let spec = BlockSpec::List {
                list_type: ListType::Todo,
                text: "todo row".into(),
                checked: false,
                order: None,
            };
            add(page, &id, spec);
        } else {
            let spec = BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: LINK.into(),
            };
            add(page, &id, spec);
            let link = y_octo::TextAttributes::from([(
                "link".into(),
                y_octo::Any::String(format!("https://affine.pro/{id}")),
            )]);
            page.format_text(&id, "prop:text", 0, LINK.len() as u64, link, 500 + i)
                .unwrap();
        }
        if i == 12 {
            let spec = BlockSpec::Bookmark {
                url: "https://affine.pro".into(),
                title: Some("AFFiNE".into()),
                description: None,
            };
            add(page, "b-bm", spec);
        }
    }
    state
}

pub(super) fn phone(readonly: bool) -> AudioSession {
    device(FormFactor::Phone, 390.0, readonly)
}

pub(super) fn desktop(readonly: bool) -> AudioSession {
    device(FormFactor::Desktop, 1000.0, readonly)
}

/// Bookmark toolbars have menus only on a desktop, here one with a touch screen.
fn device_for(menu: &str, readonly: bool) -> AudioSession {
    if menu == "bookmark-menu" {
        device(FormFactor::Desktop, 1000.0, readonly)
    } else {
        phone(readonly)
    }
}

fn device(form_factor: FormFactor, width: f32, readonly: bool) -> AudioSession {
    let platform = HeadlessPlatform::new(width as u32, 844, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let options = PlaygroundOptions {
        form_factor,
        page_readonly: readonly,
        ..Default::default()
    };
    let window = app.update(|cx| {
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(width), px(844.0)));
        let window_options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };
        cx.open_window(window_options, |window, cx| {
            window.set_touch_gestures_enabled(true);
            cx.new(|cx| {
                let mut view = PlaygroundView::with_options(options, cx);
                view.set_document(doc(), cx);
                view
            })
        })
        .unwrap()
    });
    let headless = platform.windows().into_iter().next().unwrap();
    let session = AudioSession {
        app,
        window,
        headless,
        platform,
    };
    session.draw();
    session.draw();
    session
}

pub(super) fn tick(s: &AudioSession, ms: u64) {
    s.platform.advance_clock(Duration::from_millis(ms));
    s.platform.run_until_parked();
    s.draw();
}

pub(super) fn touch(s: &AudioSession, phase: TouchPhase, at: (f32, f32)) {
    finger(s, 1, phase, at);
}

fn finger(s: &AudioSession, id: u64, phase: TouchPhase, (x, y): (f32, f32)) {
    s.headless.dispatch_input(PlatformInput::Touch(TouchEvent {
        id: TouchId(id),
        phase,
        position: point(px(x), px(y)),
        predicted_position: None,
        force: None,
        timestamp_ms: None,
    }));
}

pub(super) type State = Vec<(&'static str, String)>;

pub(super) fn state(s: &AudioSession, host: &MockAudioPlaybackHost) -> State {
    use crate::block_flow::AudioPlaybackHost as _;
    s.view(|v, _| {
        let key = v.audio.active_key("b-audio");
        let position = key.map_or(0.0, |k| host.playback_snapshot(&k).position_secs);
        let snapshot = v.shared_page_snapshot().unwrap();
        let todos = (snapshot.root.as_ref().unwrap().walk())
            .filter(|b| matches!(&b.content, BlockContent::List { checked: true, .. }))
            .count();
        vec![
            ("audio position", format!("{position:.1}")),
            ("selection", format!("{:?}", v.editor.selection)),
            (
                "link popup",
                format!("{}", v.overlays.link_popup().is_some()),
            ),
            ("link opened", format!("{:?}", v.last_opened_link_url)),
            ("checked todos", format!("{todos}")),
            ("page scroll", format!("{:.0}", v.scroll_y)),
            ("page fling", format!("{}", v.page_scroll_fling.is_some())),
            ("camera", format!("{:?}", v.edgeless.camera)),
            (
                "camera fling",
                format!("{}", v.edgeless_pan_fling.is_some()),
            ),
        ]
    })
}

/// The names of what a stroke changed.
fn changed(before: &State, after: &State) -> Vec<&'static str> {
    let pairs = before.iter().zip(after);
    pairs
        .filter(|(a, b)| a.1 != b.1)
        .map(|(a, _)| a.0)
        .collect()
}

pub(super) fn diff(before: &State, after: &State) -> Vec<String> {
    before
        .iter()
        .zip(after)
        .filter(|(a, b)| a.1 != b.1)
        .map(|(a, b)| format!("{}: {} -> {}", a.0, a.1, b.1))
        .collect()
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Stroke {
    Tap,
    LongPress,
    Drag(f32, f32),
}

pub(super) fn stroke(s: &AudioSession, at: (f32, f32), stroke: Stroke) {
    tick(s, 1000);
    touch(s, TouchPhase::Started, at);
    s.draw();
    match stroke {
        Stroke::Tap => {}
        Stroke::LongPress => tick(s, 600),
        Stroke::Drag(dx, dy) => {
            for i in 1..=6 {
                s.platform.advance_clock(Duration::from_millis(16));
                let t = i as f32 / 6.0;
                touch(s, TouchPhase::Moved, (at.0 + dx * t, at.1 + dy * t));
                s.draw();
            }
            let end = (at.0 + dx, at.1 + dy);
            touch(s, TouchPhase::Ended, end);
            s.draw();
            return;
        }
    }
    touch(s, TouchPhase::Ended, at);
    s.draw();
}

pub(super) fn center(s: &AudioSession, id: &str) -> Option<(f32, f32)> {
    let b = s.draw().elements.get(id)?.bounds;
    Some((b.x + b.width * 0.5, b.y + b.height * 0.5))
}

/// A point in the text of the first line.
fn first_line(s: &AudioSession, id: &str) -> (f32, f32) {
    let b = s.draw().elements[id].bounds;
    (b.x + 30.0, b.y + 12.0)
}

pub(super) fn ready_host() -> std::sync::Arc<MockAudioPlaybackHost> {
    let host = MockAudioPlaybackHost::new();
    host.set_probe(
        "blob-audio-1",
        AudioProbeResult::Ready(MockAudioPlaybackHost::demo_metadata()),
    );
    host
}

pub(super) fn open_menu(s: &AudioSession, menu: &str) {
    match menu {
        "none" => {}
        "rate" => {
            s.overlay(OverlayEvent::ToggleBlockSubmenu(
                BlockToolbarSubmenu::AudioRate("b-audio".into()),
            ));
        }
        "bookmark" | "bookmark-menu" => {
            s.view(|v, cx| {
                v.scroll_y = 300.0;
                cx.notify();
            });
            s.overlay(OverlayEvent::SelectBlock("b-bm".into()));
            tick(s, 300);
            if menu == "bookmark-menu" {
                let trigger = center(s, "overlay.bookmark_toolbar.card").unwrap();
                stroke(s, trigger, Stroke::Tap);
            }
        }
        "link" | "link-menu" => {
            let at = first_line(s, "page.block.l2");
            stroke(s, at, Stroke::Tap);
            tick(s, 300);
            if menu == "link-menu" {
                let trigger = center(s, "overlay.link_popup.more").unwrap();
                stroke(s, trigger, Stroke::Tap);
            }
        }
        "keyboard" => {
            let at = first_line(s, "page.block.l1");
            stroke(s, (at.0 + 20.0, at.1), Stroke::Tap);
            s.view(|v, cx| {
                v.set_host_ime_bottom(300.0);
                cx.notify();
            });
        }
        "selection" => {
            let at = first_line(s, "page.block.l2");
            stroke(s, at, Stroke::LongPress);
        }
        "slash" => {
            s.overlay(OverlayEvent::OpenSlashMenu {
                block_id: "l0".into(),
                utf16_offset: 4,
            });
        }
        "edgeless" => {
            s.view(|v, cx| v.set_mode_immediate(PlaygroundMode::Edgeless, cx));
        }
        _ => unreachable!(),
    }
    tick(s, 400);
}

/// Whether a button of the menu makes this change. The menus of `l2` act on that line, and other
/// lines lie under them.
fn is_own_action(menu: &str, change: &str) -> bool {
    let (name, values) = change.split_once(": ").unwrap();
    let after = values.split_once(" -> ").unwrap().1;
    match (menu, name) {
        ("slash", "selection") => !(1..10).any(|i| after.contains(&format!("\"l{i}\""))),
        ("selection" | "link" | "link-menu", "selection") => after.contains("\"l2\""),
        ("link" | "link-menu", "link popup") => after == "false",
        ("link", "link opened") => after.contains("/l2\""),
        ("bookmark" | "bookmark-menu", "link opened") => after == "Some(\"https://affine.pro\")",
        _ => false,
    }
}

#[test]
fn touch_strokes_on_menus_and_toolbars_leave_content_alone() {
    let host = ready_host();
    let _guard = AudioHostGuard::with(host.clone());
    let mut leaks = Vec::new();
    // A bar that lets scrolls through (`true`) scrolls the page and does nothing else.
    for (menu, surface, scrolls) in [
        ("rate", "overlay.audio_rate_menu", false),
        ("slash", "overlay.slash_menu", false),
        ("selection", "overlay.touch_selection_menu", false),
        ("bookmark", "overlay.bookmark_toolbar", true),
        ("keyboard", "overlay.keyboard_toolbar", true),
        ("link", "overlay.link_popup", true),
        ("link-menu", "overlay.link_popup.more_menu", false),
        ("bookmark-menu", "overlay.bookmark_toolbar", true),
        ("bookmark-menu", "overlay.bookmark_toolbar.view_menu", false),
        ("edgeless", "chrome.edgeless_toolbar", false),
        ("edgeless", "chrome.edgeless_zoom", false),
    ] {
        for readonly in [false, true] {
            if readonly && menu != "rate" && menu != "edgeless" {
                continue;
            }
            for kind in [
                Stroke::Tap,
                Stroke::LongPress,
                Stroke::Drag(0.0, -120.0),
                Stroke::Drag(90.0, 0.0),
            ] {
                // Several points down the surface, because each lies over other content.
                for step in 0..6 {
                    let s = device_for(menu, readonly);
                    open_menu(&s, menu);
                    let frame = s.draw();
                    let Some(b) = frame.elements.get(surface).map(|e| e.bounds) else {
                        leaks.push(format!("{surface} readonly={readonly} is absent"));
                        break;
                    };
                    let t = (step as f32 + 0.5) / 6.0;
                    let at = if menu == "keyboard" && matches!(kind, Stroke::Tap) {
                        // The edge of the bar. Its buttons act on the page.
                        (b.x + b.width * t, b.y + 0.5)
                    } else if b.height > b.width.min(120.0) {
                        (b.x + b.width * 0.5, b.y + b.height * t)
                    } else {
                        (b.x + b.width * t, b.y + b.height * 0.5)
                    };
                    let before = state(&s, &host);
                    stroke(&s, at, kind);
                    let vertical = matches!(kind, Stroke::Drag(0.0, _));
                    let changes = diff(&before, &state(&s, &host));
                    let scrolled = changes.iter().any(|c| c.starts_with("page scroll"));
                    if scrolls && vertical && !scrolled {
                        leaks.push(format!("{surface} {kind:?} does not scroll the page"));
                    }
                    for change in changes {
                        let own = matches!(kind, Stroke::Tap) && is_own_action(menu, &change);
                        if !own && !(scrolls && vertical && change.starts_with("page ")) {
                            leaks.push(format!(
                                "{surface} readonly={readonly} {kind:?} at {:.0},{:.0} | {change}",
                                at.0, at.1
                            ));
                        }
                    }
                }
            }
        }
    }
    assert!(
        leaks.is_empty(),
        "{}\n{} leaks",
        leaks.join("\n"),
        leaks.len()
    );
}

#[test]
fn touch_strokes_reach_uncovered_content() {
    let host = ready_host();
    let _guard = AudioHostGuard::with(host.clone());
    let wave = "page.block.b-audio.audio_waveform";
    let mut wrong = Vec::new();
    for (mode, target, kind, readonly, expected) in [
        ("none", wave, Stroke::Tap, false, "audio position"),
        ("none", wave, Stroke::Tap, true, "audio position"),
        (
            "none",
            wave,
            Stroke::Drag(80.0, 20.0),
            false,
            "audio position",
        ),
        ("none", "page.block.l0", Stroke::Tap, false, "link popup"),
        ("none", "page.block.l0", Stroke::Tap, true, "link opened"),
        (
            "none",
            "page.block.l0",
            Stroke::LongPress,
            false,
            "selection",
        ),
        (
            "none",
            "page.block.l0",
            Stroke::LongPress,
            true,
            "selection",
        ),
        (
            "none",
            "page.block.l0",
            Stroke::Drag(0.0, -200.0),
            false,
            "page fling",
        ),
        (
            "none",
            "page.block.l0",
            Stroke::Drag(0.0, -200.0),
            true,
            "page scroll",
        ),
        (
            "none",
            "page.block.l1.checkbox",
            Stroke::Tap,
            false,
            "checked todos",
        ),
        (
            "selection",
            "page.block.l4",
            Stroke::Drag(0.0, -200.0),
            false,
            "page scroll",
        ),
        (
            "bookmark",
            "page.block.l4",
            Stroke::LongPress,
            false,
            "selection",
        ),
        (
            "edgeless",
            "",
            Stroke::Drag(0.0, -200.0),
            false,
            "camera fling",
        ),
        ("edgeless", "", Stroke::Drag(120.0, 0.0), true, "camera"),
    ] {
        let s = phone(readonly);
        open_menu(&s, mode);
        let at = match target {
            "" => (195.0, 400.0),
            "page.block.l0" | "page.block.l4" => first_line(&s, target),
            _ => center(&s, target).unwrap(),
        };
        let before = state(&s, &host);
        stroke(&s, at, kind);
        let after = state(&s, &host);
        if !changed(&before, &after).contains(&expected) {
            wrong.push(format!(
                "{mode} {target} {kind:?} readonly={readonly}: no {expected} in {:?}",
                diff(&before, &after)
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_tap_on_the_rate_trigger_opens_and_closes_its_menu() {
    let host = ready_host();
    let _guard = AudioHostGuard::with(host.clone());
    let menu = "overlay.audio_rate_menu.item.0";
    for (edge, fx, fy) in [
        ("center", 0.5, 0.5),
        ("top", 0.5, 0.04),
        ("bottom", 0.5, 0.96),
        ("left", 0.04, 0.5),
        ("right", 0.96, 0.5),
    ] {
        let s = phone(false);
        tick(&s, 400);
        let b = s.draw().elements["page.block.b-audio.audio_rate"].bounds;
        // The menu lies over the last pixels of the trigger.
        let menu_top = {
            open_menu(&s, "rate");
            let top = s.draw().elements["overlay.audio_rate_menu"].bounds.y;
            s.overlay(OverlayEvent::CloseBlockSubmenu);
            top
        };
        let y = (b.y + b.height * fy).min(menu_top - 1.0);
        let at = (b.x + b.width * fx, y);
        for open in [true, false, true] {
            stroke(&s, at, Stroke::Tap);
            tick(&s, 400);
            assert_eq!(s.draw().elements.contains_key(menu), open, "{edge}");
        }
    }
}

#[test]
fn a_tap_on_a_rate_item_sets_the_rate_and_keeps_the_audio_position() {
    let host = ready_host();
    let _guard = AudioHostGuard::with(host.clone());
    for width in [390.0, 360.0, 320.0] {
        for fx in [0.1, 0.5, 0.9] {
            for item in 0..7 {
                let s = phone(false);
                s.app.update(|cx| {
                    s.window
                        .update(cx, |_, w, _| w.resize(size(px(width), px(844.0))))
                        .unwrap();
                });
                s.platform.run_until_parked();
                tick(&s, 400);
                if item == 2 {
                    s.overlay(OverlayEvent::Audio {
                        block_id: "b-audio".into(),
                        action: blocksuite_editor::overlays::AudioOverlayAction::SetRate(1.5),
                    });
                    tick(&s, 100);
                }
                open_menu(&s, "rate");
                let id = format!("overlay.audio_rate_menu.item.{item}");
                let b = s.draw().elements[id.as_str()].bounds;
                let before = state(&s, &host);
                stroke(&s, (b.x + b.width * fx, b.y + b.height * 0.5), Stroke::Tap);
                let case = format!("{width} {fx} {item}");
                assert_eq!(state(&s, &host), before, "{case}");
                let expected_rate = crate::block_flow::AUDIO_PLAYBACK_RATES[item];
                let rate = s.view(|v, _| v.audio.rate_for("b-audio"));
                assert!(
                    (rate - expected_rate).abs() < 1e-4,
                    "{case}: expected {expected_rate}, got {rate}"
                );
                assert!(
                    !s.draw().elements.contains_key("overlay.audio_rate_menu"),
                    "{case}: rate menu must close after picking an item"
                );
            }
        }
    }
}

#[test]
fn a_tap_outside_an_open_menu_only_closes_it_and_a_click_also_acts() {
    let host = ready_host();
    let _guard = AudioHostGuard::with(host.clone());
    for (menu, surface, target) in [
        (
            "rate",
            "overlay.audio_rate_menu",
            "page.block.b-audio.audio_waveform",
        ),
        ("rate", "overlay.audio_rate_menu", "page.block.l4"),
        ("rate", "overlay.audio_rate_menu", "page.block.l7.checkbox"),
        (
            "bookmark-menu",
            "overlay.bookmark_toolbar.view_menu",
            "page.block.l8",
        ),
        (
            "bookmark-menu",
            "overlay.bookmark_toolbar.view_menu",
            "page.block.l9.checkbox",
        ),
    ] {
        for readonly in [false, true] {
            if readonly && menu == "bookmark-menu" {
                continue;
            }
            for by_touch in [true, false] {
                let s = device_for(menu, readonly);
                open_menu(&s, menu);
                let frame = s.draw();
                assert!(frame.elements.contains_key(surface), "{surface}");
                let b = frame.elements[target].bounds;
                let at = (b.x + b.width * 0.2, b.y + 12.0);
                let before = state(&s, &host);
                if by_touch {
                    stroke(&s, at, Stroke::Tap);
                } else {
                    // No move comes first, as with a click that a screen reader sends.
                    click(&s, at);
                }
                tick(&s, 400);
                let case = format!("{menu} {target} readonly={readonly} touch={by_touch}");
                assert!(!s.draw().elements.contains_key(surface), "{case}");
                let changes = diff(&before, &state(&s, &host));
                let inert = by_touch || (readonly && target.contains("checkbox"));
                assert_eq!(changes.is_empty(), inert, "{case}: {changes:?}");
            }
        }
    }
}

fn click(s: &AudioSession, (x, y): (f32, f32)) {
    let position = point(px(x), px(y));
    s.headless
        .dispatch_input(PlatformInput::MouseDown(ui::MouseDownEvent {
            position,
            click_count: 1,
            ..Default::default()
        }));
    s.headless
        .dispatch_input(PlatformInput::MouseUp(ui::MouseUpEvent {
            position,
            click_count: 1,
            ..Default::default()
        }));
}

#[test]
fn a_touch_stroke_belongs_to_what_its_first_finger_came_down_on() {
    let host = ready_host();
    let _guard = AudioHostGuard::with(host.clone());

    // A drag from the page over an open menu still scrolls the page.
    let s = phone(false);
    open_menu(&s, "slash");
    let menu = s.draw().elements["overlay.slash_menu"].bounds;
    let from = (menu.x + 40.0, menu.y + menu.height + 60.0);
    let before = state(&s, &host);
    stroke(&s, from, Stroke::Drag(0.0, -200.0));
    let changes = changed(&before, &state(&s, &host));
    assert!(changes.contains(&"page scroll"), "{changes:?}");
    assert!(changes.contains(&"page fling"), "{changes:?}");

    // A menu that goes away under the finger does not give the stroke to the page.
    for kind in [Stroke::Tap, Stroke::LongPress, Stroke::Drag(0.0, -120.0)] {
        for item in [0, 4] {
            let s = phone(false);
            open_menu(&s, "rate");
            let id = format!("overlay.audio_rate_menu.item.{item}");
            let b = s.draw().elements[id.as_str()].bounds;
            let at = (b.x + b.width * 0.2, b.y + b.height * 0.5);
            let before = state(&s, &host);
            touch(&s, TouchPhase::Started, at);
            s.overlay(OverlayEvent::CloseBlockSubmenu);
            s.draw();
            assert!(!s.draw().elements.contains_key("overlay.audio_rate_menu"));
            match kind {
                Stroke::Tap => {}
                Stroke::LongPress => tick(&s, 600),
                Stroke::Drag(..) => {
                    for i in 1..=6 {
                        s.platform.advance_clock(Duration::from_millis(16));
                        touch(&s, TouchPhase::Moved, (at.0, at.1 - 20.0 * i as f32));
                        s.draw();
                    }
                }
            }
            touch(&s, TouchPhase::Ended, at);
            s.draw();
            assert_eq!(state(&s, &host), before, "{kind:?} on item {item}");
        }
    }

    // The first finger decides for a pinch.
    for (first, zooms) in [("canvas", true), ("toolbar", false)] {
        let s = phone(false);
        open_menu(&s, "edgeless");
        let canvas = (195.0, 400.0);
        let bar = center(&s, "chrome.edgeless_toolbar").unwrap();
        let (a, b) = if zooms { (canvas, bar) } else { (bar, canvas) };
        let zoom = |s: &AudioSession| s.view(|v, _| v.edgeless.camera.zoom);
        let before = zoom(&s);
        finger(&s, 1, TouchPhase::Started, a);
        finger(&s, 2, TouchPhase::Started, b);
        s.draw();
        for i in 1..=6 {
            s.platform.advance_clock(Duration::from_millis(16));
            finger(&s, 1, TouchPhase::Moved, (a.0 - 15.0 * i as f32, a.1));
            finger(&s, 2, TouchPhase::Moved, (b.0 + 15.0 * i as f32, b.1));
            s.draw();
        }
        finger(&s, 1, TouchPhase::Ended, a);
        finger(&s, 2, TouchPhase::Ended, b);
        s.draw();
        assert_eq!(zoom(&s) != before, zooms, "first finger on the {first}");
    }

    // A tap on the page counts although the next finger is on a toolbar before a frame came.
    // Only the gesture reaches the edge of the touch target, which the click misses.
    let s = phone(false);
    open_menu(&s, "bookmark");
    let bar = center(&s, "overlay.bookmark_toolbar").unwrap();
    let checkbox = center(&s, "page.block.l5.checkbox").unwrap();
    let edge = (checkbox.0 - 17.0, checkbox.1);
    let before = state(&s, &host);
    touch(&s, TouchPhase::Started, edge);
    touch(&s, TouchPhase::Ended, edge);
    touch(&s, TouchPhase::Started, bar);
    assert_ne!(
        s.view(|v, _| v.touch_strokes.current()),
        crate::TouchStart::Content
    );
    s.draw();
    touch(&s, TouchPhase::Cancelled, bar);
    s.draw();
    let changes = changed(&before, &state(&s, &host));
    assert!(changes.contains(&"checked todos"), "{changes:?}");
}

#[test]
fn only_what_shows_over_the_content_covers_it() {
    let host = ready_host();
    let _guard = AudioHostGuard::with(host.clone());
    let mut wrong = Vec::new();
    for menu in [
        "none",
        "rate",
        "slash",
        "selection",
        "bookmark",
        "keyboard",
        "link",
        "link-menu",
        "edgeless",
    ] {
        for readonly in [false, true] {
            if readonly && !matches!(menu, "none" | "rate" | "selection" | "edgeless") {
                continue;
            }
            let s = phone(readonly);
            open_menu(&s, menu);
            let frame = s.draw();
            let floating: Vec<_> = (frame.elements.iter())
                .filter(|(id, _)| id.starts_with("overlay.") || id.starts_with("chrome."))
                .map(|(id, e)| (id.to_string(), e.bounds))
                .collect();
            for (id, b) in &floating {
                let at = (b.x + b.width * 0.5, b.y + b.height * 0.5);
                if !(0.0..390.0).contains(&at.0) || !(0.0..844.0).contains(&at.1) {
                    continue;
                }
                touch(&s, TouchPhase::Started, at);
                let start = s.view(|v, _| v.touch_strokes.current());
                touch(&s, TouchPhase::Cancelled, at);
                s.draw();
                if start == crate::TouchStart::Content {
                    wrong.push(format!("{menu} readonly={readonly} {id} is see-through"));
                }
            }
            for row in 1..21 {
                let at = (20.0 + 17.0 * (row % 20) as f32, 40.0 * row as f32);
                let covered = floating.iter().any(|(_, b)| {
                    at.0 >= b.x && at.0 < b.x + b.width && at.1 >= b.y && at.1 < b.y + b.height
                });
                touch(&s, TouchPhase::Started, at);
                let start = s.view(|v, _| v.touch_strokes.current());
                touch(&s, TouchPhase::Cancelled, at);
                s.draw();
                // Next to an open block menu a stroke only closes the menu.
                let expected = if matches!(menu, "rate" | "link-menu") {
                    crate::TouchStart::Covered
                } else {
                    crate::TouchStart::Content
                };
                if !covered && start != expected {
                    wrong.push(format!("{menu} readonly={readonly} {at:?} {start:?}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
