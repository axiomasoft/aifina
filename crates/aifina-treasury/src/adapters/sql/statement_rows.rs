//! Shared named projections and parameterized writes on the active store transaction.
use crate::dedup::{StatementRow, StatementScope};
use aifina_core::{PaymentId, ProblemDetails, TenantCtx};
use aifina_ports::{BankStatementEntryStatus as Status, RawBankStatementEntry};
use aifina_ports::{DualDbSqlTx, SqlParam as Param};

/// Map a statement validation failure to the stable bank problem.
pub fn invalid(_: impl std::fmt::Display) -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.bank.invalid_request",
        "invalid bank request or unavailable connection",
    )
    .with_status(422)
}

const PROJECTION: &str =
    "SELECT id,account_id,CAST(booking_date AS TEXT) AS booking_date,CAST(amount_minor AS TEXT) AS minor,currency_code,
    CASE WHEN is_credit THEN 'IN' ELSE 'OUT' END AS direction,provider_tx_id,
    CASE WHEN provider_tx_id_mutable THEN '1' ELSE '0' END AS mutable,rrn,sbp_trx_id,settled_rail,
    econ_fp_sha256,CAST(occurrence_seq AS TEXT) AS seq,dedup_slot_key,status,journal_entry_id,
    counterparty_name,counterparty_inn,purpose FROM bnk_statement_tx WHERE org_id=$1";

/// Read only account-owned rows. The caller holds the import lock before merging.
/// Loads persisted statement rows matching `predicate` for the active tenant organization.
pub async fn load(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    predicate: &str,
    args: Vec<Param>,
) -> Result<Vec<StatementRow>, ProblemDetails> {
    let sql = format!("{PROJECTION} {predicate} ORDER BY booking_date,id");
    db.query_rows(&sql, args)
        .await?
        .into_iter()
        .map(|r| {
            let field = |key| r.text(key).map_err(invalid);
            let status = field("status")?;
            let (entry_status, expired) = match status {
                "POSTED_SETTLED" => (Status::PostedSettled, false),
                "PENDING_HOLD" => (Status::PendingHold, false),
                "EXPIRED_HOLD" => (Status::PendingHold, true),
                _ => return Err(invalid("invalid statement status")),
            };
            let journal_entry_id: Option<aifina_core::JournalEntryId> = r
                .os("journal_entry_id")
                .map_err(invalid)?
                .map(|v| v.parse())
                .transpose()
                .map_err(invalid)?;
            if entry_status != Status::PostedSettled && journal_entry_id.is_some() {
                return Err(invalid("hold cannot link to a journal"));
            }
            let seq_i64: i64 = field("seq")?.parse().map_err(invalid)?;
            let occurrence_seq = u64::try_from(seq_i64).map_err(invalid)?;
            Ok(StatementRow {
                scope: StatementScope {
                    org: ctx.org_id.clone(),
                    account: field("account_id")?.parse().map_err(invalid)?,
                },
                id: field("id")?.parse().map_err(invalid)?,
                journal_entry_id,
                expired,
                econ_fp_sha256: field("econ_fp_sha256")?.into(),
                dedup_slot_key: field("dedup_slot_key")?.into(),
                entry: RawBankStatementEntry {
                    external_entry_id: r.os("provider_tx_id").map_err(invalid)?.unwrap_or_default(),
                    provider_tx_id_mutable: field("mutable")? == "1",
                    rrn: r.os("rrn").map_err(invalid)?,
                    sbp_trx_id: r.os("sbp_trx_id").map_err(invalid)?,
                    settled_rail: r
                        .os("settled_rail")
                        .map_err(invalid)?
                        .map(|s| serde_json::from_value(serde_json::Value::String(s)))
                        .transpose()
                        .map_err(invalid)?,
                    status: entry_status,
                    booking_date: aifina_core::BusinessDate::parse(field("booking_date")?)
                        .map_err(invalid)?,
                    amount: aifina_core::Money::new(
                        field("minor")?.parse().map_err(invalid)?,
                        field("currency_code")?.parse().map_err(invalid)?,
                    )
                    .map_err(invalid)?,
                    is_credit: field("direction")? == "IN",
                    counterparty_name: field("counterparty_name")?.into(),
                    counterparty_inn: field("counterparty_inn")?.into(),
                    purpose: field("purpose")?.into(),
                    occurrence_seq,
                },
            })
        })
        .collect()
}

