use std::{
    collections::{BTreeMap, HashSet},
    time::Instant,
};

use affine_desktop::{DesktopDocStore, sqlite_loader::open_sqlite_workspace};
use affine_store::{blob::compute_blob_key, directory::DocMode};
use blocksuite_playground_doc::{
    read::{BlockContent, PageSnapshot, SurfaceElementKind},
    schema::{BlockSpec, ListType, MindmapNodeSpec, ParagraphType, SurfaceElementSpec},
    session::PageDocSession,
    try_random_client_id,
};
use y_octo::{DocOptions, DocSession, SessionConfig, SessionUndoConfig, TypeTarget, YTypeKind};

fn measure_run<T>(f: impl FnOnce() -> T) -> (T, u64, f64) {
    let ((out, elapsed_ms), stats) = crate::alloc::measure(|| {
        let start = Instant::now();
        let out = std::hint::black_box(f());
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        (out, elapsed_ms)
    });
    (out, stats.bytes, elapsed_ms)
}

fn first_nonempty_text(snapshot: &PageSnapshot) -> Option<String> {
    let root = snapshot.root.as_ref()?;
    for child in &root.children {
        if !child.is_page_visible_note() {
            continue;
        }
        for node in child.walk() {
            let text = match &node.content {
                BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                    text.plain.trim()
                }
                BlockContent::Callout { text, .. } => text.plain.trim(),
                BlockContent::Code { text, .. } => text.trim(),
                _ => "",
            };
            if !text.is_empty() {
                return Some(text.to_owned());
            }
        }
    }
    None
}

fn collect_snapshot_ids(snapshot: &PageSnapshot, used: &mut HashSet<String>) {
    for root in snapshot.root.iter().chain(&snapshot.detached) {
        for node in root.walk() {
            used.insert(node.id.clone());
            if let BlockContent::Surface { elements, .. } = &node.content {
                for element in elements {
                    used.insert(element.id.clone());
                }
            }
        }
    }
}

fn build_target_session(doc_id: &str, client_id: u64) -> PageDocSession {
    let mut target = PageDocSession::new(doc_id, client_id).expect("target session");
    target
        .add_block(
            "target-root",
            BlockSpec::Page {
                title: "Target Page".into(),
            },
            None,
            None,
            1,
        )
        .expect("target root");
    target
        .add_block(
            "target-surface",
            BlockSpec::Surface,
            Some("target-root"),
            None,
            2,
        )
        .expect("target surface");
    target
        .add_block(
            "target-note",
            BlockSpec::Note {
                xywh: Some("[60,80,500,260]".into()),
            },
            Some("target-root"),
            None,
            3,
        )
        .expect("target note");
    target
        .add_block(
            "target-p0",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            },
            Some("target-note"),
            None,
            4,
        )
        .expect("target paragraph");
    target
}

struct MediaFixture {
    img_key: String,
    img_bytes: Vec<u8>,
    att_key: String,
    att_bytes: Vec<u8>,
}

fn make_media_fixture() -> MediaFixture {
    let img_bytes = include_bytes!("../../../../../tests/fixtures/blue.png").to_vec();
    let img_key = compute_blob_key(&img_bytes);
    let mut att_bytes = vec![0u8; 4 * 1024 * 1024];
    for (idx, byte) in att_bytes.iter_mut().enumerate() {
        *byte = (idx.wrapping_mul(31) ^ (idx >> 9)) as u8;
    }
    let att_key = compute_blob_key(&att_bytes);
    MediaFixture {
        img_key,
        img_bytes,
        att_key,
        att_bytes,
    }
}

