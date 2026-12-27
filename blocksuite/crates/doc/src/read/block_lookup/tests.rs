use super::*;

fn node(id: &str, children: Vec<BlockNode>) -> BlockNode {
    BlockNode {
        id: id.into(),
        flavour: "affine:divider".into(),
        version: None,
        content: BlockContent::Divider,
        props: Default::default(),
        children,
    }
}

/// A root with `notes` notes of 30 blocks each, the last of each with two children, and
/// a detached block with a child. With `repeat`, the second child of each last block and
/// the detached child have the ID `dup`.
fn snapshot(notes: usize, repeat: bool) -> PageSnapshot {
    let note = |n: usize| {
        let mut blocks: Vec<_> = (0..30)
            .map(|i| node(&format!("b{n}-{i}"), vec![]))
            .collect();
        let second = if repeat {
            "dup".into()
        } else {
            format!("d{n}")
        };
        blocks[29].children = vec![node(&format!("c{n}-0"), vec![]), node(&second, vec![])];
        node(&format!("note{n}"), blocks)
    };
    let lost_child = if repeat { "dup" } else { "lost-0" };
    PageSnapshot {
        doc_id: "page".into(),
        root: Some(node("page", (0..notes).map(note).collect())),
        detached: vec![node("lost", vec![node(lost_child, vec![])])],
        surface_ref_registration: Default::default(),
        lookup: Default::default(),
    }
}

fn walk_first<'a>(snapshot: &'a PageSnapshot, id: &str) -> Option<&'a BlockNode> {
    snapshot
        .root
        .iter()
        .chain(snapshot.detached.iter())
        .flat_map(BlockNode::walk)
        .find(|node| node.id == id)
}

fn walk_parent<'a>(snapshot: &'a PageSnapshot, id: &str) -> Option<(&'a BlockNode, usize)> {
    for node in snapshot.root.iter().flat_map(BlockNode::walk) {
        for (slot, child) in node.children.iter().enumerate() {
            if child.id == id {
                return Some((node, slot));
            }
        }
    }
    None
}

fn assert_same_parent(name: &str, snapshot: &PageSnapshot, id: &str) {
    let key = |found: Option<(&BlockNode, usize)>| {
        found.map(|(node, slot)| (std::ptr::from_ref(node), slot))
    };
    assert_eq!(
        key(snapshot.parent_of(id)),
        key(walk_parent(snapshot, id)),
        "{name} parent of {id}"
    );
}

fn assert_matches_walk(name: &str, snapshot: &PageSnapshot) {
    // The first two rounds cover the first lookup and the built index.
    for round in 0..2 {
        for id in [
            "page", "note0", "b0-0", "b0-29", "b1-3", "b1-29", "c1-0", "d2", "dup", "lost",
            "lost-0", "new", "",
        ] {
            assert_eq!(
                snapshot.block(id).map(std::ptr::from_ref),
                walk_first(snapshot, id).map(std::ptr::from_ref),
                "{name} round {round} {id}"
            );
            assert_same_parent(&format!("{name} round {round}"), snapshot, id);
        }
    }
}

#[test]
fn block_and_parent_lookups_match_a_walk_before_and_after_tree_changes() {
    type Change = fn(&mut PageSnapshot);
    let changes: [(&str, usize, bool, Change); 7] = [
        ("short", 1, false, |_| {}),
        ("long", 3, false, |_| {}),
        ("repeated id", 3, true, |s| {
            let notes = &mut s.root.as_mut().unwrap().children;
            let moved = notes[1].children.remove(3);
            notes[0].children.insert(0, moved);
        }),
        ("moved block", 3, false, |s| {
            let notes = &mut s.root.as_mut().unwrap().children;
            let moved = notes[1].children.remove(3);
            notes[0].children.insert(0, moved);
        }),
        ("removed note", 3, false, |s| {
            s.root.as_mut().unwrap().children.remove(0);
        }),
        ("added block", 3, false, |s| {
            s.root.as_mut().unwrap().children[2].children[5]
                .children
                .push(node("new", vec![]));
        }),
        ("dropped root", 3, false, |s| s.root = None),
    ];
    for (name, notes, repeat, change) in changes {
        let mut snapshot = snapshot(notes, repeat);
        assert_matches_walk(name, &snapshot);
        let indexed = snapshot
            .lookup
            .index
            .get()
            .is_some_and(|index| !index.ids.is_empty());
        assert_eq!(indexed, notes > 1 && !repeat, "{name}");
        change(&mut snapshot);
        assert_matches_walk(&format!("{name} changed"), &snapshot);
        let copy = snapshot.clone();
        assert!(copy.lookup.index.get().is_none(), "{name}");
        assert_matches_walk(&format!("{name} cloned"), &copy);
    }
}

