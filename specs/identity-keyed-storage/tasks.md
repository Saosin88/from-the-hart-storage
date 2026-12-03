# Tasks: Identity-Keyed Storage

## Implementation Strategy

- **MVP First:** Complete Phase 1 (Setup) + Phase 2 (Foundational) + Phase 3 (US1 owner-scoped access), then stop and validate against the checkpoint before continuing.
- **Incremental Delivery:** Each subsequent user story (US2 signed access, US3 folders, US4 SQS, US5 boundary matrix, US6 documentation) lands independently and is validated before the next.
- **Parallel Opportunities:** T002 (uuid.rs) and T003 (jwt.rs) touch disjoint files and can run in parallel. The seven documentation edit tasks (T011–T017) touch disjoint files and can run in parallel after the code tasks are understood.

**Task schema:** every task carries `WHAT`/`HOW`/`FILES` + either `RED`/`GREEN`/`REFACTOR` (code tasks) or `VERIFY` (documentation/verification-only tasks). For code tasks, the final acceptance check (VERIFY) is the full `cargo test --all-targets` passing — the RED/GREEN commands target the task's own tests, and REFACTOR re-runs them plus clippy/fmt.

**RED discipline:** a RED step must be a *real failing test* (it compiles and runs, then fails) — not a compile error. When a task adds new struct fields or methods, stub them with `todo!()` bodies (or temporary defaults) so the test compiles and fails with `not yet implemented`, then implement in GREEN.

**Working-directory convention:** repo-relative paths are relative to the `from-the-hart-storage/` repo root; `../` reaches the `From The Hart` monorepo root (so `../CONTEXT.md`, `../TODO.md`, `../docs/...`, and `../from-the-hart-tech-website/` are valid).

---

## Phase 1: Setup

- [x] T001 [P] Establish a green baseline
  WHAT: Confirm the three quality gates pass before any change (requirements.md AC-24).
  HOW: Run the commands listed in storage AGENTS.md §Commands.
  FILES: (none — verification only)
  RED: n/a
  GREEN: `cargo test --all-targets` must PASS; `cargo clippy --all-targets --all-features -- -D warnings` must PASS; `cargo fmt --check` must PASS.
  REFACTOR: n/a
  EDGE CASES: n/a

---

## Phase 2: Foundational

> ⚠️ No user-story work begins until this phase is complete. `Claims`, `StorageUser`, and `is_valid_uuid` are the seams every handler depends on.

- [x] T002 [P] Add shared UUID-shape validator
  WHAT: A single `is_valid_uuid` used by both the URL `owner_id` check and the SQS key-prefix check (requirements.md REQ-14; AC-10, AC-15, AC-16).
  HOW: Follow design.md §3 ADR-4 and §4 (`src/utils/uuid.rs`): 36 chars, `8-4-4-4-12` hex (case-insensitive), hyphens required, any version, no new dependency.
  FILES: `src/utils/uuid.rs` (new)
  RED: Write `#[cfg(test)]` tests first; `cargo test --all-targets is_valid_uuid` must FAIL (module/function absent).
  GREEN: Implement `pub fn is_valid_uuid(s: &str) -> bool`; re-run `cargo test --all-targets is_valid_uuid` must PASS.
  REFACTOR: `cargo clippy --all-targets --all-features -- -D warnings` + `cargo fmt --check` + re-run the test — must PASS.
  EDGE CASES: empty string; 35/37 chars; no hyphens; uppercase hex; non-hex (`g`, `#`, `/`, `*`, `.`, `..`, whitespace, unicode); wrong hyphen positions; valid v4 and valid non-v4.

