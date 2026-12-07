//! PG 19 ownership verification and entry-to-group lookup helpers for `PgSettlementRepository`.

use aifina_core::{JournalEntryId, PartyId, PrefixedUlid, ProblemDetails};
use sqlx::PgConnection;

use super::db_err;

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
    .map_err(db_err)?;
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
    .map_err(db_err)?;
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
        .map_err(db_err)?;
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
    .map_err(db_err)?;
    JournalEntryId::parse(&raw).map_err(db_err)
}
