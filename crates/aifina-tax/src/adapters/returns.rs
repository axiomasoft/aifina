//! Return compilation from one immutable period batch and a verified country component.
use super::{
    filing_batch::BoundSnapshotMeta,
    install::subscribed,
    storage::{amount, field, insert, missing, one},
};
use crate::{
    domain::{
        cel::Predicate,
        pack::{Manifest, PackData},
    },
    ports::{CountryTaxPackRunner, Param, TaxStorePort},
};
use aifina_core::{
    CurrencyCode, ProblemDetails, TaxId, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::domain::return_inputs::{
    RETURN_INPUTS_SCHEMA_V2, ReturnInputBundleV2, ReturnInputOrigin, ReturnInputReceiptV2,
    ReturnOperationKind, ReturnOutcomeKind, legacy_snapshot_receipt,
};
pub use crate::ports::contracts::{ReturnReceipt, ReturnRequest};

#[derive(Deserialize)]
struct BoundEnvelope {
    #[serde(default)]
    bound_meta: Option<BoundSnapshotMeta>,
}

/// Compile, validate and record a return inside the writer transaction.
pub async fn compile<R: CountryTaxPackRunner>(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    input: &ReturnRequest,
    now: i64,
    runner: impl FnOnce(&[u8], &str) -> Result<R, ProblemDetails>,
    validate: impl Fn(&str, &str, &[u8]) -> Result<(), ProblemDetails>,
) -> Result<ReturnReceipt, ProblemDetails> {
    compile_inner(db, ctx, input, None, now, runner, validate)
        .await
        .map(|(receipt, _)| receipt)
}

/// Compile, verify completeness against the prefetched slice, and record a bound v2 return.
///
/// - For `Replay`, verifies stored snapshot binding metadata and file digest (blocking
///   substitution and close-run mismatches) without reading live ledger rows.
/// - For `Fresh` / `Amendment`, verifies every declared source part, rejects duplicates,
///   missing close-runs, and undeclared backdated rows with `409 aifina.tax.return_inputs_incomplete`
///   before any write, and deduplicates retries matching an already persisted snapshot.
pub async fn compile_bound<R: CountryTaxPackRunner>(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    bundle: &ReturnInputBundleV2,
    now: i64,
    runner: impl FnOnce(&[u8], &str) -> Result<R, ProblemDetails>,
    validate: impl Fn(&str, &str, &[u8]) -> Result<(), ProblemDetails>,
) -> Result<ReturnInputReceiptV2, ProblemDetails> {
    compile_bound_with_gate(db, ctx, bundle, now, true, runner, validate).await
}

/// Compile, verify, or replay a bound `v2` return with an explicit creation rollback gate.
///
/// When `allow_create_new_version` is `false`, `FRESH` and `AMENDMENT` creation are closed with
/// `503 aifina.tax.return_creation_disabled`, while `REPLAY` and stored reads remain available.
pub async fn compile_bound_with_gate<R: CountryTaxPackRunner>(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    bundle: &ReturnInputBundleV2,
    now: i64,
    allow_create_new_version: bool,
    runner: impl FnOnce(&[u8], &str) -> Result<R, ProblemDetails>,
    validate: impl Fn(&str, &str, &[u8]) -> Result<(), ProblemDetails>,
) -> Result<ReturnInputReceiptV2, ProblemDetails> {
    if bundle.org_id != ctx.org_id {
        return Err(ProblemDetails::from_code(
            "aifina.authz.tenant_mismatch",
            "return bundle org_id does not match authenticated TenantCtx",
        )
        .with_status(403));
    }
    let _ = bundle.validate()?;
    if bundle.operation_kind != ReturnOperationKind::Replay && !allow_create_new_version {
        return Err(ProblemDetails::from_code(
            "aifina.tax.return_creation_disabled",
            "creating new return versions is closed; stored snapshots and refusals remain readable",
        )
        .with_status(503));
    }
    let request = ReturnRequest {
        filing_unit_id: bundle.filing_unit_id.clone(),
        period: bundle.tax_period.clone(),
        form_code: bundle.form_code.clone(),
        base_snapshot_id: (bundle.operation_kind == ReturnOperationKind::Replay)
            .then(|| bundle.base_snapshot_id.clone())
            .flatten(),
    };
    if bundle.operation_kind == ReturnOperationKind::Replay {
        if bundle.pack_ref.replay_policy
            == crate::domain::pack_pinning::ReplayPolicy::ApplyRetroactivePatch
            && bundle
                .pack_ref
                .retroactive_audit_ref
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
        {
            return Err(ProblemDetails::from_code(
                "aifina.tax.retroactive_audit_required",
                "replay with ApplyRetroactivePatch requires explicit retroactive_audit_ref",
            )
            .with_status(403));
        }
        let (receipt, stored_meta) =
            compile_inner(db, ctx, &request, Some(bundle), now, runner, validate).await?;
        let meta = stored_meta.ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.tax.return_binding_mismatch",
                "stored snapshot has no recorded close_run_id bindings",
            )
            .with_status(409)
        })?;
        bundle.verify_file_digest(&receipt.content_sha256)?;
        return Ok(ReturnInputReceiptV2 {
            schema_version: meta.schema_version,
            origin: meta.origin,
            aggregate_id: receipt.aggregate_id,
            outcome: ReturnOutcomeKind::Replayed,
            content_sha256: Some(receipt.content_sha256),
            input_bundle_sha256: Some(meta.input_bundle_sha256),
            bound_close_run_ids: meta.bound_close_run_ids,
            base_snapshot_id: meta.base_snapshot_id,
            incomplete_reasons: Vec::new(),
            origin_note: None,
        });
    }
    let (receipt, stored_meta) =
        compile_inner(db, ctx, &request, Some(bundle), now, runner, validate).await?;
    let outcome = match (bundle.operation_kind, receipt.outcome.as_str()) {
        (_, "CriticalRefused") => ReturnOutcomeKind::CriticalRefused,
        (ReturnOperationKind::Amendment, _) => ReturnOutcomeKind::AmendedDraft,
        _ => ReturnOutcomeKind::ReadyForSign,
    };
    let (bundle_sha, bound_runs, base_snap) = match stored_meta {
        Some(meta) => (
            meta.input_bundle_sha256,
            meta.bound_close_run_ids,
            meta.base_snapshot_id,
        ),
        None => (
            bundle.bundle_sha256()?,
            bundle.close_run_map(),
            bundle.base_snapshot_id.clone(),
        ),
    };
    Ok(ReturnInputReceiptV2 {
        schema_version: RETURN_INPUTS_SCHEMA_V2.to_owned(),
        origin: ReturnInputOrigin::BoundV2,
        aggregate_id: receipt.aggregate_id,
        outcome,
        content_sha256: Some(receipt.content_sha256),
        input_bundle_sha256: Some(bundle_sha),
        bound_close_run_ids: bound_runs,
        base_snapshot_id: base_snap,
        incomplete_reasons: Vec::new(),
        origin_note: None,
    })
}

