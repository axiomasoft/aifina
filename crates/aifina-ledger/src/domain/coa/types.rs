//! Core strongly-typed Chart of Accounts domain primitives (`#![forbid(unsafe_code)]`, 0 country tokens).

use std::collections::BTreeMap;
use std::fmt;

use aifina_core::{
    AccountId, Money, PrefixedUlid, ProblemDetails, domain::temporal::ValidInterval,
};
use serde::{Deserialize, Serialize};

use crate::domain::dimensions::{ExtraDimTypeCode, HotDimensionSlots, SubkontoSchema};

/// Book scope partitioning account codes across statutory, IFRS, and management books.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum BookScope {
    /// Statutory financial reporting book.
    #[serde(rename = "RSBU")]
    Rsbu,
    /// Management accounting book.
    #[serde(rename = "MGMT")]
    Mgmt,
    /// Management consolidation elimination book.
    #[serde(rename = "MGMT_ELIM")]
    MgmtElim,
    /// Standalone IFRS reporting book.
    #[serde(rename = "IFRS")]
    Ifrs,
    /// Dedicated IFRS 10 consolidation elimination book (leaves statutory books untouched).
    #[serde(rename = "IFRS_ELIMINATION")]
    IfrsElimination,
    /// Account identity shared across books.
    #[serde(rename = "SHARED")]
    Shared,
}

impl BookScope {
    /// Canonical database and wire code.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rsbu => "RSBU",
            Self::Mgmt => "MGMT",
            Self::MgmtElim => "MGMT_ELIM",
            Self::Ifrs => "IFRS",
            Self::IfrsElimination => "IFRS_ELIMINATION",
            Self::Shared => "SHARED",
        }
    }

    /// Parses a book scope string.
    pub fn parse(raw: &str) -> Result<Self, ProblemDetails> {
        match raw {
            "RSBU" => Ok(Self::Rsbu),
            "MGMT" => Ok(Self::Mgmt),
            "MGMT_ELIM" => Ok(Self::MgmtElim),
            "IFRS" => Ok(Self::Ifrs),
            "IFRS_ELIMINATION" => Ok(Self::IfrsElimination),
            "SHARED" => Ok(Self::Shared),
            other => Err(ProblemDetails::from_code(
                "aifina.ledger.invalid_book_scope",
                format!("unknown book_scope `{other}`"),
            )
            .with_status(422)),
        }
    }

    /// Returns true if this book is an isolated consolidation elimination book.
    #[must_use]
    pub const fn is_elimination(self) -> bool {
        matches!(self, Self::MgmtElim | Self::IfrsElimination)
    }

    /// Returns true if an account in `self` may be posted into an entry of `entry_book`.
    #[must_use]
    pub const fn compatible_with_entry_book(self, entry_book: Self) -> bool {
        matches!(self, Self::Shared)
            || matches!(
                (self, entry_book),
                (Self::Rsbu, Self::Rsbu)
                    | (Self::Mgmt, Self::Mgmt)
                    | (Self::MgmtElim, Self::MgmtElim)
                    | (Self::Ifrs, Self::Ifrs)
                    | (Self::IfrsElimination, Self::IfrsElimination)
            )
    }
}

impl fmt::Display for BookScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Partitioning class separating balance-sheet (`I1a`) and off-balance (`I1b`) legs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountClass {
    /// On-balance-sheet accounts governed by `I1a`.
    Balance,
    /// Off-balance-sheet accounts and technical bridge governed by `I1b`.
    OffBalance,
}

impl AccountClass {
    /// Canonical SQL/wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Balance => "balance",
            Self::OffBalance => "off_balance",
        }
    }

    /// Parses an account class string.
    pub fn parse(raw: &str) -> Result<Self, ProblemDetails> {
        match raw {
            "balance" => Ok(Self::Balance),
            "off_balance" => Ok(Self::OffBalance),
            other => Err(ProblemDetails::from_code(
                "aifina.ledger.invalid_account_class",
                format!("unknown account_class `{other}`"),
            )
            .with_status(422)),
        }
    }
}

