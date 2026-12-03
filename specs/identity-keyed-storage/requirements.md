# Requirements: Identity-Keyed Storage

## 1. Summary

Migrate the Storage domain from keying every resource on the JWT `user_id` (the Firebase **Principal** UID) to keying on the JWT `acting_identity` (the **Identity** ID), and enforce the new security boundary. `Claims` gains `acting_identity` + `identities` and drops `user_id`; `StorageUser` carries the acting Identity; the URL segment `{user_id}` becomes `{owner_id}` and is validated (UUID shape) and authorized (`owner_id == acting_identity`) before any DynamoDB query; signed-cookie scope and folder ownership derive from the acting Identity; and the SQS worker derives the owner from the S3 key prefix with a UUID-shape guard. The migration also records the locked multi-user-sharing design decisions (identity-scoped sharing, owner-scoped URL, two-branch `owner|grant` authorization, READ/READ_WRITE only, deferred `viewer` role, and the signed-cookie cross-owner gap) and updates eight affected documentation files so the decisions are not lost.

**Who benefits:** the platform owner (a **Principal** acting as an owner **Identity**), who gets correct, fail-closed, identity-keyed access to Storage; and future maintainers, who get a durable record of the sharing design and an unambiguous `acting_identity` → `owner_id` seam.

## 2. User Stories

### User Story 1 — Owner-scoped file/folder access (Priority: P1)

As a Principal acting as an owner Identity, I want file/folder listing and retrieval to key on my `acting_identity` and reject any request whose URL `owner_id` does not match it, so that I can only reach my own storage namespace.

**Independent Test:** Can be fully tested by calling `GET /storage/{owner_id}/{path}/` (listing) and `GET /storage/{owner_id}/{file_path}` (retrieval) with a JWT whose `acting_identity` equals the URL `owner_id` and verifying data is returned — and by calling the same route with a non-matching, malformed, or non-owner JWT and verifying 404/400/403 with no repository access. Delivers the complete identity-scoped access path with no other feature required.

### User Story 2 — Identity-scoped signed access (Priority: P1)

As a Principal acting as an owner Identity, I want `GET /storage/access` to mint CloudFront signed cookies scoped to my acting Identity's directory, so that uploads and downloads are confined to `/{acting_identity}/*`.

**Independent Test:** Can be fully tested by calling `GET /storage/access` with a valid owner JWT and verifying the signed `resource_pattern` is `https://{cf_domain}/{acting_identity}/*`. Delivers a complete identity-scoped cookie grant with no other feature required.

### User Story 3 — Identity-scoped folder creation (Priority: P1)

As a Principal acting as an owner Identity, I want `POST /storage/folders` to create folders owned by my acting Identity, so that new folders land in my own namespace.

**Independent Test:** Can be fully tested by calling `POST /storage/folders` with a valid owner JWT and verifying the created folder's `owner_id` (and `viewer_id`) equal the acting Identity ID. Delivers identity-scoped folder ownership in isolation.

### User Story 4 — SQS owner derivation from Identity UUID (Priority: P1)

As the storage system (SQS worker, which has no JWT), I want to derive the File owner from the Identity-UUID S3 key prefix and reject malformed prefixes, so that metadata is keyed correctly and garbage owner values never reach DynamoDB.

**Independent Test:** Can be fully tested by feeding `parse_and_init_file` an S3 key with a UUID prefix (owner = the UUID) and a non-UUID prefix (error, no DynamoDB write). Delivers the full owner-derivation + guard in isolation.

### User Story 5 — Fail-closed authorization boundary (Priority: P1)

As the platform, I want every protected request to fail closed when the Principal is not an owner of the acting Identity, the URL `owner_id` mismatches, or the `owner_id` is malformed, so that unauthorized access is impossible.

**Independent Test:** Can be fully tested by exercising the gate matrix (entitlement, owner-role, mismatch, malformed) against `/access`, `/folders`, and the wildcard route and verifying the exact 401/403/404/400 statuses with strict mocks that panic on any business-logic call. Delivers the complete authorization matrix in isolation.

