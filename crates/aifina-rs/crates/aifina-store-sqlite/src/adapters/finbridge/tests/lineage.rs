use super::*;
use aifina_bridges::finbridge::ValidatedFact;
use rusqlite::Connection;

pub(super) async fn secondary_origin(
    store: &mut FinBridgeStore<impl TaxStorePort>,
    db: &Connection,
    owner: &TenantCtx,
    fact: &ValidatedFact,
    counterparty: (&PartyId, &PrefixedUlid),
    recognition_date: BusinessDate,
) -> TestResult<String> {
    let (party, contract) = counterparty;
    let reference = &fact.details().source_fact_ref;
    let cursor = fact.details().cursor_seq;
    let (origin, group, line) = sealed_posting(db, owner)?;
    store
        .bind_posting_group(fact, &posting_result(db, owner, &group)?)
        .await?;
    // The MGMT line has ordinary membership and an RSBU recognition for this very invoice.
    store
        .record_recognition(reference, recognition_date, "RSBU", &group, money(1))
        .await?;
    reject_line_claims(store, cursor, &[(reference, &line, None)]).await?;

    let (fx_entry, _, fx_line) = sealed_posting(db, owner)?;
    let fx = revaluation(db, owner, party, contract, &origin, &fx_entry)?;
    let (peer, _, _) = signed_fact(owner, 0)?;
    reject_line_claims(
        store,
        cursor,
        &[
            (&peer.details().source_fact_ref, &fx_line, Some(&fx)),
            (reference, &fx_line, None),
        ],
    )
    .await?;
    store
        .record_line(reference, &fx_line, Some(&fx), cursor, 4)
        .await?;
    Ok(fx)
}