#[test]
fn block_lookup_checks_all_ids_with_the_same_hash() {
    // FNV-1a-64 hashes this string to zero. A trailing NUL keeps it at zero.
    let a = "_\"kWk=-v$c";
    let b = "_\"kWk=-v$c\0";
    assert_eq!(id_hash(a), id_hash(b));
    assert_ne!(a, b);

    for repeated in [false, true] {
        let mut page = snapshot(3, false);
        let top = page.root.as_mut().unwrap();
        top.children.extend([node(a, vec![]), node(b, vec![])]);
        if repeated {
            page.detached.push(node(a, vec![]));
        }
        for _ in 0..2 {
            for id in [a, b] {
                assert_eq!(
                    page.block(id).map(std::ptr::from_ref),
                    walk_first(&page, id).map(std::ptr::from_ref),
                );
            }
        }
        assert_eq!(page.lookup.index.get().unwrap().ids.is_empty(), repeated);
    }

    for (count, indexed) in [(MAX_SAME_HASH, true), (MAX_SAME_HASH + 1, false)] {
        let mut page = snapshot(3, false);
        let ids: Vec<_> = (0..count).map(|n| a.to_owned() + &"\0".repeat(n)).collect();
        let top = page.root.as_mut().unwrap();
        top.children.extend(ids.iter().map(|id| node(id, vec![])));
        assert_eq!(page.ensure_indexed(), indexed, "{count}");
        for id in &ids {
            assert_eq!(page.block(id).map(|node| &node.id), Some(id));
        }
    }
}

#[test]
fn index_covers_the_same_depth_as_the_snapshot_reader() {
    for (depth, indexed) in [(MAX_BLOCK_DEPTH, true), (MAX_BLOCK_DEPTH + 1, false)] {
        let leaf = node(&format!("n{depth}"), vec![]);
        let root = (0..depth)
            .rev()
            .fold(leaf, |child, n| node(&format!("n{n}"), vec![child]));
        let mut page = snapshot(0, false);
        page.root = Some(root);
        assert_eq!(page.ensure_indexed(), indexed, "{depth}");
        assert_same_parent("deep", &page, &format!("n{depth}"));
    }
}

#[test]
fn block_lookup_sizes_large_indexes_and_keeps_the_size_hint_on_reset() {
    let mut small = snapshot(1, false);
    for _ in 0..2 {
        assert!(small.block("lost-0").is_some());
    }
    let index = small.lookup.index.get().unwrap();
    assert_eq!((index.nodes.capacity(), index.ids.capacity()), (0, 0));
    small.lookup.reset_index();
    assert_eq!(small.lookup.last_len, 0);

    let mut page = snapshot(0, false);
    page.detached = vec![node("lost", vec![])];
    page.root.as_mut().unwrap().children = (0..10_000)
        .map(|i| node(&format!("flat-{i}"), vec![]))
        .collect();
    for (hint, capacity) in [(0, 10_002), (10_002, 10_010)] {
        assert_eq!(page.lookup.last_len, hint);
        assert!(page.lookup.index.get().is_none());
        assert!(page.block("lost").is_some());
        assert!(page.lookup.index.get().is_none());
        assert!(page.block("lost").is_some());
        let index = page.lookup.index.get().unwrap();
        assert_eq!(index.nodes.len(), 10_002);
        assert_eq!(index.nodes.capacity(), capacity);
        assert_eq!(index.ids.capacity(), capacity);
        assert!(page.indexed_position("lost").is_some());
        assert_eq!(page.clone().lookup.last_len, 0);
        page.lookup.reset_index();
    }

    // A page that got short drops the hint.
    page.root.as_mut().unwrap().children.truncate(5);
    assert!(!page.ensure_indexed());
    page.lookup.reset_index();
    assert_eq!(page.lookup.last_len, 0);
}

