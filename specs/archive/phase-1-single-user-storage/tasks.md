# Phase 1 — Single-User File Storage: Tasks


## Task-to-Requirement Cross-Reference

| Task | ACs Covered | REQs Covered | ADRs |
|------|-------------|-------------|------|
| T001-T004 | — | REQ-30, REQ-31, REQ-32, REQ-33, REQ-34 | ADR-1, ADR-5, ADR-7 |
| T005 | AC-21 | REQ-28 | ADR-3 |
| T006 | — | REQ-29 | ADR-4 |
| T007 | — | REQ-30 | ADR-5 |
| T008 | — | — | — |
| T009 | — | — | — |
| T010 | AC-20 | — | — |
| T011 | AC-04 | — | — |
| T012 | AC-19 | REQ-26, REQ-27, NFR-04 | ADR-6 |
| T013 | AC-01 | REQ-01 | — |
| T014 | AC-02 | REQ-02 | — |
| T015 | AC-01, AC-02, AC-03 | REQ-01 through REQ-04 | ADR-1 |
| T016 | AC-11, AC-12, AC-13 | REQ-19, REQ-20 | ADR-2 |
| T017 | AC-11, AC-12, AC-13 | REQ-19 | ADR-2 |
| T018 | — | REQ-10, REQ-11, REQ-12, NFR-08 | ADR-2 |
| T019 | AC-04 through AC-07 | REQ-13 through REQ-16 | — |
| T020 | AC-17, AC-18 | REQ-23 | — |
| T021 | AC-17, AC-18 | REQ-23 | — |
| T022 | AC-08, AC-14, AC-19 | REQ-21, REQ-22, REQ-24, REQ-25 | — |
| T023 | — | REQ-36 | — |
| T024 | — | All | All |

## Implementation Strategy

- **MVP First:** Complete Setup + Foundational + User Story 1 (Upload) → stop and validate
- **Incremental Delivery:** Add US5 (Delete), US2+US3 (Browse+Filter), US7 (Delete Folders), one at a time
- **Existing features:** US4 (File retrieval), US6 (Create folders), US8 (Signed access) already work — verify with tests in Polish phase
- **Parallel opportunities:** Setup tasks, Foundational tasks touching different files, and independent user story phases can run concurrently

## Phase 1: Setup

All tasks in this phase can run in parallel [P]. No user stories yet — destroy/create infra and configure tools.

### T001 [P] Destroy and recreate DynamoDB table

**WHAT:** Drop existing table with old attribute names (`GSI2PK`/`GSI2SK`, `item_type = "FILE_VIEW_LINK"`), recreate with correct schema per design.md §4 Data Model. No data to migrate (requirements.md Assumption 8).

**HOW:** Update Terraform in `terraform/modules/dynamodb/main.tf` to use hyphenated attribute names (`GSI2-PK`, `GSI2-SK`), single GSI2 with `view-link-index` name, projection attributes matching the schema. Then `terraform apply` in `terraform/dev/`.

**FILES:** `terraform/modules/dynamodb/main.tf`

**RED:** `terraform plan` shows destruction of old table + creation of new one.

**GREEN:** `terraform apply` succeeds. Table exists with correct attribute names.

**REFACTOR:** N/A (infrastructure task)

### T002 [P] Disable S3 versioning

**WHAT:** Remove S3 versioning per ADR-7 (design.md §3). True deletes, no delete markers.

**HOW:** Remove `aws_s3_bucket_versioning` resource from Terraform or set `status = "Suspended"`.

**FILES:** `terraform/modules/s3_cloudfront_secure_storage/main.tf`

**RED:** `terraform plan` shows versioning resource being destroyed or suspended.

**GREEN:** `terraform apply` succeeds. S3 bucket has versioning disabled or suspended.

**REFACTOR:** N/A

### T003 [P] Update CloudFront distribution for uploads

**WHAT:** Allow PUT method on default cache behavior, use AllViewer origin request policy per ADR-1 (design.md §3). Add `s3:PutObject` to S3 bucket policy OAC statement.

**HOW:** Change `allowed_methods` to include PUT. Add `origin_request_policy_id = "216adef6-5c7f-47e4-b89f-54900e00cd02"` (AllViewer managed policy). Update bucket policy IAM document to include `s3:PutObject` alongside existing `s3:GetObject`.

**FILES:** `terraform/modules/s3_cloudfront_secure_storage/main.tf`

**RED:** `terraform plan` shows CloudFront distribution and bucket policy changes.

