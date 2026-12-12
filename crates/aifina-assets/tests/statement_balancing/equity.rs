use super::*;

#[test]
fn signed_movements_preserve_three_date_margins() -> Result<(), String> {
    for index in 0..CASES {
        let mut next = samples(index);
        let rows = 2 + index % 8;
        let mut cells = vec![[money(0); 3]; rows];
        let mut totals = vec![0; rows];
        let mut dates = [0; 3];
        // Choose an integer witness first. Perturb each exact amount by less
        // than one unit so the original witness remains a feasible solution.
        for r in 0..rows {
            for (c, date) in dates.iter_mut().enumerate() {
                let (witness, offset) = match next() % 9 {
                    0 => (0, 0),
                    1 => (next() % 21 - 10, 0),
                    2 => (10_000_000_000, -1),
                    3 => (-10_000_000_000, 1),
                    _ => (next() % 21 - 10, next() % 199_999 - 99_999),
                };
                totals[r] += witness;
                *date += witness;
                cells[r][c] = money(witness * UNIT + offset);
            }
        }
        let mut order: Vec<_> = (0..rows).collect();
        for columns in [[0, 1, 2], [2, 0, 1], [1, 0, 2]] {
            let context = format!("seed={SEED} case={index} rows={order:?} dates={columns:?}");
            let input: Vec<_> = order
                .iter()
                .map(|&r| columns.map(|c| cells[r][c]).to_vec())
                .collect();
            let margins: Vec<_> = order.iter().map(|&r| totals[r]).collect();
            let output = balance_equity(&input, &margins, &columns.map(|c| dates[c]))
                .map_err(|e| format!("{context} {e:?}"))?;
            assert_eq!(output.len(), rows, "{context}");
            let mut observed = [0; 3];
            for (row, &r) in output.iter().zip(&order) {
                assert_eq!(row.len(), 3, "{context}");
                assert_eq!(row.iter().sum::<i64>(), totals[r], "{context} row={r}");
                for (&value, c) in row.iter().zip(columns) {
                    let exact = cells[r][c].minor;
                    assert!(
                        (value * UNIT - exact).abs() < UNIT,
                        "{context} cell={r},{c} exact={exact} value={value}"
                    );
                    observed[c] += value;
                }
            }
            assert_eq!(observed, dates, "{context}");
            order.reverse();
            if columns == [2, 0, 1] {
                order.rotate_left(1);
            }
        }
    }
    Ok(())
}

#[test]
fn presentation_breaks_ties_and_allows_reassignment() {
    let a = vec![money(50_000), money(-50_000), money(0)];
    let b = vec![money(150_000), money(50_000), money(-100_000)];
    assert_eq!(
        balance_equity(&[a, b], &[0, 1], &[2, 0, -1]),
        Ok(vec![vec![1, -1, 0], vec![1, 1, -1]])
    );
    let a = vec![money(-50_000), money(50_000), money(0)];
    let b = vec![money(50_000), money(150_000), money(-100_000)];
    assert_eq!(
        balance_equity(&[a, b], &[0, 1], &[0, 2, -1]),
        Ok(vec![vec![0, 0, 0], vec![0, 2, -1]])
    );
    let cells = [
        vec![money(90_000), money(-90_000), money(0)],
        vec![money(20_000), money(0), money(-100_000)],
    ];
    assert_eq!(
        balance_equity(&cells, &[0, 0], &[1, 0, -1]),
        Ok(vec![vec![0, 0, 0], vec![1, 0, -1]])
    );
}

#[test]
fn impossible_margins_and_malformed_cells_fail_explicitly() {
    let cells = [
        vec![money(1), money(0), money(0)],
        vec![money(1), money(0), money(0)],
        vec![money(0), money(1), money(1)],
    ];
    for (rows, dates) in [
        // Every individual margin fits locally, but two rows need the same single slot.
        ([1, 1, 1], [1, 1, 1]),
        ([1, 0, 0], [0, 0, 0]),
        ([-1, 1, 0], [0, 0, 0]),
        ([0, 0, 0], [-1, 1, 0]),
        ([2, 0, 0], [2, 0, 0]),
    ] {
        assert_eq!(
            balance_equity(&cells, &rows, &dates),
            Err(AssetError::Invalid("infeasible equity margins"))
        );
    }
    for (rows, cols) in [(2, 3), (3, 2)] {
        assert_eq!(
            balance_equity(&cells, &vec![0; rows], &vec![0; cols]),
            Err(AssetError::Invalid("equity matrix shape mismatch"))
        );
    }
    assert_eq!(
        balance_equity(&[vec![Money::zero(CurrencyCode::USD)]], &[0], &[0]),
        Err(currency_error())
    );
}
