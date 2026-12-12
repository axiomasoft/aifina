//! Seven independent subledger seed sets and their evidence against closing control balances.
use crate::{
    Gate3Result, OlapError, OpenItemRow, OsvBalanceRow, mig_3gate_recon::compare_open_items,
};
use std::collections::{BTreeMap, BTreeSet};

/// Each role occupies exactly one evidence slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Subledger {
    /// Settlement contracts.
    ArAp,
    /// Advance VAT.
    AdvanceVat,
    /// Inventory FIFO lots.
    Inventory,
    /// Paid USN lots, controlled by the donor tax register independently of the GL.
    UsnPaidLots,
    /// Fixed assets and leases.
    AssetsLeases,
    /// Payroll averages and reserves.
    Payroll,
    /// Year-to-date tax, ENS and equity.
    TaxEquity,
}

impl Subledger {
    /// Required roles in manifest order.
    pub const ALL: [Self; 7] = [
        Self::ArAp,
        Self::AdvanceVat,
        Self::Inventory,
        Self::UsnPaidLots,
        Self::AssetsLeases,
        Self::Payroll,
        Self::TaxEquity,
    ];
    /// Extraction manifest role.
    pub const fn role(self) -> &'static str {
        match self {
            Self::ArAp => "SUBLEDGER_01_AR_AP_OPEN_ITEMS",
            Self::AdvanceVat => "SUBLEDGER_02_VAT_ADVANCE_76AB_76VA",
            Self::Inventory => "SUBLEDGER_03_INVENTORY_FIFO_LOTS",
            Self::UsnPaidLots => "SUBLEDGER_04_USN_KUDIR_PAID_LOTS",
            Self::AssetsLeases => "SUBLEDGER_05_FA_AND_FSBU25_LEASES",
            Self::Payroll => "SUBLEDGER_06_HR_AVG_12M_AND_96",
            Self::TaxEquity => "SUBLEDGER_07_TAX_YTD_ENS_EQUITY",
        }
    }
    /// GL control accounts covered even if the donor supplied no seed rows.
    pub fn controls(self, account: &str) -> bool {
        let major = account.split('.').next().unwrap_or(account);
        match self {
            Self::ArAp => matches!(major, "60" | "62"),
            Self::AdvanceVat => matches!(account, "76.АВ" | "76.ВА" | "76.AB" | "76.VA"),
            Self::Inventory => matches!(major, "10" | "41" | "43" | "45"),
            Self::UsnPaidLots => false,
            Self::AssetsLeases => matches!(major, "01" | "02" | "03"),
            Self::Payroll => matches!(major, "70" | "96"),
            Self::TaxEquity => matches!(major, "09" | "68" | "69" | "77" | "84"),
        }
    }
}

/// Exact per-role seed evidence. Each control account is checked even when omitted from the seed.
pub struct SubledgerProof {
    /// Manifest role.
    pub role: Subledger,
    /// Was usable evidence present for all nonzero control balances?
    pub available: bool,
    /// Exact debit/credit differences per account and analytical key.
    pub parity: Gate3Result,
}

/// Compare each adapter's planned seed rows against independent GL or tax-register controls.
pub fn prove_seeds(
    status: &BTreeMap<String, String>,
    seeds: &BTreeMap<Subledger, Vec<OpenItemRow>>,
    gl: &[OsvBalanceRow],
    usn_control: &[OsvBalanceRow],
) -> Result<Vec<SubledgerProof>, OlapError> {
    Subledger::ALL
        .into_iter()
        .map(|role| {
            let rows = seeds.get(&role).map_or(&[][..], Vec::as_slice);
            let seeded_accounts: BTreeSet<_> = rows.iter().map(|r| r.account.as_str()).collect();
            let control: Vec<_> = if role == Subledger::UsnPaidLots {
                usn_control.iter().collect()
            } else {
                gl.iter()
                    .filter(|r| {
                        role.controls(&r.account) || seeded_accounts.contains(r.account.as_str())
                    })
                    .collect()
            };
            let nonzero = control
                .iter()
                .any(|r| r.closing_debit_minor != 0 || r.closing_credit_minor != 0);
            let available = match status.get(role.role()).map(String::as_str) {
                Some("EXTRACTED") => !rows.is_empty() || !nonzero,
                Some("NOT_APPLICABLE") => rows.is_empty() && !nonzero,
                _ => false,
            };
            Ok(SubledgerProof {
                role,
                available,
                parity: compare_open_items(control.into_iter(), rows)?,
            })
        })
        .collect()
}
