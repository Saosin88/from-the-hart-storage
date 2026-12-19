use crate::error::StorageError;
use crate::repository::telemetry::timed;
use aws_sdk_sqs::Client;
use std::sync::Arc;

pub struct SqsRepository {
    client: Arc<Client>,
}

impl SqsRepository {
    pub async fn new() -> Self {
        let aws_config = super::aws_config::get_aws_config().await;
        Self {
            client: Arc::new(Client::new(aws_config)),
        }
    }
}

#[async_trait::async_trait]
impl crate::repository::QueueRepositoryTrait for SqsRepository {
    async fn send_message(&self, queue_url: &str, body: &str) -> Result<(), StorageError> {
        timed("SQS", "send_message", async {
            self.client
                .send_message()
                .queue_url(queue_url)
                .message_body(body)
                .send()
                .await
                .map_err(|e| StorageError::Internal {
                    context: format!("Failed to send message to {queue_url}"),
                    source: Some(e.into()),
                })?;
            Ok(())
        })
        .await
    }
}
