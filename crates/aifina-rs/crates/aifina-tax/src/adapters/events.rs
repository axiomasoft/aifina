//! Atomic posting and correction of immutable evidence.
use super::{
    records::{TaxContext, resolve},
    storage::{field, insert, missing, one},
};
use crate::ports::{Param, TaxStorePort};
use aifina_core::{ProblemDetails, TaxId, TenantCtx, canonicalize_jcs_string};

pub use crate::ports::contracts::EventReceipt;
async fn update_threshold(
    db: &mut impl TaxStorePort,
    org: &str,
    unit: &str,
    period: &str,
    delta: i64,
    count: i64,
    now: i64,
) -> Result<(), ProblemDetails> {
    db.execute("UPDATE tax_threshold_state SET gross_amount_minor=gross_amount_minor+$4,tx_count=tx_count+$5,updated_at_ms=$6,status=CASE WHEN status='REGISTERED' THEN status WHEN gross_amount_minor+$4>=threshold_minor OR tx_count+$5>=threshold_tx_count THEN 'BREACHED' WHEN (gross_amount_minor+$4)*10>=threshold_minor*9 THEN 'WARNING' ELSE 'BELOW' END,breached_at_ms=CASE WHEN gross_amount_minor+$4>=threshold_minor OR tx_count+$5>=threshold_tx_count THEN COALESCE(breached_at_ms,$6) ELSE NULL END WHERE org_id=$1 AND filing_unit_id=$2 AND window_key=$3",vec![org.into(),unit.into(),period.into(),delta.into(),count.into(),now.into()]).await?;
    Ok(())
}
/// Persist event, tags, repartition and threshold counters inside the command's transaction.
pub async fn commit(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    input: &TaxContext,
    key: &str,
    requested_period: Option<&str>,
    now: i64,
) -> Result<EventReceipt, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let unit = input.filing_unit_id.as_str();
    db.lock(org, unit).await?;
    let res = resolve(db, ctx, input, now).await?;
    let date = res.date.to_string();
    let lock=one(db,"SELECT reporting_period,lock_status FROM tax_period_lock WHERE org_id=$1 AND filing_unit_id=$2 AND period_start<=$3 AND period_end>=$3",vec![org.into(),unit.into(),date.clone().into()]).await?;
    if field(&lock, "lock_status")? == "FILED_LOCKED" {
        return Err(locked());
    }
    let period = field(&lock, "reporting_period")?;
    if requested_period.is_some_and(|p| p != period) {
        return Err(missing("document outside requested reporting period"));
    }
    let event = TaxId::generate();
    let q = &res.quote;
    let basis = &q.basis;
    let snapshot =
        canonicalize_jcs_string(&(input, &res.document, &res.rules, &q)).map_err(missing)?;
    let jurisdiction = field(&res.unit, "jurisdiction_id")?;
    insert(
        db,
        "tax_event",
        vec![
            ("id", event.as_str().into()),
            ("org_id", org.into()),
            ("tenant_id", ctx.tenant_id.as_str().into()),
            ("filing_unit_id", unit.into()),
            ("idempotency_key", key.into()),
            ("source_doc_type", field(&res.document, "doc_type")?.into()),
            ("source_doc_id", input.source_doc_id.as_str().into()),
            ("event_status", "COMMITTED".into()),
            ("economic_date", date.clone().into()),
            ("tax_point_date", date.clone().into()),
            ("reporting_period", period.into()),
            ("recorded_at_ms", now.into()),
            ("pack_semver", field(&res.unit, "semver")?.into()),
            ("pack_sha256", field(&res.unit, "content_sha256")?.into()),
            ("rule_snapshot_hash", q.rule_snapshot_hash.as_str().into()),
            ("currency_code", basis.amount.currency.as_str().into()),
            ("currency_exponent", i64::from(basis.exponent).into()),
            ("fx_rate_num", res.rate.num.into()),
            ("fx_rate_den", res.rate.den.into()),
            ("supply_jurisdiction_id", jurisdiction.into()),
            (
                "taxability_reason",
                if q.legs.is_empty() {
                    "EXEMPT"
                } else {
                    "TAXABLE"
                }
                .into(),
            ),
            ("context_snapshot_jcs", snapshot.into()),
            ("reporting_basis_minor", basis.reporting_amount.minor.into()),
        ],
    )
    .await?;
    for leg in &q.legs {
        let entry = TaxId::generate();
        let account = one(
            db,
            "SELECT r.gl_account_code FROM tax_rule r WHERE r.org_id=$1 AND r.id=$2 AND EXISTS(SELECT 1 FROM fin_account_version a WHERE a.org_id=r.org_id AND a.code=r.gl_account_code AND a.valid_from<=$3 AND (a.valid_to IS NULL OR a.valid_to>$3) AND a.is_postable AND a.recorded_at<=$4 AND (a.superseded_at IS NULL OR a.superseded_at>$4))",
            vec![org.into(), leg.rule_id.as_str().into(),date.as_str().into(),now.into()],
        )
        .await?;
        insert(
            db,
            "tax_ledger_entry",
            vec![
                ("id", entry.as_str().into()),
                ("org_id", org.into()),
                ("event_id", event.as_str().into()),
                ("filing_unit_id", unit.into()),
                ("jurisdiction_id", jurisdiction.into()),
                ("rule_id", leg.rule_id.as_str().into()),
                ("entry_kind", "TAX_OUTPUT".into()),
                ("sign", 1.into()),
                ("base_amount_minor", leg.base.minor.into()),
                ("tax_amount_minor", leg.tax.minor.into()),
                ("reporting_base_minor", leg.reporting_base.minor.into()),
                ("reporting_tax_minor", leg.reporting_tax.minor.into()),
                ("currency_code", leg.tax.currency.as_str().into()),
                (
                    "reporting_currency",
                    leg.reporting_tax.currency.as_str().into(),
                ),
                (
                    "gl_account_code",
                    field(&account, "gl_account_code")?.into(),
                ),
                ("tax_point_date", date.clone().into()),
                ("reporting_period", period.into()),
                ("recorded_at_ms", now.into()),
                ("metadata_json", Param::Json("{}".into())),
            ],
        )
        .await?;
        insert(
            db,
            "tax_entry_tag",
            vec![
                ("org_id", org.into()),
                ("ledger_entry_id", entry.as_str().into()),
                ("tag_code", leg.tag.as_str().into()),
                ("tag_sign", 1.into()),
            ],
        )
        .await?;
    }
    update_threshold(db, org, unit, period, basis.reporting_amount.minor, 1, now).await?;
    Ok(EventReceipt {
        aggregate_id: event,
        amendment: false,
    })
}
fn locked() -> ProblemDetails {
    ProblemDetails::from_code("aifina.tax.period_locked", "period has been filed").with_status(409)
}

