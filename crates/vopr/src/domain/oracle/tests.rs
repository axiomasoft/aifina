use super::*;

fn mk(id: &str, day: i32, dt: i64, kt: i64, storno: bool) -> OracleEntry {
    OracleEntry {
        org: "org_1".into(),
        entry_id: id.into(),
        book: "RSBU".into(),
        day,
        period_yyyymm: 202601,
        cur: *b"RUB",
        is_red_storno: storno,
        lines: vec![
            ("62.01".into(), dt, 0, false, None),
            ("90.01".into(), 0, kt, false, None),
        ],
    }
}

#[test]
fn vopr_12_safety_invariants_and_4_metamorphic_laws() -> Result<(), String> {
    let mut base = ShadowOracle::default();
    base.record_entry(mk("jrn_1", 10, 10_000, 10_000, false), true);
    base.advance_vat_remaining
        .insert(("org_1".into(), "cnt_1".into()), 2_000);
    base.invoice_paid
        .insert(("org_1".into(), "inv_1".into()), (10_000, 5_000));
    base.stock_lots
        .insert(("org_1".into(), "lot_1".into()), (1_000_000, 4_000));
    base.close_period("org_1", 10);
    base.assert_all_12_invariants(1, true)?;

    let chk = |tag: &str, f: fn(&mut ShadowOracle)| -> Result<(), String> {
        let mut c = base.clone();
        f(&mut c);
        let err = c
            .assert_all_12_invariants(2, true)
            .err()
            .ok_or_else(|| format!("{tag} missed"))?;
        assert!(err.contains(tag), "expected {tag}, got {err}");
        Ok(())
    };
    chk("INV-01", |o| {
        o.book_balance_drift
            .insert(("org_1".into(), "RSBU".into(), *b"RUB"), (1, 0));
    })?;
    chk("INV-02", |o| {
        o.record_entry(mk("jrn_b", 12, 500, 499, false), true)
    })?;
    chk("INV-03", |o| o.rls_or_sensitive_leaks = 1)?;
    chk("INV-04", |o| o.duplicate_doc_number_events = 1)?;
    chk("INV-05", |o| {
        o.advance_vat_remaining
            .insert(("org_1".into(), "cnt_1".into()), -1);
    })?;
    chk("INV-06", |o| {
        o.record_entry(mk("jrn_l", 9, 100, 100, false), true)
    })?;
    chk("INV-07", |o| o.idempotency_violations = 1)?;
    chk("INV-08", |o| {
        o.record_entry(mk("jrn_n", 12, 100, 100, false), false)
    })?;
    chk("INV-09", |o| o.integrity_violations = 1)?;
    chk("INV-10", |o| {
        o.stock_lots
            .insert(("org_1".into(), "lot_1".into()), (0, 1));
    })?;
    chk("INV-11", |o| {
        o.storno_ceiling
            .insert(("org_1".into(), "jrn_1".into()), (10_000, 10_001));
    })?;
    chk("INV-12", |o| o.genesis_or_dual_db_mismatches = 1)?;

    assert_ne!(base.verify_law1_genesis_and_rollup_parity()?, [0u8; 32]);
    let mut drifted = base.clone();
    drifted.record_entry(mk("jrn_2", 15, 200, 200, false), false);
    assert!(drifted.verify_law1_genesis_and_rollup_parity().is_err());

    let mut st = base.clone();
    st.record_entry(mk("jrn_d", 15, 5_000, 5_000, false), true);
    st.apply_storno_ceiling("org_1", "jrn_d", 5_000)?;
    st.record_entry(mk("jrn_d_rev", 15, -5_000, -5_000, true), true);
    ShadowOracle::verify_law2_red_storno_reversibility(&base, &st)?;
    assert!(ShadowOracle::verify_law2_red_storno_reversibility(&base, &drifted).is_err());

    let r = |n, d| RationalRate::new(n, d).map_err(|e| e.to_string());
    let sched = TaxScheduleConfig {
        brackets: vec![
            TaxBracket(Some(240_000_000), r(13, 100)?),
            TaxBracket(Some(500_000_000), r(15, 100)?),
            TaxBracket(None, r(18, 100)?),
        ],
        rounding: RoundingMode::HalfUp,
    };
    let incs = [100_000_000, 200_000_000, -10_000_000, 300_000_000];
    let tax_total = ShadowOracle::verify_law3_tax_scale_self_stabilization(&sched, &incs)?;
    assert_eq!(tax_total, sched.evaluate(590_000_000)?);
    let naive = incs
        .iter()
        .try_fold(0i64, |a, &x| Ok::<_, String>(a + sched.evaluate(x)?))?;
    assert_ne!(naive, tax_total);

    let ta = [
        ThresholdEvent("L1".into(), 500, 0),
        ThresholdEvent("L1".into(), 0, 700),
        ThresholdEvent("L2".into(), 300, 300),
    ];
    let tb = [ta[2].clone(), ta[1].clone(), ta[0].clone()];
    let ca = [
        ClearingEvent("C1".into(), 1_000),
        ClearingEvent("C2".into(), -400),
        ClearingEvent("C1".into(), -250),
    ];
    let cb = [ca[2].clone(), ca[0].clone(), ca[1].clone()];
    assert_ne!(
        ShadowOracle::verify_law4_permutation_invariance(&ta, &tb, &ca, &cb)?,
        [0u8; 32]
    );
    assert!(
        ShadowOracle::verify_law4_permutation_invariance(
            &ta,
            &tb,
            &ca,
            &[ClearingEvent("C1".into(), 751)]
        )
        .is_err()
    );
    Ok(())
}
