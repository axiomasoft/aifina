//! Read-only impact preview adapter separating applicability, entitlement, and interval splits.

use aifina_core::{BusinessDate, ProblemDetails, TaxId, TenantCtx};
use semver::Version;

use super::{
    install::subscription_entitlement,
    storage::{amount, field, missing},
};
use crate::{
    domain::pack_impact::{
        AffectedDocumentRef, DateRange, PackImpactPreview, PackImpactRequest, ParentPackSnapshot,
        RuleIntervalImpact, compute_reconciliation_key, evaluate_applicability, split_interval,
    },
    ports::TaxStorePort,
};

/// Previews pack applicability, channel entitlement, overlapping interval splits, and affected
/// snapshots without acquiring write locks or mutating any storage table.
pub async fn preview_pack_impact(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    req: &PackImpactRequest,
) -> Result<PackImpactPreview, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let current_rows = db
        .rows(
            "SELECT id,semver,content_sha256 FROM tax_pack_install \
             WHERE org_id=$1 AND pack_code=$2 AND status='ACTIVE'",
            vec![org.into(), req.pack_code.as_str().into()],
        )
        .await?;
    let current_version = current_rows
        .first()
        .map(|r| Version::parse(field(r, "semver")?).map_err(missing))
        .transpose()?;
    let current_active = current_version.as_ref().zip(
        current_rows
            .first()
            .and_then(|r| r.get("content_sha256"))
            .map(String::as_str),
    );

    let parent = if let Some(parent_code) = req.parent_base_pack_id.as_deref() {
        let rows = db
            .rows(
                "SELECT id,pack_code,semver,content_sha256,manifest_jcs FROM tax_pack_install \
                 WHERE org_id=$1 AND pack_code=$2 AND status='ACTIVE'",
                vec![org.into(), parent_code.into()],
            )
            .await?;
        if let Some(row) = rows.first() {
            let manifest: crate::domain::pack::Manifest =
                serde_json::from_str(field(row, "manifest_jcs")?).map_err(missing)?;
            Some(ParentPackSnapshot {
                install_id: TaxId::parse(field(row, "id")?).map_err(missing)?,
                pack_code: field(row, "pack_code")?.to_owned(),
                pack_kind: manifest.pack_kind,
                semver: field(row, "semver")?.to_owned(),
                content_sha256: field(row, "content_sha256")?.to_owned(),
                jurisdiction: manifest.jurisdiction,
                extension_slots: manifest.extension_slots,
            })
        } else {
            None
        }
    } else {
        None
    };

    let core_version = Version::parse(env!("CARGO_PKG_VERSION")).map_err(missing)?;
    let applicability = evaluate_applicability(req, current_active, parent.as_ref(), &core_version);
    let update_entitlement = subscription_entitlement(db, org, &req.channel, req.as_of_ms).await?;

    let mut rule_impacts = Vec::new();
    for spec in &req.rules {
        if spec.valid_to.is_some_and(|end| end <= spec.valid_from) {
            return Err(missing("rule valid_to must be strictly after valid_from"));
        }
        let rule_key = format!("{}/{}", req.pack_code, spec.rule_code);
        let rows = db
            .rows(
                "SELECT id,valid_from,valid_to FROM tax_rule \
                 WHERE org_id=$1 AND rule_key=$2 AND superseded_at IS NULL \
                 AND (valid_to IS NULL OR valid_to>$3) \
                 AND ($4='' OR valid_from<$4) \
                 ORDER BY valid_from,id",
                vec![
                    org.into(),
                    rule_key.as_str().into(),
                    spec.valid_from.to_string().into(),
                    spec.valid_to
                        .map(|d| d.to_string())
                        .unwrap_or_default()
                        .into(),
                ],
            )
            .await?;
        for row in rows {
            let from = BusinessDate::parse(field(&row, "valid_from")?).map_err(missing)?;
            let to = row
                .get("valid_to")
                .filter(|s| !s.is_empty())
                .map(|s| BusinessDate::parse(s))
                .transpose()
                .map_err(missing)?;
            if let Some(split) = split_interval(from, to, spec.valid_from, spec.valid_to) {
                rule_impacts.push(RuleIntervalImpact {
                    existing_rule_id: field(&row, "id")?.to_owned(),
                    rule_key: rule_key.clone(),
                    existing_interval: DateRange {
                        valid_from: from,
                        valid_to: to,
                    },
                    incoming_interval: DateRange {
                        valid_from: spec.valid_from,
                        valid_to: spec.valid_to,
                    },
                    split,
                });
            }
        }
    }

    let snap_rows = db
        .rows(
            "SELECT s.id,s.filing_unit_id,s.reporting_period,s.form_code,s.status,\
             s.pack_sha256,s.rule_snapshot_hash,CAST(s.knowledge_cutoff_at AS TEXT) AS cutoff,\
             COALESCE(l.lock_status,'') AS lock_status \
             FROM tax_return_snapshot s \
             JOIN tax_filing_unit u ON u.org_id=s.org_id AND u.id=s.filing_unit_id \
             JOIN tax_pack_install p ON p.org_id=s.org_id AND p.id=s.pack_id \
             LEFT JOIN tax_period_lock l ON l.org_id=s.org_id AND l.filing_unit_id=s.filing_unit_id \
               AND l.reporting_period=s.reporting_period \
             WHERE s.org_id=$1 AND u.tenant_id=$2 AND p.pack_code=$3 \
             AND s.knowledge_cutoff_at<=$4 \
             ORDER BY s.filing_unit_id,s.id",
            vec![
                org.into(),
                ctx.tenant_id.as_str().into(),
                req.pack_code.as_str().into(),
                req.as_of_ms.into(),
            ],
        )
        .await?;
    let affected_documents = snap_rows
        .iter()
        .map(|row| {
            Ok(AffectedDocumentRef {
                snapshot_id: field(row, "id")?.to_owned(),
                filing_unit_id: field(row, "filing_unit_id")?.to_owned(),
                reporting_period: field(row, "reporting_period")?.to_owned(),
                form_code: field(row, "form_code")?.to_owned(),
                status: field(row, "status")?.to_owned(),
                pack_sha256: field(row, "pack_sha256")?.to_owned(),
                rule_snapshot_hash: field(row, "rule_snapshot_hash")?.to_owned(),
                knowledge_cutoff_at_ms: amount(row, "cutoff")?,
                filed_locked: row.get("lock_status").map(String::as_str) == Some("FILED_LOCKED"),
            })
        })
        .collect::<Result<Vec<_>, ProblemDetails>>()?;

    let parent_sha = parent.as_ref().map(|p| p.content_sha256.as_str());
    let parent_changed_since_expected = req
        .expected_parent_sha256
        .as_deref()
        .is_some_and(|exp| parent_sha != Some(exp));
    let reconciliation_key = compute_reconciliation_key(&ctx.org_id, req, parent_sha)?;
    let can_install_new = applicability
        == crate::domain::pack_impact::ApplicabilityVerdict::Applicable
        && update_entitlement.is_entitled();

    Ok(PackImpactPreview {
        org_id: ctx.org_id.clone(),
        mutates_data: false,
        extends_license: false,
        confirms_filing: false,
        pack_code: req.pack_code.clone(),
        incoming_semver: req.semver.to_string(),
        incoming_sha256: req.content_sha256.clone(),
        jurisdiction: req.jurisdiction.clone(),
        channel: req.channel.clone(),
        parent,
        parent_changed_since_expected,
        applicability,
        update_entitlement,
        can_install_new,
        rule_impacts,
        affected_documents,
        reconciliation_key,
    })
}
