//! Truncated text lays out from the lines that truncation shaped, and a second
//! measurement at the same width answers from the first. These tests make sure
//! that the result is the same as plain text with the truncated string shaped
//! again, through recolors, alignment changes and unconstrained probes.

#![cfg(target_os = "linux")]

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use ui::{
    AlignItems, AnyWindowHandle, AppContext, Application, ApplicationHandle, BaseDirection,
    Context, CosmicTextSystem, HeadlessPlatform, IntoElement, ParentElement, Pixels,
    PlatformTextSystem, Point, Render, SharedString, Size, Styled, StyledText, TextAlign,
    TextLayout, TextOverflow, Window, WindowHandle, WindowOptions, div, px, rgb,
};

const INTER: &[u8] = include_bytes!("../../../tokens/fonts/inter/Inter-VariableFont_slnt,wght.ttf");
const ARABIC: &[u8] = include_bytes!("../../../tokens/fonts/noto/NotoSansArabic-Regular.ttf");
const HEBREW: &[u8] = include_bytes!("../../../tokens/fonts/noto/NotoSansHebrew-Regular.ttf");

/// How a case truncates.
#[derive(Clone, Copy, Debug)]
enum Mode {
    /// `.truncate()`: no wrap, ellipsis at the end.
    End,
    /// No wrap, ellipsis at the start.
    Start,
    /// No wrap, ellipsis in the middle.
    Middle,
    /// Wrapped text clamped to this many lines, with an ellipsis.
    Clamp(usize),
    /// `.truncate()` with a line clamp: no wrap.
    NowrapClamp(usize),
}

#[derive(Clone, Copy, Debug)]
struct Case {
    text: &'static str,
    width: f32,
    mode: Mode,
    direction: Option<BaseDirection>,
}

const fn case(text: &'static str, width: f32, mode: Mode) -> Case {
    Case {
        text,
        width,
        mode,
        direction: None,
    }
}

const fn rtl(text: &'static str, width: f32, mode: Mode) -> Case {
    Case {
        text,
        width,
        mode,
        direction: Some(BaseDirection::Rtl),
    }
}

const LONG: &str = "Quarterly planning notes for the design review";
const CASES: &[Case] = &[
    case(LONG, 120.0, Mode::End),
    case("Short", 200.0, Mode::End),
    case(LONG, 120.0, Mode::Start),
    case(LONG, 120.0, Mode::Middle),
    case(LONG, 4.0, Mode::End),
    case(LONG, 90.0, Mode::Clamp(2)),
    case("Fits in two", 200.0, Mode::Clamp(2)),
    case(LONG, 90.0, Mode::Clamp(0)),
    case(LONG, 80.0, Mode::NowrapClamp(2)),
    case(
        "first line is long enough\nsecond line too",
        80.0,
        Mode::End,
    ),
    case(
        "first line is long enough\nsecond line too",
        80.0,
        Mode::Clamp(2),
    ),
    case("Team 👩‍👩‍👧‍👦 offsite 🎉🎉 agenda items", 70.0, Mode::End),
    case(
        "Hello שלום world עולם again and again",
        70.0,
        Mode::Clamp(2),
    ),
    rtl("لا إله إلا الله والسلام عليكم ورحمة الله", 90.0, Mode::End),
    rtl(
        "لا إله إلا الله والسلام عليكم ورحمة الله",
        80.0,
        Mode::Clamp(2),
    ),
    rtl("مرحبا Hello عالم world سلام", 70.0, Mode::Clamp(2)),
];

/// Wraps text in a box that truncates as `mode` says, or only wraps and
/// clamps as it does when `truncate` is `false`.
fn boxed(text: StyledText, width: Option<f32>, mode: Mode, truncate: bool) -> ui::Div {
    let mut el = div().font_family("Inter");
    el = match width {
        Some(width) => el.w(px(width)),
        None => el.flex_none(),
    };
    el = match mode {
        Mode::End | Mode::Start | Mode::Middle | Mode::NowrapClamp(_) => el.whitespace_nowrap(),
        Mode::Clamp(_) => el,
    };
    if let Mode::Clamp(lines) | Mode::NowrapClamp(lines) = mode {
        el = el.line_clamp(lines);
    }
    if truncate {
        let ellipsis = SharedString::from("…");
        el = el.text_overflow(match mode {
            Mode::Start => TextOverflow::TruncateStart(ellipsis),
            Mode::Middle => TextOverflow::TruncateMiddle(ellipsis),
            _ => TextOverflow::Truncate(ellipsis),
        });
    }
    el.child(text)
}

fn styled(text: impl Into<SharedString>, direction: Option<BaseDirection>) -> StyledText {
    let el = StyledText::new(text);
    match direction {
        Some(direction) => el.text_direction(direction),
        None => el,
    }
}

/// Each case truncated, over plain text of the strings that truncation
/// gave last time.
struct ParityView {
    constrained: bool,
    recolored: bool,
    align: TextAlign,
    plain: Vec<String>,
    truncated: Rc<RefCell<Vec<TextLayout>>>,
    reference: Rc<RefCell<Vec<TextLayout>>>,
}

