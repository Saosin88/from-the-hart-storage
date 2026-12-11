use serde::Deserialize;
use std::env;
use std::sync::OnceLock;
use thiserror::Error;

/// Signed-URL TTL for the owner's own items (requirements §10.9).
pub const OWNER_SIGNED_URL_TTL_SECS: i64 = 6 * 60 * 60;
/// Signed-URL TTL for shared items — URLs are bearer tokens, so keep it short.
pub const SHARED_SIGNED_URL_TTL_SECS: i64 = 15 * 60;
/// Presigned S3 `PUT` TTL: enough for a slow single-PUT upload to start.
pub const PRESIGNED_PUT_TTL_SECS: u64 = 900;
/// Single-PUT ceiling (multipart is deferred — requirements §3.2).
pub const MAX_SINGLE_PUT_BYTES: i64 = 5 * 1024 * 1024 * 1024;
/// Upload intents per request.
pub const MAX_UPLOAD_BATCH: usize = 50;
/// Soft-delete retention before the sweeper purges the bytes.
// pub const TRASH_RETENTION_MS: i64 = 30 * 24 * 60 * 60 * 1000;
pub const TRASH_RETENTION_MS: i64 = 60_000;
/// Default page size for browse/timeline/trash.
pub const DEFAULT_PAGE_SIZE: i32 = 50;
pub const MAX_PAGE_SIZE: i32 = 100;
/// Metadata extraction reads this much of the object's head (EXIF lives there).
pub const METADATA_HEAD_BYTES: u64 = 512 * 1024;

/// Upper bound for a whole-object read used to extract PDF metadata (page
/// count/author live in the trailer/xref, not the head). Larger PDFs skip
/// extraction (non-fatal).
pub const PDF_METADATA_MAX_BYTES: u64 = 50 * 1024 * 1024;
/// Bulk operations accept at most this many items per call.
pub const MAX_BULK_ITEMS: usize = 25;

#[derive(Debug, Error)]
#[error("{0}")]
pub struct ConfigLoadError(pub String);

#[derive(Debug, Deserialize, Clone)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
}

#[derive(Debug, Deserialize, Clone)]
pub struct DynamoDB {
    pub table: String,
}

#[derive(Debug, Deserialize, Clone)]
pub struct S3 {
    pub bucket: String,
}

#[derive(Debug, Deserialize, Clone)]
pub struct CloudFront {
    pub key_pair_id: String,
    #[serde(default = "default_private_key_ssm_path")]
    pub private_key_ssm_path: String,
    pub domain: String,
}

fn default_private_key_ssm_path() -> String {
    "/from-the-hart-tech-storage/dev/cloudfront-private-key".to_string()
}

#[derive(Debug, Deserialize, Clone)]
pub struct AppConfig {
    pub environment: String,
    #[serde(default)]
    pub server: Option<ServerConfig>,
    #[serde(default)]
    pub timezone: Option<String>,

    pub dynamodb: Option<DynamoDB>,
    pub s3: Option<S3>,
    pub cloudfront: Option<CloudFront>,
    /// Thumbnail job queue (SQS worker only).
    pub thumbnail_queue_url: Option<String>,
    /// Expired-trash sweeper kill switch; off unless explicitly enabled.
    #[serde(default)]
    pub sweeper_enabled: bool,
}

impl AppConfig {
    pub fn load() -> Result<Self, ConfigLoadError> {
        dotenvy::dotenv().ok();
        Self::from_lookup(|key| env::var(key).ok())
    }

    /// Build config from an arbitrary key lookup — keeps parsing testable
    /// without mutating process environment.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigLoadError> {
        let environment = lookup("APP_ENVIRONMENT")
            .ok_or_else(|| ConfigLoadError("APP_ENVIRONMENT is required".to_string()))?;

        let server = match (lookup("APP_SERVER_HOST"), lookup("APP_SERVER_PORT")) {
            (Some(host), Some(port_str)) => {
                let port = port_str
                    .parse::<u16>()
                    .map_err(|e| ConfigLoadError(format!("Invalid APP_SERVER_PORT: {e}")))?;
                Some(ServerConfig { host, port })
            }
            _ => None,
        };

        let timezone = lookup("APP_TIMEZONE");

        let dynamodb = lookup("APP_DYNAMODB_TABLE").map(|table| DynamoDB { table });

