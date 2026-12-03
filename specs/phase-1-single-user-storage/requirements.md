# Phase 1 — Single-User File Storage: Requirements

## Post-identity-migration note

> **Superseded terminology (2026-12-03).** Every `owner_id`, `viewer_id`, and `user_id`
> reference in this Phase 1 spec now means an **Identity** ID, not a Firebase **Principal** UID.
> The `/storage/{user_id}/…` URL form in this spec is `/storage/{owner_id}/…` in the current
> code: the path segment is validated as a UUID and must equal the caller's `acting_identity`,
> otherwise the request is rejected before any query (400 malformed, 404 mismatch, 403 non-owner).
>
> **Prerequisite:** `specs/identity-keyed-storage/` (implemented) performed the migration. Where
> this Phase 1 document and that spec disagree, the migration spec wins.

## 1. Summary

A single-user file storage service that lets one person upload, browse, retrieve, and delete their own files and folders. Files are stored in S3 and accessed through CloudFront using signed cookies. Metadata lives in DynamoDB via a single-table design. Folder browsing uses GSI2 (ViewLinkIndex) with folders sorted before files, then by creation date. Sharing is explicitly excluded — every ViewLink carries `grant_id: "OWNER"`, meaning only the resource owner can see their own files.

The end user is the owner of a `fromthehart.tech` account, interacting through the `from-the-hart-tech-website` Nuxt 3 SPA.

## 2. User Stories

### User Story 1 — Upload files (Priority: P1)

As a user, I want to upload files from my browser to my storage, so that my content is saved and accessible.

**Independent Test:** Can be fully tested by calling `POST /storage/uploads` with valid paths, PUTing files to CloudFront with signed cookies, and verifying files appear in folder listings via `GET /storage/{user_id}/{path}/`. Delivers a complete file ingestion pipeline.

### User Story 2 — Browse folders (Priority: P1)

As a user, I want to see the contents of my folders (subfolders + files), sorted with folders first then files by creation date, so that I can navigate my storage.

**Independent Test:** Can be tested by creating folders and uploading files, then calling `GET /storage/{user_id}/{path}/` and verifying the response contains folders first, then files sorted by `created_date` descending.

### User Story 3 — Filter folder contents by media type (Priority: P2)

As a user, I want to filter a folder listing to show only files of a specific media type (e.g., images), so that I can find content faster.

**Independent Test:** Can be tested by uploading mixed content (images + documents) to a folder, calling `GET /storage/{user_id}/{path}/?media_type=image`, and verifying only image files are returned.

### User Story 4 — Retrieve file metadata (Priority: P1)

As a user, I want to get detailed metadata for a specific file (name, size, type, creation date, download URL), so that I can inspect and download it.

**Independent Test:** Can be tested by uploading a file, calling `GET /storage/{user_id}/{file_path}`, and verifying all metadata fields are present and correct.

### User Story 5 — Delete files (Priority: P1)

As a user, I want to delete files I no longer need, so that my storage stays organized.

**Independent Test:** Can be tested by uploading a file, calling `DELETE /storage/{user_id}/{file_path}`, and verifying the file no longer appears in listings and returns 404 on GET.

### User Story 6 — Create folders (Priority: P2)

As a user, I want to create folders to organize my files, so that I can structure my storage hierarchically.

**Independent Test:** Can be tested by calling `POST /storage/folders` with a valid path, and verifying the folder appears in the parent folder listing.

### User Story 7 — Delete empty folders (Priority: P2)

As a user, I want to delete empty folders, so that I can remove unused organization.

**Independent Test:** Can be tested by creating an empty folder, calling `DELETE /storage/{user_id}/{folder_path}/`, and verifying the folder no longer appears in the parent listing.

### User Story 8 — Get signed access (Priority: P1)

As a user, I want to obtain CloudFront signed cookies scoped to my directory, so that I can download and upload files through the browser.

**Independent Test:** Can be tested by calling `GET /storage/access`, verifying three `Set-Cookie` headers are returned with correct domain/security attributes, and confirming a subsequent GET to a file URL succeeds.

## 3. Acceptance Criteria

