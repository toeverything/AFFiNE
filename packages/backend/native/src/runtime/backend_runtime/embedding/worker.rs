use std::{
  ops::Range,
  sync::Arc,
  time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use doc_extractor::Doc;
use sha2::{Digest, Sha256};
use tokio::{sync::watch, task::JoinHandle};
use uuid::Uuid;

use super::{
  ChunkLocator, EmbeddingFailure, EmbeddingService, IndexProbeClaim, MaterializedChunk, ProjectionClaim, RuntimeError,
  RuntimeResult, extraction_file_name, failure_class, release_index_probe, release_projection,
};
use crate::runtime::object_storage::types::{ObjectKey, ObjectLocator, StorageScope};

const MAX_INPUT_BYTES: usize = 50 * 1024 * 1024;
const MAX_TEXT_BYTES: usize = 64 * 1024 * 1024;
const MAX_TOKENS: usize = 1_000_000;
const MAX_CHUNKS: usize = 2048;
const MAX_TOKENIZER_WINDOW_BYTES: usize = 4096;
const MAX_UNBROKEN_TOKENIZE_BYTES: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProviderEmbeddingLimits {
  max_chunk_tokens: usize,
  max_batch_items: usize,
  max_batch_tokens: usize,
}

const OPENAI_EMBEDDING_LIMITS: ProviderEmbeddingLimits = ProviderEmbeddingLimits {
  max_chunk_tokens: 7_168,
  max_batch_items: 100,
  max_batch_tokens: 200_000,
};

const GEMINI_EMBEDDING_LIMITS: ProviderEmbeddingLimits = ProviderEmbeddingLimits {
  max_chunk_tokens: 1_536,
  max_batch_items: 100,
  max_batch_tokens: 100_000,
};

const VERTEX_EMBEDDING_LIMITS: ProviderEmbeddingLimits = ProviderEmbeddingLimits {
  max_chunk_tokens: 1_536,
  max_batch_items: 100,
  max_batch_tokens: 15_000,
};

const VERTEX_GEMINI_EMBEDDING_001_LIMITS: ProviderEmbeddingLimits = ProviderEmbeddingLimits {
  max_chunk_tokens: 1_536,
  max_batch_items: 1,
  max_batch_tokens: 15_000,
};

pub(super) struct WorkerHandle {
  stop: watch::Sender<bool>,
  task: JoinHandle<()>,
}

impl WorkerHandle {
  pub(super) async fn stop(self) {
    let _ = self.stop.send(true);
    let _ = self.task.await;
  }
}

pub(super) fn start(service: Arc<EmbeddingService>) -> WorkerHandle {
  let (stop, mut stopping) = watch::channel(false);
  let owner = format!("{}:{}", std::process::id(), Uuid::new_v4());
  let task = tokio::spawn(async move {
    let mut next_gc = Instant::now() + Duration::from_secs(300);
    let mut retry_secs = 0;
    let mut probe = None;
    let mut claim = None;
    loop {
      tokio::select! {
        biased;
        _ = stopping.changed() => break,
        result = async {
          tokio::select! {
            _ = service.wake.notified(), if retry_secs == 0 => {}
            _ = tokio::time::sleep(Duration::from_secs(retry_secs.max(2))) => {}
          }
          process_next(&service, &owner, &mut next_gc, &mut probe, &mut claim).await
        } => {
          probe = None;
          claim = None;
          if let Err(error) = result {
            retry_secs = (retry_secs * 2).clamp(2, 60);
            eprintln!("embedding worker failed, retrying in {retry_secs}s: {error}");
          } else {
            retry_secs = 0;
          }
        }
      }
    }
    let released = tokio::time::timeout(Duration::from_secs(1), async {
      if let Some(probe) = probe {
        release_index_probe(&service.pool, &probe).await?;
      }
      if let Some(claim) = claim {
        release_projection(&service.pool, &claim).await?;
      }
      Ok::<_, RuntimeError>(())
    })
    .await;
    match released {
      Ok(Ok(())) => {}
      Ok(Err(error)) => eprintln!("release embedding claim on shutdown failed: {error}"),
      Err(_) => eprintln!("release embedding claim on shutdown timed out"),
    }
  });
  WorkerHandle { stop, task }
}

async fn maybe_gc(service: &EmbeddingService, next_gc: &mut Instant) {
  if Instant::now() < *next_gc {
    return;
  }
  *next_gc = Instant::now() + Duration::from_secs(300);
  match service.gc().await {
    Ok(result) if result.indexes > 0 || result.chunks > 0 => {
      eprintln!(
        "embedding garbage collection removed {} indexes and {} chunks",
        result.indexes, result.chunks
      );
    }
    Ok(_) => {}
    Err(error) => eprintln!("embedding garbage collection failed: {error}"),
  }
}

async fn process_next(
  service: &EmbeddingService,
  owner: &str,
  next_gc: &mut Instant,
  active_probe: &mut Option<IndexProbeClaim>,
  active_claim: &mut Option<ProjectionClaim>,
) -> RuntimeResult<()> {
  let outcome = process_work(service, owner, active_probe, active_claim).await;
  if outcome.is_ok() {
    maybe_gc(service, next_gc).await;
  }
  outcome
}

async fn process_work(
  service: &EmbeddingService,
  owner: &str,
  active_probe: &mut Option<IndexProbeClaim>,
  active_claim: &mut Option<ProjectionClaim>,
) -> RuntimeResult<()> {
  *active_probe = service.claim_probe(owner).await?;
  if let Some(probe) = active_probe.as_ref() {
    return match service
      .provider
      .embed(
        &probe.workspace_id,
        &probe.fingerprint,
        vec!["health".to_string()],
        "RETRIEVAL_DOCUMENT",
      )
      .await
    {
      Ok(vectors) if vectors.len() == 1 => service.complete_probe(probe).await,
      Ok(_) => service.fail_probe(probe, "provider_unavailable").await,
      Err(error) => service.fail_probe(probe, error.code()).await,
    };
  }
  *active_claim = service.claim(owner).await?;
  let Some(claim) = active_claim.as_ref() else {
    return Ok(());
  };
  match materialize(service, claim).await {
    Ok(chunks) => match service.commit(claim, &chunks).await {
      Ok(_) => Ok(()),
      Err(error) => {
        service
          .fail(claim, failure("commit_failed", Some(error.to_string())))
          .await
      }
    },
    Err(failure) => service.fail(claim, failure).await,
  }
}

async fn materialize(
  service: &EmbeddingService,
  claim: &ProjectionClaim,
) -> Result<Vec<MaterializedChunk>, EmbeddingFailure> {
  if claim.lease_until <= chrono::Utc::now() {
    return Err(failure("lease_expired", None));
  }
  let limits = provider_limits(&claim.index_provider, &claim.index_model_id);
  let (contents, token_counts, locators) = if claim.source_kind == "document" {
    let projection: crate::runtime::types::DocumentEmbeddingProjectionInput = serde_json::from_str(
      claim
        .document_projection
        .as_deref()
        .ok_or_else(|| failure("document_projection_missing", None))?,
    )
    .map_err(|_| failure("document_projection_invalid", None))?;
    if let Some(reason) = projection.skip_reason {
      return Err(failure("document_projection_skipped", Some(reason)));
    }
    let mut contents = Vec::with_capacity(projection.units.len());
    let mut token_counts = Vec::with_capacity(projection.units.len());
    let mut locators = Vec::with_capacity(projection.units.len());
    let mut source_bytes = 0usize;
    for unit in projection.units {
      let content = crate::utils::clean_content(&unit.text);
      if content.trim().is_empty() {
        continue;
      }
      source_bytes = source_bytes.saturating_add(content.len());
      if source_bytes > MAX_TEXT_BYTES || source_bytes / 4 > MAX_TOKENS {
        return Err(failure("resource_exceeded", None));
      }
      let locator = ChunkLocator::Document {
        doc_id: projection.doc_id.clone(),
        unit_id: unit.unit_id,
        visibility: unit.visibility,
        block_id: unit.block_id,
        element_id: unit.element_id,
        frame_id: unit.frame_id,
      };
      for (piece, tokens) in split_content_to_token_limit(content, limits.max_chunk_tokens) {
        if contents.len() >= MAX_CHUNKS {
          return Err(failure("resource_exceeded", None));
        }
        contents.push(piece);
        token_counts.push(tokens);
        locators.push(locator.clone());
      }
    }
    (contents, token_counts, locators)
  } else {
    let scope = claim
      .storage_scope
      .as_deref()
      .ok_or_else(|| failure("invalid_locator", None))?;
    let key = claim
      .storage_key
      .as_deref()
      .ok_or_else(|| failure("invalid_locator", None))?;
    let locator = ObjectLocator::new(
      StorageScope::parse(scope).map_err(|_| failure("invalid_locator", None))?,
      ObjectKey::new(key).map_err(|_| failure("invalid_locator", None))?,
    );
    let storage = service
      .object_storage()
      .map_err(|_| failure("storage_unavailable", None))?;
    let object = storage
      .get_limited(&locator, MAX_INPUT_BYTES)
      .await
      .map_err(|error| match error {
        RuntimeError::InvalidInput(message) if message == "resource_exceeded" => failure("resource_exceeded", None),
        _ => failure("storage_unavailable", None),
      })?
      .ok_or_else(|| failure("object_not_found", None))?;
    let revision = URL_SAFE_NO_PAD.encode(Sha256::digest(&object.body));
    if revision != claim.content_revision {
      return Err(failure("object_changed", None));
    }
    let file_name = claim
      .file_name
      .clone()
      .or_else(|| claim.mime_type.as_deref().map(extraction_file_name))
      .unwrap_or_else(|| claim.source_key.clone());
    let body = object.body;
    let parsed = tokio::time::timeout(
      Duration::from_secs(120),
      tokio::task::spawn_blocking(move || Doc::new(&file_name, &body)),
    )
    .await
    .map_err(|_| failure("resource_exceeded", None))?
    .map_err(|_| failure("extract_failed", None))?
    .map_err(|_| failure("unsupported_format", None))?;
    let artifact_id = uuid::Uuid::parse_str(&claim.source_key).map_err(|_| failure("invalid_locator", None))?;
    let mut contents = Vec::with_capacity(parsed.chunks.len());
    let mut token_counts = Vec::with_capacity(parsed.chunks.len());
    let mut locators = Vec::with_capacity(parsed.chunks.len());
    let mut source_bytes = 0usize;
    for chunk in parsed.chunks {
      let content = crate::utils::clean_content(&chunk.content);
      if content.trim().is_empty() {
        continue;
      }
      source_bytes = source_bytes.saturating_add(content.len());
      if source_bytes > MAX_TEXT_BYTES || source_bytes / 4 > MAX_TOKENS {
        return Err(failure("resource_exceeded", None));
      }
      for (piece, tokens) in split_content_to_token_limit(content, limits.max_chunk_tokens) {
        if contents.len() >= MAX_CHUNKS {
          return Err(failure("resource_exceeded", None));
        }
        contents.push(piece);
        token_counts.push(tokens);
        locators.push(ChunkLocator::Artifact { artifact_id });
      }
    }
    (contents, token_counts, locators)
  };
  let bytes = contents.iter().map(String::len).sum::<usize>();
  if contents.is_empty() {
    return Err(failure("empty_content", None));
  }
  if contents.len() > MAX_CHUNKS || bytes > MAX_TEXT_BYTES || bytes / 4 > MAX_TOKENS {
    return Err(failure("resource_exceeded", None));
  }
  let mut vectors = Vec::with_capacity(contents.len());
  for range in plan_batches(&token_counts, limits.max_batch_items, limits.max_batch_tokens) {
    let batch = contents[range.clone()].to_vec();
    let mut output = service
      .provider
      .embed(
        &claim.workspace_id,
        &claim.index_fingerprint,
        batch,
        "RETRIEVAL_DOCUMENT",
      )
      .await
      .map_err(|error| failure(error.code(), error.detail()))?;
    if output.len() != range.len() {
      return Err(failure("invalid_embedding_count", None));
    }
    vectors.append(&mut output);
  }
  contents
    .into_iter()
    .zip(vectors)
    .zip(locators)
    .enumerate()
    .map(|(index, ((content, embedding), locator))| {
      Ok(MaterializedChunk {
        index: index as i32,
        content,
        embedding,
        locator,
      })
    })
    .collect()
}

fn provider_limits(provider: &str, model_id: &str) -> ProviderEmbeddingLimits {
  if provider.eq_ignore_ascii_case("geminiVertex")
    || provider.eq_ignore_ascii_case("gemini_vertex")
    || provider.eq_ignore_ascii_case("vertex")
  {
    let normalized_model = model_id.rsplit('/').next().unwrap_or(model_id).trim();
    if normalized_model.eq_ignore_ascii_case("gemini-embedding-001") {
      VERTEX_GEMINI_EMBEDDING_001_LIMITS
    } else {
      VERTEX_EMBEDDING_LIMITS
    }
  } else if provider.eq_ignore_ascii_case("gemini") || provider.eq_ignore_ascii_case("gemini_api") {
    GEMINI_EMBEDDING_LIMITS
  } else {
    OPENAI_EMBEDDING_LIMITS
  }
}

fn split_content_to_token_limit(content: String, max_tokens: usize) -> Vec<(String, usize)> {
  if content.trim().is_empty() || max_tokens == 0 {
    return Vec::new();
  }
  if content.len() <= max_tokens {
    let trimmed = content.trim();
    if trimmed.len() == content.len() {
      let bound = content.len();
      return vec![(content, bound)];
    }
    let trimmed = trimmed.to_string();
    let bound = trimmed.len();
    return vec![(trimmed, bound)];
  }

  let bpe = tiktoken_rs::cl100k_base_singleton();
  let mut chunks: Vec<(String, usize)> = Vec::new();
  let mut pending_start: Option<usize> = None;
  let mut pending_end = 0usize;
  let mut pending_tokens = 0usize;

  let flush_pending = |chunks: &mut Vec<(String, usize)>,
                       pending_start: &mut Option<usize>,
                       pending_end: &mut usize,
                       pending_tokens: &mut usize| {
    if let Some(start) = pending_start.take() {
      let slice = content[start..*pending_end].trim();
      if !slice.is_empty() {
        let tokens = bpe.encode_ordinary(slice);
        if tokens.len() <= max_tokens {
          chunks.push((slice.to_string(), tokens.len().max(1)));
        } else {
          chunks.extend(split_window_by_tokens(bpe, slice, tokens, max_tokens));
        }
      }
      *pending_end = 0;
      *pending_tokens = 0;
    }
  };

  let mut cursor = 0usize;
  while cursor < content.len() {
    let window_end = next_window_end(&content, cursor, MAX_TOKENIZER_WINDOW_BYTES);
    let window = &content[cursor..window_end];

    if has_long_unbroken_run(window, MAX_UNBROKEN_TOKENIZE_BYTES) {
      flush_pending(&mut chunks, &mut pending_start, &mut pending_end, &mut pending_tokens);
      let byte_limit = max_tokens.min(MAX_TOKENIZER_WINDOW_BYTES);
      chunks.extend(split_by_char_bytes(window, byte_limit));
      cursor = window_end;
      continue;
    }

    let tokens = bpe.encode_ordinary(window);
    if tokens.len() <= max_tokens {
      let piece_tokens = tokens.len();
      if pending_start.is_some() {
        if pending_tokens.saturating_add(piece_tokens) <= max_tokens {
          pending_end = window_end;
          pending_tokens = pending_tokens.saturating_add(piece_tokens);
          cursor = window_end;
          continue;
        }
        flush_pending(&mut chunks, &mut pending_start, &mut pending_end, &mut pending_tokens);
      }
      pending_start = Some(cursor);
      pending_end = window_end;
      pending_tokens = piece_tokens;
      cursor = window_end;
      continue;
    }

    flush_pending(&mut chunks, &mut pending_start, &mut pending_end, &mut pending_tokens);
    chunks.extend(split_window_by_tokens(bpe, window, tokens, max_tokens));
    cursor = window_end;
  }

  flush_pending(&mut chunks, &mut pending_start, &mut pending_end, &mut pending_tokens);
  chunks
}

fn next_window_end(content: &str, start: usize, max_bytes: usize) -> usize {
  let limit = (start + max_bytes).min(content.len());
  if limit >= content.len() {
    return content.len();
  }
  let mut end = limit;
  while end > start && !content.is_char_boundary(end) {
    end -= 1;
  }
  if end == start {
    return content[start..]
      .chars()
      .next()
      .map_or(content.len(), |ch| start + ch.len_utf8());
  }
  let min_break = start + (end - start) / 2;
  let window = &content[start..end];
  if let Some(rel) = window.rfind(char::is_whitespace) {
    let ch_len = window[rel..].chars().next().map_or(1, char::len_utf8);
    let candidate = start + rel + ch_len;
    if candidate >= min_break {
      return candidate;
    }
  }
  if let Some(rel) = window.rfind(|ch: char| !ch.is_alphanumeric()) {
    let ch_len = window[rel..].chars().next().map_or(1, char::len_utf8);
    let candidate = start + rel + ch_len;
    if candidate >= min_break {
      return candidate;
    }
  }
  end
}

fn has_long_unbroken_run(text: &str, max_run_bytes: usize) -> bool {
  #[derive(Clone, Copy, PartialEq, Eq)]
  enum CharClass {
    Whitespace,
    Alphanumeric,
    Other,
  }
  let mut current_class = None;
  let mut run = 0usize;
  for ch in text.chars() {
    let class = if ch.is_whitespace() {
      CharClass::Whitespace
    } else if ch.is_alphanumeric() {
      CharClass::Alphanumeric
    } else {
      CharClass::Other
    };
    if current_class == Some(class) {
      run += ch.len_utf8();
    } else {
      current_class = Some(class);
      run = ch.len_utf8();
    }
    if run > max_run_bytes {
      return true;
    }
  }
  false
}

fn split_window_by_tokens(
  bpe: &tiktoken_rs::CoreBPE,
  window: &str,
  tokens: Vec<tiktoken_rs::Rank>,
  max_tokens: usize,
) -> Vec<(String, usize)> {
  let token_count = tokens.len();
  let mut byte_offsets = Vec::with_capacity(token_count + 1);
  byte_offsets.push(0usize);
  let mut offset = 0usize;
  for token_bytes in bpe._decode_native_and_split(tokens) {
    offset += token_bytes.len();
    byte_offsets.push(offset);
  }
  if offset != window.len() {
    return split_by_char_bytes(window, max_tokens);
  }

  let lookback = (max_tokens / 8).min(64);
  let mut chunks = Vec::new();
  let mut start = 0usize;
  while start < token_count {
    let mut end = (start + max_tokens).min(token_count);
    while end > start && !window.is_char_boundary(byte_offsets[end]) {
      end -= 1;
    }
    if end == start {
      end = (start + 1..=token_count)
        .find(|&index| window.is_char_boundary(byte_offsets[index]))
        .unwrap_or(token_count);
    } else if end < token_count && lookback > 0 {
      let min_break = end.saturating_sub(lookback).max(start + 1);
      if let Some(break_idx) = (min_break..=end).rev().find(|&index| {
        window.is_char_boundary(byte_offsets[index])
          && window[..byte_offsets[index]]
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace)
      }) {
        end = break_idx;
      }
    }
    let mut slice = window[byte_offsets[start]..byte_offsets[end]].trim();
    let mut actual_tokens = bpe.encode_ordinary(slice).len();
    while actual_tokens > max_tokens && end > start + 1 {
      end = end.saturating_sub(actual_tokens - max_tokens).max(start + 1);
      while end > start && !window.is_char_boundary(byte_offsets[end]) {
        end -= 1;
      }
      if end == start {
        break;
      }
      slice = window[byte_offsets[start]..byte_offsets[end]].trim();
      actual_tokens = bpe.encode_ordinary(slice).len();
    }
    if !slice.is_empty() {
      chunks.push((slice.to_string(), actual_tokens.max(1)));
    }
    start = end;
  }
  chunks
}

