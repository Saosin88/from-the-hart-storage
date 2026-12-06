# From The Hart Storage

Rust microservice for the storage domain: files and folders with stable UUID identity, upload intents, per-file signed URLs, media timeline, and async metadata/thumbnail indexing.

## Architecture

- **HTTP API** (Axum) — upload intents, folder browse, item detail, media timeline, trash/restore, rename/move, bulk ops, batch signing
- **SQS Worker** (Lambda) — S3 upload events → intent lookup → metadata extraction → DynamoDB ITEM + GSIs; plus thumbnail jobs from a second queue (same binary, dispatch by message type)
- **Data plane** — bytes never transit the API: uploads go direct to S3 via presigned `PUT`, downloads via per-file CloudFront signed URLs
- **Two deployment targets** — Lambda (serverless) and Docker (local/ECS)
- **OpenAPI/Swagger** docs auto-generated from schemas via [Aide](https://github.com/tamasfe/aide)

## Data Model

Single DynamoDB table, generic keys (`PK`/`SK`, `GSI1PK`…) — see [specs/storage-v2/design.md](./specs/storage-v2/design.md) §4.

| Record | Key | Purpose |
|--------|-----|---------|
| `ITEM` | `ITEM#{item_id}` / `META` | Canonical file **or** folder; `parent_id` adjacency list; `owner_id` = uploader |
| `GRANT` | `OWNER#{owner_id}` / `GRANT#{grant_id}` | Sharing permission (schema only — endpoints deferred) |
| `INTENT` | `INTENT#{item_id}` / `META` | API-validated upload intent, consumed by the SQS worker |

S3 keys are flat and immutable: `{owner_id}/{item_id}` (thumbnail: `{owner_id}/{item_id}_thumb`). Names and hierarchy live only in DynamoDB, so rename/move is one write with zero S3 operations.

| GSI | Key | Serves |
|-----|-----|--------|
| `children-index` | `PARENT#{parent_id}` → `{type_rank}#{sort}#{item_id}` | Folder browse, folder summary |
| `media-index` (sparse) | `OWNER#{owner_id}#MEDIA` → `{sort_date}#{item_id}` | Media timeline |
| `shared-with-me-index` (sparse) | `RECIPIENT#{recipient_id}` → `GRANT#…` | Grants received (deferred) |
| `trash-index` (sparse) | `TRASH#{owner_id}` → `{trashed_date}#{item_id}` | Trash list |

## Tech Stack

- **Language:** Rust 2024 edition (pinned via `rust-toolchain.toml` to `1.95.0`)
- **HTTP:** Axum + Tower (`TraceLayer`)
- **AWS SDK:** `aws-sdk-s3`, `aws-sdk-dynamodb`, `aws-sdk-ssm`
- **Lambda:** `lambda_http` (HTTP), `lambda_runtime` + `aws_lambda_events` (SQS)
- **Metadata:** `imagesize` + `kamadak-exif` (images), `lofty` (audio), `lopdf` (PDF) — SQS feature
- **Thumbnails:** `image` (resize/encode) — SQS feature. No `ffmpeg`: video metadata and poster frames are a follow-up milestone
- **API Docs:** Aide with OpenAPI + Swagger UI
- **Logging:** `tracing` + `tracing-subscriber` (JSON, file+line, thread IDs, `tracing-error`)
- **Error:** `thiserror` (domain errors), `anyhow` (internal)

## Quick Start

```bash
# Install Rust (pinned version)
rustup update 1.95.0

# Local dev
cp .env.example .env  # set APP_ENVIRONMENT=local
RUST_LOG=info APP_ENVIRONMENT=local cargo run

# Tests + lint
cargo test --all-targets
cargo clippy --all-targets --all-features -- -D warnings
cargo fmt --check
```

## Common Commands

```bash
cargo build                          # Debug
cargo build --release                # Production (opt-level=z, lto=fat, strip, panic=abort)
cargo build --profile release-dev --features http  # Fast CI build for Lambda
cargo build --features http          # HTTP only
cargo build --features sqs           # SQS only
cargo test --all-targets             # All tests (unit + doc)
cargo clippy --all-targets --all-features -- -D warnings  # Lint (warnings are failures)
cargo fmt --check                    # Format check (CI)
```

## API Endpoints

All protected routes require the `storage` entitlement, the `owner` role, and `owner_id == acting_identity`. `owner_id` and item paths are Identity IDs / `item_id`s (UUIDs) — never paths.

| Method | Path | Description |
|--------|------|-------------|
| `GET` | `/storage/health` | Health check (`{ status, uptime, timestamp }`) |
| `POST` | `/storage/uploads` | Create upload intents → presigned S3 `PUT` URLs |
| `POST` | `/storage/folders` | Create a folder |
| `GET` | `/storage/{owner_id}/` or `/{owner_id}/{folder_id}/` | Browse a folder (folders first, then files, signed URLs, cursor) |
| `GET` | `/storage/{owner_id}/{item_id}` | Item detail (full `media_metadata` + signed file URL) |
| `GET` | `/storage/{owner_id}/media` | Media timeline (images + videos, newest first) |
| `GET` | `/storage/{owner_id}/trash` | Trashed items |
| `PATCH` | `/storage/{owner_id}/{item_id}` | Rename / move (one write, no S3 ops) |
| `DELETE` | `/storage/{owner_id}/{item_id}` | Hard delete (folders must be empty → 409) |
| `POST` | `/storage/{owner_id}/{item_id}/trash` | Soft delete (TTL + trash index) |
| `POST` | `/storage/{owner_id}/{item_id}/restore` | Restore from trash |
| `POST` | `/storage/bulk` | Bulk delete / move with per-item results |
| `POST` | `/storage/signed-urls` | Batch-sign N file/thumbnail URLs |
| `GET` | `/storage/documentation/swagger` | Swagger UI |
| `GET` | `/storage/documentation/openapi.json` | OpenAPI 3.0 spec |

Errors always use the envelope `{"error":{"code","message","details","requestId"}}`.

## Build Profiles

| Profile | Use | LTO | Codegen Units | Build Time |
|---------|-----|-----|---------------|------------|
| `debug` | Local dev | off | default | Fast |
| `release` | Production Docker | fat, 1 unit | 1 | ~20 min |
| `release-dev` | Lambda CI builds | thin, 8 units | 8 | ~8 min |

`release-dev` inherits from `release` with `lto = "thin"` and `codegen-units = 8` for fast CI. Lambda Dockerfiles use this profile.

## Docker

| Dockerfile | Target | Binary | Build Profile |
|------------|--------|--------|---------------|
| `Dockerfile` | Local/ECS/Cloud Run | `from-the-hart-storage` (main.rs) | `release` |
| `Dockerfile.lambda.http` | Lambda Function URL | `bootstrap_http` | `release-dev` |
| `Dockerfile.lambda.sqs` | Lambda SQS trigger (s3-events + thumbnails) | `bootstrap_sqs` | `release-dev` |

```bash
docker build -t storage .                      # Local/ECS
docker build -f Dockerfile.lambda.http -t storage-http .   # Lambda HTTP
docker build -f Dockerfile.lambda.sqs -t storage-sqs .     # Lambda SQS
```

## Feature Flags

- `http` — Axum HTTP server + OpenAPI docs + CloudFront signer + S3 presigning
- `sqs` — Lambda SQS handler + metadata extraction (`imagesize`, `kamadak-exif`, `lofty`, `lopdf`) + thumbnails (`image`)
- Default: both enabled
- Lambda builds: `--no-default-features --features http` or `--no-default-features --features sqs`

## Environment Variables

| Variable | Required | Description |
|----------|----------|-------------|
| `APP_ENVIRONMENT` | Yes | `local`, `dev`, or `production` |
| `APP_SERVER_HOST` | No | Bind host (default: `127.0.0.1`) |
| `APP_SERVER_PORT` | No | Bind port (default: `8080`) |
| `APP_DYNAMODB_TABLE` | Yes (AWS paths) | Single DynamoDB table name |
| `APP_S3_BUCKET` | Yes (AWS paths) | Object store bucket (`{owner_id}/{item_id}` keys) |
| `APP_CLOUDFRONT_DOMAIN` | Yes (signed URLs) | CloudFront distribution domain |
| `APP_CLOUDFRONT_KEY_PAIR_ID` | Yes (signed URLs) | CloudFront key pair ID |
| `APP_CLOUDFRONT_PRIVATE_KEY_SSM_PATH` | No | SSM path for the signing private key |
| `APP_THUMBNAIL_QUEUE_URL` | SQS worker | Thumbnails queue that receives thumbnail jobs |
| `APP_TIMEZONE` | No | IANA timezone (default: UTC) |
| `RUST_LOG` | No | Tracing filter (default: `info`) |

Signed URL TTLs are code constants in `config.rs`: 6 h for the owner's own items, 15 m for shared items. Presigned upload URLs live 15 minutes.

## Search

Filename search is **client-side** over the pages already loaded (a folder page or the timeline page). There is no search endpoint: DynamoDB has no native full-text search, and at this scale the client can filter the loaded page. OpenSearch is the documented path if server-side search is ever required.

## Development

See [AGENTS.md](./AGENTS.md) for code conventions, boundaries, and patterns. See [CONTEXT.md](./CONTEXT.md) for domain terms, [specs/storage-v2/](./specs/storage-v2/) for the design, and [ROADMAP.md](./ROADMAP.md) for deferred work (sharing, video metadata, multipart, search) and the reasoning behind it.
