//! Vectorized 3-Gate 1C Migration Reconciler (`INV-MIG-3`, scalable to `> 10M` rows).
//!
//! Enforces exact single-kopeck (`0` tolerance, zero float) reconciliation across three gates:
//! - **Gate 1**: Double-entry balance (`Σ Dr == Σ Cr`), auxiliary opening suspense account
//!   `"000"` / `"000.BAL"` / `"000.*"` net balances `=== 0` (per subaccount and aggregate), AND
//!   quarantine unmapped account `"000.UNM"` active row count `=== 0`.
//! - **Gate 2**: Account- and subconto-level parity of opening balances, turnovers, and closing
//!   balances between 1C control OSV and AiFina General Ledger (`0` kopeck tolerance).
//! - **Gate 3**: Open settlement/subledger lot totals (`60*`/`62*` unconditionally, PLUS every
//!   account present in `open_items` such as `41.01`, `45.01`, `76.АВ`, `10.*`, `01.*`, `96.*`)
//!   match General Ledger closing balances to the exact single kopeck.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use arrow::array::{Array, BooleanArray, Int64Array, RecordBatch, StringArray, StringViewArray};
use arrow::datatypes::{DataType, Field, Schema};
use serde::{Deserialize, Serialize};

use crate::OlapError;
use crate::arrow_rollup::{validate_schema_no_floats, write_arrow_ipc_stream};

/// Account + Subconto composite key (`(account, subconto)`).
pub type AccountSubcontoKey = (String, String);

/// Control OSV row (from 1C export or AiFina General Ledger) in signed `i64` minor kopecks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsvBalanceRow {
    /// Chart-of-accounts code (e.g. `"60.01"`, `"62.01"`, `"41.01"`, `"51"`, `"000.BAL"`).
    pub account: String,
    /// Analytical subconto key (e.g. counterparty INN / contract ULID / lot; `""` for account-level).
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

/// Open settlement / subledger lot row for Gate 3 (`60*`/`62*`, `41.01`, `45.01`, `76.АВ`, etc.).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenItemRow {
    /// Account code (`"60.01"`, `"62.01"`, `"41.01"`, `"45.01"`, `"76.АВ"`, etc.).
    pub account: String,
    /// Counterparty / contract / warehouse lot subconto key.
    #[serde(default)]
    pub subconto: String,
    /// Open debit amount in minor kopecks.
    #[serde(default)]
    pub open_debit_minor: i64,
    /// Open credit amount in minor kopecks.
    #[serde(default)]
    pub open_credit_minor: i64,
}

/// Result of Gate 1 (`Σ Dr == Σ Cr`, `000` / `000.BAL` / `000.*` net `=== 0`, and `RowCount(000.UNM) === 0`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gate1Result {
    /// True iff `total_debit == total_credit`, every `000`/`000.*` subaccount nets to `0`, and `account_000_unm_rows == 0`.
    pub passed: bool,
    /// Total debit sum across all scanned ledger legs (exact `i128` encoded as canonical decimal string).
    pub total_debit_minor: String,
    /// Total credit sum across all scanned ledger legs (exact `i128` encoded as canonical decimal string).
    pub total_credit_minor: String,
    /// Signed difference `total_debit_minor - total_credit_minor` (must be `"0"`).
    pub debit_minus_credit_minor: String,
    /// Aggregate net balance (`debit - credit`) across auxiliary `000` / `000.*` accounts (must be `"0"`).
    pub account_000_net_minor: String,
    /// Per-subaccount net balances for every observed `000` / `000.BAL` / `000.UNM` / `000.*` account.
    #[serde(default)]
    pub account_000_subaccount_nets: BTreeMap<String, String>,
    /// Count of active quarantine rows on `000.UNM` (`suspense_unmapped`; must be `0`).
    #[serde(default)]
    pub account_000_unm_rows: u64,
    /// Total journal rows scanned.
    pub rows_scanned: u64,
}

