//! Full-screen read-only reader of a published document. It shows the published page or
//! canvas without editing tools, and an empty state when the document is not public.

use affine_client::{
    AccessibilityBounds, AccessibilityNode, AccessibilityRole, AccessibilityState,
    AccessibilityTree,
};
use affine_i18n::Key;
use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, Styled, Window, canvas,
    div, px, svg,
};
use ui_i18n::Locale;
use ui_kit::{LogicalEdges, LogicalStyled, SafeArea, SafeAreaEdges};
use ui_tokens::{FONT_SANS, icons};

use crate::locale_format;
use crate::public_reader::{OUTLINE_PAGE, PublicDocViewer, PublicReaderPhase};

use super::{
    A11yBoundsMap, MobilePalette, MobileShellView, apply_measured_bounds,
    collab_widgets::{ButtonKind, badge, button, tappable},
    row_dir,
};

pub(crate) const BACK_ID: &str = "mobile.public_doc.back_btn";

#[allow(clippy::too_many_arguments)]
pub(super) fn render_public_doc(
    viewer: &PublicDocViewer,
    safe: &LogicalEdges<ui::Pixels>,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Stateful<ui::Div> {
    let title = match &viewer.phase {
        PublicReaderPhase::Ready { title, .. } if !title.trim().is_empty() => title.clone(),
        PublicReaderPhase::Ready { .. } => Key::MobileShellUntitledDoc.t(locale).to_string(),
        PublicReaderPhase::Loading => Key::MobileCollabReaderLoading.t(locale).to_string(),
        PublicReaderPhase::Unavailable { .. } => String::new(),
    };
    let back = tappable(
        div()
            .w(px(44.0))
            .h(px(44.0))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .child(
                svg()
                    .data(icons::ARROW_LEFT_SMALL.svg.as_bytes())
                    .mirror_in_rtl(true)
                    .w(px(24.0))
                    .h(px(24.0))
                    .text_color(palette.text_primary),
            ),
        BACK_ID,
        true,
        a11y_bounds,
        cx,
    );
    let header = row_dir(dir)
        .id("mobile.public_doc.header")
        .w_full()
        .h(px(52.0))
        .flex_shrink(0.0)
        .px(px(4.0))
        .gap(px(4.0))
        .border_b(px(1.0))
        .border_color(palette.border)
        .child(back)
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(16.0))
                .font_weight(ui::FontWeight::SEMIBOLD)
                .text_color(palette.text_primary)
                .child(title),
        )
        .children(
            matches!(viewer.phase, PublicReaderPhase::Ready { .. }).then(|| {
                div().pe(px(12.0), dir).child(badge(
                    Key::MobileCollabReaderBadge.t(locale),
                    palette.text_secondary,
                    palette.bg_pill,
                ))
            }),
        );

    let body = match (&viewer.phase, &viewer.editor) {
        (PublicReaderPhase::Ready { .. }, Some(editor)) => {
            let editor = editor.clone();
            let shell = cx.entity().downgrade();
            div()
                .id("mobile.public_doc.content")
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .overflow_hidden()
                .child(
                    canvas(
                        move |bounds, window, cx| {
                            editor.update(cx, |view, _| {
                                view.set_embedded_bounds(
                                    bounds.size.width.into(),
                                    bounds.size.height.into(),
                                );
                            });
                            let mut element = ui::IntoElement::into_any_element(editor.clone());
                            element.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
                            if let Some((generation, keys)) = shell.upgrade().and_then(|shell| {
                                shell
                                    .read(cx)
                                    .public_view
                                    .as_ref()?
                                    .image_viewport(editor.read(cx), bounds.size)
                            }) {
                                cx.defer(move |cx| {
                                    let _ = shell.update(cx, |shell, cx| {
                                        shell.update_public_image_viewport(generation, keys, cx);
                                    });
                                });
                            }
                            element
                        },
                        |_, mut element, window, cx| element.paint(window, cx),
                    )
                    .size_full(),
                )
        }
        (PublicReaderPhase::Unavailable { not_public }, _) => {
            let body = if *not_public {
                Key::MobileCollabReaderUnavailableBody.t(locale)
            } else {
                Key::MobileCollabRequestFailed.t(locale)
            };
            div()
                .id("mobile.public_doc.unavailable")
                .flex_1()
                .w_full()
                .px(px(32.0))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(12.0))
                .child(
                    svg()
                        .data(icons::INVISIBLE.svg.as_bytes())
                        .w(px(40.0))
                        .h(px(40.0))
                        .text_color(palette.text_secondary),
                )
                .child(
                    div()
                        .text_size(px(17.0))
                        .font_weight(ui::FontWeight::SEMIBOLD)
                        .text_color(palette.text_primary)
                        .child(Key::MobileCollabReaderUnavailableTitle.t(locale)),
                )
                .child(
                    div()
                        .text_size(px(14.0))
                        .text_color(palette.text_secondary)
                        .text_align(ui::TextAlign::Center)
                        .child(body),
                )
                .child(div().w(px(200.0)).child(button(
                    "mobile.public_doc.unavailable_back",
                    Key::MobileShellBackLabel.t(locale),
                    ButtonKind::Secondary,
                    false,
                    true,
                    palette,
                    a11y_bounds,
                    cx,
                )))
        }
        _ => div()
            .id("mobile.public_doc.loading")
            .flex_1()
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(14.0))
            .text_color(palette.text_secondary)
            .child(Key::MobileCollabReaderLoading.t(locale)),
    };

    let mut root = div()
        .id("mobile.public_doc.root")
        .size_full()
        .relative()
        .pt(safe.top)
        .pb(safe.bottom)
        .ps(safe.inline_start, dir)
        .pe(safe.inline_end, dir)
        .flex()
        .flex_col()
        .bg(palette.bg_surface)
        .text_color(palette.text_primary)
        .font_family(FONT_SANS)
        .overflow_hidden()
        .child(header)
        .child(body);
    root = if dir.is_rtl() {
        root.dir_rtl()
    } else {
        root.dir_ltr()
    };
    root
}