/// Build a template `PageDocSession` with `total_blocks` blocks (must be >= 8),
/// including `Surface`, `Frame`, `SurfaceRef`, `Mindmap`, `Image`, and a 4 MiB `Attachment`.
fn build_template_session(total_blocks: usize, media: &MediaFixture) -> PageDocSession {
    assert!(total_blocks >= 8);
    let mut tpl = PageDocSession::new("tpl-doc", 11).expect("tpl");
    tpl.add_block(
        "tpl-root",
        BlockSpec::Page {
            title: "Template Fixture".into(),
        },
        None,
        None,
        10,
    )
    .expect("root");
    tpl.add_block(
        "tpl-surface",
        BlockSpec::Surface,
        Some("tpl-root"),
        None,
        11,
    )
    .expect("surface");
    tpl.add_block(
        "tpl-frame",
        BlockSpec::Frame {
            title: "Hero Frame".into(),
            xywh: Some("[0,0,480,320]".into()),
            presentation_index: Some("a0".into()),
        },
        Some("tpl-surface"),
        None,
        12,
    )
    .expect("frame");
    tpl.add_surface_element(
        "tpl-surface",
        "tpl-shape-root",
        "a1",
        SurfaceElementSpec::Shape {
            shape_type: "rect".into(),
            xywh: "[20,20,120,60]".into(),
            seed: 7,
            filled: true,
            text: Some("Root".into()),
        },
        13,
    )
    .expect("shape root");
    tpl.add_surface_element(
        "tpl-surface",
        "tpl-shape-branch",
        "a2",
        SurfaceElementSpec::Shape {
            shape_type: "rect".into(),
            xywh: "[220,20,120,60]".into(),
            seed: 8,
            filled: true,
            text: Some("Branch".into()),
        },
        14,
    )
    .expect("shape branch");
    tpl.add_surface_element(
        "tpl-surface",
        "tpl-mindmap",
        "a3",
        SurfaceElementSpec::Mindmap {
            seed: 9,
            style: 1,
            layout_type: 0,
            children: vec![
                (
                    "tpl-shape-root".into(),
                    MindmapNodeSpec {
                        index: "a0".into(),
                        parent: None,
                        collapsed: false,
                    },
                ),
                (
                    "tpl-shape-branch".into(),
                    MindmapNodeSpec {
                        index: "a1".into(),
                        parent: Some("tpl-shape-root".into()),
                        collapsed: false,
                    },
                ),
            ],
        },
        15,
    )
    .expect("mindmap");
    tpl.add_block(
        "tpl-note",
        BlockSpec::Note {
            xywh: Some("[60,80,720,480]".into()),
        },
        Some("tpl-root"),
        None,
        16,
    )
    .expect("note");
    tpl.add_block(
        "tpl-sref",
        BlockSpec::SurfaceRef {
            reference: "tpl-frame".into(),
            ref_flavour: "affine:frame".into(),
            caption: "Hero".into(),
        },
        Some("tpl-note"),
        None,
        17,
    )
    .expect("surface ref");
    tpl.add_block(
        "tpl-image",
        BlockSpec::Image {
            source_id: media.img_key.clone(),
            caption: "Template diagram".into(),
            width: 256.0,
            height: 256.0,
            xywh: None,
        },
        Some("tpl-note"),
        None,
        18,
    )
    .expect("image");
    tpl.add_block(
        "tpl-attachment",
        BlockSpec::Attachment {
            name: "payload-4mib.bin".into(),
            size: media.att_bytes.len() as i64,
            mime_type: "application/octet-stream".into(),
            source_id: media.att_key.clone(),
            caption: "Binary archive".into(),
            embed: false,
        },
        Some("tpl-note"),
        None,
        19,
    )
    .expect("attachment");

    // Root + surface + frame + note + sref + image + attachment = 7 blocks so far.
    let remaining = total_blocks - 7;
    for idx in 0..remaining {
        let block_id = format!("tpl-body-{idx:04}");
        let spec = if idx % 5 == 0 {
            BlockSpec::List {
                list_type: ListType::Todo,
                text: format!("Checklist item {idx} with shared template payload"),
                checked: idx % 2 == 0,
                order: None,
            }
        } else {
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: format!(
                    "Template paragraph {idx}: reusable structure with enough text for snapshot parsing"
                ),
            }
        };
        tpl.add_block(&block_id, spec, Some("tpl-note"), None, 20 + idx as u64)
            .expect("body block");
    }
    tpl
}

fn run_unshared_clone(tpl: &PageDocSession, target: &mut PageDocSession, seq: &mut u64) -> Vec<u8> {
    let source_snap = tpl.read_page_snapshot().expect("source snap");
    assert!(source_snap.root.is_some());
    let before = target.encode_state_vector_v1().expect("sv");
    let mut used = HashSet::new();
    collect_snapshot_ids(&source_snap, &mut used);
    if let Ok(target_snap) = target.read_page_snapshot() {
        collect_snapshot_ids(&target_snap, &mut used);
    }
    let mut fresh_id = || loop {
        *seq += 1;
        let candidate = format!("tpl-a-{}", *seq);
        if used.insert(candidate.clone()) {
            return candidate;
        }
    };
    let commit = target
        .clone_body_blocks_from(tpl, &mut fresh_id, 100)
        .expect("unshared clone")
        .expect("commit");
    assert!(!commit.update.is_empty());
    let _ = first_nonempty_text(&source_snap);
    target.encode_diff_v1(&before).expect("diff")
}

fn run_shared_clone(tpl: &PageDocSession, target: &mut PageDocSession, seq: &mut u64) -> Vec<u8> {
    let source_snap = tpl.read_verified_page_snapshot().expect("verified source");
    assert!(source_snap.snapshot().root.is_some());
    let before = target.encode_state_vector_v1().expect("sv");
    let target_snap = target
        .read_verified_page_snapshot()
        .expect("verified target");
    let mut used = HashSet::with_capacity(
        source_snap.snapshot().block_count() + target_snap.snapshot().block_count(),
    );
    collect_snapshot_ids(source_snap.snapshot(), &mut used);
    collect_snapshot_ids(target_snap.snapshot(), &mut used);
    let mut fresh_id = || loop {
        *seq += 1;
        let candidate = format!("tpl-b-{}", *seq);
        if used.insert(candidate.clone()) {
            return candidate;
        }
    };
    let commit = target
        .clone_body_blocks_from_snapshots(
            tpl,
            Some(&source_snap),
            Some(&target_snap),
            &mut fresh_id,
            100,
        )
        .expect("shared clone")
        .expect("commit");
    assert!(!commit.update.is_empty());
    let _ = first_nonempty_text(source_snap.snapshot());
    target.encode_diff_v1(&before).expect("diff")
}