/// Read a persisted return snapshot strictly from immutable storage without querying live rows.
///
/// `v2` snapshots return `BOUND_V2` with their exact stored `close_run_id` bindings and bundle
/// digest. Legacy snapshots lacking recorded bindings return `LEGACY_V1_UNKNOWN` with an empty
/// `bound_close_run_ids` map; close-run IDs are never inferred from dates.
pub async fn read_stored_snapshot(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filing_unit_id: &TaxId,
    snapshot_id: &TaxId,
) -> Result<ReturnInputReceiptV2, ProblemDetails> {
    let row = one(
        db,
        "SELECT s.id,s.input_snapshot_jcs,s.input_snapshot_sha256,s.status,s.base_snapshot_id,f.content_sha256 AS file_digest \
         FROM tax_return_snapshot s \
         JOIN tax_filing_unit u ON u.org_id=s.org_id AND u.id=s.filing_unit_id \
         JOIN tax_return_file f ON f.org_id=s.org_id AND f.snapshot_id=s.id \
         WHERE s.org_id=$1 AND u.tenant_id=$2 AND s.filing_unit_id=$3 AND s.id=$4",
        vec![
            ctx.org_id.as_str().into(),
            ctx.tenant_id.as_str().into(),
            filing_unit_id.as_str().into(),
            snapshot_id.as_str().into(),
        ],
    )
    .await?;
    let raw = field(&row, "input_snapshot_jcs")?;
    if hex::encode(Sha256::digest(raw.as_bytes())) != field(&row, "input_snapshot_sha256")? {
        return Err(missing("stored batch digest mismatch"));
    }
    let file_digest = field(&row, "file_digest")?.to_owned();
    let envelope: BoundEnvelope =
        serde_json::from_str(raw).unwrap_or(BoundEnvelope { bound_meta: None });
    if let Some(meta) = envelope.bound_meta {
        let base_snapshot_id = match meta.base_snapshot_id {
            Some(id) => Some(id),
            None => row
                .get("base_snapshot_id")
                .map(|s| TaxId::parse(s).map_err(missing))
                .transpose()?,
        };
        let outcome = match row.get("status").map(String::as_str) {
            Some("REJECTED") => ReturnOutcomeKind::CriticalRefused,
            _ if base_snapshot_id.is_some() => ReturnOutcomeKind::AmendedDraft,
            _ => ReturnOutcomeKind::ReadyForSign,
        };
        return Ok(ReturnInputReceiptV2 {
            schema_version: meta.schema_version,
            origin: meta.origin,
            aggregate_id: snapshot_id.clone(),
            outcome,
            content_sha256: Some(file_digest),
            input_bundle_sha256: Some(meta.input_bundle_sha256),
            bound_close_run_ids: meta.bound_close_run_ids,
            base_snapshot_id,
            incomplete_reasons: Vec::new(),
            origin_note: None,
        });
    }
    Ok(legacy_snapshot_receipt(
        snapshot_id.clone(),
        Some(file_digest),
    ))
}

