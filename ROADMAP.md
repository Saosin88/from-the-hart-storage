# Storage v2 — Roadmap & Deferred Work

> **Read this to learn what is NOT done yet, and why.**
> For what *is* done: `README.md` (current state) → `specs/storage-v2/` (requirements → design → tasks).
> This file is the single source of truth for deferred features, future work, and the reasoning behind both. Do not re-litigate decisions recorded here unless the referenced ADR is explicitly reopened.

## Current state (one paragraph)

storage-v2 is implemented and green (294 tests, clippy `-D warnings`, fmt). It is a **single-user** file & media domain built on a **sharing-ready** schema: canonical `ITEM` records (stable UUID `item_id`, adjacency-list `parent_id`), `GRANT` + `INTENT` records, 4 GSIs (children / media / shared-with-me / trash), upload via presigned S3 `PUT` + intent records, browse/detail/timeline (capture-date sort), delete/trash/restore, rename/move (O(1)), bulk ops, batch signing, metadata extraction (image/audio/PDF), image thumbnails, and uniform **per-file** signed URLs (no directory cookie). S3 keys are flat and immutable (`{owner_id}/{item_id}`); the logical name/hierarchy live only in DynamoDB.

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

---

## Maintenance / housekeeping

### AWS provider upgrade — clear the premature `hash_key`/`range_key` deprecation warnings

**Status:** open. `terraform validate` passes; the warnings are harmless noise.

**Why it's here:** AWS provider **6.20.0** marks `hash_key`/`range_key` on `global_secondary_index` as deprecated ("Use `key_schema` instead") but does **not** yet support `key_schema` blocks there — so inline `hash_key`/`range_key` is the *only* working syntax. This is a known transitional bug, corrected in later provider versions.

**To clear the warnings** (do as one deliberate change, with AWS creds available):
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

---

## Where the full reasoning lives

| What | Where |
|------|-------|
| Locked decisions D1–D11 | `specs/storage-v2/requirements.md` §2 |
| ADRs (stable id, grants, per-file URLs, uploader-owns) | `docs/adr/0006-stable-item-id-flat-s3-keys.md`, `0007-grants-not-viewlinks.md`, `0008-per-file-signed-urls.md`, `0009-uploader-owns.md` |
| Full data model + API design | `specs/storage-v2/design.md` |
| Implementation drift notes | `specs/storage-v2/tasks.md` → "Implementation Notes & Spec Drift" |
| Website integration | `specs/storage-v2/website-handover.md` (and `~/Desktop/storage-v2-website-handover.md`) |

> The old `specs/archive/phase_2_draft.md` describes the **rejected** ViewLink/path-key design. It is preserved for history only — the decisions above supersede it.
