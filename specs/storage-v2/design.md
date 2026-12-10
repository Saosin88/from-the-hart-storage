# Storage v2 — Design

> **Superseded in part by [`specs/storage-hardening/`](../storage-hardening/requirements.md):** thumbnails are WebP with a persisted `thumbnail_state` (not `thumbnail_ready`/JPEG), ITEMs no longer carry a `ttl` (an hourly sweeper purges trashed bytes), S3 versioning is suspended with lifecycle rules, and uploads enforce a MIME allowlist. Anything below describing those areas is the state as of this spec, kept for the reasoning.

> **Status:** ✅ Approved.
> Traceability: every decision references `D#` (locked decision), `REQ-*`, `US#`, `NFR-*`, `SC-*`, and `C-*` from `requirements.md`.

## 1. Architecture Overview

```
  CONTROL PLANE (small JSON)                DATA PLANE (file bytes)
  ─────────────────────────                ──────────────────────

  Website ──JSON──▶ Cloudflare GW ──▶ HTTP Worker ──▶ DynamoDB / SSM

  Website ──GET (CloudFront signed)──▶ CloudFront (OAC) ──▶ S3  (GetObject)

  Website ──PUT (S3 presigned, direct)──────────────────▶ S3  (PutObject via role)

  S3 ──(ObjectCreated/Removed)──▶ SQS (s3-events) ──▶ SQS Worker ──▶ DynamoDB (+ S3 metadata reads)
  SQS (thumbnails) ──▶ SQS Worker (same binary, dispatch by msg type) ──▶ S3 (thumbs)
```

**Flows:**

1. **Upload** — `POST /storage/uploads` → API validates target folder → writes `INTENT` record → returns presigned S3 `PUT` URL for `{owner}/{item_id}`. Client PUTs bytes direct to S3 → `ObjectCreated` → SQS → worker reads `INTENT`, enriches metadata, writes canonical `ITEM` (+ GSI projections) via `BatchWriteItem`, marks intent consumed, enqueues a thumbnail job on the `thumbnails` queue (consumed by the same worker binary).
2. **Browse** — `GET /storage/{owner_id}/{folder_id}/` → single `Query` on the children GSI → list-level items → handler appends per-file signed URLs (thumbnail + file).
3. **Timeline** — `GET /storage/{owner_id}/media` → single `Query` on the media GSI, newest-first.
4. **Detail** — `GET /storage/{owner_id}/{item_id}` → `GetItem` → full metadata (incl. `media_metadata`) + signed file URL.
5. **Rename/move** — `PATCH` → one `UpdateItem` on `name`/`parent_id` (and re-write the item to move its children-GSI partition). Zero S3 ops.
6. **Delete** — hard: `DeleteItem` + S3 `delete_object` (idempotent `ObjectRemoved` safety net). Soft: set `trash`/`ttl` + swap GSI keys (browse/media → trash index).

**Data plane vs control plane:** the Cloudflare gateway carries only small JSON (metadata, intents, listings). File bytes never transit the gateway — downloads flow through CloudFront (signed GET URLs); uploads flow direct to S3 (presigned PUT URLs). Direct-to-S3 upload is chosen over CloudFront upload because S3 presigned URLs encode the HTTP method (GET≠PUT), keeping download vs upload authorization separable for future READ vs READ_WRITE grants; CloudFront signed URLs are method-agnostic.

## 2. Technology Stack

