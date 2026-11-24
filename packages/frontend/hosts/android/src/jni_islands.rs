#![allow(unsafe_code)]

//! Hand-written JNI exports for Android native share-intent bridge (`ShareIntentBridge`).
//! Zero JNA, zero UniFFI, zero WebKit, zero IME-channel typing.

use core::ffi::c_void;

use affine_store::share_ingest::{
    MAX_SHARE_ATTACHMENT_BYTES, ShareIngestAttachmentSpec, ShareIngestRequest, SharePayloadKind,
    ingest_share_item_into_sqlite,
};
use playground::overlays::{SharedNoteBlockItem, SharedNoteBlockKind};

use crate::jni_bridge::{
    JBoolean, JClass, JInt, JLong, JObject, JSize, JString, JniEnvPtr, new_jstring,
    read_jstring_utf8, with_host_mut, with_host_ref,
};
use crate::native_islands::{AndroidShareItem, AndroidShareKind};

const JNI_GET_ARRAY_LENGTH_INDEX: usize = 171;
const JNI_GET_BYTE_ARRAY_REGION_INDEX: usize = 200;
const JNI_EXCEPTION_CHECK_INDEX: usize = 228;

type GetArrayLengthFn = unsafe extern "C" fn(JniEnvPtr, JObject) -> JSize;
type GetByteArrayRegionFn = unsafe extern "C" fn(JniEnvPtr, JObject, JSize, JSize, *mut i8);
type ExceptionCheckFn = unsafe extern "C" fn(JniEnvPtr) -> JBoolean;

/// Reads a JNI `jbyteArray` up to `max_len` bytes (`None` if null, negative, oversized, or JNI exception).
/// Rejects arrays exceeding `max_len` with zero heap allocation.
pub(crate) unsafe fn read_jbyte_array_bounded(
    env: JniEnvPtr,
    arr: JObject,
    max_len: usize,
) -> Option<Vec<u8>> {
    unsafe { read_jbyte_array_prefix(env, arr, None, max_len) }
}

/// Reads the leading `count` bytes of a JNI `jbyteArray` up to `max_len` bytes using
/// `GetByteArrayRegion` directly, avoiding an extra Kotlin-side `copyOf` allocation.
pub(crate) unsafe fn read_jbyte_array_prefix_bounded(
    env: JniEnvPtr,
    arr: JObject,
    count: JSize,
    max_len: usize,
) -> Option<Vec<u8>> {
    if count < 0 {
        return None;
    }
    unsafe { read_jbyte_array_prefix(env, arr, Some(count), max_len) }
}

unsafe fn read_jbyte_array_prefix(
    env: JniEnvPtr,
    arr: JObject,
    prefix: Option<JSize>,
    max_len: usize,
) -> Option<Vec<u8>> {
    if env.is_null() || arr.is_null() {
        return None;
    }
    let vtable = unsafe { *(env as *const *const *const c_void) };
    if vtable.is_null() {
        return None;
    }
    let get_len_ptr = unsafe { *vtable.add(JNI_GET_ARRAY_LENGTH_INDEX) };
    let get_region_ptr = unsafe { *vtable.add(JNI_GET_BYTE_ARRAY_REGION_INDEX) };
    let exc_check_ptr = unsafe { *vtable.add(JNI_EXCEPTION_CHECK_INDEX) };
    if get_len_ptr.is_null() || get_region_ptr.is_null() || exc_check_ptr.is_null() {
        return None;
    }
    let get_len: GetArrayLengthFn = unsafe { core::mem::transmute(get_len_ptr) };
    let get_region: GetByteArrayRegionFn = unsafe { core::mem::transmute(get_region_ptr) };
    let exc_check: ExceptionCheckFn = unsafe { core::mem::transmute(exc_check_ptr) };

    let arr_len = unsafe { get_len(env, arr) };
    if arr_len < 0 {
        return None;
    }
    let len = match prefix {
        Some(count) if count <= arr_len => count,
        Some(_) => return None,
        None => arr_len,
    };
    if len == 0 {
        return Some(Vec::new());
    }
    let usize_len = len as usize;
    if usize_len > max_len {
        return None;
    }
    let mut out = vec![0u8; usize_len];
    unsafe {
        get_region(env, arr, 0, len, out.as_mut_ptr() as *mut i8);
    }
    if unsafe { exc_check(env) } != 0 {
        return None;
    }
    Some(out)
}

