//! In-place reconciliation of editable Markdown blocks with the existing `y-octo` block tree.
//!
//! The reconciler keeps block IDs stable. It matches equal blocks first, then reuses old blocks of
//! the same flavour, and creates or removes blocks only for the remainder.

use std::collections::{HashMap, HashSet, VecDeque};

use server_types::DomainError;

use super::{
  MarkdownBlock, array_child_ids, create_block_from_md, extract_editable_md_block, map_bool, map_str,
  replace_ytext_in_place, set_str, y_err,
};

/// Updates `block_id` to `md` and skips all writes when the block already renders as `md`.
pub(super) fn update_block_in_place(
  doc: &y_octo::Doc,
  blocks: &mut y_octo::Map,
  block_id: &str,
  md: &MarkdownBlock,
) -> Result<(), DomainError> {
  #[cfg(test)]
  work::tally(|w| w.extract_calls += 1);
  if extract_editable_md_block(blocks, block_id, 0, &mut HashSet::new()).as_ref() == Some(md) {
    return Ok(());
  }
  apply_block_update_in_place(doc, blocks, block_id, md)
}
/// Writes `md` into `block_id`. Each field write is guarded, so equal fields stay untouched.
/// The caller must know that the block does not already render as `md`.
fn apply_block_update_in_place(
  doc: &y_octo::Doc,
  blocks: &mut y_octo::Map,
  block_id: &str,
  md: &MarkdownBlock,
) -> Result<(), DomainError> {
  let Some(y_octo::Value::Map(mut m)) = blocks.get(block_id) else {
    return Ok(());
  };
  match md {
    MarkdownBlock::Paragraph(kind, text) => {
      if map_str(&m, "prop:type").as_deref() != Some(*kind) {
        set_str(&mut m, "prop:type", *kind)?;
      }
      replace_ytext_in_place(doc, &mut m, "prop:text", text)?;
    }
    MarkdownBlock::List(kind, checked, text, children) => {
      if map_str(&m, "prop:type").as_deref() != Some(*kind) {
        set_str(&mut m, "prop:type", *kind)?;
      }
      if *kind == "todo" && map_bool(&m, "prop:checked") != checked.unwrap_or(false) {
        m.insert("prop:checked".to_owned(), y_octo::Any::from(checked.unwrap_or(false)))
          .map_err(y_err)?;
      }
      replace_ytext_in_place(doc, &mut m, "prop:text", text)?;
      let old_cids = array_child_ids(&m);
      let new_cids = reconcile_editable_sequence(doc, blocks, &old_cids, children)?;
      if old_cids != new_cids {
        set_children_array(doc, &mut m, &new_cids)?;
      }
    }
    MarkdownBlock::Code(language, text) => {
      if map_str(&m, "prop:language").as_deref() != Some(language.as_str()) {
        set_str(&mut m, "prop:language", language.clone())?;
      }
      replace_ytext_in_place(doc, &mut m, "prop:text", text)?;
    }
    MarkdownBlock::Divider => {}
    MarkdownBlock::Image(caption, _) => {
      if map_str(&m, "prop:caption").as_deref() != Some(caption.as_str()) {
        set_str(&mut m, "prop:caption", caption.clone())?;
      }
    }
  }
  Ok(())
}
fn remove_editable_subtree(blocks: &mut y_octo::Map, block_id: &str, depth: usize, visited: &mut HashSet<String>) {
  if depth > 64 || !visited.insert(block_id.to_owned()) {
    return;
  }
  if let Some(y_octo::Value::Map(m)) = blocks.get(block_id) {
    for cid in array_child_ids(&m) {
      remove_editable_subtree(blocks, &cid, depth + 1, visited);
    }
  }
  blocks.remove(block_id);
}
pub(super) fn set_children_array(
  doc: &y_octo::Doc,
  parent: &mut y_octo::Map,
  new_ids: &[String],
) -> Result<(), DomainError> {
  let mut arr = match parent.get("sys:children") {
    Some(y_octo::Value::Array(mut a)) => {
      if !a.is_empty() {
        a.remove(0, a.len()).map_err(y_err)?;
      }
      a
    }
    _ => {
      parent
        .insert("sys:children".to_owned(), doc.create_array().map_err(y_err)?)
        .map_err(y_err)?;
      let Some(y_octo::Value::Array(a)) = parent.get("sys:children") else {
        return Ok(());
      };
      a
    }
  };
  for id in new_ids {
    arr.insert(arr.len(), y_octo::Any::String(id.clone())).map_err(y_err)?;
  }
  Ok(())
}
/// Maps `new_blocks` onto `old_ids` and returns the new child ID sequence.
///
/// The work is `O(N)` in `old_ids.len() + new_blocks.len()`: each old block is extracted once,
/// and each new block does at most one hash probe per phase.
pub(super) fn reconcile_editable_sequence(
  doc: &y_octo::Doc,
  blocks: &mut y_octo::Map,
  old_ids: &[String],
  new_blocks: &[MarkdownBlock],
) -> Result<Vec<String>, DomainError> {
  if old_ids.is_empty() && new_blocks.is_empty() {
    return Ok(Vec::new());
  }
  #[cfg(test)]
  work::tally(|w| w.sequences += 1);
  let mut used_old = vec![false; old_ids.len()];
  let mut assigned: Vec<Option<String>> = vec![None; new_blocks.len()];
  #[cfg(not(test))]
  let mut exact_index = HashMap::<_, VecDeque<_>>::with_capacity(old_ids.len());
  #[cfg(test)]
  let mut exact_index = HashMap::<_, VecDeque<_>, _>::with_capacity_and_hasher(
    old_ids.len(),
    std::hash::BuildHasherDefault::<std::hash::DefaultHasher>::default(),
  );
  let mut visited = HashSet::new();
  for (oi, oid) in old_ids.iter().enumerate() {
    visited.clear();
    #[cfg(test)]
    work::tally(|w| w.extract_calls += 1);
    if let Some(md) = extract_editable_md_block(blocks, oid, 0, &mut visited) {
      #[cfg(test)]
      let md = work::ExactKey(std::borrow::Cow::Owned(md));
      #[cfg(test)]
      work::tally(|w| w.index_ops += 1);
      exact_index.entry(md).or_default().push_back((oi, oid.clone()));
    }
  }
  for (ni, md) in new_blocks.iter().enumerate() {
    #[cfg(test)]
    let md = &work::ExactKey(std::borrow::Cow::Borrowed(md));
    #[cfg(test)]
    work::tally(|w| w.index_ops += 1);
    if let Some(q) = exact_index.get_mut(md)
      && let Some((oi, oid)) = q.pop_front()
    {
      used_old[oi] = true;
      assigned[ni] = Some(oid);
    }
  }
  let mut flavour_index: HashMap<String, VecDeque<(usize, String)>> = HashMap::new();
  for (oi, oid) in old_ids.iter().enumerate() {
    if !used_old[oi]
      && let Some(y_octo::Value::Map(m)) = blocks.get(oid)
      && let Some(flavour) = map_str(&m, "sys:flavour")
    {
      #[cfg(test)]
      work::tally(|w| w.index_ops += 1);
      flavour_index.entry(flavour).or_default().push_back((oi, oid.clone()));
    }
  }
  // An old block left over from the exact phase never renders as any unassigned new block: an equal
  // new block would have taken it there. So skip the equality check and apply the update directly.
  for (ni, md) in new_blocks.iter().enumerate() {
    if assigned[ni].is_some() {
      continue;
    }
    #[cfg(test)]
    work::tally(|w| w.index_ops += 1);
    if let Some(q) = flavour_index.get_mut(md.flavour())
      && let Some((oi, oid)) = q.pop_front()
    {
      used_old[oi] = true;
      apply_block_update_in_place(doc, blocks, &oid, md)?;
      assigned[ni] = Some(oid);
    }
  }
  let mut result = Vec::with_capacity(new_blocks.len());
  for (ni, md) in new_blocks.iter().enumerate() {
    result.push(match assigned[ni].take() {
      Some(oid) => oid,
      None => create_block_from_md(doc, blocks, md)?,
    });
  }
  let mut rm_visited = HashSet::new();
  for (oi, oid) in old_ids.iter().enumerate() {
    if !used_old[oi] {
      remove_editable_subtree(blocks, oid, 0, &mut rm_visited);
    }
  }
  Ok(result)
}
#[cfg(test)]
mod work {
  use std::{
    borrow::Cow,
    cell::Cell,
    hash::{Hash, Hasher},
  };

