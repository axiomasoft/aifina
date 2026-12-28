//! Bounded exact integer subset-sum solver delegated to [`erp_sdk_banking`].
pub use erp_sdk_banking::acquiring::subset_sum_solver::{
    ShiftCandidate, SubsetMatch, SubsetSumShiftSolver,
};

#[test]
fn acquiring_solver_latency() -> Result<(), Box<dyn std::error::Error>> {
    use crate::dedup::StatementScope;
    use aifina_core::{BusinessDate, CurrencyCode, OrgId, PrefixedUlid, WireMoney};
    use std::time::{Duration, Instant};
    let date = BusinessDate::parse("2026-04-13")?;
    let scope = StatementScope {
        org: OrgId::from_parts(0, 0, 1),
        account: PrefixedUlid::from_parts("pay", 0, 0, 1)?,
    };
    let money = |n| WireMoney::new(n, CurrencyCode::RUB);
    let mut shifts = Vec::new();
    for i in 0..25 {
        shifts.push(ShiftCandidate {
            scope: scope.clone(),
            shift_id: PrefixedUlid::from_parts("doc", 0, 0, i)?,
            closed_on: date,
            net: money(1 << i),
        });
    }
    let solve =
        |s: &[ShiftCandidate]| SubsetSumShiftSolver::solve(&scope, date, money(0xaaaaaa), s);
    let start = Instant::now();
    let result = solve(&shifts[..24])?;
    let elapsed = start.elapsed();
    eprintln!("24 shifts in {elapsed:?}");
    assert!(cfg!(debug_assertions) || elapsed < Duration::from_millis(2));
    let ids = (1..24)
        .step_by(2)
        .map(|i| PrefixedUlid::from_parts("doc", 0, 0, i))
        .collect::<Result<_, _>>()?;
    assert_eq!(result, SubsetMatch::SubsetSumProvisional(ids));
    assert_eq!(solve(&shifts)?, SubsetMatch::DiscrepancyHold);
    shifts[0].net = money(2);
    assert_eq!(solve(&shifts[..24])?, SubsetMatch::DiscrepancyHold);
    Ok(())
}
