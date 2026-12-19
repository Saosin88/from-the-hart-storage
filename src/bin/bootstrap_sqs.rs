use from_the_hart_storage::{
    config,
    handler::sqs::worker,
    repository::{self, dynamodb::DynamoDbRepository, s3::S3Repository, sqs::SqsRepository},
    service::{metadata::MetadataService, thumbnail::ThumbnailService},
    state::AppState,
};

use aws_lambda_events::event::sqs::SqsEvent;
use lambda_runtime::{Error, LambdaEvent, run, service_fn};
use std::sync::Arc;
use tracing::info;

#[tokio::main]
async fn main() -> Result<(), Error> {
    repository::telemetry::init_logging();

    config::init_config().map_err(|e| Error::from(format!("Failed to load config: {}", e)))?;

    info!(
        environment = %config::config().environment,
        timezone = ?config::config().timezone,
        "From The Hart Storage SQS Handler starting on Lambda"
    );

    let s3_repo = Arc::new(S3Repository::new().await);
    let queue_repo = Arc::new(SqsRepository::new().await);
    let ddb_repo = Arc::new(DynamoDbRepository::new().await);
    let metadata_service = Arc::new(MetadataService::new());
    let thumbnail_service = Arc::new(ThumbnailService::new());

    let bucket = config::config()
        .s3
        .as_ref()
        .map(|s3| s3.bucket.clone())
        .expect("APP_S3_BUCKET is required");
    let thumbnail_queue_url = config::config().thumbnail_queue_url.clone();
    let sweeper_enabled = config::config().sweeper_enabled;

    let state = AppState::new(ddb_repo)
        .with_storage(s3_repo, bucket)
        .with_queue(queue_repo, thumbnail_queue_url)
        .with_sqs(metadata_service, thumbnail_service)
        .with_sweeper(sweeper_enabled);

    run(service_fn(move |event: LambdaEvent<SqsEvent>| {
        let state = state.clone();
        async move {
            worker::handle_sqs_event(event.payload, &state)
                .await
                .map_err(|e| Error::from(format!("Handler error: {}", e)))
        }
    }))
    .await
}
