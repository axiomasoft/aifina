//! Draft revision conflict diffs and atomic `doc_header.ext.resources` consistency checks.
use super::{field, load, visible};
use crate::{invalid, model::PrimaryDocument};
use aifina_core::{
    DocumentId, PrefixedUlid, ProblemDetails, ProblemViolation, TenantCtx, canonicalize_jcs_string,
};
use aifina_ledger::domain::{balance::Resource, documents::revision_conflict};
use aifina_tax::ports::TaxStorePort;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Persist committed line `resources` into `doc_header.ext` inside the posting transaction
/// before `status` transitions from `DRAFT` to `POSTED`, preserving existing metadata keys.
pub(crate) async fn save_posted_resources(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    doc_id: &DocumentId,
    resources: &BTreeMap<PrefixedUlid, Resource>,
) -> Result<(), ProblemDetails> {
    let rows = db
        .rows(
            "SELECT CAST(ext AS TEXT) AS ext FROM doc_header WHERE org_id=$1 AND id=$2 AND status='DRAFT'",
            vec![ctx.org_id.as_str().into(), doc_id.as_str().into()],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Err(revision_conflict());
    };
    let mut ext: Value = serde_json::from_str(field(row, "ext")?).map_err(invalid)?;
    let obj = ext
        .as_object_mut()
        .ok_or_else(|| invalid("doc_header.ext must be a JSON object"))?;
    obj.insert(
        "resources".into(),
        serde_json::to_value(resources).map_err(invalid)?,
    );
    let updated_ext = canonicalize_jcs_string(&ext).map_err(invalid)?;
    let count = db
        .execute(
            "UPDATE doc_header SET ext=$3 WHERE org_id=$1 AND id=$2 AND status='DRAFT'",
            vec![
                ctx.org_id.as_str().into(),
                doc_id.as_str().into(),
                updated_ext.into(),
            ],
        )
        .await?;
    if count != 1 {
        return Err(revision_conflict());
    }
    Ok(())
}

/// Ensure `doc_header.ext.resources` stays bijectively aligned with `doc.lines` during draft replacement.
/// Rejects orphaned or missing resource mappings with 422 BEFORE modifying any child rows.
pub(crate) async fn sync_resources_for_replace(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    doc: &PrimaryDocument,
    supplied: Option<&BTreeMap<PrefixedUlid, Resource>>,
) -> Result<(), ProblemDetails> {
    let rows = db
        .rows(
            "SELECT CAST(ext AS TEXT) AS ext FROM doc_header WHERE org_id=$1 AND id=$2 AND status='DRAFT'",
            vec![ctx.org_id.as_str().into(), doc.header.id.as_str().into()],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Err(revision_conflict());
    };
    let mut ext: Value = serde_json::from_str(field(row, "ext")?).map_err(invalid)?;
    let line_ids: BTreeSet<&str> = doc.lines.iter().map(|l| l.id.as_str()).collect();

    if let Some(resources) = supplied {
        if let Some(orphan) = resources.keys().find(|k| !line_ids.contains(k.as_str())) {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("resource key {orphan} does not match any document line"),
            )
            .with_status(422));
        }
        if let Some(missing) = doc.lines.iter().find(|l| !resources.contains_key(&l.id)) {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("resource required for line {}", missing.id),
            )
            .with_status(422));
        }
        let obj = ext
            .as_object_mut()
            .ok_or_else(|| invalid("doc_header.ext must be a JSON object"))?;
        obj.insert(
            "resources".into(),
            serde_json::to_value(resources).map_err(invalid)?,
        );
        let updated_ext = canonicalize_jcs_string(&ext).map_err(invalid)?;
        let count = db
            .execute(
                "UPDATE doc_header SET ext=$3 WHERE org_id=$1 AND id=$2 AND status='DRAFT'",
                vec![
                    ctx.org_id.as_str().into(),
                    doc.header.id.as_str().into(),
                    updated_ext.into(),
                ],
            )
            .await?;
        if count != 1 {
            return Err(revision_conflict());
        }
        return Ok(());
    }

    if let Some(existing) = ext.get("resources").and_then(Value::as_object) {
        if let Some(orphan) = existing.keys().find(|k| !line_ids.contains(k.as_str())) {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!(
                    "stored resource key {orphan} would be orphaned; supply updated resources map"
                ),
            )
            .with_status(422));
        }
        if let Some(missing) = doc
            .lines
            .iter()
            .find(|l| !existing.contains_key(l.id.as_str()))
        {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!(
                    "line {} lacks a stored resource mapping; supply updated resources map",
                    missing.id
                ),
            )
            .with_status(422));
        }
    }
    Ok(())
}

