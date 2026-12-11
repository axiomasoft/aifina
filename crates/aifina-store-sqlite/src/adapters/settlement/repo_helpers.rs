//! SQLite ownership verification, role bindings, storno ceiling, and restoration lookup helpers.

use std::collections::BTreeMap;

use aifina_core::{JournalEntryId, PartyId, PrefixedUlid, ProblemDetails};
use aifina_ledger::adapters::settlement_queries::MAX_PAGE_SIZE;
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::settlement::{
    SettlementAccountMap, SettlementBatch, SettlementBatchWithLegs, SettlementLeg,
};
use rusqlite::{Connection, OptionalExtension};

use super::codec::leg_from_row;
use super::db_err;

/// Load the legs of a page together. Legacy unpaged reads and rewinds may span several pages.
pub(super) fn attach_legs(
    conn: &Connection,
    org: &str,
    batches: Vec<(SettlementBatch, bool)>,
) -> Result<Vec<SettlementBatchWithLegs>, ProblemDetails> {
    if batches.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt = conn
        .prepare_cached(include_str!(
            "../../../sql/settlement/queries/select_legs_for_batches.sql"
        ))
        .map_err(db_err)?;
    let mut by_batch: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for chunk in batches.chunks(MAX_PAGE_SIZE as usize) {
        let ids: Vec<_> = chunk.iter().map(|(batch, _)| batch.id.as_str()).collect();
        let ids_json = serde_json::to_string(&ids).map_err(db_err)?;
        let mut rows = stmt
            .query(rusqlite::params![org, ids_json])
            .map_err(db_err)?;
        while let Some(row) = rows.next().map_err(db_err)? {
            let leg = leg_from_row(row)?;
            by_batch.entry(leg.batch_id.clone()).or_default().push(leg);
        }
    }
    Ok(batches
        .into_iter()
        .map(|(batch, is_unallocated)| SettlementBatchWithLegs {
            legs: by_batch.remove(&batch.id).unwrap_or_default(),
            batch,
            is_unallocated,
        })
        .collect())
}