### Upload (US1)

- **AC-01:** Given a valid JWT and a request body with `files: [{ path: "photos/cat.jpg", content_type: "image/jpeg" }]`, when `POST /storage/uploads` is called, then the response is 200 OK with `{ uploads: [{ path: "photos/cat.jpg", expires_at: <timestamp> }] }`.
- **AC-02:** Given a request where any file path contains `..`, `//`, starts with `/`, or contains null bytes, when `POST /storage/uploads` is called, then the response is 400 with error code `BAD_REQUEST` and the `details` field contains the specific validation failure reason.
- **AC-03:** Given a valid upload authorization, when the client PUTs a file to `https://{cf_domain}/{user_id}/{file_path}` with `Content-Type: image/jpeg` and file bytes ≤ 5 GB, then S3 stores the object and within 30 seconds the file appears in folder listings with correct metadata.

### Browse (US2)

- **AC-04:** Given a user has files `a.jpg` (created second) and `b.png` (created first) in folder `photos/` and a subfolder `archive/`, when `GET /storage/{user_id}/photos/` is called, then the response contains subfolders first (`archive/`) followed by files sorted newest-first (`a.jpg` before `b.png`).
- **AC-05:** Given a folder does not exist or the user has no access, when `GET /storage/{user_id}/{path}/` is called, then the response is 404 with error code `NOT_FOUND`.
- **AC-06:** Given a folder contains more than 50 items, when `GET /storage/{user_id}/{path}/` is called, then exactly 50 items are returned with a non-null `next_cursor`. Subsequent request with that cursor returns the next page.

### Media type filter (US3)

- **AC-07:** Given a folder containing images and documents, when `GET /storage/{user_id}/{path}/?media_type=Image` is called, then only items with `media_type: "Image"` are returned (folders are excluded by the filter).

### File retrieval (US4)

- **AC-08:** Given a file exists at path `photos/cat.jpg`, when `GET /storage/{user_id}/photos/cat.jpg` is called, then the response is 200 with `file_url`, `file_name`, `size_bytes`, `content_type`, `media_type`, `created_date`, and `media_metadata` (if available).
- **AC-09:** Given a file does not exist, when `GET /storage/{user_id}/{file_path}` is called, then the response is 404 with error code `NOT_FOUND`.
- **AC-10:** Given a folder path is requested without a trailing slash, when `GET /storage/{user_id}/photos` is called and `photos` is a folder (not a file), then the response is 404.

### File deletion (US5)

- **AC-11:** Given a file exists and the caller is the owner, when `DELETE /storage/{user_id}/{file_path}` is called, then the response is 204, the FILE item is deleted from DynamoDB, all associated ViewLinks are deleted, and the S3 object is deleted.
- **AC-12:** Given a file does not exist, when `DELETE /storage/{user_id}/{file_path}` is called, then the response is 404.
- **AC-13:** Given the caller is not the file owner, when `DELETE /storage/{user_id}/{file_path}` is called, then the response is 403 with error code `ACCESS_DENIED`.

### Folder creation (US6)

- **AC-14:** Given a valid path `media/photos/` and the parent `media/` exists, when `POST /storage/folders` is called, then the response is 200 with folder metadata.
- **AC-15:** Given the folder already exists, when `POST /storage/folders` is called with the same path, then the response is 200 (idempotent).
- **AC-16:** Given the parent folder does not exist, when `POST /storage/folders` is called with `media/photos/`, then the response is 404 and the `details` field contains `"Parent folder 'media/' does not exist"`.

### Folder deletion (US7)

- **AC-17:** Given an empty folder exists and the caller is the folder owner, when `DELETE /storage/{user_id}/{folder_path}/` is called, then the response is 204 and the folder marker is deleted.
- **AC-18:** Given the folder still contains files or subfolders, when `DELETE /storage/{user_id}/{folder_path}/` is called, then the response is 400 with error code `FOLDER_NOT_EMPTY`.

### Signed access (US8)

