use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use super::*;

struct Hook {
  active: AtomicUsize,
  peak: AtomicUsize,
  entered: Mutex<usize>,
  entered_cv: Condvar,
  released: Mutex<bool>,
  released_cv: Condvar,
  gate: AtomicBool,
}

static WRITE_HOOK: OnceLock<Mutex<Option<Arc<Hook>>>> = OnceLock::new();
static READ_HOOK: OnceLock<Mutex<Option<Arc<Hook>>>> = OnceLock::new();
// Serializes all unit tests that touch the global ASSETPACK_{READ,WRITE}_SEM semaphores or hooks.
static HOOK_TEST_LOCK: Mutex<()> = Mutex::new(());

pub(super) struct Guard(Option<Arc<Hook>>);

impl Drop for Guard {
  fn drop(&mut self) {
    if let Some(h) = &self.0 {
      h.active.fetch_sub(1, Ordering::SeqCst);
    }
  }
}

struct CleanupGuard {
  slot: &'static OnceLock<Mutex<Option<Arc<Hook>>>>,
  hook: Arc<Hook>,
}

impl Drop for CleanupGuard {
  fn drop(&mut self) {
    if let Some(slot) = self.slot.get()
      && let Ok(mut g) = slot.lock()
    {
      *g = None;
    }
    self.hook.gate.store(false, Ordering::SeqCst);
    if let Ok(mut rel) = self.hook.released.lock() {
      *rel = true;
      self.hook.released_cv.notify_all();
    }
  }
}

fn new_hook() -> Arc<Hook> {
  Arc::new(Hook {
    active: AtomicUsize::new(0),
    peak: AtomicUsize::new(0),
    entered: Mutex::new(0),
    entered_cv: Condvar::new(),
    released: Mutex::new(false),
    released_cv: Condvar::new(),
    gate: AtomicBool::new(true),
  })
}

fn enter_slot(slot: &'static OnceLock<Mutex<Option<Arc<Hook>>>>) -> Guard {
  let hook = slot.get_or_init(|| Mutex::new(None)).lock().unwrap().clone();
  if let Some(h) = &hook {
    let cur = h.active.fetch_add(1, Ordering::SeqCst) + 1;
    h.peak.fetch_max(cur, Ordering::SeqCst);
    {
      let mut n = h.entered.lock().unwrap();
      *n += 1;
      h.entered_cv.notify_all();
    }
    if h.gate.load(Ordering::SeqCst) {
      let mut rel = h.released.lock().unwrap();
      while !*rel {
        rel = h.released_cv.wait(rel).unwrap();
      }
    }
  }
  Guard(hook)
}

pub(super) fn enter_write_blocking_hook() -> Guard {
  enter_slot(&WRITE_HOOK)
}

pub(super) fn enter_read_blocking_hook() -> Guard {
  enter_slot(&READ_HOOK)
}

