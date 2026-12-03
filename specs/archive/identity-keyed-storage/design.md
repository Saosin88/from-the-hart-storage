# Design: Identity-Keyed Storage

> Every design decision below states the acceptance criterion (AC) / requirement (REQ) it satisfies. Traceability is the contract between this document and `requirements.md`.

## 1. Architecture Overview

The Storage service is an Axum HTTP handler + a separate SQS Lambda worker. The migration changes **which identity value flows through the seams** — it does not change the component topology, the DynamoDB schema, the S3 key layout, or Terraform.

```
                       ┌──────────────────────────────┐
                       │        API Gateway           │
                       │  (Cloudflare Worker)         │
                       │  cryptographically verifies  │
                       │  the ID token, forwards it   │
                       │  in X-From-The-Hart-         │
                       │  Authorization               │
                       └──────────────┬───────────────┘
                                      │ ID token (verified upstream)
                                      ▼
                 ┌─────────────────────────────────────────────┐
                 │  Storage HTTP handler (Axum, `http` feature) │
                 │                                             │
                 │  1. entitlement_gate (middleware)            │
                 │     • insecure_decode JWT → Claims           │
                 │     • has_storage_entitlement()? else 403    │
                 │     • insert Claims into extensions          │
                 │                                             │
                 │  2. StorageUser (extractor, per-handler)     │
                 │     • read Claims from extensions            │
                 │     • is_owner_of(acting_identity)? else 403 │
                 │     • yield StorageUser(acting_identity)     │
                 │                                             │
                 │  3. Handler                                  │
                 │     • validate URL owner_id is a UUID → 400  │
                 │     • owner_id == acting_identity? else 404  │
                 │     • query DynamoDB by owner_id             │
                 └──────────────┬──────────────────────────────┘
                                │
                    ┌───────────┴───────────┐
                    │                       │
                    ▼                       ▼
        ┌─────────────────────┐   ┌──────────────────────────┐
        │  DynamoDB           │   │  CloudFront signer       │
        │  PK/SK/GSI2 keys    │   │  scope = /{acting_identity}/*│
        │  values = Identity  │   │  (GET /storage/access)   │
        │  IDs (UUIDs)        │   └──────────────────────────┘
        └─────────────────────┘

                 ┌─────────────────────────────────────────────┐
                 │  SQS worker (`sqs` feature, no JWT)          │
                 │                                             │
                 │  S3 ObjectCreated → SQS → handle_sqs_event   │
                 │    → handle_file_created                     │
                 │      → parse_and_init_file                  │
                 │         • split key on first '/'             │
                 │         • validate first segment is a UUID   │
                 │           (else error → BatchItemFailure     │
                 │            → retry → existing DLQ)           │
                 │         • owner_id = first segment (Identity)│
                 │    → put FILE + owner ViewLinks              │
                 └─────────────────────────────────────────────┘
```

**Data flow change in one line:** the value that used to be `claims.user_id` (Principal UID) is now `claims.acting_identity` (Identity ID), and the URL `{user_id}` segment is now `{owner_id}` carrying that same Identity ID, validated as a UUID and matched to `acting_identity` before any query.

**Deployment order (rollout):** the Auth service must already be emitting `acting_identity`/`identities`/`entitlements` before this migration deploys, and the website must migrate first or concurrently so uploads use Identity-ID S3 prefixes — otherwise legacy Firebase-UID uploads hit the SQS UUID guard and land in the DLQ (requirements.md Assumption 8).

## 2. Technology Stack

| Layer | Technology | Rationale |
|-------|------------|-----------|
| Language | Rust (edition 2024) | Existing Storage stack |
| HTTP framework | Axum 0.8 | Existing; middleware + extractors give the clean gate/extractor seam |
| JWT decode | `jsonwebtoken` `insecure_decode` | Existing parse-only trust model (gateway verifies signature) — unchanged |
| Serialization | `serde` / `serde_json` | Existing; `HashMap<String, Vec<String>>` deserializes the `identities` claim directly |
| UUID validation | Hand-rolled `src/utils/uuid.rs` (no new crate) | `uuid` crate is absent and adding deps is forbidden (AC-10, AC-15, AC-16, REQ-14) |
| Datastore | DynamoDB (single-table, unchanged schema) | Values migrate to Identity IDs; names/shapes unchanged |
| Object store | S3 (unchanged key layout `{owner_id}/{path}`) | First segment now an Identity UUID |
| Signed access | CloudFront signed cookies (RSA SHA-1 policy — CloudFront standard-policy requirement, inherited from Phase 1) | Scope re-keyed to `/{acting_identity}/*` |
| Tests | `axum-test` + strict `MockDynamoDbRepository` | Existing hermetic pattern |

