use aws_sdk_dynamodb::{
    Client,
    types::{AttributeValue, DeleteRequest, PutRequest, Select, WriteRequest},
};
use base64::Engine;

use crate::{
    config::config,
    error::StorageError,
    service::models::{Grant, Intent, Item, ThumbnailState},
};

use std::collections::HashMap;
use std::sync::Arc;

use super::telemetry::timed;
use super::utils::{
    children_gsi_pk, children_gsi_sk, dynamo_item_to_grant, dynamo_item_to_intent,
    dynamo_item_to_item, intent_to_dynamo_item, item_pk, item_to_dynamo_item, media_gsi_pk,
    media_gsi_sk, owner_pk, shared_with_me_gsi_pk, trash_gsi_pk, trash_gsi_sk,
};

const ITEM_SK: &str = "META";
const BATCH_WRITE_LIMIT: usize = 25;
const BATCH_WRITE_ATTEMPTS: usize = 3;

pub struct DynamoDbRepository {
    client: Arc<Client>,
    table_name: String,
}

impl DynamoDbRepository {
    pub async fn new() -> Self {
        let dynamo_db_config = config()
            .dynamodb
            .as_ref()
            .expect("DynamoDB configuration is required");
        let aws_config = super::aws_config::get_aws_config().await;
        Self {
            client: Arc::new(Client::new(aws_config)),
            table_name: dynamo_db_config.table.clone(),
        }
    }

    async fn query_paginated(
        &self,
        index_name: Option<&str>,
        key_condition: &str,
        pk_value: String,
        limit: i32,
        cursor: Option<String>,
        scan_index_forward: bool,
    ) -> Result<(Vec<Item>, Option<String>), StorageError> {
        let mut query = self
            .client
            .query()
            .table_name(&self.table_name)
            .key_condition_expression(key_condition)
            .expression_attribute_values(":pk", AttributeValue::S(pk_value))
            .scan_index_forward(scan_index_forward)
            .limit(limit.clamp(1, 100));

        if let Some(index) = index_name {
            query = query.index_name(index);
        }

        if let Some(key) = decode_cursor(cursor.as_deref())? {
            query = query.set_exclusive_start_key(Some(key));
        }

        let output = query.send().await.map_err(|e| StorageError::DynamoDb {
            context: format!("Failed to query '{key_condition}'"),
            source: Some(e.into()),
        })?;

        let items = output
            .items
            .unwrap_or_default()
            .iter()
            .map(dynamo_item_to_item)
            .collect::<Result<Vec<Item>, StorageError>>()?;

        Ok((items, encode_cursor(output.last_evaluated_key)?))
    }