### User Story 6 — Documentation & decision recording (Priority: P1)

As a maintainer, I want all affected documentation updated and the multi-user-sharing design decisions recorded, so that the sharing design and the `acting_identity` → `owner_id` seam are not lost.

**Independent Test:** Can be fully tested by verifying each of the eight documentation/decision-recording tasks is present and accurate (see §4.4 of the brief), especially the `phase_2_draft.md` decision record and the `TODO.md` #15 completion + new Phase 2 item. Delivers a complete, reviewable documentation trail.

## 3. Acceptance Criteria

### Claims & StorageUser

- **AC-01:** Given a JWT whose payload is `{ "acting_identity": "<uuid>", "identities": { "<uuid>": ["owner"] }, "entitlements": ["storage"] }`, when `extract_claims_from_jwt` decodes it, then the resulting `Claims` has `acting_identity` set to `<uuid>`, `identities` equal to `{ "<uuid>": ["owner"] }`, `entitlements` equal to `["storage"]`, and **no `user_id` field**.

- **AC-02:** Given a JWT whose payload omits `acting_identity`, when `extract_claims_from_jwt` decodes it, then the result is a `JwtParse` error mapped to a 401 response with body `{"error":{"code":"UNAUTHORIZED","message":"Invalid or missing authentication token","details":null}}`, and no business logic executes (verified by strict mock).

- **AC-03:** Given a JWT whose payload omits `identities`, when `extract_claims_from_jwt` decodes it, then the resulting `Claims.identities` is an empty map (absent == empty), not an error. A `identities` value with additional keys beyond `acting_identity` (e.g. `{"A":["owner"],"B":["viewer"]}`) MUST decode normally. A `identities` value of the wrong JSON type (e.g. `"A": "owner"` instead of `["owner"]`, or a non-object) MUST fail decode → `JwtParse` → 401.

- **AC-04:** Given `Claims` with `identities = { "A": ["owner"] }`, when `is_owner_of("A")` is called, then the result is `true`; when `is_owner_of("B")` is called, then the result is `false`; when `identities` is empty or absent and `is_owner_of("A")` is called, then the result is `false`. The role match is exact and case-sensitive against both the queried key and the stored role values (`"Owner"`, `"OWNER"`, `"owner "`, `"viewer"` all fail).

- **AC-05:** Given `Claims` with `acting_identity = "A"`, when the `acting_identity()` accessor is called, then it returns `"A"`.

### Authorization boundary

- **AC-06:** Given a request to any protected route (`GET /storage/access`, `POST /storage/folders`, `GET /storage/{owner_id}/{*path}`) with a JWT whose `entitlements` lacks the exact string `"storage"`, when the entitlement gate runs, then the response is 403 with `{"error":{"code":"FORBIDDEN","message":"Forbidden","details":null}}` and no business logic executes.

- **AC-07:** Given a request to any protected route with a JWT that has `"storage"` entitlement and `acting_identity = "A"` but `identities["A"]` is missing or does not include `"owner"`, when the `StorageUser` extractor runs, then the response is 403 `FORBIDDEN` and no business logic executes (fail closed).

- **AC-08:** Given a request to any protected route with a JWT that has `"storage"` entitlement, `acting_identity = "A"`, and `identities["A"]` includes `"owner"`, when the `StorageUser` extractor runs, then the handler receives a `StorageUser` carrying `"A"` and proceeds.

- **AC-09:** Given a valid entitled owner JWT with `acting_identity = "A"`, when `GET /storage/{owner_id}/{path}` (including the root routes `/storage/{owner_id}` and `/storage/{owner_id}/`) is called with `owner_id` not equal to `"A"` (a different, well-formed UUID), then the response is 404 `NOT_FOUND` and **no repository query executes** (no existence leak).

