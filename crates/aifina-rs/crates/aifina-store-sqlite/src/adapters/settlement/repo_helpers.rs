//! SQLite ownership verification and entry-to-group lookup helpers for `SqliteSettlementRepository`.

use aifina_core::{JournalEntryId, PartyId, PrefixedUlid, ProblemDetails};
use rusqlite::Connection;

use super::db_err;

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
