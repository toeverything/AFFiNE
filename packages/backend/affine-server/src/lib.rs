//! Multi-role AFFiNE server binary and reusable library entrypoint.
//!
//! Custom server binaries can depend on this crate and pass their own
//! `Arc<dyn ServerExtension>` into [`build_app_and_serve`] or
//! [`serve_with_extension`].

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use clap::{Parser, ValueEnum};
use rand::RngCore as _;
use serde_json::Value;
use server_blob::{BlobService, LocalFsBlobStorage};
use server_db::phase_a_compat::sessions::PhaseASessionRepository;
use server_db::{DbConfig, DbError, ServerDb};
use server_domain::app_config::{
  AppConfigService, RedisRuntimeConfig, RuntimeAppConfigBaseline, ServerRuntimeConfig, SmtpRuntimeConfig,
};
use server_domain::auth::{AuthConfig, AuthService};
use server_domain::comments::CommentService;
use server_domain::doc_sharing::DocSharingService;
use server_domain::events::{EventBusPublisher, InvalidationPublisher, NoopEventPublisher, RedisEventPublisher};
use server_domain::histories::DocHistoryService;
use server_domain::notifications::NotificationService;
use server_domain::users::UserService;
use server_domain::workspaces::WorkspaceService;
pub use server_http;
use server_http::{AppServices, AppState, RuntimeConfig, build_router};
use server_mail::{
  MailDeliveryOptions, MailWorkerError, SmtpConfig, SmtpMailer, process_ready_mail_deliveries,
  process_ready_mail_deliveries_with_options,
};
use server_search::{SearchConfig, SearchError, SearchRuntime};
use server_spi::ServerExtension;
use server_sync::auth::{SESSION_COOKIE_NAME, SyncSessionAuthenticator, SyncUser, USER_ID_COOKIE_NAME, parse_cookies};
use server_sync::{SyncConfig, SyncServer};
use server_types::{DeploymentMode, DomainError, ServerRole};
use server_worker::{
  CancellationToken, RedisMutex, WorkerError, WorkerSupervisor, parse_redis_db_index, session_redis_url,
};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

mod legacy_indexer_config;

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum RoleArg {
  Front,
  Graphql,
  Worker,
  Allinone,
}

impl From<RoleArg> for ServerRole {
  fn from(value: RoleArg) -> Self {
    match value {
      RoleArg::Front => ServerRole::Front,
      RoleArg::Graphql => ServerRole::Graphql,
      RoleArg::Worker => ServerRole::Worker,
      RoleArg::Allinone => ServerRole::Allinone,
    }
  }
}

#[derive(Clone, Debug, Eq, PartialEq, clap::Subcommand)]
pub enum ServerCommand {
  /// Run database schema and native component migrations under the advisory
  /// lock, then exit.
  Migrate,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum DeploymentModeArg {
  Selfhosted,
  Cloud,
}

impl From<DeploymentModeArg> for DeploymentMode {
  fn from(value: DeploymentModeArg) -> Self {
    match value {
      DeploymentModeArg::Selfhosted => DeploymentMode::Selfhosted,
      DeploymentModeArg::Cloud => DeploymentMode::Cloud,
    }
  }
}

#[derive(Clone, Parser)]
#[command(name = "affine-server", about = "AFFiNE native server")]
pub struct ServerCli {
  #[command(subcommand)]
  pub command: Option<ServerCommand>,

  #[arg(long, value_enum, env = "AFFINE_SERVER_ROLE")]
  pub role: Option<RoleArg>,

  #[arg(long, env = "AFFINE_SERVER_HOST")]
  pub host: Option<String>,

  #[arg(
    long,
    env = "AFFINE_SERVER_HTTPS",
    num_args = 0..=1,
    default_missing_value = "true",
    require_equals = true,
    action = clap::ArgAction::Set
  )]
  pub https: Option<bool>,

  #[arg(long, env = "LISTEN_ADDR")]
  pub listen_addr: Option<String>,

  #[arg(long, env = "AFFINE_SERVER_PORT", default_value_t = 3010)]
  pub port: u16,

  #[arg(long, env = "AFFINE_SERVER_EXTERNAL_URL")]
  pub external_url: Option<String>,

  #[arg(
    long,
    global = true,
    env = "DATABASE_URL",
    default_value = "",
    hide_default_value = true,
    hide_env_values = true
  )]
  pub database_url: String,

  #[arg(long, env = "REDIS_URL", hide_env_values = true)]
  pub redis_url: Option<String>,

  #[arg(long, env = "REDIS_SERVER_HOST")]
  pub redis_server_host: Option<String>,

  #[arg(long, env = "REDIS_SERVER_PORT")]
  pub redis_server_port: Option<u16>,

  #[arg(long, env = "REDIS_SERVER_DATABASE")]
  pub redis_server_database: Option<u8>,

  #[arg(long, env = "REDIS_SERVER_USERNAME")]
  pub redis_server_username: Option<String>,

  #[arg(long, env = "REDIS_SERVER_PASSWORD", hide_env_values = true)]
  pub redis_server_password: Option<String>,

  #[arg(long, env = "AFFINE_PRIVATE_KEY", hide_env_values = true)]
  pub private_key: Option<String>,

  #[arg(long, env = "MAILER_HOST")]
  pub mailer_host: Option<String>,

  #[arg(long, env = "MAILER_PORT")]
  pub mailer_port: Option<u16>,

  #[arg(long, env = "MAILER_SERVERNAME")]
  pub mailer_servername: Option<String>,

  #[arg(long, env = "MAILER_SENDER")]
  pub mailer_sender: Option<String>,

  #[arg(long, env = "MAILER_USER")]
  pub mailer_user: Option<String>,

  #[arg(long, env = "MAILER_PASSWORD", hide_env_values = true)]
  pub mailer_password: Option<String>,

  #[arg(long, env = "MAILER_IGNORE_TLS", default_value_t = false)]
  pub mailer_ignore_tls: bool,

  #[arg(
    long,
    global = true,
    value_enum,
    env = "AFFINE_DEPLOYMENT_MODE",
    default_value_t = DeploymentModeArg::Selfhosted
  )]
  pub deployment_mode: DeploymentModeArg,

  #[arg(long, global = true, env = "AFFINE_CHANNEL")]
  pub channel: Option<String>,

  #[arg(long, global = true, env = "AFFINE_SERVER_VERSION", default_value = DEFAULT_SERVER_VERSION)]
  pub server_version: String,

  #[arg(long, global = true, env = "AFFINE_DB_MAX_CONNECTIONS", default_value_t = 20)]
  pub db_max_connections: u32,

  #[arg(long, global = true, env = "AFFINE_DB_STATEMENT_TIMEOUT_MS", default_value_t = 5_000)]
  pub db_statement_timeout_ms: u64,

  #[arg(long, env = "AFFINE_GRAPHQL_PLAYGROUND", default_value_t = false)]
  pub graphql_playground: bool,

  #[arg(long, env = "AFFINE_REDIS_KEY_PREFIX", default_value = "")]
  pub redis_key_prefix: String,

  #[arg(long, env = "AFFINE_SKIP_SCHEMA_CHECK", default_value_t = false)]
  pub skip_schema_check: bool,

  #[arg(
    long,
    env = "AFFINE_INDEXER_ENABLED",
    num_args = 0..=1,
    default_missing_value = "true",
    require_equals = true,
    action = clap::ArgAction::Set
  )]
  pub search_enabled: Option<bool>,

  #[arg(long, env = "AFFINE_INDEXER_PROVIDER")]
  pub search_provider: Option<String>,

  #[arg(long, env = "AFFINE_INDEXER_ENDPOINT")]
  pub search_endpoint: Option<String>,

  #[arg(long, env = "AFFINE_INDEXER_API_KEY", hide_env_values = true)]
  pub search_api_key: Option<String>,

  #[arg(long, env = "AFFINE_INDEXER_USERNAME")]
  pub search_username: Option<String>,

  #[arg(long, env = "AFFINE_INDEXER_PASSWORD", hide_env_values = true)]
  pub search_password: Option<String>,
  #[arg(long, global = true, env = "AFFINE_CONFIG_PATH")]
  pub config_path: Option<PathBuf>,

  #[arg(long, env = "AFFINE_STATIC_DIR")]
  pub static_dir: Option<PathBuf>,

  #[arg(long, env = "OTEL_EXPORTER_PROMETHEUS_PORT")]
  pub metrics_port: Option<u16>,
}

impl Default for ServerCli {
  fn default() -> Self {
    Self {
      command: None,
      role: None,
      host: None,
      https: None,
      listen_addr: None,
      port: 3010,
      external_url: None,
      database_url: String::new(),
      redis_url: None,
      redis_server_host: None,
      redis_server_port: None,
      redis_server_database: None,
      redis_server_username: None,
      redis_server_password: None,
      private_key: None,
      mailer_host: None,
      mailer_port: None,
      mailer_servername: None,
      mailer_sender: None,
      mailer_user: None,
      mailer_password: None,
      mailer_ignore_tls: false,
      deployment_mode: DeploymentModeArg::Selfhosted,
      channel: None,
      server_version: DEFAULT_SERVER_VERSION.to_owned(),
      db_max_connections: 20,
      db_statement_timeout_ms: 5_000,
      graphql_playground: false,
      redis_key_prefix: String::new(),
      skip_schema_check: false,
      search_enabled: None,
      search_provider: None,
      search_endpoint: None,
      search_api_key: None,
      search_username: None,
      search_password: None,
      config_path: None,
      static_dir: None,
      metrics_port: None,
    }
  }
}

