//! Arrow key navigation between mind map nodes (BlockSuite `0.27.5` `edgeless-keyboard.ts`
//! `_move` with `MindmapElementModel.getSiblingNode`, `getChildNodes`, and `getLayoutDir`).

use blocksuite_playground_doc::read::{MindmapLayoutType, SurfaceMindmap};

use crate::surface::mindmap::{MindmapTreeNode, build_mindmap_tree};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArrowKey {
    Up,
    Down,
    Left,
    Right,
}

impl ArrowKey {
    pub fn from_key(key: &str) -> Option<Self> {
        Some(match key {
            "up" => Self::Up,
            "down" => Self::Down,
            "left" => Self::Left,
            "right" => Self::Right,
            _ => return None,
        })
    }

    /// The canvas nudge of this key in world units: `1`, or `10` with `Shift`.
    pub fn delta(self, shift: bool) -> (f64, f64) {
        let step = if shift { 10.0 } else { 1.0 };
        match self {
            Self::Up => (0.0, -step),
            Self::Down => (0.0, step),
            Self::Left => (-step, 0.0),
            Self::Right => (step, 0.0),
        }
    }
}

struct Topology<'a> {
    root: &'a str,
    layout: MindmapLayoutType,
    parent: Vec<(&'a str, &'a str)>,
    children: Vec<(&'a str, Vec<&'a str>)>,
    /// `tree.left` and `tree.right` of the root: the balanced left side is reversed.
    left: Vec<&'a str>,
    right: Vec<&'a str>,
}

fn sorted_get<'a, V>(map: &'a [(&str, V)], key: &str) -> Option<&'a V> {
    map.binary_search_by_key(&key, |(k, _)| *k)
        .ok()
        .map(|idx| &map[idx].1)
}

impl<'a> Topology<'a> {
    fn collect(&mut self, node: &'a MindmapTreeNode) {
        let ids: Vec<&str> = node.children.iter().map(|c| c.id.as_str()).collect();
        for child in &node.children {
            self.parent.push((&child.id, &node.id));
            self.collect(child);
        }
        self.children.push((&node.id, ids));
    }

    fn finish(&mut self) {
        blocksuite_playground_doc::wasm_sort::sort_unstable_by_key(&mut self.parent, |(k, _)| *k);
        blocksuite_playground_doc::wasm_sort::sort_unstable_by_key(&mut self.children, |(k, _)| *k);
    }

    fn dir(&self, id: &str) -> MindmapLayoutType {
        let mut current = id;
        while let Some(&parent) = sorted_get(&self.parent, current) {
            if parent == self.root {
                return if self.left.contains(&current) {
                    MindmapLayoutType::Left
                } else {
                    MindmapLayoutType::Right
                };
            }
            current = parent;
        }
        self.layout
    }

    fn side(&self, side: MindmapLayoutType) -> &[&'a str] {
        match side {
            MindmapLayoutType::Left => &self.left,
            _ => &self.right,
        }
    }

    fn first_child(&self, id: &str, side: MindmapLayoutType) -> Option<&'a str> {
        if id == self.root {
            return self.side(side).first().copied();
        }
        sorted_get(&self.children, id)?.first().copied()
    }

    fn sibling(&self, id: &str, next: bool, side: MindmapLayoutType) -> Option<&'a str> {
        let parent = *sorted_get(&self.parent, id)?;
        let list: &[&str] = if parent == self.root && side != MindmapLayoutType::Balance {
            self.side(side)
        } else {
            sorted_get(&self.children, parent)?
        };
        let idx = list.iter().position(|c| *c == id)?;
        let target = if next { idx + 1 } else { idx.checked_sub(1)? };
        list.get(target).copied()
    }
}

