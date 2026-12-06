//! Vectorized 3-Gate 1C Migration Reconciler (`INV-MIG-3`, scalable to `> 10M` rows).
//!
//! Enforces exact single-kopeck (`0` tolerance, zero float) reconciliation across three gates:
//! - **Gate 1**: Double-entry balance (`Σ Dr == Σ Cr`) AND auxiliary opening account `"000"`
//!   balance `=== 0`.
//! - **Gate 2**: Account- and subconto-level parity of opening balances, turnovers, and closing
//!   balances between 1C control OSV and AiFina General Ledger (`0` kopeck tolerance).
//! - **Gate 3**: Open settlement/batch totals (`60*`/`62*`) match General Ledger closing balances
//!   for accounts `60`/`62` to the exact single kopeck.

use std::collections::{BTreeMap, BTreeSet};

use arrow::array::{Array, Int64Array, RecordBatch, StringArray};
use serde::{Deserialize, Serialize};

use crate::OlapError;
use crate::arrow_rollup::validate_schema_no_floats;

/// Account + Subconto composite key (`(account, subconto)`).
pub type AccountSubcontoKey = (String, String);

/// Control OSV row (from 1C export or AiFina General Ledger) in signed `i64` minor kopecks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsvBalanceRow {
    /// Chart-of-accounts code (e.g. `"60.01"`, `"62.01"`, `"51"`, `"000"`).
    pub account: String,
    /// Analytical subconto key (e.g. counterparty INN / contract ULID; `""` for account-level).
    #[serde(default)]
    pub subconto: String,
    /// Opening debit balance in minor kopecks.
    #[serde(default)]
    pub opening_debit_minor: i64,
    /// Opening credit balance in minor kopecks.
    #[serde(default)]
    pub opening_credit_minor: i64,
    /// Period debit turnover in minor kopecks.
    #[serde(default)]
    pub turnover_debit_minor: i64,
    /// Period credit turnover in minor kopecks.
    #[serde(default)]
    pub turnover_credit_minor: i64,
    /// Closing debit balance in minor kopecks.
    #[serde(default)]
    pub closing_debit_minor: i64,
    /// Closing credit balance in minor kopecks.
    #[serde(default)]
    pub closing_credit_minor: i64,
}

/// Open settlement / batch row for Gate 3 (`60*` / `62*` reconciliation).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenItemRow {
    /// Settlement account (`"60"`, `"60.01"`, `"62.01"`, etc.).
    pub account: String,
    /// Counterparty / contract / batch subconto key.
    #[serde(default)]
    pub subconto: String,
    /// Open debit settlement amount in minor kopecks.
    #[serde(default)]
    pub open_debit_minor: i64,
    /// Open credit settlement amount in minor kopecks.
    #[serde(default)]
    pub open_credit_minor: i64,
}

/// Result of Gate 1 (`Σ Dr == Σ Cr` and account `"000"` net balance `=== 0`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gate1Result {
    /// True iff `total_debit_minor == total_credit_minor` and `account_000_net_minor == 0`.
    pub passed: bool,
    /// Total debit sum across all scanned ledger legs (exact `i128` encoded as canonical decimal string).
    pub total_debit_minor: String,
    /// Total credit sum across all scanned ledger legs (exact `i128` encoded as canonical decimal string).
    pub total_credit_minor: String,
    /// Signed difference `total_debit_minor - total_credit_minor` (must be `"0"`).
    pub debit_minus_credit_minor: String,
    /// Net balance (`debit - credit`) on auxiliary account `"000"` (must be `"0"`).
    pub account_000_net_minor: String,
    /// Total journal rows scanned.
    pub rows_scanned: u64,
}

