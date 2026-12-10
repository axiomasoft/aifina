//! Transactional `payroll.statutory.compile` coordinator (`6-НДФЛ`, `РСВ 5.08`, `ПСВ`, `ЕФС-1`).

pub mod precheck;
pub mod prefetch;
#[cfg(test)]
mod smoke;

use std::collections::BTreeSet;

pub use aifina_pack_ru_wasm::compile_return_xml;

use aifina_core::{
    ProblemDetails, TaxId, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex, scan_json_strict,
};
use aifina_tax::{
    adapters::dispatch::{PackHost, verify_org},
    domain::pack::{Manifest, PackData},
    ports::{CountryTaxPackRunner, Param, TaxStorePort},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::usn::{invalid, one};

/// Command key registered in `tks::submission_orchestrator` for both PG 19 and SQLite.
pub const COMPILE: &str = "payroll.statutory.compile";
/// Required RBAC ability for statutory payroll return compilation.
pub const ABILITY: &str = "payroll.run.calculate";

macro_rules! p {
    ($($v:expr),* $(,)?) => { vec![$(Param::from($v)),*] };
}

/// Input payload for `payroll.statutory.compile` (zero raw PII on wire).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompileRequest {
    /// Scoped `tax_filing_unit.id`.
    pub filing_unit_id: TaxId,
    /// Statutory form code (`1151100`, `1151111`, `1151162`, or `EFS_1`).
    pub form_code: String,
    /// Reporting period (`2026`, `2026-11`, etc.).
    pub period: String,
    /// Organization INN.
    pub inn: String,
    /// Organization KPP.
    pub kpp: String,
    /// Optional OKTMO (required for `1151100` and `1151111`).
    #[serde(default)]
    pub oktmo: Option<String>,
    /// Optional 6-NDFL quarter prefix (defaults to `34`).
    #[serde(default)]
    pub quarter_prefix: Option<String>,
    /// Optional SFR registration number (required for `EFS_1`).
    #[serde(default)]
    pub sfr_reg_num: Option<String>,
    /// Optional RSV Appendix 3.1 SME profile-income evidence.
    #[serde(default)]
    pub appendix3_1: Option<Value>,
    /// Optional EFS-1 Section 2 injury tariff parameters.
    #[serde(default)]
    pub section_2: Option<Value>,
}

async fn require_zup_full(db: &mut impl TaxStorePort, org: &str) -> Result<(), ProblemDetails> {
    let sql = "SELECT CAST(value AS TEXT) AS raw FROM org_setting WHERE org_id=$1 AND key='payroll.engine_mode'";
    let rows = db.rows(sql, p![org]).await?;
    let full = rows
        .first()
        .and_then(|r| serde_json::from_str::<Value>(r.get("raw")?).ok())
        .is_some_and(|v| v["mode"] == "ZUP_FULL");
    if !full {
        return Err(ProblemDetails::from_code(
            "aifina.payroll.m1_retro_forbidden",
            "ERR_PAY_M1_RETRO_FORBIDDEN: ZUP_FULL required",
        )
        .with_status(422));
    }
    Ok(())
}

