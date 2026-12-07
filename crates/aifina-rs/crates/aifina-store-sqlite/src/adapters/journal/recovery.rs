//! Restore journal history while the upgrade holds the database writer lock.
use super::migration::backend;
use crate::standalone_db_opener::SqliteOpenError;
use aifina_core::{canonicalize_jcs_string, jcs_sha256_hex};
use aifina_ledger::application::journal_recovery::recover_group;
pub(super) fn recover(conn: &rusqlite::Connection) -> Result<(), SqliteOpenError> {
    let groups = conn
        .prepare(include_str!(
            "../../../sql/universal_journal/queries/legacy_groups.sql"
        ))
        .map_err(backend)?
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })
        .map_err(backend)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(backend)?;
    if groups.is_empty() {
        return Ok(());
    }
    conn.execute_batch(include_str!(
        "../../../sql/universal_journal/queries/stage_history.sql"
    ))
    .map_err(backend)?;
    let mut restored = Vec::new();
    for (org, id, date, payload) in groups {
        let headers = conn
            .prepare(include_str!(
                "../../../sql/universal_journal/queries/legacy_entries.sql"
            ))
            .map_err(backend)?
            .query_map([&org, &id], |r| r.get(0))
            .map_err(backend)?
            .collect::<Result<Vec<String>, _>>()
            .map_err(backend)?;
        let sensitive: bool = conn
            .query_row(
                include_str!("../../../sql/universal_journal/queries/legacy_sensitive.sql"),
                [&org, &id],
                |r| r.get(0),
            )
            .map_err(backend)?;
        let group = recover_group(&id, &date, &payload, &headers).map_err(|e| {
            backend(format!(
                "Cannot establish legacy journal correspondence for {id}: {e}"
            ))
        })?;
        let p = &group.posting;
        let snapshot = canonicalize_jcs_string(&group).map_err(backend)?;
        let hash = jcs_sha256_hex(&group).map_err(backend)?;
        let bridge = p.recon_bridge_code.as_str();
        let emissions = canonicalize_jcs_string(&p.recon_bridge_code.books()).map_err(backend)?;
        let direction = p
            .entries
            .iter()
            .flat_map(|e| &e.lines)
            .filter_map(|l| l.leg.hot_slots.direction_id.as_ref().map(|d| d.as_str()))
            .min();
        conn.execute(
            include_str!("../../../sql/universal_journal/queries/recover_group.sql"),
            rusqlite::params![
                &org,
                &id,
                &snapshot,
                bridge,
                p.document_id.as_ref().map(|d| d.as_str()),
                sensitive,
                direction
            ],
        )
        .map_err(backend)?;
        for identity in &group.identities {
            let mode = identity.reversal.as_ref().map(|r| match r.mode {
                aifina_ledger::domain::journal::storno::StornoMode::RedNegative => "red_negative",
                aifina_ledger::domain::journal::storno::StornoMode::CounterEntry => "counter_entry",
            });
            let scope = identity.reversal.as_ref().map(|r| match r.scope {
                aifina_ledger::domain::journal::storno::StornoScope::Full => "full",
                aifina_ledger::domain::journal::storno::StornoScope::Partial => "partial",
            });
            if conn
                .execute(
                    include_str!("../../../sql/universal_journal/queries/recover_header.sql"),
                    rusqlite::params![
                        &org,
                        identity.id.as_str(),
                        &id,
                        bridge,
                        &date,
                        p.doc_signed_on.to_string(),
                        i64::try_from(group.identities.len()).map_err(backend)?,
                        &hash,
                        &emissions,
                        sensitive,
                        direction,
                        mode,
                        scope,
                        p.tax_period_nu.as_deref(),
                        p.vat_period.as_deref(),
                        p.vat_sheet_kind.as_deref()
                    ],
                )
                .map_err(backend)?
                != 1
            {
                return Err(backend(format!("Overlapping legacy journal group {id}")));
            }
            for (line, slice) in identity.line_ids.iter().zip(&identity.analytic_slices) {
                conn.execute(
                    include_str!("../../../sql/universal_journal/queries/recover_line.sql"),
                    rusqlite::params![&org, line.as_str(), slice, bridge, sensitive],
                )
                .map_err(backend)?;
            }
        }
        restored.push((org, id));
    }
    super::history_tables::replace(conn)?;
    for (org, id) in restored {
        for query in [
            include_str!("../../../sql/universal_journal/queries/recover_anchor.sql"),
            include_str!("../../../sql/universal_journal/queries/recover_sequence.sql"),
            include_str!("../../../sql/universal_journal/queries/insert_pairs.sql"),
        ] {
            conn.execute(query, [&org, &id]).map_err(backend)?;
        }
        super::rollups::recover(conn, &org, &id)?;
    }
    Ok(())
}
