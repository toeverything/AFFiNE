//! The proof that a cloud workspace came from this move.
//!
//! The create request carries a seed: the local root plus one transient edit under a new
//! random client ID. When the create response is lost, a new workspace whose root state vector
//! covers every item of the seed holds it, so this move created it. The random client makes
//! the seed of each move unique, even for two devices that restored the same backup. The edit
//! adds a tag with a random ID and removes it, so the pages, tags, and `meta` keys stay as
//! they were.

use std::collections::BTreeMap;

use affine_store::{
    LOCAL_USER_ID,
    workspace_db::{NavigationEdit, WorkspaceDb, WorkspaceRootDoc, WorkspaceTag},
};

use crate::{ClientError, ClientResult};

/// The highest Yjs client ID.
const MAX_CLIENT_ID: u64 = (1 << 53) - 1;

/// What the root of a candidate workspace shows about the seed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RootCheck {
    /// The root holds every item of the seed.
    Matched,
    /// The root has content, and it lacks items of the seed.
    Foreign,
    /// The root is empty or unreadable, for example while the server still writes it.
    PendingRoot,
}

fn random_u64() -> ClientResult<u64> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|err| ClientError::Store(err.to_string()))?;
    Ok(u64::from_le_bytes(bytes))
}

/// A random client ID that `taken` does not contain.
fn fresh_client_id(taken: &BTreeMap<u64, u64>) -> ClientResult<u64> {
    loop {
        let id = (random_u64()? % MAX_CLIENT_ID).max(1);
        if !taken.contains_key(&id) {
            return Ok(id);
        }
    }
}

/// The seed root of the cloud workspace: the local root and one transient edit under a fresh
/// client ID. An uninitialized local root gets the initial `meta` instead.
pub fn seed_root_update(local_workspace_id: &str, local_root_v1: &[u8]) -> ClientResult<Vec<u8>> {
    let local = WorkspaceRootDoc::from_update_v1(local_workspace_id, 1, local_root_v1)?;
    let taken = state_vector(&local.encode_state_vector_v1()?)?;
    let client_id = fresh_client_id(&taken)?;
    let mut db = WorkspaceDb::from_root_update_v1(
        local_workspace_id,
        LOCAL_USER_ID,
        client_id,
        local_root_v1,
        &[],
    )?;
    if db.root().is_meta_initialized() {
        let tag_id = format!("enable-cloud-{:016x}", random_u64()?);
        let tag = WorkspaceTag {
            id: tag_id.clone(),
            name: String::new(),
            color: String::new(),
        };
        db.edit_navigation(&NavigationEdit::CreateTag(tag), 0)?;
        db.edit_navigation(&NavigationEdit::DeleteTag(tag_id), 0)?;
    } else {
        db.initialize_meta()?;
    }
    Ok(db.root().encode_update_v1()?)
}

/// Check whether `root_update_v1` holds every item of `seed_v1`. Deletions and later edits on
/// either side do not change the answer.
pub fn check_root(seed_v1: &[u8], root_update_v1: &[u8]) -> ClientResult<RootCheck> {
    let seed = WorkspaceRootDoc::from_update_v1("seed", 1, seed_v1)?;
    let seed_sv = state_vector(&seed.encode_state_vector_v1()?)?;
    if seed_sv.is_empty() {
        return Err(ClientError::Store("the seed root is empty".into()));
    }
    let Ok(root) = WorkspaceRootDoc::from_update_v1("candidate", 2, root_update_v1) else {
        return Ok(RootCheck::PendingRoot);
    };
    let root_sv = state_vector(&root.encode_state_vector_v1()?)?;
    if root_sv.is_empty() {
        return Ok(RootCheck::PendingRoot);
    }
    let holds_seed = seed_sv
        .iter()
        .all(|(client, clock)| root_sv.get(client).is_some_and(|have| have >= clock));
    Ok(if holds_seed {
        RootCheck::Matched
    } else {
        RootCheck::Foreign
    })
}

/// Check the clocks and deletions that the target read-back covers.
pub(super) fn target_covers_local(target_v1: &[u8], local_v1: &[u8]) -> ClientResult<bool> {
    let local = WorkspaceRootDoc::from_update_v1("local", 1, local_v1)?;
    let Ok(mut target) = WorkspaceRootDoc::from_update_v1("target", 2, target_v1) else {
        return Ok(false);
    };
    let target_sv_v1 = target.encode_state_vector_v1()?;
    let target_sv = state_vector(&target_sv_v1)?;
    let local_sv = state_vector(&local.encode_state_vector_v1()?)?;
    if !local_sv
        .iter()
        .all(|(client, clock)| target_sv.get(client).is_some_and(|have| have >= clock))
    {
        return Ok(false);
    }
    if local_v1.is_empty() || local_v1 == [0, 0] {
        return Ok(true);
    }
    // A diff at the target's own clocks includes its canonical delete set. Merging
    // the local update must add no new clocks or deletions.
    let before = target.encode_diff_v1(&target_sv_v1)?;
    target.apply_remote_update(local_v1)?;
    Ok(before == target.encode_diff_v1(&target_sv_v1)?)
}

