# Adversarial Spec Review — Storage Hardening

I've reviewed the requirements, design, and tasks. The documents are unusually thorough, but there are still significant gaps. Findings are grouped by category and severity.

---

## 1. MISSING REQUIREMENTS

### 1.1 No assumptions about CloudFront cache behavior interaction with `response-content-disposition`

- **Category**: Missing Requirement / Unstated Assumption
- **Severity**: High
- **Finding**: REQ-WR3 assumes appending `&response-content-disposition=` "does not invalidate a CloudFront signature" and that the `allExcept` cache policy "forwards + cache-keys the param" (L9). But `download_url` differs from `file_url` per item and per filename — if the cache policy includes `response-content-disposition` in the cache key, every download filename variant becomes a separate cache entry; if it *doesn't*, the cached `Content-Disposition` header from a prior request may be served. Neither the caching behavior nor cache-key composition is specified as a requirement.
- **Suggestion**: Add a REQ (e.g., REQ-SEC3) explicitly stating whether `response-content-disposition` is in the cache key, the expected cache-hit rate impact, and that differing filenames must not masquerade as each other. Add an AC verifying two different items' `download_url` produce correct `Content-Disposition` headers when served from cache.

### 1.2 No requirement for thumbnail generation failure observability / alerting

- **Category**: Missing Requirement
- **Severity**: Medium
- **Finding**: NFR-7 mentions sweeper observability (log line + DLQ alarm). But the thumbnail worker can silently fail (`thumbnail_state = NONE` written on timeouts/failures). There is no metric or alarm distinguishing "NONE because ≤512px" from "NONE because the image crate panicked 500 times". SC-3/SC-4 only test success paths.
- **Suggestion**: Add a requirement + AC for a metric/alarm on thumbnail-job terminal-failure rate (e.g., CloudWatch metric filter on `thumbnail_state=NONE reason=error`), so silent generation regressions are visible.

### 1.3 No acceptance criteria for the "restore" path after TTL/sweeper changes

- **Category**: Missing Requirement
- **Severity**: High
- **Finding**: `set_trash(false)` restores GSI keys and removes `trashed_date` (design §5.5), but no AC tests that a restored item is no longer swept and no longer appears in `query_trash`. There is also no AC covering the race: restore racing against the sweeper. If the sweeper scans a trashed item at the same moment a user restores it, `purge_item` will delete a now-live file. No locking or version guard is specified.
- **Suggestion**: Add ACs for restore correctness and the restore/sweep race. Add a requirement (REQ-TR7) for a conditional delete (`attribute_not_exists(trash) OR trash = false` guard, or a version check) so the sweeper cannot purge a concurrently restored item.

### 1.4 No spec for what `purge_all` does for folders in trash

- **Category**: Missing Requirement
- **Severity**: Medium
- **Finding**: Folders have no S3 bytes, but can be trashed. `purge_all` iterates `query_trash(owner_id)` and calls `purge_item`. `purge_item` deletes the row for folders. But if the trashed folder contains trashed children (deleted separately), is there a referential-integrity issue? The spec doesn't say whether folders in trash are purged, or if purging a folder should first require its children to be gone.
- **Suggestion**: Add explicit statement (REQ-TR1 clarification) that folders-in-trash are purged row-only, and confirm no parent/child invariants are violated.

### 1.5 No requirement that `thumbnail_url` is regenerated after `move_to_root`

- **Category**: Missing Requirement
- **Severity**: Low
- **Finding**: S3 key is `{owner_id}/{item_id}` (flat) or `{owner_id}/{item_id}_thumb` — moving an item's DDB `parent_id` doesn't change the S3 key. But the spec never says this explicitly. If a future reader assumes S3 keys follow parent paths, a move could break signed URLs.
- **Suggestion**: Add a requirement (REQ-WR4) confirming S3 keys are parent-independent (ADR-0006), so `move_to_root` cannot affect `file_url`/`thumbnail_url`.

### 1.6 Non-functional requirement gaps

- **Category**: Missing Requirement
- **Severity**: High
- **Finding**: Several standard NFR axes have no requirement:
  - **Reliability/Availability**: no SLO or error-budget statement for the purge endpoint or sweeper.
  - **Latency budget**: no target for `purge_all` (what N is expected? what timeout?). "Bounded per page" (REQ-TR1) is not quantified.
  - **Throughput**: no target number for items/purge or items/swept/hour.
  - **Accessibility of `failed[]`**: no requirement on max size returned (could be 1000 items and exceed HTTP payload limits).
  - **Backwards-compat / versioning**: no API version bump despite an in-place breaking change to `thumbnail_ready` and `content_type` shape. The website will break hard on deploy; the spec says "hand-off note" but no overlap window.
