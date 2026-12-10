# Storage v2 — Tasks

> **Superseded in part by [`specs/storage-hardening/`](../storage-hardening/requirements.md):** thumbnails are WebP with a persisted `thumbnail_state` (not `thumbnail_ready`/JPEG), ITEMs no longer carry a `ttl` (an hourly sweeper purges trashed bytes), S3 versioning is suspended with lifecycle rules, and uploads enforce a MIME allowlist. Anything below describing those areas is the state as of this spec, kept for the reasoning.

> **Status:** ✅ Implemented — see "Implementation Notes & Spec Drift" at the end.
> Traceability: each task references `US#`/`REQ-*`/`NFR-*`/`SC-*` from `requirements.md` and section numbers from `design.md`. RED steps encode the matching `AC-###` from requirements §14. Every code task is RED/GREEN/REFACTOR.

## Implementation Strategy

- **MVP first:** Setup + Foundational + US1 (Upload) + US4 (Browse) + US5 (Detail) + US6 (Timeline) + US2 (Delete) + US3 (Folder CRUD) → stop and validate the single-user core.
- **Then:** metadata extraction (US7), rename/move + folder summary + bulk (US10/12/9), thumbnails (US8), search (US11).
- **Parallel opportunities:** Setup tasks are independent; Foundational model/repo/mock/config/signer tasks touch different files; US stories that don't share files can run in parallel after Foundational.
- **Deferred (not in this spec):** grant CRUD endpoints + recipient UX (schema/GSIs created now), multipart upload (> 5 GB), recursive folder delete, video metadata + poster frames (follow-up milestone, ffmpeg), albums, ML features.

## Phase 1: Setup

All tasks `[P]` — independent, no code dependencies.

- [x] T001 [P] [—] Relocate + archive superseded specs/docs
  WHAT: Move this spec into the repo and archive the old design (SC-6, requirements §4).
  HOW: Copy `specs/storage-v2/` → `from-the-hart-storage/specs/storage-v2/`; archive `phase-1-single-user-storage/`, `phase_2_draft.md`, and `Docs/` via `~/Projects/From The Hart/scripts/archive-spec.sh from-the-hart-storage <name>` (never delete).
  FILES: `from-the-hart-storage/specs/storage-v2/*`, `specs/archive/*`
  RED: `ls` shows the spec only at the project root and old files unarchived.
  GREEN: `ls from-the-hart-storage/specs/` shows `storage-v2/` + old files under `specs/archive/`; project-root copy removed.
  REFACTOR: N/A.

- [x] T002 [P] [—] Add new dependencies (C-3, design §2)
  WHAT: Add `uuid`, `lofty`, `lopdf`, `image` with documented rationale.
  HOW: `Cargo.toml` deps; video (`ffmpeg`) is out of scope (follow-up milestone) — do not add it now.
  FILES: `Cargo.toml`
  RED: `cargo build` fails to resolve the new crate names until added (verify by attempting `cargo add` dry-run).
  GREEN: `cargo build` resolves and compiles the four crates.
  REFACTOR: `cargo clippy --all-targets --all-features -- -D warnings`; confirm no unused dep.

- [x] T003 [P] [—] DynamoDB Terraform: 4 GSIs (SC-4, design §4.5)
  WHAT: Replace `view-link-index` with `children-index`, `media-index`, `shared-with-me-index`, `trash-index`.
  HOW: `terraform/modules/dynamodb/main.tf` — attributes `GSI1PK/SK`…`GSI4PK/SK`, sparse where noted (media/trash/grants), INCLUDE projections per design §4.5.
  FILES: `terraform/modules/dynamodb/main.tf`
  RED: `terraform plan` shows destruction of `view-link-index` + creation of the 4 new GSIs.
  GREEN: `terraform apply`; table has exactly the 4 GSIs.
  REFACTOR: N/A (infra).