fn sanitize_doc_id_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else {
            out.push('-');
        }
    }
    if out.is_empty() {
        "item".to_string()
    } else {
        out
    }
}

fn build_share_ingest_request(
    item: &AndroidShareItem,
    doc_id: &str,
    now_ms: i64,
) -> ShareIngestRequest {
    match item.kind {
        AndroidShareKind::Url => ShareIngestRequest {
            share_id: item.id.clone(),
            import_attempt_id: item.id.clone(),
            doc_id: doc_id.to_string(),
            kind: SharePayloadKind::Url,
            title: item.title.clone(),
            text_or_url: item.content.trim().to_string(),
            secondary_text: String::new(),
            tag_ids: Vec::new(),
            collection_id: None,
            attachments: Vec::new(),
            client_id: 0,
            now_ms,
        },
        AndroidShareKind::Text => ShareIngestRequest {
            share_id: item.id.clone(),
            import_attempt_id: item.id.clone(),
            doc_id: doc_id.to_string(),
            kind: SharePayloadKind::Text,
            title: item.title.clone(),
            text_or_url: item.content.trim().to_string(),
            secondary_text: String::new(),
            tag_ids: Vec::new(),
            collection_id: None,
            attachments: Vec::new(),
            client_id: 0,
            now_ms,
        },
        AndroidShareKind::Image => ShareIngestRequest {
            share_id: item.id.clone(),
            import_attempt_id: item.id.clone(),
            doc_id: doc_id.to_string(),
            kind: SharePayloadKind::Image,
            title: item.title.clone(),
            text_or_url: String::new(),
            secondary_text: String::new(),
            tag_ids: Vec::new(),
            collection_id: None,
            attachments: vec![ShareIngestAttachmentSpec {
                blob_key: String::new(),
                file_name: "shared-image".to_string(),
                mime_type: item.mime_type.clone(),
                byte_offset: 0,
                byte_len: item.attachment_bytes.len(),
            }],
            client_id: 0,
            now_ms,
        },
        AndroidShareKind::Pdf => ShareIngestRequest {
            share_id: item.id.clone(),
            import_attempt_id: item.id.clone(),
            doc_id: doc_id.to_string(),
            kind: SharePayloadKind::Pdf,
            title: item.title.clone(),
            text_or_url: String::new(),
            secondary_text: String::new(),
            tag_ids: Vec::new(),
            collection_id: None,
            attachments: vec![ShareIngestAttachmentSpec {
                blob_key: String::new(),
                file_name: if item.title.trim().is_empty() {
                    "shared-document.pdf".to_string()
                } else if item.title.trim().to_ascii_lowercase().ends_with(".pdf") {
                    item.title.trim().to_string()
                } else {
                    format!("{}.pdf", item.title.trim())
                },
                mime_type: if item.mime_type.trim().is_empty() {
                    "application/pdf".to_string()
                } else {
                    item.mime_type.trim().to_string()
                },
                byte_offset: 0,
                byte_len: item.attachment_bytes.len(),
            }],
            client_id: 0,
            now_ms,
        },
    }
}

fn to_live_shared_block(item: &AndroidShareItem) -> SharedNoteBlockItem {
    let spec = match item.kind {
        AndroidShareKind::Url => SharedNoteBlockKind::Bookmark {
            url: item.content.trim().to_string(),
            title: item.title.trim().to_string(),
        },
        AndroidShareKind::Text => SharedNoteBlockKind::Quote {
            text: item.content.trim().to_string(),
        },
        AndroidShareKind::Image => SharedNoteBlockKind::Image {
            caption: item.title.trim().to_string(),
            bytes: item.attachment_bytes.clone(),
        },
        AndroidShareKind::Pdf => SharedNoteBlockKind::Pdf {
            file_name: if item.title.trim().is_empty() {
                "shared-document.pdf".to_string()
            } else if item.title.trim().to_ascii_lowercase().ends_with(".pdf") {
                item.title.trim().to_string()
            } else {
                format!("{}.pdf", item.title.trim())
            },
            mime_type: if item.mime_type.trim().is_empty() {
                "application/pdf".to_string()
            } else {
                item.mime_type.trim().to_string()
            },
            bytes: item.attachment_bytes.clone(),
        },
    };
    SharedNoteBlockItem {
        queue_id: item.id.clone(),
        share_id: sanitize_doc_id_component(&item.id),
        spec,
    }
}

