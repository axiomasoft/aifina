use super::*;

#[test]
fn signed_thresholds_round_once() -> Result<(), AssetError> {
    // Half away from zero, nearest even, floor, ceiling.
    const EXPECT: &[(i64, [i64; 4])] = &[
        (-250_000, [-3, -2, -3, -2]),
        (-150_000, [-2, -2, -2, -1]),
        (-100_001, [-1, -1, -2, -1]),
        (-100_000, [-1, -1, -1, -1]),
        (-99_999, [-1, -1, -1, 0]),
        (-50_001, [-1, -1, -1, 0]),
        (-50_000, [-1, 0, -1, 0]),
        (-49_999, [0, 0, -1, 0]),
        (-1, [0, 0, -1, 0]),
        (0, [0, 0, 0, 0]),
        (1, [0, 0, 0, 1]),
        (49_999, [0, 0, 0, 1]),
        (50_000, [1, 0, 0, 1]),
        (50_001, [1, 1, 0, 1]),
        (99_999, [1, 1, 0, 1]),
        (100_000, [1, 1, 1, 1]),
        (100_001, [1, 1, 1, 2]),
        (150_000, [2, 2, 1, 2]),
        (250_000, [3, 2, 2, 3]),
    ];
    for &(minor, expected) in EXPECT {
        for (mode, want) in MODES.into_iter().zip(expected) {
            let sheet = balance_statement(&[line("1250", minor)], &[line("1300", minor)], mode)?;
            assert_eq!(
                (sheet.total, sheet.assets["1250"], sheet.liabilities["1300"]),
                (want, want, want),
                "{minor} {mode:?}"
            );
            assert_eq!(sheet.plug_trace_jcs, "[]");
        }
    }
    Ok(())
}

#[test]
fn code_ties_and_signed_plugs_have_exact_canonical_traces() -> Result<(), AssetError> {
    let (a, b) = pair(0);
    let sheet = balance_statement(&a, &b, HalfUp)?;
    assert_eq!(sheet.total, 7);
    assert_eq!(
        ["a", "b", "c", "d", "e"].map(|code| sheet.assets[code]),
        [2, 2, 1, 1, 1]
    );
    assert_eq!([sheet.liabilities["x"], sheet.liabilities["y"]], [4, 3]);
    assert_eq!(
        sheet.plug_trace_jcs,
        concat!(
            r#"[{"code":"a","delta_thousands":"1","reason":"LARGEST_REMAINDER","side":"assets"},"#,
            r#"{"code":"b","delta_thousands":"1","reason":"LARGEST_REMAINDER","side":"assets"},"#,
            r#"{"code":"y","delta_thousands":"-1","reason":"LARGEST_REMAINDER","side":"liabilities"}]"#
        )
    );
    let signed = balance_statement(
        &[line("z", 150_000), line("a", -150_000)],
        &[line("b", -50_000), line("y", 50_000)],
        HalfUp,
    )?;
    assert_eq!([signed.assets["a"], signed.assets["z"]], [-1, 1]);
    assert_eq!([signed.liabilities["b"], signed.liabilities["y"]], [0, 0]);
    let side = |sign: i64| {
        [
            line("1250", sign * 50_000),
            line("1300", sign * 50_000),
            Line {
                frozen: true,
                ..line("fixed", sign * 50_000)
            },
            Line {
                frozen: true,
                ..line("other", sign * 50_000)
            },
            line("zero", 0),
            Line {
                plug: true,
                ..line("plug", -sign * 200_000)
            },
        ]
    };
    let sheet = balance_statement(&side(1), &side(-1), HalfUp)?;
    assert_eq!(sheet.total, 0);
    let codes = ["1250", "1300", "fixed", "other", "zero", "plug"];
    assert_eq!(codes.map(|c| sheet.assets[c]), [1, 1, 1, 1, 0, -4]);
    assert_eq!(codes.map(|c| sheet.liabilities[c]), [-1, -1, -1, -1, 0, 4]);
    assert_eq!(
        sheet.plug_trace_jcs,
        concat!(
            r#"[{"code":"plug","delta_thousands":"-2","reason":"PLUG","side":"assets"},"#,
            r#"{"code":"plug","delta_thousands":"2","reason":"PLUG","side":"liabilities"}]"#
        )
    );
    Ok(())
}

#[test]
fn invalid_sources_and_ineligible_plugs_fail_on_either_side() {
    let invalid = |lines: &[Line], total, why| {
        let control = [line("total", total)];
        for (a, b) in [(lines, &control[..]), (&control[..], lines)] {
            assert_eq!(
                balance_statement(a, b, HalfUp),
                Err(AssetError::Invalid(why))
            );
        }
    };
    for code in ["1250", "1300", "fixed", "zero", "none"] {
        let mut lines = [
            line("1250", 50_000),
            line("1300", 50_000),
            Line {
                frozen: true,
                ..line("fixed", 100_000)
            },
            line("zero", 0),
        ];
        for l in &mut lines {
            l.plug = l.code == code;
        }
        invalid(&lines, 200_000, "frozen lines require an adjustable plug");
    }
    for lines in [[line("", 1), line("b", 2)], [line("a", 1), line("a", 2)]] {
        invalid(&lines, 3, "missing or duplicate statement line code");
    }
    let plug = |code| Line {
        plug: true,
        ..line(code, 1)
    };
    invalid(
        &[plug("a"), plug("b")],
        2,
        "multiple plug lines on one side",
    );
    invalid(
        &[plug("1250"), plug("1300")],
        2,
        "multiple plug lines on one side",
    );
    for mode in [HalfUp, WholeUnitHalfUp] {
        assert_eq!(
            balance_statement(&[line("a", 1)], &[], mode),
            Err(AssetError::Invalid(
                "statement is unbalanced in minor units"
            ))
        );
    }
    assert_eq!(
        balance_statement(&[], &[], WholeUnitHalfUp),
        Err(AssetError::Invalid(
            "rounding mode must apply to single thousands"
        ))
    );
    assert_eq!(
        balance_statement(&[line("a", 50_000)], &[line("b", 50_000)], WholeUnitHalfUp),
        Err(AssetError::Invalid(
            "rounding mode must apply to single thousands"
        ))
    );
    let foreign = Line {
        amount: Money::zero(CurrencyCode::USD),
        ..line("a", 0)
    };
    assert_eq!(
        balance_statement(&[], &[foreign], HalfUp),
        Err(currency_error())
    );
    for v in [i64::MIN, i64::MAX] {
        assert_eq!(
            balance_statement(&[line("a", v)], &[], HalfUp),
            Err(AssetError::Money(MoneyError::AmountOutOfRange(v)))
        );
    }
}