- **AC-10:** Given a valid entitled owner JWT, when `GET /storage/{owner_id}/{path}` (including the root routes `/storage/{owner_id}` and `/storage/{owner_id}/`) is called with an `owner_id` that is not a well-formed UUID (e.g. `"not-a-uuid"`, `"550e8400-e29b-41d4-a716-44665544000"` [35 chars], `"550e8400e29b41d4a716446655440000"` [no hyphens]), then the response is 400 `BAD_REQUEST` and no repository query executes. `owner_id` is a single URL-decoded Axum path segment; embedded `/`, `..`, `*`, or `#` can only reach the handler via percent-encoding (e.g. `%2F`, `%2e%2e`), so those inputs are exercised directly against `is_valid_uuid` (function-level) rather than through routing.

- **AC-11:** Given a valid entitled owner JWT with `acting_identity = "A"` and a request `GET /storage/{owner_id}/{path}` (including the root routes `/storage/{owner_id}` and `/storage/{owner_id}/`, which are folder listings with an empty path) where `owner_id == "A"`, when `handle_file_request` runs, then the query proceeds against `owner_id = "A"` (listing via `VIEWER#A#FOLDER#...` or file retrieval via `USER#A` / `FILE#...`).

- **AC-12:** Given requests to `/storage/health`, `/storage/documentation`, and `/storage/documentation/openapi.json` with no token, or with a malformed token (a structurally-invalid base64/JWT blob — NOT a well-formed token that merely lacks `acting_identity`), when handled, then the response is 200 and the entitlement gate / JWT-decode path is never entered (verified by asserting the decode function is not invoked).

### Signed access & folders

- **AC-13:** Given a valid entitled owner JWT with `acting_identity = "A"`, when `GET /storage/access` is called, then the signed access `resource_pattern` is `https://{cf_domain}/A/*` and the three `Set-Cookie` headers carry the `Secure; HttpOnly; SameSite=None` attributes scoped to that pattern.

- **AC-14:** Given a valid entitled owner JWT with `acting_identity = "A"`, when `POST /storage/folders` is called with a valid path, then the created folder ViewLink has `owner_id == "A"` and `viewer_id == "A"`.

### SQS owner derivation

- **AC-15:** Given an S3 object key `"550e8400-e29b-41d4-a716-446655440000/photos/img.jpg"`, when `parse_and_init_file` runs, then `File.owner_id == "550e8400-e29b-41d4-a716-446655440000"`, `File.file_path == "photos/img.jpg"`, and `File.file_id == SHA-256("{bucket}/{key}")`.

- **AC-16:** Given an S3 object key whose first segment is not a well-formed UUID (e.g. `"Sheldon/photos/img.jpg"` or `"not-a-uuid/img.jpg"`), when `parse_and_init_file` runs, then it returns an error (which the SQS worker surfaces as a batch-item failure → retry → existing DLQ) and **no DynamoDB write occurs**.

### Documentation & decision recording

- **AC-17:** Given the migration is complete, `from-the-hart-storage/specs/phase_2_draft.md` contains a section titled `Identity-keyed migration` whose body includes the exact phrases `identity-scoped`, `owner-scoped`, `two-branch`, `READ/READ_WRITE`, `viewer role deferred`, and a signed-cookie cross-owner gap recorded as an open Phase 2 question (not solved); and states `recipient_id`/`viewer_id` = Identity ID, `acting_identity == owner_id` OR a matching `SHARE_GRANT`, owner-transfer/editor/commenter deferred, and that storage never interprets `admin`/`viewer` roles.

- **AC-18:** Given the migration is complete, `specs/phase-1-single-user-storage/requirements.md` (or `design.md`) contains a section titled `Post-identity-migration note` stating all `owner_id`/`viewer_id`/`user_id` references now mean Identity IDs and that this migration spec is a prerequisite.

- **AC-19:** Given the migration is complete, `from-the-hart-storage/CONTEXT.md` states in the `File`, `Folder`, `ViewLink`, and `Signed Access` entries that owner/viewer = Identity (not Principal), documents the owner-scoped URL + two-branch auth, and resolves the `owner_id/viewer_id` flagged-ambiguity item (no longer "migrate when built").

