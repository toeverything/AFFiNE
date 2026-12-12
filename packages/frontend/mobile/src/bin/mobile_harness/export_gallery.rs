use std::time::Duration;

use affine_client::{DirectKind, Origin};
use affine_mobile::{ExportFormat, ExportOutcome, Locale, MobileA11yAction, seed_showcase_state};
use anyhow::{Context, Result, ensure};
use ui::{Edges, WindowInsets, px};
use ui_tokens::ThemeMode;

use super::{shell_gallery::GalleryArgs, start_session};

pub(super) fn run(args: GalleryArgs) -> Result<()> {
    for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let mut state = seed_showcase_state(Locale::En, theme, "2026-11-28");
        state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
        let session = start_session(390, 844, 1.0, state)?;
        session.update_view(|shell, _| {
            shell.enable_native_export(false);
            shell.set_insets_override(Some(WindowInsets {
                safe_area: Edges {
                    top: px(47.0),
                    bottom: px(34.0),
                    ..Default::default()
                },
                ..Default::default()
            }));
        })?;
        session.draw();
        let opened_menu = session.update_view(|shell, cx| {
            shell.perform_a11y_action("mobile.page.more_btn", MobileA11yAction::Activate, cx)
        })?;
        ensure!(opened_menu, "Could not activate mobile.page.more_btn.");
        session.platform.advance_clock(Duration::from_millis(500));
        session.render_png(
            &args.out_dir.join(format!("export-menu-{name}.png")),
            args.fast_png,
        )?;

        let opened_export = session.update_view(|shell, cx| {
            shell.perform_a11y_action(
                "mobile.sheet.doc_action.export",
                MobileA11yAction::Activate,
                cx,
            )
        })?;
        ensure!(
            opened_export,
            "Could not activate mobile.sheet.doc_action.export."
        );
        session.platform.advance_clock(Duration::from_millis(500));
        session.render_png(
            &args.out_dir.join(format!("export-panel-before-{name}.png")),
            args.fast_png,
        )?;

        let check_bounds = |shell: &affine_mobile::MobileShellView, ids: &[&str]| -> Result<()> {
            for id in ids {
                let node = shell
                    .published_a11y_tree()
                    .nodes
                    .get(*id)
                    .with_context(|| format!("Missing {id}."))?;
                let bounds = &node.bounds;
                ensure!(
                    bounds.width >= 44.0 && bounds.height >= 44.0,
                    "{id}: {bounds:?}"
                );
                ensure!(
                    bounds.y + bounds.height <= 810.0,
                    "{id} overlaps the bottom safe area: {bounds:?}"
                );
            }
            Ok(())
        };

        session.update_view(|shell, _| {
            check_bounds(
                shell,
                &[
                    "mobile.sheet.export.markdown",
                    "mobile.sheet.export.pdf",
                    "mobile.sheet.done_btn",
                ],
            )?;
            ensure!(
                !shell
                    .published_a11y_tree()
                    .nodes
                    .contains_key("mobile.sheet.export.png")
            );
            shell.enable_native_export(true);
            Ok::<_, anyhow::Error>(())
        })??;

        session.draw();
        session.render_png(
            &args.out_dir.join(format!("export-panel-{name}.png")),
            args.fast_png,
        )?;

        session.update_view(|shell, cx| {
            check_bounds(
                shell,
                &[
                    "mobile.sheet.export.markdown",
                    "mobile.sheet.export.png",
                    "mobile.sheet.export.pdf",
                    "mobile.sheet.done_btn",
                ],
            )?;
            ensure!(shell.perform_a11y_action(
                "mobile.sheet.export.markdown",
                MobileA11yAction::Activate,
                cx
            ));
            ensure!(!shell.perform_a11y_action(
                "mobile.sheet.export.markdown",
                MobileA11yAction::Activate,
                cx
            ));
            Ok::<_, anyhow::Error>(())
        })??;

        let markdown = session
            .update_view(|shell, _| shell.take_native_export())?
            .context("Markdown export did not reach the host.")?;
        ensure!(markdown.document_format() == Some(ExportFormat::Markdown));
        ensure!(String::from_utf8(markdown.bytes)?.starts_with("# "));
        session.update_view(|shell, cx| {
            shell.finish_native_export(markdown.generation, ExportOutcome::Failed, cx);
        })?;
        session.draw();
        session.update_view(|shell, _| {
            ensure!(
                shell
                    .published_a11y_tree()
                    .nodes
                    .contains_key("mobile.sheet.export.status")
            );
            Ok::<_, anyhow::Error>(())
        })??;

        let png = session.update_view(|shell, cx| {
            shell.perform_a11y_action("mobile.sheet.export.png", MobileA11yAction::Activate, cx)
        })?;
        ensure!(png, "The headless host could not start a PNG export.");
        let png = session
            .update_view(|shell, _| shell.take_native_export())?
            .context("PNG export did not reach the host.")?;
        ensure!(png.document_format() == Some(ExportFormat::Png));
        ensure!(png.bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        let image = image::load_from_memory(&png.bytes)?;
        ensure!(image.width() == 390 && image.height() > 0);
        session.update_view(|shell, cx| {
            shell.finish_native_export(png.generation, ExportOutcome::Completed, cx)
        })?;
        session.update_view(|shell, _| {
            ensure!(shell.state.active_sheet == affine_mobile::MobileSheet::None);
            Ok::<_, anyhow::Error>(())
        })??;
        println!(
            "Export gallery {name}: menu, before/after panels, Markdown, and {}×{} PNG",
            image.width(),
            image.height()
        );
    }
    Ok(())
}
