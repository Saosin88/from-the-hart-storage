# Storage v2 — Roadmap & Deferred Work

> **Read this to learn what is NOT done yet, and why.**
> For what *is* done: `README.md` (current state) → `specs/storage-v2/` and `specs/storage-hardening/` (requirements → design → tasks).
> This file is the single source of truth for deferred features, future work, and the reasoning behind both. Do not re-litigate decisions recorded here unless the referenced ADR is explicitly reopened.

## Current state (one paragraph)

storage-v2 + storage-hardening are implemented and green (366 tests, clippy `-D warnings`, fmt). It is a **single-user** file & media domain built on a **sharing-ready** schema: canonical `ITEM` records (stable UUID `item_id`, adjacency-list `parent_id`), `GRANT` + `INTENT` records, 4 GSIs (children / media / shared-with-me / trash), upload via presigned S3 `PUT` + intent records, browse/detail/timeline (capture-date sort), delete/trash/restore, rename/move (O(1)), bulk ops, batch signing, metadata extraction (image/audio/PDF), WebP thumbnails with a persisted `thumbnail_state`, a deterministic hourly trash **sweeper**, MIME allowlist + `nosniff`, service-derived `download_url`, and uniform **per-file** signed URLs (no directory cookie). S3 keys are flat and immutable (`{owner_id}/{item_id}`); the logical name/hierarchy live only in DynamoDB.

---

## Deferred / unimplemented (in priority order)

### 1. Multi-user sharing (Phase 2) — the next big feature

**Status:** schema 100% ready, feature not built. No migration needed — sharing is additive.

**Already done (do not rebuild):**
- `GRANT` records (`OWNER#{owner_id}` / `GRANT#{grant_id}`) — see `design.md` §4.3.
- `shared-with-me-index` (GSI3) — "grants received".
- Owner-agnostic children index (`PARENT#{parent_id}`) — required by uploader-owns.
- `media-index` (GSI2) — enables a full-library share merged into the timeline.
- "Uploader owns" semantics end-to-end.

**Not built (the Phase 2 work):**
- Grant CRUD endpoints (`POST`/`GET`/`DELETE /storage/grants`).
- Recipient "Shared with me" UI/UX.
- Cross-owner browse: recipient browses the owner's folder/file, gated by a **grant check at read time**.
- `READ` vs `READ_WRITE` enforcement on writes (upload into a shared folder).
- Full-library share merged into the recipient's timeline (read-time k-way merge).

**Locked decisions (do NOT re-litigate):**
- **Grants over materialized ViewLinks** (ADR-0007) — O(1) revoke, no per-recipient write amplification, no cascade. The old ViewLink/GSI2-per-viewer model was explicitly rejected.
- **Uniform per-file signed URLs** (ADR-0008) — this *resolves* the old "cross-owner signed access" problem: recipients receive per-file signed URLs (scoped `/{owner}/{item_id}`), so no directory cookie and no new signing mechanism is needed for sharing.
- **"Uploader owns"** (ADR-0009) — a collaborator's upload is owned by the *uploader*; `owner_id` = uploader, `parent_id` = the shared folder, S3 key = `{uploader}/{item_id}`.
- **Share scopes** are exactly three: `LIBRARY` (merges into the timeline), `FOLDER` (appears in "Shared with me", browsed as a folder), `FILE` (single file).
- **Permissions** are exactly `READ` / `READ_WRITE`. No other levels.
- **Roles Storage interprets** are exactly one: `"owner"`. `viewer`, `admin`, `editor`, `commenter`, and owner-transfer are **deferred out of scope** — Storage reads only `"owner"`.

