# Phase 1 — Single-User File Storage: Design

## 1. Architecture Overview

```
┌─────────────────────────────────────────────────────────────────────┐
│                        from-the-hart-tech-website                    │
│                        (Nuxt 3 SPA, browser)                        │
└──────┬──────────┬──────────┬──────────┬──────────┬──────────────────┘
       │          │          │          │          │
       │ GET      │ POST     │ GET      │ DELETE   │ GET
       │ /access  │ /uploads │ /{path}  │ /{path}  │ /{path}/
       │          │          │          │          │
       ▼          ▼          ▼          ▼          ▼
┌─────────────────────────────────────────────────────────────────────┐
│                    Cloudflare Worker (API Gateway)                   │
│                    Validates JWT, forwards to Lambda                │
└──────────────────────────────────┬──────────────────────────────────┘
                                   │
                                   ▼
┌─────────────────────────────────────────────────────────────────────┐
│                     Lambda (HTTP worker)                             │
│                     from-the-hart-storage                            │
│                                                                      │
│  ┌──────────┐ ┌──────────┐ ┌───────────┐ ┌──────────┐ ┌─────────┐  │
│  │  access  │ │  upload  │ │   list    │ │   file   │ │  folder │  │
│  │ handler  │ │ handler  │ │  handler  │ │ handler  │ │ handler │  │
│  └────┬─────┘ └────┬─────┘ └─────┬─────┘ └────┬─────┘ └────┬────┘  │
│       │            │             │            │            │        │
│  ┌────┴────────────┴─────────────┴────────────┴────────────┴─────┐  │
│  │                        Service Layer                            │  │
│  │  CloudFrontSigner  │  file::list  │  file::get  │  folder::*   │  │
│  └────────────────────────────┬───────────────────────────────────┘  │
│                               │                                      │
│  ┌────────────────────────────┴───────────────────────────────────┐  │
│  │                     Repository Layer                            │  │
│  │  DynamoDbRepository  │  S3Repository  │  SsmRepository          │  │
│  └────────────────────────────┬───────────────────────────────────┘  │
│                               │                                      │
└───────────────────────────────┼──────────────────────────────────────┘
                                │
                    ┌───────────┴───────────┐
                    ▼                       ▼
              ┌───────────┐          ┌───────────┐
              │ DynamoDB   │          │    SSM    │
              │ (metadata) │          │ (RSA key) │
              └───────────┘          └───────────┘

┌─────────────────────────────────────────────────────────────────────┐
│                     Lambda (SQS worker)                              │
│                     bootstrap_sqs                                    │
│                                                                      │
│  ┌──────────────────────────────────────────────────────────────┐   │
│  │  SQS Event Handler                                            │   │
│  │  ObjectCreated → handle_file_created                          │   │
│  │  ObjectRemoved → handle_file_removed                          │   │
│  └──────────────────────────┬───────────────────────────────────┘   │
│                             │                                        │
│  ┌──────────────────────────┴───────────────────────────────────┐   │
│  │  Service Layer                                                │   │
│  │  file::create  │  metadata::MetadataService                   │   │
│  └──────────────────────────┬───────────────────────────────────┘   │
│                             │                                        │
│  ┌──────────────────────────┴───────────────────────────────────┐   │
│  │  Repository Layer                                              │   │
│  │  DynamoDbRepository  │  S3Repository                          │   │
│  └──────────────────────────┬───────────────────────────────────┘   │
└─────────────────────────────┼────────────────────────────────────────┘
                              │
              ┌───────────────┼───────────────┐
              ▼               ▼               ▼
        ┌───────────┐  ┌───────────┐  ┌───────────┐
        │ DynamoDB   │  │    S3     │  │    SQS    │
        │ (metadata) │  │  (files)  │  │  (events) │
        └───────────┘  └─────┬─────┘  └───────────┘
                             │
              ┌──────────────┴──────────────┐
              │ Client uploads/downloads    │
              │ directly via CloudFront     │
              ▼                             ▼
        ┌───────────────────────────────────────────┐
        │              CloudFront CDN                │
        │  Signed cookies / URLs                    │
        │  Origin Access Control (OAC)              │
        └───────────────────┬───────────────────────┘
                            │
                            ▼
                    ┌───────────────┐
                    │   S3 Bucket   │
                    │   (private)   │
                    └───────────────┘
```

### Data flow summary

