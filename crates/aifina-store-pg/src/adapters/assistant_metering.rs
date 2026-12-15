//! Shared journal transitions on the routed transaction after the tenant prologue.
use crate::{PgStoreError, TenantTx};
use aifina_core::{OrgId, ProblemDetails, TenantCtx, TenantId};
use aifina_docs::adapters::hitl::invalid;
pub(crate) async fn apply(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    now: i64,
    store: Option<&crate::PgEntitlementStore>,
) -> Result<String, PgStoreError> {
    aifina_store_sqlite::adapters::assistant_metering::apply(
        &mut super::tax::transaction::Transaction(tx.conn()),
        ctx,
        now,
        |action| async move {
            use aifina_store_sqlite::adapters::assistant_metering::Billing;
            let store = store.ok_or_else(aifina_docs::adapters::hitl::denied)?;
            match action {
                Billing::Local(lic) => lic.verify(
                    &store.config.verifying_keys,
                    store.config.local_instance_id.as_deref(),
                    store.config.local_hw_traits.as_ref(),
                    now / 1000,
                ),
                Billing::Reserve(req) => store.reserve(ctx, &req, true, None).await.map(|_| ()),
                Billing::Apply(req, event) => {
                    store.apply_credit_event(ctx, &req, event).await.map(|_| ())
                }
            }
        },
    )
    .await
    .map_err(PgStoreError::Metadata)
}

impl crate::PgEntitlementStore {
    /// Enumerate verified tenant contexts for the receipt recovery worker.
    pub async fn assistant_recovery_contexts(&self) -> Result<Vec<TenantCtx>, ProblemDetails> {
        const PLACEMENTS: &str =
            "SELECT org_id FROM aifina_cp.cp_tenant_placement WHERE freeze_state='ACTIVE'";
        let orgs = if let Some(cp) = &self.cp_pool {
            sqlx::query_scalar(PLACEMENTS)
                .fetch_all(cp)
                .await
                .map_err(invalid)?
        } else {
            self.router.cached_org_ids()
        };
        let mut contexts = Vec::new();
        for org in orgs {
            let resolved = async {
                let mut ctx = self
                    .read_only_port_ctx_for_org(&OrgId::parse(&org).map_err(invalid)?)
                    .await?;
                if self.cp_pool.is_none() {
                    let route = self
                        .router
                        .resolve(&org)
                        .await
                        .map_err(|e| e.to_problem_details())?;
                    let tenant = crate::licensing::state_cp::pod_account(&ctx, &route)
                        .await?
                        .unwrap_or_else(|| org.replacen("org_", "ten_", 1));
                    ctx.tenant_id = TenantId::parse(&tenant).map_err(invalid)?;
                }
                Ok::<_, ProblemDetails>(ctx)
            }
            .await;
            match resolved {
                Ok(ctx) => contexts.push(ctx),
                Err(e) => {
                    tracing::warn!(%org,code=%e.code,"Assistant recovery placement unavailable")
                }
            }
        }
        Ok(contexts)
    }
}
