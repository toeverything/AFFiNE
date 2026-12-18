use affine_store::directory::DocMode;
use ui::{
    AnyElement, App, Context, Div, ElementId, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, SharedString, SnapshotId, Stateful, StatefulInteractiveElement, Styled, Window,
    div, px, svg,
};
use ui_tokens::{ThemeMode, icons};

use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::{DesktopDocMeta, DesktopDocStore},
    motion::anchored_overlay::TriggerBounds,
    workbench::{
        DesktopShellView,
        page_header::doc_icon::{DocFallbackIcon, doc_icon_or_palette},
    },
};

#[derive(Clone, Debug)]
pub(crate) struct TemplatePopup {
    pub(crate) focus: FocusHandle,
    pub(crate) bounds: TriggerBounds,
}

pub(crate) fn template_doc_icon(
    store: &DesktopDocStore,
    doc: &DesktopDocMeta,
    today: &str,
    palette: DesktopPalette,
) -> AnyElement {
    let fallback = DocFallbackIcon::from_doc(doc, today).icon_svg();
    doc_icon_or_palette(
        store.doc_icon(&doc.id).as_ref(),
        fallback,
        16.0,
        16.0,
        palette,
    )
}

pub(crate) const HOW_TO_USE_TEMPLATE_URL: &str = "https://affine.pro/blog/how-to-use-template";

#[allow(clippy::too_many_arguments)]
pub(crate) fn template_empty_row(
    id: ElementId,
    snapshot: SnapshotId,
    link_id: ElementId,
    link_snapshot: SnapshotId,
    parent_snapshot: Option<SnapshotId>,
    label: SharedString,
    (theme, palette): (ThemeMode, DesktopPalette),
    on_open_url: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let tokens = crate::theme_tokens_for(theme);
    let icon_primary = crate::theme_color(tokens, "--affine-v2-icon-primary", tokens.icon);
    div()
        .id(id)
        .snapshot(snapshot.clone(), parent_snapshot)
        .snapshot_text(label.clone())
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .p(px(4.0))
        .flex_shrink(0.0)
        .line_height(px(20.0))
        .child(
            svg()
                .data(icons::INFORMATION.svg.as_bytes())
                .size(px(20.0))
                .flex_shrink(0.0)
                .text_color(icon_primary),
        )
        .child(
            div()
                .min_w_0()
                .text_size(px(14.0))
                .line_height(px(20.0))
                .text_color(palette.text_secondary)
                .child(label),
        )
        .child(div().flex_1().w(px(0.0)))
        .child(
            div()
                .id(link_id)
                .snapshot(link_snapshot, Some(snapshot))
                .size(px(24.0))
                .flex_shrink(0.0)
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .cursor_pointer()
                .hover(move |s| s.bg(palette.hover_overlay))
                .on_click(move |_, window, app| on_open_url(window, app))
                .child(
                    svg()
                        .data(icons::DUAL_LINK.svg.as_bytes())
                        .size(px(20.0))
                        .text_color(icon_primary),
                ),
        )
}

pub(crate) fn template_row(
    id: ElementId,
    snapshot: SnapshotId,
    title: SharedString,
    palette: DesktopPalette,
    icon: Option<AnyElement>,
) -> Stateful<Div> {
    div()
        .id(id)
        .snapshot(snapshot, None)
        .snapshot_text(title.clone())
        .min_h(px(28.0))
        .py(px(4.0))
        .flex_shrink(0.0)
        .px(px(8.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .rounded(px(6.0))
        .cursor_pointer()
        .text_size(px(13.0))
        .text_color(palette.text_primary)
        .hover(move |s| s.bg(palette.hover_overlay))
        .child(icon.unwrap_or_else(|| {
            svg()
                .data(icons::TEMPLATE.svg.as_bytes())
                .size(px(16.0))
                .flex_shrink(0.0)
                .text_color(palette.text_secondary)
                .into_any_element()
        }))
        .child(div().min_w_0().child(title))
}

pub(crate) fn create_template(shell: &mut DesktopShellView, cx: &mut Context<DesktopShellView>) {
    if shell.is_workspace_readonly() {
        return;
    }
    shell.sync_editors(cx);
    let Ok(client) = blocksuite_playground_doc::try_random_client_id() else {
        return;
    };
    let now = shell.state.next_timestamp_ms();
    let id = shell.state.store.create_linked_doc(
        String::new(),
        DocMode::Page,
        now,
        &format!("template-{client:x}"),
    );
    if !id.is_empty() && shell.state.store.set_doc_is_template(&id, true) {
        shell.state.open_doc_in_active_pane(&id);
    } else if !id.is_empty() {
        shell.state.trash_doc(&id);
    }
    shell.flush_persistence();
    cx.notify();
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use anyhow::{Context as _, Result};
    use ui::{
        AppContext as _, Application, Bounds, HeadlessPlatform, Modifiers, MouseButton,
        MouseDownEvent, MouseUpEvent, PlatformInput, Render, WindowBounds, WindowOptions, point,
        size,
    };
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::palette_for;

    struct EmptyRowFixture {
        clicks: Rc<Cell<usize>>,
    }

    impl Render for EmptyRowFixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let clicks = self.clicks.clone();
            div().size_full().p(px(12.0)).child(template_empty_row(
                "test-template-empty".into(),
                ui::snap_id!("desktop.sidebar.template.empty"),
                "test-template-empty-link".into(),
                ui::snap_id!("desktop.sidebar.template.empty.link"),
                None,
                "No template".into(),
                (ThemeMode::Light, palette_for(ThemeMode::Light)),
                move |_, _| clicks.set(clicks.get() + 1),
            ))
        }
    }

    #[test]
    fn template_empty_row_triggers_link_callback_only_on_external_link_button() -> Result<()> {
        let platform = HeadlessPlatform::new(320, 120, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            playground::register_bundled_fonts(cx).expect("register bundled fonts");
        });
        let clicks = Rc::new(Cell::new(0));
        let _window = app.update(|cx| {
            let clicks = clicks.clone();
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(320.0), px(120.0)),
                    ))),
                    ..WindowOptions::default()
                },
                move |_, cx| cx.new(|_| EmptyRowFixture { clicks }),
            )
        })?;
        let headless = platform
            .windows()
            .first()
            .context("empty row fixture")?
            .clone();
        headless.request_frame();

        for (idx, pos) in [point(px(80.0), px(28.0)), point(px(292.0), px(28.0))]
            .into_iter()
            .enumerate()
        {
            headless.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
            headless.request_frame();
            headless.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
            headless.request_frame();
            assert_eq!(clicks.get(), idx);
        }
        Ok(())
    }
}
