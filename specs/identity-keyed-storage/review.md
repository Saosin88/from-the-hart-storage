# Adversarial Spec Review: Identity-Keyed Storage

Overall this is a strong, well-structured spec. Below are the gaps I found, grouped by category. I've deliberately erred toward flagging everything.

---

## 1. MISSING REQUIREMENTS

### M-01 — `/storage/{owner_id}` empty-path route has no AC
- **Category:** Missing Requirement
- **Severity:** Medium
- **Finding:** Design §5 lists `GET /storage/{owner_id}` and `/storage/{owner_id}/` (root folder listing) as protected routes, and T005's edge cases mention "root path." But no acceptance criterion exercises the *bare* `/storage/{owner_id}` or `/storage/{owner_id}/` case with: (a) matching owner → 200, (b) mismatched owner → 404, (c) malformed owner → 400. AC-09/AC-10/AC-11 are written against `/storage/{owner_id}/{path}` only. A handler bug that skips guards on the empty path branch would pass all ACs.
- **Suggestion:** Add ACs covering the empty-path listing route (match → 200, mismatch → 404, malformed → 400), or state explicitly that the guards are proven on the empty-path branch too.

### M-02 — No AC for the `identities` map containing extra keys or non-array values
- **Category:** Missing Requirement
- **Severity:** Medium
- **Finding:** `identities` is `HashMap<String, Vec<String>>`. No AC states behavior when the JWT `identities` claim has: (a) additional identities beyond `acting_identity` — should decode fine; (b) a non-array value (e.g. `"A": "owner"` instead of `["owner"]`) — deserialization fails → 401? Or (c) nested garbage. `is_owner_of` behavior is only specified for a single-key map.
- **Suggestion:** Add an AC: `identities = {"A":["owner"], "B":["viewer"]}` decodes and `is_owner_of("A")` is true; a `identities` value with wrong JSON shape fails decode → 401. Clarify whether a deserialization failure of `identities` (a) is a `JwtParse`/401 or (b) is silently treated as empty map (fail-closed 403). The spec currently only states `#[serde(default)]` handles *absence*, not *malformedness*.

### M-03 — `exp`/`iat` type is ambiguous and not tested
- **Category:** Missing Requirement
- **Severity:** Low
- **Finding:** Design §4 shows `exp: Option<i64>` and `iat: Option<i64>` as options; REQ-01 lists `exp`, `iat` as required fields. These conflict — are they `Option` or required? No AC or test asserts behavior when `exp`/`iat` are absent. Also, the spec never says whether an *expired* token is checked (it isn't — trust model is parse-only), but this should be stated explicitly so an implementer doesn't add expiry checking.
- **Suggestion:** Reconcile REQ-01 (which implies required) with Design §4 (`Option`). Add an AC: "Given a JWT with no `exp`/`iat`, decode succeeds" (or fails). Explicitly state that expiry is **not** enforced by Storage (frozen trust model).

### M-04 — Success Criteria SC-02 ("all owner/viewer values are Identity IDs") is not testable as written
- **Category:** Missing Requirement / Implementability
- **Severity:** Medium
- **Finding:** SC-02 says "all owner/viewer values are Identity IDs." A grep can confirm no `user_id` remains, but cannot prove "all values are Identity IDs" — that's a runtime property. This is a soft success criterion.
- **Suggestion:** Split SC-02 into (a) a grep-verifiable criterion ("no `user_id` claim field, no `{user_id}` route segment, no `PathParams.user_id` in `src/`") and (b) a test-verifiable criterion (integration test asserting written `owner_id`/`viewer_id` match the acting Identity UUID). Give SC-02 an ID-style measurable form.

### M-05 — No acceptance criterion for `AC-12`'s "malformed token" on public routes — what does "malformed token" mean?
- **Category:** Missing Requirement
- **Severity:** Low
- **Finding:** AC-12 says public routes return 200 with "no token (or a malformed token)." "Malformed" is undefined — is it an invalid base64 blob, a structurally invalid JWT, or a well-formed-but-missing-`acting_identity` token? The latter is a required-claim failure on a *public* route, where the gate "never runs" — but the spec must confirm the middleware is genuinely bypassed (not merely tolerant).
- **Suggestion:** Define "malformed token" precisely, and add an explicit AC/test that the entitlement gate is not invoked at all on public routes (e.g., assert the decode function mock is never called).

### M-06 — No AC for `POST /storage/folders` and `GET /storage/access` with mismatched/malformed *body* boundary
- **Category:** Missing Requirement
- **Severity:** Low
- **Finding:** `/access` and `/folders` have no URL `owner_id`, so AC-09/AC-10 don't apply there. But no AC covers: (a) `POST /storage/folders` with a non-owner role → 403 (fixture only defined for wildcard route in AC-07's "any protected route" — good); (b) `/folders` with a path that *contains* a `/` or `..` — that's existing Phase 1 validation, but the spec asserts "existing behavior unchanged" without an AC confirming it wasn't accidentally broken during the migration.
- **Suggestion:** Add a regression AC: existing path validation on `POST /storage/folders` (traversal, `//`, null bytes) still returns the Phase 1 error responses post-migration.

