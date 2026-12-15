//! Exercise seal constraints through the same SQL used by the store on a real connection.
use aifina_testkit::journal_probe::{Probe, omitted_tax_line, snapshot};
use serde_json::Value;
macro_rules! query {
    ($name:literal) => {
        include_str!(concat!(
            "../../../aifina-store-pg/sql/universal_journal/queries/",
            $name,
            ".sql"
        ))
    };
}
use aifina_core::TenantCtx;
use aifina_store_pg::{PgPool, TenantTx};
use sqlx::AssertSqlSafe;
pub(super) async fn exercise(
    pool: &PgPool,
    c: &TenantCtx,
    original: &Value,
) -> Result<(), Box<dyn std::error::Error>> {
    for case in [
        Probe::MissingSeal,
        Probe::ForeignSeal,
        Probe::MisdirectedPair,
        Probe::ShiftedAllocation,
        Probe::WrongSign,
        Probe::WrongBook,
    ] {
        let (id, raw) = snapshot(original, case)?;
        let mut tx = super::guards::begin(pool, c).await?;
        let seq = sqlx::query_scalar(query!("next_sequence"))
            .bind(c.org_id.as_str())
            .fetch_one(tx.conn())
            .await?;
        let result = stage(&mut tx, c.org_id.as_str(), &id, &raw, case, seq).await;
        let message = match result {
            Err(e) => {
                tx.rollback().await?;
                e.to_string()
            }
            // erp-sdk v2 reports COMMIT failures as a sanitized SQLSTATE only, so the deferred
            // seal FK and pair triggers are fired inside the transaction to keep their diagnostic.
            Ok(()) => match sqlx::query("SET CONSTRAINTS ALL IMMEDIATE")
                .execute(tx.conn())
                .await
            {
                Err(e) => {
                    tx.rollback().await?;
                    e.to_string()
                }
                Ok(_) => tx
                    .commit()
                    .await
                    .err()
                    .ok_or("bad posting must fail at seal or commit")?
                    .to_string(),
            },
        };
        assert!(case.diagnostic(&message), "{case:?}: {message}");
    }
    let tracked = original["posting"]["entries"][0]["lines"][0]["leg"]["accountVersionId"]
        .as_str()
        .ok_or("statutory version")?;
    let batches = omitted_tax_line(original, tracked)?;
    let mut tx = super::guards::begin(pool, c).await?;
    for raw in batches {
        let group: Value = serde_json::from_str(&raw)?;
        let id = group["id"].as_str().ok_or("group id")?;
        let seq = sqlx::query_scalar(query!("next_sequence"))
            .bind(c.org_id.as_str())
            .fetch_one(tx.conn())
            .await?;
        stage(&mut tx, c.org_id.as_str(), id, &raw, Probe::Balanced, seq).await?;
    }
    // Fired before COMMIT for the same reason as above: keep the trigger's own diagnostic.
    let error = sqlx::query("SET CONSTRAINTS ALL IMMEDIATE")
        .execute(tx.conn())
        .await
        .err()
        .ok_or("full must reverse tax-only leg")?;
    tx.rollback().await?;
    assert!(
        error.to_string().contains("ERR_FULL_STORNO_INCOMPLETE"),
        "{error}"
    );
    Ok(())
}
pub(super) async fn stage(
    tx: &mut TenantTx<'_>,
    org: &str,
    id: &str,
    raw: &str,
    case: Probe,
    seq: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(query!("insert_group"))
        .bind(org)
        .bind("*")
        .bind(raw)
        .bind(4_000_000_000_000_i64)
        .bind(seq)
        .execute(tx.conn())
        .await?;
    let mut header = query!("insert_entries").to_owned();
    if case == Probe::ForeignSeal {
        header = header.replace(
            "created_at,identity ->> 'id',source_document_id",
            "created_at,id,source_document_id",
        );
    }
    sqlx::query(AssertSqlSafe(header))
        .bind(org)
        .bind(id)
        .bind("operator")
        .bind("request")
        .bind(id)
        .bind("")
        .bind(if raw.contains("TIMING_ACCRUAL_DIFF") {
            r#"["RSBU","MGMT"]"#
        } else if case == Probe::WrongBook {
            r#"["MGMT_ELIM"]"#
        } else {
            r#"["MGMT"]"#
        })
        .execute(tx.conn())
        .await?;
    for sql in [
        query!("insert_lines"),
        query!("insert_pairs"),
        query!("seal_entries"),
    ] {
        if sql == query!("seal_entries") && case == Probe::MissingSeal {
            continue;
        }
        sqlx::query(AssertSqlSafe(sql.to_owned()))
            .bind(org)
            .bind(id)
            .execute(tx.conn())
            .await?;
    }
    Ok(())
}
