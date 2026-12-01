use std::rc::Rc;

use affine_i18n::Key;
use ui::{
    AnyElement, AppContext, Context, HighlightStyle, InteractiveElement, InteractiveText,
    ParentElement, Styled, StyledText, Window, div, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::icons;

const DISCORD_URL: &str = "https://affine.pro/redirect/discord";

use crate::{
    DesktopFlexExt,
    import_export::{ImportFormat, SourceFile, choose_files, show_error},
    sidebar::close_drawer,
};

use super::{
    ControlId, DesktopPalette, DesktopShellView, DocTarget, HeaderOverlay, OverlayKind, button,
    center_dialog, icon_button,
};

pub(super) struct ImportDialog {
    ticket: Rc<()>,
    busy: bool,
}

impl DesktopShellView {
    pub(crate) fn show_doc_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_workspace_readonly() {
            return;
        }
        let pane = self.state.split.active();
        let target = DocTarget {
            workspace: self.state.store.active_workspace().id.clone(),
            pane: pane.id,
            tab: pane.active_tab().id,
            doc: pane.active_route().doc_id().unwrap_or_default().to_owned(),
        };
        self.state.sidebar.dismiss_popups();
        close_drawer(&mut self.state.sidebar, window);
        self.show_header_overlay(
            HeaderOverlay {
                target,
                kind: OverlayKind::Import(ImportDialog {
                    ticket: Rc::new(()),
                    busy: false,
                }),
            },
            window,
            cx,
        );
    }
}

pub(super) fn render(
    state: &ImportDialog,
    shell: &DesktopShellView,
    (width, height): (f32, f32),
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> AnyElement {
    let language = &shell.state.display_language;
    let locale = Locale::parse(language);
    let options = import_options(language);
    let theme = shell.state.theme;
    let tokens = crate::theme_tokens_for(theme);
    let icon_color = crate::theme_color(tokens, "--affine-v2-icon-primary", tokens.text_primary);
    let notion_color = crate::theme_color(tokens, "--affine-black", tokens.text_primary);
    let link_color = crate::theme_color(tokens, "--affine-link-color", tokens.link);
    let tip_prefix = Key::ShellImportModalTip.t(locale);
    let discord_label = "Discord";
    let tip_text = format!("{tip_prefix} {discord_label}.");
    let discord_start = tip_prefix.len() + 1;
    let discord_end = discord_start + discord_label.len();
    let tip_styled = StyledText::new(tip_text.clone()).with_highlights([(
        discord_start..discord_end,
        HighlightStyle {
            color: Some(link_color),
            ..HighlightStyle::default()
        },
    )]);
    let tip_interactive = InteractiveText::new("desktop.header.import.tip.text", tip_styled)
        .on_click(vec![discord_start..discord_end], |_, _, app| {
            crate::settings_modal::open_external(DISCORD_URL, app);
            app.stop_propagation();
        });
    let card_width = (width - 32.0).clamp(0.0, 480.0);
    let mut card =
        div()
            .id("desktop.header.import")
            .snapshot(
                ui::snap_id!("desktop.header.import"),
                Some("desktop.shell.root"),
            )
            .track_focus(&shell.header_focus)
            .w(px(card_width))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .px(px(24.0))
            .py(px(20.0))
            .rounded(px(12.0))
            .bg(palette.bg_elevated)
            .shadow(crate::theme_shadow(
                shell.state.theme,
                "--affine-popover-shadow",
            ))
            .text_color(palette.text_primary)
            .occlude()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(18.0))
                    .font_weight(ui::FontWeight::SEMIBOLD)
                    .child(Key::ShellImportTitle.t(locale))
                    .child(icon_button(
                        "desktop.header.import.close",
                        icons::CLOSE.svg.as_bytes(),
                        false,
                        palette,
                        cx.listener(|shell, _, window, cx| shell.close_header_overlay(window, cx)),
                    )),
            )
            .child(div().flex().flex_col().gap(px(12.0)).children(
                options.into_iter().enumerate().map(|(index, option)| {
                    let ImportOption {
                        format,
                        id,
                        label,
                        icon,
                        help,
                    } = option;
                    let prefix_color = if icon == icons::NOTION {
                        notion_color
                    } else {
                        icon_color
                    };
                    button(
                        ControlId::new(("import-format", index), ui::snap_id!("{id}")),
                        state.busy,
                        palette,
                        cx.listener(move |shell, _, window, cx| {
                            pick(shell, format, label, window, cx);
                        }),
                    )
                    .snapshot_text(label)
                    .w_full()
                    .min_w_0()
                    .h(px(48.0))
                    .px(px(12.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.bg_surface)
                    .text_size(px(14.0))
                    .child(
                        div()
                            .flex()
                            .w_full()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                svg()
                                    .data(icon.svg.as_bytes())
                                    .size(px(20.0))
                                    .flex_shrink(0.0)
                                    .text_color(prefix_color),
                            )
                            .child(div().flex_1().min_w_0().truncate().child(label))
                            .children(help.map(|label| {
                                let mut trigger = div()
                                    .id(("import-help", index))
                                    .snapshot(ui::snap_id!("{id}.help"), Some(id))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(24.0))
                                    .flex_shrink(0.0)
                                    .child(
                                        svg()
                                            .data(icons::HELP.svg.as_bytes())
                                            .size(px(20.0))
                                            .text_color(icon_color),
                                    );
                                let max_width = (width - 32.0).clamp(0.0, 288.0);
                                trigger.interactivity().tooltip(move |_, app| {
                                    app.new(|_| ImportTooltip {
                                        label,
                                        theme,
                                        max_width,
                                    })
                                    .into()
                                });
                                trigger
                            })),
                    )
                }),
            ))
            .child(
                div()
                    .id("desktop.header.import.tip")
                    .snapshot(
                        ui::snap_id!("desktop.header.import.tip"),
                        Some("desktop.header.import"),
                    )
                    .snapshot_text(tip_text)
                    .w_full()
                    .text_size(px(14.0))
                    .line_height(px(22.0))
                    .text_color(palette.text_secondary)
                    .child(tip_interactive),
            );
    card.style().max_size.height = Some(px((height - 32.0).max(0.0)).into());
    card.style().overflow.y = Some(ui::Overflow::Scroll);
    center_dialog(card, palette, cx)
}

