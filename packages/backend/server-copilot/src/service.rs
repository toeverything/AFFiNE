use std::sync::{Arc, OnceLock};

use server_types::DomainError;

use super::CopilotRuntime;

#[derive(Clone, Default)]
pub struct CopilotService {
  runtime: Arc<OnceLock<Arc<CopilotRuntime>>>,
  ignore_app_config_enabled: bool,
}

impl std::fmt::Debug for CopilotService {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("CopilotService")
      .field("runtime_bound", &self.runtime.get().is_some())
      .field("ignore_app_config_enabled", &self.ignore_app_config_enabled)
      .finish()
  }
}

impl CopilotService {
  pub fn new(runtime: Arc<CopilotRuntime>) -> Self {
    let service = Self::with_deferred_runtime();
    let _ = service.bind_runtime(runtime);
    service
  }

  pub fn with_deferred_runtime() -> Self {
    Self::default()
  }

  pub fn with_ignore_app_config_enabled(mut self, ignore: bool) -> Self {
    self.ignore_app_config_enabled = ignore;
    self
  }

  pub(super) fn ignores_app_config_enabled(&self) -> bool {
    self.ignore_app_config_enabled
  }

  pub fn bind_runtime(&self, runtime: Arc<CopilotRuntime>) -> Result<(), DomainError> {
    self
      .runtime
      .set(runtime)
      .map_err(|_| DomainError::PreconditionFailed("Copilot runtime is already bound".into()))
  }

  fn runtime(&self) -> Result<&Arc<CopilotRuntime>, DomainError> {
    self
      .runtime
      .get()
      .ok_or_else(|| DomainError::PreconditionFailed("copilot service runtime not bound".to_string()))
  }

  pub(super) fn is_runtime_bound(&self) -> bool {
    self.runtime.get().is_some()
  }

  pub(super) fn bound_runtime(&self) -> Result<&Arc<CopilotRuntime>, DomainError> {
    self.runtime()
  }
}
