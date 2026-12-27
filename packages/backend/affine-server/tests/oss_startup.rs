use std::process::Command;

use affine_server::ServerCli;

#[test]
fn oss_refuses_split_roles_and_external_search_before_database_access() {
  assert!(!ServerCli::default().search_enabled);
  assert_eq!(ServerCli::default().search_provider, "embedded");

  let config = std::env::temp_dir().join(format!("affine-oss-startup-{}.json", uuid::Uuid::new_v4()));
  std::fs::write(&config, r#"{"deployment":{"type":"selfhosted"}}"#).unwrap();

  let cases = [
    ["--role", "front"],
    ["--role", "graphql"],
    ["--role", "worker"],
    ["--search-provider", "elasticsearch"],
    ["--search-provider", "manticoresearch"],
    ["--search-provider", "manticore"],
  ];
  for args in cases {
    let output = Command::new(env!("CARGO_BIN_EXE_affine-server"))
      .env_remove("SERVER_FLAVOR")
      .env_remove("AFFINE_SERVER_ROLE")
      .env_remove("AFFINE_SEARCH_PROVIDER")
      .args([
        "--config-path",
        config.to_str().unwrap(),
        "--database-url",
        "not-a-database-url",
      ])
      .args(args)
      .output()
      .unwrap();
    let log = format!(
      "{}{}",
      String::from_utf8_lossy(&output.stdout),
      String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.status.success(), "{args:?}");
    assert!(log.contains("affine-server-pro image"), "{args:?}: {log}");
    assert!(!log.contains("panicked"), "{args:?}: {log}");
  }
  std::fs::remove_file(config).unwrap();
}
