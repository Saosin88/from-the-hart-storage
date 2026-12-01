# Requirements: Entitlement Gate (Storage Service)

> Traces to the owner's brief (`storage-entitlement-gate-spec-brief.md`) and the frozen JWT contract in the Auth service's access-control spec. This spec delivers exactly ONE capability: authoritative enforcement that only Principals whose JWT carries the `"storage"` entitlement may use the Storage API.

## 1. Summary

Add an authoritative, fail-closed entitlement gate to the Storage service. Every request to a protected Storage endpoint — `GET /storage/access`, `POST /storage/folders`, and all `GET /storage/{user_id}*` file/folder routes — must carry a JWT whose top-level `entitlements` claim contains the exact string `"storage"`; otherwise the request is rejected with `403 FORBIDDEN`. The gate is enforced **in the Storage service** (the domain-owning, authoritative boundary), not the gateway, mirroring how the Identity service enforces its own domain authorization while the gateway stays authentication-only. Public endpoints (`/storage/health`, `/storage/documentation`, `/storage/documentation/openapi.json`) remain public and untouched. **Who benefits:** the platform owner (who limits storage usage to the small set of Principals explicitly granted the `"storage"` entitlement) and the website (which receives a precise, stable 403 contract to render a graceful "no access" state).

## 2. User Stories

### User Story 1 — Entitlement Enforcement (Priority: P1)

As the platform owner, I want only Principals whose JWT carries the `"storage"` entitlement to use the Storage API, so that storage access is limited to the Principals I have explicitly granted it to.

**Independent Test:** Can be fully tested by issuing two hand-crafted JWTs (one with `entitlements: ["storage"]`, one without) and sending each to `/storage/access`, `/storage/folders`, and a `/storage/{user_id}*` route — verifying the entitled token reaches business logic while the other receives `403 FORBIDDEN`. Delivers the complete gate with no other feature required.

### User Story 2 — Public Endpoints Remain Public (Priority: P2)

As the service operator, I want `/storage/health` and `/storage/documentation*` to remain reachable without any JWT, so that health checks and API documentation keep working independently of authorization.

**Independent Test:** Can be fully tested by issuing `GET /storage/health` and `GET /storage/documentation/openapi.json` with no authorization header and verifying `200 OK`. Delivers standalone assurance that the gate is scoped only to protected endpoints.

## 3. Acceptance Criteria

