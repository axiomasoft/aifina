use super::*;

type Totals<const N: usize> = BTreeMap<AccountSubcontoKey, [i128; N]>;

/// Even summing usize::MAX signed i64 rows fits in i128 on supported platforms.
fn accumulate<const N: usize>(
    totals: &mut Totals<N>,
    account: &str,
    subconto: &str,
    measures: [i64; N],
) {
    let entry = totals
        .entry((account.to_owned(), subconto.to_owned()))
        .or_insert([0; N]);
    for (total, amount) in entry.iter_mut().zip(measures) {
        *total += i128::from(amount);
    }
}

fn compare<const N: usize>(
    gate: u8,
    labels: [&str; N],
    expected: Totals<N>,
    actual: Totals<N>,
) -> Result<(usize, Vec<ReconDiscrepancy>), OlapError> {
    let keys: BTreeSet<_> = expected.keys().chain(actual.keys()).collect();
    let mut discrepancies = Vec::new();
    for key in &keys {
        let exp = expected.get(*key).copied().unwrap_or([0; N]);
        let act = actual.get(*key).copied().unwrap_or([0; N]);
        for ((e, a), field) in exp.into_iter().zip(act).zip(labels) {
            if e != a {
                // Keep the existing public discrepancy DTO. Never truncate an unrepresentable result.
                let narrow = |n| {
                    i64::try_from(n).map_err(|_| {
                        OlapError::NumericOverflow(format!(
                            "Gate {gate} {field} outside discrepancy range"
                        ))
                    })
                };
                let expected_minor = narrow(e)?;
                let actual_minor = narrow(a)?;
                discrepancies.push(ReconDiscrepancy {
                    gate,
                    account: key.0.clone(),
                    subconto: key.1.clone(),
                    field: field.to_owned(),
                    expected_minor,
                    actual_minor,
                    diff_minor: narrow(a - e)?,
                });
            }
        }
    }
    Ok((keys.len(), discrepancies))
}

/// Compare all six OSV measures per account and subconto at zero tolerance.
pub fn verify_gate2_osv_parity(
    control_1c_osv: &[OsvBalanceRow],
    aifina_gl_osv: &[OsvBalanceRow],
) -> Result<Gate2Result, OlapError> {
    let totals = |rows: &[OsvBalanceRow]| {
        let mut totals = Totals::new();
        for r in rows {
            accumulate(
                &mut totals,
                &r.account,
                &r.subconto,
                [
                    r.opening_debit_minor,
                    r.opening_credit_minor,
                    r.turnover_debit_minor,
                    r.turnover_credit_minor,
                    r.closing_debit_minor,
                    r.closing_credit_minor,
                ],
            );
        }
        totals
    };
    let (keys_checked, discrepancies) = compare(
        2,
        [
            "opening_debit_minor",
            "opening_credit_minor",
            "turnover_debit_minor",
            "turnover_credit_minor",
            "closing_debit_minor",
            "closing_credit_minor",
        ],
        totals(control_1c_osv),
        totals(aifina_gl_osv),
    )?;
    Ok(Gate2Result {
        passed: discrepancies.is_empty(),
        keys_checked,
        discrepancies,
    })
}

/// Verify Gl closing balances for settlements and every other account represented by an open item.
pub fn verify_gate3_open_items_60_62(
    aifina_gl_osv: &[OsvBalanceRow],
    open_items: &[OpenItemRow],
) -> Result<Gate3Result, OlapError> {
    let accounts: BTreeSet<_> = open_items.iter().map(|r| r.account.as_str()).collect();
    compare_open_items(
        aifina_gl_osv
            .iter()
            .filter(|r| is_settlement_60_62(&r.account) || accounts.contains(r.account.as_str())),
        open_items,
    )
}

/// Verify every supplied control key, even accounts with no seed rows.
pub(crate) fn compare_open_items<'a>(
    control: impl Iterator<Item = &'a OsvBalanceRow>,
    items: &[OpenItemRow],
) -> Result<Gate3Result, OlapError> {
    let mut gl = Totals::new();
    for r in control {
        accumulate(
            &mut gl,
            &r.account,
            &r.subconto,
            [r.closing_debit_minor, r.closing_credit_minor],
        );
    }
    let mut open = Totals::new();
    for r in items {
        accumulate(
            &mut open,
            &r.account,
            &r.subconto,
            [r.open_debit_minor, r.open_credit_minor],
        );
    }
    let (keys_checked, discrepancies) =
        compare(3, ["open_debit_minor", "open_credit_minor"], gl, open)?;
    Ok(Gate3Result {
        passed: discrepancies.is_empty(),
        keys_checked,
        discrepancies,
    })
}
