//! Materialize a previously filed tax period only from its preserved filing evidence.
use super::migration::backend;
use crate::PgStoreError;
use sqlx::{PgConnection, Row};
pub(super) async fn restore(conn: &mut PgConnection) -> Result<(), PgStoreError> {
    let source: Option<String> =
        sqlx::query_scalar("SELECT to_regclass('public.tax_period_lock')::text")
            .fetch_one(&mut *conn)
            .await
            .map_err(backend)?;
    if source.is_none() {
        return Ok(());
    }
    // A migration must fail if FORCE RLS would hide historical filing evidence.
    sqlx::query("SET LOCAL row_security = off")
        .execute(&mut *conn)
        .await
        .map_err(backend)?;
    let legacy: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_attribute WHERE attrelid='public.tax_period_lock'::regclass AND attname='tax_regime' AND NOT attisdropped)")
        .fetch_one(&mut *conn).await.map_err(backend)?;
    let rows = if legacy {
        include_str!("../../../sql/universal_journal/queries/filed_periods.sql")
    } else {
        include_str!("../../../sql/universal_journal/queries/filing_units.sql")
    };
    for row in sqlx::query(sqlx::AssertSqlSafe(rows.to_owned()))
        .fetch_all(&mut *conn)
        .await
        .map_err(backend)?
    {
        let org: String = row.try_get(0).map_err(backend)?;
        let regime: String = row.try_get(1).map_err(backend)?;
        let period: String = row.try_get(2).map_err(backend)?;
        let epoch: i64 = row.try_get(3).map_err(backend)?;
        let filing: String = row.try_get(4).map_err(backend)?;
        let pack: String = row.try_get(5).map_err(backend)?;
        let rules: String = row.try_get(6).map_err(backend)?;
        let state: String = row.try_get(7).map_err(backend)?;
        for digest in [&pack, &rules] {
            if digest.len() != 64 || !digest.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(backend(format!(
                    "invalid filing evidence for {org}/{period}"
                )));
            }
        }
        sqlx::query(include_str!(
            "../../../sql/universal_journal/queries/restore_filing.sql"
        ))
        .bind(&org)
        .bind(&regime)
        .bind(&period)
        .bind(epoch)
        .bind(&filing)
        .bind(&pack)
        .bind(&rules)
        .bind(&state)
        .execute(&mut *conn)
        .await
        .map_err(backend)?;
        let matches: bool = sqlx::query_scalar(include_str!(
            "../../../sql/universal_journal/queries/verify_filing.sql"
        ))
        .bind(&org)
        .bind(&regime)
        .bind(&period)
        .bind(epoch)
        .bind(&filing)
        .bind(&pack)
        .bind(&rules)
        .bind(&state)
        .fetch_one(&mut *conn)
        .await
        .map_err(backend)?;
        if !matches {
            return Err(backend(format!(
                "conflicting filing evidence for {org}/{period}"
            )));
        }
    }
    sqlx::query("SET LOCAL row_security = on")
        .execute(&mut *conn)
        .await
        .map_err(backend)?;
    Ok(())
}
