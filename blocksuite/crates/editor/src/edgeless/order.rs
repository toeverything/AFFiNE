use std::{cmp::Ordering, collections::HashMap};

use blocksuite_playground_doc::read::{
    BlockContent, BlockNode, SurfaceElement, SurfaceElementKind,
};

const DEFAULT_INDEX: &str = "a0";
const INLINE_DEPTH: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaintItem {
    Frame(usize),
    Note(usize),
    Text(usize),
    SurfaceBlock(usize),
    Surface(usize, usize),
}

#[derive(Default)]
pub struct Layers<'a> {
    indices: HashMap<&'a str, &'a str>,
    parents: HashMap<&'a str, &'a str>,
}

/// The `(id, index)` steps from the topmost ancestor down to an element.
/// Up to `INLINE_DEPTH` steps stay on the stack; deeper paths move to the heap.
enum LayerPath<'s> {
    Inline {
        buf: [(&'s str, &'s str); INLINE_DEPTH],
        len: u8,
    },
    Heap(Vec<(&'s str, &'s str)>),
}

impl<'s> LayerPath<'s> {
    fn push(&mut self, step: (&'s str, &'s str)) {
        match self {
            Self::Inline { buf, len } => match buf.get_mut(usize::from(*len)) {
                Some(slot) => {
                    *slot = step;
                    *len += 1;
                }
                None => {
                    let mut steps = Vec::with_capacity(INLINE_DEPTH * 2);
                    steps.extend_from_slice(buf);
                    steps.push(step);
                    *self = Self::Heap(steps);
                }
            },
            Self::Heap(steps) => steps.push(step),
        }
    }

    fn steps(&self) -> &[(&'s str, &'s str)] {
        match self {
            Self::Inline { buf, len } => buf.get(..usize::from(*len)).unwrap_or_default(),
            Self::Heap(steps) => steps,
        }
    }

    fn steps_mut(&mut self) -> &mut [(&'s str, &'s str)] {
        match self {
            Self::Inline { buf, len } => buf.get_mut(..usize::from(*len)).unwrap_or_default(),
            Self::Heap(steps) => steps,
        }
    }
}

/// Compares the indices at the first step where the two paths differ.
/// Two different nodes with equal indices are equal, whatever follows them.
/// If one path is a prefix of the other, the shorter path is first.
fn cmp_paths(a: &LayerPath<'_>, b: &LayerPath<'_>) -> Ordering {
    let (a, b) = (a.steps(), b.steps());
    for (&(left_id, left_idx), &(right_id, right_idx)) in a.iter().zip(b) {
        if left_id != right_id {
            return left_idx.cmp(right_idx);
        }
    }
    a.len().cmp(&b.len())
}

/// Stable bottom-up merge sort. `cmp_paths` is not a total order (a member can tie
/// with an element that also ties with its group), and `slice::sort_by` may panic on
/// such input. This sort gives the stable order for every total order and a
/// deterministic order otherwise.
fn stable_sort<T: Copy>(items: &mut Vec<T>, cmp: impl Fn(&T, &T) -> Ordering) {
    let mut scratch = Vec::with_capacity(items.len());
    let mut width = 1;
    while width < items.len() {
        scratch.clear();
        for pair in items.chunks(width * 2) {
            let (left, right) = pair.split_at_checked(width).unwrap_or((pair, &[]));
            let (mut left, mut right) = (left.iter().peekable(), right.iter().peekable());
            while let (Some(&&l), Some(&&r)) = (left.peek(), right.peek()) {
                if cmp(&r, &l) == Ordering::Less {
                    scratch.push(r);
                    right.next();
                } else {
                    scratch.push(l);
                    left.next();
                }
            }
            scratch.extend(left.chain(right).copied());
        }
        std::mem::swap(items, &mut scratch);
        width *= 2;
    }
}

impl<'a> Layers<'a> {
    pub(crate) fn from_root(root: &'a BlockNode) -> Self {
        let mut layers = Self::default();
        for node in root.walk() {
            let index = node
                .props
                .get("prop:index")
                .and_then(|v| v.as_str())
                .unwrap_or(DEFAULT_INDEX);
            layers.indices.insert(&node.id, index);
            match &node.content {
                BlockContent::Frame { .. } => {
                    for child in super::scene::frame_child_id_keys(node) {
                        layers.set_parent(child, &node.id);
                    }
                }
                BlockContent::Surface { elements, .. } => {
                    layers.add_surface_elements(elements);
                }
                _ => {}
            }
        }
        layers
    }

