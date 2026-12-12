//! Conservation across regional tax allocations and deferred tax channels.
#![forbid(unsafe_code)]
#[path = "support/pbu.rs"]
mod pbu;
mod support;

use aifina_pack_ru_wasm::json::{req_i64, req_str};
use proptest::{prelude::*, test_runner::RngSeed};
use support::{metadata, minor, money, run};

fn seeded(cases: u32, seed: u64) -> ProptestConfig {
    ProptestConfig {
        rng_seed: RngSeed::Fixed(seed),
        failure_persistence: None,
        ..ProptestConfig::with_cases(cases)
    }
}

proptest! {
    #![proptest_config(seeded(500, 0xA55E_7001))]
    #[test]
    fn regional_tax_and_shares_are_conserved(
        branches in prop::collection::vec((1_i64..=100_000, 0_i64..=999_999_999), 1..=25),
        total in -10_000_000_000_i64..=10_000_000_000,
    ) {
        let rows = branches.iter().enumerate().map(|(i, (fot, residual))| format!(
            r#"{{"kpp":"77{i:07}","oktmo":"45000000","is_head":{},"fot_or_headcount":"{fot}","os_residual":{}}}"#,
            i == 0, money(*residual)
        )).collect::<Vec<_>>();
        let fields = format!(r#""branches":[{}],"rb_tax_total":{}"#, rows.join(","), money(total));
        let ds = run("RU_OSNO_BRANCH_APP5", &fields).map_err(|e| TestCaseError::fail(e.detail))?;
        prop_assert_eq!(ds.len(), branches.len());
        let (mut shares, mut taxes) = (0, 0);
        for (i, d) in ds.iter().enumerate() {
            let m = metadata(d).map_err(|e| TestCaseError::fail(e.detail))?;
            let kpp = format!("77{i:07}");
            prop_assert_eq!(req_str(&m, "kpp"), Ok(kpp.as_str()));
            prop_assert_eq!(d.gl_account_code.as_deref(), Some("68.04.1"));
            let share = req_i64(&m, "share_1e7").map_err(|e| TestCaseError::fail(e.detail))?;
            let tax = minor(&m, "rb_tax").map_err(|e| TestCaseError::fail(e.detail))?;
            prop_assert_eq!(share, d.base_minor);
            prop_assert_eq!(tax, d.tax_minor * i64::from(d.sign));
            shares += share;
            taxes += tax;
        }
        prop_assert_eq!((shares, taxes), (10_000_000, total));
    }
}

proptest! {
    #![proptest_config(seeded(1000, 0xA55E_7002))]
    #[test]
    fn deferred_balances_reconcile_to_all_three_channels(
        open in prop::array::uniform3(-100_000_i64..=100_000),
        closing in prop::array::uniform5(-10_000_000_i64..=10_000_000),
        profit in -100_000_000_i64..=100_000_000,
        rate in prop_oneof![Just(5_i64), Just(20), Just(25)],
    ) {
        let [loss, asset, asset_basis, debt, debt_basis] = closing;
        let ds = pbu::portfolio(rate, profit, [
            [-open[0].abs(), 0, loss],
            [open[1], asset, asset_basis],
            [open[2], debt, debt_basis],
        ]).map_err(|e| TestCaseError::fail(e.detail))?;
        let actual = pbu::channels(&ds).map_err(|e| TestCaseError::fail(e.detail))?;
        // Independent signed half-up oracle on each closing balance less opening.
        let closing_net = |v: i64| v.signum() * ((v.abs() * rate + 50) / 100);
        prop_assert_eq!(actual, [
            closing_net(loss.abs()) - open[0].abs() * 20,
            closing_net(asset_basis - asset) + open[1] * 20,
            closing_net(debt - debt_basis) + open[2] * 20,
        ]);
    }
}
