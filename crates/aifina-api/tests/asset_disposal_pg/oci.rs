//! Measure OCI with the annual statement mapper over the actual sealed journal.
use super::*;
use aifina_assets::{
    commands::{EffectiveChange, ReviseAsset, TaxDestination, Valuation},
    model::*,
    temporal_revision::supersede,
};
use aifina_core::{
    BusinessDate, CurrencyCode, Money, RationalRate, domain::temporal::ValidInterval,
};
use aifina_testkit::{
    month_close_fixtures::{primary_memo_payload, rub_json},
    statement_seal_scenario,
};
use std::collections::BTreeMap;

fn revaluation(c: &TenantCtx) -> Result<Vec<aifina_assets::commands::JournalEffect>, AssetError> {
    let rub = |minor| Money::new(minor, CurrencyCode::RUB);
    let start = BusinessDate::parse("2026-01-01")?;
    let r = AssetRevision {
        key: AssetKey {
            org_id: c.org_id.clone(),
            asset_id: AssetId::from_parts(1, 0, 186),
        },
        class: AssetClass::Fixed,
        valid: ValidInterval {
            valid_from: start,
            valid_to: None,
        },
        opening: rub(120_000_000)?,
        estimate: BookEstimate {
            months: 12,
            salvage: rub(0)?,
            method: DepreciationMethod::Linear,
        },
        tax: TaxSchedule {
            start,
            basis: rub(120_000_000)?,
            months: 12,
        },
    };
    let split = supersede(
        &r,
        ReviseAsset {
            change: EffectiveChange {
                effective_on: BusinessDate::parse("2026-02-01")?,
                locked_through: None,
                prior_units: 0,
            },
            estimate: BookEstimate {
                months: 11,
                ..r.estimate
            },
            valuation: Valuation::Revalue {
                fair_value: rub(150_000_000)?,
                destination: TaxDestination::Oci83,
                tax_rate: RationalRate::new(1, 4)?,
            },
        },
    )?;
    Ok(split.effects)
}

pub(super) async fn verify(admin: &PgPool, c: &TenantCtx) -> Res {
    // Reuse the annual journal corpus while the books are still open for posting.
    let corpus = statement_seal_scenario::seed(c, true, true)?;
    let (base, _) = corpus
        .split_once("INSERT INTO fin_period_lock")
        .ok_or("annual fixture")?;
    let mut tx = begin_write_tx(admin, &scope(c)?).await?;
    sqlx::raw_sql(AssertSqlSafe(base.to_owned()))
        .execute(tx.conn())
        .await?;
    sqlx::query("INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on)
 VALUES($1,'acc_01J00000000000000000000839',1,'83.09','SHARED','active_passive','RUB','2026-01-01')"
    ).bind(c.org_id.as_str()).execute(tx.conn()).await?;
    sqlx::query("INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at)
 VALUES($1,'acv_01J00000000000000000000839',1,'acc_01J00000000000000000000839','83.09','balance','active_passive',TRUE,'{}','/','2026-01-01',1)"
    ).bind(c.org_id.as_str()).execute(tx.conn()).await?;
    tx.commit().await?;
    let h = Runtime::start(c).await?;
    let annual = async || {
        h.get(
            "ru.bfo.annual_source",
            json!({
                "selection":{"year":2026,"filingUnitId":"tax_01J00000000000000000000412"},
                "statutorySafe":true,"policy":"RejectOnPartial"
            }),
        )
        .await
    };
    let before = annual().await?;
    let effects = revaluation(c).map_err(|e| format!("{e:?}"))?;
    let legs: Vec<_> = effects
        .iter()
        .map(|e| (e.debit, e.credit, e.amount.minor))
        .collect();
    assert_eq!(legs, [("01", "83", 40000000), ("83.09", "77", 10000000)]);
    let mut versions = BTreeMap::new();
    for code in ["01", "83", "83.09", "77"] {
        let v = h
            .get(
                "coa.account.as_of",
                json!({
                    "code":code,"bookScope":"SHARED",
                    "slice":{"validOn":"2026-02-01","knownAtMs":4000000000000_i64}
                }),
            )
            .await?;
        versions.insert(code, v["id"].as_str().ok_or(code)?.to_owned());
    }
    for e in effects {
        let mut memo = primary_memo_payload(
            &versions,
            "2026-02-01",
            "2026-Q1",
            "",
            "",
            "",
            "",
            e.debit,
            e.credit,
            e.debit,
            e.credit,
            e.amount.minor,
            0,
            None,
        );
        memo["reconBridgeCode"] = json!("IDENTICAL");
        for entry in memo["entries"].as_array_mut().ok_or("books")? {
            for line in entry["lines"].as_array_mut().ok_or("lines")? {
                line["leg"]["hotSlots"] = json!({});
                line["pbu18Origin"] = json!("oci_83");
            }
        }
        command(
            &h.bus,
            c,
            Call::new("ledger.post_manual_memo", &format!("oci-{}", e.debit), memo),
        )
        .await?;
    }
    let after = annual().await?;
    for (line, original, final_value) in [
        ("2400", 42000000, 42000000),
        ("2510", 10000000, 50000000),
        ("2530", -2000000, -12000000),
    ] {
        assert_eq!(before["movements"][line][0], rub_json(original));
        assert_eq!(after["movements"][line][0], rub_json(final_value));
    }
    h.pool.close().await;
    Ok(())
}