#[derive(Debug, thiserror::Error)]
pub enum ServerError {
  #[error("invalid server configuration: {0}")]
  InvalidConfig(String),
  #[error("database error: {0}")]
  Db(#[from] DbError),
  #[error("domain error: {0}")]
  Domain(#[from] DomainError),
  #[error("worker/redis error: {0}")]
  Worker(#[from] WorkerError),
  #[error("mail worker error: {0}")]
  MailWorker(#[from] MailWorkerError),
  #[error("search error: {0}")]
  Search(#[from] SearchError),
  #[error("redis error: {0}")]
  Redis(#[from] redis::RedisError),
  #[error("io error: {0}")]
  Io(#[from] std::io::Error),
}

impl std::fmt::Debug for ServerCli {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("ServerCli")
      .field("role", &self.role)
      .field("host", &self.host)
      .field("https", &self.https)
      .field("listen_addr", &self.listen_addr)
      .field("port", &self.port)
      .field("external_url", &self.external_url)
      .field("database_url", &"[REDACTED]")
      .field("redis_url", &self.redis_url.as_ref().map(|_| "[REDACTED]"))
      .field("redis_server_host", &self.redis_server_host)
      .field("redis_server_port", &self.redis_server_port)
      .field(
        "redis_server_password",
        &self.redis_server_password.as_ref().map(|_| "[REDACTED]"),
      )
      .field("private_key", &self.private_key.as_ref().map(|_| "[REDACTED]"))
      .field("mailer_host", &self.mailer_host)
      .field("mailer_port", &self.mailer_port)
      .field("mailer_password", &self.mailer_password.as_ref().map(|_| "[REDACTED]"))
      .field("deployment_mode", &self.deployment_mode)
      .field("channel", &self.channel)
      .field("server_version", &self.server_version)
      .field("db_max_connections", &self.db_max_connections)
      .field("db_statement_timeout_ms", &self.db_statement_timeout_ms)
      .field("graphql_playground", &self.graphql_playground)
      .field("redis_key_prefix", &self.redis_key_prefix)
      .field("skip_schema_check", &self.skip_schema_check)
      .field("search_enabled", &self.search_enabled)
      .field("search_provider", &self.search_provider)
      .field("search_endpoint", &self.search_endpoint)
      .field(
        "search_api_key",
        &if self.search_api_key.as_deref().is_none_or(str::is_empty) {
          ""
        } else {
          "[REDACTED]"
        },
      )
      .field("search_username", &self.search_username)
      .field(
        "search_password",
        &if self.search_password.as_deref().is_none_or(str::is_empty) {
          ""
        } else {
          "[REDACTED]"
        },
      )
      .finish()
  }
}

#[derive(Default, serde::Deserialize)]
struct AffineConfigFile {
  #[serde(default)]
  server: Option<AffineConfigFileServer>,
  #[serde(default)]
  deployment: Option<AffineConfigFileDeployment>,
  #[serde(default)]
  auth: Option<serde_json::Value>,
  #[serde(default)]
  oauth: Option<serde_json::Value>,
}

#[derive(Debug, Default, serde::Deserialize)]
struct AffineConfigFileServer {
  #[serde(default)]
  name: Option<String>,
  #[serde(default)]
  hosts: Option<Vec<String>>,
}

#[derive(Debug, Default, serde::Deserialize)]
struct AffineConfigFileDeployment {
  #[serde(rename = "type", default)]
  deployment_type: Option<String>,
}

fn insert_dotted_path(target: &mut serde_json::Map<String, serde_json::Value>, path: &str, val: serde_json::Value) {
  if let Some((head, tail)) = path.split_once('.') {
    let entry = target
      .entry(head.to_owned())
      .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    if !entry.is_object() {
      *entry = serde_json::Value::Object(serde_json::Map::new());
    }
    if let Some(map) = entry.as_object_mut() {
      insert_dotted_path(map, tail, val);
    }
  } else {
    target.insert(path.to_owned(), val);
  }
}

pub fn expand_module_config_paths(mut value: serde_json::Value) -> serde_json::Value {
  if let Some(root) = value.as_object_mut() {
    for module in root.values_mut().filter_map(serde_json::Value::as_object_mut) {
      let entries = std::mem::take(module);
      for (path, val) in entries {
        insert_dotted_path(module, &path, val);
      }
    }
  }
  value
}

/// Config file contents: the typed view, the expanded JSON, and the nested
/// `copilot.storage` object of the raw file.
type HomeConfigFile = (AffineConfigFile, serde_json::Value, Option<serde_json::Value>);

fn load_home_config_file(override_path: Option<&std::path::Path>) -> Result<HomeConfigFile, ServerError> {
  let explicit = override_path.map(PathBuf::from).or_else(|| {
    std::env::var_os("AFFINE_CONFIG_PATH")
      .filter(|v| !v.is_empty())
      .map(PathBuf::from)
  });
  let (path, is_explicit) = match explicit {
    Some(p) => (p, true),
    None => match std::env::var_os("HOME") {
      Some(home) => (PathBuf::from(home).join(".affine/config/config.json"), false),
      None => return Ok((AffineConfigFile::default(), serde_json::Value::Null, None)),
    },
  };
  let raw = match std::fs::read_to_string(&path) {
    Ok(raw) => raw,
    Err(err) if !is_explicit && err.kind() == std::io::ErrorKind::NotFound => {
      return Ok((AffineConfigFile::default(), serde_json::Value::Null, None));
    }
    Err(err) => {
      return Err(ServerError::InvalidConfig(format!(
        "failed to read config file {}: {err}",
        path.display()
      )));
    }
  };
  let raw_val = serde_json::from_str::<serde_json::Value>(&raw)
    .map_err(|err| ServerError::InvalidConfig(format!("failed to parse config file {}: {err}", path.display())))?;
  if !raw_val.is_object() {
    return Err(ServerError::InvalidConfig(format!(
      "invalid config file {}: expected JSON object",
      path.display()
    )));
  }
  let invalid_module = |module: &str| {
    ServerError::InvalidConfig(format!(
      "invalid config file {}: {module} must be a JSON object",
      path.display()
    ))
  };
  if raw_val.get("storages").is_some_and(|v| !v.is_null() && !v.is_object()) {
    return Err(invalid_module("storages"));
  }
  let copilot_storage = match raw_val.get("copilot") {
    None | Some(serde_json::Value::Null) => None,
    Some(serde_json::Value::Object(copilot)) => match copilot.get("storage") {
      None | Some(serde_json::Value::Null) => None,
      Some(storage) => {
        let invalid =
          |e: server_types::DomainError| ServerError::InvalidConfig(format!("invalid copilot storage config: {e}"));
        server_domain::app_config::validate_storage_object_config("copilot.storage", storage).map_err(invalid)?;
        server_blob::StorageBackendSpec::from_app_config_json_scoped(storage, "copilot", "copilot")
          .map_err(invalid)?
          .ok_or_else(|| ServerError::InvalidConfig("invalid copilot storage config: missing provider".to_owned()))?;
        Some(storage.clone())
      }
    },
    Some(_) => return Err(invalid_module("copilot")),
  };
  let val = expand_module_config_paths(raw_val);
  Ok((
    serde_json::from_value(val.clone()).unwrap_or_default(),
    val,
    copilot_storage,
  ))
}

/// Merges the config file `deployment.type` over `--deployment-mode`.
/// Recognizes `"cloud"` and `"affine"` as [`DeploymentMode::Cloud`], and
/// `"selfhosted"` as [`DeploymentMode::Selfhosted`]; rejects unknown values.
fn merge_deployment_mode(
  file_cfg: &AffineConfigFile,
  cli_mode: DeploymentModeArg,
) -> Result<DeploymentMode, ServerError> {
  match file_cfg
    .deployment
    .as_ref()
    .and_then(|d| d.deployment_type.as_deref())
    .map(str::trim)
    .filter(|s| !s.is_empty())
  {
    None => Ok(cli_mode.into()),
    Some(raw) => match raw.to_ascii_lowercase().as_str() {
      "cloud" | "affine" => Ok(DeploymentMode::Cloud),
      "selfhosted" => Ok(DeploymentMode::Selfhosted),
      other => Err(ServerError::InvalidConfig(format!(
        "invalid deployment.type `{other}`: expected one of cloud, affine, selfhosted"
      ))),
    },
  }
}

/// Reads an existing self-hosted `private.key` file verbatim (preserving raw
/// UTF-8 bytes for SHA-256 key derivation parity with Node `v0.27.5` `prelude.ts`).
///
/// When an explicit `--config-path` / `AFFINE_CONFIG_PATH` is set, only
/// `<config_path_parent>/private.key` is probed (never falling back to
/// `$HOME/.affine/config/private.key`). Otherwise `$HOME/.affine/config/private.key`
/// is probed.
fn load_home_private_key_file(override_config_path: Option<&std::path::Path>) -> Result<Option<String>, ServerError> {
  let explicit_cfg = override_config_path.map(PathBuf::from).or_else(|| {
    std::env::var_os("AFFINE_CONFIG_PATH")
      .filter(|v| !v.is_empty())
      .map(PathBuf::from)
  });
  let path = match explicit_cfg {
    Some(cfg_path) => match cfg_path.parent() {
      Some(parent) => parent.join("private.key"),
      None => return Ok(None),
    },
    None => match std::env::var_os("HOME") {
      Some(home) => PathBuf::from(home).join(".affine/config/private.key"),
      None => return Ok(None),
    },
  };
  match std::fs::read_to_string(&path) {
    Ok(raw) if !raw.trim().is_empty() => Ok(Some(raw)),
    Ok(_) => Ok(None),
    Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
    Err(err) => Err(ServerError::InvalidConfig(format!(
      "failed to read private key file {}: {err}",
      path.display()
    ))),
  }
}

fn nonblank_config_str(value: &Value) -> Option<&str> {
  value.as_str().filter(|s| !s.trim().is_empty())
}

async fn load_server_config(pool: &sqlx::PgPool) -> Result<Value, ServerError> {
  let rows: Vec<(String, Value)> = sqlx::query_as(
    "SELECT id, value FROM public.app_configs WHERE id = 'server' OR id LIKE 'server.%' ORDER BY id ASC",
  )
  .fetch_all(pool)
  .await
  .map_err(|e| ServerError::InvalidConfig(format!("load server app config: {e}")))?;
  let mut config = serde_json::Map::new();
  for (id, value) in rows {
    insert_dotted_path(&mut config, &id, value);
  }
  Ok(config.remove("server").unwrap_or(Value::Null))
}

async fn app_configs_exists(pool: &sqlx::PgPool) -> Result<bool, ServerError> {
  sqlx::query_scalar("SELECT to_regclass('public.app_configs') IS NOT NULL")
    .fetch_one(pool)
    .await
    .map_err(|e| ServerError::InvalidConfig(format!("check app_configs existence: {e}")))
}

/// Resolve the server key from startup sources. Self-hosted servers reuse or
/// initialize the database key. Cloud servers use only the two explicit inputs.
pub async fn resolve_startup_private_key(
  deployment_mode: DeploymentMode,
  pool: &sqlx::PgPool,
  file_private_key: Option<&str>,
  env_private_key: Option<&str>,
  config_path: Option<&std::path::Path>,
) -> Result<String, ServerError> {
  let selfhosted = deployment_mode == DeploymentMode::Selfhosted;
  let app_configs_exists = selfhosted && app_configs_exists(pool).await?;
  const SELECT_KEY: &str = "SELECT value FROM public.app_configs WHERE id = 'crypto.privateKey'";
  let read_key = || async {
    sqlx::query_scalar::<_, Value>(SELECT_KEY)
      .fetch_optional(pool)
      .await
      .map_err(|e| ServerError::InvalidConfig(format!("load crypto.privateKey: {e}")))
  };
  let db_value = if app_configs_exists { read_key().await? } else { None };
  if let Some(raw) = db_value
    .as_ref()
    .and_then(nonblank_config_str)
    .or(file_private_key.filter(|s| !s.trim().is_empty()))
    .or(env_private_key.filter(|s| !s.trim().is_empty()))
  {
    return Ok(raw.to_owned());
  }
  if selfhosted && let Some(key) = load_home_private_key_file(config_path)? {
    return Ok(key);
  }
  let generated = generate_ephemeral_private_key();
  if !app_configs_exists {
    return Ok(generated);
  }
  sqlx::query(
    "INSERT INTO public.app_configs (id, value, created_at, updated_at)
     VALUES ('crypto.privateKey', to_jsonb($1::text), now(), now())
     ON CONFLICT (id) DO NOTHING",
  )
  .bind(&generated)
  .execute(pool)
  .await
  .map_err(|e| ServerError::InvalidConfig(format!("store crypto.privateKey: {e}")))?;
  if let Some(invalid) = db_value {
    // Replace only the unusable value observed before the insert.
    sqlx::query(
      "UPDATE public.app_configs SET value = to_jsonb($1::text), updated_at = now()
       WHERE id = 'crypto.privateKey' AND value = $2",
    )
    .bind(&generated)
    .bind(invalid)
    .execute(pool)
    .await
    .map_err(|e| ServerError::InvalidConfig(format!("replace empty crypto.privateKey: {e}")))?;
  }
  read_key()
    .await?
    .as_ref()
    .and_then(nonblank_config_str)
    .map(str::to_owned)
    .ok_or_else(|| ServerError::InvalidConfig("no usable crypto.privateKey after database insert".into()))
}

fn server_origins(parsed: &url::Url, server_hosts: &[String]) -> Vec<String> {
  let https = parsed.scheme() == "https";
  let mut origins = vec![parsed.origin().ascii_serialization()];
  let scheme = if https { "https" } else { "http" };
  let default_port = parsed.port();
  for host in server_hosts {
    let host = host.trim().trim_end_matches('/');
    if host.is_empty() {
      continue;
    }
    if host.starts_with("http://") || host.starts_with("https://") {
      origins.push(host.to_owned());
    } else {
      let formatted = if host.matches(':').count() > 1 && !host.starts_with('[') {
        format!("[{host}]")
      } else {
        host.to_owned()
      };
      let has_explicit_port = formatted.rsplit_once(':').is_some_and(|(base, port)| {
        !base.ends_with(':') && !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())
      });
      origins.push(format!("{scheme}://{formatted}"));
      if !has_explicit_port && let Some(port) = default_port {
        origins.push(format!("{scheme}://{formatted}:{port}"));
      }
    }
  }
  origins
}

/// Synthesizes the external server URL matching Node `v0.27.5`
/// `packages/backend/server/src/base/helpers/url.ts:convertHostToOrigin`:
/// only `localhost` and literal IP addresses include `:{port}`; FQDNs never
/// append the internal listening port.
pub fn synthesize_external_url(https: bool, host: &str, port: u16, external_path: &str) -> String {
  let scheme = if https { "https" } else { "http" };
  let trimmed = host.trim().trim_end_matches('/');
  let effective_host = if trimmed.is_empty() { "localhost" } else { trimmed };
  let unbracketed = effective_host
    .strip_prefix('[')
    .and_then(|s| s.strip_suffix(']'))
    .unwrap_or(effective_host);
  let parsed_ip = unbracketed.parse::<IpAddr>().ok();
  let include_port = effective_host.eq_ignore_ascii_case("localhost") || parsed_ip.is_some();
  let host_part = match parsed_ip {
    Some(IpAddr::V6(v6)) => format!("[{v6}]"),
    Some(IpAddr::V4(v4)) => v4.to_string(),
    None => effective_host.to_owned(),
  };
  if include_port {
    format!("{scheme}://{host_part}:{port}{external_path}")
  } else {
    format!("{scheme}://{host_part}{external_path}")
  }
}

fn generate_ephemeral_private_key() -> String {
  let mut bytes = [0u8; 32];
  rand::rng().fill_bytes(&mut bytes);
  let mut hex = String::with_capacity(64);
  for b in bytes {
    use std::fmt::Write as _;
    let _ = write!(&mut hex, "{b:02x}");
  }
  hex
}

/// Returns `true` when `NODE_ENV` is `"development"` (matching `v0.27.5` `env.dev`).
pub fn is_dev_node_env(node_env: Option<&str>) -> bool {
  node_env.is_some_and(|v| v.trim().eq_ignore_ascii_case("development"))
}

/// Resolves the effective `server.path` sub-path. Explicit config file values
/// override the `AFFINE_SERVER_SUB_PATH` environment default.
pub fn resolve_server_sub_path(file_sub_path: Option<String>, env_sub_path: Option<String>) -> String {
  file_sub_path.or(env_sub_path).unwrap_or_default()
}

/// Resolves `(channel, dev_mode)` from `AFFINE_CHANNEL` and `NODE_ENV`.
pub fn effective_runtime_flags(channel_arg: Option<&str>, node_env: Option<&str>) -> (String, bool) {
  let channel = if let Some(ch) = channel_arg.map(str::trim).filter(|s| !s.is_empty()) {
    ch.to_owned()
  } else if node_env.is_some_and(|v| v.trim().eq_ignore_ascii_case("production")) {
    "production".to_owned()
  } else {
    "canary".to_owned()
  };
  let dev_mode = is_dev_node_env(node_env);
  (channel, dev_mode)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RedisRuntimeConfigFile {
  host: String,
  port: u16,
  db: u8,
  username: String,
  password: String,
  ioredis: RedisIoRuntimeConfigFile,
}

#[derive(Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RedisIoRuntimeConfigFile {
  tls: Option<serde_json::Value>,
}

impl Default for RedisRuntimeConfigFile {
  fn default() -> Self {
    Self {
      host: "localhost".to_owned(),
      port: 6379,
      db: 0,
      username: String::new(),
      password: String::new(),
      ioredis: Default::default(),
    }
  }
}

impl RedisRuntimeConfigFile {
  fn validate(&self) -> Result<(), ServerError> {
    if self.port == 0 || self.db > 10 {
      return Err(ServerError::InvalidConfig(
        "redis.port must be positive and redis.db must be at most 10".into(),
      ));
    }
    Ok(())
  }
}

pub const DEFAULT_SERVER_VERSION: &str = "0.27.6";

fn non_empty_str(s: &str) -> Option<&str> {
  if s.trim().is_empty() { None } else { Some(s) }
}

impl ServerCli {
  /// Effective server version (`AFFINE_SERVER_VERSION`, falling back to
  /// [`DEFAULT_SERVER_VERSION`] when unset or empty).
  pub fn effective_server_version(&self) -> String {
    non_empty_str(&self.server_version)
      .map(str::trim)
      .unwrap_or(DEFAULT_SERVER_VERSION)
      .to_owned()
  }
  /// Effective TCP bind socket address resolved exclusively from `LISTEN_ADDR`
  /// (or config file `server.listenAddr`, defaulting to `0.0.0.0:<port>`).
  /// `AFFINE_SERVER_HOST` is the external FQDN and is never used as a bind IP.
  pub fn effective_listen_addr(&self, file_json: &serde_json::Value) -> Result<SocketAddr, ServerError> {
    let raw = self
      .listen_addr
      .as_deref()
      .map(str::trim)
      .filter(|s| !s.is_empty())
      .or_else(|| {
        file_json
          .pointer("/server/listenAddr")
          .and_then(serde_json::Value::as_str)
          .map(str::trim)
          .filter(|s| !s.is_empty())
      });
    match raw {
      None => Ok(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), self.port)),
      Some(addr) => {
        if let Ok(ip) = addr.parse::<IpAddr>() {
          Ok(SocketAddr::new(ip, self.port))
        } else if let Ok(sock) = addr.parse::<SocketAddr>() {
          Ok(sock)
        } else {
          Err(ServerError::InvalidConfig(format!(
            "invalid LISTEN_ADDR `{addr}`: expected an IP address or ip:port"
          )))
        }
      }
    }
  }

  /// Effective listen IP derived from `LISTEN_ADDR` (default `0.0.0.0`).
  pub fn effective_host(&self) -> Result<IpAddr, ServerError> {
    self
      .effective_listen_addr(&serde_json::Value::Null)
      .map(|addr| addr.ip())
  }

  /// Effective deployment channel (`AFFINE_CHANNEL`, else `"production"` when
  /// `NODE_ENV=production`, else `"canary"`).
  pub fn effective_channel(&self) -> String {
    let node_env = std::env::var("NODE_ENV").ok();
    effective_runtime_flags(self.channel.as_deref(), node_env.as_deref()).0
  }

  /// Effective Redis URL, preferring `REDIS_URL` and falling back to
  /// `REDIS_SERVER_HOST` / `REDIS_SERVER_PORT` / `REDIS_SERVER_DATABASE` /
  /// `REDIS_SERVER_USERNAME` / `REDIS_SERVER_PASSWORD`.
  pub fn effective_redis_url(&self) -> Option<String> {
    self
      .effective_redis_url_with_file(&serde_json::Value::Null)
      .ok()
      .flatten()
  }

  /// Effective Redis URL combining CLI/env overrides with file config `redis.*`
  /// fallbacks (`REDIS_URL`/`REDIS_SERVER_URL` > `REDIS_SERVER_*` > file `redis.*`).
  pub fn effective_redis_url_with_file(&self, file_json: &serde_json::Value) -> Result<Option<String>, ServerError> {
    let file_cfg: Option<RedisRuntimeConfigFile> = match file_json.get("redis") {
      None | Some(serde_json::Value::Null) => None,
      Some(v) => {
        let parsed: RedisRuntimeConfigFile =
          serde_json::from_value(v.clone()).map_err(|_| ServerError::InvalidConfig("invalid Redis config".into()))?;
        parsed.validate()?;
        Some(parsed)
      }
    };
    if let Some(url) = self
      .redis_url
      .as_deref()
      .and_then(non_empty_str)
      .map(str::to_owned)
      .or_else(|| std::env::var("REDIS_SERVER_URL").ok().filter(|s| !s.trim().is_empty()))
    {
      let parsed = url::Url::parse(&url).map_err(|_| ServerError::InvalidConfig("invalid Redis URL".into()))?;
      if !matches!(parsed.scheme(), "redis" | "rediss") || parsed.host_str().is_none_or(str::is_empty) {
        return Err(ServerError::InvalidConfig("invalid Redis URL".into()));
      }
      return Ok(Some(parsed.to_string()));
    }
    let env_user_alt = std::env::var("REDIS_SERVER_USER").ok().filter(|s| !s.trim().is_empty());
    let has_cli_env = self.redis_server_host.as_deref().and_then(non_empty_str).is_some()
      || self.redis_server_port.is_some()
      || self.redis_server_database.is_some()
      || self.redis_server_username.as_deref().and_then(non_empty_str).is_some()
      || env_user_alt.is_some()
      || self.redis_server_password.as_deref().and_then(non_empty_str).is_some();
    if !has_cli_env && file_cfg.is_none() {
      return Ok(None);
    }
    let file = file_cfg.unwrap_or_default();
    let host = self
      .redis_server_host
      .as_deref()
      .and_then(non_empty_str)
      .or_else(|| non_empty_str(&file.host));
    let Some(host) = host else {
      return Ok(None);
    };
    let port = self.redis_server_port.unwrap_or(file.port);
    let db = self.redis_server_database.unwrap_or(file.db);
    let username = self
      .redis_server_username
      .as_deref()
      .and_then(non_empty_str)
      .map(str::to_owned)
      .or(env_user_alt)
      .unwrap_or(file.username);
    let password = self
      .redis_server_password
      .as_deref()
      .and_then(non_empty_str)
      .map(str::to_owned)
      .unwrap_or(file.password);
    let scheme = if file.ioredis.tls.is_some() { "rediss" } else { "redis" };
    if host
      .chars()
      .any(|c| c.is_whitespace() || matches!(c, '@' | '/' | '?' | '#'))
    {
      return Err(ServerError::InvalidConfig("invalid Redis host".into()));
    }
    let mut url = url::Url::parse(&format!("{scheme}://{host}:{port}/{db}"))
      .map_err(|_| ServerError::InvalidConfig("invalid Redis host".into()))?;
    if !username.is_empty() {
      let _ = url.set_username(&username);
    }
    if !password.is_empty() {
      let _ = url.set_password(Some(&password));
    }
    Ok(Some(url.to_string()))
  }

  /// Resolves the effective [`ServerRole`], preferring `--role` / `AFFINE_SERVER_ROLE`,
  /// falling back to `SERVER_FLAVOR` (for `v0.27.5` K8s compatibility), and defaulting
  /// to [`ServerRole::Allinone`].
  pub fn resolve_role(&self) -> Result<ServerRole, ServerError> {
    let env_flavor = std::env::var("SERVER_FLAVOR").ok();
    self.resolve_role_with_flavor(env_flavor.as_deref())
  }

  /// Resolves the effective [`ServerRole`] for the given [`DeploymentMode`].
  /// In `Cloud` mode, an explicit split role (`front`, `graphql`, or `worker`)
  /// is required; missing role or `allinone` is rejected.
  pub fn resolve_role_for_deployment(&self, deployment_mode: DeploymentMode) -> Result<ServerRole, ServerError> {
    let env_flavor = std::env::var("SERVER_FLAVOR").ok();
    self.resolve_role_for_deployment_with_flavor(deployment_mode, env_flavor.as_deref())
  }

  fn resolve_role_for_deployment_with_flavor(
    &self,
    deployment_mode: DeploymentMode,
    server_flavor: Option<&str>,
  ) -> Result<ServerRole, ServerError> {
    let explicit_flavor = server_flavor.map(str::trim).filter(|s| !s.is_empty());
    if deployment_mode == DeploymentMode::Cloud && self.role.is_none() && explicit_flavor.is_none() {
      return Err(ServerError::InvalidConfig(
        "cloud deployment mode requires an explicit role (--role / AFFINE_SERVER_ROLE / SERVER_FLAVOR: front, graphql, or worker)".into(),
      ));
    }
    let role = self.resolve_role_with_flavor(server_flavor)?;
    if deployment_mode == DeploymentMode::Cloud && role == ServerRole::Allinone {
      return Err(ServerError::InvalidConfig(
        "cloud deployment mode does not allow the allinone role; use front, graphql, or worker".into(),
      ));
    }
    Ok(role)
  }

  fn resolve_role_with_flavor(&self, server_flavor: Option<&str>) -> Result<ServerRole, ServerError> {
    if let Some(role) = self.role {
      return Ok(role.into());
    }
    match server_flavor.map(str::trim).filter(|s| !s.is_empty()) {
      None => Ok(ServerRole::Allinone),
      Some(raw) => match raw.to_ascii_lowercase().as_str() {
        "front" => Ok(ServerRole::Front),
        "graphql" => Ok(ServerRole::Graphql),
        "worker" => Ok(ServerRole::Worker),
        "allinone" => Ok(ServerRole::Allinone),
        other => Err(ServerError::InvalidConfig(format!(
          "invalid SERVER_FLAVOR `{other}`: expected one of front, graphql, worker, allinone"
        ))),
      },
    }
  }
}

/// Socket.IO handshake authenticator supporting both native Bearer JWT
/// (`handshake.auth = { tokenType: "jwt", token }`) and cookie sessions
/// (`affine_session`), plus `client.versionControl` enforcement.
struct AuthServiceSyncAuthenticator {
  auth: AuthService,
  app_config: AppConfigService,
  origin_url: Option<url::Url>,
  channel: String,
}

#[async_trait::async_trait]
impl SyncSessionAuthenticator for AuthServiceSyncAuthenticator {
  async fn allowed_origins(&self) -> Option<Vec<String>> {
    let url = self.origin_url.as_ref()?;
    Some(server_origins(url, &self.app_config.effective_server_hosts().await))
  }

  async fn authenticate(&self, headers: &http::HeaderMap) -> Result<SyncUser, server_sync::error::SyncError> {
    let allow_canary = self.channel == "canary";
    let (vc_enabled, vc_required) = self.app_config.get_client_version_control().await.map_err(|e| {
      tracing::error!(error = %e, "socketio client.versionControl lookup failed");
      server_sync::error::SyncError::Internal("An internal error occurred.".into())
    })?;
    let vc_cfg = server_http::rest::version_guard::ClientVersionControlConfig {
      enabled: vc_enabled,
      required_version: vc_required,
    };

    let bearer_jwt = headers
      .get(http::header::AUTHORIZATION)
      .and_then(|v| v.to_str().ok())
      .and_then(|raw| {
        let mut parts = raw.split_whitespace();
        let scheme = parts.next()?;
        let token = parts.next()?;
        if parts.next().is_some() || !scheme.eq_ignore_ascii_case("bearer") {
          return None;
        }
        server_domain::auth::access_token::is_likely_jwt(token).then_some(token)
      });

    if let Some(token) = bearer_jwt {
      let principal = self
        .auth
        .resolve_bearer_principal(token)
        .await
        .map_err(|err| match err {
          server_domain::auth::BearerResolutionError::Token(code) => {
            server_sync::error::SyncError::AuthenticationRequired(format!("invalid bearer token ({})", code.as_code()))
          }
          server_domain::auth::BearerResolutionError::Domain(e) => {
            tracing::error!(error = %e, "socketio bearer authentication failed");
            server_sync::error::SyncError::Internal("An internal error occurred.".into())
          }
        })?;
      if vc_cfg.enabled
        && let Err(ver_err) = server_http::rest::version_guard::verify_session_client_version_now(
          headers,
          principal.refresh_client_version.as_deref(),
          principal.sign_in_client_version.as_deref(),
          &vc_cfg,
          allow_canary,
        )
      {
        let _ = self
          .auth
          .revoke_auth_session(
            &principal.auth_session_id,
            Some(&principal.user.id),
            "unsupported_client_version",
          )
          .await;
        let (client_version, required_version) = ver_err.into_parts();
        return Err(server_sync::error::SyncError::UnsupportedClientVersion {
          client_version,
          required_version,
        });
      }
      return Ok(SyncUser {
        id: principal.user.id,
        email: principal.user.email,
        name: principal.user.name,
        session_id: principal.session_id,
      });
    }

    let cookies = parse_cookies(headers);
    let session_id = cookies
      .iter()
      .find(|(k, _)| k == SESSION_COOKIE_NAME)
      .map(|(_, v)| v.as_str())
      .filter(|v| !v.is_empty())
      .ok_or_else(|| server_sync::error::SyncError::AuthenticationRequired("missing affine_session cookie".into()))?;
    let preferred_user_id = cookies
      .iter()
      .find(|(k, _)| k == USER_ID_COOKIE_NAME)
      .map(|(_, v)| v.as_str())
      .filter(|v| !v.is_empty());

    let principal = self
      .auth
      .resolve_cookie_principal(session_id, preferred_user_id, None, false)
      .await
      .map_err(|e| {
        tracing::error!(error = %e, "socketio cookie authentication failed");
        server_sync::error::SyncError::Internal("An internal error occurred.".into())
      })?
      .ok_or_else(|| server_sync::error::SyncError::AuthenticationRequired("invalid or expired session".into()))?;

    if vc_cfg.enabled
      && let Err(ver_err) = server_http::rest::version_guard::verify_session_client_version_now(
        headers,
        principal.refresh_client_version.as_deref(),
        principal.sign_in_client_version.as_deref(),
        &vc_cfg,
        allow_canary,
      )
    {
      let _ = self.auth.sign_out_cookie(&principal.session_id, None).await;
      let (client_version, required_version) = ver_err.into_parts();
      return Err(server_sync::error::SyncError::UnsupportedClientVersion {
        client_version,
        required_version,
      });
    }

    Ok(SyncUser {
      id: principal.user.id,
      email: principal.user.email,
      name: principal.user.name,
      session_id: principal.session_id,
    })
  }
}

/// Event bus publisher for a server without Redis.
/// It delivers each event to the local sync gateway, because no Redis subscriber loop does that.
struct LocalSyncEventPublisher {
  inner: Arc<NoopEventPublisher>,
  bridge: std::sync::OnceLock<Arc<server_sync::eventbus::RedisSyncBridge>>,
}

impl LocalSyncEventPublisher {
  fn bind_bridge(&self, bridge: Arc<server_sync::eventbus::RedisSyncBridge>) {
    let _ = self.bridge.set(bridge);
  }
}

#[async_trait::async_trait]
impl EventBusPublisher for LocalSyncEventPublisher {
  async fn publish_event(
    &self,
    event: &str,
    payload: serde_json::Value,
    request_id: Option<&str>,
  ) -> Result<server_domain::events::EventBusEnvelopeV1, DomainError> {
    if let Some(bridge) = self.bridge.get() {
      bridge.emit_local_event(event, &payload);
    }
    self.inner.publish_event(event, payload, request_id).await
  }
}

struct CopilotRealtimeSpiAdapter {
  spi: Arc<dyn server_spi::CopilotRealtimeSpi>,
  copilot_runtime: Arc<dyn server_spi::CopilotRuntimeSpi>,
  app_config: AppConfigService,
}

impl CopilotRealtimeSpiAdapter {
  /// Rejects every Copilot realtime operation when Copilot is not effectively enabled.
  async fn check_enabled(&self) -> Result<(), server_sync::error::SyncError> {
    let cfg = self
      .app_config
      .get_effective_app_config_arc()
      .await
      .map_err(map_copilot_realtime_err)?;
    let cfg_enabled = cfg
      .pointer("/copilot/enabled")
      .and_then(serde_json::Value::as_bool)
      .unwrap_or(true);
    if self.copilot_runtime.is_effectively_enabled(cfg_enabled).await {
      Ok(())
    } else {
      Err(server_sync::error::SyncError::CopilotDisabled)
    }
  }
}

fn map_copilot_realtime_err(err: server_types::DomainError) -> server_sync::error::SyncError {
  match err {
    server_types::DomainError::Forbidden(msg) if msg == "Copilot is disabled." => {
      server_sync::error::SyncError::CopilotDisabled
    }
    server_types::DomainError::Forbidden(msg) => server_sync::error::SyncError::AccessDenied(msg),
    server_types::DomainError::Unauthorized(msg) => server_sync::error::SyncError::AuthenticationRequired(msg),
    server_types::DomainError::Validation(msg)
    | server_types::DomainError::Conflict(msg)
    | server_types::DomainError::PreconditionFailed(msg) => server_sync::error::SyncError::BadRequest(msg),
    server_types::DomainError::NotFound(msg) => server_sync::error::SyncError::BadRequest(msg),
    server_types::DomainError::QuotaExceeded { message, .. } => server_sync::error::SyncError::QuotaExceeded(message),
    server_types::DomainError::RateLimited(msg) => server_sync::error::SyncError::BadRequest(msg),
    server_types::DomainError::Unavailable(msg) | server_types::DomainError::Internal(msg) => {
      server_sync::error::SyncError::Internal(msg)
    }
  }
}

#[async_trait::async_trait]
impl server_sync::storage::CopilotRealtimeHandler for CopilotRealtimeSpiAdapter {
  async fn get_transcript_task(
    &self,
    user_id: &str,
    workspace_id: &str,
    blob_id: Option<&str>,
    task_id: Option<&str>,
  ) -> Result<serde_json::Value, server_sync::error::SyncError> {
    self.check_enabled().await?;
    self
      .spi
      .get_transcript_task(user_id, workspace_id, blob_id, task_id)
      .await
      .map_err(map_copilot_realtime_err)
  }

  async fn retry_transcript_task(
    &self,
    user_id: &str,
    workspace_id: &str,
    task_id: &str,
  ) -> Result<serde_json::Value, server_sync::error::SyncError> {
    self.check_enabled().await?;
    self
      .spi
      .retry_transcript_task(user_id, workspace_id, task_id)
      .await
      .map_err(map_copilot_realtime_err)
  }

  async fn authorize_transcript_task(
    &self,
    user_id: &str,
    workspace_id: &str,
    task_id: &str,
  ) -> Result<(), server_sync::error::SyncError> {
    self.check_enabled().await?;
    self
      .spi
      .authorize_transcript_task(user_id, workspace_id, task_id)
      .await
      .map_err(map_copilot_realtime_err)
  }

  async fn get_embedding_progress(
    &self,
    user_id: &str,
    workspace_id: &str,
  ) -> Result<serde_json::Value, server_sync::error::SyncError> {
    self.check_enabled().await?;
    self
      .spi
      .get_embedding_progress(user_id, workspace_id)
      .await
      .map_err(map_copilot_realtime_err)
  }

  async fn authorize_embedding_progress(
    &self,
    user_id: &str,
    workspace_id: &str,
  ) -> Result<(), server_sync::error::SyncError> {
    self.check_enabled().await?;
    self
      .spi
      .authorize_embedding_progress(user_id, workspace_id)
      .await
      .map_err(map_copilot_realtime_err)
  }

  async fn delegated_editor_upsert(
    &self,
    user_id: &str,
    connection_id: &str,
    input: serde_json::Value,
  ) -> Result<serde_json::Value, server_sync::error::SyncError> {
    self.check_enabled().await?;
    self
      .spi
      .delegated_editor_upsert(user_id, connection_id, input)
      .await
      .map_err(map_copilot_realtime_err)
  }

  async fn delegated_editor_release(
    &self,
    user_id: &str,
    input: serde_json::Value,
  ) -> Result<serde_json::Value, server_sync::error::SyncError> {
    self.check_enabled().await?;
    self
      .spi
      .delegated_editor_release(user_id, input)
      .await
      .map_err(map_copilot_realtime_err)
  }

  async fn delegated_tool_respond(
    &self,
    user_id: &str,
    input: serde_json::Value,
  ) -> Result<serde_json::Value, server_sync::error::SyncError> {
    self.check_enabled().await?;
    self
      .spi
      .delegated_tool_respond(user_id, input)
      .await
      .map_err(map_copilot_realtime_err)
  }

  async fn ensure_copilot_enabled(&self) -> Result<(), server_sync::error::SyncError> {
    self.check_enabled().await
  }

  fn on_remote_delegated_lease_upserted(&self, payload: serde_json::Value) {
    self.spi.on_remote_delegated_lease_upserted(payload);
  }

  fn on_remote_delegated_lease_released(&self, payload: serde_json::Value) {
    self.spi.on_remote_delegated_lease_released(payload);
  }

  fn on_remote_delegated_tool_responded(&self, payload: serde_json::Value) {
    self.spi.on_remote_delegated_tool_responded(payload);
  }

  fn on_connection_disconnected(&self, connection_id: &str) {
    self.spi.on_connection_disconnected(connection_id);
  }
}

/// Fully wired server components ready to bind and serve.
pub struct BuiltServer {
  pub state: Arc<AppState>,
  pub router: Router,
  pub supervisor: WorkerSupervisor,
  pub session_mutex: Option<RedisMutex>,
  pub sync_server: Option<SyncServer>,
  pub role: ServerRole,
}

/// Handle to a running server instance started via [`serve_with_extension`].
pub struct RunningServer {
  pub addr: SocketAddr,
  pub metrics_addr: Option<SocketAddr>,
  pub state: Arc<AppState>,
  pub supervisor: WorkerSupervisor,
  pub session_mutex: Option<RedisMutex>,
  pub shutdown: CancellationToken,
  pub join_handle: JoinHandle<Result<(), ServerError>>,
}

/// Builds the lazy `ServerDb` pool, Redis clients, `Arc<AppState>`, `axum::Router`,
/// optional `SyncServer` (`/socket.io/`), and `WorkerSupervisor`. Reads startup
/// configuration from PostgreSQL in self-hosted mode.
pub async fn build_server(
  cli: &ServerCli,
  ext: Arc<dyn ServerExtension>,
  shutdown: CancellationToken,
) -> Result<BuiltServer, ServerError> {
  let home = load_home_config_file(cli.config_path.as_deref())?;
  build_server_with_bound_port(cli, ext, shutdown, None, home).await
}

async fn build_server_with_bound_port(
  cli: &ServerCli,
  ext: Arc<dyn ServerExtension>,
  shutdown: CancellationToken,
  bound_port: Option<u16>,
  home: HomeConfigFile,
) -> Result<BuiltServer, ServerError> {
  let channel = cli.effective_channel();
  let (file_cfg, file_json, file_copilot_storage) = home;
  let deployment_mode = merge_deployment_mode(&file_cfg, cli.deployment_mode)?;
  let role = cli.resolve_role_for_deployment(deployment_mode)?;
  let listen_addr = cli.effective_listen_addr(&file_json)?;
  let bind_host = listen_addr.ip();
  let effective_port = bound_port.unwrap_or(listen_addr.port());
  let private_key = cli.private_key.as_deref();
  let cloud_blank_key = deployment_mode == DeploymentMode::Cloud && private_key.is_some_and(|s| s.trim().is_empty());
  if cloud_blank_key && matches!(role, ServerRole::Allinone | ServerRole::Front | ServerRole::Graphql) {
    return Err(ServerError::InvalidConfig(
      "AFFINE_PRIVATE_KEY must not be empty or whitespace".into(),
    ));
  }

  let db = ServerDb::connect(DbConfig {
    database_url: cli.database_url.clone(),
    channel: channel.clone(),
    role,
    selfhosted: matches!(deployment_mode, DeploymentMode::Selfhosted),
    max_connections: cli.db_max_connections,
    statement_timeout_ms: cli.db_statement_timeout_ms,
    tier_permits: [16, 8, 4, 2],
  })
  .await?;
  if deployment_mode == DeploymentMode::Selfhosted && !ext.is_selfhosted_pro() {
    check_oss_commercial_license_downgrade_guard(&db).await?;
  }
  if !cli.skip_schema_check {
    db.ensure_schema_ready().await?;
  }

  let app_configs_exists = db.selfhosted() && app_configs_exists(db.pool()).await?;
  let db_server = if app_configs_exists {
    load_server_config(db.pool()).await?
  } else {
    Value::Null
  };
  let db_server_str = |key: &str| db_server.get(key).and_then(nonblank_config_str);
  let server_name = file_cfg
    .server
    .as_ref()
    .and_then(|s| s.name.as_deref())
    .filter(|s| !s.trim().is_empty())
    .or_else(|| db_server_str("name"))
    .unwrap_or("AFFiNE")
    .to_owned();
  let file_server_hosts = file_cfg.server.as_ref().and_then(|s| s.hosts.clone());
  let server_hosts = file_server_hosts
    .clone()
    .or_else(|| {
      db_server
        .get("hosts")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
    })
    .unwrap_or_default();

  let env_sub_path = std::env::var("AFFINE_SERVER_SUB_PATH").ok();
  let mut env_keys = std::collections::BTreeSet::new();
  for (key, set) in [
    (
      "server.externalUrl",
      cli.external_url.as_deref().is_some_and(|s| !s.trim().is_empty()),
    ),
    ("server.host", cli.host.as_deref().is_some_and(|s| !s.trim().is_empty())),
    ("server.https", cli.https.is_some()),
    ("server.path", env_sub_path.is_some()),
  ] {
    if set {
      env_keys.insert(key.to_owned());
    }
  }

  let mut effective_server_host = cli
    .host
    .as_deref()
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .or_else(|| {
      file_json
        .pointer("/server/host")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    })
    .unwrap_or("localhost")
    .to_owned();

  let configured_https = cli
    .https
    .or_else(|| file_json.pointer("/server/https").and_then(serde_json::Value::as_bool))
    .unwrap_or(false);

  let normalize_sub_path = |raw: &str| -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed == "/" {
      None
    } else if trimmed.starts_with('/') {
      Some(trimmed.to_owned())
    } else {
      Some(format!("/{trimmed}"))
    }
  };
  let mut external_path = file_json
    .pointer("/server/path")
    .and_then(Value::as_str)
    .or(env_sub_path.as_deref())
    .and_then(normalize_sub_path)
    .unwrap_or_default();

  let explicit_external_url = cli
    .external_url
    .as_deref()
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .or_else(|| {
      file_json
        .pointer("/server/externalUrl")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    });
  let db_external_url = (!RuntimeAppConfigBaseline::has_explicit_server_address(&file_json, &env_keys))
    .then(|| db_server_str("externalUrl").map(str::trim))
    .flatten();
  let external_url = explicit_external_url
    .or(db_external_url)
    .map(|s| s.trim_end_matches('/').to_owned())
    .unwrap_or_else(|| {
      synthesize_external_url(configured_https, &effective_server_host, effective_port, &external_path)
    });

  let (https, allowed_origins) = match url::Url::parse(&external_url) {
    Ok(parsed) => {
      let https = parsed.scheme().eq_ignore_ascii_case("https");
      if explicit_external_url.is_none() && db_external_url.is_some() {
        effective_server_host = parsed.host_str().unwrap_or(&effective_server_host).to_owned();
        external_path = normalize_sub_path(parsed.path()).unwrap_or_default();
      }
      let origins = server_origins(&parsed, &server_hosts);
      (https, origins)
    }
    Err(err) => {
      return Err(ServerError::InvalidConfig(format!(
        "invalid AFFINE_SERVER_EXTERNAL_URL `{external_url}`: {err}"
      )));
    }
  };
  let fallback_private_key = if cloud_blank_key {
    file_json
      .pointer("/crypto/privateKey")
      .and_then(nonblank_config_str)
      .unwrap_or_default()
      .to_owned()
  } else {
    resolve_startup_private_key(
      deployment_mode,
      db.pool(),
      file_json.pointer("/crypto/privateKey").and_then(Value::as_str),
      private_key,
      cli.config_path.as_deref(),
    )
    .await?
  };

  let effective_redis_url = cli.effective_redis_url_with_file(&file_json)?;
  let effective_redis_key_prefix = file_json
    .pointer("/redis/ioredis/keyPrefix")
    .or_else(|| file_json.pointer("/redis/keyPrefix"))
    .and_then(serde_json::Value::as_str)
    .filter(|s| !s.is_empty())
    .map(str::to_owned)
    .unwrap_or_else(|| cli.redis_key_prefix.clone());
  let (redis_client, redis_db_index, session_redis_url_str, session_redis_db_index, session_mutex, redis_runtime_cfg) =
    match effective_redis_url.as_deref() {
      Some(url) => {
        let runtime_cfg = RedisRuntimeConfig::from_redis_url(url)?;
        let base_db = parse_redis_db_index(url)?;
        let (session_url, session_db) = session_redis_url(url)?;
        let client = redis::Client::open(url)?;
        let mutex = RedisMutex::new(&session_url, effective_redis_key_prefix)?;
        (
          Some(client),
          base_db,
          Some(session_url),
          session_db,
          Some(mutex),
          runtime_cfg,
        )
      }
      None => (None, 0, None, 2, None, RedisRuntimeConfig::default()),
    };

  let smtp_runtime_cfg = SmtpRuntimeConfig {
    host: cli.mailer_host.clone().unwrap_or_default(),
    port: cli.mailer_port.unwrap_or(465),
    name: cli.mailer_servername.clone().unwrap_or_default(),
    sender: cli.mailer_sender.clone().unwrap_or_default(),
    username: cli.mailer_user.clone().unwrap_or_default(),
    ignore_tls: cli.mailer_ignore_tls,
  };

  let env_redis_url_raw = cli
    .redis_url
    .as_deref()
    .map(str::trim)
    .filter(|v| !v.is_empty())
    .map(str::to_owned)
    .or_else(|| std::env::var("REDIS_URL").ok().filter(|v| !v.trim().is_empty()))
    .or_else(|| std::env::var("REDIS_SERVER_URL").ok().filter(|v| !v.trim().is_empty()));
  let redis_url_has_password = env_redis_url_raw
    .as_deref()
    .and_then(|u| url::Url::parse(u).ok())
    .and_then(|u| u.password().map(|p| !p.is_empty()))
    .unwrap_or(false);
  if env_redis_url_raw.is_some() {
    for k in [
      "redis.host",
      "redis.port",
      "redis.db",
      "redis.username",
      "redis.password",
    ] {
      env_keys.insert(k.to_owned());
    }
  } else {
    if cli.redis_server_host.as_deref().is_some_and(|s| !s.trim().is_empty()) {
      env_keys.insert("redis.host".to_owned());
    }
    if cli.redis_server_port.is_some() {
      env_keys.insert("redis.port".to_owned());
    }
    if cli.redis_server_database.is_some() {
      env_keys.insert("redis.db".to_owned());
    }
    if cli
      .redis_server_username
      .as_deref()
      .is_some_and(|s| !s.trim().is_empty())
      || std::env::var("REDIS_SERVER_USER").is_ok_and(|v| !v.trim().is_empty())
    {
      env_keys.insert("redis.username".to_owned());
    }
    if cli
      .redis_server_password
      .as_deref()
      .is_some_and(|s| !s.trim().is_empty())
    {
      env_keys.insert("redis.password".to_owned());
    }
  }
  if cli.listen_addr.as_deref().is_some_and(|s| !s.trim().is_empty()) {
    env_keys.insert("server.listenAddr".to_owned());
  }
  if cli.mailer_host.as_deref().is_some_and(|s| !s.trim().is_empty()) {
    env_keys.insert("mailer.SMTP.host".to_owned());
  }
  if cli.mailer_port.is_some() {
    env_keys.insert("mailer.SMTP.port".to_owned());
  }
  if cli.mailer_servername.as_deref().is_some_and(|s| !s.trim().is_empty()) {
    env_keys.insert("mailer.SMTP.name".to_owned());
  }
  if cli.mailer_sender.as_deref().is_some_and(|s| !s.trim().is_empty()) {
    env_keys.insert("mailer.SMTP.sender".to_owned());
  }
  if cli.mailer_user.as_deref().is_some_and(|s| !s.trim().is_empty()) {
    env_keys.insert("mailer.SMTP.username".to_owned());
  }
  if cli.mailer_password.as_deref().is_some_and(|s| !s.trim().is_empty()) {
    env_keys.insert("mailer.SMTP.password".to_owned());
  }
  let app_config_baseline = RuntimeAppConfigBaseline {
    server: ServerRuntimeConfig {
      name: server_name.clone(),
      external_url: external_url.clone(),
      host: effective_server_host,
      hosts: server_hosts,
      https,
      listen_addr: bind_host.to_string(),
      path: external_path,
      port: effective_port,
    },
    redis: redis_runtime_cfg,
    smtp: smtp_runtime_cfg,
    fallback_smtp: SmtpRuntimeConfig::default(),
    file_json,
    file_copilot_storage,
    env_keys,
    indexer_startup: legacy_indexer_config::startup_overrides(cli),
    redis_configured: effective_redis_url.is_some(),
    redis_url_env_set: env_redis_url_raw.is_some(),
    redis_url_has_password,
    redis_key_prefix: cli.redis_key_prefix.clone(),
  };

  let mut config = RuntimeConfig {
    server_version: cli.effective_server_version(),
    server_name: server_name.clone(),
    external_url: external_url.clone(),
    https,
    channel: channel.clone(),
    dev_mode: is_dev_node_env(std::env::var("NODE_ENV").ok().as_deref()),
    deployment_mode,
    role,
    redis_db_index,
    session_redis_db_index,
    graphql_playground: cli.graphql_playground,
    refresh_retention_secs: server_domain::auth::DEFAULT_REFRESH_RETENTION_SECS,
    smtp_password: cli.mailer_password.clone().unwrap_or_default(),
    app_config_baseline: app_config_baseline.clone(),
    static_dir: cli.static_dir.clone(),
    multipart_part_size: server_blob::MULTIPART_PART_SIZE,
    multipart_threshold: server_blob::MULTIPART_THRESHOLD,
    telemetry_allowed_origins: app_config_baseline
      .file_json
      .pointer("/telemetry/allowedOrigin")
      .and_then(|v| v.as_array())
      .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
      .unwrap_or_default(),
    worker_proxy_allow_private_origins: Vec::new(),
    calendar_fallback_private_key: None,
  };

  let origin_channel = format!("v2:{channel}");
  let mut local_sync_relay: Option<Arc<LocalSyncEventPublisher>> = None;
  let (invalidation, event_bus, process_origin_id): (
    Arc<dyn InvalidationPublisher>,
    Arc<dyn EventBusPublisher>,
    Option<String>,
  ) = match effective_redis_url.as_deref() {
    Some(url) => {
      let publisher = Arc::new(RedisEventPublisher::new(url, origin_channel)?);
      let origin_id = publisher.origin_id().to_owned();
      (publisher.clone(), publisher, Some(origin_id))
    }
    None => {
      let noop = Arc::new(NoopEventPublisher::default());
      let relay = Arc::new(LocalSyncEventPublisher {
        inner: noop.clone(),
        bridge: std::sync::OnceLock::new(),
      });
      local_sync_relay = Some(Arc::clone(&relay));
      (noop, relay, None)
    }
  };

  config.calendar_fallback_private_key = Some(fallback_private_key.clone());

  let mut auth_cfg = AuthConfig {
    server_name,
    private_key: fallback_private_key.clone(),
    ..AuthConfig::default()
  };
  if let Some(a) = file_cfg.auth.as_ref() {
    if let Some(v) = a.get("allowSignup").and_then(serde_json::Value::as_bool) {
      auth_cfg.allow_signup = v;
    }
    if let Some(v) = a.get("allowSignupForOauth").and_then(serde_json::Value::as_bool) {
      auth_cfg.allow_signup_for_oauth = v;
    }
    if let Some(v) = a
      .get("requireEmailDomainVerification")
      .and_then(serde_json::Value::as_bool)
    {
      auth_cfg.require_email_domain_verification = v;
    }
    if let Some(v) = a
      .pointer("/passwordRequirements/min")
      .and_then(serde_json::Value::as_u64)
    {
      auth_cfg.password_min_length = v as usize;
    }
    if let Some(v) = a
      .pointer("/passwordRequirements/max")
      .and_then(serde_json::Value::as_u64)
    {
      auth_cfg.password_max_length = v as usize;
    }
    auth_cfg.session_ttl_seconds = server_domain::auth::parse_duration_secs_clamped(
      a.pointer("/session/ttl"),
      auth_cfg.session_ttl_seconds,
      60,
      365 * 86_400,
    );
    auth_cfg.session_ttr_seconds = server_domain::auth::parse_duration_secs_clamped(
      a.pointer("/session/ttr"),
      auth_cfg.session_ttr_seconds,
      0,
      365 * 86_400,
    );
    auth_cfg.access_token_ttl_secs = server_domain::auth::parse_duration_secs_clamped(
      a.pointer("/token/accessTokenTtl"),
      auth_cfg.access_token_ttl_secs,
      server_domain::auth::MIN_ACCESS_TOKEN_TTL_SECS,
      server_domain::auth::MAX_ACCESS_TOKEN_TTL_SECS,
    );
    auth_cfg.refresh_idle_ttl_secs = server_domain::auth::parse_duration_secs_clamped(
      a.pointer("/token/refreshIdleTtl"),
      auth_cfg.refresh_idle_ttl_secs,
      server_domain::auth::MIN_REFRESH_IDLE_TTL_SECS,
      server_domain::auth::MAX_REFRESH_IDLE_TTL_SECS,
    );
    auth_cfg.refresh_absolute_ttl_secs = server_domain::auth::parse_duration_secs_clamped(
      a.pointer("/token/refreshAbsoluteTtl"),
      auth_cfg.refresh_absolute_ttl_secs,
      server_domain::auth::MIN_REFRESH_ABSOLUTE_TTL_SECS,
      server_domain::auth::MAX_REFRESH_ABSOLUTE_TTL_SECS,
    );
    auth_cfg.refresh_grace_secs = server_domain::auth::parse_duration_secs_clamped(
      a.pointer("/token/refreshGracePeriod"),
      auth_cfg.refresh_grace_secs,
      server_domain::auth::MIN_REFRESH_GRACE_SECS,
      server_domain::auth::MAX_REFRESH_GRACE_SECS,
    );
  }
  if let Some(providers) = file_cfg
    .oauth
    .as_ref()
    .and_then(|o| o.get("providers"))
    .and_then(serde_json::Value::as_object)
  {
    for (raw_name, val) in providers {
      let key = raw_name.trim().to_ascii_lowercase();
      if let Ok(cfg) = serde_json::from_value::<server_domain::auth::oauth::OAuthProviderConfig>(val.clone())
        && let Some(norm) = server_domain::auth::oauth::normalize_oauth_provider_config(&key, cfg)
      {
        auth_cfg.oauth_providers.insert(key, norm);
      }
    }
  }
  let auth = AuthService::new(
    db.clone(),
    Arc::new(PhaseASessionRepository),
    ext.session_policy(),
    auth_cfg,
  )
  .with_rate_limit_policy(ext.rate_limit_policy());
  let users = UserService::new(db.clone());
  let workspaces = WorkspaceService::new(db.clone(), ext.quota_gate(), Arc::clone(&invalidation))
    .with_event_bus(Arc::clone(&event_bus))
    .with_base_url(external_url.clone())
    .with_private_key(fallback_private_key.clone())
    .with_rate_limit_policy(ext.rate_limit_policy())
    .with_billing_spi(ext.billing_spi())
    .with_redis(redis_client.clone());
  let doc_sharing = DocSharingService::new(
    db.clone(),
    ext.quota_gate(),
    Arc::clone(&invalidation),
    Arc::clone(&event_bus),
  );
  let histories = DocHistoryService::new(db.clone(), ext.quota_gate(), doc_sharing.clone());
  let comments = CommentService::new(
    db.clone(),
    ext.quota_gate(),
    doc_sharing.clone(),
    Arc::clone(&event_bus),
  )
  .with_invalidation(Arc::clone(&invalidation))
  .with_base_url(external_url.clone())
  .with_private_key(fallback_private_key.clone());
  let notifications = NotificationService::new(
    db.clone(),
    ext.quota_gate(),
    doc_sharing.clone(),
    Arc::clone(&event_bus),
  )
  .with_base_url(external_url.clone())
  .with_private_key(fallback_private_key.clone());
  let blob_root = std::env::var_os("HOME")
    .map(PathBuf::from)
    .unwrap_or_else(std::env::temp_dir)
    .join(".affine/storage");
  let blob_root_str = blob_root.to_string_lossy();
  let boot_storage = |name: &str, bucket: &str| -> Result<Arc<dyn server_blob::BlobStorageBackend>, ServerError> {
    let scope = if name == "avatar" { "avatar" } else { "blob" };
    if let Some(raw) = app_config_baseline.file_storage_config(name)
      && let Some(spec) = server_blob::StorageBackendSpec::from_app_config_json_scoped(raw, scope, bucket)?
    {
      return spec
        .build()
        .map_err(|e| ServerError::InvalidConfig(format!("invalid {name} storage config: {e}")));
    }
    Ok(Arc::new(LocalFsBlobStorage::new(&blob_root_str, bucket).map_err(
      |e| ServerError::InvalidConfig(format!("invalid {name} storage config: {e}")),
    )?))
  };
  let storage = boot_storage("blob", "blobs")?;
  let avatars = boot_storage("avatar", "avatars")?;
  let comment_attachments = boot_storage("comment-attachments", "comment-attachments")?;
  let copilot_storage: Arc<dyn server_blob::BlobStorageBackend> =
    if let Some(raw) = app_config_baseline.file_copilot_storage_config() {
      let spec = server_blob::StorageBackendSpec::from_app_config_json_scoped(raw, "copilot", "copilot")?
        .ok_or_else(|| ServerError::InvalidConfig("invalid copilot storage config: missing provider".to_owned()))?;
      spec
        .build()
        .map_err(|e| ServerError::InvalidConfig(format!("invalid copilot storage config: {e}")))?
    } else {
      Arc::new(
        LocalFsBlobStorage::new(&blob_root_str, "copilot")
          .map_err(|e| ServerError::InvalidConfig(format!("invalid copilot storage config: {e}")))?,
      )
    };
  let search_cfg = legacy_indexer_config::resolve(cli, &app_config_baseline, &db, app_configs_exists).await?;
  let app_config_file_keyring = app_config_baseline
    .file_json
    .pointer("/copilot/byok/keyring")
    .and_then(nonblank_config_str)
    .map(str::to_owned);
  let mut app_config_baseline = app_config_baseline;
  app_config_baseline.server.hosts = file_server_hosts.unwrap_or_default();
  let app_config = AppConfigService::new(db.clone(), app_config_baseline, Arc::clone(&event_bus));
  let blobs = BlobService::new(db.clone(), storage, ext.quota_gate()).with_invalidation(Arc::clone(&invalidation));
  if search_cfg.enabled && search_cfg.provider == "embedded" && role != ServerRole::Allinone {
    return Err(ServerError::InvalidConfig(
      "embedded search provider is in-process and only supported with --role allinone; use elasticsearch/manticoresearch or --search-enabled=false for split roles".to_owned(),
    ));
  }
  let search_cfg = if search_cfg.enabled {
    search_cfg
  } else {
    SearchConfig::default()
  };
  let search = Arc::new(SearchRuntime::new(db.pool().clone(), ext.quota_gate(), search_cfg)?);

  let community_copilot = if ext.uses_community_copilot() {
    let mut keyring = std::env::var("AFFINE_COPILOT_BYOK_KEYRING")
      .ok()
      .filter(|value| !value.trim().is_empty());
    keyring = keyring.or(app_config_file_keyring);
    if keyring.is_none() && app_configs_exists {
      keyring = app_config
        .get_raw_config_value("copilot.byok.keyring")
        .await?
        .as_ref()
        .and_then(nonblank_config_str)
        .map(str::to_owned);
    }
    if let Some(keyring) = &keyring {
      server_copilot::CopilotRuntime::validate_byok_keyring(keyring)?;
    }
    let runtime = Arc::new(
      server_copilot::CopilotRuntime::new(
        ext.copilot_policy(),
        ext.quota_gate(),
        fallback_private_key,
        deployment_mode,
        server_copilot::CopilotHooks::default(),
      )?
      .with_byok_keyring(keyring.map(zeroize::Zeroizing::new))
      .with_db(db.clone())?,
    );
    runtime.bind_workspace_blobs(Arc::clone(blobs.storage()));
    runtime.bind_redis(redis_client.clone());
    let extension: Arc<dyn ServerExtension> = Arc::new(server_copilot::CommunityCopilot::new(
      Arc::clone(&ext),
      Arc::clone(&runtime),
      Arc::clone(&event_bus),
    )?);
    Some((runtime, extension))
  } else {
    None
  };
  let ext = community_copilot
    .as_ref()
    .map_or(ext, |(_, extension)| Arc::clone(extension));

  let state = AppState::with_services(
    db.clone(),
    redis_client,
    config,
    Arc::clone(&ext),
    AppServices {
      auth: auth.clone().with_app_config(app_config.clone()),
      users,
      workspaces: workspaces.with_app_config(app_config.clone()),
      doc_sharing,
      histories,
      comments: comments.with_app_config(app_config.clone()),
      notifications: notifications.with_app_config(app_config.clone()),
      app_config,
      blobs,
      search,
      avatars,
      comment_attachments,
      copilot_storage,
      invalidation,
      event_bus,
    },
  );

  if let Some((runtime, _)) = &community_copilot {
    runtime.bind_blobs(Arc::clone(&state.copilot_dynamic) as Arc<dyn server_blob::BlobStorageBackend>)?;
  }

  let mut router = build_router(Arc::clone(&state));
  let sync_server = if matches!(role, ServerRole::Allinone | ServerRole::Front) {
    let mut sync_cfg = SyncConfig::for_deployment_channel(&channel);
    sync_cfg.redis_url = effective_redis_url;
    sync_cfg.session_redis_url = session_redis_url_str;
    sync_cfg.origin_id = process_origin_id;
    sync_cfg.deployment_prefix = match deployment_mode {
      DeploymentMode::Selfhosted => "selfhosted".to_owned(),
      DeploymentMode::Cloud => "cloud".to_owned(),
    };
    sync_cfg.external_url = state.config.load().external_url.clone();
    sync_cfg.allowed_origins = allowed_origins;
    sync_cfg.allow_dev_loopback = state.config.load().dev_mode;
    sync_cfg.copilot_realtime = ext.copilot_realtime_spi().map(|spi| {
      Arc::new(CopilotRealtimeSpiAdapter {
        spi,
        copilot_runtime: ext.copilot_runtime(),
        app_config: state.app_config.clone(),
      }) as Arc<dyn server_sync::storage::CopilotRealtimeHandler>
    });
    sync_cfg.available_user_features = ext.available_user_features();
    sync_cfg.redis_key_prefix = state.app_config.internal_redis_key_prefix();
    let authenticator = Arc::new(AuthServiceSyncAuthenticator {
      auth: state.auth.clone(),
      app_config: state.app_config.clone(),
      origin_url: db
        .selfhosted()
        .then(|| url::Url::parse(&external_url).expect("external URL was parsed at startup")),
      channel: channel.clone(),
    });
    let server = SyncServer::start_with_dependencies(db, authenticator, ext.quota_gate(), sync_cfg).await;
    if let Some(relay) = &local_sync_relay {
      relay.bind_bridge(Arc::clone(server.eventbus()));
    }
    let sync_router =
      mount_router_with_server_path(server.router(), &state.config.load().app_config_baseline.server.path);
    router = router.merge(sync_router);
    Some(server)
  } else {
    None
  };

  let supervisor = WorkerSupervisor::new(shutdown);
  if let Some((runtime, _)) = community_copilot
    && matches!(role, ServerRole::Worker | ServerRole::Allinone)
  {
    server_copilot::spawn_copilot_cleanup(&supervisor, runtime).await;
  }

  Ok(BuiltServer {
    state,
    router,
    supervisor,
    session_mutex,
    sync_server,
    role,
  })
}

/// Always mounts `router` at root `/socket.io`, and additionally nests it under `server_path`
/// when a non-root subpath prefix (e.g. `"/affine"`) is configured.
fn mount_router_with_server_path(router: Router, server_path: &str) -> Router {
  let trimmed = server_path.trim().trim_end_matches('/');
  if trimmed.is_empty() || trimmed == "/" {
    router
  } else {
    let prefix = if trimmed.starts_with('/') {
      trimmed.to_owned()
    } else {
      format!("/{trimmed}")
    };
    Router::new().merge(router.clone()).nest(&prefix, router)
  }
}

/// Deterministically drains ready `public.mail_deliveries` rows once using the
/// given [`SmtpMailer`], suitable for worker ticks and zero-sleep E2E tests.
pub async fn drain_mail_deliveries_once(db: &ServerDb, mailer: &SmtpMailer) -> Result<usize, ServerError> {
  let worker_id = format!("mail-delivery-{}-{}", std::process::id(), uuid::Uuid::new_v4());
  Ok(process_ready_mail_deliveries(db.pool(), mailer, &worker_id, 50, 120_000).await?)
}

struct AffineWorkspaceMailResolver {
  state: Arc<AppState>,
}

impl server_mail::WorkspaceMailMetaResolver for AffineWorkspaceMailResolver {
  fn resolve_workspace_meta<'a>(
    &'a self,
    workspace_id: &'a str,
  ) -> std::pin::Pin<
    Box<
      dyn std::future::Future<
          Output = Result<Option<server_mail::ResolvedWorkspaceMailMeta>, server_mail::MailWorkerError>,
        > + Send
        + 'a,
    >,
  > {
    Box::pin(async move {
      let meta = server_domain::workspaces::load_workspace_root_meta_from_pool(self.state.db.pool(), workspace_id)
        .await
        .map_err(|err| server_mail::MailWorkerError::Db(sqlx::Error::Protocol(err.to_string())))?;
      let Some((raw_name, avatar_key)) = meta else {
        return Ok(None);
      };
      let name = raw_name.unwrap_or_else(|| "Untitled Workspace".to_owned());
      let name_contains_domain = server_domain::content_policy::contains_url_or_domain(&name);
      let avatar = match avatar_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty() && server_blob::validate_blob_key(k).is_ok())
      {
        Some(key) => match self.state.blobs.get_blob(workspace_id, key).await {
          Ok(Some((record, bytes))) if !bytes.is_empty() => Some(server_mail::InlineAttachment {
            content_id: "workspaceAvatar".to_owned(),
            content_type: record.mime,
            data: bytes,
          }),
          _ => None,
        },
        None => None,
      };
      Ok(Some(server_mail::ResolvedWorkspaceMailMeta {
        name,
        avatar,
        name_contains_domain,
      }))
    })
  }
}