- **Suggestion**: Add NFRs for latency/failure SLOs, max `failed` array size (or `page`), and a rollout plan (feature flag, dual-emit `thumbnail_ready` + `thumbnail_state` for one release). Otherwise a live website breaks the moment the HTTP worker lands.

### 1.7 No requirement for `content_disposition` handling of non-ASCII / empty names

- **Category**: Missing Requirement
- **Severity**: Medium
- **Finding**: REQ-WR3 says "sanitized (control chars, quotes, backslashes, path separators stripped)". AC-20 says "a Unicode/spaces filename downloads with the correct name". But what happens for: empty name (strip everything)? Extremely long name (S3 `response-content-disposition` max length)? Name containing `%`? Name containing `;` (the RFC 5987 fallback separator)? The spec doesn't say.
- **Suggestion**: Add explicit edge cases to AC-20 or a new AC: empty name → fallback to `item_id`, name > 255 bytes → truncated, `%` is escaped (it is, by `urlencoding`), `;`, `\r\n` (header injection) tested. Add a max length.

### 1.8 No AC for MIME allowlist case-sensitivity or `charset` parameters

- **Category**: Missing Requirement
- **Severity**: Medium
- **Finding**: REQ-SEC1 says "accepts only a fixed allowlist of `content_type` values". Real uploads send `image/png; charset=utf-8`, `Image/PNG`, `image/png ` (trailing space). The spec doesn't say if `normalize_content_type` parses parameters and lowercases. AC-16 only tests `text/html` vs `image/png`.
- **Suggestion**: Add ACs: `image/PNG; charset=utf-8` → `image/png`, `text/html ; foo=bar` → `application/octet-stream`, `""` → octet-stream, `image/pngx` (prefix match) → octet-stream. Document parse behavior.

### 1.9 Missing Acceptance Criteria for MIME allowlist in the **presigned URL**

- **Category**: Missing Requirement
- **Severity**: High
- **Finding**: REQ-SEC1 says the normalized content type is "bound into the presigned PUT (so the client cannot PUT a different type)". But no AC tests that a presigned PUT with `Content-Type: text/html` is rejected by S3 when the signed intent declared `image/png`. Without this, the security guarantee is unverified.
- **Suggestion**: Add an integration test (or documented manual test) that attempts the tampered PUT and asserts S3 rejects (`403 SignatureDoesNotMatch`).

### 1.10 No requirement for cross-worker schema compatibility during rollout

- **Category**: Missing Requirement
- **Severity**: High
- **Finding**: The spec asserts (Assumption 1) that the table is wiped before deploy. However, the *code* is deployed via the lambda images — if HTTP worker and SQS worker are updated at different times, or if a rolling deployment overlaps, both old and new code may see the same rows. With `thumbnail_ready` (bool) vs `thumbnail_state` (enum) in the same table, one worker will read `None` for missing fields and silently degrade. The spec relies entirely on "wipe the bucket and table", but doesn't say the code deploy order matters or how to avoid mixed running versions.
- **Suggestion**: Add explicit rollout constraint: "deploy `sqs_worker` and `http` atomically; no rolling deploys permitted across this change", or verify invocation-based cutover. Record as an explicit operations precondition (add to Assumptions).

### 1.11 No design decision record for reintroducing `webp` C dependency

- **Category**: Missing Requirement / Implementability
- **Severity**: Medium
- **Finding**: L4 acknowledges `webp` breaks "pure Rust". But design §3 has ADR-H3 which cites the decision, and §2 has the tech-stack delta. However, there is **no ADR recorded with Context/Options/Rationale/Consequences** — it's stated as a rationale bullet, not an ADR in the template. The review category explicitly requires "Design decisions missing rationale (Context/Options/Rationale/Consequences)". ADR-H3 lists rationale but does not document alternatives considered (e.g., `image` crate lossless-only, external sidecar).
- **Suggestion**: Expand ADR-H3 to true ADR format with Options considered (image-crate-lossless-only, sharp-sidecar, mozjpeg) and Consequences (C toolchain, build-time, cross-compilation risk, `webp` crate maintenance status, native build determinism).