- **AC-19:** Given a valid JWT for user `user123`, when `GET /storage/access` is called, then the response is 200 with three `Set-Cookie` headers:
  - `CloudFront-Policy=<base64>; Domain=.fromthehart.tech; Path=/; Secure; HttpOnly; SameSite=None; Max-Age=3600`
  - `CloudFront-Signature=<base64>; Domain=.fromthehart.tech; Path=/; Secure; HttpOnly; SameSite=None; Max-Age=3600`
  - `CloudFront-Key-Pair-Id=<id>; Domain=.fromthehart.tech; Path=/; Secure; HttpOnly; SameSite=None; Max-Age=3600`

### Existing code quality

- **AC-20:** Given any 4xx client error, the HTTP response `details` field contains the specific reason (not a generic message). For example, a folder path without trailing slash returns `"Folder path must end with '/'"` in `details`.
- **AC-21:** The DynamoDB table uses `BatchWriteItem` (not `TransactWriteItems`) for all batch write operations.

## 4. Functional Requirements

### Upload

- **REQ-01:** The system MUST provide an endpoint `POST /storage/uploads` that accepts an array of file upload requests, each with a `path` and `content_type`.
- **REQ-02:** The system MUST validate each upload request: path must not start with `/`, must not contain `..`, `//`, or null bytes; content_type must be a non-empty string.
- **REQ-03:** When validation passes, the system MUST return authorization for the client to PUT directly to CloudFront using signed cookies. The authorization window matches the cookie lifetime (1 hour).
- **REQ-04:** The system MUST NOT proxy file bytes — the client PUTs directly to CloudFront using signed cookies obtained via `/storage/access`.

### File lifecycle (S3 → SQS → Lambda)

- **REQ-05:** When a file is created in S3 (ObjectCreated event), the SQS Lambda MUST create a FILE item in DynamoDB with PK=`USER#{owner_id}`, SK=`FILE#{file_path}`.
- **REQ-06:** The Lambda MUST extract S3 metadata (content_type, size, last_modified) and media metadata (image dimensions, EXIF, GPS) from the first 512KB of the file.
- **REQ-07:** The Lambda MUST create a file ViewLink for the owner with PK=`USER#{owner_id}`, SK=`VIEWLINK#{owner_id}#FILE#{file_id}`, `grant_id="OWNER"`.
- **REQ-08:** The Lambda MUST create folder marker ViewLinks for all ancestor folders of the file path, for the owner only.
- **REQ-09:** The `file_id` MUST be computed as `SHA-256("{bucket}/{key}")`.

### File lifecycle (S3 deletion)

- **REQ-10:** When a file is deleted from S3 (ObjectRemoved event), the SQS Lambda MUST delete the FILE item and all associated ViewLinks (owner + any recipients, though Phase 1 only has owner).
- **REQ-11:** The SQS ObjectRemoved handler MUST be idempotent — attempting to delete already-deleted items succeeds without error.
- **REQ-12:** The SQS handler MUST skip zero-byte folder placeholder objects (keys ending in `/`).

### Folder browsing

- **REQ-13:** The system MUST provide `GET /storage/{user_id}/{path}/` that queries GSI2 (view-link-index) with `GSI2-PK = "VIEWER#{user_id}#FOLDER#{folder_path}"`.
- **REQ-14:** The response MUST return folder markers before file ViewLinks, using the GSI2-SK prefix `TYPE#FOLDER#` vs `TYPE#FILE#` to ensure correct sort order.
- **REQ-15:** When `?media_type=Image` is provided, the system MUST apply a `FilterExpression` of `begins_with(media_type, "Image")` on the GSI2 query. Only file items are affected; folder markers are excluded by the filter.
- **REQ-16:** The system MUST support cursor-based pagination with `limit` (default 50, max 100) and `cursor` query parameters.

### File retrieval

- **REQ-17:** The system MUST provide `GET /storage/{user_id}/{file_path}` (no trailing slash) that queries the base table with PK=`USER#{user_id}`, SK=`FILE#{file_path}`.
- **REQ-18:** The response MUST include `file_url` (bare CloudFront URL), `file_name`, `file_path`, `folder_prefix`, `size_bytes`, `content_type`, `media_type`, `created_date`, and `media_metadata` (when available).

