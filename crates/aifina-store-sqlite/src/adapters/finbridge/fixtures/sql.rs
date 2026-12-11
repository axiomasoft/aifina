//! Accounting evidence used by both signed settlement hosts.
/// Deduction and credit-note register rows by source fact.
pub const CREDIT_REGISTER: &str = include_str!("sql/credit_register.sql");
/// Credit-note totals by accounting book.
pub const CREDIT_TOTALS: &str = include_str!("sql/credit_totals.sql");
/// Posting input for the independent bank discrepancy.
pub const DISCREPANCY_FIXTURE: &str = include_str!("sql/discrepancy_fixture.sql");
/// Sealed debit/credit pairs for a signed source fact.
pub const EXPOSURE_PAIRS: &str = include_str!("sql/exposure_pairs.sql");
/// July cash documents for the recognition scenarios.
pub const JULY_CASH: &str = include_str!("sql/july_cash.sql");
/// Sales book entries for a reclassified advance.
pub const RECLASSIFIED_SALE: &str = include_str!("sql/reclassified_sale.sql");
/// Store query for the monetary spot balance.
pub const SPOT_BALANCE: &str = include_str!("../../../../sql/fx_revaluation/spot_balance.sql");
