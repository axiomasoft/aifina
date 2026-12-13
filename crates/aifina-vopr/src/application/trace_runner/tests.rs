use super::*;

#[test]
fn vopr_determinism_same_seed_and_ddmin_shrink_to_le_7_steps() -> Result<(), String> {
    let cfg = CampaignConfig {
        traces: 20,
        steps: 60,
        master_seed: 0xA1F1_AA20_2600_0001,
        emit_seed_banner: false,
    };
    let a = run_campaign(cfg).map_err(|e| e.to_string())?;
    let b = run_campaign(cfg).map_err(|e| e.to_string())?;
    assert_eq!(
        (a.trace_digests.len(), &a.trace_digests),
        (20, &b.trace_digests)
    );
    assert!(a.total_faults_injected > 0 && a.total_faults_injected == b.total_faults_injected);
    assert!(BOOKS.iter().all(|x| a.books_touched.contains(*x)));
    assert!(
        CURRENCIES
            .iter()
            .all(|(c, _)| a.currencies_touched.contains(c))
    );

    let mut trace = AccountingCommandStrategy::generate_trace(0xDEAD_BEEF_0001, 116)?;
    trace.insert(15, AccountingOp::AdvanceReceipt(0, 3, 1, 10, 1_000_000));
    for p in [40, 75, 110] {
        trace.insert(p, AccountingOp::ClearAdvanceSlice(0, 3, 1, 20, 3_333));
    }
    assert!(trace.len() >= 100);
    let buggy = |ops: &[AccountingOp]| -> Result<(), String> {
        let (mut open_fx, mut n) = (0i64, 0u32);
        for op in ops {
            match *op {
                AccountingOp::AdvanceReceipt(0, 3, 1, _, amt) => open_fx += amt,
                AccountingOp::ClearAdvanceSlice(0, 3, 1, _, bp) if open_fx > 0 => {
                    n += 1;
                    open_fx -= (open_fx * i64::from(bp)) / 10_000;
                    if n == 3 {
                        return Err("INV-05_FX_ADVANCE_1_KOPECK_LOSS".to_owned());
                    }
                }
                _ => {}
            }
        }
        Ok(())
    };
    let seed = VoprSeed {
        seed: 0xDEAD_BEEF_0001,
        steps: trace.len(),
    };
    let shrunk = shrink_failing_trace(&trace, seed, buggy)?;
    assert_eq!(shrunk.error_tag, "INV-05_FX_ADVANCE_1_KOPECK_LOSS");
    assert!(shrunk.ops.len() <= 7, "got {} steps", shrunk.ops.len());
    assert!(
        shrunk
            .seed_banner
            .starts_with("AIFINA_VOPR_SEED=vopr1:0000deadbeef0001:")
    );
    assert_eq!(
        buggy(&shrunk.ops).err().as_deref(),
        Some("INV-05_FX_ADVANCE_1_KOPECK_LOSS")
    );
    Ok(())
}
