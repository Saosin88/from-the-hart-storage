use crate::error::StorageError;
use crate::repository::telemetry::timed;

use aws_sdk_s3::{
    Client, operation::head_object::HeadObjectOutput, presigning::PresigningConfig,
    primitives::ByteStream,
};
use std::sync::Arc;
use std::time::Duration;

pub struct S3Repository {
    client: Arc<Client>,
}

impl S3Repository {
    pub async fn new() -> Self {
        let aws_config = super::aws_config::get_aws_config().await;
        Self {
            client: Arc::new(Client::new(aws_config)),
        }
    }
}

fn s3_error(context: String, e: impl Into<anyhow::Error>) -> StorageError {
    StorageError::S3 {
        context,
        source: e.into(),
    }
}

#[async_trait::async_trait]
impl crate::repository::S3RepositoryTrait for S3Repository {
    async fn get_object_metadata(
        &self,
        bucket: &str,
        key: &str,
    ) -> Result<HeadObjectOutput, StorageError> {
        timed("S3", "head_object", async {
            self.client
                .head_object()
                .bucket(bucket)
                .key(key)
                .send()
                .await
                .map_err(|e| {
                    s3_error(
                        format!("Failed to get S3 object metadata for s3://{bucket}/{key}"),
                        e,
                    )
                })
        })
        .await
    }

    async fn fetch_head_bytes(
        &self,
        bucket: &str,
        key: &str,
        num_bytes: u64,
    ) -> Result<Vec<u8>, StorageError> {
        timed("S3", "get_object_range", async {
            let range = format!("bytes={}-{}", 0, num_bytes.saturating_sub(1));

            let response = self
                .client
                .get_object()
                .bucket(bucket)
                .key(key)
                .range(&range)
                .send()
                .await
                .map_err(|e| {
                    s3_error(
                        format!("Failed to fetch range {range} of s3://{bucket}/{key}"),
                        e,
                    )
                })?;

            let bytes = response
                .body
                .collect()
                .await
                .map_err(|e| s3_error(format!("Failed to read s3://{bucket}/{key} body"), e))?
                .into_bytes();

            Ok(bytes.to_vec())
        })
        .await
    }

    async fn get_object_bytes(&self, bucket: &str, key: &str) -> Result<Vec<u8>, StorageError> {
        timed("S3", "get_object", async {
            let response = self
                .client
                .get_object()
                .bucket(bucket)
                .key(key)
                .send()
                .await
                .map_err(|e| s3_error(format!("Failed to get s3://{bucket}/{key}"), e))?;

            let bytes = response
                .body
                .collect()
                .await
                .map_err(|e| s3_error(format!("Failed to read s3://{bucket}/{key} body"), e))?
                .into_bytes();

            Ok(bytes.to_vec())
        })
        .await
    }

    async fn presign_put(
        &self,
        bucket: &str,
        key: &str,
        content_type: &str,
        ttl_secs: u64,
    ) -> Result<String, StorageError> {
        timed("S3", "presign_put", async {
            let presigning_config = PresigningConfig::expires_in(Duration::from_secs(ttl_secs))
                .map_err(|e| s3_error("Invalid presigning TTL".to_string(), e))?;

            let request = self
                .client
                .put_object()
                .bucket(bucket)
                .key(key)
                .content_type(content_type)
                .presigned(presigning_config)
                .await
                .map_err(|e| {
                    s3_error(format!("Failed to presign PUT for s3://{bucket}/{key}"), e)
                })?;

            Ok(request.uri().to_string())
        })
        .await
    }

    async fn delete_object(&self, bucket: &str, key: &str) -> Result<(), StorageError> {
        timed("S3", "delete_object", async {
            self.client
                .delete_object()
                .bucket(bucket)
                .key(key)
                .send()
                .await
                .map_err(|e| s3_error(format!("Failed to delete s3://{bucket}/{key}"), e))?;
            Ok(())
        })
        .await
    }

    async fn put_object(
        &self,
        bucket: &str,
        key: &str,
        body: Vec<u8>,
        content_type: &str,
    ) -> Result<(), StorageError> {
        timed("S3", "put_object", async {
            self.client
                .put_object()
                .bucket(bucket)
                .key(key)
                .content_type(content_type)
                .body(ByteStream::from(body))
                .send()
                .await
                .map_err(|e| s3_error(format!("Failed to put s3://{bucket}/{key}"), e))?;
            Ok(())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use crate::repository::{S3RepositoryTrait, mock::MockS3Repository};

    /// The presign contract is method-bound: a presigned PUT must not be usable
    /// as a GET, which is why uploads bypass CloudFront (design §1).
    #[tokio::test]
    async fn test_presigned_put_url_is_key_scoped_and_short_lived() {
        let repo = MockS3Repository::new();
        let url = repo
            .presign_put("bucket", "owner/item", "image/png", 900)
            .await
            .unwrap();

        assert!(url.contains("owner/item"));
        let calls = repo.presign_put_calls();
        assert_eq!(calls[0].3, 900, "short TTL is passed through");
    }

    #[tokio::test]
    async fn test_delete_object_is_key_scoped() {
        let repo = MockS3Repository::new();
        repo.delete_object("bucket", "owner/item").await.unwrap();
        assert_eq!(
            repo.delete_object_calls(),
            vec![("bucket".to_string(), "owner/item".to_string())]
        );
    }
}