**GREEN:** `terraform apply` succeeds. CloudFront accepts PUT to default behavior. S3 bucket policy includes PutObject.

**REFACTOR:** N/A

### T004 [P] Add s3:DeleteObject to Lambda IAM role

**WHAT:** HTTP worker Lambda needs `s3:DeleteObject` on the storage bucket for API-led file deletion per ADR-2 (design.md §3) and REQ-34 (requirements.md §4).

**HOW:** Update the shared IAM role referenced in `terraform/dev/main.tf` to include `s3:DeleteObject` on the storage bucket ARN.

**FILES:** `terraform/dev/main.tf` (or shared IAM role Terraform if managed elsewhere)

**RED:** Verify current role lacks the permission (`aws iam simulate-principal-policy`).

**GREEN:** Terraform apply succeeds. Lambda can call `s3:DeleteObject` on the storage bucket.

**REFACTOR:** N/A

## Phase 2: Foundational

⚠️ **CRITICAL:** No user story work begins until this phase is complete. All existing code fixes and architectural changes land here.

### T005 [P] Switch TransactWriteItems to BatchWriteItem

**WHAT:** Replace `TransactWriteItems` with `BatchWriteItem` per ADR-3 (design.md §3) and REQ-28 (requirements.md §4). Implement retry for unprocessed items with exponential backoff per NFR-09.

**HOW:** Modify `DynamoDbRepository::put_file_and_view_links` in `repository/dynamodb.rs`. Items are grouped into batches of 25. Use `batch_write_item()` with a retry loop checking `unprocessed_items`. Add retry utility function.

**FILES:** `src/repository/dynamodb.rs`

**RED:** Write test `test_put_file_and_view_links_batch_write` in the existing `#[cfg(test)]` module. Verify it FAILS before implementation (old code still uses TransactWriteItems). Use `MockDynamoDbRepository` to verify batch behavior.

```bash
cargo test --lib repository::dynamodb::tests::test_put_file_and_view_links_batch_write -- --nocapture
```

**GREEN:** Implement BatchWriteItem. Run the test — must PASS.

```bash
cargo test --lib repository::dynamodb::tests -- --nocapture
```

**REFACTOR:** Extract retry logic into a helper function `batch_write_with_retry`. Run tests + clippy.

```bash
cargo test --lib repository::dynamodb::tests -- --nocapture
cargo clippy --all-targets --all-features
```

**EDGE CASES:** Empty ViewLinks slice (0 items, no-op). Exactly 25 items (single batch boundary). 100+ items (multiple batches). Unprocessed items on first attempt (retry logic). All items unprocessed after max retries (returns error).

### T006 [P] Consolidate item_type to single "VIEW_LINK"

**WHAT:** Change all ViewLink `item_type` values from `"FILE_VIEW_LINK"` / `"FOLDER_VIEW_LINK"` to `"VIEW_LINK"` per ADR-4 (design.md §3) and REQ-29 (requirements.md §4). Discriminate on `resource_id.starts_with("FOLDER#")`.

**HOW:** In `repository/utils.rs`, change `view_link_to_dynamo_item()` to always write `"VIEW_LINK"`. Change `dynamo_item_to_view_link()` to check `resource_id.starts_with("FOLDER#")` instead of `item_type == "FOLDER_VIEW_LINK"`. Update the GSI2 Terraform projection if `item_type` is listed there.

**FILES:** `src/repository/utils.rs`, `terraform/modules/dynamodb/main.tf`

**RED:** Run existing roundtrip tests — they FAIL because they expect old `item_type` values.

```bash
cargo test --lib repository::utils::tests -- --nocapture
```

**GREEN:** Fix the implementation. Update test expectations to `"VIEW_LINK"`. Tests PASS.

```bash
cargo test --lib repository::utils::tests -- --nocapture
```

**REFACTOR:** Remove any remaining references to `"FILE_VIEW_LINK"` or `"FOLDER_VIEW_LINK"` in comments, test fixtures, or error messages. Run full test suite.

```bash
cargo test --all-targets -- --nocapture
cargo clippy --all-targets --all-features
```

**EDGE CASES:** File ViewLink with `resource_id` = bare hash (no `FOLDER#` prefix) → correctly identified as file. Folder marker with `resource_id` = `"FOLDER#media/photos/"` → correctly identified as folder. Malformed `resource_id` with only `"FOLDER#"` → treated as folder (defensive).

### T007 [P] Rename GSI attributes to use hyphens

