use from_the_hart_storage::{
    config,
    handler::http::routes,
    repository::{self, dynamodb::DynamoDbRepository, s3::S3Repository, ssm::SsmRepository},
    service::access::CloudFrontSigner,
    state::AppState,
};

use lambda_http::Error;
use std::sync::Arc;
use tower::ServiceBuilder;
use tower_http::trace::TraceLayer;
use tracing::info;

#[tokio::main]
async fn main() -> Result<(), Error> {
    repository::telemetry::init_logging();

    config::init_config().map_err(|e| Error::from(format!("Failed to load config: {}", e)))?;

    info!(
        environment = %config::config().environment,
        timezone = ?config::config().timezone,
        "From The Hart Storage HTTP Handler starting on Lambda"
    );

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

    let app = routes::configure_routes(state);
    let app = ServiceBuilder::new()
        .layer(TraceLayer::new_for_http())
        .service(app);

    lambda_http::run(app).await
}