## 3. Architecture Decisions

### ADR-1 — `Claims` shape: `acting_identity` required, `identities` optional-empty, `user_id` removed

- **Context:** The frozen JWT contract has `identities: { identity_id: roles[] }`, `acting_identity: string`, `entitlements: string[]` (absent == empty). Storage today decodes only `user_id`, `exp`, `iat`, `entitlements`.
- **Options considered:** (a) `acting_identity` and `identities` both required; (b) `acting_identity` required + `identities` optional-empty; (c) both optional.
- **Decision:** `acting_identity: String` required (serde fails → `JwtParse` → 401); `identities: HashMap<String, Vec<String>>` with `#[serde(default)]` (absent → empty); `user_id` removed; add `acting_identity()` accessor and `is_owner_of(identity_id)` helper.
- **Rationale:** A token structurally missing `acting_identity` is malformed (401), not an authorization denial — it cannot be keyed to any Identity (AC-02). A missing `identities` map must fail closed as "no owner role" (403) rather than being mislabeled as a bad token (AC-03, AC-07). `is_owner_of` does exact, case-sensitive `"owner"` matching (AC-04).
- **Consequences:** Every existing `Claims { user_id, ... }` construction and JWT fixture must be rewritten (AC-01, REQ-15). Consumers of `user_id` (the gate log field, `StorageUser`) migrate to `acting_identity`.

### ADR-2 — Owner-role check lives in the `StorageUser` extractor, not the gate

- **Context:** The `"owner"` role check is Identity-level authorization (does this Principal own the Identity it is acting as?), distinct from the `"storage"` entitlement (a Principal-level capability). Both must precede business logic, and both apply to `/access`, `/folders`, and the wildcard route.
- **Options considered:** (a) fold into `entitlement_gate`; (b) a second dedicated middleware (`is_owner_gate`) layered after the gate; (c) enforce in the `StorageUser` extractor.
- **Decision:** Option (c) — enforce `is_owner_of(acting_identity)` inside the `StorageUser` extractor. `entitlement_gate` stays entitlement-only.
- **Rationale:** Separation of duties (AC-07, AC-08, REQ-06): the gate answers "does this Principal hold `storage`?" and the extractor answers "is the acting Identity owned?" — two code locations, one duty each. The extractor is the per-handler type boundary, so a handler cannot receive a `StorageUser` without the owner check passing (impossible to forget). It covers all three handler groups automatically because they all take `StorageUser`. The gate remains untouched, matching the brief's "keep `has_storage_entitlement` untouched" (REQ-05).
- **Consequences:** `StorageUser::from_request_parts` returns 403 `FORBIDDEN` (via `HttpError::forbidden()`) when the owner check fails; the log line is WARN. The `aide::OperationInput` impl remains empty (the 403 is already documented on every protected route).

### ADR-3 — `owner_id != acting_identity` → 404 (not 403)

- **Context:** A mismatched URL owner must not reveal whether the target Identity exists or holds data.
- **Options considered:** (a) 403 `FORBIDDEN`; (b) 404 `NOT_FOUND`.
- **Decision:** 404 `NOT_FOUND`, identical envelope to a genuinely missing file/folder (AC-09, REQ-09).
- **Rationale:** Consistent with the Identity service's "don't reveal existence" convention (404 for "no role on this identity"). A 403 would leak that the Identity exists but is forbidden. Internally logged at WARN with the reason; the client sees only the canonical not-found shape.
- **Consequences:** `handle_file_request` returns a 404 `StorageError::NotFound`-shaped response for mismatch, before any query. Non-owner-role (ADR-2) remains 403 — those are distinct failure modes. The 403 (non-owner) vs. 404 (owner mismatch) distinction is not an existence leak: it distinguishes the *caller's* own role (which they already know), never the target Identity's existence.

### ADR-4 — UUID validation is shape-only, hand-rolled, single shared utility

