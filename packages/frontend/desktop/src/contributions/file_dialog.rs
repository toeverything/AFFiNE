//! Neutral file-save dialog handle for desktop shell contributions.

use std::{cell::RefCell, rc::Rc};

use ui::{App, Task};

use super::LivePanes;

/// Outcome of a neutral file-save request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveFileOutcome {
    /// The file was written atomically to the chosen destination.
    Saved,
    /// The user dismissed the save dialog without saving.
    Cancelled,
    /// This target does not expose a native file-save dialog.
    Unsupported,
}

/// Neutral handle for saving bytes through the host's file-save dialog.
#[derive(Clone)]
pub struct ShellFileDialog {
    live: Rc<RefCell<LivePanes>>,
}

impl super::WindowContributions<'_> {
    /// Neutral handle for saving files through the host's file-save dialog.
    pub fn file_dialog(&self) -> ShellFileDialog {
        ShellFileDialog::new(self.shell.contributions.live.clone())
    }
}

impl ShellFileDialog {
    pub(super) fn new(live: Rc<RefCell<LivePanes>>) -> Self {
        Self { live }
    }

    /// Prompt the user for a destination path and write `bytes` atomically.
    ///
    /// Optional `filters` entries (`(label, extensions)`) supply a default file extension when
    /// `suggested_name` does not already include one. Returns `Ok(SaveFileOutcome::Cancelled)`
    /// when the user dismisses the picker, `Ok(SaveFileOutcome::Unsupported)` on targets without
    /// a native save dialog, and `Err(_)` if called during render, if the picker fails, or if
    /// writing fails.
    pub fn save_file(
        &self,
        suggested_name: &str,
        bytes: Vec<u8>,
        filters: &[(&str, &[&str])],
        cx: &mut App,
    ) -> Task<Result<SaveFileOutcome, String>> {
        if self.live.borrow().rendering.get() || ui::draw_in_progress() {
            return Task::ready(Err("Cannot open a file dialog while rendering.".into()));
        }
        let name = normalize_suggested_name(suggested_name, filters);
        crate::import_export::save_file_bytes(&name, bytes, cx)
    }
}

