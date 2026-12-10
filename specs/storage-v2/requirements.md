# Storage v2 — Single-User File & Media Domain (Sharing-Ready): Requirements

> **Superseded in part by [`specs/storage-hardening/`](../storage-hardening/requirements.md):** thumbnails are WebP with a persisted `thumbnail_state` (not `thumbnail_ready`/JPEG), ITEMs no longer carry a `ttl` (an hourly sweeper purges trashed bytes), S3 versioning is suspended with lifecycle rules, and uploads enforce a MIME allowlist. Anything below describing those areas is the state as of this spec, kept for the reasoning.

> **Status:** ✅ Approved.
> **Supersedes:** `phase-1-single-user-storage/`, `phase_2_draft.md`, and `Docs/` (the old ViewLink/path-key design). These are archived, not edited.

## 1. Summary

A ground-up redesign of the storage domain's data model and feature surface. The current implementation is a single-user file browser built on a **ViewLink + path-derived-identity** model (see `phase-1-single-user-storage`). That model is valid but is the wrong foundation for the features this domain now requires — chiefly **rename/move**, a **Google Photos-style media timeline**, and **sharing** (which the user will implement shortly after this spec lands).

This spec replaces it with a **stable-identity + adjacency-list + grants** model:

- Files and folders are canonical `ITEM` records with a **stable, location-independent UUID** (`item_id`).
- S3 objects are keyed by `{owner_id}/{item_id}` — **immutable, path-independent**. The logical name/path live only in DynamoDB. Rename/move becomes a single DynamoDB update with **zero S3 copy/delete**.
- Hierarchy is an **adjacency list** (`parent_id`), so moving a folder is O(1), not O(N) descendant re-keying.
- Sharing is modelled as **`GRANT` records** (owner → recipient, scoped to a folder, file, or the whole library), resolved at read time — **not** materialized per-viewer `ViewLink` copies (which caused write amplification and revocation cascades).
- Access to bytes uses **uniform per-file signed URLs** for every file and thumbnail — owner and recipient alike. One signing code path, no cookie endpoint (deleted), and future-proof for non-browser clients (e.g. a native app). Signing cost is per-page (ms) with a documented scale-out (edge signing).
- Uploads flow through **upload-intent records** (API-validated), so the SQS worker knows the logical folder without trusting client-supplied metadata.
- "Uploader owns" collaboration semantics (Google Drive behaviour): a file created in someone else's shared folder is owned by the *uploader*, not the folder owner.

The scope is the **single-user feature set** (upload, delete, folder CRUD, media filter/sort, metadata extraction, thumbnails, bulk ops, plus rename/move, search, and folder summary), delivered **on the sharing-ready schema** — the `GRANT` table and its indexes are designed and locked now, but grant-management endpoints and recipient-facing sharing UX are a follow-up.

## 2. Locked Decisions

These were settled through research and discussion before this spec. They are constraints for design, not open questions.