| Flow | Entry | Path |
|------|-------|------|
| Upload | `POST /storage/uploads` → client PUT to CloudFront | CloudFront → S3 → SQS → Lambda → DynamoDB |
| Browse | `GET /storage/{user_id}/{path}/` | Lambda → DynamoDB (GSI2) |
| File retrieval | `GET /storage/{user_id}/{file_path}` | Lambda → DynamoDB (base table) |
| File access | `GET https://{cf_domain}/{user_id}/{file_path}` | Browser → CloudFront → S3 |
| File deletion | `DELETE /storage/{user_id}/{file_path}` | Lambda → DynamoDB → S3 SDK → SQS → Lambda |
| Folder CRUD | `POST/DELETE /storage/folders` or `/{path}/` | Lambda → DynamoDB |
| Signed access | `GET /storage/access` | Lambda → SSM (key) → RSA sign → `Set-Cookie` |

## 2. Technology Stack

| Layer | Technology | Rationale |
|-------|------------|-----------|
| Language | Rust (stable, edition 2024) | Master AGENTS.md P16; existing project |
| HTTP framework | Axum 0.8 | Already in use; tower integration; aide for OpenAPI |
| Lambda runtime | `lambda_http` (HTTP), `lambda_runtime` (SQS) | Feature-gated per master AGENTS.md P2 |
| Database | DynamoDB (single-table, on-demand) | Master AGENTS.md P1; existing schema |
| File storage | S3 + CloudFront OAC | Existing infrastructure; signed cookie auth |
| Auth | Firebase JWT + local JWKS verification | GCP Identity Platform; local verify for defense-in-depth (AC-19, REQ-26) |
| Signing | RSA PKCS#1 v1.5 + SHA-1 (`rsa` 0.9, `sha1` 0.10) | CloudFront signed cookie format |
| Config | `dotenvy` + env vars → typed `AppConfig` | Existing; no config crate dependency |
| Logging | `tracing` + JSON subscriber | Existing; structured logging (REQ-37) |
| Testing | `tokio::test` + `axum-test` + co-located `#[cfg(test)]` | Existing; mock VecDeque pattern (master AGENTS.md P19) |
| OpenAPI | `aide` 0.16.0-alpha.4 + `schemars` 1 | Auto-generated from route schemas; master AGENTS.md P11 |

## 3. Architecture Decisions

### ADR-1: Cookie-based auth for all file operations (AC-03, AC-19, US1, US8)

**Context:** Files are served through CloudFront with signed cookies. The client needs to upload and download. We could use per-file signed URLs or a wildcard cookie.

**Options considered:**
1. Per-file signed URLs generated in API responses (as old spec §5.4.1 describes)
2. Wildcard signed cookies scoped to `/{user_id}/*`, obtained once via `GET /storage/access`

**Decision:** Option 2 — cookies for all operations.

**Rationale:**
- Single auth mechanism for reads + writes — no mixed URL/cookie complexity
- No RSA signing overhead on folder listings (50-100 signatures per page would add 200-300ms)
- GETs are the hot path and must not be slowed down (NFR-01: 30ms listing p99)
- Per-file validation happens at the API layer (`POST /storage/uploads`), not in the CloudFront signature

**Consequences:**
- Client must call `/storage/access` before any file access
- Cookies expire in 1 hour; client must refresh
- CloudFront must accept PUT in allowed methods (Terraform change)
- Upload content-type enforcement is API-level, not edge-level

### ADR-2: API-led file deletion with idempotent SQS cleanup (AC-11, AC-12, AC-13, US5)

**Context:** Files can be deleted via the API. S3 events (ObjectRemoved) also trigger cleanup. We need consistency between these two paths.

**Options considered:**
1. Event-driven: API deletes S3 object only; SQS ObjectRemoved handler cleans up DynamoDB
2. API-led: API deletes DynamoDB rows synchronously, then deletes S3 object via SDK; SQS handler provides idempotent cleanup

**Decision:** Option 2 — API-led with idempotent SQS cleanup.

**Rationale:**
- Synchronous UX — file disappears from listings immediately (AC-11: 204 response, file gone)
- No tombstone complexity needed because `file_id` is computable as SHA-256 of bucket+key
- SQS ObjectRemoved handler is idempotent — deleting already-deleted rows is a no-op
- Race condition with delayed ObjectCreated events is harmless: handler returns error on missing S3 object

**Consequences:**
- API must have IAM permission for `s3:DeleteObject` (REQ-34)
- S3 delete failure after DynamoDB cleanup leaves orphaned S3 objects (client retries)
- Order: DynamoDB first, then S3

