use affine_server::{ServerCli, build_app_and_serve_community};
use clap::Parser;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
  rustls::crypto::aws_lc_rs::default_provider()
    .install_default()
    .expect("Install the AWS-LC TLS provider at startup");

  let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
  tracing_subscriber::fmt().with_env_filter(filter).init();

  if let Err(err) = build_app_and_serve_community(ServerCli::parse()).await {
    tracing::error!(error = %err, "affine-server exited with error");
    std::process::exit(1);
  }
}