**WHAT:** Rename `GSI2PK` → `GSI2-PK` and `GSI2SK` → `GSI2-SK` in all code per ADR-5 (design.md §3) and REQ-30 (requirements.md §4). Terraform was updated in T001.

**HOW:** Search and replace `GSI2PK` → `GSI2-PK` and `GSI2SK` → `GSI2-SK` in `repository/dynamodb.rs` and `repository/utils.rs`. All DynamoDB query builders and attribute maps must use the new names.

**FILES:** `src/repository/dynamodb.rs`, `src/repository/utils.rs`

**RED:** `cargo build` fails with compile errors (old attribute names removed from code but still referenced).

```bash
cargo build 2>&1 | head -20
```

**GREEN:** Update all references to use hyphenated names. `cargo build` succeeds.

```bash
cargo build
```

**REFACTOR:** Verify no remaining `GSI2PK` or `GSI2SK` strings anywhere in source.

```bash
grep -r "GSI2PK\|GSI2SK" src/ && echo "FOUND - fix remaining" || echo "CLEAN"
cargo test --all-targets -- --nocapture
```

### T008 [P] Set Mock strict mode default to true

**WHAT:** Change mock `strict` field default from `false` to `true` per master AGENTS.md P19 (tests fail loudly on unconfigured mocks).

**HOW:** In `repository/mock.rs`, change `AtomicBool::new(false)` to `AtomicBool::new(true)` for `MockDynamoDbRepository`, `MockS3Repository`, and `MockSsmRepository`.

**FILES:** `src/repository/mock.rs`

**RED:** Run tests that rely on default mock behavior — some FAIL because mocks now panic on exhaustion.

```bash
cargo test --all-targets -- --nocapture 2>&1 | tail -30
```

**GREEN:** Fix failing tests by explicitly configuring mock responses for every call they make. Tests PASS.

```bash
cargo test --all-targets -- --nocapture
```

**REFACTOR:** Run clippy.

```bash
cargo clippy --all-targets --all-features
```

**EDGE CASES:** Tests that intentionally exhaust mocks must now use `set_strict_mode(false)`.

### T009 [P] Make cloudfront_domain required when http feature is active

**WHAT:** Remove `Option` wrapper from `AppState.cloudfront_domain` per design review (the domain is always required when serving HTTP). Fail at startup if not configured.

**HOW:** In `state.rs`, change `cloudfront_domain: Option<String>` to `cloudfront_domain: String` (gated under `#[cfg(feature = "http")]`). In `main.rs`, fail with a clear error if `config().cloudfront` is `None` when starting with `http` feature. Update all handlers that currently `match` on the Option to use the field directly.

**FILES:** `src/state.rs`, `src/main.rs`, `src/handler/http/list.rs`

**RED:** `cargo build --features http` fails with type errors (handlers still match on Option).

```bash
cargo build --features http 2>&1 | head -20
```

**GREEN:** Fix `AppState::new()` signature, `main.rs` initialization, and handler code. Build succeeds.

```bash
cargo build --features http
cargo test --all-targets -- --nocapture
```

**REFACTOR:** Remove all `None` branch handling for cloudfront_domain from handlers.

```bash
cargo clippy --all-targets --all-features
```

### T010 [P] Include error context in HTTP details for all 4xx errors

**WHAT:** Update `From<StorageError> for HttpError` to pass the `context` field into `details` for all 4xx error variants per AC-20 (requirements.md §3) and design.md §8.

**HOW:** In `handler/http/error.rs`, modify the 400, 401, and 404 branches to include `Some(err.to_string())` or the relevant context string. The JwtParse variant should NOT include token details (security).

**FILES:** `src/handler/http/error.rs`

**RED:** Run existing error mapping tests — they FAIL because expected `details` change from `None` to `Some(...)` for 4xx variants.

```bash
cargo test --lib handler::http::error::tests -- --nocapture
```

**GREEN:** Update `From<StorageError>` impl. Update test expectations. Tests PASS.

```bash
cargo test --lib handler::http::error::tests -- --nocapture
```

**REFACTOR:** Add test verifying JwtParse does NOT leak token details.

```bash
cargo clippy --all-targets --all-features
```

**EDGE CASES:** InvalidRequest with path traversal → details contains specific path issue. NotFound → details contains what was not found. JwtParse → details is None (security). InternalError → details is sanitized context.

### T011 [P] Move folder-path normalization from handler to service

**WHAT:** The `list_folder_contents` service is a pass-through. Move the path normalization logic from `list.rs` handler into the service so it earns its keep.