/// Single exact-kopeck discrepancy found in Gate 2 or Gate 3.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconDiscrepancy {
    /// Gate number (`2` or `3`).
    pub gate: u8,
    /// Account code (e.g. `"60.01"`).
    pub account: String,
    /// Subconto identifier.
    pub subconto: String,
    /// Column/measure name where the mismatch occurred.
    pub field: String,
    /// Expected minor kopecks (1C control OSV or GL closing).
    pub expected_minor: i64,
    /// Actual minor kopecks (AiFina GL or open items sum).
    pub actual_minor: i64,
    /// Exact difference `actual_minor - expected_minor`.
    pub diff_minor: i64,
}

/// Result of Gate 2 (account + subconto OSV parity to the exact kopeck).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gate2Result {
    /// True iff zero discrepancies exist across all accounts and subcontos.
    pub passed: bool,
    /// Total distinct `(account, subconto)` keys verified.
    pub keys_checked: usize,
    /// Discrepancies detected (`empty` when `passed == true`).
    pub discrepancies: Vec<ReconDiscrepancy>,
}

/// Result of Gate 3 (`60*` / `62*` open settlement batches vs GL closing balances).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gate3Result {
    /// True iff every `60*`/`62*` open item sum matches GL closing balances to the exact kopeck.
    pub passed: bool,
    /// Total `60*`/`62*` `(account, subconto)` keys verified.
    pub keys_checked: usize,
    /// Discrepancies detected (`empty` when `passed == true`).
    pub discrepancies: Vec<ReconDiscrepancy>,
}

/// Combined 3-Gate 1C Migration Verification Report (`INV-MIG-3`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreeGateReconReport {
    /// True iff Gate 1, Gate 2, and Gate 3 all passed with zero discrepancy.
    pub passed: bool,
    /// Gate 1 double-entry and account `000` verdict.
    pub gate1: Gate1Result,
    /// Gate 2 OSV vs GL parity verdict.
    pub gate2: Gate2Result,
    /// Gate 3 open settlements (`60`/`62`) parity verdict.
    pub gate3: Gate3Result,
}