### 1.12 No AC verifying INTENT TTL *actually fires* (DynamoDB-side)

- **Category**: Missing Requirement
- **Severity**: Medium
- **Finding**: AC-13 verifies the `ttl` value is in seconds and TTL is enabled. But an actual end-to-end test that the intent eventually *disappears* (which can take up to 48h on DDB) is not required. If `INTENT_TTL_SECS` were mistakenly in ms again, AC-13 would pass (the assertion is `ttl/1000 ≈ now_ms + 24h`), only to break silently weeks later.
- **Suggestion**: Add a stronger assertion — compare `ttl` to `now_secs + 86400` with a tolerance of ±60 seconds. Add a note that DynamoDB TTL deletion is eventual (up to 48h) and that the orphan INTENT record may survive past 24h; downstream code must tolerate expired intents (what does `POST /storage/uploads` return for an expired intent?).

### 1.13 No requirement for how `scan_expired_trash` handles items whose S3 object is already gone

- **Category**: Missing Requirement
- **Severity**: Medium
- **Finding**: If a user manually deleted an S3 object out of band, the sweeper will call `s3_repo.delete_object` and S3 returns 204 (idempotent) — fine. But if the DDB row is gone and only a stale GSI entry exists, or vice versa, what happens? The spec is silent. Also — because the crash-sensitive path is "S3-first-then-row": if S3 delete succeeds and DDB delete fails, the row lives forever with no bytes. No requirement covers this orphaned-row state.
- **Suggestion**: Add REQ/NFR: "orphaned rows (bytes deleted but row surviving) are OK — the next sweep retries and completes the row delete." Add an AC: purge_item with mocked S3 204 then DDB failure then rerun completes only DDB delete.

---

## 2. UNSTATED ASSUMPTIONS

### 2.1 No scale assumption for the sweeper scan

- **Category**: Unstated Assumption
- **Severity**: Medium
- **Finding**: NFR-1 says "sparse hourly scan — effectively $0" but there's no documented number for the maximum number of trashed items. `Scan` reads all rows in `trash-index` (only trashed items are in it, so sparse). With a 30-day retention and no cap, a single-owner with 100k trashed items pays 100k RCU per hourly scan.
- **Suggestion**: State the expected max trashed items (e.g., "≤ 10k") and the RCU/hour budget. Add a note that at >N trashed items, per-owner `Query` becomes necessary.

### 2.2 No assumption about `retry count / DLQ threshold` for the sweeper message

- **Category**: Unstated Assumption
- **Severity**: Low
- **Finding**: NFR-7 says maintenance queue has DLQ + alarm. But no assumption is made about `maxReceiveCount` (retry attempts). With idempotent `purge_item` this seems safe, but a consistently failing single item (e.g., missing S3 permission) will block the sweep until the DLQ. No policy stated for however many retries before DLQ.
- **Suggestion**: State `maxReceiveCount` assumption (matching `thumbnail_queue` convention) explicitly.

### 2.3 Assumption that the `webp` crate version `0.3` exists and is maintained

- **Category**: Unstated Assumption
- **Severity**: Medium
- **Finding**: Design pins `webp = "0.3"`. This is a specific assumption about the crate ecosystem (last commit date, Rust edition compat, libwebp CVE exposure). Not documented.
- **Suggestion**: Add an assumption line: "`webp 0.3.x` builds against current Rust toolchain; if not, pin and document substitute." Add a note about CVE response for bundled libwebp.

### 2.4 Assumption about `acting_identity` propagation for the sweeper

- **Category**: Unstated Assumption
- **Severity**: High
- **Finding**: The `POST /trash/purge` endpoint is owner-scoped (`acting_identity`) but the **sweeper** is owner-agnostic. `purge_item` for the sweeper does not take an `acting_identity` (design §5.3). This means `purge_item` must not internally enforce owner checks. But `hard_delete` passes an owner. Design says "Callers validate ownership/emptiness". This is a **security-relevant** undocumented invariant: `purge_item` is *unsafe* (does no ownership check). Any future caller that forgets to validate is a cross-tenant delete.
- **Suggestion**: Rename to `purge_item_unchecked` (or split into `purge_item_for_owner` + `purge_item_privileged`) so the invariant is enforced by name. Add to design/ADR a security note.

