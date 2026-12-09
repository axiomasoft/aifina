//! Use the same admitted transaction for ledger effects, lineage and opening evidence.
use super::{journal, tax::transaction::Transaction};
use crate::TenantTx;
use aifina_core::{JournalEntryId, ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_migration::opening::{self, OpeningStore, Outcome};
use aifina_ports::{ExternalRetentionKeyringPort, QueryPage};
use aifina_tax::adapters::storage::failure;
impl OpeningStore for Transaction<'_> {
    const HASH: &'static str = "encode(version_hash_sha256,'hex')";
    async fn journal(
        &mut self,
        ctx: &TenantCtx,
        key: &str,
        payload: String,
        idempotency: &str,
        now: i64,
    ) -> Result<JournalEntryId, ProblemDetails> {
        let value = serde_json::from_str(&payload).map_err(failure)?;
        opening::posted_entry(journal::dispatch(self.0, ctx, key, &value, idempotency, now).await?)
    }
}
pub(crate) fn write<'a>(
    tx: &'a mut TenantTx<'_>,
    keys: Option<&'a (dyn ExternalRetentionKeyringPort + 'static)>,
    ctx: &'a TenantCtx,
    key: &'a str,
    raw: &'a str,
    now: i64,
) -> aifina_ports::BoxFuture<'a, Result<String, ProblemDetails>> {
    Box::pin(async move {
        let keys = keys.ok_or_else(|| failure("missing migration keyring"))?;
        match opening::write(&mut Transaction(tx.conn()), keys, ctx, key, raw, now).await? {
            Outcome::Receipt(s) => Ok(s),
            Outcome::Certificate(cert) => {
                let mut refs = vec![];
                for (mime, bytes) in cert.artifacts()? {
                    refs.push(
                        crate::custody::retain_in_tx(tx, &ctx.org_id, &bytes, mime)
                            .await
                            .map_err(|e| e.to_problem_details())?
                            .blob_ref,
                    );
                }
                cert.finish(&mut Transaction(tx.conn()), ctx, &refs).await
            }
        }
    })
}
pub(crate) async fn query(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    key: &str,
    filters: &serde_json::Value,
) -> Result<QueryPage, ProblemDetails> {
    opening::admit(ctx, key, false)?;
    opening::query(
        &mut Transaction(conn),
        ctx,
        key,
        &canonicalize_jcs_string(filters).map_err(failure)?,
    )
    .await
}
