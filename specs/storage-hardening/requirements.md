# Storage Hardening — Thumbnail Pipeline, Trash/Sweeper, Storage Classes, Security & Wire Hygiene: Requirements

> **Status:** 🔶 In progress (requirements phase).
> **Extends:** `storage-v2` (implemented, green). This spec does **not** re-litigate storage-v2's locked decisions (D1–D11) or its ADRs (0006–0009). Where this spec changes behaviour established by storage-v2, that change is explicit below.
> **Precondition:** S3 bucket and DynamoDB table are **wiped to empty** before this spec is deployed (see Assumptions §10). No data migration is authored.

## 1. Summary

storage-v2 is implemented and green, but four hardening gaps and a set of small wire/security defects remain. This spec closes them in one coherent work package:

1. **Thumbnails leak and misbehave.** Thumbnails are not deleted when a file is deleted; the thumbnail of a small image is often *larger* than the source; every thumbnail is force-encoded as JPEG (dropping alpha); and `thumbnail_ready: bool` cannot distinguish "not ready yet" from "will never exist". This spec makes thumbnails WebP, gates generation on source size, deletes thumbnails atomically with their file, and replaces the boolean with a persisted tri-state enum.
2. **Trash never actually purges.** Trash sets a `ttl` field but DynamoDB TTL is not enabled, the field is stored in milliseconds (DynamoDB expects seconds), and nothing ever deletes the S3 bytes of a trashed item. This spec enables TTL for INTENTs, adds a deterministic sweeper that deletes trashed ITEMs' bytes + rows after the 30-day window, and exposes `POST /storage/{owner_id}/trash/purge`.
3. **Storage costs are higher than needed.** S3 versioning is enabled (pointless under immutable UUID keys) and everything sits in Standard. This spec suspends versioning, adds lifecycle rules to purge version history and transition large files to Standard-IA after 30 days, while keeping thumbnails in Standard.
4. **Security & wire hygiene.** A client-declared `content_type` is trusted (stored-XSS surface), folders emit an empty `content_type`, files cannot be moved back to the library root, and downloads save under a UUID with no extension. This spec adds a MIME allowlist + `nosniff`, omits `content_type` for folders, adds `move_to_root`, and emits a service-derived `download_url` with a correct filename.

The scope deliberately **excludes** sharing/grants, ffmpeg/video thumbnails, multipart upload, recursive delete, search, albums, and the website-side download logic — each is a follow-up or out-of-scope, recorded here so it is not re-litigated.

## 2. Locked Decisions

Settled through research and discussion before this spec. They constrain design, not reopen it.

