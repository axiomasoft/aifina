//! Lease command and projection handlers on the admitted tenant transaction.
mod persistence;
use super::{
    AcquiringJournal, Result, TaxStorePort, TenantCtx, conflict, domain, field, invalid, locked,
};
use aifina_assets::{
    commands::EffectiveChange,
    lease::{
        LeaseKey, LeaseRepository, LeaseTerms,
        commands::{AccrueLease, ModifyLease, RecognizeLease},
        lifecycle_service::{Lease, recognize},
    },
    model::AssetKey,
};
use aifina_core::{AssetId, BusinessDate, PrefixedUlid, ProblemDetails, canonicalize_jcs_string};
use aifina_ports::QueryPage;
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
}

fn missing() -> ProblemDetails {
    ProblemDetails::from_code("aifina.resource.not_found", "lease contract unavailable")
        .with_status(404)
}

fn summary(lease: &Lease) -> Value {
    json!({"aggregateId":lease.key().contract_id, "assetId":lease.key().asset.asset_id,
        "revision":lease.revision(), "version":lease.version(), "postedPeriods":lease.posted_periods(),
        "terminated":lease.is_terminated(), "rou":lease.balances().rou, "liability":lease.balances().liability})
}

pub(super) async fn command(
    db: &mut (impl TaxStorePort + AcquiringJournal),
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
    db.lock(org, target.contract_id.as_str()).await?;
    if !db.rows("SELECT period_id FROM fin_period_lock WHERE org_id=$1 AND book_code='RSBU' AND lock_status<>'OPEN' AND period_id>=substr($2,1,7) LIMIT 1",
        vec![org.into(), target.effective_on.to_string().into()]).await?.is_empty() {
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
            .rows(
                "SELECT asset_id FROM fa_lease_contract WHERE org_id=$1 AND id=$2",
                vec![org.into(), input.contract_id.as_str().into()],
            )
            .await?
            .pop()
            .ok_or_else(missing)?;
        let stored = AssetId::parse(field(&row, "asset_id")?).map_err(invalid)?;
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
    let mut repo = Repository::open(db, ctx, &key).await?;
    let old = repo.load(&key).map_err(domain)?;
    let version = old.as_ref().map(Lease::version);
    if input.expected_version.is_some() && input.expected_version != version {
        return Err(conflict("lease version changed"));
    }
    let next = match (operation, old) {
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
        ("leases.modify", Some(lease)) => lease.modify(ModifyLease {
            change,
            remaining: terms()?,
        }),
        ("leases.terminate", Some(lease)) => lease.terminate(change),
        _ => return Err(invalid("unknown lease operation")),
    }
    .map_err(domain)?;
    repo.save(version, &next).map_err(domain)?;
    repo.flush(input.effective_on, now).await?;
    canonicalize_jcs_string(&summary(&next.lease)).map_err(invalid)
}

pub(super) async fn query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &str,
) -> Result<QueryPage> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Filter {
        contract_id: Option<PrefixedUlid>,
    }
    let filter: Filter = serde_json::from_str(filters).map_err(invalid)?;
    let rows = db
        .rows(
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
    let mut data = Vec::new();
    for row in rows {
        let lease: Lease = serde_json::from_str(field(&row, "state_jcs")?).map_err(invalid)?;
        let mut item = summary(&lease);
        if filter.contract_id.is_some() {
            item["schedule"] = json!(lease.periods());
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