/// Read a Yjs V1 state vector: a count, then a client ID and its next clock for each client.
fn state_vector(bytes: &[u8]) -> ClientResult<BTreeMap<u64, u64>> {
    let invalid = || ClientError::Store("invalid state vector".into());
    let mut rest = bytes;
    let mut next = || -> ClientResult<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let (&byte, tail) = rest.split_first().ok_or_else(invalid)?;
            rest = tail;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(invalid())
    };
    let count = next()?;
    let mut clocks = BTreeMap::new();
    for _ in 0..count {
        let client = next()?;
        let clock = next()?;
        if clock > 0 {
            clocks.insert(client, clock);
        }
    }
    Ok(clocks)
}

#[cfg(test)]
mod tests {
    use y_octo::{Any, DocOptions};

    use super::*;

    fn local_root() -> Vec<u8> {
        let mut root = WorkspaceRootDoc::new("local-ws", 4242);
        root.initialize_meta().unwrap();
        root.create_page(
            affine_store::workspace_db::PageIdSource::Explicit("page-1"),
            "Plan",
            10,
        )
        .unwrap();
        root.encode_update_v1().unwrap()
    }

    #[test]
    fn a_root_holds_the_seed_after_merges_and_deletions() {
        let seed = seed_root_update("local-ws", &local_root()).unwrap();
        assert_eq!(check_root(&seed, &seed).unwrap(), RootCheck::Matched);

        // The server merges the seed with later edits from other clients and re-encodes it.
        let mut server = DocOptions::from_identity(7, "cloud-1".to_string()).build();
        server.apply_update_from_binary_v1(&seed).unwrap();
        let mut meta = server.get_or_create_map("meta").unwrap();
        for name in ["Notes", "Renamed"] {
            meta.insert("name".to_string(), Any::String(name.into()))
                .unwrap();
        }
        let merged = server.encode_update_v1().unwrap();
        assert_eq!(check_root(&seed, &merged).unwrap(), RootCheck::Matched);

        let mut other = WorkspaceRootDoc::new("other", 99);
        other.initialize_meta().unwrap();
        let other = other.encode_update_v1().unwrap();
        for (root, expected) in [
            (&other[..], RootCheck::Foreign),
            (&[][..], RootCheck::PendingRoot),
            (&[0, 0][..], RootCheck::PendingRoot),
            (&b"garbage"[..], RootCheck::PendingRoot),
        ] {
            assert_eq!(check_root(&seed, root).unwrap(), expected);
        }
    }

    #[test]
    fn two_moves_of_one_backup_get_distinct_seeds_with_the_same_content() {
        let backup = local_root();
        let first = seed_root_update("local-ws", &backup).unwrap();
        let second = seed_root_update("local-ws", &backup).unwrap();
        assert_eq!(check_root(&first, &second).unwrap(), RootCheck::Foreign);
        assert_eq!(check_root(&second, &first).unwrap(), RootCheck::Foreign);
        // The seed keeps the pages and leaves no tag behind.
        let local = WorkspaceRootDoc::from_update_v1("x", 1, &backup).unwrap();
        let seeded = WorkspaceRootDoc::from_update_v1("x", 1, &first).unwrap();
        assert_eq!(seeded.list_pages().unwrap(), local.list_pages().unwrap());
        assert_eq!(
            seeded.defined_tag_ids().unwrap(),
            local.defined_tag_ids().unwrap()
        );

        // An empty local root gets an initialized root under a fresh client.
        let empty = seed_root_update("local-ws", &[]).unwrap();
        let root = WorkspaceRootDoc::from_update_v1("x", 1, &empty).unwrap();
        assert!(root.is_meta_initialized());
        assert!(check_root(&[], &empty).is_err());
        assert_eq!(
            state_vector(&[2, 5, 3, 0x80, 0x01, 1]).unwrap(),
            BTreeMap::from([(5, 3), (128, 1)])
        );
        assert!(state_vector(&[1, 5]).is_err());
    }
}