/// The node that `key` selects from `node_id`, or `None` when the tree has no node there.
pub fn mindmap_arrow_target(
    mindmap: &SurfaceMindmap,
    node_id: &str,
    key: ArrowKey,
) -> Option<String> {
    let tree = build_mindmap_tree(mindmap)?;
    let root_children: Vec<&str> = tree.root.children.iter().map(|c| c.id.as_str()).collect();
    let (left, right) = match mindmap.layout_type {
        MindmapLayoutType::Right => (Vec::new(), root_children),
        MindmapLayoutType::Left => (root_children, Vec::new()),
        MindmapLayoutType::Balance => {
            let split = root_children.len().div_ceil(2);
            let mut left = root_children[split..].to_vec();
            left.reverse();
            (left, root_children[..split].to_vec())
        }
    };
    let mut topo = Topology {
        root: &tree.root.id,
        layout: mindmap.layout_type,
        parent: Vec::new(),
        children: Vec::new(),
        left,
        right,
    };
    topo.collect(&tree.root);
    topo.finish();
    if sorted_get(&topo.children, node_id).is_none() {
        return None;
    }
    let dir = topo.dir(node_id);
    let parent = || sorted_get(&topo.parent, node_id).copied();
    let target = match key {
        ArrowKey::Up | ArrowKey::Down => topo.sibling(node_id, key == ArrowKey::Down, dir),
        ArrowKey::Left if dir == MindmapLayoutType::Right => parent(),
        ArrowKey::Left => topo.first_child(node_id, MindmapLayoutType::Left),
        ArrowKey::Right if dir == MindmapLayoutType::Left => parent(),
        ArrowKey::Right => topo.first_child(node_id, MindmapLayoutType::Right),
    };
    target.map(str::to_string)
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::read::{MindmapNodeDetail, MindmapStyle};

    use super::*;

    /// `r` with children `a b c d` (in index order) and `a` with children `a1 a2`.
    fn mindmap(layout_type: MindmapLayoutType) -> SurfaceMindmap {
        let node = |index: &str, parent: Option<&str>| MindmapNodeDetail {
            index: index.into(),
            parent: parent.map(str::to_string),
            collapsed: false,
        };
        SurfaceMindmap {
            layout_type,
            style: MindmapStyle::One,
            nodes: [
                ("r", node("a0", None)),
                ("a", node("a0", Some("r"))),
                ("b", node("a1", Some("r"))),
                ("c", node("a2", Some("r"))),
                ("d", node("a3", Some("r"))),
                ("a1", node("a0", Some("a"))),
                ("a2", node("a1", Some("a"))),
            ]
            .into_iter()
            .map(|(id, detail)| (id.to_string(), detail))
            .collect(),
        }
    }

    #[test]
    fn mindmap_arrow_target_follows_layout_side_siblings_and_parents() {
        use ArrowKey::{Down, Left, Right, Up};
        use MindmapLayoutType::{Balance, Left as L, Right as R};
        let cases: &[(MindmapLayoutType, &str, ArrowKey, Option<&str>)] = &[
            (R, "r", Right, Some("a")),
            (R, "r", Left, None),
            (R, "r", Down, None),
            (R, "a", Down, Some("b")),
            (R, "b", Up, Some("a")),
            (R, "a", Up, None),
            (R, "d", Down, None),
            (R, "a", Left, Some("r")),
            (R, "a", Right, Some("a1")),
            (R, "a1", Down, Some("a2")),
            (R, "a2", Left, Some("a")),
            (L, "r", Left, Some("a")),
            (L, "r", Right, None),
            (L, "a", Right, Some("r")),
            (L, "a", Left, Some("a1")),
            (Balance, "r", Right, Some("a")),
            (Balance, "r", Left, Some("d")),
            (Balance, "a", Down, Some("b")),
            (Balance, "b", Down, None),
            (Balance, "d", Down, Some("c")),
            (Balance, "c", Down, None),
            (Balance, "c", Right, Some("r")),
            (Balance, "a", Left, Some("r")),
            (Balance, "a", Right, Some("a1")),
            (R, "missing", Down, None),
        ];
        for (layout, from, key, expected) in cases {
            assert_eq!(
                mindmap_arrow_target(&mindmap(*layout), from, *key).as_deref(),
                *expected,
                "{layout:?} {from} {key:?}"
            );
        }
    }
}