/// Enqueues an incoming Android `ACTION_SEND` payload without attachment bytes (`0 = url`, `1 = text`).
///
/// # Safety
/// Called by the JVM/ART runtime with valid JNI pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeShareEnqueue(
    env: JniEnvPtr,
    class: JClass,
    handle: JLong,
    id: JString,
    kind: JInt,
    title: JString,
    content: JString,
    mime_type: JString,
) -> JBoolean {
    unsafe {
        Java_app_affine_pro_host_NativeBridge_nativeShareEnqueueBytes(
            env,
            class,
            handle,
            id,
            kind,
            title,
            content,
            mime_type,
            core::ptr::null_mut(),
        )
    }
}

/// Enqueues an incoming Android `ACTION_SEND` payload with optional attachment bytes (`2 = image`).
///
/// # Safety
/// Called by the JVM/ART runtime with valid JNI pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeShareEnqueueBytes(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    id: JString,
    kind: JInt,
    title: JString,
    content: JString,
    mime_type: JString,
    attachment_bytes: JObject,
) -> JBoolean {
    let Some(id_str) = (unsafe { read_jstring_utf8(env, id) }) else {
        return 0;
    };
    let Some(content_str) = (unsafe { read_jstring_utf8(env, content) }) else {
        return 0;
    };
    let title_str = unsafe { read_jstring_utf8(env, title) }.unwrap_or_default();
    let mime_str =
        unsafe { read_jstring_utf8(env, mime_type) }.unwrap_or_else(|| "text/plain".to_string());
    let share_kind = match kind {
        0 => AndroidShareKind::Url,
        1 => AndroidShareKind::Text,
        2 => AndroidShareKind::Image,
        3 => AndroidShareKind::Pdf,
        _ => return 0,
    };
    let bytes = if attachment_bytes.is_null() {
        Vec::new()
    } else {
        match unsafe { read_jbyte_array_bounded(env, attachment_bytes, MAX_SHARE_ATTACHMENT_BYTES) }
        {
            Some(b) => b,
            None => return 0,
        }
    };
    let ok = with_host_mut(handle, |host| {
        let has_sqlite = host.sqlite.has_any_connection();
        host.islands
            .share_queue
            .enqueue_for_target(
                AndroidShareItem {
                    id: id_str,
                    kind: share_kind,
                    title: title_str,
                    content: content_str,
                    mime_type: mime_str,
                    attachment_bytes: bytes,
                },
                has_sqlite,
            )
            .is_ok()
    })
    .unwrap_or(false);
    u8::from(ok)
}

/// Returns the number of queued share items waiting to be ingested.
///
/// # Safety
/// Called by the JVM/ART runtime with valid JNI pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeSharePendingCount(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
) -> JInt {
    with_host_ref(handle, |host| {
        host.islands
            .share_queue
            .pending_count()
            .min(i32::MAX as usize) as JInt
    })
    .unwrap_or(0)
}

/// Returns `true` when `id` has already been durably committed and marked consumed.
///
/// # Safety
/// Called by the JVM/ART runtime with valid JNI pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeShareIsConsumed(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    id: JString,
) -> JBoolean {
    let Some(id_str) = (unsafe { read_jstring_utf8(env, id) }) else {
        return 0;
    };
    let consumed = with_host_ref(handle, |host| host.islands.share_queue.is_consumed(&id_str))
        .unwrap_or(false);
    u8::from(consumed)
}

