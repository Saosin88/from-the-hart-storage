# Adversarial Review — Storage v2 Spec

## 1. MISSING REQUIREMENTS

**Finding 1.1 — No per-endpoint acceptance criteria in Given/When/Then format**
- **Category**: Missing Requirement / Implementability
- **Severity**: High
- **Finding**: Requirements §5 user stories have prose "Test:" blurbs (e.g. US1 "*Test: POST upload intent → PUT bytes → file appears… within the SLO*"). There is no binary Given/When/Then AC anywhere, and §7 "Functional Requirements" are abbreviated prose ("REQ-Browse: …"). Design §5 gives response shapes but no scenarios. An agent cannot derive a test oracle for edge cases (partial failure, wrong owner, duplicate name, oversize, expired presign).
- **Suggestion**: Add an AC section per endpoint using `AC-###` identifiers and Given/When/Then. E.g. `AC-### (REQ-Upload): Given a valid parent owned by caller and size ≤ limit, When POST /storage/uploads, Then 200 with N presigned URLs whose keys are {owner}/{item_id}`. Bind each task's RED step to these IDs.

**Finding 1.2 — No acceptance criteria for the SLO / "within SLO" / "shortly after"**
- **Category**: Missing Requirement
- **Severity**: High
- **Finding**: US1 says "within the SLO" but the only SLO is NFR-2's "single-digit-ms query" (query time, not upload-to-visible). US8 says "appears shortly after upload." These are unbounded relative terms.
- **Suggestion**: Define measurable SLOs in §8: e.g. "upload-to-visible in browse ≤ 5s p95 at 1 file/min" and "thumbnail_ready ≤ 30s p95 for images ≤ 10MB." Add AC IDs binding to them.

**Finding 1.3 — Multipart upload is in scope (§3.1.1) but has no REQ, AC, or task**
- **Category**: Missing Requirement
- **Severity**: High
- **Finding**: §3.1 lists "multipart/large-file," design §5.3 mentions it with a `multipart: true` flag ("P2"), but there is no numbered REQ, no AC, no task. SC-1 requires multipart lifecycle. NFR-5 (20k-photo import) implicitly assumes it. Task T020 only tests single PUT intent.
- **Suggestion**: Add REQ-Upload-Multipart, AC scenario, and a phase-3 task covering create/complete/abort multipart intent + SQS handling + part-count/size-limit checks. Or explicitly move multipart out of §3.1 into §3.2 and drop it from SC-1.

**Finding 1.4 — No Assumptions for SQS delivery semantics / ordering / duplicates**
- **Category**: Missing Requirement / Unstated Assumption
- **Severity**: Medium
- **Finding**: Design §4.4 asserts "worker is idempotent via an ITEM-existence check (also handles SQS at-least-once duplicate events)," but nothing states at-least-once ordering, FIFO vs standard queue, visibility timeout, or max receive count (DLQ policy) as an explicit requirement.
- **Suggestion**: Add to §5 Assumptions or NFRs: "Standard (non-FIFO) SQS queues; at-least-once delivery; visibility timeout ≥ worker worst case; DLQ on maxReceiveCount=5." This is what makes idempotency required vs. nice-to-have.

**Finding 1.5 — No NFR for concurrent uploads / duplicate item_id collisions**
- **Category**: Missing Requirement
- **Severity**: Medium
- **Finding**: `item_id` is UUIDv4 (collision improbable), but there is no requirement stating that two concurrent `POST /storage/uploads` with the same (parent, name) must serialize or reject (name uniqueness is asserted in design §5.3 but not enforced transactionally). NFR-1 forbids transactions on the hot path, so the uniqueness check is TOCTOU-racy.
- **Suggestion**: Add an AC: "Given two concurrent intents for the same (parent, name), exactly one succeeds at SQS-index time; the loser is rejected to DLQ with a DuplicateName reason." Document the enforcement point (worker, with conditional PutItem on a unique composite key, or accept-last-wins — pick one).