struct DynamicMailWorkerConfig {
  primary: SmtpMailer,
  fallback: Option<SmtpMailer>,
  fallback_domains: Vec<String>,
  batch_size: i64,
  lease_ms: i64,
}

async fn load_dynamic_mailers(
  app_config: &AppConfigService,
  startup_smtp: Option<&SmtpConfig>,
) -> Result<Option<DynamicMailWorkerConfig>, server_types::DomainError> {
  let mailer_cfg = app_config.get_internal_mailer_config().await?;
  let batch_size = mailer_cfg
    .pointer("/deliveryWorker/batchSize")
    .and_then(|v| v.as_i64())
    .filter(|&n| n > 0)
    .unwrap_or(50)
    .clamp(1, 500);
  let lease_ms = mailer_cfg
    .pointer("/deliveryWorker/leaseMs")
    .and_then(|v| v.as_i64())
    .filter(|&n| n >= 2_000)
    .unwrap_or(120_000);
  let smtp_timeout = Duration::from_millis((lease_ms.saturating_sub(1000)).clamp(1_000, 30_000) as u64);
  let raw_smtp = mailer_cfg.get("SMTP");
  let mut cfg = startup_smtp.cloned().unwrap_or_else(|| SmtpConfig {
    port: 465,
    sender: "AFFiNE <noreply@affine.pro>".to_owned(),
    ..SmtpConfig::default()
  });
  if let Some(obj) = raw_smtp.and_then(|v| v.as_object()) {
    if let Some(v) = obj.get("host").and_then(|v| v.as_str()) {
      cfg.host = v.trim().to_owned();
    }
    if let Some(v) = obj
      .get("port")
      .and_then(|v| v.as_u64())
      .and_then(|n| u16::try_from(n).ok())
      .filter(|&p| p > 0)
    {
      cfg.port = v;
    }
    if let Some(v) = obj.get("name").and_then(|v| v.as_str()) {
      cfg.name = v.to_owned();
    }
    if let Some(v) = obj.get("username").and_then(|v| v.as_str()) {
      cfg.username = v.to_owned();
    }
    if let Some(v) = obj.get("password").and_then(|v| v.as_str()) {
      cfg.password = v.to_owned();
    }
    if let Some(v) = obj.get("ignoreTLS").and_then(|v| v.as_bool()) {
      cfg.ignore_tls = v;
    }
    if let Some(v) = obj
      .get("sender")
      .and_then(|v| v.as_str())
      .filter(|s| !s.trim().is_empty())
    {
      cfg.sender = v.to_owned();
    }
  }
  if cfg.host.trim().is_empty() {
    return Ok(None);
  }
  let primary = match SmtpMailer::with_timeout(&cfg, smtp_timeout) {
    Ok(mailer) => mailer,
    Err(err) => {
      tracing::warn!(error = %err, "invalid dynamic primary SMTP configuration");
      return Ok(None);
    }
  };
  let fallback = mailer_cfg
    .get("fallbackSMTP")
    .and_then(|v| serde_json::from_value::<SmtpConfig>(v.clone()).ok())
    .filter(|c| !c.host.trim().is_empty())
    .and_then(|mut c| {
      if c.port == 0 {
        c.port = 465;
      }
      if c.sender.trim().is_empty() {
        c.sender = cfg.sender.clone();
      }
      match SmtpMailer::with_timeout(&c, smtp_timeout) {
        Ok(mailer) => Some(mailer),
        Err(err) => {
          tracing::warn!(error = %err, "invalid dynamic fallback SMTP configuration");
          None
        }
      }
    });
  let fallback_domains = mailer_cfg
    .get("fallbackDomains")
    .and_then(|v| v.as_array())
    .map(|arr| {
      arr
        .iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect::<Vec<_>>()
    })
    .unwrap_or_default();
  Ok(Some(DynamicMailWorkerConfig {
    primary,
    fallback,
    fallback_domains,
    batch_size,
    lease_ms,
  }))
}