#[test]
fn template_clone_remaps_ids_rejects_corrupt_atomically_and_reads_remote_updates() {
    let media = make_media_fixture();
    let mut tpl = build_template_session(16, &media);

    // 1. Stale preflight snapshot after remote update must re-read latest authoritative content.
    let stale_snap = tpl.read_verified_page_snapshot().expect("preflight");
    let mut peer = PageDocSession::new("tpl-doc", 99).expect("peer");
    peer.apply_remote_update_v1(&tpl.encode_update_v1().expect("seed"))
        .expect("peer seed");
    let sv = peer.encode_state_vector_v1().expect("sv");
    peer.remove_text("tpl-body-0000", "prop:text", 0, 18, 200)
        .expect("clear");
    peer.insert_text("tpl-body-0000", "prop:text", 0, "Remote synced item", 201)
        .expect("insert");
    let delta = peer.encode_diff_v1(&sv).expect("diff");
    tpl.apply_remote_update_v1(&delta).expect("merge remote");
    assert!(!stale_snap.matches_session(&tpl));

    let mut target = build_target_session("doc-1", 21);
    let mut seq = 0u64;
    let commit = target
        .clone_body_blocks_from_snapshots(
            &tpl,
            Some(&stale_snap),
            None,
            &mut || {
                seq += 1;
                format!("remapped-{seq}")
            },
            300,
        )
        .expect("clone after remote update")
        .expect("commit");
    assert!(!commit.update.is_empty());

    let cloned = target.read_page_snapshot().expect("cloned");
    let root = cloned.root.as_ref().expect("root");
    let tpl_ids: HashSet<String> = tpl
        .read_page_snapshot()
        .expect("tpl")
        .root
        .unwrap()
        .children
        .iter()
        .flat_map(|c| c.walk())
        .map(|n| n.id.clone())
        .collect();
    let cloned_ids: HashSet<String> = root
        .children
        .iter()
        .flat_map(|c| c.walk())
        .map(|n| n.id.clone())
        .collect();
    assert!(cloned_ids.is_disjoint(&tpl_ids));

    // SurfaceRef -> Frame remapping & Mindmap parent remapping remain valid.
    let cloned_frame = root
        .walk()
        .find(|n| matches!(n.content, BlockContent::Frame { .. }))
        .expect("frame");
    let cloned_sref_target = root
        .walk()
        .find_map(|n| match &n.content {
            BlockContent::SurfaceRef { reference, .. } => Some(reference.clone()),
            _ => None,
        })
        .expect("sref");
    assert_eq!(cloned_sref_target, cloned_frame.id);
    let (elements, mindmap) = root
        .walk()
        .find_map(|n| match &n.content {
            BlockContent::Surface { elements, .. } => {
                elements.iter().find_map(|el| match &el.kind {
                    SurfaceElementKind::Mindmap(mm) => Some((elements, mm)),
                    _ => None,
                })
            }
            _ => None,
        })
        .expect("cloned mindmap");
    let (mm_root, _) = mindmap
        .nodes
        .iter()
        .find(|(_, node)| node.parent.is_none())
        .expect("mindmap root");
    let (mm_branch, mm_detail) = mindmap
        .nodes
        .iter()
        .find(|(_, node)| node.parent.is_some())
        .expect("mindmap branch");
    assert_eq!(mm_detail.parent.as_ref(), Some(mm_root));
    assert_ne!(mm_root, "tpl-shape-root");
    assert_ne!(mm_branch, "tpl-shape-branch");
    assert!(elements.iter().any(|el| &el.id == mm_root));
    assert!(elements.iter().any(|el| &el.id == mm_branch));
    assert!(root.walk().any(|n| match &n.content {
        BlockContent::List { text, .. } => text.plain.starts_with("Remote synced item"),
        _ => false,
    }));

    // 2. Corrupt template rejection + failure atomicity on target document.
    let mut corrupt = PageDocSession::new("corrupt", 33).expect("corrupt");
    let mut raw_corrupt = DocSession::with_config(
        DocOptions::from_identity(33, "corrupt".to_owned()),
        SessionConfig {
            undo: SessionUndoConfig::Custom,
        },
    );
    let blocks_text = raw_corrupt
        .ensure_root("blocks", YTypeKind::Text)
        .expect("text blocks");
    raw_corrupt
        .text_insert(&TypeTarget::Identity(blocks_text), 0, "broken")
        .expect("insert text");
    *corrupt.inner_mut() = raw_corrupt;

    let before_bytes = target.encode_update_v1().expect("before bytes");
    let before_snap = target.read_page_snapshot().expect("before snap");
    assert!(
        target
            .clone_body_blocks_from_snapshots(
                &corrupt,
                Some(&stale_snap),
                None,
                &mut || {
                    seq += 1;
                    format!("err-{seq}")
                },
                400,
            )
            .is_err(),
        "corrupt template must be rejected"
    );
    assert_eq!(
        target.encode_update_v1().expect("after bytes"),
        before_bytes
    );
    assert_eq!(
        target.read_page_snapshot().expect("after snap"),
        before_snap
    );
}