### ADR-3: BatchWriteItem for DynamoDB writes (AC-21, REQ-28)

**Context:** File creation writes 1 FILE item + N ViewLinks. Current code uses `TransactWriteItems`.

**Options considered:**
1. `TransactWriteItems` — atomic, 100-item limit, 4MB payload limit, 2x WCU cost
2. `BatchWriteItem` — non-atomic, 25-item batch with retry, 1x WCU cost

**Decision:** Option 2 — `BatchWriteItem` with retry.

**Rationale:**
- Atomicity unnecessary — ViewLinks are derived data; the FILE item is canonical
- No 4MB transaction limit risk for deep folder structures
- Lower WCU cost
- Matches the old spec's recommended approach (§4.6)

**Consequences:**
- Per-batch retry loop for unprocessed items with exponential backoff (NFR-09)
- Retry only processes unprocessed items — no duplication risk

### ADR-4: Single `item_type = "VIEW_LINK"` with `resource_id` prefix discrimination (REQ-29)

**Context:** Current code uses `item_type = "FILE_VIEW_LINK"` and `"FOLDER_VIEW_LINK"`. Old spec uses single `VIEW_LINK`.

**Options considered:**
1. Two separate `item_type` values (current code)
2. Single `item_type = "VIEW_LINK"`; discriminate on `resource_id.starts_with("FOLDER#")`

**Decision:** Option 2 — single type, prefix discrimination.

**Rationale:**
- Discriminator already embedded in `resource_id` (`FOLDER#` prefix) and `GSI2-SK` (`TYPE#FOLDER#` vs `TYPE#FILE#`)
- Two `item_type` values create redundant sources of truth
- No API response change — DTO uses `is_folder` derived from `ResourceId`, not `item_type`

**Consequences:**
- `dynamo_item_to_view_link` checks `resource_id.starts_with("FOLDER#")` instead of `item_type`
- Purely persistence-layer change

### ADR-5: GSI attribute naming with hyphens (REQ-30)

**Context:** Current code uses `GSI2PK`/`GSI2SK` (no hyphens). Old spec uses `GSI2-PK`/`GSI2-SK`.

**Decision:** Use hyphens: `GSI2-PK`, `GSI2-SK`.

**Rationale:**
- Matches the old spec (single source of design truth)
- More readable — distinguishes GSI attributes from base table
- Consistent with AWS console conventions

**Consequences:**
- Terraform attributes, DynamoDB query code, and repository utils all change
- No migration needed — table is destroyed and recreated

### ADR-6: JWT local verification with in-memory JWKS caching (AC-19, REQ-26, REQ-27, NFR-04)

**Context:** JWT tokens arrive pre-validated by Cloudflare API Gateway. Current code uses `insecure_decode`. Adding local verification provides defense-in-depth.

**Options considered:**
1. Keep `insecure_decode` — trust the gateway
2. Call `from-the-hart-auth`'s `/auth/verify-id-token` — network call per request
3. Local cryptographic verification using Firebase public keys from Google's JWKS endpoint

**Decision:** Option 3 — local verification with in-memory JWKS cache.

**Rationale:**
- No network call per request — JWKS fetched once at startup
- Firebase JWKS changes ~weekly; 6-hour cache refresh handles rotation
- ~1ms overhead for RSA signature verification
- Defense-in-depth: catches missed gateway validations
- Required as `AppState` component for `http` feature — fails fast at startup if unavailable

**Consequences:**
- `AppState` gains `jwt_validator: Arc<JwtValidator>` (feature-gated under `http`)
- Periodic JWKS refresh every 6 hours and on verification failure
- Service fails to start if Firebase project config or JWKS endpoint is unreachable

### ADR-7: S3 versioning disabled (REQ-31)

**Context:** Current Terraform enables S3 versioning. Old spec describes it as disabled for MVP.

**Decision:** Disable versioning.

**Rationale:**
- True deletes — no delete markers, no version stack
- ObjectRemoved events are `ObjectRemoved:Delete` not `DeleteMarkerCreated`
- Simpler S3 lifecycle

**Consequences:**
- No rollback for accidental deletions
- Terraform: remove `aws_s3_bucket_versioning` resource or set `status = "Suspended"`

## 4. Data Model

### DynamoDB Table: `from-the-hart-storage-dev`

**Billing:** `PAY_PER_REQUEST` | **PITR:** Enabled

#### Key schema