**Finding 1.6 — Search (US11, T032) is not a requirement, it's a documentation note**
- **Category**: Missing Requirement
- **Severity**: Medium
- **Finding**: §3.1.13 "Search — by filename (client-side)" and US11 are listed as in-scope requirements, but T032 simply says "document it" with no AC. What does "client-side" mean given pagination? A client can only search the current page.
- **Suggestion**: Either (a) demote search from §3.1 to §3.2 "Deferred to website spec," or (b) state the actual behavior (e.g. "search is over already-loaded pages; no API change") as a stated non-offer in requirements with an AC that "no server endpoint exists."

**Finding 1.7 — Key Entities incomplete vs. design**
- **Category**: Missing Requirement
- **Severity**: Low
- **Finding**: Requirements §9 lists ITEM, GRANT, INTENT, MediaMetadata. Design adds: breadcrumb, cursor, trash-index entries, thumbnail jobs (as messages), `GSI1PK…GSI4SK`. Design also introduces implicit entities like "reserved path segments." If the spec is the authoritative source, the entity list should at least mention breadcrumb and cursor semantics.
- **Suggestion**: Either promote detail to requirements §9, or explicitly state "additional derived/view entities are defined in design §4."

**Finding 1.8 — No success criterion for the error envelope contract**
- **Category**: Missing Requirement
- **Severity**: Medium
- **Finding**: Design §5.12 defines a specific error envelope and status mapping. There is no SC or AC asserting all endpoints return it with the required fields.
- **Suggestion**: Add `AC-### (all endpoints): Given any 4xx/5xx, Then body matches {error:{code,message,details,requestId}} and code ∈ enumerated set.` Add SC.

**Finding 1.9 — No NFR for observability beyond logs + queue depth**
- **Category**: Missing Requirement
- **Severity**: Medium
- **Finding**: NFR-8 and design §7 mention structured logs, GSI latency, SQS batch latency, queue depth, and DLQ alarms. Missing: request tracing (correlation ID across gateway → worker → SQS), per-endpoint latency p50/p95/p99 metrics, error rate, and worker processing duration.
- **Suggestion**: Add NFR-Observability with: trace-id propagation header, per-endpoint RED metrics (rate/errors/duration), per-queue consumer age alarm, thumbnail-generation failure rate metric.

**Finding 1.10 — No NFR / REQ for `ObjectRemoved` semantics on rename**
- **Category**: Missing Requirement
- **Severity**: Medium
- **Finding**: Design §1 flow 5 and §5.5 say rename/move does zero S3 ops. But S3 keys are `{owner}/{item_id}`, and moving a file to a different owner isn't possible (post-D8). Fine. However — what happens when the *owner* of a folder is a *different* uploader (uploader-owns)? A colleague uploading into my folder produces an S3 key of `{colleague}/{item_id}`. When *I* delete that file via shared folder (deferred), does S3 delete use MY creds? REQ-Auth/REQ-Delete don't address cross-owner deletion.
- **Suggestion**: Add an explicit requirement: "Delete of a file whose owner_id ≠ caller must be authorized by grant and must use S3 delete against key `{item.owner_id}/{item_id}` (never `{caller}/{item_id}`)." Similarly for hard delete in T024.

**Finding 1.11 — No requirement to handle partially-completed bulk operations idempotently**
- **Category**: Missing Requirement
- **Severity**: Medium
- **Finding**: Design §5.10 mentions "partial-failure report" but no AC or requirement governs retry semantics. If a bulk of 100 fails at item 60, does retry of the same request reprocess items 1–59 (idempotent) or 61–100?
- **Suggestion**: Add AC: "Given bulk retry, items already in target state are no-ops; response includes per-item {item_id, status, error?}."

---

## 2. UNSTATED ASSUMPTIONS

