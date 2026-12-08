use super::*;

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