#[test]
fn desktop_512_block_template_with_media_survives_sqlite_cold_reopen_and_remote_update() {
    let media = make_media_fixture();
    let mut store = DesktopDocStore::seed_showcase("2026-12-06");
    let tpl_id = store.create_doc("Large Media Template", DocMode::Page, None, 1_000);
    let (surface_id, note_id, seed_bytes) = {
        let entry = store.get_doc(&tpl_id).expect("tpl");
        (
            entry.surface_id.clone(),
            entry.note_id.clone(),
            entry
                .try_session()
                .unwrap()
                .encode_update_v1()
                .expect("seed"),
        )
    };
    let mut builder = PageDocSession::new(&tpl_id, 76).expect("builder");
    builder.apply_remote_update_v1(&seed_bytes).expect("seed");
    let sv0 = builder.encode_state_vector_v1().expect("sv0");
    builder
        .add_block(
            "tpl-frame",
            BlockSpec::Frame {
                title: "Hero Frame".into(),
                xywh: Some("[0,0,480,320]".into()),
                presentation_index: Some("a0".into()),
            },
            Some(&surface_id),
            None,
            1_001,
        )
        .expect("frame");
    builder
        .add_block(
            "tpl-sref",
            BlockSpec::SurfaceRef {
                reference: "tpl-frame".into(),
                ref_flavour: "affine:frame".into(),
                caption: "Hero".into(),
            },
            Some(&note_id),
            None,
            1_002,
        )
        .expect("sref");
    builder
        .add_block(
            "tpl-image",
            BlockSpec::Image {
                source_id: media.img_key.clone(),
                caption: "Template diagram".into(),
                width: 256.0,
                height: 256.0,
                xywh: None,
            },
            Some(&note_id),
            None,
            1_003,
        )
        .expect("image");
    builder
        .add_block(
            "tpl-attachment",
            BlockSpec::Attachment {
                name: "payload-4mib.bin".into(),
                size: media.att_bytes.len() as i64,
                mime_type: "application/octet-stream".into(),
                source_id: media.att_key.clone(),
                caption: "Binary archive".into(),
                embed: false,
            },
            Some(&note_id),
            None,
            1_004,
        )
        .expect("attachment");
    // 4 initial blocks + frame + sref + image + attachment = 8 blocks; add 504 more -> 512 total.
    for idx in 0..504 {
        builder
            .add_block(
                format!("tpl-body-{idx:04}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("Template paragraph {idx}"),
                },
                Some(&note_id),
                None,
                1_005 + idx as u64,
            )
            .expect("body block");
    }
    let tpl_diff = builder.encode_diff_v1(&sv0).expect("tpl diff");
    assert!(store.apply_remote_doc_update(&tpl_id, &tpl_diff));
    assert!(store.set_doc_is_template(&tpl_id, true));

    // Apply a concurrent/remote edit to the template before creating a doc from it.
    let mut peer = PageDocSession::new(&tpl_id, 77).expect("peer");
    peer.apply_remote_update_v1(
        &store
            .get_doc(&tpl_id)
            .expect("tpl")
            .try_session()
            .unwrap()
            .encode_update_v1()
            .expect("seed"),
    )
    .expect("peer seed");
    let sv = peer.encode_state_vector_v1().expect("sv");
    peer.insert_text("tpl-body-0001", "prop:text", 0, "[UPDATED] ", 1_010)
        .expect("peer edit");
    let remote_diff = peer.encode_diff_v1(&sv).expect("diff");
    assert!(store.apply_remote_doc_update(&tpl_id, &remote_diff));

    // Corrupt template fails atomically in DesktopDocStore.
    let docs_before = store.docs.len();
    let broken_tpl = store.create_doc("Broken Template", DocMode::Page, None, 1_020);
    assert!(store.set_doc_is_template(&broken_tpl, true));
    let docs_with_broken = store.docs.len();
    assert_eq!(docs_with_broken, docs_before + 1);
    let _saved_broken = std::mem::replace(
        store
            .docs
            .get_mut(&broken_tpl)
            .expect("broken")
            .try_session_mut()
            .unwrap(),
        PageDocSession::new(&broken_tpl, 1).expect("empty"),
    );
    assert!(store.create_doc_from_template(&broken_tpl, 1_030).is_none());
    assert_eq!(store.docs.len(), docs_with_broken);

    // Apply the 512-block template with image and 4 MiB attachment.
    let created_id = store
        .create_doc_from_template(&tpl_id, 1_040)
        .expect("create doc from 512-block template");
    assert!(!store.doc_is_template(&created_id));

    let blobs = BTreeMap::from([
        (media.img_key.clone(), media.img_bytes.clone()),
        (media.att_key.clone(), media.att_bytes.clone()),
    ]);
    let backup = store
        .export_workspace_backup_with_blobs(&blobs, 1_050)
        .expect("export sqlite backup");
    let nonce = try_random_client_id().expect("nonce");
    let sqlite_path = std::env::temp_dir().join(format!("affine-r48e-cold-{nonce:x}.affine"));
    std::fs::write(&sqlite_path, &backup.bytes).expect("write sqlite");

    let (mut reopened, stats) = open_sqlite_workspace(&sqlite_path).expect("cold reopen");
    assert_eq!(stats.blob_count, 2);
    reopened
        .ensure_doc_hydrated(&created_id)
        .expect("hydrate cloned doc");
    let reopened_entry = reopened.get_doc(&created_id).expect("reopened doc");
    let reopened_snap = reopened_entry.snapshot();
    assert_eq!(reopened_snap.block_count(), 512);

    let root = reopened_snap.root.as_ref().expect("reopened root");
    let mut found_img = false;
    let mut found_att = false;
    let mut found_remote_edit = false;
    let mut frame_id = None;
    let mut sref_target = None;
    for node in root.walk() {
        match &node.content {
            BlockContent::Frame { .. } => frame_id = Some(node.id.clone()),
            BlockContent::SurfaceRef { reference, .. } => sref_target = Some(reference.clone()),
            BlockContent::Image { source_id, .. } => {
                assert_eq!(source_id, &media.img_key);
                found_img = true;
            }
            BlockContent::Attachment {
                source_id, size, ..
            } => {
                assert_eq!(source_id, &media.att_key);
                assert_eq!(*size, media.att_bytes.len() as i64);
                found_att = true;
            }
            BlockContent::Paragraph { text, .. } if text.plain.starts_with("[UPDATED] ") => {
                found_remote_edit = true;
            }
            _ => {}
        }
    }
    assert!(found_img, "cloned image block missing after cold reopen");
    assert!(
        found_att,
        "cloned 4 MiB attachment missing after cold reopen"
    );
    assert!(
        found_remote_edit,
        "remote update to template must survive clone and cold reopen"
    );
    assert_eq!(sref_target, frame_id);

    let loaded_blobs: BTreeMap<String, Vec<u8>> = reopened
        .sqlite_backing
        .as_ref()
        .expect("sqlite backing")
        .load_all_blobs()
        .expect("load blobs")
        .into_iter()
        .map(|(k, _, bytes)| (k, bytes))
        .collect();
    assert_eq!(loaded_blobs.get(&media.img_key), Some(&media.img_bytes));
    assert_eq!(loaded_blobs.get(&media.att_key), Some(&media.att_bytes));

    drop(reopened);
    let _ = std::fs::remove_file(&sqlite_path);
}

