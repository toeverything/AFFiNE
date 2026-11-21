//! Frame deletion cascade and key-level incremental `prop:childElementIds` CRDT updates.

use y_octo::{Any, SessionReadValue, SessionValue, TypePath, TypeTarget};

use super::{PageCommit, PageDocSession};
use crate::DocResult;

impl PageDocSession {
    /// Write the layout position only while the shape still has its original wire value.
    pub fn materialize_shape_position(
        &mut self,
        surface: &str,
        id: &str,
        original: Option<&serde_json::Value>,
        xywh: [f64; 4],
        now_ms: u64,
    ) -> DocResult<()> {
        let target = TypeTarget::Path(
            TypePath::root("blocks")
                .key(surface)
                .key("prop:elements")
                .key("value")
                .key(id),
        );
        if !matches!(self.session.get_map_value(&target, "type"), Ok(Some(SessionReadValue::Any(Any::String(kind)))) if kind == "shape")
        {
            return Ok(());
        }
        let live = self
            .session
            .get_map_value(&target, "xywh")?
            .as_ref()
            .map(|value| self.export_y_value(value))
            .transpose()?;
        if live.as_ref() == original {
            self.set_surface_element_field(
                surface,
                id,
                "xywh",
                SessionValue::Any(Any::String(Self::format_xywh(xywh))),
                now_ms,
            )?;
        }
        Ok(())
    }

    /// Delete across paragraphs and retain the surviving paragraph as the undo capture owner.
    pub fn delete_spatial_text_range(
        &mut self,
        frame: &str,
        start: (&str, u64),
        end: (&str, u64),
        intermediate: &[String],
        survivors: &[String],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let children = self.unique_children(frame)?;
        self.join_paragraphs_with_capture(start.0, Some(&children), now_ms, |page, time| {
            page.delete_cross_block_range(start, end, intermediate, survivors, time)?;
            Ok(())
        })
    }

    pub(super) fn join_paragraphs_with_capture(
        &mut self,
        owner: &str,
        frame_children: Option<&[String]>,
        now_ms: u64,
        apply: impl FnOnce(&mut Self, u64) -> DocResult + Clone,
    ) -> DocResult<PageCommit> {
        let capture = frame_children
            .and_then(|ids| self.deletion_capture_for(ids.iter().map(String::as_str)));
        let time = capture.unwrap_or(now_ms);
        let commit =
            self.compound_edit(time, capture.is_none(), frame_children.is_none(), |page| {
                apply(page, time)
            })?;
        if frame_children.is_some() && commit.is_some() {
            self.last_text_deletion = Some((owner.to_owned(), time));
        }
        Ok(commit)
    }

    /// Return the capture time if this frame owns the latest local undoable edit.
    pub fn text_deletion_time(&self, frame: &crate::read::BlockNode) -> Option<u64> {
        self.deletion_capture_for(frame.children.iter().map(|child| child.id.as_str()))
    }

