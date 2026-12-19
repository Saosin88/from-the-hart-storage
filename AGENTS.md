# From The Hart Storage

> **Hierarchy:** Service-specific rules for storage. Extends [master AGENTS.md](../AGENTS.md).
> Rules here take precedence over both master and personal AGENTS.md.
> **Stack:** Rust + Axum + AWS Lambda. When reading the master AGENTS.md, TS/Vue sections apply to other services.
>
> Rust microservice for file storage, metadata extraction, and S3/DynamoDB operations.
> Domain glossary: [CONTEXT.md](./CONTEXT.md).

## Commands

```bash
cargo test --all-targets             # All tests (unit + doc)
cargo clippy --all-targets --all-features -- -D warnings  # Lint (warnings are failures)
cargo fmt --check                    # Format check (CI)
RUST_LOG=info APP_ENVIRONMENT=local cargo run  # Local dev
cargo build --profile release-dev --features http  # Fast CI build for Lambda
```

> ⚠️ All three gates run in CI before the images are built (`.github/workflows/build-and-push-dev.yml`,
> job `quality`) using the toolchain pinned in `rust-toolchain.toml`. If they fail, the build and
> deploy are skipped — fix the code rather than reformatting unrelated files.

## Project Structure

| Directory | What | Convention |
|-----------|------|------------|
| `src/handler/http/` | Axum route handlers + OpenAPI docs | One file per endpoint group; `openapi.rs` separate from `routes.rs` |
| `src/handler/http/dto/` | API DTOs (wire shapes) | `From<domain::Model>` impls; injected config via params, not globals |
| `src/handler/sqs/` | Lambda SQS event handler | |
| `src/service/` | Business logic | Never touches HTTP types |
| `src/service/models/` | Domain models | Split into per-type files (`item.rs`, `grant.rs`, `intent.rs`, …) |
| `src/repository/` | AWS SDK wrappers (trait + impl + mock) | Shared `SdkConfig` in `aws_config.rs`; all mocks in `mock.rs` |
| `src/utils/` | Pure utility functions | |
| `src/bin/` | Lambda entry points | `bootstrap_http.rs`, `bootstrap_sqs.rs` |
| `terraform/` | Per-project IaC | Separate `prod/` and `dev/` dirs |

No `mod.rs` files anywhere — `foo.rs` + `foo/` directory (Rust 2018 module layout; the crate `edition` is 2024).

## Architecture

### Data model

- **Stable identity (D2)** — every file and folder is an **ITEM** with a UUIDv4 `item_id`. Never path-derived, never changes on rename/move.
- **Flat S3 keys (D3)** — object key is `{owner_id}/{item_id}`; thumbnails are `{owner_id}/{item_id}_thumb`. The logical name/path lives only in DynamoDB.
- **Adjacency list (D4)** — hierarchy is `parent_id` (a folder `item_id`, or `ROOT#{owner_id}`). A folder move is one `parent_id` write; no S3 op, no descendant re-keying.
- **Uploader-owns (D8)** — `owner_id` is the creator, so the children index (`PARENT#{parent_id}`) is owner-agnostic and browse filters rows to the caller.
- **Indexes** — `children-index` (browse, folders first via `type_rank`), `media-index` (sparse timeline), `shared-with-me-index` (sparse grants), `trash-index` (sparse soft-delete). List projections exclude `media_metadata`; only the detail `GetItem` returns it.

### Upload pipeline

`POST /storage/uploads` validates the parent, writes an **INTENT**, and returns a presigned S3 `PUT` URL. The client PUTs bytes directly to S3 (never through the gateway or CloudFront). S3 `ObjectCreated` → SQS → worker reads the INTENT (the only trusted source of `parent_id`/`name`), verifies the key prefix matches the INTENT owner, enriches metadata, writes the ITEM via `BatchWriteItem`, deletes the INTENT, and enqueues a thumbnail job. Non-UUID prefixes and missing intents fail the batch item → DLQ.

### Metadata Extraction Pipeline

The SQS worker's process of enriching an ITEM with content-derived metadata. Handles images (`imagesize` + `kamadak-exif`), audio (`lofty`), and PDFs (`lopdf`). Video metadata and poster frames are a follow-up milestone (`ffmpeg`) and are deliberately absent. Extraction failure is non-fatal — the ITEM is still indexed.

Gated by the `sqs` feature flag along with thumbnails (`image` + `webp` crates).

### Thumbnail pipeline

Images index as `thumbnail_state = PENDING`; the worker downscales to 512 px and encodes WebP
(lossy q80 opaque, lossless when the source has alpha), then sets `READY`. Every deterministic
skip — non-image, ≤ 512 px on both edges (from `media_metadata`, no S3 read), over 50 MB, a
derivative that would not be smaller than the source, undecodable/timed-out — writes the terminal
`NONE` with its reason logged. `thumbnail_url` is emitted only when `READY`.

### Trash and the sweeper

Trashing is soft (`trash` + `trashed_date`, folder must be empty → 409). One hourly EventBridge
cron → maintenance SQS → this worker scans `trash-index` for `GSI4SK < now - 30 days` and purges
each item through the same primitive as hard/bulk delete. `SWEEPER_ENABLED` gates it (injected via
`AppState`, not read from the environment in handlers). DynamoDB TTL is enabled for `INTENT`
expiry only; trashed ITEMs carry no `ttl`.

## Conventions

