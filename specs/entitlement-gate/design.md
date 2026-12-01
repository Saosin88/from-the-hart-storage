# Design: Entitlement Gate (Storage Service)

> Traces to `requirements.md`. Every decision below cites the AC/REQ it addresses.

## 1. Architecture Overview

The entitlement gate is an **in-service authorization boundary** in the Storage service. The gateway keeps doing authentication only (validate JWT, route, forward). Storage is authoritative and fails closed.

```
Website (Nuxt SPA)
  │  Authorization: Bearer <id_token>
  ▼
API Gateway (Cloudflare Worker)
  │  validates id_token (validateAccessToken: true on /storage/*)
  │  copies incoming Authorization → X-From-The-Hart-Authorization (aws-auth.ts)
  │  overwrites Authorization with SigV4, forwards to Lambda
  ▼
Storage (Rust + Axum, Lambda)
  │
  └─ Router: /storage/*
       ├─ PUBLIC (no gate):  GET /health, GET /documentation, GET /documentation/openapi.json
       │
       └─ PROTECTED sub-router (route_layer: entitlement_gate middleware)
            ├─ GET  /access
            ├─ POST /folders
            └─ GET  /{user_id}, /{user_id}/, /{user_id}/{*path}
                 │
                 │  MIDDLEWARE entitlement_gate
                 │   1. read X-From-The-Hart-Authorization
                 │   2. claims = extract_claims_from_jwt(header)   ← ONE decode (utils/jwt.rs)
                 │   3. has_storage_entitlement(&claims)?
                 │        ├─ false → 403 FORBIDDEN (fail closed)
                 │        └─ true  → req.extensions_mut().insert(claims)
                 │   4. missing/undecodable/wrong-typed → 401 UNAUTHORIZED
                 ▼
                 EXTRACTOR StorageUser: FromRequestParts
                   · read Claims from parts.extensions (NO re-decode)
                   · yield StorageUser(user_id) — or clean 401 if extension absent
                 ▼
                 HANDLER (business logic — access / folder / list)
```

**Key design property:** the gate decodes the JWT exactly once (in the middleware) and hands the decoded `Claims` to handlers through request extensions + a typed extractor — no re-decode, no per-handler duplication. (REQ-05, REQ-09, NFR-01)

## 2. Technology Stack

| Layer | Technology | Rationale |
|-------|-----------|-----------|
| Language | Rust (2021 edition) | Existing project standard |
| Framework | Axum 0.8 | Existing, unchanged |
| Middleware | `axum::middleware::from_fn` + `ApiRouter::route_layer` | Idiomatic blanket gate for a route group; `route_layer` keeps 404s as 404s and leaves public routes outside |
| Extractor | `axum::extract::FromRequestParts` | Idiomatic typed principal; compile-time "forgot the guard" guarantee |
| JWT decode | `jsonwebtoken::dangerous::insecure_decode` (v10) | Existing parse-only trust model (signature verified by gateway) |
| Deserialization | `serde` (derive) | Existing; `Claims` decode |
| Error type | `thiserror` (`StorageError`) | Existing |
| HTTP error | `HttpError` (custom, `IntoResponse`) | Existing storage envelope |
| Tests | `#[cfg(test)]` co-located + `axum_test::TestServer` | Existing pattern |

**No new dependencies.** `serde` + `jsonwebtoken` cover the decode; `axum` + `tower` cover middleware/extractor. (NFR-05)

## 3. Architecture Decisions

> No root ADR files are created — the architecture-significant decision (domain-not-gateway) was made by the owner pre-spec. These decisions are recorded here.

### D1 — The gate lives in Storage, not the gateway

- **Context:** A planned gateway entitlement-gate spec was canceled. The owner decided the entitlement check is a *domain* authorization concern, mirroring the Identity service's `domainAuth` while the gateway stays authn-only. Addresses REQ-14, the spec's overall premise.
- **Options considered:** (a) gateway-side entitlement check, (b) Storage-side enforcement (chosen).
- **Decision:** Storage is the authoritative, fail-closed entitlement gate. The gateway does nothing new.
- **Rationale:** Domain authorization belongs in the domain service that owns the capability — the gateway validates identity (authn), Storage decides authorization over its own resources. This keeps the gateway a thin router and makes Storage's access rules self-contained.
- **Consequences:** Anyone calling Storage *directly* (bypassing the gateway) still hits the gate; the gate is defense-in-depth on top of gateway validation. The gateway spec explicitly does nothing new here.

