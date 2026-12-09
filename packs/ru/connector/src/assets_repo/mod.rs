//! Shared asset operations enlisted in the authenticated store transaction.
mod close;
pub mod lease;
mod revision;
use crate::upd_503_ukd_502::invalid;
use aifina_assets::{
    capex_and_commissioning::{CapitalCostSource, CipCostItem, CommissionPolicy, commission_asset},
    commands::{EffectiveChange, JournalEffect, ReviseAsset, Valuation},
    model::*,
    temporal_revision::{dispose_asset, supersede},
};
use aifina_core::{
    BusinessDate, Money, OrgId, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_value,
    domain::temporal::ValidInterval,
};
use aifina_docs::storage::batch::value_batches;
use aifina_pack_ru_bank::acquiring::AcquiringJournal;
use aifina_ports::QueryPage;
use aifina_tax::{
    adapters::dispatch::verify_org,
    ports::{Param, TaxStorePort},
};
use aifina_treasury::acquiring::posting_service::Posting;
pub use close::{close_period, load_schedules};
use revision::{Estimate, Stored, find, insert};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

type Result<T> = std::result::Result<T, ProblemDetails>;
type Row = BTreeMap<String, String>;
/// Capability for mutations on the statutory asset register.
pub fn command_ability(key: &str) -> Option<&'static str> {
    matches!(
        key,
        "assets.commission"
            | "assets.revise"
            | "assets.impair"
            | "assets.dispose"
            | "assets.depreciate"
    )
    .then_some("assets.lifecycle.post")
    .or_else(|| lease::command_ability(key))
}
/// Enforce whole-register access before accepting a new command or replaying its receipt.
pub fn check_register_scope(ctx: &TenantCtx, key: &str) -> Result<()> {
    if command_ability(key).is_some()
        || aifina_pack_ru_bank::storage::command_ability(key).is_some()
    {
        aifina_pack_ru_bank::storage::full_scope(ctx)?;
    }
    Ok(())
}
/// Capability for projections of asset balances and immutable charges.
pub fn query_ability(key: &str) -> Option<&'static str> {
    matches!(key, "assets.list" | "assets.card" | "leases.list").then_some("assets.card.read")
}
fn field<'a>(r: &'a Row, k: &str) -> Result<&'a str> {
    r.get(k).map(String::as_str).ok_or_else(|| invalid(k))
}
fn id(prefix: &str) -> Result<PrefixedUlid> {
    PrefixedUlid::generate(prefix).map_err(invalid)
}
fn conflict(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.assets.overlap_violation", detail).with_status(409)
}
fn locked() -> ProblemDetails {
    ProblemDetails::from_code("aifina.ledger.period_closed", "asset period already closed")
        .with_status(409)
}
fn domain(e: AssetError) -> ProblemDetails {
    match e {
        AssetError::Overlap(_) => conflict("OverlapViolation"),
        AssetError::PeriodLocked => locked(),
        _ => invalid(format!("{e:?}")),
    }
}
async fn closed_period(db: &mut impl TaxStorePort, org: &str, date: BusinessDate) -> Result<bool> {
    let locks = db.rows("SELECT period_id FROM fin_period_lock WHERE org_id=$1 AND book_code='RSBU' AND lock_status<>'OPEN' AND period_id>=substr($2,1,7) LIMIT 1",
        vec![org.into(), date.to_string().into()]).await?;
    Ok(!locks.is_empty())
}

