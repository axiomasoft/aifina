//! Stage worker projections on the admitted tenant transaction.
use crate::TenantTx;
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_migration::ingest::staging::{self, Prepared};
use aifina_ports::ExternalRetentionKeyringPort;
use aifina_tax::adapters::storage::failure;

pub(crate) async fn write(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    data: &Prepared,
    keyring: Option<&dyn ExternalRetentionKeyringPort>,
    now: i64,
) -> Result<String, ProblemDetails> {
    staging::authorize(ctx, false)?;
    let (receipt, subjects) = staging::stage(
        &mut super::tax::transaction::Transaction(tx.conn()),
        ctx,
        data,
        now,
    )
    .await?;
    for (id, record) in subjects {
        let b = staging::encrypt_subject(
            keyring.ok_or_else(|| failure("PII retention keyring unavailable"))?,
            &ctx.org_id,
            id,
            record,
            now,
        )?;
        crate::pii_vault_pg::mutations::insert_bundle_in_pg(
            tx.conn(),
            &b.subject,
            &b.keys,
            &b.ciphers,
            &b.blind_indexes,
        )
        .await
        .map_err(failure)?;
    }
    Ok(receipt)
}