    pub(crate) fn from_surface_elements(elements: &'a [SurfaceElement]) -> Self {
        let mut layers = Self::default();
        layers.add_surface_elements(elements);
        layers
    }

    fn add_surface_elements(&mut self, elements: &'a [SurfaceElement]) {
        self.indices.reserve(elements.len());
        for e in elements {
            self.indices.insert(&e.id, &e.index);
            match &e.kind {
                SurfaceElementKind::Group { children, .. } => {
                    for child in children {
                        self.set_parent(child, &e.id);
                    }
                }
                SurfaceElementKind::Mindmap(mm) => {
                    for child in mm.nodes.keys() {
                        self.set_parent(child, &e.id);
                    }
                }
                _ => {}
            }
        }
    }

    /// Keeps the first parent of `id` and refuses a parent that would close a cycle,
    /// so every walk up `parents` ends.
    fn set_parent(&mut self, id: &'a str, parent: &'a str) {
        let mut ancestor = parent;
        loop {
            if ancestor == id {
                return;
            }
            match self.parents.get(ancestor) {
                Some(next) => ancestor = next,
                None => break,
            }
        }
        self.parents.entry(id).or_insert(parent);
    }

    fn index_of(&self, id: &str) -> &'a str {
        self.indices.get(id).copied().unwrap_or(DEFAULT_INDEX)
    }

    fn path<'p>(&'p self, id: &'p str) -> LayerPath<'p> {
        let mut path = LayerPath::Inline {
            buf: [("", ""); INLINE_DEPTH],
            len: 0,
        };
        let mut node = id;
        loop {
            path.push((node, self.index_of(node)));
            match self.parents.get(node) {
                Some(&parent) => node = parent,
                None => break,
            }
        }
        path.steps_mut().reverse();
        path
    }

    /// Sorts items into layer order. Items with equal keys keep their input order.
    pub(crate) fn sort_by_id<'b, T: Copy>(
        &self,
        items: impl IntoIterator<Item = (&'b str, T)>,
    ) -> Vec<T> {
        if self.parents.is_empty() {
            let mut keyed: Vec<_> = items
                .into_iter()
                .map(|(id, item)| (self.index_of(id), item))
                .collect();
            blocksuite_playground_doc::wasm_sort::sort_by(&mut keyed, |a, b| a.0.cmp(b.0));
            return keyed.into_iter().map(|(_, item)| item).collect();
        }
        let (paths, items): (Vec<_>, Vec<_>) = items
            .into_iter()
            .map(|(id, item)| (self.path(id), item))
            .unzip();
        let mut keyed: Vec<_> = paths.iter().zip(items).collect();
        stable_sort(&mut keyed, |a, b| cmp_paths(a.0, b.0));
        keyed.into_iter().map(|(_, item)| item).collect()
    }

    pub(crate) fn merge<'b>(
        &self,
        items: impl IntoIterator<Item = (&'b str, PaintItem)>,
    ) -> Vec<PaintItem> {
        let (paths, items): (Vec<_>, Vec<_>) = items
            .into_iter()
            .map(|(id, item)| (self.path(id), item))
            .unzip();
        let (mut canvas, mut blocks): (Vec<_>, Vec<_>) = paths
            .iter()
            .zip(items)
            .partition(|(_, item)| matches!(item, PaintItem::Surface(..)));
        for stream in [&mut canvas, &mut blocks] {
            stable_sort(stream, |a, b| cmp_paths(a.0, b.0));
        }
        let mut output = Vec::with_capacity(canvas.len() + blocks.len());
        let (mut blocks, mut canvas) =
            (blocks.into_iter().peekable(), canvas.into_iter().peekable());
        let mut canvas_active = false;
        while let (Some(b), Some(c)) = (blocks.peek(), canvas.peek()) {
            canvas_active = match cmp_paths(b.0, c.0) {
                Ordering::Less => false,
                Ordering::Greater => true,
                Ordering::Equal => canvas_active,
            };
            let stream = if canvas_active {
                &mut canvas
            } else {
                &mut blocks
            };
            if let Some((_, item)) = stream.next() {
                output.push(item);
            }
        }
        output.extend(blocks.chain(canvas).map(|(_, item)| item));
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};
    use std::collections::BTreeMap;
    use y_octo::{Any, SessionValue};

    fn layers<'a>(indices: &[(&'a str, &'a str)], parents: &[(&'a str, &'a str)]) -> Layers<'a> {
        let mut layers = Layers::default();
        layers.indices.extend(indices.iter().copied());
        for &(id, parent) in parents {
            layers.set_parent(id, parent);
        }
        layers
    }

    fn sorted<'a>(layers: &Layers<'_>, ids: &[&'a str]) -> Vec<&'a str> {
        layers.sort_by_id(ids.iter().map(|&id| (id, id)))
    }
    #[test]
    fn frame_members_follow_the_frame_and_ties_continue_the_active_stream() {
        let mut page = PageDocSession::new("order", 71).unwrap();
        page.add_block("page", BlockSpec::Page { title: "".into() }, None, None, 1)
            .unwrap();
        page.add_block(
            "frame",
            BlockSpec::Frame {
                title: "".into(),
                xywh: Some("[0,0,10,10]".into()),
                presentation_index: None,
            },
            Some("page"),
            None,
            2,
        )
        .unwrap();
        for (key, value) in [
            ("prop:index", SessionValue::Any(Any::String("a5".into()))),
            (
                "prop:childElementIds",
                SessionValue::Map(vec![
                    ("member".into(), SessionValue::Any(Any::True)),
                    ("false_member".into(), SessionValue::Any(Any::False)),
                    ("num_member".into(), SessionValue::Any(Any::Integer(1))),
                    ("null_member".into(), SessionValue::Any(Any::Null)),
                    ("frame".into(), SessionValue::Any(Any::True)),
                    ("dangling_member".into(), SessionValue::Any(Any::True)),
                ]),
            ),
        ] {
            page.set_block_prop("frame", key, value, 3).unwrap();
        }
        let snapshot = page.read_page_snapshot().unwrap();
        let frame_node = snapshot.block("frame").unwrap();
        let collected = crate::edgeless::collect_frame_children(frame_node);
        assert!(collected.contains(&"member".to_string()));
        assert!(collected.contains(&"false_member".to_string()));
        assert!(collected.contains(&"num_member".to_string()));
        assert!(collected.contains(&"null_member".to_string()));
        assert!(!collected.contains(&"frame".to_string()));
        let mut layers = Layers::from_root(snapshot.root.as_ref().unwrap());
        layers.indices.extend([
            ("member", "a0"),
            ("false_member", "a0"),
            ("num_member", "a0"),
            ("null_member", "a0"),
            ("earlier", "a1"),
            ("unrelated", "a5"),
        ]);
        let (frame, member, false_member, num_member, null_member, earlier, unrelated) = (
            PaintItem::Frame(0),
            PaintItem::Surface(0, 0),
            PaintItem::Surface(0, 1),
            PaintItem::Surface(0, 2),
            PaintItem::Surface(0, 3),
            PaintItem::Surface(0, 4),
            PaintItem::Surface(0, 5),
        );
        let order = layers.merge([
            ("earlier", earlier),
            ("frame", frame),
            ("member", member),
            ("false_member", false_member),
            ("num_member", num_member),
            ("null_member", null_member),
        ]);
        assert_eq!(
            order,
            [
                earlier,
                frame,
                member,
                false_member,
                num_member,
                null_member
            ]
        );
        let order = layers.merge([
            ("earlier", earlier),
            ("frame", frame),
            ("unrelated", unrelated),
        ]);
        assert_eq!(order, [earlier, unrelated, frame]);
    }

    #[test]
    fn mutual_frame_cycles_do_not_loop_in_layers() {
        let mut page = PageDocSession::new("order-cycle", 72).unwrap();
        page.add_block("page", BlockSpec::Page { title: "".into() }, None, None, 1)
            .unwrap();
        for (id, idx, child) in [("f1", "a1", "f2"), ("f2", "a2", "f1")] {
            page.add_block(
                id,
                BlockSpec::Frame {
                    title: "".into(),
                    xywh: Some("[0,0,10,10]".into()),
                    presentation_index: None,
                },
                Some("page"),
                None,
                2,
            )
            .unwrap();
            page.set_block_prop(
                id,
                "prop:index",
                SessionValue::Any(Any::String(idx.into())),
                3,
            )
            .unwrap();
            page.set_block_prop(
                id,
                "prop:childElementIds",
                SessionValue::Map(vec![
                    (child.into(), SessionValue::Any(Any::False)),
                    (id.into(), SessionValue::Any(Any::True)),
                ]),
                3,
            )
            .unwrap();
        }
        let snapshot = page.read_page_snapshot().unwrap();
        let layers = Layers::from_root(snapshot.root.as_ref().unwrap());
        let order = layers.merge([("f2", PaintItem::Frame(1)), ("f1", PaintItem::Frame(0))]);
        assert_eq!(order.len(), 2);
    }

    #[test]
    fn equal_indices_preserve_source_order_within_each_stream() {
        let mut layers = Layers::default();
        layers.indices.extend([("z", "a1"), ("a", "a1")]);
        let (z, a) = (PaintItem::Surface(0, 0), PaintItem::Surface(0, 1));
        assert_eq!(layers.merge([("z", z), ("a", a)]), [z, a]);
        assert_eq!(layers.merge([("a", a), ("z", z)]), [a, z]);
    }

    #[test]
    fn sort_by_id_compares_the_first_differing_ancestors() {
        let deep: Vec<String> = (0..12).map(|i| format!("d{i}")).collect();
        let deep_parents: Vec<(&str, &str)> = deep
            .windows(2)
            .map(|pair| (pair[1].as_str(), pair[0].as_str()))
            .collect();
        let deep_indices: Vec<(&str, &str)> = deep.iter().map(|id| (id.as_str(), "a5")).collect();
        let cases: [(&str, Layers<'_>, &[&str], &[&str]); 6] = [
            (
                "top level by index",
                layers(&[("x", "a2"), ("y", "a1"), ("z", "a3")], &[]),
                &["x", "y", "z"],
                &["y", "x", "z"],
            ),
            (
                "members follow their group",
                layers(
                    &[
                        ("g", "a2"),
                        ("m1", "a9"),
                        ("m2", "a0"),
                        ("x", "a3"),
                        ("y", "a1"),
                    ],
                    &[("m1", "g"), ("m2", "g")],
                ),
                &["x", "m1", "y", "m2", "g"],
                &["y", "g", "m2", "m1", "x"],
            ),
            (
                "a low member index does not lift it above a tied element",
                layers(&[("g", "a1"), ("m", "a0"), ("x", "a1")], &[("m", "g")]),
                &["x", "m"],
                &["x", "m"],
            ),
            (
                "a high member index does not drop it below a tied element",
                layers(&[("g", "a1"), ("m", "a9"), ("x", "a1")], &[("m", "g")]),
                &["m", "x"],
                &["m", "x"],
            ),
            (
                "orphan parents use the default index",
                layers(&[("m", "a9"), ("x", "a1"), ("y", "Z")], &[("m", "lost")]),
                &["x", "m", "y"],
                &["y", "m", "x"],
            ),
            (
                "paths deeper than the inline buffer",
                {
                    let mut l = layers(&deep_indices, &deep_parents);
                    l.indices
                        .extend([("leaf", "a0"), ("sibling", "a1"), ("x", "a6")]);
                    l.set_parent("leaf", &deep[11]);
                    l.set_parent("sibling", &deep[11]);
                    l
                },
                &["x", "sibling", deep[11].as_str(), "leaf", deep[0].as_str()],
                &[deep[0].as_str(), deep[11].as_str(), "leaf", "sibling", "x"],
            ),
        ];
        for (name, layers, input, expected) in cases {
            assert_eq!(sorted(&layers, input), expected, "{name}");
        }
        let chain = layers(&deep_indices, &deep_parents);
        let path = chain.path(&deep[11]);
        assert!(matches!(path, LayerPath::Heap(ref steps) if steps.len() == 12));
        assert_eq!(path.steps().first(), Some(&(deep[0].as_str(), "a5")));
    }

    #[test]
    fn set_parent_refuses_cycles_and_keeps_the_first_parent() {
        let mut layers = layers(&[], &[("a", "b"), ("b", "c"), ("c", "a"), ("a", "d")]);
        layers.set_parent("self", "self");
        assert_eq!(layers.parents.get("a"), Some(&"b"));
        assert_eq!(layers.parents.get("b"), Some(&"c"));
        assert_eq!(layers.parents.get("c"), None);
        assert_eq!(layers.parents.get("self"), None);
        assert_eq!(sorted(&layers, &["a", "c", "b"]), ["c", "b", "a"]);
    }

    #[test]
    fn merge_ties_continue_the_active_stream() {
        let (b1, b2, c1, c2) = (
            PaintItem::Note(1),
            PaintItem::Note(2),
            PaintItem::Surface(0, 1),
            PaintItem::Surface(0, 2),
        );
        let cases: [(&[(&str, &str)], &[PaintItem]); 3] = [
            (
                &[("b1", "a1"), ("b2", "a1"), ("c1", "a1"), ("c2", "a1")],
                &[b1, b2, c1, c2],
            ),
            (
                &[("b1", "a1"), ("b2", "a2"), ("c1", "a0"), ("c2", "a1")],
                &[c1, c2, b1, b2],
            ),
            (
                &[("b1", "a1"), ("b2", "a2"), ("c1", "a1"), ("c2", "a3")],
                &[b1, c1, b2, c2],
            ),
        ];
        for (indices, expected) in cases {
            let layers = layers(indices, &[]);
            let order = layers.merge([("b1", b1), ("c1", c1), ("b2", b2), ("c2", c2)]);
            assert_eq!(order, expected, "{indices:?}");
        }
    }

    #[test]
    fn stable_sort_matches_std_stable_sort_on_total_orders() {
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        for len in [0, 1, 2, 3, 15, 16, 17, 64, 255, 1000] {
            for keys in [1, 4, 1000] {
                let mut items: Vec<(u64, usize)> = (0..len)
                    .map(|k| {
                        seed ^= seed << 13;
                        seed ^= seed >> 7;
                        seed ^= seed << 17;
                        (seed % keys, k)
                    })
                    .collect();
                let mut expected = items.clone();
                expected.sort_by_key(|item| item.0);
                stable_sort(&mut items, |a, b| a.0.cmp(&b.0));
                assert_eq!(items, expected, "len {len} keys {keys}");
            }
        }
    }

    /// The baseline comparator and stream merge, with an insertion sort that never panics.
    struct Reference<'a> {
        indices: BTreeMap<&'a str, &'a str>,
        parents: BTreeMap<&'a str, &'a str>,
    }

    impl<'a> Reference<'a> {
        fn path(&self, mut node: &'a str) -> Vec<&'a str> {
            let mut path = vec![node];
            while let Some(&parent) = self.parents.get(node) {
                path.push(parent);
                node = parent;
            }
            path.reverse();
            path
        }

        fn cmp(&self, pa: &[&'a str], pb: &[&'a str]) -> Ordering {
            for (&left, &right) in pa.iter().zip(pb) {
                if left != right {
                    return self
                        .indices
                        .get(left)
                        .copied()
                        .unwrap_or("a0")
                        .cmp(self.indices.get(right).copied().unwrap_or("a0"));
                }
            }
            pa.len().cmp(&pb.len())
        }

        fn insertion_sort<T>(&self, items: &mut [(Vec<&'a str>, T)]) {
            for end in 1..items.len() {
                let mut k = end;
                while k > 0 && self.cmp(&items[k].0, &items[k - 1].0) == Ordering::Less {
                    items.swap(k, k - 1);
                    k -= 1;
                }
            }
        }

        /// Whether the comparator is a strict weak order on these ids, so that every
        /// stable sort gives the same order.
        fn is_strict_weak_order(&self, ids: &[&'a str]) -> bool {
            let paths: Vec<_> = ids.iter().map(|id| self.path(id)).collect();
            let order: Vec<Vec<Ordering>> = paths
                .iter()
                .map(|a| paths.iter().map(|b| self.cmp(a, b)).collect())
                .collect();
            let n = ids.len();
            (0..n).all(|a| {
                (0..n).all(|b| {
                    (0..n).all(|c| {
                        let (ab, bc, ac) = (order[a][b], order[b][c], order[a][c]);
                        !(ab == Ordering::Less && bc == Ordering::Less && ac != Ordering::Less)
                            && !(ab == Ordering::Equal
                                && bc == Ordering::Equal
                                && ac != Ordering::Equal)
                    })
                })
            })
        }

        fn sort(&self, ids: &[&'a str]) -> Vec<usize> {
            let mut items: Vec<_> = ids.iter().map(|id| self.path(id)).zip(0..).collect();
            self.insertion_sort(&mut items);
            items.into_iter().map(|(_, k)| k).collect()
        }

        fn merge(&self, items: &[(&'a str, PaintItem)]) -> Vec<PaintItem> {
            let (mut canvas, mut blocks): (Vec<_>, Vec<_>) = items
                .iter()
                .map(|&(id, item)| (self.path(id), item))
                .partition(|e| matches!(e.1, PaintItem::Surface(..)));
            self.insertion_sort(&mut canvas);
            self.insertion_sort(&mut blocks);
            let mut output = Vec::new();
            let (mut blocks, mut canvas) =
                (blocks.into_iter().peekable(), canvas.into_iter().peekable());
            let mut canvas_active = false;
            while let (Some(b), Some(c)) = (blocks.peek(), canvas.peek()) {
                canvas_active = match self.cmp(&b.0, &c.0) {
                    Ordering::Less => false,
                    Ordering::Greater => true,
                    Ordering::Equal => canvas_active,
                };
                let next = if canvas_active {
                    canvas.next()
                } else {
                    blocks.next()
                };
                output.push(next.unwrap().1);
            }
            output.extend(blocks.chain(canvas).map(|e| e.1));
            output
        }
    }

    #[test]
    fn random_trees_match_the_reference_order() {
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = move |bound: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            usize::try_from(seed % bound as u64).unwrap()
        };
        let names: Vec<String> = (0..48).map(|i| format!("n{i}")).collect();
        let index_pool = ["a0", "a1", "a2", "a3", "Zz"];
        let (mut compared, mut not_total) = (0, 0);
        for case in 0..500 {
            let count = 1 + next(names.len());
            let mut layers = Layers::default();
            for name in names.iter().take(count) {
                if next(5) != 0 {
                    layers
                        .indices
                        .insert(name.as_str(), index_pool[next(index_pool.len())]);
                }
            }
            let parent_bias = [0, 1, 3, 5][case % 4];
            for i in 0..count {
                if next(6) < parent_bias {
                    let parent = if next(3) == 0 && i > 0 {
                        i - 1
                    } else {
                        next(names.len())
                    };
                    layers.set_parent(&names[i], &names[parent]);
                }
            }
            let reference = Reference {
                indices: layers.indices.iter().map(|(&k, &v)| (k, v)).collect(),
                parents: layers.parents.iter().map(|(&k, &v)| (k, v)).collect(),
            };
            let ids: Vec<&str> = (0..next(64))
                .map(|_| names[next(names.len())].as_str())
                .collect();
            let items: Vec<(&str, PaintItem)> = ids
                .iter()
                .enumerate()
                .map(|(k, &id)| {
                    let item = if next(2) == 0 {
                        PaintItem::Surface(0, k)
                    } else {
                        PaintItem::Note(k)
                    };
                    (id, item)
                })
                .collect();
            let sorted: Vec<usize> = layers.sort_by_id(ids.iter().copied().zip(0..));
            let merged = layers.merge(items.iter().copied());
            if reference.is_strict_weak_order(&ids) {
                compared += 1;
                assert_eq!(sorted, reference.sort(&ids), "sort case {case}");
                assert_eq!(merged, reference.merge(&items), "merge case {case}");
            } else {
                not_total += 1;
                let mut keys = sorted.clone();
                keys.sort_unstable();
                assert!(keys.into_iter().eq(0..ids.len()), "sort case {case}");
                assert_eq!(merged.len(), items.len(), "merge case {case}");
            }
        }
        assert!(compared > 200 && not_total > 200, "{compared} {not_total}");
    }
}