### M-07 — Business logic traceability from ACs to handlers is incomplete for `GET /storage/access`
- **Category:** Missing Requirement
- **Severity:** Low
- **Finding:** AC-13 asserts the signed pattern; but no AC verifies the handler receives a `StorageUser` whose value is `acting_identity` (AC-08 covers "the handler receives a StorageUser carrying A"). The gap: no AC verifying `/access` will produce the *same* `A` in the cookie scope when `acting_identity = A` (vs. silently re-deriving from the raw header). AC-08 proves receipt; AC-13 proves output — but nothing ties them.
- **Suggestion:** Add an AC or extend AC-08/AC-13 with strict-mock verification: the `CloudFrontSigner` receives `A` (the `StorageUser` value), not the raw token.

### M-08 — No NFR for cookie `Expires`/duration or clock skew
- **Category:** Missing Requirement (NFR)
- **Severity:** Low
- **Finding:** NFR-02 covers the trust model; §5 mentions "time-limited" cookies and `expires_at`, but no NFR specifies the cookie TTL or tolerance for clock skew. This is presumably inherited from Phase 1, but the migration touches the scope of the cookie and should confirm the TTL is unchanged.
- **Suggestion:** Add an NFR: "Signed-cookie TTL and expiry behavior are unchanged from Phase 1 (see Phase 1 spec §X)."

### M-09 — No NFR for SQS retry/DLQ observability beyond WARN
- **Category:** Missing Requirement (NFR)
- **Severity:** Low
- **Finding:** NFR-07 handles the DLQ path; NFR-06 handles logging. But there's no requirement that the DLQ arrival of a non-UUID prefix is *alerted* or *surfaced* (i.e., how an operator learns a legacy Firebase-UID key hit the guard). The trust boundary change (S3 key must now be a UUID) is a semantic change that can silently send client-uploaded legacy keys to the DLQ.
- **Suggestion:** Add a requirement that the `InvalidFormat`-from-non-UUID error message names the guard ("S3 key prefix is not a UUID"), and either an alert or an INFO/ERROR log line to make the guard's firing observable.

---

## 2. UNSTATED ASSUMPTIONS

### A-01 — "Phase 1 targets (folder listing ≤ 30ms p99)" reference an external doc
- **Category:** Unstated Assumption
- **Severity:** Low
- **Finding:** NFR-01 cites "the existing Phase 1 targets (folder listing ≤ 30ms p99, file retrieval ≤ 10ms p99)" without naming the Phase 1 spec location. If Phase 1's numbers differ, this NFR is unverifiable.
- **Suggestion:** Cite the Phase 1 spec file and section for the p99 targets.

