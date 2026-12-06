# Phase 2 — Multi-User Sharing (Draft Context)

> **Purpose:** This document preserves all design context and decisions from Phase 1
> so that a future agent can implement Phase 2 without repeating the research.
> Read the referenced files before implementing anything.
>
> **Status:** Draft. Formal spec (requirements → design → tasks) will be written when Phase 2 begins.

> ⚠️ **READ FIRST — "What Phase 1 Built" is aspirational, not actual.**
> The section below describes the *intended* Phase 1 end-state. At the time this
> draft was written, the Phase 1 spec (`./phase-1-single-user-storage/`) was written
> but its implementation tasks (T005–T024) were **not yet done** — the code lacks
> upload authorization, file/folder deletion, the ObjectRemoved SQS handler,
> BatchWriteItem, JWT local verification, and the GSI/item_type renames.
> Do not treat this draft's claims about Phase 1 as a status report.

## Reference Documents (read these first)

| Document | Location | Content |
|----------|----------|---------|
| Master AGENTS.md | `../AGENTS.md` | Architecture principles, tech stack, conventions |
| Storage AGENTS.md | `./AGENTS.md` | Service conventions, boundaries, Rust patterns |
| Storage CONTEXT.md | `./CONTEXT.md` | Domain glossary (ViewLink, ResourceId, File, Folder, etc.) |
| **Old spec (authoritative for Phase 2 item schemas)** | `./Docs/File Sharing Service - DynamoDB Technical Specification.md` | Full DynamoDB schema, all item types, GSIs, access patterns, use cases |
| Old spec — complete data model | `./Docs/Complete Data Model Example.md` | Example DynamoDB items for all users and item types |
| Old spec — Terraform | `./Docs/DynamoDB Terraform Configuration.md` | Reference Terraform for table + both GSIs |
| Phase 1 codebase | `./src/` | The implemented single-user system |
| Phase 1 spec | `./specs/phase-1-single-user-storage/` | Phase 1 requirements, design, tasks |

## What Phase 1 Built (starting point for Phase 2)

Phase 1 delivered a **single-user file storage service**. Every ViewLink carries `grant_id: "OWNER"` — only the resource owner can see their own files. The infrastructure for multi-user sharing (GSI2, ViewLink model, folder marker system) is fully built and working. Sharing is gated behind the `grant_id` field.

### Phase 1 feature set

- **Upload:** `POST /storage/uploads` validates paths/content-types, client PUTs files directly to CloudFront using signed cookies
- **File lifecycle:** S3 ObjectCreated → SQS → Lambda creates FILE item + owner ViewLinks + folder markers
- **File deletion:** API-led: `DELETE /storage/{user_id}/{file_path}` deletes DynamoDB rows, then calls S3 SDK `delete_object`. ObjectRemoved SQS handler provides idempotent cleanup.
- **Folder creation:** `POST /storage/folders` with path validation, parent existence checks, idempotent
- **Folder deletion:** `DELETE /storage/{user_id}/{folder_path}/` deletes empty folders (pure DynamoDB, no S3)
- **Folder browsing:** `GET /storage/{user_id}/{path}/` via GSI2, returns folders + files sorted by timestamp
- **File retrieval:** `GET /storage/{user_id}/{file_path}` returns file metadata (no signed URL — client uses CloudFront cookies)
- **CloudFront signed access:** `GET /storage/access` sets cookies scoped to `/{user_id}/*` for 1 hour
- **Health + OpenAPI docs**

### Phase 1 DynamoDB schema (post-refinements)

| Item Type | PK | SK | GSI2-PK | GSI2-SK | Notes |
|-----------|-----|------|---------|---------|-------|
| FILE | `USER#{owner_id}` | `FILE#{file_path}` | — | — | Base table only. Not projected to any GSI. |
| VIEW_LINK (file) | `USER#{viewer_id}` | `VIEWLINK#{owner_id}#FILE#{file_id}` | `VIEWER#{viewer_id}#FOLDER#{folder_prefix}` | `TYPE#FILE#{timestamp}#{media_type}#{file_id}` | `item_type = "VIEW_LINK"`. `grant_id = "OWNER"` in Phase 1. |
| VIEW_LINK (folder) | `USER#{viewer_id}` | `VIEWLINK#{owner_id}#FOLDER#{full_folder_path}` | `VIEWER#{viewer_id}#FOLDER#{parent_folder_prefix}` | `TYPE#FOLDER#{folder_name}#{owner_id}` | Folder names stored WITHOUT trailing slash. `resource_id` discriminates: starts with `FOLDER#`. |

