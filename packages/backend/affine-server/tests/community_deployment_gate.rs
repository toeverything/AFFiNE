//! The community `affine-server` binary rejects the cloud deployment mode after
//! the CLI, environment and config file merge, and before it binds a port.

use std::{path::PathBuf, process::Command};

const GATE_MESSAGE: &str = "the community affine-server does not start in the cloud deployment mode";

struct ConfigDir(PathBuf);

impl ConfigDir {
  fn new(deployment_type: Option<&str>) -> Self {
    let dir = std::env::temp_dir().join(format!("affine-gate-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let body = match deployment_type {
      Some(kind) => serde_json::json!({ "deployment": { "type": kind } }),
      None => serde_json::json!({}),
    };
    std::fs::write(dir.join("config.json"), body.to_string()).unwrap();
    Self(dir)
  }

  fn file(&self) -> PathBuf {
    self.0.join("config.json")
  }
}

impl Drop for ConfigDir {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

#[test]
fn community_binary_exits_before_listening_in_cloud_mode() {
  let dir = ConfigDir::new(None);
  let file_affine = ConfigDir::new(Some("affine"));
  let file_cloud = ConfigDir::new(Some("cloud"));
  for (label, args, env_mode, config) in [
    ("cli flag", vec!["--deployment-mode", "cloud"], None, dir.file()),
    ("environment", vec![], Some("cloud"), dir.file()),
    ("config file affine", vec![], None, file_affine.file()),
    ("config file cloud", vec![], None, file_cloud.file()),
  ] {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_affine-server"));
    cmd
      .args(["--role", "allinone", "--port", "0"])
      .args(&args)
      .env("HOME", &dir.0)
      .env("AFFINE_CONFIG_PATH", &config)
      .env("DATABASE_URL", "postgres://127.0.0.1:1/unreachable")
      .env_remove("AFFINE_DEPLOYMENT_MODE")
      .env_remove("RUST_LOG");
    if let Some(mode) = env_mode {
      cmd.env("AFFINE_DEPLOYMENT_MODE", mode);
    }
    let out = cmd.output().expect("run affine-server");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{label}: {stdout}{stderr}");
    assert!(
      stdout.contains(GATE_MESSAGE) || stderr.contains(GATE_MESSAGE),
      "{label}: {stdout}{stderr}"
    );
    assert!(!stdout.contains("AFFINE_SERVER_LISTENING"), "{label}: {stdout}");
  }
}
