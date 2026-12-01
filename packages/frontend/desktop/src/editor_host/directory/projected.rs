//! Dependencies of the Notes a surface reference shows.

use std::{
    collections::{BTreeSet, HashMap},
    rc::Rc,
};

use blocksuite_editor::{
    block_flow::{SurfaceRefDocDependencies, surface_ref_doc_dependencies},
    directory::surface_ref_owner,
};
use playground::PlaygroundView;

use crate::doc_store::DesktopDocStore;

use super::{Catalog, DesktopDirectory};

#[derive(Default)]
pub(crate) struct PageFolds {
    collapsed: BTreeSet<String>,
    expanded: BTreeSet<String>,
}

impl PageFolds {
    pub(crate) fn sync(saved: &mut Option<Rc<Self>>, view: &PlaygroundView) {
        let (collapsed, expanded) = view.page_fold_overrides();
        if collapsed.is_empty() && expanded.is_empty() {
            *saved = None;
        } else if saved
            .as_ref()
            .is_none_or(|folds| &folds.collapsed != collapsed || &folds.expanded != expanded)
        {
            *saved = Some(Rc::new(Self {
                collapsed: collapsed.clone(),
                expanded: expanded.clone(),
            }));
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ProjectionRoot<'a> {
    pub doc_id: &'a str,
    pub folds: Option<&'a Rc<PageFolds>>,
}

impl<'a> ProjectionRoot<'a> {
    pub(crate) fn stored(doc_id: &'a str) -> Self {
        Self {
            doc_id,
            folds: None,
        }
    }
}

type ProjectionKey = (u64, u64);

#[derive(Default)]
pub(super) struct ProjectedReferences {
    pub(super) has_surface_refs: bool,
    pub(super) roots: HashMap<String, SurfaceRefDocDependencies>,
    root_folds: Vec<(String, Option<Rc<PageFolds>>)>,
    cursor: Option<((u64, u64, u64), u64)>,
    projection_keys: HashMap<String, ProjectionKey>,
    pub(super) dependencies: HashMap<String, Option<ProjectionKey>>,
    projection_rev: u64,
    seen_projection_rev: u64,
}

impl ProjectedReferences {
    pub(super) fn observe_source(&mut self, id: &str, key: ProjectionKey) {
        if self.projection_keys.get(id) != Some(&key) {
            self.projection_keys.insert(id.to_owned(), key);
            self.projection_rev += 1;
        }
    }

    pub(super) fn forget_source(&mut self, id: &str) {
        if self.projection_keys.remove(id).is_some() {
            self.projection_rev += 1;
        }
    }

    fn roots_match<'a>(&self, mut roots: impl Iterator<Item = ProjectionRoot<'a>>) -> bool {
        self.root_folds.iter().all(|(id, folds)| {
            roots
                .next()
                .is_some_and(|root| id == root.doc_id && same_folds(folds.as_ref(), root.folds))
        }) && roots.next().is_none()
    }

    pub(super) fn shows_change(
        &self,
        doc_id: &str,
        content: &BTreeSet<String>,
        display: &BTreeSet<String>,
    ) -> bool {
        self.roots.get(doc_id).is_some_and(|refs| {
            refs.content
                .iter()
                .any(|id| id != doc_id && content.contains(id))
                || !refs.display.is_disjoint(display)
        })
    }
}

fn same_folds(left: Option<&Rc<PageFolds>>, right: Option<&Rc<PageFolds>>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(left), Some(right)) => Rc::ptr_eq(left, right),
        _ => false,
    }
}

impl DesktopDirectory {
    pub(super) fn load_projected_docs<'a>(
        &self,
        store: &mut DesktopDocStore,
        roots: impl Iterator<Item = ProjectionRoot<'a>> + Clone,
    ) -> bool {
        if !self.catalog.borrow().projected.has_surface_refs {
            let mut catalog = self.catalog.borrow_mut();
            catalog.projected.roots.clear();
            catalog.projected.cursor = None;
            return false;
        }

        let mut loaded = false;
        let mut checked_stamp = false;
        loop {
            let cursor = (store.docs.cursor(), store.derived.meta_rev);
            let cached = self.catalog.borrow();
            let same_roots = cached.projected.roots_match(roots.clone());
            let current = same_roots && cached.projected.cursor == Some(cursor);
            drop(cached);
            if !current {
                self.refresh_before_mount(store);
                let mut catalog = self.catalog.borrow_mut();
                let Catalog {
                    docs, projected, ..
                } = &mut *catalog;
                let same_sources = same_roots
                    && projected.cursor.is_some()
                    && projected
                        .dependencies
                        .iter()
                        .all(|(id, key)| projected.projection_keys.get(id) == key.as_ref());
                let same_owners = projected.projection_rev == projected.seen_projection_rev
                    || projected.roots.values().all(|refs| {
                        refs.owners.iter().all(|((doc_id, target), owner)| {
                            let current = store
                                .get_doc(doc_id)
                                .filter(|entry| entry.is_hydrated() && !entry.meta.trashed)
                                .and_then(|entry| {
                                    surface_ref_owner(entry.snapshot(), Some(docs), target)
                                });
                            current.as_ref().map(|owner| owner.doc_id.as_str()) == owner.as_deref()
                        })
                    });
                if !same_sources || !same_owners {
                    let empty = PageFolds::default();
                    projected.roots.clear();
                    projected.root_folds.clear();
                    for root in roots.clone() {
                        let seen = projected.root_folds.iter().any(|(id, folds)| {
                            id == root.doc_id && same_folds(folds.as_ref(), root.folds)
                        });
                        projected
                            .root_folds
                            .push((root.doc_id.to_owned(), root.folds.cloned()));
                        if seen {
                            continue;
                        }
                        let Some(entry) = store
                            .get_doc(root.doc_id)
                            .filter(|entry| entry.is_hydrated() && !entry.meta.trashed)
                        else {
                            continue;
                        };
                        let folds = root.folds.map_or(&empty, |folds| folds.as_ref());
                        let refs = surface_ref_doc_dependencies(
                            entry.snapshot(),
                            docs,
                            &folds.collapsed,
                            &folds.expanded,
                        );
                        let all = projected.roots.entry(root.doc_id.to_owned()).or_default();
                        all.content.extend(refs.content);
                        all.display.extend(refs.display);
                        all.sources.extend(refs.sources);
                        all.owners.extend(refs.owners);
                    }
                    projected.dependencies = projected
                        .root_folds
                        .iter()
                        .map(|(id, _)| id)
                        .chain(projected.roots.values().flat_map(|refs| {
                            refs.sources.iter().chain(refs.owners.values().flatten())
                        }))
                        .map(|id| (id.clone(), projected.projection_keys.get(id).copied()))
                        .collect();
                }
                projected.cursor = Some(cursor);
                projected.seen_projection_rev = projected.projection_rev;
            }
            let mut catalog = self.catalog.borrow_mut();
            let Catalog {
                probes, projected, ..
            } = &mut *catalog;
            let mut more = false;
            for id in projected.roots.values().flat_map(|refs| &refs.content) {
                if store
                    .get_doc(id)
                    .is_some_and(|entry| !entry.is_hydrated() && !entry.meta.trashed)
                    && probes.load_synced_doc(store, &mut checked_stamp, id)
                {
                    more = true;
                }
            }
            if !more {
                return loaded;
            }
            loaded = true;
        }
    }
}