**Finding 2.1 — "Three-check fail-closed gate" is undefined in requirements**
- **Category**: Unstated Assumption
- **Severity**: High
- **Finding**: REQ-Auth says "Preserve the three-check fail-closed gate (entitlement → owner role → owner_id match)." Preserve implies existing code, but the requirement spec does not define each check, its ordering rationale, what the failure responses are, or how parse-only JWT claim extraction is trusted. Assumption #4 states the gateway verifies JWT — but this is a *network-trust* assumption not stated as a security property the service enforces.
- **Suggestion**: Add explicit REQ-Auth-1/2/3 with AC: (1) missing entitlement claim → 403 `ENTITLEMENT_MISSING`; (2) role mismatch → 403; (3) owner_id ≠ claim subject → 404. State null-safety: malformed JWT after gateway verification is impossible, but a defensive 401 on parse failure must still be specified.

**Finding 2.2 — Trust boundary assumption: gateway verifies JWT, service "parses only"**
- **Category**: Unstated Assumption
- **Severity**: High
- **Finding**: Assumption #4 says the gateway verifies signatures; the service decodes parse-only. The service is a Lambda reachable on its function URL unless restricted. Nothing states the Lambda is not directly internet-reachable or must re-verify. If a misconfigured route exposes the Lambda, parse-only is a full auth bypass.
- **Suggestion**: State explicitly: "The HTTP Worker Lambda is only reachable via the gateway (IpAllowList / OAC / VPC) OR the service must verify signature when direct invocation is possible." Whichever is true, document it and add a test.

**Finding 2.3 — CloudFront key group assumption**
- **Category**: Unstated Assumption
- **Severity**: Medium
- **Finding**: Assumption #5: "CloudFront continues to serve private content via the existing trusted key group." This is not in requirements §2 Locked Decisions; it is in Assumptions. The design §2 lists `rsa`, `sha1`, `base64` as "existing" — but a CloudFront key-group change (rotation, key pair replaced) is an operational risk not addressed.
- **Suggestion**: Promote to Locked Decision or add a REQ for key rotation (dual key acceptance window) or explicitly mark "out of scope, existing process."

**Finding 2.4 — Assumption of "single user" contradicts §6 sharing-ready needs**
- **Category**: Unstated Assumption
- **Severity**: High
- **Finding**: §4 Assumption 2 says "The website is the only consumer; it adapts to the new API shape." §1 Summary says features will be delivered "on the sharing-ready schema" and grant schema is "designed and locked now." But no requirement states that cross-owner *reads* (recipient browsing) are impossible in this release — yet §6 says recipients can't browse until endpoints land. What happens when the schema supports cross-owner but the API doesn't expose it? The children GSI is owner-agnostic (per D8) — so a folder *I* own but collaborated into still returns items uploaded by others. How is authorization on those reads enforced today (before grant checks exist)?
- **Suggestion**: Make explicit: "All current endpoints reject caller if `item.owner_id != caller`, including children/items from owner-agnostic GSIs. Authorization filtering over owner-agnostic GSI results is done in the handler via per-item owner check." Add AC for mixed-owner folder read denial.

**Finding 2.5 — UUID S3 key "spread" assumption without load evidence**
- **Category**: Unstated Assumption
- **Severity**: Medium
- **Finding**: NFR-7 says "random UUID S3 keys" spread across partitions. UUIDv4 in an S3 *key prefix* also means: (a) CloudFront OAC can serve any key path — fine, (b) S3 lifecycle prefix-based rules no longer align with logical ownership patterns, (c) if you ever want per-owner S3 analytics/lifecycle, `{owner}/{item_id}` is order-of-magnitude better for operations than random-UUID prefix. The current key is `{owner}/{item_id}` which is *not* random-prefix — the requirement is internally inconsistent (NFR-7 vs D3).
- **Suggestion**: Clarify: the *item_id* portion is random, but keys are grouped by `{owner}` — this is prefix-hot for a single user, which is fine for single-user scale (20k). If bucket-level lifecycle/replication is used, note that per-owner prefixes are intentional. Remove or clarify "random UUID S3 keys."