### File deletion (API)

- **REQ-19:** The system MUST provide `DELETE /storage/{user_id}/{file_path}` that verifies the caller is the file owner, then deletes the FILE item, all associated ViewLinks, and the S3 object via the S3 SDK.
- **REQ-20:** The API MUST delete DynamoDB rows synchronously before deleting the S3 object. The ObjectRemoved SQS handler provides idempotent cleanup for any remaining rows.

### Folder CRUD

- **REQ-21:** The system MUST provide `POST /storage/folders` with path validation (must end with `/`, must not start with `/`, no `..`, no `//`, no control characters, folder name ≤ 255 bytes, total path ≤ 1024 bytes) and parent existence check for nested folders.
- **REQ-22:** Creating an existing folder MUST return 200 (idempotent).
- **REQ-23:** The system MUST provide `DELETE /storage/{user_id}/{folder_path}/` that verifies the folder is empty (no files or subfolders visible via GSI2) before deleting the folder marker ViewLink.

### Signed access

- **REQ-24:** The system MUST provide `GET /storage/access` that generates CloudFront signed cookies (Policy, Signature, Key-Pair-Id) scoped to `https://{cf_domain}/{user_id}/*`, expiring in 1 hour.
- **REQ-25:** Cookies MUST be set with `Domain=.fromthehart.tech`, `Path=/`, `Secure`, `HttpOnly`, `SameSite=None`.

### Authentication

- **REQ-26:** The system MUST verify JWT tokens locally using Firebase public keys fetched from Google's JWKS endpoint (`https://www.googleapis.com/service_accounts/v1/jwk/securetoken@system.gserviceaccount.com`), cached in memory at startup.
- **REQ-27:** The JWKS cache MUST be initialized as part of `AppState` and be available to all HTTP handlers via the `http` feature.

### Data integrity

- **REQ-28:** All DynamoDB batch writes MUST use `BatchWriteItem` with retry for unprocessed items.
- **REQ-29:** The `item_type` attribute for all ViewLink items MUST be `"VIEW_LINK"` (single value). File vs folder discrimination MUST use `resource_id.starts_with("FOLDER#")`.
- **REQ-30:** GSI attribute names MUST use hyphens: `GSI2-PK`, `GSI2-SK`.

### Infrastructure

- **REQ-31:** The S3 bucket MUST have versioning disabled (true deletes, no delete markers).
- **REQ-32:** The CloudFront distribution's default cache behavior MUST allow `GET, HEAD, OPTIONS, PUT` methods with the `AllViewer` managed origin request policy.
- **REQ-33:** The S3 bucket policy MUST allow `s3:GetObject` and `s3:PutObject` from the CloudFront OAC service principal.
- **REQ-34:** The Lambda IAM role for the HTTP worker MUST include `s3:DeleteObject` on the storage bucket.

### Observability

- **REQ-35:** The service MUST expose a `/storage/health` endpoint returning `{ status, uptime, timestamp }`.
- **REQ-36:** All API endpoints MUST be documented via auto-generated OpenAPI 3.0 at `/storage/documentation` and `/storage/documentation/openapi.json`.
- **REQ-37:** The service MUST log all errors at ERROR level with full context; successful operations at INFO level (file creation, deletion, folder operations).

## 5. Non-Functional Requirements

### Performance

- **NFR-01 (P1):** Folder listing (GSI2 query) MUST return results within 30ms (p99) for folders with up to 100 items.
- **NFR-02 (P1):** File metadata retrieval (base table GetItem) MUST return within 10ms (p99).
- **NFR-03 (P2):** S3 ObjectCreated → DynamoDB metadata available MUST complete within 30 seconds (p99).

### Security

- **NFR-04 (P1):** JWT tokens MUST be verified cryptographically (RSA signature + audience + issuer + expiry) at the service boundary. No unverified token decoding.
- **NFR-05 (P1):** CloudFront signed cookies MUST be HttpOnly, Secure, and scoped to the authenticated user's directory only.
- **NFR-06 (P1):** Upload path validation MUST reject path traversal attempts (`..`, `//`, leading `/`, null bytes).
- **NFR-07 (P1):** All DynamoDB queries MUST use partition key equality — no table scans.

