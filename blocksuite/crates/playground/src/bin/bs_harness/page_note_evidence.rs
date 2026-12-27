use std::path::Path;

use anyhow::{Result, ensure};
use playground::{PlaygroundMode, PlaygroundOptions, PlaygroundTheme};

use super::{element_center, s3_evidence_fixtures::save_session_png, start_headless_session};

pub(super) fn render_page_note_evidence(out: &Path) -> Result<()> {
    std::fs::create_dir_all(out)?;
    const NOTE: &str = "showcase-note";
    const HEADER: &str = "edgeless.note.showcase-note.header";
    const TITLE: &str = "edgeless.note.showcase-note.document_title";
    for (theme, name) in [
        (PlaygroundTheme::Light, "light"),
        (PlaygroundTheme::Dark, "dark"),
    ] {
        let session = start_headless_session(
            1280,
            800,
            PlaygroundOptions {
                mode: PlaygroundMode::Edgeless,
                theme,
                ..Default::default()
            },
        )?;
        session
            .view(|view, cx| view.set_edgeless_camera(-170.0 / 0.55, -100.0 / 0.55, 0.55, cx))?;
        let save = |state: &str| {
            let name = format!("page-note-{state}-{name}.png");
            save_session_png(&session, &out.join(&name), &name)?;
            println!("{name}: 0 frame-audit violations");
            Ok::<_, anyhow::Error>(())
        };
        let rest = session.frame()?;
        ensure!(
            rest.elements[HEADER]
                .text
                .as_deref()
                .is_none_or(str::is_empty)
        );
        let (title_x, title_y) = element_center(&rest, TITLE)?;
        save("expanded")?;

        session.view(|view, cx| view.edgeless_set_selection([NOTE.to_owned()], cx))?;
        save("selected")?;

        session.pointer_down(title_x, title_y);
        session.pointer_up(title_x, title_y);
        session.key("end", false, false);
        session.settle(125);
        ensure!(
            session
                .view(|view, cx| view.editor_selection(cx))
                .is_ok_and(|selection| selection
                    .and_then(|selection| selection.focus)
                    .is_some_and(|(id, _)| id == "showcase-page"))
        );
        // Show the title caret and the active Note's controls at their model size.
        session.view(|view, cx| view.set_edgeless_camera(-170.0, -100.0, 1.0, cx))?;
        save("editing")?;
        session.view(|view, cx| {
            view.set_edgeless_camera(-170.0 / 0.55, -100.0 / 0.55, 0.55, cx);
        })?;

        let (x, y) = element_center(&session.frame()?, &format!("{HEADER}.toggle"))?;
        session.pointer_down(x, y);
        session.pointer_up(x, y);
        let folded = session.frame()?;
        ensure!(
            folded.elements[HEADER]
                .text
                .as_deref()
                .is_some_and(|text| !text.is_empty())
        );
        ensure!(!folded.elements.contains_key(TITLE));
        save("folded")?;
    }
    Ok(())
}