/// Persist a merged row in the caller’s admitted account transaction.
pub async fn save(
    db: &mut impl DualDbSqlTx,
    row: &StatementRow,
    import: &PaymentId,
) -> Result<(), ProblemDetails> {
    let e = &row.entry;
    if e.amount.minor < 0 {
        return Err(invalid("negative statement amount"));
    }
    if row.expired && e.status == Status::PostedSettled {
        return Err(invalid("expired hold cannot be settled"));
    }
    if (row.expired || e.status != Status::PostedSettled) && row.journal_entry_id.is_some() {
        return Err(invalid("hold cannot link to a journal"));
    }
    let state = if row.expired {
        "EXPIRED_HOLD"
    } else if e.status == Status::PostedSettled {
        "POSTED_SETTLED"
    } else {
        "PENDING_HOLD"
    };
    let rail = e
        .settled_rail
        .map(|r| serde_json::to_value(r).map_err(invalid))
        .transpose()?;
    let seq_i64 = i64::try_from(e.occurrence_seq).map_err(invalid)?;
    let affected = db.execute("INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,provider_tx_id,provider_tx_id_mutable,rrn,sbp_trx_id,settled_rail,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,counterparty_name,counterparty_inn,purpose)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8,NULLIF($9,''),$10,NULLIF($11,''),NULLIF($12,''),NULLIF($13,''),$14,$15,$16,$17,$18,$19,$20)
        ON CONFLICT(org_id,id) DO UPDATE SET booking_date=excluded.booking_date,provider_tx_id=excluded.provider_tx_id,provider_tx_id_mutable=excluded.provider_tx_id_mutable,rrn=excluded.rrn,sbp_trx_id=excluded.sbp_trx_id,settled_rail=excluded.settled_rail,econ_fp_sha256=excluded.econ_fp_sha256,occurrence_seq=excluded.occurrence_seq,dedup_slot_key=excluded.dedup_slot_key,status=excluded.status,counterparty_name=excluded.counterparty_name,counterparty_inn=excluded.counterparty_inn,purpose=excluded.purpose
        WHERE bnk_statement_tx.account_id=excluded.account_id AND bnk_statement_tx.amount_minor=excluded.amount_minor AND bnk_statement_tx.currency_code=excluded.currency_code AND bnk_statement_tx.is_credit=excluded.is_credit",vec![row.scope.org.as_str().into(),row.id.as_str().into(),row.scope.account.as_str().into(),import.as_str().into(),e.booking_date.to_string().into(),e.amount.minor.into(),e.amount.currency.as_str().into(),Param::Bool(e.is_credit),e.external_entry_id.as_str().into(),Param::Bool(e.provider_tx_id_mutable),e.rrn.as_deref().unwrap_or_default().into(),e.sbp_trx_id.as_deref().unwrap_or_default().into(),rail.as_ref().and_then(|v|v.as_str()).unwrap_or_default().into(),row.econ_fp_sha256.as_str().into(),seq_i64.into(),row.dedup_slot_key.as_str().into(),state.into(),e.counterparty_name.as_str().into(),e.counterparty_inn.as_str().into(),e.purpose.as_str().into()]).await?;
    if affected != 1 {
        return Err(invalid("conflicting statement row state"));
    }
    Ok(())
}

/// Project the existing bank statement wire representation.
pub fn view(row: &StatementRow) -> serde_json::Value {
    serde_json::json!({"id":row.id,"accountId":row.scope.account,"entry":row.entry,"expired":row.expired,"journalEntryId":row.journal_entry_id})
}