### Reliability

- **NFR-08 (P1):** The SQS ObjectRemoved handler MUST be idempotent — safe to retry any number of times.
- **NFR-09 (P2):** BatchWriteItem operations MUST retry unprocessed items with exponential backoff.

### Observability

- **NFR-10 (P2):** Every API request MUST produce structured JSON logs with `user_id`, `operation`, `status_code`, and `duration_ms`.
- **NFR-11 (P2):** SQS message processing failures MUST log the message body and error before sending to DLQ.

### Compatibility

- **NFR-12 (P1):** The DynamoDB table schema MUST support Phase 2 (multi-user sharing) without migration. Specifically: ViewLinks use `owner_id` distinct from `viewer_id`, GSI2 queries work for any viewer, and the `grant_id` field accepts non-"OWNER" values.

## 6. Key Entities

### File
The canonical record for a stored file. Single source of truth for file metadata. Stored on the owner's partition.

- **Key attributes:** `owner_id`, `file_id` (SHA-256), `file_name`, `file_path`, `folder_prefix`, `created_date`, `size_bytes`, `content_type`, `media_type`, `media_metadata`, `bucket`, `bucket_key`
- **Related to:** ViewLink (one-to-many — one file has one file ViewLink per viewer, plus ancestor folder marker ViewLinks)

### ViewLink
A denormalized pointer representing a file or folder visible to a specific viewer. The central access record — ViewLink existence proves access.

- **Key attributes:** `viewer_id`, `resource_id` (tagged union: File(id) or Folder(path)), `owner_id`, `grant_id` (always `"OWNER"` in Phase 1), `created_date`, `folder_prefix`, `name`, `media_type`, `size_bytes`
- **Related to:** File (many-to-one for file ViewLinks), Folder (conceptual — folder ViewLinks have `resource_id = ResourceId::Folder(path)`)

### Folder
A virtual container represented by a folder marker ViewLink. Exists only as metadata in DynamoDB — no S3 object. Created explicitly via API or automatically when files are uploaded to a path.

- **Key attributes:** `resource_id` (starts with `FOLDER#`), `name`, `folder_prefix` (parent path), `owner_id`
- **Related to:** ViewLink (one folder marker per viewer per folder)

### SignedAccess
Time-limited CloudFront signed cookies granting access to a user's directory. Generated per-request, valid for 1 hour.

- **Key attributes:** `policy`, `signature`, `key_pair_id`, `expires_at`, `resource_pattern`

### MediaType
Categorization of a file by content. Variants: Image, Video, Audio, Document, Unknown.

### MediaMetadata
Content-derived metadata extracted during S3 event processing. Varies by media type (e.g., image dimensions, EXIF, GPS coordinates for images).

## 7. Assumptions

1. The API Gateway (Cloudflare Worker) validates JWT signatures before forwarding requests. Local JWT verification in the storage service is defense-in-depth, not the primary auth gate.
2. The client (from-the-hart-tech-website) calls `GET /storage/access` before browsing files, so CloudFront cookies are present for all file URL accesses.
3. Users have stable internet connections capable of uploading files up to 5 GB through CloudFront.
4. Firebase project ID and configuration are available as environment variables. Each deployment environment (dev, prod) uses a separate Firebase project with its own user base — user IDs do not cross environments.
5. The service runs in a single AWS region (us-east-1 for dev).
6. All S3 keys follow the pattern `{user_id}/{file_path}` with no leading slash on `file_path`.
7. Folder names do not contain trailing slashes in DynamoDB; the trailing slash convention is an API-level concern.
8. The DynamoDB table can be destroyed and recreated — no production data to migrate.
9. Timestamps are stored as Unix milliseconds (i64) and timezone handling is the client's responsibility.
10. File IDs are SHA-256 hashes of `{bucket}/{key}`. SHA-256 collision resistance is relied upon for unique file identification — collisions are theoretically possible but practically impossible.

## 8. Constraints

