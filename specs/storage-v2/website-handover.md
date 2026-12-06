# Storage v2 — Website Integration Handover

> For the agent writing the **website** spec after storage-v2 is deployed.
> Source of truth: `from-the-hart-storage/specs/storage-v2/design.md` §5 and the live OpenAPI doc at `GET /storage/documentation/openapi.json`.

## What changed for the website (read this first)

| Before (storage v1) | Now (storage v2) |
|---|---|
| Paths in URLs: `/storage/{owner_id}/photos/2024/` | **UUIDs**: `/storage/{owner_id}/{folder_id}/` and `/storage/{owner_id}/{item_id}` |
| File id = `SHA256(bucket/key)` | File/folder id = stable UUID `item_id` (never changes on rename/move) |
| `resource_id` + `is_folder` in responses | `kind: "FILE" \| "FOLDER"` |
| `GET /storage/access` + CloudFront cookies to view files | **Deletion of that endpoint.** Every file/thumbnail URL in a response is already signed |
| Create folder by path | `POST /storage/folders` with `{parent_id?, name}` |
| No upload endpoint (uploads went through a bucket drop) | `POST /storage/uploads` → presigned S3 `PUT` URL → upload bytes **directly to S3** |
| No rename/move | `PATCH /storage/{owner_id}/{item_id}` (metadata-only, O(1)) |
| No trash | `POST …/trash`, `POST …/restore`, `GET /storage/{owner_id}/trash` |

Two hard rules:

1. **Bytes never transit the gateway.** Uploads go straight to the presigned S3 URL; downloads go through CloudFront signed URLs found in response payloads. Do not proxy file bytes through the API worker.
2. **Do not build cookie handling.** There is no directory-scoped cookie endpoint any more. Delete any cookie-refresh logic along with the website change; a URL from a response is already usable.

## Authentication (unchanged)

- All requests go through the API Gateway.
- Client sends `Authorization: Bearer <id-token>` to the gateway. The gateway verifies the JWT and forwards it internally as `X-From-The-Hart-Authorization`.
- The Principal needs `entitlements: ["storage"]`; the acting Identity needs the `owner` role.
- `owner_id` in the path must be the acting Identity's UUID:
  - malformed UUID → `400 BAD_REQUEST`
  - different Identity → `404 NOT_FOUND` (not 403, by design)
- Folders/files are addressed by `item_id`; there is no path-based routing any more.
- `media`, `trash`, `uploads`, `folders`, `signed-urls`, and `bulk` are reserved path segments (endpoints), never `item_id`s.

## Response envelope and errors

Success bodies are `{ "data": … }` (except `DELETE`, which is `204` with no body).

Every error is:

```json
{ "error": { "code": "NOT_FOUND", "message": "Resource not found", "details": null, "requestId": "3f1c…" } }
```

Codes the UI should handle: `BAD_REQUEST`, `UNAUTHORIZED`, `FORBIDDEN`, `NOT_FOUND`, `FOLDER_NOT_EMPTY`, `INTERNAL_ERROR`, `SERVICE_UNAVAILABLE`.

## Endpoints

### 1. Browse a folder — `GET /storage/{owner_id}` or `/storage/{owner_id}/{folder_id}/`

Query: `limit` (default 50, max 100), `cursor`.

```json
{ "data": {
  "breadcrumb": [ { "item_id": "f0…", "name": "media" } ],
  "items": [
    { "item_id": "f1…", "kind": "FOLDER", "name": "2024", "size_bytes": 0,
      "media_type": "Folder", "content_type": "", "created_date": 1710000000000 },
    { "item_id": "i1…", "kind": "FILE", "name": "IMG_0001.jpg", "size_bytes": 161713,
      "media_type": "Image", "content_type": "image/jpeg", "created_date": 1710000000001, "sort_date": 1710000000001,
      "thumbnail_url": "https://dev-storage.fromthehart.tech/{owner}/i1…_thumb?Policy=…&Signature=…&Key-Pair-Id=…",
      "file_url": "https://dev-storage.fromthehart.tech/{owner}/i1…?Policy=…&Signature=…&Key-Pair-Id=…" }
  ],
  "next_cursor": "eyJQS…",
  "child_count": 1
} }
```

- Folders sort before files; files newest-first by `created_date`.
- `thumbnail_url` is present only when a thumbnail exists (`thumbnail_ready`).
- `child_count` is the **exact** direct-child count.
- Sort by name/size/type client-side over the loaded page (bounded); the server sorts by date.
- `cursor` / `next_cursor` are opaque tokens — pass them back verbatim on the next request; never parse, construct, or reuse one across different folders.

### 2. Item detail — `GET /storage/{owner_id}/{item_id}`

Full record: `item_id`, `owner_id`, `parent_id`, `kind`, `name`, `size_bytes`, `media_type`, `content_type`, `created_date`, `sort_date`, `trash`, `thumbnail_ready`, `media_metadata` (only here), `thumbnail_url`, `file_url`.

`media_metadata` shapes:

```json
{ "type": "image", "width": 1920, "height": 1080, "exif": { "Make": "Canon", … }, "gps": { "latitude": 1.0, "longitude": 2.0, "altitude": 30.0 } }
{ "type": "audio", "duration_ms": 213000, "bitrate": 320, "sample_rate": 44100, "artist": "…", "title": "…", "album": null }
{ "type": "document", "page_count": 12, "author": "…", "title": null }
```

Video items have no `media_metadata` yet (follow-up milestone).

### 3. Media timeline — `GET /storage/{owner_id}/media`

