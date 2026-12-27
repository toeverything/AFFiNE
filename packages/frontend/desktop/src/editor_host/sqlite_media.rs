//! Load the media of a Page from a read-only backup.

use std::{
    cell::RefCell,
    collections::{HashMap, hash_map::Entry},
    rc::Rc,
    sync::Arc,
    task::Poll,
};

use playground::PlaygroundView;
use ui::{Context, Entity};

use crate::{sqlite_loader::SqliteLazyBacking, workbench::DesktopShellView};

#[derive(Default)]
pub(super) struct SqliteMedia {
    reads: Rc<RefCell<Option<MediaReads>>>,
}

struct MediaReads {
    backing: SqliteLazyBacking,
    generation: u64,
    revision: Option<u64>,
    sources: HashMap<String, ReadStatus>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReadStatus {
    InFlight,
    Missing,
}

impl MediaReads {
    fn applies(&self, backing: &SqliteLazyBacking, generation: u64) -> bool {
        self.backing.same_backing(backing) && self.generation == generation
    }

    fn claim(&mut self, view: &PlaygroundView) -> (Vec<String>, Vec<String>) {
        self.revision = Some(view.media_reference_revision());
        let mut fetch = Vec::new();
        let mut missing = Vec::new();
        for (key, is_image) in view.referenced_media_sources() {
            if view.document().blobs.contains_key(key) {
                continue;
            }
            match self.sources.entry(key.to_owned()) {
                Entry::Vacant(entry) => {
                    entry.insert(ReadStatus::InFlight);
                    fetch.push(key.to_owned());
                }
                Entry::Occupied(entry) if is_image && *entry.get() == ReadStatus::Missing => {
                    missing.push(key.to_owned());
                }
                Entry::Occupied(_) => {}
            }
        }
        (fetch, missing)
    }

    fn settle(&mut self, key: &str, missing: bool, failed: bool) {
        if missing {
            self.sources.insert(key.to_owned(), ReadStatus::Missing);
        } else {
            self.sources.remove(key);
        }
        if failed {
            self.revision = None;
        }
    }
}

impl SqliteMedia {
    pub(super) fn sync(
        &self,
        editor: &Entity<PlaygroundView>,
        backing: Option<&SqliteLazyBacking>,
        check_references: bool,
        cx: &mut Context<DesktopShellView>,
    ) {
        let Some(backing) = backing else {
            self.reads.borrow_mut().take();
            return;
        };
        if let Some(reads) = self
            .reads
            .borrow()
            .as_ref()
            .filter(|reads| reads.backing.same_backing(backing))
        {
            if !check_references {
                return;
            }
            let view = editor.read(cx);
            if reads.generation == view.page_generation()
                && reads.revision == Some(view.media_reference_revision())
            {
                return;
            }
        }
        editor.update(cx, |view, cx| self.load(view, Some(backing), cx));
    }