    fn deletion_capture_for<'a>(&self, mut children: impl Iterator<Item = &'a str>) -> Option<u64> {
        let (owner, time) = self.last_text_deletion.as_ref()?;
        children.any(|child| child == owner).then_some(*time)
    }

    /// Remove an empty frame in the same undo item as its last local deletion.
    pub fn remove_empty_edgeless_text(&mut self, id: &str, now_ms: u64) -> DocResult<PageCommit> {
        let Some(SessionReadValue::Map(block)) =
            self.session.get_map_value(&self.blocks_target, id)?
        else {
            return Ok(None);
        };
        let flavour = self
            .session
            .get_map_value(&TypeTarget::Identity(block), "sys:flavour")?;
        if !matches!(flavour, Some(SessionReadValue::Any(Any::String(name))) if name == "affine:edgeless-text")
        {
            self.last_text_deletion = None;
            return Ok(None);
        }
        let children = self.unique_children(id)?;
        let last = self.deletion_capture_for(children.iter().map(String::as_str));
        self.last_text_deletion = None;
        for child in children {
            let Some(SessionReadValue::Map(block)) =
                self.session.get_map_value(&self.blocks_target, &child)?
            else {
                continue;
            };
            let target = TypeTarget::Identity(block);
            let flavour = self.session.get_map_value(&target, "sys:flavour")?;
            if !matches!(flavour, Some(SessionReadValue::Any(Any::String(name))) if name == "affine:paragraph")
            {
                return Ok(None);
            }
            let empty = match self.session.get_map_value(&target, "prop:text")? {
                Some(SessionReadValue::Text(text)) => crate::read::coalesce_delta(
                    self.session.read_text_delta(&TypeTarget::Identity(text))?,
                )
                .is_empty(),
                Some(SessionReadValue::Any(Any::String(text))) => text.is_empty(),
                _ => true,
            };
            if !empty {
                return Ok(None);
            }
            for id in self.unique_children(&child)? {
                if matches!(
                    self.session.get_map_value(&self.blocks_target, &id)?,
                    Some(SessionReadValue::Map(_))
                ) {
                    return Ok(None);
                }
            }
        }
        let time = last.unwrap_or(now_ms);
        self.compound_edit(time, last.is_none(), true, |page| {
            page.delete_blocks_and_elements_with_connectors(&[id], &[], time)?;
            Ok(())
        })
    }

    pub(super) fn record_text_change(
        &mut self,
        commit: PageCommit,
        block: &str,
        key: &str,
        deleted: bool,
        time: u64,
    ) -> PageCommit {
        let commit = self.record_commit(commit);
        if deleted && commit.is_some() && key == "prop:text" {
            self.last_text_deletion = Some((block.to_owned(), time));
        }
        commit
    }

    /// Delete the given blocks and surface elements, recursively expanding any deleted
    /// `affine:frame`'s `prop:childElementIds` (`true` entries only), deduplicating ancestors,
    /// pruning deleted IDs from surviving frames, and cascading connected `Connector`s,
    /// all in one atomic undoable transaction.
    pub fn delete_blocks_and_elements_with_connectors(
        &mut self,
        block_ids: &[&str],
        surface_elements: &[(&str, &str)],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.delete_blocks_and_elements_preserving(block_ids, surface_elements, &[], now_ms)
    }

    /// Like [`Self::delete_blocks_and_elements_with_connectors`], except blocks listed in
    /// `protected_block_ids` (and their descendant subtrees) are preserved even when referenced
    /// by a deleted `Frame` or `Group`, executing the entire deletion and container pruning in a
    /// single atomic `structural_edit` (`1 PageCommit`, `1` undo step, `0` Yjs clock gap).
    pub fn delete_blocks_and_elements_preserving(
        &mut self,
        block_ids: &[&str],
        surface_elements: &[(&str, &str)],
        protected_block_ids: &[&str],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.delete_blocks_and_elements_with_mindmap_updates(
            block_ids,
            surface_elements,
            protected_block_ids,
            &[],
            &[],
            now_ms,
        )
    }

    /// Delete blocks and surface elements while also applying incremental MindMap `children`
    /// removals and surviving node `xywh` relayout updates in the exact same single
    /// `structural_edit` transaction (`1` undo step).
    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    pub fn delete_blocks_and_elements_with_mindmap_updates(
        &mut self,
        block_ids: &[&str],
        surface_elements: &[(&str, &str)],
        protected_block_ids: &[&str],
        mindmap_removals: &[(String, String, Vec<String>)],
        relayout_xywh: &[(String, String, [f64; 4])],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let snap = self.read_page_snapshot()?;
        let mut all_block_ids: Vec<String> = block_ids.iter().map(|s| (*s).to_string()).collect();
        let mut all_surf: Vec<(String, String)> = surface_elements
            .iter()
            .map(|(s, e)| ((*s).to_string(), (*e).to_string()))
            .collect();
        let mut deleted_ids: std::collections::HashSet<String> = all_block_ids
            .iter()
            .cloned()
            .chain(all_surf.iter().map(|(_, eid)| eid.clone()))
            .collect();

        // Recursively expand deleted Frames (`prop:childElementIds` true entries) and
        // deleted Groups (`SurfaceElementKind::Group.children`) to fixpoint.
        let find_surface_owner = |target_id: &str| -> Option<String> {
            snap.root.as_ref()?.walk().find_map(|n| match &n.content {
                crate::read::BlockContent::Surface { elements, .. }
                    if elements.iter().any(|el| el.id == target_id) =>
                {
                    Some(n.id.clone())
                }
                _ => None,
            })
        };
        let mut b_cursor = 0;
        let mut s_cursor = 0;
        while b_cursor < all_block_ids.len() || s_cursor < all_surf.len() {
            while b_cursor < all_block_ids.len() {
                let bid = all_block_ids[b_cursor].clone();
                b_cursor += 1;
                let Some(node) = snap.block(&bid) else {
                    continue;
                };
                if !matches!(node.content, crate::read::BlockContent::Frame { .. }) {
                    continue;
                }
                let Some(children) = node
                    .props
                    .get("prop:childElementIds")
                    .and_then(|v| v.as_object())
                else {
                    continue;
                };
                for child_id in children
                    .iter()
                    .filter(|(_, v)| v.as_bool() == Some(true))
                    .map(|(k, _)| k)
                {
                    if !deleted_ids.insert(child_id.clone()) {
                        continue;
                    }
                    if snap.block(child_id).is_some() {
                        all_block_ids.push(child_id.clone());
                    } else if let Some(sid) = find_surface_owner(child_id) {
                        all_surf.push((sid, child_id.clone()));
                    }
                }
            }
            while s_cursor < all_surf.len() {
                let (sid, eid) = all_surf[s_cursor].clone();
                s_cursor += 1;
                let Some(snode) = snap.block(&sid) else {
                    continue;
                };
                let crate::read::BlockContent::Surface { elements, .. } = &snode.content else {
                    continue;
                };
                let Some(el) = elements.iter().find(|e| e.id == eid) else {
                    continue;
                };
                let crate::read::SurfaceElementKind::Group { children, .. } = &el.kind else {
                    continue;
                };
                for child_id in children {
                    if !deleted_ids.insert(child_id.clone()) {
                        continue;
                    }
                    if snap.block(child_id).is_some() {
                        all_block_ids.push(child_id.clone());
                    } else if let Some(owner) = find_surface_owner(child_id) {
                        all_surf.push((owner, child_id.clone()));
                    }
                }
            }
        }

        if !protected_block_ids.is_empty() {
            let mut protected_set: std::collections::HashSet<String> =
                std::collections::HashSet::new();
            for &pid in protected_block_ids {
                protected_set.insert(pid.to_string());
                if let Some(pnode) = snap.block(pid) {
                    for sub in pnode.walk() {
                        protected_set.insert(sub.id.clone());
                    }
                }
            }
            deleted_ids.retain(|id| !protected_set.contains(id));
            all_block_ids.retain(|id| !protected_set.contains(id));
        }

        if all_block_ids.is_empty() && all_surf.is_empty() {
            return Ok(None);
        }

        let mut was_live_before = std::collections::HashSet::new();
        for node in snap
            .root
            .iter()
            .flat_map(|r| r.walk())
            .chain(snap.detached.iter().flat_map(|n| n.walk()))
        {
            was_live_before.insert(node.id.clone());
            if let crate::read::BlockContent::Surface { elements, .. } = &node.content {
                for el in elements {
                    was_live_before.insert(el.id.clone());
                }
            }
        }

        let graph = self.child_graph()?;
        let parent_edges: Vec<(String, String)> = graph
            .iter()
            .flat_map(|(parent, children)| {
                children.iter().map(move |c| (c.clone(), parent.clone()))
            })
            .collect();
        let mut block_parent_removals: Vec<(String, String)> = Vec::new();
        for bid in &all_block_ids {
            let mut visited = std::collections::HashSet::new();
            let mut stack: Vec<&str> = vec![bid.as_str()];
            let mut has_deleted_ancestor = false;
            while let Some(cur) = stack.pop() {
                if !visited.insert(cur) {
                    continue;
                }
                for (c, p) in &parent_edges {
                    if c == cur {
                        if deleted_ids.contains(p) {
                            has_deleted_ancestor = true;
                            break;
                        }
                        stack.push(p.as_str());
                    }
                }
                if has_deleted_ancestor {
                    break;
                }
            }
            if has_deleted_ancestor {
                continue;
            }
            for (c, p) in &parent_edges {
                if c == bid
                    && !deleted_ids.contains(p)
                    && !block_parent_removals
                        .iter()
                        .any(|x| x.0 == *bid && x.1 == *p)
                {
                    block_parent_removals.push((bid.clone(), p.clone()));
                }
            }
        }

        let mindmap_removals = mindmap_removals.to_vec();
        let relayout_xywh = relayout_xywh.to_vec();
        self.structural_edit(now_ms, move |page| {
            for (sid, eid) in &all_surf {
                page.remove_surface_element(sid, eid, now_ms)?;
            }
            for (bid, parent_id) in &block_parent_removals {
                page.delete_block_subtree(parent_id, bid, now_ms)?;
            }
            for (sid, mm_id, removes) in &mindmap_removals {
                page.apply_mindmap_children_delta(sid, mm_id, &[], removes)?;
            }
            for (sid, nid, xywh) in &relayout_xywh {
                page.set_surface_element_field(
                    sid,
                    nid,
                    "xywh",
                    SessionValue::Any(Any::String(PageDocSession::format_xywh(*xywh))),
                    now_ms,
                )?;
            }

            let collect_live = |s: &crate::read::PageSnapshot| {
                let mut live = std::collections::HashSet::new();
                for n in s
                    .root
                    .iter()
                    .flat_map(|r| r.walk())
                    .chain(s.detached.iter().flat_map(|d| d.walk()))
                {
                    live.insert(n.id.clone());
                    if let crate::read::BlockContent::Surface { elements, .. } = &n.content {
                        for el in elements {
                            live.insert(el.id.clone());
                        }
                    }
                }
                live
            };

            loop {
                let after = page.read_page_snapshot()?;
                let live_now = collect_live(&after);
                let mut next_connectors: Vec<(String, String)> = Vec::new();
                for node in after
                    .root
                    .iter()
                    .flat_map(|r| r.walk())
                    .chain(after.detached.iter().flat_map(|d| d.walk()))
                {
                    if let crate::read::BlockContent::Surface { elements, .. } = &node.content {
                        for el in elements {
                            if let crate::read::SurfaceElementKind::Connector(c) = &el.kind {
                                let src_gone = c.source.id.as_deref().is_some_and(|id| {
                                    was_live_before.contains(id) && !live_now.contains(id)
                                });
                                let tgt_gone = c.target.id.as_deref().is_some_and(|id| {
                                    was_live_before.contains(id) && !live_now.contains(id)
                                });
                                if src_gone || tgt_gone {
                                    next_connectors.push((node.id.clone(), el.id.clone()));
                                }
                            }
                        }
                    }
                }
                if next_connectors.is_empty() {
                    for node in after
                        .root
                        .iter()
                        .flat_map(|r| r.walk())
                        .chain(after.detached.iter().flat_map(|d| d.walk()))
                    {
                        if !matches!(node.content, crate::read::BlockContent::Frame { .. }) {
                            continue;
                        }
                        if let Some(children) = node
                            .props
                            .get("prop:childElementIds")
                            .and_then(|v| v.as_object())
                        {
                            let removes: Vec<String> = children
                                .iter()
                                .filter(|(k, v)| {
                                    v.as_bool() == Some(true)
                                        && was_live_before.contains(*k)
                                        && !live_now.contains(*k)
                                })
                                .map(|(k, _)| k.clone())
                                .collect();
                            if !removes.is_empty() {
                                page.apply_frame_child_element_ids_delta(&node.id, &[], &removes)?;
                            }
                        }
                    }
                    break;
                }
                for (sid, eid) in &next_connectors {
                    page.remove_surface_element(sid, eid, now_ms)?;
                }
            }
            Ok(())
        })
    }

    pub(super) fn apply_frame_child_element_ids_delta(
        &mut self,
        frame_id: &str,
        add_ids: &[String],
        remove_ids: &[String],
    ) -> DocResult<()> {
        if add_ids.is_empty() && remove_ids.is_empty() {
            return Ok(());
        }
        let block = TypeTarget::Path(TypePath::root("blocks").key(frame_id));
        match self.session.get_map_value(&block, "prop:childElementIds")? {
            Some(SessionReadValue::Map(map_id)) => {
                let target = TypeTarget::Identity(map_id);
                for id in remove_ids {
                    let _ = self.session.map_remove(&target, id);
                }
                for id in add_ids {
                    self.session
                        .map_set(&target, id.clone(), SessionValue::Any(Any::True))?;
                }
            }
            Some(SessionReadValue::Any(Any::Object(obj))) => {
                let mut entries: Vec<(String, SessionValue)> = obj
                    .into_iter()
                    .filter(|(k, v)| *v == Any::True && !remove_ids.iter().any(|r| r == k))
                    .map(|(k, _)| (k, SessionValue::Any(Any::True)))
                    .collect();
                for id in add_ids {
                    if !entries.iter().any(|(k, _)| k == id) {
                        entries.push((id.clone(), SessionValue::Any(Any::True)));
                    }
                }
                self.session.map_set(
                    &block,
                    "prop:childElementIds".into(),
                    SessionValue::Map(entries),
                )?;
            }
            _ if !add_ids.is_empty() => {
                let entries = add_ids
                    .iter()
                    .map(|id| (id.clone(), SessionValue::Any(Any::True)))
                    .collect();
                self.session.map_set(
                    &block,
                    "prop:childElementIds".into(),
                    SessionValue::Map(entries),
                )?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Incrementally insert/remove keys in an `affine:frame`'s `prop:childElementIds` `Y.Map`
    /// without replacing the map, preserving concurrent multi-replica additions.
    pub fn update_frame_child_element_ids(
        &mut self,
        frame_id: &str,
        add_ids: &[String],
        remove_ids: &[String],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let frame_id = frame_id.to_string();
        let add_ids = add_ids.to_vec();
        let remove_ids = remove_ids.to_vec();
        self.structural_edit(now_ms, move |page| {
            page.apply_frame_child_element_ids_delta(&frame_id, &add_ids, &remove_ids)
        })
    }

    /// Replace `prop:childElementIds` on an `affine:frame` block.
    pub fn set_frame_child_element_ids(
        &mut self,
        frame_id: &str,
        child_ids: &[String],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let entries = child_ids
            .iter()
            .map(|id| (id.clone(), SessionValue::Any(Any::True)))
            .collect();
        self.set_block_prop(
            frame_id,
            "prop:childElementIds",
            SessionValue::Map(entries),
            now_ms,
        )
    }

    /// Incrementally add or remove child IDs in a `Group` surface element's `children` `Y.Map`
    /// without replacing the map, preserving concurrent peer updates.
    pub fn update_group_children_delta(
        &mut self,
        surface_block_id: &str,
        group_id: &str,
        add_ids: &[String],
        remove_ids: &[String],
        now_ms: u64,
    ) -> DocResult<()> {
        if add_ids.is_empty() && remove_ids.is_empty() {
            return Ok(());
        }
        self.advance_time(now_ms);
        let group_target = TypeTarget::Path(
            TypePath::root("blocks")
                .key(surface_block_id)
                .key("prop:elements")
                .key("value")
                .key(group_id),
        );
        match self.session.get_map_value(&group_target, "children")? {
            Some(SessionReadValue::Map(map_id)) => {
                let target = TypeTarget::Identity(map_id);
                for id in remove_ids {
                    let _ = self.session.map_remove(&target, id);
                }
                for id in add_ids {
                    self.session
                        .map_set(&target, id.clone(), SessionValue::Any(Any::True))?;
                }
            }
            Some(SessionReadValue::Any(Any::Object(obj))) => {
                let mut entries: Vec<(String, SessionValue)> = obj
                    .into_iter()
                    .filter(|(k, v)| *v == Any::True && !remove_ids.iter().any(|r| r == k))
                    .map(|(k, _)| (k, SessionValue::Any(Any::True)))
                    .collect();
                for id in add_ids {
                    if !entries.iter().any(|(k, _)| k == id) {
                        entries.push((id.clone(), SessionValue::Any(Any::True)));
                    }
                }
                self.session.map_set(
                    &group_target,
                    "children".into(),
                    SessionValue::Map(entries),
                )?;
            }
            _ if !add_ids.is_empty() => {
                let entries = add_ids
                    .iter()
                    .map(|id| (id.clone(), SessionValue::Any(Any::True)))
                    .collect();
                self.session.map_set(
                    &group_target,
                    "children".into(),
                    SessionValue::Map(entries),
                )?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Update `prop:xywh` on a spatial block (`affine:note`, `affine:frame`, `affine:edgeless-text`,
    /// or canvas media/embed blocks).
    pub fn set_block_xywh(
        &mut self,
        block_id: &str,
        xywh: [f64; 4],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.set_block_prop(
            block_id,
            "prop:xywh",
            SessionValue::Any(Any::String(Self::format_xywh(xywh))),
            now_ms,
        )
    }

    /// Update `prop:index` on a spatial block.
    pub fn set_block_index(
        &mut self,
        block_id: &str,
        index: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.set_block_prop(
            block_id,
            "prop:index",
            SessionValue::Any(Any::String(index.to_string())),
            now_ms,
        )
    }

    /// Update `prop:rotate` on a spatial block (e.g. `affine:edgeless-text` or canvas image).
    pub fn set_block_rotate(
        &mut self,
        block_id: &str,
        rotate: f64,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.set_block_prop(
            block_id,
            "prop:rotate",
            SessionValue::Any(Any::Float64(rotate.into())),
            now_ms,
        )
    }

    /// Write a nested property inside `affine:note`'s `prop:edgeless` `Y.Map` (or its child `style`
    /// `Y.Map`), upgrading legacy `Any::Object` containers to `Y.Map` and removing any flat dotted
    /// key (`prop:edgeless.<path>`) so BlockSuite JS `0.27.5` `notes[i].props.edgeless` reads it.
    pub fn set_note_edgeless_prop(
        &mut self,
        block_id: &str,
        path: &[&str],
        value: SessionValue,
        now_ms: u64,
    ) -> DocResult<()> {
        if path.is_empty() || path.len() > 2 {
            return Ok(());
        }
        self.advance_time(now_ms);
        let block_target = TypeTarget::Path(TypePath::root("blocks").key(block_id));
        let edgeless_target = match self.session.get_map_value(&block_target, "prop:edgeless")? {
            Some(SessionReadValue::Map(map_id)) => TypeTarget::Identity(map_id),
            Some(SessionReadValue::Any(Any::Object(obj))) => {
                let entries = any_object_to_nested_map_entries(*obj);
                self.session.map_set(
                    &block_target,
                    "prop:edgeless".into(),
                    SessionValue::Map(entries),
                )?;
                TypeTarget::Path(TypePath::root("blocks").key(block_id).key("prop:edgeless"))
            }
            _ => {
                self.session.map_set(
                    &block_target,
                    "prop:edgeless".into(),
                    SessionValue::Map(Vec::new()),
                )?;
                TypeTarget::Path(TypePath::root("blocks").key(block_id).key("prop:edgeless"))
            }
        };

        if path.len() == 1 {
            let key = path[0];
            self.session.map_set(&edgeless_target, key.into(), value)?;
            let flat_key = format!("prop:edgeless.{key}");
            if self
                .session
                .get_map_value(&block_target, &flat_key)?
                .is_some()
            {
                let _ = self.session.map_remove(&block_target, &flat_key);
            }
            return Ok(());
        }

        let sub = path[0];
        let leaf = path[1];
        let sub_target = match self.session.get_map_value(&edgeless_target, sub)? {
            Some(SessionReadValue::Map(map_id)) => TypeTarget::Identity(map_id),
            Some(SessionReadValue::Any(Any::Object(obj))) => {
                let entries = any_object_to_nested_map_entries(*obj);
                self.session
                    .map_set(&edgeless_target, sub.into(), SessionValue::Map(entries))?;
                TypeTarget::Path(
                    TypePath::root("blocks")
                        .key(block_id)
                        .key("prop:edgeless")
                        .key(sub),
                )
            }
            _ => {
                self.session.map_set(
                    &edgeless_target,
                    sub.into(),
                    SessionValue::Map(Vec::new()),
                )?;
                TypeTarget::Path(
                    TypePath::root("blocks")
                        .key(block_id)
                        .key("prop:edgeless")
                        .key(sub),
                )
            }
        };
        self.session.map_set(&sub_target, leaf.into(), value)?;
        let flat_key = format!("prop:edgeless.{sub}.{leaf}");
        if self
            .session
            .get_map_value(&block_target, &flat_key)?
            .is_some()
        {
            let _ = self.session.map_remove(&block_target, &flat_key);
        }
        Ok(())
    }
}

fn any_object_to_nested_map_entries(
    obj: y_octo::AHashMap<String, Any>,
) -> Vec<(String, SessionValue)> {
    obj.into_iter()
        .map(|(k, v)| match v {
            Any::Object(inner) => (
                k,
                SessionValue::Map(any_object_to_nested_map_entries(*inner)),
            ),
            other => (k, SessionValue::Any(other)),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::PageDocSession;
    use crate::schema::{BlockSpec, ParagraphType};
    use y_octo::{Any, TextDeltaOp, TextInsert};

    fn paragraph(text: &str) -> BlockSpec {
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: text.into(),
        }
    }

    fn text_box() -> PageDocSession {
        let mut page = PageDocSession::new("canvas", 17).unwrap();
        page.structural_edit(1, |page| {
            for (id, spec, parent) in [
                (
                    "root",
                    BlockSpec::Page {
                        title: "Canvas".into(),
                    },
                    None,
                ),
                ("surf", BlockSpec::Surface, Some("root")),
                (
                    "box",
                    BlockSpec::EdgelessText {
                        xywh: Some("[30,50,220,44]".into()),
                    },
                    Some("surf"),
                ),
                ("line", paragraph("🌳"), Some("box")),
                ("tail", paragraph(""), Some("box")),
            ] {
                page.add_block(id, spec, parent, None, 1)?;
            }
            Ok(())
        })
        .unwrap();
        page
    }

    #[test]
    fn cleanup_restores_the_text_and_frame_together_only_for_its_own_last_deletion() {
        for (intervening, cross) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut page = text_box();
            let before = page
                .read_page_snapshot()
                .unwrap()
                .block("box")
                .unwrap()
                .clone();
            if cross {
                page.delete_spatial_text_range("box", ("line", 0), ("tail", 0), &[], &[], 100)
                    .unwrap();
            } else {
                page.remove_text("line", "prop:text", 0, 2, 100).unwrap();
            }
            if intervening {
                page.insert_text("root", "prop:title", 0, "X", 1_000)
                    .unwrap();
            }
            let empty = page
                .read_page_snapshot()
                .unwrap()
                .block("box")
                .unwrap()
                .clone();
            assert!(
                page.remove_empty_edgeless_text("box", 20_000)
                    .unwrap()
                    .is_some()
            );
            assert!(page.read_page_snapshot().unwrap().block("box").is_none());
            page.undo().unwrap().unwrap();
            assert_eq!(
                page.read_page_snapshot().unwrap().block("box"),
                Some(if intervening { &empty } else { &before })
            );
            page.redo().unwrap().unwrap();
            assert!(page.read_page_snapshot().unwrap().block("box").is_none());
        }
    }

    #[test]
    fn nonempty_cleanup_consumes_capture_and_undo_restores_the_last_paragraph() {
        let mut page = text_box();
        page.insert_text("tail", "prop:text", 0, "X", 10).unwrap();
        page.remove_text("line", "prop:text", 0, 2, 1_000).unwrap();
        assert!(page.last_text_deletion.is_some());
        assert!(
            page.remove_empty_edgeless_text("box", 2_000)
                .unwrap()
                .is_none()
        );
        assert!(page.last_text_deletion.is_none());

        page.remove_text("tail", "prop:text", 0, 1, 3_000).unwrap();
        let before = page.read_page_snapshot().unwrap();
        assert!(
            page.remove_empty_edgeless_text("box", 4_000)
                .unwrap()
                .is_some()
        );
        assert!(page.read_page_snapshot().unwrap().block("box").is_none());
        page.undo().unwrap().unwrap();
        let restored = page.read_page_snapshot().unwrap();
        assert!(restored.block("box").is_some());
        assert_eq!(restored.block("line"), before.block("line"));
        assert_ne!(restored.block("tail"), before.block("tail"));
    }

    #[test]
    fn cleanup_preserves_whitespace_embed_nested_and_nontext_children() {
        for case in ["space", "embed", "nested", "divider"] {
            let mut page = text_box();
            page.remove_text("line", "prop:text", 0, 2, 100).unwrap();
            match case {
                "space" => page.insert_text("tail", "prop:text", 0, " ", 200).unwrap(),
                "embed" => page
                    .apply_text_delta(
                        "tail",
                        "prop:text",
                        &[TextDeltaOp::Insert {
                            insert: TextInsert::Embed(vec![Any::String("reference".into())]),
                            format: None,
                        }],
                        200,
                    )
                    .unwrap(),
                "nested" => page
                    .add_block("child", paragraph(""), Some("tail"), None, 200)
                    .unwrap(),
                _ => page
                    .add_block("divider", BlockSpec::Divider, Some("box"), None, 200)
                    .unwrap(),
            };
            assert!(
                page.remove_empty_edgeless_text("box", 2_000)
                    .unwrap()
                    .is_none(),
                "{case}"
            );
            assert!(page.read_page_snapshot().unwrap().block("box").is_some());
        }
    }
}