| Layer | Technology | Rationale |
|-------|-----------|-----------|
| Language | Rust 2024 edition (pinned 1.95.0) | Existing standard (master AGENTS P16, storage AGENTS) |
| HTTP | Axum + Tower + Aide (OpenAPI) | Existing; `buildApp`-style factory via `AppState` |
| Datastore | DynamoDB single-table (on-demand) | D1; cheapest native option at this scale |
| AWS SDK | `aws-sdk-dynamodb`, `aws-sdk-s3`, `aws-sdk-ssm` | Existing |
| Lambda | `lambda_http` (HTTP), `lambda_runtime` + `aws_lambda_events` (SQS) | Existing dual-entry-point pattern |
| Image metadata | `imagesize`, `kamadak-exif` | Existing (dimensions, EXIF/GPS) |
| **UUID** | `uuid` (v4) | D2/D3 — stable `item_id`; v4 random for S3 key spread |
| **Audio metadata** | `lofty` | US7 — duration, artist/title, bitrate (mp3/m4a/flac/ogg); pure Rust, **audio-only** |
| **Document metadata** | `lopdf` | US7 — PDF page count + author (pure Rust) |
| **Thumbnails (image)** | `image` | US8 — resize/encode, pure Rust |
| **Video metadata + poster frames** | `ffmpeg` (ffprobe + frame decode) | **Out of scope** — follow-up video milestone; the only comprehensive cross-format option (heavy binary), deliberately deferred to keep v1 pure Rust |
| CloudFront signing | `rsa`, `sha1`, `base64` | Existing; per-file `sign_resource()` |
| Errors | `thiserror` (domain), `anyhow` (glue) | Existing convention |
| Logging | `tracing` + `tracing-subscriber` | Existing |

New dependencies are justified by US7 (metadata extraction) and US8 (thumbnails) per C-3.

## 3. Architecture Decisions

Each ADR is documented `docs/adr/` during implementation (cleanup requirement). Summary here:

### ADR-1 — Single-table DynamoDB, re-affirmed (D1)
- **Context:** Cost-sensitive, low-traffic, "design for scale" file/media domain. D1 locks DynamoDB.
- **Options:** DynamoDB vs Aurora Serverless v2 vs third-party serverless Postgres.
- **Decision:** DynamoDB single-table.
- **Rationale:** Perpetual free tier, no compute floor, single-digit-ms at any scale. Aurora warm ≈ $44/mo or 15–30s cold-start. SC-* cost/latency goals.
- **Consequences:** No native FTS (search deferred, D11); access patterns must be pre-designed.

### ADR-2 — Stable `item_id` + flat S3 keys (D2, D3) → REQ-Rename, NFR-3, SC-2
- **Context:** Rename/move must be O(1); current `file_id = SHA256(bucket/key)` welds identity to path.
- **Options:** (a) path-derived id (current), (b) stable UUID id + `parent_id`.
- **Decision:** `item_id` = UUIDv4, S3 key = `{owner_id}/{item_id}` (flat, no folders in S3). Logical name/path live only in DynamoDB.
- **Rationale:** S3 has no rename (path-in-key = copy+delete every byte); the inode split is how S3 itself works. Decoupling removes the drift risk (only one system mutates on rename).
- **Consequences:** Worker can't derive name/path from key → upload-intent records (ADR-6). Website file URLs become `/{owner}/{item_id}` (invisible to users).

### ADR-3 — Adjacency-list hierarchy + ID-based URLs (D4) → REQ-Browse, NFR-3, SC-2
- **Context:** Materialized-path-in-SK makes folder moves O(N). Need O(1) reparent.
- **Options:** (a) materialized path in SK, (b) adjacency list (`parent_id`), (c) hybrid.
- **Decision:** Adjacency list. `parent_id` = parent folder's `item_id`, or `ROOT#{owner_id}` for top-level. Children GSI keyed by `PARENT#{parent_id}` (owner-agnostic — see ADR-8). URLs address folders/files by `item_id` (UUID), not path; breadcrumbs are computed by walking the parent chain (GetItem per level, included in the browse response).
- **Rationale:** O(1) folder move (one `parent_id` update, no descendant re-key). Owner-agnostic children index is required by "uploader owns" (ADR-8). ID-based URLs avoid a second full-size name-lookup GSI and are rename-safe.
- **Consequences:** Website URL scheme changes from `/{path}/` to `/{folder_id}/` (breadcrumbs show names). Depth-limited breadcrumb walk (~3–5 GetItems).