**HOW:** In `service/file/list.rs`, accept the raw `path` parameter, apply trailing-slash normalization and empty-path handling. The handler calls the service with the raw path. Acceptance criteria AC-04 (trailing slash routing) must still work.

**FILES:** `src/service/file/list.rs`, `src/handler/http/list.rs`

**RED:** Write a test `test_list_folder_contents_normalizes_path` verifying that calling with `"photos"` (no trailing slash) normalizes to `"photos/"`. Test FAILS before implementation.

```bash
cargo test --lib service::file::list::tests::test_list_folder_contents_normalizes_path -- --nocapture
```

**GREEN:** Implement normalization in the service. Handler is simplified. Test PASSES.

```bash
cargo test --lib service::file::list::tests -- --nocapture
```

**REFACTOR:** Verify handler tests still pass after simplification.

```bash
cargo test --lib handler::http::list::tests -- --nocapture
cargo clippy --all-targets --all-features
```

**EDGE CASES:** Empty path `""` → `""` (root). Path `"photos"` → `"photos/"`. Path `"photos/"` → `"photos/"` (idempotent). Path `"photos/2024/"` → unchanged.

### T012 [P] Implement JWT local verification with JWKS caching

**WHAT:** Replace `insecure_decode` with full JWT verification per ADR-6 (design.md §3) and REQ-26, REQ-27 (requirements.md §4). Cache JWKS in memory as part of `AppState`. Service fails to start if JWKS fetch fails.

**HOW:** Create `src/utils/jwks.rs` with `JwksCache` struct that fetches JWKS from `https://www.googleapis.com/service_accounts/v1/jwk/securetoken@system.gserviceaccount.com` at startup. Create `src/utils/jwt_validator.rs` wrapping `jsonwebtoken::decode` with Firebase-specific Validation (aud = project ID, iss = `https://securetoken.google.com/{project_id}`). Add `JwtValidator` to `AppState` (feature-gated under `http`). Update `extract_user_id_from_jwt` to use the validator. Add Firebase project ID to config.

**FILES:** `src/utils/jwks.rs` (new), `src/utils/jwt_validator.rs` (new), `src/utils/jwt.rs`, `src/state.rs`, `src/config.rs`, `src/main.rs`

