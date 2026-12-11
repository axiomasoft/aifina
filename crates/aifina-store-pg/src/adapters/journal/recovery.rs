//! Restore journal history while the upgrade holds the database writer lock.
use super::migration::backend;
use crate::PgStoreError;
use aifina_core::{canonicalize_jcs_string, jcs_sha256_hex};
use aifina_ledger::application::journal_recovery::recover_group;
pub(super) async fn recover(conn: &mut sqlx::PgConnection) -> Result<(), PgStoreError> {
    let groups: Vec<(String, String, String, String)> = sqlx::query_as(include_str!(
        "../../../sql/universal_journal/queries/legacy_groups.sql"
    ))
    .fetch_all(&mut *conn)
    .await
    .map_err(backend)?;
    if groups.is_empty() {
        return Ok(());
    }
    sqlx::raw_sql(include_str!(
        "../../../sql/universal_journal/queries/stage_history.sql"
    ))
    .execute(&mut *conn)
    .await
    .map_err(backend)?;
    let mut restored = Vec::new();
    for (org, id, date, payload) in groups {
        let headers = sqlx::query_scalar(include_str!(
            "../../../sql/universal_journal/queries/legacy_entries.sql"
        ))
        .bind(&org)
        .bind(&id)
        .fetch_all(&mut *conn)
        .await
        .map_err(backend)?;
        let sensitive: bool = sqlx::query_scalar(include_str!(
            "../../../sql/universal_journal/queries/legacy_sensitive.sql"
        ))
        .bind(&org)
        .bind(&id)
        .fetch_one(&mut *conn)
        .await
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
        sqlx::query(include_str!(
            "../../../sql/universal_journal/queries/recover_group.sql"
        ))
        .bind(&org)
        .bind(&id)
        .bind(&snapshot)
        .bind(bridge)
        .bind(p.document_id.as_ref().map(|d| d.as_str()))
        .bind(sensitive)
        .bind(direction)
        .execute(&mut *conn)
        .await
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
            if sqlx::query(include_str!(
                "../../../sql/universal_journal/queries/recover_header.sql"
            ))
            .bind(&org)
            .bind(identity.id.as_str())
            .bind(&id)
            .bind(bridge)
            .bind(&date)
            .bind(p.doc_signed_on.to_string())
            .bind(i64::try_from(group.identities.len()).map_err(backend)?)
            .bind(&hash)
            .bind(&emissions)
            .bind(sensitive)
            .bind(direction)
            .bind(mode)
            .bind(scope)
            .bind(p.tax_period_nu.as_deref())
            .bind(p.vat_period.as_deref())
            .bind(p.vat_sheet_kind.as_deref())
            .execute(&mut *conn)
            .await
            .map_err(backend)?
            .rows_affected()
                != 1
            {
                return Err(backend(format!("Overlapping legacy journal group {id}")));
            }
            for (line, slice) in identity.line_ids.iter().zip(&identity.analytic_slices) {
                sqlx::query(include_str!(
                    "../../../sql/universal_journal/queries/recover_line.sql"
                ))
                .bind(&org)
                .bind(line.as_str())
                .bind(slice)
                .bind(bridge)
                .bind(sensitive)
                .execute(&mut *conn)
                .await
                .map_err(backend)?;
            }
        }
        restored.push((org, id));
    }
    super::history_tables::replace(conn).await?;
    for (org, id) in restored {
        for query in [
            include_str!("../../../sql/universal_journal/queries/recover_anchor.sql"),
            include_str!("../../../sql/universal_journal/queries/recover_sequence.sql"),
            include_str!("../../../sql/universal_journal/queries/insert_pairs.sql"),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(query.to_owned()))
                .bind(&org)
                .bind(&id)
                .execute(&mut *conn)
                .await
                .map_err(backend)?;
        }
        super::rollups::recover(conn, &org, &id).await?;
    }
    Ok(())
}
