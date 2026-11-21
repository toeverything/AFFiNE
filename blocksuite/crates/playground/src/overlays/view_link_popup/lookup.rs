//! Pure delta lookups and container checks for inline links and `@reference` chips.

use blocksuite_editor::clipboard::sanitize::sanitize_url;
use blocksuite_playground_doc::read::{BlockNode, RichText};
use y_octo::{AHashMap, Any, TextDeltaOp, TextInsert};

pub(super) fn sanitize_external_url(raw: &str) -> Option<String> {
    let clean = sanitize_url(raw)?;
    if clean.starts_with('#') {
        return None;
    }
    Some(clean)
}

/// Find the contiguous UTF-16 range `[start, end)` and URL of an inline `link` mark at `offset`.
pub(super) fn link_range_at(rich: &RichText, offset: usize) -> Option<(usize, usize, String)> {
    let mut pos = 0usize;
    let mut active_url: Option<String> = None;
    let mut run_start = 0usize;
    let mut run_end = 0usize;
    let mut found: Option<(usize, usize, String)> = None;

    for op in &rich.delta {
        let TextDeltaOp::Insert { insert, format } = op else {
            continue;
        };
        let len = match insert {
            TextInsert::Text(s) => s.encode_utf16().count(),
            TextInsert::Embed(_) => 1,
        };
        let op_url = format.as_ref().and_then(|attrs| match attrs.get("link") {
            Some(Any::String(u)) if !u.is_empty() => Some(u.clone()),
            _ => None,
        });
        if op_url == active_url && active_url.is_some() {
            run_end = pos + len;
        } else {
            if let Some(url) = active_url.take()
                && offset >= run_start
                && offset < run_end
            {
                found = Some((run_start, run_end, url));
                break;
            }
            if let Some(url) = op_url {
                active_url = Some(url);
                run_start = pos;
                run_end = pos + len;
            }
        }
        pos += len;
    }
    if found.is_none()
        && let Some(url) = active_url
        && offset >= run_start
        && offset < run_end
    {
        found = Some((run_start, run_end, url));
    }
    found
}

/// Collect all live UTF-16 sub-ranges inside `[clamp_start, clamp_end)` whose `link`
/// attribute equals `expected_url`.
pub(in crate::overlays) fn matching_link_subranges(
    rich: &RichText,
    clamp_start: usize,
    clamp_end: usize,
    expected_url: &str,
) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut pos = 0usize;
    for op in &rich.delta {
        let TextDeltaOp::Insert { insert, format } = op else {
            continue;
        };
        let len = match insert {
            TextInsert::Text(s) => s.encode_utf16().count(),
            TextInsert::Embed(_) => 1,
        };
        let next = pos + len;
        let matches_url = format.as_ref().is_some_and(
            |attrs| matches!(attrs.get("link"), Some(Any::String(u)) if u == expected_url),
        );
        if matches_url {
            let s = pos.max(clamp_start);
            let e = next.min(clamp_end);
            if s < e {
                if let Some(last) = out.last_mut()
                    && last.1 == s
                {
                    last.1 = e;
                } else {
                    out.push((s, e));
                }
            }
        }
        pos = next;
    }
    out
}

/// Whether `kind` is the `type` of a document reference: `LinkedPage`, or the `Subpage` of
/// older documents, which `0.27.5` `affine-reference` also opens.
pub(super) fn is_reference_kind(kind: &str) -> bool {
    matches!(kind, "LinkedPage" | "Subpage")
}

/// Find the inline document reference at UTF-16 `offset` (optionally requiring `pageId` to
/// match `expected_page_id`). Equal references side by side are one run of the text.
pub(super) fn reference_entry_at(
    rich: &RichText,
    offset: usize,
    expected_page_id: Option<&str>,
) -> Option<(usize, String, AHashMap<String, Any>)> {
    let mut pos = 0usize;
    for op in &rich.delta {
        let TextDeltaOp::Insert { insert, format } = op else {
            continue;
        };
        let len = match insert {
            TextInsert::Text(s) => s.encode_utf16().count(),
            TextInsert::Embed(_) => 1,
        };
        if (pos..pos + len).contains(&offset)
            && let Some(Any::Object(obj)) = format.as_ref().and_then(|a| a.get("reference"))
            && matches!(obj.get("type"), Some(Any::String(t)) if is_reference_kind(t))
            && let Some(Any::String(pid)) = obj.get("pageId")
            && !pid.is_empty()
            && expected_page_id.is_none_or(|expected| pid == expected)
        {
            return Some((offset, pid.clone(), (**obj).clone()));
        }
        pos += len;
    }
    None
}

/// Find an inline document reference chip at UTF-16 `offset`.
#[cfg(test)]
pub(in crate::overlays) fn reference_at(rich: &RichText, offset: usize) -> Option<(usize, String)> {
    let (pos, page_id, _) = reference_entry_at(rich, offset, None)?;
    Some((pos, page_id))
}

/// Read and clone the live `reference` `Any::Object` at `utf16_offset` if its `pageId` matches.
/// Equal references side by side are one run of the text.
pub(in crate::overlays) fn reference_object_at(
    rich: &RichText,
    utf16_offset: usize,
    expected_page_id: &str,
) -> Option<AHashMap<String, Any>> {
    let (_, _, obj) = reference_entry_at(rich, utf16_offset, Some(expected_page_id))?;
    Some(obj)
}

pub(super) fn has_block_or_element_params(ref_obj: &AHashMap<String, Any>) -> bool {
    let Some(Any::Object(params)) = ref_obj.get("params") else {
        return false;
    };
    let non_empty = |key: &str| match params.get(key) {
        Some(Any::Array(a)) => !a.is_empty(),
        Some(Any::String(s)) => !s.is_empty(),
        _ => false,
    };
    non_empty("blockIds") || non_empty("elementIds")
}

/// Whether `target_id` or one of its ancestors is a table or a database, and whether it or one
/// of its ancestors is an edgeless text or a synced doc, in one walk of the tree.
pub(super) fn reference_container_flags(node: &BlockNode, target_id: &str) -> (bool, bool) {
    fn walk(
        cur: &BlockNode,
        target_id: &str,
        (in_table, in_edgeless): (bool, bool),
    ) -> Option<(bool, bool)> {
        let flavour = cur.flavour.as_str();
        let flags = (
            in_table || matches!(flavour, "affine:table" | "affine:database"),
            in_edgeless || matches!(flavour, "affine:edgeless-text" | "affine:embed-synced-doc"),
        );
        if cur.id == target_id {
            return Some(flags);
        }
        cur.children
            .iter()
            .find_map(|child| walk(child, target_id, flags))
    }
    walk(node, target_id, (false, false)).unwrap_or((false, false))
}
