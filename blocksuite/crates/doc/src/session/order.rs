//! Registration order for document references and tie order for canvas elements.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::Arc,
};

use y_octo::{Any, PathSegment, SessionCommit, SessionReadValue, TypeIdentity, TypeTarget};

use super::{
    PageDocSession, SelectionSnapshot,
    v1_order::{MapParent, V1Order},
};
use crate::read::SurfaceRefRegistration;

#[derive(Default)]
pub(super) struct RegistrationOrder {
    frame_entries: Vec<(String, TypeIdentity)>,
    surface_entries: Vec<(String, TypeIdentity)>,
    pending_surface_baselines: BTreeSet<String>,
    pub(super) v1_order: V1Order,
    group_ids_by_surface: BTreeMap<String, GroupOrder>,
    published: Arc<SurfaceRefRegistration>,
    pub(super) raw_mutation: bool,
}

pub(super) enum SurfaceRefreshScope {
    None,
    Scoped(BTreeSet<String>),
    Full,
}

struct GroupOrder {
    map: TypeIdentity,
    entries: Vec<(String, TypeIdentity)>,
}

fn array_index(id: &str) -> u32 {
    if let Ok(value) = id.parse::<u32>()
        && id.as_bytes().first().is_some_and(u8::is_ascii_digit)
        && (value == 0 && id == "0" || !id.starts_with('0'))
    {
        return value;
    }
    u32::MAX
}

#[derive(Clone, Copy, PartialEq)]
enum Registration {
    Frame,
    Surface,
    Group,
    Other,
}

/// A key of a change, its new registration, and its identity until a registered entry takes it.
type KeyChange<'a> = (&'a str, Registration, Option<TypeIdentity>);