/// Single exact-kopeck discrepancy found in Gate 2 or Gate 3.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconDiscrepancy {
    /// Gate number (`2` or `3`).
    pub gate: u8,
    /// Account code (e.g. `"60.01"`, `"41.01"`).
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

/// Result of Gate 3 (open settlements `60*`/`62*` and all supplied subledger lots vs GL closing balances).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gate3Result {
    /// True iff every verified account/subconto open item sum matches GL closing balances to the exact kopeck.
    pub passed: bool,
    /// Total `(account, subconto)` keys verified across settlements and subledgers.
    pub keys_checked: usize,
    /// Discrepancies detected (`empty` when `passed == true`).
    pub discrepancies: Vec<ReconDiscrepancy>,
}

/// Combined 3-Gate 1C Migration Verification Report (`INV-MIG-3`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreeGateReconReport {
    /// True iff Gate 1, Gate 2, and Gate 3 all passed with zero discrepancy.
    pub passed: bool,
    /// Gate 1 double-entry and dual account `000` (`000.BAL` / `000.UNM`) verdict.
    pub gate1: Gate1Result,
    /// Gate 2 OSV vs GL parity verdict.
    pub gate2: Gate2Result,
    /// Gate 3 open settlements & subledger lots parity verdict.
    pub gate3: Gate3Result,
}

fn is_account_000_family(account: &str) -> bool {
    let trimmed = account.trim();
    trimmed == "000" || trimmed.starts_with("000.")
}

fn is_account_000_unmapped(account: &str) -> bool {
    let upper = account.trim().to_ascii_uppercase();
    upper == "000.UNM" || upper.starts_with("000.UNM.")
}