| Attribute | Type | Purpose |
|-----------|------|---------|
| `PK` | String | `USER#{user_id}` |
| `SK` | String | Varies by item type |
| `GSI2-PK` | String | `VIEWER#{viewer_id}#FOLDER#{parent_folder_prefix}` |
| `GSI2-SK` | String | `TYPE#FOLDER#{folder_name}#{owner_id}` or `TYPE#FILE#{created_date}#{media_type}#{file_id}` |

#### FILE item

| Attribute | Type | Example | Required |
|-----------|------|---------|----------|
| `PK` | S | `USER#Sheldon` | Yes |
| `SK` | S | `FILE#photos/cat.jpg` | Yes |
| `item_type` | S | `FILE` | Yes |
| `resource_id` | S | `abc123...` (SHA-256) | Yes |
| `owner_id` | S | `Sheldon` | Yes |
| `file_name` | S | `cat.jpg` | Yes |
| `file_path` | S | `photos/cat.jpg` | Yes |
| `folder_prefix` | S | `photos/` | Yes |
| `created_date` | N | `1700000000000` | Yes |
| `size_bytes` | N | `1048576` | Yes |
| `content_type` | S | `image/jpeg` | Yes |
| `media_type` | S | `Image` | Yes |
| `bucket_key` | S | `Sheldon/photos/cat.jpg` | Yes |
| `bucket` | S | `dev-storage.fromthehart.tech` | Yes |
| `MediaMetadata` | S | `{"type":"image",...}` | No |

Not projected to any GSI.

#### VIEW_LINK (file)

| Attribute | Type | Example | Required |
|-----------|------|---------|----------|
| `PK` | S | `USER#Sheldon` | Yes |
| `SK` | S | `VIEWLINK#Sheldon#FILE#abc123` | Yes |
| `item_type` | S | `VIEW_LINK` | Yes |
| `resource_id` | S | `abc123...` | Yes |
| `owner_id` | S | `Sheldon` | Yes |
| `grant_id` | S | `OWNER` | Yes |
| `created_date` | N | `1700000000000` | Yes |
| `folder_prefix` | S | `photos/` | Yes |
| `name` | S | `cat.jpg` | Yes |
| `media_type` | S | `Image` | Yes |
| `size_bytes` | N | `1048576` | Yes |
| `GSI2-PK` | S | `VIEWER#Sheldon#FOLDER#photos/` | Yes |
| `GSI2-SK` | S | `TYPE#FILE#1700000000000#Image#abc123` | Yes |

#### VIEW_LINK (folder marker)

| Attribute | Type | Example | Required |
|-----------|------|---------|----------|
| `PK` | S | `USER#Sheldon` | Yes |
| `SK` | S | `VIEWLINK#Sheldon#FOLDER#photos/` | Yes |
| `item_type` | S | `VIEW_LINK` | Yes |
| `resource_id` | S | `FOLDER#photos/` | Yes |
| `owner_id` | S | `Sheldon` | Yes |
| `grant_id` | S | `OWNER` | Yes |
| `created_date` | N | `1700000000000` | Yes |
| `folder_prefix` | S | `` (empty for root-level) | Yes |
| `name` | S | `photos` (no trailing slash) | Yes |
| `media_type` | S | `Folder` | Yes |
| `size_bytes` | N | `0` | Yes |
| `GSI2-PK` | S | `VIEWER#Sheldon#FOLDER#` | Yes |
| `GSI2-SK` | S | `TYPE#FOLDER#photos#Sheldon` | Yes |

#### GSI2: view-link-index

| Config | Value |
|--------|-------|
| Partition key | `GSI2-PK` |
| Sort key | `GSI2-SK` |
| Projection | INCLUDE: `item_type`, `resource_id`, `owner_id`, `grant_id`, `created_date`, `name`, `folder_prefix`, `media_type`, `size_bytes` |

All ViewLinkData fields projected. `viewer_id` from PK (always projected in GSIs). `is_folder` derived from `resource_id` prefix.

#### Indexing strategy

| Access pattern | Index | Key condition | RCU |
|---------------|-------|---------------|-----|
| Get file | Base table | `PK=USER#{id}, SK=FILE#{path}` | 0.5 |
| List folder | GSI2 | `GSI2-PK=VIEWER#{id}#FOLDER#{path}` | 1-2/50 items |
| List + media filter | GSI2 + FilterExpression | + `begins_with(media_type,"Image")` | 2-4/50 items |
| Delete ViewLinks | Base table | `PK=USER#{viewer}, SK=VIEWLINK#{owner}#FILE#{fid}` | 0.5/viewer |

## 5. API Design