**GSI2 (view-link-index):** Already built and used for folder browsing. Projects: `item_type, resource_id, owner_id, grant_id, created_date, name, folder_prefix, media_type, size_bytes`.

**GSI1 (grant-index):** NOT YET BUILT. Commented out in Terraform. Phase 2 must implement.

### Phase 1 design decisions carried forward

| Decision | Rationale | Impact on Phase 2 |
|----------|-----------|-------------------|
| **Cookies for all auth** (reads + writes) | Single mechanism, no per-file RSA signing overhead on GET-heavy hot path | Phase 2 grant management API uses same cookie auth. No signed URL generation in API responses. |
| **S3 keys = `{user_id}/{file_path}`** | Mirrors filesystem metaphor, matches API paths | Phase 2 doesn't change this. Recipients access files through CloudFront with their own cookies scoped to their user directory. |
| **API-led deletion** (DynDB first, S3 SDK second, SQS idempotent cleanup) | Synchronous UX, no race conditions with unique keys | Phase 2 extends: delete recipient ViewLinks on grant revocation, delete FILE grants on file deletion |
| **BatchWriteItem** (not TransactWriteItems) | Cheaper, no 4MB limit | Same pattern for Phase 2 batch operations |
| **`item_type = "VIEW_LINK"`** (single type) | Discriminate on `resource_id.starts_with("FOLDER#")` | Phase 2 SHARE_GRANT items use `item_type = "SHARE_GRANT"` |
| **GSI attribute naming with hyphens** | `GSI1-PK`, `GSI2-PK`, etc. | Phase 2 GSI1 must follow this |
| **Mock strict mode default = true** | Panics on unconfigured mock calls | Phase 2 tests extend existing mocks |
| **JWT local verification** | Firebase JWKS cached in memory at startup, `AppState` | Required for http feature, applies to all endpoints including Phase 2 grant APIs |
| **5 GB file size limit** | Matches S3 single-PUT max | Same for Phase 2 |
| **No S3 versioning** | True deletes, simpler event model | Same for Phase 2 |
| **Error context in HTTP details** | 4xx errors include validation reason in `details` field | Phase 2 endpoints follow same pattern |

## What Phase 2 Must Build

### Core concept

Phase 2 adds multi-user sharing. An owner can grant another user access to a folder (PREFIX grant) or a single file (FILE grant). Recipients browse shared content through the same GSI2 query pattern used for owned content — zero conditional logic.

### New DynamoDB item type: SHARE_GRANT

See the old spec §2.2 for complete attribute tables and examples. Summary:

| Attribute | PREFIX grant | FILE grant |
|-----------|-------------|------------|
| `PK` | `USER#{owner_id}` | `USER#{owner_id}` |
| `SK` | `GRANT#{recipient_id}#{grant_id}` | `GRANT#{recipient_id}#{grant_id}` |
| `item_type` | `SHARE_GRANT` | `SHARE_GRANT` |
| `grant_type` | `PREFIX` | `FILE` |
| `grant_id` | UUID | UUID |
| `owner_id` | Owner | Owner |
| `recipient_id` | Recipient | Recipient |
| `permissions` | `READ` or `READ/WRITE` | `READ` or `READ/WRITE` |
| `prefix` | `"media/photos/"` | — |
| `resource_id` | — | File UUID |
| `file_path` | — | Full file path |
| `created_date` | Timestamp | Timestamp |
| `GSI1-PK` | `ACCESS#{recipient_id}` | `ACCESS#{recipient_id}` |
| `GSI1-SK` | `GRANT#{owner_id}#{prefix}` | `GRANT#{owner_id}#FILE#{resource_id}` |

### New GSI: GSI1 (grant-index)