| # | Decision | Rationale (summary) |
|---|----------|---------------------|
| L1 | **Sweeper over DynamoDB Streams** for trash-byte cleanup | Deterministic 30-day window (TTL is "eventually, ±48h"); reuses the existing SQS-worker dispatch pattern; the shared `purge_item` also powers `POST /trash/purge`; streams' scaling edge is moot at single-owner scale. Documented escape hatch (§4): swap the *trigger* only, keeping `purge_item` identical. |
| L2 | **Sweeper reads via `Scan` of `trash-index`** (owner-agnostic), not per-owner `Query` | The cron has no acting owner; there is no owner-registry GSI. A `Scan` filtered on `GSI4SK < cutoff` is correct and ~free at this scale (sparse index, hourly). The per-owner `Query` is the documented optimization if volume grows. |
| L3 | **All thumbnails are WebP** — lossy (q≈80) for opaque images, lossless for images with an alpha channel | WebP lossy is 25–34% smaller than JPEG at equal quality; lossless is 26% smaller than PNG; WebP preserves alpha (fixes the JPEG black-background bug); universal browser support since 2020. |
| L4 | **Lossy WebP uses the `webp` crate** (C `libwebp`), gated behind the `sqs` feature | The `image` crate encodes WebP **lossless only**; lossy requires libwebp. This breaks the "pure Rust" convention (a SHOULD, not MUST) — justified by the size/alpha win; recorded in design §C-3. The HTTP worker never compiles it. |
| L5 | **Persisted `thumbnail_state` enum** (`PENDING`/`READY`/`NONE`) **replaces** `thumbnail_ready` | "Will never have a thumbnail" is domain knowledge the service owns; a boolean cannot express it. No backfill needed (empty table at deploy). |
| L6 | **Standard-IA (3 AZ), not One Zone-IA**, for large files after 30 days | Irreplaceable family media must keep 11-nines durability; One Zone-IA is single-AZ (data lost if that AZ fails) and AWS positions it for *recreatable* data. Standard-IA still ~45% cheaper than Standard. |
| L7 | **Thumbnails stay in Standard via a lifecycle size filter, not a path change** | A `{owner_id}/thumbnails/` path would violate ADR-0006 (flat `{owner_id}/{item_id}_thumb` keys). `object_size_greater_than = 128 KB` naturally excludes thumbnails (and small images) because sub-128 KB objects are *more* expensive in IA (128 KB minimum bill). |
| L8 | **Content-Type allowlist** (not normalise, not octet-stream-default) | OWASP: allowlist + separate origin + `nosniff`. Octet-stream-default would break inline `<img>`/`<video>`. Allowlist aligns with `MediaType::from_content_type`. |
| L9 | **`download_url` derived server-side via S3's native `response-content-disposition`** — no CloudFront Function, no client logic | S3 sets `Content-Disposition` from the query param on signed requests; CloudFront's OAC signs them; our `allExcept` cache policy already forwards + cache-keys the param. Appending a query param does not invalidate a CloudFront signature (it covers path+policy). |
| L10 | **`move_to_root: true` boolean** (not a client-built `ROOT#{…}` sentinel) | The client never constructs the synthetic root key; the service maps it to `ROOT#{acting_identity}`. Explicit and OpenAPI-documentable. |
| L11 | **Folders omit `content_type`** | Dropbox/OneDrive-style (`kind` is the discriminator); `application/x-directory` is an unofficial `x-` convention and redundant with `kind`. |
| L12 | **Audio metadata reads the whole object, bounded at 50 MB** (matching PDF precedent) | Tail-indexed formats (ID3v1, some M4A) keep tags past the current 512 KB head read. Whole-object is the simpler, existing code path. |
| L13 | **Suspend S3 versioning** (`Suspended`), not remove | AWS cannot revert a bucket to unversioned. Suspension makes deletes real (no delete markers). Lifecycle purges legacy versions + delete markers. |
| L14 | **DynamoDB TTL owns INTENT expiry only; the sweeper owns trashed-ITEM expiry** | Non-overlapping: INTENTs have no S3 bytes (expired intent ⇒ client never PUT), so silent TTL is correct for them. Trashed ITEMs need byte cleanup, so the sweeper deletes bytes+row deterministically. The `ttl` attribute is stored in **seconds** (DynamoDB requirement). |

## 3. Scope

### 3.1 In scope

**Thumbnail pipeline**
1. `purge_item` shared primitive — deletes S3 file + thumbnail + DynamoDB row, idempotent, used by hard delete, bulk delete, the sweeper, and `POST /trash/purge`.
2. Dimension gate — skip thumbnail generation when the source is ≤ 512 px on both edges (read from `media_metadata` *before* fetching the S3 object).
3. Byte gate — discard the derivative when it is not smaller than the source.
4. WebP encoding — lossy q≈80 for opaque images, lossless for alpha-bearing images (`webp` crate, `sqs`-gated).
5. Persisted `thumbnail_state` (`PENDING`/`READY`/`NONE`) replacing `thumbnail_ready` across model, repo, GSI projection, DTO, and worker.