- **Context:** Both the URL `owner_id` (client-controlled) and the S3 key first segment (S3-controlled, no JWT) must be validated as Identity IDs. The `uuid` crate is absent and new dependencies are forbidden.
- **Options considered:** (a) add the `uuid` crate; (b) hand-rolled strict-v4 validator; (c) hand-rolled shape-only validator (8-4-4-4-12 hex, any version, case-insensitive) in one shared `src/utils/uuid.rs`.
- **Decision:** Option (c). One `pub fn is_valid_uuid(s: &str) -> bool` used by both `handle_file_request` (→ 400) and `parse_and_init_file` (→ error → DLQ).
- **Rationale:** Shape-only is the brief's own term ("UUID-shape validation") and is forward-compatible if the Identity service ever emits another UUID version (Assumption 3). The goal is to reject malformed/arbitrary strings at the boundary (key-format injection via `#`, `/`, `*`, `.`), not to verify membership in the Identity service (which storage cannot do). Hand-rolled is ~10 lines, O(1), no I/O, no dependency (AC-10, AC-15, AC-16, REQ-14, NFR-05). Case-insensitive hex per RFC 4122 (OQ-02).
- **Consequences:** A new `src/utils/uuid.rs` module + unit tests; both call sites import it. No `uuid` crate. `is_valid_uuid` MUST length-check first (reject non-36-char input in O(1)) so an oversized segment is rejected without scanning; a unit test covers a very long input.

### ADR-5 — SQS non-UUID prefix → error → existing DLQ (not skip)

- **Context:** The worker has no JWT and trusts the S3 key prefix. A non-UUID first segment means a misconfigured object key or a legacy Firebase-UID key.
- **Options considered:** (a) return an error → `BatchItemFailure` → retry → existing DLQ; (b) log WARN and acknowledge (drop) the message.
- **Decision:** Option (a) — `parse_and_init_file` returns `StorageError::InvalidFormat` (same path as a missing `/`), which `handle_sqs_event` surfaces as a batch-item failure; the existing `${name_prefix}-s3-events-dlq` (via `redrive_policy`/`max_receive_count`) receives it after retries (AC-16, NFR-07).
- **Rationale:** Matches today's malformed-key behavior (error → DLQ) and makes misconfiguration visible. A silent drop would orphan the file's metadata with no trace — the worst failure mode. No new DLQ and no Terraform change (NFR-04, NFR-07).
- **Consequences:** A comment in `parse_and_init_file` documents the trust boundary ("no JWT; S3 key prefix is trusted as the owner Identity ID; UUID-shape is best-effort hygiene"). The owner value stays a plain `String` (no `OwnerId` newtype) — the HTTP and SQS paths share the invariant through `is_valid_uuid` + tests rather than a dedicated type, avoiding churn outside the brief's scope.

### ADR-6 — Signed-cookie scope and folder owner derive from `acting_identity`

- **Context:** `get_signed_access` and `create_folder` have no URL owner to compare; they operate directly on the authenticated Identity.
- **Options considered:** (a) keep the `user_id`-named parameter but feed it `acting_identity`; (b) rename the parameter/scope to `owner_id`/`acting_identity`.
- **Decision:** Option (b) — `CloudFrontSigner::sign_user_directory`'s parameter and the `access.rs` handler destructuring are renamed to reflect the acting Identity; `resource_pattern` becomes `https://{cf_domain}/{acting_identity}/*`; `create_folder` uses the `StorageUser` value as `owner_id`/`viewer_id` (AC-13, AC-14, REQ-11, REQ-12).
- **Rationale:** The locked decision is "value = Identity UUID, names = `owner_id`/`viewer_id`". Keeping a `user_id` name for an Identity value is misleading.
- **Consequences:** Rename churn in `service/access.rs` (method name `sign_owner_directory` or parameter `owner_id`) and its tests; `folder.rs` uses `StorageUser(acting_identity)` directly.

### ADR-7 — `StorageUser` stays a tuple struct

- **Context:** The brief says "rename the inner field." `StorageUser` is `pub struct StorageUser(pub String)`.
- **Options considered:** (a) keep tuple struct, update doc comment + handler destructuring + log field; (b) named-field `StorageUser { acting_identity: String }`.
- **Decision:** Option (a).
- **Rationale:** Surgical — avoids churning every `StorageUser("…".into())` construction in tests and every handler signature, while still making the value's meaning unambiguous via the doc comment and renamed handler bindings (`StorageUser(acting_identity): StorageUser`). The `tracing::warn!` field becomes `acting_identity` (AC-07, REQ-05).
- **Consequences:** Handlers destructure `StorageUser(acting_identity)`; `access.rs`/`folder.rs`/`list.rs` use that binding. The inner field stays `pub` for test-construction ergonomics; the "owner" invariant is therefore enforced by the extractor + strict-mock tests, not by the type system.