1. **Rust + Axum** — service language and framework per master AGENTS.md.
2. **Single-table DynamoDB design** — all item types in one table, no relational database.
3. **S3 event processing via SQS** — file metadata is updated asynchronously through S3→SQS→Lambda, not directly by the API.
4. **CloudFront OAC** — S3 bucket is private, only CloudFront can access it. API uses S3 SDK for direct operations (delete).
5. **JWT via Firebase** — authentication uses Firebase-issued JWT tokens. User identity is extracted from the `user_id` claim.
6. **Feature flags** — `http` and `sqs` features gate separate Lambda entry points in Cargo.toml.
7. **No cross-cloud** — all infrastructure runs on AWS.
8. **Pay-per-request billing** — DynamoDB uses on-demand capacity, no provisioned throughput.

## 9. Non-Goals

1. **Multi-user sharing** — grants, recipient ViewLinks, GSI1, "Shared With Me" view, permission validation beyond ownership. All deferred to Phase 2.
2. **Rename / move operations** — changing file paths is out of scope.
3. **Multipart uploads** — files over 5 GB are not supported. Client uses single PUT.
4. **Thumbnail generation** — no image resizing or preview generation.
5. **File versioning** — S3 versioning is disabled. Overwriting a file replaces it.
6. **Public sharing links** — no unauthenticated access to files.
7. **Storage quotas** — no per-user storage limits enforced by the service.
8. **Recycle bin / soft delete** — deletions are permanent.
9. **Mobile app support** — browser-only (cookie-based auth).
10. **Bulk operations** — no batch delete, batch move, or zip download.

## 10. Edge Cases

### Upload
- **Empty file (0 bytes):** Accepted by S3, processed normally by SQS. Media metadata extraction returns `None`.
- **File with no extension:** Accepted. MediaType is `Unknown`. No metadata extraction attempted.
- **Concurrent upload to same path:** S3 last-write-wins. The SQS handler processes both events. The second FILE item overwrites the first (same PK+SK). The second set of ViewLinks replaces the first (same keys).
- **Upload to a path where a folder exists:** S3 stores the object. The SQS handler creates a FILE item. Both the folder marker and file ViewLink coexist. Folder browsing returns the file alongside subfolders. This is undefined behavior — the API should prevent this by rejecting upload paths that match existing folders, but this validation is deferred.

### File retrieval
- **Requesting a folder path without trailing slash:** Treated as a file request. Returns 404 because no FILE item exists at that SK. The user must append `/` to browse the folder.

### Deletion
- **Deleting a file while an SQS ObjectCreated event for the same file is in flight:** The API deletes DynamoDB rows first, then S3. The SQS ObjectCreated handler runs, finds the S3 object still exists, and re-creates the FILE item + ViewLinks. Then the S3 delete completes and ObjectRemoved cleans up. Net result: brief flicker of file existence. Acceptable — the S3 delete completes within milliseconds.
- **Deleting a file that was already deleted from S3 (but DynamoDB rows remain):** The API deletes DynamoDB rows successfully. The S3 delete_object returns success (deleting a non-existent object is idempotent in S3). No ObjectRemoved event fires. State is clean.
- **S3 delete fails after DynamoDB cleanup:** The API returns 500. DynamoDB rows are already deleted — file is invisible to the user. The S3 object is orphaned. Mitigation: the API response tells the client to retry. On retry, DynamoDB rows are already gone (404), S3 delete retries.
- **SQS ObjectRemoved handler runs before API deletes DynamoDB:** Both delete the same rows. Idempotent — DeleteItem on non-existent items succeeds.

### Folder operations
- **Creating a folder where a file already exists at that path:** A folder marker ViewLink is created. Both the FILE item and folder marker coexist. Undefined behavior — the API should reject this, but validation is deferred.
- **Deleting root folder (empty path):** The root cannot be deleted. The API should reject requests with empty folder paths for deletion.
- **Deleting a folder that has files but the GSI2 query misses them due to eventual consistency:** DynamoDB GSI queries are eventually consistent. A recently uploaded file might not appear in the "is folder empty?" check, allowing deletion of a non-empty folder. Acceptable — the window is sub-second. The file's ViewLinks remain (they reference folder_prefix, not the folder marker itself).

