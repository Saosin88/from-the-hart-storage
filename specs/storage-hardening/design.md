# Storage Hardening — Design

> **Status:** 🔶 In progress (design phase).
> Extends `storage-v2` design. Reuses its architecture, module layout, repositories, and GSI scheme; changes only the pieces enumerated below. Symbols referenced (`Item`, `set_trash`, `SigningContext`, `query_paginated`, etc.) are the current storage-v2 names.

## 1. Architecture Overview

No new binaries, no new services. Everything lands in the existing `sqs_worker` (sweeper), the HTTP worker (purge endpoint, wire changes), and terraform (cron, queue, TTL, versioning, lifecycle, headers).

```
EventBridge cron (hourly) ──▶ maintenance SQS ──▶ sqs_worker (message-type dispatch)
                                                     │ scan_expired_trash
                                                     ▼
                                             trash-index (GSI4) → purge_item → S3 (file + thumb) + DDB row

HTTP worker: POST /trash/purge, PATCH move_to_root, MIME allowlist, download_url
```

Two invariants underpin the whole spec:

- **`purge_item` is the single delete primitive.** Hard delete, bulk delete, the sweeper, and the purge endpoint all call it. Fixing thumbnail deletion in one place fixes it everywhere (REQ-TH1).
- **`response-content-disposition` is appended to an existing signature.** `download_url` is derived, not re-signed (REQ-WR3, NFR-6).

## 2. Technology Stack (delta)

| Change | Where | Reason |
|--------|-------|--------|
| `webp = { version = "0.3", optional = true, features = ["image"] }` | `Cargo.toml`, added to `sqs` feature | Lossy WebP encode (C libwebp via `libwebp-sys` ^0.9.3 → 0.9.6, RUSTSEC-2023-0061 patched); `image` feature enables `Encoder::from_image(&DynamicImage)`. HTTP worker never compiles it (L4). |
| C toolchain in `Dockerfile.lambda.sqs` build stage | `Dockerfile.lambda.sqs` | `libwebp-sys` compiles libwebp from bundled C via `cc` (NFR-8). |
| `urlencoding` (already present) | `src/utils/string.rs` | RFC 5987 filename encoding for `download_url`. |

No other dependencies.

## 3. Architecture Decisions (map to §2 Locked Decisions L1–L14)

- **ADR-H1 — Sweeper over streams (L1).** Deterministic 30-day window; reuses the worker dispatch; `purge_item` shared with the purge endpoint. *Escape hatch* (§14): to move to streams, re-add `ttl` to trashed ITEMs, enable `stream_view_type = OLD_IMAGE`, route stream → SQS, add a `dynamodb-removed` message handler that calls `purge_item` from `OldImage`. Only the *discovery* half changes.
- **ADR-H2 — `Scan` of `trash-index` (L2).** Owner-agnostic; filtered on the always-projected `GSI4SK` so no projection change. Per-owner `Query` is the documented optimization.
- **ADR-H3 — WebP, lossy/lossless split (L3/L4).** Lossy q≈80 for opaque (`webp::Encoder::encode`), lossless for alpha (`webp::Encoder::encode_lossless`). One crate, one code path.
- **ADR-H4 — Persisted `thumbnail_state` (L5).** Replaces `thumbnail_ready`; terminal `NONE` is written by the worker on every deterministic skip.
- **ADR-H5 — Standard-IA after 30 d for ≥ 128 KB (L6/L7).** `object_size_greater_than = 131072` filter excludes thumbnails/small images without a path change.
- **ADR-H6 — MIME allowlist + `nosniff` (L8).** Allowlist at upload (bound into presigned PUT); `nosniff` header on the CDN.
- **ADR-H7 — `download_url` via `response-content-disposition` (L9).** Service-derived, sanitized, appended to the existing signature.
- **ADR-H8 — `move_to_root` boolean (L10); folders omit `content_type` (L11); audio whole-object read (L12).** Each a small, self-contained change (§5, §7).
- **ADR-H9 — Suspend versioning + purge history (L13).** `Suspended` (S3 cannot revert to unversioned); lifecycle expires noncurrent versions (1 d) + delete markers.
- **ADR-H10 — TTL owns INTENTs only (L14).** `Item.ttl` is removed entirely; `Intent.ttl` moves to seconds; DynamoDB TTL enabled on `ttl` (so only INTENTs carry it).

