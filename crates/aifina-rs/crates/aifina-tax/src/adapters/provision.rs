//! Local pack-based onboarding with a mandatory eligibility decision.
use super::storage::{amount, field, insert, missing, one};
use crate::{
    domain::{
        cel::{Aggregates, Predicate},
        pack::{Coverage, Manifest, PackData},
    },
    ports::{Param, TaxStorePort},
};
use aifina_core::{ProblemDetails, TaxId, TenantCtx};
use std::{collections::BTreeMap, sync::Arc};

pub use crate::ports::contracts::ProvisionRequest;
/// Provision an organization under the active signed pack in the current transaction.
pub async fn provision(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    input: &ProvisionRequest,
    now: i64,
) -> Result<TaxId, ProblemDetails> {
    let org = ctx.org_id.as_str();
    if input.end < input.start || input.period.is_empty() {
        return Err(missing("invalid filing period"));
    }
    db.lock(org, "tax.install").await?;
    let pack=one(db,"SELECT id,jurisdiction_id,content_sha256,pack_data_jcs,manifest_jcs FROM tax_pack_install WHERE tenant_id=$1 AND org_id=$2 AND pack_code=$3 AND status='ACTIVE'",vec![ctx.tenant_id.as_str().into(),org.into(),input.pack_code.as_str().into()]).await?;
    let data: PackData = serde_json::from_str(field(&pack, "pack_data_jcs")?).map_err(missing)?;
    let manifest: Manifest =
        serde_json::from_str(field(&pack, "manifest_jcs")?).map_err(missing)?;
    let registration = one(
        db,
        "SELECT country_jurisdiction_id,CAST(settings AS TEXT) AS settings FROM core_organization WHERE id=$1",
        vec![org.into()],
    )
    .await?;
    let jurisdiction = field(&registration, "country_jurisdiction_id")?;
    let settings: serde_json::Value =
        serde_json::from_str(field(&registration, "settings")?).map_err(missing)?;
    let territory = manifest
        .target_region_code
        .as_deref()
        .unwrap_or(jurisdiction);
    if manifest.target_region_code.is_some()
        && settings["taxRegionCode"].as_str() != Some(territory)
    {
        return Err(missing("overlay outside registered territory"));
    }
    if jurisdiction != manifest.jurisdiction {
        return Err(missing("organization outside pack jurisdiction"));
    }
    let deny = |c, m| ProblemDetails::from_code(c, m).with_status(422);
    let coverage = match data.coverage.get(territory) {
        Some(Coverage::VerifiedRateActive) => "VerifiedRateActive",
        Some(Coverage::ConditionalExemption) => "ConditionalExemption",
        Some(Coverage::VerifiedNotIntroduced) => {
            return Err(deny(
                "aifina.tax.territory_not_introduced",
                "tax not introduced",
            ));
        }
        None | Some(Coverage::UnverifiedNoPackCoverage) => {
            return Err(deny(
                "aifina.tax.territory_unverified_no_pack_coverage",
                "no coverage",
            ));
        }
    };
    let p = data
        .presets
        .iter()
        .find(|p| p.code == input.preset)
        .ok_or_else(|| missing("unknown preset"))?;
    let facts=one(db,"SELECT CAST(COALESCE(SUM(total_minor),0) AS TEXT) AS gross FROM doc_header WHERE org_id=$1 AND status='POSTED' AND currency=$2 AND economic_date>=$3 AND economic_date<=$4",vec![org.into(),p.currency.as_str().into(),input.start.to_string().into(),input.end.to_string().into()]).await?;
    let facts = BTreeMap::from([
        (
            "turnover_minor".into(),
            cel::Value::Int(amount(&facts, "gross")?),
        ),
        ("jurisdiction".into(), jurisdiction.to_owned().into()),
        ("coverage_state".into(), coverage.to_owned().into()),
    ]);
    if !Predicate::compile(&p.eligibility)
        .map_err(crate::domain::cel::RuleError::problem)?
        .evaluate(
            &facts,
            Arc::new(Aggregates::default()),
            p.exponent,
            &super::live_deadline(),
        )
        .map_err(crate::domain::cel::RuleError::problem)?
    {
        return Err(missing("filing unit is ineligible"));
    }
    let id = TaxId::generate();
    let regime = TaxId::generate();
    let jur = field(&pack, "jurisdiction_id")?;
    let install = field(&pack, "id")?;
    insert(
        db,
        "tax_regime",
        vec![
            ("id", regime.as_str().into()),
            ("org_id", org.into()),
            ("created_at", now.into()),
            ("code", p.code.as_str().into()),
            ("name_i18n", Param::Json("{}".into())),
            ("payer_kinds", Param::Json("[]".into())),
            ("compatible_with", Param::Json("[]".into())),
            ("pack_install_id", install.into()),
            ("jurisdiction_id", jur.into()),
            ("name", p.name.as_str().into()),
            ("tax_family", p.tax_family.as_str().into()),
            ("accounting_basis", p.accounting_basis.as_str().into()),
            ("deduction_mode", p.deduction_mode.as_str().into()),
            ("filing_cadence", p.filing_cadence.as_str().into()),
            ("valid_from", input.start.to_string().into()),
            ("recorded_at_ms", now.into()),
            ("config_json", Param::Json("{}".into())),
        ],
    )
    .await?;
    insert(
        db,
        "tax_filing_unit",
        vec![
            ("id", id.as_str().into()),
            ("tenant_id", ctx.tenant_id.as_str().into()),
            ("org_id", org.into()),
            ("jurisdiction_id", jur.into()),
            ("regime_id", regime.as_str().into()),
            ("reporting_currency", p.currency.as_str().into()),
            ("reporting_exponent", i64::from(p.exponent).into()),
            ("coa_profile_ref", p.coa_profile.as_str().into()),
            ("effective_from", input.start.to_string().into()),
            ("recorded_at_ms", now.into()),
        ],
    )
    .await?;
    let rule=one(db,"SELECT id FROM tax_rule WHERE org_id=$1 AND pack_install_id=$2 AND rule_code=$3 AND valid_from<=$4 AND (valid_to IS NULL OR valid_to>$4) AND superseded_at IS NULL",vec![org.into(),install.into(),p.threshold_rule.as_str().into(),input.start.to_string().into()]).await?;
    insert(
        db,
        "tax_threshold_state",
        vec![
            ("id", TaxId::generate().to_string().into()),
            ("org_id", org.into()),
            ("filing_unit_id", id.as_str().into()),
            ("jurisdiction_id", jur.into()),
            ("rule_id", field(&rule, "id")?.into()),
            ("window_key", input.period.as_str().into()),
            ("gross_amount_minor", 0.into()),
            ("tx_count", 0.into()),
            ("threshold_minor", p.threshold.minor.into()),
            ("status", "BELOW".into()),
            ("updated_at_ms", now.into()),
        ],
    )
    .await?;
    insert(
        db,
        "tax_period_lock",
        vec![
            ("id", TaxId::generate().to_string().into()),
            ("org_id", org.into()),
            ("filing_unit_id", id.as_str().into()),
            ("reporting_period", input.period.as_str().into()),
            ("period_start", input.start.to_string().into()),
            ("period_end", input.end.to_string().into()),
            ("lock_status", "OPEN".into()),
            ("pack_sha256", field(&pack, "content_sha256")?.into()),
            (
                "rule_snapshot_hash",
                crate::domain::quote::rule_hash(data.rules.iter().filter(|r| {
                    r.valid_from <= input.start && r.valid_to.is_none_or(|d| d > input.start)
                }))?
                .into(),
            ),
        ],
    )
    .await?;
    Ok(id)
}