**Finding 2.6 — "TTL is a parameter (longer for owner, shorter for shared)" — no values**
- **Category**: Unstated Assumption
- **Severity**: Medium
- **Finding**: ADR-5 says TTL is parameterized, design §6 mentions "owner longer, shared shorter" — but no numbers. Requirements don't state a max. Something must compute the default; an agent will invent one.
- **Suggestion**: Pick concrete defaults (e.g. owner 6h, shared 15m) and state them in requirements; or say "both defaults & upper bounds configured in `config.rs`, enumerated in README."

**Finding 2.7 — Media GSI assumes "created_date" ordering = user-facing order**
- **Category**: Unstated Assumption
- **Severity**: Medium
- **Finding**: Timeline sorts by `created_date` (server-observed ms). Real photo libs sort by EXIF captured-date (before upload), especially on import (SC-3: 20k photos in minutes). Photos imported today will sort by import date, not capture date. No requirement states which.
- **Suggestion**: State which date the timeline uses and how it's derived (EXIF DateTimeOriginal vs upload time); add AC and a stabilization rule (e.g. fall back to created_date when EXIF missing).

**Finding 2.8 — Upload intent TTL of 24h vs presigned URL expiry**
- **Category**: Unstated Assumption
- **Severity**: Medium
- **Finding**: Design §4.4 says INTENT TTL 24h. Design §5.3 returns presign URL with `expires_at` but no duration stated. If presigned URL is valid for 1h and client uploads at 23h, the intent is deleted at 24h, and if the ObjectCreated event lands at 24h+1s, the worker (T018) receives a missing intent → DLQ, but the file is in S3 orphaned.
- **Suggestion**: State a presign TTL and its relationship to intent TTL (presign must expire well before intent TTL). Add worker behavior: missing intent + object exists → orphan cleanup job or best-effort ITEM reconstruction.

**Finding 2.9 — "Documents" — which formats?**
- **Category**: Unstated Assumption
- **Severity**: Medium
- **Finding**: US7 says "page count for documents." Design §2 lists `lopdf` (PDF only). Requirements do not scope "document" to PDF. `MediaType::Document` is enumerated, but detection rules and supported formats (PDF only? docx? txt? — those have no meaningful "metadata") are undefined.
- **Suggestion**: State explicitly: "Document media type = MIME `application/pdf`; other document MIME types map to `Unknown` in this release." Add AC-### for the fallback.

**Finding 2.10 — "Name unique within parent" enforcement unspecified**
- **Category**: Unstated Assumption
- **Severity**: Medium
- **Finding**: Design §4.2 comment "name: string (unique within parent)" and §5.3 validation "name unique within parent" — but DynamoDB single-table without a uniqueness constraint + no transaction means no enforcement. Design §5.5 `PATCH` doesn't mention collision.
- **Suggestion**: Either (a) state case-insensitive uniqueness is NOT enforced (a la S3/Drive folders), and remove the claim; or (b) add a conditional write on a sentinel item `NAME#{parent}#{name}` (with cost noted in NFR-1) and add AC.

**Finding 2.11 — No assumption about presign compatibility with Block Public Access**
- **Category**: Unstated Assumption
- **Severity**: Low
- **Finding**: Design §5.3 "Upload transport (verified)" asserts BPA blocks anonymous access and presigned PUT works. This is a design note, not a requirement/assumption. If the reviewer changes any bucket policy, the assertion silently breaks.
- **Suggestion**: Move this to Assumptions in requirements with a specific claim + link/pointer to test task.

---

## 3. DESIGN GAPS