### 5.1. POST /storage/uploads — Authorize uploads

Addresses AC-01, AC-02, REQ-01 through REQ-04. Auth: `X-From-The-Hart-Authorization: Bearer <JWT>`.

Request:
```json
{
  "files": [
    { "path": "photos/cat.jpg", "content_type": "image/jpeg" },
    { "path": "photos/dog.png", "content_type": "image/png" }
  ]
}
```

Validation per file: path no leading `/`, no `..`, `//`, null bytes; content_type non-empty string.

Response 200:
```json
{
  "data": {
    "uploads": [
      { "path": "photos/cat.jpg", "expires_at": 1700000900 },
      { "path": "photos/dog.png", "expires_at": 1700000900 }
    ]
  }
}
```

Response 400:
```json
{
  "error": {
    "code": "BAD_REQUEST",
    "message": "Invalid request parameters",
    "details": "File path must not contain '..' segments"
  }
}
```

Requests with `Content-Type` other than `application/json` also return 400 with `"Request body must be valid JSON"`.

### 5.2. GET /storage/{user_id}/{path}/ — List folder

Addresses AC-04-07, REQ-13 through REQ-16. Auth: JWT `user_id` must match URL `{user_id}`.

Query params: `limit` (default 50, max 100), `cursor` (base64), `media_type` (optional: Image/Video/Audio/Document).

Trailing slash routing: `/` suffix = folder listing. No slash = file retrieval (404 for folders).

Response 200:
```json
{
  "data": {
    "items": [
      {
        "viewer_id": "Sheldon",
        "resource_id": "FOLDER#photos/2024/",
        "owner_id": "Sheldon",
        "grant_id": "OWNER",
        "created_date": 1700000000000,
        "folder_prefix": "photos/",
        "name": "2024",
        "media_type": "Folder",
        "size_bytes": 0,
        "is_folder": true
      },
      {
        "viewer_id": "Sheldon",
        "resource_id": "abc123def456",
        "owner_id": "Sheldon",
        "grant_id": "OWNER",
        "created_date": 1700000010000,
        "folder_prefix": "photos/",
        "name": "cat.jpg",
        "media_type": "Image",
        "size_bytes": 1048576,
        "is_folder": false
      }
    ],
    "next_cursor": "eyJQSyI6eyJTIj..."
  }
}
```

### 5.3. GET /storage/{user_id}/{file_path} — Get file metadata

Addresses AC-08, AC-09, AC-10, REQ-17, REQ-18.

Response 200:
```json
{
  "data": {
    "file_url": "https://dev-storage.fromthehart.tech/Sheldon/photos/cat.jpg",
    "owner_id": "Sheldon",
    "file_id": "abc123def456",
    "file_name": "cat.jpg",
    "file_path": "photos/cat.jpg",
    "folder_prefix": "photos/",
    "created_date": 1700000010000,
    "size_bytes": 1048576,
    "content_type": "image/jpeg",
    "media_type": "Image",
    "media_metadata": {
      "type": "image",
      "width": 1920,
      "height": 1080,
      "exif": { "Model": "iPhone 14 Pro" },
      "gps": { "latitude": 37.7749, "longitude": -122.4194, "altitude": 15.2 }
    }
  }
}
```

### 5.4. DELETE /storage/{user_id}/{file_path} — Delete file

Addresses AC-11, AC-12, AC-13, REQ-19, REQ-20.

Response: 204 (success). 403 (not owner). 404 (not found).

### 5.5. POST /storage/folders — Create folder

Addresses AC-14, AC-15, AC-16, REQ-21, REQ-22. Request: `{"path": "media/photos/"}`. Idempotent.

Response 200:
```json
{
  "data": {
    "folder_path": "FOLDER#media/photos/",
    "folder_name": "photos",
    "parent_path": "media/",
    "created_date": 1700000000000,
    "owner_id": "Sheldon"
  }
}
```

### 5.6. DELETE /storage/{user_id}/{folder_path}/ — Delete empty folder

Addresses AC-17, AC-18, REQ-23.

Response: 204 (success). 400 (FOLDER_NOT_EMPTY). 404 (not found).

### 5.7. GET /storage/access — Get signed access

Addresses AC-19, REQ-24, REQ-25.

Response 200 with three Set-Cookie headers:
```
CloudFront-Policy=<base64>; Domain=.fromthehart.tech; Path=/; Secure; HttpOnly; SameSite=None; Max-Age=3600
CloudFront-Signature=<base64>; Domain=.fromthehart.tech; Path=/; Secure; HttpOnly; SameSite=None; Max-Age=3600
CloudFront-Key-Pair-Id=<id>; Domain=.fromthehart.tech; Path=/; Secure; HttpOnly; SameSite=None; Max-Age=3600
```