/// Persisted control-ratio refusal entry returned without granting signing access.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlProtocolEntry {
    /// Failed control rule identifier.
    pub rule_code: String,
    /// Severity recorded in `tax_control_finding`.
    pub severity: String,
    /// Diagnostic detail (PII-free).
    pub detail: String,
}

/// Reads the persisted control refusal protocol for a snapshot scoped to `(ctx.org_id, ctx.tenant_id)`.
pub async fn read_control_protocol(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    snapshot_id: &TaxId,
) -> Result<Vec<ControlProtocolEntry>, ProblemDetails> {
    let rows = db
        .rows(
            "SELECT f.rule_code,f.severity,f.detail \
             FROM tax_control_finding f \
             JOIN tax_return_snapshot s ON s.org_id=f.org_id AND s.id=f.snapshot_id \
             JOIN tax_filing_unit u ON u.org_id=s.org_id AND u.id=s.filing_unit_id \
             WHERE f.org_id=$1 AND u.tenant_id=$2 AND f.snapshot_id=$3 \
             ORDER BY f.rule_code,f.id",
            vec![
                ctx.org_id.as_str().into(),
                ctx.tenant_id.as_str().into(),
                snapshot_id.as_str().into(),
            ],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(ControlProtocolEntry {
                rule_code: field(row, "rule_code")?.to_owned(),
                severity: field(row, "severity")?.to_owned(),
                detail: field(row, "detail")?.to_owned(),
            })
        })
        .collect()
}