#[test]
fn ab_ba_ablation_512_block_and_8_block_templates() {
    let media = make_media_fixture();
    let tpl_512 = build_template_session(512, &media);
    let tpl_8 = build_template_session(8, &media);

    // Warmup both paths once to eliminate cold allocator/page-fault skew.
    for _ in 0..2 {
        let mut t1 = build_target_session("warm-a", 1);
        let mut t2 = build_target_session("warm-b", 2);
        let mut s1 = 0u64;
        let mut s2 = 0u64;
        let _ = run_unshared_clone(&tpl_512, &mut t1, &mut s1);
        let _ = run_shared_clone(&tpl_512, &mut t2, &mut s2);
    }

    // 4 AB/BA pairs = 8 balanced runs per workload (AB, BA, AB, BA).
    let schedule = [(true, false), (false, true), (true, false), (false, true)];

    let mut a_512_ms = Vec::new();
    let mut b_512_ms = Vec::new();
    let mut a_512_bytes = Vec::new();
    let mut b_512_bytes = Vec::new();
    let mut seq = 1000u64;

    for (pair_idx, &(a_first, _)) in schedule.iter().enumerate() {
        let mut run_one = |is_shared: bool, tag: &str| {
            let mut target =
                build_target_session(&format!("doc-512-{pair_idx}-{tag}"), 30 + pair_idx as u64);
            let (_, bytes, ms) = if is_shared {
                measure_run(|| run_shared_clone(&tpl_512, &mut target, &mut seq))
            } else {
                measure_run(|| run_unshared_clone(&tpl_512, &mut target, &mut seq))
            };
            (bytes, ms)
        };
        if a_first {
            let (ba, ma) = run_one(false, "a");
            let (bb, mb) = run_one(true, "b");
            a_512_bytes.push(ba);
            a_512_ms.push(ma);
            b_512_bytes.push(bb);
            b_512_ms.push(mb);
        } else {
            let (bb, mb) = run_one(true, "b");
            let (ba, ma) = run_one(false, "a");
            a_512_bytes.push(ba);
            a_512_ms.push(ma);
            b_512_bytes.push(bb);
            b_512_ms.push(mb);
        }
    }

    let mut a_8_ms = Vec::new();
    let mut b_8_ms = Vec::new();
    let mut a_8_bytes = Vec::new();
    let mut b_8_bytes = Vec::new();

    for (pair_idx, &(a_first, _)) in schedule.iter().enumerate() {
        let mut run_one = |is_shared: bool, tag: &str| {
            let mut target =
                build_target_session(&format!("doc-8-{pair_idx}-{tag}"), 50 + pair_idx as u64);
            let (_, bytes, ms) = if is_shared {
                measure_run(|| run_shared_clone(&tpl_8, &mut target, &mut seq))
            } else {
                measure_run(|| run_unshared_clone(&tpl_8, &mut target, &mut seq))
            };
            (bytes, ms)
        };
        if a_first {
            let (ba, ma) = run_one(false, "a");
            let (bb, mb) = run_one(true, "b");
            a_8_bytes.push(ba);
            a_8_ms.push(ma);
            b_8_bytes.push(bb);
            b_8_ms.push(mb);
        } else {
            let (bb, mb) = run_one(true, "b");
            let (ba, ma) = run_one(false, "a");
            a_8_bytes.push(ba);
            a_8_ms.push(ma);
            b_8_bytes.push(bb);
            b_8_ms.push(mb);
        }
    }

    let mean = |vals: &[f64]| vals.iter().sum::<f64>() / vals.len() as f64;
    let mean_u64 = |vals: &[u64]| vals.iter().sum::<u64>() as f64 / vals.len() as f64;

    let a512_ms_avg = mean(&a_512_ms);
    let b512_ms_avg = mean(&b_512_ms);
    let a512_mib = mean_u64(&a_512_bytes) / (1024.0 * 1024.0);
    let b512_mib = mean_u64(&b_512_bytes) / (1024.0 * 1024.0);
    let a512_mb = mean_u64(&a_512_bytes) / 1_000_000.0;
    let b512_mb = mean_u64(&b_512_bytes) / 1_000_000.0;
    let time_drop_512_pct = (a512_ms_avg - b512_ms_avg) / a512_ms_avg * 100.0;
    let alloc_drop_512_mib = a512_mib - b512_mib;
    let alloc_drop_512_mb = a512_mb - b512_mb;
    let alloc_drop_512_pct = (a512_mib - b512_mib) / a512_mib * 100.0;

    let a8_ms_avg = mean(&a_8_ms);
    let b8_ms_avg = mean(&b_8_ms);
    let a8_kb = mean_u64(&a_8_bytes) / 1024.0;
    let b8_kb = mean_u64(&b_8_bytes) / 1024.0;

    println!(
        "AB/BA 512-block+media: A={a512_ms_avg:.3}ms ({a512_mb:.2} MB / {a512_mib:.2} MiB) -> B={b512_ms_avg:.3}ms ({b512_mb:.2} MB / {b512_mib:.2} MiB) | time=-{time_drop_512_pct:.1}% alloc=-{alloc_drop_512_mb:.2} MB (-{alloc_drop_512_mib:.2} MiB / -{alloc_drop_512_pct:.1}%)"
    );
    println!(
        "AB/BA 8-block small:   A={a8_ms_avg:.3}ms ({a8_kb:.1} KiB) -> B={b8_ms_avg:.3}ms ({b8_kb:.1} KiB)"
    );
    for i in 0..schedule.len() {
        println!(
            "  pair {}: 512 A={:.3}ms/{}B vs B={:.3}ms/{}B | 8 A={:.3}ms/{}B vs B={:.3}ms/{}B",
            i + 1,
            a_512_ms[i],
            a_512_bytes[i],
            b_512_ms[i],
            b_512_bytes[i],
            a_8_ms[i],
            a_8_bytes[i],
            b_8_ms[i],
            b_8_bytes[i]
        );
    }

    // PageDocSession caches leaf blocks across reads and removes redundant y-octo decoding.
    // The shared path still avoids the second PageSnapshot tree assembly (~0.3 MiB after
    // trimming redundant pure-text props).
    assert!(
        alloc_drop_512_mib >= 0.2,
        "expected >= 0.2 MiB ({alloc_drop_512_mb:.2} MB) allocation drop on 512-block template, got {alloc_drop_512_mib:.2} MiB"
    );
    assert!(
        b8_kb <= a8_kb,
        "8-block small template allocations regressed: {a8_kb:.1} KiB -> {b8_kb:.1} KiB"
    );

    #[cfg(not(debug_assertions))]
    {
        assert!(
            time_drop_512_pct >= 5.0,
            "expected >= 5.0% wall-time drop in --release on 512-block template, got {time_drop_512_pct:.1}%"
        );
        assert!(
            b8_ms_avg <= a8_ms_avg * 1.05,
            "8-block small template timing regressed: {a8_ms_avg:.3}ms -> {b8_ms_avg:.3}ms"
        );
    }
}