- **AC-20:** Given the migration is complete, `from-the-hart-storage/AGENTS.md` contains the exact phrases: `owner_id`/`viewer_id` hold Identity IDs; `acting_identity` is the seam; handlers MUST enforce `owner_id == acting_identity` + `"owner"` role; SQS trusts the S3 prefix (no JWT); and its trailing-slash routing bullet references `{owner_id}` (not `{user_id}`).

- **AC-21:** Given the migration is complete, the root `CONTEXT.md` `Storage` service entry says it keys on Identity IDs, and the `owner_id/viewer_id/user_id` flagged-ambiguity item is marked resolved to Identity IDs (not "unblocked"/pending).

- **AC-22:** Given the migration is complete, `docs/architecture/identity-and-access.md` contains the exact phrases `acting_identity`, `owner_id`, `owner | grant`, and a signed-cookie cross-owner gap noted as open.

- **AC-23:** Given the migration is complete, the root `TODO.md` item **#15** shows `DONE` with a date and a reference to this spec, and a new item exists for "cross-owner signed access (per-owner cookies or per-file signed URLs) + grant-branch authorization."

- **AC-24:** Given the migration is complete, `cargo test --all-targets`, `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo fmt --check` all pass.

## 4. Functional Requirements

### Claims (`src/utils/jwt.rs`)

- **REQ-01:** `Claims` MUST contain `acting_identity: String`, `identities: HashMap<String, Vec<String>>`, `exp: Option<i64>`, `iat: Option<i64>`, and `entitlements: Option<Vec<String>>`; the `user_id` field MUST be removed. Storage does NOT enforce token expiry (`exp`/`iat` are parsed but not validated — parse-only trust model).

- **REQ-02:** `acting_identity` MUST be required (serde deserialization of a token lacking it fails, mapping to 401 via `JwtParse`). `identities` MUST default to an empty map when absent.

- **REQ-03:** `Claims` MUST expose an `acting_identity()` accessor and an `is_owner_of(identity_id: &str) -> bool` helper that returns true exactly when `identities[identity_id]` contains the exact, case-sensitive string `"owner"`.

- **REQ-04:** `has_storage_entitlement()` MUST remain unchanged (exact, case-sensitive `"storage"` match). An absent `entitlements` claim and an explicit empty array `[]` MUST both be treated as empty and yield false.

### Entitlement gate & StorageUser (`src/handler/http/entitlement.rs`)

- **REQ-05:** The entitlement gate MUST continue to decode the JWT once, enforce `has_storage_entitlement()`, and insert `Claims` into request extensions. The `tracing::warn!` log field MUST be renamed from `user_id` to `acting_identity`.

- **REQ-06:** The `StorageUser` extractor MUST carry the acting Identity ID (not the Principal UID) and MUST enforce the owner-role check: when `Claims` is absent from extensions it returns 401; when `!claims.is_owner_of(claims.acting_identity())` it returns 403 `FORBIDDEN` (fail closed); otherwise it returns `StorageUser(acting_identity)`.

- **REQ-07:** Storage MUST NOT interpret `admin`/`viewer` roles or any entitlement other than `"storage"`; the only role it reads is the exact `"owner"` string on the acting Identity.

### URL routing & file/folder access (`src/handler/http/routes.rs`, `list.rs`, `openapi.rs`)

- **REQ-08:** The wildcard route path segment MUST be renamed `{user_id}` → `{owner_id}` in `routes.rs` (route definitions) and in `PathParams` (field `user_id` → `owner_id`).

- **REQ-09:** `handle_file_request` MUST (a) validate `owner_id` is a well-formed UUID (400 on failure), (b) enforce `owner_id == acting_identity` (404 on mismatch, before any query), and (c) query by `owner_id`.