/// Vectorized Gate 1 check over Arrow `RecordBatch`es containing columns:
/// `account: Utf8`, `debit_minor: Int64`, `credit_minor: Int64`.
///
/// Accumulates in exact `i128` (`checked_add`) with zero floating-point arithmetic, supporting
/// `> 10M` rows without integer overflow.
pub fn verify_gate1_arrow_batches(batches: &[RecordBatch]) -> Result<Gate1Result, OlapError> {
    let mut total_dr: i128 = 0;
    let mut total_cr: i128 = 0;
    let mut acc_000_net: i128 = 0;
    let mut rows_scanned: u64 = 0;

    for batch in batches {
        validate_schema_no_floats(&batch.schema())?;
        let acc_idx = batch.schema().index_of("account").map_err(|_| {
            OlapError::QueryFailed("Gate 1 batch missing required 'account' column".to_owned())
        })?;
        let dr_idx = batch.schema().index_of("debit_minor").map_err(|_| {
            OlapError::QueryFailed("Gate 1 batch missing required 'debit_minor' column".to_owned())
        })?;
        let cr_idx = batch.schema().index_of("credit_minor").map_err(|_| {
            OlapError::QueryFailed("Gate 1 batch missing required 'credit_minor' column".to_owned())
        })?;

        let acc_arr = batch
            .column(acc_idx)
            .as_any()
            .downcast_ref::<StringArray>()
            .ok_or_else(|| OlapError::QueryFailed("'account' column must be Utf8".to_owned()))?;
        let dr_arr = batch
            .column(dr_idx)
            .as_any()
            .downcast_ref::<Int64Array>()
            .ok_or_else(|| {
                OlapError::QueryFailed("'debit_minor' column must be Int64".to_owned())
            })?;
        let cr_arr = batch
            .column(cr_idx)
            .as_any()
            .downcast_ref::<Int64Array>()
            .ok_or_else(|| {
                OlapError::QueryFailed("'credit_minor' column must be Int64".to_owned())
            })?;

        let n = batch.num_rows();
        rows_scanned = rows_scanned
            .checked_add(u64::try_from(n).unwrap_or(u64::MAX))
            .ok_or_else(|| OlapError::NumericOverflow("Gate 1 rows_scanned overflow".to_owned()))?;

        let dr_vals = dr_arr.values();
        let cr_vals = cr_arr.values();

        if dr_arr.null_count() == 0 && cr_arr.null_count() == 0 && acc_arr.null_count() == 0 {
            for row in 0..n {
                let dr = i128::from(dr_vals[row]);
                let cr = i128::from(cr_vals[row]);
                total_dr = total_dr.checked_add(dr).ok_or_else(|| {
                    OlapError::NumericOverflow("Gate 1 total_debit overflow".to_owned())
                })?;
                total_cr = total_cr.checked_add(cr).ok_or_else(|| {
                    OlapError::NumericOverflow("Gate 1 total_credit overflow".to_owned())
                })?;
                if acc_arr.value(row) == "000" {
                    let delta = dr - cr;
                    acc_000_net = acc_000_net.checked_add(delta).ok_or_else(|| {
                        OlapError::NumericOverflow("Gate 1 account 000 overflow".to_owned())
                    })?;
                }
            }
        } else {
            for row in 0..n {
                let dr = if dr_arr.is_null(row) {
                    0i128
                } else {
                    i128::from(dr_arr.value(row))
                };
                let cr = if cr_arr.is_null(row) {
                    0i128
                } else {
                    i128::from(cr_arr.value(row))
                };
                total_dr = total_dr.checked_add(dr).ok_or_else(|| {
                    OlapError::NumericOverflow("Gate 1 total_debit overflow".to_owned())
                })?;
                total_cr = total_cr.checked_add(cr).ok_or_else(|| {
                    OlapError::NumericOverflow("Gate 1 total_credit overflow".to_owned())
                })?;
                if !acc_arr.is_null(row) && acc_arr.value(row) == "000" {
                    let delta = dr - cr;
                    acc_000_net = acc_000_net.checked_add(delta).ok_or_else(|| {
                        OlapError::NumericOverflow("Gate 1 account 000 overflow".to_owned())
                    })?;
                }
            }
        }
    }

    let diff = total_dr - total_cr;
    let passed = diff == 0 && acc_000_net == 0;
    Ok(Gate1Result {
        passed,
        total_debit_minor: total_dr.to_string(),
        total_credit_minor: total_cr.to_string(),
        debit_minus_credit_minor: diff.to_string(),
        account_000_net_minor: acc_000_net.to_string(),
        rows_scanned,
    })
}

/// Gate 2: compares 1C control OSV against AiFina General Ledger per `(account, subconto)`
/// across all 6 monetary balance/turnover fields to the exact single kopeck (`0` tolerance).
pub fn verify_gate2_osv_parity(
    control_1c_osv: &[OsvBalanceRow],
    aifina_gl_osv: &[OsvBalanceRow],
) -> Result<Gate2Result, OlapError> {
    let map_1c = aggregate_osv_rows(control_1c_osv)?;
    let map_gl = aggregate_osv_rows(aifina_gl_osv)?;

    let mut all_keys: BTreeSet<&AccountSubcontoKey> = BTreeSet::new();
    all_keys.extend(map_1c.keys());
    all_keys.extend(map_gl.keys());

    let mut discrepancies = Vec::new();
    let zero = OsvBalanceRow::default();

    for key in &all_keys {
        let exp = map_1c.get(*key).unwrap_or(&zero);
        let act = map_gl.get(*key).unwrap_or(&zero);
        let fields = [
            (
                "opening_debit_minor",
                exp.opening_debit_minor,
                act.opening_debit_minor,
            ),
            (
                "opening_credit_minor",
                exp.opening_credit_minor,
                act.opening_credit_minor,
            ),
            (
                "turnover_debit_minor",
                exp.turnover_debit_minor,
                act.turnover_debit_minor,
            ),
            (
                "turnover_credit_minor",
                exp.turnover_credit_minor,
                act.turnover_credit_minor,
            ),
            (
                "closing_debit_minor",
                exp.closing_debit_minor,
                act.closing_debit_minor,
            ),
            (
                "closing_credit_minor",
                exp.closing_credit_minor,
                act.closing_credit_minor,
            ),
        ];
        for (field, expected_minor, actual_minor) in fields {
            if expected_minor != actual_minor {
                let diff_minor = actual_minor.checked_sub(expected_minor).ok_or_else(|| {
                    OlapError::NumericOverflow(format!(
                        "Gate 2 diff overflow for {} / {}",
                        key.0, key.1
                    ))
                })?;
                discrepancies.push(ReconDiscrepancy {
                    gate: 2,
                    account: key.0.clone(),
                    subconto: key.1.clone(),
                    field: field.to_owned(),
                    expected_minor,
                    actual_minor,
                    diff_minor,
                });
            }
        }
    }

    Ok(Gate2Result {
        passed: discrepancies.is_empty(),
        keys_checked: all_keys.len(),
        discrepancies,
    })
}

