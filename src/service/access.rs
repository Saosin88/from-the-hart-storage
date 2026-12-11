use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::{Duration, Utc};
use rsa::pkcs1::DecodeRsaPrivateKey;
use rsa::{
    RsaPrivateKey,
    pkcs1v15::SigningKey,
    signature::{SignatureEncoding, Signer},
};
use sha1::Sha1;
use std::sync::Arc;
use tracing::{error, info};

use crate::config::config;
use crate::error::StorageError;
use crate::repository::SsmRepositoryTrait;

#[derive(Debug, Clone, PartialEq)]
pub struct SignedUrl {
    pub url: String,
    pub expires_at: i64,
}

#[derive(Clone)]
pub struct CloudFrontSigner {
    private_key: RsaPrivateKey,
    key_pair_id: String,
    domain: String,
}

impl CloudFrontSigner {
    pub fn new(
        private_key_pem: &str,
        key_pair_id: String,
        domain: String,
    ) -> Result<Self, StorageError> {
        let private_key = RsaPrivateKey::from_pkcs1_pem(private_key_pem).map_err(|e| {
            StorageError::CloudFrontSigning {
                context: "Failed to parse RSA private key".to_string(),
                source: anyhow::Error::new(e),
            }
        })?;

        Ok(Self {
            private_key,
            key_pair_id,
            domain,
        })
    }

    pub async fn from_ssm_config<T: SsmRepositoryTrait>(ssm_repo: &T) -> Option<Arc<Self>> {
        let cf_config = match config().cloudfront.as_ref() {
            Some(config) => config,
            None => {
                info!("CloudFront configuration not provided, signed URLs will not be available");
                return None;
            }
        };

        info!("Initializing CloudFront signer from SSM parameter store");

        let private_key_pem = match ssm_repo
            .get_parameter(&cf_config.private_key_ssm_path, true)
            .await
        {
            Ok(key) => key,
            Err(e) => {
                error!(
                    error = ?e,
                    path = %cf_config.private_key_ssm_path,
                    "Failed to fetch private key from SSM"
                );
                return None;
            }
        };

        match Self::new(
            &private_key_pem,
            cf_config.key_pair_id.clone(),
            cf_config.domain.clone(),
        ) {
            Ok(signer) => {
                info!("CloudFront signer initialized successfully");
                Some(Arc::new(signer))
            }
            Err(e) => {
                error!(error = ?e, "Failed to create CloudFront signer");
                None
            }
        }
    }

    /// Sign one object: `https://{domain}/{owner_id}/{item_id}[_thumb]`.
    pub fn sign_resource(
        &self,
        owner_id: &str,
        item_id: &str,
        thumbnail: bool,
        ttl_secs: i64,
    ) -> Result<SignedUrl, StorageError> {
        self.sign(owner_id, item_id, thumbnail, ttl_secs, None)
    }

    /// Sign one object with a query string baked into the signed `Resource`.
    /// CloudFront rejects any query parameter the signature does not cover, so a
    /// download URL must sign its `response-content-disposition` into the
    /// resource rather than append it after signing.
    pub fn sign_resource_with_query(
        &self,
        owner_id: &str,
        item_id: &str,
        thumbnail: bool,
        ttl_secs: i64,
        query: &str,
    ) -> Result<SignedUrl, StorageError> {
        self.sign(owner_id, item_id, thumbnail, ttl_secs, Some(query))
    }

    fn sign(
        &self,
        owner_id: &str,
        item_id: &str,
        thumbnail: bool,
        ttl_secs: i64,
        query: Option<&str>,
    ) -> Result<SignedUrl, StorageError> {
        let suffix = if thumbnail {
            crate::service::models::THUMBNAIL_SUFFIX
        } else {
            ""
        };
        let base = format!(
            "https://{}{}/{}{suffix}",
            self.domain,
            Self::ensure_leading_slash(owner_id),
            item_id
        );
        let resource = match query {
            Some(query) => format!("{base}?{query}"),
            None => base,
        };
        let expires_at = (Utc::now() + Duration::seconds(ttl_secs)).timestamp();

        let policy = format!(
            r#"{{"Statement":[{{"Resource":"{resource}","Condition":{{"DateLessThan":{{"AWS:EpochTime":{expires_at}}}}}}}]}}"#,
        );

        let signing_key = SigningKey::<Sha1>::new(self.private_key.clone());
        let signature = signing_key.sign(policy.as_bytes());

        let query_params = format!(
            "Policy={}&Signature={}&Key-Pair-Id={}",
            Self::cloudfront_safe_base64(policy.as_bytes()),
            Self::cloudfront_safe_base64(&signature.to_bytes()),
            self.key_pair_id
        );

        let url = match query {
            Some(_) => format!("{resource}&{query_params}"),
            None => format!("{resource}?{query_params}"),
        };

        Ok(SignedUrl { url, expires_at })
    }

