//! Document renderer REST route (`GET /workspace/{*path}`).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use axum::Router;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use chrono::Utc;
use serde_json::Value;
use server_db::WorkloadTier;
use server_types::DeploymentMode;
use sha2::{Digest as _, Sha256};
use sqlx::Row as _;
use v_htmlescape::escape as esc;
use y_octo::{ReadMap, ReadValue};

use crate::RouterState;
use crate::rest::resolve_request_principal_with_policy;

const STATIC_SUBPATHS: &[&str] = &["all", "home", "search", "collection", "tag", "trash"];
const MARKDOWN_TYPES: &[&str] = &["text/markdown", "application/markdown", "text/x-markdown"];
const MAX_SUMMARY_CHARS: usize = 500;
const MAX_VIEW_DEDUPE_ENTRIES: usize = 16_384;
const MAX_RENDER_DOC_BYTES: usize = 16 * 1024 * 1024;
pub(crate) fn router() -> Router<RouterState> {
  Router::new().route("/workspace/{*path}", get(handle_render_workspace_path))
}
type AssetsManifest = (Vec<String>, Vec<String>, String, String, String);
async fn load_and_render_doc_markdown(
  state: &RouterState,
  ws_id: &str,
  doc_id: &str,
) -> Option<(String, String, String)> {
  let mut tx = state.app.db.begin_tiered(WorkloadTier::InteractiveRead).await.ok()?;
  sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
    .execute(&mut **tx.tx_mut())
    .await
    .ok()?;
  let parts = server_domain::doc_sharing::DocSharingService::load_doc_parts_bounded_in(
    tx.tx_mut(),
    ws_id,
    doc_id,
    MAX_RENDER_DOC_BYTES,
  )
  .await
  .ok()
  .flatten();
  let _ = tx.rollback().await;
  let parts = parts?;
  server_domain::yjs_read::run_with_doc_decode_permit(move || {
    let Ok(Some(merged)) = server_domain::yjs_read::merge_update_parts_bounded(parts, MAX_RENDER_DOC_BYTES) else {
      return Ok(None);
    };
    Ok(render_doc_markdown_from_binary(&merged))
  })
  .await
  .ok()
  .flatten()
}
fn y_str(m: ReadMap<'_>, k: &str) -> String {
  m.get(k)
    .and_then(ReadValue::as_any)
    .and_then(|a| a.as_str())
    .map(str::to_owned)
    .unwrap_or_default()
}
pub fn render_doc_markdown_from_binary(bin: &[u8]) -> Option<(String, String, String)> {
  let doc = server_domain::yjs_read::load_yjs_doc(Arc::<[u8]>::from(bin)).ok()?;
  let blocks = doc.map("blocks")?;
  let (mut title, mut lines, mut visited) = (String::new(), Vec::new(), HashSet::new());
  let mut roots: Vec<String> = blocks
    .iter()
    .filter_map(|(id, v)| {
      v.as_map()
        .filter(|&b| y_str(b, "sys:flavour") == "affine:page")
        .map(|_| id.to_owned())
    })
    .collect();
  roots.sort();
  let mut stack: Vec<(String, usize, usize)> = roots.into_iter().rev().map(|id| (id, 0, 0)).collect();
  while let Some((id, depth, list_depth)) = stack.pop() {
    if depth > 64 || !visited.insert(id.clone()) {
      continue;
    }
    let Some(block) = blocks.get(&id).and_then(ReadValue::as_map) else {
      continue;
    };
    let flavour = y_str(block, "sys:flavour");
    if flavour == "affine:surface" || (flavour == "affine:note" && y_str(block, "prop:displayMode") == "edgeless") {
      continue;
    }
    if flavour == "affine:page" {
      if let Some(ReadValue::Text(t)) = block.get("prop:title") {
        let s = t.to_string();
        if !s.trim().is_empty() {
          title = s.trim().to_owned();
        }
      }
    } else if let Some(ReadValue::Text(t)) = block.get("prop:text") {
      let raw = t.to_string();
      let trimmed = raw.trim();
      if !trimmed.is_empty() {
        let ptype = y_str(block, "prop:type");
        let ind = "  ".repeat(list_depth);
        let line = match (flavour.as_str(), ptype.as_str()) {
          ("affine:paragraph", h @ ("h1" | "h2" | "h3" | "h4" | "h5" | "h6")) => {
            format!("{} {trimmed}", "#".repeat((h.as_bytes()[1] - b'0') as usize))
          }
          ("affine:paragraph", "quote") => format!("> {trimmed}"),
          ("affine:list", "numbered") => format!("{ind}1. {trimmed}"),
          ("affine:list", "todo") => {
            let chk = if block
              .get("prop:checked")
              .and_then(ReadValue::as_any)
              .and_then(|a| a.as_bool())
              == Some(true)
            {
              "x"
            } else {
              " "
            };
            format!("{ind}- [{chk}] {trimmed}")
          }
          ("affine:list", _) => format!("{ind}- {trimmed}"),
          ("affine:code", _) => format!("```\n{trimmed}\n```"),
          _ => trimmed.to_owned(),
        };
        lines.push(line);
      }
    }
    if depth < 64
      && let Some(children) = block.get("sys:children").and_then(ReadValue::as_array)
    {
      let next_ld = list_depth + usize::from(flavour == "affine:list");
      let cids: Vec<String> = children
        .iter()
        .filter_map(|c| c.as_any().and_then(|a| a.as_str()).map(str::to_owned))
        .collect();
      for cid in cids.into_iter().rev() {
        stack.push((cid, depth + 1, next_ld));
      }
    }
  }
  let summary: String = lines
    .iter()
    .take(5)
    .cloned()
    .collect::<Vec<_>>()
    .join(" ")
    .chars()
    .take(MAX_SUMMARY_CHARS)
    .collect();
  let mut md = if title.is_empty() {
    String::new()
  } else {
    format!("# {title}\n\n")
  };
  md.push_str(&lines.join("\n\n"));
  if !md.is_empty() && !md.ends_with('\n') {
    md.push('\n');
  }
  Some((title, summary, md))
}
async fn handle_render_workspace_path(
  State(state): State<RouterState>,
  AxumPath(path): AxumPath<String>,
  uri: Uri,
  headers: HeaderMap,
) -> Response {
  let resolved = match resolve_request_principal_with_policy(&state, &headers, true).await {
    Ok(r) => r,
    Err(err) => return err.into_http_response(),
  };
  let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
  let (ws_opt, sub_opt) = (segs.first().copied(), segs.get(1).copied());
  let is_ws = ws_opt.is_some() && sub_opt.is_some_and(|s| !STATIC_SUBPATHS.contains(&s)) && segs.len() == 2;
  let (is_doc, https) = (is_ws && ws_opt != sub_opt, state.app.config.load().https);
  let resolved_doc_id = if is_doc {
    let (ws_id, raw) = (ws_opt.unwrap_or(""), sub_opt.unwrap_or(""));
    Some(
      state
        .app
        .doc_sharing
        .resolve_storage_doc_id(ws_id, raw)
        .await
        .unwrap_or_else(|_| raw.to_owned()),
    )
  } else {
    None
  };
  let wants_md = headers.get_all(header::ACCEPT).iter().any(|val| {
    val.to_str().is_ok_and(|raw| {
      raw.split(',').any(|p| {
        let mut segs = p.split(';');
        let media = segs.next().unwrap_or("").trim().to_ascii_lowercase();
        if !MARKDOWN_TYPES.contains(&media.as_str()) {
          return false;
        }
        let q_zero = segs.any(|param| {
          param
            .trim()
            .split_once('=')
            .is_some_and(|(k, v)| k.trim().eq_ignore_ascii_case("q") && v.trim().parse::<f32>().ok() == Some(0.0))
        });
        !q_zero
      })
    })
  });
  if let Some(doc_id) = resolved_doc_id.as_deref()
    && wants_md
  {
    let (ws_id, uid) = (
      ws_opt.unwrap_or(""),
      resolved.principal.as_ref().map(|p| p.user().id.as_str()),
    );
    let can_read = state
      .app
      .doc_sharing
      .get_resolved_doc_permissions(ws_id, uid, doc_id)
      .await
      .ok()
      .flatten()
      .is_some_and(|p| p.doc_read);
    let mut resp = if can_read && let Some((_, _, md)) = load_and_render_doc_markdown(&state, ws_id, doc_id).await {
      (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
        md,
      )
        .into_response()
    } else {
      StatusCode::NOT_FOUND.into_response()
    };
    let h = resp.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    h.insert(header::VARY, HeaderValue::from_static("Accept, Cookie, Authorization"));
    resolved.cookie_action.apply_to(h, https);
    return resp;
  }
  let cfg = state.app.config.load();
  let (mut meta, mut indexable): (Option<(String, String, Option<String>)>, bool) = (None, false);
  if is_ws {
    let ws_id = ws_opt.unwrap_or("");
    if let Some(doc_id) = resolved_doc_id.as_deref() {
      let raw_doc_id = sub_opt.unwrap_or("");
      if let Ok(Some(perms)) = state
        .app
        .doc_sharing
        .get_resolved_doc_permissions(ws_id, None, doc_id)
        .await
        && perms.doc_preview
      {
        indexable = perms.doc_read;
        if let Some((title, summary, _)) = load_and_render_doc_markdown(&state, ws_id, doc_id).await {
          meta = Some((title, summary, None));
        }
        if meta.is_some()
          && let Some(analytics) = state.app.extension.doc_analytics_spi()
        {
          static VIEW_CACHE: OnceLock<Mutex<(String, HashSet<[u8; 32]>)>> = OnceLock::new();
          let ip = headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok()?.split(',').next())
            .map_or("unknown", str::trim);
          let ua = headers
            .get(header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
          let ua_trunc: String = ua.chars().take(256).collect();
          let key: [u8; 32] = Sha256::digest(format!("{ws_id}:{doc_id}:{ip}:{ua_trunc}")).into();
          let today = Utc::now().format("%Y-%m-%d").to_string();
          let rec = VIEW_CACHE
            .get_or_init(|| Mutex::new((String::new(), HashSet::new())))
            .lock()
            .map_or(true, |mut g| {
              if g.0 != today || g.1.len() >= MAX_VIEW_DEDUPE_ENTRIES {
                (g.0, g.1) = (today, HashSet::new());
              }
              g.1.insert(key)
            });
          if rec {
            let (w, d) = (ws_id.to_owned(), raw_doc_id.to_owned());
            let visitor_hex = hex::encode(key);
            tokio::spawn(async move {
              analytics.record_doc_view(&w, &d, true, None, Some(&visitor_hex)).await;
            });
          }
        }
      }
    } else if let Ok(mut conn) = state.app.db.acquire_tiered(WorkloadTier::InteractiveRead).await
      && let Ok(Some(row)) = sqlx::query(
        "SELECT w.name, w.avatar_key, COALESCE(wap.sharing_enabled, true) AS sh, \
                COALESCE(wap.visibility, 'private') AS vis, COALESCE(wap.url_preview_enabled, false) AS prev \
         FROM workspaces w LEFT JOIN workspace_access_policies wap ON wap.workspace_id = w.id WHERE w.id = $1",
      )
      .bind(ws_id)
      .fetch_optional(conn.as_conn())
      .await
    {
      let (sh, vis, prev): (bool, String, bool) = (row.get("sh"), row.get("vis"), row.get("prev"));
      if sh && (vis == "public" || prev) {
        indexable = vis == "public";
        let name = row
          .get::<Option<String>, _>("name")
          .unwrap_or_else(|| "AFFiNE Workspace".into());
        let avatar = row
          .get::<Option<String>, _>("avatar_key")
          .filter(|k| !k.is_empty())
          .map(|k| {
            format!(
              "{}/api/workspaces/{ws_id}/blobs/v1/{k}?sourceType=currentDoc&docId={ws_id}",
              cfg.external_url.trim_end_matches('/')
            )
          });
        meta = Some((name, String::new(), avatar));
      }
    }
  }
  let selfhosted = cfg.deployment_mode == DeploymentMode::Selfhosted;
  let (shell, explicit_shell) = crate::rest::static_files::resolve_canary_shell(&uri, &headers, &cfg.channel);
  let mut shell_dir = cfg.static_dir.as_deref().map(PathBuf::from);
  if let Some(dir) = cfg.static_dir.as_deref()
    && cfg.channel == "canary"
  {
    for (cond, sub) in [
      (shell == "legacy", "mobile-legacy"),
      (matches!(shell, "legacy" | "native"), "mobile"),
    ] {
      let candidate = dir.join(sub);
      if cond
        && tokio::fs::metadata(candidate.join("index.html"))
          .await
          .is_ok_and(|m| m.is_file())
      {
        shell_dir = Some(candidate);
        break;
      }
    }
  }
  let mut assets: AssetsManifest = (Vec::new(), Vec::new(), "/".into(), String::new(), String::new());
  let mut native_shell_template: Option<String> = None;
  if let Some(base) = shell_dir.as_deref() {
    type ShellAssetsCache = Mutex<HashMap<(PathBuf, bool), (AssetsManifest, Option<String>)>>;
    static CACHE: OnceLock<ShellAssetsCache> = OnceLock::new();
    let (key, cache) = ((base.to_path_buf(), selfhosted), CACHE.get_or_init(Default::default));
    if let Some((cached_assets, cached_tpl)) = cache.lock().ok().and_then(|g| g.get(&key).cloned()) {
      assets = cached_assets;
      native_shell_template = cached_tpl;
    } else {
      let manifest_path = base.join("assets-manifest.json");
      let has_manifest = tokio::fs::metadata(&manifest_path).await.is_ok_and(|m| m.is_file());
      let mut cacheable = false;
      if !has_manifest {
        if let Ok(tpl) = tokio::fs::read_to_string(base.join("index.html")).await {
          native_shell_template = Some(tpl);
          cacheable = true;
        }
      } else if let Ok(raw) = tokio::fs::read_to_string(&manifest_path).await
        && let Ok(v) = serde_json::from_str::<Value>(&raw)
      {
        let pp_raw = v.get("publicPath").and_then(Value::as_str).unwrap_or("/");
        let pp = if selfhosted || pp_raw.is_empty() { "/" } else { pp_raw }.to_owned();
        let list = |k: &str| {
          v.get(k)
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(|p| format!("{pp}{p}")).collect())
            .unwrap_or_default()
        };
        let gs = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
        assets = (list("css"), list("js"), pp, gs("gitHash"), gs("description"));
        cacheable = true;
      }
      if cacheable && let Ok(mut g) = cache.lock() {
        if g.len() >= 64 {
          g.clear();
        }
        g.insert(key, (assets.clone(), native_shell_template.clone()));
      }
    }
  }
  let title = match meta.as_ref() {
    Some((t, _, _)) if !t.is_empty() => esc(&format!("{t} | AFFiNE")).to_string(),
    _ => "AFFiNE".to_owned(),
  };
  let summary = esc(meta.as_ref().map_or(assets.4.as_str(), |(_, s, _)| s.as_str()));
  let img_raw = meta
    .as_ref()
    .and_then(|(_, _, a)| a.as_deref())
    .unwrap_or("https://affine.pro/og.jpeg");
  let (image, pp, sp, hash) = (
    esc(img_raw),
    esc(&assets.2),
    esc(&cfg.app_config_baseline.server.path),
    esc(&assets.3),
  );
  let (itunes, sh_meta) = if selfhosted {
    ("", r#"<meta name="env:isSelfHosted" content="true" />"#)
  } else {
    (r#"<meta name="apple-itunes-app" content="app-id=6736937980" />"#, "")
  };
  let preconnect = if assets.2.starts_with('/') {
    String::new()
  } else {
    format!(r#"<link rel="preconnect" href="{pp}" />"#)
  };
  let robots = if indexable {
    ""
  } else {
    r#"<meta name="robots" content="noindex, nofollow" />"#
  };
  let html = if let Some(template) = native_shell_template {
    let og_meta = format!(
      r#"{robots}<meta name="twitter:title" content="{title}" /><meta name="twitter:description" content="{summary}" /><meta name="twitter:site" content="@AffineOfficial" /><meta name="twitter:image" content="{image}" /><meta property="og:title" content="{title}" /><meta property="og:description" content="{summary}" /><meta property="og:image" content="{image}" /><meta name="env:renderer" content="ssr" />"#
    );
    inject_ssr_meta_into_shell_html(&template, &title, &og_meta)
  } else {
    let css: String = assets
      .0
      .iter()
      .map(|u| format!(r#"<link rel="stylesheet" href="{}" crossorigin />"#, esc(u)))
      .collect();
    let js: String = assets
      .1
      .iter()
      .map(|u| format!(r#"<script src="{}" crossorigin></script>"#, esc(u)))
      .collect();
    format!(
      r##"<!DOCTYPE html><html><head><meta charset="utf-8" /><meta name="viewport" content="width=device-width, initial-scale=1, maximum-scale=1" /><meta name="mobile-web-app-capable" content="yes" /><meta name="apple-mobile-web-app-capable" content="yes" /><meta name="apple-mobile-web-app-status-bar-style" content="black-translucent" />{itunes}<title>{title}</title><meta name="theme-color" content="#fafafa" />{preconnect}<link rel="manifest" href="/manifest.json" /><link rel="apple-touch-icon" sizes="180x180" href="/apple-touch-icon.png" /><link rel="icon" sizes="192x192" href="/favicon-192.png" /><link rel="shortcut icon" href="/favicon.ico?v=2" /><meta name="emotion-insertion-point" content="" />{robots}<meta name="twitter:title" content="{title}" /><meta name="twitter:description" content="{summary}" /><meta name="twitter:site" content="@AffineOfficial" /><meta name="twitter:image" content="{image}" /><meta property="og:title" content="{title}" /><meta property="og:description" content="{summary}" /><meta property="og:image" content="{image}" /><meta name="env:publicPath" content="{pp}" /><meta name="env:subPath" content="{sp}" /><meta name="env:renderer" content="ssr" />{sh_meta}{css}</head><body><div id="app" data-version="{hash}"></div>{js}</body></html>"##
    )
  };
  let mut resp = (
    StatusCode::OK,
    [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
    html,
  )
    .into_response();
  let h = resp.headers_mut();
  if !indexable {
    h.insert(
      header::HeaderName::from_static("x-robots-tag"),
      HeaderValue::from_static("noindex"),
    );
  }
  if cfg.channel == "canary" {
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::VARY, HeaderValue::from_static("User-Agent, Cookie"));
  }
  if let Some(sh) = explicit_shell {
    crate::rest::static_files::append_shell_cookie(h, sh, https);
  }
  resolved.cookie_action.apply_to(h, https);
  resp
}

fn inject_ssr_meta_into_shell_html(template: &str, title: &str, meta_tags: &str) -> String {
  let lower = template.to_ascii_lowercase();
  let with_title = if let (Some(t_start), Some(t_end_rel)) = (lower.find("<title>"), lower.find("</title>"))
    && t_end_rel > t_start
  {
    let t_end = t_end_rel + "</title>".len();
    format!("{}<title>{title}</title>{}", &template[..t_start], &template[t_end..])
  } else {
    template.to_owned()
  };
  let lower_wt = with_title.to_ascii_lowercase();
  if let Some(head_close) = lower_wt.find("</head>") {
    format!("{}{meta_tags}{}", &with_title[..head_close], &with_title[head_close..])
  } else {
    format!("{meta_tags}{with_title}")
  }
}
