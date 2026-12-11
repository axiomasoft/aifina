//! Short placement-fenced transactions around each statutory delivery transition.
use crate::{PgStoreError, PlacementRouter, token_bucket::PerOrgTokenBucket};
use aifina_core::{OrgId, PrefixedUlid, ProblemDetails, TenantCtx};
pub use aifina_store_sqlite::adapters::payroll::delivery_claim::Admission;
use aifina_store_sqlite::adapters::payroll::delivery_claim::claim_or_ack;
use aifina_store_sqlite::engines::sedo::delivery::{Claim, DeliveryStore};

type Result<T> = std::result::Result<T, ProblemDetails>;

/// Delivery worker bound to the identity that queued the signed reply.
pub struct PgClaims<'a>(
    pub &'a PlacementRouter,
    pub &'a PerOrgTokenBucket,
    pub &'a TenantCtx,
);
impl PgClaims<'_> {
    async fn apply(
        &self,
        org: &OrgId,
        key: &PrefixedUlid,
        receipt: Option<&[u8]>,
    ) -> Result<Claim> {
        let ctx = self.2;
        let (org, key, receipt) = (org.clone(), key.clone(), receipt.map(<[u8]>::to_vec));
        self.0
            .execute_fenced_write(
                ctx,
                self.1,
                &ctx.visible_direction_ids,
                ctx.read_sensitive,
                move |tx| {
                    let (org, key, receipt, ctx) =
                        (org.clone(), key.clone(), receipt.clone(), ctx.clone());
                    Box::pin(async move {
                        claim_or_ack(
                            &mut crate::adapters::tax::transaction::Transaction(tx.conn()),
                            &ctx,
                            &org,
                            &key,
                            receipt.as_deref(),
                        )
                        .await
                        .map_err(PgStoreError::Metadata)
                    })
                },
            )
            .await
            .map(|(v, _)| v)
            .map_err(|e| e.to_problem_details())
    }
}
impl DeliveryStore for PgClaims<'_> {
    async fn claim(&self, org: &OrgId, key: &PrefixedUlid) -> Result<Claim> {
        self.apply(org, key, None).await
    }
    async fn acknowledge(&self, org: &OrgId, key: &PrefixedUlid, receipt: &[u8]) -> Result<()> {
        self.apply(org, key, Some(receipt)).await.map(|_| ())
    }
}