### A-02 — "The website migration is handled by the separate `identity-keyed-storage-ui` spec" — unverified, and T018 assumes the repo layout
- **Category:** Unstated Assumption
- **Severity:** Medium
- **Finding:** Assumption 5 depends on a sibling spec existing; T018 says "verify no changes under `from-the-hart-tech-website/`." But the spec never establishes the repo layout or that this website repo is a sibling of `from-the-hart-storage`. If the website is a monorepo path or a separate checkout, T018's `git status` verification may be impossible or pass vacuously. Also, the spec's own file paths use absolute paths like `/home/sheldon/Projects/From The Hart/CONTEXT.md` (T015–T017), which leak the author's local environment and are not portable.
- **Suggestion:** State the repo topology in Assumptions (or Key Entities/Constraints). Replace absolute local paths with repo-relative paths (e.g., `../CONTEXT.md` with a stated cwd) or declare the working-directory convention explicitly.

### A-03 — Assumption: "no production DynamoDB data to backfill" is stated but the spec never says how to verify
- **Category:** Unstated Assumption
- **Severity:** Medium
- **Finding:** Assumption 4 and OQ-01 assert "no production data." OQ-01's recommendation is "No — Phase 1 is not yet implemented." But this is an *open question* with a recommendation, while Assumption 4 states it as fact. These are contradictory postures. If there *is* data (e.g., a deployed Phase 1 in a staging account), the migration silently breaks reads (queries against `USER#<principal-uid>` will miss records written under `USER#<identity-uuid>`).
- **Suggestion:** Either resolve OQ-01 to a firm decision and cite verification evidence (e.g., "confirmed empty table on <date> in <account>"), or add a deploy-time guard: a checked migration note / startup assertion that the storage table is empty OR a one-shot cleanup step. Add a task for the verification.

### A-04 — Assumption: "Storage adds no measurable latency" — no benchmark method
- **Category:** Unstated Assumption
- **Severity:** Low
- **Finding:** NFR-01 asserts "no measurable latency" but provides no verification mechanism. p99 targets are cited but there's no task to measure. This is an unverifiable NFR.
- **Suggestion:** Either add a task (T0xx) to run a local benchmark on the hot path with the two extra checks (and record the baseline), or downgrade NFR-01 to "no additional I/O on the request path; adds two O(1) string comparisons" (verifiable by inspection).

### A-05 — Assumption: The gateway guarantees `acting_identity ∈ keys(identities)`
- **Category:** Unstated Assumption
- **Severity:** Low
- **Finding:** Assumption 2 states the Auth service validates this upstream ("frozen contract"). This is the sole justification for not needing to *fail differently* when `acting_identity` is not a key. But the spec then relies on this to make AC-03/AC-07 sensible ("identities absent → 403 not 401"). This cross-service contract should specify *what happens if it's violated* (Storage treats it as 403, which is fine) and be linked to the identity-and-access doc.
- **Suggestion:** Add to Assumptions: "If `acting_identity ∉ identities` (contract violation), Storage treats it as a fail-closed 403 via `is_owner_of` returning false. This is logged at WARN." Link to `docs/architecture/identity-and-access.md`.