  use super::MarkdownBlock;

  pub(super) struct ExactKey<'a>(pub Cow<'a, MarkdownBlock>);

  impl PartialEq for ExactKey<'_> {
    fn eq(&self, other: &Self) -> bool {
      tally(|w| w.candidate_comparisons += 1);
      self.0 == other.0
    }
  }

  impl Eq for ExactKey<'_> {}

  impl Hash for ExactKey<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
      self.0.hash(state);
    }
  }

  #[derive(Clone, Copy, Debug, Default)]
  pub(super) struct Work {
    pub sequences: usize,
    pub extract_calls: usize,
    pub index_ops: usize,
    pub candidate_comparisons: usize,
  }

  thread_local! {
    static WORK: Cell<Work> = const {
      Cell::new(Work { sequences: 0, extract_calls: 0, index_ops: 0, candidate_comparisons: 0 })
    };
  }

  pub(super) fn tally(f: impl FnOnce(&mut Work)) {
    WORK.with(|c| {
      let mut w = c.get();
      f(&mut w);
      c.set(w);
    });
  }

  pub(super) fn take() -> Work {
    WORK.with(Cell::take)
  }
}

#[cfg(test)]
mod tests {
  use std::borrow::Cow;

  use super::super::{
    array_child_ids, build_yjs_doc_binary, map_str, mutate_doc_body_delta, parse_markdown_checked, ytext_str,
  };
  use super::work::{self, ExactKey};