**Trash / lifecycle / infra**
6. Suspend S3 versioning + lifecycle rule: expire noncurrent versions after 1 day + delete markers.
7. DynamoDB TTL enabled on the `ttl` attribute (INTENTs, stored in seconds).
8. Sweeper — EventBridge cron (hourly) → SQS → `scan_expired_trash` → `purge_item`.
9. `POST /storage/{owner_id}/trash/purge` — purge every trashed item for the acting identity (reuses `purge_item`).
10. Storage-class lifecycle — large files (≥ 128 KB) → Standard-IA after 30 days; thumbnails stay Standard.

**Security / wire hygiene**
11. MIME allowlist at `POST /storage/uploads` (default `application/octet-stream`) + `X-Content-Type-Options: nosniff` ResponseHeadersPolicy on the CloudFront distribution.
12. `move_to_root: true` on `PATCH` and bulk move.
13. Folders omit `content_type`.
14. Audio metadata reads the whole object (bounded 50 MB).

**Download filenames**
15. `download_url` on `ItemSummary` **and** `ItemDetail` — service-derived (signed `file_url` + `response-content-disposition`), sanitized, client uses as-is.

**Housekeeping**
16. AWS provider upgrade (separate, deliberate step) — `key_schema` blocks for GSIs.

### 3.2 Out of scope (explicit)

- **Sharing / grants** (Phase 2) — grant CRUD, recipient UX, cross-owner browse.
- **Video metadata + poster frames** — requires `ffmpeg`.
- **Multipart upload** (> 5 GB) — coupled to video.
- **Recursive folder delete** — empty-only remains.
- **Server-side search** — OpenSearch path.
- **Albums** — future, not designed.
- **Website-side changes** beyond consuming the new API (`download_url`, `move_to_root`, `thumbnail_state`, `content_type` omission). The website is a separate repo; this spec produces a hand-over note, not website code.
- **One Zone-IA / Intelligent-Tiering / Glacier** — Standard-IA chosen (L6).

### 3.3 Non-goals

- Data migration or backfill (table/bucket wiped at deploy, L5/§10).
- Changing the flat S3 key scheme (ADR-0006) or per-file signed-URL model (ADR-0008).
- Reintroducing a proxy/cookie download endpoint.
- Enforcing storage quotas or content dedup.

## 4. Functional Requirements

### Thumbnail pipeline

- **REQ-TH1 — Shared purge primitive.** `purge_item(repo, s3_repo, bucket, item)` deletes the S3 file object, then (when `thumbnail_state == READY`) the thumbnail object, then the DynamoDB row — S3-first-then-row, idempotent. `hard_delete` and `bulk_delete` are refactored to call it; the sweeper and purge endpoint call it directly. Folders delete only the row (no S3 objects).
- **REQ-TH2 — Dimension gate.** Before fetching source bytes, the thumbnail job reads the item's `media_metadata` (Image) and skips when both `width` and `height` are ≤ `THUMBNAIL_MAX_EDGE` (512), leaving `thumbnail_state = NONE`. No S3 `GetObject` occurs for such items.
- **REQ-TH3 — Byte gate.** After encoding, if `thumbnail.bytes.len() >= source.len()`, the derivative is discarded and `thumbnail_state = NONE`.
- **REQ-TH4 — WebP encoding.** Opaque sources encode lossy WebP q≈80 (`webp` crate); sources with an alpha channel encode lossless WebP (`image` crate webp feature). Content type is `image/webp`.
- **REQ-TH5 — Persisted state.** `thumbnail_state` ∈ {`PENDING`, `READY`, `NONE`} replaces `thumbnail_ready` on the `ITEM`. Written: `PENDING` at index for images, `NONE` at index for non-images; `READY` on successful generation; `NONE` on a deterministic skip (non-image, corrupt, > 50 MB, HEIC, timeout, dimension/byte gate). `thumbnail_url` is emitted only when `thumbnail_state == READY`.
- **REQ-TH6 — Enqueue gate.** Thumbnail jobs are enqueued only for `MediaType::Image` (unchanged), and `run_thumbnail_job` skips items whose state is not `PENDING`.