async fn compile_inner<R: CountryTaxPackRunner>(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    input: &ReturnRequest,
    bound: Option<&ReturnInputBundleV2>,
    now: i64,
    runner: impl FnOnce(&[u8], &str) -> Result<R, ProblemDetails>,
    validate: impl Fn(&str, &str, &[u8]) -> Result<(), ProblemDetails>,
) -> Result<(ReturnReceipt, Option<BoundSnapshotMeta>), ProblemDetails> {
    let org = ctx.org_id.as_str();
    let unit = input.filing_unit_id.as_str();
    db.lock(org, unit).await?;
    let pack = if let Some(replay) = &input.base_snapshot_id {
        one(db,"SELECT i.id,i.pack_data_jcs,i.manifest_jcs,i.content_sha256,s.rule_snapshot_hash,u.reporting_currency,CAST(u.reporting_exponent AS TEXT) AS exponent,s.input_snapshot_jcs,s.input_snapshot_sha256,f.content_sha256 AS file_digest,CAST(s.cel_critical_refusal_count AS TEXT) AS refusals FROM tax_return_snapshot s JOIN tax_filing_unit u ON u.org_id=s.org_id AND u.id=s.filing_unit_id JOIN tax_pack_install i ON i.org_id=s.org_id AND i.id=s.pack_id JOIN tax_return_file f ON f.org_id=s.org_id AND f.snapshot_id=s.id WHERE s.org_id=$1 AND u.tenant_id=$2 AND s.id=$3 AND s.filing_unit_id=$4 AND s.reporting_period=$5 AND s.form_code=$6",vec![org.into(),ctx.tenant_id.as_str().into(),replay.as_str().into(),unit.into(),input.period.as_str().into(),input.form_code.as_str().into()]).await?
    } else {
        one(db,"SELECT i.id,i.pack_data_jcs,i.manifest_jcs,i.content_sha256,i.semver,l.period_end,l.id AS lock_id,u.jurisdiction_id,l.lock_status,l.rule_snapshot_hash,u.reporting_currency,CAST(u.reporting_exponent AS TEXT) AS exponent FROM tax_period_lock l JOIN tax_filing_unit u ON u.org_id=l.org_id AND u.id=l.filing_unit_id JOIN tax_pack_install i ON i.org_id=l.org_id AND i.content_sha256=l.pack_sha256 WHERE l.org_id=$1 AND u.tenant_id=$2 AND l.filing_unit_id=$3 AND l.reporting_period=$4",vec![org.into(),ctx.tenant_id.as_str().into(),unit.into(),input.period.as_str().into()]).await?
    };
    let pack_id = field(&pack, "id")?;
    let data: PackData = serde_json::from_str(field(&pack, "pack_data_jcs")?).map_err(missing)?;
    let manifest: Manifest =
        serde_json::from_str(field(&pack, "manifest_jcs")?).map_err(missing)?;
    let form = data
        .forms
        .get(&input.form_code)
        .ok_or_else(|| missing("unknown form"))?;
    let schema = data
        .schemas
        .get(&form.schema)
        .ok_or_else(|| missing("schema absent"))?;
    let currency = CurrencyCode::parse(field(&pack, "reporting_currency")?).map_err(missing)?;
    let (snapshot, batch) = if let Some(raw) = pack.get("input_snapshot_jcs") {
        if hex::encode(Sha256::digest(raw.as_bytes())) != field(&pack, "input_snapshot_sha256")? {
            return Err(missing("stored batch digest mismatch"));
        }
        let stored_batch =
            serde_json::from_str::<super::filing_batch::Batch>(raw).map_err(missing)?;
        if let Some(bundle) = bound {
            let meta = stored_batch.bound_meta.as_ref().ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.tax.return_binding_mismatch",
                    "stored snapshot has no recorded close_run_id bindings",
                )
                .with_status(409)
            })?;
            if meta.bound_close_run_ids != bundle.close_run_map() {
                return Err(ProblemDetails::from_code(
                    "aifina.tax.return_binding_mismatch",
                    "requested close_run_id bindings do not match stored snapshot",
                )
                .with_status(409));
            }
        }
        (raw.clone(), stored_batch)
    } else {
        let mut batch = super::filing_batch::prefetch(db, org, input, now, currency, form).await?;
        if let Some(bundle) = bound {
            let report =
                super::filing_bundle::verify_bundle_against_batch(bundle, &batch.rows, currency)?;
            if !report.is_complete() {
                return Err(report.to_problem());
            }
            batch.bound_meta = Some(BoundSnapshotMeta {
                schema_version: RETURN_INPUTS_SCHEMA_V2.to_owned(),
                origin: ReturnInputOrigin::BoundV2,
                input_bundle_sha256: bundle.bundle_sha256()?,
                bound_close_run_ids: bundle.close_run_map(),
                base_snapshot_id: bundle.base_snapshot_id.clone(),
            });
        }
        (canonicalize_jcs_string(&batch).map_err(missing)?, batch)
    };
    let stored_meta = batch.bound_meta.clone();
    let input_sha = hex::encode(Sha256::digest(snapshot.as_bytes()));
    let rule_snapshot_hash = field(&pack, "rule_snapshot_hash")?;
    // Idempotent retry after a lost response returns the single already persisted snapshot.
    if input.base_snapshot_id.is_none()
        && bound.is_some()
        && let Some(existing) = db
            .rows(
                "SELECT s.id,f.content_sha256 AS file_digest,CAST(s.cel_critical_refusal_count AS TEXT) AS refusals \
                 FROM tax_return_snapshot s \
                 JOIN tax_return_file f ON f.org_id=s.org_id AND f.snapshot_id=s.id \
                 WHERE s.org_id=$1 AND s.filing_unit_id=$2 AND s.reporting_period=$3 \
                 AND s.form_code=$4 AND s.input_snapshot_sha256=$5 AND s.rule_snapshot_hash=$6 \
                 LIMIT 1",
                vec![
                    org.into(),
                    unit.into(),
                    input.period.as_str().into(),
                    input.form_code.as_str().into(),
                    input_sha.as_str().into(),
                    rule_snapshot_hash.into(),
                ],
            )
            .await?
            .pop()
    {
        return Ok((
            ReturnReceipt {
                aggregate_id: TaxId::parse(field(&existing, "id")?).map_err(missing)?,
                outcome: if amount(&existing, "refusals")? == 0 {
                    "ReadyForSign"
                } else {
                    "CriticalRefused"
                }
                .into(),
                content_sha256: field(&existing, "file_digest")?.to_owned(),
            },
            stored_meta,
        ));
    }
    let mut aggregates = batch.aggregates(input, &data)?;
    let digest = manifest
        .wasm_module_sha256
        .as_deref()
        .or_else(|| data.parent.as_ref()?.component_digest.as_deref())
        .ok_or_else(|| missing("form requires a signed component"))?;
    let bytes = db
        .module(
            org,
            data.parent
                .as_ref()
                .map_or(pack_id, |p| p.install_id.as_str()),
        )
        .await?;
    let mut component = runner(&bytes, digest)?;
    let deltas = component.run_period_procedure(&form.procedure, &snapshot)?;
    let deltas: Vec<super::procedure::Delta> = serde_json::from_str(&deltas).map_err(missing)?;
    for delta in &deltas {
        delta.accumulate(&mut aggregates.tags, currency, &data)?;
    }
    let aggregates = Arc::new(aggregates);
    let batch = canonicalize_jcs_string(&serde_json::json!({"input":batch,"deltas":deltas}))
        .map_err(missing)?;
    let file = component.compile_return(
        &input.form_code,
        &form.version,
        &input.period,
        &aggregates
            .tags
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect::<Vec<_>>(),
        &batch,
    )?;
    validate(&form.schema, schema, &file)?;
    let id = TaxId::generate();
    let facts = BTreeMap::new();
    let mut findings = Vec::new();
    let exp = u8::try_from(amount(&pack, "exponent")?).map_err(missing)?;
    for (code, expr) in &form.controls {
        if !Predicate::compile(expr)
            .map_err(crate::domain::cel::RuleError::problem)?
            .evaluate(&facts, aggregates.clone(), exp, || {
                let live = input.base_snapshot_id.is_none().then(super::live_deadline);
                move || live.as_ref().is_some_and(cel::Interrupt::is_interrupted)
            })
            .map_err(crate::domain::cel::RuleError::problem)?
        {
            findings.push(code);
        }
    }
    let sha = hex::encode(Sha256::digest(&file));
    if let Some(replay) = &input.base_snapshot_id {
        if sha != field(&pack, "file_digest")?
            || amount(&pack, "refusals")? != i64::try_from(findings.len()).map_err(missing)?
        {
            return Err(missing("pinned return is not reproducible"));
        }
        return Ok((
            ReturnReceipt {
                aggregate_id: replay.clone(),
                outcome: if findings.is_empty() {
                    "ReadyForSign"
                } else {
                    "CriticalRefused"
                }
                .into(),
                content_sha256: sha,
            },
            stored_meta,
        ));
    }
    if findings.is_empty() {
        super::procedure::Procedure {
            input,
            code: &form.procedure,
            pack: &pack,
            currency,
            snapshot: &snapshot,
        }
        .persist(db, ctx, &deltas, now)
        .await?;
    }
    let pack_digest = field(&pack, "content_sha256")?;
    let overlays = data.parent.iter().map(|p| serde_json::json!({"packId":manifest.pack_id,"sha256":pack_digest,"baseSha256":p.digest})).collect::<Vec<_>>();
    let stale = !subscribed(db, org, &manifest.channel, now).await?;
    let mut snapshot_fields = vec![
        ("id", id.as_str().into()),
        ("org_id", org.into()),
        ("filing_unit_id", unit.into()),
        ("form_code", input.form_code.as_str().into()),
        ("reporting_period", input.period.as_str().into()),
        (
            "status",
            if findings.is_empty() {
                "READY_FOR_SIGN"
            } else {
                "REJECTED"
            }
            .into(),
        ),
        (
            "cel_critical_refusal_count",
            i64::try_from(findings.len()).map_err(missing)?.into(),
        ),
        ("pack_id", pack_id.into()),
        ("pack_sha256", field(&pack, "content_sha256")?.into()),
        ("rule_snapshot_hash", rule_snapshot_hash.into()),
        (
            "regional_overlays_jcs",
            canonicalize_jcs_string(&overlays).map_err(missing)?.into(),
        ),
        ("engine_version", env!("CARGO_PKG_VERSION").into()),
        (
            "xsd_sha256",
            hex::encode(Sha256::digest(schema.as_bytes())).into(),
        ),
        (
            "cel_rules_sha256",
            jcs_sha256_hex(&form.controls).map_err(missing)?.into(),
        ),
        ("knowledge_cutoff_at", now.into()),
        ("input_snapshot_sha256", input_sha.into()),
        ("input_snapshot_jcs", snapshot.into()),
        ("exported_stale_pack", Param::Bool(stale)),
    ];
    if let Some(bundle) = bound {
        if let Some(base) = &bundle.base_snapshot_id {
            snapshot_fields.push(("base_snapshot_id", base.as_str().into()));
        }
        snapshot_fields.push((
            "pinned_pack_sha256",
            bundle.pack_ref.pack_sha256.as_str().into(),
        ));
        if let Some(wasm_sha) = &bundle.pack_ref.wasm_module_sha256 {
            snapshot_fields.push(("calc_wasm_sha256", wasm_sha.as_str().into()));
        }
        if let Some(trace_sha) = &bundle.pack_ref.rule_trace_sha256 {
            snapshot_fields.push(("rule_trace_sha256", trace_sha.as_str().into()));
        }
    }
    insert(db, "tax_return_snapshot", snapshot_fields).await?;
    insert(
        db,
        "tax_return_file",
        vec![
            ("id", TaxId::generate().to_string().into()),
            ("org_id", org.into()),
            ("snapshot_id", id.as_str().into()),
            ("encoding", "binary".into()),
            ("content_sha256", sha.as_str().into()),
            ("payload", Param::Bytes(file)),
        ],
    )
    .await?;
    for code in &findings {
        insert(
            db,
            "tax_control_finding",
            vec![
                ("id", TaxId::generate().to_string().into()),
                ("org_id", org.into()),
                ("snapshot_id", id.as_str().into()),
                ("rule_code", code.as_str().into()),
                ("severity", "CRITICAL".into()),
                ("detail", "signed control failed".into()),
            ],
        )
        .await?;
    }
    Ok((
        ReturnReceipt {
            aggregate_id: id,
            outcome: if findings.is_empty() {
                "ReadyForSign"
            } else {
                "CriticalRefused"
            }
            .into(),
            content_sha256: sha,
        },
        stored_meta,
    ))
}