- [x] T003 [P] Migrate `Claims` to `acting_identity` + `identities`
  WHAT: `Claims` gains `acting_identity: String` (required) and `identities: HashMap<String, Vec<String>>` (`#[serde(default)]`), drops `user_id`, and gains `acting_identity()` + `is_owner_of()` (requirements.md REQ-01..REQ-04; AC-01..AC-05).
  HOW: Follow design.md §3 ADR-1 and §4 (Claims). Keep `has_storage_entitlement()` untouched.
  FILES: `src/utils/jwt.rs`
  RED: Rewrite the `#[cfg(test)]` block first — add decode tests for `acting_identity`+`identities`, missing-`acting_identity`→error, absent-`identities`→empty, and `is_owner_of` true/false/absent/case-sensitivity. `cargo test --all-targets test_extract_claims` must FAIL (compile error: `Claims` lacks the new fields).
  GREEN: Implement the struct + accessors + helper; re-run `cargo test --all-targets test_extract_claims` and `cargo test --all-targets test_is_owner` must PASS.
  REFACTOR: `cargo clippy --all-targets --all-features -- -D warnings` + `cargo fmt --check` + re-run tests — must PASS.
  EDGE CASES: `"Owner"`/`"owner "`/`"viewer"` role strings; `identities` present-but-empty; `acting_identity` not a key in `identities` (still decodes; `is_owner_of` false).

- [x] T004 Move owner-role check into the `StorageUser` extractor
  WHAT: `StorageUser` carries the acting Identity ID and returns 403 when the Principal is not an owner of it; the gate stays entitlement-only (requirements.md REQ-05..REQ-07; AC-07, AC-08).
  HOW: Follow design.md §3 ADR-2 and ADR-7: keep the tuple struct; rename the `tracing::warn!` field to `acting_identity`; in `StorageUser::from_request_parts`, return 403 via `HttpError::forbidden()` when `!claims.is_owner_of(claims.acting_identity())`.
  FILES: `src/handler/http/entitlement.rs`
  RED: Rewrite the `#[cfg(test)]` block first — add owner-pass, non-owner→403, and missing-extension→401 tests using the new `Claims` shape. `cargo test --all-targets test_storage_user` must FAIL.
  GREEN: Implement; re-run `cargo test --all-targets test_storage_user` must PASS.
  REFACTOR: `cargo clippy --all-targets --all-features -- -D warnings` + `cargo fmt --check` + re-run tests — must PASS.
  EDGE CASES: `identities[acting_identity]` missing; roles `["viewer"]`; roles `[]`; `Claims` absent from extensions (401, not 403).

---

## Phase 3: User Story 1 — Owner-scoped file/folder access (Priority: P1) 🎯 MVP

- [x] T005 Rename the URL segment and enforce the owner match in `handle_file_request`
  WHAT: Rename `{user_id}` → `{owner_id}` in routing and `PathParams`, then validate UUID (400), enforce `owner_id == acting_identity` (404), and query by `owner_id` (requirements.md REQ-08..REQ-09; AC-09..AC-11).
  HOW: Follow design.md §3 ADR-3 (404 mismatch), ADR-4 (`is_valid_uuid`), ADR-8 (UUID→mismatch→query), and §5 route table. Use `StorageUser(acting_identity)` (produced per REQ-06) as the source of truth; replace `_user` with an actual binding.
  FILES: `src/handler/http/routes.rs`, `src/handler/http/list.rs`
  RED: Rewrite route + handler tests first — rename route strings and `PathParams` field; add mismatch→404 (strict mock proves no repo call), malformed→400 (strict mock proves no repo call), and entitled+owner→200. `cargo test --all-targets test_handle_file_request` must FAIL.
  GREEN: Implement the renames + guards; re-run `cargo test --all-targets test_handle_file_request` and `cargo test --all-targets test_wildcard_route` must PASS.
  REFACTOR: `cargo clippy --all-targets --all-features -- -D warnings` + `cargo fmt --check` + re-run tests — must PASS.
  EDGE CASES: root path (`/storage/{owner_id}` and `/storage/{owner_id}/`); folder path with trailing slash; file path without trailing slash; mismatch with a well-formed distinct UUID; malformed owner (`"not-a-uuid"`, no-hyphens, path traversal).