#[test]
fn parent_of_reads_the_root_tree_only_with_and_without_an_index() {
    let parent = |snapshot: &PageSnapshot, id: &str| {
        let (node, slot) = snapshot.parent_of(id)?;
        Some((node.id.clone(), slot))
    };
    for (name, notes, repeat, indexed) in [
        ("short", 1, false, false),
        ("long", 3, false, true),
        ("repeated id", 3, true, false),
    ] {
        let snapshot = snapshot(notes, repeat);
        // The first round is the first lookup, and `ensure_indexed` builds the index after it.
        for round in 0..2 {
            assert_eq!(
                parent(&snapshot, "b0-3"),
                Some(("note0".into(), 3)),
                "{name}"
            );
            assert_eq!(
                parent(&snapshot, "c0-0"),
                Some(("b0-29".into(), 0)),
                "{name}"
            );
            for id in ["page", "lost", "lost-0", "new"] {
                assert_eq!(parent(&snapshot, id), None, "{name} round {round} {id}");
            }
            assert_eq!(snapshot.ensure_indexed(), indexed, "{name}");
        }
        let first_repeat = repeat.then(|| ("b0-29".into(), 1));
        assert_eq!(parent(&snapshot, "dup"), first_repeat, "{name}");
    }
}

#[test]
fn parent_of_matches_the_walk_on_a_flat_page_of_10_000_blocks() {
    let mut page = snapshot(0, false);
    page.root.as_mut().unwrap().children = (0..10_000)
        .map(|i| node(&format!("flat-{i}"), vec![]))
        .collect();
    for indexed in [false, true] {
        assert_eq!(page.lookup.index.get().is_some(), indexed);
        for id in ["flat-0", "flat-5000", "flat-9999", "page", "lost-0", "new"] {
            assert_same_parent("flat", &page, id);
            if !indexed {
                page.lookup.reset_index();
            }
        }
        assert!(page.ensure_indexed());
    }
}

#[test]
fn root_block_mut_finds_the_first_block_under_the_root_only() {
    let mut snapshot = snapshot(3, false);
    for _ in 0..2 {
        snapshot.block("b2-3");
    }
    for (id, found) in [
        ("b2-3", true),
        ("c0-0", true),
        ("lost", false),
        ("new", false),
    ] {
        let want = snapshot
            .root
            .iter()
            .flat_map(BlockNode::walk)
            .find(|node| node.id == id)
            .map(std::ptr::from_ref);
        let got = snapshot
            .root_block_mut(id)
            .map(|node| std::ptr::from_ref(&*node));
        assert_eq!(got.is_some(), found, "{id}");
        assert_eq!(got, want, "{id}");
    }
    assert_eq!(snapshot.clone(), snapshot, "equality ignores the index");
}