- **REQ-10:** The OpenAPI parameter for the owner path segment MUST be renamed to `owner_id` with a description stating it is the owner Identity ID (UUID), and the 400/403/404 responses MUST be documented.

### Signed access (`src/handler/http/access.rs`, `src/service/access.rs`)

- **REQ-11:** `get_signed_access` MUST sign cookies scoped to the acting Identity: the `CloudFrontSigner` method/parameter that today receives `user_id` MUST receive the acting Identity ID, and the generated `resource_pattern` MUST be `https://{cf_domain}/{acting_identity}/*`.

### Folder creation (`src/handler/http/folder.rs`)

- **REQ-12:** `create_folder` MUST set the folder owner to the acting Identity ID (the `StorageUser` value), producing a ViewLink with `owner_id == viewer_id == acting_identity`.

### SQS owner derivation (`src/service/file/create.rs`)

- **REQ-13:** `parse_and_init_file` MUST keep splitting the S3 key on the first `/`, but MUST validate that the first segment is a well-formed UUID, returning an error (surfaced as a batch-item failure → existing DLQ) when it is not. The trust boundary (no JWT in SQS; the S3 key prefix is trusted) MUST be documented in a code comment.

### UUID validation (`src/utils/uuid.rs` — new)

- **REQ-14:** A single shared utility MUST validate UUID shape (36 chars, `8-4-4-4-12` hexadecimal digits with hyphens, any version, case-insensitive hex) with no new dependencies, and MUST be used by both `handle_file_request` (URL `owner_id`) and `parse_and_init_file` (S3 key prefix). The validator MUST length-check first (reject any input whose length is not 36, in O(1)) so an oversized segment is rejected without scanning.

### Tests (hermetic)

- **REQ-15:** All existing JWT fixtures MUST be rewritten to include `acting_identity` + `identities: { "<uuid>": ["owner"] }` + `entitlements: ["storage"]`; the old `user_id`-only fixtures MUST be removed.

- **REQ-16:** Handler tests MUST cover the full matrix: entitled+owner passes; missing entitlement → 403; non-owner identity → 403; `owner_id` mismatch → 404; malformed `owner_id` → 400; public routes unaffected.

- **REQ-17:** `jwt.rs` tests MUST cover decode with `acting_identity` + `identities`, missing `acting_identity` → error, absent `identities` → empty, and `is_owner_of` true/false/absent.

## 5. Non-Functional Requirements

### Performance

- **NFR-01:** The added UUID-shape validation and owner-role/mismatch checks MUST add no measurable latency to existing request paths; the existing Phase 1 targets (folder listing ≤ 30ms p99, file retrieval ≤ 10ms p99) remain unchanged. The validation is O(1) string inspection with no I/O.

### Security

- **NFR-02:** Storage MUST preserve the existing trust model: parse-only `insecure_decode`; the API Gateway cryptographically verified the signature. No crypto/JWKS verification is added to Storage.

- **NFR-03:** All authorization checks MUST fail closed: missing `acting_identity` → 401; missing/absent owner role → 403; `owner_id` mismatch → 404; malformed `owner_id` → 400. No partial work may occur before authorization completes.

- **NFR-04:** Storage MUST NOT add dependencies, and MUST NOT change the DynamoDB schema, S3 key layout, or Terraform (values change from Principal UID to Identity UUID; names and shapes do not).

- **NFR-05:** UUID validation MUST accept only `[0-9a-fA-F]` and hyphens in the canonical `8-4-4-4-12` layout, eliminating `#`, `/`, `*`, `.`, `..`, and whitespace from the owner segment (key-format injection defense).

### Observability

- **NFR-06:** Authorization failures MUST be logged at WARN with `acting_identity`, `path`, and the reason (`missing entitlement`, `not owner`, `owner_id mismatch`, `malformed owner_id`). Successful operations log at INFO. No token material may appear in logs or error payloads.

### Reliability

