//! Use the same admitted transaction for ledger effects, lineage and opening evidence.
use super::{journal::Repository, tax::transaction::Transaction};
use crate::standalone_db_opener::LocalImmediateTx;
use aifina_core::{JournalEntryId, ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_migration::opening::{self, OpeningStore, Outcome};
use aifina_ports::{ExternalRetentionKeyringPort, QueryPage};
use aifina_tax::adapters::storage::failure;
use futures_util::FutureExt;
fn immediate<T>(f: impl Future<Output = Result<T, ProblemDetails>>) -> Result<T, ProblemDetails> {
    f.now_or_never()
        .ok_or_else(|| failure("SQLite migration operation yielded"))?
}
impl OpeningStore for Transaction<'_> {
    const HASH: &'static str = "hex(version_hash_sha256)";
    fn journal(
        &mut self,
        ctx: &TenantCtx,
        key: &str,
        payload: String,
        idempotency: &str,
        now: i64,
    ) -> impl Future<Output = Result<JournalEntryId, ProblemDetails>> + Send {
        std::future::ready((|| {
            let mut repo = Repository {
                conn: self.0,
                ctx,
                now,
                soft_override: false,
                request_hash: hex::encode(<sha2::Sha256 as sha2::Digest>::digest(
                    payload.as_bytes(),
                )),
                key: idempotency,
            };
            opening::posted_entry(immediate(aifina_ledger::adapters::journal::dispatch(
                &mut repo, key, &payload, now,
            ))?)
        })())
    }
}
/// Commit through the native writer and organization custody.
pub fn write(
    tx: &LocalImmediateTx,
    keys: &dyn ExternalRetentionKeyringPort,
    cas: &dyn aifina_ports::FileCustodyPort,
    ctx: &TenantCtx,
    key: &str,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    let mut db = Transaction(tx.conn().map_err(failure)?);
    match immediate(opening::write(&mut db, keys, ctx, key, raw, now))? {
        Outcome::Receipt(s) => Ok(s),
        Outcome::Certificate(cert) => {
            let refs = immediate(cert.retain(ctx, cas))?;
            immediate(cert.finish(&mut db, ctx, &refs))
        }
    }
}
/// Read a migration snapshot under the same authorization as the command seam.
pub fn query(
    conn: &rusqlite::Connection,
    ctx: &TenantCtx,
    key: &str,
    filters: &serde_json::Value,
) -> Result<QueryPage, ProblemDetails> {
    opening::admit(ctx, key, true)?;
    immediate(opening::query(
        &mut Transaction(conn),
        ctx,
        key,
        &canonicalize_jcs_string(filters).map_err(failure)?,
    ))
}
