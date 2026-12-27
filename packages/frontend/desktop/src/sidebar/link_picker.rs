//! Unified `0.27.5` `SelectorLayout` modal for folder `Add docs`, `Add tags`, and
//! `Add collections`. Keeps a draft selection with live search filtering, `Selected` count,
//! `Clear selected`, `Cancel`, and `Confirm`, and reconciles folder links only on confirm.

use std::{collections::BTreeSet, rc::Rc};

use affine_client::organize::LinkKind;
use affine_i18n::Key;
use ui::{
    App, AppContext as _, Context, Entity, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Render, RenderOnce, StatefulInteractiveElement,
    Styled, Window, div, prelude::FluentBuilder as _, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::{ThemeMode, icons};

use super::Popup;
use crate::{
    COLLECTION_ICON_SVG, DesktopFlexExt as _, DesktopPalette,
    confirm_modal::{ConfirmAction, float_confirm},
    doc_store::{DesktopDocStore, ExplorerIconData},
    theme_shadow,
    widgets::{
        single_line_ime,
        single_line_input::{LineStyle, SingleLineCore, SingleLineHost, SingleLineInput},
    },
    workbench::{
        DesktopShellView,
        page_header::doc_icon::{DocFallbackIcon, doc_icon_or_svg},
    },
};

const MAX_WIDTH: f32 = 976.0;
const HEADER_HEIGHT: f32 = 64.0;
const SUBHEADER_HEIGHT: f32 = 36.0;
const FOOTER_HEIGHT: f32 = 64.0;
const ROW_HEIGHT: f32 = 42.0;

#[derive(Clone, Debug)]
pub(crate) struct LinkPicker {
    folder: String,
    workspace: String,
    kind: LinkKind,
    selected: BTreeSet<String>,
    search: Entity<LinkPickerSearch>,
    return_focus: Option<FocusHandle>,
    scroll_y: f32,
}

impl LinkPicker {
    pub(crate) fn open(
        folder: &str,
        kind: LinkKind,
        shell: &DesktopShellView,
        window: &mut Window,
        cx: &mut Context<DesktopShellView>,
    ) -> Self {
        let workspace = shell.state.store.active_workspace().id.clone();
        let selected = shell.state.store.folder_link_targets(folder, kind);
        let focus = cx.focus_handle();
        let return_focus = window.focused(cx);
        window.focus(&focus, cx);
        window.request_virtual_keyboard();
        let locale = shell.state.locale();
        let palette = crate::palette_for(shell.state.theme);
        let shell_entity = cx.entity();
        let search = cx.new(|_| {
            LinkPickerSearch::new(
                focus,
                palette,
                search_placeholder(kind, locale),
                shell_entity,
            )
        });
        Self {
            folder: folder.to_owned(),
            workspace,
            kind,
            selected,
            search,
            return_focus,
            scroll_y: 0.0,
        }
    }
}

struct LinkPickerSearch {
    field: SingleLineInput,
    focus: FocusHandle,
    palette: DesktopPalette,
}

impl LinkPickerSearch {
    fn new(
        focus: FocusHandle,
        palette: DesktopPalette,
        placeholder: &'static str,
        shell: Entity<DesktopShellView>,
    ) -> Self {
        let mut field = SingleLineInput::new(String::new(), placeholder);
        field.size = px(20.0);
        field.consume_commands = true;
        field.on_change = Some(Rc::new(move |_, app| {
            shell.update(app, |this, cx| {
                if let Some(Popup::LinkPicker(picker)) = &mut this.state.sidebar.popup {
                    picker.scroll_y = 0.0;
                }
                cx.notify();
            });
        }));
        Self {
            field,
            focus,
            palette,
        }
    }

    fn text(&self) -> &str {
        self.field.core.buffer.text()
    }
}

impl Render for LinkPickerSearch {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let field = div()
            .id("sidebar-link-picker-search")
            .snapshot(
                ui::snap_id!("desktop.sidebar.link_picker.search"),
                Some(ui::snap_id!("desktop.sidebar.link_picker")),
            )
            .snapshot_focused(self.focus.is_focused(window))
            .snapshot_text(self.text().to_owned())
            .relative()
            .w_full()
            .h(px(32.0))
            .overflow_hidden();
        self.field.present(
            self.palette,
            &self.focus,
            cx,
            |line| {
                field.child(
                    div()
                        .absolute()
                        .top(px(4.0))
                        .bottom(px(4.0))
                        .left(px(0.0))
                        .right(px(0.0))
                        .child(line.size_full()),
                )
            },
            |host| &mut host.field,
            true,
        )
    }
}