Query: `limit`, `cursor`. Same item shape as browse (includes `sort_date`), newest first, ordered by `sort_date` (EXIF capture date, else upload date). Only images and videos appear. Group by **`sort_date`**, not `created_date`, so imported photos group by capture date.

### 4. Upload — `POST /storage/uploads`, then `PUT` to S3

Request:

```json
{ "files": [ { "parent_id": "f1…", "name": "IMG_0001.jpg", "content_type": "image/jpeg", "size": 161713 } ] }
```

Rules: `parent_id` omitted ⇒ library root; 1…50 files per request; `size` > 0 and ≤ 5 GB (single PUT; multipart is deferred); `name` must be a single segment without `/`, `\`, `.`, `..`, no leading/trailing whitespace, ≤ 255 chars.

Response:

```json
{ "data": { "uploads": [ { "item_id": "6ba…", "upload_url": "https://s3.af-south-1.amazonaws.com/…?X-Amz-…", "expires_at": 1710000300 } ] } }
```

Then, **per file**:

```http
PUT {upload_url}
Content-Type: image/jpeg     # must equal the `content_type` sent in the intent
<raw bytes>
```

- The presigned URL is method-bound (PUT only) and expires in 15 minutes.
- Browser uploads work because the bucket has a CORS rule for the website origin (`GET`, `PUT`).
- The file is **not** visible immediately: S3 event → SQS → worker indexes the ITEM. Budget ≤ 5 s p95; show an optimistic placeholder and refresh.
- Thumbnails are generated asynchronously (≤ 30 s p95 for images ≤ 10 MB); until then `thumbnail_url` is absent.

### 5. Folders — `POST /storage/folders`

```json
{ "parent_id": "f1…", "name": "photos" }
```

Omit `parent_id` for the root. Idempotent per (parent, name). Returns the folder record (same shape as detail, without URLs).

### 6. Rename / move — `PATCH /storage/{owner_id}/{item_id}`

```json
{ "name": "renamed.jpg" }            // rename
{ "parent_id": "f2…" }               // move
{ "name": "x.jpg", "parent_id": "f2…" }
```

One write, no byte copying — instant even for a folder with 10k children. Moving a folder into itself or a descendant → `400`. Move accepts a single-parent change; bulk moves use `/storage/bulk`.

### 7. Delete — `DELETE /storage/{owner_id}/{item_id}`

`204` on success, idempotent. A folder with children → `409 FOLDER_NOT_EMPTY` (recursive delete is out of scope: the UI must delete or move children first). No confirmation flow server-side; the website owns the confirm dialog.

### 8. Trash / restore — `POST …/trash`, `POST …/restore`, `GET /storage/{owner_id}/trash`

- Trash: item disappears from browse and timeline immediately, appears in the trash list.
- Restore: returns it to its original parent.
- After 30 days the TTL purge deletes metadata; hard delete removes the S3 object too.
- `…/trash` and `…/restore` return the updated item record (`{data: …}`).

### 9. Bulk — `POST /storage/bulk`

```json
{ "action": "delete", "items": ["i1…", "i2…"] }
{ "action": "move", "parent_id": "f2…", "items": ["i1…"] }
```

Max 25 items. Response always lists per-item outcomes; retrying the same request is safe:

```json
{ "data": { "results": [ { "item_id": "i1…", "status": "ok" }, { "item_id": "i2…", "status": "failed", "error": "Folder is not empty: …" } ] } }
```

### 10. Batch sign — `POST /storage/signed-urls`

For galleries that need URLs beyond the loaded page:

```json
{ "items": [ { "item_id": "i1…", "thumbnail": true }, { "item_id": "i1…", "thumbnail": false } ] }
```

`{ "data": { "urls": [ { "item_id": "i1…", "thumbnail": true, "url": "…", "expires_at": 1710000000 } ] } }` — max 100 per call.

## URL lifetimes

| URL | TTL |
|---|---|
| Owner file/thumbnail signed URL | 6 h |
| Shared (future grants) | 15 m |
| Presigned upload `PUT` | 15 min |

Signed URLs are bearer tokens: never cache them in HTML, logs, or a service worker cache. Re-fetch the listing (or batch-sign) when a URL expires; CloudFront also caches the object, so re-signing is cheap.

## Suggested website changes (for the follow-up spec)

1. Replace path-based routes with id-based ones: `/storage/{owner}/{folder_id}`; keep a breadcrumb component driven by `data.breadcrumb` (names are no longer in the URL).
2. Delete the signed-access/cookie client module and every call to `/storage/access`; use `file_url` / `thumbnail_url` from responses.
3. Build the upload flow: `POST /storage/uploads` → `PUT` to S3 (XHR with progress) → optimistic tile → refresh browse/timeline.
4. Rename/move via `PATCH` (drag-and-drop is a single call), delete via `DELETE`, trash/restore, and multi-select via `/storage/bulk` with its per-item result rendering.
5. Timeline page: `GET /media` with infinite scroll on `next_cursor`, date-grouped headers from `created_date`/detail.
6. Search: client-side filter over the currently loaded page/folder; no server endpoint exists.
7. Handle `409 FOLDER_NOT_EMPTY` with a "folder isn't empty" dialog; handle `404` on owner mismatch as "not found", never as "forbidden".

## Open questions to settle in the website spec

- Optimistic upload tiles: how long to poll/skeleton before showing an error?
- Trash UI: flat list vs. grouped by original parent (the API returns `parent_id`).
- Empty-state and quota messaging (no quota enforcement exists server-side).
