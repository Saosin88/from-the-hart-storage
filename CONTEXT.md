# From The Hart Storage — Domain Glossary

> Canonical terms specific to the storage service. Extends [master CONTEXT.md](../CONTEXT.md).
> Code conventions: [AGENTS.md](./AGENTS.md).

---

## Resources

### ViewLink

A permission-granted projection of a file or folder visible to a specific viewer. The central access-control record in the storage domain. Each ViewLink pairs a viewer with a resource (a **File** or **Folder**) and a grant indicating the access level. `viewer_id` and `owner_id` are **Identity** IDs, never Principal UIDs. Today all ViewLinks carry an owner grant (`grant_id: "OWNER"`, `viewer_id == owner_id`) — sharing is not yet implemented.

- _Avoid:_ "storage item" (website-side name)
- _Relationships:_ A **ViewLink** references exactly one **File** or **Folder** (via **ResourceId**).
  A **File** or **Folder** may be visible to zero or more viewers via **ViewLink**s.

---

## Storage Objects

### File

A stored file with associated metadata. The source of truth for file data. Never exposed directly to clients — always projected through a **ViewLink** first.

- _Avoid:_ "S3 object", "upload" (implementation detail)
- _Relationships:_ A **File** is owned by exactly one **Identity**: `owner_id` holds the Identity ID (UUID).
  A **File** produces exactly one owner **ViewLink** and zero or more ancestor-folder **ViewLink**s when created.
  A **File** belongs to exactly one **Folder** (or root).

### Folder

A virtual container within a user's storage namespace. A metadata-only entry, not a stored object. Must end with `/`, must not start with `/`, must not contain `//`, `.`, or `..` segments. Parent folders must exist before creating nested folders. Idempotent: creating an existing folder returns its metadata.

- _Avoid:_ "directory" (unix-centric), "bucket prefix" (implementation detail)
- _Relationships:_ A **Folder** has zero or more **File**s and/or child **Folder**s.
  A **Folder** has zero or one parent **Folder** (except root).
  A **Folder** is owned by exactly one **Identity**: `owner_id` holds the Identity ID (UUID).

### ResourceId

A tagged union identifying either a **File** or a **Folder**. The domain-level type discriminator for all storage operations.

- _Relationships:_ Used by **ViewLink** to identify which resource is visible.

---

## Access

### Entitlement

A **Principal**-level (global) capability string (e.g. `"storage"`) carried as the top-level `entitlements: string[]` claim in the JWT. Free-form and orthogonal to **Identity** roles — **Storage** enforces only the exact string `"storage"` (case-sensitive, no substring or prefix matching), so any other value is inert.

- _Avoid:_ "permission", "feature flag" (an entitlement is a granted capability, not a toggle)
- _Relationships:_ An **Entitlement** belongs to exactly one **Principal**, never to an **Identity**.
  Granted and revoked by an **Admin** via the **Auth Service**; the claim is absent when the Principal holds none (absent == empty).
  **Storage access:** every protected endpoint — `GET /storage/access`, `POST /storage/folders`, and all `GET /storage/{owner_id}*` file/folder routes — requires the `"storage"` entitlement and fails closed with `403 FORBIDDEN` when it is missing. `GET /storage/health` and `GET /storage/documentation*` are public and require no token.

### Signed Access

Time-limited access to files in one directory, granted through a signed capability. The CloudFront cookies are scoped to `/{owner_id}/*`, where `owner_id` is the acting **Identity** ID.

- _Avoid:_ "signed URL", "access token" (signed access covers multiple delivery mechanisms)
- _Relationships:_ **Signed Access** is granted for a specific **Acting Identity** — the Identity ID, not the **Principal**.
  Required before any file can be downloaded from **Storage**.
  Called by the **Website** during file navigation.

---

### Owner-scoped URL and authorization

Every file/folder route takes the owner **Identity** ID in the path: `/storage/{owner_id}/{path}`.

Three checks run before any DynamoDB query, each failing closed:

1. `entitlement_gate` — the Principal must hold the `"storage"` entitlement, else 403.
2. `StorageUser` extractor — `identities[acting_identity]` must contain the exact role `"owner"`, else 403.
3. Handler — `owner_id` must be a well-formed UUID (400) and must equal `acting_identity` (404, no existence leak).

The target model is **two-branch** authorization: `acting_identity == owner_id` (owner) OR a matching `SHARE_GRANT` (scoped). Only the owner branch is implemented today; the grant branch is Phase 2 and is recorded in [specs/phase_2_draft.md](./specs/phase_2_draft.md).

---

## Metadata

### MediaType

A categorization of a **File** by its content format. Variants include: Image, Video, Audio, Document, Unknown. Determined during **Metadata Extraction** based on the file's content type and extension.

- _Avoid:_ "content type" (that's the MIME type); "file type" (too generic)
- _Relationships:_ A **File** has exactly one **MediaType**.

### MediaMetadata

Content-derived metadata extracted from a **File** during **Metadata Extraction**. Varies by **MediaType** (e.g., image dimensions and EXIF data for Images).

- _Avoid:_ "EXIF data" (too narrow — MediaMetadata covers non-EXIF metadata too)
- _Relationships:_ A **File** has zero or one **MediaMetadata** (optional — depends on whether extraction succeeded).

---

## Flagged Ambiguities

- **~~owner_id / viewer_id uses Principal ID, not Identity ID~~ — RESOLVED (2026-12-03):** `owner_id` and `viewer_id` now hold **Identity** IDs (UUIDs), derived from the JWT `acting_identity` claim and the S3 key prefix. See [specs/identity-keyed-storage/](./specs/identity-keyed-storage/) and TODO #15.
- **"FOLDER#" prefix encoding:** The folder prefix in resource IDs is an implementation detail leaked to the wire format. Should be abstracted away. → See [TODO.md](../TODO.md#8-storage--folder-wire-prefix-cleanup).