impl Render for ParityView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let mut truncated = self.truncated.borrow_mut();
        let mut reference = self.reference.borrow_mut();
        truncated.clear();
        reference.clear();
        let color = if self.recolored { 0xcc2244 } else { 0x222222 };
        div()
            .flex()
            .flex_col()
            .text_size(px(14.0))
            .text_color(rgb(color))
            .text_align(self.align)
            .children(CASES.iter().enumerate().map(|(ix, case)| {
                let text = styled(case.text, case.direction);
                truncated.push(text.layout().clone());
                let width = self.constrained.then_some(case.width);
                // Stacked, so that both boxes start at the same `x` and the
                // positions from their starts compare exactly.
                let mut row = div().flex().flex_col();
                row.style().align_items = Some(AlignItems::FlexStart);
                row = row.child(boxed(text, width, case.mode, true));
                if let Some(plain) = self.plain.get(ix) {
                    let text = styled(plain.clone(), case.direction);
                    reference.push(text.layout().clone());
                    row = row.child(boxed(text, width, case.mode, false));
                }
                row
            }))
    }
}

/// What a laid out text shows: its string, its box, and where each of its
/// characters is, from the start of its box.
type Digest = (String, Size<Pixels>, Pixels, Vec<Option<Point<Pixels>>>);

fn digest(layout: &TextLayout) -> Digest {
    let text = layout.text();
    let origin = layout.bounds().origin;
    let positions = text
        .char_indices()
        .map(|(ix, _)| ix)
        .chain([text.len()])
        .map(|ix| layout.position_for_index(ix).map(|p| p - origin))
        .collect();
    (text, layout.bounds().size, layout.line_height(), positions)
}

struct Probe<V: 'static> {
    app: ApplicationHandle,
    window: WindowHandle<V>,
}

impl<V: Render> Probe<V> {
    fn open(view: impl FnOnce() -> V + 'static) -> Self {
        let system = CosmicTextSystem::new_without_system_fonts("Inter");
        system
            .add_fonts(vec![
                Cow::Borrowed(INTER),
                Cow::Borrowed(ARABIC),
                Cow::Borrowed(HEBREW),
            ])
            .expect("load fonts");
        let platform = HeadlessPlatform::new_with_text_system(800, 1600, 1.0, Arc::new(system));
        let slot: Rc<Cell<Option<WindowHandle<V>>>> = Rc::new(Cell::new(None));
        let out = slot.clone();
        let app = Application::with_platform(platform).run_embedded(move |cx| {
            let window = cx
                .open_window(WindowOptions::default(), |_, cx| cx.new(|_| view()))
                .expect("open headless window");
            out.set(Some(window));
        });
        let window = slot.take().expect("window handle");
        Self { app, window }
    }

    /// Changes the view and draws a frame.
    fn draw(&self, change: impl FnOnce(&mut V)) {
        let any: AnyWindowHandle = self.window.into();
        self.app.update(|cx| {
            self.window
                .update(cx, |view, _, cx| {
                    change(view);
                    cx.notify();
                })
                .expect("update view");
            cx.update_window(any, |_, window, cx| window.draw(cx).clear(cx))
                .expect("draw frame");
        });
    }
}

#[test]
fn truncated_layouts_match_plain_shaping_through_recolor_align_and_unconstrained_probes() {
    let truncated = Rc::new(RefCell::new(Vec::new()));
    let reference = Rc::new(RefCell::new(Vec::new()));
    let (t, r) = (truncated.clone(), reference.clone());
    let probe = Probe::open(move || ParityView {
        constrained: true,
        recolored: false,
        align: TextAlign::Left,
        plain: Vec::new(),
        truncated: t,
        reference: r,
    });
    probe.draw(|_| {});
    let first: Vec<Digest> = truncated.borrow().iter().map(digest).collect();
    let dump = std::env::var_os("TRUNCATION_REUSE_DUMP").is_some();
    for (case, got) in CASES.iter().zip(&first) {
        assert!(
            got.0 == case.text || got.0.contains('…'),
            "{case:?} truncated to {:?} without an ellipsis",
            got.0
        );
        if dump {
            println!("{case:?} => {got:?}");
        }
    }
    let plain: Vec<String> = first.iter().map(|(text, ..)| text.clone()).collect();

    for (recolored, align) in [
        (false, TextAlign::Left),
        (true, TextAlign::Left),
        (true, TextAlign::Center),
        (true, TextAlign::Right),
    ] {
        let plain = plain.clone();
        probe.draw(move |view| {
            view.recolored = recolored;
            view.align = align;
            view.plain = plain;
        });
        let got: Vec<Digest> = truncated.borrow().iter().map(digest).collect();
        let want: Vec<Digest> = reference.borrow().iter().map(digest).collect();
        for ((case, got), want) in CASES.iter().zip(&got).zip(&want) {
            assert_eq!(got, want, "{case:?} recolored={recolored} align={align:?}");
        }
        if align == TextAlign::Left {
            assert_eq!(
                got, first,
                "recolored={recolored} changed the truncated layout"
            );
        }
    }

    // Unconstrained, nothing truncates: the probe must not answer with what
    // was truncated at a width.
    let full: Vec<String> = CASES.iter().map(|case| case.text.to_string()).collect();
    probe.draw(move |view| {
        view.constrained = false;
        view.align = TextAlign::Left;
        view.plain = full;
    });
    let got: Vec<Digest> = truncated.borrow().iter().map(digest).collect();
    let want: Vec<Digest> = reference.borrow().iter().map(digest).collect();
    for ((case, got), want) in CASES.iter().zip(&got).zip(&want) {
        assert_eq!(got.0, case.text, "{case:?} truncated without a width");
        assert_eq!(got, want, "{case:?} unconstrained");
    }

    // Back at the width, the layouts are as they were.
    let back = plain.clone();
    probe.draw(move |view| {
        view.constrained = true;
        view.plain = back;
    });
    let got: Vec<Digest> = truncated.borrow().iter().map(digest).collect();
    assert_eq!(
        got, first,
        "truncated layouts changed after an unconstrained probe"
    );
}