**Open decisions (resolve in the Phase 2 spec):**
- Grant expiration — optional expiry time?
- Sync vs async grant revocation — we lean **sync** (revocation is already a single delete; no cascade).
- Grant email notifications to recipients.
- Recipient-upload semantics: quota accounting for a collaborator's upload, and what happens to the uploader's own file if their grant is later revoked (uploader still owns it, but the shared folder's owner may no longer see it).
- k-way merge fan-out: bounded to `N ≤ 3` (family sharing). Beyond that, materialize a per-viewer media feed via DynamoDB Streams — this is the documented escape hatch, not something to build now.

### 2. Video metadata + poster frames

**Status:** deferred (needs `ffmpeg`).

**What already works:** `MediaType::Video` exists; video items appear in the media index/timeline and browse/filter correctly — they just carry no extracted metadata and no poster frame.

**Reasoning:** `ffmpeg` (ffprobe + frame decode) is the *only* comprehensive cross-format option; it's a heavy binary. Pure-Rust alternatives are insufficient: `lofty` is audio-only, the `mp4` crate is mp4/mov-only. Deferred to keep v1 pure-Rust and lightweight. (Decision: "option A — defer fully".)

**What to build:** bundle `ffmpeg`; add `MediaMetadata::Video` (duration, resolution, codec); add a `VideoMetadataExtractor`; generate poster frames in the existing thumbnail worker. Same bounded-resource pattern as thumbnails (size/time ceilings).

### 3. Multipart upload (files > 5 GB)

**Status:** deferred. Single PUT covers ≤ 5 GB (`MAX_SINGLE_PUT_BYTES`).

**Reasoning:** the > 5 GB case is essentially video, which is already deferred. When needed: presigned PUT per part (the intent record already keys one `item_id`; multipart is an S3-level detail).

### 4. Recursive folder delete

**Status:** out of scope. Folder delete is empty-only — `DELETE` on a non-empty folder returns `409 FOLDER_NOT_EMPTY`; the UI must delete/move children first.

**Reasoning:** matches the "empty detection" requirement; recursive delete is a cascade we deliberately avoided. Reopen only if a "delete folder and contents" UX becomes essential (it would be a recursive walk on the children GSI, not a single op).

### 5. Server-side search

**Status:** deferred. Filename search is **client-side** over already-loaded pages; there is **no search endpoint**.

**Reasoning:** DynamoDB has no native full-text search (D11). At ~20k items, client-side filtering suffices. **OpenSearch** (DynamoDB zero-ETL) is the documented path if server-side search is ever required.

### 6. Albums (many-to-many collections)

**Status:** future; not designed.

**Reasoning:** albums are a *many-to-many* relationship (a photo can be in multiple albums), unlike folders (one-to-many via `parent_id`). It's an additive pattern — an `ALBUM#{album_id}` → `#{item_id}` membership index — fully compatible with the current schema. Build only when asked.

### 7. Permanently out of scope (for this service)

- ML features: face/object recognition, "memories", auto-curation.
- Storage quotas (not enforced server-side).
- Content dedup (keys are random UUIDs, not content-hashes).
- Public/unauthenticated sharing links.

### 8. Download filenames (no `Content-Disposition`)

**Status:** ✅ RESOLVED (storage-hardening). `ItemSummary`/`ItemDetail` now emit `download_url` — the signed `file_url` with `&response-content-disposition=` appended (RFC 5987, sanitized, same signature, zero extra RSA signatures). The website must use it verbatim; see `specs/storage-hardening/website-handover.md`.

<details><summary>Original analysis (kept for the reasoning)</summary>

S3 keys are extensionless by design (`{owner_id}/{item_id}`, ADR-0006) and no `Content-Disposition` is set, so navigating to a `file_url` saves the file under its UUID with no extension. The HTML `download` attribute cannot fix this — it is ignored for cross-origin URLs, and `dev-storage.fromthehart.tech` is a different origin from the site.

**Options:**
- **Client-side:** `fetch` the signed URL → `blob` → `URL.createObjectURL` → download using `item.name`. Requires CORS on the CDN origin — see the decision below.
- **CDN:** a CloudFront Function that sets `Content-Disposition` from a query param. No CORS involved. The cache policy's `query_string_behavior = "allExcept"` puts non-signature params in the cache key, so this costs one cache entry per filename (stable per item, so acceptable).

**Decision (2026-12-06):** no work now — settle it in the website spec. Measured on dev: the distribution's cache policy forwards no headers (`header_behavior = "none"`) and there is no `ResponseHeadersPolicy`, so signed object responses carry **no `Access-Control-Allow-Origin`**. A `fetch()` → blob download therefore needs a policy *and* `Origin` added to the cache key (otherwise one origin's CORS header is cached and served to another); a CDN Function needs neither. `<img>`, `<video>` and top-level navigation already work.

</details>

### 9. Client-declared `Content-Type` is trusted (stored-XSS surface)

**Status:** ✅ RESOLVED (storage-hardening). `normalize_content_type` enforces an exact-match allowlist at `POST /storage/uploads` (everything else → `application/octet-stream`, bound into the presigned PUT as a signed condition), and a CloudFront `ResponseHeadersPolicy` sets `X-Content-Type-Options: nosniff` on the default behavior. The third mitigation below — `Content-Disposition: attachment` for non-media — was **not** added: downloads are forced to attachment via `download_url` (item 8), while inline `<img>`/`<video>` playback keeps working.