### ADR-4 — Grants over materialized ViewLinks (D5) → REQ-Grant (foundation), NFR-4, SC-5
- **Context:** Old ViewLink model = per-viewer copies → write amplification + revocation cascade + folder-marker drift, existing mainly for "merged multi-owner folders" (a non-requirement).
- **Options:** (a) materialized ViewLinks, (b) `GRANT` records + read-time check.
- **Decision:** `GRANT` records (owner → recipient, scope: LIBRARY|FOLDER|FILE, permission READ|READ_WRITE). Access resolved at read time; revocation = one delete.
- **Rationale:** O(1) revoke, no upload write amplification, matches Google Drive's model (shares are permission records, not copies).
- **Consequences:** Recipient browse = grant check + children query (2 queries). "Shared with me" via a recipient GSI. Endpoints deferred to a follow-up spec (schema created now).

### ADR-5 — Uniform per-file signed URLs, no cookie endpoint (D6) → REQ-Sign, NFR-6
- **Context:** Browse/timeline always carry signed URLs anyway; cookies are browser-bound.
- **Options:** (a) directory cookie for owner + per-file URLs for shared, (b) uniform per-file signed URLs.
- **Decision:** Uniform per-file signed URLs, scoped `/{owner}/{item_id}`. Delete `/storage/access` + cookie logic. TTL is a parameter (longer owner, shorter shared).
- **Rationale:** One code path; future-proof for a native app (can't use cookies); removes a whole endpoint + client cookie-refresh. Per-page signing is ~ms; edge-signing is the scale-out.
- **Consequences:** Signing cost per page (~ms); shared URLs are bearer tokens → short TTL.

### ADR-6 — Upload-intent records (D7) → REQ-Upload, NFR-6
- **Context:** Worker needs the logical `parent_id`/`name`; S3 keys are opaque UUIDs; S3 events don't carry user metadata.
- **Options:** (a) S3 `x-amz-meta-*` tags (client-set), (b) API-validated `INTENT` record.
- **Decision:** `INTENT` record written by `POST /storage/uploads` after validation; worker reads it by `item_id` and verifies the S3 key prefix matches the intent's `owner_id`.
- **Rationale:** Client-controlled tags are a tampering/security hole (esp. recipient uploads); intent avoids a `HeadObject` and is authoritative.
- **Consequences:** Extra write per upload (trivial); upload endpoint is required (was already a must-have).

### ADR-7 — Uploader-owns (D8) → §6 foundation, SC-6
- **Context:** Who owns a file created in someone else's shared folder?
- **Options:** (a) folder owner owns, (b) uploader owns (Google Drive behaviour).
- **Decision:** Uploader owns. `owner_id` = uploader, `parent_id` = shared folder, S3 key = `{uploader}/{item_id}`.
- **Rationale:** Matches Drive; quota follows creator; requires the children GSI to be owner-agnostic (`PARENT#{parent_id}`).
- **Consequences:** Point-lookup is owner-agnostic (`ITEM#{item_id}` base key); `owner_id` projected into GSIs for authorization.

### ADR-8 — Google Photos timeline = sparse media GSI + read-time merge (D9) → REQ-Timeline, SC-3
- **Context:** Flat chronological images+videos, with family sharing merging into the timeline.
- **Options:** (a) materialized per-viewer feed, (b) sparse media GSI + k-way merge.
- **Decision:** Sparse media GSI (`OWNER#{owner}#MEDIA` → date). Owner timeline = one query. Full-library shares merge via k-way merge at read time; folder/album shares browse separately.
- **Rationale:** No write amplification/revocation cascade; materialization only needed at extreme scale (documented escape hatch: DynamoDB Streams).
- **Consequences:** k-way merge is N queries/page (fine for family N≈1–3).

### ADR-9 — Soft-delete via TTL + sparse GSI (D10) → REQ-Delete, US2
- **Context:** Trash/restore + TTL purge.
- **Decision:** `trash` + `ttl`; on trash, swap GSI keys (remove from children/media, add to trash index). Restore reverses. Hard delete = `DeleteItem` + S3 delete.
- **Rationale:** Sparse index makes trashed items vanish instantly from browse/timeline (P4 pattern).

### ADR-10 — ID-based URLs (covered in ADR-3) → REQ-Browse, website note.

## 4. Data Model

Single DynamoDB table, on-demand billing. Generic key names (`PK`/`SK`, `GSI1PK`/`GSI1SK`, …). `item_id` and `grant_id` are UUIDv4; timestamps are Unix ms (zero-padded 13-digit strings where used in sort keys).

### 4.1 Item types

| Type | PK | SK | `item_type` |
|------|----|----|-------------|
| **ITEM** (file/folder) | `ITEM#{item_id}` | `META` | `ITEM` |
| **GRANT** | `OWNER#{owner_id}` | `GRANT#{grant_id}` | `GRANT` |
| **INTENT** | `INTENT#{item_id}` | `META` | `INTENT` |

### 4.2 ITEM (file and folder — one canonical record)

```
ITEM#{item_id} / META:
  item_type:   "ITEM"
  kind:        "FILE" | "FOLDER"
  parent_id:   <folder item_id> | "ROOT#{owner_id}"
  name:        string (unique within parent)
  owner_id:    Identity ID (UUID)          # uploader (ADR-7)
  size_bytes:  i64 (0 for folders)
  media_type:  "Image"|"Video"|"Audio"|"Document"|"Unknown"  (folders: "Folder")
  content_type: string (MIME)
  created_date: i64 (ms)
  sort_date:   i64 (ms)  # timeline order: EXIF capture date, else created_date
  media_metadata: json|null                 # EXIF/GPS/dimensions/duration/tags/page-count
  thumbnail_ready: bool                     # set by thumbnail worker
  trash:       bool
  ttl:         i64|null                     # soft-delete expiry
  trashed_date: i64|null                    # when trashed (GSI4 sort key)
  GSI1PK/GSI1SK: children index
  GSI2PK/GSI2SK: media index (sparse)
  GSI4PK/GSI4SK: trash index (sparse)
```

### 4.3 GRANT (sharing permission — schema only, endpoints deferred)

```
OWNER#{owner_id} / GRANT#{grant_id}:
  item_type:   "GRANT"
  recipient_id: Identity ID (UUID)
  scope_type:  "LIBRARY" | "FOLDER" | "FILE"
  scope_id:    null (LIBRARY) | folder_id | file_id
  permission:  "READ" | "READ_WRITE"
  created_date: i64
  GSI3PK/GSI3SK: shared-with-me index
```

The base PK (`OWNER#{owner_id}`) is owner-scoped, so **shared-by-me** is a base-table query (`Query(PK=OWNER#{me}, begins_with GRANT#)`) — no extra GSI.

### 4.4 INTENT (upload intent)

```
INTENT#{item_id} / META:
  item_type:   "INTENT"
  owner_id:    uploader Identity ID
  parent_id:   target folder id | "ROOT#{owner_id}"
  name:        string
  content_type: string
  ttl:         i64 (24h)   # crash-safety net
```

Deleted immediately after the `ITEM` is written (no `CONSUMED` state); the 24h TTL covers the crash window between ITEM-write and intent-delete. The worker is idempotent via an ITEM-existence check (also handles SQS at-least-once duplicate events).

### 4.5 Global Secondary Indexes

| Index | PK | SK | Sparse? | Serves |
|-------|----|----|---------|--------|
| **GSI1 `children-index`** | `PARENT#{parent_id}` | `{type_rank}#{sort}#{item_id}` | No | REQ-Browse |
| **GSI2 `media-index`** | `OWNER#{owner_id}#MEDIA` | `{sort_date:013}#{item_id}` | Yes (media only) | REQ-Timeline |
| **GSI3 `shared-with-me-index`** | `RECIPIENT#{recipient_id}` | `GRANT#{created_date}#{owner_id}#{grant_id}` | Yes (grants) | §6 (deferred) |
| **GSI4 `trash-index`** | `TRASH#{owner_id}` | `{trashed_date}#{item_id}` | Yes (trashed) | US2 restore/list |

- **GSI1 SK encoding:** `type_rank` = `0` (folder) / `1` (file) so folders sort first on an **ascending** scan (no descending-scan hack). For folders `sort` = `name` (A–Z); for files `sort` = **inverted** `created_date` (`9_999_999_999_999 − created_ms`, zero-padded) so ascending = newest-first.
- **GSI2 SK:** `{sort_date:013}#{item_id}` where `sort_date` = EXIF capture date if present, else `created_date`; queried `ScanIndexForward=false` (newest-first).
- **GSI1/GSI2/GSI4 projection (INCLUDE) — shared `list_projection`:** `item_id`, `parent_id`, `name`, `kind`, `owner_id`, `size_bytes`, `media_type`, `content_type`, `created_date`, `sort_date`, `thumbnail_ready`, `trash`. **`media_metadata` is NOT projected** — it lives only in the base ITEM for the detail `GetItem` (list vs detail split, REQ-Detail).
- **GSI4** is populated by setting `GSI4PK/SK` on trash and removing `GSI1*`/`GSI2*` in the same `UpdateItem` (P4 sparse pattern).
- **Best-practice conformance (AWS prescriptive guidance):** GSI2/3/4 are **sparse** (only media/grants/trashed items carry the key → cost proportional to matching items). GSI1 is the full browse index (every ITEM carries `parent_id`). All PKs are **high-cardinality**. Dedicated GSIs are preferred over overloading here (4 ≪ 20; clarity). Known bound: a single folder with millions of direct children saturates one GSI1 partition (~1000 WCU/s) — acceptable for a photo library; write-sharding the GSI1 PK is the documented mitigation if ever exceeded.

### 4.6 Key operations → index (one op each, no scans)

| Operation | Access | Complexity |
|-----------|--------|------------|
| Get item by id (detail) | `GetItem(ITEM#{id})` | O(1) |
| Browse folder | `Query(GSI1, PARENT#{parent_id})` | 1 query |
| Timeline | `Query(GSI2, OWNER#{o}#MEDIA, desc)` | 1 query |
| Shared-with-me | `Query(GSI3, RECIPIENT#{me})` | 1 query (deferred) |
| My grants (shared-by-me) | `Query(base, OWNER#{me}, begins_with GRANT#)` | 1 query (deferred) |
| Trash list | `Query(GSI4, TRASH#{o})` | 1 query |
| Folder summary | `Query(GSI1, Select=COUNT)` → exact `child_count` | 1 query |
| Breadcrumb | parent-chain `GetItem`s | depth × O(1) |
| Rename/move | `UpdateItem` (name/parent_id; re-write to move GSI1 partition) | 1 write |
| Revoke grant | `DeleteItem(OWNER#{o}, GRANT#{gid})` | 1 delete (deferred) |

**Index cleanup is automatic:** `DeleteItem` (hard delete) and TTL expiry remove the item from the base table **and all GSIs** (GSI entries are projections of the base item). Soft delete keeps the item but swaps its GSI keys (removes `GSI1*`/`GSI2*`, adds `GSI4*`) so it vanishes from browse/timeline immediately; the later TTL expiry then removes it — and its trash-index entry — entirely.

## 5. API / Interface Design

All protected endpoints sit behind the existing three-check gate: entitlement (`"storage"`) → owner role on `acting_identity` → `owner_id` UUID + match. Public: `/health`, `/documentation*`. `owner_id` is always the acting Identity ID (UUID). Authorization header `X-From-The-Hart-Authorization: Bearer <jwt>` (gateway-verified; service decodes parse-only).

Reserved path segments (non-UUID) are matched before the `{item_id}` wildcard: `media`, `trash`, `uploads`, `folders`, `signed-urls`, `bulk`.

### 5.1 `GET /storage/{owner_id}` and `/{owner_id}/{folder_id}/` — Browse (REQ-Browse)

**Response 200:**
```json
{
  "data": {
    "breadcrumb": [{"item_id":"…","name":"media"},{"item_id":"…","name":"photos"}],
    "items": [
      {
        "item_id":"550e8400-…","kind":"FOLDER","name":"2024","size_bytes":0,
        "media_type":"Folder","created_date":1710000000000
      },
      {
        "item_id":"6ba7b810-…","kind":"FILE","name":"IMG_001.jpg","size_bytes":161713,
        "media_type":"Image","content_type":"image/jpeg","created_date":1710000000001,
        "thumbnail_url":"https://cf/{owner_id}/6ba7b810-…_thumb?Policy=…&Signature=…&Key-Pair-Id=…",
        "file_url":"https://cf/{owner_id}/6ba7b810-…?Policy=…&Signature=…&Key-Pair-Id=…"
      }
    ],
    "next_cursor":"…"
  }
}
```
Query params: `limit` (default 50), `cursor`, `sort` (server: date; name/size/type: client-side over the loaded page — a documented per-page limitation).

### 5.2 `GET /storage/{owner_id}/{item_id}` — Detail (REQ-Detail)

200 with `file_url` (signed), `owner_id`, `item_id`, `name`, `kind`, `parent_id`, `size_bytes`, `content_type`, `media_type`, `created_date`, `media_metadata` (full EXIF/GPS/dimensions/duration/tags/page-count), `thumbnail_url`, `trash`.

### 5.3 `POST /storage/uploads` — Upload intent (REQ-Upload)

Request: `{ "files": [ {"parent_id":"…|ROOT#{owner}","name":"IMG_001.jpg","content_type":"image/jpeg","size":161713} ] }`

Response 200:
```json
{ "data": { "uploads": [
  { "item_id":"6ba7b810-…", "upload_url":"https://s3…/{owner_id}/6ba7b810-…?X-Amz-…", "expires_at":1710000300 }
] } }
```
Validation: parent exists + owned by caller (single-user); name unique within parent; size ≤ limit. Writes `INTENT` via `BatchWriteItem`; returns **presigned S3 PUT URLs** (short TTL). (Multipart/large-file is deferred — single PUT covers ≤ 5 GB.)

**Upload transport (verified):** presigned S3 PUT works against this private bucket — the signature carries the signing IAM role's authority and Block Public Access only blocks anonymous access, so no bucket-policy change is needed; the HTTP-worker Lambda role gains `s3:PutObject`, plus an `aws_s3_bucket_cors_configuration` for the SPA's cross-origin PUT. Uploads do **not** route through CloudFront: S3 presigned (SigV4) and CloudFront signed (RSA key-pair) are incompatible schemes; uploading *through* CloudFront would require enabling PUT + OAC `PutObject` + a CloudFront-signed PUT URL — more config for no benefit here.

### 5.4 `POST /storage/folders` — Create folder (REQ-Folder)

Request: `{ "parent_id":"…","name":"photos" }` → 200 with the folder `ITEM` (idempotent).

### 5.5 `PATCH /storage/{owner_id}/{item_id}` — Rename/move (REQ-Rename, SC-2)

Request: `{ "name"?: "…", "parent_id"?: "…" }` → 200. One `UpdateItem` (moving to a new parent rewrites the item to relocate its GSI1 partition). Zero S3 ops.

### 5.6 `DELETE /storage/{owner_id}/{item_id}` — Hard delete (REQ-Delete)

204. Folder: reject non-empty (GSI1 `Select=COUNT` > 0 → 409). File: `DeleteItem` + S3 `delete_object` (idempotent; `ObjectRemoved` handler as safety net).

### 5.7 `POST /storage/{owner_id}/{item_id}/trash` and `/restore` — Soft delete (REQ-Delete, US2)

Trash: `UpdateItem` set `trash`/`ttl` + `GSI4*`, remove `GSI1*`/`GSI2*`. Restore: reverse.

### 5.8 `GET /storage/{owner_id}/trash` — Trash list (US2)

`Query(GSI4, TRASH#{owner_id})`, newest-deleted first.

### 5.9 `GET /storage/{owner_id}/media` — Timeline (REQ-Timeline, SC-3)

`Query(GSI2, OWNER#{owner_id}#MEDIA, desc)`, `limit`/`cursor`. Items carry `thumbnail_url` + `file_url` (signed) + list metadata. Sorted by **capture date** (EXIF `DateTimeOriginal`) with `created_date` fallback. Cursor = base64-encoded `{sort_date, item_id}` (item_id tie-breaks equal dates → deterministic pagination).

### 5.10 `POST /storage/bulk` — Bulk delete/move (US9)

`{ "action":"delete|move", "items":[…], "parent_id":"…" }` → batches of 25 `BatchWriteItem`/`BatchDelete`; partial-failure report.

### 5.11 `POST /storage/signed-urls` — Batch sign (REQ-Sign)

`{ "items":[{"item_id":"…","thumbnail":true}] }` → `[{ "item_id":"…","url":"…signed…" }]`. N signatures in one call.

### 5.12 Error envelope (all endpoints)

```json
{ "error": { "code":"NOT_FOUND", "message":"Resource not found", "details":"…", "requestId":"…" } }
```
Status mapping: 400 (malformed `owner_id`/params), 401 (missing/invalid token), 403 (no entitlement / not owner), 404 (owner mismatch or missing item), 409 (folder not empty), 500 (internal), 502/503 (S3 timeout / DDB throttle), 503 (missing config e.g. signer).

## 6. Security Considerations

- **Authentication:** unchanged — gateway verifies JWT; service decodes parse-only; three-check fail-closed gate.
- **Trust boundary:** the HTTP-worker Lambda Function URL is `AWS_IAM` auth — only the gateway (SigV4-signed) can invoke it; the service is not internet-reachable directly, so parse-only JWT decode is safe.
- **Authorization:** single-user — `owner_id == acting_identity` (+ role). Sharing adds a grant-check branch later (read-time).
- **Data protection:** SSE-S3 (AES256) at rest; TLS in transit; no public bucket (OAC + signed URLs only).
- **Signed access:** per-file, scoped `/{owner}/{item_id}`; TTL parameterised (owner longer, shared shorter). Uniform code path (ADR-5).
- **Upload integrity:** presigned PUT is key-scoped; `INTENT` is API-validated and the worker verifies key-prefix == intent owner, rejecting tampered uploads → DLQ (ADR-6).
- **Input validation:** folder/file names, size limits, UUID shape on `owner_id`/`item_id`, no path traversal (no paths in URLs anymore).
- **Rate limiting:** gateway-level (existing).

## 7. Performance Considerations

- **Expected load:** single user, 20k photos, low concurrency; design targets single-digit-ms queries.
- **Targets:** browse/timeline = 1 query + per-page signing (~ms). Detail = 1 `GetItem`. Rename/move = 1 write. Bulk import of 20k indexes in minutes (NFR-5).
- **Optimization:** sparse GSIs (media, trash) cost only for matching items; `BatchWriteItem` on the worker's hot path; no `TransactWriteItems`; `Select=COUNT` for folder summary; client-side sort for non-date orders (bounded page).
- **Monitoring:** structured JSON logs; key metrics = GSI query latency, SQS batch latency, queue depth. **Two DLQs (`s3-events-dlq`, `thumbnails-dlq`), each with a CloudWatch alarm on `ApproximateNumberOfMessagesVisible > 0`** — DLQs are monitored (alarmed), not silent sinks; manual redrive is the recovery path.

## 8. Error Handling

- **Domain errors** (`thiserror`) map to the envelope (§5.12); `anyhow` for glue/internal, never leaked.
- **4xx** include specific `details` (validation reason); 5xx sanitized.
- **Logging levels:** INFO (successful upload/index/delete/rename), WARN (rejected intent, non-owner, malformed key), ERROR (DynamoDB/S3/SQS failures, extraction failures non-fatal).
- **Idempotency:** `ObjectRemoved` and intent-consumption are idempotent; `BatchWriteItem` retries unprocessed items.

## 9. Testing Strategy

- **Unit:** co-located `#[cfg(test)]`, `VecDeque` mocks that panic on exhaustion (strict default).
- **Integration:** `axum-test` TestServer against `AppState` with mock repos; SQS worker tests with S3/DDB/metadata mocks.
- **Key tests (map to SC):** rename/move of a folder with many children = 1 write + 0 S3 calls (SC-2); timeline = 1 query paginated (SC-3); upload writes exactly 1 ITEM (SC-4); revocation = 1 delete (SC-5); trash removes from browse/timeline instantly (US2).
- **CI gates:** `cargo test --all-targets`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo fmt --check` (SC-7).