/// Normal balance side and semantic role of an account version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountKind {
    /// Normal debit balance.
    Active,
    /// Normal credit balance.
    Passive,
    /// Bidirectional balance.
    ActivePassive,
    /// Technical migration / clearing suspense account.
    Suspense,
    /// Standard off-balance account.
    OffBalance,
    /// Exclusive technical off-balance bridge (`000.OB` only).
    OffBalanceBridge,
}

impl AccountKind {
    /// Canonical SQL/wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Passive => "passive",
            Self::ActivePassive => "active_passive",
            Self::Suspense => "suspense",
            Self::OffBalance => "off_balance",
            Self::OffBalanceBridge => "off_balance_bridge",
        }
    }

    /// Parses an account kind string.
    pub fn parse(raw: &str) -> Result<Self, ProblemDetails> {
        match raw {
            "active" => Ok(Self::Active),
            "passive" => Ok(Self::Passive),
            "active_passive" => Ok(Self::ActivePassive),
            "suspense" => Ok(Self::Suspense),
            "off_balance" => Ok(Self::OffBalance),
            "off_balance_bridge" => Ok(Self::OffBalanceBridge),
            other => Err(ProblemDetails::from_code(
                "aifina.ledger.invalid_account_kind",
                format!("unknown account_kind `{other}`"),
            )
            .with_status(422)),
        }
    }
}

/// Foreign-exchange revaluation mode configured on an account version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum FxRevalMode {
    /// No FX revaluation.
    #[serde(rename = "none")]
    None,
    /// Spot-rate monetary revaluation.
    #[serde(rename = "monetary_spot")]
    MonetarySpot,
    /// Monetary revaluation deferred in tax book until settlement.
    #[serde(rename = "monetary_deferred_nu")]
    MonetaryDeferredTax,
    /// Delegated to open-item / contract currency clause.
    #[serde(rename = "contract_driven")]
    ContractDriven,
    /// Net investment in foreign operation.
    #[serde(rename = "net_foreign_investment")]
    NetForeignInvestment,
    /// Non-monetary historical rate (e.g. advances).
    #[serde(rename = "non_monetary_historical")]
    NonMonetaryHistorical,
}

impl FxRevalMode {
    /// Canonical SQL/wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::MonetarySpot => "monetary_spot",
            Self::MonetaryDeferredTax => "monetary_deferred_nu",
            Self::ContractDriven => "contract_driven",
            Self::NetForeignInvestment => "net_foreign_investment",
            Self::NonMonetaryHistorical => "non_monetary_historical",
        }
    }

    /// Parses an FX revaluation mode string.
    pub fn parse(raw: &str) -> Result<Self, ProblemDetails> {
        match raw {
            "none" => Ok(Self::None),
            "monetary_spot" => Ok(Self::MonetarySpot),
            "monetary_deferred_nu" => Ok(Self::MonetaryDeferredTax),
            "contract_driven" => Ok(Self::ContractDriven),
            "net_foreign_investment" => Ok(Self::NetForeignInvestment),
            "non_monetary_historical" => Ok(Self::NonMonetaryHistorical),
            other => Err(ProblemDetails::from_code(
                "aifina.ledger.invalid_fx_reval_mode",
                format!("unknown fx_reval_mode `{other}`"),
            )
            .with_status(422)),
        }
    }
}

/// Universal statement presentation role attached via CoA profile metadata.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ReportingRole {
    /// No special expanded-settlement presentation role.
    #[default]
    None,
    /// Pre-tax income or expense in the reconciliation bridge.
    PreTaxProfit,
    /// Receivable asset balance contributing positively to expanded receivables line.
    ReceivableAsset,
    /// Contra credit VAT balance on advances issued, subtracted from expanded receivables line.
    ReceivableVatContra,
    /// Payable liability balance contributing positively to expanded payables line.
    PayableLiability,
    /// Contra debit VAT balance on advances received, subtracted from expanded payables line.
    PayableVatContra,
}

