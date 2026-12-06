# Adversarial Spec Review

## Executive Summary

This specification is well-structured and demonstrates significant thought about the system design. However, I found **29 gaps** across all categories, including several **high-severity issues** that could lead to data loss, security vulnerabilities, or implementation failures.

---

## MISSING REQUIREMENTS

### MR-1: No rate limiting specification
- **Severity**: High
- **Finding**: Section 6 states "Rate limiting: Handled by Cloudflare Worker API Gateway" but the spec doesn't specify rate limits, burst allowances, or what happens when limits are exceeded. The API Gateway is mentioned but not specified as a requirement.
- **Suggestion**: Add rate limiting requirements: uploads/sec, requests/sec per user, burst capacity. Define what error (429) response looks like. Add to Non-Functional Requirements.

### MR-2: No maximum file size enforcement at API layer
- **Severity**: High
- **Finding**: AC-03 mentions files ≤ 5 GB, but there's no requirement that `POST /storage/uploads` validates file sizes before generating upload authorization. A client could request authorization for 6 GB file, get a 15-minute window, then fail at CloudFront.
- **Suggestion**: Add requirement that upload authorization validates `content_type` implies reasonable size, or validate after PUT via S3 event and reject oversized files.

### MR-3: No concurrent upload conflict resolution
- **Severity**: High
- **Finding**: "Concurrent upload to same path: S3 last-write-wins" is acknowledged but the spec doesn't specify how the system should handle concurrent uploads of the same file. The SQS handler processes both events sequentially, but which file wins? What happens to the losing file's ViewLinks?
- **Suggestion**: Add requirement for deterministic handling when concurrent uploads collide. Options: first-write-wins, last-write-wins with winner determined by timestamp. Specify cleanup behavior for losing file's orphaned ViewLinks.

### MR-4: No folder-level delete authorization
- **Severity**: Medium
- **Finding**: AC-17 and REQ-23 describe deleting empty folders, but there's no authorization check. The spec assumes folder owner matches the JWT user, but the folder deletion endpoint is `DELETE /storage/{user_id}/{folder_path}/` where the user_id comes from the URL, not necessarily the JWT.
- **Suggestion**: Add explicit requirement that folder deletion verifies JWT user_id matches the URL user_id. Add to AC-17: "Given the caller is the folder owner..."

### MR-5: No storage quota enforcement
- **Severity**: Medium
- **Finding**: Section 9 (Non-Goals) explicitly excludes storage quotas, but there's no warning about unbounded storage consumption. A user could upload 5 TB of files with no limit.
- **Suggestion**: Add a note that storage quotas are deferred but should be tracked. Consider adding a soft warning or monitoring requirement. If truly deferred, add a "Known Limitation" section.

### MR-6: No folder name validation when creating folders
- **Severity**: Medium
- **Finding**: REQ-21 validates paths but doesn't validate folder names themselves. Folders with special characters (control characters, emoji, extremely long names) could cause issues with DynamoDB SK format or CloudFront URL generation.
- **Suggestion**: Add requirements: folder names must not contain control characters, must not exceed 1024 bytes (DynamoDB SK limit), must be valid URL path segments.

### MR-7: Missing file extension validation
- **Severity**: Low
- **Finding**: AC-01 and REQ-02 validate content_type but not file extensions. A file named `photo.exe` with `content_type: image/jpeg` would pass validation but might be suspicious.
- **Suggestion**: Add requirement to validate file extensions match content_type (e.g., `.jpg` → `image/jpeg`). Or add a note that this is explicitly not validated.

### MR-8: No cleanup mechanism for orphaned S3 objects
- **Severity**: High
- **Finding**: "S3 delete fails after DynamoDB cleanup" is documented as leaving orphaned S3 objects. The only mitigation is "the API response tells the client to retry." There's no dead-letter queue, no periodic cleanup job, no monitoring for orphaned objects.
- **Suggestion**: Add requirement for S3 bucket lifecycle policy to expire incomplete multipart uploads (if any) and objects older than some threshold. Add monitoring for orphaned objects. Add a manual cleanup mechanism.

