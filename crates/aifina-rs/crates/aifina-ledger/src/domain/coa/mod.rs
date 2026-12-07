//! Chart of Accounts domain rules, profile validation, `I1a + I1b` validator, and `000.OB` bridge.

pub mod account_policy_validator;
pub mod off_balance_bridge;
pub mod profile;
pub mod settlement_balance;
pub mod types;

pub use account_policy_validator::{
    AccountPolicyValidator, CorrespondencePair, ValidatedEntrySummary,
};
pub use off_balance_bridge::{BRIDGE_ACCOUNT_CODE, OffBalanceBridge};
pub use profile::{
    CoaProfile, CoaProfileAccount, CoaProfileRecord, MGMT_BASELINE_PROFILE_JCS, NewAccountIdentity,
    PreparedCoaAccount, ValidatedCoaProfile,
};
pub use settlement_balance::{
    ContractAccountBalance, ContractSettlementLine, CurrencySettlementTotals,
    ExpandedSettlementReport,
};
pub use types::{
    AccountClass, AccountKind, AccountVersion, BookScope, FxRevalMode, LegInput, LegSide,
    ReportingRole,
};