async fn spawn_dynamic_mail_delivery_worker(
  supervisor: &WorkerSupervisor,
  state: Arc<AppState>,
  base_url: String,
  startup_smtp: Option<SmtpConfig>,
) {
  let worker_id = format!("mail-delivery-{}-{}", std::process::id(), uuid::Uuid::new_v4());
  supervisor
    .spawn(move |shutdown| async move {
      // Align with v0.27.5 `@Cron(EVERY_MINUTE)` using a minute-boundary interval ticker.
      let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
      let delay_ms = (60_000 - (now_ms % 60_000)).max(1);
      let mut ticker = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_millis(delay_ms),
        Duration::from_secs(60),
      );
      ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
      let mut last_gen: Option<u64> = None;
      let mut cached_mailers: Option<DynamicMailWorkerConfig> = None;
      let ws_resolver = AffineWorkspaceMailResolver {
        state: Arc::clone(&state),
      };
      let external_templates = state.extension.mail_template_spi();
      loop {
        tokio::select! {
          () = shutdown.cancelled() => break,
          _ = ticker.tick() => {
            let current_gen = state.app_config.current_generation();
            if last_gen != Some(current_gen) {
              match load_dynamic_mailers(&state.app_config, startup_smtp.as_ref()).await {
                Ok(loaded) => {
                  cached_mailers = loaded;
                  last_gen = Some(current_gen);
                }
                Err(err) => {
                  tracing::warn!(error = %err, "failed to load dynamic mailer configuration; will retry on next tick");
                }
              }
            }
            if let Some(cfg) = cached_mailers.as_ref() {
              let opts = MailDeliveryOptions {
                base_url: &base_url,
                fallback_mailer: cfg.fallback.as_ref(),
                fallback_domains: cfg.fallback_domains.as_slice(),
                workspace_resolver: Some(&ws_resolver),
                external_templates: external_templates.as_deref(),
              };
              if let Err(err) =
                process_ready_mail_deliveries_with_options(
                  state.db.pool(),
                  &cfg.primary,
                  &worker_id,
                  cfg.batch_size,
                  cfg.lease_ms,
                  &opts,
                )
                .await
              {
                tracing::warn!(error = %err, "mail delivery worker tick failed");
              }
            }
          }
        }
      }
    })
    .await;
}