fn push_diff(violations: &mut Vec<ProblemViolation>, path: String, cur: String, sub: String) {
    if cur != sub {
        violations.push(ProblemViolation {
            field: path,
            code: "revision_conflict".into(),
            message: format!("current={cur} submitted={sub}"),
        });
    }
}

fn fmt_opt<T: std::fmt::Display>(v: Option<T>) -> String {
    v.map_or_else(|| "null".into(), |x| x.to_string())
}

/// Build a scoped revision conflict with header, line, quantity, price, rate, resource, and advance diffs.
pub(crate) async fn draft_conflict(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    submitted: &PrimaryDocument,
    expected_revision: i64,
    submitted_resources: Option<&BTreeMap<PrefixedUlid, Resource>>,
) -> ProblemDetails {
    let rows = match db
        .rows(
            "SELECT status,CAST(draft_revision AS TEXT) AS revision,direction_id,CAST(ext AS TEXT) AS ext FROM doc_header WHERE org_id=$1 AND id=$2",
            vec![ctx.org_id.as_str().into(), submitted.header.id.as_str().into()],
        )
        .await
    {
        Ok(r) => r,
        Err(_) => return revision_conflict(),
    };
    let Some(row) = rows.first() else {
        return revision_conflict();
    };
    if !visible(ctx, row.get("direction_id").map_or("", String::as_str)) {
        return revision_conflict();
    }
    let status = row.get("status").map_or("", String::as_str);
    if status != "DRAFT" {
        return revision_conflict().with_hint("Document is no longer editable as a draft.");
    }
    let Ok(actual_rev) = field(row, "revision").and_then(|s| s.parse::<i64>().map_err(invalid))
    else {
        return revision_conflict();
    };
    let Ok(current) = load(db, ctx, &submitted.header.id).await else {
        return revision_conflict();
    };
    let mut violations = Vec::new();
    let ch = &current.header;
    let sh = &submitted.header;
    if ch.kind != sh.kind {
        push_diff(
            &mut violations,
            "/header/kind".into(),
            format!("{:?}", ch.kind),
            format!("{:?}", sh.kind),
        );
    }
    push_diff(
        &mut violations,
        "/header/economic_date".into(),
        ch.economic_date.to_string(),
        sh.economic_date.to_string(),
    );
    push_diff(
        &mut violations,
        "/header/doc_signed_on".into(),
        ch.doc_signed_on.to_string(),
        sh.doc_signed_on.to_string(),
    );
    push_diff(
        &mut violations,
        "/header/edo_received_on".into(),
        fmt_opt(ch.edo_received_on),
        fmt_opt(sh.edo_received_on),
    );
    push_diff(
        &mut violations,
        "/header/accepted_on".into(),
        fmt_opt(ch.accepted_on),
        fmt_opt(sh.accepted_on),
    );
    if ch.buyer_accept_code != sh.buyer_accept_code {
        push_diff(
            &mut violations,
            "/header/buyer_accept_code".into(),
            format!("{:?}", ch.buyer_accept_code),
            format!("{:?}", sh.buyer_accept_code),
        );
    }
    push_diff(
        &mut violations,
        "/header/minor_exponent".into(),
        ch.minor_exponent.to_string(),
        sh.minor_exponent.to_string(),
    );
    for (name, cm, sm) in [
        ("net", ch.totals.net, sh.totals.net),
        ("vat", ch.totals.vat, sh.totals.vat),
        ("gross", ch.totals.gross, sh.totals.gross),
    ] {
        if cm != sm {
            push_diff(
                &mut violations,
                format!("/header/totals/{name}/minor"),
                format!("{} {}", cm.minor, cm.currency),
                format!("{} {}", sm.minor, sm.currency),
            );
        }
    }

    let cur_lines: BTreeMap<_, _> = current.lines.iter().map(|l| (&l.id, l)).collect();
    let sub_lines: BTreeMap<_, _> = submitted.lines.iter().map(|l| (&l.id, l)).collect();
    let cur_c = ch.totals.gross.currency;
    let sub_c = sh.totals.gross.currency;
    for (id, cur_line) in &cur_lines {
        match sub_lines.get(id) {
            None => violations.push(ProblemViolation {
                field: format!("/lines/{id}"),
                code: "revision_conflict".into(),
                message: format!(
                    "current={} {} submitted=absent",
                    cur_line.totals.gross.minor, cur_c
                ),
            }),
            Some(sub_line) if *sub_line != *cur_line => {
                push_diff(
                    &mut violations,
                    format!("/lines/{id}/qty_scaled_11"),
                    cur_line.qty_scaled_11.raw().to_string(),
                    sub_line.qty_scaled_11.raw().to_string(),
                );
                push_diff(
                    &mut violations,
                    format!("/lines/{id}/price_scaled_11"),
                    cur_line.price_scaled_11.raw().to_string(),
                    sub_line.price_scaled_11.raw().to_string(),
                );
                push_diff(
                    &mut violations,
                    format!("/lines/{id}/accepted_qty_scaled_11"),
                    fmt_opt(cur_line.accepted_qty_scaled_11.map(|q| q.raw())),
                    fmt_opt(sub_line.accepted_qty_scaled_11.map(|q| q.raw())),
                );
                push_diff(
                    &mut violations,
                    format!("/lines/{id}/vat_rate"),
                    format!("{}/{}", cur_line.vat_rate.num(), cur_line.vat_rate.den()),
                    format!("{}/{}", sub_line.vat_rate.num(), sub_line.vat_rate.den()),
                );
                if cur_line.rounding != sub_line.rounding {
                    push_diff(
                        &mut violations,
                        format!("/lines/{id}/rounding"),
                        format!("{:?}", cur_line.rounding),
                        format!("{:?}", sub_line.rounding),
                    );
                }
                for (name, cm, sm) in [
                    ("net", cur_line.totals.net, sub_line.totals.net),
                    ("vat", cur_line.totals.vat, sub_line.totals.vat),
                    ("gross", cur_line.totals.gross, sub_line.totals.gross),
                ] {
                    if cm != sm {
                        push_diff(
                            &mut violations,
                            format!("/lines/{id}/totals/{name}/minor"),
                            format!("{} {}", cm.minor, cur_c),
                            format!("{} {}", sm.minor, sub_c),
                        );
                    }
                }
                if cur_line.traces != sub_line.traces {
                    let cur_t = canonicalize_jcs_string(&cur_line.traces).unwrap_or_default();
                    let sub_t = canonicalize_jcs_string(&sub_line.traces).unwrap_or_default();
                    push_diff(&mut violations, format!("/lines/{id}/traces"), cur_t, sub_t);
                }
            }
            Some(_) => {}
        }
    }
    for (id, sub_line) in &sub_lines {
        if !cur_lines.contains_key(id) {
            violations.push(ProblemViolation {
                field: format!("/lines/{id}"),
                code: "revision_conflict".into(),
                message: format!(
                    "current=absent submitted={} {}",
                    sub_line.totals.gross.minor, sub_c
                ),
            });
        }
    }
    if current.advance_invoices != submitted.advance_invoices {
        let cur_a = canonicalize_jcs_string(&current.advance_invoices).unwrap_or_default();
        let sub_a = canonicalize_jcs_string(&submitted.advance_invoices).unwrap_or_default();
        push_diff(&mut violations, "/advance_invoices".into(), cur_a, sub_a);
    }
    if let Some(sub_res) = submitted_resources {
        let cur_ext: Value = row
            .get("ext")
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
        let cur_map: BTreeMap<String, Value> = cur_ext
            .get("resources")
            .and_then(Value::as_object)
            .map(|obj| obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();
        let sub_map: BTreeMap<String, Value> = sub_res
            .iter()
            .filter_map(|(k, v)| serde_json::to_value(v).ok().map(|val| (k.to_string(), val)))
            .collect();
        let keys: BTreeSet<&str> = cur_map
            .keys()
            .chain(sub_map.keys())
            .map(String::as_str)
            .collect();
        for key in keys {
            let cur_s = cur_map
                .get(key)
                .and_then(|v| canonicalize_jcs_string(v).ok())
                .unwrap_or_else(|| "absent".into());
            let sub_s = sub_map
                .get(key)
                .and_then(|v| canonicalize_jcs_string(v).ok())
                .unwrap_or_else(|| "absent".into());
            push_diff(&mut violations, format!("/resources/{key}"), cur_s, sub_s);
        }
    }

    ProblemDetails::from_code(
        "aifina.ledger.draft_revision_conflict",
        format!("Draft revision conflict: expected {expected_revision}, actual {actual_rev}"),
    )
    .with_status(409)
    .with_violations(violations)
    .with_hint(format!(
        "Compare with revision {actual_rev} and resubmit with expectedDraftRevision={actual_rev}"
    ))
}