    /// BatchWriteItem with retry of unprocessed items (NFR-1/NFR-5: no transactions).
    async fn batch_write(&self, requests: Vec<WriteRequest>) -> Result<(), StorageError> {
        for chunk in requests.chunks(BATCH_WRITE_LIMIT) {
            let mut pending = chunk.to_vec();

            for attempt in 0..BATCH_WRITE_ATTEMPTS {
                let output = self
                    .client
                    .batch_write_item()
                    .request_items(&self.table_name, pending.clone())
                    .send()
                    .await
                    .map_err(|e| StorageError::DynamoDb {
                        context: "BatchWriteItem failed".to_string(),
                        source: Some(e.into()),
                    })?;

                let unprocessed = output
                    .unprocessed_items
                    .and_then(|mut map| map.remove(&self.table_name))
                    .unwrap_or_default();

                if unprocessed.is_empty() {
                    break;
                }
                if attempt + 1 == BATCH_WRITE_ATTEMPTS {
                    return Err(StorageError::DynamoDb {
                        context: format!(
                            "BatchWriteItem left {} items unprocessed after {BATCH_WRITE_ATTEMPTS} attempts",
                            unprocessed.len()
                        ),
                        source: None,
                    });
                }
                pending = unprocessed;
            }
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl crate::repository::DynamoDbRepositoryTrait for DynamoDbRepository {
    async fn put_item(&self, item: &Item) -> Result<(), StorageError> {
        timed("DynamoDB", "put_item", async {
            self.client
                .put_item()
                .table_name(&self.table_name)
                .set_item(Some(item_to_dynamo_item(item)))
                .send()
                .await
                .map_err(|e| StorageError::DynamoDb {
                    context: format!("Failed to put item {}", item.item_id),
                    source: Some(e.into()),
                })?;
            Ok(())
        })
        .await
    }

    async fn get_item(&self, item_id: &str) -> Result<Option<Item>, StorageError> {
        timed("DynamoDB", "get_item", async {
            let output = self
                .client
                .get_item()
                .table_name(&self.table_name)
                .key("PK", AttributeValue::S(item_pk(item_id)))
                .key("SK", AttributeValue::S(ITEM_SK.to_string()))
                .send()
                .await
                .map_err(|e| StorageError::DynamoDb {
                    context: format!("Failed to get item {item_id}"),
                    source: Some(e.into()),
                })?;

            output
                .item
                .map(|attrs| dynamo_item_to_item(&attrs))
                .transpose()
        })
        .await
    }

    async fn update_item(
        &self,
        item: &Item,
        name: Option<&str>,
        parent_id: Option<&str>,
    ) -> Result<Item, StorageError> {
        timed("DynamoDB", "update_item", async {
            let mut updated = item.clone();
            if let Some(name) = name {
                updated.name = name.to_string();
            }
            if let Some(parent_id) = parent_id {
                updated.parent_id = parent_id.to_string();
            }

            // Name/parent both feed the children-index sort key, so rewrite it whole.
            let output = self
            .client
            .update_item()
            .table_name(&self.table_name)
            .key("PK", AttributeValue::S(item_pk(&item.item_id)))
            .key("SK", AttributeValue::S(ITEM_SK.to_string()))
            .update_expression(
                "SET #name = :name, #parent_id = :parent_id, GSI1PK = :gsi1pk, GSI1SK = :gsi1sk",
            )
            .expression_attribute_names("#name", "name")
            .expression_attribute_names("#parent_id", "parent_id")
            .expression_attribute_values(":name", AttributeValue::S(updated.name.clone()))
            .expression_attribute_values(":parent_id", AttributeValue::S(updated.parent_id.clone()))
            .expression_attribute_values(
                ":gsi1pk",
                AttributeValue::S(children_gsi_pk(&updated.parent_id)),
            )
            .expression_attribute_values(":gsi1sk", AttributeValue::S(children_gsi_sk(&updated)))
            .return_values(aws_sdk_dynamodb::types::ReturnValue::AllNew)
            .send()
            .await
            .map_err(|e| StorageError::DynamoDb {
                context: format!("Failed to update item {}", item.item_id),
                source: Some(e.into()),
            })?;

            let attrs = output.attributes.ok_or_else(|| StorageError::DynamoDb {
                context: "UpdateItem returned no attributes".to_string(),
                source: None,
            })?;

            dynamo_item_to_item(&attrs)
        })
        .await
    }

    async fn delete_item(&self, item_id: &str) -> Result<(), StorageError> {
        timed("DynamoDB", "delete_item", async {
            self.client
                .delete_item()
                .table_name(&self.table_name)
                .key("PK", AttributeValue::S(item_pk(item_id)))
                .key("SK", AttributeValue::S(ITEM_SK.to_string()))
                .send()
                .await
                .map_err(|e| StorageError::DynamoDb {
                    context: format!("Failed to delete item {item_id}"),
                    source: Some(e.into()),
                })?;
            Ok(())
        })
        .await
    }

    async fn delete_items(&self, item_ids: &[String]) -> Result<(), StorageError> {
        let requests = item_ids
            .iter()
            .map(|item_id| {
                let delete = DeleteRequest::builder()
                    .key("PK", AttributeValue::S(item_pk(item_id)))
                    .key("SK", AttributeValue::S(ITEM_SK.to_string()))
                    .build()
                    .map_err(|e| StorageError::DynamoDb {
                        context: format!("Failed to build delete for {item_id}"),
                        source: Some(e.into()),
                    })?;
                Ok(WriteRequest::builder().delete_request(delete).build())
            })
            .collect::<Result<Vec<WriteRequest>, StorageError>>()?;

        timed("DynamoDB", "delete_items", self.batch_write(requests)).await
    }

    async fn set_trash(&self, item: &Item, trash: bool) -> Result<Item, StorageError> {
        timed("DynamoDB", "set_trash", async {
            // Sparse-index swap: a trashed item leaves browse and timeline, and
            // rejoins them on restore. No `ttl` either way — the sweeper owns expiry.
            let output = if trash {
                let trashed = Item {
                    trash: true,
                    trashed_date: Some(crate::utils::time::now_as_unix_millis()),
                    ..item.clone()
                };
                let names = HashMap::from([
                    ("#trash".to_string(), "trash".to_string()),
                    ("#trashed_date".to_string(), "trashed_date".to_string()),
                    ("#gsi1pk".to_string(), "GSI1PK".to_string()),
                    ("#gsi1sk".to_string(), "GSI1SK".to_string()),
                    ("#gsi2pk".to_string(), "GSI2PK".to_string()),
                    ("#gsi2sk".to_string(), "GSI2SK".to_string()),
                ]);
                let values = HashMap::from([
                    (":trash".to_string(), AttributeValue::Bool(true)),
                    (
                        ":trashed_date".to_string(),
                        AttributeValue::N(trashed.trashed_date.unwrap_or_default().to_string()),
                    ),
                    (
                        ":gsi4pk".to_string(),
                        AttributeValue::S(trash_gsi_pk(&item.owner_id)),
                    ),
                    (
                        ":gsi4sk".to_string(),
                        AttributeValue::S(trash_gsi_sk(&trashed)),
                    ),
                ]);

                self.client
                    .update_item()
                    .table_name(&self.table_name)
                    .key("PK", AttributeValue::S(item_pk(&item.item_id)))
                    .key("SK", AttributeValue::S(ITEM_SK.to_string()))
                    .update_expression(
                        "SET #trash = :trash, #trashed_date = :trashed_date, \
                     GSI4PK = :gsi4pk, GSI4SK = :gsi4sk \
                     REMOVE #gsi1pk, #gsi1sk, #gsi2pk, #gsi2sk",
                    )
                    .set_expression_attribute_names(Some(names))
                    .set_expression_attribute_values(Some(values))
                    .return_values(aws_sdk_dynamodb::types::ReturnValue::AllNew)
                    .send()
                    .await
            } else {
                let mut expression =
                    String::from("SET #trash = :trash, GSI1PK = :gsi1pk, GSI1SK = :gsi1sk");
                let mut names = HashMap::from([("#trash".to_string(), "trash".to_string())]);
                let mut values = HashMap::from([
                    (":trash".to_string(), AttributeValue::Bool(false)),
                    (
                        ":gsi1pk".to_string(),
                        AttributeValue::S(children_gsi_pk(&item.parent_id)),
                    ),
                    (
                        ":gsi1sk".to_string(),
                        AttributeValue::S(children_gsi_sk(item)),
                    ),
                ]);

                if item.is_media() {
                    expression.push_str(", GSI2PK = :gsi2pk, GSI2SK = :gsi2sk");
                    values.insert(
                        ":gsi2pk".to_string(),
                        AttributeValue::S(media_gsi_pk(&item.owner_id)),
                    );
                    values.insert(":gsi2sk".to_string(), AttributeValue::S(media_gsi_sk(item)));
                }

                for (name, key) in [
                    ("#trashed_date", "trashed_date"),
                    ("#gsi4pk", "GSI4PK"),
                    ("#gsi4sk", "GSI4SK"),
                ] {
                    names.insert(name.to_string(), key.to_string());
                }
                expression.push_str(" REMOVE #trashed_date, #gsi4pk, #gsi4sk");

                self.client
                    .update_item()
                    .table_name(&self.table_name)
                    .key("PK", AttributeValue::S(item_pk(&item.item_id)))
                    .key("SK", AttributeValue::S(ITEM_SK.to_string()))
                    .update_expression(expression)
                    .set_expression_attribute_names(Some(names))
                    .set_expression_attribute_values(Some(values))
                    .return_values(aws_sdk_dynamodb::types::ReturnValue::AllNew)
                    .send()
                    .await
            }
            .map_err(|e| StorageError::DynamoDb {
                context: format!("Failed to update trash state for {}", item.item_id),
                source: Some(e.into()),
            })?;

            let attrs = output.attributes.ok_or_else(|| StorageError::DynamoDb {
                context: "UpdateItem returned no attributes".to_string(),
                source: None,
            })?;

            dynamo_item_to_item(&attrs)
        })
        .await
    }

    async fn set_thumbnail_state(
        &self,
        item: &Item,
        state: ThumbnailState,
    ) -> Result<Item, StorageError> {
        timed("DynamoDB", "set_thumbnail_state", async {
            let output = self
                .client
                .update_item()
                .table_name(&self.table_name)
                .key("PK", AttributeValue::S(item_pk(&item.item_id)))
                .key("SK", AttributeValue::S(ITEM_SK.to_string()))
                .update_expression("SET thumbnail_state = :state")
                .expression_attribute_values(
                    ":state",
                    AttributeValue::S(state.as_str().to_string()),
                )
                .return_values(aws_sdk_dynamodb::types::ReturnValue::AllNew)
                .send()
                .await
                .map_err(|e| StorageError::DynamoDb {
                    context: format!("Failed to set thumbnail state on {}", item.item_id),
                    source: Some(e.into()),
                })?;

            let attrs = output.attributes.ok_or_else(|| StorageError::DynamoDb {
                context: "UpdateItem returned no attributes".to_string(),
                source: None,
            })?;

            dynamo_item_to_item(&attrs)
        })
        .await
    }

    async fn delete_item_if_trashed(&self, item_id: &str) -> Result<bool, StorageError> {
        timed("DynamoDB", "delete_item_if_trashed", async {
            let result = self
                .client
                .delete_item()
                .table_name(&self.table_name)
                .key("PK", AttributeValue::S(item_pk(item_id)))
                .key("SK", AttributeValue::S(ITEM_SK.to_string()))
                .condition_expression("trash = :true")
                .expression_attribute_values(":true", AttributeValue::Bool(true))
                .send()
                .await;

            match result {
                Ok(_) => Ok(true),
                // Restored between the scan and the delete: leave its bytes alone.
                Err(e)
                    if e.as_service_error()
                        .is_some_and(is_conditional_check_failed) =>
                {
                    Ok(false)
                }
                Err(e) => Err(StorageError::DynamoDb {
                    context: format!("Failed to delete trashed item {item_id}"),
                    source: Some(e.into()),
                }),
            }
        })
        .await
    }

    async fn query_children(
        &self,
        parent_id: &str,
        limit: i32,
        cursor: Option<String>,
    ) -> Result<(Vec<Item>, Option<String>), StorageError> {
        timed(
            "DynamoDB",
            "query_children",
            self.query_paginated(
                Some("children-index"),
                "GSI1PK = :pk",
                children_gsi_pk(parent_id),
                limit,
                cursor,
                true,
            ),
        )
        .await
    }

    async fn query_media(
        &self,
        owner_id: &str,
        limit: i32,
        cursor: Option<String>,
    ) -> Result<(Vec<Item>, Option<String>), StorageError> {
        timed(
            "DynamoDB",
            "query_media",
            self.query_paginated(
                Some("media-index"),
                "GSI2PK = :pk",
                media_gsi_pk(owner_id),
                limit,
                cursor,
                false,
            ),
        )
        .await
    }

    async fn query_trash(
        &self,
        owner_id: &str,
        limit: i32,
        cursor: Option<String>,
    ) -> Result<(Vec<Item>, Option<String>), StorageError> {
        timed(
            "DynamoDB",
            "query_trash",
            self.query_paginated(
                Some("trash-index"),
                "GSI4PK = :pk",
                trash_gsi_pk(owner_id),
                limit,
                cursor,
                false,
            ),
        )
        .await
    }

    /// Owner-agnostic sweep of expired trash (ADR-H2). The filter runs on the
    /// always-projected `GSI4SK`, so no projection change is required.
    async fn scan_expired_trash(
        &self,
        cutoff_ms: i64,
        limit: i32,
        cursor: Option<String>,
    ) -> Result<(Vec<Item>, Option<String>), StorageError> {
        timed("DynamoDB", "scan_expired_trash", async {
            let mut scan = self
                .client
                .scan()
                .table_name(&self.table_name)
                .index_name("trash-index")
                .filter_expression("GSI4SK < :cutoff")
                .expression_attribute_values(
                    ":cutoff",
                    AttributeValue::S(super::utils::trash_expiry_cutoff(cutoff_ms)),
                )
                .limit(limit.clamp(1, 100));

            if let Some(key) = decode_cursor(cursor.as_deref())? {
                scan = scan.set_exclusive_start_key(Some(key));
            }

            let output = scan.send().await.map_err(|e| StorageError::DynamoDb {
                context: format!("Failed to scan expired trash before {cutoff_ms}"),
                source: Some(e.into()),
            })?;

            let items = output
                .items
                .unwrap_or_default()
                .iter()
                .map(dynamo_item_to_item)
                .collect::<Result<Vec<Item>, StorageError>>()?;

            Ok((items, encode_cursor(output.last_evaluated_key)?))
        })
        .await
    }

    async fn count_children(&self, parent_id: &str) -> Result<i32, StorageError> {
        timed("DynamoDB", "count_children", async {
            let output = self
                .client
                .query()
                .table_name(&self.table_name)
                .index_name("children-index")
                .key_condition_expression("GSI1PK = :pk")
                .expression_attribute_values(":pk", AttributeValue::S(children_gsi_pk(parent_id)))
                .select(Select::Count)
                .send()
                .await
                .map_err(|e| StorageError::DynamoDb {
                    context: format!("Failed to count children of {parent_id}"),
                    source: Some(e.into()),
                })?;

            Ok(output.count)
        })
        .await
    }

    async fn query_grants_received(&self, recipient_id: &str) -> Result<Vec<Grant>, StorageError> {
        timed("DynamoDB", "query_grants_received", async {
            let output = self
                .client
                .query()
                .table_name(&self.table_name)
                .index_name("shared-with-me-index")
                .key_condition_expression("GSI3PK = :pk")
                .expression_attribute_values(
                    ":pk",
                    AttributeValue::S(shared_with_me_gsi_pk(recipient_id)),
                )
                .send()
                .await
                .map_err(|e| StorageError::DynamoDb {
                    context: format!("Failed to query grants for {recipient_id}"),
                    source: Some(e.into()),
                })?;

            output
                .items
                .unwrap_or_default()
                .iter()
                .map(dynamo_item_to_grant)
                .collect()
        })
        .await
    }

    async fn query_grants_issued(&self, owner_id: &str) -> Result<Vec<Grant>, StorageError> {
        timed("DynamoDB", "query_grants_issued", async {
            let output = self
                .client
                .query()
                .table_name(&self.table_name)
                .key_condition_expression("PK = :pk AND begins_with(SK, :sk)")
                .expression_attribute_values(":pk", AttributeValue::S(owner_pk(owner_id)))
                .expression_attribute_values(":sk", AttributeValue::S("GRANT#".to_string()))
                .send()
                .await
                .map_err(|e| StorageError::DynamoDb {
                    context: format!("Failed to query issued grants for {owner_id}"),
                    source: Some(e.into()),
                })?;

            output
                .items
                .unwrap_or_default()
                .iter()
                .map(dynamo_item_to_grant)
                .collect()
        })
        .await
    }

    async fn put_intents(&self, intents: &[Intent]) -> Result<(), StorageError> {
        let requests = intents
            .iter()
            .map(|intent| {
                let put = PutRequest::builder()
                    .set_item(Some(intent_to_dynamo_item(intent)))
                    .build()
                    .map_err(|e| StorageError::DynamoDb {
                        context: format!("Failed to build intent put for {}", intent.item_id),
                        source: Some(e.into()),
                    })?;
                Ok(WriteRequest::builder().put_request(put).build())
            })
            .collect::<Result<Vec<WriteRequest>, StorageError>>()?;

        timed("DynamoDB", "put_intents", self.batch_write(requests)).await
    }

    async fn get_intent(&self, item_id: &str) -> Result<Option<Intent>, StorageError> {
        timed("DynamoDB", "get_intent", async {
            let output = self
                .client
                .get_item()
                .table_name(&self.table_name)
                .key("PK", AttributeValue::S(super::utils::intent_pk(item_id)))
                .key("SK", AttributeValue::S(ITEM_SK.to_string()))
                .send()
                .await
                .map_err(|e| StorageError::DynamoDb {
                    context: format!("Failed to get intent {item_id}"),
                    source: Some(e.into()),
                })?;

            output
                .item
                .map(|attrs| dynamo_item_to_intent(&attrs))
                .transpose()
        })
        .await
    }

    async fn delete_intent(&self, item_id: &str) -> Result<(), StorageError> {
        timed("DynamoDB", "delete_intent", async {
            self.client
                .delete_item()
                .table_name(&self.table_name)
                .key("PK", AttributeValue::S(super::utils::intent_pk(item_id)))
                .key("SK", AttributeValue::S(ITEM_SK.to_string()))
                .send()
                .await
                .map_err(|e| StorageError::DynamoDb {
                    context: format!("Failed to delete intent {item_id}"),
                    source: Some(e.into()),
                })?;
            Ok(())
        })
        .await
    }
}

/// DynamoDB signals a failed `ConditionExpression` as a specific service error.
fn is_conditional_check_failed(
    error: &aws_sdk_dynamodb::operation::delete_item::DeleteItemError,
) -> bool {
    error.is_conditional_check_failed_exception()
}

/// `ExclusiveStartKey` is JSON+base64 in both `Query` and `Scan`, so the two
/// share one cursor codec.
fn decode_cursor(
    cursor: Option<&str>,
) -> Result<Option<HashMap<String, AttributeValue>>, StorageError> {
    let Some(cursor_str) = cursor.filter(|value| !value.is_empty()) else {
        return Ok(None);
    };

    let decoded = base64::prelude::BASE64_STANDARD
        .decode(cursor_str)
        .map_err(|e| StorageError::InvalidRequest {
            context: "Invalid cursor format".to_string(),
            source: Some(e.into()),
        })?;
    let json: serde_json::Value =
        serde_json::from_slice(&decoded).map_err(|e| StorageError::InvalidRequest {
            context: "Invalid cursor JSON".to_string(),
            source: Some(e.into()),
        })?;
    let key =
        super::utils::json_to_dynamo_key(&json).map_err(|e| StorageError::InvalidRequest {
            context: "Invalid cursor data".to_string(),
            source: Some(e),
        })?;

    Ok(Some(key))
}

fn encode_cursor(
    key: Option<HashMap<String, AttributeValue>>,
) -> Result<Option<String>, StorageError> {
    match key {
        Some(key) if !key.is_empty() => {
            let json = super::utils::dynamo_key_to_json(&key);
            let bytes = serde_json::to_vec(&json).map_err(|e| StorageError::Serialization {
                context: "Failed to serialize cursor".to_string(),
                source: e.into(),
            })?;
            Ok(Some(base64::prelude::BASE64_STANDARD.encode(bytes)))
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use crate::repository::DynamoDbRepositoryTrait;
    use crate::repository::mock::MockDynamoDbRepository;

    /// The DynamoDB implementation is exercised through the shared mock for
    /// service-level tests; these tests pin the trait's contract on the mock
    /// (cursor round-trip, empty pages, missing items) so both stay honest.
    #[tokio::test]
    async fn test_children_query_returns_empty_page() {
        let repo = MockDynamoDbRepository::new().with_query_children_response(Ok((vec![], None)));

        let (items, cursor) = repo.query_children("PARENT#f1", 50, None).await.unwrap();

        assert!(items.is_empty());
        assert_eq!(cursor, None);
        assert_eq!(repo.query_children_calls().len(), 1);
    }

    #[tokio::test]
    async fn test_cursor_round_trip_through_query() {
        let repo = MockDynamoDbRepository::new()
            .with_query_children_response(Ok((vec![], Some("next-page".to_string()))))
            .with_query_children_response(Ok((vec![], None)));

        let (_, cursor) = repo.query_children("PARENT#f1", 50, None).await.unwrap();
        assert_eq!(cursor.as_deref(), Some("next-page"));

        repo.query_children("PARENT#f1", 50, cursor).await.unwrap();
        let calls = repo.query_children_calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].2.as_deref(), Some("next-page"));
    }

    #[tokio::test]
    async fn test_missing_item_returns_none() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(None));
        assert_eq!(repo.get_item("missing").await.unwrap(), None);
    }
}
