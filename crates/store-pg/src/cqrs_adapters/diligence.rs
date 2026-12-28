use super::PgCommandBus;
use crate::{PgStoreError, adapters::legal_evidence::seal};
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_ports::CommandEnvelope;
use aifina_store_sqlite::engines::art54_1_ru_registries::dossier::Completed;

impl PgCommandBus {
    pub(super) async fn diligence(
        &self,
        ctx: &TenantCtx,
        cmd: &CommandEnvelope,
        now: i64,
    ) -> Result<Option<Completed>, ProblemDetails> {
        let read = super::PgSemanticQuery::new(self.router.clone());
        let custody = crate::PgFileCustody::new(self.router.clone(), self.admission.clone());
        crate::with_pg_custody_context(
            ctx.clone(),
            self.pre_admitted_shared,
            seal::prepare(
                &read,
                &custody,
                ctx,
                cmd,
                || {
                    self.registry.clone().ok_or_else(|| {
                        ProblemDetails::from_code(
                            "aifina.infra.upstream_unavailable",
                            "Registry unavailable",
                        )
                        .with_status(503)
                    })
                },
                now,
                |id, record| async move {
                    let owner = ctx.clone();
                    self.router
                        .execute_fenced_write_with_admission(
                            ctx,
                            &self.admission,
                            self.pre_admitted_shared,
                            &ctx.visible_direction_ids,
                            ctx.read_sensitive,
                            move |tx| {
                                let (owner, id, record) =
                                    (owner.clone(), id.clone(), record.clone());
                                Box::pin(async move {
                                    crate::licensing::seat_lease_repo::verify_write_admission(
                                        tx, &owner,
                                    )
                                    .await?;
                                    let org = owner.org_id.as_str();
                                    let backend =
                                        |e: sqlx::Error| PgStoreError::Backend(e.to_string());
                                    if let Some((check, row)) = record {
                                        let kind = canonicalize_jcs_string(&owner.actor_kind)
                                            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                                        sqlx::query(seal::PIN)
                                            .bind(org)
                                            .bind(&id)
                                            .bind(now)
                                            .bind(kind.trim_matches('"'))
                                            .bind(owner.actor_id.as_str())
                                            .bind(check)
                                            .bind(row)
                                            .bind(owner.correlation_id.as_str())
                                            .execute(tx.conn())
                                            .await
                                            .map_err(backend)?;
                                    }
                                    sqlx::query_scalar(seal::LOAD)
                                        .bind(org)
                                        .bind(id)
                                        .fetch_optional(tx.conn())
                                        .await
                                        .map_err(backend)
                                })
                            },
                        )
                        .await
                        .map(|(r, _)| r)
                        .map_err(|e| e.to_problem_details())
                },
            ),
        )
        .await
    }
}
