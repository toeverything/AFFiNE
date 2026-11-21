use std::{cmp::Ordering, collections::BTreeMap};

use blocksuite_playground_doc::read::{BlockContent, BlockNode, SurfaceElementKind};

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
    indices: BTreeMap<&'a str, &'a str>,
    parents: BTreeMap<&'a str, &'a str>,
}

impl<'a> Layers<'a> {
    pub(crate) fn from_root(root: &'a BlockNode) -> Self {
        let mut layers = Self::default();
        for node in root.walk() {
            let index = node
                .props
                .get("prop:index")
                .and_then(|v| v.as_str())
                .unwrap_or("a0");
            layers.indices.insert(&node.id, index);
            match &node.content {
                BlockContent::Frame { .. } => {
                    for child in super::scene::frame_child_id_keys(node) {
                        layers.set_parent(child, &node.id);
                    }
                }
                BlockContent::Surface { elements, .. } => {
                    for e in elements {
                        layers.indices.insert(&e.id, &e.index);
                        match &e.kind {
                            SurfaceElementKind::Group { children, .. } => {
                                for child in children {
                                    layers.set_parent(child, &e.id);
                                }
                            }
                            SurfaceElementKind::Mindmap(mm) => {
                                for child in mm.nodes.keys() {
                                    layers.set_parent(child, &e.id);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        layers
    }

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

    pub(crate) fn cmp_ids(&self, a: &'a str, b: &'a str) -> Ordering {
        let path_of = |mut node: &'a str| {
            let mut path = vec![node];
            while let Some(&parent) = self.parents.get(node) {
                path.push(parent);
                node = parent;
            }
            path.reverse();
            path
        };
        let pa = path_of(a);
        let pb = path_of(b);
        for (&left, &right) in pa.iter().zip(&pb) {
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

    pub(super) fn merge<'b>(
        &self,
        items: impl IntoIterator<Item = (&'b str, PaintItem)>,
    ) -> Vec<PaintItem> {
        struct Entry<'a> {
            item: PaintItem,
            path: Vec<&'a str>,
        }
        let (mut canvas, mut blocks): (Vec<_>, Vec<_>) = items
            .into_iter()
            .map(|(id, item)| {
                let mut path = vec![id];
                let mut node = id;
                while let Some(parent) = self.parents.get(node) {
                    path.push(*parent);
                    node = parent;
                }
                path.reverse();
                Entry { item, path }
            })
            .partition(|e| matches!(e.item, PaintItem::Surface(..)));
        let compare = |a: &Entry<'_>, b: &Entry<'_>| {
            for (&left, &right) in a.path.iter().zip(&b.path) {
                if left != right {
                    return self
                        .indices
                        .get(left)
                        .copied()
                        .unwrap_or("a0")
                        .cmp(self.indices.get(right).copied().unwrap_or("a0"));
                }
            }
            a.path.len().cmp(&b.path.len())
        };
        for stream in [&mut canvas, &mut blocks] {
            stream.sort_by(|a, b| compare(a, b));
        }
        let mut output = Vec::with_capacity(canvas.len() + blocks.len());
        let (mut blocks, mut canvas) =
            (blocks.into_iter().peekable(), canvas.into_iter().peekable());
        let mut canvas_active = false;
        while let (Some(b), Some(c)) = (blocks.peek(), canvas.peek()) {
            canvas_active = match compare(b, c) {
                Ordering::Less => false,
                Ordering::Greater => true,
                Ordering::Equal => canvas_active,
            };
            let next = if canvas_active {
                canvas.next()
            } else {
                blocks.next()
            };
            output.push(next.unwrap().item);
        }
        output.extend(blocks.chain(canvas).map(|e| e.item));
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};
    use y_octo::{Any, SessionValue};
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
}
