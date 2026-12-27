use server_http::RouteMountMatrix;
use server_search::provider::SearchProviderFactory;
use server_search::{ConfiguredSearch, SearchConfig};
use server_spi::ServerExtension;
use server_types::{DeploymentMode, ServerRole};

use super::{
  BuiltServer, HomeConfigFile, ServerCli, ServerError, merge_deployment_mode, resolve_search_config_from_cli_and_file,
};

/// Shared server services that an assembly starts for a process.
#[derive(Clone, Copy)]
pub struct RoleServices {
  pub routes: RouteMountMatrix,
  pub signing_keys: bool,
  pub sync_gateway: bool,
  pub background_workers: bool,
}

impl RoleServices {
  pub fn allinone(mode: DeploymentMode) -> Self {
    Self {
      routes: RouteMountMatrix::allinone(mode),
      signing_keys: true,
      sync_gateway: true,
      background_workers: true,
    }
  }
}

#[async_trait::async_trait]
pub trait ServerAssembly: Send + Sync {
  fn services(
    &self,
    role: ServerRole,
    mode: DeploymentMode,
    search: &SearchConfig,
  ) -> Result<RoleServices, ServerError>;

  fn search_provider_factory(&self) -> Option<&dyn SearchProviderFactory> {
    None
  }

  /// Starts services specific to the assembly before the listener accepts requests.
  async fn before_listen(&self, _built: &BuiltServer) {}
}

pub(super) struct AllinoneAssembly;

impl ServerAssembly for AllinoneAssembly {
  fn services(
    &self,
    role: ServerRole,
    mode: DeploymentMode,
    _search: &SearchConfig,
  ) -> Result<RoleServices, ServerError> {
    if role != ServerRole::Allinone {
      return Err(ServerError::InvalidConfig(
        "Split server roles require the affine-server-pro image.".into(),
      ));
    }
    Ok(RoleServices::allinone(mode))
  }
}

pub(super) struct Startup {
  pub(super) deployment_mode: DeploymentMode,
  pub(super) role: ServerRole,
  pub(super) services: RoleServices,
  pub(super) search: ConfiguredSearch,
}

impl Startup {
  pub(super) fn resolve(
    cli: &ServerCli,
    home: &HomeConfigFile,
    extension: &dyn ServerExtension,
    assembly: &dyn ServerAssembly,
  ) -> Result<Self, ServerError> {
    let deployment_mode = merge_deployment_mode(&home.0, cli.deployment_mode)?;
    if deployment_mode == DeploymentMode::Cloud && !extension.allows_cloud_deployment() {
      return Err(ServerError::InvalidConfig(
        "the community affine-server does not start in the cloud deployment mode. Use the affine-server-pro image."
          .into(),
      ));
    }

    let role = cli.resolve_role_for_deployment(deployment_mode)?;
    let env_enabled_set =
      std::env::var("AFFINE_INDEXER_ENABLED").is_ok() || std::env::var("AFFINE_SEARCH_ENABLED").is_ok();
    let env_provider_set =
      std::env::var("AFFINE_INDEXER_PROVIDER").is_ok() || std::env::var("AFFINE_SEARCH_PROVIDER").is_ok();
    let config = resolve_search_config_from_cli_and_file(cli, home.1.get("indexer"), env_enabled_set, env_provider_set);
    let services = assembly.services(role, deployment_mode, &config)?;
    let search = ConfiguredSearch::new(config, assembly.search_provider_factory())?;

    Ok(Self {
      deployment_mode,
      role,
      services,
      search,
    })
  }
}
