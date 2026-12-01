# Tasks: Entitlement Gate (Storage Service)

> Traces to `requirements.md` (AC/REQ) and `design.md` (decision/section). Test-first throughout — every implementation task follows RED → GREEN → REFACTOR.

## Implementation Strategy

- **MVP first:** Complete Setup + Foundational + User Story 1, then stop and validate the gate end-to-end. User Story 2 and polish are additive.
- **Incremental delivery:** US1 (the gate) is the whole feature; US2 (public endpoints) is a regression guarantee; polish (OpenAPI + docs) follows.
- **Parallel opportunities:** T001/T002/T003 are independent ([P]); T007/T008 are independent of each other ([P]). T004/T005 are strictly sequential (the gate must be built before it is wired).
- **Note on the brief's "3–5 tasks":** the approved middleware+extractor design (design.md D2) adds one extractor component, so this spec is ~9 tasks. Each remains small and single-purpose.

---

## Phase 1: Setup

- [x] T001 [P] Verify green baseline
  WHAT: Establish that all quality gates pass before any change, so later failures are attributable to this feature (SC-04 precondition).
  HOW: Run the three standard commands from storage AGENTS.md; no code changes.
  FILES: (none)
  RED: N/A — this is a pre-flight gate, not an implementation task.
  GREEN: `cargo test --all-targets` && `cargo clippy --all-targets --all-features` && `cargo fmt --check` — all pass.
  REFACTOR: N/A.
  EDGE CASES: none.

## Phase 2: Foundational

> ⚠️ No user-story work begins until this phase is complete.

- [x] T002 [P] [US1] Extend `Claims` and build the JWT utility
  WHAT: Add `entitlements: Option<Vec<String>>` to `Claims` (plus `Clone`), add `extract_claims_from_jwt`, add `has_storage_entitlement`, and remove `extract_user_id_from_jwt` (REQ-01, REQ-02, REQ-03; AC-02…AC-06; design.md §4, §5.1, D3).
  HOW: Follow design.md §5.1 signatures. `has_storage_entitlement` = `claims.entitlements.as_deref().unwrap_or(&[]).iter().any(|e| e == "storage")` (exact, case-sensitive). `extract_claims_from_jwt` reuses the existing `insecure_decode` path and returns `StorageError::JwtParse` for a non-`Bearer` prefix and undecodable payload.
  FILES: src/utils/jwt.rs
  RED: Write unit tests first — `cargo test extract_claims` and `cargo test has_storage_entitlement` must FAIL (compile error: functions not yet defined).
  GREEN: Implement `Claims` + both functions, delete `extract_user_id_from_jwt`, rename the existing `test_extract_user_id_*` tests to `test_extract_claims_*`. Run `cargo test extract_claims has_storage_entitlement` — must PASS.
  REFACTOR: `cargo fmt --check` && `cargo clippy --all-targets --all-features` && re-run the same test command — must still PASS.
  EDGE CASES: `has_storage_entitlement` on absent (`None`), `[]`, `["other"]`, `["storage"]`, `["storage","other"]`, `["storagex"]`, `["Storage"]`, `["storage "]` (trailing space); `extract_claims_from_jwt` on non-`Bearer` prefix, undecodable payload, and wrong-typed `entitlements` (`{}` or `"storage"` or `[123]` → `JwtParse`) (AC-09); a synthetic JWT carrying every `Claims` field decodes with all fields populated (field-name mapping, design.md §4).

- [x] T003 [P] [US1] Add `StorageError::Forbidden` and map it to 403
  WHAT: Add `StorageError::Forbidden { context: String }` and map it in `From<StorageError> for HttpError` to status `403`, code `"FORBIDDEN"`, message `"Forbidden"`, details `None` (REQ-08, REQ-15, NFR-04; AC-02…AC-06; design.md §8, D4).
  HOW: Follow design.md §8 "Mapping implementation". The `context` is logged (existing `tracing::error!`) but never returned.
  FILES: src/error.rs, src/handler/http/error.rs
  RED: Write a unit test first — `cargo test forbidden` must FAIL (variant/arm not yet defined). The test MUST assert the exact serialized body bytes `{"error":{"code":"FORBIDDEN","message":"Forbidden","details":null}}` (not merely `status == 403`) — an omitted `details` field is a contract break (AC-02).
  GREEN: Add the variant + the mapping arm + the test asserting `status == 403`, `code == "FORBIDDEN"`, `message == "Forbidden"`, `details == None`. Run `cargo test forbidden` — must PASS.
  REFACTOR: `cargo fmt --check` && `cargo clippy --all-targets --all-features` && re-run — must still PASS.
  EDGE CASES: none beyond the mapping itself (total mapping; context never leaks to the client).

