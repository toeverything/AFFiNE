//! `Add tags` and `Add collections` of a folder: the tags or collections of the workspace with
//! a check on each one that the folder links. A click links the target or removes the link,
//! like a change of the `0.27.5` tag and collection selectors.

use std::collections::BTreeSet;

use affine_client::organize::LinkKind;
use affine_i18n::Key;
use ui::{
    App, Context, Entity, InteractiveElement, IntoElement, ParentElement, Pixels, Point,
    RenderOnce, Stateful, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder as _, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::icons;

use super::{Popup, SidebarState, controls::popup_panel};
use crate::{
    COLLECTION_ICON_SVG, DesktopFlexExt as _, DesktopPalette, doc_store::DesktopDocStore,
    motion::anchored_overlay::AnchoredOverlay, workbench::DesktopShellView,
};

const ROW_HEIGHT: f32 = 30.0;
const MAX_ROWS: usize = 10;

#[derive(Clone, Debug)]
pub(crate) struct LinkPicker {
    folder: String,
    kind: LinkKind,
    position: Point<Pixels>,
    scroll_y: f32,
}

impl LinkPicker {
    pub(crate) fn new(folder: String, kind: LinkKind, position: Point<Pixels>) -> Self {
        Self {
            folder,
            kind,
            position,
            scroll_y: 0.0,
        }
    }
}

enum Mark {
    Icon(&'static [u8]),
    Dot(u32),
}

pub(super) fn link_picker(
    sidebar: &SidebarState,
    store: &DesktopDocStore,
    locale: Locale,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> Option<impl IntoElement + use<>> {
    let Some(Popup::LinkPicker(picker)) = &sidebar.popup else {
        return None;
    };
    let views = store.views();
    let linked = store.folder_link_targets(&picker.folder, picker.kind);
    let theme = crate::theme_tokens_for(if palette.bg_canvas.l < 0.5 {
        ui_tokens::ThemeMode::Dark
    } else {
        ui_tokens::ThemeMode::Light
    });
    let targets: Vec<(String, String, Mark)> = match picker.kind {
        LinkKind::Collection => store
            .collections
            .iter()
            .map(|c| {
                (
                    c.id.clone(),
                    c.name.clone(),
                    Mark::Icon(COLLECTION_ICON_SVG),
                )
            })
            .collect(),
        LinkKind::Tag | LinkKind::Doc => views
            .tags
            .iter()
            .map(|tag| {
                (
                    tag.definition.id.clone(),
                    tag.definition.name.clone(),
                    Mark::Dot(tag.color(theme)),
                )
            })
            .collect(),
    };
    let count = targets.len().max(1);
    let max_scroll = (count.saturating_sub(MAX_ROWS)) as f32 * ROW_HEIGHT;
    let scroll = picker.scroll_y.clamp(0.0, max_scroll);
    let title = match picker.kind {
        LinkKind::Collection => "Add collections",
        _ => "Add tags",
    };
    let panel = popup_panel("desktop.sidebar.link_picker", 240.0, palette, None, cx)
        .text_color(palette.text_primary)
        .child(
            div()
                .px(px(6.0))
                .py(px(2.0))
                .text_size(px(14.0))
                .font_weight(ui::FontWeight::MEDIUM)
                .line_height(px(22.0))
                .child(crate::locale_format::tree_menu_label(locale, title)),
        )
        .child(div().h(px(1.0)).my(px(4.0)).bg(palette.border));
    let rows_box = div()
        .id("desktop.sidebar.link_picker.rows")
        .h(px(count.min(MAX_ROWS) as f32 * ROW_HEIGHT))
        .overflow_hidden()
        .on_scroll(cx.listener(move |this, event: &ui::ScrollEvent, _, cx| {
            let dy: f32 = event.delta.pixel_delta(px(ROW_HEIGHT)).y.into();
            if let Some(Popup::LinkPicker(picker)) = &mut this.state.sidebar.popup {
                picker.scroll_y = (picker.scroll_y - dy).clamp(0.0, max_scroll);
                cx.stop_propagation();
                cx.notify();
            }
        }));
    Some(ui::ViewElement::new(LinkPickerView {
        shell: cx.entity(),
        folder: picker.folder.clone(),
        kind: picker.kind,
        targets,
        linked,
        locale,
        scroll,
        palette,
        panel,
        rows_box,
        position: picker.position,
    }))
}

struct LinkPickerView {
    shell: Entity<DesktopShellView>,
    folder: String,
    kind: LinkKind,
    targets: Vec<(String, String, Mark)>,
    linked: BTreeSet<String>,
    locale: Locale,
    scroll: f32,
    palette: DesktopPalette,
    panel: Stateful<ui::Div>,
    rows_box: Stateful<ui::Div>,
    position: Point<Pixels>,
}

impl RenderOnce for LinkPickerView {
    fn render(self, _: &mut Window, app: &mut App) -> impl IntoElement {
        let readonly = self.shell.read(app).is_workspace_readonly();
        let palette = self.palette;
        let mut rows = div().relative().top(px(-self.scroll)).flex().flex_col();
        if self.targets.is_empty() {
            rows = rows.child(
                div()
                    .h(px(ROW_HEIGHT))
                    .px(px(6.0))
                    .flex()
                    .items_center()
                    .text_size(px(14.0))
                    .text_color(palette.text_muted)
                    .child(match self.kind {
                        LinkKind::Collection => Key::ShellWorkbenchNoCollections.t(self.locale),
                        _ => Key::ShellWorkbenchNoTags.t(self.locale),
                    }),
            );
        }
        for (row, (id, name, mark)) in self.targets.into_iter().enumerate() {
            let checked = self.linked.contains(&id);
            let (folder, kind) = (self.folder.clone(), self.kind);
            let mark = match mark {
                Mark::Icon(icon) => svg()
                    .data(icon)
                    .size(px(20.0))
                    .text_color(palette.text_secondary)
                    .into_any_element(),
                Mark::Dot(color) => div()
                    .size(px(20.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(div().size(px(10.0)).rounded(px(5.0)).bg(ui::rgb(color)))
                    .into_any_element(),
            };
            let shell = self.shell.clone();
            rows = rows.child(
                div()
                    .id(("desktop.sidebar.link_picker.item", row))
                    .snapshot(
                        ui::snap_id!("desktop.sidebar.link_picker.item.{row}"),
                        Some("desktop.sidebar.link_picker"),
                    )
                    .snapshot_text(name.clone())
                    .snapshot_focused(checked)
                    .flex()
                    .flex_shrink(0.0)
                    .items_center()
                    .gap(px(8.0))
                    .h(px(ROW_HEIGHT))
                    .px(px(6.0))
                    .rounded(px(4.0))
                    .text_size(px(14.0))
                    .child(div().flex_shrink(0.0).child(mark))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(if name.is_empty() {
                                Key::ShellWorkbenchUntitled.t(self.locale).into()
                            } else {
                                name
                            }),
                    )
                    .when(checked, |row| {
                        row.child(
                            svg()
                                .data(icons::DONE.svg.as_bytes())
                                .size(px(20.0))
                                .flex_shrink(0.0)
                                .text_color(palette.accent),
                        )
                    })
                    .when(readonly, |row| row.opacity(0.3))
                    .when(!readonly, |row| {
                        row.cursor_pointer()
                            .hover(move |s| s.bg(palette.hover_color))
                            .on_click(move |_, _, app| {
                                shell.update(app, |this, cx| {
                                    if !this.is_workspace_readonly()
                                        && this.state.store.toggle_folder_link(&folder, kind, &id)
                                    {
                                        this.state.sidebar.expanded_folders.insert(folder.clone());
                                        this.flush_persistence();
                                    }
                                    cx.stop_propagation();
                                    cx.notify();
                                });
                            })
                    }),
            );
        }
        let panel = self.panel.child(self.rows_box.child(rows));
        AnchoredOverlay::at_point(self.position, panel)
            .margin(px(8.0))
            .enter_key("desktop.sidebar.link_picker")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ui::{
        AppContext as _, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point,
        size,
    };
    use ui_tokens::ThemeMode;

    use crate::{DesktopAppState, register_desktop_fonts};

    #[test]
    fn link_picker_clamps_inside_bottom_viewport_edge() {
        let platform = HeadlessPlatform::new(1024, 520, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            register_desktop_fonts(cx).expect("fonts");
        });
        let window = app.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1024.0), px(520.0)),
                    ))),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-07");
                        DesktopShellView::new(state, cx)
                    })
                },
            )
            .expect("open desktop shell")
        });
        let headless = platform.windows().pop().expect("headless window");
        headless.request_frame();

        app.update(|cx| {
            window
                .update(cx, |view, _, cx| {
                    let picker = LinkPicker::new(
                        "folder-1".into(),
                        LinkKind::Tag,
                        point(px(120.0), px(495.0)),
                    );
                    view.state.sidebar.popup = Some(Popup::LinkPicker(picker));
                    cx.notify();
                })
                .unwrap();
        });
        headless.request_frame();
        let bounds = app.update(|cx| {
            window
                .update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap()
                .elements["desktop.sidebar.link_picker"]
                .bounds
        });
        assert!(
            bounds.y >= 0.0 && bounds.y + bounds.height <= 520.0,
            "link_picker overflowed viewport bottom: y={} h={}",
            bounds.y,
            bounds.height
        );
    }
}