  const MAX_MATCH_WORK_PER_ITEM: usize = 5;

  fn list_markdown(word: &str, n: usize) -> String {
    (0..n).map(|i| format!("- {word} {i}")).collect::<Vec<_>>().join("\n")
  }

  fn note_children(doc: &y_octo::Doc) -> (y_octo::Map, Vec<String>) {
    let blocks = doc.get_or_create_map("blocks").expect("blocks map");
    let Some(y_octo::Value::Map(note)) = blocks.get("note:0") else {
      panic!("note:0 is missing");
    };
    (blocks, array_child_ids(&note))
  }

  fn note_items(update: &[u8]) -> Vec<(String, String)> {
    let doc = y_octo::Doc::try_from_binary_v1(update).expect("decode doc");
    let (blocks, ids) = note_children(&doc);
    ids
      .into_iter()
      .map(|id| {
        let Some(y_octo::Value::Map(m)) = blocks.get(&id) else {
          panic!("block {id} is missing");
        };
        let text = ytext_str(&m, "prop:text");
        (id, text)
      })
      .collect()
  }

  fn merge_body_delta(base: &[u8], delta: Vec<u8>) -> Vec<u8> {
    let delta = if delta.is_empty() { vec![0, 0] } else { delta };
    y_octo::merge_updates_v1(vec![base.to_vec(), delta])
      .expect("merge delta")
      .encode_v1()
      .expect("encode merged doc")
  }