### 2.5 Assumption that the website *can* be updated to drop `thumbnail_ready` before the backend lands

- **Category**: Unstated Assumption
- **Severity**: High
- **Finding**: §7 Assumption 2 says "the website adapts" but there is no coordinated release plan. If the website is deployed independently (which is implied — separate repo, hand-off note only), a backend-first deploy breaks thumbnails on the live site. `thumbnail_ready: bool` is being *replaced* by `thumbnail_state` with no deprecation window.
- **Suggestion**: Add a rollout requirement: either (a) dual-emit `thumbnail_ready` (computed from `thumbnail_state == READY`) for one release, or (b) coordinate a locked deploy window. Either makes the assumption explicit and actionable.

### 2.6 Assumption that `response-content-disposition` is preserved through CloudFront OAC

- **Category**: Unstated Assumption
- **Severity**: High
- **Finding**: L9 asserts "Appending a query param does not invalidate a CloudFront signature (it covers path+policy)". This is asserted but not verified in ACs or design verification. AWS documentation on CloudFront signed URLs is nuanced — some policies cover the *full URL including query string* (`CannedPolicy`), others (`CustomPolicy`) allow adding query params only if the policy was built to ignore them.
- **Suggestion**: Add an integration test (deployed, not just unit) that fetches `download_url` and verifies the response `Content-Disposition` header matches. Add an assumption line linking to the AWS behavior relied on.

---

## 3. DESIGN GAPS

### 3.1 No `scan_paginated` abstraction spec'd — assumes `query_paginated` cursor is reusable

- **Category**: Design Gap
- **Severity**: Low
- **Finding**: Design §6 says "generalize the cursor machinery in `query_paginated` into `scan_paginated`". But `query_paginated`'s cursor is likely an encoded `ExclusiveStartKey` (a map). `Scan` uses the same `ExclusiveStartKey` type, so reuse works — but the design doesn't confirm the cursor encoding is compatible, nor how the cursor is exposed over HTTP (does the purge endpoint accept a cursor? No — it paginates internally). Silent coupling.
- **Suggestion**: Document the cursor format explicitly (JSON-encoded `IndexName`+`Key` map) and confirm it works across `Query` and `Scan`.

### 3.2 `handle_purge_expired_trash` "page budget" not defined

- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: Design §5.3 step 3 says "continue until `cursor` is None or a per-invocation page budget (e.g., 20 pages) is reached — a partial run resumes next tick." But no defined page size (`page_limit`), no defined per-page budget, no defined Lambda timeout budget to compare against. 20 pages × N items/page × 100 ms/item could blow the Lambda timeout on an empty run and there is no checkpoint on "last successful cursor" (each tick restarts from beginning of the scan, per design §5.3 step 3 "resumes next tick" — but from where?). If the scan restarts from scratch each tick, you'll reprocess the same expired items if you can't finish paginating.
- **Suggestion**: Define page_limit (e.g., 100), page budget (e.g., 10), and Lambda-timeout budget (e.g., 60s → 240s max). Verify "resume" semantics: next tick starts a *fresh* scan and relies on idempotency (`purge_item` on already-deleted item is a no-op). This works but must be documented, and the "resume" language in design §5.3 is misleading — there is no persisted cursor between ticks.

### 3.3 `scan_expired_trash` returns `Item` — but projection only has a subset of fields

- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: Design §5.3 says "returns projected items — enough fields (`item_id`, `owner_id`, `kind`, `thumbnail_state`) to purge without re-reading". But §4.3 says `media_metadata`/`trashed_date` stay non-projected. `thumbnail_state` *is* projected (it's in `list_projection`), but `kind` — is a folder distinguished from a file? `purge_item` needs `is_folder()`, which typically reads `kind`. But if `s3_key()` is needed (for the file), that's derived from `owner_id` + `item_id` — OK. **But**: `dynamo_item_to_item` requires all `Item` fields to be present; if the projection omits fields, deserialization fails or defaults. Design does not address this.
- **Suggestion**: Either (a) make `list_projection` include every field `purge_item` needs and deserialize into a partial struct (new type `ItemForPurge`), or (b) always re-read the full item with `get_item` before `purge_item` (adds 1 RCU per purged item). Clarify which, and specify the projection list explicitly. Right now this is a design landmine.

### 3.4 `PurgeExpiredTrashJob` message body design unspecified

- **Category**: Design Gap
- **Severity**: Low
- **Finding**: Design §5.3 shows `pub struct PurgeExpiredTrashJob { #[serde(rename = "type")] message_type: String }` with `"purge_expired_trash"`. But the cron is `rate(1 hour)` and sends the same body every hour. Why does the message need a body at all? What if the EventBridge target passes a different body shape (EventBridge → SQS sends the *event* payload, not a custom body unless `input_transformer` is configured)? No transformer is spec'd.
- **Suggestion**: Add an `input_transformer` to the EventBridge target in T019 describing the exact JSON body. Or document that the worker accepts the EventBridge event envelope and only checks its `source`/`detail-type`.

### 3.5 `file_urls` returns `(Option, Option)` but on signing failure both are `None` — no error surfaced

- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: Design §5.8: `let Ok(signed) = ... else { return (None, None) }`. Signed URL failures (KM/KMS issues, expired key, missing key id) are silently swallowed and the client sees no `file_url` — no error code, no log. AC-20 does not cover failure. Operational debugging nightmare.
- **Suggestion**: Log the signing error and either propagate (HTTP 500) or emit a distinguishable `null` + an error metric. Update §5.8 with the failure behavior.

### 3.6 `nosniff` on the *default* cache behavior only

- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: REQ-SEC2 / design §8.1 attach `nosniff` "on the default behavior". If the distribution has additional cache behaviors (e.g., a `/thumbnails/*` or `/files/*` path behavior), only the default gets `nosniff`. No specification of which behaviors exist. Since ADR-0006 keeps flat keys, there's likely only one behavior — but the spec doesn't say.
- **Suggestion**: Confirm "single default cache behavior" explicitly or attach to all behaviors.

### 3.7 No error handling for "intent used across owner boundary"

- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: The intent's `content_type` is bound into the presigned URL. If a user obtains another user's upload intent (via a leaked intent-id), can they PUT with the correct content type? Presumably the signed URL enforces it. But how is the presigned URL constructed — does it include an owner check? The spec doesn't leave this in scope but doesn't exclude it either.
- **Suggestion**: Add a short note: intent-id is used as a capability token for the PUT (existing behavior, unchanged). Or exclude explicitly.

### 3.8 `webp` on ARM (Lambda `arm64`) not verified

- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: NFR-8 mentions C toolchain in `Dockerfile.lambda.sqs`. But: (a) is the Lambda `arm64` or `x86_64`? `libwebp-sys` cross-compiles poorly. (b) Is there a build verification step? Only `cargo build --features sqs` is required by T001, not `docker build`.
- **Suggestion**: Add a REQUIRED step in T001: `docker build -f Dockerfile.lambda.sqs .` succeeds. Add an architecture check.

### 3.9 No spec for `content_disposition` sanitization length

- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: Filenames up to 1024 bytes are valid in many systems. S3's `response-content-disposition` max length is not documented in the spec. Combined with `URL-encoding` (non-ASCII ~4x), the header could truncate or fail the presigned GET signature compliance check.
- **Suggestion**: Define max filename length for `download_url` entry (e.g., 200 chars pre-encode) and truncate or reject.

### 3.10 No "kill switch" / feature flag for the sweeper

- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: The sweeper is activated at deploy. If it has a bug (deletes live items), there is no way to disable it without a redeploy. The purge endpoint has the same risk (a client calling `purge_all` with a wrong `acting_identity` wipes a user's trash). No feature flag or rate limit specified.
- **Suggestion**: Add an env-var kill switch (e.g., `SWEEPER_ENABLED`) or EventBridge `state = disabled` default; document flip-on step. Also rate-limit the purge endpoint or require confirmation parameter.

### 3.11 `thumbnail_state` default `None` on missing field is exploitable

- **Category**: Design Gap
- **Severity**: High
- **Finding**: Design §4.1: "`ThumbnailState::parse` defaults to `None` for unknown/absent values." If deployments *do* overlap (§2.5), a row written by new code with `PENDING` will be read by old code that only knows `thumbnail_ready: bool` → it sees no such field → `thumbnail_ready=false` → never enqueues. Then new code later transitions `PENDING` → what? The old worker skips it (`state != Pending` in new code — fine, it *is* Pending). Actually this is fine, but a row written by *old* code (bool) read by new code → `parse` returns `None` → no thumbnail ever generated. Silent degradation. §2.5 assumed empty-table-at-deploy; but if the assumption fails, this is exactly the trap.
- **Suggestion**: Document the trap in §13 Deployment. Add a migration guard: startup check that no row contains `thumbnail_ready`.

### 3.12 No HTTP semantics for the purge endpoint

- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: `POST /storage/{owner_id}/trash/purge` — no idempotency contract (is it safe to call twice? Yes per REQ-TR1 but no HTTP-level statement), no 202-vs-200 distinction, no request body schema (empty?), no rate-limiting, no owner-identity-not-matching-owner-id handling (403?). Design §7 says "Error codes: mutual-exclusion → BAD_REQUEST; purge per-item failures reuse existing StorageError mapping (NOT_FOUND etc.)" — but per-item failures shouldn't map to HTTP failure codes; the endpoint returns 200 with a `failed[]` list. The design contradicts itself.
- **Suggestion**: Clarify: endpoint always returns 200 (except for owner mismatch → 403, malformed ids → 400); per-item failures live in `failed[]`. State request/response schema.

### 3.13 No spec for `move_to_root: false` + `parent_id` present

- **Category**: Design Gap
- **Severity**: Low
- **Finding**: Design §5.6 says `move_to_root: Some(false)` is "equivalent to absent" — but `move_to_root: Some(false)` + `parent_id: Some(P)` also works. Nothing tests that the combination behaves as `move_to_root` absent. AC-18 doesn't cover this.
- **Suggestion**: Add AC: `{move_to_root: false, parent_id: P}` moves to P (behaves as absent). Explicitly state the "absent OR false = normal move".

### 3.14 No spec for `move_to_root` in the bulk move request shape

- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: Design §5.6 says "Bulk move request gains the same flag" but does not show the shape or how bulk move works when some items have `parent_id` and others have `move_to_root` (the bulk request likely has a single `destination` or a per-item list — ambiguous).
- **Suggestion**: Document the bulk move request schema and the semantics when `move_to_root` is set at the item level vs the request level. Show whether `move_to_root` and `parent_id` are per-item or top-level.

---

## 4. RISK AREAS

### 4.1 `purge_item` on folders does not validate emptiness

- **Category**: Risk
- **Severity**: High
- **Finding**: `purge_item` for folders deletes only the row. But `hard_delete` (per REQ-TH1) *does* validate folder emptiness. If the sweeper encounters a trashed *folder* (users can trash folders), it calls `purge_item` directly, **bypassing the emptiness check**. This means a trashed folder with non-trashed children could be purged, orphaning the children's `parent_id`.
- **Suggestion**: Clarify in REQ-TR2/sweeper spec: when a folder is trashed, are its children also trashed? Or does the sweeper skip folders? Or does `purge_item` need a folder-specific emptiness path? Add AC.

### 4.2 TTL + `thumbnail_state=PENDING` race

- **Category**: Risk
- **Severity**: Medium
- **Finding**: `index_uploaded_object` writes `thumbnail_state = PENDING` for images. If the thumbnail job fails to enqueue (SQS down), `PENDING` persists forever and `thumbnail_url` is absent. No AC tests recovery. Conversely, if `NONE` is written by the worker and later a re-upload reuses the item_id — different item_id (UUID), so OK.
- **Suggestion**: Add a requirement: a stuck `PENDING` > N hours is reconciled by a periodic re-enqueue; or at least expose a metric on PENDING-age.

### 4.3 `Standard-IA` retrieval charges on thumbnails excluded by size filter, but `move_to_root` / `trash` do not change storage class

- **Category**: Risk
- **Severity**: Medium
- **Finding**: Lifecycle transitions objects in-place. Trashed items still occupy S3 until purged (30 days) — the spec's cost-reduction story for trash is only via the sweeper. But between trash and sweep, the bytes are still in S3 in their original storage class; large trashed files that crossed 30 days still cost Standard-IA retrieval on deletion? No — DELETE does not incur retrieval. But trashed items *do* occupy lifecycle-transitioned class and pay IA storage for up to 30d. The cost story is incomplete.
- **Suggestion**: Document the cost model explicitly: trashed large files cost Standard-IA (or Standard) until swept. Consider (out of scope but noted) faster purge transition for trash.

### 4.4 CloudFront `allExcept` cache policy and the `response-content-disposition` param

- **Category**: Risk
- **Severity**: High
- **Finding**: L9 says "our `allExcept` cache policy already forwards + cache-keys the param". This is a critical load-bearing assumption. If the actual policy is `CachingOptimized` or `CachingDisabled` or `allExcept` *excluding* the param, this breaks silently. The spec does not verify current policy config.
- **Suggestion**: Add explicit verification task: `terraform state show aws_cloudfront_cache_policy` confirming the param is in `parameters_in_cache_key_and_forwarded_to_origin.query_strings`. Add a note in §4 risk register.

### 4.5 `webp` crate maintenance / security

- **Category**: Risk
- **Severity**: Medium
- **Finding**: Depending on a C library (`libwebp`) introduces CVE exposure (libwebp had a critical CVE in 2023 — CVE-2023-4863). The spec doesn't address security review of a new native dependency or automated vulnerability scanning.
- **Suggestion**: Add to §4: pin `webp` to a version bundling libwebp ≥ 1.3.2; add `cargo audit` to CI.

### 4.6 Restore-after-sweep race is not prevented (repeated from 1.3)

- **Category**: Risk
- **Severity**: High
- **Finding**: Reiterated — no conditional update was designed for the race between `set_trash(false)` and `purge_item`.
- **Suggestion**: See 1.3.

### 4.7 `content_type` normalization at intent time is too late for existing intents

- **Category**: Risk
- **Severity**: Medium
- **Finding**: If an intent was created before deploy with `content_type: "text/html"` (stored as-is), after deploy its PUT will still succeed with `text/html` because the presigned URL was already issued. Table wipe (Assumption 1) handles this — but this is a second dependency on the wipe assumption that isn't called out.
- **Suggestion**: Add to §7 Assumption 1: the wipe also destroys any stale intents holding unvalidated MIME.

---

## 5. IMPLEMENTABILITY

### 5.1 Tasks are not grouped into standard phases

- **Category**: Implementability
- **Severity**: Low
- **Finding**: The tasks file's own phases are non-standard ("Setup / Thumbnail lifecycle / Trash sweeper / Security wire / Metadata / Infra / Housekeeping"). The rubric requires "Setup / Foundational / User Stories / Polish". The spirit is preserved but there is **no Foundational phase** nor **User Story phases with `[USn]` labels**. Tasks are labeled `[—]` throughout for user-story slot — no user story IDs are used at all.
- **Suggestion**: Either explicitly map phases to the rubric (label phases 1–7 with the required categories), or add `[USn]` tags even if there are no formal user stories (each functional area = a user story). Currently every task is `[—]` which is meaningless.

### 5.2 Tasks missing `[USn]` labels entirely

- **Category**: Implementability
- **Severity**: Medium
- **Finding**: Every task is `[—]` in the `[USn]` slot. There is no user-story traceability. Requirement traceability exists (REQ-*/AC-*) but the rubric's "Tasks missing [P] parallel markers and [US1] user story labels" is violated for the user-story label half.
- **Suggestion**: Label tasks `[US1]` (thumbnails), `[US2]` (trash), `[US3]` (security/wire), `[US4]` (metadata), `[US5]` (infra). Cross-cutting tasks (T003, T007) get tagged as `[US1,US2]` or handled as `Foundational`.

### 5.3 Tasks missing VERIFY / FILES / EDGE CASES fields

- **Category**: Implementability
- **Severity**: High
- **Finding**: Tasks have WHAT / HOW / FILES / RED / GREEN / REFACTOR, but **no `VERIFY`** field (the rubric's required field — distinct from GREEN which is *how* you test; VERIFY is the explicit command you run) and **no `EDGE CASES`** field. The GREEN field often serves as pseudo-VERIFY, but edge cases (empty input, boundary, etc.) are not enumerated per task. For T006 (gates) AC-04/05/09 are asserted but boundaries like `width=512,height=512` vs `width=513,height=512` vs `width=512,height=513` are not enumerated.
- **Suggestion**: Add explicit `VERIFY:` (command) and `EDGE CASES:` list to each task. For T006, enumerate: `w=h=512` → skip; `w=513,h=512` → generate; `w=512,h=513` → generate (one edge > 512); `w=h=0` → skip; `media_metadata` missing → generate.

### 5.4 No checkpoints after each user-story phase

- **Category**: Implementability
- **Severity**: Medium
- **Finding**: The rubric requires "Tasks missing checkpoint descriptions after each user story phase". The tasks file has no