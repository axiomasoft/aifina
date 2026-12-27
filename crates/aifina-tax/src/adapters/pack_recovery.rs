//! Read/recover pack projection pointers without deleting installed packages or history.

use std::collections::BTreeMap;

use aifina_core::{BusinessDate, ProblemDetails, TaxId, TenantCtx};

use super::{
    install::InstallReceipt,
    storage::{amount, field, missing},
};
use crate::{domain::pack_impact::split_interval, ports::TaxStorePort};

/// Active-rule interval bound checked for single-version uniqueness per business date.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveRuleInterval {
    /// Rule row ID.
    pub id: String,
    /// Rule key (`<pack_code>/<rule_code>`).
    pub rule_key: String,
    /// Inclusive lower bound.
    pub valid_from: BusinessDate,
    /// Exclusive upper bound (`None` = open-ended).
    pub valid_to: Option<BusinessDate>,
}

/// Ensures that for each `rule_key` no two active intervals overlap on any business date.
pub fn ensure_single_active_rule_per_date(
    intervals: &[ActiveRuleInterval],
) -> Result<(), ProblemDetails> {
    let mut by_key: BTreeMap<&str, Vec<&ActiveRuleInterval>> = BTreeMap::new();
    for iv in intervals {
        by_key.entry(iv.rule_key.as_str()).or_default().push(iv);
    }
    for (key, list) in by_key {
        for (i, left) in list.iter().enumerate() {
            for right in &list[i + 1..] {
                if split_interval(
                    left.valid_from,
                    left.valid_to,
                    right.valid_from,
                    right.valid_to,
                )
                .is_some()
                {
                    return Err(ProblemDetails::from_code(
                        "aifina.tax.overlapping_active_rules",
                        format!(
                            "active rules `{}` and `{}` overlap for `{key}`",
                            left.id, right.id
                        ),
                    )
                    .with_status(409));
                }
            }
        }
    }
    Ok(())
}

/// Verified active projection state for a package code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectionCheck {
    /// Single active install ID.
    pub active_install_id: TaxId,
    /// Active content SHA-256 matching the latest golden-passed apply-log record.
    pub active_content_sha256: String,
    /// Number of active rule intervals checked for non-overlap.
    pub checked_rule_count: usize,
}

/// Verifies that the active pack pointer matches the latest golden-passed `tax_pack_apply_log`
/// entry and that active `tax_rule` rows have at most one version per business date.
///
/// Fails closed (`409 aifina.tax.pack_projection_incomplete`) when the projection is incomplete
/// so calculations are held until pointer recovery completes.
pub async fn check_projection_integrity(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    pack_code: &str,
) -> Result<ProjectionCheck, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let active = db
        .rows(
            "SELECT id,content_sha256 FROM tax_pack_install \
             WHERE org_id=$1 AND pack_code=$2 AND status='ACTIVE' \
             ORDER BY activated_at_ms DESC,id DESC",
            vec![org.into(), pack_code.into()],
        )
        .await?;
    if active.len() != 1 {
        return Err(ProblemDetails::from_code(
            "aifina.tax.pack_projection_incomplete",
            format!(
                "expected exactly 1 ACTIVE install for `{pack_code}`, found {}",
                active.len()
            ),
        )
        .with_status(409));
    }
    let active_row = &active[0];
    let active_id = TaxId::parse(field(active_row, "id")?).map_err(missing)?;
    let active_sha = field(active_row, "content_sha256")?.to_owned();

    let latest_log = db
        .rows(
            "SELECT content_sha256,CAST(recorded_at_ms AS TEXT) AS recorded_at_ms \
             FROM tax_pack_apply_log \
             WHERE org_id=$1 AND pack_code=$2 AND golden_passed=TRUE \
             ORDER BY recorded_at_ms DESC,id DESC LIMIT 1",
            vec![org.into(), pack_code.into()],
        )
        .await?;
    if let Some(log_row) = latest_log.first() {
        let log_sha = field(log_row, "content_sha256")?;
        if log_sha != active_sha {
            return Err(ProblemDetails::from_code(
                "aifina.tax.pack_projection_incomplete",
                format!(
                    "ACTIVE install digest `{active_sha}` lags latest golden-passed log `{log_sha}`"
                ),
            )
            .with_status(409));
        }
    }

    let prefix = format!("{pack_code}/");
    let rules = db
        .rows(
            "SELECT id,rule_key,valid_from,valid_to FROM tax_rule \
             WHERE org_id=$1 AND superseded_at IS NULL \
             ORDER BY rule_key,valid_from,id",
            vec![org.into()],
        )
        .await?;
    let mut intervals = Vec::new();
    for row in &rules {
        let rule_key = field(row, "rule_key")?;
        if !rule_key.starts_with(&prefix) {
            continue;
        }
        let valid_to = row
            .get("valid_to")
            .filter(|s| !s.is_empty())
            .map(|s| BusinessDate::parse(s))
            .transpose()
            .map_err(missing)?;
        intervals.push(ActiveRuleInterval {
            id: field(row, "id")?.to_owned(),
            rule_key: rule_key.to_owned(),
            valid_from: BusinessDate::parse(field(row, "valid_from")?).map_err(missing)?,
            valid_to,
        });
    }
    ensure_single_active_rule_per_date(&intervals)?;
    Ok(ProjectionCheck {
        active_install_id: active_id,
        active_content_sha256: active_sha,
        checked_rule_count: intervals.len(),
    })
}