/// Mirror the exact stored legs. Corrections to a filed period produce an amendment proposal.
pub async fn reverse(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    original: &TaxId,
    key: &str,
    now: i64,
) -> Result<EventReceipt, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let args = vec![
        org.into(),
        original.as_str().into(),
        ctx.tenant_id.as_str().into(),
    ];
    let r=one(db,"SELECT filing_unit_id,reporting_period,pack_sha256,rule_snapshot_hash,CAST(reporting_basis_minor AS TEXT) AS basis FROM tax_event WHERE org_id=$1 AND id=$2 AND tenant_id=$3 AND event_status='COMMITTED'",args).await?;
    let unit = field(&r, "filing_unit_id")?;
    let period = field(&r, "reporting_period")?;
    db.lock(org, unit).await?;
    let lock=one(db,"SELECT id,lock_status FROM tax_period_lock WHERE org_id=$1 AND filing_unit_id=$2 AND reporting_period=$3",vec![org.into(),unit.into(),period.into()]).await?;
    let id = TaxId::generate();
    if field(&lock, "lock_status")? == "FILED_LOCKED" {
        insert(
            db,
            "tax_amendment_proposal",
            vec![
                ("id", id.as_str().into()),
                ("org_id", org.into()),
                ("event_id", original.as_str().into()),
                ("period_lock_id", field(&lock, "id")?.into()),
                ("pack_sha256", field(&r, "pack_sha256")?.into()),
                (
                    "rule_snapshot_hash",
                    field(&r, "rule_snapshot_hash")?.into(),
                ),
                (
                    "proposed_snapshot_hash",
                    aifina_core::jcs_sha256_hex(&(original, "reverse"))
                        .map_err(missing)?
                        .into(),
                ),
                ("recorded_at_ms", now.into()),
            ],
        )
        .await?;
        return Ok(EventReceipt {
            aggregate_id: id,
            amendment: true,
        });
    }
    db.execute("INSERT INTO tax_event(id,tenant_id,org_id,filing_unit_id,idempotency_key,source_doc_type,source_doc_id,event_status,reverses_event_id,economic_date,tax_point_date,reporting_period,recorded_at_ms,pack_semver,pack_sha256,rule_snapshot_hash,currency_code,currency_exponent,fx_rate_num,fx_rate_den,supply_jurisdiction_id,taxability_reason,context_snapshot_jcs,reporting_basis_minor) SELECT $3,tenant_id,org_id,filing_unit_id,$4,source_doc_type,source_doc_id,'REVERSED',id,economic_date,tax_point_date,reporting_period,$5,pack_semver,pack_sha256,rule_snapshot_hash,currency_code,currency_exponent,fx_rate_num,fx_rate_den,supply_jurisdiction_id,taxability_reason,context_snapshot_jcs,reporting_basis_minor FROM tax_event WHERE org_id=$1 AND id=$2",vec![org.into(),original.as_str().into(),id.as_str().into(),key.into(),now.into()]).await?;
    let rows = db
        .rows(
            "SELECT id FROM tax_ledger_entry WHERE org_id=$1 AND event_id=$2 ORDER BY id",
            vec![org.into(), original.as_str().into()],
        )
        .await?;
    for row in rows {
        let old = field(&row, "id")?;
        let entry = TaxId::generate();
        db.execute("INSERT INTO tax_ledger_entry(id,org_id,event_id,filing_unit_id,jurisdiction_id,rule_id,entry_kind,sign,base_amount_minor,tax_amount_minor,reporting_base_minor,reporting_tax_minor,currency_code,reporting_currency,gl_account_code,tax_point_date,reporting_period,recorded_at_ms,metadata_json) SELECT $3,org_id,$4,filing_unit_id,jurisdiction_id,rule_id,entry_kind,-sign,base_amount_minor,tax_amount_minor,reporting_base_minor,reporting_tax_minor,currency_code,reporting_currency,gl_account_code,tax_point_date,reporting_period,$5,metadata_json FROM tax_ledger_entry WHERE org_id=$1 AND id=$2",vec![org.into(),old.into(),entry.as_str().into(),id.as_str().into(),now.into()]).await?;
        db.execute("INSERT INTO tax_entry_tag(org_id,ledger_entry_id,tag_code,tag_sign) SELECT org_id,$3,tag_code,tag_sign FROM tax_entry_tag WHERE org_id=$1 AND ledger_entry_id=$2",vec![org.into(),old.into(),entry.as_str().into()]).await?;
    }
    update_threshold(
        db,
        org,
        unit,
        period,
        -super::storage::amount(&r, "basis")?,
        -1,
        now,
    )
    .await?;
    Ok(EventReceipt {
        aggregate_id: id,
        amendment: false,
    })
}