    fn ensure_leading_slash(owner_id: &str) -> String {
        if owner_id.starts_with('/') {
            owner_id.to_string()
        } else {
            format!("/{owner_id}")
        }
    }

    fn cloudfront_safe_base64(data: &[u8]) -> String {
        STANDARD
            .encode(data)
            .replace('+', "-")
            .replace('=', "_")
            .replace('/', "~")
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const VALID_TEST_KEY: &str = "-----BEGIN RSA PRIVATE KEY-----
MIIEowIBAAKCAQEA18of7JuLeuvtlt/UHE+6sEZy5LKivMO9bNx0kPYzrzP+tQ8l
MyMMwnTeph5o9Czedfa9c8QLn2UkEYvt6pRni7AhAFVZdArSbJy8CTz5HNZtC5SW
Cb8ZdvQuWAXaQ4FctUCjdexCzfMRVWl6YxArgkuI9KKcH0CoJvqOxeRuVp6Vc1EM
4sZyovVkYcqE3+A54OCANoKdg5dRrs3dvOZxFiZsWJvAhV4P5nD3VF73sAiLvP+A
WMQkHju3Kvqu/V/WdijzxqTl68FvYLNxx9Kghm7XTVpXzbu795ncMKEmZ5drcjvo
wMRpt534P351PuGj9Y30Rwmy7X7f9/PWF6JI0QIDAQABAoIBAGHWYNcURw86fQSV
A0S62Xgm2NzcKXDQhsgexDMdjZ14Q5mv/jvLPnPELVbAHvHmjg6KCqe8UVC5uLrD
6OEc3D23Y58VE3PLnFBmV9MQdBohFlvTyJsuq8sFNyXtsWI9+tyrK/HBZyCdflRt
eHIF2NRAjx3rxEFfPV4+6BDNW0Gl28NDQev0dtyU+5OoIe/o8jLQa8ygrk3650pE
kYnTJcdeSN+1pyrCnP4B06abqgv6k3nCmd9lUPsztJ9zjbe/AG5FsxwVQcA1C8Oa
PS3r82aBsg03Qj5l9z1hJAILylBFoMs6ecipGVmQSXV41Ig9sCttblFP+BPfozZP
4M1IvKkCgYEA+HTcTQItyioeQ2nPPnwB+SACxD+zs4DAnvj+/cyyWSzw7+pmvEQL
Bye2myD25ayN08n2gyF7sLaiRAItZk4K4TdG9TeOZ9uwOcPwciXxZ0WbnTPcGQnw
CPSRG7APhyOzPxJ/vLtNbDfyDPWGOR5flRDbZaWOKr4pEhBkgGGeDAsCgYEA3ldb
4AUSJXk0GwS8JPHKseTN9m/VjqWgSgFDemkFWWslmNgn09DBrRadrHEHvmmD/lW3
TOi3iQ87tw54tFUjkpZqMWjHxAZk0G09H+v2i02RCcJLF1fpOA67EB274vKhdpSJ
c91Ti82lCP9FZRwyyta6BTUqmoCzvO639KxwrBMCgYEAk/Ny5GCxx7tA/j/Z64mI
20MWoqqUZgX7ri70GUp1weijKRraRq32KzKY6NO+cpJIep+/reKYd2iqQ/lP86Xx
kJ+MH6YPpQULcbqeSjsR/79RpVEmdbqXN537cxNqi7zUlnB7pHWc6x59gv4KCaVu
oaPCIktt10IZzun4DwMSTHUCgYAjUgdjWArg7xcq756f09VaWzmo2202gvMqrna0
vHhAEzhexn/VM0WBJKWZnj8XrZVtUtqSmimF2WioFOFx7FCBWem2val2Z3mebqwW
JRr+WC0hOr9JDwsaf6SR09dkHx0tRD1trYw3Gk0MV9kDTe53sJLOfvqsnqNu8RFC
Ch7ABwKBgHug7wZoH40PGsIR1TrDpU2N6biy7ONPd2vuecjQnFJnvqlhgCbqJciV
sXbddBS4f4fzTagTGqoyPQSfPKGmJQRPOdXMsLjSjxRNN+Qg1IvdPiQLtniGZJ9Q
r8su2oorFXPtUXJUxWtqNGVTVYxznN7rCe+SK5gdJKW7aSNjSEFT
-----END RSA PRIVATE KEY-----";

    const IDENTITY: &str = "550e8400-e29b-41d4-a716-446655440000";
    const ITEM: &str = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";

    fn signer() -> CloudFrontSigner {
        CloudFrontSigner::new(
            VALID_TEST_KEY,
            "K1234567890ABC".to_string(),
            "example.com".to_string(),
        )
        .unwrap()
    }

    #[test]
    fn test_sign_resource_scopes_url_to_one_object() {
        let signed = signer().sign_resource(IDENTITY, ITEM, false, 3600).unwrap();

        assert!(
            signed
                .url
                .starts_with(&format!("https://example.com/{IDENTITY}/{ITEM}?")),
            "{}",
            signed.url
        );
        assert!(!signed.url.contains("/*"), "no wildcard scope");
        assert!(signed.url.contains("Policy="));
        assert!(signed.url.contains("Signature="));
        assert!(signed.url.contains("Key-Pair-Id=K1234567890ABC"));
    }

    #[test]
    fn test_sign_resource_with_query_bakes_the_query_into_the_resource() {
        let query = "response-content-disposition=attachment%3B%20filename%3D%22x.jpg%22";
        let signed = signer()
            .sign_resource_with_query(IDENTITY, ITEM, false, 900, query)
            .unwrap();

        // The signed resource is the object + query, with the signature params
        // appended by `&` (never a second `?`).
        assert!(
            signed.url.starts_with(&format!(
                "https://example.com/{IDENTITY}/{ITEM}?{query}&Policy="
            )),
            "{}",
            signed.url
        );
        assert_eq!(signed.url.matches('?').count(), 1, "exactly one '?'");

        // The policy's Resource must carry the query, so CloudFront's signature
        // check accepts it (it rejects any param the signature doesn't cover).
        let policy_b64 = signed
            .url
            .split_once("Policy=")
            .unwrap()
            .1
            .split_once('&')
            .unwrap()
            .0;
        let policy_json = STANDARD
            .decode(
                policy_b64
                    .replace('-', "+")
                    .replace('_', "=")
                    .replace('~', "/"),
            )
            .unwrap();
        let policy: serde_json::Value = serde_json::from_slice(&policy_json).unwrap();
        assert_eq!(
            policy["Statement"][0]["Resource"].as_str().unwrap(),
            format!("https://example.com/{IDENTITY}/{ITEM}?{query}")
        );
    }

    #[test]
    fn test_sign_resource_thumbnail_uses_derived_key() {
        let signed = signer().sign_resource(IDENTITY, ITEM, true, 900).unwrap();

        assert!(
            signed
                .url
                .starts_with(&format!("https://example.com/{IDENTITY}/{ITEM}_thumb?")),
            "{}",
            signed.url
        );
    }

    #[test]
    fn test_sign_resource_applies_ttl() {
        let signed = signer().sign_resource(IDENTITY, ITEM, false, 900).unwrap();
        let delta = signed.expires_at - Utc::now().timestamp();
        assert!((895..=900).contains(&delta), "ttl delta {delta}");
    }

    #[test]
    fn test_sign_resource_accepts_leading_slash_owner() {
        let signed = signer()
            .sign_resource(&format!("/{IDENTITY}"), ITEM, false, 60)
            .unwrap();
        assert!(
            signed
                .url
                .starts_with(&format!("https://example.com/{IDENTITY}/{ITEM}?")),
            "{}",
            signed.url
        );
    }

    #[test]
    fn test_sign_resource_produces_different_signatures_per_object() {
        let signer = signer();
        let a = signer.sign_resource(IDENTITY, "item-a", false, 60).unwrap();
        let b = signer.sign_resource(IDENTITY, "item-b", false, 60).unwrap();
        assert_ne!(a.url, b.url);
    }

    #[test]
    fn test_cloudfront_safe_base64() {
        let result = CloudFrontSigner::cloudfront_safe_base64(b"test+data/with=special");
        assert!(!result.contains('+'));
        assert!(!result.contains('='));
        assert!(!result.contains('/'));
    }

    #[test]
    fn test_new_invalid_key_is_an_error() {
        assert!(CloudFrontSigner::new("invalid-key", "K1".into(), "example.com".into()).is_err());
    }
}
