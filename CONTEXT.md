# From The Hart Storage — Domain Glossary

> Canonical terms specific to the storage service. Extends [master CONTEXT.md](../CONTEXT.md).
> Code conventions: [AGENTS.md](./AGENTS.md). Design: [specs/storage-v2/design.md](./specs/storage-v2/design.md).

---

## Core Records

### ITEM

The canonical record for a file **or** folder — one row per resource, keyed `ITEM#{item_id}` / `META`. Carries the logical name and parent (the namespace), while S3 carries only bytes. One record type for both kinds; `kind` is the discriminator.

- _Avoid:_ "resource" (retired wire term), "object" (S3-specific), "ViewLink"
- _Relationships:_ An **ITEM** has zero or one parent **ITEM** (folder), or the owner's root. An **ITEM** is owned by exactly one **Identity** (`owner_id`). An **ITEM** is referenced by zero or one **INTENT** (at creation) and zero or more **GRANT**s.

### item_id

The stable, location-independent UUIDv4 identifying an ITEM. Never derived from a path and never changes on rename or move — this is what makes rename O(1) and why S3 keys are `{owner_id}/{item_id}`.

- _Avoid:_ "file_id", "SHA256(bucket/key)" (the retired path-derived identity), "resource_id"
- _Relationships:_ An **item_id** identifies exactly one **ITEM**; it is also the S3 object key suffix (`{owner_id}/{item_id}`).

### parent_id

The adjacency-list pointer to the containing folder's **item_id**, or `ROOT#{owner_id}` for a top-level item. Moving a folder changes one `parent_id` — no descendant is touched.

- _Avoid:_ "path", "prefix" (folder prefixes no longer exist in S3)

### kind

The ITEM discriminator: `FILE` or `FOLDER`. Replaces the retired `ResourceId` enum and `is_folder` wire flag; exposed as a string on the wire.

### ROOT#{owner_id}

The synthetic `parent_id` of an owner's library root. Not a real ITEM — it is the partition key the **Children Index** stores top-level children under.

---

## Sharing

### GRANT

A sharing permission record (`OWNER#{owner_id}` / `GRANT#{grant_id}`) from an owner to a recipient, scoped to a `LIBRARY`, `FOLDER`, or `FILE`, with `READ` or `READ_WRITE` permission. Resolved at read time — never materialized per viewer.

- _Avoid:_ "ViewLink", "share link" (a GRANT is a permission record, not a copy or a URL)
- _Relationships:_ A **GRANT** references exactly one owner **Identity**, one recipient **Identity**, and one scope (an **item_id** or the whole library).

### Uploader-owns

Ownership follows the creator: a file uploaded into someone else's shared folder is owned by the uploader (`owner_id` = uploader, `parent_id` = the shared folder). Hence the **Children Index** is owner-agnostic.

### Shared-with-me

The set of **GRANT**s where the caller is the recipient (`Query(GSI3, RECIPIENT#{me})`). Endpoints are deferred; the index exists so sharing is additive.

---

## Upload Path

### INTENT

An API-validated upload record (`INTENT#{item_id}` / `META`) written before the client PUTs bytes. Binds `item_id` → `owner_id`, `parent_id`, `name`, `content_type`, plus the upload request's `correlation_id` and `principal_id` (logging only) so the async worker can link indexing back to the request. It is the worker's only trusted source for the logical location, since the S3 key is an opaque UUID pair. Deleted as soon as the **ITEM** is written; a 24 h TTL covers the crash window.

- _Avoid:_ "x-amz-meta tag" (client-controlled, untrusted), "upload session"
- _Relationships:_ An **INTENT** references exactly one pending **item_id** and one target parent **ITEM**.

### Signed URL

A CloudFront URL carrying `Policy` / `Signature` / `Key-Pair-Id`, scoped to a single object `/{owner_id}/{item_id}`. The only way to read bytes — there is no directory cookie endpoint.

- _Avoid:_ "CloudFront cookie", "signed access" (retired directory-wide concept)
- _Relationships:_ A **Signed URL** is issued for exactly one **ITEM**'s object (or its `_thumb` derivative), with a TTL chosen by the caller (owner vs shared).

---

## Browsing

### Children Index

The owner-agnostic GSI `children-index`, keyed `PARENT#{parent_id}` → `{type_rank}#{sort}#{item_id}`. Folders sort before files; files sort newest-first inside their page. Serves folder browse and the folder summary count.

### Media Index

The sparse GSI `media-index`, keyed `OWNER#{owner_id}#MEDIA` → `{sort_date:013}#{item_id}`. Only images and videos carry the key, so it costs nothing for other items. Serves the media timeline.

### Trash Index

The sparse GSI `trash-index`, keyed `TRASH#{owner_id}` → `{trashed_date:013}#{item_id}`. Only soft-deleted items carry the key; trashing swaps the children/media keys for the trash key so items vanish from browse and timeline instantly, and the sweeper scans this index for expired rows.