- **NFR-07:** The SQS non-UUID-prefix path MUST reuse the existing DLQ (`${name_prefix}-s3-events-dlq` via `redrive_policy`/`max_receive_count`) — no new DLQ, no Terraform change.
- **NFR-08:** Signed-cookie TTL and expiry behavior MUST be unchanged from Phase 1 (1-hour lifetime); the migration only re-keys the scope to the acting Identity.
- **NFR-09:** The SQS non-UUID-prefix failure MUST surface a distinguishable error (the `InvalidFormat` context names the guard, e.g. "S3 key prefix is not a UUID") and be logged at ERROR with the S3 key so operators can diagnose legacy-Principal-UID arrivals. S3 keys are not token material and are loggable.

## 6. Key Entities

### Claims (extended)

The parse-only view of the gateway-verified JWT. Represents the authenticated Principal and the Identity it is acting as.

- **Key attributes:** `acting_identity` (Identity ID, required), `identities` (map of Identity ID → role strings, absent == empty), `entitlements` (string array, absent == empty), `exp`, `iat`.
- **Behavior:** `is_owner_of(id)` checks the exact `"owner"` role; `acting_identity()` returns the acting Identity ID.
- **Relationships:** A **Claims** belongs to exactly one **Principal** and references one **Acting Identity**.

### StorageUser

The post-gate, post-owner-check handle produced by the entitlement gate + `StorageUser` extractor. Guarantees the caller is an authenticated owner of the acting Identity.

- **Key attributes:** the acting Identity ID (a UUID).
- **Relationships:** Derived from **Claims**; consumed by every protected handler.

### Identity (referenced)

A domain profile a Principal acts as, owned by the Principal holding the `"owner"` role. Storage keys its resources on the Identity ID.

- **Key attributes:** `identity_id` (UUID).
- **Relationships:** One **Identity** owns many **File**s and **Folder**s; a **File**/`ViewLink` `owner_id`/`viewer_id` now hold Identity IDs.

### File

The canonical record for a stored file. `owner_id` now holds an Identity ID (UUID).

- **Key attributes:** `owner_id` (Identity ID), `file_id` (SHA-256), `file_path`, `folder_prefix`, `bucket_key`, metadata.
- **Relationships:** Owned by one **Identity**; projected through one owner **ViewLink** + ancestor folder **ViewLink**s.

### ViewLink

A permission-granted projection of a File or Folder to a viewer. `viewer_id` and `owner_id` now hold Identity IDs.

- **Key attributes:** `viewer_id` (Identity ID), `owner_id` (Identity ID), `resource_id`, `grant_id`, `created_date`, `folder_prefix`, `name`, `media_type`, `size_bytes`.
- **Relationships:** References one **File** or **Folder**; pairs a viewer Identity with an owner Identity.

### SignedAccess

Time-limited CloudFront signed cookies granting access to an Identity's directory. Scoped to `/{acting_identity}/*`.

- **Key attributes:** `resource_pattern`, `policy`, `signature`, `key_pair_id`, `expires_at`.
- **Relationships:** Granted for one **Acting Identity**.

## 7. Assumptions