#[test]
fn semaphore_permit_survives_future_cancellation_and_caps_concurrency_at_four() {
  let _serial = HOOK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
  let rt = tokio::runtime::Builder::new_multi_thread()
    .worker_threads(4)
    .enable_all()
    .build()
    .unwrap();
  rt.block_on(async move {
    let root = std::env::temp_dir().join(format!("affine-ap-sem-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let ap = Arc::new(AssetpackBlobStorage::new(root.to_str().unwrap(), "blobs", "blob").unwrap());
    ap.put("ws/seed.bin", b"seed-data".to_vec(), "application/octet-stream")
      .await
      .expect("seed");

    for is_write in [true, false] {
      let slot = if is_write { &WRITE_HOOK } else { &READ_HOOK };
      let sem = if is_write {
        &ASSETPACK_WRITE_SEM
      } else {
        &ASSETPACK_READ_SEM
      };
      let hook = new_hook();
      *slot.get_or_init(|| Mutex::new(None)).lock().unwrap() = Some(Arc::clone(&hook));
      let cleanup = CleanupGuard {
        slot,
        hook: Arc::clone(&hook),
      };

      let mut batch1 = Vec::new();
      for i in 0..4 {
        let a = Arc::clone(&ap);
        batch1.push(tokio::spawn(async move {
          if is_write {
            let _ = a
              .put(&format!("ws/b1-{i}.bin"), vec![i as u8; 64], "application/octet-stream")
              .await;
          } else {
            let _ = a.get("ws/seed.bin").await;
          }
        }));
      }
      let h_wait = Arc::clone(&hook);
      tokio::task::spawn_blocking(move || {
        let mut n = h_wait.entered.lock().unwrap();
        while *n < 4 {
          n = h_wait.entered_cv.wait(n).unwrap();
        }
      })
      .await
      .unwrap();
      for h in batch1 {
        h.abort();
        assert!(h.await.unwrap_err().is_cancelled());
      }
      let avail_after_cancel = sem.available_permits();

      let mut batch2 = Vec::new();
      for i in 0..4 {
        let a = Arc::clone(&ap);
        batch2.push(tokio::spawn(async move {
          if is_write {
            a.put(&format!("ws/b2-{i}.bin"), vec![i as u8; 64], "application/octet-stream")
              .await
              .map(|_| ())
          } else {
            a.get("ws/seed.bin").await.map(|_| ())
          }
        }));
      }

      hook.gate.store(false, Ordering::SeqCst);
      *hook.released.lock().unwrap() = true;
      hook.released_cv.notify_all();
      for h in batch2 {
        h.await.unwrap().expect("second batch succeeds after permits release");
      }
      drop(cleanup);

      assert_eq!(avail_after_cancel, 0);
      assert_eq!(*hook.entered.lock().unwrap(), 8);
      assert_eq!(hook.peak.load(Ordering::SeqCst), 4);
    }

    let _ = std::fs::remove_dir_all(&root);
  });
}

#[test]
fn promote_object_copies_manifest_without_recomputing_and_reads_bypass_saturated_writes() {
  let _serial = HOOK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
  let rt = tokio::runtime::Builder::new_multi_thread()
    .worker_threads(4)
    .enable_all()
    .build()
    .unwrap();
  rt.block_on(async move {
    let root = std::env::temp_dir().join(format!("affine-ap-iso-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let ap = Arc::new(AssetpackBlobStorage::new(root.to_str().unwrap(), "blobs", "blob").unwrap());
    let payload = b"assetpack-promote-and-read-isolation-payload".to_vec();
    ap.put(
      "ws/.reservations/r1/item.bin",
      payload.clone(),
      "application/octet-stream",
    )
    .await
    .expect("put staging");

    let pool = ap.open_pool().await.expect("open pool");
    let objs_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM objects")
      .fetch_one(pool)
      .await
      .unwrap();
    let promoted = ap
      .promote_object("ws/.reservations/r1/item.bin", "ws/item.bin", "text/plain")
      .await
      .expect("promote_object");
    let objs_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM objects")
      .fetch_one(pool)
      .await
      .unwrap();
    assert_eq!(objs_before, objs_after, "promote_object must not rewrite objects");
    assert_eq!(promoted.content_type, "text/plain");
    assert_eq!(promoted.content_length, payload.len() as i64);
    assert!(ap.head("ws/.reservations/r1/item.bin").await.unwrap().is_some());

    // Saturate all 4 write permits; get() must still complete immediately via ASSETPACK_READ_SEM.
    let hook = new_hook();
    *WRITE_HOOK.get_or_init(|| Mutex::new(None)).lock().unwrap() = Some(Arc::clone(&hook));
    let cleanup = CleanupGuard {
      slot: &WRITE_HOOK,
      hook: Arc::clone(&hook),
    };
    let mut writers = Vec::new();
    for i in 0..4 {
      let a = Arc::clone(&ap);
      writers.push(tokio::spawn(async move {
        a.put(
          &format!("ws/slow-{i}.bin"),
          vec![i as u8; 64],
          "application/octet-stream",
        )
        .await
      }));
    }
    let h_wait = Arc::clone(&hook);
    tokio::task::spawn_blocking(move || {
      let mut n = h_wait.entered.lock().unwrap();
      while *n < 4 {
        n = h_wait.entered_cv.wait(n).unwrap();
      }
    })
    .await
    .unwrap();
    assert_eq!(ASSETPACK_WRITE_SEM.available_permits(), 0);

    let (got, meta) = ap
      .get("ws/item.bin")
      .await
      .expect("get during saturated writes")
      .expect("exists");
    assert_eq!(got, payload);
    assert_eq!(meta.content_type, "text/plain");

    hook.gate.store(false, Ordering::SeqCst);
    *hook.released.lock().unwrap() = true;
    hook.released_cv.notify_all();
    for w in writers {
      w.await.unwrap().expect("writer completes");
    }
    drop(cleanup);
    let _ = std::fs::remove_dir_all(&root);
  });
}

fn encode_gradient_png(width: u32, height: u32) -> Vec<u8> {
  encode_gradient_png_with_quality(width, height, Default::default(), Default::default())
}

fn encode_gradient_png_with_quality(
  width: u32,
  height: u32,
  compression: image::codecs::png::CompressionType,
  filter: image::codecs::png::FilterType,
) -> Vec<u8> {
  use image::ImageEncoder as _;
  let mut pixels = vec![0u8; (width * height * 3) as usize];
  for y in 0..height {
    for x in 0..width {
      let idx = ((y * width + x) * 3) as usize;
      pixels[idx] = ((x * 255) / width.max(1)) as u8;
      pixels[idx + 1] = ((y * 255) / height.max(1)) as u8;
      pixels[idx + 2] = (((x + y) * 127) / (width + height).max(1)) as u8;
    }
  }
  let mut out = Vec::new();
  image::codecs::png::PngEncoder::new_with_quality(&mut out, compression, filter)
    .write_image(&pixels, width, height, image::ExtendedColorType::Rgb8)
    .expect("encode gradient png");
  out
}

#[test]
fn high_ratio_gradient_png_put_promote_get_roundtrip() {
  let _serial = HOOK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
  let rt = tokio::runtime::Builder::new_multi_thread()
    .worker_threads(2)
    .enable_all()
    .build()
    .unwrap();
  rt.block_on(async move {
    let root = std::env::temp_dir().join(format!("affine-ap-grad-png-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let ap = AssetpackBlobStorage::new(root.to_str().unwrap(), "blobs", "blob").unwrap();

    for (w, h) in [(1500u32, 1500u32), (2800u32, 2800u32)] {
      let png = encode_gradient_png(w, h);
      let raw_pixels = u64::from(w) * u64::from(h) * 3;
      assert!(
        png.len() >= 32 * 1024 && raw_pixels > (png.len() as u64) * 16,
        "{w}x{h} gradient png size {} vs raw pixels {raw_pixels}",
        png.len()
      );
      let src_key = format!("ws/.reservations/r1/grad-{w}x{h}.png");
      let dst_key = format!("ws/grad-{w}x{h}.png");
      ap.put(&src_key, png.clone(), "image/png")
        .await
        .unwrap_or_else(|e| panic!("put {w}x{h}: {e}"));
      ap.promote_object(&src_key, &dst_key, "image/png")
        .await
        .unwrap_or_else(|e| panic!("promote {w}x{h}: {e}"));

      let (_, parsed) = load_recipe(&ap, &dst_key).await;
      assert_ne!(parsed.transform_id, 0, "{w}x{h} gradient PNG must trigger precomp2");
      assert_eq!(parsed.transform_version, 2, "{w}x{h} gradient PNG must use v2");

      let (got, meta) = ap
        .get(&dst_key)
        .await
        .unwrap_or_else(|e| panic!("get {w}x{h}: {e}"))
        .expect("exists");
      assert_eq!(meta.content_length, png.len() as i64);
      assert_eq!(got, png, "{w}x{h} gradient PNG roundtrip mismatch");
    }

    let _ = std::fs::remove_dir_all(&root);
  });
}

#[test]
fn precomp2_selector_checks_size_and_file_header() {
  let selector = build_selector(Path::new("."));
  let eligible = |extension: Option<&str>, bytes: &[u8], size| {
    selector.quick_check(&FileHint {
      size,
      extension: extension.map(str::to_owned),
      head: Some(bytes[..bytes.len().min(68)].to_vec()),
    })
  };
  let text = vec![b'a'; 256 * 1024];
  for extension in [None, Some("txt"), Some("json"), Some("bin")] {
    assert!(!eligible(extension, &text, text.len() as u64));
  }
  let png = encode_gradient_png(2_800, 2_800);
  for extension in [None, Some("png"), Some("bin")] {
    assert!(eligible(extension, &png, png.len() as u64));
    assert!(!eligible(extension, &png, 31 * 1024));
    assert!(!eligible(extension, &png, 33 * 1024 * 1024));
  }
}

#[test]
fn get_limited_reads_one_manifest_snapshot_while_the_key_is_replaced() {
  let _serial = HOOK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
  let rt = tokio::runtime::Builder::new_multi_thread()
    .worker_threads(4)
    .enable_all()
    .build()
    .unwrap();
  rt.block_on(async move {
    let root = std::env::temp_dir().join(format!("affine-ap-snapshot-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let ap = Arc::new(AssetpackBlobStorage::new(root.to_str().unwrap(), "blobs", "blob").unwrap());
    let small = b"small-version".to_vec();
    ap.put("ws/swap.bin", small.clone(), "application/octet-stream")
      .await
      .unwrap();

    // Block the read while it decodes its manifest snapshot, then replace the
    // key with a version over the limit.
    let hook = new_hook();
    *READ_HOOK.get_or_init(|| Mutex::new(None)).lock().unwrap() = Some(Arc::clone(&hook));
    let cleanup = CleanupGuard {
      slot: &READ_HOOK,
      hook: Arc::clone(&hook),
    };
    let reader = {
      let ap = Arc::clone(&ap);
      let limit = small.len();
      tokio::spawn(async move { ap.get_limited("ws/swap.bin", limit).await })
    };
    let h_wait = Arc::clone(&hook);
    tokio::task::spawn_blocking(move || {
      let mut n = h_wait.entered.lock().unwrap();
      while *n < 1 {
        n = h_wait.entered_cv.wait(n).unwrap();
      }
    })
    .await
    .unwrap();
    ap.put("ws/swap.bin", vec![b'L'; 4096], "application/octet-stream")
      .await
      .unwrap();
    hook.gate.store(false, Ordering::SeqCst);
    *hook.released.lock().unwrap() = true;
    hook.released_cv.notify_all();
    let (body, _) = reader.await.unwrap().unwrap().expect("snapshot body");
    assert_eq!(body, small, "the read stays on its manifest snapshot");
    drop(cleanup);

    // A fresh read sees the replacement and fails on its manifest size.
    assert!(ap.get_limited("ws/swap.bin", small.len()).await.is_err());
    let _ = std::fs::remove_dir_all(&root);
  });
}

fn encode_16000x16000_png() -> Vec<u8> {
  use std::io::Write as _;
  fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut h = crc32fast::Hasher::new();
    h.update(kind);
    h.update(data);
    out.extend_from_slice(&h.finalize().to_be_bytes());
  }
  let (w, h) = (16_000u32, 16_000u32);
  let mut ihdr = Vec::with_capacity(13);
  ihdr.extend_from_slice(&w.to_be_bytes());
  ihdr.extend_from_slice(&h.to_be_bytes());
  ihdr.extend_from_slice(&[1, 0, 0, 0, 0]); // 1-bit grayscale

  let row_bytes = (w as usize) / 8;
  let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
  let mut row = vec![0u8; 1 + row_bytes];
  let mut prng: u64 = 0x517C_C1B7_2722_0A95;
  for y in 0..h {
    row[0] = 0;
    if y % 64 == 0 {
      for b in &mut row[1..65] {
        prng ^= prng << 13;
        prng ^= prng >> 7;
        prng ^= prng << 17;
        *b = prng as u8;
      }
    } else {
      row[1..65].fill(0);
    }
    enc.write_all(&row).unwrap();
  }
  let idat = enc.finish().unwrap();
  let mut png = Vec::with_capacity(idat.len() + 64);
  png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
  push_chunk(&mut png, b"IHDR", &ihdr);
  push_chunk(&mut png, b"IDAT", &idat);
  push_chunk(&mut png, b"IEND", &[]);
  assert!(
    png.len() >= 32 * 1024,
    "16000x16000 png must exceed 32 KiB, got {}",
    png.len()
  );
  png
}

fn encode_real_gz(raw: &[u8]) -> Vec<u8> {
  use std::io::Write as _;
  let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
  enc.write_all(raw).unwrap();
  enc.finish().unwrap()
}

fn encode_real_zip(entry_name: &str, raw: &[u8]) -> Vec<u8> {
  use std::io::Write as _;
  let mut def = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
  def.write_all(raw).unwrap();
  let comp = def.finish().unwrap();
  let crc = crc32fast::hash(raw);
  let name = entry_name.as_bytes();
  let mut zip = Vec::new();
  zip.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
  zip.extend_from_slice(&20u16.to_le_bytes());
  zip.extend_from_slice(&0u16.to_le_bytes());
  zip.extend_from_slice(&8u16.to_le_bytes());
  zip.extend_from_slice(&0u16.to_le_bytes());
  zip.extend_from_slice(&0u16.to_le_bytes());
  zip.extend_from_slice(&crc.to_le_bytes());
  zip.extend_from_slice(&(comp.len() as u32).to_le_bytes());
  zip.extend_from_slice(&(raw.len() as u32).to_le_bytes());
  zip.extend_from_slice(&(name.len() as u16).to_le_bytes());
  zip.extend_from_slice(&0u16.to_le_bytes());
  zip.extend_from_slice(name);
  zip.extend_from_slice(&comp);
  let cd_offset = zip.len() as u32;
  zip.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
  zip.extend_from_slice(&20u16.to_le_bytes());
  zip.extend_from_slice(&20u16.to_le_bytes());
  zip.extend_from_slice(&0u16.to_le_bytes());
  zip.extend_from_slice(&8u16.to_le_bytes());
  zip.extend_from_slice(&0u16.to_le_bytes());
  zip.extend_from_slice(&0u16.to_le_bytes());
  zip.extend_from_slice(&crc.to_le_bytes());
  zip.extend_from_slice(&(comp.len() as u32).to_le_bytes());
  zip.extend_from_slice(&(raw.len() as u32).to_le_bytes());
  zip.extend_from_slice(&(name.len() as u16).to_le_bytes());
  zip.extend_from_slice(&0u16.to_le_bytes());
  zip.extend_from_slice(&0u16.to_le_bytes());
  zip.extend_from_slice(&0u16.to_le_bytes());
  zip.extend_from_slice(&0u16.to_le_bytes());
  zip.extend_from_slice(&0u32.to_le_bytes());
  zip.extend_from_slice(&0u32.to_le_bytes());
  zip.extend_from_slice(name);
  let cd_size = (zip.len() as u32) - cd_offset;
  zip.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
  zip.extend_from_slice(&0u16.to_le_bytes());
  zip.extend_from_slice(&0u16.to_le_bytes());
  zip.extend_from_slice(&1u16.to_le_bytes());
  zip.extend_from_slice(&1u16.to_le_bytes());
  zip.extend_from_slice(&cd_size.to_le_bytes());
  zip.extend_from_slice(&cd_offset.to_le_bytes());
  zip.extend_from_slice(&0u16.to_le_bytes());
  zip
}

fn encode_real_pdf(raw_stream: &[u8]) -> Vec<u8> {
  use std::io::Write as _;
  let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
  z.write_all(raw_stream).unwrap();
  let flate = z.finish().unwrap();
  let mut pdf = Vec::new();
  pdf.extend_from_slice(b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
  pdf.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");
  pdf.extend_from_slice(b"3 0 obj\n<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>\nendobj\n");
  pdf.extend_from_slice(format!("4 0 obj\n<< /Length {} /Filter /FlateDecode >>\nstream\n", flate.len()).as_bytes());
  pdf.extend_from_slice(&flate);
  pdf.extend_from_slice(b"\nendstream\nendobj\n%%EOF\n");
  pdf
}

async fn load_recipe(ap: &AssetpackBlobStorage, key: &str) -> (Vec<u8>, RecipeData) {
  let mut conn = ap.open_pool().await.unwrap().acquire().await.unwrap();
  let (hash, _) = ap.manifest_row(&mut conn, key).await.unwrap().unwrap();
  let rhash = Hash32::from_bytes(&hash).unwrap();
  let row = fetch_bounded_obj_row(
    &mut conn,
    rhash,
    ObjectKind::Recipe,
    (0, MAX_RECIPE_BYTES, MAX_RECIPE_BYTES),
    "recipe",
  )
  .await
  .unwrap();
  (hash, decode_recipe(rhash, &row).unwrap().1)
}

#[test]
fn assetpack_formats_round_trip_with_or_without_precomp2() {
  let _serial = HOOK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
  tokio::runtime::Runtime::new().unwrap().block_on(async {
    let root = std::env::temp_dir().join(format!("affine-ap-formats-{}", uuid::Uuid::new_v4()));
    let enabled = AssetpackBlobStorage::new(root.to_str().unwrap(), "blobs", "blob").unwrap();
    let disabled = AssetpackBlobStorage::new(root.to_str().unwrap(), "blobs", "blob")
      .unwrap()
      .with_precomp2(false);
    let text = (0..10_000)
      .map(|n| format!("<w:p>{n:08x} {:08x}</w:p>\n", crc32fast::hash(&u32::to_le_bytes(n))))
      .collect::<String>();
    let samples = [
      ("gradient.png", "image/png", encode_gradient_png(2_800, 2_800)),
      ("data.gz", "application/gzip", encode_real_gz(text.as_bytes())),
      (
        "data.zip",
        "application/zip",
        encode_real_zip("data.txt", text.as_bytes()),
      ),
      (
        "doc.docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        encode_real_zip("word/document.xml", text.as_bytes()),
      ),
      ("doc.pdf", "application/pdf", encode_real_pdf(text.as_bytes())),
      ("oversized.png", "image/png", encode_16000x16000_png()),
    ];
    for (name, mime, bytes) in samples {
      for (prefix, writer, reader) in [("enabled", &enabled, &disabled), ("disabled", &disabled, &enabled)] {
        let key = format!("{prefix}/{name}");
        writer.put(&key, bytes.clone(), mime).await.unwrap();
        let (_, recipe) = load_recipe(writer, &key).await;
        if !writer.precomp2_enabled() {
          assert_eq!(recipe.transform_id, 0, "{key}");
        } else if name != "oversized.png" {
          assert_ne!(recipe.transform_id, 0, "{key}");
          assert_eq!(recipe.transform_version, 2, "{key}");
        }
        let (read, meta) = reader.get(&key).await.unwrap().unwrap();
        assert_eq!(read, bytes, "{key}");
        assert_eq!(meta.content_type, mime);
        assert_eq!(meta.content_length as usize, bytes.len());
      }
    }
    drop((enabled, disabled));
    std::fs::remove_dir_all(root).unwrap();
  });
}

#[test]
fn assetpack_cache_skips_pipeline_and_rebuilds_missing_chunks() {
  let _serial = HOOK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
  tokio::runtime::Runtime::new().unwrap().block_on(async {
    let root = std::env::temp_dir().join(format!("affine-ap-cache-{}", uuid::Uuid::new_v4()));
    let ap = AssetpackBlobStorage::new(root.to_str().unwrap(), "blobs", "blob").unwrap();
    let body = encode_gradient_png(2_800, 2_800);
    ap.put("ws/first.png", body.clone(), "image/png").await.unwrap();
    let (hash, recipe) = load_recipe(&ap, "ws/first.png").await;
    assert_ne!(recipe.transform_id, 0);

    let hook = new_hook();
    hook.gate.store(false, Ordering::SeqCst);
    *WRITE_HOOK.get_or_init(|| Mutex::new(None)).lock().unwrap() = Some(Arc::clone(&hook));
    let cleanup = CleanupGuard {
      slot: &WRITE_HOOK,
      hook: Arc::clone(&hook),
    };
    ap.put("ws/second.png", body.clone(), "application/octet-stream")
      .await
      .unwrap();
    assert_eq!(*hook.entered.lock().unwrap(), 0);
    assert_eq!(load_recipe(&ap, "ws/second.png").await.0, hash);
    assert_eq!(
      ap.head("ws/second.png").await.unwrap().unwrap().content_type,
      "application/octet-stream"
    );

    let chunk = recipe.chunks[0].0;
    sqlx::query("DELETE FROM objects WHERE hash = ?1")
      .bind(chunk.as_bytes().as_slice())
      .execute(ap.open_pool().await.unwrap())
      .await
      .unwrap();
    ap.put("ws/third.png", body.clone(), "image/png").await.unwrap();
    assert_eq!(*hook.entered.lock().unwrap(), 1);
    for key in ["ws/first.png", "ws/second.png", "ws/third.png"] {
      assert_eq!(ap.get(key).await.unwrap().unwrap().0, body);
    }
    drop((cleanup, ap));
    std::fs::remove_dir_all(root).unwrap();
  });
}

#[test]
fn assetpack_delete_collects_only_recipes_and_chunks_unreferenced_across_scopes() {
  let _serial = HOOK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
  tokio::runtime::Runtime::new().unwrap().block_on(async {
    let root = std::env::temp_dir().join(format!("affine-ap-gc-{}", uuid::Uuid::new_v4()));
    let blob = AssetpackBlobStorage::new(root.to_str().unwrap(), "blobs", "blob").unwrap();
    let copilot = AssetpackBlobStorage::new(root.to_str().unwrap(), "blobs", "copilot").unwrap();
    let shared = vec![b's'; assetpack_core::cdc::DEFAULT_MAX];
    let with_tail = |byte| {
      let mut bytes = shared.clone();
      bytes.extend([byte; 8 * 1024]);
      bytes
    };
    let retained = with_tail(b'c');
    blob
      .put("ws/a.bin", with_tail(b'b'), "application/octet-stream")
      .await
      .unwrap();
    copilot
      .put("ws/a.bin", retained.clone(), "application/octet-stream")
      .await
      .unwrap();
    copilot
      .put("ws/elsewhere.bin", with_tail(b'b'), "application/octet-stream")
      .await
      .unwrap();

    let (removed_hash, removed) = load_recipe(&blob, "ws/a.bin").await;
    let (kept_hash, kept) = load_recipe(&copilot, "ws/a.bin").await;
    assert_ne!(removed_hash, kept_hash);
    let removed: HashSet<_> = removed.chunks.into_iter().map(|(hash, _)| hash).collect();
    let kept: HashSet<_> = kept.chunks.into_iter().map(|(hash, _)| hash).collect();
    assert!(removed.intersection(&kept).next().is_some());
    assert!(removed.difference(&kept).next().is_some());

    copilot.delete("ws/elsewhere.bin").await.unwrap();
    assert_eq!(blob.get("ws/a.bin").await.unwrap().unwrap().0, with_tail(b'b'));
    blob.delete("ws/a.bin").await.unwrap();
    let pool = copilot.open_pool().await.unwrap();
    let recipes: Vec<Vec<u8>> = sqlx::query_scalar("SELECT hash FROM objects WHERE kind = ?1")
      .bind(ObjectKind::Recipe as i64)
      .fetch_all(pool)
      .await
      .unwrap();
    assert_eq!(recipes, vec![kept_hash.clone()]);
    let cached: Vec<Vec<u8>> = sqlx::query_scalar("SELECT recipe_hash FROM file_recipe_cache")
      .fetch_all(pool)
      .await
      .unwrap();
    assert_eq!(cached, vec![kept_hash]);
    let chunks: Vec<Vec<u8>> = sqlx::query_scalar("SELECT hash FROM objects WHERE kind = ?1")
      .bind(ObjectKind::Chunk as i64)
      .fetch_all(pool)
      .await
      .unwrap();
    let chunks: HashSet<_> = chunks.iter().map(|hash| Hash32::from_bytes(hash).unwrap()).collect();
    assert_eq!(chunks, kept);
    assert_eq!(copilot.get("ws/a.bin").await.unwrap().unwrap().0, retained);
    drop((blob, copilot));
    std::fs::remove_dir_all(root).unwrap();
  });
}

#[test]
fn assetpack_migrates_existing_manifest_hashes_and_sets_new_database_pragmas() {
  let _serial = HOOK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
  tokio::runtime::Runtime::new().unwrap().block_on(async {
    let root = std::env::temp_dir().join(format!("affine-ap-manifest-{}", uuid::Uuid::new_v4()));
    let open = || AssetpackBlobStorage::new(root.to_str().unwrap(), "blobs", "blob").unwrap();
    let ap = open();
    let body = b"stored attachment".to_vec();
    ap.put("ws/existing.txt", body.clone(), "text/plain").await.unwrap();
    let pool = ap.open_pool().await.unwrap();
    let page_size: i64 = sqlx::query_scalar("PRAGMA page_size").fetch_one(pool).await.unwrap();
    let journal: String = sqlx::query_scalar("PRAGMA journal_mode").fetch_one(pool).await.unwrap();
    let sync: i64 = sqlx::query_scalar("PRAGMA synchronous").fetch_one(pool).await.unwrap();
    assert_eq!((page_size, journal.as_str(), sync), (16_384, "wal", 1));

    sqlx::raw_sql(
      "ALTER TABLE storage_assetpack_blobs RENAME TO old; \
       CREATE TABLE storage_assetpack_blobs (scope TEXT, key TEXT, recipe_hash TEXT, content_type TEXT, \
       content_length INTEGER, checksum_crc32 TEXT, last_modified_ms INTEGER); \
       INSERT INTO storage_assetpack_blobs SELECT scope, key, hex(recipe_hash), content_type, \
       content_length, checksum_crc32, last_modified_ms FROM old; DROP TABLE old;",
    )
    .execute(pool)
    .await
    .unwrap();
    drop(ap);

    let ap = open();
    assert_eq!(ap.get("ws/existing.txt").await.unwrap().unwrap().0, body);
    let hash_type: String = sqlx::query_scalar("SELECT typeof(recipe_hash) FROM storage_assetpack_blobs")
      .fetch_one(ap.open_pool().await.unwrap())
      .await
      .unwrap();
    assert_eq!(hash_type, "blob");
    drop(ap);
    std::fs::remove_dir_all(root).unwrap();
  });
}

#[test]
fn assetpack_promotes_transformed_pngs_from_extensionless_and_bin_uploads() {
  use image::codecs::png::{CompressionType, FilterType};
  use sha2::{Digest, Sha256};

  let _serial = HOOK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
  tokio::runtime::Runtime::new().unwrap().block_on(async {
    let root = std::env::temp_dir().join(format!("affine-ap-staging-{}", uuid::Uuid::new_v4()));
    let ap = AssetpackBlobStorage::new(root.to_str().unwrap(), "blobs", "blob").unwrap();
    for (height, suffix) in [(2_800, ""), (2_801, ".bin")] {
      let png = encode_gradient_png_with_quality(2_800, height, CompressionType::Best, FilterType::NoFilter);
      let digest = hex::encode(Sha256::digest(&png));
      let staging = format!("ws/.reservations/r1/{digest}{suffix}");
      let key = format!("ws/{digest}{suffix}");
      ap.put(&staging, png.clone(), "image/png").await.unwrap();
      let (hash, recipe) = load_recipe(&ap, &staging).await;
      assert_ne!(recipe.transform_id, 0, "{staging}");
      assert_eq!(recipe.transform_version, 2, "{staging}");
      ap.promote_object(&staging, &key, "image/png").await.unwrap();
      ap.delete(&staging).await.unwrap();
      assert_eq!(load_recipe(&ap, &key).await.0, hash);
      assert_eq!(ap.get(&key).await.unwrap().unwrap().0, png);
    }
    drop(ap);
    std::fs::remove_dir_all(root).unwrap();
  });
}

#[test]
fn assetpack_collects_deleted_recipes_with_an_unreadable_recipe_in_another_scope() {
  use crate::storage::DynamicBlobStorage;

  let _serial = HOOK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
  tokio::runtime::Runtime::new().unwrap().block_on(async {
    let root = std::env::temp_dir().join(format!("affine-ap-corrupt-{}", uuid::Uuid::new_v4()));
    let open = |scope| AssetpackBlobStorage::new(root.to_str().unwrap(), "blobs", scope).unwrap();
    let blob = open("blob");
    let copilot = open("copilot");
    let first = b"first healthy attachment";
    let second = b"second healthy attachment";
    let orphan = b"untracked attachment";
    for (key, body) in [
      ("ws/first.bin", first.as_slice()),
      ("ws/second.bin", second),
      ("ws/orphan.bin", orphan),
    ] {
      blob.put(key, body.to_vec(), "").await.unwrap();
    }
    copilot
      .put("ws/corrupt.bin", b"unreadable attachment".to_vec(), "")
      .await
      .unwrap();
    let (bad_hash, bad_recipe) = load_recipe(&copilot, "ws/corrupt.bin").await;
    let pool = blob.open_pool().await.unwrap();
    sqlx::query("UPDATE objects SET content = X'00' WHERE hash = ?1")
      .bind(&bad_hash)
      .execute(pool)
      .await
      .unwrap();
    sqlx::query("DELETE FROM storage_assetpack_blobs WHERE scope = 'blob' AND key = 'ws/orphan.bin'")
      .execute(pool)
      .await
      .unwrap();
    sqlx::query("DROP TABLE IF EXISTS storage_assetpack_recipe_chunks")
      .execute(pool)
      .await
      .unwrap();
    drop((blob, copilot));

    let blob = open("blob");
    let copilot = open("copilot");
    let pool = copilot.open_pool().await.unwrap();
    let has_object = |hash: Vec<u8>| async move {
      sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM objects WHERE hash = ?1)")
        .bind(hash)
        .fetch_one(pool)
        .await
        .unwrap()
    };
    assert!(copilot.get("ws/corrupt.bin").await.is_err());
    blob.delete("ws/first.bin").await.unwrap();
    assert!(!has_object(Hash32::sha3_256(first).as_bytes().to_vec()).await);
    let replacement = b"updated attachment".to_vec();
    blob.put("ws/second.bin", replacement.clone(), "").await.unwrap();
    assert!(!has_object(Hash32::sha3_256(second).as_bytes().to_vec()).await);
    assert_eq!(blob.get("ws/second.bin").await.unwrap().unwrap().0, replacement);

    let dynamic = DynamicBlobStorage::new(Arc::new(blob));
    let orphan_hash = Hash32::sha3_256(orphan).as_bytes().to_vec();
    let bad_chunk = bad_recipe.chunks[0].0.as_bytes().to_vec();
    dynamic.sweep_unreferenced_objects().await.unwrap();
    assert!(has_object(orphan_hash.clone()).await);
    assert!(has_object(bad_chunk.clone()).await);
    copilot.delete("ws/corrupt.bin").await.unwrap();
    assert!(copilot.head("ws/corrupt.bin").await.unwrap().is_none());
    assert!(!has_object(bad_hash).await);
    dynamic.sweep_unreferenced_objects().await.unwrap();
    assert!(!has_object(orphan_hash).await);
    assert!(!has_object(bad_chunk).await);
    assert_eq!(dynamic.get("ws/second.bin").await.unwrap().unwrap().0, replacement);
    drop((dynamic, copilot));
    std::fs::remove_dir_all(root).unwrap();
  });
}
