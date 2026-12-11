//! Organization-wide close evidence, shared by live precheck and the locked transition.
use super::*;
use aifina_core::CurrencyCode;
use aifina_ledger::domain::month_close::precheck::SubledgerDebt;

/// Read required currencies even when their stream or checkpoint is missing.
pub async fn close_debt(db: &mut impl TaxStorePort, org: &str) -> Result<Option<SubledgerDebt>> {
    let rows = db
        .rows(
            include_str!("../../../sql/finbridge/close_evidence.sql"),
            vec![org.into()],
        )
        .await?;
    if rows.iter().any(|r| r["opened"] == "1") {
        return Ok(Some(SubledgerDebt::Quarantine));
    }
    let mut streams = BTreeMap::<String, Vec<&Row>>::new();
    for row in &rows {
        streams.entry(row["stream"].clone()).or_default().push(row);
    }
    for rows in streams.values() {
        let first = rows[0];
        let required = first
            .get("required")
            .and_then(|v| serde_json::from_str::<Vec<CurrencyCode>>(v).ok());
        let Some(required) = required.filter(|v| !v.is_empty()) else {
            return Ok(Some(SubledgerDebt::Stale));
        };
        let position = first.get("processed").and_then(|v| v.parse::<i64>().ok());
        let tail = first.get("tail").map_or(Some(0), |v| v.parse::<i64>().ok());
        if !matches!((position,tail),(Some(p),Some(t)) if p>=t && t>=0) || first["retained"] == "1"
        {
            return Ok(Some(SubledgerDebt::Stale));
        }
        for c in required {
            let Some(recon) = rows
                .iter()
                .find(|r| r.get("currency").is_some_and(|s| s == c.as_str()))
            else {
                return Ok(Some(SubledgerDebt::Stale));
            };
            if recon["verified"] != "1" {
                return Ok(Some(SubledgerDebt::Drift));
            }
        }
    }
    Ok(None)
}
