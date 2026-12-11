//! PG 19 ownership verification, role bindings, storno ceiling, and restoration lookup helpers.

use aifina_core::{JournalEntryId, PartyId, PrefixedUlid, ProblemDetails};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::settlement::{
    SettlementAccountMap, SettlementBatch, SettlementBatchWithLegs, SettlementLeg,
};
use sqlx::{PgConnection, Row};
use std::collections::BTreeMap;

use super::codec::leg_from_row;
use super::{db_err, pg_err};

/// Attaches legs to `batches` with one round trip instead of one query per batch.
pub(super) async fn attach_legs(
    conn: &mut PgConnection,
    org: &str,
    batches: Vec<(SettlementBatch, bool)>,
) -> Result<Vec<SettlementBatchWithLegs>, ProblemDetails> {
    if batches.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<&str> = batches.iter().map(|(b, _)| b.id.as_str()).collect();
    let rows = sqlx::query(include_str!(
        "../../../sql/settlement/queries/select_legs_for_batches.sql"
    ))
    .bind(org)
    .bind(&ids)
    .fetch_all(&mut *conn)
    .await
    .map_err(pg_err)?;
    let mut by_batch: BTreeMap<String, Vec<SettlementLeg>> = BTreeMap::new();
    for row in &rows {
        let leg = leg_from_row(row)?;
        by_batch
            .entry(leg.batch_id.as_str().to_owned())
            .or_default()
            .push(leg);
    }
    Ok(batches
        .into_iter()
        .map(|(batch, is_unallocated)| SettlementBatchWithLegs {
            legs: by_batch.remove(batch.id.as_str()).unwrap_or_default(),
            batch,
            is_unallocated,
        })
        .collect())
}

pub(super) async fn verify_scope_ownership(
    conn: &mut PgConnection,
    org: &str,
    party_id: &PartyId,
    contract_id: &PrefixedUlid,
    agency_principal_party_id: Option<&PartyId>,
) -> Result<(), ProblemDetails> {
    let foreign = |msg: &str| {
        ProblemDetails::from_code("aifina.ledger.foreign_scope_ref", msg).with_status(422)
    };
    let party_ok: bool = sqlx::query_scalar(include_str!(
        "../../../sql/settlement/queries/check_party_owned.sql"
    ))
    .bind(org)
    .bind(party_id.as_str())
    .fetch_one(&mut *conn)
    .await
    .map_err(pg_err)?;
    if !party_ok {
        return Err(foreign("party does not belong to current organization"));
    }
    let contract_ok: bool = sqlx::query_scalar(include_str!(
        "../../../sql/settlement/queries/check_contract_owned.sql"
    ))
    .bind(org)
    .bind(contract_id.as_str())
    .bind(party_id.as_str())
    .fetch_one(&mut *conn)
    .await
    .map_err(pg_err)?;
    if !contract_ok {
        return Err(foreign(
            "contract does not belong to party in current organization",
        ));
    }
    if let Some(principal) = agency_principal_party_id {
        let principal_ok: bool = sqlx::query_scalar(include_str!(
            "../../../sql/settlement/queries/check_party_owned.sql"
        ))
        .bind(org)
        .bind(principal.as_str())
        .fetch_one(&mut *conn)
        .await
        .map_err(pg_err)?;
        if !principal_ok {
            return Err(foreign(
                "agency principal party does not belong to current organization",
            ));
        }
    }
    Ok(())
}

pub(super) async fn group_id_for_entry(
    conn: &mut PgConnection,
    org: &str,
    entry_id: &JournalEntryId,
) -> Result<JournalEntryId, ProblemDetails> {
    let raw: String = sqlx::query_scalar(include_str!(
        "../../../sql/settlement/queries/select_group_id_for_entry.sql"
    ))
    .bind(org)
    .bind(entry_id.as_str())
    .fetch_one(&mut *conn)
    .await
    .map_err(pg_err)?;
    JournalEntryId::parse(&raw).map_err(db_err)
}

pub(super) async fn load_settlement_account_map(
    conn: &mut PgConnection,
    org: &str,
) -> Result<Option<SettlementAccountMap>, ProblemDetails> {
    let rows = sqlx::query(include_str!(
        "../../../sql/settlement/queries/select_account_roles.sql"
    ))
    .bind(org)
    .fetch_all(&mut *conn)
    .await
    .map_err(pg_err)?;
    if rows.is_empty() {
        return Ok(None);
    }
    let bindings: Vec<(String, BookScope, String)> = rows
        .iter()
        .map(|r| {
            let role = r.try_get::<String, _>("role_code").map_err(db_err)?;
            let book_raw = r.try_get::<String, _>("book_scope").map_err(db_err)?;
            let book = BookScope::parse(&book_raw)?;
            let code = r.try_get::<String, _>("account_code").map_err(db_err)?;
            Ok((role, book, code))
        })
        .collect::<Result<_, ProblemDetails>>()?;
    SettlementAccountMap::from_role_bindings(&bindings)
}