The intent's `content_type` is bound into the presigned PUT and lands in S3 object metadata; `service/file/index.rs` prefers `HeadObject` over the intent but never validates the value. An upload declared `text/html` is served as HTML from `dev-storage.fromthehart.tech` — stored XSS on the CDN origin. Blast radius is currently bounded (that origin holds no cookies and nothing else runs on it) but grows as soon as another consumer — a native app, an embed — trusts the domain.

**Mitigations:**
- Whitelist/normalise `content_type` at `POST /storage/uploads` (MIME allowlist, default `application/octet-stream`).
- CloudFront `ResponseHeadersPolicy` with `X-Content-Type-Options: nosniff`, plus `Content-Disposition: attachment` for anything that is not image/audio/video/PDF.

**Original decision (2026-12-06, superseded):** mitigations deferred until Phase 2 sharing. Today the only uploader is the owner and the CDN origin holds no cookies or other authority, so there is no attacker path — the risk is theoretical until a recipient can upload into a shared folder ("uploader owns" means their bytes are served from this same domain). Normalise-vs-allowlist is still open. Whatever is chosen, do **not** use `text/directory` — that is vCard (RFC 2425, superseded by RFC 6350), not directories.

---

## Open defects & API gaps

Found by the 2026-12-06 dev end-to-end run. Each is a decision or a small change, not a redesign.

### 10. No way to move an item back to the library root

**Status:** ✅ RESOLVED (storage-hardening). `PATCH /storage/{owner_id}/{item_id}` and bulk move accept `move_to_root: true` (mutually exclusive with `parent_id` → 400); the service maps it to `ROOT#{acting_identity}`, so the client never builds the synthetic key. The example below records the old 404.

`PATCH /storage/{owner_id}/{item_id}` validates `parent_id` by loading it as an ITEM (`service/file/rename.rs`), so only real folder ids are accepted. `ROOT#{owner_id}` is a synthetic partition key, not a row, so it returns 404. Upload and folder create express "root" by *omitting* `parent_id`, which PATCH cannot do (`null` there means "don't change the parent") — so a moved file is stuck in that folder permanently. `POST /storage/bulk` with `action: "move"` inherits the same limitation.

Verified against dev on 2026-12-06: `PATCH` with `parent_id: "ROOT#<acting_identity>"` → `404 NOT_FOUND`.

**Options:**
- Accept the literal `ROOT#{acting_identity}` in `parent_id`, validating that the suffix equals the caller's identity. Top-level items already report that exact value in `parent_id`, so the client can round-trip what it reads.
- A sentinel such as `"parent_id": "/"` — opaque, needs documenting.
- Make `parent_id: null` mean root — conflicts with its current "unchanged" meaning; rejected.

**Recommendation:** accept `ROOT#{acting_identity}`. It adds one branch in `rename`, and the value is already on the wire.

### 11. No way to empty the trash — add `POST /storage/{owner_id}/trash/purge`

**Status:** ✅ RESOLVED (storage-hardening). The endpoint returns `{data:{deleted, failed:[{item_id,error}]}}`, always 200 (per-item failures never fail the request), idempotent, and row-deletes are conditional on `trash = true` so a concurrently restored item survives. The hourly sweeper uses the same primitive for the 30-day window.

Trashing is soft (30-day TTL) and `DELETE` hard-deletes one item, but there is no bulk purge: a client must read `GET /storage/{owner_id}/trash` and issue one request per item — and `DELETE` is currently blocked at the gateway (gateway roadmap item 1). A trashed item's detail also 404s, so the trash listing is the only source of ids.

**To build:** `POST /storage/{owner_id}/trash/purge` → hard-deletes every trashed item owned by the acting identity (S3 object first, then the row, matching `hard_delete`), returns `{data:{deleted:n, failed:[{item_id,error}]}}`. Server-side iteration over the trash GSI, idempotent, bounded per page. Being a POST it is unaffected by gateway item 1.

### 12. Folders report an empty `content_type` on the wire

**Status:** ✅ RESOLVED (storage-hardening). `content_type` is `Option<String>` + `skip_serializing_if` on both DTOs and absent for folders; `kind` is the discriminator, as recommended below.

`ItemSummary`/`ItemDetail` serialise `content_type: ""` for folders (`Item::new_folder` stores an empty string). An empty value is not a valid media type, and strict clients that parse it will complain. Clients should branch on `kind`.

**There is no IANA-registered media type for a filesystem directory.** `text/directory` is *not* it — RFC 2425 defines it for vCard/LDAP directory information, superseded by RFC 6350 (`text/vcard`). Only unofficial conventions exist:
- `inode/directory` — freedesktop.org Shared MIME-info Database; what Linux desktops and `xdg-mime` report.
- `application/x-directory` — what object-storage tooling expects (s3fs-fuse, sftpgo, Apache Arrow); the `x-` prefix correctly marks it unofficial. `httpd/unix-directory` is Apache's alias.