/// Binds the TCP listener (supporting `--port 0`), runs startup schema & keyring
/// readiness checks, and serves until `shutdown` is cancelled, then shuts down
/// `SyncServer` and drains the [`WorkerSupervisor`].
pub async fn serve_with_extension(
  cli: ServerCli,
  ext: Arc<dyn ServerExtension>,
  shutdown: CancellationToken,
) -> Result<RunningServer, ServerError> {
  serve_with_extension_and_init(cli, ext, shutdown, |_| async { Ok(()) }).await
}

/// Message printed and returned when the default self-hosted binary
/// finds a license that has not expired in `installed_licenses`.
pub const OSS_COMMERCIAL_LICENSE_GUARD_MESSAGE: &str =
  "An active license is installed on this database, and this server build does not support it.";

/// Refuses to start the default self-hosted binary on a database that holds a
/// license without an expiry or with a future expiry. It reads only the expiry
/// and runs before any DDL. A database without the table passes.
pub async fn check_oss_commercial_license_downgrade_guard(db: &ServerDb) -> Result<(), ServerError> {
  let check_failed = |err: sqlx::Error| ServerError::InvalidConfig(format!("check installed_licenses: {err}"));
  let table_exists: bool = sqlx::query_scalar("SELECT to_regclass('public.installed_licenses') IS NOT NULL")
    .fetch_one(db.pool())
    .await
    .map_err(check_failed)?;
  if !table_exists {
    return Ok(());
  }
  let has_active_license: bool = sqlx::query_scalar(
    "SELECT EXISTS (SELECT 1 FROM public.installed_licenses \
     WHERE expired_at IS NULL OR expired_at > clock_timestamp())",
  )
  .fetch_one(db.pool())
  .await
  .map_err(check_failed)?;
  if has_active_license {
    tracing::error!("{OSS_COMMERCIAL_LICENSE_GUARD_MESSAGE}");
    eprintln!("{OSS_COMMERCIAL_LICENSE_GUARD_MESSAGE}");
    return Err(ServerError::InvalidConfig(
      OSS_COMMERCIAL_LICENSE_GUARD_MESSAGE.to_owned(),
    ));
  }
  Ok(())
}