/// Executes `payroll.statutory.compile` inside the caller's open transaction.
pub async fn compile(
    db: &mut impl TaxStorePort,
    host: &impl PackHost,
    ctx: &TenantCtx,
    raw: &str,
    now_ms: i64,
) -> Result<String, ProblemDetails> {
    if !ctx.read_sensitive || ctx.visible_direction_ids != "*" {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "statutory compilation requires read_sensitive and full direction scope",
        )
        .with_status(403));
    }
    verify_org(db, ctx).await?;
    let (org, ten) = (ctx.org_id.as_str(), ctx.tenant_id.as_str());
    require_zup_full(db, org).await?;
    scan_json_strict(raw.as_bytes()).map_err(invalid)?;
    let req: CompileRequest = serde_json::from_str(raw).map_err(invalid)?;
    let unit = req.filing_unit_id.as_str();
    db.lock(org, unit).await?;
    one(
        db,
        "SELECT id FROM tax_filing_unit WHERE org_id=$1 AND tenant_id=$2 AND id=$3",
        p![org, ten, unit],
    )
    .await?;

    let pack_sql = "SELECT id,content_sha256,manifest_jcs,pack_data_jcs FROM tax_pack_install WHERE tenant_id=$1 AND org_id=$2 AND status='ACTIVE' AND installed_at_ms<=$3 AND module_bytes IS NOT NULL ORDER BY installed_at_ms DESC,id DESC";
    let mut selected = None;
    for row in db.rows(pack_sql, p![ten, org, now_ms]).await? {
        let data: PackData = serde_json::from_str(&row["pack_data_jcs"]).map_err(invalid)?;
        if data.forms.contains_key(&req.form_code)
            && data
                .catalog_attrs
                .get("payroll_statutory_ks_rules")
                .is_some_and(|m| m.contains_key(&req.form_code))
        {
            let manifest: Manifest = serde_json::from_str(&row["manifest_jcs"]).map_err(invalid)?;
            selected = Some((
                row["id"].clone(),
                row["content_sha256"].clone(),
                manifest,
                data,
            ));
            break;
        }
    }
    let (pack_id, pack_sha, manifest, data) =
        selected.ok_or_else(|| invalid("missing active signed pack for statutory form"))?;
    let form = data
        .forms
        .get(&req.form_code)
        .ok_or_else(|| invalid("unknown form"))?;
    let xsd = data
        .schemas
        .get(&form.schema)
        .ok_or_else(|| invalid("missing pinned XSD"))?;
    let ks_rules: Vec<Value> = serde_json::from_str(
        data.catalog_attrs
            .get("payroll_statutory_ks_rules")
            .and_then(|m| m.get(&req.form_code))
            .and_then(|m| m.get("rules"))
            .ok_or_else(|| invalid("missing signed KsRuleAst rules"))?,
    )
    .map_err(invalid)?;
    let wasm_digest = manifest
        .wasm_module_sha256
        .as_deref()
        .ok_or_else(|| invalid("missing wasm digest"))?;

    let pref = prefetch::load_form(db, ctx, &req, &data, now_ms).await?;
    let module_bytes = db.module(org, &pack_id).await?;
    let mut runner = host.component(&module_bytes, wasm_digest, org, now_ms)?;
    let wasm_jcs = canonicalize_jcs_string(&pref.wasm_input).map_err(invalid)?;
    let xml = runner.compile_return(&req.form_code, &form.version, &req.period, &[], &wasm_jcs)?;
    host.validate(&form.schema, xsd, &xml)?;

    let (findings, cel_failed, critical) = precheck::evaluate_ks_and_cel(
        &mut runner,
        &req.form_code,
        &ks_rules,
        &pref.ks_context,
        &form.controls,
        &pref.cel_facts,
    )?;

    let snap_id = TaxId::generate();
    let (status, outcome) = if critical == 0 {
        ("READY_FOR_SIGN", "ReadyForSign")
    } else {
        ("REJECTED", "CriticalRefused")
    };
    let pii_free = canonicalize_jcs_string(&pref.pii_free_snapshot).map_err(invalid)?;
    let xml_sha = hex::encode(Sha256::digest(&xml));
    let enc = if req.form_code == "EFS_1" {
        "UTF-8"
    } else {
        "windows-1251"
    };
    let snap_sql = "INSERT INTO tax_return_snapshot (id,org_id,filing_unit_id,form_code,reporting_period,status,cel_critical_refusal_count,pack_id,pack_sha256,rule_snapshot_hash,regional_overlays_jcs,engine_version,xsd_sha256,cel_rules_sha256,knowledge_cutoff_at,input_snapshot_jcs,input_snapshot_sha256,exported_stale_pack) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,'[]',$11,$12,$13,$14,$15,$16,$17)";
    let mut snap_args = p![
        snap_id.as_str(),
        org,
        unit,
        req.form_code.as_str(),
        req.period.as_str(),
        status,
        critical,
        pack_id.as_str(),
        pack_sha.as_str(),
        jcs_sha256_hex(&ks_rules).map_err(invalid)?,
        env!("CARGO_PKG_VERSION"),
        hex::encode(Sha256::digest(xsd.as_bytes())),
        jcs_sha256_hex(&form.controls).map_err(invalid)?,
        now_ms,
        pii_free.as_str(),
        hex::encode(Sha256::digest(pii_free.as_bytes())),
    ];
    snap_args.push(Param::Bool(false));
    db.execute(snap_sql, snap_args).await?;
    let mut file_args = p![
        TaxId::generate().to_string(),
        org,
        snap_id.as_str(),
        enc,
        xml_sha.as_str()
    ];
    file_args.push(Param::Bytes(xml));
    db.execute("INSERT INTO tax_return_file (id,org_id,snapshot_id,encoding,content_sha256,payload) VALUES ($1,$2,$3,$4,$5,$6)", file_args).await?;

    let mut seen = BTreeSet::new();
    let f_sql = "INSERT INTO tax_control_finding (id,org_id,snapshot_id,rule_code,severity,detail) VALUES ($1,$2,$3,$4,$5,$6)";
    for f in &findings {
        seen.insert(f.ks_id.clone());
        let sev = if f.severity == "critical_refusal" {
            "CRITICAL"
        } else {
            "WARNING"
        };
        db.execute(
            f_sql,
            p![
                TaxId::generate().to_string(),
                org,
                snap_id.as_str(),
                f.ks_id.as_str(),
                sev,
                f.message_ru.as_str()
            ],
        )
        .await?;
    }
    for code in &cel_failed {
        if seen.insert(code.clone()) {
            db.execute(
                f_sql,
                p![
                    TaxId::generate().to_string(),
                    org,
                    snap_id.as_str(),
                    code.as_str(),
                    "CRITICAL",
                    "signed CEL control failed"
                ],
            )
            .await?;
        }
    }
    canonicalize_jcs_string(&json!({
        "aggregateId": snap_id, "auditId": pref.audit_id, "contentSha256": xml_sha,
        "criticalRefusalCount": critical, "formCode": req.form_code, "outcome": outcome,
        "reportingPeriod": req.period, "status": status,
    }))
    .map_err(invalid)
}

/// Maps a persisted `CriticalRefused` compilation receipt to HTTP `422 aifina.tax.ks_critical_refusal`.
pub fn check_receipt(raw: &str) -> Result<(), ProblemDetails> {
    let v: Value = serde_json::from_str(raw).map_err(invalid)?;
    if v.get("outcome").and_then(Value::as_str) == Some("CriticalRefused") {
        return Err(ProblemDetails::from_code(
            "aifina.tax.ks_critical_refusal",
            "critical statutory control ratio refusal recorded",
        )
        .with_status(422));
    }
    Ok(())
}