- **`required-features`** on every `[[bin]]` in Cargo.toml — prevents building without needed features.
- **Domain types:** See [CONTEXT.md](./CONTEXT.md) for **ITEM**, **item_id**, **GRANT**, **INTENT**, **MediaType**, **MediaMetadata**, **Signed URL**.
- **`kind` enum, not `is_folder: bool`** — impossible to hold inconsistent state; the wire exposes `kind` as `"FILE" | "FOLDER"`.
- **`thumbnail_state` enum, not `thumbnail_ready: bool`** — `PENDING`/`READY`/`NONE`; `NONE` is terminal, which a boolean cannot express.
- **One delete primitive** — `service::file::delete::{purge_item_unchecked, purge_trashed_item}` delete bytes (object + `_thumb`) then the row. Hard delete, bulk delete, the sweeper, and `POST /trash/purge` all go through it; never call `delete_object`/`delete_item` directly for a purge.
- **Trash deletes the row conditionally** (`trash = true`) so a concurrently restored item survives; the sweeper and purge endpoint therefore delete row-first, unlike the live-item path (S3-first).
- **Client MIME never reaches S3 unvalidated** — `normalize_content_type` (exact-match allowlist, `application/octet-stream` fallback) binds the value into the presigned PUT.
- **`download_url` is derived, never re-signed** — sign once, append `response-content-disposition`; folders omit it.
- **Dependency injection** — `start_time`, `cloudfront_domain`, and `timezone` are injected via `AppState` or function params, never read from global `OnceLock`.
- **`AppState`** holds all runtime dependencies as `Arc<dyn Trait>` with feature-gated `Option` fields. The `new()` constructor is called in each entry point (`main.rs`, `bootstrap_http.rs`, `bootstrap_sqs.rs`).
- **Handler flattening** — handlers live directly under `handler/http/`, not nested under `handler/http/storage/`.
- **Protected routes go behind the gate** — in `handler/http/routes.rs`, every route that is not `health` or `documentation*` belongs in the `protected_router` (which carries `route_layer(from_fn(entitlement_gate))`), and its handler takes `StorageUser` as an extractor. Handlers MUST NOT read or decode `X-From-The-Hart-Authorization` themselves — the gate decodes it exactly once and injects `Claims` into request extensions. A new extractor used with `api_route` also needs `impl aide::OperationInput` (see `StorageUser`).
- **Signed access is per file** — `sign_resource(owner_id, item_id, ttl)` returns a CloudFront URL scoped to `/{owner_id}/{item_id}` (or `_thumb`). There is no directory cookie endpoint; browse/timeline responses carry already-signed URLs so the client renders a page in one call.
- **Trailing-Slash Routing:** The wildcard `GET /storage/{owner_id}/{*path}` distinguishes a folder browse (trailing `/` or empty) from item detail (no trailing slash). Reserved segments (`media`, `trash`, `uploads`, `folders`, `signed-urls`, `bulk`) are matched before the `{item_id}` wildcard.
- **DTO mapping** — DTOs implement `From<domain::Model>`. Constructors needing config take it as a parameter (e.g., `FileResponse::from_file(model, cloudfront_domain)`). DTO files include `#[cfg(test)]` roundtrip tests.
- **OpenAPI docs** in dedicated `openapi.rs` — never inlined in route definitions.
- **Config** uses `dotenvy` + custom `ConfigLoadError` — no `config` crate dependency.
- **`RUST_LOG`** via `EnvFilter::try_from_default_env()` — never manually check the env var.
- **Mock `VecDeque` pattern** — mocks queue responses with `pop_front()`. Strict mode panics on exhaustion (catches unconfigured calls). See `repository/mock.rs`.
- **No `Arc<str>`** in models — use `String`. Simpler, and the sharing isn't worth it at this scale.
- **Terraform** — use `key_schema` blocks on `global_secondary_index` (provider 6.75.0+; 6.20.0 rejected them). The table's own `hash_key`/`range_key` stay inline — the provider has no table-level `key_schema` block.
- Lint rules, edition, formatting, and `#[must_use]` are enforced by `Cargo.toml` and `rust-toolchain.toml` — see those files for the authoritative config.

### Identity-keyed storage

- **`owner_id`/`recipient_id` hold Identity IDs** — UUIDs from the Identity service, never Firebase Principal UIDs.
- **`acting_identity` is the seam** — `Claims.acting_identity` is the single source of the caller's Identity. Handlers take `StorageUser(acting_identity)`; authorization keeps keying exclusively on the acting Identity. The JWT `sub` (Principal UID) is decoded for **logging only** (`principal_id` log field, propagated to the upload INTENT); it is never an authorization or keying input.
- **Handlers MUST enforce `owner_id == acting_identity` + `"owner"` role** — the `StorageUser` extractor enforces the exact `"owner"` role (403 fail closed); the wildcard handler then validates `owner_id` is a UUID (400) and equals `acting_identity` (404, no existence leak) before any repository call. Storage reads exactly two authorization values: the `"storage"` entitlement and the `"owner"` role.
- **SQS trusts the INTENT, not the key** — there is no token in the SQS path. The key's first segment supplies the owner and must match the INTENT's `owner_id`; a mismatch or missing INTENT fails the batch item → DLQ. No JWT, no client-supplied metadata is trusted.


## Boundaries

- ✅ **Always:** Run `cargo test --all-targets` + `cargo clippy` before considering work done. Co-locate unit tests with source (`#[cfg(test)]`).
- ⚠️ **Ask first:** Adding dependencies, changing DynamoDB schema, modifying OpenAPI doc structure, touching Terraform.
- 🚫 **Never:** Commit `.env` files, use `mod.rs` files, create global `OnceLock` for runtime state, silently return defaults from exhausted mocks.