/// Restores the `ACTIVE` pointer in `tax_pack_install` from the latest `golden_passed = true`
/// record in `tax_pack_apply_log` without deleting any package or apply-log row.
pub async fn recover_active_pointer_from_log(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    pack_code: &str,
    now: i64,
) -> Result<InstallReceipt, ProblemDetails> {
    let org = ctx.org_id.as_str();
    db.lock(org, "tax.install").await?;
    let logs = db
        .rows(
            "SELECT content_sha256,CAST(recorded_at_ms AS TEXT) AS recorded_at_ms \
             FROM tax_pack_apply_log \
             WHERE org_id=$1 AND pack_code=$2 AND golden_passed=TRUE \
             ORDER BY recorded_at_ms DESC,id DESC LIMIT 1",
            vec![org.into(), pack_code.into()],
        )
        .await?;
    let log = logs.first().ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.tax.pack_projection_incomplete",
            format!("no golden-passed apply log found for `{pack_code}`"),
        )
        .with_status(409)
    })?;
    let target_sha = field(log, "content_sha256")?;
    let _logged_at = amount(log, "recorded_at_ms")?;

    let target_rows = db
        .rows(
            "SELECT id,status FROM tax_pack_install \
             WHERE org_id=$1 AND pack_code=$2 AND content_sha256=$3 \
             ORDER BY installed_at_ms DESC,id DESC LIMIT 1",
            vec![org.into(), pack_code.into(), target_sha.into()],
        )
        .await?;
    let target = target_rows.first().ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.tax.pack_projection_incomplete",
            format!("pack install `{target_sha}` referenced by apply log is absent"),
        )
        .with_status(409)
    })?;
    let target_id = TaxId::parse(field(target, "id")?).map_err(missing)?;
    let active_rows = db
        .rows(
            "SELECT id FROM tax_pack_install WHERE org_id=$1 AND pack_code=$2 AND status='ACTIVE'",
            vec![org.into(), pack_code.into()],
        )
        .await?;
    if active_rows.len() == 1 && field(&active_rows[0], "id")? == target_id.as_str() {
        return Ok(InstallReceipt {
            aggregate_id: target_id,
            outcome: "NoopAlreadyAligned".into(),
        });
    }
    db.execute(
        "UPDATE tax_pack_install SET status='SUPERSEDED' \
         WHERE org_id=$1 AND pack_code=$2 AND status='ACTIVE'",
        vec![org.into(), pack_code.into()],
    )
    .await?;
    db.execute(
        "UPDATE tax_pack_install SET status='ACTIVE',activated_at_ms=$3 \
         WHERE org_id=$1 AND id=$2",
        vec![org.into(), target_id.as_str().into(), now.into()],
    )
    .await?;
    Ok(InstallReceipt {
        aggregate_id: target_id,
        outcome: "PointerRecovered".into(),
    })
}