1. The API Gateway cryptographically verifies the ID token before forwarding; Storage's `insecure_decode` trust model is preserved (frozen contract).
2. `acting_identity` in the JWT is a well-formed Identity UUID, because the Auth service validates `acting_identity` is a key in `identities` before every claims write (frozen contract; see `docs/architecture/identity-and-access.md`). Storage trusts `acting_identity` shape from the gateway-verified JWT and does NOT re-validate it as a UUID, but it does validate URL `owner_id` and the S3 prefix, because those are client/S3-controlled (intentional asymmetry). If the contract is violated (`acting_identity` not a key in `identities`), Storage treats it as a fail-closed 403 via `is_owner_of` returning false.
3. Identity IDs are UUIDv4 today, but Storage validates **shape only** (any UUID version) to remain forward-compatible.
4. There is **no production DynamoDB data to backfill** — the Phase 1 implementation is not yet complete and the table may be destroyed and recreated (Phase 1 assumption #8). A Principal-UID → Identity-ID data migration/backfill is out of scope here.
5. The website migration is handled by the separate `identity-keyed-storage-ui` spec; this spec makes no website changes.
6. The Identity/Auth services are unchanged; `identities`, `acting_identity`, and `entitlements` claims are already produced upstream.
7. UUID hex digits are treated case-insensitively (RFC 4122); uppercase hex in an Identity ID is accepted.
8. Deployment ordering: the Auth service already emits `acting_identity`/`identities`/`entitlements` before Storage deploys this migration; the website migrates first or concurrently so uploads use Identity-ID S3 prefixes (otherwise legacy Firebase-UID uploads hit the SQS UUID guard and land in the DLQ).

## 8. Constraints

1. **Rust + Axum** (edition 2024), per Storage `AGENTS.md`. No `mod.rs` files.
2. **No new dependencies** — UUID validation is hand-rolled; the `uuid` crate is not present and may not be added.
3. **No DynamoDB schema, S3 key-layout, or Terraform changes** — names and shapes stay; only the values migrate to Identity IDs.
4. **Parse-only trust model preserved** — no crypto/JWKS verification in Storage.
5. **Fail closed** on every authorization check; public `/health` + `/documentation*` untouched.
6. **Entitlement gate stays entitlement-only**; the owner-role check lives in the `StorageUser` extractor (separation of duties).
7. **Canonical vocabulary** — Principal, Identity, Acting Identity, `owner_id`, `viewer_id`, Entitlement. Never "user" to mean Identity/Principal.
8. **No root ADR files** — decisions are recorded in `design.md` + `phase_2_draft.md`.
9. Tests are hermetic (strict mocks; no live network), and `cargo test --all-targets` + `cargo clippy --all-targets --all-features -- -D warnings` + `cargo fmt --check` must pass.

## 9. Non-Goals

1. Phase 2 multi-user sharing **implementation** (SHARE_GRANT, GSI1, grant APIs, ViewLink fan-out) — only the design decisions are recorded.
2. Website changes — owned by the separate `identity-keyed-storage-ui` spec.
3. Identity/Auth service changes (roles/entitlements stay as-is).
4. TODO #7 (config refactor), #8 (FOLDER# prefix cleanup), #9 (ObjectRemoved handler) — separate.
5. Phase 1 user stories (upload/delete/folder-delete/ObjectRemoved) — separate.
6. A Principal-UID → Identity-ID DynamoDB data backfill (no production data assumed; see Assumption 4).
7. `viewer`-role enforcement or grant-branch authorization (two-branch auth is recorded, not built).
8. Solving the signed-cookie cross-owner access gap — recorded as an open Phase 2 question only.

## 10. Edge Cases

### Identity & claims

- **Missing `acting_identity`:** decode fails → 401 (malformed token, not an authorization denial).
- **`acting_identity` present but absent from `identities`:** `is_owner_of` returns false → 403.
- **`identities[acting_identity]` lacks `"owner"` (e.g. `["viewer"]`, `["admin"]`, `[]`):** 403 — an admin acting as a non-owned Identity is denied.
- **`identities` claim absent:** treated as empty map → 403 (fail closed), not a decode error.
- **Role string near-misses (`"Owner"`, `"owner "`, `"viewer"`):** not owner → 403.

### URL `owner_id`

- **Malformed `owner_id` (non-UUID, wrong length, no hyphens, path traversal, embedded `/` or `#`):** 400, no query.
- **`owner_id` well-formed but != `acting_identity`:** 404 (no existence leak), no query.
- **Authorization-before-validation ordering:** a non-owner requesting a malformed `owner_id` receives 403 (extractor runs first), not 400 — acceptable fail-closed ordering.

### SQS

- **S3 key with no `/`:** `InvalidFormat` error → batch-item failure → DLQ (existing behavior, unchanged).
- **S3 key first segment non-UUID (e.g. legacy Firebase UID or garbage):** error → DLQ (new guard), no DynamoDB write.
- **Zero-byte folder placeholder (key ends `/`):** skipped before parsing (existing behavior, unchanged).
- **URL-encoded key:** URL-decoded before parsing (existing behavior, unchanged).

### Public routes

- **`/health`, `/documentation*` with a malformed/missing token:** 200 — the gate never runs there (and the decode path is never entered).

### Folder & access (regression)

- **`POST /storage/folders` with a path containing `..`, `//`, or null bytes:** the existing Phase 1 validation is unchanged post-migration — 400 with the specific `details` reason (the migration must not regress path validation).

## 11. Success Criteria

- **SC-01:** `cargo test --all-targets`, `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo fmt --check` pass after the migration.
- **SC-02:** A grep of the storage source finds no `user_id` claim field, no `{user_id}` route segment, and no `PathParams.user_id` (grep-verifiable).
- **SC-03:** Every protected route rejects a non-owner, a mismatched `owner_id`, and a malformed `owner_id` with the exact 403/404/400 responses, verified by strict-mock tests that panic on any business-logic call.
- **SC-04:** All eight documentation/decision-recording tasks (brief §4.4) are present as tasks and accurate, especially the `phase_2_draft.md` decision record and the `TODO.md` #15 completion + new Phase 2 item.
- **SC-05:** No new dependency is added, and no DynamoDB/S3/Terraform change is introduced (verified by diff review).
- **SC-06:** Integration tests assert written `owner_id`/`viewer_id` values equal the acting Identity UUID (test-verifiable, complementing the grep-based SC-02).

## 12. Glossary

| Term | Definition |
|------|-----------|
| **Principal** | The authenticated cryptographic entity (Firebase UID). Holds credentials; may act as one or more Identities. |
| **Identity** | A domain profile/persona with no credentials, identified by a UUID. The owner is the Principal holding the `"owner"` role on it. |
| **Acting Identity** | The specific Identity a Principal is operating as for a request; carried as the `acting_identity` custom claim and MUST be a key in `identities`. |
| **Entitlement** | A Principal-level capability string (e.g. `"storage"`); Storage enforces only the exact string `"storage"`. |
| **`owner_id`** | The Storage name for the Identity ID that owns a File/Folder; also the URL segment formerly named `user_id`. |
| **`viewer_id`** | The Storage name for the Identity ID a ViewLink is visible to. |
| **StorageUser** | The post-gate handle carrying the acting Identity ID, guaranteed to be an owner of that Identity. |
| **Identity-scoped sharing** | Sharing grants are keyed on Identity IDs (`recipient_id`/`viewer_id`), not Principal UIDs. |
| **Owner-scoped URL** | The URL form `/storage/{owner_id}/{path}` where `owner_id` is an Identity ID. |
| **Two-branch authorization** | `acting_identity == owner_id` (owner, full access) OR a matching `SHARE_GRANT` (scoped `READ`/`READ_WRITE`). |
| **Shape-only UUID validation** | A 36-char `8-4-4-4-12` hex-with-hyphens check, any version, case-insensitive — no new dependency. |

## 13. Open Questions

- **OQ-01 — Data backfill:** Is there any existing DynamoDB data keyed by Firebase UID that must be translated to Identity IDs? **Recommendation:** No — Phase 1 is not yet implemented and the table may be destroyed/recreated (Assumption 4); a backfill is out of scope. If data exists, it becomes a separate migration task.
- **OQ-02 — UUID hex case:** Should uppercase hex (`[A-F]`) in an Identity ID be accepted? **Recommendation:** Yes (RFC 4122 case-insensitive); the shape validator accepts both cases.
- **OQ-03 — Signed-cookie cross-owner access (recorded, not solved):** CloudFront signed cookies are scoped to `/{owner_id}/*`, so cross-owner shared access needs per-owner cookies or per-file signed URLs. **Recommendation:** Record as an open Phase 2 item in `phase_2_draft.md` and `TODO.md`; do not solve here.
