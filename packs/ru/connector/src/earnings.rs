//! Resolve the signed installation and contract on the admitted writer connection.
pub mod accrual;
mod history;
mod tariff;
use crate::{bad_pack, sedo::conflict};
use aifina_config_payroll::application::earnings::{EarningsPlan, Snapshot, calculate};
use aifina_core::{CurrencyCode, ProblemDetails, TenantCtx};
use aifina_tax::{adapters::dispatch::verify_org, domain::pack::PackData, ports::TaxStorePort};

use aifina_ports::ports::payroll::HrEmploymentRecord;

/// Assemble the dated earnings effects from the verified snapshot and pinned installation.
pub async fn plan(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    s: &Snapshot<'_>,
    expected: Option<[u8; 32]>,
) -> Result<EarningsPlan, ProblemDetails> {
    let (data, digest) = active(db, ctx, s.employment, s.currency).await?;
    if expected.is_some_and(|v| v != digest) {
        return Err(conflict("payroll pack changed"));
    }
    calculate(s, &data.catalog_attrs, digest)
}

async fn active(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    e: &HrEmploymentRecord,
    currency: CurrencyCode,
) -> Result<(PackData, [u8; 32]), ProblemDetails> {
    verify_org(db, ctx).await?;
    let direction = e.direction_id.as_str();
    let scope = &ctx.visible_direction_ids;
    let visible = scope == "*" || scope.split(',').any(|v| v == direction);
    if !ctx.read_sensitive || !visible {
        return Err(crate::tks::approval::forbidden());
    }
    let args = [
        ctx.tenant_id.as_str(),
        ctx.org_id.as_str(),
        e.id.as_str(),
        e.person_id.as_str(),
        direction,
        currency.as_str(),
    ];
    let rows = db
        .rows(
            include_str!("earnings/active_policy.sql"),
            args.into_iter().map(Into::into).collect(),
        )
        .await?;
    let [row] = rows.as_slice() else {
        return Err(conflict("expected one active payroll pack"));
    };
    let field = |key| row.get(key).ok_or_else(|| bad_pack(key));
    let mut digest = [0; 32];
    hex::decode_to_slice(field("content_sha256")?, &mut digest).map_err(bad_pack)?;
    let data: PackData = serde_json::from_str(field("pack_data_jcs")?).map_err(bad_pack)?;
    Ok((data, digest))
}