fn split_by_char_bytes(content: &str, max_bytes: usize) -> Vec<(String, usize)> {
  let mut chunks = Vec::new();
  let mut start = 0usize;
  while start < content.len() {
    let mut end = (start + max_bytes).min(content.len());
    while end > start && !content.is_char_boundary(end) {
      end -= 1;
    }
    if end == start {
      end = content[start..]
        .chars()
        .next()
        .map_or(content.len(), |ch| start + ch.len_utf8());
    }
    let slice = content[start..end].trim();
    if !slice.is_empty() {
      chunks.push((slice.to_string(), slice.len()));
    }
    start = end;
  }
  chunks
}

fn plan_batches(token_counts: &[usize], max_items: usize, max_batch_tokens: usize) -> Vec<Range<usize>> {
  let mut batches = Vec::new();
  let mut start = 0usize;
  let max_items = max_items.max(1);
  while start < token_counts.len() {
    let mut end = start;
    let mut batch_tokens = 0usize;
    while end < token_counts.len() && end - start < max_items {
      let next_tokens = token_counts[end];
      if end > start && batch_tokens.saturating_add(next_tokens) > max_batch_tokens {
        break;
      }
      batch_tokens = batch_tokens.saturating_add(next_tokens);
      end += 1;
    }
    batches.push(start..end);
    start = end;
  }
  batches
}