### ADR-8 — Validation order in `handle_file_request`: UUID → mismatch → query

- **Context:** The URL `owner_id` must be both well-formed and matching before any query.
- **Options considered:** (a) mismatch check before UUID validation; (b) UUID validation before mismatch.
- **Decision:** Option (b): validate UUID (400) first, then `owner_id == acting_identity` (404), then query (AC-09, AC-10, AC-11, REQ-09).
- **Rationale:** "Validate input, then authorize" is the standard order; a malformed identifier is a 400 regardless of ownership. (Note: the extractor's owner-role check runs even earlier, so a non-owner with a malformed `owner_id` sees 403 — acceptable fail-closed ordering, recorded in requirements §10.)
- **Consequences:** Two guard clauses at the top of `handle_file_request` before the folder/file branch.

## 4. Data Model

### Claims (changed — `src/utils/jwt.rs`)

```
Claims {
  acting_identity: String,                    // required; Identity ID (UUID)
  identities: HashMap<String, Vec<String>>,   // #[serde(default)] absent == empty
  exp: Option<i64>,
  iat: Option<i64>,
  entitlements: Option<Vec<String>>,          // unchanged; absent == empty
}
```

- Validation rules: `acting_identity` deserialization failure → `JwtParse` → 401. `identities` missing → empty map. Role values are free-form strings; `is_owner_of` matches the exact `"owner"` string.
- Methods: `acting_identity(&self) -> &str`; `is_owner_of(&self, identity_id: &str) -> bool`.

### StorageUser (changed — `src/handler/http/entitlement.rs`)

```
pub struct StorageUser(pub String);  // the acting Identity ID (UUID), owner-role already asserted
```

- Invariant: a `StorageUser` can only be produced when `claims.is_owner_of(claims.acting_identity())` is true.

### File / ViewLink (semantic change only)

- `File.owner_id`, `ViewLink.viewer_id`, `ViewLink.owner_id`: values become Identity UUIDs; field names, DynamoDB attribute names (`owner_id`, `viewer_id`, `USER#`, `VIEWER#`, `FOLDER#`), and PK/SK/GSI2 formats are unchanged.

### New utility — `src/utils/uuid.rs`

```
pub fn is_valid_uuid(s: &str) -> bool   // 36 chars, 8-4-4-4-12 hex (case-insensitive) with hyphens
```

## 5. API / Interface Design

### Route table (path param rename only)

| Method | Path | Auth | Behavior |
|--------|------|------|----------|
| GET | `/storage/{owner_id}` / `/storage/{owner_id}/` | gate + owner | root folder listing (empty path) |
| GET | `/storage/{owner_id}/{path}` | gate + owner | folder listing (trailing `/`) or file retrieval (no trailing `/`) |
| GET | `/storage/access` | gate + owner | CloudFront signed cookies scoped to `/{owner_id}/*` |
| POST | `/storage/folders` | gate + owner | create folder owned by `acting_identity` |
| GET | `/storage/health` | public | health check |
| GET | `/storage/documentation` / `.../openapi.json` | public | OpenAPI docs |

### Authorization flow for protected routes

1. `entitlement_gate` decodes the header; missing header/bad token/missing `acting_identity` → **401**; no `"storage"` entitlement → **403**.
2. `StorageUser` extractor: `is_owner_of(acting_identity)` false → **403**; else yield `acting_identity`.
3. Handler (wildcard route only): malformed `owner_id` → **400**; `owner_id != acting_identity` → **404**; else query by `owner_id`.

### Error response format (unchanged envelope)

```json
{ "error": { "code": "FORBIDDEN", "message": "Forbidden", "details": null } }
```

| Condition | Status | code | message | details |
|-----------|--------|------|---------|---------|
| Missing header / bad token / missing `acting_identity` | 401 | `UNAUTHORIZED` | `Invalid or missing authentication token` | null |
| No `"storage"` entitlement | 403 | `FORBIDDEN` | `Forbidden` | null |
| Not owner of acting Identity | 403 | `FORBIDDEN` | `Forbidden` | null |
| Malformed `owner_id` (non-UUID) | 400 | `BAD_REQUEST` | `Invalid request parameters` | null |
| `owner_id != acting_identity` | 404 | `NOT_FOUND` | `Resource not found` | null |
| File/folder genuinely missing | 404 | `NOT_FOUND` | `Resource not found` | null |

> The 404 mismatch and 404 not-found share the identical wire shape (ADR-3); only the internal WARN log distinguishes them.

> **Note on `/access` and `/folders`:** both return the `resource_pattern`/folder data in the JSON body (not headers only), and both already document 401/403 in their OpenAPI responses — the newly-minted non-owner 403 uses the same `FORBIDDEN` code, so no additional OpenAPI response declaration is required beyond the existing 401/403/400/404.

### Request/response examples

**GET `/storage/{owner_id}/photos/`** (folder listing, owner match):
```json
{
  "data": {
    "items": [
      { "viewer_id": "550e8400-e29b-41d4-a716-446655440000", "resource_id": "FOLDER#photos/archive/", "owner_id": "550e8400-e29b-41d4-a716-446655440000", "grant_id": "OWNER", "created_date": 1700000000000, "folder_prefix": "photos/", "name": "archive", "media_type": "Folder", "size_bytes": 0, "is_folder": true }
    ],
    "next_cursor": null
  }
}
```

**GET `/storage/{owner_id}/photos/cat.jpg`** (file retrieval):
```json
{
  "data": {
    "file_url": "https://{cf_domain}/550e8400-e29b-41d4-a716-446655440000/photos/cat.jpg",
    "owner_id": "550e8400-e29b-41d4-a716-446655440000",
    "file_id": "<sha256>",
    "file_name": "cat.jpg",
    "file_path": "photos/cat.jpg",
    "folder_prefix": "photos/",
    "created_date": 1700000000000,
    "size_bytes": 161713,
    "content_type": "image/jpeg",
    "media_type": "Image",
    "media_metadata": null
  }
}
```

**GET `/storage/access`** (signed cookies): body carries `resource_pattern = "https://{cf_domain}/550e8400-e29b-41d4-a716-446655440000/*"` and three `Set-Cookie` headers (`CloudFront-Policy`, `CloudFront-Signature`, `CloudFront-Key-Pair-Id`) with `Domain=.fromthehart.tech; Path=/; Secure; HttpOnly; SameSite=None`.

**POST `/storage/folders`** body `{"path":"media/"}` → `{ "data": { "folder_path":"FOLDER#media/", "folder_name":"media", "parent_path":"", "created_date":1700000000000, "owner_id":"550e8400-e29b-41d4-a716-446655440000" } }`.

## 6. Security Considerations

### Authentication

- **Unchanged trust model:** Storage uses parse-only `insecure_decode`; the API Gateway cryptographically verified the ID token. No crypto/JWKS is added (NFR-02). Missing/undecodable header or a token missing the required `acting_identity` claim → 401.

### Authorization (permissions matrix)

| Protected route | Entitlement | Acting-Identity owner role | URL owner match | Result |
|-----------------|-------------|---------------------------|-----------------|--------|
| `/storage/access`, `/storage/folders`, `/storage/{owner_id}/{path}` | `"storage"` | `identities[acting_identity]` ⊇ `"owner"` | n/a (access/folders) | allowed |
| same | `"storage"` | `"owner"` present | `owner_id == acting_identity` | allowed |
| any protected | missing | — | — | 403 |
| any protected | `"storage"` | missing/not owner | — | 403 |
| wildcard only | `"storage"` | `"owner"` present | `owner_id != acting_identity` | 404 |
| wildcard only | `"storage"` | `"owner"` present | malformed `owner_id` | 400 |
| `/health`, `/documentation*` | — | — | — | public |

- Storage reads exactly two things beyond `acting_identity`: the `"storage"` entitlement and the `"owner"` role. It never interprets `admin`/`viewer` or any other entitlement/role (REQ-07).

### Data protection

- Signed cookies remain `Secure; HttpOnly; SameSite=None`, scoped to `/{acting_identity}/*` (AC-13). No token material in logs or error payloads (NFR-06). The 404-mismatch response avoids existence disclosure (ADR-3). The migration does not introduce a cross-owner access vector — cookies are strictly scoped to the acting Identity; the recorded cross-owner gap applies only to future Phase 2 sharing.

### Input validation

- `owner_id` (URL) and S3 key prefix are validated by the shared `is_valid_uuid` (ADR-4). File/folder path validation is unchanged (existing `..`/`//`/null-byte rules). `owner_id` validation runs before any DynamoDB key construction (NFR-05).

### Rate limiting

- Out of scope for Storage (unchanged); the API Gateway remains the rate-limiting/entry point. No new throttling is introduced.

## 7. Performance Considerations

- **Expected load:** Single-digit Principals; personal brand. No change from Phase 1.
- **Performance targets:** Unchanged — folder listing ≤ 30ms p99, file retrieval ≤ 10ms p99. The added checks are two O(1) string comparisons + one O(36) shape check with zero I/O (NFR-01).
- **Optimization strategy:** None required; the checks run before the single DynamoDB query and add no extra reads/writes.
- **Monitoring:** WARN on every authz denial (missing entitlement, not owner, mismatch, malformed owner) with `acting_identity`, `path`, and reason; INFO on success (NFR-06).

## 8. Error Handling

- **Wire envelope:** `{"error":{"code","message","details"}}` — unchanged (see §5 table).
- **Logging strategy:**
  - **WARN:** 4xx rejections — missing entitlement, not-owner, `owner_id` mismatch, malformed `owner_id`, JWT parse failure. Log `acting_identity`, `path`, and a reason string; never the token.
  - **ERROR:** 5xx (DynamoDB/S3/signing/SSM failures) and SQS processing failures.
  - **INFO:** successful file/folder operations and SQS message processing.
- **No existence leak:** the `owner_id` mismatch returns the identical 404 shape as a genuine not-found (ADR-3); the distinction is only in the WARN log.
- **Internal context isolation:** `StorageError` context strings are sanitized before reaching the client (`HttpError::from` already strips `context` into `details`/logs only).

## 9. Testing Strategy

- **Unit tests (co-located `#[cfg(test)]`):**
  - `src/utils/jwt.rs`: decode with `acting_identity` + `identities`; missing `acting_identity` → `JwtParse`; absent `identities` → empty; `is_owner_of` true/false/absent/case-sensitivity; `acting_identity()` accessor (AC-01..AC-05).
  - `src/utils/uuid.rs`: valid v4, valid other-version, uppercase hex, wrong length, missing hyphens, no hyphens, embedded `#`/`/`/`*`/`..`, empty, non-hex (AC-10, AC-15, AC-16).
  - `src/service/file/create.rs`: `parse_and_init_file` UUID-prefix success + non-UUID-prefix error (AC-15, AC-16).
  - `src/service/access.rs`: `resource_pattern` uses the acting Identity ID (AC-13).
- **Handler tests (`axum_test` + strict mocks):**
  - Full gate matrix on `/storage/access`, `/storage/folders`, and the wildcard route: entitled+owner passes; no entitlement → 403; not-owner → 403; `owner_id` mismatch → 404 (strict mock proves no repo call); malformed `owner_id` → 400 (strict mock proves no repo call); public routes → 200 (AC-06..AC-14).
  - `StorageUser` extractor: owner check passes/fails (AC-07, AC-08).
- **Fixture rewrite:** every hand-crafted JWT and `Claims { ... }` literal becomes `acting_identity` + `identities: { "<uuid>": ["owner"] }` + `entitlements: ["storage"]`; `user_id`-only fixtures deleted (REQ-15, AC-01).
- **Documentation tests:** verify the eight documentation tasks are present and accurate (AC-17..AC-23).
- **Quality gates:** `cargo test --all-targets`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo fmt --check` (AC-24).

**Canonical test identifiers:** acting Identity UUID `550e8400-e29b-41d4-a716-446655440000`; a distinct well-formed UUID `6ba7b810-9dad-11d1-80b4-00c04fd430c8` for mismatch cases; malformed values `"not-a-uuid"`, `"550e8400e29b41d4a716446655440000"`, and `"../etc/passwd"` (the latter exercised at the `is_valid_uuid` function level, since `/` cannot appear in a single decoded URL segment).

## 10. Traceability Matrix (AC → Task)

| AC | Task |
|----|------|
| AC-01..AC-05 | T003 |
| AC-06 | T004, T010 |
| AC-07, AC-08 | T004 |
| AC-09, AC-10, AC-11 | T005 |
| AC-12 | T010 |
| AC-13 | T007 |
| AC-14 | T008 |
| AC-15, AC-16 | T009 |
| AC-17 | T011 |
| AC-18 | T012 |
| AC-19 | T013 |
| AC-20 | T014 |
| AC-21 | T015 |
| AC-22 | T016 |
| AC-23 | T017 |
| AC-24, SC-01, SC-02, SC-06 | T019 |
| REQ-10 (OpenAPI) | T006 |
| website CONTEXT.md untouched | T018 |