## 4. Data Model

### 4.1 `Item` — `thumbnail_state` replaces `thumbnail_ready`; `ttl` removed

```rust
pub enum ThumbnailState { Pending, Ready, None }   // serialized "PENDING" | "READY" | "NONE"

pub struct Item {
    // … unchanged fields …
    pub thumbnail_state: ThumbnailState,   // was thumbnail_ready: bool
    pub trash: bool,
    pub trashed_date: Option<i64>,          // sole expiry signal (sweeper + trash GSI sort)
    // ttl: REMOVED
}
```

- `ThumbnailState::parse` defaults to `None` for unknown/absent values.
- `Item::new_file` / `new_folder` default `thumbnail_state = None`.
- `item_to_dynamo` / `dynamo_item_to_item` write/read `thumbnail_state` (string) instead of `thumbnail_ready` (bool), and drop `ttl`.

### 4.2 `Intent` — `ttl` in seconds

```rust
pub const INTENT_TTL_SECS: i64 = 24 * 60 * 60;   // was INTENT_TTL_MS
// Intent::new: ttl = utils::time::now_as_unix_secs() + INTENT_TTL_SECS
```

Add `utils::time::now_as_unix_secs()` (= `now_as_unix_millis() / 1000`). DynamoDB TTL requires epoch seconds.

### 4.3 GSI projection

`list_projection` (dynamodb/main.tf): replace `"thumbnail_ready"` with `"thumbnail_state"`. No other change — `GSI4SK` already encodes `trashed_date`, and `trashed_date`/`media_metadata` stay non-projected (the sweep filters on `GSI4SK`; the thumbnail job reads `media_metadata` from the base `get_item`).

## 5. Service Design

### 5.1 `purge_item_unchecked` + `purge_trashed_item` (REQ-TH1/TR7)

In `src/service/file/delete.rs`:

```rust
/// Deletes S3 bytes (file + thumbnail). Idempotent. Folders: no-op (no bytes).
pub async fn delete_bytes(s3_repo, bucket, item) -> Result<(), StorageError>

/// # Safety — no ownership/emptiness/trash check. Callers MUST validate.
/// S3-first-then-row (hard/bulk delete of live items).
pub async fn purge_item_unchecked(repo, s3_repo, bucket, item) -> Result<(), StorageError>

/// Sweeper + purge-endpoint path. Row-delete is conditional on `trash == true`,
/// so a concurrently-restored item is skipped. Returns `false` when skipped.
pub async fn purge_trashed_item(repo, s3_repo, bucket, item) -> Result<bool, StorageError>
```

- `purge_trashed_item` deletes the **row first** via a conditional `delete_item` (`ConditionExpression: "trash = :true"`). On condition failure (restored) → return `false` (bytes untouched). On success → `delete_bytes`. This reverses S3-first-then-row *only* for the trash path, because the restore race requires the conditional check to be atomic with the row delete; a rare S3-delete failure after the row is gone leaves orphaned bytes (logged + alarmed via the queue DLQ), which is the accepted, already-existing `ObjectRemoved`-style failure mode.
- `purge_item_unchecked` keeps the existing S3-first-then-row order and is used by `hard_delete`/`bulk_delete` **after** ownership + folder-emptiness validation. The name makes the missing check explicit (finding 2.4).
- `repository.rs` gains `delete_item_if_trashed(item_id) -> Result<bool>` (conditional delete).

### 5.2 Thumbnail pipeline (REQ-TH2–TH6)

`src/service/thumbnail.rs`:

- Replace `THUMBNAIL_JPEG_QUALITY` with `THUMBNAIL_WEBP_QUALITY: f32 = 80.0`.
- `render_thumbnail(source)`:
  1. `image::load_from_memory` (unchanged; failure → `None`).
  2. Downscale to `thumbnail(512, 512)` only when either edge > 512, else keep the decoded image.
  3. `webp::Encoder::from_image(&img)`; if `img.color().has_alpha()` → `encode_lossless()`, else → `encode(THUMBNAIL_WEBP_QUALITY)`.
  4. `Thumbnail { bytes, content_type: "image/webp" }`.