**Finding 3.1 — Deleting a non-empty folder: reject vs cascade is not decided**
- **Category**: Design Gap
- **Severity**: High
- **Finding**: US3 says "deleting a non-empty folder is rejected (or cascades — see design)." Design §5.6 locks "reject non-empty (409)." So US3 is now stale/ambiguous but not corrected. Also: what is the state of a folder whose files were all trashed? Is it empty for delete purposes? (GSI1 count includes trashed? Design §4.6 says "GSI1 SK encoding" — trashed rows have GSI1* removed, so count = non-trashed children. Implicit — must be stated.)
- **Suggestion**: Update US3 to state the exact semantic: "reject delete if GSI1 count of non-trashed children > 0; trashed children do not block." Add AC.

**Finding 3.2 — Recursive / cascading delete for folders not specified at all**
- **Category**: Design Gap
- **Severity**: High
- **Finding**: Hard delete of a folder only touches the folder item (rejected non-empty). There is no way to delete a folder with children in one call. Bulk delete of N folders with children → same problem. Trash of a folder: does it cascade to children or leave children with a `parent_id` pointing at a trashed folder (stale children)?
- **Suggestion**: Add REQ and AC: "Trash of a folder must cascade to descendants" (recursive walk on children GSI) OR "Trash of a folder requires empty" (simpler). Similarly, hard delete. Pick one; add a task.

**Finding 3.3 — Folder move cycle prevention unspecified**
- **Category**: Design Gap
- **Severity**: High
- **Finding**: Task T026 EDGE CASES lists "move folder onto itself." Missing: moving folder A into its grandchild B creates an orphan cycle — browsing from root can still find descendants but breadcrumb walk never terminates, and the timeline/children GSI is fine but logical hierarchy is corrupt. No requirement states cycle prevention or the depth-limit.
- **Suggestion**: Add REQ: "Move of folder X into Y must reject if Y is X or a descendant of X (ancestor walk up to depth 1000 or until ROOT)." Add AC and a task edge-case test.

**Finding 3.4 — Selection of two DynamoDB writes for rename/move is not O(1) as claimed**
- **Category**: Design Gap
- **Severity**: High
- **Finding**: ADR-2 and NFR-3 assert rename/move = one write. But design §5.5 says "moving to a new parent rewrites the item to relocate its GSI1 partition" — that's one base-table `UpdateItem` that *also* updates GSI1 projection. In DDB, changing the GSI key attributes requires a base write; DynamoDB handles the GSI write as part of the base write. So one UpdateItem is accurate — BUT for property "no S3 ops," this holds. For folders, moving a folder with 10k children does not touch the children (adjacency) — also fine. That part is consistent. However: T026 RED/GREEN mentions "moving to a new parent rewrites the item to relocate GSI1 partition" as though it's extra work. Actually there's a subtlety: the SK *within* GSI1 (the partition key is `PARENT#{parent_id}`) changes when `parent_id` changes. So this is fine. But ADR-2's phrasing "O(1) reparent" is honest. What IS missing: **GSI4 (trash) and GSI2 (media) don't move** with parent change — a media file's timeline entry doesn't change on rename/move. Correct. What's actually missing is: does the GSI1 SK change when you rename a file within the same parent (name is part of GSI1 SK)? Yes — so a rename also re-writes GSI1. So the SC-2 claim ("one DynamoDB write") holds, but the design should explicitly note that all three attributes that feed GSI keys (parent_id, name for folders, created_date for files inverted) require base-item writes on change. Not a bug, but a *design clarity* gap.
- **Suggestion**: Add a design note in ADR-2: "A rename rewrites both base item and GSI1 entry within one UpdateItem; no additional writes." Add AC verifying that a renamed file re-sorts in browse.