## Phase 3: User Story 1 — Entitlement Enforcement (Priority: P1) 🎯 MVP

- [x] T004 [US1] Create the entitlement middleware and `StorageUser` extractor
  WHAT: Create `entitlement_gate` middleware (read `X-From-The-Hart-Authorization`, decode once via `extract_claims_from_jwt`, check `has_storage_entitlement`, inject `Claims` into request extensions) and the `StorageUser` extractor (read `Claims` from extensions, yield `user_id`, return 401 if absent) (REQ-04…REQ-09; design.md §5.2, D2, D6).
  HOW: Follow design.md §5.2 exactly. Register the module: add `pub mod entitlement;` to `src/handler/http.rs`.
  FILES: src/handler/http/entitlement.rs (new), src/handler/http.rs
  RED: Write extractor unit tests first — `cargo test storage_user` must FAIL (type not yet defined). Cases: extensions contain `Claims` → `StorageUser(user_id)`; extensions empty → 401 rejection (never a "missing extension" 500).
  GREEN: Implement `entitlement_gate` + `StorageUser`; run `cargo test storage_user` — must PASS.
  REFACTOR: `cargo fmt --check` && `cargo clippy --all-targets --all-features` && re-run — must still PASS.
  EDGE CASES: extension absent → 401 (REQ-09); `Claims` must derive `Clone` for the extension handoff (design.md D6).

- [x] T005 [US1] Wire the gate and refactor protected handlers to `StorageUser`
  WHAT: Split the router into a protected sub-router (`/access`, `/folders`, `/{user_id}*`) with `route_layer(middleware::from_fn(entitlement_gate))`, merged with a public sub-router (`/health`, `/documentation*`); refactor `access`/`folder`/`list` handlers to take `StorageUser` (dropping `HeaderMap` parsing and `extract_user_id_from_jwt`); update direct handler tests; add route-level tests for the protected routes (REQ-04, REQ-05, REQ-10; AC-01…AC-09; design.md §5.3, §5.4).
  HOW: Follow design.md §5.3 (handler signatures) and §5.4 (router split). Direct handler tests now construct `StorageUser(...)` directly instead of a `HeaderMap` + JWT. Route-level tests use hand-crafted JWTs (entitled and non-entitled) against `TestServer`.
  FILES: src/handler/http/routes.rs, src/handler/http/access.rs, src/handler/http/folder.rs, src/handler/http/list.rs
  RED: Write route-level tests first in `routes.rs` (non-entitled token → 403 on `/storage/access`; missing header → 401) — `cargo test --all-targets` must FAIL (no gate wired yet).
  GREEN: Implement the router split + `route_layer`, refactor the three handlers to `StorageUser`, update the direct handler tests. Run `cargo test --all-targets` — must PASS (existing + new tests green).
  REFACTOR: `cargo fmt --check` && `cargo clippy --all-targets --all-features` && re-run `cargo test --all-targets` — must still PASS.
  EDGE CASES: non-entitled → 403; missing header → 401; malformed token → 401; entitled → proceeds. Denied paths MUST assert the mock repository is not invoked (business logic did not execute — AC-02/07/08); an unmatched `/storage/` path → 404 (not 401/403); a malformed header on `/storage/health` → still 200 (public router outside the layer, design.md §9).

- [x] T006 [US1] Complete the route-level gate test matrix
  WHAT: Exhaustively cover AC-01…AC-09 at the route level across `/storage/access`, `/storage/folders`, and `/storage/{user_id}` (a representative wildcard path): 403 for absent / empty / other / exact-miss entitlements, 401 for missing/malformed header, and entitled-token proceeds (REQ-12; design.md §9).
  HOW: Follow design.md §9 route-level tests; use `axum_test::TestServer` against `configure_routes`; craft JWTs with `entitlements` absent/empty/`["other"]`/`["storagex"]`/`["storage"]`.
  FILES: src/handler/http/routes.rs (test module)
  RED: N/A — coverage-backfill task: the gate is already wired, so these tests pass immediately against the correct implementation. If any case unexpectedly FAILS, that reveals a predicate/wiring gap to fix.
  GREEN: Write the additional route tests (absent / empty / other / exact-miss / entitled) across `/storage/access`, `/storage/folders`, and `/storage/{user_id}`; run `cargo test --all-targets` — must PASS.
  REFACTOR: `cargo fmt --check` && `cargo clippy --all-targets --all-features` && re-run — must still PASS.
  EDGE CASES: absent vs empty vs `[]` vs `["other"]` vs `["storagex"]` vs `["Storage"]`; `["storage","other"]` proceeds.