    pub(super) fn load(
        &self,
        view: &mut PlaygroundView,
        backing: Option<&SqliteLazyBacking>,
        cx: &mut Context<PlaygroundView>,
    ) {
        let Some(backing) = backing else {
            self.reads.borrow_mut().take();
            return;
        };
        let generation = view.page_generation();
        let (fetch, missing) = {
            let mut reads = self.reads.borrow_mut();
            if reads
                .as_ref()
                .is_none_or(|reads| !reads.applies(backing, generation))
            {
                *reads = Some(MediaReads {
                    backing: backing.clone(),
                    generation,
                    revision: None,
                    sources: HashMap::new(),
                });
            }
            reads.as_mut().unwrap().claim(view)
        };
        apply_missing(view, missing, cx);
        if fetch.is_empty() {
            return;
        }

        let backing = backing.clone();
        let state = self.reads.clone();
        cx.spawn(async move |editor, cx| {
            let reader = backing.clone();
            let answers = cx
                .background_executor()
                .spawn(async move {
                    fetch
                        .into_iter()
                        .map(|key| {
                            let result = reader.load_blob(&key);
                            (key, result)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = editor.update(cx, |view, cx| {
                if view.page_generation() != generation {
                    return;
                }
                let mut found = HashMap::new();
                let mut missing = Vec::new();
                {
                    let mut state = state.borrow_mut();
                    let Some(reads) = state.as_mut().filter(|r| r.applies(&backing, generation))
                    else {
                        return;
                    };
                    for (key, result) in answers {
                        match result {
                            Ok(Some(bytes)) => {
                                reads.settle(&key, false, false);
                                if !view.document().blobs.contains_key(&key) {
                                    found.insert(key, Arc::new(bytes));
                                }
                            }
                            Ok(None) => {
                                reads.settle(&key, true, false);
                                missing.push(key);
                            }
                            Err(_) => reads.settle(&key, false, true),
                        }
                    }
                }
                if !found.is_empty() {
                    view.edit_document(cx, |doc| doc.blobs.extend_synced(found));
                }
                apply_missing(view, missing, cx);
            });
        })
        .detach();
    }
}

fn apply_missing(
    view: &mut PlaygroundView,
    missing: Vec<String>,
    cx: &mut Context<PlaygroundView>,
) {
    let missing: Vec<_> = missing
        .into_iter()
        .filter(|key| view.references_image_source(key) && !view.document().blobs.contains_key(key))
        .map(|key| (key, Poll::Ready(None)))
        .collect();
    if !missing.is_empty() {
        view.set_embedded_image_blobs(missing, cx);
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::schema::BlockSpec;
    use playground::{HOME_PAGE_ID, room_client::DocState};
    use ui::AppContext as _;

    use super::*;

    #[test]
    fn claims_dedupe_pending_and_missing_retry_errors_and_keep_arrived_bytes() {
        let platform = ui::HeadlessPlatform::new(800, 600, 1.0);
        let app = ui::Application::with_platform(platform)
            .run_embedded(|cx| playground::register_bundled_fonts(cx).unwrap());
        let window = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();
        app.update(|cx| {
            window
                .update(cx, |view, _, cx| {
                    let mut state = DocState::new("sqlite-media-test", 1).unwrap();
                    state
                        .workspace
                        .create_page(HOME_PAGE_ID, "Page", 1)
                        .unwrap();
                    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
                    page.add_block(
                        "root",
                        BlockSpec::Page {
                            title: "Page".into(),
                        },
                        None,
                        None,
                        1,
                    )
                    .unwrap();
                    page.add_block(
                        "note",
                        BlockSpec::Note { xywh: None },
                        Some("root"),
                        None,
                        2,
                    )
                    .unwrap();
                    for id in ["ready", "missing", "error"] {
                        page.add_block(
                            id,
                            BlockSpec::Image {
                                source_id: id.into(),
                                caption: String::new(),
                                width: 32.0,
                                height: 32.0,
                                xywh: None,
                            },
                            Some("note"),
                            None,
                            3,
                        )
                        .unwrap();
                    }
                    view.set_document(state, cx);
                    let backing = SqliteLazyBacking::new("fixture.db", "space", 3);
                    let generation = view.page_generation();
                    let mut reads = MediaReads {
                        backing: backing.clone(),
                        generation,
                        revision: None,
                        sources: HashMap::new(),
                    };
                    assert_eq!(reads.claim(view).0.len(), 3);
                    assert_eq!(reads.claim(view), (vec![], vec![]));
                    view.edit_document(cx, |doc| {
                        doc.blobs
                            .extend_synced([("ready".into(), Arc::new(vec![1, 2, 3]))]);
                    });
                    apply_missing(view, vec!["ready".into(), "missing".into()], cx);
                    assert!(view.document().blobs.contains_key("ready"));
                    reads.settle("ready", true, false);
                    reads.settle("missing", true, false);
                    reads.settle("error", false, true);
                    assert!(reads.revision.is_none());
                    assert_eq!(
                        reads.claim(view),
                        (vec!["error".into()], vec!["missing".into()])
                    );
                    assert!(reads.applies(&backing.clone(), generation));
                    assert!(!reads.applies(&backing, generation + 1));
                    assert!(!reads.applies(
                        &SqliteLazyBacking::new("fixture.db", "space", 3),
                        generation
                    ));
                })
                .unwrap()
        });
    }
}