- `run_thumbnail_job` (ordered, each deterministic skip writes `None`):

```text
get_item → None                       → Skipped (vanished)
media_type != Image                   → Skipped (state already None from index)
thumbnail_state != Pending            → Skipped (already Ready or None)
size_bytes > MAX_THUMBNAIL_SOURCE_BYTES → set None → Skipped
media_metadata Image(w,h), w≤512 && h≤512 → set None → Skipped   (no GetObject)
get_object_bytes / generate timeout/fail → set None → Skipped
bytes.len() >= source.len()           → set None → Skipped        (byte gate, no put)
put_object(thumbnail_key, "image/webp") → set Ready → Generated
```

- `index_uploaded_object` (service/file/index.rs) sets `item.thumbnail_state = Pending` when `media_type == Image`, else `None`, before writing the ITEM.
- `enqueue_thumbnail_job` (worker.rs) still gates on `MediaType::Image` (unchanged).

### 5.3 Sweeper (REQ-TR2/TR3)

New message type in `src/handler/sqs/worker.rs`:

```rust
pub struct PurgeExpiredTrashJob { #[serde(rename = "type")] message_type: String }  // "purge_expired_trash"
enum QueueMessage { Thumbnail(..), S3(..), PurgeExpiredTrash(..) }
```

Handler `handle_purge_expired_trash(state)`:

1. Require `dynamo_db_repository`, `s3_repository`, `bucket` (else `NotInitialized`); honour the `SWEEPER_ENABLED` kill-switch env var (§8.3) — if unset/`false`, log and return.
2. `cutoff_ms = now_as_unix_millis() - TRASH_RETENTION_MS`.
3. Loop `scan_expired_trash(cutoff_ms, page_limit = 100, cursor)`; for each returned `Item` call `purge_trashed_item` (collect per-item errors; continue). Advance `cursor` until `None` or a per-invocation budget of **10 pages** (≈1000 items) is reached. There is **no persisted cursor**: the next tick restarts a fresh scan and relies on idempotency (`purge_trashed_item` on an already-purged item is a no-op).
4. `info!(purged = n, failed = m, "Swept expired trash")`.

`scan_expired_trash` (repository, §6) returns projected items — enough fields (`item_id`, `owner_id`, `kind`, `thumbnail_state`) to purge without re-reading.

### 5.4 Purge endpoint (REQ-TR1)

`src/service/file/trash.rs` gains:

```rust
pub async fn purge_all(
    repo, s3_repo, bucket, owner_id,   // returns (deleted, Vec<(item_id, StorageError)>)
) -> Result<PurgeResult, StorageError>
```

- Iterates `repo.query_trash(owner_id, limit, cursor)` (the existing owner-scoped method), calling `purge_trashed_item` per item; collects failures; idempotent (already-gone items are no-ops). Folders in trash are always empty (REQ-TR8), so purging them row-only is safe.
- `POST /storage/{owner_id}/trash/purge` handler (new, in `handler/http/trash.rs`) verifies owner, calls `purge_all`, returns **200** with `{ data: { deleted: n, failed: [{ item_id, error }] } }` — per-item failures never fail the whole request; only owner mismatch (403) or malformed ids (400) are non-200. Registered in the `protected_router`; OpenAPI docs in `openapi.rs`.

### 5.5 `set_trash` reshape (REQ-TR4)

- `repository.rs`: `set_trash(&self, item: &Item, trash: bool) -> Result<Item, StorageError>` (was `ttl: Option<i64>`).
- `dynamodb.rs`: the `true` branch sets `trash=true`, `trashed_date=now`, GSI4 keys, removes GSI1/GSI2 — **no `ttl` write**. The `false` branch sets `trash=false`, restores GSI1/GSI2, removes `trashed_date`/GSI4.
- `trash()` → validates the folder is empty first (a new child-count check, mirroring `hard_delete`): a folder with direct children returns `FOLDER_NOT_EMPTY` (409). Then `set_trash(&item, true)`; `restore()` → `set_trash(&item, false)`.
- `Item.ttl` removed (model + `item_to_dynamo` + `dynamo_item_to_item` + mocks + tests).

### 5.6 Move-to-root (REQ-WR1)