        let s3 = lookup("APP_S3_BUCKET").map(|bucket| S3 { bucket });

        let cloudfront = match (
            lookup("APP_CLOUDFRONT_KEY_PAIR_ID"),
            lookup("APP_CLOUDFRONT_DOMAIN"),
        ) {
            (Some(key_pair_id), Some(domain)) => {
                let private_key_ssm_path = lookup("APP_CLOUDFRONT_PRIVATE_KEY_SSM_PATH")
                    .unwrap_or_else(default_private_key_ssm_path);
                Some(CloudFront {
                    key_pair_id,
                    private_key_ssm_path,
                    domain,
                })
            }
            _ => None,
        };

        let thumbnail_queue_url = lookup("APP_THUMBNAIL_QUEUE_URL");

        let sweeper_enabled = lookup("SWEEPER_ENABLED")
            .is_some_and(|value| value.eq_ignore_ascii_case("true") || value == "1");

        Ok(AppConfig {
            environment,
            server,
            timezone,
            dynamodb,
            s3,
            cloudfront,
            thumbnail_queue_url,
            sweeper_enabled,
        })
    }
}

static CONFIG: OnceLock<AppConfig> = OnceLock::new();

/// Initialize config — must be called after logging is set up.
pub fn init_config() -> Result<(), ConfigLoadError> {
    let cfg = AppConfig::load()?;

    tracing::info!("Loaded config: {:#?}", cfg);

    CONFIG
        .set(cfg)
        .map_err(|_| ConfigLoadError("Config already initialized".to_string()))?;

    Ok(())
}

pub fn config() -> &'static AppConfig {
    CONFIG
        .get()
        .expect("Config not initialized - call init_config() first")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup_from(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key| owned.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    #[test]
    fn test_missing_environment_is_an_error() {
        let result = AppConfig::from_lookup(lookup_from(&[]));
        assert!(result.is_err());
    }

    #[test]
    fn test_optional_sections_are_none_when_absent() {
        let config = AppConfig::from_lookup(lookup_from(&[("APP_ENVIRONMENT", "local")])).unwrap();
        assert_eq!(config.environment, "local");
        assert!(config.dynamodb.is_none());
        assert!(config.s3.is_none());
        assert!(config.cloudfront.is_none());
        assert!(config.thumbnail_queue_url.is_none());
        assert!(config.server.is_none());
    }

    #[test]
    fn test_cloudfront_requires_both_pair_id_and_domain() {
        let config = AppConfig::from_lookup(lookup_from(&[
            ("APP_ENVIRONMENT", "local"),
            ("APP_CLOUDFRONT_KEY_PAIR_ID", "K1"),
        ]))
        .unwrap();
        assert!(config.cloudfront.is_none());

        let config = AppConfig::from_lookup(lookup_from(&[
            ("APP_ENVIRONMENT", "local"),
            ("APP_CLOUDFRONT_KEY_PAIR_ID", "K1"),
            ("APP_CLOUDFRONT_DOMAIN", "storage.example.com"),
        ]))
        .unwrap();
        let cloudfront = config.cloudfront.unwrap();
        assert_eq!(cloudfront.key_pair_id, "K1");
        assert_eq!(cloudfront.domain, "storage.example.com");
        assert_eq!(
            cloudfront.private_key_ssm_path,
            default_private_key_ssm_path()
        );
    }

    #[test]
    fn test_invalid_port_is_an_error() {
        let result = AppConfig::from_lookup(lookup_from(&[
            ("APP_ENVIRONMENT", "local"),
            ("APP_SERVER_HOST", "127.0.0.1"),
            ("APP_SERVER_PORT", "not-a-port"),
        ]));
        assert!(result.is_err());
    }

    #[test]
    fn test_ttls_and_limits_match_requirements() {
        assert_eq!(OWNER_SIGNED_URL_TTL_SECS, 21_600);
        assert_eq!(SHARED_SIGNED_URL_TTL_SECS, 900);
        assert_eq!(MAX_SINGLE_PUT_BYTES, 5 * 1024 * 1024 * 1024);
        const { assert!(DEFAULT_PAGE_SIZE <= MAX_PAGE_SIZE) };
        const { assert!(METADATA_HEAD_BYTES >= 64 * 1024) };
        const { assert!(PDF_METADATA_MAX_BYTES >= METADATA_HEAD_BYTES) };
    }
}
