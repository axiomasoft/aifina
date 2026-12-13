//! Lease command and projection handlers on the admitted tenant transaction.
mod persistence;
use super::closed_period;
use super::helpers::{Result, conflict, domain, invalid, locked, text};
use crate::{
    commands::EffectiveChange,
    lease::{
        LeaseKey, LeaseRepository, LeaseTerms,
        commands::{AccrueLease, ModifyLease, RecognizeLease},
        lifecycle_service::{Lease, recognize},
    },
    model::AssetKey,
};
use aifina_core::{
    AssetId, BusinessDate, PrefixedUlid, ProblemDetails, RationalRate, TenantCtx,
    canonicalize_jcs_value,
};
use aifina_ports::{DualDbSqlTx, QueryPage, SqlRow};
use aifina_treasury::adapters::sql::acquiring_journal::AcquiringJournal;
use persistence::Repository;
use serde::Deserialize;
use serde_json::{Value, json};

/// Registered command keys use the same permission as the asset register.
pub fn command_ability(key: &str) -> Option<&'static str> {
    matches!(
        key,
        "leases.recognize" | "leases.accrue" | "leases.modify" | "leases.terminate"
    )
    .then_some("assets.lifecycle.post")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Target {
    contract_id: PrefixedUlid,
    effective_on: BusinessDate,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Input {
    contract_id: PrefixedUlid,
    effective_on: BusinessDate,
    asset_id: Option<AssetId>,
    terms: Option<LeaseTerms>,
    expected_version: Option<u64>,
    surrendered_share: Option<RationalRate>,
}

fn missing() -> ProblemDetails {
    ProblemDetails::from_code("aifina.resource.not_found", "lease contract unavailable")
        .with_status(404)
}

fn snapshot(row: &SqlRow) -> Result<Lease> {
    serde_json::from_str(text(row, "state_jcs")?).map_err(invalid)
}

fn summary(lease: &Lease) -> Value {
    json!({"aggregateId":lease.key().contract_id, "assetId":lease.key().asset.asset_id,
        "revision":lease.revision(), "version":lease.version(), "postedPeriods":lease.posted_periods(),
        "terminated":lease.is_terminated(), "rou":lease.balances().rou, "liability":lease.balances().liability})
}

pub(super) async fn command(
    db: &mut (impl DualDbSqlTx + AcquiringJournal),
    ctx: &TenantCtx,
    operation: &str,
    raw: &str,
    now: i64,
) -> Result<String> {
    let target: Target = serde_json::from_str(raw).map_err(invalid)?;
    if target.contract_id.prefix() != "lse" {
        return Err(invalid("expected lse_ contractId"));
    }
    let org = ctx.org_id.as_str();
    db.lock_entity(org, target.contract_id.as_str()).await?;
    if closed_period(db, org, target.effective_on).await? {
        return Err(locked());
    }
    let input: Input = serde_json::from_str(raw).map_err(invalid)?;
    let terms = || input.terms.ok_or_else(|| invalid("lease terms required"));
    let asset_id = if operation == "leases.recognize" {
        input
            .asset_id
            .ok_or_else(|| invalid("assetId required for recognition"))?
    } else {
        let row = db
            .query_rows(
                "SELECT asset_id FROM fa_lease_contract WHERE org_id=$1 AND id=$2",
                vec![org.into(), input.contract_id.as_str().into()],
            )
            .await?
            .pop()
            .ok_or_else(missing)?;
        let stored = AssetId::parse(text(&row, "asset_id")?).map_err(invalid)?;
        if input.asset_id.as_ref().is_some_and(|id| id != &stored) {
            return Err(invalid("conflicting asset identity"));
        }
        stored
    };
    let key = LeaseKey {
        asset: AssetKey {
            org_id: ctx.org_id.clone(),
            asset_id,
        },
        contract_id: input.contract_id,
    };
    let change = EffectiveChange {
        effective_on: input.effective_on,
        locked_through: None,
        prior_units: 0,
    };
    if operation != "leases.modify" && input.surrendered_share.is_some() {
        return Err(invalid("surrender requires a modification"));
    }
    let split =
        if operation == "leases.recognize" {
            let settings = db.query_rows(
            "SELECT value FROM org_setting WHERE org_id=$1 AND key='ledger.lease_subaccounts'",
            vec![org.into()],
        ).await?;
            settings
                .first()
                .map(|row| text(row, "value")?.parse::<bool>().map_err(invalid))
                .transpose()?
                .unwrap_or(false)
        } else {
            false
        };
    let mut repo = Repository::open(db, ctx, &key).await?;
    let old = repo.load(&key).map_err(domain)?;
    let version = old.as_ref().map(Lease::version);
    if input.expected_version.is_some() && input.expected_version != version {
        return Err(conflict("lease version changed"));
    }
    let mut next = match (operation, old.as_ref()) {
        ("leases.recognize", None) => {
            let terms = terms()?;
            if terms.start != input.effective_on {
                return Err(invalid("lease start differs from effectiveOn"));
            }
            recognize(RecognizeLease {
                key,
                terms,
                locked_through: None,
            })
        }
        ("leases.recognize", Some(_)) => return Err(conflict("lease already recognized")),
        (_, None) => return Err(missing()),
        ("leases.accrue", Some(lease)) => lease.accrue(AccrueLease {
            period_end: input.effective_on,
            locked_through: None,
        }),
        ("leases.modify", Some(lease)) => lease.remeasure(
            ModifyLease {
                change,
                remaining: terms()?,
            },
            input.surrendered_share,
        ),
        ("leases.terminate", Some(lease)) => lease.terminate(change),
        _ => return Err(invalid("unknown lease operation")),
    }
    .map_err(domain)?;
    next.allocate_liability(old.as_ref(), split)
        .map_err(domain)?;
    repo.save(version, &next).map_err(domain)?;
    repo.flush(input.effective_on, now).await?;
    canonicalize_jcs_value(&summary(&next.lease)).map_err(invalid)
}

pub(super) async fn query(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    filters: &str,
) -> Result<QueryPage> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Filter {
        contract_id: Option<PrefixedUlid>,
        deferred_tax_rate: Option<RationalRate>,
    }
    let filter: Filter = serde_json::from_str(filters).map_err(invalid)?;
    if let Some(rate) = filter.deferred_tax_rate
        && (filter.contract_id.is_none() || !(0..=rate.den()).contains(&rate.num()))
    {
        return Err(invalid(
            "deferred tax requires one contract and a rate between zero and one",
        ));
    }
    let rows = db
        .query_rows(
            "SELECT state_jcs FROM fa_lease_state WHERE org_id=$1 AND ($2='' OR id=$2) ORDER BY id",
            vec![
                ctx.org_id.as_str().into(),
                filter
                    .contract_id
                    .as_ref()
                    .map_or("", PrefixedUlid::as_str)
                    .into(),
            ],
        )
        .await?;
    let mut data = Vec::with_capacity(rows.len());
    for row in rows {
        let lease = snapshot(&row)?;
        let mut item = summary(&lease);
        if filter.contract_id.is_some() {
            item["schedule"] = json!(lease.periods());
            if let Some(rate) = filter.deferred_tax_rate {
                item["deferredTax"] = json!(lease.deferred_balances(rate).map_err(domain)?);
            }
        }
        data.push(item);
    }
    Ok(QueryPage {
        data: if filter.contract_id.is_some() {
            data.pop().ok_or_else(missing)?
        } else {
            json!(data)
        },
        next_cursor: None,
    })
}
