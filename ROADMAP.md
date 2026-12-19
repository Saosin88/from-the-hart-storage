# Storage v2 — Roadmap & Deferred Work

> **Read this to learn what is NOT done yet, and why.**
> For what *is* done: `README.md` (current state) → `specs/storage-v2/` and `specs/storage-hardening/` (requirements → design → tasks).
> Resolved items are not listed here — they live in the specs, ADRs, and git history. Do not re-litigate decisions recorded here unless the referenced ADR is explicitly reopened.
>
> Status vocabulary: **OPEN** · **PARTIAL** · **DEFERRED**.

## Current state (one paragraph)

storage-v2 + storage-hardening are implemented and green (366 tests, clippy `-D warnings`, fmt). It is a **single-user** file & media domain built on a **sharing-ready** schema: canonical `ITEM` records (stable UUID `item_id`, adjacency-list `parent_id`), `GRANT` + `INTENT` records, 4 GSIs (children / media / shared-with-me / trash), upload via presigned S3 `PUT` + intent records, browse/detail/timeline (capture-date sort), delete/trash/restore, rename/move (O(1)), bulk ops, batch signing, metadata extraction (image/audio/PDF), WebP thumbnails with a persisted `thumbnail_state`, a deterministic hourly trash **sweeper**, MIME allowlist + `nosniff`, service-derived `download_url`, and uniform **per-file** signed URLs (no directory cookie). S3 keys are flat and immutable (`{owner_id}/{item_id}`); the logical name/hierarchy live only in DynamoDB.

---

## Deferred / unimplemented (in priority order)

### 1. Multi-user sharing (Phase 2) — the next big feature

**Status:** OPEN — schema ready, feature not built; no migration needed (sharing is additive).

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
- **Roles Storage interprets** are exactly one: `"owner"`. `viewer`, `admin`, `editor`, `commenter`, and owner-transfer are **not in scope** — Storage reads only `"owner"`.

**Open decisions (resolve in the Phase 2 spec):**
- Grant expiration — optional expiry time?
- Sync vs async grant revocation — we lean **sync** (revocation is already a single delete; no cascade).
- Grant email notifications to recipients.
- Recipient-upload semantics: quota accounting for a collaborator's upload, and what happens to the uploader's own file if their grant is later revoked (uploader still owns it, but the shared folder's owner may no longer see it).
- k-way merge fan-out: bounded to `N ≤ 3` (family sharing). Beyond that, materialize a per-viewer media feed via DynamoDB Streams — this is the documented escape hatch, not something to build now.

### 2. Video metadata + poster frames

**Status:** DEFERRED (needs `ffmpeg`).

**What already works:** `MediaType::Video` exists; video items appear in the media index/timeline and browse/filter correctly — they just carry no extracted metadata and no poster frame.

**Reasoning:** `ffmpeg` (ffprobe + frame decode) is the *only* comprehensive cross-format option; it's a heavy binary. Pure-Rust alternatives are insufficient: `lofty` is audio-only, the `mp4` crate is mp4/mov-only. Deferred to keep v1 pure-Rust and lightweight. (Decision: "option A — defer fully".)

**What to build:** bundle `ffmpeg`; add `MediaMetadata::Video` (duration, resolution, codec); add a `VideoMetadataExtractor`; generate poster frames in the existing thumbnail worker. Same bounded-resource pattern as thumbnails (size/time ceilings).

### 3. Multipart upload (files > 5 GB)

**Status:** DEFERRED.

**Reasoning:** single PUT covers ≤ 5 GB (`MAX_SINGLE_PUT_BYTES`); the > 5 GB case is essentially video, which is already deferred. When needed: presigned PUT per part (the intent record already keys one `item_id`; multipart is an S3-level detail).

### 4. Recursive folder delete

**Status:** DEFERRED.

Folder delete is empty-only — `DELETE` on a non-empty folder returns `409 FOLDER_NOT_EMPTY`; the UI must delete/move children first. Reopen only if a "delete folder and contents" UX becomes essential.

**Reasoning:** matches the "empty detection" requirement; recursive delete is a cascade we deliberately avoided (it would be a recursive walk on the children GSI, not a single op).

---

## Maintenance / housekeeping

### 5. Config loading is hand-rolled

**Status:** OPEN

Manual env var parsing in `src/config.rs` was a quick fix. Needs a proper solution.

**Plan:**
- Find a config crate or pattern that supports single-underscore env var names (`APP_CLOUDFRONT_KEY_PAIR_ID`)
- Or write a custom derive macro
- Maintain backward compatibility with all existing env vars

---

## Where the full reasoning lives

| What | Where |
|------|-------|
| Locked decisions D1–D11 | `specs/storage-v2/requirements.md` §2 |
| ADRs (stable id, grants, per-file URLs, uploader-owns) | `../../docs/adr/0006-stable-item-id-flat-s3-keys.md`, `0007-grants-not-viewlinks.md`, `0008-per-file-signed-urls.md`, `0009-uploader-owns.md` (workspace-level `docs/adr/`) |
| Full data model + API design | `specs/storage-v2/design.md` |
| Implementation drift notes | `specs/storage-v2/tasks.md` → "Implementation Notes & Spec Drift" |
| Website integration | `specs/storage-v2/website-handover.md` |
| Hardening decisions (sweeper vs streams, WebP, Standard-IA, TTL scope, allowlist, `download_url`) | `specs/storage-hardening/requirements.md` §2 (L1–L14) |
| Hardening implementation drift, review and coverage notes | `specs/storage-hardening/tasks.md` → "Implementation Notes" |
| Website hand-over for the hardening changes | `specs/storage-hardening/website-handover.md` |

> The old `specs/archive/phase_2_draft.md` describes the **rejected** ViewLink/path-key design. It is preserved for history only — the decisions above supersede it.