**RED:** Write tests: `test_jwks_fetch_success`, `test_jwt_verify_valid_token`, `test_jwt_verify_expired_token`, `test_jwt_verify_wrong_audience`. Tests FAIL (JwtValidator doesn't exist yet).

```bash
cargo test --lib utils::jwt_validator::tests -- --nocapture 2>&1 | head -5
```

**GREEN:** Implement JwksCache and JwtValidator. Update extract_user_id_from_jwt. Wire into AppState and main.rs. Tests PASS.

```bash
cargo test --lib utils::jwt_validator::tests -- --nocapture
cargo test --lib utils::jwt::tests -- --nocapture
```

**REFACTOR:** Run full test suite. Ensure existing tests that use JWT still pass with real verification.

```bash
cargo test --all-targets -- --nocapture
cargo clippy --all-targets --all-features
```

**EDGE CASES:** JWKS fetch fails → service fails to start. Token with unknown `kid` → verify fails. Token signed with rotated key (not in cache) → refresh JWKS and retry. Missing `user_id` claim → 401. Missing `aud` claim → 401.

## Phase 3: User Story 1 — Upload Files (Priority: P1) 🎯 MVP

**Story:** As a user, I want to upload files from my browser to my storage. (requirements.md §2, US1)

**ACs covered:** AC-01, AC-02, AC-03

### T013 [P] [US1] Add CreateUploadRequest and CreateUploadResponse DTOs

**WHAT:** Define request/response types for `POST /storage/uploads` per design.md §5.1.

**HOW:** Create `CreateUploadRequest` (with `files: Vec<UploadFileRequest>`) and `CreateUploadResponse` in `handler/http/dto/storage.rs`. Each `UploadFileRequest` has `path: String` and `content_type: String`. Response has `uploads: Vec<UploadInfo>` with `path` and `expires_at`. Add JsonSchema derives for OpenAPI.

**FILES:** `src/handler/http/dto/storage.rs`

**RED:** Write `test_upload_request_deserialization` and `test_upload_response_serialization`. Tests FAIL (types don't exist).

```bash
cargo test --lib handler::http::dto::storage::tests -- --nocapture 2>&1 | head -10
```

**GREEN:** Implement DTOs. Tests PASS.

```bash
cargo test --lib handler::http::dto::storage::tests -- --nocapture
```

**REFACTOR:** N/A (data types only)

### T014 [P] [US1] Implement upload path validation service

**WHAT:** Validate file paths per AC-02 and REQ-02 (requirements.md §4). No leading `/`, no `..`, no `//`, no null bytes, no `.`/`..` segments.

**HOW:** Create `service/file/upload.rs` with `validate_upload_path(path: &str) -> Result<(), StorageError>`. Each validation failure returns `StorageError::InvalidRequest` with specific context.

**FILES:** `src/service/file/upload.rs` (new), `src/service/file.rs` (add `pub mod upload;`)

**RED:** Write tests for all validation rules. Tests FAIL.

```bash
cargo test --lib service::file::upload::tests -- --nocapture
```

**GREEN:** Implement validation. Tests PASS.

```bash
cargo test --lib service::file::upload::tests -- --nocapture
```

**REFACTOR:** Ensure context strings are descriptive (e.g., "File path must not contain '..' segments").

```bash
cargo clippy --all-targets --all-features
```

**EDGE CASES:** Empty path → invalid. Path with only spaces → valid (not explicitly blocked). Path starting with `/` → invalid. Path with `..` → invalid. Path with `//` → invalid. Path with null bytes → invalid. Path with `.` segment (e.g., `photos/./cat.jpg`) → invalid. Path with `..` segment (e.g., `photos/../cat.jpg`) → invalid. Unicode paths → valid.

### T015 [US1] Implement upload handler and route

**WHAT:** Wire `POST /storage/uploads` handler per design.md §5.1. Validates JWT, validates each file path, returns authorization response.

**HOW:** Create `handler/http/upload.rs` with `upload_files` handler. Extract user_id from JWT, validate each file's path via `validate_upload_path`, return `CreateUploadResponse`. Add route in `routes.rs`. Add OpenAPI docs. Client uploads via cookie (no signed URL generation needed).

**FILES:** `src/handler/http/upload.rs` (new), `src/handler/http.rs` (add module), `src/handler/http/routes.rs`

**RED:** Write integration tests: `test_upload_valid`, `test_upload_path_traversal`, `test_upload_empty_path`, `test_upload_missing_auth`. Tests FAIL.

```bash
cargo test --lib handler::http::upload::tests -- --nocapture
```

**GREEN:** Implement handler and route. Tests PASS.

```bash
cargo test --lib handler::http::upload::tests -- --nocapture
```

**REFACTOR:** Add OpenAPI documentation for the upload endpoint.

```bash
cargo test --lib handler::http::routes::tests -- --nocapture
cargo clippy --all-targets --all-features
```

**EDGE CASES:** Missing auth header → 400. Invalid JWT → 401. Empty files array → 200 with empty uploads. Single file → 200. Multiple files → 200 with matching count. Path with null bytes → 400 with specific details.

**Checkpoint:** Upload authorization endpoint is functional. Client can call `POST /storage/uploads`, get validation, then PUT files to CloudFront with signed cookies. File ingestion via S3→SQS→Lambda is already working (existing code).

## Phase 4: User Story 5 — Delete Files (Priority: P1)

**Story:** As a user, I want to delete files I no longer need. (requirements.md §2, US5)

**ACs covered:** AC-11, AC-12, AC-13

### T016 [US5] Implement file deletion service

**WHAT:** Delete FILE item, all ViewLinks, and S3 object per ADR-2 (design.md §3) and REQ-19, REQ-20 (requirements.md §4). DynamoDB deletion first, then S3 SDK.

**HOW:** Create `service/file/delete.rs` with `delete_file(user_id, file_path, dynamodb_repo, s3_repo)`. Steps: query FILE item → verify ownership → delete ViewLinks (query by `VIEWLINK#{owner_id}#FILE#{file_id}` pattern) → delete FILE item → call `s3_repo.delete_object(bucket, key)`. Return success or appropriate error.

**FILES:** `src/service/file/delete.rs` (new), `src/service/file.rs` (add module), `src/repository.rs` (add `delete_object` to `S3RepositoryTrait`), `src/repository/s3.rs`, `src/repository/mock.rs`

**RED:** Write tests: `test_delete_file_success`, `test_delete_file_not_found`, `test_delete_file_not_owner`, `test_delete_file_s3_failure`. Tests FAIL.

```bash
cargo test --lib service::file::delete::tests -- --nocapture
```

**GREEN:** Implement deletion service. Add `delete_object` to `S3RepositoryTrait`. Implement in real and mock S3 repos. Tests PASS.

```bash
cargo test --lib service::file::delete::tests -- --nocapture
cargo test --lib repository::mock -- --nocapture
```

**REFACTOR:** Ensure delete is idempotent — deleting already-deleted items succeeds.

```bash
cargo clippy --all-targets --all-features
```

**EDGE CASES:** FILE item doesn't exist → NotFound. Owner mismatch → AccessDenied. S3 object already deleted → idempotent success. Multiple ViewLinks (owner only in Phase 1) → all deleted. Empty file_path → bad request.

### T017 [US5] Implement DELETE file handler and route

**WHAT:** Wire `DELETE /storage/{user_id}/{file_path}` per design.md §5.4.

**HOW:** Add `delete_file` handler in `handler/http/` (can be in `list.rs` or new file). Extract user_id from JWT, extract file_path from URL, call delete service, return 204/403/404.

**FILES:** `src/handler/http/list.rs` or new file, `src/handler/http/routes.rs`

**RED:** Write integration tests: `test_delete_file_success`, `test_delete_file_not_found`, `test_delete_file_wrong_owner`. Tests FAIL.

```bash
cargo test --lib handler::http::list::tests -- --nocapture
```

**GREEN:** Implement handler and route. Tests PASS.

```bash
cargo test --lib handler::http::list::tests -- --nocapture
```

**REFACTOR:** Add OpenAPI docs. Ensure error responses include context in details.

```bash
cargo test --all-targets -- --nocapture
cargo clippy --all-targets --all-features
```

**EDGE CASES:** Missing auth → 400. Not owner → 403 (AC-13). File not found → 404 (AC-12). Successful delete → 204 (AC-11). Delete already-deleted file → 404.

### T018 [US5] Implement ObjectRemoved SQS handler

**WHAT:** Uncomment and implement ObjectRemoved handling in SQS worker per REQ-10, REQ-11, REQ-12 (requirements.md §4). The handler must be idempotent and handle all edge cases.

**HOW:** In `handler/sqs/worker.rs`, uncomment the ObjectRemoved branch. Create `service/file/delete_sqs.rs` with `handle_file_removed(file, dynamodb_repo)`. Steps: compute file_id from S3 key (SHA-256), delete ViewLinks for the file, delete FILE grants if any exist, delete FILE item. All deletes are idempotent.

**FILES:** `src/handler/sqs/worker.rs`, `src/service/file/delete_sqs.rs` (new), `src/service/file.rs`

**RED:** Write tests: `test_handle_file_removed_success`, `test_handle_file_removed_already_deleted` (idempotent), `test_handle_file_removed_placeholder_key`. Tests FAIL.

```bash
cargo test --lib handler::sqs::worker::tests -- --nocapture
```

**GREEN:** Implement handler. Uncomment ObjectRemoved branch in worker. Tests PASS.

```bash
cargo test --lib handler::sqs::worker::tests -- --nocapture
```

**REFACTOR:** Ensure zero-byte placeholder keys (ending in `/`) are skipped (REQ-12). Verify URL-decoded keys work.

```bash
cargo test --all-targets -- --nocapture
cargo clippy --all-targets --all-features
```

**EDGE CASES:** File already deleted from DynamoDB → idempotent success (NFR-08). Zero-byte placeholder → skipped. URL-encoded S3 key → decoded before processing. Missing bucket/key in event → logged and skipped. ViewLinks already deleted → no-op. FILE item already deleted → no-op.

**Checkpoint:** File deletion is fully functional. API deletes synchronously, SQS handler provides idempotent safety net. Verify: upload a file, browse it, delete it, confirm it is gone from listings.

## Phase 5: User Story 2+3 — Browse Folders + Media Type Filter (P1/P2)

**Story:** As a user, I want to see my folder contents sorted, with optional media type filtering. (requirements.md §2, US2, US3)

**ACs covered:** AC-04, AC-05, AC-06, AC-07

**Note:** Folder browsing already works via GSI2. This phase adds the `media_type` filter parameter and verifies existing behavior.

### T019 [US2][US3] Add media_type filter to list folder query

**WHAT:** Add `media_type: Option<String>` to `ListParams` in the handler, pass it through to `find_view_links_by_folder`, and add a `FilterExpression` on the GSI2 query per AC-07 and design.md §5.2.

**HOW:** Add `media_type` field to `ListParams` in `handler/http/list.rs`. Update `service/file/list.rs` to accept and pass through `media_type: Option<String>`. Update `DynamoDbRepositoryTrait::find_view_links_by_folder` to accept `media_type: Option<String>`. In `repository/dynamodb.rs`, add `FilterExpression` for `begins_with(media_type, "{media_type}")` when the parameter is present.

**FILES:** `src/handler/http/list.rs`, `src/service/file/list.rs`, `src/repository.rs`, `src/repository/dynamodb.rs`, `src/repository/mock.rs`

**RED:** Write integration test `test_list_folder_with_media_type_filter`. Test FAILS (filter not implemented).

```bash
cargo test --lib handler::http::list::tests -- --nocapture
```

**GREEN:** Implement filter across all layers. Tests PASS. Verify: query without filter returns all items; query with `media_type=Image` returns only Image items and no folders.

```bash
cargo test --lib handler::http::list::tests -- --nocapture
cargo test --lib service::file::list::tests -- --nocapture
```

**REFACTOR:** Update OpenAPI docs to document the `media_type` query parameter.

```bash
cargo test --all-targets -- --nocapture
cargo clippy --all-targets --all-features
```

**EDGE CASES:** Filter `media_type=Image` → folders excluded (their media_type is "Folder"). Filter `media_type=Unknown` → returns files with Unknown type. Filter `media_type=InvalidType` → returns empty items (no match). Filter with empty string → treated as no filter. Combined with pagination → filter applies before limit.

**Checkpoint:** Folder browsing is complete with optional media type filtering. Folders appear first, files sorted by created_date descending, pagination works. Verify: upload mixed content, browse with and without media_type filter.

## Phase 6: User Story 7 — Delete Empty Folders (Priority: P2)

**Story:** As a user, I want to delete empty folders. (requirements.md §2, US7)

**ACs covered:** AC-17, AC-18

### T020 [US7] Implement folder deletion service

**WHAT:** Check folder is empty via GSI2 query, then delete the folder marker ViewLink per REQ-23 and design.md §5.6.

**HOW:** Create `service/folder/delete.rs` with `delete_folder(repo, user_id, folder_path)`. Check emptiness: query GSI2 with `GSI2-PK = VIEWER#{user_id}#FOLDER#{folder_path}` with limit=1. If any items exist, return FOLDER_NOT_EMPTY error. If empty, delete the ViewLink with `SK = VIEWLINK#{user_id}#FOLDER#{folder_path}`.

**FILES:** `src/service/folder/delete.rs` (new), `src/service/folder.rs`

**RED:** Write tests: `test_delete_empty_folder`, `test_delete_non_empty_folder`, `test_delete_nonexistent_folder`. Tests FAIL.

```bash
cargo test --lib service::folder::delete::tests -- --nocapture
```

**GREEN:** Implement deletion service. Tests PASS.

```bash
cargo test --lib service::folder::delete::tests -- --nocapture
```

**REFACTOR:** Ensure error messages include folder path in context.

```bash
cargo clippy --all-targets --all-features
```

**EDGE CASES:** Folder with files → 400 FOLDER_NOT_EMPTY (AC-18). Folder with subfolders only → 400. Empty folder → 204 (AC-17). Root folder → rejected (empty path). Recently-uploaded file not yet in GSI2 (eventual consistency) → may allow delete. Accepted — sub-second window.

### T021 [US7] Implement DELETE folder handler and route

**WHAT:** Wire `DELETE /storage/{user_id}/{folder_path}/` per design.md §5.6. Route already partially exists via wildcard routing — ensure trailing slash triggers folder deletion.

**HOW:** Extend the wildcard route handler in `list.rs` or create a dedicated folder delete handler. When path ends with `/` AND method is DELETE, route to folder deletion instead of folder listing.

**FILES:** `src/handler/http/list.rs`, `src/handler/http/routes.rs`

**RED:** Write integration tests: `test_delete_empty_folder`, `test_delete_non_empty_folder`. Tests FAIL.

```bash
cargo test --lib handler::http::list::tests -- --nocapture
```

**GREEN:** Implement handler routing logic. Tests PASS.

```bash
cargo test --lib handler::http::list::tests -- --nocapture
```

**REFACTOR:** Add OpenAPI docs. Verify folder listing still works on GET.

```bash
cargo test --all-targets -- --nocapture
cargo clippy --all-targets --all-features
```

**EDGE CASES:** DELETE without trailing slash → 404 (treated as file deletion). DELETE with trailing slash on non-existent folder → 404. DELETE on empty folder → 204. DELETE on folder with contents → 400.

**Checkpoint:** Folder deletion is complete. Users can create, browse, and delete folders.

## Phase 7: Polish & Cross-Cutting

### T022 [P] Verify existing features with final tests

**WHAT:** Confirm US4 (File retrieval), US6 (Folder creation), US8 (Signed access) still work after all foundational changes per AC-08, AC-14, AC-19 (requirements.md). These features already exist - verify they pass, fix any broken tests.

**HOW:** Run existing test suites for these features. If foundational changes (mock strict mode, error context format) broke tests, update test expectations.

**FILES:** `src/handler/http/access.rs`, `src/handler/http/folder.rs`, `src/handler/http/list.rs`

**RED:** Run full test suite - identify failing tests caused by foundational changes.

```bash
cargo test --all-targets -- --nocapture 2>&1 | tail -30
```

**GREEN:** Fix all test failures caused by foundational changes. Update mock expectations for strict mode. Update expected error `details` format. Full suite PASSES.

```bash
cargo test --all-targets -- --nocapture
```

**REFACTOR:** Clippy and format check. Ensure all test descriptions are accurate.

```bash
cargo clippy --all-targets --all-features
cargo fmt --check
```

**EDGE CASES:** Health endpoint returns 200 after all changes. Signed access cookies still have correct attributes. Folder creation remains idempotent. File metadata response includes all fields.

### T023 [P] Update OpenAPI documentation for all new endpoints

**WHAT:** Ensure all new endpoints (upload, file delete, folder delete) have OpenAPI documentation. Update existing endpoint docs for any parameter changes (media_type filter).

**HOW:** Add `upload_docs`, `delete_file_docs`, `delete_folder_docs` in respective handler files. Update `openapi.rs` if needed for wildcard route documentation. Verify `/storage/documentation/openapi.json` includes all endpoints.

**FILES:** `src/handler/http/upload.rs`, `src/handler/http/list.rs`, `src/handler/http/openapi.rs`, `src/handler/http/routes.rs`

**RED:** Test `test_openapi_json_has_required_endpoints` FAILS (new endpoints not yet documented).

```bash
cargo test --lib handler::http::routes::tests -- --nocapture
```

**GREEN:** Add documentation. Update the routes test to check for new endpoints. Tests PASS.

```bash
cargo test --lib handler::http::routes::tests -- --nocapture
```

**REFACTOR:** Verify OpenAPI spec is valid JSON and includes all request/response schemas.

```bash
cargo test --all-targets -- --nocapture
```

### T024 [P] Final integration test sweep

**WHAT:** Full end-to-end verification: upload → browse → filter → get metadata → delete file → delete folder → health check → OpenAPI docs.

**HOW:** Run complete test suite. Verify 100% pass rate. Verify clippy clean. Verify fmt clean.

```bash
cargo test --all-targets -- --nocapture
cargo clippy --all-targets --all-features
cargo fmt --check
cargo build --features http
cargo build --features sqs
```

**EDGE CASES:** All previously documented edge cases in requirements.md §10 must have corresponding test coverage.

## Dependencies & Execution Order

### Phase dependencies

```
Setup (T001-T004) [P]
    ↓
Foundational (T005-T012) [P]
    ↓
US1 Upload (T013-T015)
    ↓
US5 Delete Files (T016-T018)
    ↓
US2+US3 Browse+Filter (T019)
    ↓
US7 Delete Folders (T020-T021)
    ↓
Polish (T022-T024) [P]
```

### Within Foundational: all [P] — can run concurrently

T005-T012 touch different files and have no cross-dependencies. Run all in parallel.

### Within User Stories: sequential with internal [P]

- **US1:** T013 [P] and T014 [P] must complete before T015 (handler depends on DTOs + service)
- **US5:** T016 must complete before T017 (handler depends on service). T018 [P] (SQS handler independent of API handler)
- **US2+US3:** T019 is a single task
- **US7:** T020 must complete before T021
- **Polish:** T022-T024 all [P]

### Cross-story dependencies

- **T005, T006, and T007 all touch `repository/dynamodb.rs` or `repository/utils.rs`** - although marked [P], merge sequentially or use separate branches to avoid conflicts.
- US5 (Delete) SHOULD NOT start before US1 (Upload) — delete needs a file to delete
- US2+US3 (Browse) can run in parallel with US1 — browsing works on empty folders
- US7 (Delete Folders) can run anytime after Foundational