#[test]
fn metadata_projection_and_local_open_measure_allocations_and_timing() {
    use std::{cell::RefCell, rc::Rc};

    use affine_desktop::{
        DesktopAppState, DesktopShellView, LocalDocStore, StoredDocs, StoredWorkspaces,
        showcase::SHOWCASE_WORKSPACE_ID,
    };
    use affine_store::workspace_db::{
        FavoriteKind, FavoritePosition, FavoriteRef, LOCAL_USER_ID, PageIdSource,
        UserdataTableName, WorkspaceDb,
    };
    use ui::{AppContext as _, Application, HeadlessPlatform};
    use ui_tokens::ThemeMode;

    const DOC_COUNT: usize = 500;
    const ROUNDS: usize = 5;
    const NOW_MS: i64 = 1_764_500_000_000;

    let mut db = WorkspaceDb::new(SHOWCASE_WORKSPACE_ID, LOCAL_USER_ID, 101);
    db.initialize_meta().expect("init meta");
    let mut stored_docs = StoredDocs::new();
    for i in 0..DOC_COUNT {
        let doc_id = format!("doc-bench-{i:04}");
        let title = format!("Bench Document {i:04}");
        db.create_page(PageIdSource::Explicit(&doc_id), &title, NOW_MS + i as i64)
            .expect("create page");
        let mut page = PageDocSession::new(&doc_id, 200 + i as u64).expect("page session");
        page.add_block(
            "root",
            BlockSpec::Page { title },
            None,
            None,
            (NOW_MS + i as i64) as u64,
        )
        .expect("root");
        page.add_block("surface", BlockSpec::Surface, Some("root"), None, 1)
            .expect("surface");
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .expect("note");
        page.add_block(
            "p1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: format!("Body paragraph for document {i:04}"),
            },
            Some("note"),
            None,
            3,
        )
        .expect("p1");
        stored_docs.insert(doc_id, vec![page.encode_update_v1().expect("encode page")]);
    }
    let fav_table_id = UserdataTableName::Favorite.local_doc_id(LOCAL_USER_ID);
    let initial_fav = db
        .place_favorite(
            &FavoriteRef::new(FavoriteKind::Doc, "doc-bench-0000"),
            FavoritePosition::First,
        )
        .expect("place favorite")
        .expect("favorite update");
    stored_docs.insert(
        SHOWCASE_WORKSPACE_ID.to_owned(),
        vec![db.root().encode_update_v1().expect("encode root")],
    );
    stored_docs.insert(fav_table_id.clone(), vec![initial_fav]);

    let stored = StoredWorkspaces::from([(SHOWCASE_WORKSPACE_ID.to_owned(), stored_docs)]);

    let (((state, sessions), open_elapsed_ms), open_stats) = crate::alloc::measure(|| {
        let start = Instant::now();
        let opened = DesktopAppState::open_local(&stored, ThemeMode::Light, "2026-12-09", NOW_MS)
            .expect("open local 500 docs");
        (opened, start.elapsed().as_secs_f64() * 1000.0)
    });
    let session_loaded_docs = sessions
        .iter()
        .find(|(id, _)| id == SHOWCASE_WORKSPACE_ID)
        .map(|(_, s)| s.loaded_doc_count())
        .expect("showcase session");
    assert_eq!(state.store.docs.len(), DOC_COUNT);
    assert_eq!(
        first_nonempty_text(&state.store.get_doc("doc-bench-0499").unwrap().snapshot()).as_deref(),
        Some("Body paragraph for document 0499")
    );
    println!(
        "OPEN_LOCAL({DOC_COUNT} docs): time={open_elapsed_ms:.3}ms allocs={} bytes={} ({:.2} MiB) session_loaded_docs={session_loaded_docs}",
        open_stats.allocs,
        open_stats.bytes,
        open_stats.bytes as f64 / (1024.0 * 1024.0),
    );
    assert_eq!(
        session_loaded_docs, 0,
        "cold local open must not duplicate unopened pages in WorkspaceSession"
    );
    assert!(
        open_stats.allocs < 420_000,
        "open_local({DOC_COUNT} docs) regressed allocations: {}",
        open_stats.allocs
    );

    #[derive(Default)]
    struct ChangeStore {
        pending: RefCell<BTreeMap<String, Option<Vec<u8>>>>,
    }
    impl LocalDocStore for ChangeStore {
        fn push_update(&self, _: &str, _: &str, _: Vec<u8>) {}
        fn delete_doc(&self, _: &str, _: &str) {}
        fn set_route(&self, _: &str, _: Option<&str>) {}
        fn take_stored_changes(
            &self,
            workspace: &str,
            docs: &mut BTreeMap<String, Option<Vec<u8>>>,
            _: &mut BTreeMap<String, Option<std::sync::Arc<Vec<u8>>>>,
        ) {
            if workspace == SHOWCASE_WORKSPACE_ID {
                docs.append(&mut self.pending.borrow_mut());
            }
        }
    }

    let local = Rc::new(ChangeStore::default());
    let app = Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
    let shell = app.update(|cx| {
        cx.new(|cx| {
            let mut shell = DesktopShellView::new(state, cx);
            shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
            shell
        })
    });

    // 1. Favorite-only remote table projection (500 docs).
    let mut fav_allocs = Vec::with_capacity(ROUNDS);
    let mut fav_bytes = Vec::with_capacity(ROUNDS);
    let mut fav_ms = Vec::with_capacity(ROUNDS);
    for round in 1..=ROUNDS {
        let target_id = format!("doc-bench-{:04}", 100 + round);
        let fav_update = db
            .place_favorite(
                &FavoriteRef::new(FavoriteKind::Doc, &target_id),
                FavoritePosition::First,
            )
            .expect("favorite")
            .expect("fav diff");
        local
            .pending
            .borrow_mut()
            .insert(fav_table_id.clone(), Some(fav_update));
        let ((changed, elapsed_ms), stats) = app.update(|cx| {
            shell.update(cx, |view, _| {
                crate::alloc::measure(|| {
                    let start = Instant::now();
                    let changed = view.apply_active_stored_changes();
                    (changed, start.elapsed().as_secs_f64() * 1000.0)
                })
            })
        });
        assert!(changed);
        app.update(|cx| {
            assert!(
                shell
                    .read(cx)
                    .state
                    .store
                    .get_doc(&target_id)
                    .unwrap()
                    .meta
                    .is_favorite
            );
        });
        fav_allocs.push(stats.allocs);
        fav_bytes.push(stats.bytes);
        fav_ms.push(elapsed_ms);
    }
    let avg_fav_allocs = fav_allocs.iter().sum::<usize>() as f64 / ROUNDS as f64;
    let avg_fav_bytes = fav_bytes.iter().sum::<u64>() as f64 / ROUNDS as f64;
    let avg_fav_ms = fav_ms.iter().sum::<f64>() / ROUNDS as f64;
    println!(
        "PROJECT_FAVORITE_ONLY({DOC_COUNT} docs, {ROUNDS}-round mean): time={avg_fav_ms:.3}ms allocs={avg_fav_allocs:.0} bytes={avg_fav_bytes:.0} ({:.2} KiB)",
        avg_fav_bytes / 1024.0,
    );
    assert!(
        avg_fav_allocs < 2_500.0,
        "favorite-only projection regressed allocations: {avg_fav_allocs:.0}"
    );

    // 2. Root rename + favorite table projection (500 docs).
    let mut proj_allocs = Vec::with_capacity(ROUNDS);
    let mut proj_bytes = Vec::with_capacity(ROUNDS);
    let mut proj_ms = Vec::with_capacity(ROUNDS);
    for round in 1..=ROUNDS {
        let target_id = format!("doc-bench-{round:04}");
        let renamed_title = format!("Renamed Remote {round}");
        let root_update = db
            .rename_page(&target_id, &renamed_title)
            .expect("rename page")
            .expect("root diff");
        let fav_update = db
            .place_favorite(
                &FavoriteRef::new(FavoriteKind::Doc, &target_id),
                FavoritePosition::First,
            )
            .expect("favorite")
            .expect("fav diff");
        {
            let mut pending = local.pending.borrow_mut();
            pending.insert(SHOWCASE_WORKSPACE_ID.to_owned(), Some(root_update));
            pending.insert(fav_table_id.clone(), Some(fav_update));
        }
        let ((changed, elapsed_ms), stats) = app.update(|cx| {
            shell.update(cx, |view, _| {
                crate::alloc::measure(|| {
                    let start = Instant::now();
                    let changed = view.apply_active_stored_changes();
                    (changed, start.elapsed().as_secs_f64() * 1000.0)
                })
            })
        });
        assert!(changed);
        app.update(|cx| {
            let entry = shell.read(cx).state.store.get_doc(&target_id).unwrap();
            assert_eq!(entry.meta.title, renamed_title);
            assert!(entry.meta.is_favorite);
        });
        proj_allocs.push(stats.allocs);
        proj_bytes.push(stats.bytes);
        proj_ms.push(elapsed_ms);
    }

    let avg_allocs = proj_allocs.iter().sum::<usize>() as f64 / ROUNDS as f64;
    let avg_bytes = proj_bytes.iter().sum::<u64>() as f64 / ROUNDS as f64;
    let avg_ms = proj_ms.iter().sum::<f64>() / ROUNDS as f64;
    println!(
        "PROJECT_STORED_WORKSPACE({DOC_COUNT} docs, {ROUNDS}-round mean): time={avg_ms:.3}ms allocs={avg_allocs:.0} bytes={avg_bytes:.0} ({:.2} MiB)",
        avg_bytes / (1024.0 * 1024.0),
    );
    assert!(
        avg_allocs < 30_000.0,
        "root metadata projection regressed allocations: {avg_allocs:.0}"
    );
}