- [x] T004 [P] [—] IAM least-privilege + S3 CORS + SQS DLQ monitoring (SC-6, design §5.3/§7)
  WHAT: Tighten the shared Lambda role, allow browser presigned uploads, and make the S3-events DLQ observable.
  HOW: In `from-the-hart-infrastructure/terraform/aws/iam.tf`, replace `s3:*` on `*` with `s3:GetObject`/`s3:PutObject`/`s3:DeleteObject` scoped to the storage bucket ARN (TODO #11) — **first inventory all consumers of the shared `FromTheHartLambdaRole` (grep the role ARN) and update them before tightening**. Add `aws_s3_bucket_cors_configuration` allowing `PUT`/`GET` from the website origin. Add a CloudWatch alarm on the s3-events DLQ `ApproximateNumberOfMessagesVisible > 0` (poison messages must surface, not silently expire).
  FILES: `../from-the-hart-infrastructure/terraform/aws/iam.tf`, `from-the-hart-storage/terraform/modules/s3_cloudfront_secure_storage/main.tf`, `from-the-hart-storage/terraform/modules/s3_notifications/main.tf`
  RED: `terraform plan` shows the IAM change + CORS + alarm resources.
  GREEN: `terraform apply`; presigned PUT works from the browser; alarm exists on the DLQ.
  REFACTOR: N/A (infra).

- [x] T005 [P] [—] Rewrite storage CONTEXT.md glossary (SC-6)
  WHAT: Replace ViewLink/ResourceId/`FOLDER#`/`viewer_id` terms with the new model.
  HOW: `ITEM`, `GRANT`, `INTENT`, `item_id`, `MediaType`, `MediaMetadata`, signed URLs, uploader-owns (design §4).
  FILES: `from-the-hart-storage/CONTEXT.md`
  RED/GREEN/REFACTOR: N/A (docs) — verify `grep -ri "viewlink\|resourceid\|FOLDER#" from-the-hart-storage/` returns no stale hits.

- [x] T006 [P] [—] Rewrite storage AGENTS.md + README.md (SC-6)
  WHAT: Update conventions (adjacency model, intent records, per-file signing, UUID S3 keys, GSIs) and endpoints.
  HOW: Per design §4–§5.
  FILES: `from-the-hart-storage/AGENTS.md`, `from-the-hart-storage/README.md`
  RED/GREEN/REFACTOR: N/A (docs).

- [x] T007 [P] [—] Update parent TODO/CONTEXT/AGENTS + write ADRs (SC-6)
  WHAT: Retire/supersede TODO #8/#9/#17; update storage references; add ADRs for D2/D3, D5, D6, D8.
  HOW: `../TODO.md`, `../CONTEXT.md`, `../AGENTS.md`, `../docs/adr/0006…0009`.
  FILES: `../TODO.md`, `../CONTEXT.md`, `../AGENTS.md`, `../docs/adr/*`
  RED/GREEN/REFACTOR: N/A (docs).

- [x] T008 [P] [—] Update Postman collection (C-4)
  WHAT: Reflect the new endpoints.
  HOW: design §5.1–§5.11.
  FILES: `from-the-hart-storage/Storage.postman_collection.json`
  RED/GREEN/REFACTOR: N/A — verify the collection imports cleanly and lists upload/browse/timeline/delete/trash/rename/signed-urls.

## Phase 2: Foundational

⚠️ **No user-story work until this phase is complete.** This replaces the ViewLink/path-key internals.

- [x] T009 [P] [—] Domain models: ITEM + MediaType/MediaMetadata (design §4.2, REQ entities)
  WHAT: `Item` (stable `item_id`, `kind`, `parent_id`, `name`, `owner_id`, `size_bytes`, `media_type`, `content_type`, `created_date`, `sort_date`, `media_metadata`, `thumbnail_ready`, `trash`, `ttl`); `MediaType` (Image/Video/Audio/Document/Unknown); `MediaMetadata` enum extended for audio/document variants (video variant deferred).
  HOW: `src/service/models/` — replace `file.rs`/`view_link.rs`; drop `ResourceId`.
  FILES: `src/service/models/item.rs`, `src/service/models/metadata.rs`
  RED: `cargo test --lib service::models::item::tests -- --nocapture` (compilation fails — old `File`/`ViewLink` removed).
  GREEN: implement + tests pass.
  REFACTOR: `cargo clippy --all-targets --all-features -- -D warnings && cargo fmt --check`.
  EDGE CASES: folder `size_bytes=0`; unknown media type; `thumbnail_ready` default false.

- [x] T010 [P] [—] Domain models: GRANT + INTENT (design §4.3/§4.4, §6 foundation)
  WHAT: `Grant` (owner, recipient, scope_type LIBRARY|FOLDER|FILE, scope_id, permission READ|READ_WRITE); `Intent` (item_id → owner_id/parent_id/name/content_type, 24h TTL, no status field).
  HOW: `src/service/models/grant.rs`, `intent.rs`.
  FILES: `src/service/models/grant.rs`, `src/service/models/intent.rs`
  RED: `cargo test --lib service::models::grant::tests -- --nocapture` (fails/compile error).
  GREEN: implement + pass.
  REFACTOR: clippy + fmt.
  EDGE CASES: LIBRARY scope_id null; INTENT TTL present; grant_id UUID.

- [x] T011 [—] Repository trait + DynamoDB impl (design §4.5/§4.6)
  WHAT: `DynamoDbRepositoryTrait` with `put_item`, `get_item`, `update_item`, `delete_item`, `query_children`, `query_media`, `query_trash`, `query_grants_received`, `query_grants_issued`, `count_children`, `put_intent`, `get_intent`, `delete_intent`.
  HOW: `src/repository.rs` + `src/repository/dynamodb.rs`; replace `put_file_and_view_links`/`find_view_links_by_folder`/`get_file`/`folder_exists`/`create_folder`.
  FILES: `src/repository.rs`, `src/repository/dynamodb.rs`
  RED: `cargo test --lib repository::dynamodb::tests -- --nocapture` (fails).
  GREEN: implement (BatchWriteItem for writes, `Select=COUNT` for count) + pass.
  REFACTOR: clippy + fmt; no TransactWriteItems on hot path (NFR-1).
  EDGE CASES: empty children page; cursor round-trip; missing item → None.

- [x] T012 [P] [—] Repository DDB mapping utils (design §4.2)
  WHAT: `item_to_dynamo_item`/`dynamo_item_to_item` incl. GSI1/2/4 key composition and inverted-timestamp GSI1 sort key.
  HOW: `src/repository/utils.rs`.
  FILES: `src/repository/utils.rs`
  RED: `cargo test --lib repository::utils::tests -- --nocapture` (fails).
  GREEN: implement round-trip + GSI key encoding tests + pass.
  REFACTOR: clippy + fmt.
  EDGE CASES: folder vs file `type_rank`; zero-padded inverted date; media_metadata null; trash GSI keys absent when not trashed.

- [x] T013 [P] [—] Mock repository (C-2, design §9)
  WHAT: `MockDynamoDbRepository` with `VecDeque` responses, strict default (panic on exhaustion).
  HOW: `src/repository/mock.rs`.
  FILES: `src/repository/mock.rs`
  RED: `cargo test --lib repository::mock -- --nocapture` (old mock methods gone → compile error).
  GREEN: implement + pass.
  REFACTOR: clippy + fmt.
  EDGE CASES: unconfigured call panics; configured responses pop in order.

- [x] T014 [P] [—] AppState + config (C-1, design §1)
  WHAT: `AppState` holds `Arc<dyn DynamoDbRepositoryTrait>` + (http) `CloudFrontSigner` + `cloudfront_domain` + S3 client for presign; config gains nothing new (SSM CloudFront key already present).
  HOW: `src/state.rs`, `src/config.rs`.
  FILES: `src/state.rs`, `src/config.rs`
  RED: `cargo build --features http` fails (handlers still reference removed fields).
  GREEN: build passes.
  REFACTOR: clippy + fmt.
  EDGE CASES: signer absent → 503 on sign (design §5.12).

- [x] T015 [P] [—] CloudFront signer: `sign_resource()` (ADR-5, design §5.11)
  WHAT: Replace `sign_owner_directory` with `sign_resource(owner_id, item_id, ttl)` returning `{url, expires_at}`; delete cookie-setting.
  HOW: `src/service/access.rs`.
  FILES: `src/service/access.rs`
  RED: `cargo test --lib service::access::tests -- --nocapture` (fails — old method removed).
  GREEN: implement `sign_resource` + tests (scoped URL, TTL, cloudfront-safe base64) + pass.
  REFACTOR: clippy + fmt.
  EDGE CASES: leading-slash handling; TTL parameterised (owner vs shared).

- [x] T016 [P] [—] S3 presign + delete (design §5.3/§5.6)
  WHAT: `presign_put(owner_id, item_id, ttl)` → presigned PUT URL; `delete_object(bucket, key)`.
  HOW: `src/repository/s3.rs` + `S3RepositoryTrait`.
  FILES: `src/repository/s3.rs`, `src/repository.rs`
  RED: `cargo test --lib repository::s3::tests -- --nocapture` (fails).
  GREEN: implement (aws-sdk-s3 presigning) + pass.
  REFACTOR: clippy + fmt.
  EDGE CASES: presigned URL is method-bound (PUT ≠ GET); short TTL.

- [x] T017 [—] Error types + HTTP mapping (design §8)
  WHAT: Extend `StorageError` (NotFound/InvalidRequest/Forbidden/FolderNotEmpty/…) + `HttpError` envelope (code/message/details/requestId).
  HOW: `src/error.rs`, `src/handler/http/error.rs`.
  FILES: `src/error.rs`, `src/handler/http/error.rs`
  RED: `cargo test --lib handler::http::error::tests -- --nocapture` (fails).
  GREEN: implement + pass.
  REFACTOR: clippy + fmt.
  EDGE CASES: 409 FolderNotEmpty; JWT parse never leaks token; 503 when signer unconfigured.

- [x] T018 [—] SQS worker: key parse + intent + ITEM write (REQ-Index, design §1)
  WHAT: On `ObjectCreated`, parse `{owner}/{item_id}`; UUID-guard prefix; `get_intent`; verify intent.owner == key.owner; enrich (HeadObject + 512KB media extract); `put_item` via `BatchWriteItem`; `delete_intent`; `ObjectRemoved` → `delete_item` (idempotent).
  HOW: `src/handler/sqs/worker.rs`, `src/service/file/create.rs` (renamed `index`).
  FILES: `src/handler/sqs/worker.rs`, `src/service/file/*`
  RED: `cargo test --lib handler::sqs::worker::tests -- --nocapture` (fails).
  GREEN: implement + tests (success, non-UUID prefix → DLQ, missing intent → DLQ, duplicate → skip via ITEM-exists, ObjectRemoved idempotent) + pass.
  REFACTOR: clippy + fmt.
  EDGE CASES: URL-encoded key; zero-byte folder placeholder (ends `/`); intent owner mismatch; extraction failure non-fatal.

- [x] T019 [—] HTTP routing skeleton + gate + DTOs (design §5)
  WHAT: Routes (health, docs, uploads, folders, wildcard browse/detail, media, trash, bulk, signed-urls) behind the three-check gate; new DTOs (Browse/Detail/Upload/Timeline/…).
  HOW: `src/handler/http/routes.rs`, `src/handler/http/dto/*`.
  FILES: `src/handler/http/routes.rs`, `src/handler/http/dto/*`
  RED: `cargo test --lib handler::http::routes::tests -- --nocapture` (fails).
  GREEN: implement + gate tests + pass.
  REFACTOR: clippy + fmt.
  EDGE CASES: reserved segments (`media`, `trash`, `uploads`, `folders`, `signed-urls`, `bulk`) matched before `{item_id}` wildcard; malformed owner_id 400; owner mismatch 404.

**Checkpoint:** data model, repository, signer, presign, worker, and routing skeleton are in place; no user-facing story is complete yet. STOP and run `cargo test --all-targets` before proceeding.

## Phase 3: User Story 1 — Upload (Priority: P1) 🎯 MVP

- [x] T020 [US1] Upload intent endpoint (REQ-Upload, design §5.3)
  WHAT: `POST /storage/uploads` validates parent (owned by caller), writes `INTENT` via BatchWriteItem, returns presigned PUT URLs.
  HOW: `src/handler/http/upload.rs` (new) + route.
  FILES: `src/handler/http/upload.rs`, `src/handler/http/routes.rs`
  RED: `cargo test --lib handler::http::upload::tests -- --nocapture` (fails).
  GREEN: implement + tests (valid, missing parent, non-owner parent, empty batch, batch > limit) + pass.
  REFACTOR: clippy + fmt.
  EDGE CASES: name collision within parent; oversized; UUID item_id generated; presigned URL expires.

**Checkpoint:** end-to-end upload works — intent → presigned PUT → S3 → SQS → ITEM in DynamoDB → appears in browse/timeline.

## Phase 4: User Stories 2–6 (browse/detail/timeline/delete/folder) — P1 core

- [x] T021 [US4] Browse endpoint (REQ-Browse, design §5.1)
  WHAT: `GET /storage/{owner_id}/{folder_id}/` (and root) queries `children-index`, returns list-level items + breadcrumb + per-file signed URLs.
  HOW: `src/handler/http/list.rs`, `src/service/file/list.rs`.
  FILES: `src/handler/http/list.rs`, `src/service/file/list.rs`
  RED: `cargo test --lib handler::http::list::tests -- --nocapture` (fails).
  GREEN: implement + tests (folders-first, date sort, pagination cursor, breadcrumb) + pass.
  REFACTOR: clippy + fmt.
  EDGE CASES: empty folder; root vs nested; cursor for empty page.

- [x] T022 [US5] Detail endpoint (REQ-Detail, design §5.2)
  WHAT: `GET /storage/{owner_id}/{item_id}` returns full metadata incl. `media_metadata` + signed file/thumbnail URL.
  HOW: `src/handler/http/list.rs` (file branch), `src/service/file/get.rs`.
  FILES: `src/handler/http/list.rs`, `src/service/file/get.rs`
  RED: `cargo test --lib handler::http::list::tests -- --nocapture` (fails).
  GREEN: implement + pass.
  REFACTOR: clippy + fmt.
  EDGE CASES: folder detail; missing → 404; trashed → 404 from normal detail.

- [x] T023 [US6] Timeline endpoint (REQ-Timeline, design §5.9)
  WHAT: `GET /storage/{owner_id}/media` queries `media-index` newest-first, sorted by `sort_date` (EXIF capture date, else `created_date`).
  HOW: `src/handler/http/media.rs` (new), `src/service/file/media.rs`.
  FILES: `src/handler/http/media.rs`, `src/service/file/media.rs`
  RED: `cargo test --lib handler::http::media::tests -- --nocapture` (fails).
  GREEN: implement + pass.
  REFACTOR: clippy + fmt.
  EDGE CASES: only image/video (sparse); non-media owner returns empty; pagination; EXIF capture date present vs absent (fall back to `created_date`).

- [x] T024 [US2] Hard delete (REQ-Delete, design §5.6)
  WHAT: `DELETE /storage/{owner_id}/{item_id}` — folder empty check (409) then `delete_item` + S3 `delete_object`.
  HOW: `src/service/file/delete.rs`, route.
  FILES: `src/service/file/delete.rs`, `src/handler/http/…`
  RED: `cargo test --lib service::file::delete::tests -- --nocapture` (fails).
  GREEN: implement + tests (file delete, non-empty folder 409, empty folder 204, idempotent) + pass.
  REFACTOR: clippy + fmt.
  EDGE CASES: S3 delete idempotent; DynamoDB already gone → 404 or 204 (choose idempotent 204).

- [x] T025 [US2] Trash + restore + trash list (REQ-Delete, design §5.7/§5.8)
  WHAT: `POST …/trash` (swap GSI keys), `POST …/restore` (reverse), `GET /storage/{owner_id}/trash`.
  HOW: `src/service/file/trash.rs`, routes.
  FILES: `src/service/file/trash.rs`, `src/handler/http/…`
  RED: `cargo test --lib service::file::trash::tests -- --nocapture` (fails).
  GREEN: implement + tests (trash vanishes from browse/timeline, appears in trash list, restore returns) + pass.
  REFACTOR: clippy + fmt.
  EDGE CASES: trash already trashed (idempotent); restore non-trashed; TTL set on trash and cleared on restore.

- [x] T026 [US3] Folder CRUD + rename/move (REQ-Folder/REQ-Rename, design §5.4/§5.5)
  WHAT: `POST /storage/folders` (create), `PATCH /storage/{owner_id}/{item_id}` (rename/move — one UpdateItem, no S3 ops).
  HOW: `src/service/folder/create.rs`, `src/service/file/rename.rs`.
  FILES: `src/service/folder/*`, `src/service/file/rename.rs`, routes
  RED: `cargo test --lib service::folder::create::tests service::file::rename::tests -- --nocapture` (fails).
  GREEN: implement + tests (create idempotent, parent existence, rename name-only, move parent-only, move folder = 1 write + 0 S3) + pass.
  REFACTOR: clippy + fmt.
  EDGE CASES: move folder onto itself or into a descendant → 400 (cycle prevention); move to non-existent parent; name uniqueness within parent; moving to a new parent rewrites the item to relocate GSI1 partition (SC-2, NFR-3).

**Checkpoint:** the single-user core (upload, browse, detail, timeline, delete+trash, folder CRUD+rename) is functional. STOP and validate against SC-1 before continuing.

## Phase 5: Metadata extraction (US7) + remaining P2 stories

- [x] T027 [US7] Image metadata (existing, port) — design §2
  WHAT: Keep `imagesize` + `kamadak-exif` (dimensions, EXIF, GPS) wired to the new `Item`.
  HOW: `src/service/metadata/image.rs`.
  FILES: `src/service/metadata/image.rs`
  RED: `cargo test --lib service::metadata::image::tests -- --nocapture` (fails after model change).
  GREEN: port + pass.
  REFACTOR: clippy + fmt.

- [x] T028 [US7] Audio + document metadata (design §2)
  WHAT: `lofty` (audio duration/tags), `lopdf` (PDF page count/author); extractor chain.
  HOW: `src/service/metadata/audio.rs`, `document.rs`, register in `metadata.rs`.
  FILES: `src/service/metadata/audio.rs`, `src/service/metadata/document.rs`, `src/service/metadata.rs`
  RED: `cargo test --lib service::metadata::audio::tests service::metadata::document::tests -- --nocapture` (fails).
  GREEN: implement + pass (mp3 duration, pdf page count, unsupported → Unknown no-op).
  REFACTOR: clippy + fmt.
  EDGE CASES: corrupt file → None; non-audio/document extension skipped; extraction failure non-fatal.

- [x] T029 [US12] Folder summary (REQ summary, design §4.6 `Select=COUNT`)
  WHAT: Return direct-child count in the browse response.
  HOW: `Query(children-index, Select=COUNT)` + size sum from the browse page.
  FILES: `src/service/file/list.rs`, `src/handler/http/list.rs`
  RED: `cargo test --lib service::file::list::tests -- --nocapture` (fails).
  GREEN: implement + pass.
  REFACTOR: clippy + fmt.

- [x] T030 [US9] Bulk delete/move (US9, design §5.10)
  WHAT: `POST /storage/bulk` batches delete/move via BatchWriteItem/BatchDelete, partial-failure report.
  HOW: `src/handler/http/bulk.rs` (new), `src/service/file/bulk.rs`.
  FILES: `src/handler/http/bulk.rs`, `src/service/file/bulk.rs`
  RED: `cargo test --lib handler::http::bulk::tests -- --nocapture` (fails).
  GREEN: implement + pass.
  REFACTOR: clippy + fmt.
  EDGE CASES: empty items; mixed valid/invalid; batch boundary (25).

- [x] T031 [US8] Image thumbnails (US8, design §2, P2)
  WHAT: Thumbnail generation reuses the existing SQS worker (no new binary): `image` crate resize → PUT `{owner}/{item_id}_thumb` → set `thumbnail_ready`; browse/detail emit signed thumbnail URLs when ready.
  HOW: Add a second `thumbnails` SQS queue; the SQS worker (`bootstrap_sqs`) gains a second event-source mapping and dispatches by message type (S3 event vs thumbnail job) in `handler/sqs/worker.rs`; thumbnail job handler in `service/thumbnail.rs`. Terraform adds the thumbnails queue + its DLQ + ESM + CloudWatch alarm (no new Lambda/Dockerfile).
  FILES: `src/handler/sqs/worker.rs`, `src/service/thumbnail.rs`, `terraform` (thumb queue + DLQ + ESM + alarm)
  RED: `cargo test --lib service::thumbnail::tests -- --nocapture` (fails).
  GREEN: implement + pass (dispatch by msg type, thumb generation, thumbnail_ready set).
  REFACTOR: clippy + fmt.
  EDGE CASES: non-image skipped; corrupt image → no thumb, `thumbnail_ready` stays false; **source > 50 MB or > 20 s wall clock → skip (no thumb)**; unknown message type → DLQ. (Video poster frames are out of scope — follow-up milestone with ffmpeg.)

- [x] T032 [US11] Search (client-side) (US11, D11)
  WHAT: No server change — document that filename search is client-side over the current page/folder for now; note OpenSearch as future path.
  HOW: handover note + README.
  FILES: `README.md` (note), website handover file
  RED/GREEN/REFACTOR: N/A (deferred feature — documented only).

## Phase 6: Polish & Cross-Cutting

- [x] T033 [P] [—] OpenAPI docs for all new endpoints (SC-7, design §5)
  WHAT: Aide docs for uploads/browse/detail/timeline/delete/trash/folders/rename/bulk/signed-urls.
  HOW: `src/handler/http/openapi.rs` + per-handler `_docs`.
  FILES: `src/handler/http/openapi.rs`, `src/handler/http/*.rs`
  RED: `cargo test --lib handler::http::routes::tests -- --nocapture` (fails — docs missing).
  GREEN: add docs + pass.
  REFACTOR: clippy + fmt.

- [x] T034 [P] [—] Full integration sweep + CI green (SC-7)
  WHAT: End-to-end upload → browse → detail → timeline → rename → trash/restore → delete; Postman smoke.
  HOW: `cargo test --all-targets && cargo clippy --all-targets --all-features -- -D warnings && cargo fmt --check && cargo build --features http && cargo build --features sqs`.
  FILES: (verification only)
  RED/GREEN/REFACTOR: GREEN = all gates pass.

- [x] T035 [—] Website handover file (SC-8)
  WHAT: Write `~/Desktop/storage-v2-website-handover.md` describing the new API (endpoints, signed URLs, upload flow, ID-based URLs, timeline) for the follow-up website spec.
  FILES: `~/Desktop/storage-v2-website-handover.md`
  RED/GREEN/REFACTOR: N/A — verify it documents §5.1–§5.11 and the data-plane/control-plane split.

- [x] T036 [—] Full repo hygiene sweep — zero dead code / stale content
  WHAT: Every file and every line in the repo must be relevant, used, or useful — no dead code, unused deps/features/binaries, commented-out code, stale docs, or orphaned files (SC-6, C-1/C-2).
  HOW: Rust — `cargo clippy --all-targets --all-features -- -D warnings` (dead_code/unused) and grep the tree for retired identifiers (`ViewLink`, `ResourceId`, `FOLDER#`, `is_folder`, `user_id` path segment, `sign_owner_directory`, `/storage/access`, `FILE_VIEW_LINK`, `GSI2PK`). `Cargo.toml` — `cargo tree` to remove unused deps; every `[[bin]]` has `required-features`; no dead features. Docs — scan every `*.md` (storage + parent + specs/) for stale references. Terraform — `terraform validate`; no commented-out blocks left without justification. `.env.example` matches `config.rs`; Postman maps to live endpoints.
  FILES: (whole repo) `src/`, `terraform/`, `specs/`, `Docs/`, `*.md`, `Cargo.toml`, `.env.example`, `Storage.postman_collection.json`, `examples/`
  RED: run the sweep and capture the list of dead-code/stale hits (must be non-empty before cleanup).
  GREEN: remove/archive dead code + stale content; re-run → zero hits.
  REFACTOR: `cargo test --all-targets && cargo clippy --all-targets --all-features -- -D warnings && cargo fmt --check`.
  EDGE CASES: archived specs under `specs/archive/` are intentionally preserved (exempt); `#[allow(dead_code)]` only with a justifying comment; the old commented-out `ObjectRemoved` handler is now real code (must not be re-commented).

- [x] T037 [—] Verify architecture/layout/conventions preserved (C-1)
  WHAT: Confirm the existing code architecture, directory layout, and conventions from storage AGENTS.md + master AGENTS.md were kept through the rewrite.
  HOW: Walk the tree against a checklist: `src/handler/http/` (routes.rs + dto/ + one file per endpoint group + openapi.rs), `src/handler/sqs/`, `src/service/{models,file,folder,metadata}`, `src/repository/` (trait + impl + mock.rs), `src/utils/`, `src/bin/{bootstrap_http,bootstrap_sqs}`, `src/state.rs`, `src/config.rs`. No `mod.rs` anywhere. Protected routes behind `entitlement_gate`; handlers take `StorageUser` and never decode `X-From-The-Hart-Authorization` themselves. DTOs implement `From<domain model>`; OpenAPI in `openapi.rs` not inline. DI via `AppState` (no global `OnceLock` for runtime state). Config via `dotenvy` + custom error. Mock `VecDeque` strict. `required-features` on every `[[bin]]`.
  FILES: (whole repo) `src/`, `Cargo.toml`
  RED: audit and list every convention violation (e.g. a stray `mod.rs`, inline OpenAPI, a handler reading the auth header).
  GREEN: fix violations; re-audit → zero violations.
  REFACTOR: N/A (convention audit).
  EDGE CASES: the thumbnails queue is consumed by the existing `bootstrap_sqs` (message-type dispatch), so no new binary is introduced.

- [x] T038 [—] Verify idiomatic Rust (C-2, master AGENTS P16)
  WHAT: Confirm the codebase is idiomatic Rust throughout.
  HOW: `cargo clippy --all-targets --all-features -- -D warnings` + `cargo fmt --check` clean; manual review: `thiserror` for domain errors / `anyhow` for glue (no leaked external error types); trait objects `Arc<dyn Trait>` for repos; `#[must_use]` on constructors; no `unsafe`; no `unwrap()`/`expect()` on untrusted input (use `?` / explicit handling); no `static`/`OnceLock` for runtime state; Rust 2018 module style; results/options handled, no silent defaults.
  FILES: (whole repo) `src/`
  RED: clippy/fmt/review and list every idiomatic-Rust violation.
  GREEN: fix violations; re-run → clean.
  REFACTOR: N/A (idiom audit).
  EDGE CASES: `#[allow(...)]` only with a justifying comment; `unsafe` only with an explicit safety comment (none expected).

## Dependencies & Execution Order

```
Setup (T001–T008) [all P]
    ↓
Foundational (T009–T019)   ← blocks ALL user stories
    ↓
US1 Upload (T020)
    ↓
US4 Browse / US5 Detail / US6 Timeline / US2 Delete+Trash / US3 Folder+Rename  (T021–T026)
    ↓
US7 Metadata / US12 Summary / US9 Bulk / US8 Thumbs / US11 Search  (T027–T032)
    ↓
Polish (T033–T035)
```

- **Within Foundational:** T009/T010/T012/T013/T014/T015/T016 are `[P]` (disjoint files); T011 depends on T009/T010; T018/T019 depend on T011/T013/T015/T016.
- **US stories after US1** can run in any order once Foundational lands; T021–T026 share `routes.rs`/`list.rs` so merge sequentially.
- **T033/T034/T035** are parallel polish. **T036 → T037 → T038** run last, in order: hygiene sweep → architecture/convention audit → idiomatic-Rust audit (all read the final state of the repo).

## Self-Review

Every task references `requirements.md` (`US#`/`REQ-*`/`NFR-*`/`SC-*`/`C-*`) and `design.md` (§) alone — no task couples to another task by number. TDD RED/GREEN/REFACTOR commands are stated per task.

---

## Implementation Notes & Spec Drift

Recorded after implementation (2026-12-04). Everything below is a deliberate, small departure from `design.md`; each is required by the code that landed.

### Schema

- **GSI projections carry 12 attributes (`list_projection`).** `design.md` §4.5 now documents the full set: `item_id`, `parent_id`, `name`, `kind`, `owner_id`, `size_bytes`, `media_type`, `content_type`, `created_date`, `sort_date`, `thumbnail_ready`, `trash`. `media_metadata` is still base-table only (the list/detail split holds).
- **`ITEM` gained `trashed_date: Option<i64>`.** `design.md` §4.2 has no field for the trash-index sort key (`{deleted_at}#{item_id}`) and §4.4 only defines `ttl` as the expiry. The trash ordering value is stored explicitly; `ttl = trashed_date + 30 days`.
- **DynamoDB module uses inline `hash_key`/`range_key`, not `key_schema` blocks.** *(Resolved by the storage-hardening spec: provider 6.75.0 supports `key_schema` blocks in `global_secondary_index`, so the GSIs were converted and the deprecation warnings cleared. The table's own primary key stays inline — the provider has no table-level `key_schema`.)*

### Behaviour

- **Folder summary is `child_count` only.** `US12` was reduced to "direct-child count" (`Select=COUNT`); `page_size_bytes` was removed as low-value (a page-scoped sum is redundant and not a meaningful folder metric). An exact total size would need a per-folder accumulator (deferred).
- **PDFs are read whole (≤ `PDF_METADATA_MAX_BYTES` = 50 MB)** so the trailer/xref is reachable for page count/author; larger PDFs skip extraction (non-fatal). Images/audio still use the 512 KB head read (`METADATA_HEAD_BYTES`).
- **`audio` extraction uses `lofty`'s probe on head bytes**, so formats whose tags/headers sit at the end of the file may yield no metadata. Non-fatal by design.
- **Thumbnail generation** is capped at 50 MB source, 512 px long edge, JPEG q80, **and** a 20 s wall clock (skipped on timeout). Video poster frames remain out of scope.
- **`upload-with-no-intent` DLQ reasons are string prefixes** on `IndexError` (`INVALID_KEY`, `INTENT_MISSING`, `OWNER_MISMATCH`, `PARENT_MISSING`, `STORAGE_ERROR`). The batch item fails, so the message retries and lands in the DLQ with that text in the logs.
- **Thumbnail jobs are enqueued only after a successful index** and are best-effort: a failed enqueue logs ERROR and does not fail the S3 event (degraded thumbnail, correct item).
- **Hard delete deletes the S3 object before the DynamoDB row.** Both are idempotent; this order surfaces a retryable error instead of orphaning bytes with no metadata.
- **`POST /storage/folders` idempotency scans the first 100 children** of the parent for a same-name folder. Name uniqueness within a parent remains best-effort (AC-07), so a match beyond that page is created as new.

### Tooling / dependencies

- **`aws-sdk-sqs` added** (optional, `sqs` feature): the worker must enqueue thumbnail jobs, and C-3 requires a stated reason — this is it.
- **`schemars` is no longer optional** (`http` feature): the shared domain models (`MediaMetadata` and friends) derive `JsonSchema` for the detail DTO, and they are also compiled into the SQS-only build.
- **`sha2` and `indexmap` removed**: `sha2` existed only for the retired path-derived file id; `indexmap` was unused.

### Verification

- Gates green: `cargo test --all-targets` (293 tests), `cargo clippy --all-targets --all-features -- -D warnings`, `cargo fmt --check`, `cargo build --no-default-features --features http`, `cargo build --no-default-features --features sqs`, `terraform validate` (storage + infrastructure).
- **Not executable here:** `terraform apply` (no live AWS credentials/SSO) and the Postman smoke run (needs a deployed gateway + token). Both are deploy-pipeline steps, not code defects.
- **`T035` handover file** is written outside the project root (`~/Desktop/…`) and requires explicit permission.
