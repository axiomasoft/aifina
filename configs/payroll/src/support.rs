//! Shared pack-query and validation helpers for `configs/payroll` coordinators.

use std::collections::BTreeMap;

use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_tax::{
    adapters::dispatch::PackHost,
    domain::pack::{Manifest, PackData},
    ports::{CountryTaxPackRunner, Param, TaxStorePort},
};
use serde::de::DeserializeOwned;
use serde_json::Value;

pub(crate) type Row = BTreeMap<String, String>;

pub(crate) fn invalid(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.tax.invalid_context", e.to_string()).with_status(422)
}

pub(crate) fn conflict(e: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.tax.conflict", e).with_status(409)
}

pub(crate) fn forbidden() -> ProblemDetails {
    ProblemDetails::from_code("aifina.authz.access_denied", "access denied").with_status(403)
}

pub(crate) fn bad_pack(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.tax.invalid_pack_data", detail.to_string()).with_status(422)
}

pub(crate) fn parse<T: DeserializeOwned>(s: &str) -> Result<T, ProblemDetails> {
    serde_json::from_str(s).map_err(invalid)
}

pub(crate) fn field<'a>(row: &'a Row, k: &str) -> Result<&'a str, ProblemDetails> {
    row.get(k).map(String::as_str).ok_or_else(|| invalid(k))
}

pub(crate) fn number(row: &Row, k: &str) -> Result<i64, ProblemDetails> {
    field(row, k)?.parse().map_err(invalid)
}

pub(crate) async fn one(
    db: &mut impl TaxStorePort,
    sql: &str,
    args: Vec<Param>,
) -> Result<Row, ProblemDetails> {
    let mut rows = db.rows(sql, args).await?;
    if rows.len() != 1 {
        return Err(invalid("expected one scoped record"));
    }
    rows.pop().ok_or_else(|| invalid("missing record"))
}

pub(crate) struct Installed {
    pub(crate) id: String,
    pub(crate) manifest: Manifest,
    pub(crate) data: PackData,
}

impl Installed {
    pub(crate) fn read(row: &Row) -> Result<Self, ProblemDetails> {
        Ok(Self {
            id: field(row, "pack_id")?.into(),
            manifest: parse(field(row, "manifest_jcs")?)?,
            data: parse(field(row, "pack_data_jcs")?)?,
        })
    }

    pub(crate) async fn run_deltas(
        &self,
        db: &mut impl TaxStorePort,
        host: &impl PackHost,
        ctx: &TenantCtx,
        now: i64,
        procedure: &str,
        mut batch: Value,
    ) -> Result<String, ProblemDetails> {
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