- [x] T006 Update OpenAPI docs for the owner path segment
  WHAT: Rename the documented `user_id` path parameter to `owner_id` with an Identity-ID (UUID) description and document 400/403/404 (requirements.md REQ-10).
  HOW: Follow design.md §5 route table and §8 error matrix.
  FILES: `src/handler/http/openapi.rs`
  RED: Update the existing OpenAPI assertions in `routes.rs` tests to expect `/storage/{owner_id}/{path}` and a `400` response first; `cargo test --all-targets test_openapi_json_wildcard_route` must FAIL (still documents `{user_id}`).
  GREEN: Update `openapi.rs` parameter name/description + responses; re-run the OpenAPI tests must PASS.
  REFACTOR: `cargo clippy --all-targets --all-features -- -D warnings` + `cargo fmt --check` + re-run tests — must PASS.
  EDGE CASES: parameter `required: true`; `description` mentions "owner Identity ID (UUID)"; 400 response present alongside 401/403/404.

**Checkpoint**: User Story 1 is fully functional and independently testable — an entitled owner can list/retrieve their own namespace, and mismatched/malformed owners are rejected before any query. STOP and validate before proceeding.

---

## Phase 4: User Story 2 — Identity-scoped signed access (Priority: P1)

- [x] T007 Scope signed cookies to the acting Identity
  WHAT: `GET /storage/access` signs `https://{cf_domain}/{acting_identity}/*` (requirements.md REQ-11; AC-13).
  HOW: Follow design.md §3 ADR-6: rename the `CloudFrontSigner` method parameter (and `access.rs` handler binding) from `user_id` to the acting Identity/owner; `resource_pattern` must embed the acting Identity ID.
  FILES: `src/handler/http/access.rs`, `src/service/access.rs`
  RED: Update tests first — assert `resource_pattern == "https://{domain}/{acting_identity_uuid}/*"`. `cargo test --all-targets test_sign_user_directory` must FAIL (still `user_id` naming/behavior).
  GREEN: Implement the renames; re-run the signing tests must PASS.
  REFACTOR: `cargo clippy --all-targets --all-features -- -D warnings` + `cargo fmt --check` + re-run tests — must PASS.
  EDGE CASES: leading-slash normalization unchanged; empty key rejection unchanged.

---

## Phase 5: User Story 3 — Identity-scoped folder creation (Priority: P1)

- [x] T008 Set folder owner to the acting Identity
  WHAT: `create_folder` sets `owner_id == viewer_id == acting_identity` (requirements.md REQ-12; AC-14).
  HOW: Follow design.md §3 ADR-6: use the `StorageUser(acting_identity)` binding as the owner/viewer value in `service::folder::create`.
  FILES: `src/handler/http/folder.rs`
  RED: Update tests first — assert the created ViewLink's `owner_id`/`viewer_id` equal the acting Identity UUID. `cargo test --all-targets test_create_folder_success` must FAIL.
  GREEN: Implement; re-run the folder tests must PASS.
  REFACTOR: `cargo clippy --all-targets --all-features -- -D warnings` + `cargo fmt --check` + re-run tests — must PASS.
  EDGE CASES: idempotent re-create; root-level folder; missing parent (unchanged 404).

---

## Phase 6: User Story 4 — SQS owner derivation from Identity UUID (Priority: P1)

- [x] T009 Validate the S3 key prefix as an Identity UUID
  WHAT: `parse_and_init_file` validates the first S3 key segment is a well-formed UUID, returning an error otherwise (surfaces as batch-item failure → existing DLQ); document the no-JWT trust boundary (requirements.md REQ-13; AC-15, AC-16).
  HOW: Follow design.md §3 ADR-5 and §1 (SQS worker): call `is_valid_uuid` on the first segment after `split_once('/')`; return `StorageError::InvalidFormat` on failure; add a comment stating the S3 key prefix is trusted as the owner Identity ID.
  FILES: `src/service/file/create.rs`
  RED: Add tests first — UUID-prefix success (owner = UUID, file_path = remainder) and non-UUID-prefix error. `cargo test --all-targets parse_and_init_file` must FAIL (no UUID guard yet).
  GREEN: Implement; re-run `cargo test --all-targets parse_and_init_file` must PASS.
  REFACTOR: `cargo clippy --all-targets --all-features -- -D warnings` + `cargo fmt --check` + re-run tests — must PASS.
  EDGE CASES: no `/` (unchanged `InvalidFormat`); zero-byte placeholder (unchanged, skipped earlier in worker); URL-encoded key (decoded before this point); non-UUID like `"Sheldon/…"` or `"not-a-uuid/…"`.

