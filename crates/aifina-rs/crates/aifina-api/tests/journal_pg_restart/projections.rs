//! Commit a lower sequence behind a higher one, reopen the reader, and rebuild from all visible facts.
use super::{direct, guards, open, query};
use aifina_core::{CurrencyCode, TenantCtx};
use aifina_ledger::{
    application::rollup_projection_builder::{Grain, RollupProjectionBuilder},
    domain::journal::sealed::SealedGroup,
};
use aifina_store_pg::PgPool;
use aifina_testkit::{
    TestPg19,
    journal_probe::{Probe, snapshot},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
type Error = Box<dyn std::error::Error>;
pub(super) async fn exercise(
    pg: &TestPg19,
    pool: &PgPool,
    c: &TenantCtx,
    original: &Value,
) -> Result<(), Error> {
    // Reserve unique sequence values before the two independent transactions reach their seals.
    let mut reserve = guards::begin(pool, c).await?;
    let high:i64=sqlx::query_scalar("UPDATE fin_journal_sequence SET committed_seq=committed_seq+2 WHERE org_id=$1 RETURNING committed_seq").bind(c.org_id.as_str()).fetch_one(reserve.conn()).await?;
    reserve.commit().await?;
    let mut earlier = guards::begin(pool, c).await?;
    let mut later = guards::begin(pool, c).await?;
    let (a, first) = snapshot(original, Probe::Balanced)?;
    let (b, second) = snapshot(original, Probe::Balanced)?;
    direct::stage(
        &mut earlier,
        c.org_id.as_str(),
        &a,
        &first,
        Probe::Balanced,
        high - 1,
    )
    .await?;
    direct::stage(
        &mut later,
        c.org_id.as_str(),
        &b,
        &second,
        Probe::Balanced,
        high,
    )
    .await?;
    later.commit().await?;
    let (reopened, _, reads) = open(pg, &[c]).await?;
    let id = |s: &str| -> Result<String, Error> {
        Ok(serde_json::from_str::<SealedGroup>(s)?.identities[0]
            .id
            .to_string())
    };
    assert!(
        query(
            &reads,
            c,
            "fin.journal_entry",
            json!({"entryId":id(&first)?})
        )
        .await?
        .is_null()
    );
    assert!(
        !query(
            &reads,
            c,
            "fin.journal_entry",
            json!({"entryId":id(&second)?})
        )
        .await?
        .is_null()
    );
    let before = query(&reads, c, "fin.trial_balance", json!({"currency":"RUB"})).await?;
    drop(reads);
    reopened.close().await;
    earlier.commit().await?;
    let (reopened, _, reads) = open(pg, &[c]).await?;
    assert_ne!(
        before,
        query(&reads, c, "fin.trial_balance", json!({"currency":"RUB"})).await?
    );
    let mut verify = guards::begin(&reopened, c).await?;
    let payloads: Vec<String> = sqlx::query_scalar(
        "SELECT payload FROM fin_posting_group WHERE org_id=$1 ORDER BY sequence",
    )
    .bind(c.org_id.as_str())
    .fetch_all(verify.conn())
    .await?;
    let groups = payloads
        .iter()
        .map(|s| serde_json::from_str::<SealedGroup>(s))
        .collect::<Result<Vec<_>, _>>()?;
    let rebuilt = RollupProjectionBuilder::rebuild_from_genesis(
        groups
            .iter()
            .filter(|g| g.posting.functional_currency == CurrencyCode::RUB)
            .map(|g| &g.posting),
    )?;
    for (grain, view) in [
        (Grain::AccountDay, "fin.trial_balance"),
        (Grain::AnalyticMonth, "fin.analytic_month"),
        (Grain::CorrMonth, "fin.correspondence_month"),
    ] {
        let expected: BTreeMap<_, _> = rebuilt
            .totals
            .iter()
            .filter(|(k, _)| k.grain == grain)
            .map(|(k, v)| {
                (
                    (
                        k.book.as_str().to_owned(),
                        k.period.clone(),
                        k.account.to_string(),
                        k.slice.clone(),
                    ),
                    *v,
                )
            })
            .collect();
        let data = query(&reads, c, view, json!({"currency":"RUB"})).await?;
        let mut actual = BTreeMap::new();
        for row in data.as_array().ok_or("turnover rows")? {
            let field = |k: &str| row[k].as_str().map(str::to_owned).ok_or("turnover key");
            let minor = |k: &str| -> Result<i128, Error> {
                Ok(row[k]["minor"].as_str().ok_or("money")?.parse()?)
            };
            actual.insert(
                (
                    field("bookCode")?,
                    field("period")?,
                    field("accountVersionId")?,
                    field("slice")?,
                ),
                [minor("turnoverDr")?, minor("turnoverCr")?],
            );
        }
        assert_eq!(actual, expected, "{view}");
    }
    let metric = query(
        &reads,
        c,
        "fin.profit_reconciliation_bridge",
        json!({"currency":"RUB"}),
    )
    .await?;
    assert_eq!(metric["residual"]["minor"], "0");
    assert_eq!(metric["differences"]["SCOPE_MGMT_ONLY"]["minor"], "-20");
    verify.rollback().await?;
    drop(reads);
    reopened.close().await;
    Ok(())
}