### Breadcrumb

The ancestor chain returned with a browse response, computed by walking `parent_id` (one `GetItem` per level) and rendered as `[{item_id, name}]`.

### Cursor

The opaque base64 pagination token. Encodes the last item's sort key plus `item_id` as a tie-break, so equal dates paginate deterministically.

### sort_date

The timeline ordering value: EXIF `DateTimeOriginal` when present, else `created_date`. Encoded into the media index sort key; the wire response exposes `created_date` plus the sorted page order.

---

## Metadata

### MediaType

Categorization of an ITEM by content format: `Image`, `Video`, `Audio`, `Document`, `Unknown` (folders report `Folder`). Derived from content type and extension at index time.

- _Avoid:_ "content type" (that's the MIME type), "file type"
- _Relationships:_ An **ITEM** has exactly one **MediaType**.

### MediaMetadata

Content-derived metadata extracted at index time, varying by **MediaType**: image dimensions/EXIF/GPS, audio duration/tags, document page count/author. Video metadata is a follow-up milestone (needs `ffmpeg`). Stored on the base ITEM only — never projected into a GSI, so list payloads stay lean and only the detail endpoint returns it.

### ThumbnailState

Persisted tri-state on an **ITEM**: `PENDING` (job queued), `READY` (the `_thumb` derivative exists), `NONE` (terminal — not an image, or generation was skipped/failed for good). Replaces the retired `thumbnail_ready` boolean, which could not distinguish "not yet" from "never".

- _Avoid:_ "thumbnail_ready" (retired boolean)
- _Relationships:_ `thumbnail_url` is emitted only when the state is `READY`.

### Derivative (thumbnail)

The WebP object at `{owner_id}/{item_id}_thumb`. Lossy for opaque sources, lossless when the source carries alpha. Skipped entirely when the source fits inside 512 px on both edges or when the encoded result would not be smaller than the source.

### Purge

The single idempotent delete primitive (`purge_item_unchecked` / `purge_trashed_item`): delete the S3 object, then its derivative when `READY`, then the DynamoDB row. Hard delete, bulk delete, the **Sweeper**, and `POST /trash/purge` all go through it, so thumbnails can never be orphaned by one path.

### Sweeper

An hourly EventBridge cron → maintenance SQS queue → the existing SQS worker, which scans `trash-index` for `GSI4SK < now - 30 days` and purges each item. Deterministic (not DynamoDB-TTL eventual). DynamoDB TTL is enabled on `ttl` for **INTENT**s only; trashed **ITEM**s carry no `ttl` — `trashed_date` is their sole expiry signal. The row delete is conditional on `trash = true`, so a concurrently restored item survives.

### download_url

The signed `file_url` with `response-content-disposition` appended (`attachment; filename*=UTF-8''<pct-encoded sanitized name>`). Derived from the same signature — zero extra RSA signatures. Clients use it verbatim; folders omit it.

### Visibility SLOs

Two SLOs bound the pipeline: upload-to-visible ≤ 5 s p95 (INTENT → bytes → SQS → ITEM), and every image reaches a terminal **ThumbnailState** (`READY` or `NONE`) within 30 s p95 for sources ≤ 10 MB. Trashed **ITEM** bytes are gone within one sweep interval of the 30-day window.

---

## Access

### Entitlement

A **Principal**-level capability string (`"storage"`) in the JWT `entitlements: string[]` claim. Storage enforces the exact string, fail-closed with 403.

### Owner-scoped URL and authorization

Every protected route is `/storage/{owner_id}/…` where `owner_id` is the acting **Identity** ID; files and folders are addressed by **item_id**, never by path. Three checks run before any repository call, each failing closed:

1. `entitlement_gate` — `"storage"` entitlement, else 403.
2. `StorageUser` extractor — `identities[acting_identity]` contains `"owner"`, else 403.
3. Handler — `owner_id` is a UUID (400) and equals `acting_identity` (404, no existence leak).

The target model is two-branch: `acting_identity == owner_id` **or** a matching **GRANT**. Today only the owner branch is implemented; the grant branch is additive because the GRANT table and its indexes already exist.

---

## Retired Terms

These appear only in `specs/archive/` and must not be reintroduced:

| Retired | Replaced by |
|---------|-------------|
| **ViewLink** | **GRANT** (sharing) + the owner's own **ITEM** (browse) |
| **ResourceId** enum / `is_folder` | **kind** (`FILE` \| `FOLDER`) |
| `thumbnail_ready: bool` | **ThumbnailState** (`PENDING` \| `READY` \| `NONE`) |
| `FOLDER#{path}` prefix | **item_id** + **parent_id** |
| Path-derived file id (`SHA256(bucket/key)`) | **item_id** (UUIDv4) |
| `viewer_id` as a key component | **owner_id** + **GRANT**.recipient_id |
| Directory signed-access cookie (`/storage/access`) | per-file **Signed URL** |