- **AC-01:** Given a request to a protected endpoint (`/storage/access`, `/storage/folders`, or any `/storage/{user_id}*` route) with a well-formed JWT whose `entitlements` array includes the exact string `"storage"`, when the entitlement gate runs, then the request is not rejected by the gate and the handler executes (observable as the handler's normal business-logic response — e.g. `200`/`400`/`404`/`500` — rather than `403`).

- **AC-02:** Given a request to a protected endpoint with a well-formed JWT whose `entitlements` claim is **absent**, when the entitlement gate runs, then the response is `403` with the storage error envelope `{ "error": { "code": "FORBIDDEN", "message": "Forbidden", "details": null } }` and business logic does not execute.

- **AC-03:** Given a request to a protected endpoint with a well-formed JWT whose `entitlements` claim is an empty array `[]`, when the entitlement gate runs, then the response is `403 FORBIDDEN` (fail closed) and business logic does not execute.

- **AC-04:** Given a request to a protected endpoint with a well-formed JWT whose `entitlements` array contains values but none equal to `"storage"` (e.g. `["other"]`), when the entitlement gate runs, then the response is `403 FORBIDDEN` and business logic does not execute.

- **AC-05:** Given a request to a protected endpoint with a well-formed JWT whose `entitlements` array contains `"storage"` alongside other values (e.g. `["storage","other"]`), when the entitlement gate runs, then the request proceeds to business logic (no `403`).

- **AC-06:** Given a request to a protected endpoint with a well-formed JWT whose `entitlements` array contains a near-miss value such as `"storagex"` but not the exact `"storage"`, when the entitlement gate runs, then the response is `403 FORBIDDEN` (exact match only — no substring/prefix matching).

- **AC-07:** Given a request to a protected endpoint with a **missing** `X-From-The-Hart-Authorization` header, when the entitlement gate runs, then the response is `401 UNAUTHORIZED` and business logic does not execute.

- **AC-08:** Given a request to a protected endpoint with an `X-From-The-Hart-Authorization` header that is not a valid/decodable JWT (e.g. `Bearer invalid.token`), when the entitlement gate runs, then the response is `401 UNAUTHORIZED` (existing `JwtParse` path, unchanged) and business logic does not execute.

- **AC-09:** Given a request to a protected endpoint with a well-formed JWT whose `entitlements` field has the wrong JSON type (e.g. an object instead of an array), when the entitlement gate runs, then JWT deserialization fails and the response is `401 UNAUTHORIZED` (documented edge case — no special handling).

- **AC-10:** Given a request to `/storage/health`, `/storage/documentation`, or `/storage/documentation/openapi.json` with **no** authorization header, when the router dispatches it, then the response is `200` and no entitlement gate runs (public endpoints unchanged).

- **AC-11:** Given a protected handler wired behind `StorageUser` but with no `entitlement_gate` in its layer (a wiring defect), when a request reaches it, then the response is `401 UNAUTHORIZED` (the extractor fails cleanly) — never the default "missing extension" `500`.

- **AC-12:** Given a request to `GET /storage/documentation/openapi.json`, when the returned OpenAPI spec is inspected, then a `403` response is documented on `/storage/access`, `/storage/folders`, and the `/storage/{user_id}/{path}` wildcard route.

## 4. Functional Requirements

- **REQ-01:** The system MUST extend the `Claims` struct with a field `entitlements: Option<Vec<String>>` deserialized from the top-level JWT claim `entitlements`; a missing claim MUST deserialize to `None` (absent == empty, per the frozen JWT contract).

- **REQ-02:** The system MUST provide `extract_claims_from_jwt(header: &str) -> Result<Claims, StorageError>` that decodes the JWT payload into the full `Claims` object using the existing parse-only `jsonwebtoken::dangerous::insecure_decode` (trust model unchanged — signature verification is the gateway's job). This replaces the current `extract_user_id_from_jwt`, whose logic folds into this function.

- **REQ-03:** The system MUST provide a pure predicate `has_storage_entitlement(&Claims) -> bool` that returns `true` iff `claims.entitlements` contains the exact string `"storage"` (exact, case-sensitive match; no substring/prefix/allowlist).

- **REQ-04:** The system MUST enforce the gate via an Axum middleware applied **only** to the protected route group: `GET /storage/access`, `POST /storage/folders`, and all `GET /storage/{user_id}*` routes. `GET /storage/health`, `GET /storage/documentation`, and `GET /storage/documentation/openapi.json` MUST remain outside the gate.

- **REQ-05:** The middleware MUST read the JWT from the `X-From-The-Hart-Authorization` header and decode it **exactly once per request**; the decoded `Claims` MUST be inserted into request extensions for downstream use (no re-decode).

- **REQ-06:** When the JWT is well-formed but the `entitlements` claim is absent, empty, or does not contain `"storage"`, the middleware MUST return `403` with the storage error envelope `{ "error": { "code": "FORBIDDEN", "message": "Forbidden", "details": null } }` and MUST NOT invoke the handler (fail closed).

- **REQ-07:** When the header is missing, does not start with `Bearer `, or the payload cannot be decoded (including a wrong-typed `entitlements` field), the system MUST return `401 UNAUTHORIZED` and MUST NOT invoke the handler.

- **REQ-08:** The system MUST add a `StorageError::Forbidden { context: String }` variant and map it in `From<StorageError> for HttpError` to status `403`, code `"FORBIDDEN"`, message `"Forbidden"`, details `None`. The internal `context` (e.g. `"Missing required entitlement: storage"`) is for logs only and MUST NOT be returned to the client.

- **REQ-09:** The system MUST provide a `StorageUser` extractor (`FromRequestParts`) that reads the decoded `Claims` from request extensions and yields the `user_id` to handlers; if the extension is absent it MUST return a clean `401` (never the default "missing extension" 500).

- **REQ-10:** Protected handlers (`access`, `folder`, `list`) MUST obtain the caller identity via the `StorageUser` extractor and MUST NOT re-read or re-decode the authorization header.

- **REQ-11:** The OpenAPI documentation for `/storage/access`, `/storage/folders`, and the `/storage/{user_id}*` wildcard route MUST document the new `403` response (reusing the existing `HttpErrorResponse` schema).

- **REQ-12:** Existing test fixtures that carry JWTs without an `entitlements` claim MUST be updated to include `entitlements: ["storage"]` so existing business-logic tests remain green.

- **REQ-13:** The storage `CONTEXT.md` MUST gain an `Entitlement` glossary entry and a note that all protected endpoints require the `"storage"` entitlement.

- **REQ-14:** The API Gateway MUST NOT be changed for this capability — its job remains token validation and routing. The Storage service is the authoritative entitlement gate.

- **REQ-15:** The 403 response shape MUST be exactly `{ "error": { "code": "FORBIDDEN", "message": "Forbidden", "details": null } }` with HTTP status `403`, so the future website spec can rely on it as a stable contract.

## 5. Non-Functional Requirements

### Performance

- **NFR-01:** The gate MUST perform exactly one JWT decode per request, and that decode MUST be parse-only (base64 + JSON deserialization — no signature verification, no network, no DynamoDB/S3 I/O). Target overhead < 1 ms P99 at expected load (single-digit concurrent requests).

### Security

- **NFR-02:** Authorization MUST fail closed: an absent, empty, or `"storage"`-less `entitlements` claim MUST always yield `403` and never reach business logic.

- **NFR-03:** The existing trust model MUST be preserved: parse-only `insecure_decode`, with signature verification performed by the gateway before forwarding. No JWKS/crypto verification is added.

- **NFR-04:** The 403 message MUST be terse (`"Forbidden"`) and MUST NOT leak the required entitlement string or any internal context to the client. The descriptive context is logged server-side only.

- **NFR-05:** No new dependencies — `serde` + `jsonwebtoken` already cover the decode; `axum` 0.8 + `tower` already cover middleware/extractor. No DynamoDB, S3, Terraform, config, or `AppState` changes.

### Observability

- **NFR-06:** Entitlement denials MUST be observable in the logs (via the existing `From<StorageError> for HttpError` logging path). The raw JWT and authorization header MUST never be logged, and no `StorageError` variant's payload/`Display`/`Debug` (including `JwtParse`) MUST carry the raw token or header bytes — audit existing `JwtParse` construction during the `jwt.rs` refactor. Denial logs SHOULD include the decoded `user_id` and request path (never the token).

### Reliability

- **NFR-07:** The gate is stateless (no shared mutable state, no cache, no side effects), so it is safe under concurrency and adds no failure mode beyond the decode itself.

- **NFR-08:** Entitlement changes propagate on the target's next token refresh (staleness ≤ 1 hour). This is accepted and MUST NOT be "fixed" — no `revokeRefreshTokens`, no cache, no workarounds.

- **NFR-09:** The gate depends on the gateway continuing to forward `X-From-The-Hart-Authorization` to protected routes (verified in `aws-auth.ts`). A gateway regression that stops forwarding would yield 100% `401`s (fail-closed, not a security hole) — this is accepted and documented as an assumption; no in-service mitigation is built.

## 6. Key Entities

### Claims (extended)

Represents the decoded JWT payload used by the Storage service.

- **Key attributes:** `user_id: String`, `exp: Option<i64>`, `iat: Option<i64>`, `entitlements: Option<Vec<String>>` (NEW — absent when empty).
- **Relationships:** Derived from the Principal's ID token. Consumed by the gate (entitlement check) and by handlers (identity via `StorageUser`).

### Entitlement (existing — from Auth access-control spec)

A Principal-level (global) capability string (e.g. `"storage"`), carried as the top-level `entitlements: string[]` custom claim. Free-form and orthogonal to Identity roles.

- **Relationships:** Belongs to exactly one **Principal**. Storage interprets and enforces only the exact string `"storage"`; any other value is inert.

### StorageUser (new — derived)

The authenticated Principal's `user_id`, produced by the `StorageUser` extractor after the gate passes.

- **Shape:** a newtype `pub struct StorageUser(pub String)` — the single `user_id` (currently a Firebase UID — see TODO #15).
- **Relationships:** Derived from `Claims`. Handed to protected handlers in place of their prior manual header parsing.

## 7. Assumptions

- The gateway has already validated the JWT signature and, for Storage (AWS Lambda), copies the incoming `Authorization` header into `X-From-The-Hart-Authorization` before forwarding (verified in `aws-auth.ts`). Requests that fail gateway token validation never reach this service for protected routes.
- The `entitlements` claim is absent when the Principal holds none (frozen JWT contract from the Auth access-control spec, REQ-23).
- The website spec (a later, separate spec) will hide storage UI for non-entitled Principals and handle this 403 gracefully; this spec only guarantees the 403 shape.
- Only a small (single-digit) number of Principals hold the `"storage"` entitlement.
- The master `CONTEXT.md` and architecture doc already carry the `Entitlement` term (from the Auth access-control spec); the storage `CONTEXT.md` is the only glossary needing an addition here.

## 8. Constraints

- **Technology:** Rust, Axum 0.8, `jsonwebtoken` 10, `serde`. No new dependencies.
- **Envelope:** success `{ "data": ... }`, error `{ "error": { "code", "message", "details" } }` — the **storage** envelope, never the Auth/gateway `{ error: { message } }` shape.
- **Header:** the end-user JWT arrives as `X-From-The-Hart-Authorization: Bearer <token>` (canonical for the Storage service).
- **Fail closed:** no entitlement → 403, never forward.
- **Public endpoints** (`/storage/health`, `/storage/documentation*`) are untouched.
- **Quality gates:** `cargo test --all-targets`, `cargo clippy --all-targets --all-features`, `cargo fmt --check` must stay green.
- **No infra/schema changes:** no DynamoDB, S3, Terraform, config, or `AppState` changes, and no `Cargo.toml` changes (versions/features stay as pinned).
- **No root ADR files:** the architecture-significant decision (domain-not-gateway) was made by the owner pre-spec; decisions are recorded in `design.md` only.
- **Conventions:** 2018 module style (no `mod.rs`), `#[cfg(test)]` co-located tests, strict mocks (panic on exhaustion).

## 9. Non-Goals (explicitly out of scope)

- **Gateway changes of any kind** (the canceled gateway entitlement-gate spec; the gateway stays authn-only).
- **Per-resource authorization (owner-matching):** verifying that the path `user_id` equals the resource `owner_id` — this is Phase 1 (`REQ-19`, `AC-13`), NOT this spec.
- **Phase 1 user stories:** upload authorization, file deletion, folder deletion, the ObjectRemoved SQS handler.
- **TODO #15:** `owner_id`/`viewer_id` UID → Identity ID migration (a rename, not an authorization check).
- **Phase 2 multi-user sharing** (`phase_2_draft.md`).
- **JWT crypto-verification (JWKS):** Phase 1 `NFR-04` defense-in-depth, separate.
- **Website UI/UX** and its handling of the 403.
- **Identity/Auth service changes** (the entitlements claim is consumed, not produced, here).
- **Admin-role logic:** Storage reads only the `entitlements` claim; `admin` is irrelevant here.
- **TODO #7** (config refactor) and **TODO #8** (`FOLDER#` prefix cleanup).
- **Postman collection** (`Storage.postman_collection.json`) — example requests, not part of the test suite.

## 10. Edge Cases

- **Missing header** → `401 UNAUTHORIZED` (no credentials). Note: this is a deliberate change from the current handlers' `400` for a missing header, because the middleware now handles it first and 401 is the correct "unauthenticated" signal.
- **Non-`Bearer` prefix** → `401 UNAUTHORIZED`.
- **Undecodable JWT** (garbage payload, wrong segment count) → `401 UNAUTHORIZED` (existing `JwtParse` path, unchanged).
- **Wrong-typed `entitlements`** (e.g. object/string instead of array) → serde decode fails → `401 UNAUTHORIZED` (documented; no special handling).
- **Absent `entitlements`** → `403 FORBIDDEN`.
- **Empty `entitlements: []`** → `403 FORBIDDEN`.
- **`["other"]` / `["storagex"]` / `["Storage"]`** (near-miss, case-mismatch, substring) → `403 FORBIDDEN` (exact match only).
- **`["storage","other"]`** → allowed (any one exact match suffices).
- **Expired/not-yet-valid token** → NOT checked by this gate (parse-only; `exp`/`iat` validation is the gateway's job). A token that already passed the gateway is accepted.
- **Non-string `entitlements` element** (`["storage", null]` or `[123]`) → `serde` fails to deserialize `Vec<String>` → `401 UNAUTHORIZED`.
- **`"storage "` (trailing space) or `"STORAGE"`** → `403 FORBIDDEN` (exact, case-sensitive, no trimming).
- **Lowercase `bearer ` prefix** → `401 UNAUTHORIZED` (the `Bearer ` prefix match is case-sensitive).
- **Entitled caller accessing another user's path** → no owner-matching in this spec; behaves identically to today (Phase 1 `AC-13` is the only place owner-matching is introduced).
- **Concurrent requests** → the gate is stateless; no shared state, no race.
- **Third-party failure** → none possible; the gate performs no network or external I/O.
- **Extension missing at the extractor** (a handler wired behind the gate without the middleware, or a coding error) → the `StorageUser` extractor returns a clean `401`, never the default "missing extension" 500.

## 11. Success Criteria

- **SC-01:** A Principal whose JWT lacks the `"storage"` entitlement receives `403 FORBIDDEN` on `/storage/access`, `/storage/folders`, and every `/storage/{user_id}*` route, with zero side effects (no business logic executes).
- **SC-02:** All pre-existing tests in `access.rs`, `folder.rs`, and `list.rs` that asserted non-401/403 behavior for entitled callers still pass (after the `StorageUser` refactor) — no business-logic regression.
- **SC-03:** `/storage/health` and `/storage/documentation/openapi.json` return `200` with no token.
- **SC-04:** `cargo test --all-targets`, `cargo clippy --all-targets --all-features`, and `cargo fmt --check` all pass.
- **SC-05:** The gate introduces no new dependencies and no DynamoDB/S3/Terraform/config/`AppState`/`Cargo.toml` changes (verifiable by reviewing the diff).
- **SC-06:** `GET /storage/documentation/openapi.json` exposes a `403` response on `/storage/access`, `/storage/folders`, and the `/storage/{user_id}/{path}` wildcard route.

## 12. Glossary

| Term | Definition |
|------|-----------|
| **Entitlement** | A Principal-level capability string (e.g. `"storage"`) carried as the top-level `entitlements: string[]` custom claim. Free-form; each domain service enforces the exact string it expects. |
| **Principal** | The authenticated cryptographic entity (Firebase user). Holds credentials; carries claims in its ID token. |
| **Entitlement gate** | The authoritative, fail-closed check that a request's JWT carries the `"storage"` entitlement before any Storage business logic runs. |
| **Fail closed** | A missing, empty, or non-matching entitlement always denies (`403`); the request is never forwarded to business logic. |
| **Exact match** | The predicate `e == "storage"` — case-sensitive, no substring, no prefix, no allowlist. |
| **`X-From-The-Hart-Authorization`** | The header in which the gateway (for AWS Lambda backends) forwards the end-user JWT to the Storage service, after overwriting `Authorization` with SigV4. |
| **Storage error envelope** | The error body shape `{ "error": { "code", "message", "details" } }` (distinct from the Auth/gateway `{ error: { message } }` shape). |
| **StorageUser** | The Axum extractor (`FromRequestParts`) that reads the decoded `Claims` from request extensions and yields the caller's `user_id`. |
| **Staleness window** | The ≤ 1-hour delay between an entitlement change and its appearance in an already-issued token (ID token lifetime). Accepted for this spec. |

## 13. Open Questions

- **OQ-01 — Missing-header status code (RESOLVED as 401):** The current `access.rs`/`folder.rs` handlers return `400` for a missing header. This spec moves that handling into the middleware and returns `401 UNAUTHORIZED` (correct "no credentials" signal, consistent with the 401/403 split). If preserving `400` is preferred, the middleware error can be swapped in one place. Recommended: `401`.
- **OQ-02 — The brief's "three call sites" premise (RESOLVED):** The brief stated every protected handler already extracts the JWT, implying three call sites. In reality `list.rs` had **no** JWT extraction. The middleware design resolves this — the gate now covers `/{user_id}*` without requiring `list.rs` to hand-parse headers. No residual action.