| # | Decision | Rationale (summary) |
|---|----------|---------------------|
| D1 | **DynamoDB single-table** remains the datastore | Hard constraint; cheapest native AWS option at tiny traffic (perpetual free tier, no compute floor), vs ~$44/mo for warm Aurora Serverless v2 or 15–30s cold-start with scale-to-zero. Full analysis in the design doc. |
| D2 | **Stable `item_id` (UUID), never path-derived** | Path-derived identity (`SHA256(bucket/key)`) makes rename/move change identity → cascade. Stable identity = O(1) rename. |
| D3 | **S3 key = `{owner_id}/{item_id}`, flat (no folders in S3)** | S3 has no rename; path-in-key = copy+delete every byte on rename. Flat immutable keys + namespace in DynamoDB = the "inode" split S3 itself uses. |
| D4 | **Adjacency-list hierarchy (`parent_id`)** | Materialized-path-in-SK makes folder moves O(N). Adjacency = O(1) reparent (AWS prescriptive guidance). |
| D5 | **Sharing via `GRANT` records + read-time check, not materialized ViewLinks** | ViewLinks = write amplification + revocation cascade + folder-marker drift, and existed mainly for "merged multi-owner folders" (a non-requirement). Grants = O(1) revoke, lean writes. |
| D6 | **Uniform per-file signed URLs (no cookie endpoint)** | One signing path for owner and recipient; browse/timeline responses already carry signed thumbnail/file URLs, so special-casing the owner buys little. Cookies are browser-bound (a future native app can't use them), and deleting `/storage/access` + cookie-refresh logic removes a whole code path. Per-page signing is ~ms; edge-signing is the documented scale-out. |
| D7 | **Upload-intent records** | S3 events don't carry user metadata; intent records are API-validated (secure) and avoid a HeadObject (fast). |
| D8 | **"Uploader owns" collaboration semantics** | Google Drive behaviour; ownership follows the creator, quota on the creator. Forces an owner-agnostic children index. |
| D9 | **Google Photos timeline = sparse media GSI + read-time k-way merge** | Merge only full-library shares into the timeline; folder/album shares browse separately ("Shared with me"). Materialization only at extreme scale (documented escape hatch). |
| D10 | **Soft-delete via TTL + sparse GSI** | Trash/restore; sparse index makes trashed items vanish from listings/timeline instantly. |
| D11 | **Search deferred (client-side first)** | DynamoDB has no native FTS; OpenSearch later if needed. Not a blocker for this spec. |

## 3. Scope

### 3.1 In scope

The **single-user feature set**, on the new schema:

1. **Upload** — single-PUT (≤ 5 GB), via intent record + **presigned S3 PUT URL (direct to S3, not through CloudFront or the gateway)** → S3 → SQS → DynamoDB. (Multipart/large-file is deferred — §3.2.)
2. **Delete** — hard delete and soft-delete (trash) + restore + TTL purge.
3. **Folder CRUD** — create, rename, move, delete **empty folders only** (reject non-empty; recursive delete out of scope).
4. **Browse** — a single endpoint (root or any folder) returning that folder's subfolders *and* files in one rich response — each item carries `thumbnail_url`, `file_url`, and full metadata, so the client renders a page with zero follow-up calls.
5. **Media-type filter** — on the **timeline only** (sparse media GSI = images+videos, index-level). Folder browse has no server-side media filter (client-side if ever needed — not in scope).
6. **Sort** — by date (server), name/size/type (client-side over a bounded folder).
7. **File metadata retrieval** — name, size, content type, media type, created date, media metadata, signed URL.
8. **Media timeline (Google Photos mode)** — flat chronological images+videos, grouped by date, paginated.
9. **Metadata extraction** — image (already), plus **audio, document** (P1, pure Rust); **video** metadata + poster frames are **out of scope** (follow-up video milestone, ffmpeg).
10. **Thumbnails / previews** — image thumbnails via `image` crate (P2); video poster frames **out of scope** (follow-up milestone, ffmpeg).
11. **Bulk operations** — multi-select delete/move.
12. **Rename / move** (files and folders) — O(1), metadata-only.
13. **Search** — by filename, client-side only (over loaded pages; no server endpoint — OpenSearch deferred).
14. **Folder summary** — direct-child count.

### 3.2 Deferred (schema locked, feature later)

- **Grant management endpoints** (`POST/GET/DELETE /storage/grants`), recipient "Shared with me" UX, and cross-owner browsing. The `GRANT` table + `shared-with-me` GSI are **designed and created now** so sharing is additive, but the endpoints are a follow-up spec.
- **Video** metadata extraction (duration/resolution/codec) + video poster frames — a follow-up milestone requiring `ffmpeg` (the only comprehensive option); deferred to keep v1 pure Rust. Video items still browse/filter/timeline correctly, just without extracted metadata.
- **Multipart upload** (files > 5 GB) — single PUT covers ≤ 5 GB; deferred.
- **Recursive folder delete** (delete a folder and its contents) — out of scope; folder delete is empty-only.
- **Albums** (many-to-many collections) — a future additive pattern, not built now.
- **ML features** (face/object recognition, "memories"), transcoding, content dedup.

### 3.3 Non-goals

- Full sharing implementation (see 3.2).
- Public/unauthenticated sharing links.
- Per-user storage quotas (enforcement).
- Multi-cloud deployment (stays AWS).
- File versioning (moot under immutable `{owner}/{item_id}` keys — no in-place overwrite; current S3 versioning stays enabled, harmless).

## 4. Cleanup & Refactor (explicit requirements)

The redesign invalidates prior documentation, infrastructure, and code. These are first-class requirements, not afterthoughts.

| Area | Requirement |
|------|-------------|
| **Old specs** | Archive `specs/phase-1-single-user-storage/`, `specs/phase_2_draft.md` via `~/Projects/From The Hart/scripts/archive-spec.sh`; move stale `Docs/` design files to archive (never delete). |
| **Storage `CONTEXT.md`** | Rewrite glossary: `ITEM`, `GRANT`, `INTENT`, `MediaType`, `MediaMetadata`, signed access, `item_id`. Retire `ViewLink`, `ResourceId`, `FOLDER#` prefix, `viewer_id`-as-key terms. |
| **Storage `AGENTS.md`** | Update conventions: adjacency model, intent records, per-file signing, UUID S3 keys, "uploader owns", GSIs. |
| **Storage `README.md`** | New endpoints, data model, feature flags, env vars. |
| **Parent `TODO.md`** | Retire/supersede items #8 (`FOLDER#` prefix), #9 (ObjectRemoved — now implemented), #17 (Phase 2 — superseded by grants model). |
| **Parent `CONTEXT.md` / `AGENTS.md`** | Update storage-domain references to match the new model. |
| **`docs/adr/`** | New ADRs for D2/D3 (stable-ID S3 keys), D5 (grants over ViewLinks), D6 (per-file signed URLs), D8 (uploader-owns). |
| **Terraform** | New DynamoDB schema (children/media/shared-with-me/trash GSIs; drop `view-link-index`), S3/CloudFront for per-file signing, SQS worker + tuning, S3 CORS for presigned uploads, and **tighten the shared Lambda role from `s3:*` on `*` to least-privilege** (`s3:PutObject`/`s3:GetObject`/`s3:DeleteObject` scoped to the storage bucket ARN). |
| **Code `src/`** | Full rewrite of models, repositories, handlers, DTOs, SQS worker, config, feature flags. |
| **Website (`from-the-hart-tech-website`)** | **Out of scope** — a separate spec, written only after storage-v2 is implemented, tested, and deployed. This spec produces a **handover file** (`~/Desktop/storage-v2-website-handover.md`) describing the new API for the agent that writes the website spec. |
| **Postman collection** | Update `Storage.postman_collection.json` to cover the new endpoints (upload, browse, timeline, signed access, delete/trash, rename/move). |
| **Signed access** | Delete `GET /storage/access` (cookie endpoint), `CloudFrontSigner::sign_owner_directory`, and the website's cookie-refresh logic; replace with per-file `sign_resource()`. |

## 5. User Stories

### Must-have

- **US1 — Upload (P1):** As an owner, I upload files (single PUT, ≤ 5 GB) into a folder, so my content is stored and indexed. *Test: POST upload intent → PUT bytes → file appears in the folder listing and timeline within 5 s p95 (NFR-2).*
- **US2 — Delete (P1):** As an owner, I delete files (hard) or move them to trash (soft) and restore them, so my storage stays organised. *Test: trash removes from listing + timeline instantly; restore returns it; hard delete purges DynamoDB + S3.*
- **US3 — Folder CRUD (P1):** As an owner, I create, rename, move, and delete **empty** folders. *Test: rename/move a folder is a single metadata change; deleting a non-empty folder is rejected with 409.*
- **US4 — Browse (P1):** As an owner, I list a folder's contents (folders first, then files) and paginate. *Test: one query returns folders + files with list metadata and a cursor.* (Media-type filter is timeline-only, US6.)
- **US5 — File metadata (P1):** As an owner, I retrieve a file's metadata and a signed URL for viewing/downloading. *Test: response includes name, size, type, media type, date, metadata, signed URL.*
- **US6 — Media timeline (P1):** As an owner, I view a flat chronological timeline of my images+videos, **sorted by capture date (EXIF) with upload-date fallback**, paginated. *Test: one query per page, newest first.*
- **US7 — Metadata extraction (P1):** As an owner, I expect image/audio/document metadata to be extracted on upload (video is out of scope — follow-up milestone, ffmpeg). *Test: EXIF/GPS/dimensions for images; duration/tags for audio; page count for documents.*
- **US8 — Thumbnails (P2):** As an owner, I see thumbnails for images, generated async. *Test: thumbnail appears shortly after upload without blocking the metadata index.* (Video poster frames are out of scope.)
- **US9 — Bulk operations (P2):** As an owner, I multi-select delete/move files. *Test: N files move/delete in one logical operation.*

### Would-like (nice-to-have)

- **US10 — Rename/move files (P2):** As an owner, I rename/move files without any S3 copy — instant, metadata-only.
- **US11 — Search (P2):** As an owner, I search files by filename. *Deferred to client-side at this scale.*
- **US12 — Folder summary (P2):** As an owner, I see a folder's direct-child count.

## 6. Sharing-Ready Foundation (schema only)

The following must be true of the schema and indexes so that sharing is additive later:

- **GRANT records** store owner, recipient, scope (folder id / file id / whole library), and permission (`READ` / `READ_WRITE`).
- **Shared-with-me GSI** lists grants by recipient (`RECIPIENT#{recipient_id}`).
- **Shared-by-me** is served by the GRANT's base key (`OWNER#{owner_id}` → `GRANT#{grant_id}`) — `Query(PK=OWNER#{me}, begins_with GRANT#)` — no extra index, so listing what I've shared is not locked out.
- **Children GSI** is **owner-agnostic** (`PARENT#{folder_id}`), so a collaborator's upload into a shared folder appears in the folder owner's browse view (and vice versa).
- **Media GSI** (`OWNER#{owner_id}#MEDIA`) supports a full-library share being merged into the recipient's timeline by k-way merge.
- **Grant revocation is O(1)** — one delete, enforced by a grant check at read time (no cascade).
- **"Uploader owns"** is honoured: a recipient's upload into a shared folder has `owner_id` = the uploader, `parent_id` = the shared folder, S3 key = `{uploader}/{item_id}`.

*Deferred:* the grant CRUD endpoints and recipient "Shared with me" UI. (Cross-owner access reuses the same per-file signed-URL mechanism.)

## 7. Functional Requirements (abbreviated; expanded in design)

- **REQ-Upload:** `POST /storage/uploads` validates the target folder + permission, writes an intent record, returns a **presigned S3 PUT URL** for `{owner}/{item_id}`. The client PUTs bytes **directly to S3** (not through the gateway or CloudFront).
- **REQ-Index:** The SQS worker, on `ObjectCreated`, reads the intent record (owner + parent + name), enriches with S3 + media metadata, writes the canonical `ITEM` + GSI projections via `BatchWriteItem`. Non-UUID-prefix or intent-less keys are rejected → DLQ.
- **REQ-Delete:** Hard delete removes `ITEM` + S3 object (idempotent, `ObjectRemoved` handler as safety net). Soft delete sets `trash` + `ttl` and removes GSI keys; restore re-adds them.
- **REQ-Browse:** `GET /storage/{owner_id}/{folder}/` (empty path = root) is the single browse endpoint. One query returns the folder's direct children — subfolders and files — each item carrying **list-level** data to render without a follow-up: `item_id`, `name`, `kind`, `media_type`, `size_bytes`, `created_date`, `thumbnail_url` (signed), `file_url` (signed). Folders first, then files, sortable, paginated via `limit`/`cursor`.
- **REQ-Detail:** `GET /storage/{owner_id}/{file}` (no trailing slash) returns a single file's **full** metadata on demand — including `media_metadata` (EXIF/GPS/dimensions) — for the detail/info panel. Browse omits `media_metadata` to keep page payloads lean.
- **REQ-Timeline:** `GET /storage/{owner_id}/media` queries the media GSI, paginated; each item carries `thumbnail_url` + `file_url` so the grid renders from one response. Sort key is **capture date (EXIF `DateTimeOriginal`) when present, else `created_date`**.
- **REQ-Sign:** Every file/thumbnail URL is a **per-file signed URL** scoped to `/{owner}/{item_id}` (TTL is a parameter — longer for the owner, shorter for shared). The `/storage/access` cookie endpoint is **deleted** together with its cookie-setting and client cookie-refresh logic. A batch-sign endpoint signs N URLs in one call for galleries.
- **REQ-Metadata:** Extractor chain handles image (dimensions, EXIF, GPS), audio (duration, tags), document (page count, author). **Video (duration, resolution, codec) is out of scope** (follow-up milestone, ffmpeg). Extraction failure degrades gracefully (item still indexed).
- **REQ-Thumbnails:** Image thumbnails are generated by the **SQS worker via a second `thumbnails` queue** (message-type dispatch, no new binary); stored under a derived key (`{owner}/{item_id}_thumb`) and referenced by the `ITEM`. Video poster frames are **out of scope** (follow-up milestone, ffmpeg).
- **REQ-Auth:** Preserve the three-check fail-closed gate (entitlement → owner role → owner_id match). `owner_id` remains the Identity ID (UUID) in the URL. Shared access adds a grant-check branch later.

## 8. Non-Functional Requirements

- **NFR-1 (Cost):** Per-upload writes are **O(1)**: ~3 writes per file (intent put → item put → intent delete), no N-per-file ViewLink/folder-marker amplification. No `TransactWriteItems` on the hot path.
- **NFR-2 (Latency):** Folder browse and timeline = a single query returning a full page — no per-item follow-up calls. Single-digit-ms query; per-page signing (~50 items) adds single-digit-ms. **Upload-to-visible ≤ 5 s p95; thumbnail ready ≤ 30 s p95 (images ≤ 10 MB).**
- **NFR-3 (Rename):** Rename/move file or folder = one DynamoDB update, zero S3 operations, O(1) regardless of subtree size.
- **NFR-4 (Revocation):** Grant revocation = one delete; enforced at read time.
- **NFR-5 (Bulk import):** 20k-photo import indexes in minutes (not hours) with tuned SQS batching + `BatchWriteItem`; the client transfer (bandwidth) is the acknowledged long pole.
- **NFR-6 (Security):** No directory-scoped cookie for shared content; per-file signed URLs only; intent records are API-validated; S3 key prefix still UUID-guarded.
- **NFR-7 (Scale):** Keys spread across partitions (random UUID S3 keys; owner-agnostic children GSI avoids hot folders). No table scans.
- **NFR-8 (Resilience):** `ObjectRemoved` handler idempotent; extraction failures non-fatal; **every SQS queue has a dedicated DLQ, each with a CloudWatch alarm on message depth** so poison messages surface instead of silently expiring (14-day retention).
- **NFR-9 (Observability):** Structured JSON logs with a correlation id propagated gateway → worker → SQS; per-endpoint RED metrics (rate/errors/duration); queue-depth + DLQ-depth alarms (NFR-8).

## 9. Key Entities (high-level; exact keys in design.md)

- **ITEM** — canonical record for a file or folder. Stable `item_id` (UUID), `parent_id`, `name`, `kind` (FILE|FOLDER), `size_bytes`, `media_type`, `content_type`, `created_date`, `media_metadata`, `thumbnail`, `trash`, `ttl`, `owner_id`.
- **GRANT** — sharing permission: `owner_id`, `recipient_id`, `scope_type` (FOLDER|FILE|LIBRARY), `scope_id`, `permission` (READ|READ_WRITE), `created_date`.
- **INTENT** — upload intent: `item_id` → `parent_id`, `name`, `content_type`, `owner_id`, TTL (deleted immediately on consumption).
- **MediaMetadata** — extracted, media-type-specific (image/video/audio/document). Additional derived/view entities (breadcrumb, pagination cursor, thumbnail job messages) are defined in design §4.

## 10. Assumptions

1. No production data to migrate (per TODO #15) — the schema can be recreated freely.
2. The website is the only consumer; it adapts to the new API shape (see §4 open question).
3. `owner_id` / `recipient_id` / `viewer` are Identity IDs (UUIDs), never Principal UIDs.
4. The gateway (Cloudflare Worker) verifies JWT signatures; the storage service decodes claims (parse-only) for the entitlement/owner checks.
5. CloudFront continues to serve private content via the existing trusted key group; signing is per-file (`sign_resource()`), and the directory-cookie endpoint is removed.
6. Search (filename) is acceptable client-side at the current scale; OpenSearch is a documented future path.
7. Standard (non-FIFO) SQS queues with **at-least-once** delivery; visibility timeout ≥ worker worst case; DLQ at maxReceiveCount.
8. The HTTP-worker Lambda Function URL uses **AWS_IAM** auth — only the gateway (SigV4-signed) can invoke it, so parse-only JWT decode is safe (gateway verifies signatures; the service is not internet-reachable directly).
9. Signed URL TTL defaults: **owner 6 h, shared 15 m** (configurable in `config.rs`).
10. **"Document" media type = `application/pdf` only**; other document MIME types map to `Unknown` in this release.
11. **Name uniqueness within a parent is best-effort** (not transactionally enforced); last-write-wins at index time.

## 11. Success Criteria

- **SC-1:** Full lifecycle works without error: upload (single PUT) → browse → timeline (capture-date sort) → get signed URL → rename/move (O(1), no S3 copy) → trash/restore → hard delete.
- **SC-2:** Renaming/moving a folder with 10k files is one DynamoDB write and zero S3 copy/delete operations (verified by test).
- **SC-3:** The media timeline serves 20k photos as a single paginated query (owner) and a k-way merge of full-library grants (family sharing), with no materialization.
- **SC-4:** Uploading one file writes exactly one `ITEM` (+ its GSI projections), no ViewLink/folder-marker amplification.
- **SC-5:** Grant revocation is one delete (verified at the repository layer).
- **SC-6:** All superseded docs/specs are archived; storage + parent docs and ADRs reflect the new model; no stale ViewLink/`FOLDER#`/path-key references remain.
- **SC-7:** Existing CI gates green (`cargo test --all-targets`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo fmt --check`).
- **SC-8:** The website integration handover file (`~/Desktop/storage-v2-website-handover.md`) is produced, documenting the new API for the follow-up website spec (written only after storage-v2 is implemented, tested, and deployed).
- **SC-9:** Every 4xx/5xx response matches the error envelope `{error:{code,message,details,requestId}}` with `code` from the enumerated set (design §5.12).

## 12. Glossary

| Term | Definition |
|------|-----------|
| **ITEM** | Canonical file-or-folder record, keyed by stable `item_id`. |
| **item_id** | Stable, location-independent UUID identifying a file or folder. Never changes on rename/move. |
| **GRANT** | A sharing permission from an owner to a recipient, scoped to a folder, file, or library. |
| **INTENT** | API-validated upload record binding an `item_id` to its target `parent_id`/`name`. |
| **Signed URL** | CloudFront URL carrying `Policy`/`Signature`/`Key-Pair-Id`, scoped to one resource. |
| **Media timeline** | Flat chronological view of images+videos (Google Photos "Library" mode). |
| **Children GSI** | Owner-agnostic index keyed by `PARENT#{folder_id}` for folder browsing. |
| **Media GSI** | Sparse index keyed by `OWNER#{owner_id}#MEDIA` for the timeline. |
| **Uploader-owns** | The creator of a file owns it, even inside a folder owned by someone else. |

## 13. Engineering & Code Constraints

- **C-1 — Preserve existing code architecture.** The current layout is kept: `src/handler/http/` (routes.rs + `dto/` + one file per endpoint group + `openapi.rs`), `src/handler/sqs/`, `src/service/` (`models/`, `file/`, `folder/`, `metadata/`), `src/repository/` (trait + impl + `mock.rs`), `src/utils/`, `src/bin/` (`bootstrap_http.rs`, `bootstrap_sqs.rs`), `src/state.rs` (`AppState` + DI), `src/config.rs`. No `mod.rs`. The redesign changes internals, not structure.
- **C-2 — Idiomatic Rust** per master AGENTS P16: strict typing, `thiserror` for domain errors / `anyhow` for glue, trait-based repositories with `VecDeque` mocks that fail loudly on exhaustion, DI via `AppState` (no global runtime state), 2018-edition module style.
- **C-3 — New dependencies documented in design.md**, each with justification (e.g. UUID generation, audio/document metadata extraction, image thumbnails). No dependency added without a stated reason.
- **C-4 — Postman updated** (`Storage.postman_collection.json`) to reflect the new API surface.

## 14. Acceptance Criteria

Each is binary (Given/When/Then) and is the test oracle for the tasks (§ tasks trace to `AC-###`).

### Auth (REQ-Auth)
- **AC-01:** Given a JWT without the `"storage"` entitlement, when any protected endpoint is called, then 403 `FORBIDDEN` and no business logic runs.
- **AC-02:** Given a JWT whose `acting_identity` lacks the `"owner"` role, when any protected endpoint is called, then 403.
- **AC-03:** Given `owner_id` in the URL ≠ `acting_identity`, when the endpoint is called, then 404 (no existence leak), even for a valid UUID.
- **AC-04:** Given a malformed (non-UUID) `owner_id`, when called, then 400.

### Upload (REQ-Upload)
- **AC-05:** Given a valid parent owned by the caller and size ≤ 5 GB, when `POST /storage/uploads`, then 200 with N presigned PUT URLs keyed `{owner}/{item_id}`.
- **AC-06:** Given a missing/non-existent or non-owned parent, when `POST /storage/uploads`, then 400/404 with `details`.
- **AC-07:** Given two intents for the same (parent, name), then last-write-wins at index time (name uniqueness is best-effort).
- **AC-08:** Given an oversized file (> 5 GB), when `POST /storage/uploads`, then 400.
- **AC-09:** Given an `ObjectCreated` whose intent is missing (expired) or whose parent no longer exists, then the message goes to DLQ (`INTENT_MISSING`/`PARENT_MISSING`) and no ITEM is written.

### Delete / trash (REQ-Delete, US2, US3)
- **AC-10:** Given a folder with non-trashed children, when `DELETE`, then 409 `FOLDER_NOT_EMPTY` (recursive delete out of scope).
- **AC-11:** Given a file is trashed, then it vanishes from browse and timeline immediately and appears in `GET /trash`; restore returns it.
- **AC-12:** Given hard delete of an already-deleted file, then idempotent 204.

### Bulk (US9)
- **AC-13:** Given a bulk delete/move, then the response includes per-item `{item_id, status, error?}`; retrying is idempotent (already-applied items are no-ops).

### Rename/move (REQ-Rename, NFR-3, SC-2)
- **AC-14:** Given a rename/move, then exactly one DynamoDB write and zero S3 ops; moving a folder into itself or a descendant returns 400 (cycle prevention).

### Timeline (REQ-Timeline)
- **AC-15:** Given photos with EXIF capture dates, then the timeline sorts by capture date (fall back to `created_date` when absent).
- **AC-16:** Given the media timeline, then it is one paginated query (no materialization).

### Authorization over owner-agnostic indexes (Finding 2.4/4.1)
- **AC-19:** Given a browse over the owner-agnostic children GSI, then the handler filters results to `item.owner_id == caller` (or authorized by grant later); no cross-owner rows are returned.
- **AC-20:** Given a browse/detail item with `owner_id=X`, then its `file_url`/`thumbnail_url` are signed for `/{X}/{item_id}` (the item's owner, not the URL path owner).

### Cross-cutting
- **AC-17:** Given any 4xx/5xx, then the body matches `{error:{code,message,details,requestId}}` with `code` ∈ the enumerated set (design §5.12).
- **AC-18:** Given a single-PUT upload and an image ≤ 10 MB, then upload-to-visible ≤ 5 s p95 and thumbnail-ready ≤ 30 s p95.