fn normalize_suggested_name(suggested_name: &str, filters: &[(&str, &[&str])]) -> String {
    let base = suggested_name
        .split(['/', '\\'])
        .rfind(|part| !part.is_empty())
        .unwrap_or_default()
        .chars()
        .filter(|ch| !ch.is_control())
        .collect::<String>();
    let base = base.trim();
    let default_ext = filters
        .iter()
        .flat_map(|(_, exts)| exts.iter())
        .map(|ext| ext.trim().trim_start_matches('.'))
        .find(|ext| {
            !ext.is_empty()
                && !ext
                    .chars()
                    .any(|ch| matches!(ch, '/' | '\\' | '*' | '?') || ch.is_control())
        });

    let stem = if base.is_empty() || base == "." || base == ".." {
        "untitled"
    } else {
        base
    };

    let has_extension = stem
        .rsplit_once('.')
        .is_some_and(|(head, ext)| !head.is_empty() && !ext.is_empty());
    if has_extension {
        return stem.to_owned();
    }
    let clean_stem = stem.trim_end_matches('.');
    let clean_stem = if clean_stem.is_empty() {
        "untitled"
    } else {
        clean_stem
    };
    match default_ext {
        Some(ext) => format!("{clean_stem}.{ext}"),
        None => clean_stem.to_owned(),
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use std::{
        fs,
        sync::atomic::{AtomicU64, Ordering},
    };

    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{DesktopAppState, WindowContributions, editor_host::tests::open_test_shell};

    #[test]
    fn suggested_name_normalization_handles_filters_paths_and_empty_inputs() {
        let html: &[(&str, &[&str])] = &[("HTML", &["html"])];
        let dotted: &[(&str, &[&str])] = &[("HTML", &[".htm", "html"])];
        let wildcard_then_valid: &[(&str, &[&str])] = &[("HTML", &["*.html", "html"])];
        let mime_then_valid: &[(&str, &[&str])] = &[("HTML", &["text/html", "htm"])];
        let control_only: &[(&str, &[&str])] = &[("HTML", &["h\ntml"])];
        let cases: &[(&str, &[(&str, &[&str])], &str)] = &[
            ("diagram.html", html, "diagram.html"),
            ("diagram", html, "diagram.html"),
            ("diagram", dotted, "diagram.htm"),
            ("report", wildcard_then_valid, "report.html"),
            ("report", mime_then_valid, "report.htm"),
            ("report", control_only, "report"),
            ("nested/dir/report.html", html, "report.html"),
            ("C:\\temp\\report", html, "report.html"),
            ("", html, "untitled.html"),
            ("   ", &[], "untitled"),
            ("..", html, "untitled.html"),
            ("report.", html, "report.html"),
            ("archive.tar.gz", html, "archive.tar.gz"),
            ("a\0b\nc", html, "abc.html"),
        ];
        for (input, filters, expected) in cases {
            assert_eq!(
                normalize_suggested_name(input, filters),
                *expected,
                "input={input:?}"
            );
        }
    }

    #[test]
    fn file_dialog_save_file_covers_saved_cancelled_errors_and_render_guard() {
        static NEXT_DIR: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "affine-file-dialog-test-{}-{}",
            std::process::id(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).expect("create temp test dir");
        let existing_dir = root.join("existing-dir");
        fs::create_dir_all(&existing_dir).expect("create blocking dir");

        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (platform, app, handle, _window) = open_test_shell(state, 1280, 800);
        let dialog = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    WindowContributions { shell }.file_dialog()
                })
                .unwrap()
        });

        let saved_path = root.join("artifact.html");
        let payload = b"<!doctype html><h1>Hello</h1>".to_vec();
        let filters: &[(&str, &[&str])] = &[("HTML", &["html"])];

        enum Case {
            Saved,
            Cancelled,
            DroppedSender,
            PickerError,
            WriteError,
        }
        for case in [
            Case::Saved,
            Case::Cancelled,
            Case::DroppedSender,
            Case::PickerError,
            Case::WriteError,
        ] {
            let reply = platform.next_save_dialog();
            let result_slot: Rc<RefCell<Option<Result<SaveFileOutcome, String>>>> = Rc::default();
            let out = result_slot.clone();
            let bytes = payload.clone();
            app.update(|cx| {
                let task = dialog.save_file("artifact", bytes, filters, cx);
                cx.spawn(async move |_| {
                    *out.borrow_mut() = Some(task.await);
                })
                .detach();
            });
            match case {
                Case::Saved => {
                    reply.send(Ok(Some(saved_path.clone()))).unwrap();
                }
                Case::Cancelled => {
                    reply.send(Ok(None)).unwrap();
                }
                Case::DroppedSender => {
                    drop(reply);
                }
                Case::PickerError => {
                    reply
                        .send(Err(anyhow::anyhow!("dialog unavailable")))
                        .unwrap();
                }
                Case::WriteError => {
                    reply.send(Ok(Some(existing_dir.clone()))).unwrap();
                }
            }
            platform.run_until_parked();
            let outcome = result_slot.borrow_mut().take().expect("save task settled");
            match case {
                Case::Saved => {
                    assert_eq!(outcome, Ok(SaveFileOutcome::Saved));
                    assert_eq!(fs::read(&saved_path).unwrap(), payload);
                }
                Case::Cancelled | Case::DroppedSender => {
                    assert_eq!(outcome, Ok(SaveFileOutcome::Cancelled));
                }
                Case::PickerError => {
                    let err = outcome.expect_err("picker error must return Err");
                    assert!(err.contains("dialog unavailable"), "got {err}");
                }
                Case::WriteError => {
                    assert!(outcome.is_err(), "writing to a directory must return Err");
                    assert!(existing_dir.is_dir());
                }
            }
        }

        // Calling save_file while rendering is rejected immediately without opening a dialog.
        dialog.live.borrow().rendering.set(true);
        let render_result: Rc<RefCell<Option<Result<SaveFileOutcome, String>>>> = Rc::default();
        let out = render_result.clone();
        app.update(|cx| {
            let task = dialog.save_file("artifact.html", payload, filters, cx);
            cx.spawn(async move |_| {
                *out.borrow_mut() = Some(task.await);
            })
            .detach();
        });
        platform.run_until_parked();
        dialog.live.borrow().rendering.set(false);
        assert!(
            render_result
                .borrow_mut()
                .take()
                .expect("render guard settled")
                .is_err()
        );

        let _ = fs::remove_dir_all(&root);
    }
}