### Trash / sweeper / lifecycle

- **REQ-TR1 — Purge endpoint.** `POST /storage/{owner_id}/trash/purge` deletes every trashed item owned by `acting_identity` (bytes then row via `purge_item`), returns `{ data: { deleted: n, failed: [{item_id, error}] } }`, idempotent, bounded per page.
- **REQ-TR2 — Sweeper.** An EventBridge cron (hourly) enqueues a `purge_expired_trash` message on a new maintenance SQS queue; the existing SQS worker dispatches it (new message type). The handler scans `trash-index` for items with `trashed_date <= now - TRASH_RETENTION_MS`, then calls `purge_item` on each, paginating within the Lambda budget. Idempotent; a partial run continues on the next tick.
- **REQ-TR3 — Expired-trash scan.** A new repository method `scan_expired_trash(cutoff_ms, limit, cursor)` scans `trash-index` with `GSI4SK < format!("{:013}#", cutoff_ms)` (the encoded sort key, so no projection change is required), oldest-first, owner-agnostic.
- **REQ-TR4 — INTENT TTL.** DynamoDB TTL is enabled on attribute `ttl`; `INTENT.ttl` is stored in **seconds** (`INTENT_TTL_MS` → seconds). Trashed ITEMs do **not** set `ttl` (the sweeper owns their expiry via `trashed_date`).
- **REQ-TR5 — Versioning.** S3 versioning is set to `Suspended`; a lifecycle rule expires noncurrent versions after 1 day and removes expired delete markers.
- **REQ-TR6 — Storage classes.** A lifecycle rule transitions objects ≥ 128 KB to `STANDARD_IA` after 30 days. Objects < 128 KB (thumbnails, small images) remain Standard.
- **REQ-TR7 — Restore-vs-sweep guard.** The sweeper and purge endpoint delete a trashed item's row with a **conditional delete** guarded on `trash == true`, so a concurrently-restored item is never purged. If the condition fails (item was restored), the bytes are left untouched and the item is skipped.
- **REQ-TR8 — Trash is empty-only.** Trashing a folder that has direct children returns 409 `FOLDER_NOT_EMPTY` (mirroring hard delete), so a trashed folder is always empty and purging it row-only can never orphan live children.

### Security / wire hygiene

- **REQ-SEC1 — MIME allowlist.** `POST /storage/uploads` accepts only a fixed allowlist of `content_type` values (image/video/audio/PDF families matching `MediaType`); anything else is stored as `application/octet-stream`. Normalisation lowercases and strips parameters (`; charset=…`); a `text/html` or a prefix-mismatch (`image/pngx`) maps to `application/octet-stream`. Enforced before the presigned PUT is issued (the type is bound into the presigned URL as a signed condition, so a tampered PUT is rejected by S3).
- **REQ-SEC2 — nosniff.** A `aws_cloudfront_response_headers_policy` sets `X-Content-Type-Options: nosniff` on the storage distribution's default cache behavior.
- **REQ-SEC3 — Disposition cache key.** `response-content-disposition` is part of the CloudFront cache key (the existing `allExcept` policy forwards and cache-keys every query string except the four signature params). Two `download_url`s with different filenames must never be served each other's cached `Content-Disposition`; this is verified against the live distribution, not assumed.
- **REQ-WR1 — Move to root.** `PATCH /storage/{owner_id}/{item_id}` and bulk move accept `move_to_root: true` (mutually exclusive with `parent_id`); the service maps it to `ROOT#{acting_identity}`.
- **REQ-WR2 — Folder wire shape.** `ItemSummary` and `ItemDetail` omit `content_type` for folders (`Option` + `skip_serializing_if`).
- **REQ-WR3 — Download URL.** `ItemSummary` and `ItemDetail` each emit `download_url` for files: the signed `file_url` with `&response-content-disposition=` appended, where the value is `attachment; filename*=UTF-8''<pct-encoded sanitized name>` (RFC 5987), sanitized (control chars, quotes, backslashes, path separators stripped), truncated to 200 chars pre-encode, and falls back to the `item_id` when sanitization yields an empty name. Folders omit it. The client uses it verbatim.
- **REQ-WR4 — Parent-independent keys.** S3 keys are `{owner_id}/{item_id}` (and `_thumb`), independent of `parent_id` (ADR-0006). `move_to_root` and every move change only the DynamoDB `parent_id`; `file_url`/`thumbnail_url`/`download_url` are unaffected by moves.

