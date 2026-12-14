//! Country-specific commands running on the caller's existing tax transaction.
pub mod asset_quarter;
mod book;
mod cash;
mod lot;
mod onboarding;
mod supersession;
mod thresholds;
mod vat_cut;
pub use cash::{SelectedCash, commit_selected_cash};
pub use vat_cut::UsnStore;

use aifina_core::{ProblemDetails, TaxId, TenantCtx, canonicalize_jcs_string};
use aifina_tax::{
    adapters::dispatch::{self, PackHost},
    domain::pack::{Manifest, PackData},
    ports::{CountryTaxPackRunner, Param, TaxStorePort},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::collections::BTreeMap;

type Row = BTreeMap<String, String>;
type Result<T> = std::result::Result<T, ProblemDetails>;
const RECORD: &str = "tax.usn.record_lot_event";
const BOOK: &str = "tax.usn.kudir";

/// Required command ability, including the universal tax operations.
pub fn command_ability(key: &str) -> Option<&'static str> {
    if key == RECORD {
        Some("tax.calculation.run")
    } else {
        dispatch::command_ability(key)
    }
}
/// Required view ability on both transports.
pub fn query_ability(key: &str) -> Option<&'static str> {
    if key == BOOK {
        Some("tax.register.read")
    } else {
        dispatch::query_ability(key)
    }
}
pub(crate) fn invalid(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.tax.invalid_context", e.to_string()).with_status(422)
}
pub(crate) fn conflict(e: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.tax.conflict", e).with_status(409)
}
pub(crate) fn parse<T: DeserializeOwned>(s: &str) -> Result<T> {
    serde_json::from_str(s).map_err(invalid)
}
pub(crate) fn field<'a>(row: &'a Row, k: &str) -> Result<&'a str> {
    row.get(k).map(String::as_str).ok_or_else(|| invalid(k))
}
pub(crate) fn number(row: &Row, k: &str) -> Result<i64> {
    field(row, k)?.parse().map_err(invalid)
}
pub(crate) async fn one(db: &mut impl TaxStorePort, sql: &str, args: Vec<Param>) -> Result<Row> {
    let mut rows = db.rows(sql, args).await?;
    if rows.len() != 1 {
        return Err(invalid("expected one scoped record"));
    }
    rows.pop().ok_or_else(|| invalid("missing record"))
}
fn receipt(id: &str) -> Result<String> {
    canonicalize_jcs_string(&json!({"aggregateId":id})).map_err(invalid)
}
pub(crate) fn mode(code: &str) -> Option<&'static str> {
    match code.strip_suffix("_2027").unwrap_or(code) {
        "ru_usn_vat_5" => Some("USN_VAT_5"),
        "ru_usn_vat_7" => Some("USN_VAT_7"),
        "ru_usn_vat_general" => Some("GENERAL_22"),
        "ru_usn_vat_exempt" => Some("EXEMPT_145"),
        _ => None,
    }
}
// Loss is an assessment outcome. Until the filing unit changes, signed
// settlements and refunds still use its installed terms as the pack input.
pub(crate) fn assessment_mode<'a>(active: &'a str, installed: &'a str) -> &'a str {
    if active == "OSNO" { installed } else { active }
}
pub(crate) struct Installed {
    id: String,
    manifest: Manifest,
    data: PackData,
}
impl Installed {
    pub(crate) fn read(row: &Row) -> Result<Self> {
        Ok(Self {
            id: field(row, "pack_id")?.into(),
            manifest: parse(field(row, "manifest_jcs")?)?,
            data: parse(field(row, "pack_data_jcs")?)?,
        })
    }
    async fn run<T: DeserializeOwned>(
        &self,
        db: &mut impl TaxStorePort,
        host: &impl PackHost,
        ctx: &TenantCtx,
        now: i64,
        procedure: &str,
        batch: Value,
    ) -> Result<Vec<T>> {
        let deltas = self
            .run_deltas(db, host, ctx, now, procedure, batch)
            .await?;
        #[derive(Deserialize)]
        struct Delta {
            metadata: String,
        }
        parse::<Vec<Delta>>(&deltas)?
            .into_iter()
            .map(|d| parse(&d.metadata))
            .collect()
    }
    pub(crate) async fn run_deltas(
        &self,
        db: &mut impl TaxStorePort,
        host: &impl PackHost,
        ctx: &TenantCtx,
        now: i64,
        procedure: &str,
        mut batch: Value,
    ) -> Result<String> {
        let digest = self
            .manifest
            .wasm_module_sha256
            .as_deref()
            .ok_or_else(|| invalid("missing component digest"))?;
        let bytes = db.module(ctx.org_id.as_str(), &self.id).await?;
        let mut runner = host.component(&bytes, digest, ctx.org_id.as_str(), now)?;
        batch["catalog_attrs"] = serde_json::to_value(&self.data.catalog_attrs).map_err(invalid)?;
        runner.run_period_procedure(
            procedure,
            &canonicalize_jcs_string(&batch).map_err(invalid)?,
        )
    }
}