/// Returns `true` only when `share_id` has a durable receipt row in the mounted workspace's
/// SQLite `share_ingest_receipts` table (`false` when no persistent workspace DB is mounted).
///
/// # Safety
/// Called by the JVM/ART runtime with valid JNI pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeShareIsDurablyCommitted(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    workspace_storage_key: JString,
    share_id: JString,
) -> JBoolean {
    let Some(share_id_str) = (unsafe { read_jstring_utf8(env, share_id) }) else {
        return 0;
    };
    let explicit_ws_key = unsafe { read_jstring_utf8(env, workspace_storage_key) }
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(committed) = crate::editor_runtime::with_editor_mut(handle, |editor| {
        editor.shell.as_ref()?;
        Some(
            editor
                .shell_share_committed(explicit_ws_key.as_deref(), &share_id_str)
                .unwrap_or(false),
        )
    })
    .flatten()
    {
        return u8::from(committed);
    }
    let committed = with_host_mut(handle, |host| {
        let resolved_ws = match &explicit_ws_key {
            Some(key) => host.sqlite.has_connection(key).then(|| key.clone()),
            None => host.sqlite.first_connected_local_workspace_key(),
        };
        let Some(ws_key) = resolved_ws else {
            return false;
        };
        host.sqlite
            .is_share_durably_committed(&ws_key, &share_id_str)
            .unwrap_or(false)
    })
    .unwrap_or(false);
    u8::from(committed)
}

/// Atomically drains all queued Android share items as a JSON array.
///
/// # Safety
/// Called by the JVM/ART runtime with valid JNI pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeShareDrainJson(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
) -> JString {
    let json = with_host_mut(handle, |host| {
        let items = host.islands.share_queue.drain_all();
        serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string())
    })
    .unwrap_or_else(|| "[]".to_string());
    unsafe { new_jstring(env, &json) }
}

/// Returns the active `PlaygroundView` `PageSnapshot` as JSON for host verification.
///
/// # Safety
/// Called by the JVM/ART runtime with valid JNI pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeGetActivePageSnapshotJson(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
) -> JString {
    let snap = crate::editor_runtime::with_editor_mut(handle, |ed| ed.active_page_snapshot_json())
        .flatten();
    match snap {
        Some(json) => unsafe { new_jstring(env, &json) },
        None => core::ptr::null_mut(),
    }
}

