//! Read a deployment-managed snapshot for the exact organization, payee and payment date.
use crate::engines::bank::ru_preflight_checks::{Destination, RegistryEvidence};
use aifina_core::{BusinessDate, OrgId, PartyId, ProblemDetails, TenantCtx};
use aifina_ports::ValidatedPaymentOrder58n;
use aifina_treasury::payments::commands::preflight_draft;
use serde::Deserialize;
use std::path::Path;

#[derive(Deserialize)]
struct BankAccount {
    account: String,
    bic: String,
}
impl BankAccount {
    fn destination(&self) -> Destination<'_> {
        Destination {
            account: &self.account,
            bic: &self.bic,
        }
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum TaxpayerStatus {
    NotApplicable,
    Active,
    Inactive,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Snapshot {
    org_id: OrgId,
    payee_id: PartyId,
    payment_date: BusinessDate,
    observed_at_ms: i64,
    valid_until_ms: i64,
    account_blocked: bool,
    red_risk: bool,
    npd_status: TaxpayerStatus,
    active_inn: Option<String>,
    active_bic: Option<String>,
    owned: BankAccount,
    registered: Option<BankAccount>,
    confirmed: Option<BankAccount>,
}

pub(crate) fn check(
    root: &Path,
    ctx: &TenantCtx,
    payee: &PartyId,
    order: &ValidatedPaymentOrder58n,
    now: i64,
) -> Result<(), ProblemDetails> {
    let denied = || {
        aifina_core::problem_from_code(
            "aifina.bank.payment_58n_invalid",
            "missing, expired or adverse payee preflight evidence",
        )
    };
    let path = root
        .join(ctx.org_id.as_str())
        .join(payee.as_str())
        .join(format!("{}.json", order.document_date));
    let bytes = std::fs::read(path).map_err(|_| denied())?;
    let facts: Snapshot = serde_json::from_slice(&bytes).map_err(|_| denied())?;
    if facts.payment_date != order.document_date
        || !(facts.observed_at_ms..facts.valid_until_ms).contains(&now)
        || facts.account_blocked
        || facts.red_risk
        || matches!(facts.npd_status, TaxpayerStatus::Inactive)
    {
        return Err(denied());
    }
    preflight_draft(
        &ctx.org_id,
        payee,
        order,
        &RegistryEvidence {
            org: &facts.org_id,
            payee: &facts.payee_id,
            active_inn: facts.active_inn.as_deref(),
            active_bic: facts.active_bic.as_deref(),
            owned: facts.owned.destination(),
            registered: facts.registered.as_ref().map(BankAccount::destination),
            confirmed: facts.confirmed.as_ref().map(BankAccount::destination),
        },
    )?;
    Ok(())
}