async fn scope(db: &mut impl TaxStorePort, ctx: &TenantCtx) -> Result<()> {
    aifina_pack_ru_bank::storage::full_scope(ctx)?;
    verify_org(db, ctx).await
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Target {
    asset_id: AssetId,
    effective_on: BusinessDate,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Commission {
    asset_id: AssetId,
    effective_on: BusinessDate,
    asset_class: String,
    source_line_ids: Vec<PrefixedUlid>,
    estimate: Estimate,
    low_value_limit: Money,
    nu_life_months: u32,
    nu_amort_bonus_bps: u16,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Change {
    expected_revision_id: PrefixedUlid,
    estimate: Option<Estimate>,
    recoverable: Option<Money>,
}
async fn receipt(
    db: &mut impl AcquiringJournal,
    ctx: &TenantCtx,
    t: &Target,
    revision: &PrefixedUlid,
    effects: &[JournalEffect],
    now: i64,
) -> Result<String> {
    let legs: Vec<_> = effects
        .iter()
        .map(|e| Posting {
            debit: e.debit,
            credit: e.credit,
            amount: e.amount,
        })
        .collect();
    let entry = if legs.is_empty() {
        None
    } else {
        Some(
            db.post(
                ctx,
                t.effective_on,
                &Default::default(),
                &legs,
                revision.as_str(),
                now,
            )
            .await?,
        )
    };
    let asset = &t.asset_id;

    canonicalize_jcs_value(
        &json!({"aggregateId":asset,"revisionId":revision,"effects":effects,"entryId":entry}),
    )
    .map_err(invalid)
}

async fn commission(
    db: &mut (impl TaxStorePort + AcquiringJournal),
    ctx: &TenantCtx,
    t: &Target,
    input: Commission,
    now: i64,
) -> Result<String> {
    let key = AssetKey {
        org_id: ctx.org_id.clone(),
        asset_id: input.asset_id,
    };
    let class = revision::class(&input.asset_class)?;
    let policy = CommissionPolicy {
        low_value_limit: input.low_value_limit,
        nu_amort_bonus_bps: input.nu_amort_bonus_bps,
    };
    let mut costs = Vec::with_capacity(input.source_line_ids.len());
    let date = input.effective_on.to_string();
    let wanted = input.source_line_ids.iter().enumerate().map(|(i, line)| {
        Ok([
            ctx.org_id.as_str().into(),
            line.as_str().into(),
            date.as_str().into(),
            i64::try_from(i).map_err(invalid)?.into(),
        ])
    });
    for batch in value_batches(wanted) {
        let (values, args) = batch?;
        let expected = args.len() / 4;
        let sql = format!("WITH wanted(org,id,day,n) AS (VALUES {values}), source AS (
            SELECT w.*,l.id AS cost_id,l.document_id,l.amount_minor AS cost,0 AS priority
            FROM wanted w JOIN doc_line l ON l.org_id=w.org AND l.id=w.id
            UNION ALL
            SELECT w.*,COALESCE(l.id,p.id),p.document_id,p.net_minor,1 FROM wanted w
            JOIN doc_primary_line p ON p.org_id=w.org AND p.id=w.id
            LEFT JOIN doc_line l ON l.org_id=p.org_id AND l.document_id=p.document_id AND l.line_no=p.line_no
        ), ranked AS (
            SELECT s.n,s.cost_id,s.cost,d.currency,ROW_NUMBER() OVER (PARTITION BY s.n ORDER BY s.priority) AS rank
            FROM source s JOIN doc_header d ON d.org_id=s.org AND d.id=s.document_id
            JOIN core_organization o ON o.id=d.org_id AND o.functional_currency=d.currency
            WHERE d.status='POSTED' AND d.economic_date<=s.day
        ) SELECT cost_id AS id,CAST(cost AS TEXT) AS cost,currency FROM ranked WHERE rank=1 ORDER BY n");
        let rows = db.rows(&sql, args).await?;
        if rows.len() != expected {
            return Err(invalid("posted capital cost line unavailable"));
        }
        for r in rows {
            costs.push(CipCostItem {
                key: key.clone(),
                id: PrefixedUlid::parse(field(&r, "id")?).map_err(invalid)?,
                cost: revision::money(&r, "cost")?,
            });
        }
    }
    let result = commission_asset(&key, class, &costs, policy).map_err(domain)?;
    let revision = AssetRevision {
        key,
        class,
        valid: ValidInterval {
            valid_from: input.effective_on,
            valid_to: None,
        },
        opening: result.book_basis,
        estimate: input.estimate.book()?,
        tax: TaxSchedule {
            start: input.effective_on,
            basis: result.nu_basis,
            months: input.nu_life_months,
        },
    };
    revision.validate().map_err(domain)?;
    let asset = &revision.key.asset_id;
    db.execute(
        "INSERT INTO fa_asset (org_id,id,asset_class,currency_code) VALUES($1,$2,$3,$4)",
        vec![
            ctx.org_id.as_str().into(),
            asset.as_str().into(),
            input.asset_class.into(),
            revision.opening.currency.as_str().into(),
        ],
    )
    .await?;
    let items = costs.iter().map(|item| {
        let effect = item
            .capitalize(class, CapitalCostSource::Supplier)
            .map_err(domain)?;
        Ok([
            ctx.org_id.as_str().into(),
            item.id.as_str().into(),
            asset.as_str().into(),
            date.as_str().into(),
            effect.debit.into(),
            item.cost.minor.into(),
            Param::Bool(result.no_partial_split),
        ])
    });
    for batch in value_batches(items) {
        let (values, args) = batch?;
        db.execute(&format!("INSERT INTO cip_cost_item_08 (org_id,id,asset_id,cost_date,account_code,cost_minor,no_partial_split) VALUES {values}"),args).await?;
    }
    let version = id("rev")?;
    insert(db, &revision, &version, policy.nu_amort_bonus_bps, now).await?;
    receipt(db, ctx, t, &version, &result.effects, now).await
}

/// Apply a lifecycle command within the command bus writer and receipt transaction.
pub async fn command(
    db: &mut (impl TaxStorePort + AcquiringJournal),
    ctx: &TenantCtx,
    key: &str,
    raw: &str,
    now: i64,
) -> Result<String> {
    scope(db, ctx).await?;
    if lease::command_ability(key).is_some() {
        return lease::command(db, ctx, key, raw, now).await;
    }
    let t: Target = serde_json::from_str(raw).map_err(invalid)?;
    let org = &ctx.org_id;
    db.lock(org.as_str(), "assets.register").await?;
    let closed = closed_period(db, org.as_str(), t.effective_on).await?;
    let posted=db.rows("SELECT period_end FROM fa_depreciation_entry WHERE org_id=$1 AND asset_id=$2 AND period_end>=$3 LIMIT 1",vec![org.as_str().into(),t.asset_id.as_str().into(),t.effective_on.to_string().into()]).await?;
    if closed || !posted.is_empty() {
        return Err(locked());
    }
    if key == "assets.commission" {
        return commission(
            db,
            ctx,
            &t,
            serde_json::from_str(raw).map_err(invalid)?,
            now,
        )
        .await;
    }
    let as_of = (key == "assets.depreciate").then_some(t.effective_on);
    let old = find(db, org, &t.asset_id, as_of, None).await?;
    if key == "assets.depreciate" {
        let entry = close::charge(db, &old, t.effective_on, now).await?;
        return canonicalize_jcs_value(
            &json!({"aggregateId":t.asset_id,"revisionId":old.id,"bu":entry.bu,"nu":entry.nu}),
        )
        .map_err(invalid);
    }
    if old.revision.valid.valid_to.is_some() {
        return Err(conflict("asset already disposed"));
    }
    let changes: Change = serde_json::from_str(raw).map_err(invalid)?;
    if changes.expected_revision_id != old.id {
        return Err(conflict("expected asset revision was superseded"));
    }
    let boundary = EffectiveChange {
        effective_on: t.effective_on,
        locked_through: None,
        prior_units: 0,
    };
    let history_id = id("rev")?;
    let (history, next, effects, event) = match key {
        "assets.dispose" => {
            let (history, fact) = dispose_asset(&old.revision, boundary).map_err(domain)?;
            (
                history,
                None,
                vec![],
                Some(fact.outbox(id("evt")?, now).map_err(invalid)?),
            )
        }
        "assets.revise" | "assets.impair" => {
            let valuation = if key == "assets.impair" {
                Valuation::Impair {
                    recoverable: changes
                        .recoverable
                        .ok_or_else(|| invalid("recoverable amount required"))?,
                }
            } else {
                Valuation::Unchanged
            };
            let estimate = changes
                .estimate
                .ok_or_else(|| invalid("estimate required"))?
                .book()?;
            let split = supersede(
                &old.revision,
                ReviseAsset {
                    change: boundary,
                    estimate,
                    valuation,
                },
            )
            .map_err(domain)?;
            (split.history, Some(split.successor), split.effects, None)
        }
        _ => return Err(invalid("unknown asset operation")),
    };
    let replacement = if next.is_some() {
        id("rev")?
    } else {
        history_id.clone()
    };
    let updated = db
        .execute(
            "UPDATE fa_asset_revision SET superseded_by_id=$1,superseded_at=$2
         WHERE org_id=$3 AND asset_id=$4 AND id=$5 AND superseded_by_id IS NULL",
            vec![
                replacement.as_str().into(),
                now.into(),
                org.as_str().into(),
                t.asset_id.as_str().into(),
                old.id.as_str().into(),
            ],
        )
        .await?;
    if updated != 1 {
        return Err(conflict("predecessor changed"));
    }
    insert(db, &history, &history_id, old.bonus, now).await?;
    if let Some(next) = next {
        insert(db, &next, &replacement, old.bonus, now).await?;
    }
    if let Some(event) = event {
        db.execute(
            "UPDATE fa_asset SET disposed_on=$3 WHERE org_id=$1 AND id=$2 AND disposed_on IS NULL",
            vec![
                org.as_str().into(),
                t.asset_id.as_str().into(),
                t.effective_on.to_string().into(),
            ],
        )
        .await?;
        db.execute(
            crate::archive::INSERT_OUTBOX,
            vec![
                event.event_id.as_str().into(),
                org.as_str().into(),
                event.topic.into(),
                event.payload_jcs.into(),
                "PENDING".into(),
                now.into(),
                now.into(),
            ],
        )
        .await?;
    }
    receipt(db, ctx, &t, &replacement, &effects, now).await
}
/// Read the collection or a business/system-time card and its immutable monthly charges.
pub async fn query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    key: &str,
    filters: &str,
) -> Result<QueryPage> {
    scope(db, ctx).await?;
    let org = &ctx.org_id;
    if key == "leases.list" {
        return lease::query(db, ctx, filters).await;
    }
    let data = if key == "assets.list" {
        json!(db.rows("SELECT id,asset_class,currency_code,disposed_on FROM fa_asset WHERE org_id=$1 ORDER BY id",vec![org.as_str().into()]).await?)
    } else {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Slice {
            asset_id: AssetId,
            as_of: Option<BusinessDate>,
            known_at: Option<i64>,
        }
        let Slice {
            asset_id: asset,
            as_of: date,
            known_at: known,
        } = serde_json::from_str(filters).map_err(invalid)?;
        let r = find(db, org, &asset, date, known).await?;
        let entries=db.rows("SELECT revision_id,period_end,CAST(bu_minor AS TEXT) AS bu,CAST(nu_minor AS TEXT) AS nu
            FROM fa_depreciation_entry WHERE org_id=$1 AND asset_id=$2 AND (recorded_at<=$3 OR (recorded_at IS NULL AND $3=9223372036854775807))
            AND ($4='' OR period_end<=$4) ORDER BY period_end",
            vec![org.as_str().into(),asset.as_str().into(),known.unwrap_or(i64::MAX).into(),date.map(|d|d.to_string()).unwrap_or_default().into()]).await?;
        let mut charges = vec![];
        for e in entries {
            let amount = |k| -> Result<Value> {
                Ok(json!({"minor":field(&e,k)?,"currency":r.revision.opening.currency}))
            };
            charges.push(json!({"periodEnd":field(&e,"period_end")?,"revisionId":field(&e,"revision_id")?,"bu":amount("bu")?,"nu":amount("nu")?}));
        }
        json!({"assetId":asset,"revisionId":r.id,"opening":r.revision.opening,"salvage":r.revision.estimate.salvage,"lifeMonths":r.revision.estimate.months,"validFrom":r.revision.valid.valid_from,"validTo":r.revision.valid.valid_to,"charges":charges})
    };
    Ok(QueryPage {
        data,
        next_cursor: None,
    })
}