---

## Phase 7: User Story 5 — Fail-closed authorization boundary (Priority: P1)

- [x] T010 Prove the full authorization matrix with strict mocks
  WHAT: Comprehensive route-level tests for entitlement (403), owner-role (403), mismatch (404), malformed (400), and public routes (200) across `/access`, `/folders`, and the wildcard route (requirements.md REQ-16; AC-06..AC-12).
  HOW: Follow design.md §5 (authorization flow + permissions matrix) and §9 (handler tests). Use the strict `MockDynamoDbRepository` (panics on any call) to prove denials never reach business logic; fixtures use `acting_identity` + `identities: { "<uuid>": ["owner"] }` + `entitlements: ["storage"]` (requirements.md REQ-15).
  FILES: `src/handler/http/routes.rs`
  RED: Write/expand the matrix tests first (gate matrix + owner matrix + mismatch + malformed + public). `cargo test --all-targets test_gate_matrix` must FAIL where the old `user_id`-only fixtures no longer decode.
  GREEN: Rewrite the fixture helpers (`entitled_bearer`, `unentitled_bearer`, `gate_matrix`) to the new claims shape; re-run the matrix tests must PASS.
  REFACTOR: `cargo clippy --all-targets --all-features -- -D warnings` + `cargo fmt --check` + re-run `cargo test --all-targets` — must PASS.
  EDGE CASES: absent/empty/other/near-miss entitlements; non-owner (`viewer`, `admin`, `[]`, absent); distinct-UUID mismatch; malformed owner; public routes with a malformed token.

---

## Phase 8: User Story 6 — Documentation & decision recording (Priority: P1)

> All tasks in this phase are MANDATORY and first-class. They touch disjoint files and can run in parallel. Each task's VERIFY must confirm **semantic accuracy against its AC** (content correctness, not keyword presence alone).

- [x] T011 [P] Record the locked sharing decisions in `phase_2_draft.md`
  WHAT: Add the locked multi-user-sharing design record (identity-scoped sharing, owner-scoped URL, two-branch `owner|grant` authorization, READ/READ_WRITE only, deferred `viewer` role, storage-never-interprets-admin/viewer, signed-cookie cross-owner gap as open) (requirements.md AC-17).
  HOW: Follow requirements.md §13 OQ-03 and design.md §3; add a dated "Identity-keyed migration" section to `specs/phase_2_draft.md`.
  FILES: `specs/phase_2_draft.md`
  VERIFY: Grep the file for "identity-scoped", "owner-scoped", "two-branch", "READ/READ_WRITE", "viewer role deferred", and "signed-cookie" gap — all present and accurate.

- [x] T012 [P] Add the post-migration note to the Phase 1 spec
  WHAT: State that all `owner_id`/`viewer_id`/`user_id` references in the Phase 1 spec now mean Identity IDs, and that this migration spec is a prerequisite (requirements.md AC-18).
  HOW: Add a short "Post-identity-migration note" section at the top of `specs/phase-1-single-user-storage/requirements.md`.
  FILES: `specs/phase-1-single-user-storage/requirements.md`
  VERIFY: The note is present and states owner/viewer/user references now mean Identity IDs and names the migration spec as prerequisite.

- [x] T013 [P] Update storage `CONTEXT.md`
  WHAT: Update `File`, `Folder`, `ViewLink`, `Signed Access`, and the "Flagged Ambiguities" section to state owner/viewer = Identity (not Principal); document owner-scoped URL + two-branch auth (requirements.md AC-19).
  HOW: Follow the canonical terms (Principal, Identity, Acting Identity, `owner_id`); remove/update the now-resolved `owner_id/viewer_id` ambiguity entry.
  FILES: `CONTEXT.md`
  VERIFY: Grep for "Principal ID" vs "Identity ID" — owner/viewer now say Identity ID; owner-scoped URL and two-branch auth are documented.