### Metadata

- **REQ-MD1 — Audio whole-object read.** Audio metadata extraction reads the whole object bounded at 50 MB (matching the PDF path), so tail-indexed tags are captured. Non-fatal on failure (unchanged).

### Housekeeping

- **REQ-HK1 — Provider upgrade.** Bump the AWS provider and replace GSI inline `hash_key`/`range_key` with `key_schema` blocks; remove the now-obsolete deprecation comment and reverse the three "inline is forced" notes (service `AGENTS.md`, parent `AGENTS.md` decision log, `specs/storage-v2/tasks.md` drift note).

## 5. Non-Functional Requirements

- **NFR-1 (Cost):** All new AWS components (EventBridge cron, maintenance SQS queue, third ESM) sit within perpetual free tiers; the sweeper adds ~730 Lambda invocations/month and a sparse hourly scan — effectively $0. The storage-class change *reduces* cost (Standard → Standard-IA).
- **NFR-2 (Determinism):** A trashed item's bytes are deleted within one sweep interval of the 30-day window (not "±48h"). The restore window is exact: `trashed_date <= now - 30d`.
- **NFR-3 (No wasted reads):** The dimension gate reads `media_metadata` from the base item only (already fetched by `get_item`); no S3 `GetObject` for ≤ 512 px sources.
- **NFR-4 (Idempotency):** Every delete path (`purge_item`) is idempotent and S3-first-then-row, so a partial failure retries without orphaning bytes or leaving dangling rows.
- **NFR-5 (Security):** No client-declared MIME reaches S3 unvalidated; `nosniff` prevents MIME sniffing; downloads are the only path that forces `attachment`.
- **NFR-6 (No amplification):** `download_url` is derived by appending a query param to the already-signed `file_url` — **zero additional RSA signatures** per item.
- **NFR-7 (Observability):** The sweeper logs `purged N items` (and per-item failures) per tick; the maintenance queue has a DLQ + alarm, matching the existing queue convention.
- **NFR-8 (Rust build):** The `webp` crate compiles libwebp from bundled C source — the `Dockerfile.lambda.sqs` build stage must include a C toolchain (gcc/make) and `docker build` of `Dockerfile.lambda.sqs` must succeed on the target architecture (arm64/x86_64).
- **NFR-9 (Observability):** Every `thumbnail_state = NONE` transition logs its **reason** (non-image, dimension gate, byte gate, corrupt, HEIC, > 50 MB, timeout) so silent generation regressions are distinguishable from expected skips.
- **NFR-10 (Purge endpoint):** `POST /trash/purge` returns 200 with a **bounded** `failed[]` (per-page; never an unbounded array), and is idempotent (repeated calls are no-ops).

## 6. Schema & Infra Changes (summary; exact keys in design)

- **ITEM:** `thumbnail_ready: bool` → `thumbnail_state` (`PENDING`/`READY`/`NONE`); `ttl` is no longer written for trashed ITEMs (sweeper-owned); `trashed_date` unchanged.
- **INTENT:** `ttl` stored in seconds.
- **GSI `list_projection`:** `thumbnail_ready` → `thumbnail_state` (no other change; `GSI4SK` already encodes `trashed_date`).
- **S3:** versioning `Suspended`; lifecycle rules (noncurrent 1d + delete markers; transition ≥128 KB → Standard-IA @ 30d).
- **DynamoDB:** TTL enabled on `ttl`.
- **CloudFront:** `nosniff` ResponseHeadersPolicy on the default behavior.
- **New AWS resources:** EventBridge cron rule; maintenance SQS queue (+ DLQ); third ESM on `sqs_worker`; `webp` crate (sqs feature).