### Error format (all endpoints)

```json
{
  "error": {
    "code": "ERROR_CODE",
    "message": "Human-readable summary",
    "details": "Specific context (always present for 4xx)"
  }
}
```

| Status | Code | Condition |
|--------|------|-----------|
| 400 | `BAD_REQUEST` | Validation failure |
| 401 | `UNAUTHORIZED` | Invalid JWT |
| 403 | `ACCESS_DENIED` | Not owner |
| 404 | `NOT_FOUND` | Resource missing |
| 500 | `INTERNAL_ERROR` | Server error |
| 503 | `SERVICE_UNAVAILABLE` | Signer not initialized |

## 6. Security

**Authentication:** Firebase JWT verified locally (RSA signature + aud + iss + exp). JWKS cached in memory at startup, refreshed every 6h and on verification failure. Service fails to start if JWKS unavailable.

**Authorization:** Owner-only. `user_id_from_jwt` must match resource `owner_id`. Health endpoint is unauthenticated.

**Data protection:** HTTPS enforced via CloudFront. S3 SSE-S3, DynamoDB encrypted by default, SSM KMS. Only Firebase UID stored as PII.

**Input validation:** All paths checked for traversal (no leading `/`, no `..`, no `//`, no null bytes). Folder paths checked for control characters, name ≤ 255 bytes, total ≤ 1024 bytes. S3 keys validated for `{user_id}/{file_path}` format. Cursors validated as base64+DynamoDB JSON. JWT claims verified cryptographically (RSA signature + aud + iss + exp). Auth header must match `^Bearer [A-Za-z0-9\-_\\.]+$`. POST bodies require `Content-Type: application/json`. Max 50 files, 1000 chars/path, 10 MB per request.

**Rate limiting:** Handled by Cloudflare Worker API Gateway.

## 7. Performance

| Operation | p99 target | Bound by |
|-----------|-----------|----------|
| Folder listing (≤100) | 30ms | GSI2 (NFR-01) |
| File metadata | 10ms | GetItem (NFR-02) |
| Upload authorization | 20ms | JWT verify + validation |
| Signed access | 10ms | RSA sign |
| File deletion API | 15ms | DynamoDB deletes |
| S3→DynamoDB | 30s | S3 events + SQS (NFR-03) |

**Optimizations:** Single GSI2 query with all fields projected. Native `LastEvaluatedKey` pagination. One RSA sign per hour per user. No per-request signing overhead on GETs. On-demand DynamoDB billing.

## 8. Error Handling

`StorageError` variants map to HTTP via `From<StorageError> for HttpError`:

| StorageError | HTTP | Code | Details |
|-------------|------|------|---------|
| `InvalidRequest`, `InvalidFormat`, `UrlDecode` | 400 | `BAD_REQUEST` | `error.context` |
| `JwtParse` | 401 | `UNAUTHORIZED` | None |
| `NotFound` | 404 | `NOT_FOUND` | `error.context` |
| `NotInitialized` | 503 | `SERVICE_UNAVAILABLE` | None |
| `CloudFrontSigning`, `S3`, `DynamoDb`, `Internal`, `Metadata`, `Ssm`, `Serialization`, `Time` | 500 | `INTERNAL_ERROR` | Sanitized |

4xx errors include specific `context` in `details` (AC-20). 5xx errors sanitize but include diagnostic summary.

Idempotency: DeleteItem always succeeds. BatchWriteItem retries safe. Folder creation check-then-write. Upload overwrite safe.

## 9. Testing

**Unit:** `tokio::test`, co-located `#[cfg(test)]`. Happy + error paths per service. Serialization roundtrips (model→DynamoDB→model). DTO roundtrips. Mock VecDeque, `strict = true` default, builder pattern.

**Integration:** `axum-test` + `configure_routes(state)` + mock repos. Health, OpenAPI, upload auth (valid/traversal), folder list (empty/populated/paginated/filtered), file get (found/404/no-slash), folder create (valid/idempotent/missing-parent), folder delete (empty/non-empty), signed access (no-JWT/no-signer).

**SQS handler:** ObjectCreated (valid, S3-failure-graceful, DynamoDB-failure), ObjectRemoved (existing, already-deleted-idempotent, placeholder-skip, URL-encoded-keys).