pub(super) fn verify_scope_ownership(
    conn: &Connection,
    org: &str,
    party_id: &PartyId,
    contract_id: &PrefixedUlid,
    agency_principal_party_id: Option<&PartyId>,
) -> Result<(), ProblemDetails> {
    let foreign = |msg: &str| {
        ProblemDetails::from_code("aifina.ledger.foreign_scope_ref", msg).with_status(422)
    };
    let check_party = |pid: &PartyId, msg: &str| -> Result<(), ProblemDetails> {
        let ok: bool = conn
            .query_row(
                include_str!("../../../sql/settlement/queries/check_party_owned.sql"),
                rusqlite::params![org, pid.as_str()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if !ok {
            return Err(foreign(msg));
        }
        Ok(())
    };
    check_party(party_id, "party does not belong to current organization")?;
    let contract_ok: bool = conn
        .query_row(
            include_str!("../../../sql/settlement/queries/check_contract_owned.sql"),
            rusqlite::params![org, contract_id.as_str(), party_id.as_str()],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    if !contract_ok {
        return Err(foreign(
            "contract does not belong to party in current organization",
        ));
    }
    if let Some(principal) = agency_principal_party_id {
        check_party(
            principal,
            "agency principal party does not belong to current organization",
        )?;
    }
    Ok(())
}

pub(super) fn group_id_for_entry(
    conn: &Connection,
    org: &str,
    entry_id: &JournalEntryId,
) -> Result<JournalEntryId, ProblemDetails> {
    let raw: String = conn
        .query_row(
            include_str!("../../../sql/settlement/queries/select_group_id_for_entry.sql"),
            rusqlite::params![org, entry_id.as_str()],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    JournalEntryId::parse(&raw).map_err(db_err)
}

pub(super) fn load_settlement_account_map(
    conn: &Connection,
    org: &str,
) -> Result<Option<SettlementAccountMap>, ProblemDetails> {
    let mut stmt = conn
        .prepare_cached(include_str!(
            "../../../sql/settlement/queries/select_account_roles.sql"
        ))
        .map_err(db_err)?;
    let rows = stmt
        .query_map(rusqlite::params![org], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(db_err)?;
    let raw_rows: Vec<(String, String, String)> =
        rows.map(|r| r.map_err(db_err)).collect::<Result<_, _>>()?;
    if raw_rows.is_empty() {
        return Ok(None);
    }
    let bindings: Vec<(String, BookScope, String)> = raw_rows
        .into_iter()
        .map(|(role, book_raw, code)| Ok((role, BookScope::parse(&book_raw)?, code)))
        .collect::<Result<_, ProblemDetails>>()?;
    SettlementAccountMap::from_role_bindings(&bindings)
}

pub(super) fn save_settlement_account_map(
    conn: &Connection,
    org: &str,
    accounts: &SettlementAccountMap,
    updated_at_ms: i64,
) -> Result<(), ProblemDetails> {
    for (role, book, code) in accounts.as_role_bindings() {
        conn.execute(
            include_str!("../../../sql/settlement/queries/upsert_account_role.sql"),
            rusqlite::params![org, role, book.as_str(), code, updated_at_ms],
        )
        .map_err(db_err)?;
    }
    Ok(())
}

pub(super) fn load_reclass_restorations(
    conn: &Connection,
    org: &str,
    open_item_id: &PrefixedUlid,
) -> Result<Vec<(JournalEntryId, Option<JournalEntryId>)>, ProblemDetails> {
    let mut stmt = conn
        .prepare_cached(include_str!(
            "../../../sql/settlement/queries/select_reclass_restorations.sql"
        ))
        .map_err(db_err)?;
    let rows = stmt
        .query_map(rusqlite::params![org, open_item_id.as_str()], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })
        .map_err(db_err)?;
    let mut out = Vec::new();
    for row in rows {
        let (clr_raw, vat_raw) = row.map_err(db_err)?;
        let clr = JournalEntryId::parse(&clr_raw).map_err(db_err)?;
        let vat = vat_raw
            .as_deref()
            .map(JournalEntryId::parse)
            .transpose()
            .map_err(db_err)?;
        out.push((clr, vat));
    }
    Ok(out)
}

pub(super) fn load_line_storno_used(
    conn: &Connection,
    org: &str,
    line_id: &PrefixedUlid,
) -> Result<(i64, i64), ProblemDetails> {
    let row = conn
        .query_row(
            include_str!("../../../sql/settlement/queries/select_line_storno_used.sql"),
            rusqlite::params![org, line_id.as_str()],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )
        .optional()
        .map_err(db_err)?;
    Ok(row.unwrap_or((0, 0)))
}

pub(super) fn insert_settlement_batch(
    conn: &Connection,
    batch: &SettlementBatch,
    legs: &[SettlementLeg],
) -> Result<(), ProblemDetails> {
    conn.execute(
        include_str!("../../../sql/settlement/queries/insert_batch.sql"),
        rusqlite::params![
            batch.id.as_str(),
            batch.org_id.as_str(),
            batch.book_code.as_str(),
            batch.batch_kind.as_str(),
            batch.allocation_mode.as_str(),
            i64::from(batch.expected_legs),
            batch
                .reversal_of_batch_id
                .as_ref()
                .map(PrefixedUlid::as_str),
            batch.clearing_entry_id.as_str(),
            batch
                .vat_deduction_entry_id
                .as_ref()
                .map(JournalEntryId::as_str),
            batch
                .fx_realized_entry_id
                .as_ref()
                .map(JournalEntryId::as_str),
            batch.write_off_reason.as_deref(),
            batch.created_at_ms,
        ],
    )
    .map_err(db_err)?;

    for leg in legs {
        conn.execute(
            include_str!("../../../sql/settlement/queries/insert_leg.sql"),
            rusqlite::params![
                leg.id.as_str(),
                leg.org_id.as_str(),
                leg.batch_id.as_str(),
                i64::from(leg.leg_no),
                leg.open_item_id.as_str(),
                leg.leg_role.as_str(),
                leg.delta_amount.minor,
                leg.delta_bu_base.minor,
                leg.delta_nu_base.minor,
                leg.delta_vat.minor,
                leg.created_at_ms,
            ],
        )
        .map_err(db_err)?;
    }
    Ok(())
}