impl SingleLineHost for LinkPickerSearch {
    fn input(&self) -> &SingleLineCore {
        &self.field.core
    }
    fn input_mut(&mut self) -> &mut SingleLineCore {
        &mut self.field.core
    }
    fn line_style(&self) -> LineStyle {
        self.field.style()
    }
    fn ime_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut SingleLineCore),
    ) {
        edit(self.input_mut());
        self.field.changed(&self.focus, window, cx);
        cx.notify();
    }
}
single_line_ime!(LinkPickerSearch);

fn search_placeholder(kind: LinkKind, locale: Locale) -> &'static str {
    match kind {
        LinkKind::Doc => Key::ShellWorkbenchSearchDocPlaceholder.t(locale),
        LinkKind::Collection => Key::DesktopSidebarSearchCollectionsPlaceholder.t(locale),
        LinkKind::Tag => Key::DesktopSidebarSearchTagsPlaceholder.t(locale),
    }
}

fn picker_is_live(picker: &LinkPicker, store: &DesktopDocStore, readonly: bool) -> bool {
    !readonly
        && store.active_workspace().id == picker.workspace
        && store
            .folder_rows
            .iter()
            .any(|row| row.folder_type == "folder" && row.id == picker.folder)
}

fn dismiss_picker(
    shell: &mut DesktopShellView,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) {
    let return_focus = match &shell.state.sidebar.popup {
        Some(Popup::LinkPicker(picker)) => picker.return_focus.clone(),
        _ => return,
    };
    shell.state.sidebar.dismiss_popups();
    window.focus(return_focus.as_ref().unwrap_or(&shell.focus_handle), cx);
    cx.notify();
}

/// Synchronously close an open link picker when a higher-priority shell modal opens or when its
/// workspace/folder/writable precondition no longer holds. Never steals focus from a newly opened
/// higher-priority modal and never calls `cx.notify()` during render.
pub(crate) fn reconcile_link_picker(
    shell: &mut DesktopShellView,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) {
    let Some(Popup::LinkPicker(picker)) = &shell.state.sidebar.popup else {
        return;
    };
    let higher_modal = shell.cloud.dialog.is_some()
        || crate::cloud::has_collab_modal(shell)
        || shell.state.quick_search.open
        || shell.state.modal.is_some()
        || shell.has_collection_overlay()
        || shell.state.peek_view.is_open();
    if higher_modal {
        shell.state.sidebar.dismiss_popups();
        return;
    }
    if !picker_is_live(picker, &shell.state.store, shell.is_workspace_readonly()) {
        let restore = picker.search.read(cx).focus.is_focused(window);
        let same_ws = picker.workspace == shell.state.store.active_workspace().id;
        let return_focus = picker.return_focus.clone();
        shell.state.sidebar.dismiss_popups();
        if restore {
            let target = if same_ws {
                return_focus.as_ref().unwrap_or(&shell.focus_handle)
            } else {
                &shell.focus_handle
            };
            window.focus(target, cx);
        }
    }
}

fn confirm_picker(
    shell: &mut DesktopShellView,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) {
    let Some(Popup::LinkPicker(picker)) = shell.state.sidebar.popup.clone() else {
        return;
    };
    if picker_is_live(&picker, &shell.state.store, shell.is_workspace_readonly())
        && shell
            .state
            .store
            .sync_folder_links(&picker.folder, picker.kind, &picker.selected)
    {
        shell.state.sidebar.expanded_folders.insert(picker.folder);
        shell.flush_persistence();
    }
    dismiss_picker(shell, window, cx);
}

pub(super) fn capture_link_picker_key(
    shell: &mut DesktopShellView,
    _: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) -> bool {
    reconcile_link_picker(shell, window, cx);
    let Some(Popup::LinkPicker(picker)) = &shell.state.sidebar.popup else {
        return false;
    };
    let focus = picker.search.read(cx).focus.clone();
    if !focus.is_focused(window) {
        window.focus(&focus, cx);
    }
    true
}