struct ImportOption {
    format: ImportFormat,
    id: &'static str,
    label: &'static str,
    icon: icons::IconDef,
    help: Option<&'static str>,
}

fn import_options(language: &str) -> [ImportOption; 5] {
    let locale = Locale::parse(language);
    [
        ImportOption {
            format: ImportFormat::Markdown,
            id: "desktop.header.import.markdown",
            label: Key::ShellImportMarkdown.t(locale),
            icon: icons::EXPORT_TO_MARKDOWN,
            help: None,
        },
        ImportOption {
            format: ImportFormat::Snapshot,
            id: "desktop.header.import.markdown_zip",
            label: Key::ShellSurfaceMarkdownZip.t(locale),
            icon: icons::ZIP,
            help: Some(Key::ShellImportMarkdownZipHelp.t(locale)),
        },
        ImportOption {
            format: ImportFormat::Html,
            id: "desktop.header.import.html",
            label: Key::ShellImportHtml.t(locale),
            icon: icons::EXPORT_TO_HTML,
            help: Some(Key::ShellImportHtmlHelp.t(locale)),
        },
        ImportOption {
            format: ImportFormat::Snapshot,
            id: "desktop.header.import.notion",
            label: Key::ShellSurfaceNotion.t(locale),
            icon: icons::NOTION,
            help: Some(Key::ShellImportNotionHelp.t(locale)),
        },
        ImportOption {
            format: ImportFormat::Snapshot,
            id: "desktop.header.import.snapshot",
            label: Key::ShellImportSnapshot.t(locale),
            icon: icons::PAGE,
            help: Some(Key::ShellImportSnapshotHelp.t(locale)),
        },
    ]
}