**Checkpoint**: At this point, User Story 1 is fully functional and independently testable — non-entitled Principals receive 403 on all protected routes, entitled Principals proceed, and 401 cases are correct. STOP and validate before proceeding to User Story 2.

## Phase 4: User Story 2 — Public Endpoints Remain Public (Priority: P2)

- [x] T007 [US2] Assert public endpoints stay public
  WHAT: Add route-level tests that `/storage/health`, `/storage/documentation`, and `/storage/documentation/openapi.json` return 200 with no authorization header, confirming the gate is scoped only to protected routes (AC-10; design.md §1, §6).
  HOW: Follow design.md §9; `TestServer` requests without any `X-From-The-Hart-Authorization` header.
  FILES: src/handler/http/routes.rs (test module)
  RED: These tests assert the public/protected split described in design.md §1 and §6. They pass against a correctly split router; if public routes were accidentally gated, they would fail — which is the assertion they enforce. Include a malformed `X-From-The-Hart-Authorization` request to `/storage/health` → still 200, proving the gate middleware never ran (design.md §9).
  GREEN: Run `cargo test --all-targets` — the public-endpoint tests pass alongside the gate tests.
  REFACTOR: `cargo fmt --check` && `cargo clippy --all-targets --all-features` && re-run — must still PASS.
  EDGE CASES: none (three public paths × no-token → 200).

**Checkpoint**: At this point, User Story 2 is verified — health and documentation remain reachable without a JWT. STOP and validate before polish.

## Phase 5: Polish & Cross-Cutting

- [x] T008 [P] Document the 403 in OpenAPI
  WHAT: Add a 403 response to `get_signed_access_docs`, `create_folder_docs`, and the wildcard route's manual `PathItem` in `openapi.rs`, reusing the existing `HttpErrorResponse` schema (REQ-11; design.md §5.5, D7).
  HOW: Follow design.md D7. `access.rs`/`folder.rs`: add `.response::<403, Json<HttpErrorResponse>>()`. `openapi.rs`: add a `403` entry to the wildcard `Responses` map. Do NOT edit the dead `handle_file_request_docs`.
  FILES: src/handler/http/access.rs, src/handler/http/folder.rs, src/handler/http/openapi.rs
  RED: Add/extend an OpenAPI test asserting the 403 response is present on the three surfaces; `cargo test --all-targets` must FAIL (403 not yet documented).
  GREEN: Add the doc entries; run `cargo test --all-targets` — must PASS.
  REFACTOR: `cargo fmt --check` && `cargo clippy --all-targets --all-features` && re-run — must still PASS.
  EDGE CASES: none.

- [x] T009 [P] Update storage `CONTEXT.md`
  WHAT: Add an `Entitlement` glossary entry and a note that all protected endpoints require the `"storage"` entitlement, with `/health` and `/documentation*` public (REQ-13).
  HOW: Follow the storage CONTEXT.md structure (add to the "Access" section); mirror the master CONTEXT.md `Entitlement` definition.
  FILES: CONTEXT.md
  RED: N/A — documentation-only change (no test).
  GREEN: `grep -q 'Entitlement' CONTEXT.md && grep -q 'storage' CONTEXT.md` — the entry and the protected-endpoint note are present; manual review that the definition matches the master CONTEXT.md.
  REFACTOR: N/A.
  EDGE CASES: none.

- [x] T010 Final verification and acceptance self-check
  WHAT: Run the full quality suite and confirm all 12 acceptance-checklist items from the brief §9 (REQ-14, SC-04, SC-05).
  HOW: `cargo test --all-targets` && `cargo clippy --all-targets --all-features` && `cargo fmt --check`; review the diff for any new dependency or DynamoDB/S3/Terraform/config/`AppState` change (there must be none).
  FILES: (none — verification only)
  RED: N/A — final gate.
  GREEN: All three commands pass; the diff touches only `src/utils/jwt.rs`, `src/error.rs`, `src/handler/http/error.rs`, `src/handler/http/entitlement.rs` (new), `src/handler/http.rs`, `src/handler/http/routes.rs`, `src/handler/http/access.rs`, `src/handler/http/folder.rs`, `src/handler/http/list.rs`, `src/handler/http/openapi.rs`, and `CONTEXT.md`.
  REFACTOR: N/A.
  EDGE CASES: none.