/// Semantic tree of the reader: the back button and the document.
fn reader_a11y_tree(
    viewer: &PublicDocViewer,
    locale: Locale,
    width: f32,
    height: f32,
) -> AccessibilityTree {
    let node = |id: &str, role, name: String, children: Vec<String>| AccessibilityNode {
        id: id.to_string(),
        role,
        name,
        value: None,
        state: AccessibilityState::default(),
        focused: false,
        bounds: AccessibilityBounds {
            x: 0.0,
            y: 0.0,
            width,
            height,
        },
        children,
    };
    let (content_id, role, name) = match &viewer.phase {
        PublicReaderPhase::Ready { title, .. } => (
            "mobile.public_doc.content",
            AccessibilityRole::Document,
            format!("{title}, {}", Key::MobileCollabReaderBadge.t(locale)),
        ),
        PublicReaderPhase::Loading => (
            "mobile.public_doc.loading",
            AccessibilityRole::Status,
            Key::MobileCollabReaderLoading.t(locale).to_string(),
        ),
        PublicReaderPhase::Unavailable { .. } => (
            "mobile.public_doc.unavailable",
            AccessibilityRole::Alert,
            Key::MobileCollabReaderUnavailableTitle
                .t(locale)
                .to_string(),
        ),
    };
    let root = "mobile.public_doc.root";
    // The document reads in order: its title, then its headings and paragraphs. Each is plain
    // text with no action, as the editor below takes no edit.
    let mut lines = Vec::new();
    if let PublicReaderPhase::Ready { title, .. } = &viewer.phase {
        lines.push(node(
            "mobile.public_doc.title",
            AccessibilityRole::Heading,
            title.clone(),
            Vec::new(),
        ));
        let first = viewer.outline_page * OUTLINE_PAGE;
        let window = viewer
            .outline
            .iter()
            .enumerate()
            .skip(first)
            .take(OUTLINE_PAGE);
        if first > 0 {
            lines.push(node(
                "mobile.public_doc.previous_section",
                AccessibilityRole::Button,
                Key::MobileCollabReaderPreviousSection.t(locale).to_string(),
                Vec::new(),
            ));
        }
        for (idx, line) in window {
            let role = if line.heading {
                AccessibilityRole::Heading
            } else {
                AccessibilityRole::Region
            };
            lines.push(node(
                &format!("mobile.public_doc.line.{idx}"),
                role,
                line.text.clone(),
                Vec::new(),
            ));
        }
    }
    if (viewer.outline_page + 1) * OUTLINE_PAGE < viewer.outline.len() {
        lines.push(node(
            "mobile.public_doc.next_section",
            AccessibilityRole::Button,
            Key::MobileCollabReaderNextSection.t(locale).to_string(),
            Vec::new(),
        ));
    }
    let content_children = lines.iter().map(|n| n.id.clone()).collect();
    let nodes = [
        node(
            root,
            AccessibilityRole::Application,
            "AFFiNE".to_string(),
            vec![BACK_ID.to_string(), content_id.to_string()],
        ),
        node(
            BACK_ID,
            AccessibilityRole::Button,
            Key::MobileShellBackLabel.t(locale).to_string(),
            Vec::new(),
        ),
        node(content_id, role, name, content_children),
    ];
    AccessibilityTree {
        root_id: root.to_string(),
        nodes: nodes
            .into_iter()
            .chain(lines)
            .map(|n| (n.id.clone(), n))
            .collect(),
    }
}

impl MobileShellView {
    /// The reader replaces the shell while a published document is open.
    pub(super) fn render_public_doc_screen(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ui::AnyElement {
        let Some(viewer) = &self.public_view else {
            return div().into_any_element();
        };
        let locale = self.state.locale();
        let dir = locale_format::direction(locale);
        let theme = self.state.resolved_theme();
        let palette = super::palette_for(theme);
        if let Some(editor) = &viewer.editor {
            let theme = match theme {
                ui_tokens::ThemeMode::Light => playground::PlaygroundTheme::Light,
                ui_tokens::ThemeMode::Dark => playground::PlaygroundTheme::Dark,
            };
            editor.update(cx, |pv, cx| {
                pv.set_theme(theme, cx);
                pv.set_locale(locale, cx);
            });
        }
        let insets = self
            .insets_override
            .clone()
            .unwrap_or_else(|| window.insets());
        let safe = SafeArea::resolve_logical(&insets, dir, SafeAreaEdges::all());
        let viewport = window.viewport_size();
        self.published_a11y_tree = reader_a11y_tree(
            viewer,
            locale,
            viewport.width.into(),
            viewport.height.into(),
        );
        self.a11y_bounds.borrow_mut().clear();
        let a11y_bounds = self.a11y_bounds.clone();
        let screen = render_public_doc(viewer, &safe, palette, dir, locale, &a11y_bounds, cx);
        let view = cx.entity();
        screen
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, (), _, cx| {
                        let measured = a11y_bounds.borrow();
                        let _ = view.update(cx, |this, _| {
                            apply_measured_bounds(&mut this.published_a11y_tree, &measured);
                            if let Ok(mut sink) = this.a11y_sink.lock() {
                                sink.publish_tree(&this.published_a11y_tree);
                            }
                        });
                    },
                )
                .absolute()
                .w(px(0.0))
                .h(px(0.0)),
            )
            .into_any_element()
    }
}