/// Gate 3: verifies open settlement items for accounts `60*` and `62*` match AiFina General Ledger
/// closing balances per `(account, subconto)` to the exact single kopeck.
pub fn verify_gate3_open_items_60_62(
    aifina_gl_osv: &[OsvBalanceRow],
    open_items: &[OpenItemRow],
) -> Result<Gate3Result, OlapError> {
    let mut gl_60_62: BTreeMap<AccountSubcontoKey, (i64, i64)> = BTreeMap::new();
    for row in aifina_gl_osv {
        if !is_settlement_60_62(&row.account) {
            continue;
        }
        let key = (row.account.clone(), row.subconto.clone());
        let entry = gl_60_62.entry(key).or_insert((0, 0));
        entry.0 = entry
            .0
            .checked_add(row.closing_debit_minor)
            .ok_or_else(|| OlapError::NumericOverflow("Gate 3 GL debit overflow".to_owned()))?;
        entry.1 = entry
            .1
            .checked_add(row.closing_credit_minor)
            .ok_or_else(|| OlapError::NumericOverflow("Gate 3 GL credit overflow".to_owned()))?;
    }

    let mut items_60_62: BTreeMap<AccountSubcontoKey, (i64, i64)> = BTreeMap::new();
    for item in open_items {
        if !is_settlement_60_62(&item.account) {
            continue;
        }
        let key = (item.account.clone(), item.subconto.clone());
        let entry = items_60_62.entry(key).or_insert((0, 0));
        entry.0 = entry
            .0
            .checked_add(item.open_debit_minor)
            .ok_or_else(|| OlapError::NumericOverflow("Gate 3 open debit overflow".to_owned()))?;
        entry.1 = entry
            .1
            .checked_add(item.open_credit_minor)
            .ok_or_else(|| OlapError::NumericOverflow("Gate 3 open credit overflow".to_owned()))?;
    }

    let mut all_keys: BTreeSet<&AccountSubcontoKey> = BTreeSet::new();
    all_keys.extend(gl_60_62.keys());
    all_keys.extend(items_60_62.keys());

    let mut discrepancies = Vec::new();
    for key in &all_keys {
        let (gl_dr, gl_cr) = gl_60_62.get(*key).copied().unwrap_or((0, 0));
        let (open_dr, open_cr) = items_60_62.get(*key).copied().unwrap_or((0, 0));
        if gl_dr != open_dr {
            discrepancies.push(ReconDiscrepancy {
                gate: 3,
                account: key.0.clone(),
                subconto: key.1.clone(),
                field: "open_debit_minor".to_owned(),
                expected_minor: gl_dr,
                actual_minor: open_dr,
                diff_minor: open_dr.checked_sub(gl_dr).ok_or_else(|| {
                    OlapError::NumericOverflow("Gate 3 debit diff overflow".to_owned())
                })?,
            });
        }
        if gl_cr != open_cr {
            discrepancies.push(ReconDiscrepancy {
                gate: 3,
                account: key.0.clone(),
                subconto: key.1.clone(),
                field: "open_credit_minor".to_owned(),
                expected_minor: gl_cr,
                actual_minor: open_cr,
                diff_minor: open_cr.checked_sub(gl_cr).ok_or_else(|| {
                    OlapError::NumericOverflow("Gate 3 credit diff overflow".to_owned())
                })?,
            });
        }
    }

    Ok(Gate3Result {
        passed: discrepancies.is_empty(),
        keys_checked: all_keys.len(),
        discrepancies,
    })
}