**Finding 3.5 — `owner_id` in URLs vs `owner_id` in ITEM — mismatch problem**
- **Category**: Design Gap
- **Severity**: High
- **Finding**: REQ-Auth / §5 says "`owner_id` is always the acting Identity ID"; routes are `GET /storage/{owner_id}/{folder_id}/`. But D8 (uploader-owns) says `owner_id` on an ITEM is the *uploader*, not the folder owner. So when I browse my folder that a colleague uploaded into, the colleague's files have `owner_id = colleague`. Do the browse response items carry the *file owner* or the *path owner*? Design §4.2 says `owner_id` in GSI projections is "for authorization." Design DTO in §5.1 for list items doesn't include `owner_id`. Detail §5.2 includes `owner_id`. Response shape is inconsistent, and the *URL* `owner_id` is the folder owner — but the *item owner* may differ. Any test that asserts owner in a mixed-owner case will need explicit rules.
- **Suggestion**: Explicitly state in §5.1 response shape: `owner_id` is included on every item (the uploader), and the URL `owner_id` denotes the *namespace being browsed* (folder owner). Add AC covering mixed-owner folder browse. Consider adding `uploaded_by` to disambiguate from URL.

**Finding 3.6 — Signed URL scope mismatch under uploader-owns**
- **Category**: Design Gap
- **Severity**: High
- **Finding**: `sign_resource(owner_id, item_id)` -> `/{owner}/{item_id}`. If I'm browsing my folder and a colleague's file appears (owner_id=colleague), the signed URL must be signed for `/{colleague}/{item_id}`, not `/{me}/{item_id}`. The current `sign_resource` signature doesn't fail if you pass the wrong owner — it just creates a URL signed for the wrong key. Task T015 tests "scoped URL" but no AC ties the *item's owner* to the *URL path*.
- **Suggestion**: Add AC: "Browse response's file_url for item with `owner_id=X` resolves to `/X/{item_id}`. Sign call site MUST pass item.owner_id, not the request path owner." Add a unit test in T015 and T021 that a mixed-owner file gets a colleague-owner-signed URL.

**Finding 3.7 — Ordering of `media-index` and duplicate timestamps**
- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: Media GSI SK is `{created_date:013}#{item_id}`. If two files share a created_date (ms), tie-break is by item_id — non-deterministic vs the desired order (name?). Cursor pagination over GSI with equal SK values must include item_id in cursor to disambiguate. Design §5.9 doesn't state cursor fields.
- **Suggestion**: Add AC: "Cursor = base64({created_date},{item_id}); two items with equal created_date paginate deterministically." Similar for children GSI.

**Finding 3.8 — Breadcrumb walk vs authorization**
- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: ADR-3 says breadcrumbs are GetItem-per-level (~3–5). If any ancestor was trashed after the child was indexed (or is from a different owner in a shared scenario), the walk returns inconsistent data. Design §5.1 shows breadcrumb but doesn't define behavior when a parent is missing/trashed.
- **Suggestion**: Add AC: "Given a parent chain broken by a trashed/missing ancestor, breadcrumb returns reachable ancestors up to the break and marks `missing_from_parent: true` — or returns 404 for the request." Pick one.

**Finding 3.9 — `media_type` filter at index level: how?**
- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: REQ-Browse says "media_type filter at index level — folders excluded." GSI1 (children-index) SK is `{type_rank}#{sort}#{item_id}`. Filtering by `media_type` requires either a FilterExpression (defeats the point) or a composite GSI1 SK that includes media type. Design §4.5 doesn't state that `media_type` is in GSI1 SK, so filtering by media type on browse is a scan+filter — violating the requirement. Also directly contradicts §3.1.5 "index-level (no scan-filter)."
- **Suggestion**: Either change GSI1 SK to `{type_rank}#{media_type}#{sort}#{item_id}` (breaks sort-by-date across all types — which is exactly the default), or accept filter-expression cost as bounded (state it), or introduce GSI5 (media_type within parent). Pick and design it.