### MR-9: Missing Content-Type validation for upload content_type
- **Severity**: Low
- **Finding**: REQ-02 says "content_type must be a non-empty string" but doesn't specify valid MIME types. A client could upload with `content_type: "application/octet-stream"` for a `.jpg` file.
- **Suggestion**: Add requirement to validate content_type against a controlled list of allowed MIME types, or document that any MIME type is accepted.

### MR-10: No pagination metadata in response
- **Severity**: Low
- **Finding**: The folder listing response includes `items` and `next_cursor` but doesn't include `total_count` or `page_number`. Frontend can't show "Page 2 of 15" or progress indicators.
- **Suggestion**: Add optional `total_count` field to listing response. Consider cost (requires `Select: COUNT` in DynamoDB query).

---

## UNSTATED ASSUMPTIONS

### UA-1: Firebase project ID is consistent across environments
- **Severity**: High
- **Finding**: Assumption 4 says "Firebase project ID and configuration are available as environment variables" but doesn't specify that dev, staging, and prod use different Firebase projects. If all environments share one Firebase project, user isolation is broken.
- **Suggestion**: Add explicit assumption: "Each deployment environment uses a separate Firebase project with its own user base." Document how to configure this.

### UA-2: Single-region deployment is always sufficient
- **Severity**: Medium
- **Finding**: Assumption 5 says "The service runs in a single AWS region (us-east-1 for dev)" but doesn't address future multi-region needs. DynamoDB global tables, S3 cross-region replication, and CloudFront origin groups all require different designs.
- **Suggestion**: Add a "Future Considerations" section noting that multi-region deployment would require significant architectural changes, including DynamoDB global tables and S3 replication strategy.

### UA-3: Client always calls /storage/access before file operations
- **Severity**: High
- **Finding**: Assumption 2 says "The client calls `GET /storage/access` before browsing files" but doesn't specify what happens if the client doesn't. The cookies expire in 1 hour, but there's no refresh mechanism or error handling for missing cookies.
- **Suggestion**: Add requirements: CloudFront must return 403 with clear error when signed cookies are missing or expired. Add mechanism for client to detect and refresh cookies automatically.

### UA-4: Uploads are always successful through CloudFront
- **Severity**: Medium
- **Finding**: The spec assumes the client PUT to CloudFront always succeeds, but network failures, client-side errors, or S3 throttling could cause partial uploads. The SQS handler processes ObjectCreated events, but there's no handling for incomplete uploads.
- **Suggestion**: Add handling for: client PUT fails (file never reaches S3), partial upload (S3 has incomplete object), S3 returns 503 (throttling). Consider S3 multipart upload requirements (but deferred as non-goal).

### UA-5: User IDs are globally unique
- **Severity**: Medium
- **Finding**: The data model uses `USER#{user_id}` as PK prefix. This assumes `user_id` from Firebase is globally unique. If two different Firebase projects could produce the same `user_id`, data leakage occurs.
- **Suggestion**: Add explicit validation: JWT `user_id` claim format should be documented. Consider prefixing PK with Firebase project ID if multiple projects could conflict.

### UA-6: 5 GB file upload completes within 15 minutes
- **Severity**: Low
- **Finding**: REQ-03 specifies signed URLs expire in 15 minutes. For a 5 GB upload on a slow connection, this might be insufficient. Average 5 Mbps upload takes ~2 hours for 5 GB.
- **Suggestion**: Increase signed URL expiration to match realistic upload times, or add requirement that client must use multipart upload for large files. Consider client-side bandwidth detection.

### UA-7: SHA-256 hash collisions are impossible
- **Severity**: Low
- **Finding**: REQ-09 says `file_id = SHA-256("{bucket}/{key}")`. This assumes SHA-256 collision is impossible, which is true for practical purposes, but the spec should acknowledge this is a deliberate (safe) assumption.
- **Suggestion**: Add note acknowledging SHA-256 collision resistance is relied upon for unique file identification.

---

## DESIGN GAPS