/// Vectorized Gate 1 check over Arrow `RecordBatch`es containing columns:
/// `account: Utf8 | Utf8View`, `debit_minor: Int64`, `credit_minor: Int64`.
///
/// Enforces:
/// 1. `Σ Dr == Σ Cr` (exact `i128` `checked_add`, zero float).
/// 2. Every auxiliary suspense account (`"000"`, `"000.BAL"`, `"000.*"`) nets to `0`.
/// 3. Zero active quarantine rows on `"000.UNM"` (`RowCount(000.UNM) == 0`).
pub fn verify_gate1_arrow_batches(batches: &[RecordBatch]) -> Result<Gate1Result, OlapError> {
    let mut total_dr: i128 = 0;
    let mut total_cr: i128 = 0;
    let mut acc_000_net: i128 = 0;
    let mut acc_000_sub_nets: BTreeMap<String, i128> = BTreeMap::new();
    let mut acc_000_unm_rows: u64 = 0;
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

        let acc_col = batch.column(acc_idx);
        let acc_utf8 = acc_col.as_any().downcast_ref::<StringArray>();
        let acc_view = acc_col.as_any().downcast_ref::<StringViewArray>();
        if acc_utf8.is_none() && acc_view.is_none() {
            return Err(OlapError::QueryFailed(
                "'account' column must be Utf8 or Utf8View".to_owned(),
            ));
        }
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

        if let Some(acc_arr) = acc_utf8
            && dr_arr.null_count() == 0
            && cr_arr.null_count() == 0
            && acc_arr.null_count() == 0
        {
            for row in 0..n {
                let dr = i128::from(dr_vals[row]);
                let cr = i128::from(cr_vals[row]);
                total_dr = total_dr.checked_add(dr).ok_or_else(|| {
                    OlapError::NumericOverflow("Gate 1 total_debit overflow".to_owned())
                })?;
                total_cr = total_cr.checked_add(cr).ok_or_else(|| {
                    OlapError::NumericOverflow("Gate 1 total_credit overflow".to_owned())
                })?;
                let acc = acc_arr.value(row);
                if is_account_000_family(acc) {
                    let delta = dr - cr;
                    acc_000_net = acc_000_net.checked_add(delta).ok_or_else(|| {
                        OlapError::NumericOverflow("Gate 1 account 000 overflow".to_owned())
                    })?;
                    let sub_entry = acc_000_sub_nets
                        .entry(acc.trim().to_owned())
                        .or_insert(0i128);
                    *sub_entry = sub_entry.checked_add(delta).ok_or_else(|| {
                        OlapError::NumericOverflow("Gate 1 account 000.* overflow".to_owned())
                    })?;
                    if is_account_000_unmapped(acc) {
                        acc_000_unm_rows = acc_000_unm_rows.saturating_add(1);
                    }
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
                let acc_opt = if let Some(arr) = acc_utf8 {
                    (!arr.is_null(row)).then(|| arr.value(row))
                } else if let Some(arr) = acc_view {
                    (!arr.is_null(row)).then(|| arr.value(row))
                } else {
                    None
                };
                if let Some(acc) = acc_opt
                    && is_account_000_family(acc)
                {
                    let delta = dr - cr;
                    acc_000_net = acc_000_net.checked_add(delta).ok_or_else(|| {
                        OlapError::NumericOverflow("Gate 1 account 000 overflow".to_owned())
                    })?;
                    let sub_entry = acc_000_sub_nets
                        .entry(acc.trim().to_owned())
                        .or_insert(0i128);
                    *sub_entry = sub_entry.checked_add(delta).ok_or_else(|| {
                        OlapError::NumericOverflow("Gate 1 account 000.* overflow".to_owned())
                    })?;
                    if is_account_000_unmapped(acc) {
                        acc_000_unm_rows = acc_000_unm_rows.saturating_add(1);
                    }
                }
            }
        }
    }

    let diff = total_dr - total_cr;
    let all_000_subaccounts_zero = acc_000_sub_nets.values().all(|&net| net == 0);
    let passed = diff == 0 && acc_000_net == 0 && all_000_subaccounts_zero && acc_000_unm_rows == 0;
    let account_000_subaccount_nets = acc_000_sub_nets
        .into_iter()
        .map(|(k, v)| (k, v.to_string()))
        .collect();

    Ok(Gate1Result {
        passed,
        total_debit_minor: total_dr.to_string(),
        total_credit_minor: total_cr.to_string(),
        debit_minus_credit_minor: diff.to_string(),
        account_000_net_minor: acc_000_net.to_string(),
        account_000_subaccount_nets,
        account_000_unm_rows: acc_000_unm_rows,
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

/// Gate 3: verifies open settlement items (`60*`/`62*` unconditionally) AND every subledger lot
/// account supplied in `open_items` (such as inventory lots `41.01`, `45.01`, `10.*`, advance VAT
/// `76.АВ`, fixed assets `01.*`/`02.*`, reserves `96.*`) match AiFina General Ledger closing
/// balances per `(account, subconto)` to the exact single kopeck.
pub fn verify_gate3_open_items_60_62(
    aifina_gl_osv: &[OsvBalanceRow],
    open_items: &[OpenItemRow],
) -> Result<Gate3Result, OlapError> {
    let mut reconciled_accounts: BTreeSet<String> = BTreeSet::new();
    for item in open_items {
        reconciled_accounts.insert(item.account.clone());
    }
    for row in aifina_gl_osv {
        if is_settlement_60_62(&row.account) {
            reconciled_accounts.insert(row.account.clone());
        }
    }

    let mut gl_totals: BTreeMap<AccountSubcontoKey, (i64, i64)> = BTreeMap::new();
    for row in aifina_gl_osv {
        if !reconciled_accounts.contains(&row.account) {
            continue;
        }
        let key = (row.account.clone(), row.subconto.clone());
        let entry = gl_totals.entry(key).or_insert((0, 0));
        entry.0 = entry
            .0
            .checked_add(row.closing_debit_minor)
            .ok_or_else(|| OlapError::NumericOverflow("Gate 3 GL debit overflow".to_owned()))?;
        entry.1 = entry
            .1
            .checked_add(row.closing_credit_minor)
            .ok_or_else(|| OlapError::NumericOverflow("Gate 3 GL credit overflow".to_owned()))?;
    }

    let mut open_totals: BTreeMap<AccountSubcontoKey, (i64, i64)> = BTreeMap::new();
    for item in open_items {
        let key = (item.account.clone(), item.subconto.clone());
        let entry = open_totals.entry(key).or_insert((0, 0));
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
    all_keys.extend(gl_totals.keys());
    all_keys.extend(open_totals.keys());

    let mut discrepancies = Vec::new();
    for key in &all_keys {
        let (gl_dr, gl_cr) = gl_totals.get(*key).copied().unwrap_or((0, 0));
        let (open_dr, open_cr) = open_totals.get(*key).copied().unwrap_or((0, 0));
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

/// Encodes a `ThreeGateReconReport` and its canonical RFC 8785 JCS JSON into a non-empty,
/// zero-float Apache Arrow 54.2 IPC stream so `RustComputePort.queryArrowOlap` callers always
/// receive the complete, unambiguous pass/fail verdict and discrepancy details.
pub fn encode_3gate_report_arrow_ipc(
    report: &ThreeGateReconReport,
    report_jcs: &str,
) -> Result<Vec<u8>, OlapError> {
    let schema = Arc::new(Schema::new(vec![
        Field::new("passed", DataType::Boolean, false),
        Field::new("gate1_passed", DataType::Boolean, false),
        Field::new("gate2_passed", DataType::Boolean, false),
        Field::new("gate3_passed", DataType::Boolean, false),
        Field::new("gate1_rows_scanned", DataType::Int64, false),
        Field::new("gate1_debit_minus_credit_minor", DataType::Utf8, false),
        Field::new("gate1_account_000_net_minor", DataType::Utf8, false),
        Field::new("gate1_account_000_unm_rows", DataType::Int64, false),
        Field::new("gate2_keys_checked", DataType::Int64, false),
        Field::new("gate2_discrepancy_count", DataType::Int64, false),
        Field::new("gate3_keys_checked", DataType::Int64, false),
        Field::new("gate3_discrepancy_count", DataType::Int64, false),
        Field::new("report_jcs", DataType::Utf8, false),
    ]));

    let batch = RecordBatch::try_new(
        Arc::clone(&schema),
        vec![
            Arc::new(BooleanArray::from(vec![report.passed])),
            Arc::new(BooleanArray::from(vec![report.gate1.passed])),
            Arc::new(BooleanArray::from(vec![report.gate2.passed])),
            Arc::new(BooleanArray::from(vec![report.gate3.passed])),
            Arc::new(Int64Array::from(vec![
                i64::try_from(report.gate1.rows_scanned).unwrap_or(i64::MAX),
            ])),
            Arc::new(StringArray::from(vec![
                report.gate1.debit_minus_credit_minor.as_str(),
            ])),
            Arc::new(StringArray::from(vec![
                report.gate1.account_000_net_minor.as_str(),
            ])),
            Arc::new(Int64Array::from(vec![
                i64::try_from(report.gate1.account_000_unm_rows).unwrap_or(i64::MAX),
            ])),
            Arc::new(Int64Array::from(vec![
                i64::try_from(report.gate2.keys_checked).unwrap_or(i64::MAX),
            ])),
            Arc::new(Int64Array::from(vec![
                i64::try_from(report.gate2.discrepancies.len()).unwrap_or(i64::MAX),
            ])),
            Arc::new(Int64Array::from(vec![
                i64::try_from(report.gate3.keys_checked).unwrap_or(i64::MAX),
            ])),
            Arc::new(Int64Array::from(vec![
                i64::try_from(report.gate3.discrepancies.len()).unwrap_or(i64::MAX),
            ])),
            Arc::new(StringArray::from(vec![report_jcs])),
        ],
    )
    .map_err(|err| OlapError::QueryFailed(format!("3-gate Arrow IPC RecordBatch failed: {err}")))?;

    write_arrow_ipc_stream(&schema, &[batch])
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