## 7. Assumptions

1. **Empty data at deploy.** The user wipes the S3 bucket and DynamoDB table before this spec lands; therefore no migration/backfill is required (notably for `thumbnail_state`, the projection swap, and TTL seconds). This is a hard precondition.
2. The website is the only consumer today; it adapts to `download_url`, `thumbnail_state`, `move_to_root`, and `content_type` omission (hand-off note, not code here).
3. `owner_id`/`acting_identity` are Identity UUIDs (unchanged).
4. Standard (non-FIFO) SQS, at-least-once; the sweeper is idempotent so at-least-once is safe.
5. Trash retention remains 30 days (`TRASH_RETENTION_MS`).
6. The storage bucket stays behind CloudFront with required signed URLs (trusted key group) — this is what makes `response-content-disposition` safe from unsigned abuse.
7. `filename` sanitization for `download_url` is a correctness concern (mangled names) more than a security one at single-user scale, but is centralized server-side regardless (L9).
8. **Scale:** the trash index stays ≤ ~10k trashed items; the hourly `Scan` cost is negligible at that size. Per-owner `Query` is the optimization if it ever exceeds this.
9. **Queue retry:** the maintenance queue uses `maxReceiveCount = 3` (matching `thumbnail_queue`); idempotent `purge_trashed_item` makes at-least-once/retry safe.
10. **Native dep:** `webp 0.3.x` builds against the pinned Rust toolchain; it depends on `libwebp-sys ^0.9.3`, whose ≥ 0.9.3 releases bundle the CVE-2023-4863/5129 fix (RUSTSEC-2023-0061: patched ≥ 0.9.3). `cargo audit` runs in CI to confirm no libwebp advisory is flagged.
11. **Rollout is atomic and coordinated.** The table/bucket are wiped, then both Lambda images (HTTP + SQS) are deployed together (no rolling overlap of old/new code against the same table), then the website deploys its hand-over changes. `thumbnail_ready` is removed without a dual-emit window because the wipe removes all rows the old code could misread.
12. **The wipe destroys stale INTENTs** holding unvalidated `content_type` — no pre-deploy INTENT can still issue a `text/html` PUT after the allowlist lands.

## 8. Success Criteria

