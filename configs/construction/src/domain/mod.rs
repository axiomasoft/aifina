//! Jurisdiction-neutral construction accounting domain modules.

use aifina_core::{CurrencyCode, Money, MoneyError, ProblemDetails};
use serde::{Deserialize, Serialize};

/// Stage acceptance acts, disputed volume isolation, and tax WIP release.
pub mod acceptance;
/// Long-term contract progress recognition, expected-loss provision, and machinery allocation.
pub mod progress;
/// Guarantee retainage lifecycle and four statutory settlement outcomes.
pub mod retainage;
/// Customer-supplied tolling inventory over `aifina-stock` and `OffBalanceBridge`.
pub mod tolling;

#[cfg(test)]
mod tests;

/// Party role on a construction contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ContractRole {
    /// General contractor.
    GeneralContractor,
    /// Subcontractor.
    Subcontractor,
    /// Project owner / developer.
    Developer,
}

/// Legal signing mode of a stage acceptance act.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AcceptanceKind {
    /// Bilateral signed act.
    #[serde(rename = "BILATERAL")]
    Bilateral,
    /// Partial acceptance with disagreement protocol.
    #[serde(rename = "PARTIAL_WITH_PROTOCOL")]
    PartialWithProtocol,
    /// Unilateral statutory acceptance.
    #[serde(rename = "UNILATERAL_753_4")]
    UnilateralStatutory,
}

pub(crate) fn err(code: &str, status: u16, detail: &str, hint: Option<&str>) -> ProblemDetails {
    let p = ProblemDetails::from_code(code, detail).with_status(status);
    hint.map_or(p.clone(), |h| p.with_hint(h))
}
pub(crate) fn bad(detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.construction.invalid_input", detail).with_status(422)
}
pub(crate) fn me(e: MoneyError) -> ProblemDetails {
    bad(e.to_string())
}
pub(crate) fn money(minor: i64, cur: CurrencyCode) -> Result<Money, ProblemDetails> {
    Money::new(minor, cur).map_err(me)
}
pub(crate) fn same_cur(cur: CurrencyCode, ms: &[Money]) -> Result<(), ProblemDetails> {
    if ms.iter().all(|m| m.currency == cur) {
        return Ok(());
    }
    let h = Some("Use one contract currency.");
    Err(err(
        "aifina.construction.currency_mismatch",
        422,
        "currency mismatch",
        h,
    ))
}