- [x] T014 [P] Update storage `AGENTS.md`
  WHAT: Add conventions: `owner_id`/`viewer_id` hold Identity IDs; `acting_identity` is the seam; handlers MUST enforce `owner_id == acting_identity` + `"owner"` role; SQS trusts the S3 prefix (no JWT) (requirements.md AC-20).
  HOW: Add a short "Identity-keyed storage" conventions subsection; update the trailing-slash routing bullet from `{user_id}` to `{owner_id}`.
  FILES: `AGENTS.md`
  VERIFY: The four conventions are present; `{user_id}` no longer appears in the routing bullet.

- [x] T015 [P] Update the root `CONTEXT.md`
  WHAT: Update the `Storage` service entry and resolve the `owner_id/viewer_id/user_id` flagged-ambiguity item to Identity IDs (requirements.md AC-21).
  HOW: Edit the `Storage Service` entry and the "Flagged Ambiguities" bullet.
  FILES: `../CONTEXT.md`
  VERIFY: The `Storage` entry says it keys on Identity IDs; the flagged ambiguity is resolved (not "unblocked"/pending) — matches AC-21 content, not keyword presence.

- [x] T016 [P] Update `docs/architecture/identity-and-access.md`
  WHAT: Record the storage↔identity seam: storage keys on `acting_identity`, names it `owner_id`, enforces `owner | grant` two-branch authorization; note the signed-cookie cross-owner gap as open (requirements.md AC-22).
  HOW: Add a short "Storage → Identity seam" note under the JWT Contract / consumer rules area.
  FILES: `../docs/architecture/identity-and-access.md`
  VERIFY: The seam note and the signed-cookie gap are present and accurate — matches AC-22 content.

- [x] T017 [P] Update the root `TODO.md`
  WHAT: Mark #15 DONE (date + spec ref) and add a new Phase 2 item for cross-owner signed access + grant-branch authorization (requirements.md AC-23).
  HOW: Edit `TODO.md` item #15 to DONE and append a new numbered item.
  FILES: `../TODO.md`
  VERIFY: #15 shows DONE with a date and spec reference; a new Phase 2 item for cross-owner signed access + grant-branch authorization is present — matches AC-23 content.

- [x] T018 [P] Confirm the website `CONTEXT.md` is NOT touched
  WHAT: Enforce the boundary that the website glossary is owned by the `identity-keyed-storage-ui` spec (brief §4.4 item 8).
  HOW: No edit; verify no task in this spec modifies any file under the website repo (`../from-the-hart-tech-website/`, a sibling of `from-the-hart-storage`).
  FILES: (none)
  VERIFY: `git status` in this repo shows no website changes, and a directory scan of `../from-the-hart-tech-website/` (if checked out) shows no files modified by this spec.

---

## Phase 9: Polish & Cross-Cutting

- [x] T019 Full quality gates + residual scan
  WHAT: Confirm all three gates pass and no `user_id`/`{user_id}`/`PathParams.user_id` remnants remain in Storage source (requirements.md AC-24; SC-01, SC-02).
  HOW: Run the gates, then grep the Storage source for `user_id` (as a JWT claim/route segment) to confirm only legacy references in docs (which T011–T017 address) or intentional ones remain.
  FILES: (verification only)
  RED: n/a
  GREEN: `cargo test --all-targets` PASS; `cargo clippy --all-targets --all-features -- -D warnings` PASS; `cargo fmt --check` PASS.
  REFACTOR: n/a
  EDGE CASES: confirm no `{user_id}` route segment, no `PathParams.user_id`, no `Claims.user_id` in `src/`.

---

## Dependencies & Execution Order

- **Phase dependencies:** Setup → Foundational → User Stories (US1..US6) → Polish. Foundational MUST complete before any user story.
- **User story dependencies:** US1 is the MVP. US2/US3/US4/US5 are independent of each other once Foundational is done (they touch disjoint files); US6 (docs) can begin once the design decisions are finalized and run in parallel with code tasks.
- **Parallel within Foundational:** T002 (uuid.rs) and T003 (jwt.rs) are [P] and disjoint. T004 (entitlement.rs) is sequential after T003 (needs `is_owner_of`).
- **Parallel within US6:** T011–T017 touch disjoint files and are all [P]; T018 is a guardrail.
- **Sequential within US1:** T005 (routes+list) then T006 (openapi assertions depend on the renamed route).