/// Dispatch under the verified role and the store-owned writer/receipt boundary.
pub async fn command(
    db: &mut impl UsnStore,
    host: &impl PackHost,
    ctx: &TenantCtx,
    key: &str,
    payload: &str,
    idem: &str,
    now: i64,
) -> Result<String> {
    match key {
        RECORD => {
            dispatch::verify_org(db, ctx).await?;
            return lot::record(db, host, ctx, parse(payload)?, now).await;
        }
        "tax.provision_filing_unit" => {
            dispatch::verify_org(db, ctx).await?;
            if let Some(result) =
                onboarding::provision(db, host, ctx, &parse(payload)?, now).await?
            {
                return Ok(result);
            }
        }
        "tax.commit" => {
            dispatch::verify_org(db, ctx).await?;
            if let Some(result) =
                cash::commit(db, host, ctx, parse(payload)?, None, idem, now).await?
            {
                return Ok(result);
            }
        }
        _ => {}
    }
    dispatch::command(db, host, ctx, key, payload, idem, now).await
}
/// Read immutable book rows through the store's semantic query transaction.
pub async fn query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    key: &str,
    filters: &str,
    now: i64,
) -> Result<String> {
    match key {
        BOOK => {
            dispatch::verify_org(db, ctx).await?;
            book::read(db, ctx, parse(filters)?).await
        }
        "tax.evaluate_thresholds" => {
            dispatch::verify_org(db, ctx).await?;
            let date = aifina_tax::adapters::thresholds::as_of(filters)?;
            thresholds::historical(db, ctx, date).await
        }
        _ => dispatch::query(db, ctx, key, filters, now).await,
    }
}

async fn open_period(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    unit: &TaxId,
    date: &str,
) -> Result<Row> {
    let row=one(db,"SELECT p.reporting_period,CAST(p.period_end AS TEXT) AS period_end,p.lock_status,p.pack_sha256,p.rule_snapshot_hash FROM tax_period_lock p JOIN tax_filing_unit u ON u.org_id=p.org_id AND u.id=p.filing_unit_id WHERE p.org_id=$1 AND u.tenant_id=$2 AND p.filing_unit_id=$3 AND p.period_start<=$4 AND p.period_end>=$4",
        vec![ctx.org_id.as_str().into(),ctx.tenant_id.as_str().into(),unit.as_str().into(),date.into()]).await?;
    if field(&row, "lock_status")? != "OPEN" {
        return Err(ProblemDetails::from_code(
            "aifina.tax.period_locked",
            "filing period is closed",
        )
        .with_status(409));
    }
    Ok(row)
}

async fn dated_pack(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    unit: &TaxId,
    date: &str,
    now: i64,
) -> Result<Row> {
    one(db,"SELECT i.id AS pack_id,i.pack_data_jcs,i.manifest_jcs,i.content_sha256,r.code,u.reporting_currency FROM tax_filing_unit u JOIN tax_regime r ON r.org_id=u.org_id AND r.id=u.regime_id JOIN tax_pack_install i ON i.org_id=u.org_id AND i.tenant_id=u.tenant_id AND i.id=r.pack_install_id WHERE u.org_id=$1 AND u.tenant_id=$2 AND u.id=$3 AND u.effective_from<=$4 AND (u.effective_to IS NULL OR u.effective_to>$4) AND u.recorded_at_ms<=$5 AND (u.superseded_at_ms IS NULL OR u.superseded_at_ms>$5 OR u.effective_to IS NOT NULL)",vec![ctx.org_id.as_str().into(),ctx.tenant_id.as_str().into(),unit.as_str().into(),date.into(),now.into()]).await
}