/// Runs database schema and native component migrations under the advisory lock
/// and closes the connection pool cleanly (`affine-server migrate`).
pub async fn run_migrate(cli: &ServerCli) -> Result<server_db::SchemaReadiness, ServerError> {
  if cli.database_url.trim().is_empty() {
    return Err(ServerError::InvalidConfig(
      "DATABASE_URL / --database-url is required".into(),
    ));
  }
  let home = load_home_config_file(cli.config_path.as_deref())?;
  let deployment_mode = merge_deployment_mode(&home.0, cli.deployment_mode)?;
  let channel = cli.effective_channel();
  let db = ServerDb::connect(DbConfig {
    database_url: cli.database_url.clone(),
    channel,
    role: ServerRole::Allinone,
    selfhosted: matches!(deployment_mode, DeploymentMode::Selfhosted),
    max_connections: cli.db_max_connections,
    statement_timeout_ms: cli.db_statement_timeout_ms,
    tier_permits: [16, 8, 4, 2],
  })
  .await?;
  let readiness = db.migrate_schema().await;
  db.pool().close().await;
  readiness.map_err(ServerError::from)
}

async fn run_migrate_with_extension(
  cli: &ServerCli,
  ext: &dyn ServerExtension,
) -> Result<server_db::SchemaReadiness, ServerError> {
  if cli.database_url.trim().is_empty() {
    return Err(ServerError::InvalidConfig(
      "DATABASE_URL / --database-url is required".into(),
    ));
  }
  let home = load_home_config_file(cli.config_path.as_deref())?;
  let deployment_mode = merge_deployment_mode(&home.0, cli.deployment_mode)?;
  if deployment_mode == DeploymentMode::Cloud && !ext.allows_cloud_deployment() {
    return Err(ServerError::InvalidConfig(
      "the community affine-server does not start in the cloud deployment mode".into(),
    ));
  }
  let channel = cli.effective_channel();
  let db = ServerDb::connect(DbConfig {
    database_url: cli.database_url.clone(),
    channel,
    role: ServerRole::Allinone,
    selfhosted: matches!(deployment_mode, DeploymentMode::Selfhosted),
    max_connections: cli.db_max_connections,
    statement_timeout_ms: cli.db_statement_timeout_ms,
    tier_permits: [16, 8, 4, 2],
  })
  .await?;
  if deployment_mode == DeploymentMode::Selfhosted
    && !ext.is_selfhosted_pro()
    && let Err(err) = check_oss_commercial_license_downgrade_guard(&db).await
  {
    db.pool().close().await;
    return Err(err);
  }
  let readiness = db.migrate_schema().await;
  db.pool().close().await;
  readiness.map_err(ServerError::from)
}

/// Like [`serve_with_extension`], but executes `before_serve(&built)` after
/// startup schema and signing-key readiness checks and before `axum::serve`
/// begins accepting requests.
pub async fn serve_with_extension_and_init<F, Fut>(
  cli: ServerCli,
  ext: Arc<dyn ServerExtension>,
  shutdown: CancellationToken,
  before_serve: F,
) -> Result<RunningServer, ServerError>
where
  F: FnOnce(&BuiltServer) -> Fut,
  Fut: std::future::Future<Output = Result<(), ServerError>>,
{
  serve(cli, ext, shutdown, before_serve).await
}

/// Reads the config file once, enforces the edition's Cloud deployment gate
/// via [`ServerExtension::allows_cloud_deployment`], then binds and serves.
async fn serve<F, Fut>(
  cli: ServerCli,
  ext: Arc<dyn ServerExtension>,
  shutdown: CancellationToken,
  before_serve: F,
) -> Result<RunningServer, ServerError>
where
  F: FnOnce(&BuiltServer) -> Fut,
  Fut: std::future::Future<Output = Result<(), ServerError>>,
{
  if cli.database_url.trim().is_empty() {
    return Err(ServerError::InvalidConfig(
      "DATABASE_URL / --database-url is required".into(),
    ));
  }
  let home = load_home_config_file(cli.config_path.as_deref())?;
  let deployment_mode = merge_deployment_mode(&home.0, cli.deployment_mode)?;
  if deployment_mode == DeploymentMode::Cloud && !ext.allows_cloud_deployment() {
    return Err(ServerError::InvalidConfig(
      "the community affine-server does not start in the cloud deployment mode".into(),
    ));
  }
  let bind_addr = cli.effective_listen_addr(&home.1)?;
  let listener = TcpListener::bind(bind_addr).await?;
  let local_addr = listener.local_addr()?;

  let built =
    build_server_with_bound_port(&cli, Arc::clone(&ext), shutdown.clone(), Some(local_addr.port()), home).await?;
  if !cli.skip_schema_check {
    built
      .state
      .init_blob_storage_from_app_config()
      .await
      .map_err(|e| ServerError::InvalidConfig(format!("invalid blob storage app_config: {e}")))?;
    if matches!(
      built.role,
      ServerRole::Allinone | ServerRole::Front | ServerRole::Graphql
    ) {
      built.state.auth.ensure_signing_keys().await?;
    }
    if matches!(built.role, ServerRole::Allinone | ServerRole::Worker)
      && let Err(error) = built.state.search.initialize().await
    {
      tracing::error!(%error, "Search initialization failed");
    }
  } else {
    built
      .state
      .init_blob_storage_from_app_config_for_boot(true)
      .await
      .map_err(|e| ServerError::InvalidConfig(format!("invalid blob storage app_config: {e}")))?;
  }

  before_serve(&built).await?;

  if built.state.redis.is_some() {
    let cfg_state = Arc::clone(&built.state);
    built
      .supervisor
      .spawn(move |shutdown| async move {
        let stop = Arc::new(tokio::sync::Notify::new());
        let stop_sub = Arc::clone(&stop);
        tokio::select! {
          () = shutdown.cancelled() => {
            stop.notify_waiters();
          }
          () = cfg_state.run_blob_storage_config_subscriber(stop_sub) => {}
        }
      })
      .await;
  }

  if matches!(built.role, ServerRole::Allinone | ServerRole::Worker) {
    built.state.search.spawn_worker_loop(&built.supervisor).await;
    let cleanup_auth = built.state.auth.clone();
    let cleanup_state = Arc::clone(&built.state);
    server_worker::spawn_locked_periodic_task(
      &built.supervisor,
      built.session_mutex.clone(),
      "auth:cleanup:expired-sessions",
      "session-cleanup",
      Duration::from_secs(3600),
      300,
      move |lease_cancel| {
        let auth = cleanup_auth.clone();
        let state = Arc::clone(&cleanup_state);
        async move {
          let fallback = state.config.load().refresh_retention_secs;
          let effective_cfg = match state.app_config.get_effective_app_config().await {
            Ok(cfg) => cfg,
            Err(err) => {
              tracing::warn!(
                error = %err,
                "skipping expired session cleanup tick: failed to load effective app config"
              );
              return;
            }
          };
          let retention_secs = server_domain::auth::parse_refresh_retention_secs(
            effective_cfg.pointer("/auth/token/refreshRetention"),
            fallback,
          );
          if let Err(err) = auth
            .cleanup_expired_sessions_cancellable(1_000, 100, retention_secs, || lease_cancel.is_cancelled())
            .await
          {
            tracing::warn!(error = %err, "expired session cleanup tick failed");
          }
        }
      },
    )
    .await;

    let compactor_db = built.state.db.clone();
    let compactor_quota = built.state.extension.quota_gate();
    let compactor_gauge = Arc::clone(&built.state.pending_doc_updates_gauge);
    server_worker::spawn_locked_periodic_task(
      &built.supervisor,
      built.session_mutex.clone(),
      "doc:compactor:pending-updates",
      "doc-compactor",
      Duration::from_secs(60),
      120,
      move |lease_cancel| {
        let db = compactor_db.clone();
        let quota = Arc::clone(&compactor_quota);
        let gauge = Arc::clone(&compactor_gauge);
        async move {
          if let Err(err) = server_worker::maintenance::record_pending_doc_updates_count(&db, &gauge).await {
            tracing::warn!(error = %err, "failed to record pending doc updates count");
          }
          if let Err(err) =
            server_domain::histories::compact_pending_docs_batch(&db, quota.as_ref(), 100, 500, 600_000, || {
              lease_cancel.is_cancelled()
            })
            .await
          {
            tracing::warn!(error = %err, "doc compaction tick failed");
          }
          if let Err(err) = server_worker::maintenance::record_pending_doc_updates_count(&db, &gauge).await {
            tracing::warn!(error = %err, "failed to record pending doc updates count");
          }
        }
      },
    )
    .await;

    let hk_state = Arc::clone(&built.state);
    server_worker::spawn_locked_periodic_task(
      &built.supervisor,
      built.session_mutex.clone(),
      "housekeeping:expired-records",
      "housekeeping",
      Duration::from_secs(1800),
      300,
      move |lease_cancel| {
        let state = Arc::clone(&hk_state);
        async move {
          if !lease_cancel.is_cancelled()
            && let Err(err) = server_domain::histories::cleanup_expired_snapshot_histories(&state.db, 1_000).await
          {
            tracing::warn!(error = %err, "expired snapshot_histories cleanup failed");
          }
          if !lease_cancel.is_cancelled()
            && let Err(err) =
              server_worker::maintenance::cleanup_expired_runtime_housekeeping(&state.db, 1_000, &lease_cancel).await
          {
            tracing::warn!(error = %err, "expired runtime housekeeping failed");
          }
        }
      },
    )
    .await;

    for (lock, name, every, ttl) in [
      ("doc:lifecycle-migrations", "doc-lifecycle", 30_u64, 120_u64),
      ("notification:housekeeping", "notification-housekeeping", 3600, 300),
      ("mail:housekeeping", "mail-housekeeping", 300, 180),
    ] {
      let state = Arc::clone(&built.state);
      let mtx = built.session_mutex.clone();
      server_worker::spawn_locked_periodic_task(
        &built.supervisor,
        mtx,
        lock,
        name,
        Duration::from_secs(every),
        ttl,
        move |c| {
          let state = Arc::clone(&state);
          async move {
            use server_worker::maintenance as m;
            let res: Result<(), server_types::DomainError> = match name {
              "doc-lifecycle" => {
                m::advance_workspace_lifecycle_migrations(&state.db, 100, Some(state.invalidation.as_ref()), &c)
                  .await
                  .map(|_| ())
              }
              "notification-housekeeping" => {
                m::cleanup_expired_notifications(&state.db, 365, 1_000, Some(state.event_bus.as_ref()), &c)
                  .await
                  .map(|_| ())
              }
              "mail-housekeeping" => {
                let raw = state
                  .app_config
                  .get_raw_config_value("mailer.deliveryWorker.retentionDays")
                  .await;
                let retention = raw
                  .ok()
                  .flatten()
                  .and_then(|v| i32::try_from(v.as_i64()?).ok())
                  .unwrap_or(30);
                m::cleanup_mail_deliveries_and_skip_disabled(&state.db, retention, 1_000, &c)
                  .await
                  .map(|_| ())
              }
              _ => Ok(()),
            };
            if let Err(err) = res {
              tracing::warn!(task = name, error = %err, "periodic maintenance task failed");
            }
          }
        },
      )
      .await;
    }

    let storage_state = Arc::clone(&built.state);
    server_worker::spawn_locked_periodic_task(
      &built.supervisor,
      built.session_mutex.clone(),
      "storage:orphan-reconcile",
      "storage-reconcile",
      Duration::from_secs(60),
      300,
      move |lease_cancel| {
        let state = Arc::clone(&storage_state);
        async move {
          let cancelled = || lease_cancel.is_cancelled();
          if !cancelled()
            && let Err(err) = state.blobs.cleanup_expired_reservations(1_000, &cancelled).await
          {
            tracing::warn!(error = %err, "expired storage reservation cleanup failed");
          }
          if !cancelled()
            && let Err(err) = state.blobs.reconcile_storage_orphans(250, &cancelled).await
          {
            tracing::warn!(error = %err, "storage orphan reconciliation failed");
          }
        }
      },
    )
    .await;

    let cal_svc = built.state.calendar.clone();
    server_worker::spawn_locked_periodic_task(
      &built.supervisor,
      built.session_mutex.clone(),
      "calendar:sync-poll",
      "calendar-sync",
      Duration::from_secs(60),
      120,
      move |lease_cancel| {
        let svc = cal_svc.clone();
        async move {
          if !lease_cancel.is_cancelled()
            && let Err(err) = server_domain::calendar::sync::poll_due_calendar_subscriptions(&svc).await
          {
            tracing::warn!(error = %err, "calendar sync poll tick failed");
          }
        }
      },
    )
    .await;
  }

  if matches!(built.role, ServerRole::Allinone | ServerRole::Worker) {
    let startup_smtp = cli
      .mailer_host
      .as_deref()
      .map(str::trim)
      .filter(|s| !s.is_empty())
      .map(|host| SmtpConfig {
        name: cli.mailer_servername.clone().unwrap_or_default(),
        host: host.to_owned(),
        port: cli.mailer_port.unwrap_or(465),
        username: cli.mailer_user.clone().unwrap_or_default(),
        password: cli.mailer_password.clone().unwrap_or_default(),
        ignore_tls: cli.mailer_ignore_tls,
        sender: cli
          .mailer_sender
          .clone()
          .filter(|s| !s.trim().is_empty())
          .unwrap_or_else(|| "AFFiNE <noreply@affine.pro>".to_owned()),
      });
    spawn_dynamic_mail_delivery_worker(
      &built.supervisor,
      Arc::clone(&built.state),
      built.state.config.load().external_url.clone(),
      startup_smtp,
    )
    .await;
  }

  built
    .state
    .configure_metrics_listener(bind_addr.ip(), cli.metrics_port, true);
  let metrics_addr = match built.state.reconcile_metrics_listener().await {
    Ok(a) => a,
    Err(e) if cli.skip_schema_check => {
      tracing::warn!(error = %e, "metrics reconcile skipped");
      None
    }
    Err(e) => return Err(e.into()),
  };

  if built.role == ServerRole::Graphql
    && let Some(redis) = built.state.redis.clone()
    && let Some(copilot) = built.state.extension.copilot_realtime_spi()
  {
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    built
      .supervisor
      .spawn(move |shutdown| async move {
        tokio::select! {
          () = shutdown.cancelled() => {}
          () = server_sync::eventbus::run_copilot_event_subscriber(redis, copilot, ready_tx) => {}
        }
      })
      .await;
    let _ = tokio::time::timeout(Duration::from_secs(3), ready_rx).await;
  }

  tracing::info!(
    addr = %local_addr,
    role = ?built.role,
    edition = built.state.extension.edition_name(),
    "affine-server listening"
  );

  let state_ret = Arc::clone(&built.state);
  let state_shutdown = Arc::clone(&built.state);
  let supervisor_ret = built.supervisor.clone();
  let session_mutex_ret = built.session_mutex.clone();
  let shutdown_ret = shutdown.clone();

  let supervisor_task = built.supervisor;
  let sync_server = built.sync_server;
  let sync_engine = sync_server.as_ref().map(|s| Arc::clone(s.engine()));
  let router = built.router;

  let join_handle = tokio::spawn(async move {
    let serve_res = axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
      .with_graceful_shutdown(async move {
        shutdown.cancelled().await;
        if let Some(engine) = sync_engine {
          engine.close_all_sessions().await;
        }
      })
      .await;
    if let Some(sync) = sync_server {
      sync.shutdown().await;
    }
    let released = supervisor_task.drain(Duration::from_secs(5)).await;
    state_shutdown.stop_metrics_listener().await;
    tracing::info!(released_locks = released, "affine-server drained");
    serve_res.map_err(ServerError::Io)
  });

  Ok(RunningServer {
    addr: local_addr,
    metrics_addr,
    state: state_ret,
    supervisor: supervisor_ret,
    session_mutex: session_mutex_ret,
    shutdown: shutdown_ret,
    join_handle,
  })
}

