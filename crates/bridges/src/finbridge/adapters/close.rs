//! Organization-wide close evidence on the caller's existing transaction.
use aifina_core::{CurrencyCode, ProblemDetails, TenantCtx};
use aifina_ledger::domain::month_close::precheck::SubledgerDebt;
use aifina_ports::sql::{DualDbSqlTx, SqlRow};
use std::collections::BTreeMap;

/// Serialize changes to the organization's FinBridge close evidence before reading it.
pub async fn lock_close(db: &mut impl DualDbSqlTx, org: &str) -> Result<(), ProblemDetails> {
    db.lock_entity(org, "finbridge.period.close").await
}

/// Invalidate exact-cursor evidence when valuation changes an attributable open item.
pub async fn advance_fx_version(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    id: &str,
) -> Result<(), ProblemDetails> {
    lock_close(db, ctx.org_id.as_str()).await?;
    db.execute(
        include_str!("../../../sql/finbridge/advance_fx_version.sql"),
        vec![
            ctx.tenant_id.as_str().into(),
            ctx.org_id.as_str().into(),
            id.into(),
        ],
    )
    .await?;
    Ok(())
}

/// Read required currencies even when their stream or checkpoint is missing.
pub async fn close_debt(
    db: &mut impl DualDbSqlTx,
    org: &str,
) -> Result<Option<SubledgerDebt>, ProblemDetails> {
    let rows = db
        .query_rows(
            include_str!("../../../sql/finbridge/close_evidence.sql"),
            vec![org.into()],
        )
        .await?;
    assess(&rows)
}

fn assess(rows: &[SqlRow]) -> Result<Option<SubledgerDebt>, ProblemDetails> {
    // Quarantine takes priority across all streams. Sort by Rust string order
    // to preserve first refusal even when database collations differ.
    let mut streams = BTreeMap::<&str, Vec<&SqlRow>>::new();
    for row in rows {
        if row.text("opened")? == "1" {
            return Ok(Some(SubledgerDebt::Quarantine));
        }
        streams.entry(row.text("stream")?).or_default().push(row);
    }
    for stream in streams.values() {
        let first = stream[0];
        let required = first
            .text("required")
            .ok()
            .and_then(|v| serde_json::from_str::<Vec<CurrencyCode>>(v).ok());
        let Some(required) = required.filter(|v| !v.is_empty()) else {
            return Ok(Some(SubledgerDebt::Stale));
        };
        let position = first
            .text("processed")
            .ok()
            .and_then(|v| v.parse::<i64>().ok());
        let tail = if first.0.contains_key("tail") {
            first.text("tail")?.parse::<i64>().ok()
        } else {
            Some(0)
        };
        if !matches!((position,tail),(Some(p),Some(t)) if p>=t && t>=0)
            || first.text("retained")? == "1"
        {
            return Ok(Some(SubledgerDebt::Stale));
        }
        for currency in required {
            let Some(recon) = stream
                .iter()
                .find(|row| row.text("currency").ok() == Some(currency.as_str()))
            else {
                return Ok(Some(SubledgerDebt::Stale));
            };
            if recon.text("verified")? != "1" {
                return Ok(Some(SubledgerDebt::Drift));
            }
        }
    }
    Ok(None)
}

#[test]
fn close_evidence_preserves_scope_and_refusal_priority() -> Result<(), ProblemDetails> {
    use aifina_ports::sql::SqlCell;
    let row = |stream: &str, opened: &str, verified: &str, currency: &str| {
        SqlRow(
            [
                ("stream", stream),
                ("opened", opened),
                ("verified", verified),
                ("currency", currency),
                ("processed", "2"),
                ("tail", "2"),
                ("retained", "0"),
                ("required", r#"["EUR"]"#),
            ]
            .into_iter()
            .map(|(k, v)| (k.into(), SqlCell::Text(v.into())))
            .collect(),
        )
    };
    let stale = row("a", "0", "1", "USD");
    let drift = row("b", "0", "0", "EUR");
    let open = row("c", "1", "1", "EUR");
    assert!(assess(&[])?.is_none());
    assert!(assess(&[row("a", "0", "1", "EUR")])?.is_none());
    assert!(matches!(
        assess(std::slice::from_ref(&drift))?,
        Some(SubledgerDebt::Drift)
    ));
    assert!(matches!(
        assess(&[drift.clone(), stale.clone()])?,
        Some(SubledgerDebt::Stale)
    ));
    assert!(matches!(
        assess(&[stale, drift, open])?,
        Some(SubledgerDebt::Quarantine)
    ));
    Ok(())
}