**Options:** omit the field for folders (`Option<String>` + `skip_serializing_if`, mirroring `thumbnail_url`), or emit `application/x-directory`.

**Recommendation:** omit. `kind` is the discriminator; a synthetic MIME type on every folder payload is noise. Fall back to `application/x-directory` only if a consumer needs a non-null field.

### 13. Audio metadata is read from the first 512 KB only

**Status:** ✅ RESOLVED (storage-hardening). Audio takes the whole-object read that PDFs already had (`PDF_METADATA_MAX_BYTES`, 50 MB), so tail-indexed tags (ID3v1, some M4A) are captured; images stay head-only. Extraction is still non-fatal.

`METADATA_HEAD_BYTES` (512 KB) is read for images and audio, and `lofty` probes only those bytes. Formats that keep tags or headers at the *end* of the file (ID3v1-only MP3s, some M4A/MP4 containers, tail indexes) yield no duration or tags, and the item is indexed with `media_metadata: null`. Extraction failure is non-fatal by design.

Verified against dev on 2026-12-06: a 1 s WAV yields `{type:"audio",duration_ms:1000}`; a video yields no metadata (deferred, see item 2).

**If this ever bites** (large files with trailing tags): range-read the tail as well, or give audio the whole-object read that PDFs already have (`PDF_METADATA_MAX_BYTES`, 50 MB).

---

## Maintenance / housekeeping

### AWS provider upgrade — clear the premature `hash_key`/`range_key` deprecation warnings

**Status:** ✅ RESOLVED (storage-hardening). Provider 6.20.0 did indeed reject `key_schema` in `global_secondary_index` (verified); **6.75.0** accepts it, so `terraform/dev/.terraform.lock.hcl` was bumped and every GSI now uses `key_schema` blocks. `terraform validate` is clean with **zero** deprecation warnings. The table's own primary key stays inline — `aws_dynamodb_table` has no table-level `key_schema` block even in 6.75.0.

**What was done:**
1. `terraform init -upgrade` in `terraform/dev/` — bumps `registry.terraform.io/hashicorp/aws` in `.terraform.lock.hcl` to a version that supports GSI `key_schema` blocks.
2. In `terraform/modules/dynamodb/main.tf`, replace each GSI's inline `hash_key`/`range_key` with:
   ```hcl
   key_schema {
     attribute_name = "GSI1PK"
     key_type       = "HASH"
   }
   key_schema {
     attribute_name = "GSI1SK"
     key_type       = "RANGE"
   }
   ```
   (one pair per GSI: GSI1…GSI4).
3. Remove the "premature deprecation" comment in that file (it only applies to 6.20.0).
4. Reverse the three notes that currently say "inline is forced": `from-the-hart-storage/AGENTS.md` (Terraform convention), parent `AGENTS.md` (decision-log entry), and `specs/storage-v2/tasks.md` (Spec Drift note) — they should now say `key_schema` blocks are the syntax.
5. Verify: `terraform validate` and `terraform plan` clean, no deprecation warnings.

**Note on the plan step:** `terraform plan` needs live AWS creds plus the `terraform_remote_state` data source, so validation ran against a scratch root that instantiates the changed modules (clean, 0 warnings). Run the plan in CI with creds before applying.

---

## Where the full reasoning lives

| What | Where |
|------|-------|
| Locked decisions D1–D11 | `specs/storage-v2/requirements.md` §2 |
| ADRs (stable id, grants, per-file URLs, uploader-owns) | `../../docs/adr/0006-stable-item-id-flat-s3-keys.md`, `0007-grants-not-viewlinks.md`, `0008-per-file-signed-urls.md`, `0009-uploader-owns.md` (workspace-level `docs/adr/`) |
| Full data model + API design | `specs/storage-v2/design.md` |
| Implementation drift notes | `specs/storage-v2/tasks.md` → "Implementation Notes & Spec Drift" |
| Website integration | `specs/storage-v2/website-handover.md` (and `~/Desktop/storage-v2-website-handover.md`) |
| Hardening decisions (sweeper vs streams, WebP, Standard-IA, TTL scope, allowlist, `download_url`) | `specs/storage-hardening/requirements.md` §2 (L1–L14) |
| Hardening implementation drift, review and coverage notes | `specs/storage-hardening/tasks.md` → "Implementation Notes" |
| Website hand-over for the hardening changes | `specs/storage-hardening/website-handover.md` |

> The old `specs/archive/phase_2_draft.md` describes the **rejected** ViewLink/path-key design. It is preserved for history only — the decisions above supersede it.