### A-06 — Assumption: "RSA SHA-1 policy" in Design §2 stack table
- **Category:** Unstated Assumption
- **Severity:** Low
- **Finding:** Design §2 lists "CloudFront signed cookies (RSA SHA-1 policy)" as the technology. SHA-1 is cryptographically deprecated; if this is a CloudFront constraint (CloudFront's policy signing uses SHA-1 for standard policies), it should be called out as *inherited*, not as a design choice. Readers will flag SHA-1.
- **Suggestion:** Note that this is a CloudFront requirement (CloudFront standard signed-policy uses SHA-1 with RSA), unchanged from Phase 1, and not a new choice.

### A-07 — Assumption: `entitlements: Option<Vec<String>>` absent == empty is stated, but is it *exactly* "empty"?
- **Category:** Unstated Assumption
- **Severity:** Low
- **Finding:** REQ-04 says `has_storage_entitlement()` is unchanged, "absent == empty." But AC-06 says "entitlements lacks the exact string 'storage'". There's no test/AC for `entitlements: []` (explicitly empty array) vs. absent. Both should yield 403, but this should be stated and tested.
- **Suggestion:** Add to REQ-04 or an AC that absent and `[]` are both treated as empty/missing, and add a test for `entitlements: []`.

---

## 3. DESIGN GAPS

### D-01 — No ADR for the SQS "backend identity" — worker has no `Claims`/`StorageUser`
- **Category:** Design Gap
- **Severity:** Medium
- **Finding:** ADR-5 covers the error path; REQ-13 covers the trust boundary comment. But nothing in the design addresses: how does the SQS worker's `File` owner type align with the HTTP handler's `StorageUser`? They're separate types (one is `String`, one is `String` wrapped), but no shared "OwnerId" newtype exists. The migration conceptually defines an Identity ID seam but doesn't unify the representation — a future bug could pass a Principal UID through one path.
- **Suggestion:** Either (a) introduce a modest `OwnerId(String)` newtype shared by `StorageUser` and `parse_and_init_file`'s output to make the invariant type-enforced, or (b) explicitly state in design that the two paths intentionally use plain `String` and the seam is enforced by tests + the UUID validator alone, and justify why a newtype isn't worth it.

### D-02 — Error envelope for 401 (`UNAUTHORIZED`) vs. parity with existing Phase 1 errors
- **Category:** Design Gap
- **Severity:** Medium
- **Finding:** Design §5 error table defines a 401 `{code: UNAUTHORIZED, message: "Invalid or missing authentication token"}` shape, but the requirements only state "mapped to 401 via `JwtParse`" (AC-02). The exact wire shape for 401 is not specified in ACs. If the existing gate already has a 401 shape, this is fine — but the spec doesn't cite it. A new error path (missing `acting_identity` → decode failure → 401) reuses the existing 401 but no AC asserts the wire body.
- **Suggestion:** Add AC: "Given a JWT missing `acting_identity`, the response is 401 with body `{...}` and no business logic executes" (currently AC-02 doesn't state the wire shape or "no business logic executes"). Reference the existing 401 shape.

### D-03 — The `aide::OperationInput` impl for `StorageUser` — 403 not documented?
- **Category:** Design Gap
- **Severity:** Low
- **Finding:** ADR-2 says "the `aide::OperationInput` impl remains empty (the 403 is already documented on every protected route)." This assumes every protected route already documents 403. But **newly minted** 403 (non-owner) needs documenting on the routes too, and an empty `OperationInput` means the extractor's 403 is not visible in OpenAPI unless each route's response list declares it. REQ-10 requires OpenAPI 403 documentation for the wildcard route; nothing requires it for `/access` and `/folders`.
- **Suggestion:** Add a task or requirement to ensure `/access` and `/folders` OpenAPI responses document 401/403/400 as applicable (non-owner is now a real 403 on those routes, not just wildcard).

### D-04 — `handle_file_request` order: "UUID → mismatch → query" vs. extractor ordering
- **Category:** Design Gap
- **Severity:** Low
- **Finding:** ADR-8 explicitly acknowledges that a non-owner with a malformed `owner_id` sees 403, not 400 — acceptable. But it's also the case that a *non-owner* (as defined by role) sees 403 even if the owner_id would have been mismatched (404) — meaning some requesters can distinguish "not an owner" (403) from "owner, wrong id" (404), which is *not* a leak per se but is an inferred oracle. This ordering is stated but not secured in ADR-3's motivation ("don't reveal existence"). The security rationale in ADR-3 (existence-leak avoidance) is implicitly weakened since a 403 for non-owner vs. 404 for owner-nonmatching lets an attacker with a valid JWT infer role presence. Is that acceptable? It likely is (role is a caller-only fact, not target fact), but the spec should say so.
- **Suggestion:** Add one sentence to ADR-3 or §6: "The 403 (non-owner) vs. 404 (owner mismatch) distinction is not an existence leak — it distinguishes the *caller's* role, which they already know; target-Identity existence is never leaked."

### D-05 — Path normalization for the `is_valid_uuid` URL check — where does decoding occur?
- **Category:** Design Gap
- **Severity:** Medium
- **Finding:** REQ-09/AC-10 says a malformed `owner_id` including `"A/B"` → 400. But Axum will route `%2F`-encoded path segments separately. Also `"A/B"` in an `{owner_id}` path segment would typically be two segments, not one — how does it reach the handler as `owner_id = "A/B"`? The spec must define decoding order: is `owner_id` URL-decoded before `is_valid_uuid`? Where does `%20` (whitespace) become a space? AC-10 lists `"../../etc/passwd"` which also contains `/` — again two segments. These examples don't survive Axum routing without encoding. This suggests AC-10's examples are wrong *or* are testing the *decoded* value after a `%2F`.
- **Suggestion:** Clarify: (a) whether `owner_id` is URL-decoded before validation (nearly always yes via Axum `Path<String>`), (b) correct the AC-10 examples to reflect how the values reach the handler (e.g., `"%2e%2e%2fetc%2fpasswd"` decodes to `"../etc/passwd"`, or test at the `is_valid_uuid` level), or (c) split AC-10 into URL-level (encoded) and function-level (unencoded) tests.

### D-06 — `StorageUser` newtype still `pub String` — invariants asserted only by doc
- **Category:** Design Gap
- **Severity:** Low
- **Finding:** ADR-7 keeps `pub struct StorageUser(pub String)`. Since the field is `pub`, any handler can construct `StorageUser(anything)` in tests without going through the extractor. T010 uses strict mocks to prove denials — but the type itself carries no compile-time guarantee.
- **Suggestion:** Document the risk and rely on the code review + strict-mock tests, or make the inner field private and expose a `value()` accessor (small churn). At minimum, note in ADR-7 that `pub` is retained for test-construction ergonomics and that the invariant is test-enforced.

### D-07 — No request-size / DoS consideration for very long `owner_id` strings
- **Category:** Design Gap
- **Severity:** Low
- **Finding:** `is_valid_uuid` checks length 36 first (presumably) — but the design doesn't say. A megabyte `owner_id` path segment would be routed to the handler; `is_valid_uuid` must reject it O(1) (length check first). NFR-05 doesn't state "length-checked first."
- **Suggestion:** Add to ADR-4 or NFR-05: "`is_valid_uuid` MUST length-check first (O(1)) so a huge path segment is rejected without hex scanning." Add a unit test with a very long input.

### D-08 — Signed-cookie **scope** derivation on `/storage/access` (multi-line?) and cross-owner gap
- **Category:** Design Gap
- **Severity:** Low
- **Finding:** §5 example shows `resource_pattern` embedded in the JSON body — is that actually returned? The requirements talk only about `Set-Cookie` headers (AC-13). Is `resource_pattern` a body field today (test target for T007)? If it is, this is a spec/design mismatch (body field vs. header only) that needs aligning.
- **Suggestion:** Specify whether `/access` returns `resource_pattern` in the body. If only headers, update the T007 RED test and §5 example.

### D-09 — No explicit behavior when `acting_identity` is a syntactically-valid string but not a UUID
- **Category:** Design Gap
- **Severity:** Low
- **Finding:** Assumption 2 says upstream guarantees `acting_identity` is a UUID. But `Claims.acting_identity` is a `String` and Storage never validates it's a UUID. If the contract is violated (e.g., a legacy token with `acting_identity = "Sheldon"`), then: (a) `is_owner_of("Sheldon")` may or may not pass; (b) `/access` would sign a cookie scoped to `/{Sheldon}/*` (not a UUID shape); (c) folder creation would write `owner_id = "Sheldon"`. Compare to SQS, which *does* validate UUID shape. This is an asymmetric trust posture.
- **Suggestion:** Either (a) also validate `acting_identity` is a UUID at `Claims` extraction and fail 401 on non-UUID (consistent with SQS), or (b) explicitly state in ADR that `acting_identity` shape is trusted from upstream (and note the asymmetry). The current spec implies both, which is confusing.

### D-10 — `POST /storage/folders` body validation after `StorageUser` — no explicit ordering
- **Category:** Design Gap
- **Severity:** Low
- **Finding:** For folder creation, ordering is: entitlement → owner role → body validation. But if body validation fails (e.g., `..` in path), does that happen before or after `StorageUser` is constructed? Both produce different status codes (400 vs 403/401). Not specified, and the "authorize before validate" principle may be violated.
- **Suggestion:** Specify handler ordering for `/folders` and `/access` and add a test.

### D-11 — Missing: no `Files`/`Viewers` ordering in `is_owner_of` (HashMap iteration)? None — but no case-sensitivity test for role strings in `identities` values
- **Category:** Design Gap
- **Severity:** Low
- **Finding:** AC-04 covers case sensitivity for the *query* role; but does `is_owner_of` check the *stored* role list values for case? Assumed yes, but worth an explicit AC/test: `identities = {"A": ["OWNER"]}` → `is_owner_of("A")` is false.
- **Suggestion:** Extend AC-04 or add a test asserting `["OWNER"]` fails `is_owner_of`.

### D-12 — No design address for observability on the SQS side beyond "ERROR on processing failures"
- **Category:** Design Gap
- **Severity:** Low
- **Finding:** NFR-06 says "Successful operations log at INFO. No token material may appear in logs or error payloads." For SQS, there's no token; but for `parse_and_init_file`, the log line should include the offending S3 key (to debug legacy UID arrivals). Does "no token material" apply to S3 keys? (S3 keys may include user-controlled path components.) The spec should clarify S3 key logging policy.
- **Suggestion:** Explicitly state: SQS error logs MAY include the S3 key (needed for diagnosis); confirm this isn't prohibited by NFR-06.

---

## 4. RISK AREAS

### R-01 — Big-bang migration: all `Claims` fixtures rewritten in one phase; no rollback
- **Category:** Risk
- **Severity:** High
- **Finding:** T003 rewrites all `Claims` and fixtures; T005/T010 rewrite all handler tests. If any single behavior is off (e.g., 403 vs. 404 ordering), the entire suite is broken at once, and the migration cannot be incrementally validated (e.g., dual-format `Claims` with a deprecated `user_id` alias). The spec relies on "each task lands green" but fixtures are atomic. In a non-production system this is defensible; still, the risk that a deploy lands with mixed tokens (old tokens without `acting_identity`) → mass 401 is real.
- **Suggestion:** Explicitly state: (a) deployment order — the Auth service must already be emitting `acting_identity` before Storage deploys, or all live tokens break; (b) confirm there is no in-flight session/token cache to invalidate. Add a rollout note; if Phase 1 is not yet deployed, state that in Assumption 4 so this is moot.

### R-02 — T018 can't actually guarantee "website untouched"
- **Category:** Risk
- **Severity:** Medium
- **Finding:** T018's verification is `git status` on the current repo. If the website is a *separate clone*, `git status` in `from-the-hart-storage` cannot catch changes to the website. The task's `FILES: (none)` + `VERIFY: git status ...` will pass vacuously.
- **Suggestion:** Replace with an explicit check across the correct working directories (or delete the task and declare the boundary in Constraints). Also add an assumption about repo layout (see A-02).

### R-03 — Documentation verification is via grep only; no "accuracy" gate
- **Category:** Risk
- **Severity:** Medium
- **Finding:** T011–T017 verify via `grep` for keywords. Grep proves presence of the term, not the correctness of the note. For a task whose sole purpose is "not lose the decisions," grep is under-powered. There is no review step.
- **Suggestion:** Add, at minimum, a "link to requirements section" in each task and a lightweight structured review (e.g., a checklist in `design.md §decision record`) that a reviewer (or Kiro-style agent) confirms. Or specify AC-17..AC-23 include *semantic* checks (e.g., "states 404 not 403 for mismatch" — not just the word "owner-scoped URL").

### R-04 — Public-route AC-12 says 200 with no/malformed token — but what if the malformed token contains invalid JSON causing a panic?
- **Category:** Risk
- **Severity:** Low
- **Finding:** The gate "never runs" on public routes, but if middleware ordering in Axum changes, a global middleware might decode — this needs to be tested. AC-12 requires 200, but the test should also assert the decode path was not entered (mock). No such requirement.
- **Suggestion:** See M-05: assert the decode function is not called on public routes.

### R-05 — Signed-cookie scope vs. cross-owner: the recorded "open" gap could be exploited today
- **Category:** Risk
- **Severity:** Low
- **Finding:** OQ-03 records cross-owner signed-cookie access as open. But with identity-scoped cookies (`/{acting_identity}/*`) and no cross-owner sharing *implemented*, this is only an open gap **when Phase 2 is built**. That's stated as a non-goal — but it should be stated that the migration *does not regress security* (today's model is Principal-scoped, tomorrow's is Identity-scoped — no cross-owner crossing is possible because each Identity's cookies are scoped).
- **Suggestion:** Add a sentence to ADR-6 or §6: "The migration does not introduce a cross-owner access vector — signed cookies are strictly scoped to the acting Identity. The recorded gap is Phase 2 sharing only (a grant-shared file whose owner holds cookies for a different identity directory)."

### R-06 — SQS worker's behavior change may surface legacy Firebase-UID uploads to DLQ *without user remediation*
- **Category:** Risk
- **Severity:** Medium
- **Finding:** If the website hasn't migrated yet (Assumption 5 defers it to `identity-keyed-storage-ui`), any in-flight website uploads will use the *old* Firebase-UID path prefix, which is now non-UUID → DLQ. Coordination order matters: storage migrates now; website migrates separately. During the gap, *all new uploads fail to materialize metadata*.
- **Suggestion:** Add a sequencing constraint / risk: storage migration requires the website to be migrated first (or concurrently), or accept a temporary DLQ window. State in §8 Constraints or §9 Non-Goals and add to Assumptions that the website is migrated before this lands (or add staging/test-only firewall).

---

## 5. IMPLEMENTABILITY (AI Agent Readiness)

### I-01 — AC-06/AC-07 say "no business logic executes" — testable only with strict mocks; fine, but not linked to strict mock in the AC text
- **Category:** Implementability
- **Severity:** Low
- **Finding:** AC-06: "no business logic executes." This is a verifiable assertion but requires knowing how "business logic" is instrumented (strict mock panics). The AC text should reference the mechanism (or a `[strict mock assertion]` annotation) so an agent doesn't invent a different assertion mechanism.
- **Suggestion:** Add a note: "no business logic executes (verified by strict mock that panics on any repository call)."

### I-02 — Some ACs lack "Given/When/Then" binary structure
- **Category:** Implementability
- **Severity:** Medium
- **Finding:** AC-17 through AC-23 are documentation ACs with "Given the migration is complete, X records ...". These are vague — "records" is not binary. What exactly is checkable? AC-22: "records the storage↔identity seam"... by what token? A reviewer's eye? An agent can grep for terms (as T011–T017 do), but the AC itself doesn't specify the exact strings. This makes the ACs non-binary *as written*.
- **Suggestion:** Reword AC-17..AC-23 to be checkable, e.g., "Given the migration is complete, `<file>` contains a section titled `<exact title>` whose body includes the following exact strings: [...]." Then T011–T017's `VERIFY` fields align with the AC wording (currently they diverge somewhat — T011 verifies "identity-scoped" while AC-17 requires "identity-scoped sharing" and `recipient_id`/`viewer_id`, owner-scoped URL, two-branch authorization, etc.).

### I-03 — AC-to-task traceability is one-directional; several tasks don't cite their ACs
- **Category:** Implementability
- **Severity:** Medium
- **Finding:** T004 cites AC-07, AC-08 but not AC-06 (which references the gate — but T004's acceptance says "gate stays entitlement-only"; no AC is cited). T006 cites REQ-10 but no AC. T019 cites AC-24, SC-01, SC-02. T018 cites none. Multiple tasks have partial AC traceability. Also, some ACs are not covered by any task's `WHAT`: e.g., AC-05 (`acting_identity()` accessor) is covered by T003's "gains" language but not called out. AC-12 (public routes) — covered by T010? Not named.
- **Suggestion:** Add a traceability matrix (AC → Task) in the design, and make each task's `WHAT` cite the exact AC IDs. This is required by the "Design decisions traceable to AC IDs" implementability rule.

### I-04 — Task VERIFY/FILES/EDGE CASES fields are inconsistent
- **Category:** Implementability
- **Severity:** Medium
- **Finding:** T001 has `FILES: (none)`, `RED: n/a`, `GREEN: cargo test`, `REFACTOR: n/a`, `EDGE CASES: n/a` — and no `VERIFY`. T005/others have `RED/GREEN/REFACTOR` but no `VERIFY` (only T011–T018 have `VERIFY`). Task schema is inconsistent across phases. The reviewer rule says tasks must have `VERIFY`/`FILES`/`EDGE CASES` — so every task should have `VERIFY`, but T002–T010 don't.
- **Suggestion:** Standardize the task schema: every task has `WHAT`, `HOW`, `FILES`, `RED`, `GREEN`, `REFACTOR`, `VERIFY`, `EDGE CASES`. For code tasks, `VERIFY` should be the acceptance-criteria-level check (e.g., "run the strict-mock matrix tests"). For `n/a` fields, write `n/a` explicitly.

### I-05 — RED steps have a subtle flaw: T003 "compile error" is a red, but tests don't compile = not a meaningful red
- **Category:** Implementability
- **Severity:** Medium
- **Finding:** T003's `RED: Write `#[cfg(test)]` tests first ... `cargo test --all-targets test_extract_claims` must FAIL (compile error ...)`. A compile error is not a *test* failure — a test can't run. For TDD, a proper RED should compile and fail. The fix (stub the new fields or use `todo!()`) is standard; the task should say so.
- **Suggestion:** For each TDD task, specify how to make the RED compile: e.g., "Add fields with `todo!()` bodies (or default impls) so tests compile and fail with `not yet implemented`."

### I-06 — Parallel execution asserts [P] but T003→T004 is sequential (T004 needs `is_owner_of` from T003); T002 also needed by T005/T009
- **Category:** Implementability
- **Severity:** Low
- **Finding:** The dependency ordering is described, but the task list doesn't state that T002 and T003 must both be complete before T004; and T002 must be complete before T005/T009. Given `[P]` on T002 and T003 (fine for them relative to each other), the aggregate dependencies should be listed as an explicit DAG (the "Dependencies & Execution Order" section is prose, not a diagram).
- **Suggestion:** Add a textual dependency DAG: `T001 → {T002, T003} → T004 → {T005, T006, T007, T008} …` Note that T006 depends on T005.

### I-07 — Design ADRs are well-structured; some cite REQs but not ACs, and vice versa
- **Category:** Implementability
- **Severity:** Low
- **Finding:** Design introduces the traceability contract ("Every