struct ImportTooltip {
    label: &'static str,
    theme: ui_tokens::ThemeMode,
    max_width: f32,
}

impl ui::Render for ImportTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl ui::IntoElement {
        let mut bubble = crate::peek_view::tooltip_bubble(self.label, self.theme)
            .snapshot(
                ui::snap_id!("desktop.header.import.tooltip"),
                Some("desktop.header.import"),
            )
            .snapshot_text(self.label);
        bubble.style().max_size.width = Some(px(self.max_width).into());
        bubble.text_style().white_space = Some(ui::WhiteSpace::Normal);
        bubble
    }
}

fn pick(
    shell: &mut DesktopShellView,
    format: ImportFormat,
    label: &'static str,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) {
    let readonly = shell.is_workspace_readonly();
    let Some(overlay) = &mut shell.header_overlay else {
        return;
    };
    let OverlayKind::Import(state) = &mut overlay.kind else {
        return;
    };
    if state.busy || readonly {
        return;
    }
    state.busy = true;
    let ticket = state.ticket.clone();
    let workspace = overlay.target.workspace.clone();
    let view = cx.weak_entity();
    cx.notify();
    let complete =
        move |outcome: anyhow::Result<Vec<SourceFile>>, window: &mut Window, cx: &mut ui::App| {
            let _ = view.update(cx, |shell, cx| {
                finish_pick(shell, (&ticket, &workspace), format, outcome, window, cx);
            });
        };
    #[cfg(not(target_arch = "wasm32"))]
    choose_files(format, label, window, cx, complete);
    #[cfg(target_arch = "wasm32")]
    {
        let _ = label;
        choose_files(format, window, cx, complete);
    }
}

/// Take the files of the import that `ticket` started. A dialog that a later pick replaced
/// takes nothing. A workspace that became read-only meanwhile ends the pick and imports nothing.
fn finish_pick(
    shell: &mut DesktopShellView,
    (ticket, workspace): (&Rc<()>, &str),
    format: ImportFormat,
    outcome: anyhow::Result<Vec<SourceFile>>,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) {
    let readonly = shell.is_workspace_readonly();
    let Some(overlay) = &mut shell.header_overlay else {
        return;
    };
    let OverlayKind::Import(state) = &mut overlay.kind else {
        return;
    };
    if !Rc::ptr_eq(&state.ticket, ticket) || shell.state.store.active_workspace().id != workspace {
        return;
    }
    state.busy = false;
    cx.notify();
    if readonly {
        return;
    }
    let files = match outcome {
        Ok(files) if files.is_empty() => return,
        Ok(files) => files,
        Err(error) => {
            let locale = shell.state.locale();
            show_error(Key::ShellSurfaceImportFailed.t(locale), error, window, cx);
            return;
        }
    };
    complete_import(shell, format, files, window, cx);
}