### DG-1: No circuit breaker for external dependencies
- **Severity**: High
- **Finding**: The design depends on SSM for RSA keys, DynamoDB for metadata, S3 for files, and Google's JWKS endpoint. None of these external dependencies have circuit breaker patterns or graceful degradation documented. If DynamoDB throttles (even with on-demand, still has soft limits), the entire service fails.
- **Suggestion**: Add circuit breakers for DynamoDB, S3, SSM, and JWKS endpoint. Document per-request timeout budgets. Add fallback behavior for each dependency (e.g., cache DynamoDB results, serve stale data during downtime).

### DG-2: No distributed tracing
- **Severity**: Medium
- **Finding**: The spec documents logging (REQ-37, NFR-10, NFR-11) but doesn't mention distributed tracing (AWS X-Ray, OpenTelemetry). Cross-service debugging (CloudFront → S3 → SQS → Lambda → DynamoDB) is impossible without tracing.
- **Suggestion**: Add requirement for AWS X-Ray tracing on Lambda functions. Add custom annotations for `user_id`, `file_path`, `operation`.

### DG-3: No error response for non-JSON request bodies
- **Severity**: Medium
- **Finding**: The spec defines JSON request/response formats but doesn't specify what happens when a client sends invalid JSON, wrong Content-Type, or malformed binary data.
- **Suggestion**: Add requirement: all endpoints must validate Content-Type is `application/json` for POST/PUT requests. Invalid JSON returns 400 with `BAD_REQUEST` code and appropriate message.

### DG-4: No request size limits for JSON payloads
- **Severity**: Medium
- **Finding**: Upload authorization request could contain thousands of paths, potentially causing memory issues in Lambda (which has <128 MB). No maximum request body size is documented.
- **Suggestion**: Add operation-specific limits: maximum 50 files per upload request, maximum 1000 characters per path, maximum 10 MB request body.

### DG-5: No caching strategy for folder listings
- **Severity**: Medium
- **Finding**: Folder listing queries DynamoDB GSI2 every time. For folders that rarely change, this is wasteful. CloudFront could cache folder listing responses with appropriate TTL, but no cache headers are defined.
- **Suggestion**: Add Cache-Control headers to folder listing responses: `max-age=30` for frequently-changing folders, `max-age=300` for stable folders. Document the trade-off between freshness and latency.

### DG-6: No explicit cleanup expired signed cookies
- **Severity**: Low
- **Finding**: Signed cookies expire in 1 hour (REQ-24), but there's no mechanism to revoke them early. If a user signs out, their cookies remain valid until expiration.
- **Suggestion**: Add requirement: signed cookies can be invalidated by changing the CloudFront RSA key pair. Document key rotation frequency (e.g., monthly) as a revocation mechanism.

### DG-7: No handling for `X-From-The-Hart-Authorization` header format
- **Severity**: Low
- **Finding**: Section 5.1 documents the auth header but doesn't specify format validation. Multiple spaces, trailing whitespace, or malformed `Bearer` prefix could be exploited.
- **Suggestion**: Add requirement: auth header must exactly match `^Bearer [A-Za-z0-9\-_\.]+$` pattern. Invalid format returns 401.

---

## RISK AREAS