impl ReportingRole {
    /// Canonical SQL/wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::PreTaxProfit => "pre_tax_profit",
            Self::ReceivableAsset => "receivable_asset",
            Self::ReceivableVatContra => "receivable_vat_contra",
            Self::PayableLiability => "payable_liability",
            Self::PayableVatContra => "payable_vat_contra",
        }
    }

    /// Parses a reporting role string.
    pub fn parse(raw: &str) -> Result<Self, ProblemDetails> {
        match raw {
            "none" => Ok(Self::None),
            "pre_tax_profit" => Ok(Self::PreTaxProfit),
            "receivable_asset" => Ok(Self::ReceivableAsset),
            "receivable_vat_contra" => Ok(Self::ReceivableVatContra),
            "payable_liability" => Ok(Self::PayableLiability),
            "payable_vat_contra" => Ok(Self::PayableVatContra),
            other => Err(ProblemDetails::from_code(
                "aifina.ledger.invalid_reporting_role",
                format!("unknown reporting_role `{other}`"),
            )
            .with_status(422)),
        }
    }
}

/// Accounting entry leg side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LegSide {
    /// Debit side.
    Debit,
    /// Credit side.
    Credit,
}

/// Bitemporal account version slice (`fin_account_version`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountVersion {
    /// Version ULID (`acv_01J...`).
    pub id: PrefixedUlid,
    /// Owning account identity (`acc_01J...`).
    pub account_id: AccountId,
    /// Book scope of the parent account identity.
    pub book_scope: BookScope,
    /// Account code bound to `fin_account.code`.
    pub code: String,
    /// Canonical JCS localized names object.
    pub name_i18n_jcs: String,
    /// Materialized hierarchy path (e.g. `"/60/"`).
    pub parent_path: String,
    /// Balance vs off-balance partition (`I1a` vs `I1b`).
    pub account_class: AccountClass,
    /// Normal balance kind / bridge marker.
    pub account_kind: AccountKind,
    /// False on synthetic parent groups, true on postable leaves.
    pub is_postable: bool,
    /// Rejects negative normal-side balances per settlement contract.
    pub disallow_negative_balance: bool,
    /// Whether tracked in the tax accounting ledger.
    pub is_tax_tracked: bool,
    /// FX revaluation policy.
    pub fx_reval_mode: FxRevalMode,
    /// Deferred tax classification tag (from profile data).
    pub deferred_tax_category: String,
    /// Required subkonto schema.
    pub subkonto_schema: SubkontoSchema,
    /// Expanded balance presentation role.
    pub reporting_role: ReportingRole,
    /// Valid-time half-open interval `[valid_from, valid_to)`.
    pub valid: ValidInterval,
    /// Transaction-time recording instant (Unix epoch ms).
    pub recorded_at_ms: i64,
    /// Transaction-time supersede instant if closed.
    pub superseded_at_ms: Option<i64>,
    /// Successor version ID if superseded.
    pub superseded_by_id: Option<PrefixedUlid>,
}

/// Typed candidate journal leg for domain validation and off-balance bridge construction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LegInput {
    /// Referenced `fin_account_version.id`.
    pub account_version_id: PrefixedUlid,
    /// Debit or credit side.
    pub side: LegSide,
    /// Transaction currency amount.
    pub amount: Money,
    /// Functional currency amount used for `I1a` / `I1b` balancing.
    pub base_amount: Money,
    /// Four hot analytical slots + dedicated `open_item_id`.
    #[serde(default)]
    pub hot_slots: HotDimensionSlots,
    /// Typed extra dimensions `5..N` (`0..=16`).
    #[serde(default)]
    pub extra_dims: BTreeMap<ExtraDimTypeCode, PrefixedUlid>,
}
