# Adversarial Spec Review: Entitlement Gate (Storage Service)

This is a well-structured spec, but it has meaningful gaps. Findings below are grouped by category and severity.

---

## 1. MISSING REQUIREMENTS

### F-01 — Missing requirements: Missing user story for `list.rs` behavior change
- **Category**: Missing Requirement
- **Severity**: High
- **Finding**: The spec silently changes `list.rs` from "no identity at all" to "requires `StorageUser` behind the gate." There is no user story or AC asserting what the caller experiences on `/storage/{user_id}*` routes *before* Phase 1 owner-matching (i.e., can a `"storage"`-entitled user still read *any* user's files?). AC-01 only guarantees "handler executes"; it does not pin down whether `list` now behaves identically to before. A regression here (e.g., accidentally introducing owner-matching early) would pass all ACs.
- **Suggestion**: Add an AC: "Given an entitled JWT for user A, when calling `GET /storage/{user_id_B}`, then the response matches pre-change behavior (no owner-match enforcement in this spec) — Phase 1 `AC-13` is the *only* place owner-matching is introduced."

### F-02 — Missing requirements: No AC for the `StorageUser` extension-absent fallback
- **Category**: Missing Requirement
- **Severity**: Medium
- **Finding**: REQ-09 and Edge Cases describe the extractor returning a clean 401 if the extension is absent (a coding-error case), but there is no AC or test task tying this to a route-level scenario. T004 tests it in isolation, but there is no integration test proving the "handler wired without middleware" failure mode returns 401, not 500.
- **Suggestion**: Add AC-11: "Given a handler registered behind `StorageUser` but without `entitlement_gate` in the layer, when a request reaches it, then the response is `401` (never `500`)." Add a corresponding test in T004 or T006.

### F-03 — Missing requirements: No Non-Functional Requirement for logging content/PII
- **Category**: Missing Requirement
- **Severity**: Medium
- **Finding**: NFR-06 says "raw JWT and authorization header MUST never be logged" — but the existing `From<StorageError> for HttpError` logs `error = ?err`. If `StorageError::JwtParse` today ever contains the token string (common in `jsonwebtoken` errors), this leaks. The spec doesn't audit or constrain the existing `JwtParse` payload.
- **Suggestion**: Add NFR: "`StorageError::JwtParse` MUST NOT carry the raw token or header bytes in its payload/`Display`/`Debug`; audit and remediate existing uses before shipping."

### F-04 — Missing requirements: No reliability NFR for the gateway contract drift
- **Category**: Missing Requirement
- **Severity**: Medium
- **Finding**: The entire gate depends on the gateway continuing to forward `X-From-The-Hart-Authorization` on `/storage/*`. Assumptions §7 references `aws-auth.ts` "verified", but there is no ongoing contract test, no assertion the header continues to be set, and no failure mode if a gateway deploy drops it (result: 100% 401s, silent to this team).
- **Suggestion**: Add NFR: "A contract test (or smoke check) MUST verify the gateway sets `X-From-The-Hart-Authorization` on protected routes; a regression in the gateway produces a documented 100%-401 failure, not a security hole (fail-closed holds)." Or explicitly call this out as an accepted risk.

### F-05 — Missing requirements: No acceptance criterion for the "double-decode is impossible" invariant
- **Category**: Missing Requirement
- **Severity**: Low
- **Finding**: NFR-01 and REQ-05 state "exactly one decode per request," but there is no testable acceptance criterion. A future handler added with `HeaderMap` and its own `extract_claims_from_jwt` would silently violate it. No test asserts single-decode (e.g., a counter/mock).
- **Suggestion**: Add AC/NFR test: "A request through the gate results in exactly one call to `insecure_decode` (verified via a counter in tests or a spy fixture)." Also note in T005/T006.

### F-06 — Missing requirements: 403 `WWW-Authenticate` / RFC 7235 conformance not addressed
- **Category**: Missing Requirement
- **Severity**: Low
- **Finding**: A `401` response per RFC 7235 SHOULD include a `WWW-Authenticate` header. The spec defines the body shape but says nothing about headers, and does not decide whether to emit it. This is a stable-contract gap for the website.
- **Suggestion**: State explicitly whether `WWW-Authenticate` is emitted on 401 (recommend: yes, `Bearer`), or document its deliberate omission.

### F-07 — Missing requirements: `entitlements` containing null / non-string elements
- **Category**: Missing Requirement
- **Severity**: Medium
- **Finding**: Edge Cases cover absent, empty, `["other"]`, `["storagex"]`, `["Storage"]`. They do **not** cover `["storage", null]`, `[123]`, `["storage", 42]`, or `["stor\u0000age"]`. With `serde` on `Vec<String>` these fail deserialization → 401 — but this is not stated, and the substring/trailing-whitespace case `"storage "` (with a trailing space) is not enumerated. AC-06 only says "no substring/prefix."
- **Suggestion**: Add edge cases: `[123]` (wrong element type → 401 via serde), `["storage "]` (trailing space → 403, exact match), `["STORAGE"]` → 403. Add these to T002/T006 edge cases.

### F-08 — Missing requirements: No `Key Entities` for the middleware/extractor as a data shape
- **Category**: Missing Requirement
- **Severity**: Low
- **Finding**: `StorageUser(String)` is a new type but its defining shape is only in design §5.2. Requirements §6 lists it with only "a single `String`." Whether it's a newtype, tuple struct, or named field matters for tests and mock-heavy downstream handlers.
- **Suggestion**: Pin down `StorageUser` shape in requirements (`StorageUser(pub String)` or named field) — or explicitly defer with a note.

### F-09 — Missing requirements: No user story / AC for the OpenAPI 403 documentation
- **Category**: Missing Requirement
- **Severity**: Low
- **Finding**: REQ-11 and T008 add OpenAPI docs, but no AC asserts "the OpenAPI schema includes a 403 for these three routes." T008 is a task, but AC verification is only "cargo test passes." Acknowledge as polish, or add AC-12 with a test assertion.
- **Suggestion**: Add AC-12 or a Success Criteria item: "GET `/storage/documentation/openapi.json` shows a `403` response on `/access`, `/folders`, `/storage/{user_id}*`."

### F-10 — Missing requirements: NFR for target language/toolchain pinning
- **Category**: Missing Requirement
- **Severity**: Low
- **Finding**: Constraints say "Rust, Axum 0.8, `jsonwebtoken` 10." Design adds "Rust 2021 edition." No pin on patch version, MSRV, or how `jsonwebtoken` 10's `insecure_decode` behaves at edge cases (e.g., whether `exp` is ignored vs parsed). Much is "existing" but not confirmed.
- **Suggestion**: State explicit `Cargo.toml` versions or "no changes to `Cargo.toml`" — and add to Constraints that the existing pinning is authoritative.

### F-11 — Missing requirements: No priority on NFRs
- **Category**: Missing Requirement
- **Severity**: Low
- **Finding**: NFR-01..08 have no priority and no independent test descriptions. If load changes, what is negotiable? The <1ms P99 has no capacity plan.
- **Suggestion**: Tag each NFR P1/P2 or link to the "must/sow" phrasing already present.

### F-12 — Missing requirements: Success criteria are not all independently measurable
- **Category**: Missing Requirement
- **Severity**: Medium
- **Finding**: SC-02 ("no regression") is vague — what constitutes the regression baseline? SC-05 ("verifiable by reviewing the diff") is a manual test. The spec never states how SC-02 will be measured (which tests, what metrics).
- **Suggestion**: SC-02: "All pre-existing tests in `access.rs`, `folder.rs`, `list.rs` that asserted non-401/403 behavior for entitled callers still pass." SC-05: "Diff review checklist item exists in PR template" or generate a `cargo tree`-based check asserting no new deps.

---

## 2. UNSTATED ASSUMPTIONS

### F-13 — Unstated assumption: `insecure_decode` behavior on malformed JSON vs. wrong-type
- **Category**: Unstated Assumption
- **Severity**: High
- **Finding**: The spec claims wrong-typed `entitlements` maps to 401 (AC-09, REQ-07) "via serde decode failure," implying `insecure_decode` deserializes into `Claims`. But `jsonwebtoken::dangerous::insecure_decode` in v10 returns a typed `TokenData` only if you deserialize; it *can be used* to deserialize into a caller struct — but the exact behavior on `Vec<String>` vs object, and whether it wraps the error as `JwtParse` or `Json`, is not verified. The spec collapses multiple library error variants into `JwtParse`.
- **Suggestion**: Pin the mapping in Design §8 (which `jsonwebtoken::errors::ErrorKind` → `StorageError::JwtParse`) and add a note "verified in T002. If a distinct error kind emerges, add an arm."

### F-14 — Unstated assumption: `route_layer` semantics with `aide`'s `ApiRouter`
- **Category**: Unstated Assumption
- **Severity**: High
- **Finding**: Design §5.4 comments "`ApiRouter` (aide 0.16) exposes both `merge` and `route_layer` (verified against the crate source)." Design D2 relies on `route_layer` keeping 404s as 404s and not applying to unmatched routes — this is Axum behavior, but it's asserted, not tested. A subtle aide/Axum version bump could change it.
- **Suggestion**: Add an explicit regression test in T005/T007: "A request to a nonexistent path under `/storage/` returns 404 (not 401/403) — proving `route_layer` only covers matched routes."

### F-15 — Unstated assumption: The gateway will not strip/alter the header
- **Category**: Unstated Assumption
- **Severity**: Medium
- **Finding**: Assumptions say the gateway "copies the incoming `Authorization` header into `X-From-The-Hart-Authorization`." What if the gateway overwrites an *existing* `X-From-The-Hart-Authorization` sent by a client (spoofing concern)? If a client sends `X-From-The-Hart-Authorization: Bearer <forged>` and the gateway doesn't overwrite, the client controls the token.
- **Suggestion**: Add explicit assumption + threat-model note: "Gateway overwrites (not appends) `X-From-The-Hart-Authorization`; clients cannot inject a proxy header. If gateway behavior is append/skip, document the threat." Also state what happens if the gateway is not in the path (direct invocation) — should be blocked at infra level, not in-app.

### F-16 — Unstated assumption: performance target
- **Category**: Unstated Assumption
- **Severity**: Low
- **Finding**: "< 1 ms P99 at expected load (single-digit concurrent)" — no measurement method, no environment (Lambda cold start vs warm? Local benchmark vs production). P99 on single-digit concurrency is trivially small; the target is essentially unverifiable and likely meaningless.
- **Suggestion**: Replace with: "The decode is O(payload) base64 + JSON; verified by a unit benchmark < 100 µs on reference hardware (dev laptop)" or delete the P99 framing as unsupported.

### F-17 — Unstated assumption: `Claims` field name(s) vs. JWT claim name(s)
- **Category**: Unstated Assumption
- **Severity**: Medium
- **Finding**: The spec says `Claims` has `user_id: String` and the JWT carries `user_id`, `exp`, `iat`, `entitlements`. But snake_case Rust ↔ snake_case JSON field names are assumed to match exactly. If the JWT uses `camelCase` or a `sub` claim, `serde` will fail silently (returning `None`/error). No `#[serde(rename)]` is mentioned.
- **Suggestion**: Explicitly state the JSON field names and any `#[serde(rename_all)]` in Design §4. Add a test that decodes a real-format (synthetic) JWT into `Claims` and asserts all fields populate.

### F-18 — Unstated assumption: Existing 401 message is canonical
- **Category**: Unstated Assumption
- **Severity**: Low
- **Finding**: Design §5.5 fixes 401 body as `"Invalid or missing authentication token"`. This must match what `StorageError::JwtParse` already produces via `From`. If it doesn't, the extractor/middleware hand-crafted 401 will diverge from the existing 401 (two 401 messages in the same service). Not verified.
- **Suggestion**: Add a test T003/T004 asserting the existing `JwtParse → 401` shape exactly matches the middleware's 401 shape.

### F-19 — Unstated assumption: "small (single-digit) Principals" justifies no rate limiting / no cache
- **Category**: Unstated Assumption
- **Severity**: Low
- **Finding**: Performance and reliability sections rely on "single-digit concurrent requests." This is a load assumption with no monitoring tripwire. If scale grows 100×, the design still works (stateless) — but NFR-08's "1-hour staleness" also assumes frequent token issuance. Both are asserted, neither is enforced or monitored.
- **Suggestion**: State as an assumption with a "if scale changes, re-evaluate" hook. Consider a metric/log on 403 rate to detect abuse.

### F-20 — Unstated assumption: `cargo test --all-targets` covers `TestServer` integration tests
- **Category**: Unstated Assumption
- **Severity**: Low
- **Finding**: `--all-targets` covers test binaries but not binaries under `benches/`; nothing in the spec states whether route-level tests live in unit test modules (`#[cfg(test)]`) or integration test crates (`tests/`). This affects "co-located tests" convention claim.
- **Suggestion**: Clarify in Constraints: route-level tests live in co-located `#[cfg(test)]` modules (as Design §9 implies) — confirm that `TestServer` works from a unit-test module.

---

## 3. DESIGN GAPS

### F-21 — Design gap: `route_layer` vs `layer` semantics and ordering
- **Category**: Design Gap
- **Severity**: High
- **Finding**: Design §5.4 uses `.route_layer(...)` on the protected sub-router **before** merging with the public sub-router. Whether `route_layer`'s middleware stack interacts correctly with `merge` and `finish_api_with` (OpenAPI) is asserted in D7/§5.4 but not tested — and `route_layer` (unlike `layer`) will not apply to fallback routes, which is correct behavior but *must be verified* (see F-14). No test task asserts "public routes are NOT behind the middleware" — that's actually T007's job, but it's framed as "assert 200," not "assert middleware didn't run."
- **Suggestion**: In T007, add an assertion that the `entitlement_gate` function is not invoked for `/health` (via a spy/counter, or by sending a malformed JWT header to `/health` and asserting 200, not 401). This distinguishes "route outside the layer" from "route inside the layer but middleware didn't reject."

### F-22 — Design gap: `_user: StorageUser` in `list.rs` — unused parameter
- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: Design §5.3 has `handle_file_request(..., _user: StorageUser, ...)` that is intentionally unused. Rust will warn (which clippy escalation could flag, though `_` prefix silences). More importantly, the extractor *runs* on every request — so it defends against a "wired behind gate without middleware" scenario — but if a developer removes it as "dead code," they lose the compile-time guarantee. There is no REQ/AC forbidding its removal.
- **Suggestion**: Add a comment convention (design §5.3) explaining why `_user: StorageUser` exists. Add a test or clippy exception note. Or add AC: "`list.rs` request without `X-From-The-Hart-Authorization` → 401 (via `StorageUser` extractor / middleware)."

### F-23 — Design gap: Error type mismatch in middleware return
- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: Design §5.2 middleware returns `Result<Response, HttpError>`. Axum's `from_fn` requirements: the error type must implement `IntoResponse`. `HttpError` presumably does. But the middleware uses `map_err(HttpError::from)?` on `extract_claims_from_jwt` which returns `Result<_, StorageError>`, so `HttpError::from(StorageError)`. Fine. However, `next.run(req).await` returns `Response`, and there's no handling if the handler itself panics or returns an error — the middleware doesn't convert that. Probably fine, but not documented.
- **Suggestion**: Add a note in Design §5.2/§8: "Handler responses pass through unchanged; the middleware is a pure guard."

### F-24 — Design gap: 403 shape exactness for `details`
- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: AC-02 requires `"details": null`. What if the `HttpError` serializer omits the field when `None` (serde `skip_serializing_if = "Option::is_none"`)? Then the shape becomes `{ "error": { "code": "FORBIDDEN", "message": "Forbidden" } }` — a *breaking stable contract*. The spec asserts "MUST be exactly" the shape but does not verify the existing `HttpError` serializer's behavior on `None`.
- **Suggestion**: Add to T003 or a new T-test: assert response body bytes equal exact JSON `{"error":{"code":"FORBIDDEN","message":"Forbidden","details":null}}` (using `serde_json::json!` comparison, not field-by-field).

### F-25 — Design gap: What happens to non-ASCII/whitespace headers?
- **Category**: Design Gap
- **Severity**: Low
- **Finding**: `req.headers().get(...).and_then(|h| h.to_str().ok())` returns `Ok` only for valid ASCII. What if the header has non-visible ASCII (technically valid but invalid in HTTP)? `to_str()` returns `Err`, code drops to `ok_or` → 401. OK. But "does not start with `Bearer `" (leading space, lowercase `bearer`) — Assumptions/constraints use capital `Bearer `. Is `bearer` (lowercase) accepted? Not stated. Not addressed in edge cases either.
- **Suggestion**: Add to Edge Cases: "Header prefix match is case-sensitive `Bearer ` (not `bearer`)." Or state explicitly "case-insensitive per RFC 7230 auth scheme" and use `to_ascii_lowercase` — but then add the corresponding edge case.

### F-26 — Design gap: No transaction/consistency, but observability of the "denied" event
- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: NFR-06 and Design §8 say denials are logged at ERROR via the existing path. But the Spec doesn't define a structured log field (e.g., `user_id`, `route`, `entitlement_check: denied`) — only that `StorageError::Forbidden { context: "Missing required entitlement: storage" }` is logged. Without `user_id` in the log (which is available from `Claims`, decoded *before* denial), debugging is limited, and no denial metric can be derived.
- **Suggestion**: Add to Design §8/Observability: "Denial log includes a structured field `user_id` (from the decoded `Claims`) and `path`, but never the raw token. Recommend adding `Forbidden { context, user_id }` if it doesn't leak token data." Or explicit: no user_id to avoid PII — justify either way.

### F-27 — Design gap: 401 from middleware — is `WWW-Authenticate` sent? (see F-06)
- **Category**: Design Gap
- **Severity**: Low
- **Finding**: Companion to F-06. Not addressed.
- **Suggestion**: Explicit decision in Design §8.

### F-28 — Design gap: No documentation of the "handler test" refactor ripple
- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: Design §9 lists the *churn* (existing handler tests must be updated), but there is no design note explaining what the direct handler tests look like after refactor (they construct `StorageUser` directly — but bypass the gate, so they no longer test the middleware). This is fine, but the "how much is still tested?" question is unanswered. It's also not clear whether existing tests asserting business logic still run in the gate path (route-level) or only in isolation (unit handler).
- **Suggestion**: Add a Testing Strategy note: "Post-refactor: handler tests exercise business logic (unit); route-level gate tests exercise AC-01..AC-10 (integration). Both are required. Handler tests must not be treated as covering AC-01..AC-10."

### F-29 — Design gap: 403 response and the "business logic did not execute" invariant
- **Category**: Design Gap
- **Severity**: High
- **Finding**: Multiple ACs assert "business logic does not execute" (AC-02, AC-03, AC-04, AC-07, AC-08). But there is no test task that *actually asserts* this. T005's RED test asserts 403 status, not "handler did not run." A middleware that runs the handler *and then* returns 403 would pass a status-only test.
- **Suggestion**: Add explicit test in T005/T006 using a mock State (or spy fixture) that counts handler invocations; assert 0 on 403/401 paths and ≥1 on entitled paths. This is the only way to verify "business logic does not execute" as stated.

### F-30 — Design gap: `TestServer` fixture and state — how is `AppState` mocked?
- **Category**: Design Gap
- **Severity**: Medium
- **Finding**: Design §9 references `axum_test::TestServer` on `configure_routes`, but `configure_routes` presumably needs `AppState` (DynamoDB client, S3 client). Design never explains what mock/state is used in route-level tests. New tests that only exercise the middleware against `/storage/{user_id}` might trigger business logic that talks to DynamoDB/S3. This is a real design hole for implementing T005-T007.
- **Suggestion**: Add to Design §9 (Testing Strategy) an explicit note: "Route-level tests use the existing mock `AppState` (strict mocks); for 401/403 cases, mocks must not be called (assert mock not invoked)." This also gives a clean mechanism for F-29.

---

## 4. RISK AREAS

### F-31 — Risk: Silent acceptance of any signature
- **Category**: Risk
- **Severity**: High
- **Finding**: The trust model is parse-only (`insecure_decode`). Assumption §7 says "signature verification is the gateway's job." If the gateway is ever misconfigured to route directly to Lambda (or the header-forwarding fails), **anyone can forge a JWT** with `entitlements: ["storage"]` and pass the gate. Fail-closed is about the *entitlements claim*, not the *signature*. There is no defense-in-depth, no audit metric, and NFR-08 (staleness) is meaningless if a token can be forged infinitely.
- **Suggestion**: Elevate the *existing* understanding in Assumptions and NFRs. Add a Risk section: "If the gateway is bypassed, forged tokens pass. Mitigations: (a) infra (Lambda URL auth, VPC, WAF) not verified in this spec; (b) Phase 1 NFR-04 JWKS verification is the defense. **Currently unmitigated in this spec.**" Then either accept explicitly or reference the security docs.

### F-32 — Risk: Public endpoints are truly public but reachable via sigv4 too
- **Category**: Risk
- **Severity**: Medium
- **Finding**: `/storage/health` and `/storage/documentation*` are "public." But in AWS Lambda via API Gateway, they may still be subject to the same signature/route rules. If `/documentation` is public at this service but not routed at all in production, T007 (assert 200) would only prove behavior in `TestServer` — not in prod. T007 is a *unit-level* assurance masquerading as a *deployment* assurance.
- **Suggestion**: Add explicit boundary: "T007 asserts router-level behavior. Production exposure of `/documentation*` is a gateway config concern outside this spec (may already be locked down at the edge; not verified here)."

### F-33 — Risk: Route pattern ambiguity `/{user_id}` vs `/folders` and `/access`
- **Category**: Risk
- **Severity**: High
- **Finding**: Axum routing precedence: literal segments (`/access`, `/folders`, `/health`, `/documentation`) have priority over `{user_id}` catch-alls. The spec asserts `/storage/access` uses `get_signed_access` and `GET /storage/folders` uses a POST — but what does `GET /storage/folders` do? It falls to `/{user_id}*` catch-all with `user_id = "folders"`. Is that the intended behavior? A request for `/storage/storage` or `/storage/health` is protected by convention, but request for `/storage/folders` (GET) is fetched as if it were a file listing for user "folders." **The spec never states this behavior.**
- **Suggestion**: Explicitly enumerate the routing precedence and confirm what happens on `POST /storage/access` (no POST handler → 405? caught by gate?). Add route-level tests: "`GET /storage/folders` is treated as `{user_id}='folders'` (document behavior or 404). `POST /storage/access` returns `405` (not gated? or gated then 405?)." This is a genuine routing hazard for the gate.

### F-34 — Risk: Wildcard `/storage/{user_id}/{*path}` with `*path` empty
- **Category**: Risk
- **Severity**: Medium
- **Finding**: `/{user_id}/{*path}` and `/{user_id}` and `/{user_id}/` are three separate routes registered. What about `/{user_id}//` (double slash)? What about `/{user_id}/a/b/../c` (path traversal)? What about percent-encoded segments? The gate runs on the route *pattern match*, so path traversal is a business-logic concern — but only if the route matches. If some path traversal bypasses the route pattern, does it bypass the gate? Not addressed.
- **Suggestion**: Add edge case: "`GET /storage/{user_id}/%2e%2e/secret` — behavior of matching and gate; explicitly documented (routes match raw path; whatever Axum does, the gate applies when route matches; non-matching → 404, not 401/403)."

### F-35 — Risk: No fallback handling for a panic inside `extract_claims_from_jwt`
- **Category**: Risk
- **Severity**: Low
- **Finding**: `insecure_decode` shouldn't panic, but if a crafted token triggers a panic (past library CVE behavior), the middleware has no `catch_unwind`, no handler-panic recovery layer, no `tower::timeout`. A DoS panic in the gate is not defended.
- **Suggestion**: Confirm Axum's panic recovery middleware is present (documented in handler or router). If not, add catch_unwind or note "existing panic recovery covers this."

### F-36 — Risk: 403 returned before body is read
- **Category**: Risk
- **Severity**: Low
- **Finding**: A `POST /storage/folders` with a huge body and a non-entitled JWT — middleware rejects before `Json<CreateFolderRequest>` is extracted, which is correct and efficient. But is the connection's body drained? Slowloris vector? Probably not (Axum handles), but worth confirming. Not a gate-specific concern.
- **Suggestion**: Note that Axum handles this; no change needed.

### F-37 — Risk: Revocation window (NFR-08) has no user-facing signal
- **Category**: Risk
- **Severity**: Medium
- **Finding**: "Staleness ≤ 1 hour, MUST NOT be fixed." But if a Principal loses `"storage"` and starts hitting 403s for the next hour, that's expected — yet the *website* has no way to know it's stale (vs. truly revoked). The 403 to the website is indistinguishable between "stale" and "revoked." This is the accepted design, but its user-facing implication is not stated in this spec, and the future website spec will need to know.
- **Suggestion**: Add to Constraints/Non-Goals: "The 403 does not distinguish 'stale revocation' from 'never entitled.' The website handles both identically (hide UI). No `retry-after`/`WWW-Authenticate` hints are emitted." Then confirm this is accepted.

### F-38 — Risk: New module file `entitlement.rs` adding to an undocumented module tree
- **Category**: Risk
- **Severity**: Low
- **Finding**: Design adds `src/handler/http/entitlement.rs` and `pub mod entitlement;`. The spec's Constraints say "no root ADR files" but doesn't note the module tree / `http.rs` structure update. Minor, but a reviewer unfamiliar with the repo may not know whether `src/handler/http.rs` exists (2018 style).
- **Suggestion**: Confirm `src/handler/http.rs` is the module root (Design references it) in §3 or Constraints.

---

## 5. IMPLEMENTABILITY (AI Agent Readiness)

### F-39 — Implementability: T002 does not include a test for wrong-typed `entitlements` (AC-09)
- **Category**: Implementability
- **Severity**: High
- **Finding**: AC-09 ("wrong-typed `entitlements` → 401") is in ACs and Edge Cases. T002's RED/GREEN/EDGE CASES covers absent/empty/other/miss but *not* the wrong-type case. T006's edge cases also skip it. The only test for AC-09 is implicit ("JWT deserialization fails"). Where is the test?
- **Suggestion**: Add to T002 EDGE CASES: "JWT payload with `"entitlements": {}` or `"entitlements": "storage"` → `extract_claims_from_jwt` returns `StorageError::JwtParse`." Add AC-09 coverage to T006.

### F-40 — Implementability: T003 RED test is weak
- **Category**: Implementability
- **Severity**: Medium
- **Finding**: "Write a unit test first — `cargo test forbidden` must FAIL (variant/arm not yet defined)." A compile failure is the RED state — but the test *content* is not specified. Does it assert status code? Body shape? Bytes? The agent might write "assert `HttpError::from(Forbidden)` is 403" (weak) rather than exact JSON bytes (per F-24). No guidance on test content.
- **Suggestion**: T003 RED must specify: "test asserts exact response bytes equal `{"error":{"code":"FORBIDDEN","message":"Forbidden","details":null}}` (not just `status == 403`). Field omission is a bug (see AC-02/F-24)."

### F-41 — Implementability: No traceability for T001 and T010 to REQs
- **Category**: Implementability
- **Severity**: Low
- **Finding**: Traceability table maps T002–T009. T001 (baseline) and T010 (final verification) are un-mapped, which is fine, but the table implies completeness. Add "(pre-flight)" and "(final gate)" or note their absence.
- **Suggestion**: Add rows for T001 (SC-04) and T010 (SC-04, SC-05).

### F-42 — Implementability: T006 is a "pin the behavior" task with no independent RED
- **Category**: Implementability
- **Severity**: High
- **Finding**: T006 says "RED: ... each case that should 403 but is not yet enforced will FAIL." But T005 already wired the gate. So T006's tests would **already pass** — there is no RED, no failing test, and no new production change. This makes T006 a "coverage/documentation" task masquerading as a TDD task, violating the "test-first throughout" claim at the top of `tasks.md`.
- **Suggestion**: Either (a) fold T006 into T005 (write all matrix tests in T005's RED, before wiring), or (b) reword T006's RED as "N/A — coverage backfill" and rename to "backfill route-level matrix" (a legit task). Enforce the phase/ordering explicitly.

### F-43 — Implementability: No verification command for T009 in GREEN
- **Category**: Implementability
- **Severity**: Low
- **Finding**: T009 (CONTEXT.md) has "GREEN: Manual review." This isn't a command; the agent has no way to verify. Contrast with all other tasks that run `cargo test`. Not agent-friendly.
- **Suggestion**: T009 GREEN could be a grep assertion: `grep -q 'Entitlement' CONTEXT.md` — or accept as manual and mark `[manual]` in the task.

### F-44 — Implementability: Tasks don't surface the "handler did not execute" invariant (F-29)
- **Category**: Implementability
- **Severity**: High
- **Finding**: AC-02, AC-03, AC-04, AC-07, AC-08 all require "business logic does not execute." No task's RED/GREEN explicitly tests this. An agent will implement "return 403 before `next.run(req)`" naturally, but the *test* won't catch a regression (e.g., `Ok(next.run(req).await)` then overwriting to 403). Silent bug ship risk.
- **Suggestion**: Add to T005's RED and T006's coverage the "handler invocation counter" mechanism described in F-29. Specifically assert mock DB/S3 not invoked on denied paths. Without this, "business logic does not execute" is untested.

### F-45 — Implementability: Design decisions D1-D8 lack "Consequences" for some
- **Category**: Implementability
- **Severity**: Low
- **Finding**: D6 (single decode) has consequences documented. But D2, D7, D8 lack "negative" consequences (what breaks/regresses/is now constrained). The review criteria wants Context/Options/Rationale/Consequences per decision.
- **Suggestion**: Add consequences to D2 ("handlers must be re-signed or drop `HeaderMap`; and any direct unit-test caller of the handler must now pass `StorageUser`"), D7 ("any new protected route needs a manual `403` doc entry — not automated"), D8 ("any direct call without a gateway is now a security hole").

### F