pub(super) fn complete_import(
    shell: &mut DesktopShellView,
    format: ImportFormat,
    files: Vec<SourceFile>,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) {
    let locale = shell.state.locale();
    if let Err(error) = shell.check_import_workspace() {
        show_error(Key::ShellSurfaceImportFailed.t(locale), error, window, cx);
        return;
    }
    shell.sync_editors(cx);
    let now_ms = shell.state.logical_clock_ms.saturating_add(10);
    let mut first = None;
    let mut errors = Vec::new();
    let local = shell.local.as_ref().map(|local| local.workspaces.clone());
    for file in files {
        let name = file.name.clone();
        match shell.install_import(format, file, now_ms, local.as_deref()) {
            Ok(id) => {
                first.get_or_insert(id);
            }
            Err(error) => errors.push(format!("{name}: {error:#}")),
        }
    }
    if let Some(first) = first {
        shell.state.logical_clock_ms = now_ms;
        shell.state.open_doc_in_active_pane(&first);
        shell.close_header_overlay(window, cx);
        shell.flush_persistence();
    }
    if !errors.is_empty() {
        show_error(
            Key::ShellSurfaceImportFailed.t(locale),
            anyhow::anyhow!(errors.join("\n")),
            window,
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hovering_import_help_shows_wrapped_localized_tooltip() {
        use std::time::Duration;

        use ui::{
            Application, Bounds, HeadlessPlatform, MouseMoveEvent, PlatformInput, WindowBounds,
            WindowOptions, point, size,
        };

        for (language, row, expected) in [
            (
                "en",
                "markdown_zip",
                "Please upload a markdown zip file with attachments, experimental function, there may be data loss.",
            ),
            (
                "zh-Hans",
                "markdown_zip",
                "请上传带有附件的 Markdown 压缩包，这是一个实验性功能，可能不完全完美，导入后可能会导致数据丢失。",
            ),
            (
                "zh-Hans",
                "notion",
                "导入您的 Notion 数据。支持导入格式：HTML 带子页面。",
            ),
        ] {
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let window = app.update(|cx| {
                crate::register_desktop_fonts(cx).unwrap();
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1280.0), px(800.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| {
                        cx.new(|cx| {
                            let mut state = crate::DesktopAppState::seed_showcase(
                                ui_tokens::ThemeMode::Light,
                                "2026-12-02",
                            );
                            state.display_language = language.into();
                            DesktopShellView::new(state, cx)
                        })
                    },
                )
                .unwrap()
            });
            let headless = platform.windows().into_iter().next().unwrap();
            headless.request_frame();
            app.update(|cx| {
                window
                    .update(cx, |view, window, cx| view.show_doc_import(window, cx))
                    .unwrap()
            });
            headless.request_frame();

            let position = app.update(|cx| {
                window
                    .update(cx, |_, window, _| {
                        let frame = window.frame_snapshot();
                        assert!(!frame.elements.contains_key("desktop.header.import.tooltip"));
                        let target =
                            frame.elements[&format!("desktop.header.import.{row}.help")].bounds;
                        point(
                            px(target.x + target.width / 2.0),
                            px(target.y + target.height / 2.0),
                        )
                    })
                    .unwrap()
            });
            headless.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Default::default(),
            }));
            platform.run_until_parked();
            platform.advance_clock(Duration::from_millis(900));
            platform.run_until_parked();
            headless.request_frame();

            app.update(|cx| {
                window
                    .update(cx, |_, window, _| {
                        let frame = window.frame_snapshot();
                        let tooltip = &frame.elements["desktop.header.import.tooltip"];
                        assert_eq!(tooltip.text.as_deref(), Some(expected));
                        assert!(tooltip.bounds.width <= 288.0);
                        assert!(tooltip.bounds.height >= 44.0);
                    })
                    .unwrap()
            });
        }
    }

    #[test]
    fn pick_answer_clears_busy_when_workspace_turned_readonly() {
        use ui::{Application, HeadlessPlatform, WindowOptions};

        for (readonly, files, busy_after, docs_added) in [
            (true, 1, false, 0),
            (false, 0, false, 0),
            (false, 1, false, 1),
        ] {
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let window = app.update(|cx| {
                crate::register_desktop_fonts(cx).expect("desktop fonts");
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        DesktopShellView::new(
                            crate::DesktopAppState::seed_showcase(
                                ui_tokens::ThemeMode::Light,
                                "2026-12-02",
                            ),
                            cx,
                        )
                    })
                })
                .unwrap()
            });
            app.update(|cx| {
                window
                    .update(cx, |shell, window, cx| {
                        shell.show_doc_import(window, cx);
                        pick(shell, ImportFormat::Markdown, "Markdown", window, cx);
                        let (ticket, workspace) = match &shell.header_overlay {
                            Some(HeaderOverlay {
                                target,
                                kind: OverlayKind::Import(state),
                            }) => {
                                assert!(state.busy, "a pick marks the dialog busy");
                                (state.ticket.clone(), target.workspace.clone())
                            }
                            _ => panic!("the import dialog is open"),
                        };
                        if readonly {
                            shell
                                .state
                                .store
                                .set_workspace_frozen(Some(workspace.clone()));
                            assert!(shell.is_workspace_readonly());
                        }
                        let docs = shell.state.store.visible_docs().len();
                        let outcome = Ok((0..files)
                            .map(|_| SourceFile {
                                name: "note.md".into(),
                                bytes: b"# Imported".to_vec(),
                            })
                            .collect());
                        finish_pick(
                            shell,
                            (&ticket, &workspace),
                            ImportFormat::Markdown,
                            outcome,
                            window,
                            cx,
                        );
                        let busy = match &shell.header_overlay {
                            Some(HeaderOverlay {
                                kind: OverlayKind::Import(state),
                                ..
                            }) => state.busy,
                            _ => false,
                        };
                        assert_eq!(busy, busy_after, "readonly={readonly} files={files}");
                        assert_eq!(
                            shell.state.store.visible_docs().len() - docs,
                            docs_added,
                            "readonly={readonly} files={files}"
                        );
                    })
                    .unwrap()
            });
        }
    }

    #[test]
    fn import_rows_follow_web_order_with_official_icons_and_help() {
        let options = import_options("en");
        assert_eq!(
            options.map(|row| (row.id, row.icon.name, row.help.is_some())),
            [
                (
                    "desktop.header.import.markdown",
                    "ExportToMarkdownIcon",
                    false
                ),
                ("desktop.header.import.markdown_zip", "ZipIcon", true),
                ("desktop.header.import.html", "ExportToHtmlIcon", true),
                ("desktop.header.import.notion", "NotionIcon", true),
                ("desktop.header.import.snapshot", "PageIcon", true),
            ],
        );
    }

    #[test]
    fn import_dialog_shows_discord_tip_and_opens_discord_link() {
        use std::cell::RefCell;

        use ui::{Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point, size};

        use crate::cloud::ExternalUrlObserver;

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let urls: Rc<RefCell<Vec<String>>> = Rc::default();
        let observed = urls.clone();
        let window = app.update(|cx| {
            crate::register_desktop_fonts(cx).unwrap();
            cx.set_global(ExternalUrlObserver(Box::new(move |url| {
                observed.borrow_mut().push(url.to_owned());
            })));
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        DesktopShellView::new(
                            crate::DesktopAppState::seed_showcase(
                                ui_tokens::ThemeMode::Light,
                                "2026-12-02",
                            ),
                            cx,
                        )
                    })
                },
            )
            .unwrap()
        });
        let headless = platform.windows().into_iter().next().unwrap();
        headless.request_frame();
        app.update(|cx| {
            window
                .update(cx, |view, window, cx| view.show_doc_import(window, cx))
                .unwrap()
        });
        headless.request_frame();

        let tip_bounds = app.update(|cx| {
            window
                .update(cx, |_, window, _| {
                    let frame = window.frame_snapshot();
                    let tip = &frame.elements["desktop.header.import.tip"];
                    assert_eq!(
                        tip.text.as_deref(),
                        Some(
                            "If you'd like to request support for additional file types, feel free to let us know on Discord."
                        )
                    );
                    tip.bounds
                })
                .unwrap()
        });

        // Click across the bottom line of the wrapped tip to hit the "Discord" link.
        let y = px(tip_bounds.y + tip_bounds.height - 10.0);
        let mut x = tip_bounds.x + 8.0;
        while x < tip_bounds.x + tip_bounds.width {
            headless.simulate_click(point(px(x), y));
            headless.request_frame();
            if !urls.borrow().is_empty() {
                break;
            }
            x += 16.0;
        }
        assert_eq!(urls.borrow().as_slice(), [DISCORD_URL]);
    }
}
