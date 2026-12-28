//! Generic transaction-bound VAT / tax book dispatch helpers over [`DualDbSqlTx`].

use aifina_core::{OrgId, ProblemDetails, TenantCtx};
use aifina_ports::sql::DualDbSqlTx;

/// Maps VAT / tax book command keys (`<pack>.vat.<op>`) to required authz abilities.
#[must_use]
pub fn vat_command_ability(cmd: &str) -> Option<&'static str> {
    let (_, op) = cmd.split_once('.')?;
    match op {
        "vat.advance.open"
        | "vat.advance.clear"
        | "vat.purchase_book.claim"
        | "vat.sales_book.record"
        | "vat.separate_prop.record" => Some("tax.calculation.run"),
        _ => None,
    }
}

/// Maps VAT / tax book query views (`<pack>.vat.<view>`) to required authz abilities.
#[must_use]
pub fn vat_query_ability(view: &str) -> Option<&'static str> {
    let (_, op) = view.split_once('.')?;
    match op {
        "vat.invoice" | "vat.purchase_book" | "vat.sales_book" | "vat.advance_ledger"
        | "vat.deduction_cap" | "vat.separate_prop" => Some("tax.register.read"),
        _ => None,
    }
}

/// Verifies organization scope on a [`DualDbSqlTx`] transaction before running VAT commands.
pub async fn verify_vat_org(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    expected_org: &OrgId,
) -> Result<(), ProblemDetails> {
    if &ctx.org_id != expected_org {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "organization mismatch",
        )
        .with_status(403));
    }
    db.verify_org(ctx).await
}