- `RenameRequest` (dto) gains `#[serde(default)] move_to_root: Option<bool>`.
- Bulk move: the **per-item** move target gains `move_to_root: bool` (alongside the existing per-item `parent_id`), so each item in one batch may independently target a folder or the root.
- `service/file/rename.rs::rename` gains a `to_root: bool` parameter: when `true`, `parent_id = Item::root_parent_id(owner_id)` (skip the parent `get_item` validation); when `false`, existing path.
- Semantics: `move_to_root` absent **or** `Some(false)` = normal move by `parent_id`; `Some(true)` = move to root. Mutual exclusion: `move_to_root == Some(true)` together with `Some(parent_id)` → `HttpError::bad_request` (`BAD_REQUEST`).

### 5.7 Content-Type allowlist (REQ-SEC1)

New helper in `src/service/` (or `src/utils`):

```rust
pub fn normalize_content_type(input: &str) -> String   // allowlist or "application/octet-stream"
```

Normalisation: lowercase; strip any `; param` suffix; trim; exact-match against the allowlist (no prefix matching — `image/pngx` must not match `image/png`).

Allowlist (matches `MediaType::from_content_type`): `image/jpeg, image/png, image/gif, image/webp, image/bmp, image/tiff, image/heic, image/heif`; `video/mp4, video/quicktime, video/webm, video/x-msvideo, video/x-matroska`; `audio/mpeg, audio/mp4, audio/x-m4a, audio/aac, audio/flac, audio/ogg, audio/wav, audio/x-wav`; `application/pdf`.

`validate_file` (handler/http/upload.rs) calls `normalize_content_type` and stores the normalized value in the INTENT (which is bound into the presigned PUT), replacing the current "must not be empty" check.

### 5.8 Download URL (REQ-WR3)

`src/handler/http/dto/item.rs`:

