//! Table-driven headless test of the `ui::EntityInputHandler` that `impl_single_line_ime!` writes.

use std::{borrow::Cow, ops::Range};

use ui::{
    AppContext, Application, Bounds, Context, EntityInputHandler, HeadlessPlatform, IntoElement,
    Pixels, Point, Render, UTF16Selection, Window, WindowOptions, div, point, px, size,
};
use ui_kit::{SingleLineImeHost, inline_input::Utf16ImeBuffer};

struct Fake {
    buffer: Utf16ImeBuffer,
    enabled: bool,
    secret: bool,
    edits: usize,
}

/// Defines a fake host type with the given `REPLACE_EMPTY_PREEDIT`.
macro_rules! fake_host {
    ($name:ident, $replace_empty:expr) => {
        struct $name(Fake);

        impl Render for $name {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }

        impl SingleLineImeHost for $name {
            const REPLACE_EMPTY_PREEDIT: bool = $replace_empty;

            fn ime_buffer(&self) -> &Utf16ImeBuffer {
                &self.0.buffer
            }

            fn ime_edit(
                &mut self,
                _: &mut Window,
                _: &mut Context<Self>,
                edit: impl FnOnce(&mut Utf16ImeBuffer),
            ) {
                edit(&mut self.0.buffer);
                self.0.edits += 1;
            }

            fn ime_bounds_for_range(
                &mut self,
                range: Range<usize>,
                element_bounds: Bounds<Pixels>,
                _: &mut Window,
                _: &mut Context<Self>,
            ) -> Option<Bounds<Pixels>> {
                Some(Bounds::new(
                    element_bounds.origin + point(px(range.start as f32), px(0.0)),
                    size(px(range.len() as f32), px(10.0)),
                ))
            }

            fn ime_enabled(&self) -> bool {
                self.0.enabled
            }

            fn ime_cancel_preedit(&mut self, _: &mut Window, _: &mut Context<Self>) {
                self.0.buffer.cancel_preedit();
            }

            fn ime_text(&self, range: Range<usize>, adjusted: &mut Option<Range<usize>>) -> String {
                let (text, covered) = if self.0.secret {
                    self.0.buffer.masked_text_for_range(range, '•')
                } else {
                    self.0.buffer.text_for_range(range)
                };
                *adjusted = Some(covered);
                text
            }

            fn ime_accept<'a>(&self, text: &'a str) -> Option<Cow<'a, str>> {
                match text {
                    "\n" => None,
                    _ if text.contains('\n') => Some(Cow::Owned(text.replace('\n', " "))),
                    _ => Some(Cow::Borrowed(text)),
                }
            }

            fn ime_character_index_for_point(
                &mut self,
                point: Point<Pixels>,
                _: &mut Window,
                _: &mut Context<Self>,
            ) -> Option<usize> {
                Some(f32::from(point.x) as usize)
            }
        }

        ui_kit::impl_single_line_ime!($name);
    };
}

fake_host!(EndingHost, false);
fake_host!(ReplacingHost, true);