fn failure(code: &'static str, detail: Option<String>) -> EmbeddingFailure {
  EmbeddingFailure {
    code,
    detail,
    class: failure_class(code),
  }
}

#[cfg(test)]
mod tests {
  use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{
      Arc, RwLock,
      atomic::{AtomicU16, AtomicUsize, Ordering},
    },
    time::Instant,
  };

  use sqlx::PgPool;
  use zeroize::Zeroizing;

  use super::*;
  use crate::{
    llm::byok::{
      ByokEndpoint, ByokModelDeclaration, ByokProfileDefinition, CredentialEnvelopeKey, SensitiveCredential, server_aad,
    },
    runtime::{
      BackendRuntimeConfig, CopilotRuntimeConfig, Deployment,
      backend_runtime::{copilot::BackgroundEmbeddingProvider, embedding::EmbeddingTarget},
      config::CopilotByokRuntimeConfig,
      object_storage::ObjectStorageService,
      types::{
        DocumentEmbeddingProjectionInput, DocumentEmbeddingUnitInput, MatchEmbeddingCandidatesInput,
        ReadEmbeddingSourceContentInput, RuntimeRetrievalScope,
      },
    },
  };

  #[test]
  fn split_content_respects_token_limit_and_utf8_boundaries() {
    let bpe = tiktoken_rs::cl100k_base_singleton();
    let cases = [
      ("short ascii", "hello embedding world".to_string(), 7168usize, 1usize),
      (
        "oversized english block",
        "embedding token overflow test sentence ".repeat(2200),
        7168,
        2,
      ),
      (
        "oversized cjk and emoji",
        "测试超长中文内容与表情🚀🎉".repeat(600),
        1536,
        2,
      ),
      ("special token literal", "<|endoftext|>alpha ".repeat(1200), 1024, 2),
      ("unspaced token stream", "a1b2c3d4e5".repeat(2500), 1024, 2),
    ];
    for (name, input, limit, min_chunks) in cases {
      let chunks = split_content_to_token_limit(input, limit);
      assert!(
        chunks.len() >= min_chunks,
        "{name}: expected at least {min_chunks} chunks, got {}",
        chunks.len()
      );
      for (chunk, reported_tokens) in &chunks {
        assert!(!chunk.is_empty(), "{name}: empty chunk");
        let actual_tokens = bpe.encode_ordinary(chunk).len();
        assert!(
          actual_tokens <= limit,
          "{name}: chunk exceeded limit ({actual_tokens} > {limit})"
        );
        assert!(*reported_tokens > 0, "{name}: zero token estimate");
      }
    }

    // Long numbered input splits without overlap duplication or dropped
    // markers.
    let numbered = (0..2200)
      .map(|i| format!("marker-{i:04} sentence "))
      .collect::<String>();
    let numbered_chunks = split_content_to_token_limit(numbered, 1536);
    assert!(numbered_chunks.len() >= 2);
    let joined = numbered_chunks
      .iter()
      .map(|(chunk, _)| chunk.as_str())
      .collect::<Vec<_>>()
      .join("\n");
    for i in 0..2200 {
      let marker = format!("marker-{i:04}");
      assert_eq!(
        joined.matches(&marker).count(),
        1,
        "marker {marker} must appear once without overlap"
      );
    }

    // 1 MiB unbroken alphabetic input completes quickly without quadratic BPE
    // stall.
    let unbroken = "a".repeat(1024 * 1024);
    let started = Instant::now();
    let unbroken_chunks = split_content_to_token_limit(unbroken, 1536);
    let elapsed = started.elapsed();
    assert!(
      elapsed < Duration::from_secs(2),
      "1 MiB unbroken input took too long: {elapsed:?}"
    );
    assert!(unbroken_chunks.len() >= 2);
    assert_eq!(
      unbroken_chunks.iter().map(|(chunk, _)| chunk.len()).sum::<usize>(),
      1024 * 1024
    );
    for (chunk, reported_tokens) in &unbroken_chunks {
      assert!(chunk.len() <= 1536);
      assert!(*reported_tokens <= 1536);
    }
    assert!(bpe.encode_ordinary(&unbroken_chunks[0].0).len() <= 1536);

    for (provider, model_id, expected) in [
      ("openai", "text-embedding-3-small", OPENAI_EMBEDDING_LIMITS),
      ("OPENAI", "text-embedding-3-large", OPENAI_EMBEDDING_LIMITS),
      ("cloudflareWorkersAi", "@cf/baai/bge-m3", OPENAI_EMBEDDING_LIMITS),
      ("gemini", "gemini-embedding-001", GEMINI_EMBEDDING_LIMITS),
      ("gemini_api", "gemini-embedding-001", GEMINI_EMBEDDING_LIMITS),
      ("geminiVertex", "text-embedding-005", VERTEX_EMBEDDING_LIMITS),
      (
        "gemini_vertex",
        "text-multilingual-embedding-002",
        VERTEX_EMBEDDING_LIMITS,
      ),
      ("vertex", "text-embedding-004", VERTEX_EMBEDDING_LIMITS),
      (
        "geminiVertex",
        "gemini-embedding-001",
        VERTEX_GEMINI_EMBEDDING_001_LIMITS,
      ),
      (
        "gemini_vertex",
        "models/gemini-embedding-001",
        VERTEX_GEMINI_EMBEDDING_001_LIMITS,
      ),
      (
        "vertex",
        "publishers/google/models/gemini-embedding-001",
        VERTEX_GEMINI_EMBEDDING_001_LIMITS,
      ),
      ("vertex", "GEMINI-EMBEDDING-001", VERTEX_GEMINI_EMBEDDING_001_LIMITS),
    ] {
      assert_eq!(provider_limits(provider, model_id), expected, "{provider}/{model_id}");
    }
  }

  #[test]
  fn plan_batches_respects_item_and_token_budgets() {
    let vertex = provider_limits("geminiVertex", "text-embedding-005");
    let vertex_gemini = provider_limits("geminiVertex", "gemini-embedding-001");
    let gemini = provider_limits("gemini", "gemini-embedding-001");
    let openai = provider_limits("openai", "text-embedding-3-small");
    let cases = [
      ("empty", vec![], openai.max_batch_items, openai.max_batch_tokens, vec![]),
      (
        "item cap",
        vec![100, 200, 300],
        2,
        openai.max_batch_tokens,
        vec![0..2, 2..3],
      ),
      (
        "openai token cap",
        vec![7_000; 60],
        openai.max_batch_items,
        openai.max_batch_tokens,
        vec![0..28, 28..56, 56..60],
      ),
      (
        "openai mixed",
        vec![120_000, 120_000, 50_000, 50_000],
        openai.max_batch_items,
        openai.max_batch_tokens,
        vec![0..1, 1..3, 3..4],
      ),
      (
        "vertex 20k request token cap with margin",
        vec![vertex.max_chunk_tokens; 14],
        vertex.max_batch_items,
        vertex.max_batch_tokens,
        vec![0..9, 9..14],
      ),
      (
        "vertex gemini-embedding-001 single-item cap",
        vec![100, 200, 300],
        vertex_gemini.max_batch_items,
        vertex_gemini.max_batch_tokens,
        vec![0..1, 1..2, 2..3],
      ),
      (
        "gemini batchEmbedContents 100-item cap",
        vec![50; 101],
        gemini.max_batch_items,
        gemini.max_batch_tokens,
        vec![0..100, 100..101],
      ),
      (
        "gemini batch token cap",
        vec![gemini.max_chunk_tokens; 70],
        gemini.max_batch_items,
        gemini.max_batch_tokens,
        vec![0..65, 65..70],
      ),
    ];
    for (name, counts, max_items, max_tokens, expected) in cases {
      let batches = plan_batches(&counts, max_items, max_tokens);
      assert_eq!(batches, expected, "{name}");
      for range in batches {
        assert!(range.len() <= max_items, "{name}: batch exceeded item cap");
        let batch_tokens: usize = counts[range].iter().sum();
        assert!(
          batch_tokens <= max_tokens || counts.iter().any(|&count| count > max_tokens),
          "{name}: batch exceeded token cap ({batch_tokens} > {max_tokens})"
        );
      }
    }
  }

  struct MockEmbeddingServer {
    endpoint_url: String,
    max_input_tokens: Arc<AtomicUsize>,
    forced_status: Arc<AtomicU16>,
    ok_calls: Arc<AtomicUsize>,
    bad_calls: Arc<AtomicUsize>,
    probe_calls: Arc<AtomicUsize>,
  }

  impl MockEmbeddingServer {
    fn start(max_input_tokens: usize) -> Self {
      let listener = TcpListener::bind("127.0.0.1:0").unwrap();
      let addr = listener.local_addr().unwrap();
      let max_input = Arc::new(AtomicUsize::new(max_input_tokens));
      let forced_status = Arc::new(AtomicU16::new(0));
      let ok_calls = Arc::new(AtomicUsize::new(0));
      let bad_calls = Arc::new(AtomicUsize::new(0));
      let probe_calls = Arc::new(AtomicUsize::new(0));
      let max_c = Arc::clone(&max_input);
      let forced_c = Arc::clone(&forced_status);
      let ok_c = Arc::clone(&ok_calls);
      let bad_c = Arc::clone(&bad_calls);
      let probe_c = Arc::clone(&probe_calls);
      std::thread::spawn(move || {
        let bpe = tiktoken_rs::cl100k_base_singleton();
        for stream in listener.incoming().flatten() {
          let mut stream = stream;
          let mut buf = Vec::new();
          let mut tmp = [0u8; 4096];
          let mut header_end = None;
          let mut content_len = 0usize;
          loop {
            let n = match stream.read(&mut tmp) {
              Ok(0) | Err(_) => break,
              Ok(n) => n,
            };
            buf.extend_from_slice(&tmp[..n]);
            if header_end.is_none()
              && let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n")
            {
              header_end = Some(pos + 4);
              let headers = String::from_utf8_lossy(&buf[..pos]);
              for line in headers.lines() {
                if let Some((key, value)) = line.split_once(':')
                  && key.eq_ignore_ascii_case("content-length")
                {
                  content_len = value.trim().parse().unwrap_or(0);
                }
              }
            }
            if let Some(end) = header_end
              && buf.len() >= end + content_len
            {
              break;
            }
          }
          let Some(end) = header_end else { continue };
          let body: serde_json::Value = serde_json::from_slice(&buf[end..end + content_len]).unwrap();
          let inputs: Vec<String> = body["input"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap().to_string())
            .collect();
          let is_probe = inputs.len() == 1 && inputs[0] == "health";
          if is_probe {
            probe_c.fetch_add(1, Ordering::SeqCst);
          }
          let forced = forced_c.load(Ordering::SeqCst);
          let limit = max_c.load(Ordering::SeqCst);
          let max_seen = inputs
            .iter()
            .map(|text| bpe.encode_ordinary(text).len())
            .max()
            .unwrap_or(0);
          let (status, resp_body) = if !is_probe && forced != 0 {
            bad_c.fetch_add(1, Ordering::SeqCst);
            let reason = match forced {
              400 => "400 Bad Request",
              401 => "401 Unauthorized",
              429 => "429 Too Many Requests",
              _ => "500 Internal Server Error",
            };
            (
              reason,
              serde_json::json!({ "error": { "message": format!("forced status {forced}") } }).to_string(),
            )
          } else if max_seen > limit {
            bad_c.fetch_add(1, Ordering::SeqCst);
            (
              "400 Bad Request",
              serde_json::json!({
                "error": {
                  "message": format!("This model's maximum context length is {limit} tokens, however you requested {max_seen} tokens."),
                  "type": "invalid_request_error"
                }
              })
              .to_string(),
            )
          } else {
            ok_c.fetch_add(1, Ordering::SeqCst);
            let data: Vec<_> = inputs
              .iter()
              .enumerate()
              .map(|(index, _)| serde_json::json!({ "index": index, "embedding": vec![0.01f32; 1024] }))
              .collect();
            (
              "200 OK",
              serde_json::json!({ "model": "text-embedding-3-small", "data": data }).to_string(),
            )
          };
          let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: \
             close\r\n\r\n{resp_body}",
            resp_body.len()
          );
          let _ = stream.write_all(response.as_bytes());
        }
      });
      Self {
        endpoint_url: format!("http://{addr}/v1"),
        max_input_tokens: max_input,
        forced_status,
        ok_calls,
        bad_calls,
        probe_calls,
      }
    }
  }

  #[tokio::test]
  async fn worker_splits_oversized_blocks_handles_terminal_4xx_honors_ignored_docs_and_reports_progress() {
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
      return;
    };
    let _guard = crate::runtime::migrations::EMBEDDING_TEST_LOCK.lock().await;
    let pool = PgPool::connect(&database_url).await.unwrap();
    assert!(
      crate::runtime::migrations::migrate_all_tables(&pool)
        .await
        .unwrap()
        .enabled
    );

    let server = MockEmbeddingServer::start(8192);
    let workspace_id = format!("rust-test-worker-{}", Uuid::new_v4());
    let profile_id = format!("profile-{}", Uuid::new_v4());
    let root_key = crate::entitlement::tests::TEST_PRIVATE_KEY;
    let key = CredentialEnvelopeKey::derive(root_key.as_bytes()).unwrap();
    let definition = ByokProfileDefinition {
      endpoint: ByokEndpoint::OpenAiCompatible {
        url: server.endpoint_url.clone(),
        dialect: llm_adapter::target::OpenAiDialect::ChatCompletions,
      },
      models: vec![ByokModelDeclaration {
        model_id: "text-embedding-3-small".into(),
        enabled: true,
        capabilities: vec![llm_adapter::capability::DeclaredModelCapability {
          input: vec![llm_adapter::capability::ModelInput::Text],
          output: vec![llm_adapter::capability::ModelOutput::Embedding],
          features: vec![],
          attachment_kinds: vec![],
          attachment_sources: vec![],
        }],
      }],
    };
    let aad = server_aad(&workspace_id, &profile_id, "openai", definition.endpoint_identity());
    let encrypted = key
      .encrypt(&SensitiveCredential::new(b"sk-test-fixture"), &aad)
      .unwrap();

    sqlx::query("INSERT INTO workspaces(id, enable_doc_embedding) VALUES($1, true)")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    let owner_id = Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO users(id,email,name) VALUES($1,$2,'Embedding Test')")
      .bind(&owner_id)
      .bind(format!("{owner_id}@example.com"))
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("INSERT INTO workspace_members(id,workspace_id,user_id,role,state) VALUES($1,$2,$3,'owner','active')")
      .bind(Uuid::new_v4().to_string())
      .bind(&workspace_id)
      .bind(&owner_id)
      .execute(&pool)
      .await
      .unwrap();
    let mut claims = crate::license_v2::tests::sample_pro_v2_claims(&workspace_id);
    claims.license_id = Uuid::new_v4().to_string();
    claims.issued_at = (chrono::Utc::now() - chrono::Duration::days(1)).to_rfc3339();
    claims.not_before.clone_from(&claims.issued_at);
    claims.expires_at = None;
    claims.recurring = Some("lifetime".into());
    let signed_payload = crate::license_v2::tests::sign_v2(claims.clone());
    sqlx::query(
      "INSERT INTO entitlements(id,target_type,target_id,source,subject_id,plan,status,quantity,signed_payload) \
       VALUES($1,'workspace',$2,'selfhost_license',$3,'selfhost_team','active',$4,$5)",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(&workspace_id)
    .bind(&claims.license_id)
    .bind(claims.limits.seat_limit)
    .bind(signed_payload)
    .execute(&pool)
    .await
    .unwrap();
    let root = affine_doc_loader::add_doc_to_root_doc(Vec::new(), "doc-oversized", None).unwrap();
    sqlx::query("INSERT INTO snapshots(workspace_id, guid, blob, updated_at) VALUES($1, $1, $2, now())")
      .bind(&workspace_id)
      .bind(root)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query(
      "INSERT INTO ai_workspace_byok_configs(id, workspace_id, provider, name, encrypted_api_key, definition, \
       enabled, sort_order, updated_at) VALUES($1, $2, 'openai', 'test-openai', $3, $4, true, 0, now())",
    )
    .bind(&profile_id)
    .bind(&workspace_id)
    .bind(&encrypted)
    .bind(serde_json::to_value(&definition).unwrap())
    .execute(&pool)
    .await
    .unwrap();

    let config = BackendRuntimeConfig {
      database_url: database_url.clone(),
      auth: Default::default(),
      invite_quota: Default::default(),
      private_key: Arc::new(Zeroizing::new(root_key.to_string())),
      deployment: Deployment::SelfHosted,
      copilot: CopilotRuntimeConfig {
        enabled: true,
        byok: CopilotByokRuntimeConfig {
          enabled: true,
          allowed_providers: vec!["openai".into()],
          allow_custom_endpoint: true,
          allow_private_endpoint: true,
          keyring: Some(format!(
            "byokring:v2:active=k2;k2={}",
            URL_SAFE_NO_PAD.encode([2_u8; 32])
          )),
        },
        providers: Default::default(),
        managed_routes: vec![],
      },
      search: Default::default(),
      redis: Default::default(),
      payment: Default::default(),
    };
    let provider = BackgroundEmbeddingProvider::new(
      pool.clone(),
      Arc::new(RwLock::new(Arc::new(config))),
      Arc::new(Default::default()),
    );
    let target = provider.target(&workspace_id).await.unwrap();
    let storage = Arc::new(ObjectStorageService::from_config_json("{}").unwrap());
    let service = EmbeddingService::new(pool.clone(), storage, provider);
    let state = service
      .sync_workspace(
        &workspace_id,
        true,
        Some(EmbeddingTarget {
          fingerprint: target.fingerprint,
          route_source: target.route_source.to_string(),
          provider: target.provider,
          model_id: target.model_id,
          endpoint_fingerprint: target.endpoint_fingerprint,
        }),
      )
      .await
      .unwrap();
    let index_id = state.active_index_id.unwrap();

    let insert_doc = |doc_id: &'static str, projection: DocumentEmbeddingProjectionInput, priority: i32| {
      let pool = pool.clone();
      let workspace_id = workspace_id.clone();
      async move {
        let source_id = Uuid::new_v4();
        sqlx::query(
          "INSERT INTO embedding_sources(id, workspace_id, source_kind, source_key, content_revision, \
           descriptor_revision, recipe_revision, document_projection) VALUES($1, $2, 'document', $3, '1000', 'h', \
           'document-projection-v1', $4)",
        )
        .bind(source_id)
        .bind(&workspace_id)
        .bind(doc_id)
        .bind(serde_json::to_value(&projection).unwrap())
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
          "INSERT INTO embedding_projections(source_id, index_id, status, priority) VALUES($1, $2, 'pending', $3)",
        )
        .bind(source_id)
        .bind(index_id)
        .bind(priority)
        .execute(&pool)
        .await
        .unwrap();
        source_id
      }
    };

    // 1. Oversized block (> 10,000 tokens) splits into <= 7168-token chunks and
    //    succeeds with 0 HTTP 400 errors.
    let oversized_text = (0..2100)
      .map(|i| format!("embedding token overflow marker-{i:04} sentence "))
      .collect::<String>();
    assert!(
      tiktoken_rs::cl100k_base_singleton()
        .encode_ordinary(&oversized_text)
        .len()
        > 10_000
    );
    let oversized_id = insert_doc(
      "doc-oversized",
      DocumentEmbeddingProjectionInput {
        doc_id: "doc-oversized".into(),
        revision: "1000".into(),
        source_hash: "h".into(),
        skip_reason: None,
        units: vec![DocumentEmbeddingUnitInput {
          unit_id: "u-oversized".into(),
          visibility: "page".into(),
          text: oversized_text,
          block_id: Some("b-oversized".into()),
          element_id: None,
          frame_id: None,
        }],
      },
      2_000_000,
    )
    .await;

    let mut next_gc = Instant::now() + Duration::from_secs(3600);
    // Tick 1: health probe opens index. Tick 2: oversized doc splits and
    // commits ready.
    for _ in 0..2 {
      let (mut probe, mut claim) = (None, None);
      process_next(&service, "test-worker", &mut next_gc, &mut probe, &mut claim)
        .await
        .unwrap();
    }
    let oversized_state: (String, i32, Option<String>) = sqlx::query_as(
      "SELECT status, attempt_count, last_error_code FROM embedding_projections WHERE source_id=$1 AND index_id=$2",
    )
    .bind(oversized_id)
    .bind(index_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(oversized_state, ("ready".into(), 0, None));
    assert_eq!(server.bad_calls.load(Ordering::SeqCst), 0);
    let chunk_count: i64 = sqlx::query_scalar(
      "SELECT count(*) FROM embedding_chunks WHERE source_id=$1 AND index_id=$2 AND unit_id='u-oversized'",
    )
    .bind(oversized_id)
    .bind(index_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(chunk_count >= 2, "oversized block must split into multiple chunks");

    // 2. Terminal HTTP 400 (e.g. smaller custom model limit) fails projection
    //    immediately without tripping index or retrying.
    server.max_input_tokens.store(50, Ordering::SeqCst);
    let rejected_id = insert_doc(
      "doc-rejected",
      DocumentEmbeddingProjectionInput {
        doc_id: "doc-rejected".into(),
        revision: "1000".into(),
        source_hash: "h".into(),
        skip_reason: None,
        units: vec![DocumentEmbeddingUnitInput {
          unit_id: "u-rejected".into(),
          visibility: "page".into(),
          text: "model context limit exceeded word ".repeat(100),
          block_id: Some("b-rejected".into()),
          element_id: None,
          frame_id: None,
        }],
      },
      1_900_000,
    )
    .await;
    let bad_before = server.bad_calls.load(Ordering::SeqCst);
    let (mut probe, mut claim) = (None, None);
    process_next(&service, "test-worker", &mut next_gc, &mut probe, &mut claim)
      .await
      .unwrap();
    let rejected_state: (String, i32, Option<String>, Option<String>) = sqlx::query_as(
      "SELECT status, attempt_count, last_error_code, last_error_detail FROM embedding_projections WHERE source_id=$1 \
       AND index_id=$2",
    )
    .bind(rejected_id)
    .bind(index_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(rejected_state.0, "failed");
    assert_eq!(rejected_state.1, 1);
    assert_eq!(rejected_state.2.as_deref(), Some("provider_invalid_input"));
    assert_eq!(rejected_state.3.as_deref(), Some("upstream returned status 400"));
    let index_health: String = sqlx::query_scalar("SELECT health_status FROM embedding_indexes WHERE id=$1")
      .bind(index_id)
      .fetch_one(&pool)
      .await
      .unwrap();
    assert_eq!(index_health, "ready", "400 input error must not mark index unhealthy");
    assert_eq!(server.bad_calls.load(Ordering::SeqCst), bad_before + 1);
    assert!(
      super::super::claim_projection(&pool, "no-retry-check")
        .await
        .unwrap()
        .is_none()
    );

    // 3. Repeated HTTP 500 on a poison-pill doc with healthy probe caps at 10
    //    attempts instead of looping forever.
    server.max_input_tokens.store(8192, Ordering::SeqCst);
    server.forced_status.store(500, Ordering::SeqCst);
    let poison_id = insert_doc(
      "doc-poison-500",
      DocumentEmbeddingProjectionInput {
        doc_id: "doc-poison-500".into(),
        revision: "1000".into(),
        source_hash: "h".into(),
        skip_reason: None,
        units: vec![DocumentEmbeddingUnitInput {
          unit_id: "u-500".into(),
          visibility: "page".into(),
          text: "poison pill content".into(),
          block_id: None,
          element_id: None,
          frame_id: None,
        }],
      },
      1_800_000,
    )
    .await;
    for _ in 0..10 {
      sqlx::query("UPDATE embedding_indexes SET next_probe_at = now() - interval '1 second' WHERE id = $1")
        .bind(index_id)
        .execute(&pool)
        .await
        .unwrap();
      let (mut probe, mut claim) = (None, None);
      process_next(&service, "test-worker", &mut next_gc, &mut probe, &mut claim)
        .await
        .unwrap();
      let (mut probe, mut claim) = (None, None);
      process_next(&service, "test-worker", &mut next_gc, &mut probe, &mut claim)
        .await
        .unwrap();
    }
    let poison_state: (String, i32, Option<String>) = sqlx::query_as(
      "SELECT status, attempt_count, last_error_code FROM embedding_projections WHERE source_id=$1 AND index_id=$2",
    )
    .bind(poison_id)
    .bind(index_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(poison_state, ("failed".into(), 10, Some("provider_unavailable".into())));

    // 4. HTTP 401 and 429 preserve attempt_count=0 and put the index into
    //    retry_wait with the right error code.
    let retryable_id = insert_doc(
      "doc-rate-limited",
      DocumentEmbeddingProjectionInput {
        doc_id: "doc-rate-limited".into(),
        revision: "1000".into(),
        source_hash: "h".into(),
        skip_reason: None,
        units: vec![DocumentEmbeddingUnitInput {
          unit_id: "u-rl".into(),
          visibility: "page".into(),
          text: "retryable content".into(),
          block_id: None,
          element_id: None,
          frame_id: None,
        }],
      },
      1_700_000,
    )
    .await;
    for (status_code, expected_code) in [(401u16, "provider_unauthorized"), (429u16, "provider_rate_limited")] {
      sqlx::query("UPDATE embedding_indexes SET health_status='ready', next_probe_at=NULL WHERE id=$1")
        .bind(index_id)
        .execute(&pool)
        .await
        .unwrap();
      server.forced_status.store(status_code, Ordering::SeqCst);
      let (mut probe, mut claim) = (None, None);
      process_next(&service, "test-worker", &mut next_gc, &mut probe, &mut claim)
        .await
        .unwrap();
      let row: (String, i32, Option<String>, String, Option<String>) = sqlx::query_as(
        "SELECT projection.status, projection.attempt_count, projection.last_error_code, index.health_status, \
         index.last_error_code FROM embedding_projections projection JOIN embedding_indexes index ON \
         index.id=projection.index_id WHERE projection.source_id=$1 AND projection.index_id=$2",
      )
      .bind(retryable_id)
      .bind(index_id)
      .fetch_one(&pool)
      .await
      .unwrap();
      assert_eq!(
        row,
        (
          "pending".into(),
          0,
          Some(expected_code.into()),
          "retry_wait".into(),
          Some(expected_code.into())
        )
      );
    }
    server.forced_status.store(0, Ordering::SeqCst);
    sqlx::query("UPDATE embedding_indexes SET health_status='ready', next_probe_at=NULL WHERE id=$1")
      .bind(index_id)
      .execute(&pool)
      .await
      .unwrap();

    // 5. Ignored docs are skipped by claim_projection, workspace_candidates,
    //    read_source_content, document_readiness, and workspace_progress.
    sqlx::query("INSERT INTO ai_workspace_ignored_docs(workspace_id, doc_id) VALUES($1, 'doc-rate-limited')")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    assert!(
      super::super::claim_projection(&pool, "ignored-check")
        .await
        .unwrap()
        .is_none()
    );
    let readiness = super::super::source::document_readiness(
      &pool,
      &workspace_id,
      &[DocumentEmbeddingProjectionInput {
        doc_id: "doc-rate-limited".into(),
        revision: "1000".into(),
        source_hash: "h".into(),
        skip_reason: None,
        units: vec![],
      }],
    )
    .await
    .unwrap();
    assert_eq!(readiness, (0, 1));

    // Verify doc-oversized is visible to match_candidates and
    // read_source_content before ignoring, and that read_source_content
    // reconstructs split chunks without overlap duplication.
    let workspace_matches_before = service
      .match_candidates(&MatchEmbeddingCandidatesInput {
        request_id: None,
        workspace_id: workspace_id.clone(),
        query: "overflow".into(),
        source_kind: "document".into(),
        retrieval: RuntimeRetrievalScope {
          mode: "workspace".into(),
          required_doc_ids: vec![],
          required_artifact_ids: vec![],
          preferred_source_ids: vec![],
        },
        limit: Some(5),
      })
      .await
      .unwrap();
    assert!(
      workspace_matches_before
        .iter()
        .any(|candidate| candidate.source_key == "doc-oversized"),
      "doc-oversized must be visible before ignoring"
    );
    let mut full_content = String::new();
    let mut cursor = None;
    loop {
      let page = service
        .read_source_content(&ReadEmbeddingSourceContentInput {
          workspace_id: workspace_id.clone(),
          source_kind: "document".into(),
          source_key: "doc-oversized".into(),
          retrieval: RuntimeRetrievalScope {
            mode: "workspace".into(),
            required_doc_ids: vec![],
            required_artifact_ids: vec![],
            preferred_source_ids: vec![],
          },
          max_chars: Some(100_000),
          cursor,
        })
        .await
        .unwrap();
      if !full_content.is_empty() && !page.content.is_empty() {
        full_content.push('\n');
      }
      full_content.push_str(&page.content);
      if !page.truncated {
        break;
      }
      cursor = page.next_cursor;
      assert!(cursor.is_some());
    }
    for i in 0..2100 {
      let marker = format!("marker-{i:04}");
      assert_eq!(
        full_content.matches(&marker).count(),
        1,
        "read_source_content must return {marker} exactly once without overlap"
      );
    }

    // Now ignore doc-oversized and verify both workspace_candidates and
    // read_source_content filter it out.
    sqlx::query("INSERT INTO ai_workspace_ignored_docs(workspace_id, doc_id) VALUES($1, 'doc-oversized')")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    let workspace_matches = service
      .match_candidates(&MatchEmbeddingCandidatesInput {
        request_id: None,
        workspace_id: workspace_id.clone(),
        query: "overflow".into(),
        source_kind: "document".into(),
        retrieval: RuntimeRetrievalScope {
          mode: "workspace".into(),
          required_doc_ids: vec![],
          required_artifact_ids: vec![],
          preferred_source_ids: vec![],
        },
        limit: Some(5),
      })
      .await
      .unwrap();
    assert!(workspace_matches.is_empty());
    let read_ignored = service
      .read_source_content(&ReadEmbeddingSourceContentInput {
        workspace_id: workspace_id.clone(),
        source_kind: "document".into(),
        source_key: "doc-oversized".into(),
        retrieval: RuntimeRetrievalScope {
          mode: "workspace".into(),
          required_doc_ids: vec![],
          required_artifact_ids: vec![],
          preferred_source_ids: vec![],
        },
        max_chars: None,
        cursor: None,
      })
      .await;
    match read_ignored {
      Err(RuntimeError::InvalidInput(msg)) => assert_eq!(msg, "embedding_source_not_found"),
      Err(other) => panic!("expected embedding_source_not_found for ignored doc, got {other}"),
      Ok(_) => panic!("expected embedding_source_not_found for ignored doc, got Ok"),
    }
    // Un-ignore doc-oversized so it counts as 1 ready doc for progress
    // verification.
    sqlx::query("DELETE FROM ai_workspace_ignored_docs WHERE workspace_id=$1 AND doc_id='doc-oversized'")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();

    // 6. Progress counts (#15979): add legacy_inactive, empty_document, and a
    //    pending doc.
    for (doc_key, skip_reason) in [
      ("doc-legacy-1", "legacy_inactive"),
      ("doc-legacy-2", "legacy_inactive"),
      ("doc-empty-1", "empty_document"),
    ] {
      let sid = Uuid::new_v4();
      let proj = DocumentEmbeddingProjectionInput {
        doc_id: doc_key.into(),
        revision: "1000".into(),
        source_hash: "h".into(),
        skip_reason: Some(skip_reason.into()),
        units: vec![],
      };
      sqlx::query(
        "INSERT INTO embedding_sources(id, workspace_id, source_kind, source_key, content_revision, \
         descriptor_revision, recipe_revision, document_projection) VALUES($1, $2, 'document', $3, '1000', 'h', \
         'document-projection-v1', $4)",
      )
      .bind(sid)
      .bind(&workspace_id)
      .bind(doc_key)
      .bind(serde_json::to_value(&proj).unwrap())
      .execute(&pool)
      .await
      .unwrap();
      sqlx::query(
        "INSERT INTO embedding_projections(source_id, index_id, status, last_error_code) VALUES($1, $2, 'failed', $3)",
      )
      .bind(sid)
      .bind(index_id)
      .bind(skip_reason)
      .execute(&pool)
      .await
      .unwrap();
    }
    // Right now: 1 ready (doc-oversized), 0 pending active, plus 2 failed
    // (rejected + poison), 3 skipped failed, 1 ignored pending -> progress must
    // be (1, 1) = Synced!
    assert_eq!(
      super::super::workspace_progress(&pool, &workspace_id).await.unwrap(),
      (1, 1)
    );

    // Add 1 active pending doc -> progress becomes (2, 1) = Syncing, then (2,
    // 2) = Synced after worker runs.
    let pending_id = insert_doc(
      "doc-active-pending",
      DocumentEmbeddingProjectionInput {
        doc_id: "doc-active-pending".into(),
        revision: "1000".into(),
        source_hash: "h".into(),
        skip_reason: None,
        units: vec![DocumentEmbeddingUnitInput {
          unit_id: "u-active".into(),
          visibility: "page".into(),
          text: "fresh active document".into(),
          block_id: None,
          element_id: None,
          frame_id: None,
        }],
      },
      1_600_000,
    )
    .await;
    assert_eq!(
      super::super::workspace_progress(&pool, &workspace_id).await.unwrap(),
      (2, 1)
    );
    let (mut probe, mut claim) = (None, None);
    process_next(&service, "test-worker", &mut next_gc, &mut probe, &mut claim)
      .await
      .unwrap();
    let pending_status: String =
      sqlx::query_scalar("SELECT status FROM embedding_projections WHERE source_id=$1 AND index_id=$2")
        .bind(pending_id)
        .bind(index_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(pending_status, "ready");
    assert_eq!(
      super::super::workspace_progress(&pool, &workspace_id).await.unwrap(),
      (2, 2)
    );

    // 7. Switching to a new index marks skipped sources directly as failed (not
    //    pending) and disabled workspace reports (0, 0).
    let switched = service
      .sync_workspace(
        &workspace_id,
        true,
        Some(EmbeddingTarget {
          fingerprint: "switched-fingerprint".into(),
          route_source: "byok".into(),
          provider: "openai".into(),
          model_id: "text-embedding-3-large".into(),
          endpoint_fingerprint: "endpoint".into(),
        }),
      )
      .await
      .unwrap();
    let skipped_statuses: Vec<(String, Option<String>)> = sqlx::query_as(
      "SELECT projection.status, projection.last_error_code FROM embedding_projections projection JOIN \
       embedding_sources source ON source.id=projection.source_id WHERE projection.index_id=$1 AND source.source_key \
       IN ('doc-legacy-1','doc-legacy-2','doc-empty-1') ORDER BY source.source_key",
    )
    .bind(switched.active_index_id.unwrap())
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
      skipped_statuses,
      vec![
        ("failed".into(), Some("empty_document".into())),
        ("failed".into(), Some("legacy_inactive".into())),
        ("failed".into(), Some("legacy_inactive".into())),
      ]
    );
    service.sync_workspace(&workspace_id, false, None).await.unwrap();
    assert_eq!(
      super::super::workspace_progress(&pool, &workspace_id).await.unwrap(),
      (0, 0)
    );
    assert!(server.probe_calls.load(Ordering::SeqCst) >= 1);
    assert!(server.ok_calls.load(Ordering::SeqCst) >= 3);

    // Cleanup
    sqlx::query("DELETE FROM embedding_chunks WHERE workspace_id=$1")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("DELETE FROM embedding_sources WHERE workspace_id=$1")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("DELETE FROM embedding_workspace_states WHERE workspace_id=$1")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("DELETE FROM embedding_indexes WHERE workspace_id=$1")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("DELETE FROM snapshots WHERE workspace_id=$1")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("DELETE FROM workspaces WHERE id=$1")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
  }
}