| Attribute | Value |
|-----------|-------|
| Name | `grant-index` |
| PK | `GSI1-PK` |
| SK | `GSI1-SK` |
| Projection | INCLUDE: `grant_id, grant_type, owner_id, permissions, folder_prefix, resource_id, file_path, created_date` |

Powers the "Shared With Me" view: `Query(GSI1-PK = "ACCESS#{recipient_id}")`.

### New API endpoints

| Method | Path | Purpose | Old spec ref |
|--------|------|---------|-------------|
| `POST` | `/storage/grants` | Create a PREFIX or FILE grant | §4.2.5 |
| `GET` | `/storage/grants?filter=owned\|received` | List grants (by owner or recipient) | §4.2.6 |
| `GET` | `/storage/grants/{grant_id}` | Get grant details | §4.2.7 |
| `DELETE` | `/storage/grants/{grant_id}` | Revoke a grant | §4.2.8 |

### Grant creation logic

**PREFIX grant:**
1. Validate recipient exists, owner owns the prefix
2. Write SHARE_GRANT item
3. Query all FILE items under the prefix (base table, `begins_with(SK, "FILE#{prefix}")`)
4. Create file ViewLinks for recipient (batch write, `grant_id` = the grant's UUID)
5. Create folder marker ViewLinks for recipient (all ancestor folders of the prefix)

**FILE grant:**
1. Validate recipient exists, owner owns the file
2. Write SHARE_GRANT item
3. Create a single file ViewLink for recipient (no folder markers — recipient can't browse parent folder)

### Grant revocation logic

1. Verify caller is grant owner
2. For PREFIX: query + delete all recipient ViewLinks under the prefix
3. For FILE: delete the single recipient ViewLink
4. Delete the SHARE_GRANT item
5. Return 204

### SQS handler extensions

When a file is uploaded (ObjectCreated), the handler must:
1. Create owner ViewLinks (already works — Phase 1)
2. Query for PREFIX grants matching the file's folder prefix → create recipient file ViewLinks
3. Query for FILE grants matching the file's path → create recipient file ViewLinks
4. Create folder marker ViewLinks for recipients (same ancestor logic, per recipient)

When a file is deleted (ObjectRemoved), the handler must also:
1. Delete all ViewLinks for the file (owner + all recipients)
2. Delete any FILE grants referencing this file (PREFIX grants persist)

### Permission validation

Access is proven by ViewLink existence. `validate_file_access(user_id, owner_id, file_id)` checks:
```rust
PK = USER#{user_id} AND SK = VIEWLINK#{owner_id}#FILE#{file_id}
```
If the item exists, access is granted. The `grant_id` attribute identifies which grant authorized it. No separate grant query needed.

For write operations (upload to shared folder, delete shared file), check the grant's `permissions` field for `READ/WRITE`.

### "Shared With Me" view

Query GSI1: `GSI1-PK = "ACCESS#{user_id}"`. Returns all SHARE_GRANT items. The UI groups PREFIX grants as browsable folders and FILE grants as standalone files.

### Multi-owner merged folders

When multiple owners share folders with the same name, browsing the folder via GSI2 returns folder markers from all contributing owners. The API returns these as-is. The client merges same-named folders for display. This requires zero server-side changes — GSI2 handles it natively.

## Phase 1 → Phase 2: What Changes

| Component | Phase 1 | Phase 2 change |
|-----------|---------|----------------|
| `handle_file_created` (SQS) | Creates owner ViewLinks only | Also queries grants, creates recipient ViewLinks |
| `put_file_and_view_links` | Accepts file + ViewLinks slice | Same interface, longer slice (owner + recipients) |
| `ViewLink` model | `grant_id: "OWNER"` | Also `grant_id: UUID` (from SHARE_GRANT) |
| `find_view_links_by_folder` | Queries GSI2 for owner | Same query, works for any viewer (owner or recipient) |
| `get_file` | Queries base table by owner PK | Recipients don't use this — they access files via ViewLink + CloudFront cookies |
| `DynamoDbRepositoryTrait` | 5 methods | Add grant CRUD methods, recipient ViewLink methods |
| Terraform DynamoDB | GSI2 only | Add GSI1 (uncomment existing block) |
| `AppState` | DynamoDB + S3 + SQS + CloudFront | Same, no new dependencies |

**No schema migrations needed.** The Phase 1 schema supports Phase 2 natively. `grant_id` already exists on ViewLinks. `owner_id` is already distinct from `viewer_id`. GSI2 already works for non-owner viewers.

## Identity-keyed migration (2026-12-03)

> Locked decisions recorded by `specs/identity-keyed-storage/`. Phase 2 must build on these;
> they are not open for re-litigation when the Phase 2 spec is written.

Phase 1 was implemented keyed on the JWT `user_id` (the Firebase **Principal** UID). This
migration moves every Storage resource to key on the **Identity** ID instead and shrinks the
authorization surface to exactly two branches.

### Locked decisions

| Decision | Record |
|----------|--------|
| **identity-scoped sharing** | Sharing grants are keyed on Identity IDs, never Principal UIDs. `recipient_id` and `viewer_id` are **Identity IDs**. |
| **owner-scoped URL** | The URL form is `/storage/{owner_id}/{path}` where `owner_id` is an Identity ID (UUID). There is no Principal in any URL. |
| **two-branch authorization** | Access is granted when `acting_identity == owner_id` (owner, full access) **OR** a matching `SHARE_GRANT` exists (scoped access). Nothing else grants access. |
| **permissions** | Only `READ/READ_WRITE` are modeled. No separate permission levels beyond these two. |
| **viewer role deferred** | The `viewer` Identity role is **deferred**: Storage does not require or interpret it. Storage reads exactly one role string, `"owner"`. |
| **roles Storage never interprets** | Storage never interprets `admin` or `viewer` roles. An admin acting as a non-owned Identity is denied (403), exactly like any other non-owner. |
| **deferred access kinds** | `owner-transfer`, `editor`, and `commenter` grants are deferred out of Phase 2 scope. |

### Open Phase 2 question — signed-cookie cross-owner access (NOT solved)

CloudFront signed cookies are scoped to a single directory (`/{owner_id}/*`). That makes
cross-owner access through the grant branch impossible with today's cookie model: a recipient's
cookies cannot read the owner's directory. Phase 2 must choose one of:

1. **Per-owner cookies** — mint one cookie set per owner whose grants the recipient holds.
2. **Per-file signed URLs** — sign each shared file URL individually instead of a directory scope.

This is recorded as an **open Phase 2 question**, deliberately unsolved here. See also
`TODO.md` item 17.

### What this means for the Phase 2 plan above

- `SHARE_GRANT.PK` is `USER#{owner_id}` with owner and recipient both **Identity** IDs.
- GSI1 (`ACCESS#{recipient_id}`) is queried with an **Identity** ID.
- Grant endpoints take an owner Identity ID and are authorized by the same `owner | grant`
  two-branch rule as the file routes.
- The `grant_id` on recipient ViewLinks still identifies the authorizing `SHARE_GRANT`.

## Open Decisions (to resolve in Phase 2 spec)

1. **Grant expiration:** Should grants have an optional expiry time?
2. ~~**READ vs READ/WRITE permissions:** Implement both or READ-only for MVP?~~ **Resolved:** `READ/READ_WRITE` only (see *Identity-keyed migration*).
3. **Async vs sync grant revocation:** Build sync first, async later?
4. **Grant email notifications:** Should the system notify recipients when they receive a share?
5. **Recipient upload to shared folder:** How does READ/WRITE work with S3 key = `{owner_id}/{file_path}`?

## DynamoDB Design Verification

The design was reviewed against AWS best practices and found sound for all Phase 1 + Phase 2 access patterns. No anti-patterns. Key findings:

- **No hot partition risk:** GSI2 partitioned by viewer+folder, GSI1 by recipient
- **Sparse indexes correct:** FILE items don't propagate to GSI2, SHARE_GRANTs only to GSI1
- **All queries single-operation:** No scans, no cross-partition queries
- **Projections efficient:** All response fields projected, no base table fetches
- **Item sizes well under limits:** ViewLinks ~200 bytes, FILE items ~1KB
