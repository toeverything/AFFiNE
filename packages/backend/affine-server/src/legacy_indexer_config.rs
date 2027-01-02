//! Search configuration compatibility for 0.27.6. Remove this module when
//! the server uses embedded search only.

use serde_json::Value;
use server_db::ServerDb;
use server_domain::app_config::{
  IndexerStartupOverrides, RuntimeAppConfigBaseline, load_indexer_config_rows, merge_indexer_config,
};
use server_search::SearchConfig;

use crate::{ServerCli, ServerError};

pub(super) fn startup_overrides(cli: &ServerCli) -> IndexerStartupOverrides {
  IndexerStartupOverrides {
    enabled: cli
      .search_enabled
      .or_else(|| std::env::var("AFFINE_SEARCH_ENABLED").ok().and_then(|v| v.parse().ok())),
    provider: cli
      .search_provider
      .clone()
      .filter(|s| !s.trim().is_empty())
      .or_else(|| std::env::var("AFFINE_SEARCH_PROVIDER").ok()),
    endpoint: cli
      .search_endpoint
      .clone()
      .filter(|s| !s.trim().is_empty())
      .or_else(|| std::env::var("AFFINE_SEARCH_ENDPOINT").ok()),
  }
}

pub(super) async fn resolve(
  cli: &ServerCli,
  baseline: &RuntimeAppConfigBaseline,
  db: &ServerDb,
  app_configs_exists: bool,
) -> Result<SearchConfig, ServerError> {
  let rows = if app_configs_exists {
    load_indexer_config_rows(db.pool()).await?
  } else {
    Vec::new()
  };
  let config = merge_indexer_config(baseline.file_json.get("indexer"), &rows);
  Ok(resolve_sources(cli, &baseline.indexer_startup, &config))
}

fn resolve_sources(cli: &ServerCli, startup: &IndexerStartupOverrides, config: &Value) -> SearchConfig {
  let (enabled, provider, endpoint) = startup.resolve(config);
  let pick = |cli_value: &Option<String>, key: &str| {
    cli_value
      .as_deref()
      .filter(|s| !s.trim().is_empty())
      .or_else(|| config["provider"][key].as_str())
      .unwrap_or_default()
      .to_owned()
  };
  SearchConfig {
    enabled,
    provider,
    endpoint: endpoint.to_owned(),
    api_key: pick(&cli.search_api_key, "apiKey"),
    username: pick(&cli.search_username, "username"),
    password: pick(&cli.search_password, "password"),
    ..SearchConfig::default()
  }
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::*;

  #[test]
  fn indexer_precedence_and_partial_database_config() {
    use clap::Parser as _;

    let file = json!({
      "enabled": false,
      "provider": {
        "type": "elasticsearch",
        "endpoint": "http://search.example.test",
        "apiKey": "file-key",
        "username": "example",
        "password": "file-password"
      }
    });
    for (stored, cli_enabled, cli_provider, enabled, provider) in [
      (Value::Null, None, None, false, "elasticsearch"),
      (json!({"enabled": true}), None, None, true, "elasticsearch"),
      (json!({"enabled": false}), None, None, false, "elasticsearch"),
      (
        json!({"enabled": true, "provider": {"type": "manticoresearch"}}),
        None,
        None,
        true,
        "manticoresearch",
      ),
      (
        json!({"enabled": true}),
        Some(false),
        Some("embedded"),
        false,
        "embedded",
      ),
    ] {
      let config = resolve_sources(
        &ServerCli::default(),
        &IndexerStartupOverrides {
          enabled: cli_enabled,
          provider: cli_provider.map(str::to_owned),
          endpoint: None,
        },
        &merge_indexer_config(Some(&file), &[("indexer".into(), stored)]),
      );
      assert_eq!(config.enabled, enabled);
      assert_eq!(config.provider, provider);
      assert_eq!(config.endpoint, "http://search.example.test");
      assert_eq!(config.api_key, "file-key");
      assert_eq!(config.username, "example");
      assert_eq!(config.password, "file-password");
    }
    let stored = merge_indexer_config(
      Some(&file),
      &[
        ("indexer.provider".to_owned(), json!("manticoresearch")),
        ("indexer.provider.endpoint".to_owned(), json!("http://db.example.test")),
        ("indexer.provider.password".to_owned(), json!("stored-password")),
        ("indexer.provider.apiKey".to_owned(), json!("  ")),
      ],
    );
    let cli = ServerCli::try_parse_from([
      "affine-server",
      "--search-enabled=false",
      "--search-provider=embedded",
      "--search-username=",
    ])
    .unwrap();
    assert_eq!(cli.search_enabled, Some(false));
    let config = resolve_sources(&cli, &startup_overrides(&cli), &stored);
    assert!(!config.enabled);
    assert_eq!(config.provider, "embedded");
    assert_eq!(config.endpoint, "http://db.example.test");
    assert_eq!(config.password, "stored-password");
    assert_eq!(config.api_key, "file-key");
    assert_eq!(config.username, "example");
    assert_eq!(stored["provider"]["type"], "manticoresearch");
  }
}