/// Top-level CLI entrypoint for any `ServerExtension`.
pub async fn build_app_and_serve(cli: ServerCli, ext: Arc<dyn ServerExtension>) -> Result<(), ServerError> {
  serve_until_shutdown(cli, ext).await
}

/// Entrypoint of the community `affine-server` binary. It rejects the cloud
/// deployment mode before it binds a port.
pub async fn build_app_and_serve_community(cli: ServerCli) -> Result<(), ServerError> {
  serve_until_shutdown(cli, Arc::new(server_spi::CommunityExtension::new())).await
}

async fn serve_until_shutdown(cli: ServerCli, ext: Arc<dyn ServerExtension>) -> Result<(), ServerError> {
  if matches!(cli.command, Some(ServerCommand::Migrate)) {
    let readiness = run_migrate_with_extension(&cli, ext.as_ref()).await?;
    tracing::info!(?readiness, "affine-server migrate completed");
    return Ok(());
  }

  let shutdown = CancellationToken::new();
  let running = serve(cli, ext, shutdown.clone(), |_| async { Ok(()) }).await?;
  println!("AFFINE_SERVER_LISTENING={}", running.addr);

  let signal_token = shutdown.clone();
  tokio::spawn(async move {
    wait_for_shutdown_signal().await;
    tracing::info!("shutdown signal received");
    signal_token.cancel();
  });

  match running.join_handle.await {
    Ok(res) => res,
    Err(err) => Err(ServerError::Io(std::io::Error::other(err.to_string()))),
  }
}

async fn wait_for_shutdown_signal() {
  let ctrl_c = async {
    let _ = tokio::signal::ctrl_c().await;
  };

  #[cfg(unix)]
  let terminate = async {
    if let Ok(mut sigterm) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
      sigterm.recv().await;
    } else {
      std::future::pending::<()>().await;
    }
  };

  #[cfg(not(unix))]
  let terminate = std::future::pending::<()>();

  tokio::select! {
    () = ctrl_c => {}
    () = terminate => {}
  }
}

#[cfg(test)]
mod tests {
  use std::net::Ipv4Addr;

  use super::*;

  fn cli_with_role(role: Option<RoleArg>) -> ServerCli {
    ServerCli {
      role,
      listen_addr: Some("127.0.0.1".into()),
      port: 0,
      database_url: "postgres://localhost/affine".into(),
      channel: Some("canary".into()),
      db_max_connections: 4,
      skip_schema_check: true,
      ..ServerCli::default()
    }
  }

  #[test]
  fn merge_deployment_mode_prefers_config_file_type_over_cli() {
    for (file_type, cli_mode, expected) in [
      (None, DeploymentModeArg::Selfhosted, DeploymentMode::Selfhosted),
      (None, DeploymentModeArg::Cloud, DeploymentMode::Cloud),
      (Some("affine"), DeploymentModeArg::Selfhosted, DeploymentMode::Cloud),
      (Some("cloud"), DeploymentModeArg::Selfhosted, DeploymentMode::Cloud),
      (Some(" CLOUD "), DeploymentModeArg::Selfhosted, DeploymentMode::Cloud),
      (
        Some(" selfhosted "),
        DeploymentModeArg::Cloud,
        DeploymentMode::Selfhosted,
      ),
    ] {
      let file_cfg = AffineConfigFile {
        deployment: Some(AffineConfigFileDeployment {
          deployment_type: file_type.map(str::to_owned),
        }),
        ..AffineConfigFile::default()
      };
      assert_eq!(
        merge_deployment_mode(&file_cfg, cli_mode).unwrap(),
        expected,
        "{file_type:?} {cli_mode:?}"
      );
    }

    let bogus = AffineConfigFile {
      deployment: Some(AffineConfigFileDeployment {
        deployment_type: Some("bogus".to_owned()),
      }),
      ..AffineConfigFile::default()
    };
    assert!(matches!(
      merge_deployment_mode(&bogus, DeploymentModeArg::Selfhosted),
      Err(ServerError::InvalidConfig(msg)) if msg.contains("bogus")
    ));
  }

  #[test]
  fn affine_server_host_domain_and_listen_addr_are_decoupled() {
    let cli = ServerCli::try_parse_from([
      "affine-server",
      "--database-url",
      "postgres://localhost/affine",
      "--host",
      "affine.example.com",
      "--https=true",
    ])
    .expect("domain AFFINE_SERVER_HOST must parse cleanly");
    assert_eq!(cli.host.as_deref(), Some("affine.example.com"));
    assert_eq!(cli.https, Some(true));
    assert_eq!(
      cli.effective_listen_addr(&serde_json::Value::Null).unwrap(),
      SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 3010)
    );
    assert_eq!(
      synthesize_external_url(true, "beta.affine.pro", 3010, ""),
      "https://beta.affine.pro"
    );
    assert_eq!(
      synthesize_external_url(true, "beta.affine.pro", 41234, "/affine"),
      "https://beta.affine.pro/affine"
    );
    assert_eq!(
      synthesize_external_url(false, "localhost", 3010, ""),
      "http://localhost:3010"
    );
    assert_eq!(
      synthesize_external_url(false, "127.0.0.1", 3010, ""),
      "http://127.0.0.1:3010"
    );
    assert_eq!(synthesize_external_url(true, "::1", 3010, ""), "https://[::1]:3010");

