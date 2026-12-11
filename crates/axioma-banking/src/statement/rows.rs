//! Parameterized Dual-DB SQL row codecs for `bank_statement_entry`.

use aifina_core::{BusinessDate, Money, PaymentId, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::{DualDbSqlTx, SqlParam, SqlRow};

use crate::dedup::{NormalizedStatementRow, StatementScope};
use crate::domain::{
    BankAccountRef, BankAccountRefExt, NormalizedStatementEntry, StatementEntryStatus as Status,
};
use crate::storage::{encode_jcs, invalid_request};

const SELECT_ENTRIES_SQL: &str = "SELECT
    id, account_id, booking_date, amount_minor, currency_code, is_credit,
    external_entry_id, provider_tx_id_mutable, rail_code, rail_reference, rrn,
    econ_fp_sha256, occurrence_seq, dedup_slot_key, status, journal_entry_id,
    counterparty_name, counterparty_tax_id, counterparty_account_jcs, purpose, country_ext_jcs
  FROM bank_statement_entry
  WHERE org_id = $1 AND account_id = $2
  ORDER BY booking_date, id";

/// Loads all stored statement rows for `(ctx.org_id, account_id)` in deterministic order.
pub async fn load_for_account(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    account_id: &PrefixedUlid,
) -> Result<Vec<NormalizedStatementRow>, ProblemDetails> {
    let rows = db
        .query_rows(
            SELECT_ENTRIES_SQL,
            vec![ctx.org_id.as_str().into(), account_id.as_str().into()],
        )
        .await?;
    rows.into_iter().map(|row| decode_row(ctx, &row)).collect()
}

/// Inserts or updates one deduplicated statement row in `bank_statement_entry`.
pub async fn upsert_entry(
    db: &mut impl DualDbSqlTx,
    connection_id: &PaymentId,
    account_ref: &BankAccountRef,
    row: &NormalizedStatementRow,
    now_ms: i64,
) -> Result<(), ProblemDetails> {
    let entry = &row.entry;
    let status = if row.expired {
        "EXPIRED_HOLD"
    } else if entry.status == Status::PostedSettled {
        "POSTED_SETTLED"
    } else {
        "PENDING_HOLD"
    };
    let counterparty_account_jcs = entry
        .counterparty_account
        .as_ref()
        .map(encode_jcs)
        .transpose()?;
    let seq_i64 = i64::try_from(entry.occurrence_seq).map_err(invalid_request)?;

    let sql = "INSERT INTO bank_statement_entry (
        org_id, id, connection_id, account_id, account_scheme, account_ref,
        booking_date, amount_minor, currency_code, is_credit,
        external_entry_id, provider_tx_id_mutable, rail_code, rail_reference, rrn,
        econ_fp_sha256, occurrence_seq, dedup_slot_key, status,
        counterparty_name, counterparty_tax_id, counterparty_account_jcs,
        purpose, country_ext_jcs, updated_at_ms
    ) VALUES (
        $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,
        NULLIF($11,''),$12,$13,$14,$15,
        $16,$17,$18,$19,
        $20,$21,$22,
        $23,$24,$25
    ) ON CONFLICT (org_id, id) DO UPDATE SET
        booking_date = excluded.booking_date,
        external_entry_id = excluded.external_entry_id,
        provider_tx_id_mutable = excluded.provider_tx_id_mutable,
        rail_code = excluded.rail_code,
        rail_reference = excluded.rail_reference,
        rrn = excluded.rrn,
        econ_fp_sha256 = excluded.econ_fp_sha256,
        occurrence_seq = excluded.occurrence_seq,
        dedup_slot_key = excluded.dedup_slot_key,
        status = excluded.status,
        counterparty_name = excluded.counterparty_name,
        counterparty_tax_id = excluded.counterparty_tax_id,
        counterparty_account_jcs = excluded.counterparty_account_jcs,
        purpose = excluded.purpose,
        country_ext_jcs = excluded.country_ext_jcs,
        updated_at_ms = excluded.updated_at_ms
      WHERE bank_statement_entry.account_id = excluded.account_id";

    db.execute(
        sql,
        vec![
            row.scope.org.as_str().into(),
            row.id.as_str().into(),
            connection_id.as_str().into(),
            row.scope.account.as_str().into(),
            account_ref.scheme_code().into(),
            account_ref.account_number().into(),
            entry.booking_date.to_string().into(),
            entry.amount.minor.into(),
            entry.amount.currency.as_str().into(),
            SqlParam::Bool(entry.is_credit),
            entry.external_entry_id.as_str().into(),
            SqlParam::Bool(entry.provider_tx_id_mutable),
            SqlParam::OptText(entry.rail_code.clone()),
            SqlParam::OptText(entry.rail_reference.clone()),
            SqlParam::OptText(entry.rrn.clone()),
            row.econ_fp_sha256.as_str().into(),
            seq_i64.into(),
            row.dedup_slot_key.as_str().into(),
            status.into(),
            entry.counterparty_name.as_str().into(),
            SqlParam::OptText(entry.counterparty_tax_id.clone()),
            SqlParam::OptText(counterparty_account_jcs),
            entry.purpose.as_str().into(),
            SqlParam::OptText(entry.country_ext_jcs.clone()),
            now_ms.into(),
        ],
    )
    .await?;
    Ok(())
}

fn decode_row(ctx: &TenantCtx, row: &SqlRow) -> Result<NormalizedStatementRow, ProblemDetails> {
    let status_str = row.text("status")?;
    let currency = row
        .text("currency_code")?
        .parse()
        .map_err(invalid_request)?;
    let amount = Money::new(row.i("amount_minor")?, currency).map_err(invalid_request)?;
    let counterparty_account = row
        .os("counterparty_account_jcs")?
        .map(|raw| serde_json::from_str::<BankAccountRef>(&raw).map_err(invalid_request))
        .transpose()?;
    Ok(NormalizedStatementRow {
        scope: StatementScope {
            org: ctx.org_id.clone(),
            account: row.text("account_id")?.parse().map_err(invalid_request)?,
        },
        id: row.text("id")?.parse().map_err(invalid_request)?,
        journal_entry_id: row
            .os("journal_entry_id")?
            .map(|id| id.parse().map_err(invalid_request))
            .transpose()?,
        expired: status_str == "EXPIRED_HOLD",
        econ_fp_sha256: row.s("econ_fp_sha256")?,
        dedup_slot_key: row.s("dedup_slot_key")?,
        entry: NormalizedStatementEntry {
            external_entry_id: row.os("external_entry_id")?.unwrap_or_default(),
            provider_tx_id_mutable: row.b("provider_tx_id_mutable")?,
            rail_code: row.os("rail_code")?,
            rail_reference: row.os("rail_reference")?,
            rrn: row.os("rrn")?,
            status: if status_str == "POSTED_SETTLED" {
                Status::PostedSettled
            } else {
                Status::PendingHold
            },
            booking_date: BusinessDate::parse(row.text("booking_date")?)
                .map_err(invalid_request)?,
            amount,
            is_credit: row.b("is_credit")?,
            counterparty_name: row.s("counterparty_name")?,
            counterparty_tax_id: row.os("counterparty_tax_id")?,
            counterparty_account,
            purpose: row.s("purpose")?,
            occurrence_seq: u64::try_from(row.i("occurrence_seq")?).map_err(invalid_request)?,
            country_ext_jcs: row.os("country_ext_jcs")?,
        },
    })
}