/// Atomically ingests pending Android share items into a single authoritative target:
/// - **Connected SQLite workspace (`resolved_ws == Some(ws_key)`)**: commits structured blocks
///   (`affine_store::share_ingest`) strictly to `target_doc_id` (or newly created `share-doc-<id>`
///   when `target_doc_id` is empty) and never dual-writes into `PlaygroundView`.
/// - **Standalone in-memory editor (`resolved_ws == None` and `target_workspace_key` empty)**:
///   appends structured blocks to the open writable `PlaygroundView` preserving selection and
///   marks ONLY the exact `share_id`s delivered in-session (without durable SQLite receipt).
///
/// # Safety
/// Called by the JVM/ART runtime with valid JNI pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeIngestSharedItems(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    target_workspace_key: JString,
    target_doc_id: JString,
    now_ms: JLong,
    share_scope: JString,
) -> JInt {
    let explicit_ws_key = unsafe { read_jstring_utf8(env, target_workspace_key) }
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let explicit_doc_id = unsafe { read_jstring_utf8(env, target_doc_id) }
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let shell =
        crate::editor_runtime::with_editor_mut(handle, |ed| ed.shell.is_some()).unwrap_or(false);
    if shell || !share_scope.is_null() {
        // Only the manifest owns a shell batch. Drop every staged item on any rejection,
        // including a lost mount, without falling through to standalone ingestion.
        let Some((Some(files), mut queue)) = with_host_mut(handle, |host| {
            (
                host.workspace_catalog.shell_base.clone(),
                std::mem::take(&mut host.islands.share_queue),
            )
        }) else {
            return 0;
        };
        let Some(scope) = (unsafe { read_jstring_utf8(env, share_scope) }) else {
            return 0;
        };
        let Some(key) = explicit_ws_key else { return 0 };
        if now_ms <= 0 || explicit_doc_id.is_some() || queue.pending_count() == 0 {
            return 0;
        }
        return crate::editor_runtime::with_editor_mut(handle, |ed| {
            if ed.is_page_readonly() || ed.share_destination(&files, &scope)? != key {
                return None;
            }
            let space_id = key.strip_prefix("workspace:local:")?;
            let auth = crate::datastore::auth_datastore_path(&files);
            ed.write_shell_workspace(space_id, |db_path, runtime| {
                let mut committed = 0;
                for item in queue.drain_all() {
                    let doc_id = format!("share-doc-{}", sanitize_doc_id_component(&item.id));
                    let req = build_share_ingest_request(&item, &doc_id, now_ms);
                    // Serialize each SQLite write with vault CAS/removal. The store is
                    // already detached. No UI, host call or remount runs under this lock.
                    let written = crate::datastore::with_datastore_file_lock(&auth, || {
                        crate::first_workspace::share_identity(&files, &scope, space_id).ok()?;
                        Some(
                            runtime
                                .block_on(ingest_share_item_into_sqlite(
                                    db_path,
                                    space_id,
                                    &req,
                                    &item.attachment_bytes,
                                ))
                                .is_ok(),
                        )
                    });
                    let Some(written) = written else { break };
                    committed += JInt::from(written);
                }
                committed
            })
        })
        .flatten()
        .unwrap_or(0);
    }

    if now_ms <= 0 {
        return 0;
    }
    let effective_now_ms = now_ms;
    let editor_state = crate::editor_runtime::with_editor_mut(handle, |ed| {
        (!ed.is_page_readonly(), ed.active_doc_id())
    });
    let editor_writable = editor_state.as_ref().map(|(w, _)| *w);
    let active_doc_id = editor_state.and_then(|(_, d)| d);
    let targets_active_editor_doc = explicit_doc_id.is_some() && explicit_doc_id == active_doc_id;

    let Some((sqlite_committed_items, fallback_live_candidates)) = with_host_mut(handle, |host| {
        let pending = host.islands.share_queue.peek_pending();
        if pending.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let resolved_ws = match &explicit_ws_key {
            Some(key) => host.sqlite.has_connection(key).then(|| key.clone()),
            None => host.sqlite.first_connected_local_workspace_key(),
        };
        if explicit_ws_key.is_some() && resolved_ws.is_none() {
            return (Vec::new(), Vec::new());
        }
        if let Some(ws_key) = resolved_ws {
            if targets_active_editor_doc && editor_writable == Some(false) {
                return (Vec::new(), Vec::new());
            }
            let mut ok_items = Vec::with_capacity(pending.len());
            for item in pending {
                let doc_id = explicit_doc_id.clone().unwrap_or_else(|| {
                    format!("share-doc-{}", sanitize_doc_id_component(&item.id))
                });
                let req = build_share_ingest_request(&item, &doc_id, effective_now_ms);
                if host
                    .sqlite
                    .ingest_share_item(&ws_key, &req, &item.attachment_bytes)
                    .is_ok()
                {
                    ok_items.push(item);
                }
            }
            if !ok_items.is_empty() {
                let _ = host.sqlite.checkpoint_passive(&ws_key);
            }
            (ok_items, Vec::new())
        } else if editor_writable == Some(true)
            && (explicit_doc_id.is_none() || explicit_doc_id == active_doc_id)
        {
            (Vec::new(), pending)
        } else {
            (Vec::new(), Vec::new())
        }
    }) else {
        return 0;
    };

    let (consumed_ids, durably_committed): (Vec<String>, bool) =
        if !sqlite_committed_items.is_empty() {
            (
                sqlite_committed_items.into_iter().map(|i| i.id).collect(),
                true,
            )
        } else if !fallback_live_candidates.is_empty() {
            let live_specs: Vec<SharedNoteBlockItem> = fallback_live_candidates
                .iter()
                .map(to_live_shared_block)
                .collect();
            let delivered = crate::editor_runtime::with_editor_mut(handle, |ed| {
                ed.append_shared_blocks_preserving_selection(&live_specs, effective_now_ms as u64)
            })
            .unwrap_or_default();
            (delivered, false)
        } else {
            (Vec::new(), false)
        };

    if consumed_ids.is_empty() {
        return 0;
    }

    let count = consumed_ids.len().min(i32::MAX as usize) as JInt;
    let _ = with_host_mut(handle, |host| {
        if durably_committed {
            host.islands.share_queue.mark_consumed(&consumed_ids);
        } else {
            host.islands.share_queue.mark_live_delivered(&consumed_ids);
        }
    });
    count
}