enum Mark {
    Doc(Option<ExplorerIconData>, &'static [u8]),
    Icon(&'static [u8]),
    Dot(u32),
}

struct PickerItem {
    id: String,
    name: String,
    mark: Mark,
}

fn filtered_items(
    kind: LinkKind,
    query: &str,
    store: &DesktopDocStore,
    today: &str,
    theme: ThemeMode,
) -> Vec<PickerItem> {
    let query = query.trim().to_lowercase();
    let matches = |name: &str| query.is_empty() || name.to_lowercase().contains(&query);
    let views = store.views();
    match kind {
        LinkKind::Doc => views
            .explorer
            .iter()
            .filter_map(|id| store.get_doc(id).map(|entry| &entry.meta))
            .filter(|meta| matches(&meta.title))
            .map(|meta| {
                let fallback = DocFallbackIcon::from_doc(meta, today).icon_svg();
                PickerItem {
                    id: meta.id.clone(),
                    name: meta.title.clone(),
                    mark: Mark::Doc(store.doc_icon(&meta.id), fallback),
                }
            })
            .collect(),
        LinkKind::Collection => store
            .collections
            .iter()
            .filter(|c| matches(&c.name))
            .map(|c| PickerItem {
                id: c.id.clone(),
                name: c.name.clone(),
                mark: Mark::Icon(COLLECTION_ICON_SVG),
            })
            .collect(),
        LinkKind::Tag => {
            let tokens = crate::theme_tokens_for(theme);
            views
                .tags
                .iter()
                .filter(|tag| matches(&tag.definition.name))
                .map(|tag| PickerItem {
                    id: tag.definition.id.clone(),
                    name: tag.definition.name.clone(),
                    mark: Mark::Dot(tag.color(tokens)),
                })
                .collect()
        }
    }
}

pub(crate) fn render_link_picker(
    shell: &DesktopShellView,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> Option<impl IntoElement + use<>> {
    let Some(Popup::LinkPicker(picker)) = &shell.state.sidebar.popup else {
        return None;
    };
    let locale = shell.state.locale();
    let theme = shell.state.theme;
    let query = picker.search.read(cx).text().to_owned();
    let items = filtered_items(
        picker.kind,
        &query,
        &shell.state.store,
        &shell.state.today_date,
        theme,
    );
    Some(ui::ViewElement::new(LinkPickerView {
        shell: cx.entity(),
        picker: picker.clone(),
        items,
        locale,
        theme,
        palette,
    }))
}

struct LinkPickerView {
    shell: Entity<DesktopShellView>,
    picker: LinkPicker,
    items: Vec<PickerItem>,
    locale: Locale,
    theme: ThemeMode,
    palette: DesktopPalette,
}

impl RenderOnce for LinkPickerView {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let placeholder = search_placeholder(self.picker.kind, self.locale);
        self.picker.search.update(app, |search, _| {
            search.palette = self.palette;
            search.field.placeholder = placeholder;
        });

        let viewport = window.viewport_size();
        let vw: f32 = viewport.width.into();
        let vh: f32 = viewport.height.into();
        let card_w = (vw - 32.0).clamp(280.0, MAX_WIDTH);
        let card_h = (vh * 0.8).clamp(280.0, (vh - 32.0).max(280.0));
        let subheader_h = if self.picker.kind == LinkKind::Doc {
            SUBHEADER_HEIGHT
        } else {
            0.0
        };
        let list_h = (card_h - 2.0 - HEADER_HEIGHT - FOOTER_HEIGHT - subheader_h).max(0.0);
        let content_h = self.items.len() as f32 * ROW_HEIGHT;
        let max_scroll = (content_h - list_h).max(0.0);
        let scroll_y = self.picker.scroll_y.clamp(0.0, max_scroll);

        let palette = self.palette;
        let dismiss: ConfirmAction = {
            let shell = self.shell.clone();
            Rc::new(move |window, app| {
                shell.update(app, |this, cx| dismiss_picker(this, window, cx));
            })
        };
        let header = div()
            .h(px(HEADER_HEIGHT))
            .flex_shrink(0.0)
            .px(px(24.0))
            .flex()
            .items_center()
            .border_b_1()
            .border_color(palette.border)
            .child(self.picker.search.clone());

        let subheader = (self.picker.kind == LinkKind::Doc).then(|| {
            div()
                .h(px(SUBHEADER_HEIGHT))
                .flex_shrink(0.0)
                .px(px(24.0))
                .flex()
                .items_center()
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text_secondary)
                .child(Key::DesktopSidebarSelectorAddIncludeDoc.t(self.locale))
        });

        let list = if self.items.is_empty() {
            let empty_text = match self.picker.kind {
                LinkKind::Doc => Key::ShellWorkbenchEmptyValue.t(self.locale),
                LinkKind::Collection => Key::ShellWorkbenchNoCollections.t(self.locale),
                LinkKind::Tag => Key::ShellWorkbenchNoTags.t(self.locale),
            };
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(14.0))
                .text_color(palette.text_muted)
                .child(empty_text)
                .into_any_element()
        } else {
            let mut rows = div().relative().top(px(-scroll_y)).flex().flex_col();
            for (row, item) in self.items.into_iter().enumerate() {
                let checked = self.picker.selected.contains(&item.id);
                let display = if item.name.is_empty() {
                    Key::ShellWorkbenchUntitled.t(self.locale).to_owned()
                } else {
                    item.name
                };
                let checkbox_icon = if checked {
                    icons::CHECKBOX_CHECKED_SOLID.svg.as_bytes()
                } else {
                    icons::CHECKBOX_UNCHECKED.svg.as_bytes()
                };
                let checkbox_color = if checked {
                    palette.accent
                } else {
                    palette.text_secondary
                };
                let mark = match item.mark {
                    Mark::Doc(custom, fallback) => doc_icon_or_svg(
                        custom.as_ref(),
                        fallback,
                        20.0,
                        16.0,
                        palette.text_secondary,
                        self.theme,
                    ),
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
                let target_id = item.id;
                rows = rows.child(
                    div()
                        .id(("sidebar-link-picker-item", row))
                        .snapshot(
                            ui::snap_id!("desktop.sidebar.link_picker.item.{row}"),
                            Some(ui::snap_id!("desktop.sidebar.link_picker")),
                        )
                        .snapshot_text(display.clone())
                        .flex()
                        .flex_shrink(0.0)
                        .items_center()
                        .gap(px(12.0))
                        .h(px(ROW_HEIGHT))
                        .px(px(24.0))
                        .text_size(px(14.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(palette.hover_color))
                        .on_click(move |_, _, app| {
                            shell.update(app, |this, cx| {
                                if let Some(Popup::LinkPicker(picker)) =
                                    &mut this.state.sidebar.popup
                                    && !picker.selected.remove(&target_id)
                                {
                                    picker.selected.insert(target_id.clone());
                                }
                                cx.stop_propagation();
                                cx.notify();
                            });
                        })
                        .child(
                            svg()
                                .data(checkbox_icon)
                                .size(px(20.0))
                                .flex_shrink(0.0)
                                .text_color(checkbox_color),
                        )
                        .child(div().flex_shrink(0.0).child(mark))
                        .child(div().flex_1().min_w_0().truncate().child(display)),
                );
            }
            let scroll_shell = self.shell.clone();
            div()
                .id("sidebar-link-picker-rows")
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .when(max_scroll > 0.0, |el| {
                    el.snapshot_scroll_range(
                        ui::point(px(0.0), px(scroll_y)),
                        ui::point(px(0.0), px(max_scroll)),
                    )
                })
                .on_scroll(move |event, _, app| {
                    let dy: f32 = event.delta.pixel_delta(px(ROW_HEIGHT)).y.into();
                    scroll_shell.update(app, |this, cx| {
                        if let Some(Popup::LinkPicker(picker)) = &mut this.state.sidebar.popup {
                            picker.scroll_y = (picker.scroll_y - dy).clamp(0.0, max_scroll);
                            cx.stop_propagation();
                            cx.notify();
                        }
                    });
                })
                .child(rows)
                .into_any_element()
        };

        let clear_shell = self.shell.clone();
        let cancel_shell = self.shell.clone();
        let confirm_shell = self.shell.clone();
        let selected_count = self.picker.selected.len().to_string();
        let clear_label = Key::DesktopSidebarSelectorClearSelected.t(self.locale);
        let cancel_label = Key::ShellWorkbenchCancel.t(self.locale);
        let confirm_label = Key::ShellWorkbenchConfirm.t(self.locale);
        let footer = div()
            .h(px(FOOTER_HEIGHT))
            .flex_shrink(0.0)
            .px(px(24.0))
            .border_t_1()
            .border_color(palette.border)
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(18.0))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .child(Key::ShellWorkbenchSelected.t(self.locale))
                            .child(
                                div()
                                    .id("sidebar-link-picker-count")
                                    .snapshot(
                                        ui::snap_id!("desktop.sidebar.link_picker.count"),
                                        Some(ui::snap_id!("desktop.sidebar.link_picker")),
                                    )
                                    .snapshot_text(selected_count.clone())
                                    .text_color(palette.accent)
                                    .child(selected_count),
                            ),
                    )
                    .child(
                        div()
                            .id("sidebar-link-picker-clear")
                            .snapshot(
                                ui::snap_id!("desktop.sidebar.link_picker.clear"),
                                Some(ui::snap_id!("desktop.sidebar.link_picker")),
                            )
                            .snapshot_text(clear_label)
                            .h(px(28.0))
                            .px(px(14.0))
                            .rounded(px(8.0))
                            .flex()
                            .items_center()
                            .text_color(palette.text_secondary)
                            .cursor_pointer()
                            .hover(move |s| s.bg(palette.hover_color))
                            .on_click(move |_, _, app| {
                                clear_shell.update(app, |this, cx| {
                                    if let Some(Popup::LinkPicker(picker)) =
                                        &mut this.state.sidebar.popup
                                    {
                                        picker.selected.clear();
                                    }
                                    cx.stop_propagation();
                                    cx.notify();
                                });
                            })
                            .child(clear_label),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(16.0))
                    .child(
                        div()
                            .id("sidebar-link-picker-cancel")
                            .snapshot(
                                ui::snap_id!("desktop.sidebar.link_picker.cancel"),
                                Some(ui::snap_id!("desktop.sidebar.link_picker")),
                            )
                            .snapshot_text(cancel_label)
                            .h(px(32.0))
                            .px(px(18.0))
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(palette.border)
                            .bg(palette.bg_elevated)
                            .flex()
                            .items_center()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_primary)
                            .cursor_pointer()
                            .hover(move |s| s.bg(palette.hover_color))
                            .on_click(move |_, window, app| {
                                cancel_shell.update(app, |this, cx| {
                                    dismiss_picker(this, window, cx);
                                });
                            })
                            .child(cancel_label),
                    )
                    .child(
                        div()
                            .id("sidebar-link-picker-confirm")
                            .snapshot(
                                ui::snap_id!("desktop.sidebar.link_picker.confirm"),
                                Some(ui::snap_id!("desktop.sidebar.link_picker")),
                            )
                            .snapshot_text(confirm_label)
                            .h(px(32.0))
                            .px(px(18.0))
                            .rounded(px(8.0))
                            .bg(palette.accent)
                            .flex()
                            .items_center()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(ui::rgb(0xffffff))
                            .cursor_pointer()
                            .on_click(move |_, window, app| {
                                confirm_shell.update(app, |this, cx| {
                                    confirm_picker(this, window, cx);
                                });
                            })
                            .child(confirm_label),
                    ),
            );

        let card = div()
            .id("sidebar-link-picker-card")
            .snapshot(
                ui::snap_id!("desktop.sidebar.link_picker"),
                Some(ui::snap_id!("desktop.shell.root")),
            )
            .w(px(card_w))
            .h(px(card_h))
            .rounded(px(12.0))
            .bg(palette.bg_canvas)
            .border_1()
            .border_color(palette.border)
            .shadow(theme_shadow(self.theme, "--affine-popover-shadow"))
            .overflow_hidden()
            .flex()
            .flex_col()
            .occlude()
            .child(header)
            .children(subheader)
            .child(list)
            .child(footer);

        float_confirm(
            div().id("sidebar-link-picker-layer"),
            "sidebar-link-picker-backdrop",
            card,
            (palette, viewport),
            (&dismiss, false),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use affine_store::directory::DocMode;
    use ui::{
        AnyWindowHandle, Application, Bounds, HeadlessPlatform, Keystroke, WindowBounds,
        WindowOptions, point, size,
    };
    use ui_tokens::ThemeMode;

    use crate::{DesktopAppState, register_desktop_fonts};

    #[test]
    fn link_picker_modal_fits_viewport_and_long_list_passes_frame_audit() {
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
                        let mut state =
                            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-07");
                        for i in 0..20 {
                            let now = state.next_timestamp_ms();
                            state.store.create_doc(
                                format!("Picker Doc {i:02}"),
                                DocMode::Page,
                                None,
                                now,
                            );
                        }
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
                .update(cx, |view, window, cx| {
                    let mut picker = LinkPicker::open("f-eng", LinkKind::Doc, view, window, cx);
                    let explorer = view.state.store.views().explorer.clone();
                    assert!(explorer.len() >= 20);
                    picker.selected.insert(explorer[0].clone());
                    picker.selected.insert(explorer[19].clone());
                    view.state.sidebar.popup = Some(Popup::LinkPicker(picker));
                    cx.notify();
                })
                .unwrap();
        });
        headless.request_frame();
        let snap = app.update(|cx| {
            window
                .update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap()
        });
        let bounds = snap.elements["desktop.sidebar.link_picker"].bounds;
        assert!(
            bounds.x >= 0.0
                && bounds.y >= 0.0
                && bounds.x + bounds.width <= 1024.0
                && bounds.y + bounds.height <= 520.0,
            "link_picker modal overflowed viewport: {bounds:?}"
        );
        let violations = ui::audit_frame_snapshot(&snap);
        assert!(
            violations.is_empty(),
            "long-list link picker audit violations: {violations:?}"
        );
    }

    #[test]
    fn link_picker_stays_mounted_below_700px_and_yields_to_quick_search() {
        let platform = HeadlessPlatform::new(600, 520, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            register_desktop_fonts(cx).expect("fonts");
        });
        let window = app.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(600.0), px(520.0)),
                    ))),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut state =
                            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-07");
                        state.sidebar.open = false;
                        DesktopShellView::new(state, cx)
                    })
                },
            )
            .expect("open desktop shell")
        });
        let headless = platform.windows().pop().expect("headless window");
        headless.request_frame();

        // Even with viewport < 700 px and sidebar hidden, LinkPicker mounts at root and Escape closes it.
        app.update(|cx| {
            window
                .update(cx, |view, window, cx| {
                    let picker = LinkPicker::open("f-eng", LinkKind::Doc, view, window, cx);
                    view.state.sidebar.popup = Some(Popup::LinkPicker(picker));
                    cx.notify();
                })
                .unwrap();
        });
        headless.request_frame();
        app.update(|cx| {
            window
                .update(cx, |view, window, _| {
                    assert!(
                        window
                            .frame_snapshot()
                            .elements
                            .contains_key("desktop.sidebar.link_picker"),
                        "link picker must render at workbench root when sidebar is hidden"
                    );
                    assert!(view.has_open_shell_overlay());
                })
                .unwrap();
            AnyWindowHandle::from(window)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(Keystroke::parse("escape").unwrap(), cx);
                })
                .unwrap();
        });
        headless.request_frame();
        app.update(|cx| {
            window
                .update(cx, |view, window, cx| {
                    assert!(!view.state.sidebar.has_link_picker_modal());
                    // Re-open and verify QuickSearch synchronously dismisses LinkPicker.
                    let picker = LinkPicker::open("f-eng", LinkKind::Tag, view, window, cx);
                    view.state.sidebar.popup = Some(Popup::LinkPicker(picker));
                    view.state.quick_search.open = true;
                    cx.notify();
                })
                .unwrap();
        });
        headless.request_frame();
        app.update(|cx| {
            window
                .update(cx, |view, _, _| {
                    assert!(
                        !view.state.sidebar.has_link_picker_modal(),
                        "QuickSearch must synchronously dismiss LinkPicker"
                    );
                })
                .unwrap();
        });
    }
}