- `content_disposition(name: &str) -> String` (in `utils/string.rs`): strip control chars and `"`, `\`, `/`; truncate to 200 chars pre-encode; if the result is empty, fall back to the `item_id`; return `format!("attachment; filename*=UTF-8''{}", urlencoding::encode(&safe))`.
- `SigningContext` gains a method that signs the file **once** and derives both URLs (NFR-6):

```rust
fn file_urls(&self, item: &Item) -> (Option<String>, Option<String>) {
    if item.is_folder() { return (None, None); }
    let signed = match self.signer.sign_resource(&item.owner_id, &item.item_id, false, self.ttl_secs) {
        Ok(s) => s,
        Err(e) => { tracing::warn!(item = %item.item_id, error = %e, "File signing failed"); return (None, None); }
    };
    let file = signed.url.clone();
    let download = format!("{file}&response-content-disposition={}", urlencoding::encode(&content_disposition(&item.name)));
    (Some(file), Some(download))
}
```

- `ItemSummary` and `ItemDetail` add `download_url: Option<String>` (`skip_serializing_if`), populated from `file_urls`. `file_url` and `thumbnail_url` fields remain; the per-item signature count stays at two (thumbnail + file) — `download_url` is free.

### 5.9 Folder wire shape (REQ-WR2)

`ItemSummary.content_type` and `ItemDetail.content_type` become `Option<String>` (`skip_serializing_if`); `from_item` sets `None` for folders, `Some(..)` for files.

### 5.10 Audio metadata (REQ-MD1)

`service/metadata/audio.rs` (and the metadata service that feeds it): read the **whole object** bounded at `PDF_METADATA_MAX_BYTES` (50 MB) instead of `METADATA_HEAD_BYTES` (512 KB). Reuse the PDF whole-object read path. Extraction remains non-fatal.

## 6. Repository Design

- `DynamoDbRepositoryTrait`:
  - `set_trash(&self, item: &Item, trash: bool)` (signature change, §5.5).
  - `set_thumbnail_ready` → `set_thumbnail_state(&self, item: &Item, state: ThumbnailState)`.
  - add `scan_expired_trash(&self, cutoff_ms: i64, limit: i32, cursor: Option<String>) -> Result<(Vec<Item>, Option<String>), StorageError>`.
- `dynamodb.rs`:
  - `scan_expired_trash`: `Scan` on `trash-index` with `FilterExpression = "GSI4SK < :cutoff"`, `:cutoff = format!("{:013}#", cutoff_ms)`, paginated via `ExclusiveStartKey` (generalize the cursor machinery in `query_paginated` into a shared pagination helper — the cursor is the existing JSON-encoded `ExclusiveStartKey`, identical for `Query` and `Scan`). Reconstruct via `dynamo_item_to_item`. **Projected fields only** (item_id, owner_id, kind, name, size_bytes, media_type, content_type, created_date, sort_date, thumbnail_state, trash); `trashed_date`/`media_metadata` deserialize as `None` (optional) — sufficient for `purge_trashed_item`, which needs only `item_id`, `owner_id` (→ `s3_key`), `kind` (→ `is_folder`), and `thumbnail_state`.
  - `set_thumbnail_state`: one `UpdateItem` setting `thumbnail_state` (no GSI key change).
  - `delete_item_if_trashed(item_id) -> Result<bool>`: `DeleteItem` with `ConditionExpression = "trash = :true"`; returns `false` when the condition fails (restored).
- `mock.rs`: strict-mock `scan_expired_trash` + `set_thumbnail_state` queues (panic on exhaustion); update `set_trash` mock signature.

## 7. API / Interface Design (deltas)

| Surface | Change |
|---------|--------|
| `ItemSummary` | + `download_url`; `content_type` → `Option` (omit for folders); `thumbnail_ready` → `thumbnail_state` |
| `ItemDetail` | + `download_url`; `content_type` → `Option`; `thumbnail_ready` → `thumbnail_state` |
| `PATCH /storage/{owner_id}/{item_id}` | + `move_to_root: bool` (mutually exclusive with `parent_id`) |
| `POST /storage/bulk` (move) | + `move_to_root: bool` |
| `POST /storage/uploads` | `content_type` normalized to allowlist |
| `POST /storage/{owner_id}/trash/purge` | **new** → `{ data: { deleted: n, failed: [{item_id,error}] } }` |

Error codes: mutual-exclusion → `BAD_REQUEST`; purge per-item failures reuse the existing `StorageError` → `HttpError` mapping (NOT_FOUND etc.); no new enumerated codes.

## 8. Infrastructure (terraform)

### 8.1 `s3_cloudfront_secure_storage/main.tf`

- `aws_s3_bucket_versioning`: `status = "Suspended"`.
- `aws_s3_bucket_lifecycle_configuration` (new):
  - rule `transition-large-objects-to-ia`: `filter { object_size_greater_than = 131072 }`, `transition { days = 30, storage_class = "STANDARD_IA" }`.
  - rule `expire-version-history`: `noncurrent_version_expiration { noncurrent_days = 1 }`, `expiration { expired_object_delete_marker = true }`.
- `aws_cloudfront_response_headers_policy` (new): `security_headers_config { content_type_options { override = true } }` → attach via `response_headers_policy_id` on `default_cache_behavior`. The `default_cache_behavior` serves all signed private content (flat keys, no per-type path behaviors); the only other behavior is `/public/*` for our own placeholder assets (not user content), so default-only is sufficient.

### 8.2 `dynamodb/main.tf`

- `ttl { attribute_name = "ttl", enabled = true }`.
- (REQ-HK1, separate commit) replace GSI `hash_key`/`range_key` with `key_schema` blocks; remove the premature-deprecation comment.

### 8.3 Maintenance queue + cron

- New module `maintenance_queue` (mirrors `thumbnail_queue`): SQS queue + DLQ + depth alarm + a queue policy allowing `events.amazonaws.com` to `SendMessage`. `maxReceiveCount = 3`.
- `dev/main.tf`:
  - `aws_cloudwatch_event_rule` (schedule `rate(1 hour)`) + `aws_cloudwatch_event_target` → maintenance queue, with an `input_transformer` that emits exactly `{"type":"purge_expired_trash"}` (the worker dispatches on this `type`, not on the raw EventBridge event envelope).
  - Extend `lambda_and_logs` with a third ESM (`tertiary_event_source_*`) on `sqs_worker` pointing at the maintenance queue (batch size 1, concurrency 1).
- Kill switch: `SWEEPER_ENABLED` env var (default `false`); `handle_purge_expired_trash` no-ops when unset/`false`. Flip to `true` in dev/prod only after the first verified end-to-end sweep.
- No new Lambda, no new env var for data (the sweeper uses existing `bucket`/repos in `AppState`).

## 9. Security Considerations

- **MIME allowlist** closes the stored-XSS upload path (`text/html` → `application/octet-stream`); **`nosniff`** closes the sniffing path. Both are required; neither alone is sufficient (ADR-H6).
- **`response-content-disposition`** is safe here because the distribution already requires signed URLs (`trusted_key_groups`) — S3 only honors the override for signed requests, and CloudFront's OAC signs the origin fetch, so unsigned requests cannot mint arbitrary dispositions (ADR-H7).
- **Filename sanitization** for `download_url` strips control chars/quotes/backslashes/slashes so a user-provided `name` cannot inject headers or a path (REQ-WR3).

## 10. Performance Considerations

- **Dimension gate** avoids an S3 `GetObject` for ≤ 512 px images (NFR-3). When `media_metadata` is absent (extraction failed), the byte gate is the safety net.
- **`download_url`** adds zero RSA signatures (NFR-6).
- **Sweeper scan** reads only the sparse trash index once per hour; filter is index-side (`GSI4SK < cutoff`) but a `Scan` still reads non-expired trash — acceptable at this scale, with per-owner `Query` as the documented optimization (ADR-H2).
- **Thumbnails stay Standard** — they are hot and < 128 KB, so IA would cost *more* (128 KB minimum + retrieval) (ADR-H5).

## 11. Error Handling

- `purge_item` propagates S3/DynamoDB errors; the sweeper collects and continues (logs per-item failures), the endpoint returns them in `failed`.
- Thumbnail skips are not errors: they write `thumbnail_state = NONE` and return `Skipped` (logged at info/warn).
- `move_to_root` + `parent_id` together → `BAD_REQUEST`.
- No new `StorageError` variants; no new enumerated HTTP codes.

## 12. Testing Strategy

- **Unit (co-located):** `render_thumbnail` lossy/lossless + alpha; dimension/byte gates; `run_thumbnail_job` state transitions (Pending→Ready, Pending→None on each skip path); `purge_item` (file+thumb+row; folder row-only; idempotent); `scan_expired_trash` (GSI4SK boundary `"{cutoff:013}#"`, pagination); `content_disposition` sanitization; `normalize_content_type` (allowlist + fallback); `move_to_root` mapping + mutual exclusion; `purge_all` (deleted/failed, idempotent); INTENT `ttl` seconds.
- **DTO roundtrips:** `thumbnail_state` serialization; `download_url` present on file, absent on folder; `content_type` omitted for folders.
- **Integration (`buildApp` + supertest / axum-test):** `POST /trash/purge`; `PATCH` move_to_root; uploads with `text/html` vs `image/png`.
- **Mock strictness:** new repo methods panic on exhaustion (no silent defaults), matching `mock.rs` convention.
- **CI gates:** `cargo test --all-targets`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo fmt --check`.

## 13. Deployment & Migration

- **Precondition:** S3 bucket and DynamoDB table wiped to empty before apply (Assumption §10). No backfill authored; `thumbnail_state` default `None` is safe only because no pre-existing rows exist.
- **Order:** code → CI green → `terraform apply` (versioning suspend, lifecycle, TTL, nosniff, cron+queue+ESM) → verify sweeper/purge end-to-end on dev.
- **REQ-HK1** lands as a separate commit *after* the functional changes (its own plan/validate), per the roadmap's "one deliberate change" note.

## 14. Escape Hatch — sweeper → DynamoDB Streams

If multi-tenant volume ever demands it, swap only the discovery half:

1. Re-add `ttl` (seconds) to trashed ITEMs and enable TTL deletion of them.
2. `stream_enabled = true, stream_view_type = "OLD_IMAGE"`; EventBridge Pipe (or third ESM) stream → SQS.
3. New `dynamodb-removed` message handler reads `owner_id`/`item_id` from `OldImage` and calls `purge_item`.

`purge_item`, the maintenance queue, and `POST /trash/purge` are unchanged. `scan_expired_trash` and the cron become dead code and are removed.