**Finding 3.10 — "Sort by name/size/type (client-side over a bounded folder)"**
- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: §3.1.6 says client-sort for name/size/type. §5.1 says `sort` param includes date (server) and "name/size/type: client-side over the bounded page." But then a client that wants "name A-Z" for a 10k-item folder can't — pages are 50 items each with no name order. This is a usability trap that is silently accepted. Also there's no bound on "bounded folder" (what's bounded?)
- **Suggestion**: Either (a) state the constraint "name/size/type sort is per-page only" loudly and add an AC that browse with `sort=name` returns items unsorted server-side (explicit handoff), or (b) add server-side sortable variants per sort dimension.

**Finding 3.11 — Trash GSI (`TRASH#{owner_id}`) and uploader-owns**
- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: When I trash a file owned by my colleague (from my shared folder), whose trash index does it go in? Trash GSI key = `TRASH#{owner_id}`. If `owner_id = uploader (colleague)`, it goes in colleague's trash — but it's *my* folder. Nasty tri-state: not visible to me in trash (I query my own), visible to colleague who never knew it existed. Or if we use "folder owner" for trash routing, then it appears in my trash but restore-to-what-parent must be recorded.
- **Suggestion**: Explicitly define trash under uploader-owns semantics; state which `owner_id` is used in `TRASH#{owner_id}`. This is deferred-adjacent (post-sharing), but trashing a collaborator's upload is a current-scope operation if folders can already contain others' files — which §6 says they can. Add AC.

**Finding 3.12 — `INTENT` write is one per file but NFR-1 says "one PutItem per upload"**
- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: NFR-1: "Upload of one file = one PutItem (or one BatchWriteItem chunk) — no per-upload ViewLink/folder-marker amplification." Actual flow: (a) `POST /storage/uploads` writes INTENT (PutItem), (b) worker writes ITEM, (c) worker `delete_intent`, (d) worker maybe enqueues thumbnail. That's *at least 2 writes per file*. NFR-1's wording is misleading ("one `PutItem`") — it means "no amplification", and the intent+item is *two* writes. SC-4 says "exactly one ITEM (+ its GSI projections), no amplification" — that's clearer, but SC-4 and NFR-1 don't agree on count.
- **Suggestion**: Change NFR-1 to "per-upload writes are O(1) (intent write + item write + intent delete); no N per-file writes." Add SC-4 note: "Togther: ~3 writes per file (intent, item, intent-delete)."

**Finding 3.13 — Error-status not fully specified for some paths**
- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: Design §5.12 status mapping: 404 "owner mismatch or missing item" — mapping two very different causes. 409 for non-empty folder only. What status for: presigned URL expired (client retry), intent missing (worker → DLQ, no HTTP), S3 5xx on delete, DDB throttling? The mapping leaves implementers to invent.
- **Suggestion**: Enumerate: DDB `ProvisionedThroughputExceeded` → 503, S3 timeout → 502/503, presign misconfig → 503. Add AC-### for each.

**Finding 3.14 — No design for object-loss recovery / reconciliation**
- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: ITEM rows can exist while S3 objects are missing (delete race: S3 delete succeeds, DDB delete fails; or mis-indexed intent). No reconciliation job / next-action stated. NFR-8 says "idempotent" but that only handles the happy path double-delivery; not divergence.
- **Suggestion**: Add design: "If S3 GetObject in worker fails with 404 on an ObjectCreated event, no ITEM is written; log + metric." Similarly for delete. Point at a future reconciliation script.

**Finding 3.15 — Thumbnail generation triggers and limits undefined**
- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: T031 EDGE CASES says corrupt image → no thumb. Missing: thumbnail max source file size (a 500MB image would OOM the worker), time limit, retry policy, and whether thumbnails are regenerated if `image` crate bumps. Also the derived key `{owner}/{item_id}_thumb` collides with any file whose item_id ends with "_thumb" (not currently possible since item_id is UUID, but stated as "derived key" not "reserved").
- **Suggestion**: Add NFR: "thumbnail generation bounded to files ≤ 50MB and 20s wall clock; failure → no retry beyond SQS maxReceiveCount; ungenerated thumbs cause detail/browse to omit thumbnail_url." Also: state that `_thumb` suffix is reserved and impossible for base keys by UUID shape.

**Finding 3.16 — No defined behavior for trashing / deleting a folder implicitly referenced by INTENT**
- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: Client posts intent for `parent_id=P`, then P is deleted/trashed before upload completes. Worker receives ObjectCreated, reads intent, tries to write ITEM with parent_id=P. Does it fail? Orphan?
- **Suggestion**: Add AC: "Intent whose parent no longer exists at index time → DLQ with `PARENT_MISSING`." Also, whether `POST /storage/uploads` re-checks at intent time (yes) — the check is TOCTOU-racy; state the winner.

---

## 4. RISK AREAS

**Finding 4.1 — Owner-agnostic children GSI is a security surface**
- **Category**: Risk
- **Severity**: High
- **Finding**: D8 forces GSI1 to be `PARENT#{parent_id}` (no owner in key). Handlers must filter by owner (uploader-owns means some rows have a different owner). This is a *filter* on results, not a query condition — every browse/query needs an explicit post-filter, and forgetting it is a data leak. Compounded because §6 says grant routing comes later, so today "filter by item.owner == caller" is the entire authz for the children index.
- **Suggestion**: Add an explicit system invariant + test: "Repository `query_children` returns rows regardless of owner; handler MUST filter to `item.owner_id == caller OR request is authorized by grant`." Add a lint/test that greps for uses of `query_children` that don't filter. Or: change GSI1 to include owner in PK (`PARENT#{parent}#OWNER#{owner}`) — loses D8 cross-owner visibility, but recovers authz default-deny. Tradeoff must be explicit.

**Finding 4.2 — Scale-out escape hatch contradicts locked decision**
- **Category**: Risk
- **Severity**: Medium
- **Finding**: ADR-5 says "edge-signing is the documented scale-out." ADR-8 says "materialization via DynamoDB Streams is the documented escape hatch." These are *design-time* escape hatches, not *implementation* today. Fine — but neither is scoped, costed, or as an explicit NFR "we will not exceed X signing rate / Y k-way-merge fanout without triggering escape hatch." If k-way-merge with N=3 family is fine, but the system allows sharing-with-lots (deferred but eventual), the design silently fails at N=10.
- **Suggestion**: Add: "k-way merge is bounded to N≤3 (family); beyond that, materialization milestone required." Add alarm on "merge query count per timeline page" metric.

**Finding 4.3 — Streams consumer for TTL expiry "free index cleanup" is unstated**
- **Category**: Risk
- **Severity**: Medium
- **Finding**: Design §4.6 claims "TTL expiry removes item from base table **and all GSIs**." True for DDB TTL, but TTL expiry is *not* real-time (can be hours/days). If a soft-deleted file's TTL fires after the folder is hard-deleted (folder was empty in GSI1 because the child was trashed), the folder delete succeeds and then the child is orphaned. No statement handles this.
- **Suggestion**: Add: "TTL cascade is best-effort; orphaned ITEMs detected by periodic scan job." Or: TTL purge happens via a scheduled Lambda, not TTL attribute.

**Finding 4.4 — Terraform owned across two repos (from-the-hart-infrastructure), no version pin**
- **Category**: Risk
- **Severity**: Medium
- **Finding**: T004 modifies `../from-the-hart-infrastructure/terraform/aws/iam.tf`. Cross-repo PR dependency; also, IAM role tightening from `s3:*` on `*` will break other consumers not enumerated in §4. Only storage Lambda is mentioned. Where's the current "shared Lambda role" — other services (metadata, docs)? Rolling back least-privilege requires knowing all consumers.
- **Suggestion**: Add to §4 cleanup: "Inventory all consumers of the shared Lambda role (grep for role ARN). Update all before applying least-privilege. Add a cross-account/role change checklist to T004."

**Finding 4.5 — CSRF / cookie removal — "shared URLs are bearer tokens → short TTL"**
- **Category**: Risk
- **Severity**: Medium