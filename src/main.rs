use from_the_hart_storage::{
    config,
    handler::http::routes,
    repository::{self, dynamodb::DynamoDbRepository, s3::S3Repository, ssm::SsmRepository},
    service::access::CloudFrontSigner,
    state::AppState,
};

use std::sync::Arc;
use tokio::{net::TcpListener, signal, signal::unix};
use tower_http::trace::TraceLayer;
use tracing::{info, warn};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    repository::telemetry::init_logging();
    config::init_config()?;

    let ddb_repo = Arc::new(DynamoDbRepository::new().await);
    let ssm_repo = SsmRepository::new().await;
    let cloudfront_signer = CloudFrontSigner::from_ssm_config(&ssm_repo).await;

    let s3_repo = Arc::new(S3Repository::new().await);
    let bucket = config::config()
        .s3
        .as_ref()
        .map(|s3| s3.bucket.clone())
        .expect("APP_S3_BUCKET is required");

    let cf_domain = config::config()
        .cloudfront
        .as_ref()
        .map(|c| c.domain.clone());

    let state = AppState::new(ddb_repo)
        .with_storage(s3_repo, bucket)
        .with_http(cloudfront_signer, cf_domain);

    let app = routes::configure_routes(state).layer(TraceLayer::new_for_http());

    let server_config = config::config().server.as_ref().expect(
        "Server configuration (APP_SERVER_HOST, APP_SERVER_PORT) is required for local execution",
    );
    let bind_address = format!("{}:{}", server_config.host, server_config.port);
    let listener = TcpListener::bind(&bind_address).await?;

    info!(
        bind_address = %bind_address,
        environment = %config::config().environment,
        timezone = ?config::config().timezone,
        "From The Hart Storage starting"
    );

    axum::serve(listener, app.into_make_service())
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    info!("Server shutdown complete");

    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        unix::signal(unix::SignalKind::terminate())
            .expect("failed to install SIGTERM handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {
            warn!("Received SIGINT (Ctrl+C), initiating graceful shutdown");
        }
        _ = terminate => {
            warn!("Received SIGTERM, initiating graceful shutdown");
        },
    }
}