/// Update in place the entries that `changes` (sorted by key) registers as `kind`, remove the
/// entries of the other changed keys, and append the identities that no entry took to `added`
/// in key order.
fn apply_key_changes(
    entries: &mut Vec<(String, TypeIdentity)>,
    changes: &mut [KeyChange<'_>],
    kind: Registration,
    added: &mut Vec<(String, TypeIdentity)>,
) {
    entries.retain_mut(|(key, identity)| {
        let Ok(index) = changes.binary_search_by_key(&key.as_str(), |&(changed, ..)| changed)
        else {
            return true;
        };
        let (_, registration, next) = &mut changes[index];
        if *registration != kind {
            return false;
        }
        // Only the first entry of a key takes the new identity.
        if let Some(next) = next.take() {
            *identity = next;
        }
        true
    });
    added.extend(
        changes
            .iter_mut()
            .filter(|(_, registration, _)| *registration == kind)
            .filter_map(|(key, _, next)| next.take().map(|id| ((*key).to_owned(), id))),
    );
}

fn published_ids(previous: &Arc<[String]>, entries: &[(String, TypeIdentity)]) -> Arc<[String]> {
    if previous.iter().eq(entries.iter().map(|(key, _)| key)) {
        Arc::clone(previous)
    } else {
        entries.iter().map(|(key, _)| key.clone()).collect()
    }
}

impl RegistrationOrder {
    pub(super) fn can_filter_flavour(&self) -> bool {
        self.frame_entries.is_empty()
            && self.surface_entries.is_empty()
            && self.group_ids_by_surface.is_empty()
            && self.pending_surface_baselines.is_empty()
    }

    fn publish(&mut self) {
        let surface_id = self.surface_entries.first().map(|(key, _)| key);
        let groups = surface_id
            .and_then(|id| self.group_ids_by_surface.get(id))
            .map_or(&[][..], |group| group.entries.as_slice());
        let frame_ids = published_ids(&self.published.frame_ids, &self.frame_entries);
        let group_ids = published_ids(&self.published.group_ids, groups);
        if !Arc::ptr_eq(&self.published.frame_ids, &frame_ids)
            || self.published.surface_id.as_ref() != surface_id
            || !Arc::ptr_eq(&self.published.group_ids, &group_ids)
        {
            self.published = Arc::new(SurfaceRefRegistration {
                frame_ids,
                surface_id: surface_id.cloned(),
                group_ids,
            });
        }
    }
}

fn map_identity(value: Option<SessionReadValue>) -> Option<TypeIdentity> {
    match value {
        Some(SessionReadValue::Map(identity)) => Some(identity),
        _ => None,
    }
}

impl PageDocSession {
    pub(crate) fn surface_ref_registration(&self) -> Arc<SurfaceRefRegistration> {
        self.sync_raw_registration();
        Arc::clone(&self.registration_order.borrow().published)
    }

    // The public raw session can also write outside the page commit methods.
    pub(super) fn sync_raw_registration(&self) {
        if self.session.tx_depth() != 0 || !self.registration_order.borrow().raw_mutation {
            return;
        }
        let Ok(blocks) = self.session.read_map(&self.blocks_target) else {
            return;
        };
        let mut order = self.registration_order.borrow_mut();
        let keys: BTreeSet<_> = blocks.iter().map(|(id, _)| id.as_str()).collect();
        order
            .frame_entries
            .retain(|(id, _)| keys.contains(id.as_str()));
        order
            .surface_entries
            .retain(|(id, _)| keys.contains(id.as_str()));
        order
            .group_ids_by_surface
            .retain(|id, _| keys.contains(id.as_str()));
        self.sync_block_registrations(&mut order, keys);
        order.raw_mutation = false;
        order.publish();
    }

    pub(super) fn record_registration(&self, commits: &[y_octo::SessionCommit<SelectionSnapshot>]) {
        self.sync_raw_registration();
        let parents = self
            .registration_order
            .borrow_mut()
            .v1_order
            .flavour_parents
            .take();
        if let Some(parents) = parents {
            let paths: Option<Vec<_>> = parents
                .into_iter()
                .map(|id| {
                    let status = self.session.type_status(&TypeIdentity::Item(id));
                    status.path.filter(|_| status.alive)
                })
                .collect();
            if let Some(paths) = paths {
                let keys = paths
                    .iter()
                    .filter_map(|path| match path.segments.as_slice() {
                        [PathSegment::Key(key)] if path.root == "blocks" => Some(key.as_str()),
                        _ => None,
                    })
                    .collect();
                let mut order = self.registration_order.borrow_mut();
                self.sync_block_registrations(&mut order, keys);
                order.publish();
                return;
            }
        }
        let mut blocks = BTreeSet::new();
        let mut surfaces = BTreeMap::<&str, Option<BTreeSet<&str>>>::new();
        for change in commits.iter().flat_map(|commit| &commit.changed) {
            let Some(path) = &change.path else {
                continue;
            };
            if path.root != "blocks" {
                continue;
            }
            let has = |key: &str| change.keys.iter().any(|field| field == key);
            match path.segments.as_slice() {
                [] => blocks.extend(change.keys.iter().map(String::as_str)),
                [PathSegment::Key(id)] => {
                    if has("sys:flavour") {
                        blocks.insert(id);
                    }
                    if has("prop:elements") {
                        surfaces.insert(id, None);
                    }
                }
                [PathSegment::Key(id), PathSegment::Key(elements)]
                    if elements == "prop:elements" && has("value") =>
                {
                    surfaces.insert(id, None);
                }
                [
                    PathSegment::Key(id),
                    PathSegment::Key(elements),
                    PathSegment::Key(value),
                ] if elements == "prop:elements" && value == "value" => {
                    if let Some(keys) = surfaces.entry(id).or_insert_with(|| Some(BTreeSet::new()))
                    {
                        keys.extend(change.keys.iter().map(String::as_str));
                    }
                }
                [
                    PathSegment::Key(id),
                    PathSegment::Key(elements),
                    PathSegment::Key(value),
                    PathSegment::Key(element),
                ] if elements == "prop:elements" && value == "value" && has("type") => {
                    if let Some(keys) = surfaces.entry(id).or_insert_with(|| Some(BTreeSet::new()))
                    {
                        keys.insert(element);
                    }
                }
                _ => {}
            }
        }
        if blocks.is_empty() && surfaces.is_empty() {
            return;
        }
        let mut order = self.registration_order.borrow_mut();
        self.sync_block_registrations(&mut order, blocks);
        for (id, keys) in surfaces {
            if order
                .surface_entries
                .iter()
                .any(|(registered, _)| registered == id)
            {
                order.pending_surface_baselines.insert(id.to_owned());
                self.sync_group_registrations(&mut order, id, keys);
            }
        }
        order.publish();
    }

    fn sync_block_registrations(&self, order: &mut RegistrationOrder, keys: BTreeSet<&str>) {
        // `keys` iterates in ascending order, so `changes` is sorted for binary search.
        let mut changes: Vec<KeyChange<'_>> = keys
            .into_iter()
            .map(|key| {
                let block = map_identity(self.map_value(&self.blocks_target, key));
                let flavour = block.as_ref().and_then(|id| {
                    self.map_value(&TypeTarget::Identity(id.clone()), "sys:flavour")
                });
                let registration = match flavour {
                    Some(SessionReadValue::Any(Any::String(flavour))) => match flavour.as_str() {
                        "affine:frame" => Registration::Frame,
                        "affine:surface" => Registration::Surface,
                        _ => Registration::Other,
                    },
                    _ => Registration::Other,
                };
                (key, registration, block)
            })
            .collect();
        let mut added_frames = Vec::new();
        let mut added_surfaces = Vec::new();
        apply_key_changes(
            &mut order.frame_entries,
            &mut changes,
            Registration::Frame,
            &mut added_frames,
        );
        apply_key_changes(
            &mut order.surface_entries,
            &mut changes,
            Registration::Surface,
            &mut added_surfaces,
        );
        for &(key, registration, _) in &changes {
            if registration == Registration::Surface {
                order.pending_surface_baselines.insert(key.to_owned());
                self.sync_group_registrations(order, key, None);
            } else {
                order.pending_surface_baselines.remove(key);
                order.group_ids_by_surface.remove(key);
            }
        }
        if added_frames.is_empty() && added_surfaces.is_empty() {
            return;
        }
        let parent = MapParent::Root("blocks".into());
        for (entries, mut added) in [
            (&mut order.frame_entries, added_frames),
            (&mut order.surface_entries, added_surfaces),
        ] {
            if !added.is_empty() {
                order
                    .v1_order
                    .rank_new(&parent, &mut added, self.client_id());
                entries.extend(added);
                crate::wasm_sort::sort_by_key(entries, |(key, _)| array_index(key));
            }
        }
    }

    fn sync_group_registrations(
        &self,
        order: &mut RegistrationOrder,
        surface_id: &str,
        keys: Option<BTreeSet<&str>>,
    ) {
        let target = TypeTarget::Path(
            y_octo::TypePath::root("blocks")
                .key(surface_id)
                .key("prop:elements"),
        );
        let Some(map) = map_identity(self.map_value(&target, "value")) else {
            order.group_ids_by_surface.remove(surface_id);
            return;
        };
        let target = TypeTarget::Identity(map.clone());
        let bucket = order
            .group_ids_by_surface
            .entry(surface_id.to_owned())
            .or_insert_with(|| GroupOrder {
                map: map.clone(),
                entries: Vec::new(),
            });
        let group_identity = |value| {
            let id = map_identity(value)?;
            matches!(
                self.map_value(&TypeTarget::Identity(id.clone()), "type"),
                Some(SessionReadValue::Any(Any::String(kind))) if kind == "group"
            )
            .then_some(id)
        };

        let mut added = Vec::new();
        if let Some(keys) = keys
            && bucket.map == map
        {
            let mut changes: Vec<KeyChange<'_>> = keys
                .into_iter()
                .map(|key| {
                    let id = group_identity(self.map_value(&target, key));
                    let registration = match id {
                        Some(_) => Registration::Group,
                        None => Registration::Other,
                    };
                    (key, registration, id)
                })
                .collect();
            apply_key_changes(
                &mut bucket.entries,
                &mut changes,
                Registration::Group,
                &mut added,
            );
        } else {
            let Ok(entries) = self.session.read_map(&target) else {
                return;
            };
            if bucket.map != map {
                bucket.map = map;
                bucket.entries.clear();
            }
            let mut groups: BTreeMap<_, _> = entries
                .into_iter()
                .filter_map(|(key, value)| Some((key, group_identity(Some(value))?)))
                .collect();
            bucket.entries.retain_mut(|(key, identity)| {
                if let Some(next) = groups.remove(key) {
                    *identity = next;
                    true
                } else {
                    false
                }
            });
            added.extend(groups);
        }
        if !added.is_empty() {
            let parent = match &bucket.map {
                TypeIdentity::Item(id) => MapParent::Item(*id),
                TypeIdentity::Root(name) => MapParent::Root(name.as_str().into()),
            };
            order
                .v1_order
                .rank_new(&parent, &mut added, self.client_id());
            bucket.entries.extend(added);
        }
    }

    fn map_value(&self, target: &TypeTarget, key: &str) -> Option<SessionReadValue> {
        self.session.get_map_value(target, key).ok().flatten()
    }
}

// Canvas paint order has its own tie rules. Reference registration does not use this cache.
impl PageDocSession {
    /// Update and return per-surface first-integration key order for `prop:elements.value`,
    /// preserving established order for surviving keys and appending newly integrated keys
    /// sorted by `(Reverse(id.client), id.clock)` from `TypeIdentity::Item(id)` to match
    /// Yjs 13.6.21 merged update encoding order (higher client IDs first, ascending clock per client).
    pub(crate) fn refresh_surface_element_order(
        &self,
        surface_id: &str,
        entries: &[(String, SessionReadValue)],
    ) -> Vec<String> {
        self.refresh_surface_order_in_place(surface_id, entries);
        self.surface_element_order
            .borrow()
            .get(surface_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Update the order of `surface_id` in place as `refresh_surface_element_order` does.
    /// Return `true` when the surface had no order yet or its order changed.
    fn refresh_surface_order_in_place(
        &self,
        surface_id: &str,
        entries: &[(String, SessionReadValue)],
    ) -> bool {
        // Each key with its tie order and whether the current order already holds it.
        let mut present: Vec<(&str, (u64, u64), bool)> = entries
            .iter()
            .map(|(k, v)| {
                let key_order = match v {
                    SessionReadValue::Map(TypeIdentity::Item(id)) => (id.client, id.clock),
                    _ => (0, u64::MAX),
                };
                (k.as_str(), key_order, false)
            })
            .collect();
        crate::wasm_sort::sort_by_key(&mut present, |&(k, ..)| k);
        // Keep the last value of a repeated key, as a map built from `entries` does.
        present.dedup_by(|later, earlier| {
            let same = later.0 == earlier.0;
            if same {
                earlier.1 = later.1;
            }
            same
        });
        let sort_added = |added: &mut Vec<(&str, (u64, u64), bool)>| {
            crate::wasm_sort::sort_unstable_by_key(added, |&(k, (client, clock), _)| {
                (Reverse(client), clock, k)
            });
        };
        let mut map = self.surface_element_order.borrow_mut();
        let Some(order) = map.get_mut(surface_id) else {
            sort_added(&mut present);
            let order = present.into_iter().map(|(k, ..)| k.to_owned()).collect();
            map.insert(surface_id.to_owned(), order);
            return true;
        };
        let len = order.len();
        order.retain(|k| {
            let found = present.binary_search_by_key(&k.as_str(), |&(p, ..)| p);
            if let Ok(index) = found {
                present[index].2 = true;
            }
            found.is_ok()
        });
        let removed = order.len() != len;
        // The order holds each key once, so equal lengths mean the same key set.
        if order.len() == present.len() {
            return removed;
        }
        present.retain(|&(.., held)| !held);
        sort_added(&mut present);
        order.extend(present.into_iter().map(|(k, ..)| k.to_owned()));
        true
    }

    /// Lock baseline element order for local surfaces before integrating a remote update.
    pub(super) fn ensure_surface_order_baselines(&self, raw_was_dirty: bool) {
        if raw_was_dirty {
            return self.refresh_all_surface_orders();
        }
        let to_refresh: Vec<_> = {
            let order = self.registration_order.borrow();
            if order.surface_entries.is_empty() {
                return;
            }
            let existing = self.surface_element_order.borrow();
            order
                .surface_entries
                .iter()
                .filter(|(s, _)| {
                    order.pending_surface_baselines.contains(s) || !existing.contains_key(s)
                })
                .cloned()
                .collect()
        };
        if !to_refresh.is_empty() {
            self.registration_order
                .borrow_mut()
                .pending_surface_baselines
                .clear();
            for (sid, ident) in to_refresh {
                if let Some(entries) = self.read_surface_element_entries(&ident) {
                    self.refresh_surface_order_in_place(&sid, &entries);
                }
            }
        }
    }

    /// Classify which surfaces need `surface_element_order` refreshed after `commits`.
    pub(super) fn classify_surface_refresh(
        &self,
        commits: &[y_octo::SessionCommit<SelectionSnapshot>],
        raw_was_dirty: bool,
    ) -> SurfaceRefreshScope {
        if raw_was_dirty {
            return SurfaceRefreshScope::Full;
        }
        let order = self.registration_order.borrow();
        let existing = self.surface_element_order.borrow();
        let surfaces = order.surface_entries.as_slice();
        let multiple = (surfaces.len() > 1).then(|| {
            surfaces
                .iter()
                .map(|(id, _)| id.as_str())
                .collect::<HashSet<_>>()
        });
        let is_known_surface = |id: &str| {
            existing.contains_key(id)
                || match &multiple {
                    Some(ids) => ids.contains(id),
                    None => surfaces.first().is_some_and(|(key, _)| key == id),
                }
        };
        let Some(scoped) = surface_refresh_candidates(commits, is_known_surface) else {
            return SurfaceRefreshScope::Full;
        };
        if scoped.is_empty() {
            SurfaceRefreshScope::None
        } else {
            SurfaceRefreshScope::Scoped(scoped.into_iter().map(str::to_owned).collect())
        }
    }

    /// Refresh `surface_element_order` for one `block_id` without scanning all `blocks`.
    pub(super) fn refresh_scoped_surface_order(&self, block_id: &str) -> bool {
        let ident = {
            let mut order = self.registration_order.borrow_mut();
            order.pending_surface_baselines.remove(block_id);
            order
                .surface_entries
                .iter()
                .find(|(id, _)| id == block_id)
                .map(|(_, i)| i.clone())
        };
        if let Some(ident) = ident
            && let Some(entries) = self.read_surface_element_entries(&ident)
        {
            return self.refresh_surface_order_in_place(block_id, &entries);
        }
        self.surface_element_order
            .borrow_mut()
            .remove(block_id)
            .is_some()
    }

    fn read_surface_element_entries(
        &self,
        ident: &TypeIdentity,
    ) -> Option<Vec<(String, SessionReadValue)>> {
        let elems =
            map_identity(self.map_value(&TypeTarget::Identity(ident.clone()), "prop:elements"))?;
        let value = map_identity(self.map_value(&TypeTarget::Identity(elems), "value"))?;
        self.session.read_map(&TypeTarget::Identity(value)).ok()
    }

    /// Refresh per-surface element orders across all `affine:surface` blocks currently in `blocks`.
    pub(super) fn refresh_all_surface_orders(&self) {
        let Ok(blocks) = self.session.read_map(&self.blocks_target) else {
            return;
        };
        let mut live = BTreeSet::new();
        for (block_id, value) in blocks {
            let SessionReadValue::Map(ident) = value else {
                continue;
            };
            let is_surface = matches!(
                self.map_value(&TypeTarget::Identity(ident.clone()), "sys:flavour"),
                Some(SessionReadValue::Any(Any::String(f))) if f == "affine:surface"
            );
            if is_surface && let Some(entries) = self.read_surface_element_entries(&ident) {
                self.refresh_surface_order_in_place(&block_id, &entries);
                live.insert(block_id);
            }
        }
        self.surface_element_order
            .borrow_mut()
            .retain(|id, _| live.contains(id));
        self.registration_order
            .borrow_mut()
            .pending_surface_baselines
            .clear();
    }

    pub(super) fn refresh_surfaces_for_commits(
        &mut self,
        commits: &[y_octo::SessionCommit<SelectionSnapshot>],
        raw_was_dirty: bool,
    ) {
        match self.classify_surface_refresh(commits, raw_was_dirty) {
            SurfaceRefreshScope::None => {}
            SurfaceRefreshScope::Scoped(ids) => {
                for id in ids {
                    if self.refresh_scoped_surface_order(&id) {
                        self.snapshot_cache.get_mut().mark_dirty(&id);
                    }
                }
            }
            SurfaceRefreshScope::Full => self.refresh_all_surface_orders_and_mark_cache(),
        }
    }

    pub(super) fn refresh_surfaces_after_history(
        &mut self,
        commits: &[y_octo::SessionCommit<SelectionSnapshot>],
        raw_was_dirty: bool,
    ) {
        if raw_was_dirty {
            return self.refresh_all_surface_orders_and_mark_cache();
        }
        let scoped = match self.classify_surface_refresh(commits, false) {
            SurfaceRefreshScope::Full => {
                return self.refresh_all_surface_orders_and_mark_cache();
            }
            SurfaceRefreshScope::None => None,
            SurfaceRefreshScope::Scoped(ids) => Some(ids),
        };
        let has_extra = {
            let order = self.registration_order.borrow();
            let existing = self.surface_element_order.borrow();
            !order.pending_surface_baselines.is_empty()
                || existing
                    .keys()
                    .any(|id| !order.surface_entries.iter().any(|(r, _)| r == id))
        };
        if scoped.is_none() && !has_extra {
            return;
        }
        let mut ids = scoped.unwrap_or_default();
        if has_extra {
            let order = self.registration_order.borrow();
            let existing = self.surface_element_order.borrow();
            ids.extend(order.pending_surface_baselines.iter().cloned());
            for id in existing.keys() {
                if !order.surface_entries.iter().any(|(r, _)| r == id) {
                    ids.insert(id.clone());
                }
            }
        }
        for id in ids {
            if self.refresh_scoped_surface_order(&id) {
                self.snapshot_cache.get_mut().mark_dirty(&id);
            }
        }
    }

    fn refresh_all_surface_orders_and_mark_cache(&mut self) {
        let surface_orders_before = self
            .snapshot_cache
            .get_mut()
            .is_initialized()
            .then(|| self.surface_element_order.borrow().clone());
        self.refresh_all_surface_orders();
        if let Some(before) = surface_orders_before {
            let after = self.surface_element_order.borrow();
            let cache = self.snapshot_cache.get_mut();
            for (id, order) in after.iter() {
                if before.get(id) != Some(order) {
                    cache.mark_dirty(id);
                }
            }
            for id in before.keys() {
                if !after.contains_key(id) {
                    cache.mark_dirty(id);
                }
            }
        }
    }
}

fn surface_refresh_candidates(
    commits: &[SessionCommit<SelectionSnapshot>],
    is_known_surface: impl Fn(&str) -> bool,
) -> Option<BTreeSet<&str>> {
    let mut candidates = BTreeSet::new();
    for commit in commits {
        if commit.changed.is_empty() {
            return None;
        }
        for change in &commit.changed {
            let path = change.path.as_ref()?;
            if path.root != "blocks" {
                continue;
            }
            let empty = change.keys.is_empty();
            let has = |k: &str| change.keys.iter().any(|field| field == k);
            use PathSegment::{Index, Key};
            match path.segments.as_slice() {
                [] if empty => return None,
                [] => candidates.extend(
                    change
                        .keys
                        .iter()
                        .filter(|id| is_known_surface(id))
                        .map(String::as_str),
                ),
                [Index(_), ..] | [Key(_), Index(_), ..] => return None,
                [Key(_), Key(p), Index(_), ..] if p == "prop:elements" => return None,
                [Key(_)] if empty => return None,
                [Key(_), Key(p)] if p == "prop:elements" && empty => return None,
                [Key(_), Key(p), Key(v)] if p == "prop:elements" && v == "value" && empty => {
                    return None;
                }
                [Key(id)] if has("sys:flavour") || has("prop:elements") => {
                    if is_known_surface(id) {
                        candidates.insert(id.as_str());
                    }
                }
                [Key(id), Key(p)] if p == "prop:elements" && has("value") => {
                    if is_known_surface(id) {
                        candidates.insert(id.as_str());
                    }
                }
                [Key(id), Key(p), Key(v)] if p == "prop:elements" && v == "value" => {
                    if is_known_surface(id) {
                        candidates.insert(id.as_str());
                    }
                }
                _ => {}
            }
        }
    }
    Some(candidates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DocResult,
        schema::{BlockSpec, SurfaceElementSpec},
    };

    fn add_frame(page: &mut PageDocSession, id: &str, now_ms: u64) -> DocResult {
        page.add_block(
            id,
            BlockSpec::Frame {
                title: id.into(),
                xywh: None,
                presentation_index: None,
            },
            None,
            None,
            now_ms,
        )?;
        Ok(())
    }

    fn add_group(page: &mut PageDocSession, surface: &str, id: &str, index: &str) -> DocResult {
        page.add_surface_element(
            surface,
            id,
            index,
            SurfaceElementSpec::Group {
                seed: 1,
                title: id.into(),
                children: vec![],
            },
            0,
        )?;
        Ok(())
    }

    #[test]
    fn frame_registration_keeps_local_batch_order_and_enumerates_array_indices() -> DocResult {
        let mut page = PageDocSession::new("page", 42)?;
        page.structural_edit(0, |page| {
            for id in [
                "B",
                "A",
                "10",
                "2",
                "02",
                "4294967295",
                "4294967294",
                "+1",
                "00",
            ] {
                add_frame(page, id, 0)?;
            }
            Ok(())
        })?;
        let snapshot = page.read_page_snapshot()?;
        assert_eq!(snapshot.detached.len(), 9);
        assert_eq!(
            snapshot.surface_ref_registration.frame_ids.as_ref(),
            [
                "2",
                "10",
                "4294967294",
                "B",
                "A",
                "02",
                "4294967295",
                "+1",
                "00"
            ]
        );
        Ok(())
    }

    #[test]
    fn batched_registration_updates_removes_and_appends_mixed_keys_like_a_cold_replica() -> DocResult
    {
        use crate::schema::ParagraphType;

        let mut page = PageDocSession::new("page", 42)?;
        page.add_block("surface", BlockSpec::Surface, None, None, 1)?;
        let frames: Vec<String> = (0..12).map(|i| format!("f{i:02}")).collect();
        let groups: Vec<String> = (0..10).map(|i| format!("g{i:02}")).collect();
        page.structural_edit(2, |page| {
            for id in &frames {
                add_frame(page, id, 2)?;
            }
            for id in &groups {
                add_group(page, "surface", id, "a0")?;
            }
            Ok(())
        })?;
        page.stop_capturing()?;
        page.structural_edit(3, |page| {
            let blocks = page.blocks_target.clone();
            for id in ["f01", "f05", "f09"] {
                page.session.map_remove(&blocks, id)?;
            }
            let frame = BlockSpec::Frame {
                title: "Replacement".into(),
                xywh: None,
                presentation_index: None,
            };
            page.session.map_set(
                &blocks,
                "f03".into(),
                y_octo::SessionValue::Map(frame.into_yblock_entries("f03")),
            )?;
            let paragraph = BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "x".into(),
            };
            page.session.map_set(
                &blocks,
                "f07".into(),
                y_octo::SessionValue::Map(paragraph.into_yblock_entries("f07")),
            )?;
            add_frame(page, "n2", 3)?;
            add_frame(page, "n1", 3)?;
            for id in ["g02", "g06"] {
                page.remove_surface_element("surface", id, 3)?;
            }
            add_group(page, "surface", "g04", "a1")?;
            add_group(page, "surface", "h2", "a0")?;
            add_group(page, "surface", "h1", "a0")
        })?;
        let registration = page.read_page_snapshot()?.surface_ref_registration;
        assert_eq!(
            registration.frame_ids.as_ref(),
            [
                "f00", "f02", "f03", "f04", "f06", "f08", "f10", "f11", "n2", "n1"
            ]
        );
        assert_eq!(
            registration.group_ids.as_ref(),
            [
                "g00", "g01", "g03", "g04", "g05", "g07", "g08", "g09", "h2", "h1"
            ]
        );
        let mut cold = PageDocSession::new("page", 43)?;
        cold.apply_remote_update_v1(&page.encode_update_v1()?)?;
        assert_eq!(
            registration,
            cold.read_page_snapshot()?.surface_ref_registration
        );
        Ok(())
    }

    #[test]
    fn surface_order_in_place_matches_reference_order_and_change_flag() -> DocResult {
        fn reference(
            order: &mut BTreeMap<String, Vec<String>>,
            surface_id: &str,
            entries: &[(String, SessionReadValue)],
        ) -> bool {
            let before = order.get(surface_id).cloned();
            let present: BTreeMap<&str, (u64, u64)> = entries
                .iter()
                .map(|(k, v)| match v {
                    SessionReadValue::Map(TypeIdentity::Item(id)) => {
                        (k.as_str(), (id.client, id.clock))
                    }
                    _ => (k.as_str(), (0, u64::MAX)),
                })
                .collect();
            let order = order.entry(surface_id.to_owned()).or_default();
            order.retain(|k| present.contains_key(k.as_str()));
            let existing: BTreeSet<String> = order.iter().cloned().collect();
            let mut added: Vec<_> = present
                .into_iter()
                .filter(|(k, _)| !existing.contains(*k))
                .collect();
            added.sort_by(|a, b| {
                b.1.0
                    .cmp(&a.1.0)
                    .then_with(|| a.1.1.cmp(&b.1.1))
                    .then_with(|| a.0.cmp(b.0))
            });
            order.extend(added.into_iter().map(|(k, _)| k.to_owned()));
            before.as_ref() != Some(order)
        }
        let item = |key: &str, client: u64, clock: u64| {
            (
                key.to_owned(),
                SessionReadValue::Map(TypeIdentity::Item(y_octo::Id::new(client, clock))),
            )
        };
        let other = |key: &str| (key.to_owned(), SessionReadValue::Any(Any::Null));

        let page = PageDocSession::new("order", 1)?;
        // Steps on one surface: entries, expected order, expected change flag.
        let steps: Vec<(Vec<(String, SessionReadValue)>, &[&str], bool)> = vec![
            (vec![], &[], true),
            (vec![], &[], false),
            (
                vec![
                    item("a", 1, 5),
                    item("b", 9, 7),
                    item("c", 9, 2),
                    other("d"),
                ],
                &["c", "b", "a", "d"],
                true,
            ),
            (
                vec![
                    item("a", 1, 6),
                    item("b", 9, 7),
                    item("c", 9, 2),
                    other("d"),
                ],
                &["c", "b", "a", "d"],
                false,
            ),
            (
                vec![
                    item("a", 1, 5),
                    item("e", 1, 1),
                    item("c", 9, 2),
                    other("d"),
                ],
                &["c", "a", "d", "e"],
                true,
            ),
            (
                vec![item("a", 1, 5), item("c", 9, 2), other("d")],
                &["c", "a", "d"],
                true,
            ),
            (
                vec![
                    item("x", 1, 1),
                    item("x", 7, 1),
                    item("y", 3, 1),
                    item("a", 1, 5),
                ],
                &["a", "x", "y"],
                true,
            ),
        ];
        let mut expected_map = BTreeMap::new();
        for (index, (entries, order, changed)) in steps.iter().enumerate() {
            assert_eq!(
                page.refresh_surface_order_in_place("s", entries),
                *changed,
                "step {index}"
            );
            assert!(reference(&mut expected_map, "s", entries) == *changed);
            assert_eq!(
                page.surface_element_order.borrow()["s"],
                *order,
                "step {index}"
            );
        }

        // Random add, remove, and identity changes against the reference.
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |bound: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % bound
        };
        let mut live: BTreeMap<u64, (u64, u64)> = BTreeMap::new();
        for round in 0..300 {
            for _ in 0..next(6) {
                let key = next(64);
                match next(3) {
                    0 => drop(live.remove(&key)),
                    _ => drop(live.insert(key, (next(4), next(1000)))),
                }
            }
            let mut entries: Vec<_> = live
                .iter()
                .map(|(key, &(client, clock))| item(&format!("k{key}"), client, clock))
                .collect();
            if round % 7 == 0 {
                entries.push(item("k1", next(4), next(1000)));
            }
            let surface = ["s1", "s2"][round % 2];
            assert_eq!(
                page.refresh_surface_order_in_place(surface, &entries),
                reference(&mut expected_map, surface, &entries),
                "round {round}"
            );
            assert_eq!(
                page.surface_element_order.borrow()[surface],
                expected_map[surface],
                "round {round}"
            );
        }
        Ok(())
    }

    #[test]
    fn cold_registration_and_materialized_tree_match_the_source() -> DocResult {
        use crate::schema::ParagraphType;

        let mut source = PageDocSession::new("cold", 1)?;
        source.untracked_edit(|page| {
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Page".into(),
                },
                None,
                None,
                0,
            )?;
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                0,
            )?;
            page.add_block(
                "p",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Hi".into(),
                },
                Some("note"),
                None,
                0,
            )?;
            for (surface, frame, groups) in [
                ("z-surface", "z-frame", ["z", "a"]),
                ("a-surface", "a-frame", ["q", "b"]),
            ] {
                page.add_block(surface, BlockSpec::Surface, Some("root"), None, 0)?;
                add_frame(page, frame, 0)?;
                for group in groups {
                    add_group(page, surface, group, "a0")?;
                }
            }
            Ok(())
        })?;
        source.refresh_all_surface_orders();
        let mut loaded = PageDocSession::new("cold", 2)?;
        loaded.apply_remote_update_v1(&source.encode_update_v1()?)?;
        let expected = source.export_doc_json()?;
        assert_eq!(loaded.export_doc_json()?, expected);
        assert_eq!(loaded.encode_update_v1()?, source.encode_update_v1()?);
        assert_eq!(
            *loaded.surface_element_order.borrow(),
            *source.surface_element_order.borrow()
        );
        let snapshot = loaded.read_page_snapshot()?;
        assert_eq!(snapshot, source.read_page_snapshot()?);
        assert_eq!(
            snapshot.surface_ref_registration.frame_ids.as_ref(),
            ["z-frame", "a-frame"]
        );
        assert_eq!(
            snapshot.surface_ref_registration.group_ids.as_ref(),
            ["z", "a"]
        );
        for (id, obj) in expected["blocks"].as_object().unwrap() {
            let props: BTreeMap<_, _> = obj
                .as_object()
                .unwrap()
                .iter()
                .filter(|(key, _)| key.starts_with("prop:"))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            assert_eq!(
                snapshot.materialized_props(snapshot.block(id).unwrap()),
                props,
                "{id}"
            );
        }
        Ok(())
    }

    #[test]
    fn group_registration_uses_first_surface_and_keeps_canvas_order_separate() -> DocResult {
        let mut page = PageDocSession::new("page", 42)?;
        page.add_block("page", BlockSpec::Page { title: "".into() }, None, None, 0)?;
        for id in ["z-surface", "a-surface"] {
            page.add_block(id, BlockSpec::Surface, Some("page"), Some(0), 0)?;
        }
        page.structural_edit(2, |page| {
            add_group(page, "z-surface", "10", "a1")?;
            add_group(page, "z-surface", "2", "a0")?;
            add_group(page, "a-surface", "other", "a0")
        })?;
        let snapshot = page.read_page_snapshot()?;
        let registration = snapshot.surface_ref_registration;
        assert_eq!(registration.surface_id.as_deref(), Some("z-surface"));
        assert_eq!(registration.group_ids.as_ref(), ["10", "2"]);
        let Some(crate::read::BlockContent::Surface { elements, .. }) = page
            .read_page_snapshot()?
            .block("z-surface")
            .map(|node| node.content.clone())
        else {
            panic!("missing surface");
        };
        assert_eq!(
            elements.iter().map(|el| el.id.as_str()).collect::<Vec<_>>(),
            ["2", "10"]
        );

        page.delete_block_subtree("page", "z-surface", 10)?;
        let second = page.read_page_snapshot()?;
        assert_eq!(
            second.surface_ref_registration.surface_id.as_deref(),
            Some("a-surface")
        );
        assert_eq!(
            second.surface_ref_registration.group_ids.as_ref(),
            ["other"]
        );
        Ok(())
    }

    #[test]
    fn incremental_v1_replicas_follow_registration_through_rename_rebuild_and_history() -> DocResult
    {
        let mut page = PageDocSession::new("page", 42)?;
        let mut replica = PageDocSession::new("page", 43)?;
        let mut sync = |source: &PageDocSession, frames: &[&str], groups: &[&str]| -> DocResult {
            replica.apply_remote_update_v1(
                &source.encode_diff_v1(&replica.encode_state_vector_v1()?)?,
            )?;
            let registration = source.read_page_snapshot()?.surface_ref_registration;
            assert_eq!(
                registration,
                replica.read_page_snapshot()?.surface_ref_registration
            );
            assert_eq!(registration.frame_ids.as_ref(), frames);
            assert_eq!(registration.group_ids.as_ref(), groups);
            Ok(())
        };
        page.add_block("surface", BlockSpec::Surface, None, None, 1)?;
        sync(&page, &[], &[])?;
        add_frame(&mut page, "B", 1000)?;
        sync(&page, &["B"], &[])?;
        add_frame(&mut page, "A", 2000)?;
        sync(&page, &["B", "A"], &[])?;
        page.structural_edit(2100, |page| {
            let frame = BlockSpec::Frame {
                title: "Replacement".into(),
                xywh: None,
                presentation_index: None,
            };
            let blocks = page.blocks_target.clone();
            page.session.map_set(
                &blocks,
                "B".into(),
                y_octo::SessionValue::Map(frame.into_yblock_entries("B")),
            )?;
            Ok(())
        })?;
        sync(&page, &["B", "A"], &[])?;

        add_group(&mut page, "surface", "10", "a1")?;
        sync(&page, &["B", "A"], &["10"])?;
        page.stop_capturing()?;
        add_group(&mut page, "surface", "2", "a0")?;
        sync(&page, &["B", "A"], &["10", "2"])?;

        let before = page.read_page_snapshot()?;
        page.insert_text("B", "prop:title", 1, " renamed", 3000)?;
        page.set_surface_element_text("surface", "10", "title", "Renamed", 4000)?;
        sync(&page, &["B", "A"], &["10", "2"])?;
        let renamed = page.read_page_snapshot()?;
        assert!(Arc::ptr_eq(
            &before.surface_ref_registration,
            &renamed.surface_ref_registration
        ));

        page.remove_surface_element("surface", "10", 5000)?;
        sync(&page, &["B", "A"], &["2"])?;
        page.undo()?;
        sync(&page, &["B", "A"], &["2", "10"])?;
        page.redo()?;
        sync(&page, &["B", "A"], &["2"])?;
        page.stop_capturing()?;
        add_group(&mut page, "surface", "10", "a1")?;
        sync(&page, &["B", "A"], &["2", "10"])?;
        Ok(())
    }
    #[test]
    fn astra_remote_paste_into_existing_page() -> DocResult {
        let mut writer = PageDocSession::new("test", 111)?;
        let mut peer = PageDocSession::new("test", 222)?;
        writer.add_block("page", BlockSpec::Page { title: "".into() }, None, None, 0)?;
        writer.add_block("surface", BlockSpec::Surface, Some("page"), None, 1)?;
        let init = writer.encode_update_v1()?;
        peer.apply_remote_update_v1(&init)?;
        writer.structural_edit(2, |p| {
            add_frame(p, "frame-Z", 2)?;
            add_frame(p, "frame-A", 2)?;
            add_group(p, "surface", "group-Z", "a1")?;
            add_group(p, "surface", "group-A", "a0")
        })?;
        let update = writer.encode_diff_v1(&peer.encode_state_vector_v1()?)?;
        peer.apply_remote_update_v1(&update)?;
        let full = writer.encode_update_v1()?;
        let mut reopened = PageDocSession::new("test", 333)?;
        reopened.apply_remote_update_v1(&full)?;
        for (label, page) in [
            ("writer", &writer),
            ("live-peer", &peer),
            ("reopened", &reopened),
        ] {
            let s = page.read_page_snapshot()?;
            let r = s.surface_ref_registration;
            assert_eq!(r.frame_ids.as_ref(), ["frame-Z", "frame-A"], "{label}");
            assert_eq!(r.group_ids.as_ref(), ["group-Z", "group-A"], "{label}");
        }
        Ok(())
    }

    #[test]
    fn astra_v1_bytes_preserve_live_replayed_and_cold_registration() -> DocResult {
        let initial = include_bytes!("fixtures/initial.bin");
        let delta = include_bytes!("fixtures/delta.bin");
        let full = include_bytes!("fixtures/full.bin");
        let mut peer = PageDocSession::new("test", 222)?;
        peer.apply_remote_update_v1(initial)?;
        let before = peer.surface_ref_registration();
        assert!(before.frame_ids.is_empty());
        assert!(before.group_ids.is_empty());
        let mut cold = PageDocSession::new("test", 333)?;
        for (page, update) in [(&mut peer, delta.as_slice()), (&mut cold, full.as_slice())] {
            for _ in 0..2 {
                page.apply_remote_update_v1(update)?;
                let order = page.surface_ref_registration();
                assert_eq!(order.frame_ids.as_ref(), ["frame-Z", "frame-A"]);
                assert_eq!(order.group_ids.as_ref(), ["group-Z", "group-A"]);
            }
        }
        Ok(())
    }

    #[test]
    fn cross_author_v1_order_follows_origin_left_only_when_present() -> DocResult {
        let mut seed = PageDocSession::new("test", 333)?;
        seed.add_block("surface", BlockSpec::Surface, None, None, 0)?;
        let initial = seed.encode_update_v1()?;
        let base = seed.encode_state_vector_v1()?;
        for causal in [false, true] {
            let mut a = PageDocSession::new("test", 111)?;
            let mut b = PageDocSession::new("test", 222)?;
            a.apply_remote_update_v1(&initial)?;
            b.apply_remote_update_v1(&initial)?;
            let sequence = TypeTarget::Path(
                y_octo::TypePath::root("blocks")
                    .key("surface")
                    .key("sys:children"),
            );
            a.structural_edit(1, |page| {
                add_frame(page, "frame-A", 1)?;
                add_group(page, "surface", "group-A", "a1")?;
                page.session.array_insert(
                    &sequence,
                    0,
                    vec![y_octo::SessionValue::Any(Any::String("A".into()))],
                )?;
                Ok(())
            })?;
            let a_delta = a.encode_diff_v1(&base)?;
            if causal {
                b.apply_remote_update_v1(&a_delta)?;
            }
            let before_b = b.encode_state_vector_v1()?;
            b.structural_edit(2, |page| {
                page.session.array_insert(
                    &sequence,
                    u64::from(causal),
                    vec![y_octo::SessionValue::Any(Any::String("B".into()))],
                )?;
                add_frame(page, "frame-B", 2)?;
                add_group(page, "surface", "group-B", "a0")
            })?;
            let b_delta = b.encode_diff_v1(&before_b)?;
            let full = crate::crdt_v1::merge_crdt_updates_v1(&[&initial, &a_delta, &b_delta])?;
            let mut cold = PageDocSession::new("test", 444)?;
            cold.apply_remote_update_v1(&full)?;
            let registration = cold.read_page_snapshot()?.surface_ref_registration;
            let (frames, groups) = if causal {
                (["frame-A", "frame-B"], ["group-A", "group-B"])
            } else {
                (["frame-B", "frame-A"], ["group-B", "group-A"])
            };
            assert_eq!(registration.frame_ids.as_ref(), frames, "causal={causal}");
            assert_eq!(registration.group_ids.as_ref(), groups, "causal={causal}");
            if let Some(dir) = std::env::var_os("V1_ORDER_FIXTURES") {
                let name = if causal {
                    "causal.bin"
                } else {
                    "independent.bin"
                };
                std::fs::write(std::path::PathBuf::from(dir).join(name), full).unwrap();
            }
        }
        Ok(())
    }

    #[test]
    fn out_of_order_v1_retries_pending_after_the_missing_prefix() -> DocResult {
        let mut writer = PageDocSession::new("test", 111)?;
        let mut peer = PageDocSession::new("test", 222)?;
        writer.add_block("surface", BlockSpec::Surface, None, None, 0)?;
        peer.apply_remote_update_v1(&writer.encode_update_v1()?)?;
        let base = writer.encode_state_vector_v1()?;
        writer.structural_edit(1, |page| {
            add_frame(page, "frame-Z", 1)?;
            add_group(page, "surface", "group-Z", "a1")
        })?;
        let prefix = writer.encode_diff_v1(&base)?;
        let midpoint = writer.encode_state_vector_v1()?;
        writer.structural_edit(2, |page| {
            add_frame(page, "frame-A", 2)?;
            add_group(page, "surface", "group-A", "a0")
        })?;
        let tail = writer.encode_diff_v1(&midpoint)?;
        for _ in 0..2 {
            peer.apply_remote_update_v1(&tail)?;
            let pending = peer.surface_ref_registration();
            assert!(pending.frame_ids.is_empty());
            assert!(pending.group_ids.is_empty());
        }
        peer.apply_remote_update_v1(&prefix)?;
        assert_eq!(
            peer.surface_ref_registration().frame_ids.as_ref(),
            ["frame-Z", "frame-A"]
        );
        assert_eq!(
            peer.surface_ref_registration().group_ids.as_ref(),
            ["group-Z", "group-A"]
        );
        Ok(())
    }

    #[test]
    fn later_array_index_precedes_text_ids_and_recreated_frame_moves_to_tail() -> DocResult {
        let mut writer = PageDocSession::new("test", 111)?;
        let mut peer = PageDocSession::new("test", 222)?;
        add_frame(&mut writer, "frame-Z", 1)?;
        peer.apply_remote_update_v1(&writer.encode_update_v1()?)?;
        let sync = |writer: &PageDocSession,
                    peer: &mut PageDocSession,
                    frames: &[&str]|
         -> DocResult {
            peer.apply_remote_update_v1(&writer.encode_diff_v1(&peer.encode_state_vector_v1()?)?)?;
            for page in [writer, peer] {
                assert_eq!(page.surface_ref_registration().frame_ids.as_ref(), frames);
            }
            Ok(())
        };
        writer.structural_edit(2, |page| {
            add_frame(page, "2", 2)?;
            add_frame(page, "frame-A", 2)
        })?;
        sync(&writer, &mut peer, &["2", "frame-Z", "frame-A"])?;
        writer.structural_edit(3, |page| {
            page.session.map_remove(&page.blocks_target, "frame-Z")?;
            Ok(())
        })?;
        sync(&writer, &mut peer, &["2", "frame-A"])?;
        add_frame(&mut writer, "frame-Z", 4)?;
        sync(&writer, &mut peer, &["2", "frame-A", "frame-Z"])
    }

    #[test]
    fn astra_history_preserves_live_and_cold_keys_and_appends_after_visible_deletion() -> DocResult
    {
        let original = include_bytes!("fixtures/full.bin").as_slice();
        let high_delta = include_bytes!("fixtures/history-444-delta.bin").as_slice();
        let high_full = include_bytes!("fixtures/history-444-full.bin").as_slice();
        let low_delta = include_bytes!("fixtures/history-44-delta.bin").as_slice();
        let low_full = include_bytes!("fixtures/history-44-full.bin").as_slice();
        let delete = include_bytes!("fixtures/history-44-delete.bin").as_slice();
        let initial = &["Z", "A"][..];
        let assert_order = |page: &PageDocSession, label: &str, suffixes: &[&str]| -> DocResult {
            let snapshot = page.read_page_snapshot()?;
            let order = snapshot.surface_ref_registration;
            let ids = |prefix| {
                suffixes
                    .iter()
                    .map(|suffix| format!("{prefix}-{suffix}"))
                    .collect::<Vec<_>>()
            };
            assert_eq!(order.frame_ids.as_ref(), ids("frame"), "{label}");
            assert_eq!(order.group_ids.as_ref(), ids("group"), "{label}");
            Ok(())
        };
        // The high-author Undo and direct replacement updates are byte-identical.
        for (label, updates) in [
            ("444 cold undo or replacement", &[high_full][..]),
            ("444 live undo or replacement", &[original, high_delta][..]),
            ("44 cold undo", &[low_full][..]),
            ("44 live undo", &[original, low_delta][..]),
        ] {
            let mut page = PageDocSession::new("test", 777)?;
            for update in updates {
                page.apply_remote_update_v1(update)?;
            }
            assert_order(&page, label, initial)?;
        }
        let mut page = PageDocSession::new("test", 777)?;
        page.apply_remote_update_v1(original)?;
        page.apply_remote_update_v1(delete)?;
        assert_order(&page, "44 deletion", &["A"])?;
        page.apply_remote_update_v1(low_delta)?;
        assert_order(&page, "44 separate restore", &["A", "Z"])
    }

    #[test]
    fn out_of_order_text_map_text_updates_drain_pending_v1_order() -> DocResult {
        use crate::schema::ParagraphType;
        use crate::session::v1_order;

        let mut seed = PageDocSession::new("test", 10)?;
        seed.add_block("page", BlockSpec::Page { title: "".into() }, None, None, 0)?;
        seed.add_block("surface", BlockSpec::Surface, Some("page"), None, 1)?;
        seed.add_block(
            "p1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "".into(),
            },
            Some("page"),
            None,
            2,
        )?;
        let initial = seed.encode_update_v1()?;

        // Same-client T1(text) -> M2(map) -> T0(text) must release M2 without deadlocking.
        let mut writer = PageDocSession::new("test", 111)?;
        writer.apply_remote_update_v1(&initial)?;
        let sv0 = writer.encode_state_vector_v1()?;
        writer.insert_text("p1", "prop:text", 0, "a", 10)?;
        let t0 = writer.encode_diff_v1(&sv0)?;
        let sv1 = writer.encode_state_vector_v1()?;
        writer.insert_text("p1", "prop:text", 1, "b", 11)?;
        let t1 = writer.encode_diff_v1(&sv1)?;
        let sv2 = writer.encode_state_vector_v1()?;
        writer.structural_edit(12, |page| {
            add_frame(page, "frame-Z", 12)?;
            add_frame(page, "frame-A", 12)?;
            add_group(page, "surface", "group-Z", "a1")?;
            add_group(page, "surface", "group-A", "a0")
        })?;
        let m2 = writer.encode_diff_v1(&sv2)?;

        assert!(v1_order::scan_for_remote_apply(&t0, false)?.is_none());
        assert!(v1_order::scan_for_remote_apply(&t1, false)?.is_none());
        assert!(v1_order::scan_for_remote_apply(&m2, false)?.is_some());
        for corrupt in [b"".as_slice(), b"\xff\xff\xff", b"\x01\x01\x01\x00\x1f"] {
            assert_eq!(
                v1_order::scan_for_remote_apply(corrupt, false).is_err(),
                v1_order::scan_update(corrupt).is_err()
            );
        }

        let mut peer = PageDocSession::new("test", 222)?;
        peer.apply_remote_update_v1(&initial)?;
        peer.apply_remote_update_v1(&t1)?;
        assert!(!peer.registration_order.borrow().v1_order.has_pending());
        peer.apply_remote_update_v1(&m2)?;
        assert!(peer.registration_order.borrow().v1_order.has_pending());
        assert!(peer.surface_ref_registration().frame_ids.is_empty());

        peer.apply_remote_update_v1(&t0)?;
        assert!(!peer.registration_order.borrow().v1_order.has_pending());
        let reg = peer.surface_ref_registration();
        assert_eq!(reg.frame_ids.as_ref(), ["frame-Z", "frame-A"]);
        assert_eq!(reg.group_ids.as_ref(), ["group-Z", "group-A"]);

        // Pending M1 followed by a merged update containing T0 and M2 preserves M1 before M2.
        let mut w2 = PageDocSession::new("test", 112)?;
        w2.apply_remote_update_v1(&initial)?;
        let b0 = w2.encode_state_vector_v1()?;
        w2.insert_text("p1", "prop:text", 0, "x", 20)?;
        let u_t0 = w2.encode_diff_v1(&b0)?;
        let b1 = w2.encode_state_vector_v1()?;
        add_frame(&mut w2, "frame-1", 21)?;
        let u_m1 = w2.encode_diff_v1(&b1)?;
        let b2 = w2.encode_state_vector_v1()?;
        add_frame(&mut w2, "frame-2", 22)?;
        let u_m2 = w2.encode_diff_v1(&b2)?;
        let merged_t0_m2 = crate::crdt_v1::merge_crdt_updates_v1(&[&u_t0, &u_m2])?;

        let mut peer2 = PageDocSession::new("test", 223)?;
        peer2.apply_remote_update_v1(&initial)?;
        peer2.apply_remote_update_v1(&u_m1)?;
        assert!(peer2.registration_order.borrow().v1_order.has_pending());
        peer2.apply_remote_update_v1(&merged_t0_m2)?;
        assert!(!peer2.registration_order.borrow().v1_order.has_pending());
        assert_eq!(
            peer2.surface_ref_registration().frame_ids.as_ref(),
            ["frame-1", "frame-2"]
        );
        Ok(())
    }

    #[test]
    fn scoped_surface_order_keeps_local_baseline_raw_mutation_and_clears_removed_surface()
    -> DocResult {
        use crate::schema::ParagraphType;
        use y_octo::{SessionChangedType, SessionValue, TypePath};

        let shape = || SurfaceElementSpec::Shape {
            shape_type: "rect".into(),
            xywh: "[0,0,40,40]".into(),
            seed: 1,
            filled: false,
            text: None,
        };

        // 1. Local surface element added without reading snapshot stays before high-client remote.
        for read_before_local in [false, true] {
            let mut local = PageDocSession::new("surf-base", 10)?;
            local.add_block("page", BlockSpec::Page { title: "".into() }, None, None, 0)?;
            local.add_block("surf", BlockSpec::Surface, Some("page"), None, 1)?;
            let seed = local.encode_update_v1()?;
            if read_before_local {
                let _ = local.read_page_snapshot()?;
            }
            local.add_surface_element("surf", "local-el", "a0", shape(), 2)?;

            let mut remote = PageDocSession::new("surf-base", 99)?;
            remote.apply_remote_update_v1(&seed)?;
            let remote_sv = remote.encode_state_vector_v1()?;
            remote.add_surface_element("surf", "remote-el", "a0", shape(), 3)?;
            let remote_delta = remote.encode_diff_v1(&remote_sv)?;

            local.apply_remote_update_v1(&remote_delta)?;
            let snap = local.read_page_snapshot()?;
            let Some(crate::read::BlockContent::Surface { elements, .. }) =
                snap.block("surf").map(|b| &b.content)
            else {
                panic!("missing surface");
            };
            let ids: Vec<&str> = elements.iter().map(|e| e.id.as_str()).collect();
            assert_eq!(
                ids,
                vec!["local-el", "remote-el"],
                "read_before_local={read_before_local}"
            );
        }

        // 2. Raw mutation via inner_mut sets raw_was_dirty before sync_raw_registration clears it.
        let mut raw_page = PageDocSession::new("raw-surf", 10)?;
        raw_page.add_block("page", BlockSpec::Page { title: "".into() }, None, None, 0)?;
        raw_page.add_block("surf", BlockSpec::Surface, Some("page"), None, 1)?;
        let raw_seed = raw_page.encode_update_v1()?;
        let _ = raw_page.read_page_snapshot()?;
        let value_target = TypeTarget::Path(
            TypePath::root("blocks")
                .key("surf")
                .key("prop:elements")
                .key("value"),
        );
        raw_page.inner_mut().map_set(
            &value_target,
            "raw-el".into(),
            SessionValue::Map(vec![
                ("id".into(), SessionValue::Any(Any::String("raw-el".into()))),
                (
                    "type".into(),
                    SessionValue::Any(Any::String("shape".into())),
                ),
                ("index".into(), SessionValue::Any(Any::String("a0".into()))),
            ]),
        )?;
        assert!(raw_page.registration_order.borrow().raw_mutation);
        let mut peer = PageDocSession::new("raw-surf", 99)?;
        peer.apply_remote_update_v1(&raw_seed)?;
        let peer_sv = peer.encode_state_vector_v1()?;
        peer.add_surface_element("surf", "peer-el", "a0", shape(), 4)?;
        raw_page.apply_remote_update_v1(&peer.encode_diff_v1(&peer_sv)?)?;
        let snap = raw_page.read_page_snapshot()?;
        let Some(crate::read::BlockContent::Surface { elements, .. }) =
            snap.block("surf").map(|b| &b.content)
        else {
            panic!("missing surface");
        };
        let ids: Vec<&str> = elements.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, vec!["raw-el", "peer-el"]);

        // 3. Remote removal of prop:elements, flavour change, and surface deletion prune order.
        for case in ["remove_elements", "change_flavour", "delete_surface"] {
            let mut host = PageDocSession::new("prune", 10)?;
            host.add_block("page", BlockSpec::Page { title: "".into() }, None, None, 0)?;
            host.add_block("surf", BlockSpec::Surface, Some("page"), None, 1)?;
            host.add_surface_element("surf", "e1", "a0", shape(), 2)?;
            let _ = host.read_page_snapshot()?;
            assert!(host.surface_element_order.borrow().contains_key("surf"));

            let mut remote = PageDocSession::new("prune", 20)?;
            remote.apply_remote_update_v1(&host.encode_update_v1()?)?;
            let sv = remote.encode_state_vector_v1()?;
            match case {
                "remove_elements" => {
                    let t = TypeTarget::Path(TypePath::root("blocks").key("surf"));
                    remote.inner_mut().map_remove(&t, "prop:elements")?;
                }
                "change_flavour" => {
                    let t = TypeTarget::Path(TypePath::root("blocks").key("surf"));
                    remote.inner_mut().map_set(
                        &t,
                        "sys:flavour".into(),
                        SessionValue::Any(Any::String("affine:paragraph".into())),
                    )?;
                }
                _ => {
                    remote.delete_block_subtree("page", "surf", 5)?;
                }
            }
            host.apply_remote_update_v1(&remote.encode_diff_v1(&sv)?)?;
            assert!(
                !host.surface_element_order.borrow().contains_key("surf"),
                "stale surface order remained for {case}"
            );
            assert_eq!(
                host.read_page_snapshot()?,
                host.read_page_snapshot_uncached()?
            );
        }

        // 4. Classification stays None on text edits and fails closed to Full on ambiguous paths.
        let mut page = PageDocSession::new("classify", 10)?;
        page.add_block("page", BlockSpec::Page { title: "".into() }, None, None, 0)?;
        page.add_block(
            "p1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "hi".into(),
            },
            Some("page"),
            None,
            1,
        )?;
        let text_commit = page.insert_text("p1", "prop:text", 2, "!", 2)?.unwrap();
        assert!(matches!(
            page.classify_surface_refresh(std::slice::from_ref(&text_commit), false),
            SurfaceRefreshScope::None
        ));
        let mut empty_commit = text_commit.clone();
        empty_commit.changed.clear();
        assert!(matches!(
            page.classify_surface_refresh(&[empty_commit], false),
            SurfaceRefreshScope::Full
        ));
        let make_commit = |path: Option<TypePath>, keys: Vec<String>| {
            let mut commit = text_commit.clone();
            commit.changed = vec![SessionChangedType {
                identity: TypeIdentity::Root("blocks".into()),
                path,
                keys,
            }];
            commit
        };
        for commit in [
            make_commit(None, vec![]),
            make_commit(Some(TypePath::root("blocks")), vec![]),
            make_commit(Some(TypePath::root("blocks").index(0)), vec!["x".into()]),
            make_commit(Some(TypePath::root("blocks").key("surf")), vec![]),
            make_commit(
                Some(TypePath::root("blocks").key("surf").key("prop:elements")),
                vec![],
            ),
            make_commit(
                Some(
                    TypePath::root("blocks")
                        .key("surf")
                        .key("prop:elements")
                        .key("value"),
                ),
                vec![],
            ),
        ] {
            assert!(matches!(
                page.classify_surface_refresh(&[commit], false),
                SurfaceRefreshScope::Full
            ));
        }
        Ok(())
    }

    #[test]
    fn undo_and_redo_incremental_surface_refresh_matches_full_rebuild() -> DocResult {
        use crate::schema::ParagraphType;
        use y_octo::{SessionValue, TypePath};

        let shape = || SurfaceElementSpec::Shape {
            shape_type: "rect".into(),
            xywh: "[0,0,100,60]".into(),
            seed: 1,
            filled: false,
            text: None,
        };
        let assert_cached_eq_uncached = |page: &PageDocSession, label: &str| -> DocResult {
            assert_eq!(
                *page.read_page_snapshot_arc()?,
                page.read_page_snapshot_uncached()?,
                "cached snapshot diverged from uncached rebuild at {label}"
            );
            Ok(())
        };

        // 1. Clean empty undo/redo stack vs raw inner_mut surface write with empty and non-empty stacks.
        {
            let mut page = PageDocSession::new("empty-raw", 10)?;
            page.add_block("page", BlockSpec::Page { title: "".into() }, None, None, 0)?;
            page.add_block("surf", BlockSpec::Surface, Some("page"), None, 1)?;
            page.add_surface_element("surf", "e1", "a0", shape(), 2)?;
            assert_cached_eq_uncached(&page, "initial")?;
            page.session.clear_history(true, true)?;
            assert!(page.undo()?.is_none());
            assert!(page.redo()?.is_none());
            assert_cached_eq_uncached(&page, "clean empty stack")?;

            // Raw untracked write to surface via inner_mut, then empty-stack undo still refreshes baseline.
            let target = TypeTarget::Path(
                TypePath::root("blocks")
                    .key("surf")
                    .key("prop:elements")
                    .key("value"),
            );
            {
                let inner = page.inner_mut();
                inner.begin_tx(y_octo::SessionTxOrigin::Untracked)?;
                inner.map_set(
                    &target,
                    "raw-el".into(),
                    SessionValue::Map(shape().into_ymap_entries("raw-el", "a0")),
                )?;
                inner.commit_tx()?;
            }
            assert!(page.registration_order.borrow().raw_mutation);
            assert!(page.undo()?.is_none());
            assert!(!page.registration_order.borrow().raw_mutation);
            assert!(
                page.surface_element_order_matches(
                    "surf",
                    &["e1".to_string(), "raw-el".to_string()]
                )
            );
            assert_cached_eq_uncached(&page, "raw write + empty undo")?;

            // Raw untracked write followed by non-empty undo refreshes both raw and undone state.
            page.stop_capturing()?;
            page.add_block(
                "p1",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "hello".into(),
                },
                Some("page"),
                None,
                5,
            )?;
            {
                let inner = page.inner_mut();
                inner.begin_tx(y_octo::SessionTxOrigin::Untracked)?;
                inner.map_set(
                    &target,
                    "raw-el2".into(),
                    SessionValue::Map(shape().into_ymap_entries("raw-el2", "a0")),
                )?;
                inner.commit_tx()?;
            }
            assert!(page.registration_order.borrow().raw_mutation);
            assert!(page.undo()?.is_some());
            assert!(!page.registration_order.borrow().raw_mutation);
            assert!(page.surface_element_order_matches(
                "surf",
                &[
                    "e1".to_string(),
                    "raw-el".to_string(),
                    "raw-el2".to_string()
                ]
            ));
            assert_cached_eq_uncached(&page, "raw write + non-empty undo")?;
            assert!(page.redo()?.is_some());
            assert_cached_eq_uncached(&page, "raw write + redo")?;
        }

        // 2. Delete first or last surface with multiple elements, undo to revive, redo to delete.
        for delete_id in ["surf-a", "surf-b"] {
            let mut page = PageDocSession::new("del-revive", 11)?;
            page.add_block("page", BlockSpec::Page { title: "".into() }, None, None, 0)?;
            page.add_block("surf-a", BlockSpec::Surface, Some("page"), None, 1)?;
            page.add_surface_element("surf-a", "a1", "a0", shape(), 2)?;
            page.add_surface_element("surf-a", "a2", "a0", shape(), 3)?;
            page.add_block("surf-b", BlockSpec::Surface, Some("page"), None, 4)?;
            page.add_surface_element("surf-b", "b1", "a0", shape(), 5)?;
            page.add_surface_element("surf-b", "b2", "a0", shape(), 6)?;
            assert_cached_eq_uncached(&page, "before delete")?;

            page.stop_capturing()?;
            page.delete_block_subtree("page", delete_id, 10)?;
            assert_cached_eq_uncached(&page, "after delete")?;

            assert!(page.undo()?.is_some());
            assert!(
                page.registration_order
                    .borrow()
                    .surface_entries
                    .iter()
                    .any(|(id, _)| id == delete_id)
            );
            assert!(page.surface_element_order.borrow().contains_key(delete_id));
            assert_cached_eq_uncached(&page, "after undo revive")?;

            assert!(page.redo()?.is_some());
            assert!(
                !page
                    .registration_order
                    .borrow()
                    .surface_entries
                    .iter()
                    .any(|(id, _)| id == delete_id)
            );
            assert!(!page.surface_element_order.borrow().contains_key(delete_id));
            assert_cached_eq_uncached(&page, "after redo delete")?;
        }

        // 3. Create surface without reading snapshot, then undo immediately: zero residue.
        {
            let mut page = PageDocSession::new("unread-undo", 12)?;
            page.add_block("page", BlockSpec::Page { title: "".into() }, None, None, 0)?;
            page.stop_capturing()?;
            page.add_block("surf-tmp", BlockSpec::Surface, Some("page"), None, 1)?;
            assert!(
                page.registration_order
                    .borrow()
                    .pending_surface_baselines
                    .contains("surf-tmp")
            );
            assert!(page.undo()?.is_some());
            {
                let order = page.registration_order.borrow();
                assert!(!order.surface_entries.iter().any(|(id, _)| id == "surf-tmp"));
                assert!(!order.pending_surface_baselines.contains("surf-tmp"));
                assert!(!order.group_ids_by_surface.contains_key("surf-tmp"));
            }
            assert!(!page.surface_element_order.borrow().contains_key("surf-tmp"));
            assert_cached_eq_uncached(&page, "unread surface create undone")?;
        }

        // 4. Same-ID surface replacement and flavour switch across undo/redo.
        {
            let mut page = PageDocSession::new("replace-flavour", 13)?;
            page.add_block("page", BlockSpec::Page { title: "".into() }, None, None, 0)?;
            page.add_block("s1", BlockSpec::Surface, Some("page"), None, 1)?;
            page.add_surface_element("s1", "e1", "a0", shape(), 2)?;
            assert_cached_eq_uncached(&page, "initial s1")?;

            page.stop_capturing()?;
            // Replace s1 with a fresh Surface map (new TypeIdentity).
            page.structural_edit(5, |p| {
                let blocks = p.blocks_target.clone();
                p.session.map_set(
                    &blocks,
                    "s1".into(),
                    SessionValue::Map(BlockSpec::Surface.into_yblock_entries("s1")),
                )?;
                Ok(())
            })?;
            page.add_surface_element("s1", "e2", "a0", shape(), 6)?;
            assert_cached_eq_uncached(&page, "replaced s1")?;

            page.stop_capturing()?;
            // Switch flavour to paragraph.
            page.structural_edit(10, |p| {
                let blocks = p.blocks_target.clone();
                let para = BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "now text".into(),
                };
                p.session.map_set(
                    &blocks,
                    "s1".into(),
                    SessionValue::Map(para.into_yblock_entries("s1")),
                )?;
                Ok(())
            })?;
            assert_cached_eq_uncached(&page, "flavour switched to paragraph")?;

            assert!(page.undo()?.is_some());
            assert_cached_eq_uncached(&page, "undo flavour switch")?;
            assert!(page.undo()?.is_some());
            assert_cached_eq_uncached(&page, "undo surface replacement")?;
            assert!(page.redo()?.is_some());
            assert_cached_eq_uncached(&page, "redo surface replacement")?;
            assert!(page.redo()?.is_some());
            assert_cached_eq_uncached(&page, "redo flavour switch")?;
        }

        // 5. Same-index [e1, e2] locked -> remove e1 -> undo (both without reading and after reading)
        // keeps ["e1", "e2"], and a subsequent high-client remote element appends after both.
        for read_before_undo in [false, true] {
            let mut page = PageDocSession::new("tie-order-undo", 10)?;
            page.add_block("page", BlockSpec::Page { title: "".into() }, None, None, 0)?;
            page.add_block("surf", BlockSpec::Surface, Some("page"), None, 1)?;
            page.add_surface_element("surf", "e1", "a0", shape(), 2)?;
            page.add_surface_element("surf", "e2", "a0", shape(), 3)?;
            let _ = page.read_page_snapshot_arc()?;
            assert!(
                page.surface_element_order_matches("surf", &["e1".to_string(), "e2".to_string()])
            );

            page.stop_capturing()?;
            page.remove_surface_element("surf", "e1", 4)?;
            if read_before_undo {
                let _ = page.read_page_snapshot_arc()?;
            }
            assert!(page.undo()?.is_some());
            if !read_before_undo {
                assert!(
                    page.surface_element_order_matches(
                        "surf",
                        &["e1".to_string(), "e2".to_string()]
                    ),
                    "unread undo must preserve established [e1, e2] order"
                );
            }
            assert_cached_eq_uncached(&page, "after tie-order undo")?;

            let mut remote = PageDocSession::new("tie-order-undo", 99)?;
            remote.apply_remote_update_v1(&page.encode_update_v1()?)?;
            let sv = remote.encode_state_vector_v1()?;
            remote.add_surface_element("surf", "e3", "a0", shape(), 5)?;
            page.apply_remote_update_v1(&remote.encode_diff_v1(&sv)?)?;

            let expected_ids: Vec<String> = if read_before_undo {
                vec!["e2".into(), "e1".into(), "e3".into()]
            } else {
                vec!["e1".into(), "e2".into(), "e3".into()]
            };
            assert!(
                page.surface_element_order_matches("surf", &expected_ids),
                "unexpected tie-order for read_before_undo={read_before_undo}: {:?}",
                page.surface_element_order.borrow().get("surf")
            );
            let snap_before_full = page.read_page_snapshot_arc()?;
            page.refresh_all_surface_orders();
            assert!(page.surface_element_order_matches("surf", &expected_ids));
            assert_eq!(*snap_before_full, page.read_page_snapshot_uncached()?);
        }

        // 6. Deleting the sole surface leaves an orphan until history step cleans it before any read.
        for empty_stack in [false, true] {
            let mut page = PageDocSession::new("orphan-clean", 14)?;
            page.add_block("page", BlockSpec::Page { title: "".into() }, None, None, 0)?;
            page.add_block("surf", BlockSpec::Surface, Some("page"), None, 1)?;
            page.add_surface_element("surf", "e1", "a0", shape(), 2)?;
            page.add_block(
                "p1",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "body".into(),
                },
                Some("page"),
                None,
                3,
            )?;
            let _ = page.read_page_snapshot_arc()?;
            assert!(page.surface_element_order.borrow().contains_key("surf"));

            page.stop_capturing()?;
            page.delete_block_subtree("page", "surf", 4)?;
            page.stop_capturing()?;
            page.insert_text("p1", "prop:text", 4, "!", 5)?;
            if empty_stack {
                page.session.clear_history(true, true)?;
                assert!(page.undo()?.is_none());
            } else {
                assert!(page.undo()?.is_some());
            }
            assert!(
                !page.surface_element_order.borrow().contains_key("surf"),
                "orphan surface_element_order must be cleared before snapshot read (empty_stack={empty_stack})"
            );
            assert_cached_eq_uncached(&page, "orphan cleaned")?;
        }

        // 7. In-place sys:flavour mutation on sole surface across undo/redo matches uncached rebuild.
        {
            let mut page = PageDocSession::new("inplace-flavour", 15)?;
            page.add_block("page", BlockSpec::Page { title: "".into() }, None, None, 0)?;
            page.add_block("s1", BlockSpec::Surface, Some("page"), None, 1)?;
            page.add_surface_element("s1", "e1", "a0", shape(), 2)?;
            assert_cached_eq_uncached(&page, "sole surface initial")?;

            page.stop_capturing()?;
            page.structural_edit(5, |p| {
                let target = TypeTarget::Path(TypePath::root("blocks").key("s1"));
                p.session.map_set(
                    &target,
                    "sys:flavour".into(),
                    SessionValue::Any(Any::String("affine:paragraph".into())),
                )?;
                Ok(())
            })?;
            assert_cached_eq_uncached(&page, "in-place flavour to paragraph")?;
            assert!(page.undo()?.is_some());
            assert!(page.surface_element_order.borrow().contains_key("s1"));
            assert_cached_eq_uncached(&page, "undo in-place flavour")?;
            assert!(page.redo()?.is_some());
            assert!(!page.surface_element_order.borrow().contains_key("s1"));
            assert_cached_eq_uncached(&page, "redo in-place flavour")?;
        }

        Ok(())
    }
}
