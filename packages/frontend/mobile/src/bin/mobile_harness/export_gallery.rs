use std::time::Duration;

use affine_client::{DirectKind, Origin};
use affine_mobile::{ExportFormat, MobileA11yAction, MobileLocale, seed_showcase_state};
use anyhow::{Context, Result, ensure};
use ui::{Edges, WindowInsets, px};
use ui_tokens::ThemeMode;

use super::{shell_gallery::GalleryArgs, start_session};

pub(super) fn run(args: GalleryArgs) -> Result<()> {
    for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let mut state = seed_showcase_state(MobileLocale::En, theme, "2026-11-28");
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
        for (id, shot) in [
            ("mobile.page.more_btn", "menu"),
            ("mobile.sheet.doc_action.export", "panel"),
        ] {
            let opened = session.update_view(|shell, cx| {
                shell.perform_a11y_action(id, MobileA11yAction::Activate, cx)
            })?;
            ensure!(opened, "Could not activate {id}.");
            session.platform.advance_clock(Duration::from_millis(500));
            session.render_png(
                &args.out_dir.join(format!("export-{shot}-{name}.png")),
                args.fast_png,
            )?;
        }
        let markdown = session.update_view(|shell, cx| {
            for id in [
                "mobile.sheet.export.markdown",
                "mobile.sheet.export.pdf",
                "mobile.sheet.done_btn",
            ] {
                let node = shell
                    .published_a11y_tree()
                    .nodes
                    .get(id)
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
            ensure!(
                !shell
                    .published_a11y_tree()
                    .nodes
                    .contains_key("mobile.sheet.export.png")
            );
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
        })?;
        markdown?;
        let markdown = session
            .update_view(|shell, _| shell.take_native_export())?
            .context("Markdown export did not reach the host.")?;
        ensure!(markdown.format == ExportFormat::Markdown);
        ensure!(String::from_utf8(markdown.bytes)?.starts_with("# "));
        session.update_view(|shell, cx| {
            shell.finish_native_export(markdown.generation, false, cx);
            shell.enable_native_export(true);
        })?;
        session.draw();
        let png = session.update_view(|shell, cx| {
            shell.perform_a11y_action("mobile.sheet.export.png", MobileA11yAction::Activate, cx)
        })?;
        ensure!(png, "The headless host could not start a PNG export.");
        let png = session
            .update_view(|shell, _| shell.take_native_export())?
            .context("PNG export did not reach the host.")?;
        ensure!(png.format == ExportFormat::Png);
        let image = image::load_from_memory(&png.bytes)?;
        ensure!(image.width() == 390 && image.height() > 0);
        session.update_view(|shell, cx| shell.finish_native_export(png.generation, true, cx))?;
        println!(
            "Export gallery {name}: menu, panel, Markdown, and {}×{} PNG",
            image.width(),
            image.height()
        );
    }
    Ok(())
}
