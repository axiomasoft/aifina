//! Statement presentation from exact ledger amounts and contractual principal.

pub mod net_reclassifier;
pub mod thousand_rub_balancer;

pub use net_reclassifier::{BalancePresentation, MaturitySplit, PresentedBalance};
pub use thousand_rub_balancer::{
    BalanceLine, BalancedStatement, balance_equity, balance_statement,
};

#[cfg(test)]
fn rub(minor: i64) -> aifina_core::Money {
    aifina_core::Money {
        minor,
        currency: aifina_core::CurrencyCode::RUB,
    }
}