### Pagination
- **Cursor from a different folder or user:** The cursor is a base64-encoded DynamoDB `LastEvaluatedKey` tied to a specific GSI2 partition. Applying it to a different folder returns wrong results. No validation — the client is trusted to use cursors correctly.
- **Empty folder:** Returns `{ items: [], next_cursor: null }`.
- **Requesting limit 0 or negative:** Treated as 1. Requesting limit > 100: capped at 100.

### Media type filter
- **Filtering by a non-existent media type:** Returns empty items array. No error.
- **Filtering when all items are folders:** Returns empty items array (folders have `media_type = "Folder"`, which won't match `"Image"`).

### SQS processing
- **S3 object deleted between HeadObject and GetObject (byte range fetch):** S3 guarantees strong read-after-delete consistency (since Dec 2020). The HeadObject response is authoritative. If HeadObject succeeds, the object exists for the subsequent GetObject.
- **SQS message contains an event for a zero-byte folder placeholder:** Skipped — keys ending in `/` are filtered out.
- **S3 event with URL-encoded key:** The handler URL-decodes the key before processing.
- **Metadata extraction fails (corrupt image, unsupported format):** The SQS handler logs the error and creates the FILE item without `media_metadata`. The file is still browseable and downloadable.

### Auth
- **JWT expired:** Returns 401 UNAUTHORIZED.
- **JWT missing `user_id` claim:** Returns 401 UNAUTHORIZED.
- **JWKS fetch fails at startup:** The service fails to start. CloudFront signed access is unavailable (signer initialization is independent).
- **Firebase rotates signing keys while service is running:** Stale JWKS cache causes verification failures. Mitigation: periodic JWKS refresh (every 6 hours), or fetch on verification failure.

## 11. Success Criteria

- **SC-01:** A user can upload a file, see it in a folder listing, retrieve its metadata, and delete it — completing the full file lifecycle — without errors.
- **SC-02:** Folder listing returns within 30ms for a folder with 100 items.
- **SC-03:** All 110+ existing tests pass after Phase 1 changes are applied.
- **SC-04:** New test coverage for upload, delete, ObjectRemoved handler, media type filter, and folder delete reaches equivalent coverage levels as existing features.
- **SC-05:** The DynamoDB table schema requires zero migrations for Phase 2 (verified by the Phase 2 draft document).
- **SC-06:** The website (`from-the-hart-tech-website`) can integrate with the storage API without changes to its TypeScript types or composables.

## 12. Glossary

| Term | Definition |
|------|-----------|
| **ViewLink** | A permission-granted projection of a file or folder visible to a specific viewer. Existence proves access. |
| **FILE item** | The canonical DynamoDB record for a stored file. PK=`USER#{owner_id}`, SK=`FILE#{file_path}`. |
| **Folder marker** | A ViewLink with `resource_id` starting with `FOLDER#`, representing a logical folder. No S3 equivalent. |
| **GSI2** | The `view-link-index` global secondary index. Powers all folder browsing. |
| **ResourceId** | A tagged enum: `File(String)` or `Folder(String)`. The domain-level type discriminator. |
| **Signed cookie** | CloudFront cookie triplet (Policy, Signature, Key-Pair-Id) granting time-limited access to a URL pattern. |
| **CloudFront OAC** | Origin Access Control — restricts S3 bucket access to CloudFront only. |
| **SQS worker** | The Lambda function processing S3 events (ObjectCreated, ObjectRemoved) via SQS. |
| **MediaMetadata** | Content-derived metadata extracted from file bytes (e.g., EXIF for images). |
| **MediaType** | Broad categorization: Image, Video, Audio, Document, Unknown. |
| **JWT** | JSON Web Token issued by Firebase, containing user identity in the `user_id` claim. |
| **JWKS** | JSON Web Key Set — Google's published RSA public keys for Firebase token verification. |
| **BatchWriteItem** | DynamoDB operation that writes up to 25 items per batch with automatic retry for unprocessed items. |
