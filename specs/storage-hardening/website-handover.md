# Storage Hardening — Website Hand-Over

> What changed in the Storage API and what the website must do about it.
> Companion to `requirements.md` / `design.md`; no website code lives in this repo.

## Where the authoritative shapes live

This prose summarises the delta. For exact field names, types, and optionality, the
generated OpenAPI (Swagger UI served by the HTTP worker) and
`Storage.postman_collection.json` are the source of truth — consult them when in doubt.

## Breaking changes

### 1. `thumbnail_ready: bool` → `thumbnail_state: "PENDING" | "READY" | "NONE"`

`ItemDetail` carried `thumbnail_ready`; both `ItemDetail` and `ItemSummary` now carry
`thumbnail_state`. The boolean could not distinguish "not ready yet" from "never will be".

| Old | New |
|-----|-----|
| `item.thumbnail_ready === true` | `item.thumbnail_state === "READY"` |
| `item.thumbnail_ready === false` (poll again) | `item.thumbnail_state === "PENDING"` |
| — (no way to express it) | `item.thumbnail_state === "NONE"` — stop polling |

**Client rule:** render `thumbnail_url` when present (still only emitted for `READY`).
If `thumbnail_state === "NONE"`, show a type icon and never poll again.
If `PENDING`, keep the placeholder and refresh later. Small images (≤ 512 px on both
edges) will legitimately end in `NONE` — they have no derivative.

### 2. `content_type` is omitted for folders

`ItemSummary.content_type` / `ItemDetail.content_type` are now optional strings and are
**absent** for folders (previously an empty string). Use `kind` (`"FILE"` / `"FOLDER"`)
as the discriminator, not the presence of `content_type`.

### 3. `content_type` sent to `POST /storage/uploads` is normalised

Only an allowlist of image/video/audio/PDF MIME types is honoured; anything else is stored
as `application/octet-stream`. `image/PNG; charset=utf-8` → `image/png`.
Sending `text/html` no longer produces an HTML-typed object.

**The response now returns the normalised type, and the PUT must use it.** The presigned
`upload_url` is signed against the normalised `content_type`, so sending the original
`File.type` for a non-allowlisted file (`.txt`, `.svg`, `.zip`, `.json`, …) fails with 403.
Use the value from the response verbatim:

```ts
const upload = intent.data.uploads[i];
await fetch(upload.upload_url, {
  method: "PUT",
  headers: { "Content-Type": upload.content_type },
  body: bytes,
});
```

Do **not** send `entry.content_type` (the browser's `File.type`).

## Additions

### `download_url` on `ItemSummary` and `ItemDetail`

**Use it verbatim** — do not build a download link client-side.

- It is the signed `file_url` with `&response-content-disposition=…` appended, so it carries
  the **same signature** (no extra signing cost) and downloads with the correct filename.
- The filename is sanitized and RFC 5987 encoded server-side (Unicode and spaces work).
- Absent for folders, and absent when the object could not be signed.
- The object is still behind CloudFront signed URLs; the URL expires with the signature.

```ts
// Before: <a :href="item.file_url" download>  → saves as the item id
// After:  <a :href="item.download_url">       → saves with the real name
```

### `move_to_root: true`

`PATCH /storage/{owner_id}/{item_id}` and `POST /storage/bulk` accept `move_to_root: true`
to move to the library root. The client never constructs `ROOT#{identity}`.

- Mutually exclusive with `parent_id` → 400 `BAD_REQUEST`.
- `move_to_root: false` (or absent) behaves exactly as before.
- On `bulk`, the target is **batch-wide** (one `parent_id` or `move_to_root` for every
  item in the batch) — the same shape as the existing batch-wide `parent_id`.

```jsonc
// PATCH /storage/{owner_id}/{item_id}
{ "parent_id": "…" }                    // move into a folder
{ "move_to_root": true }                // move to the library root
{ "move_to_root": true, "parent_id": "…" }  // 400

// POST /storage/bulk — one batch-wide target
{ "action": "move", "items": ["…", "…"], "move_to_root": true }
```

### `POST /storage/{owner_id}/trash/purge`

Empties the caller's trash permanently (bytes **and** thumbnails, then the row).

```jsonc
200 { "data": { "deleted": 3, "failed": [{ "item_id": "…", "error": "…" }], "truncated": false } }
```

- Always 200 — a per-item failure appears in `failed[]` and never fails the request.
- Idempotent: repeated calls are no-ops; an item restored mid-purge survives.
- Only owner mismatch (403) or malformed ids (400) are non-200.
- A huge trash is purged a bounded number of pages per call: when `truncated: true`,
  more items remain — call again until it is `false`.

### Bulk trash and bulk restore

`POST /storage/bulk` now accepts `action: "trash"` and `action: "restore"` in
addition to `"delete"` and `"move"`. Per-item `{item_id, status, error}` results,
same shape as delete/move. Both are idempotent; `trash`/`restore` ignore any
`parent_id`/`move_to_root` target.

```jsonc
// POST /storage/bulk
{ "action": "trash",   "items": ["…", "…"] }
{ "action": "restore", "items": ["…", "…"] }
```

### `POST /storage/{owner_id}/trash/restore`

Restores every trashed item for the acting identity (the inverse of `trash/purge`).

```jsonc
200 { "data": { "restored": 3, "failed": [{ "item_id": "…", "error": "…" }], "truncated": false } }
```

Same contract as purge: always 200, per-item failures in `failed[]`, idempotent,
and `truncated: true` means more remain — call again until `false`.

## Behaviour changes to be aware of

- **Trashing a non-empty folder now returns 409 `FOLDER_NOT_EMPTY`** (previously allowed).
  Empty the folder first. This guarantees a trashed folder can be purged safely.
- **Deleted thumbnails:** hard delete, bulk delete, purge, and the hourly sweeper now
  remove the `_thumb` object too. Expect S3 delete events for thumbnails (already ignored
  by the worker).
- **Trash retention is exact 30 days** and enforced by the hourly sweeper, so bytes may
  disappear up to ~1 h after the 30-day mark. Show "deleted 30 days after trashing".
- **Response payloads** now include `download_url` and `thumbnail_state`; unknown fields
  should be tolerated (they are additive).

## Not changed

- Upload flow (`POST /storage/uploads` → presigned `PUT` → SQS indexing).
- Browse/timeline shape, cursor pagination, per-file signed URL model.
- `file_url` / `thumbnail_url` semantics, and the 6 h (owner) / 15 min (shared) URL TTLs.
- Error envelope `{"error":{"code","message","details","requestId"}}`.