**Dependency DAG:**

```
T001 → { T002, T003 } → T004 → { T005 → T006, T007, T008, T009, T010 }
                                     └─ T011..T017 (parallel, disjoint) → T018 (guardrail)
                                                              └─ T019 (final gates)
```

T002 (uuid.rs) and T003 (jwt.rs) are mutually parallel; T004 needs `is_owner_of` from T003; T005/T009 need `is_valid_uuid` from T002; T006 depends on T005's renamed route. All of T002..T010 feed into the final T019 gate.

---

## Implementation Notes (2026-12-03)

All tasks complete. Three quality gates green: `cargo test --all-targets` (194 tests),
`cargo clippy --all-targets --all-features -- -D warnings`, `cargo fmt --check`.

### Deviations from the task text

| Task | Deviation | Why |
|------|-----------|-----|
| T003 | RED was a compile error, not a failing assertion | Explicitly allowed by T003's own RED text; the new `Claims` fields cannot exist before the struct changes. |
| T007 | The behavioural half of the RED already passed | T004 had already plumbed `acting_identity` into `StorageUser`, so `sign_owner_directory(acting_identity)` produced the correct pattern. The real RED came from a **docs-accuracy** assertion (the OpenAPI description still advertised `/{user_id}/*`). Change is the method/param rename + handler-level scope/cookie coverage. |
| T008 | Same as T007 | Folder ownership already flowed from `StorageUser`. RED came from the docs assertion ("user's storage"); the new tests lock the Identity scope (repo call + response `owner_id`). |
| T010 | The stated RED ("old `user_id`-only fixtures no longer decode") was stale | Fixtures were migrated in T003 to keep the suite green. The matrix tests pass because T004/T005 already implemented the boundary; their value is strict-mock coverage across all three protected routes. |

### Work beyond the listed task scope

- **Repository/service parameter renames** — `user_id` → `owner_id` in `repository.rs`, `repository/dynamodb.rs`, `repository/mock.rs`, `service/file/{get,list}.rs`, `service/folder/create.rs`. Pure identifier rename for canonical vocabulary (these parameters now carry Identity IDs). No signature or behaviour change.
- **Docs the eight doc tasks did not list** — `README.md` route table and `Storage.postman_collection.json` (`{{user_id}}` → `{{owner_id}}`, variable description "Firebase UID (Principal ID)" → acting Identity UUID) were factually wrong after the rename and were corrected.
- **Test-mock instrumentation** — `MockDynamoDbRepository` gained `find_view_links_calls()` / `get_file_calls()` recorders so AC-11 ("the query is keyed on the acting identity") is provable rather than assumed; `service/access.rs`'s `VALID_TEST_KEY` became `pub(crate)` so the handler-level signing tests can configure a real signer.
- **Extra coverage** — absent `exp`/`iat` decode (parse-only trust model), SQS worker-level batch-item-failure test for a non-UUID key (AC-16 end to end), and a fixture-parse guard for the S3 event JSON.

### Spec drift

None in intent. `requirements.md` and `design.md` still describe what was built; the only
inaccuracy is T010's RED description above (it assumed fixtures were still `user_id`-only).

### Suggested follow-ups (not done here)

1. **Signed-cookie TTL constant** — the 1-hour lifetime is duplicated (`Duration::hours(1)` in `service/access.rs`) with no named constant. Out of scope.
2. **`OwnerId` newtype** — the HTTP (`StorageUser(String)`) and SQS (`File.owner_id: String`) paths share the Identity-ID invariant only through `is_valid_uuid` + tests. A newtype would make it type-enforced; deliberately skipped (ADR-5).
3. **`/storage/access` and `/storage/folders` OpenAPI** — both already document 401/403 (and `/folders` 400/404); the newly minted non-owner 403 reuses the same code, so no new response declaration was needed.
