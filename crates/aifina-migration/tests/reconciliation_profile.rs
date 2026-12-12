//! Keep this reducer measurement in a single-test process.
use aifina_migration::{OpenItemRow, OsvBalanceRow, run_3gate_reconciliation};
use arrow::array::{ArrayRef, Int64Array, RecordBatch, StringArray};
use std::{sync::Arc, time::Instant};

#[cfg(target_os = "linux")]
fn rss_kib(field: &str) -> Result<u64, Box<dyn std::error::Error>> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    Ok(status
        .lines()
        .find_map(|line| line.strip_prefix(field))
        .and_then(|v| v.split_whitespace().next())
        .ok_or("missing RSS")?
        .parse()?)
}

#[test]
fn half_million_legs_preserve_totals_beyond_signed_i64() -> Result<(), Box<dyn std::error::Error>> {
    let legs = RecordBatch::try_from_iter(vec![
        (
            "account",
            Arc::new(StringArray::from_iter_values(
                ["62", "000.BAL", "000.BAL", "60"]
                    .into_iter()
                    .cycle()
                    .take(500_000),
            )) as ArrayRef,
        ),
        (
            "debit_minor",
            Arc::new(Int64Array::from_iter_values(
                [40_000_000_000_000_i64, 0]
                    .into_iter()
                    .cycle()
                    .take(500_000),
            )),
        ),
        (
            "credit_minor",
            Arc::new(Int64Array::from_iter_values(
                [0, 40_000_000_000_000_i64]
                    .into_iter()
                    .cycle()
                    .take(500_000),
            )),
        ),
    ])?;
    let control: Vec<_> = (0..1000)
        .map(|key| OsvBalanceRow {
            account: if key % 2 == 0 { "62" } else { "60" }.into(),
            subconto: key.to_string(),
            closing_debit_minor: if key % 2 == 0 {
                10_000_000_000_000_000
            } else {
                0
            },
            closing_credit_minor: if key % 2 == 1 {
                10_000_000_000_000_000
            } else {
                0
            },
            ..Default::default()
        })
        .collect();
    let gl: Vec<_> = (0..500_000)
        .map(|i| OsvBalanceRow {
            account: if i % 2 == 0 { "62" } else { "60" }.into(),
            subconto: (i % 1000).to_string(),
            closing_debit_minor: if i % 2 == 0 { 20_000_000_000_000 } else { 0 },
            closing_credit_minor: if i % 2 == 1 { 20_000_000_000_000 } else { 0 },
            ..Default::default()
        })
        .collect();
    let items: Vec<_> = (0..250_000)
        .map(|i| OpenItemRow {
            account: if i % 2 == 0 { "62" } else { "60" }.into(),
            subconto: (i % 1000).to_string(),
            open_debit_minor: if i % 2 == 0 { 40_000_000_000_000 } else { 0 },
            open_credit_minor: if i % 2 == 1 { 40_000_000_000_000 } else { 0 },
        })
        .collect();
    #[cfg(target_os = "linux")]
    let (baseline, prior_peak) = (rss_kib("VmRSS:")?, rss_kib("VmHWM:")?);
    let start = Instant::now();
    let r = run_3gate_reconciliation(std::slice::from_ref(&legs), &control, &gl, &items)?;
    let elapsed = start.elapsed();
    eprintln!("reduction elapsed={elapsed:?}");
    #[cfg(target_os = "linux")]
    {
        let peak = rss_kib("VmHWM:")?;
        eprintln!(
            "fixture RSS={baseline} KiB, fixture high-water={prior_peak} KiB, peak RSS={peak} KiB, growth={} KiB",
            peak.saturating_sub(prior_peak)
        );
    }
    assert!(r.passed);
    assert_eq!(r.gate1.rows_scanned, 500_000);
    assert_eq!(r.gate1.total_debit_minor, "10000000000000000000");
    assert_eq!(r.gate1.total_credit_minor, "10000000000000000000");
    assert_eq!(r.gate1.account_000_subaccount_nets["000.BAL"], "0");
    assert_eq!((r.gate2.keys_checked, r.gate3.keys_checked), (1000, 1000));
    Ok(())
}