/// Runs the complete 3-Gate 1C migration reconciliation (`Gate 1 + Gate 2 + Gate 3`).
pub fn run_3gate_reconciliation(
    ledger_batches: &[RecordBatch],
    control_1c_osv: &[OsvBalanceRow],
    aifina_gl_osv: &[OsvBalanceRow],
    open_items_60_62: &[OpenItemRow],
) -> Result<ThreeGateReconReport, OlapError> {
    let gate1 = verify_gate1_arrow_batches(ledger_batches)?;
    let gate2 = verify_gate2_osv_parity(control_1c_osv, aifina_gl_osv)?;
    let gate3 = verify_gate3_open_items_60_62(aifina_gl_osv, open_items_60_62)?;
    let passed = gate1.passed && gate2.passed && gate3.passed;
    Ok(ThreeGateReconReport {
        passed,
        gate1,
        gate2,
        gate3,
    })
}

fn is_settlement_60_62(account: &str) -> bool {
    account == "60" || account.starts_with("60.") || account == "62" || account.starts_with("62.")
}

fn aggregate_osv_rows(
    rows: &[OsvBalanceRow],
) -> Result<BTreeMap<AccountSubcontoKey, OsvBalanceRow>, OlapError> {
    let mut map: BTreeMap<AccountSubcontoKey, OsvBalanceRow> = BTreeMap::new();
    for row in rows {
        let key = (row.account.clone(), row.subconto.clone());
        let entry = map.entry(key).or_insert_with(|| OsvBalanceRow {
            account: row.account.clone(),
            subconto: row.subconto.clone(),
            ..OsvBalanceRow::default()
        });
        entry.opening_debit_minor = entry
            .opening_debit_minor
            .checked_add(row.opening_debit_minor)
            .ok_or_else(|| OlapError::NumericOverflow("OSV opening_debit overflow".to_owned()))?;
        entry.opening_credit_minor = entry
            .opening_credit_minor
            .checked_add(row.opening_credit_minor)
            .ok_or_else(|| OlapError::NumericOverflow("OSV opening_credit overflow".to_owned()))?;
        entry.turnover_debit_minor = entry
            .turnover_debit_minor
            .checked_add(row.turnover_debit_minor)
            .ok_or_else(|| OlapError::NumericOverflow("OSV turnover_debit overflow".to_owned()))?;
        entry.turnover_credit_minor = entry
            .turnover_credit_minor
            .checked_add(row.turnover_credit_minor)
            .ok_or_else(|| OlapError::NumericOverflow("OSV turnover_credit overflow".to_owned()))?;
        entry.closing_debit_minor = entry
            .closing_debit_minor
            .checked_add(row.closing_debit_minor)
            .ok_or_else(|| OlapError::NumericOverflow("OSV closing_debit overflow".to_owned()))?;
        entry.closing_credit_minor = entry
            .closing_credit_minor
            .checked_add(row.closing_credit_minor)
            .ok_or_else(|| OlapError::NumericOverflow("OSV closing_credit overflow".to_owned()))?;
    }
    Ok(map)
}