### RA-1: Race condition in folder emptiness check
- **Severity**: High
- **Finding**: T020 describes checking folder emptiness via GSI2 query with limit=1. GSI2 is eventually consistent. A file uploaded milliseconds earlier might not appear in the query, allowing deletion of a "non-empty" folder. The spec says "Accepted — sub-second window" but this could cause data loss of file metadata (orphaned ViewLinks referencing a deleted folder marker).
- **Suggestion**: After deleting the folder marker, add a compensating check: query GSI2 for the folder path again. If items appear, recreate the folder marker. Use strongly consistent reads for the emptiness check (but GSI2 doesn't support strong consistency). Alternatively, use base table query on `resource_id` pattern.

### RA-2: Stale JWKS cache during key rotation
- **Severity**: High
- **Finding**: ADR-6 says "periodic JWKS refresh every 6 hours and on verification failure." During the 6-hour window, keys could rotate multiple times. Users with tokens signed by rotated keys experience 401 errors even with valid tokens. The "fetch on verification failure" mitigation adds latency to the failing request.
- **Suggestion**: Reduce refresh interval to 1 hour. Add requirement to pre-fetch JWKS asynchronously (don't block the request that triggered the fetch). Document max token lifetime vs key rotation frequency trade-off.

### RA-3: SQS message ordering guarantees
- **Severity**: Medium
- **Finding**: S3 events use SQS with at-least-once delivery. ObjectCreated and ObjectRemoved messages for the same file could arrive out of order. If ObjectRemoved arrives before ObjectCreated, the Lambda tries to delete nonexistent items (idempotent, fine). If ObjectCreated arrives after ObjectRemoved, the "deleted" file reappears.
- **Suggestion**: Add requirement to use SQS FIFO queue with message deduplication based on S3 event ID. Or document this behavior as acceptable and add monitoring for "file reappears after delete" anomalies.

### RA-4: Undefined behavior when file path conflicts with folder path
- **Severity**: Medium
- **Finding**: Section 10 explicitly acknowledges "Upload to a path where a folder exists" is undefined behavior. The spec says "the API should prevent this" but defers the validation. This means users can create a file `photos/cat.jpg` and a folder `photos/cat.jpg/` that coexist confusingly.
- **Suggestion**: Add immediate validation: upload path must not conflict with existing folder path, folder creation must not conflict with existing file path. This is P1, not deferred.

### RA-5: No DynamoDB backup verification
- **Severity**: Medium
- **Finding**: The table has PITR enabled (Design §4), but there's no requirement to test backup restoration. If DynamoDB corruption occurs, the backup might be unverifiable until disaster strikes.
- **Suggestion**: Add requirement: automated PITR restore testing every 90 days with data validation.

### RA-6: CloudFront PUT bandwidth limitations
- **Severity**: Medium
- **Finding**: CloudFront has default upload limits (per-connection bandwidth, total bandwidth). For large uploads, these limits might be reached. The spec doesn't document CloudFront limits or how to monitor them.
- **Suggestion**: Add monitoring for CloudFront bandwidth usage. Document CloudFront upload limits and the expected maximums.

### RA-7: Single-region single-AZ risk for Lambda
- **Severity**: Low
- **Finding**: Lambda runs in a single region (us-east-1). If us-east-1 experiences a widespread outage, the entire service is unavailable. No cross-region failover is documented.
- **Suggestion**: Add to "Future Considerations" or document acceptable downtime for Phase 1. Consider us-east-1 multi-AZ deployment as sufficient for MVP.

---

## IMPLEMENTABILITY (AI Agent Readiness)

### IA-1: Missing numeric IDs on all functional requirements
- **Severity**: High
- **Finding**: Requirements are labeled REQ-01 through REQ-37 and AC-01 through AC-21, but user stories (US1-US8), non-functional requirements (NFR-01-NFR-12), and success criteria (SC-01-SC-06) use different numbering schemes. The tasks (T001-T024) reference ACs and REQs but not vice versa.
- **Suggestion**: Add cross-reference table mapping each task to its ACs and REQs. For example: `T015: AC-01, AC-02, REQ-01, REQ-02, REQ-03, REQ-04`. Ensure every AC and REQ is covered by at least one task.

### IA-2: Acceptance criteria not in proper Given/When/Then format
- **Severity**: Medium
- **Finding**: AC-19 says "Given a valid JWT for user `user123`, when `GET /storage/access` is called, then the response is 200 with three `Set-Cookie` headers..." but doesn't specify the expected values of those cookies. The cookie domain, path, and security attributes are documented in REQ-25 but not in the AC.
- **Suggestion**: AC-19 should explicitly state: "cookies scoped to `/{user_id}/*`" and "with `Domain=.fromthehart.tech`". Every AC should be self-contained.

### IA-3: Tasks missing VERIFY/FILES/EDGE CASES fields for T022-T024
- **Severity**: Medium
- **Finding**: T022, T023, and T024 lack the detailed VERIFY/FILES/EDGE CASES sections that other tasks have. As "Polish & Cross-Cutting" tasks, they should have the same rigor.
- **Suggestion**: Add VERIFY sections: `cargo test --all-targets`, `cargo clippy --all-targets --all-features`, manual inspection. Add FILES sections documenting which files need test corrections.

### IA-4: No checkpoint descriptions after US5 and US2+US3 phases
- **Severity**: Low
- **Finding**: The spec includes checkpoint descriptions after Foundational, US1, and US7, but not after US5 (Delete) or US2+US3 (Browse+Filter). Checkpoints ensure the developer validates progress before moving on.
- **Suggestion**: Add checkpoint sections after T018 and T019. Example: "Checkpoint: File deletion and browsing are complete. Verify delete-file-list cycle works end-to-end."

### IA-5: Tasks missing [P] parallel markers for T022, T023, T024
- **Severity**: Low
- **Finding**: T022, T023, and T024 are all marked [P] in their headers but this is inconsistently applied. T022 says "[P]" in the title but T023 and T024 don't.
- **Suggestion**: Add [P] to T023 and T024 headers. Ensure all tasks that can run in parallel are clearly marked.

### IA-6: No test-first enforcement for existing feature verification
- **Severity**: Low
- **Finding**: T022 says "Run all existing tests" but doesn't follow the RED/GREEN/REFACTOR pattern. The task should include writing a failing test that validates the missing feature before implementation.
- **Suggestion**: T022 should include: RED - write test that verifies US4/6/8 all work; GREEN - ensure tests pass; REFACTOR - clean up test organization. This ensures test coverage is explicit.

### IA-7: No explicit dependency between T005 and T006
- **Severity**: Low
- **Finding**: T005 (BatchWriteItem) and T006 (Consolidate item_type) are marked [P] (parallel), but they both modify `repository/utils.rs`. Concurrent changes to the same file could cause merge conflicts.
- **Suggestion**: Note in execution order that parallel tasks should be implemented in separate branches if possible, or merge changes sequentially.

---

## ADDITIONAL ISSUES

### AI-1: Non-Functional Requirements not tagged with priority
- **Severity**: Low
- **Finding**: User stories have P1/P2 priorities, but non-functional requirements don't. NFR-01 (30ms p99) and NFR-04 (JWT verification) are clearly critical, while NFR-12 (Phase 2 compatibility) is nice-to-have.
- **Suggestion**: Add priority tags (P1/P2/P3) to all NFRs. This helps the AI agent prioritize implementation and testing effort.

### AI-2: Missing `media_metadata` in folder listing response
- **Severity**: Low
- **Finding**: The folder listing response includes `media_type`, `name`, `size_bytes`, etc., but not `media_metadata`. When browsing, users see file type but not file dimensions (which would be in `media_metadata`).
- **Suggestion**: Add `media_metadata` to ViewLinkData struct and include it in folder listing responses. Note that it's nullable (not all files have metadata).

### AI-3: No WebSocket or long-polling for upload completion
- **Severity**: Low
- **Finding**: Upload is asynchronous through S3→SQS→Lambda. The spec doesn't provide any way for the client to be notified when the file metadata is available. The 30-second limit (NFR-03) suggests the client should poll, but polling endpoints aren't documented.
- **Suggestion**: Add requirement: `GET /storage/{user_id}/{file_path}/status` returns 200 (metadata exists) or 404 (processing, try again). Document polling interval: 1s for first 10s, 5s after.

---

## SUMMARY OF SEVERITY COUNTS

| Severity | Count |
|----------|-------|
| High     | 10    |
| Medium   | 13    |
| Low      | 9     |

Total gaps identified: **32**

---

## MOST CRITICAL ISSUES (Fix Before Implementation)

1. **RA-1** (High): Race condition in folder emptiness check can cause data loss
2. **RA-2** (High): Stale JWKS cache during key rotation causes authentication failures
3. **MR-3** (High): No concurrent upload conflict resolution
4. **MR-8** (High): No cleanup for orphaned S3 objects
5. **UA-3** (High): No error handling for missing/stale signed cookies
6. **DG-1** (High): No circuit breakers for external dependencies
7. **RA-4** (Medium but critical UX): Undefined behavior when file/folder paths conflict

The specification is thorough but these gaps represent real production risks that should be addressed before implementation begins.