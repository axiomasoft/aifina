//! Native archive import uses only the local encrypted command and read ports.
use super::{LocalCoreEngine, ProblemDetailsDto, problem_from_core};
use aifina_core::{ActorKind, CommandReceiptId, ProblemDetails};
use aifina_store_sqlite::adapters::finbridge::service::SignedCollection;
use std::sync::Arc;

impl LocalCoreEngine {
    pub(crate) async fn import_archive(
        &self,
        after: String,
        limit: u8,
        body: String,
        manifest: String,
        signature: String,
    ) -> Result<String, ProblemDetailsDto> {
        let service = crate::FINBRIDGE_ARCHIVE.try_with(Arc::clone).map_err(|_| {
            problem_from_core(
                ProblemDetails::from_code(
                    "aifina.authz.access_denied",
                    "Offline subscription unavailable",
                )
                .with_status(403),
            )
        })?;
        let mut ctx = self.local_tenant_context(CommandReceiptId::generate())?;
        ctx.actor_id = service.actor.clone();
        ctx.actor_kind = ActorKind::Service;
        ctx.active_role_id.clone_from(&service.role);
        service
            .authorize_delivery(&ctx)
            .map_err(problem_from_core)?;
        let query = crate::adapters::NativeSemanticQuery(self.host.clone());
        let resumed = service
            .resume(self.command_bus.as_ref(), &query, &ctx)
            .await
            .map_err(problem_from_core)?;
        let start = after
            .parse::<i64>()
            .ok()
            .filter(|n| *n >= 0 && n.to_string() == after)
            .ok_or_else(|| {
                problem_from_core(
                    ProblemDetails::from_code(
                        "aifina.finbridge.invalid_contract",
                        "Invalid archive start",
                    )
                    .with_status(422),
                )
            })?;
        let collection = SignedCollection {
            after: start,
            limit,
            body,
            manifest: Some(manifest),
            signature,
        };
        if let Some((prior, through)) = resumed {
            if prior == collection {
                return Ok(through.to_string());
            }
            return Err(problem_from_core(
                ProblemDetails::from_code(
                    "aifina.finbridge.retained_archive",
                    "Finished the previously retained archive",
                )
                .with_status(409),
            ));
        }
        let prefix = service
            .prefix(&query, &ctx)
            .await
            .map_err(problem_from_core)?;
        if start > prefix.processed {
            return Err(problem_from_core(
                ProblemDetails::from_code(
                    "aifina.finbridge.invalid_contract",
                    "Archive skips committed prefix",
                )
                .with_status(422),
            ));
        }
        service
            .ingest_collection(self.command_bus.as_ref(), &ctx, &collection)
            .await
            .map(|c| c.to_string())
            .map_err(problem_from_core)
    }
}