pub(super) async fn save_settlement_account_map(
    conn: &mut PgConnection,
    org: &str,
    accounts: &SettlementAccountMap,
    updated_at_ms: i64,
) -> Result<(), ProblemDetails> {
    for (role, book, code) in accounts.as_role_bindings() {
        sqlx::query(include_str!(
            "../../../sql/settlement/queries/upsert_account_role.sql"
        ))
        .bind(org)
        .bind(role)
        .bind(book.as_str())
        .bind(code)
        .bind(updated_at_ms)
        .execute(&mut *conn)
        .await
        .map_err(pg_err)?;
    }
    Ok(())
}

pub(super) async fn load_reclass_restorations(
    conn: &mut PgConnection,
    org: &str,
    open_item_id: &PrefixedUlid,
) -> Result<Vec<(JournalEntryId, Option<JournalEntryId>)>, ProblemDetails> {
    let rows = sqlx::query(include_str!(
        "../../../sql/settlement/queries/select_reclass_restorations.sql"
    ))
    .bind(org)
    .bind(open_item_id.as_str())
    .fetch_all(&mut *conn)
    .await
    .map_err(pg_err)?;
    rows.iter()
        .map(|r| {
            let clr_raw: String = r.try_get("clearing_entry_id").map_err(db_err)?;
            let vat_raw: Option<String> = r.try_get("vat_deduction_entry_id").map_err(db_err)?;
            let clr = JournalEntryId::parse(&clr_raw).map_err(db_err)?;
            let vat = vat_raw
                .as_deref()
                .map(JournalEntryId::parse)
                .transpose()
                .map_err(db_err)?;
            Ok((clr, vat))
        })
        .collect()
}

pub(super) async fn load_line_storno_used(
    conn: &mut PgConnection,
    org: &str,
    line_id: &PrefixedUlid,
) -> Result<(i64, i64), ProblemDetails> {
    let row = sqlx::query(include_str!(
        "../../../sql/settlement/queries/select_line_storno_used.sql"
    ))
    .bind(org)
    .bind(line_id.as_str())
    .fetch_optional(&mut *conn)
    .await
    .map_err(pg_err)?;
    match row {
        Some(r) => Ok((
            r.try_get::<i64, _>("cum_amount_minor").map_err(db_err)?,
            r.try_get::<i64, _>("cum_base_minor").map_err(db_err)?,
        )),
        None => Ok((0, 0)),
    }
}

pub(super) async fn insert_settlement_batch(
    conn: &mut PgConnection,
    batch: &SettlementBatch,
    legs: &[SettlementLeg],
) -> Result<(), ProblemDetails> {
    sqlx::query(include_str!(
        "../../../sql/settlement/queries/insert_batch.sql"
    ))
    .bind(batch.id.as_str())
    .bind(batch.org_id.as_str())
    .bind(batch.book_code.as_str())
    .bind(batch.batch_kind.as_str())
    .bind(batch.allocation_mode.as_str())
    .bind(i64::from(batch.expected_legs))
    .bind(
        batch
            .reversal_of_batch_id
            .as_ref()
            .map(PrefixedUlid::as_str),
    )
    .bind(batch.clearing_entry_id.as_str())
    .bind(
        batch
            .vat_deduction_entry_id
            .as_ref()
            .map(JournalEntryId::as_str),
    )
    .bind(
        batch
            .fx_realized_entry_id
            .as_ref()
            .map(JournalEntryId::as_str),
    )
    .bind(batch.write_off_reason.as_deref())
    .bind(batch.created_at_ms)
    .execute(&mut *conn)
    .await
    .map_err(pg_err)?;

    for leg in legs {
        sqlx::query(include_str!(
            "../../../sql/settlement/queries/insert_leg.sql"
        ))
        .bind(leg.id.as_str())
        .bind(leg.org_id.as_str())
        .bind(leg.batch_id.as_str())
        .bind(i64::from(leg.leg_no))
        .bind(leg.open_item_id.as_str())
        .bind(leg.leg_role.as_str())
        .bind(leg.delta_amount.minor)
        .bind(leg.delta_bu_base.minor)
        .bind(leg.delta_nu_base.minor)
        .bind(leg.delta_vat.minor)
        .bind(leg.created_at_ms)
        .execute(&mut *conn)
        .await
        .map_err(pg_err)?;
    }

    sqlx::raw_sql("SET CONSTRAINTS fk_batch_requires_last_leg, trg_fin_settlement_batch_conservation IMMEDIATE; SET CONSTRAINTS fk_batch_requires_last_leg, trg_fin_settlement_batch_conservation DEFERRED")
        .execute(&mut *conn)
        .await
        .map_err(pg_err)?;
    Ok(())
}