pub(crate) fn assert_lookup_matches_walk(snap: &PageSnapshot) {
    use std::{collections::BTreeSet, ptr::from_ref};

    let builds = PageSnapshot::lookup_index_builds();
    assert!(snap.has_live_index());
    let index = snap.lookup.index.get().unwrap();
    let mut entries = Vec::new();
    let mut positions = BTreeSet::new();
    let mut pending: Vec<_> = snap
        .root
        .iter()
        .map(|node| (node, None, true))
        .chain(snap.detached.iter().map(|node| (node, None, false)))
        .collect();
    while let Some((node, parent, in_root)) = pending.pop() {
        let pos = peek_indexed_position(snap.root.as_ref(), &snap.detached, index, &node.id)
            .unwrap_or_else(|| panic!("missing indexed node {}", node.id));
        assert!(positions.insert(pos));
        entries.push((id_hash(&node.id), pos));
        assert_eq!(snap.node_at(index, pos).map(from_ref), Some(from_ref(node)));
        assert_eq!(snap.block(&node.id).map(from_ref), Some(from_ref(node)));
        assert_eq!(
            snap.parent_of(&node.id).map(|(p, s)| (from_ref(p), s)),
            parent
        );
        pending.extend(
            node.children
                .iter()
                .enumerate()
                .map(|(slot, child)| (child, in_root.then_some((from_ref(node), slot)), in_root)),
        );
    }
    entries.sort_unstable();
    assert_eq!(index.ids, entries);
    assert_eq!(index.live_len, entries.len());
    for (pos, &slot) in index.nodes.iter().enumerate() {
        assert_eq!(slot == (DEAD, 0), !positions.contains(&(pos as u32)));
    }

    let mut copy = snap.clone();
    *copy.lookup.looked_up.get_mut() = true;
    assert!(
        copy.lookup
            .index
            .set(Index {
                nodes: index.nodes.clone(),
                ids: index.ids.clone(),
                live_len: index.live_len,
            })
            .is_ok()
    );
    let mutable_nodes: Vec<_> = copy
        .root
        .iter()
        .flat_map(BlockNode::walk)
        .map(|node| (node.id.clone(), from_ref(node)))
        .collect();
    for (id, ptr) in mutable_nodes {
        assert_eq!(copy.root_block_mut(&id).as_deref().map(from_ref), Some(ptr));
    }
    for id in snap
        .detached
        .iter()
        .flat_map(BlockNode::walk)
        .map(|node| &node.id)
    {
        assert!(copy.root_block_mut(id).is_none());
    }
    assert_eq!(PageSnapshot::lookup_index_builds(), builds);
}

fn insert(snap: &mut PageSnapshot, parent: &str, slot: usize, ids: &[impl AsRef<str>]) {
    let target = first_mut(snap.root.as_mut().unwrap(), parent).unwrap();
    target
        .children
        .splice(slot..slot, ids.iter().map(|id| node(id.as_ref(), vec![])));
    snap.insert_lookup_children(parent, slot, ids);
}

fn remove(snap: &mut PageSnapshot, parent: &str, slot: usize, ids: &[impl AsRef<str>]) {
    let patch = snap.prepare_remove_children(parent, slot, ids);
    let target = first_mut(snap.root.as_mut().unwrap(), parent).unwrap();
    target.children.drain(slot..slot + ids.len());
    snap.commit_remove_children(patch);
}

fn reorder(snap: &mut PageSnapshot, parent: &str, from: usize, to: usize) {
    let target = first_mut(snap.root.as_mut().unwrap(), parent).unwrap();
    let child = target.children.remove(from);
    target.children.insert(to, child);
    snap.reorder_lookup_child(parent, from, to);
}

fn reparent(snap: &mut PageSnapshot, old: &str, new: &str, id: &str, from: usize, to: usize) {
    let patch = snap.prepare_reparent_child(old, new, id, from);
    let root = snap.root.as_mut().unwrap();
    let moved = first_mut(root, old).unwrap().children.remove(from);
    first_mut(root, new).unwrap().children.insert(to, moved);
    snap.commit_reparent_child(patch, id, to);
}

