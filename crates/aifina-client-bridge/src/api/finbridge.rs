use super::{AifinaLocalCore, ProblemDetailsDto, RustOpaque};

/// Import a signed FinBridge NDJSON selection on the host-provisioned offline subscription.
pub async fn import_finbridge_archive(
    core: &RustOpaque<AifinaLocalCore>,
    after: String,
    limit: u8,
    body: String,
    manifest: String,
    signature: String,
) -> Result<String, ProblemDetailsDto> {
    if core
        .shutting_down
        .load(std::sync::atomic::Ordering::Acquire)
    {
        return Err(crate::core::problem_from_core(
            aifina_core::ProblemDetails::from_code(
                "aifina.runtime.shutting_down",
                "Native host is shutting down",
            )
            .with_status(503),
        ));
    }
    core.engine
        .import_archive(after, limit, body, manifest, signature)
        .await
}