  #[test]
  fn flat_list_rewrite_reuses_blocks_with_linear_deterministic_work() {
    let mut index_ops = Vec::new();
    for n in [500, 2000] {
      let base = build_yjs_doc_binary("Perf", &list_markdown("Old", n)).expect("build doc");
      let old_ids: Vec<String> = note_items(&base).into_iter().map(|(id, _)| id).collect();
      assert_eq!(old_ids.len(), n);
      work::take();
      let delta = mutate_doc_body_delta(&base, &list_markdown("New", n)).expect("rewrite list");
      let w = work::take();
      let merged = merge_body_delta(&base, delta);
      let items = note_items(&merged);
      let ids: Vec<&String> = items.iter().map(|(id, _)| id).collect();
      assert_eq!(
        ids,
        old_ids.iter().collect::<Vec<_>>(),
        "n={n}: every list block is reused in place"
      );
      for (i, (_, text)) in items.iter().enumerate() {
        assert_eq!(text, &format!("New {i}"), "n={n}: item {i}");
      }
      // Each old block is extracted once. Leaf items with no children do not start a nested sequence.
      assert_eq!(w.extract_calls, n, "n={n}: {w:?}");
      assert_eq!(w.sequences, 1, "n={n}: {w:?}");
      // Each phase inserts each old item and looks up each new item once.
      assert_eq!(w.index_ops, 4 * n, "n={n}: {w:?}");
      assert!(
        w.index_ops + w.candidate_comparisons <= MAX_MATCH_WORK_PER_ITEM * n,
        "n={n}: {w:?}"
      );
      eprintln!("n={n}: {w:?}");
      index_ops.push(w.index_ops);
    }
    assert_eq!(index_ops[1], 4 * index_ops[0]);
  }

  #[test]
  fn exact_key_work_budget_rejects_a_full_candidate_scan() {
    let n = 2000;
    let old = parse_markdown_checked(&list_markdown("Old", n)).expect("parse old list");
    let new = parse_markdown_checked(&list_markdown("New", n)).expect("parse new list");
    let candidates: Vec<_> = old.iter().map(|block| ExactKey(Cow::Borrowed(block))).collect();
    work::take();
    for block in &new {
      let key = ExactKey(Cow::Borrowed(block));
      assert!(!candidates.contains(&key));
    }
    let w = work::take();
    assert_eq!(w.candidate_comparisons, n * n);
    assert!(w.candidate_comparisons > MAX_MATCH_WORK_PER_ITEM * n);
    eprintln!("Full candidate scan n={n}: {w:?}");
  }

  #[test]
  fn reversible_image_preserves_id_and_writes_only_when_caption_changes() {
    let source = "blob-image";
    let base = build_yjs_doc_binary("Images", &format!("![Original]({source})")).expect("build image doc");
    let original = y_octo::Doc::try_from_binary_v1(&base).expect("decode original image doc");
    let (_, original_ids) = note_children(&original);
    assert_eq!(original_ids.len(), 1);
    let state_vector = |update: &[u8]| y_octo::encode_state_vector_from_update_v1(update).expect("encode state vector");
    let before_sv = state_vector(&base);

    for (caption, changed) in [("Original", false), ("Updated", true)] {
      let delta = mutate_doc_body_delta(&base, &format!("![{caption}]({source})")).expect("update image");
      let delta_bytes = delta.len();
      if !changed {
        assert!(delta.is_empty(), "unchanged image emits an empty Yjs update");
      }
      let merged = merge_body_delta(&base, delta);
      let after_sv = state_vector(&merged);
      assert_eq!(before_sv != after_sv, changed);
      let doc = y_octo::Doc::try_from_binary_v1(&merged).expect("decode updated image doc");
      let (blocks, ids) = note_children(&doc);
      assert_eq!(ids, original_ids);
      let Some(y_octo::Value::Map(image)) = blocks.get(&ids[0]) else {
        panic!("image block is missing");
      };
      assert_eq!(map_str(&image, "sys:id").as_deref(), Some(ids[0].as_str()));
      assert_eq!(map_str(&image, "prop:sourceId").as_deref(), Some(source));
      assert_eq!(map_str(&image, "prop:caption").as_deref(), Some(caption));
      eprintln!(
        "caption={caption}: delta bytes={delta_bytes}, state vector equal={}, image ID equal={}",
        before_sv == after_sv,
        ids == original_ids
      );
    }
  }
}