#[test]
fn inserted_duplicate_ids_in_same_or_other_parent_reset_lookup() {
    for duplicate_parent in ["left", "right"] {
        let mut snap = snapshot(3, false);
        let root = snap.root.as_mut().unwrap();
        let left = ["A", "B"]
            .into_iter()
            .chain((duplicate_parent == "left").then_some("X"));
        root.children
            .push(node("left", left.map(|id| node(id, vec![])).collect()));
        root.children.push(node(
            "right",
            (duplicate_parent == "right")
                .then(|| node("X", vec![]))
                .into_iter()
                .collect(),
        ));
        assert!(snap.ensure_indexed());
        insert(&mut snap, "left", 1, &["X"]);
        assert!(snap.lookup.index.get().is_none());
        assert!(!snap.ensure_indexed());
        assert_same_parent(duplicate_parent, &snap, "X");
    }
}

#[test]
fn colliding_ids_remain_distinct_through_insert_rotation_and_remove() {
    let mut snap = snapshot(3, false);
    let ids: Vec<_> = (0..=MAX_SAME_HASH)
        .map(|n| "_\"kWk=-v$c".to_owned() + &"\0".repeat(n))
        .collect();
    assert!(ids.iter().all(|id| id_hash(id) == 0));
    assert!(snap.ensure_indexed());
    insert(&mut snap, "note0", 2, &ids[..2]);
    assert_lookup_matches_walk(&snap);
    reorder(&mut snap, "note0", 2, 4);
    assert_lookup_matches_walk(&snap);
    remove(&mut snap, "note0", 2, &ids[1..2]);
    assert_lookup_matches_walk(&snap);
    insert(&mut snap, "note0", 0, &ids[1..MAX_SAME_HASH]);
    assert_lookup_matches_walk(&snap);
    insert(&mut snap, "note0", 0, &ids[MAX_SAME_HASH..]);
    assert!(!snap.has_live_index());
    assert!(!snap.ensure_indexed());
}

#[test]
fn patches_do_not_build_a_cold_or_once_read_index() {
    for once_read in [false, true] {
        let edits: [fn(&mut PageSnapshot); 6] = [
            |snap| insert(snap, "note0", 0, &["new"]),
            |snap| insert(snap, "note0", 1, &["a", "b", "c", "d", "e"]),
            |snap| remove(snap, "note0", 0, &["b0-0"]),
            |snap| remove(snap, "note0", 0, &["b0-0", "b0-1", "b0-2", "b0-3", "b0-4"]),
            |snap| reorder(snap, "note0", 0, 2),
            |snap| reparent(snap, "note0", "note1", "b0-0", 0, 2),
        ];
        for edit in edits {
            let mut snap = snapshot(3, false);
            let builds = PageSnapshot::lookup_index_builds();
            if once_read {
                assert!(snap.block("note0").is_some());
            }
            assert_eq!(*snap.lookup.looked_up.get_mut(), once_read);
            snap.lookup.last_len = 500;
            edit(&mut snap);
            assert!(snap.lookup.index.get().is_none());
            assert!(!*snap.lookup.looked_up.get_mut());
            assert_eq!(snap.lookup.last_len, 500);
            assert_eq!(PageSnapshot::lookup_index_builds(), builds);
        }
    }
}

fn flat_snapshot(len: usize) -> PageSnapshot {
    let mut snap = snapshot(0, false);
    snap.detached.clear();
    snap.root.as_mut().unwrap().children =
        (1..len).map(|n| node(&format!("n{n}"), vec![])).collect();
    snap
}

#[test]
fn first_insert_keeps_large_index_capacity_close_to_its_length() {
    for count in [1, 50] {
        let mut snap = flat_snapshot(10_002);
        assert!(snap.ensure_indexed());
        let ids: Vec<_> = (0..count).map(|i| format!("inserted-{i}")).collect();
        insert(&mut snap, "page", 5000, &ids);
        let index = snap.lookup.index.get().unwrap();
        assert!(index.nodes.capacity() <= 10_100 && index.ids.capacity() <= 10_100);
        assert_lookup_matches_walk(&snap);
    }
}