### D2 — Middleware (gate) + extractor (typed handoff), layered

- **Context:** The entitlement check is a *uniform* rule across all protected routes ("this subtree requires `storage`"). The handlers also need the caller's `user_id`. Two mechanisms exist in Axum: a `from_fn` middleware, and a `FromRequestParts` extractor. Addresses REQ-04…REQ-10, AC-01…AC-06, NFR-01.
- **Options considered:**
  1. **Middleware only** (`from_fn` + `Extension<Claims>`): blanket gate, but handlers reading an unset extension fail at runtime with a 500 (documented axum pitfall).
  2. **Extractor only** (gate inside `StorageUser`): compile-time guarantee, but the gate becomes per-handler opt-in and risks being forgotten on a new protected route.
  3. **Both, layered (chosen):** middleware does the gate + decode + injects `Claims` into extensions; a thin `StorageUser` extractor reads the extension and yields `user_id`.
- **Decision:** Option 3 — `route_layer(middleware::from_fn(entitlement_gate))` on the protected sub-router, plus a `StorageUser` extractor that reads `Claims` from extensions.
- **Rationale:** Matches the documented "common production setup" (rs4ts.dev): a layer authenticates a route group, a thin extractor reads the injected value and returns a clean rejection if absent. This gets both the blanket-gate property (middleware) and the compile-time "forgot the guard" property (extractor), with a single decode.
- **Consequences:** Two new small components (one middleware fn + one extractor type, both in `src/handler/http/entitlement.rs`). Protected handlers change signature (drop `HeaderMap` parsing, take `StorageUser`) — so any direct unit-test caller of a handler must now construct `StorageUser` instead of a `HeaderMap` (test churn). The entitlement gate is applied uniformly and cannot be accidentally omitted from a handler that must read the principal.

### D3 — `Claims.entitlements: Option<Vec<String>>` + exact-match predicate

