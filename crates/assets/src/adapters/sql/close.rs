//! Month close consumes the same revision and expense calculation as standalone posting.
use super::helpers::{Result, domain, id, invalid, value_batches};
use super::revision;
use crate::{
    depreciation_engine::{Production, depreciate},
    model::AssetDepreciationEntry,
};
use aifina_core::{BusinessDate, OrgId, PrefixedUlid, WireMoney};
use aifina_ledger::{
    domain::{
        month_close::{
            inputs::{AssetScheduleInput, BalanceNature, DeferredTaxObjectInput, Pbu18Origin},
            stages_tax::combine_rates,
        },
        periods::statutory_policy::PinnedMonthClosePolicy,
    },
    ports::month_close::LoadedCloseBundle,
};
use aifina_ports::{DualDbSqlTx, SqlParam};

pub(super) async fn charge(
    db: &mut impl DualDbSqlTx,
    r: &revision::Stored,
    end: BusinessDate,
    now: i64,
) -> Result<AssetDepreciationEntry> {
    let e = depreciate(&r.revision, end, Production::default()).map_err(domain)?;
    insert_charges(db, std::iter::once(charge_row(&r.id, &e, now))).await?;
    Ok(e)
}

fn charge_row(
    revision: &PrefixedUlid,
    e: &AssetDepreciationEntry,
    now: i64,
) -> Result<[SqlParam; 10]> {
    Ok([
        e.key.org_id.as_str().into(),
        e.key.asset_id.as_str().into(),
        id("dep")?.to_string().into(),
        revision.as_str().into(),
        e.period_end.to_string().into(),
        e.bu.minor.into(),
        e.nu.minor.into(),
        e.closing_nbv.minor.into(),
        e.closing_nu.minor.into(),
        now.into(),
    ])
}

async fn insert_charges(
    db: &mut impl DualDbSqlTx,
    rows: impl Iterator<Item = Result<[SqlParam; 10]>>,
) -> Result<()> {
    for batch in value_batches(rows) {
        let (values, args) = batch?;
        let sql = format!(
            "INSERT INTO fa_depreciation_entry(org_id,asset_id,id,revision_id,period_end,bu_minor,nu_minor,
            closing_nbv_minor,closing_nu_minor,recorded_at) VALUES {values} ON CONFLICT(org_id,asset_id,period_end) DO NOTHING"
        );
        db.execute(&sql, args).await?;
    }
    Ok(())
}

/// Freeze asset charges in the statutory close transaction, before the GL stages run.
pub async fn close_period(
    db: &mut impl DualDbSqlTx,
    org: &OrgId,
    end: BusinessDate,
    now: i64,
) -> Result<()> {
    db.lock_entity(org.as_str(), "assets.register").await?;
    let revisions = revision::effective(db, org, end, false).await?;
    insert_charges(
        db,
        revisions.iter().map(|(r, _)| {
            let entry = depreciate(&r.revision, end, Production::default()).map_err(domain)?;
            charge_row(&r.id, &entry, now)
        }),
    )
    .await
}

/// Populate stage 1A and stage 9 from the effective schedules during preview and execution.
pub async fn load_schedules(
    db: &mut impl DualDbSqlTx,
    org: &OrgId,
    end: BusinessDate,
    bundle: &mut LoadedCloseBundle,
    policy: &PinnedMonthClosePolicy,
) -> Result<()> {
    let data = &mut bundle.stage_data;
    for (r, opening) in revision::effective(db, org, end, !policy.special_tax_regime).await? {
        let e = depreciate(&r.revision, end, Production::default()).map_err(domain)?;
        if e.bu.currency != bundle.functional_currency {
            return Err(invalid("asset currency differs from ledger"));
        }
        let input = e.close_input();
        data.assets.retain(|a| a.object_id != input.object_id);
        data.assets.push(AssetScheduleInput {
            object_id: input.object_id.clone(),
            kind: input.kind,
            bu_minor: e.bu.into(),
            nu_minor: e.nu.into(),
            schedule_present: true,
        });
        if !policy.special_tax_regime {
            data.deferred_tax_objects
                .retain(|o| o.object_ulid != input.object_id);
            data.deferred_tax_objects.push(DeferredTaxObjectInput {
                object_ulid: input.object_id,
                pbu18_category: "DEPRECIATION".into(),
                pbu18_origin: Pbu18Origin::Pnl99,
                object_kind: "FA_ASSET".into(),
                balance_nature: BalanceNature::Asset,
                carrying_bu_minor: e.closing_nbv.into(),
                carrying_nu_minor: e.closing_nu.into(),
                opening_td_minor: WireMoney::new(opening, e.bu.currency),
                rate: combine_rates(policy.profit_tax_fb_rate, policy.profit_tax_rb_rate)?,
                prior_rate: None,
                source_document_id: None,
            });
        }
    }
    Ok(())
}