---

## Dependencies & Execution Order

- **Phase dependencies:** Setup (T001) → Foundational (T002, T003) → User Story 1 (T004 → T005 → T006) → User Story 2 (T007) → Polish (T008, T009, T010).
- **Within Foundational:** T002 and T003 are parallel [P] (different files, no shared types beyond `StorageError`, which T003 defines and T002 references only by path).
- **Within User Story 1:** T004 must precede T005 (the middleware/extractor must exist before wiring); T006 follows T005 (it exercises the wired gate).
- **Parallel opportunities:** T002 ∥ T003; T008 ∥ T009 (different files). T005's handler refactor and T007 are different files but both depend on the router shape from T005, so T007 follows.
- **User-story sequencing:** US1 (gate) is the MVP and must land before US2's regression tests can meaningfully assert the public/protected split.

## Traceability

| Task | ACs | REQs | Design |
|------|-----|------|--------|
| T001 | — | — | SC-04 (pre-flight) |
| T002 | AC-02…AC-06, AC-09 | REQ-01, REQ-02, REQ-03 | §4, §5.1, D3 |
| T003 | AC-02…AC-06 | REQ-08, REQ-15 | §8, D4 |
| T004 | AC-07…AC-09, AC-11 | REQ-04…REQ-09 | §5.2, D2, D6 |
| T005 | AC-01…AC-09 | REQ-04, REQ-05, REQ-10 | §5.3, §5.4 |
| T006 | AC-01…AC-09 | REQ-12 | §9 |
| T007 | AC-10 | — | §1, §6 |
| T008 | AC-12 | REQ-11 | §5.5, D7 |
| T009 | — | REQ-13 | — |
| T010 | — | REQ-14 | SC-04, SC-05 (final gate) |

---

## Implementation Notes (drift from the plan)

Recorded during implementation — spec text above is left as approved.

- **T001 — `cargo fmt --check` was already failing on a clean tree.** 68 hunks across files untouched by this spec (`repository/mock.rs`, `utils/gps.rs`, `repository/utils.rs`, `handler/http/dto/storage.rs`, `handler/http/health.rs`, etc.) — pre-existing style drift, most likely a rustfmt 1.9 / edition-2024 import-ordering change. `cargo test --all-targets` (110 tests) and `cargo clippy --all-targets --all-features` were green. Decision: no repo-wide reformat (out of scope, violates "surgical changes"); every file this spec touches is now `rustfmt --check` clean. **SC-04 is therefore met for touched files only — the repo-wide `cargo fmt --check` remains red from pre-existing drift.**
- **T002 — interim handler patch.** Removing `extract_user_id_from_jwt` breaks `access.rs`/`folder.rs` compilation until T005, so T002 landed a 2-line interim switch to `extract_claims_from_jwt(..).user_id` in both handlers. T005 then replaced it with the `StorageUser` extractor; no trace of the interim code remains.
- **T004 — aide `OperationInput`.** `aide`'s `api_route` requires handler arguments to implement `OperationInput`, so `impl aide::OperationInput for StorageUser {}` was added (empty — 401/403 are documented per-route). This was not called out in `design.md` §5.2.
- **T005 — the F-14/F-21 regression test needed a different path.** The first attempt used `/storage/does-not-exist/extra/segments/here`, which correctly matches `/{user_id}/{*path}` and is therefore gated (401). The test now asserts `GET /storage` → `404`, which is genuinely unmatched. Confirms `route_layer` never runs for unmatched routes.
- **T005 — AC-11 has a route-level test.** `test_handler_wired_without_gate_returns_unauthorized_not_500` builds a `Router` with `get_signed_access` behind no gate and asserts `401` (never the default "missing extension" 500).
- **Empty `403` in OpenAPI** is described as "Missing required entitlement" in the generated docs (client-facing doc text), while the client-facing *message* stays the terse `"Forbidden"`. The doc description is documentation, not the error payload.
