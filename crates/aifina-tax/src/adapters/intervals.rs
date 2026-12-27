//! Preserve both sides of an effective interval when a newly recorded rule overlaps it.
use super::storage::{field, missing};
use crate::{domain::quote::Rule, ports::TaxStorePort};
use aifina_core::{BusinessDate, ProblemDetails, TaxId};

const PRESERVED: &str = "rule_key,tax_code,regime_code,rule_kind,jurisdiction_id,applicability,date_basis,rate_num,rate_den,schedule_id,formula,rounding_mode,priority,legal_source_id,freeze_until,content_package_id,org_id,pack_install_id,regime_id,rule_code,tax_behavior,min_amount_minor,max_amount_minor,condition_cel,repartition_json,legal_source_ref,gl_account_code,rule_jcs";

async fn retain(
    db: &mut impl TaxStorePort,
    org: &str,
    old: &str,
    from: BusinessDate,
    to: Option<BusinessDate>,
    now: i64,
) -> Result<(), ProblemDetails> {
    let sql = format!(
        "INSERT INTO tax_rule(id,created_at,recorded_at,recorded_at_ms,valid_from,valid_to,{PRESERVED}) SELECT $3,$4,$4,$4,$5,NULLIF($6,''),{PRESERVED} FROM tax_rule WHERE org_id=$1 AND id=$2"
    );
    db.execute(
        &sql,
        vec![
            org.into(),
            old.into(),
            TaxId::generate().to_string().into(),
            now.into(),
            from.to_string().into(),
            to.map(|d| d.to_string()).unwrap_or_default().into(),
        ],
    )
    .await?;
    Ok(())
}
pub(super) async fn supersede(
    db: &mut impl TaxStorePort,
    org: &str,
    key: &str,
    id: &TaxId,
    rule: &Rule,
    now: i64,
) -> Result<(), ProblemDetails> {
    let rows=db.rows("SELECT id,valid_from,valid_to FROM tax_rule WHERE org_id=$1 AND rule_key=$2 AND superseded_at IS NULL AND (valid_to IS NULL OR valid_to>$3) AND ($4='' OR valid_from<$4) ORDER BY valid_from,id",vec![org.into(),key.into(),rule.valid_from.to_string().into(),rule.valid_to.map(|d|d.to_string()).unwrap_or_default().into()]).await?;
    for old in rows {
        let old_id = field(&old, "id")?;
        let from = BusinessDate::parse(field(&old, "valid_from")?).map_err(missing)?;
        let to = old
            .get("valid_to")
            .filter(|s| !s.is_empty())
            .map(|s| BusinessDate::parse(s))
            .transpose()
            .map_err(missing)?;
        let Some(split) =
            crate::domain::pack_impact::split_interval(from, to, rule.valid_from, rule.valid_to)
        else {
            continue;
        };
        db.execute(
            "UPDATE tax_rule SET superseded_at=$4,superseded_by_id=$3 WHERE org_id=$1 AND id=$2",
            vec![org.into(), old_id.into(), id.as_str().into(), now.into()],
        )
        .await?;
        if let Some(left) = split.retained_before {
            retain(db, org, old_id, left.valid_from, left.valid_to, now).await?;
        }
        if let Some(right) = split.retained_after {
            retain(db, org, old_id, right.valid_from, right.valid_to, now).await?;
        }
    }
    Ok(())
}