- **SC-1:** Deleting a file (hard delete, bulk delete, purge endpoint, or sweeper) removes its S3 object **and** its thumbnail, and its row — verified by mock-repository tests asserting both `delete_object` keys.
- **SC-2:** A ≤ 512 px image never triggers an S3 `GetObject` in the thumbnail job, and its `thumbnail_state` is `NONE`.
- **SC-3:** A generated thumbnail is always `< source.len()` (byte gate) and `image/webp`.
- **SC-4:** An opaque image produces a lossy WebP; a transparent PNG produces a lossless WebP that retains alpha.
- **SC-5:** `thumbnail_state` round-trips through the repository, GSI projection, and both DTOs; `thumbnail_url` is absent unless `READY`.
- **SC-6:** A trashed item's bytes are deleted by the sweeper within one hour of the 30-day window; `POST /trash/purge` deletes all trashed items for the owner.
- **SC-7:** INTENT records expire via DynamoDB TTL (seconds) after 24 h; trashed ITEMs carry no `ttl`.
- **SC-8:** Terraform: versioning `Suspended`; lifecycle rules present; TTL enabled; `nosniff` policy attached; cron + maintenance queue + ESM wired.
- **SC-9:** `POST /storage/uploads` with `text/html` stores `application/octet-stream`; a valid `image/png` passes through unchanged.
- **SC-10:** `move_to_root: true` moves an item to `ROOT#{acting_identity}`; the client never supplies the `ROOT#{…}` string.
- **SC-11:** Folder responses omit `content_type`; file responses include it.
- **SC-12:** `download_url` carries a sanitized `response-content-disposition` and shares `file_url`'s signature (one signature per item); a Unicode/spaces filename downloads with the correct name.
- **SC-13:** Audio metadata for a tail-indexed file is extracted (whole-object read).
- **SC-14:** `cargo test --all-targets`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo fmt --check` green.
- **SC-15:** Provider upgrade lands as a separate commit; `terraform validate` + `plan` clean with no deprecation warnings.

## 9. Glossary

| Term | Definition |
|------|-----------|
| **Derivative / thumbnail** | The `{owner_id}/{item_id}_thumb` WebP object. |
| **`thumbnail_state`** | Persisted tri-state: `PENDING` (job queued/not yet done), `READY` (derivative exists), `NONE` (never — non-image or generation skipped/failed). |
| **Sweeper** | The hourly cron-triggered worker path that deletes expired trashed ITEMs' bytes + rows. |
| **`purge_item`** | Shared idempotent primitive deleting an item's S3 file + thumbnail + row. |
| **`scan_expired_trash`** | Repository method scanning `trash-index` for `GSI4SK < cutoff`. |
| **`download_url`** | Signed file URL with `response-content-disposition` appended, for correct-filename downloads. |
| **Standard-IA** | S3 storage class: millisecond access, 3-AZ durability, 30-day min, 128 KB min bill. |

## 10. Engineering & Code Constraints

- **C-1 — Preserve architecture.** Same layout as storage-v2: `src/handler/http/`, `src/handler/sqs/`, `src/service/`, `src/repository/` (trait + impl + `mock.rs`), `src/utils/`, `src/bin/`, `src/state.rs`, `src/config.rs`. No `mod.rs`. This spec changes internals, not structure.
- **C-2 — Idiomatic Rust** (master AGENTS P16): `thiserror` domain errors, `anyhow` glue, trait repos with strict `VecDeque` mocks (panic on exhaustion), DI via `AppState`, 2018 module style.
- **C-3 — Dependency justification.** New dep `webp` (lossy WebP, sqs-gated) must be documented with its reason (L3/L4) in design; `urlencoding` is already present and used for the disposition encoding.
- **C-4 — Mock coverage.** Every new repo method (`scan_expired_trash`) and service (`purge_item`, sanitize, disposition) is covered with strict mocks; no silent defaults.
- **C-5 — Comments explain why, ≤ 2 lines** (master AGENTS). No narration, no emoji.
- **C-6 — Terraform conventions.** `force_destroy = true`; inline `hash_key`/`range_key` only until REQ-HK1 lands, then `key_schema` blocks.

## 11. Acceptance Criteria

### Thumbnail delete (REQ-TH1)
- **AC-01:** Given a file with a ready thumbnail is hard-deleted, then both the file object and the `_thumb` object are deleted, then the row (S3-first-then-row); verified by mock `delete_object` call assertions.
- **AC-02:** Given a folder is deleted, then no S3 `delete_object` call occurs (folders have no bytes).
- **AC-03:** Given `purge_item` runs twice (retry), then the second run is a no-op success.

### Thumbnail generation (REQ-TH2–TH6, L3, L5)
- **AC-04:** Given an image ≤ 512 px on both edges, then the thumbnail job sets `thumbnail_state = NONE` without calling `get_object_bytes`.
- **AC-05:** Given a rendered derivative ≥ the source bytes, then it is discarded and `thumbnail_state = NONE`.
- **AC-06:** Given an opaque image > 512 px, then a lossy `image/webp` thumbnail is stored and `thumbnail_state = READY`.
- **AC-07:** Given a transparent PNG, then the thumbnail is lossless WebP and its decoded image retains an alpha channel.
- **AC-08:** Given a non-image item, then `thumbnail_state = NONE` at index and no thumbnail job is enqueued.
- **AC-09:** Given a corrupt/HEIC/oversized/timed-out image, then `thumbnail_state = NONE`.
- **AC-10:** Given `thumbnail_url` is requested, then it is present only when `thumbnail_state == READY`.

### Trash & sweeper (REQ-TR1–TR4, L1/L2/L14)
- **AC-11:** Given `POST /storage/{owner_id}/trash/purge`, then every trashed item for the owner is deleted (bytes + row) and the response reports `deleted`/`failed` counts.
- **AC-12:** Given the sweeper runs, then it scans `trash-index` with `GSI4SK < cutoff`, deletes each expired item via `purge_item`, and logs `purged N items`.
- **AC-13:** Given a trashed ITEM, then its stored attributes have **no** `ttl`; given an INTENT, then its `ttl` is epoch **seconds** (≈ `now_secs + 86400`, ±60) and DynamoDB TTL is enabled on `ttl`. (Note: DynamoDB TTL deletion is eventual — up to 48 h — so downstream code tolerates an expired INTENT still being present.)
- **AC-14:** Given an expired item is re-scanned (at-least-once), then it is already gone and the sweep remains idempotent.

### Storage classes & versioning (REQ-TR5/TR6, L6/L7/L13)
- **AC-15:** Given terraform, then S3 versioning is `Suspended`, a lifecycle rule expires noncurrent versions at 1 day + delete markers, and a rule transitions objects ≥ 128 KB to `STANDARD_IA` at 30 days (no rule targets sub-128 KB objects).

### Security & wire (REQ-SEC1/2, REQ-WR1/2/3, L8/L9/L10/L11)
- **AC-16:** Given `POST /storage/uploads` with `text/html`, then the stored `content_type` is `application/octet-stream`; with `image/png`, it passes through; `image/PNG; charset=utf-8` → `image/png`; `image/pngx` (prefix mismatch) → `application/octet-stream`; empty → `application/octet-stream`. A presigned PUT issued for `image/png` that the client attempts with `Content-Type: text/html` is rejected by S3 (403).
- **AC-17:** Given the CloudFront distribution, then a `nosniff` ResponseHeadersPolicy is attached to the default behavior.
- **AC-18:** Given `PATCH` with `move_to_root: true`, then the item's `parent_id` becomes `ROOT#{acting_identity}`; given both `move_to_root` and `parent_id`, then 400.
- **AC-19:** Given a folder response, then `content_type` is omitted; given a file response, it is present.
- **AC-20:** Given a file response, then `download_url` is the signed `file_url` + `&response-content-disposition=` (RFC 5987, sanitized), shares the same signature, and is present on both `ItemSummary` and `ItemDetail`. A name with CRLF/quotes/backslashes/slashes is stripped; an empty/sanitized-to-empty name falls back to the `item_id`; a name > 200 chars is truncated. Two different items' `download_url` serve correct, distinct `Content-Disposition` headers from cache.

### Metadata (REQ-MD1, L12)
- **AC-21:** Given an audio file with tail-indexed tags, then metadata extraction (whole-object, ≤ 50 MB) captures them.

### Housekeeping (REQ-HK1)
- **AC-22:** Given the provider upgrade, then `terraform validate` + `plan` are clean, GSIs use `key_schema`, and the three "inline is forced" notes are reversed.

### Restore race, trash, purge semantics (REQ-TR7/TR8, design §5)
- **AC-23:** Given the sweeper (or purge endpoint) targets a trashed item that is concurrently restored, then the conditional delete (`trash == true`) fails and the item's bytes and row survive (skip, log).
- **AC-24:** Given `POST /storage/{owner_id}/{folder_id}/trash` on a folder with direct children, then 409 `FOLDER_NOT_EMPTY`; given an empty folder, then it trashes.
- **AC-25:** Given `POST /storage/{owner_id}/trash/purge`, then it returns 200 with `{ deleted, failed }` (bounded per page), is idempotent, and only owner-mismatch (403) or malformed ids (400) produce non-200; per-item failures never fail the whole request.
