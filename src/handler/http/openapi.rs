use aide::transform::TransformOpenApi;

/// API metadata only — paths and schemas are collected from the handler docs in
/// `routes.rs`, so there is no hand-written path table to drift.
pub fn create_api_docs(api: TransformOpenApi) -> TransformOpenApi {
    api.title("From The Hart Storage API")
        .version("2.0.0")
        .summary("File and media domain for the From The Hart platform")
        .description(
            "Items (files and folders) have a stable UUID identity; the object key is \
            `{owner_id}/{item_id}` and never changes on rename or move.\n\n\
            ## Data plane vs control plane\n\
            Only small JSON transits the API gateway. Bytes are uploaded directly to \
            S3 via the presigned `PUT` URL from `POST /storage/uploads`, and read via \
            per-file CloudFront signed URLs carried in browse/detail/timeline \
            responses. There is no directory-scoped cookie endpoint.\n\n\
            ## Authorization\n\
            `X-From-The-Hart-Authorization` must carry a JWT whose Principal holds the \
            `storage` entitlement and whose acting Identity holds the `owner` role. \
            `owner_id` in the path must be that Identity (400 for a malformed UUID, \
            404 for a mismatch — never 403, so existence is not leaked).\n\n\
            ## Errors\n\
            Every 4xx/5xx returns `{\"error\":{\"code\",\"message\",\"details\",\"requestId\"}}`.",
        )
}