#[derive(Clone)]
enum Op {
    Text(Range<usize>),
    Selected,
    Marked,
    Unmark,
    Replace(Option<Range<usize>>, &'static str),
    Mark(Option<Range<usize>>, &'static str, Option<Range<usize>>),
    Bounds(Range<usize>),
    Index(f32),
    Select(Range<usize>),
    Len,
    SetEnabled(bool),
}

#[derive(Debug, PartialEq)]
enum Out {
    Unit,
    Text(Option<String>, Option<Range<usize>>),
    Selected(Option<(Range<usize>, bool)>),
    Marked(Option<Range<usize>>),
    Bounds(Option<Bounds<Pixels>>),
    Index(Option<usize>),
    Len(Option<usize>),
}

fn element() -> Bounds<Pixels> {
    Bounds::new(point(px(10.0), px(20.0)), size(px(100.0), px(30.0)))
}

fn apply<H: EntityInputHandler>(
    host: &mut H,
    op: Op,
    window: &mut Window,
    cx: &mut Context<H>,
) -> Out {
    match op {
        Op::Text(range) => {
            let mut adjusted = None;
            let text = host.text_for_range(range, &mut adjusted, window, cx);
            Out::Text(text, adjusted)
        }
        Op::Selected => Out::Selected(
            host.selected_text_range(false, window, cx)
                .map(|UTF16Selection { range, reversed }| (range, reversed)),
        ),
        Op::Marked => Out::Marked(host.marked_text_range(window, cx)),
        Op::Unmark => {
            host.unmark_text(window, cx);
            Out::Unit
        }
        Op::Replace(range, text) => {
            host.replace_text_in_range(range, text, window, cx);
            Out::Unit
        }
        Op::Mark(range, text, selected) => {
            host.replace_and_mark_text_in_range(range, text, selected, window, cx);
            Out::Unit
        }
        Op::Bounds(range) => Out::Bounds(host.bounds_for_range(range, element(), window, cx)),
        Op::Index(x) => {
            Out::Index(host.character_index_for_point(point(px(x), px(25.0)), window, cx))
        }
        Op::Select(range) => {
            host.set_selected_text_range(range, window, cx);
            Out::Unit
        }
        Op::Len => Out::Len(host.text_length_utf16(window, cx)),
        Op::SetEnabled(_) => unreachable!("handled before apply"),
    }
}

#[test]
fn single_line_ime_host_drives_every_input_handler_method() {
    struct Row {
        name: &'static str,
        replace_empty: bool,
        enabled: bool,
        secret: bool,
        ops: Vec<Op>,
        /// The output of the last op, the committed text, the marked range, and the edit count.
        expect: (Out, &'static str, Option<Range<usize>>, usize),
    }
    let row = |name, ops| Row {
        name,
        replace_empty: false,
        enabled: true,
        secret: false,
        ops,
        expect: (Out::Unit, "hello", None, 0),
    };
    let rows = [
        Row {
            expect: (
                Out::Text(Some("helloab".into()), Some(0..7)),
                "hello",
                Some(5..7),
                1,
            ),
            ..row(
                "text_for_range reads the shown composition",
                vec![Op::Mark(None, "ab", None), Op::Text(0..10)],
            )
        },
        Row {
            secret: true,
            expect: (
                Out::Text(Some("••••••".into()), Some(1..7)),
                "hello",
                Some(5..7),
                1,
            ),
            ..row(
                "ime_text masks the shown composition",
                vec![Op::Mark(None, "日本", None), Op::Text(1..9)],
            )
        },
        Row {
            expect: (Out::Selected(Some((1..3, false))), "hello", None, 1),
            ..row(
                "set_selected_text_range and selected_text_range",
                vec![Op::Select(1..3), Op::Selected],
            )
        },
        Row {
            expect: (Out::Selected(Some((1..5, false))), "hello", None, 2),
            ..row(
                "set_selected_text_range clamps and drops the composition",
                vec![Op::Mark(None, "zz", None), Op::Select(1..9), Op::Selected],
            )
        },
        Row {
            expect: (Out::Marked(Some(0..1)), "hello", Some(0..1), 1),
            ..row(
                "marked_text_range covers the composition",
                vec![Op::Mark(Some(0..1), "Z", Some(0..1)), Op::Marked],
            )
        },
        Row {
            expect: (Out::Unit, "hello!", None, 2),
            ..row(
                "unmark_text commits the composition",
                vec![Op::Mark(None, "!", None), Op::Unmark],
            )
        },
        Row {
            expect: (Out::Selected(Some((3..3, false))), "bye", None, 1),
            ..row(
                "replace_text_in_range replaces the range",
                vec![Op::Replace(Some(0..5), "bye"), Op::Selected],
            )
        },
        Row {
            expect: (Out::Unit, "hello", None, 0),
            ..row(
                "ime_accept drops a replacement",
                vec![Op::Replace(None, "\n")],
            )
        },
        Row {
            expect: (Out::Unit, "helloa b", None, 1),
            ..row(
                "ime_accept rewrites a replacement",
                vec![Op::Replace(None, "a\nb")],
            )
        },
        Row {
            expect: (Out::Unit, "hello", None, 2),
            ..row(
                "an empty composition ends the composition",
                vec![Op::Mark(None, "ni", None), Op::Mark(Some(0..2), "", None)],
            )
        },
        Row {
            expect: (Out::Unit, "hello", None, 1),
            ..row(
                "an empty composition without one writes nothing",
                vec![Op::Mark(Some(0..2), "", None)],
            )
        },
        Row {
            replace_empty: true,
            expect: (Out::Unit, "llo", None, 1),
            ..row(
                "REPLACE_EMPTY_PREEDIT deletes the range of an empty composition",
                vec![Op::Mark(Some(0..2), "", None)],
            )
        },
        Row {
            replace_empty: true,
            expect: (Out::Unit, "hello", None, 2),
            ..row(
                "REPLACE_EMPTY_PREEDIT cancels a running composition",
                vec![Op::Mark(None, "ni", None), Op::Mark(None, "", None)],
            )
        },
        Row {
            expect: (
                Out::Bounds(Some(Bounds::new(
                    point(px(11.0), px(20.0)),
                    size(px(2.0), px(10.0)),
                ))),
                "hello",
                None,
                0,
            ),
            ..row("bounds_for_range", vec![Op::Bounds(1..3)])
        },
        Row {
            expect: (Out::Index(Some(4)), "hello", None, 0),
            ..row("character_index_for_point", vec![Op::Index(4.0)])
        },
        Row {
            expect: (Out::Len(Some(7)), "hello", Some(5..7), 1),
            ..row(
                "text_length_utf16 counts the shown composition",
                vec![Op::Mark(None, "日本", None), Op::Len],
            )
        },
        Row {
            enabled: false,
            expect: (Out::Unit, "hello", None, 0),
            ..row(
                "a disabled host takes no edit",
                vec![
                    Op::Replace(None, "x"),
                    Op::Mark(None, "y", None),
                    Op::Unmark,
                    Op::Select(0..1),
                ],
            )
        },
        Row {
            enabled: false,
            expect: (Out::Bounds(None), "hello", None, 0),
            ..row("a disabled host gives no bounds", vec![Op::Bounds(0..2)])
        },
        Row {
            enabled: false,
            expect: (Out::Index(None), "hello", None, 0),
            ..row("a disabled host gives no index", vec![Op::Index(2.0)])
        },
        Row {
            enabled: false,
            expect: (Out::Text(Some("he".into()), Some(0..2)), "hello", None, 0),
            ..row("a disabled host still reads", vec![Op::Text(0..2)])
        },
        Row {
            expect: (Out::Unit, "hello", None, 1),
            ..row(
                "unmark_text cancels an active composition after disabling",
                vec![
                    Op::Mark(None, "ni", None),
                    Op::SetEnabled(false),
                    Op::Unmark,
                ],
            )
        },
        Row {
            expect: (Out::Unit, "hello", None, 0),
            ..row(
                "unmark_text is a no-op after disabling without composition",
                vec![Op::SetEnabled(false), Op::Unmark],
            )
        },
    ];

    let platform = HeadlessPlatform::new(320, 240, 1.0);
    let app = Application::with_platform(platform).run_embedded(|_| {});
    for row in rows {
        let fake = || Fake {
            buffer: Utf16ImeBuffer::new("hello".into(), false),
            enabled: row.enabled,
            secret: row.secret,
            edits: 0,
        };
        let run = |host: &mut Fake, last: Out| {
            (
                last,
                host.buffer.text().to_owned(),
                host.buffer.marked_range(),
                host.edits,
            )
        };
        let got = app.update(|cx| {
            if row.replace_empty {
                let handle = cx
                    .open_window(WindowOptions::default(), |_, cx| {
                        cx.new(|_| ReplacingHost(fake()))
                    })
                    .expect("window");
                handle
                    .update(cx, |host, window, cx| {
                        let mut last = Out::Unit;
                        for op in row.ops.clone() {
                            if let Op::SetEnabled(enabled) = op {
                                host.0.enabled = enabled;
                                last = Out::Unit;
                            } else {
                                last = apply(host, op, window, cx);
                            }
                        }
                        run(&mut host.0, last)
                    })
                    .expect("host")
            } else {
                let handle = cx
                    .open_window(WindowOptions::default(), |_, cx| {
                        cx.new(|_| EndingHost(fake()))
                    })
                    .expect("window");
                handle
                    .update(cx, |host, window, cx| {
                        let mut last = Out::Unit;
                        for op in row.ops.clone() {
                            if let Op::SetEnabled(enabled) = op {
                                host.0.enabled = enabled;
                                last = Out::Unit;
                            } else {
                                last = apply(host, op, window, cx);
                            }
                        }
                        run(&mut host.0, last)
                    })
                    .expect("host")
            }
        });
        let (out, text, marked, edits) = row.expect;
        assert_eq!(got, (out, text.to_owned(), marked, edits), "{}", row.name);
    }
}
