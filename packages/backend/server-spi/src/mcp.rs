use async_trait::async_trait;
use serde_json::{Map, Value};

/// Workspace MCP document write tools supplied by a server extension.
#[async_trait]
pub trait McpWriteTools: Send + Sync {
  fn list(&self) -> Vec<Value>;

  /// Returns `None` when the tool name is unknown.
  async fn call(
    &self,
    workspace_id: &str,
    user_id: &str,
    can_create_doc: bool,
    name: &str,
    args: &Map<String, Value>,
  ) -> Option<Value>;
}
