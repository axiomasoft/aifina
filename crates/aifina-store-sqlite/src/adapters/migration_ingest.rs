//! Persist a verified import under the native writer reservation.
use crate::standalone_db_opener::LocalImmediateTx;
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_migration::ingest::staging::{self, Prepared};
use aifina_ports::ExternalRetentionKeyringPort;
use aifina_tax::adapters::storage::failure;
use futures_util::FutureExt;

/// Persist staging rows, encrypted subjects and source references in the caller's transaction.
pub fn write(
    tx: &LocalImmediateTx,
    ctx: &TenantCtx,
    data: &Prepared,
    keyring: &dyn ExternalRetentionKeyringPort,
    now: i64,
) -> Result<String, ProblemDetails> {
    staging::authorize(ctx, true)?;
    let conn = tx.conn().map_err(failure)?;
    let (receipt, subjects) = staging::stage(
        &mut super::tax::transaction::Transaction(conn),
        ctx,
        data,
        now,
    )
    .now_or_never()
    .ok_or_else(|| failure("SQLite migration write yielded"))??;
    for (id, record) in subjects {
        let b = staging::encrypt_subject(keyring, &ctx.org_id, id, record, now)?;
        crate::pii_vault_sqlite::mutations::insert_bundle_in_tx(
            conn,
            &b.subject,
            &b.keys,
            &b.ciphers,
            &b.blind_indexes,
        )
        .map_err(failure)?;
    }
    Ok(receipt)
}