    let cli_with_sock = ServerCli::try_parse_from([
      "affine-server",
      "--database-url",
      "postgres://localhost/affine",
      "--host",
      "affine.example.com",
      "--listen-addr",
      "127.0.0.1:4010",
    ])
    .unwrap();
    assert_eq!(
      cli_with_sock.effective_listen_addr(&serde_json::Value::Null).unwrap(),
      SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 4010)
    );

    let migrate_cli = ServerCli::try_parse_from([
      "affine-server",
      "migrate",
      "--database-url",
      "postgres://localhost/affine",
      "--server-version",
      "0.27.6",
      "--channel",
      "beta",
    ])
    .expect("migrate subcommand must parse with version and channel");
    assert_eq!(migrate_cli.command, Some(ServerCommand::Migrate));
    assert_eq!(migrate_cli.effective_server_version(), "0.27.6");
    assert_eq!(migrate_cli.effective_channel(), "beta");

    let empty_version_cli = ServerCli::try_parse_from([
      "affine-server",
      "--database-url",
      "postgres://localhost/affine",
      "--server-version",
      "",
    ])
    .unwrap();
    assert_eq!(empty_version_cli.effective_server_version(), DEFAULT_SERVER_VERSION);
  }

  #[test]
  fn resolve_role_supports_explicit_flag_server_flavor_fallback_and_rejects_unknown() {
    // Explicit --role / AFFINE_SERVER_ROLE overrides SERVER_FLAVOR.
    assert_eq!(
      cli_with_role(Some(RoleArg::Graphql))
        .resolve_role_with_flavor(Some("worker"))
        .unwrap(),
      ServerRole::Graphql
    );

    // Fallback to SERVER_FLAVOR when --role is unset.
    for (raw, expected) in [
      (None, ServerRole::Allinone),
      (Some(""), ServerRole::Allinone),
      (Some("front"), ServerRole::Front),
      (Some("graphql"), ServerRole::Graphql),
      (Some("worker"), ServerRole::Worker),
      (Some("WORKER"), ServerRole::Worker),
      (Some("allinone"), ServerRole::Allinone),
    ] {
      assert_eq!(
        cli_with_role(None).resolve_role_with_flavor(raw).unwrap(),
        expected,
        "SERVER_FLAVOR={raw:?}"
      );
    }

    // Cloud deployment requires an explicit split role and rejects allinone or missing role.
    assert!(matches!(
      cli_with_role(None).resolve_role_for_deployment_with_flavor(DeploymentMode::Cloud, None),
      Err(ServerError::InvalidConfig(_))
    ));
    assert!(matches!(
      cli_with_role(Some(RoleArg::Allinone)).resolve_role_for_deployment_with_flavor(DeploymentMode::Cloud, None),
      Err(ServerError::InvalidConfig(_))
    ));
    assert_eq!(
      cli_with_role(None)
        .resolve_role_for_deployment_with_flavor(DeploymentMode::Cloud, Some("graphql"))
        .unwrap(),
      ServerRole::Graphql
    );

    // Removed "script" and unknown SERVER_FLAVOR fail fast with InvalidConfig.
    for bad in ["script", "bogus"] {
      let err = cli_with_role(None)
        .resolve_role_with_flavor(Some(bad))
        .expect_err("invalid SERVER_FLAVOR must fail");
      assert!(
        matches!(err, ServerError::InvalidConfig(ref msg) if msg.contains(bad)),
        "unexpected error for {bad}: {err}"
      );
    }
  }

  #[test]
  fn server_cli_debug_redacts_secrets_and_composes_redis_url() {
    let mut cli = cli_with_role(Some(RoleArg::Allinone));
    cli.database_url = "postgres://admin:super_secret_pg_pw@db.internal:5432/affine".into();
    cli.redis_url = Some("redis://:super_secret_redis_pw@redis.internal:6379/0".into());
    cli.private_key = Some("super_secret_private_key".into());
    cli.mailer_password = Some("super_secret_smtp_pw".into());

    let rendered = format!("{cli:?}");
    for secret in [
      "super_secret_pg_pw",
      "super_secret_redis_pw",
      "super_secret_private_key",
      "super_secret_smtp_pw",
    ] {
      assert!(!rendered.contains(secret), "leaked secret `{secret}`: {rendered}");
    }
    assert!(rendered.contains("[REDACTED]"));

    let mut host_port_cli = cli_with_role(Some(RoleArg::Allinone));
    host_port_cli.redis_server_host = Some("127.0.0.1".into());
    host_port_cli.redis_server_port = Some(6389);
    assert_eq!(
      host_port_cli.effective_redis_url().as_deref(),
      Some("redis://127.0.0.1:6389/0")
    );
  }

  #[tokio::test]
  async fn startup_private_key_keeps_explicit_cloud_key_bytes() {
    let pool = sqlx::postgres::PgPoolOptions::new()
      .connect_lazy("postgres://localhost/unused")
      .unwrap();
    for (file, env, expected) in [
      (Some(" key \n"), Some("environment"), " key \n"),
      (Some(" \n"), Some("environment \n "), "environment \n "),
      (None, Some("environment"), "environment"),
    ] {
      let resolved = resolve_startup_private_key(DeploymentMode::Cloud, &pool, file, env, None)
        .await
        .unwrap();
      assert_eq!(resolved, expected);
    }
  }

  #[tokio::test]
  async fn blank_private_key_fails_fast_on_cloud_http_roles() {
    let mut cli = cli_with_role(Some(RoleArg::Graphql));
    cli.deployment_mode = DeploymentModeArg::Cloud;
    cli.private_key = Some("   ".into());
    let err = match build_server(
      &cli,
      Arc::new(server_spi::CommunityExtension::new()),
      CancellationToken::new(),
    )
    .await
    {
      Ok(_) => panic!("expected InvalidConfig for blank AFFINE_PRIVATE_KEY"),
      Err(err) => err,
    };
    assert!(matches!(err, ServerError::InvalidConfig(_)), "got {err:?}");
  }

  #[test]
  fn effective_runtime_flags_uses_node_env_for_dev_mode_not_channel() {
    let (dev_channel, dev_mode) = effective_runtime_flags(None, Some("development"));
    assert_eq!(dev_channel, "canary");
    assert!(dev_mode);
    let dev_matrix =
      server_http::RouteMountMatrix::for_mode_and_role(DeploymentMode::Cloud, dev_mode, ServerRole::Allinone);
    assert!(!dev_matrix.worker_proxy);
    assert!(!dev_matrix.selfhost_setup);

    let selfhost_matrix =
      server_http::RouteMountMatrix::for_mode_and_role(DeploymentMode::Selfhosted, false, ServerRole::Allinone);
    assert!(selfhost_matrix.worker_proxy);
    assert!(selfhost_matrix.selfhost_setup);

    let (prod_channel, prod_dev_mode) = effective_runtime_flags(Some("dev"), Some("production"));
    assert_eq!(prod_channel, "dev");
    assert!(!prod_dev_mode);
    let prod_matrix =
      server_http::RouteMountMatrix::for_mode_and_role(DeploymentMode::Cloud, prod_dev_mode, ServerRole::Allinone);
    assert!(!prod_matrix.worker_proxy);
    assert!(!prod_matrix.selfhost_setup);
  }

  #[tokio::test]
  async fn sync_router_mounts_under_server_path_prefix() {
    use axum::routing::get;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let fake_sync = Router::new().route("/socket.io/", get(|| async { "ok" }));
    let nested = mount_router_with_server_path(fake_sync, "/affine");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
      let _ = axum::serve(listener, nested).await;
    });

    let get_status = |path: &str| {
      let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
      async move {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut buf = String::new();
        stream.read_to_string(&mut buf).await.unwrap();
        buf.lines().next().unwrap_or("").to_owned()
      }
    };

    let prefixed_line = get_status("/affine/socket.io/?EIO=4&transport=polling").await;
    assert!(prefixed_line.contains(" 200 "), "got: {prefixed_line}");

    let root_line = get_status("/socket.io/?EIO=4&transport=polling").await;
    assert!(root_line.contains(" 200 "), "got: {root_line}");
    server.abort();
  }

  #[derive(Default)]
  struct RecordingCopilotRealtimeSpi {
    calls: std::sync::Mutex<Vec<String>>,
    call_recorded: tokio::sync::Notify,
  }

  impl RecordingCopilotRealtimeSpi {
    fn record(&self, call: impl Into<String>) {
      self.calls.lock().unwrap().push(call.into());
      self.call_recorded.notify_one();
    }

    fn take_calls(&self) -> Vec<String> {
      std::mem::take(&mut *self.calls.lock().unwrap())
    }
  }

  #[async_trait::async_trait]
  impl server_spi::CopilotRealtimeSpi for RecordingCopilotRealtimeSpi {
    async fn get_transcript_task(
      &self,
      _user_id: &str,
      _workspace_id: &str,
      _blob_id: Option<&str>,
      _task_id: Option<&str>,
    ) -> Result<serde_json::Value, DomainError> {
      self.record("get_transcript_task");
      Ok(serde_json::Value::Null)
    }

    async fn retry_transcript_task(
      &self,
      _user_id: &str,
      _workspace_id: &str,
      _task_id: &str,
    ) -> Result<serde_json::Value, DomainError> {
      self.record("retry_transcript_task");
      Ok(serde_json::Value::Null)
    }

    async fn authorize_transcript_task(
      &self,
      _user_id: &str,
      _workspace_id: &str,
      _task_id: &str,
    ) -> Result<(), DomainError> {
      self.record("authorize_transcript_task");
      Ok(())
    }

    async fn get_embedding_progress(
      &self,
      _user_id: &str,
      _workspace_id: &str,
    ) -> Result<serde_json::Value, DomainError> {
      self.record("get_embedding_progress");
      Ok(serde_json::Value::Null)
    }

    async fn authorize_embedding_progress(&self, _user_id: &str, _workspace_id: &str) -> Result<(), DomainError> {
      self.record("authorize_embedding_progress");
      Ok(())
    }

    async fn delegated_editor_upsert(
      &self,
      _user_id: &str,
      _connection_id: &str,
      _input: serde_json::Value,
    ) -> Result<serde_json::Value, DomainError> {
      self.record("delegated_editor_upsert");
      Ok(serde_json::Value::Null)
    }

    async fn delegated_editor_release(
      &self,
      _user_id: &str,
      _input: serde_json::Value,
    ) -> Result<serde_json::Value, DomainError> {
      self.record("delegated_editor_release");
      Ok(serde_json::Value::Null)
    }

    async fn delegated_tool_respond(
      &self,
      _user_id: &str,
      _input: serde_json::Value,
    ) -> Result<serde_json::Value, DomainError> {
      self.record("delegated_tool_respond");
      Ok(serde_json::Value::Null)
    }

    fn on_remote_delegated_lease_upserted(&self, _payload: serde_json::Value) {
      self.record("on_remote_delegated_lease_upserted");
    }

    fn on_remote_delegated_lease_released(&self, _payload: serde_json::Value) {
      self.record("on_remote_delegated_lease_released");
    }

    fn on_remote_delegated_tool_responded(&self, _payload: serde_json::Value) {
      self.record("on_remote_delegated_tool_responded");
    }

    fn on_connection_disconnected(&self, connection_id: &str) {
      self.record(format!("on_connection_disconnected:{connection_id}"));
    }
  }

  struct RecordingCopilotExtension(server_spi::CommunityExtension, Arc<RecordingCopilotRealtimeSpi>);

  impl ServerExtension for RecordingCopilotExtension {
    fn edition_name(&self) -> &'static str {
      self.0.edition_name()
    }

    fn quota_gate(&self) -> Arc<dyn server_spi::QuotaGate> {
      self.0.quota_gate()
    }

    fn session_policy(&self) -> Arc<dyn server_spi::SessionPolicyHook> {
      self.0.session_policy()
    }

    fn copilot_policy(&self) -> Arc<dyn server_spi::CopilotPolicySpi> {
      self.0.copilot_policy()
    }

    fn copilot_realtime_spi(&self) -> Option<Arc<dyn server_spi::CopilotRealtimeSpi>> {
      Some(self.1.clone())
    }
  }

  #[test]
  fn graphql_delivers_copilot_events_in_order_during_blob_reload() {
    use test_db_harness::migrations::MigrationSet;
    use test_db_harness::pg::{DEFAULT_LEASE_TTL, PgCluster};
    use test_db_harness::redis::TestRedis;

    let cluster = PgCluster::from_env_or_docker().expect("test postgres cluster");
    let redis = TestRedis::from_env_or_docker().expect("test redis");
    let migrations_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../server/migrations");
    let migrations = MigrationSet::load(&migrations_dir).unwrap();
    let template = cluster.ensure_template(&migrations).unwrap();
    let lease = cluster.lease(&template, DEFAULT_LEASE_TTL).unwrap();

    let runtime = tokio::runtime::Builder::new_multi_thread()
      .enable_all()
      .build()
      .unwrap();
    runtime.block_on(async {
      let spi = Arc::new(RecordingCopilotRealtimeSpi::default());
      let extension = Arc::new(RecordingCopilotExtension(
        server_spi::CommunityExtension::new(),
        spi.clone(),
      ));
      let shutdown = CancellationToken::new();
      let running = serve_with_extension(
        ServerCli {
          role: Some(RoleArg::Graphql),
          port: 0,
          database_url: lease.url().to_owned(),
          redis_url: Some(redis.url().to_owned()),
          private_key: Some("copilot-realtime-test-key".into()),
          skip_schema_check: true,
          ..Default::default()
        },
        extension,
        shutdown.clone(),
      )
      .await
      .unwrap();
      let publisher = RedisEventPublisher::new(redis.url(), "production").unwrap();

      let guard = running.state.blobs.write_reload().await;
      {
        let mut reload = std::pin::pin!(running.state.reload_blob_storage_from_app_config());
        std::future::poll_fn(|cx| {
          use std::future::Future as _;
          assert!(reload.as_mut().poll(cx).is_pending());
          std::task::Poll::Ready(())
        })
        .await;
      }
      let socket_id = uuid::Uuid::new_v4().to_string();
      for (event, payload) in [
        (
          "config.changed.broadcast",
          serde_json::json!({ "keys": ["storages.blob"] }),
        ),
        ("copilot.delegated.editor.upserted", serde_json::json!({})),
        ("copilot.delegated.tool.responded", serde_json::json!({})),
        ("copilot.delegated.editor.released", serde_json::json!({})),
        (
          "realtime.connection.disconnected",
          serde_json::json!({ "connectionId": socket_id }),
        ),
      ] {
        publisher.publish_event(event, payload, None).await.unwrap();
      }
      let delivered = tokio::time::timeout(Duration::from_secs(3), async {
        while spi.calls.lock().unwrap().len() < 4 {
          spi.call_recorded.notified().await;
        }
      })
      .await;
      drop(guard);
      shutdown.cancel();
      running.join_handle.await.unwrap().unwrap();
      delivered.expect("Copilot events must arrive before the reload lock is released");
      assert_eq!(
        spi.take_calls(),
        [
          "on_remote_delegated_lease_upserted".to_owned(),
          "on_remote_delegated_tool_responded".to_owned(),
          "on_remote_delegated_lease_released".to_owned(),
          format!("on_connection_disconnected:{socket_id}"),
        ]
      );
    });
  }

  /// Runs every Copilot realtime operation and returns one result per operation.
  async fn run_copilot_realtime_operations(
    handler: &dyn server_sync::storage::CopilotRealtimeHandler,
  ) -> Vec<(&'static str, Result<(), server_sync::error::SyncError>)> {
    let input = serde_json::json!({});
    vec![
      ("ensure_copilot_enabled", handler.ensure_copilot_enabled().await),
      (
        "get_transcript_task",
        handler.get_transcript_task("u", "w", None, Some("t")).await.map(drop),
      ),
      (
        "retry_transcript_task",
        handler.retry_transcript_task("u", "w", "t").await.map(drop),
      ),
      (
        "authorize_transcript_task",
        handler.authorize_transcript_task("u", "w", "t").await,
      ),
      (
        "get_embedding_progress",
        handler.get_embedding_progress("u", "w").await.map(drop),
      ),
      (
        "authorize_embedding_progress",
        handler.authorize_embedding_progress("u", "w").await,
      ),
      (
        "delegated_editor_upsert",
        handler.delegated_editor_upsert("u", "c", input.clone()).await.map(drop),
      ),
      (
        "delegated_editor_release",
        handler.delegated_editor_release("u", input.clone()).await.map(drop),
      ),
      (
        "delegated_tool_respond",
        handler.delegated_tool_respond("u", input).await.map(drop),
      ),
    ]
  }

  #[test]
  fn copilot_realtime_adapter_follows_copilot_enabled_and_forwards_delegated_events() {
    use test_db_harness::migrations::MigrationSet;
    use test_db_harness::pg::{DEFAULT_LEASE_TTL, PgCluster};

    let cluster = PgCluster::from_env_or_docker().expect("test postgres cluster");
    let migrations_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../server/migrations");
    let migrations = MigrationSet::load(&migrations_dir).expect("load prisma migrations");
    let template = cluster.ensure_template(&migrations).expect("ensure migrated template");
    let lease = cluster
      .lease(&template, DEFAULT_LEASE_TTL)
      .expect("lease test database");
    let db_url = lease.url().to_owned();

    let rt = tokio::runtime::Builder::new_multi_thread()
      .enable_all()
      .build()
      .expect("build tokio runtime");
    rt.block_on(async move {
      let db = ServerDb::connect(DbConfig {
        database_url: db_url,
        channel: "production".into(),
        role: ServerRole::Allinone,
        selfhosted: true,
        max_connections: 4,
        statement_timeout_ms: 10_000,
        tier_permits: [8, 4, 4, 2],
      })
      .await
      .expect("connect db");
      struct StubCopilotRuntime {
        ignore_app_config_enabled: bool,
      }

      #[async_trait::async_trait]
      impl server_spi::CopilotRuntimeSpi for StubCopilotRuntime {
        fn is_enabled(&self) -> bool {
          true
        }

        async fn is_effectively_enabled(&self, app_config_copilot_enabled: bool) -> bool {
          self.ignore_app_config_enabled || app_config_copilot_enabled
        }
      }

      let spi = Arc::new(RecordingCopilotRealtimeSpi::default());
      let adapter_for = |db: &ServerDb, ignore_app_config_enabled: bool| CopilotRealtimeSpiAdapter {
        spi: Arc::clone(&spi) as Arc<dyn server_spi::CopilotRealtimeSpi>,
        copilot_runtime: Arc::new(StubCopilotRuntime {
          ignore_app_config_enabled,
        }),
        app_config: AppConfigService::new(
          db.clone(),
          RuntimeAppConfigBaseline::default(),
          Arc::new(NoopEventPublisher::default()),
        ),
      };

      // The default `copilot.enabled` is `false`. When the runtime follows `copilot.enabled`,
      // every operation fails while it is `false` and reaches the SPI while it is `true`.
      for stored in [None, Some(true), Some(false)] {
        if let Some(enabled) = stored {
          sqlx::query(
            "INSERT INTO app_configs (id, value, created_at, updated_at) VALUES ('copilot.enabled', $1, now(), now())
             ON CONFLICT (id) DO UPDATE SET value = EXCLUDED.value",
          )
          .bind(serde_json::json!(enabled))
          .execute(db.pool())
          .await
          .expect("store copilot.enabled");
        }
        let enabled = stored.unwrap_or(false);
        let adapter = adapter_for(&db, false);
        let results = run_copilot_realtime_operations(&adapter).await;
        for (name, result) in &results {
          if enabled {
            assert!(result.is_ok(), "{name} with copilot.enabled={stored:?}: {result:?}");
          } else {
            assert!(
              matches!(result, Err(server_sync::error::SyncError::CopilotDisabled)),
              "{name} with copilot.enabled={stored:?}: {result:?}"
            );
          }
        }
        let expected_calls: Vec<String> = if enabled {
          results.iter().skip(1).map(|(name, _)| (*name).to_owned()).collect()
        } else {
          Vec::new()
        };
        assert_eq!(spi.take_calls(), expected_calls, "copilot.enabled={stored:?}");
      }

      // Free OSS runtime ignores `copilot.enabled = false` and forwards every operation.
      let oss_adapter = adapter_for(&db, true);
      let oss_results = run_copilot_realtime_operations(&oss_adapter).await;
      for (name, result) in &oss_results {
        assert!(result.is_ok(), "{name} with OSS runtime: {result:?}");
      }
      let expected_oss_calls: Vec<String> = oss_results.iter().skip(1).map(|(name, _)| (*name).to_owned()).collect();
      assert_eq!(spi.take_calls(), expected_oss_calls);

      // Delegated events and disconnects reach the SPI whatever `copilot.enabled` is.
      use server_sync::storage::CopilotRealtimeHandler as _;
      let adapter = adapter_for(&db, false);
      adapter.on_remote_delegated_lease_upserted(serde_json::json!({}));
      adapter.on_remote_delegated_lease_released(serde_json::json!({}));
      adapter.on_remote_delegated_tool_responded(serde_json::json!({}));
      adapter.on_connection_disconnected("socket-1");
      assert_eq!(
        spi.take_calls(),
        [
          "on_remote_delegated_lease_upserted",
          "on_remote_delegated_lease_released",
          "on_remote_delegated_tool_responded",
          "on_connection_disconnected:socket-1",
        ]
      );
    });
  }
}