- **Context:** The frozen JWT contract (Auth access-control REQ-23) says `entitlements` is a top-level `string[]` claim, **absent when empty**; values are free-form; each domain enforces the exact string it expects. Addresses REQ-01, REQ-03, AC-02…AC-06.
- **Options considered:** (a) `Option<Vec<String>>`, (b) `Vec<String>` with `#[serde(default)]`.
- **Decision:** `Option<Vec<String>>`. `None` = absent = empty (fail closed). A pure predicate `has_storage_entitlement(&Claims) -> bool` checks `claims.entitlements.as_deref().unwrap_or(&[]).iter().any(|e| e == "storage")`.
- **Rationale:** `Option` makes "absent" explicit (matches the contract's "absent == empty") and preserves the fail-closed semantics — a missing claim deserializes to `None`, which the predicate treats as not-entitled. Exact, case-sensitive equality means a typo or near-miss (`"storagex"`, `"Storage"`) is inert, safe by construction.
- **Consequences:** No allowlist, no central validation — a free-form value simply never matches and yields 403. The predicate is pure and unit-testable in isolation.

### D4 — `StorageError::Forbidden` → 403 `FORBIDDEN` with a terse message

- **Context:** Storage has no "forbidden" variant today. A new one is needed, and the owner asked for a terse message ("loose lips" — do not reveal the capability name or that entitlements exist). Addresses REQ-06, REQ-08, REQ-15, AC-02…AC-06, NFR-04.
- **Options considered:** (a) descriptive message (e.g. `"Storage access requires the storage entitlement"`), (b) terse `"Forbidden"` (chosen).
- **Decision:** Add `StorageError::Forbidden { context: String }` and map it in `From<StorageError> for HttpError` to status `403`, code `"FORBIDDEN"`, message `"Forbidden"`, details `None`. The internal `context` (`"Missing required entitlement: storage"`) is logged only, never returned.
- **Rationale:** `code: "FORBIDDEN"` already tells the website everything it needs; the message should reveal nothing. Keeping the descriptive string in the `context` field preserves diagnosability in logs without leaking it to the client.
- **Consequences:** The 403 shape is a stable contract for the website spec: `{ "error": { "code": "FORBIDDEN", "message": "Forbidden", "details": null } }`.

### D5 — All "cannot authenticate" outcomes → 401 (not 400)

- **Context:** The current `access.rs`/`folder.rs` return `400` for a missing header, and `extract_user_id_from_jwt` returns `400` for a non-`Bearer` prefix, but `401` for an undecodable token. The gate needs one consistent answer. Addresses REQ-07, AC-07…AC-09.
- **Options considered:** (a) preserve `400` for missing/non-Bearer, (b) collapse all unauthenticated outcomes to `401` (chosen).
- **Decision:** Missing header, non-`Bearer` prefix, undecodable payload, and wrong-typed `entitlements` all → `401 UNAUTHORIZED` with the existing message `"Invalid or missing authentication token"`.
- **Rationale:** `401` = "I cannot establish who you are" vs `403` = "I know who you are, and you may not do this" — the standard split (rs4ts.dev). The current `400` for a missing credential is semantically wrong, and the middleware now owns this decision in one place.
- **Consequences:** This is a deliberate, small behavior change from the current `400`-for-missing-header (flagged in requirements OQ-01). The handler-level `400` branches become unreachable through the router and are removed as part of the refactor.

### D6 — Decode exactly once, hand off via request extensions

- **Context:** Both the middleware (gate) and the handlers (identity) need the JWT payload. Decoding twice is wasteful and inelegant; the owner asked to avoid it. Addresses REQ-05, REQ-09, NFR-01.
- **Options considered:** (a) middleware and handlers each decode independently (double decode), (b) middleware decodes once and injects `Claims` into `req.extensions_mut()`, extractor reads it back (chosen).
- **Decision:** `extract_claims_from_jwt` is called only in the middleware; the decoded `Claims` (deriving `Clone`) is inserted into request extensions; `StorageUser` reads it from `parts.extensions` and yields `user_id`.
- **Rationale:** Single decode, single source of truth. `insecure_decode` is base64 + JSON (no crypto), so the cost is trivial — but the single-decode pattern removes the redundant call and keeps the gate and identity extraction in one flow.
- **Consequences:** `Claims` must derive `Clone`. The extractor returns a clean `401` if the extension is absent (defensive — shouldn't happen when `route_layer` is correctly applied), never the default "missing extension" 500.

### D7 — Document 403 in OpenAPI on all three protected surface areas

- **Context:** Protected endpoints must advertise their new 403 response. The wildcard route's docs are hand-written in `openapi.rs` (not in the unused `handle_file_request_docs`). Addresses REQ-11.
- **Options considered:** (a) edit `handle_file_request_docs` for the wildcard, (b) add 403 to `access.rs`/`folder.rs` `*_docs` and to the manual `PathItem` in `openapi.rs` (chosen).
- **Decision:** Add `.response::<403, Json<HttpErrorResponse>>()` to `get_signed_access_docs` and `create_folder_docs`; add a `403` entry to the wildcard route's `Responses` map in `openapi.rs`. Reuse the existing `HttpErrorResponse` schema (`$ref`).
- **Rationale:** `handle_file_request_docs` is dead code (the wildcard route is registered with plain `.route()`, not `api_route`), so the wildcard 403 must go in `openapi.rs`. The other two routes already document 401 and need only a 403 sibling.
- **Consequences:** Three small doc edits; the `HttpErrorResponse` schema is reused (no schema change). Any future protected route must remember to add a manual `403` doc entry — this is not automated.

### D8 — Preserve the parse-only trust model

- **Context:** The service deliberately trusts the gateway's signature verification and decodes without verification (documented in `jwt.rs`'s header). The gate must not introduce verification. Addresses NFR-03.
- **Decision:** Keep `jsonwebtoken::dangerous::insecure_decode`; no JWKS, no crypto, no `exp`/`iat`/`iss`/`aud` checks in Storage. `exp`/`iat` remain `Option<i64>` fields, parsed but not enforced here.
- **Rationale:** Signature verification is the gateway's established job (shared with the Identity service). Adding JWKS would be scope creep (Phase 1 `NFR-04` is a separate defense-in-depth spec).
- **Consequences:** If Storage is ever exposed directly (gateway bypassed), a forged JWT with `entitlements: ["storage"]` passes — the gate trusts the gateway's signature check. This is the accepted trust model; Phase 1 `NFR-04` JWKS verification is the defense-in-depth. See §6 "Known risks".

## 4. Data Model

No persistence changes. The only data shape change is the in-memory `Claims` struct.

```rust
// src/utils/jwt.rs
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    pub user_id: String,
    pub exp: Option<i64>,
    pub iat: Option<i64>,
    pub entitlements: Option<Vec<String>>,   // NEW — absent when empty (Option → None)
}
```

- **`entitlements`** is `Option<Vec<String>>`: `None` when the JWT omits the claim (absent == empty, per the frozen contract). A wrong-typed value (object/string) fails `serde` deserialization and maps to 401 (AC-09).
- **`Clone`** is added so the middleware can insert the decoded `Claims` into request extensions and the extractor can read it out (D6).
- **Field names:** `Claims` uses default `serde` snake_case field names (`user_id`, `entitlements`, …) matching the JWT's snake_case claims — no `#[serde(rename)]` needed. A unit test decodes a synthetic JWT carrying every field and asserts each populates (catches any field-name drift).

**JWT payload examples:**

```jsonc
// Entitled Principal
{ "user_id": "abc123", "exp": 9999999999, "iat": 1700000000, "entitlements": ["storage"] }

// Non-entitled Principal — no entitlements claim (== [])
{ "user_id": "abc123", "exp": 9999999999, "iat": 1700000000 }
```

## 5. API / Interface Design

### 5.1 `src/utils/jwt.rs` (modified)

```rust
pub fn extract_claims_from_jwt(auth_header: &str) -> Result<Claims, StorageError>;
//    non-"Bearer " prefix  → StorageError::JwtParse (→ 401)
//    undecodable payload   → StorageError::JwtParse (→ 401)
//    wrong-typed claims    → StorageError::JwtParse (serde decode failure → 401)
//    success               → Ok(Claims)

pub fn has_storage_entitlement(claims: &Claims) -> bool;
//    claims.entitlements.as_deref().unwrap_or(&[]).iter().any(|e| e == "storage")
```

`extract_user_id_from_jwt` is **removed** — its logic folds into `extract_claims_from_jwt` + the `StorageUser` extractor (REQ-02, REQ-10).

### 5.2 `src/handler/http/entitlement.rs` (new — middleware + extractor)

```rust
// Middleware — the gate (applied via route_layer on the protected sub-router)
pub async fn entitlement_gate(mut req: Request, next: Next) -> Result<Response, HttpError> {
    let header = req.headers().get("X-From-The-Hart-Authorization")
        .and_then(|h| h.to_str().ok())
        .ok_or_else(|| /* 401 UNAUTHORIZED */)?;                    // missing header → 401

    let claims = extract_claims_from_jwt(header)
        .map_err(HttpError::from)?;                                  // decode fail → 401

    if !has_storage_entitlement(&claims) {
        return Err(HttpError::from(StorageError::Forbidden {
            context: "Missing required entitlement: storage".into(),
        }));                                                          // → 403 FORBIDDEN
    }

    req.extensions_mut().insert(claims);                              // handoff, no re-decode
    Ok(next.run(req).await)
}

// Extractor — typed handoff
pub struct StorageUser(pub String);   // the caller's user_id

impl<S: Send + Sync> FromRequestParts<S> for StorageUser {
    type Rejection = HttpError;
    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let claims = parts.extensions.get::<Claims>().cloned()
            .ok_or_else(|| /* 401 UNAUTHORIZED */)?;                  // extension absent → 401 (never 500)
        Ok(StorageUser(claims.user_id))
    }
}

// Also required (not shown above): `impl aide::OperationInput for StorageUser {}`.
// `aide`'s `api_route` requires every handler argument to implement `OperationInput`;
// without it, `routing::get_with(...)`/`post_with(...)` fail to compile with
// "the trait bound `...: OperationInput` is not satisfied". The impl is empty —
// 401/403 are documented per-route instead of inferred from the extractor.
```

> **Implementation note (added after T004):** the `OperationInput` impl was not
> anticipated in the approved design and cost one compile cycle. Any future custom
> extractor used in an `api_route` handler needs the same one-liner.

### 5.3 Handlers (modified)

```rust
// access.rs — was: headers: HeaderMap + extract_user_id_from_jwt
pub async fn get_signed_access(State(state): State<AppState>, StorageUser(user_id): StorageUser) -> ...

// folder.rs — was: headers: HeaderMap + extract_user_id_from_jwt
pub async fn create_folder(State(state): State<AppState>, StorageUser(user_id): StorageUser, Json(body): Json<CreateFolderRequest>) -> ...

// list.rs — was: no identity at all; gate now enforced by middleware
pub async fn handle_file_request(State(state): State<AppState>, _user: StorageUser, Path(path): Path<PathParams>, Query(params): Query<ListParams>) -> ...
```

For `list.rs`, `_user` is taken for the compile-time gate guarantee and forward-compatibility with Phase 1 owner-matching; business logic still reads the path `user_id` today.

### 5.4 Router (modified — `src/handler/http/routes.rs`)

```rust
let protected = ApiRouter::new()
    .api_route("/access",  routing::get_with(access::get_signed_access,  access::get_signed_access_docs))
    .api_route("/folders", routing::post_with(folder::create_folder,      folder::create_folder_docs))
    .route("/{user_id}",         axum::routing::get(list::handle_file_request))
    .route("/{user_id}/",        axum::routing::get(list::handle_file_request))
    .route("/{user_id}/{*path}", axum::routing::get(list::handle_file_request))
    .route_layer(middleware::from_fn(entitlement_gate));      // gate only these

let storage_router = ApiRouter::new()
    .api_route("/health", routing::get_with(health::health, health::health_docs))
    .route("/documentation/openapi.json", routing::get_with(/* openapi json */))
    .route("/documentation", Swagger::new("/storage/documentation/openapi.json").with_title("...").axum_route())
    .merge(protected);                                        // public routes outside the gate
```

`ApiRouter` (aide 0.16) exposes both `merge` and `route_layer` (verified against the crate source), so the OpenAPI collection (`finish_api_with`) is unaffected by the split.

### 5.5 Error response contract (stable, for the website spec)

```
401 UNAUTHORIZED
{ "error": { "code": "UNAUTHORIZED", "message": "Invalid or missing authentication token", "details": null } }

403 FORBIDDEN
{ "error": { "code": "FORBIDDEN", "message": "Forbidden", "details": null } }
```

## 6. Security Considerations

### Authentication

The service does **not** verify the token — it decodes parse-only (`insecure_decode`). Authentication (signature verification) is the gateway's job (REQ-14, NFR-03). This is unchanged and documented in `jwt.rs`.

### Authorization (permissions matrix)

| Endpoint | Required |
|----------|----------|
| `GET /storage/health`, `GET /storage/documentation*` | none (public) |
| `GET /storage/access` | `"storage"` in JWT `entitlements` |
| `POST /storage/folders` | `"storage"` in JWT `entitlements` |
| `GET /storage/{user_id}*` | `"storage"` in JWT `entitlements` |

The check is identical everywhere (a single middleware) and **fails closed** (NFR-02): absent/empty/non-matching → 403, never forwarded.

### Known risks & accepted behaviors

- **Parse-only forgeability (accepted):** the gate does not verify the JWT signature. If the gateway is bypassed or misconfigured, anyone can forge a token with `entitlements: ["storage"]`. This is the pre-existing trust model (brief D8); Phase 1 `NFR-04` JWKS verification is the future defense. No in-service mitigation is added here.
- **Header spoofing (non-issue):** the gateway's `aws-auth.ts` *overwrites* `X-From-The-Hart-Authorization` with the incoming `Authorization` header (`headers.set(...)`, not append), so a client cannot inject a forged `X-From-The-Hart-Authorization` that survives the gateway. Documented as an assumption.
- **Route precedence (pre-existing):** Axum literal segments (`/access`, `/folders`, `/health`, `/documentation`) win over the `{user_id}` catch-all. Therefore `GET /storage/folders` resolves to `{user_id} = "folders"` (a file/folder request), not the `POST /folders` handler, and `POST /storage/access` has no POST route → 405. The gate applies to whatever route matches; it does not change this precedence. These behaviors are pre-existing and unchanged.

### Data protection

- **In transit:** HTTPS end-to-end (gateway terminates TLS, forwards to Lambda); tokens over HTTPS only.
- **At rest:** no new persistence; `entitlements` is only read in-memory.
- **Token hygiene:** the raw JWT and authorization header are never logged (NFR-06). The `Forbidden` context is a fixed string with no token material.

### Input validation

The gate does not validate business inputs — it reads one header, decodes it, and checks one claim. All malformed-token cases map to 401 (REQ-07); business input validation is unchanged in the handlers.

### Rate limiting

None added. The gate is a local, stateless check (no network/DB), so it introduces no rate-limit surface. Gateway-level controls are unchanged.

## 7. Performance Considerations

### Expected load

Single-digit concurrent requests; the gate adds one in-memory decode per request.

### Performance targets

| Operation | Target |
|-----------|--------|
| Gate (header read + `insecure_decode` + predicate) | < 1 ms P99 (NFR-01) |
| Decodes per request | exactly 1 (REQ-05) |
| Network / DB / S3 calls introduced | 0 |

### Optimization strategy

None needed. `insecure_decode` is base64 + JSON deserialization (no RSA/JWKS fetch). The single-decode pattern (D6) is the only optimization — no caching, no memoization.

### Monitoring

| Metric | Signal |
|--------|--------|
| Entitlement denial | 403 via the existing `From<StorageError>` logging path (observable in CloudWatch/Lambda logs) |
| Unauthenticated | 401 via the existing `JwtParse` mapping |

No new metrics or dashboards — the gate reuses the existing structured `tracing` error logging.

## 8. Error Handling

### Error response format (unchanged — storage envelope)

```json
{ "error": { "code": "...", "message": "...", "details": null } }
```

### Error matrix

| Scenario | Status | `code` | `message` | `details` |
|----------|--------|--------|-----------|-----------|
| Missing `X-From-The-Hart-Authorization` | 401 | `UNAUTHORIZED` | `Invalid or missing authentication token` | `null` |
| Non-`Bearer` prefix | 401 | `UNAUTHORIZED` | `Invalid or missing authentication token` | `null` |
| Undecodable JWT payload | 401 | `UNAUTHORIZED` | `Invalid or missing authentication token` | `null` |
| Wrong-typed `entitlements` (serde fail) | 401 | `UNAUTHORIZED` | `Invalid or missing authentication token` | `null` |
| Absent / empty / non-`"storage"` `entitlements` | 403 | `FORBIDDEN` | `Forbidden` | `null` |
| Entitled | — (proceeds to handler) | — | — | — |

### Mapping implementation

- `StorageError::JwtParse` → 401 `UNAUTHORIZED` (existing mapping, unchanged — REQ-07). All `jsonwebtoken` decode failures (including a wrong-typed `entitlements` field surfacing as a `serde`/`jsonwebtoken` `ErrorKind`) collapse into `JwtParse`; verify during T002 that no distinct error kind needs a separate arm (design F-13).
- **`WWW-Authenticate` is deliberately omitted** on 401 (and 403) — this is a JSON API behind a gateway, not a browser auth challenge, and the existing 401 path already omits it. Unchanged.
- `StorageError::Forbidden` → 403 `FORBIDDEN` (new arm in `From<StorageError> for HttpError` — REQ-08). Its `context` is logged via the existing `tracing::error!(error = ?err, ...)` line but not returned.
- The missing-header case is handled by the middleware directly as a 401 (no `StorageError` round-trip needed).

### Logging strategy

| Event | Level | What's logged |
|-------|-------|---------------|
| Entitlement denial | ERROR (existing `From` path) | `StorageError::Forbidden { context: "Missing required entitlement: storage" }` — fixed string, no token |
| Unauthenticated (decode fail) | ERROR (existing `From` path) | `StorageError::JwtParse` — no token |

Raw JWTs and `Authorization` headers are never logged (NFR-06).

## 9. Testing Strategy

All tests are hermetic (no network). Hand-crafted JWTs with fake signatures (existing `jwt.rs` pattern) are used throughout.

### Unit tests — `src/utils/jwt.rs` (`#[cfg(test)]`)

- `extract_claims_from_jwt`: success (entitled + non-entitled payloads), non-`Bearer` prefix, undecodable token.
- `has_storage_entitlement`: absent (`None`) → false; `[]` → false; `["other"]` → false; `["storage"]` → true; `["storage","other"]` → true; `["storagex"]` → false; `["Storage"]` → false (exact, case-sensitive). (AC-02…AC-06)

### Unit tests — `src/handler/http/entitlement.rs` (`#[cfg(test)]`)

- `StorageUser` extractor: reads `Claims` from extensions → yields `user_id`; absent extension → 401 rejection. (REQ-09)

### Route-level tests — `src/handler/http/routes.rs` (or co-located, `axum_test::TestServer`)

- Non-entitled token → **403** `FORBIDDEN` envelope on `/storage/access`, `/storage/folders`, and `/storage/{user_id}` (a representative wildcard path). (AC-02…AC-04, AC-06)
- Missing header → **401**; malformed token → **401**. (AC-07…AC-09)
- Entitled token → business logic proceeds (existing assertions hold with an entitled fixture). (AC-01, AC-05)
- `/storage/health` and `/storage/documentation/openapi.json` → **200** with no token. (AC-10)

### Route-test fixtures & mocks

- Route-level tests use the existing mock `AppState` (strict mocks that panic on exhaustion) via `configure_routes(create_test_state())` — same pattern as the existing `routes.rs` OpenAPI tests.
- Route-level tests are co-located `#[cfg(test)]` modules (NOT `tests/` integration crates) — consistent with the storage convention.
- **Denied-path assertion:** 401/403 route tests MUST also assert that the mock repository/metadata service was **not** invoked (the strict mock's exhaustion/panic, or a call counter, proves "business logic did not execute" per AC-02/03/04/07/08).
- **Routing-semantics regression tests:** (a) a request to an unmatched path under `/storage/` returns 404 (not 401/403) — proving `route_layer` only wraps matched routes; (b) a malformed `X-From-The-Hart-Authorization` sent to `/storage/health` still returns 200 — proving the public router is outside the layer.

### Existing test churn (expected — REQ-12)

| File | Tests | Change |
|------|-------|--------|
| `src/utils/jwt.rs` | 3 (`test_extract_user_id_*`) | Rename to `test_extract_claims_*`; add `entitlements` cases |
| `src/handler/http/access.rs` | 2 handler tests | Rewrite: handler now takes `StorageUser`; the cloudfront-not-configured test needs an entitled fixture; the missing-header case moves to a route-level 401 test |
| `src/handler/http/folder.rs` | 6 handler tests | Rewrite: handlers take `StorageUser`; fixtures with JWTs gain `entitlements: ["storage"]`; missing-header/invalid-jwt become route-level tests |
| `src/handler/http/list.rs` | 2 handler tests | Add `StorageUser` param (constructed directly) or move to route-level |
| `src/handler/http/routes.rs` | 4 OpenAPI tests | Should stay green (OpenAPI collection is unaffected by the route split); add 403-documentation assertions |

### Coverage targets

- `has_storage_entitlement`: 100% of the decision matrix (6+ cases).
- Middleware: 401 (missing, non-Bearer, undecodable), 403 (absent/empty/other/exact-miss), and entitled-proceed.
- Every protected route: at least one 403-without-entitlement test (guards against a forgotten `route_layer`).

### Non-interference

`cargo test --all-targets` + `cargo clippy --all-targets --all-features` + `cargo fmt --check` must pass (SC-04). No new dependencies (NFR-05).