#[test]
fn index_threshold_and_tombstones_use_the_live_count() {
    let mut snap = flat_snapshot(64);
    assert!(snap.ensure_indexed());
    remove(&mut snap, "page", 0, &["n1"]);
    assert!(!snap.has_live_index());
    assert_eq!(snap.lookup.last_len, 63);
    assert!(!snap.ensure_indexed());
    insert(&mut snap, "page", 0, &["a", "b", "c", "d", "e"]);
    assert!(snap.lookup.index.get().is_none());
    assert!(snap.ensure_indexed());
    assert_lookup_matches_walk(&snap);

    let mut snap = flat_snapshot(100);
    assert!(snap.ensure_indexed());
    remove(&mut snap, "page", 0, &["n1"]);
    insert(&mut snap, "page", 0, &["a"]);
    reorder(&mut snap, "page", 0, 2);
    reparent(&mut snap, "page", "n3", "a", 2, 0);
    assert_lookup_matches_walk(&snap);
    remove(&mut snap, "n3", 0, &["a"]);
    let ids: Vec<_> = (4..=21).map(|n| format!("n{n}")).collect();
    remove(&mut snap, "page", 2, &ids);
    assert_lookup_matches_walk(&snap);
    remove(&mut snap, "page", 2, &["n22"]);
    assert!(!snap.has_live_index());
    assert_eq!(snap.lookup.last_len, 80);
}

fn deep_snapshot(depth: usize) -> PageSnapshot {
    let leaf = node(&format!("n{depth}"), vec![]);
    let root = (0..depth)
        .rev()
        .fold(leaf, |child, n| node(&format!("n{n}"), vec![child]));
    let mut snap = snapshot(0, false);
    snap.root = Some(root);
    snap
}

#[test]
fn leaf_insert_and_reparent_allow_256_edges() {
    for depth in [MAX_BLOCK_DEPTH - 1, MAX_BLOCK_DEPTH] {
        let parent = format!("n{depth}");
        let mut snap = deep_snapshot(depth);
        assert!(snap.ensure_indexed());
        insert(&mut snap, &parent, 0, &["new"]);
        assert_eq!(snap.has_live_index(), depth < MAX_BLOCK_DEPTH);
        if snap.has_live_index() {
            assert_lookup_matches_walk(&snap);
        }

        let mut snap = deep_snapshot(depth);
        snap.root
            .as_mut()
            .unwrap()
            .children
            .push(node("moved", vec![]));
        assert!(snap.ensure_indexed());
        reparent(&mut snap, "n0", &parent, "moved", 1, 0);
        assert_eq!(snap.has_live_index(), depth < MAX_BLOCK_DEPTH);
        assert_eq!(snap.parent_of("moved").map(|(n, _)| &n.id), Some(&parent));
        if snap.has_live_index() {
            assert_lookup_matches_walk(&snap);
        }
    }
    let mut snap = snapshot(3, false);
    assert!(snap.ensure_indexed());
    reparent(&mut snap, "note0", "note1", "b0-29", 29, 0);
    assert!(!snap.has_live_index());
    assert!(snap.ensure_indexed());
    assert_lookup_matches_walk(&snap);
}

#[test]
fn invalid_index_links_fall_back_to_the_tree() {
    for cycle in [false, true] {
        let mut snap = snapshot(3, false);
        assert!(snap.ensure_indexed());
        let pos = snap.indexed_position("b0-0").unwrap().1;
        let other = snap.indexed_position("b0-1").unwrap().1;
        let index = snap.lookup.index.get_mut().unwrap();
        index.nodes[pos as usize].0 = if cycle { other } else { pos };
        index.nodes[other as usize].0 = pos;
        assert_eq!(
            snap.block("b0-0").map(std::ptr::from_ref),
            walk_first(&snap, "b0-0").map(std::ptr::from_ref)
        );
        assert_same_parent("cyclic index", &snap, "b0-0");
        let ptr = std::ptr::from_ref(walk_first(&snap, "b0-0").unwrap());
        assert_eq!(
            snap.root_block_mut("b0-0")
                .as_deref()
                .map(std::ptr::from_ref),
            Some(ptr)
        );
    }
}
