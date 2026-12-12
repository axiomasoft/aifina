//! Seeded track partition, deadline and calendar invariants.
use aifina_config_marketplaces::compliance::*;
use aifina_core::{BusinessDate, RoundingMode};
use proptest::{
    prelude::*,
    test_runner::{RngSeed, TestRunner},
};
use std::collections::{BTreeMap, BTreeSet};

fn policy() -> CompliancePolicy {
    CompliancePolicy {
        buyout_invoice_days: 7,
        customs_stat_working_days: 10,
        import_declaration_day: 20,
        zero_rate_confirm_days: 180,
        rounding_mode: RoundingMode::HalfUp,
        recalc_account_role: "68.22".into(),
    }
}

#[test]
fn duplicate_buyout_is_a_conflict() -> Result<(), Box<dyn std::error::Error>> {
    let date = BusinessDate::new(2026, 4, 26)?;
    let r = route_cross_border(
        (date, Some(date)),
        (true, Direction::Export, false),
        &policy(),
        &BTreeMap::new(),
    )?;
    let error = verify_track_disjointness([("a", &r), ("a", &r)])
        .err()
        .ok_or("duplicate")?;
    assert_eq!(
        (error.status, error.code.as_str()),
        (409, "aifina.validation.invalid_payload")
    );
    Ok(())
}

fn fault<T>(result: Result<T, aifina_core::ProblemDetails>) -> Option<(u16, String)> {
    result.err().map(|e| (e.status, e.code))
}

#[test]
fn every_line_has_one_track_and_exact_deadlines() -> Result<(), Box<dyn std::error::Error>> {
    use ComplianceTrack::*;
    use Direction::*;
    use QueueStatus::*;
    let mut runner = TestRunner::new(ProptestConfig {
        cases: 500,
        rng_seed: RngSeed::Fixed(0xEAE0_0607),
        failure_persistence: None,
        ..ProptestConfig::default()
    });
    let cases = (
        0usize..4,
        0i8..=12,
        1i8..=10,
        prop::collection::vec(0usize..4, 4..32),
        1i8..=10,
    );
    runner.run(&cases, |(sample, days_off, short, choices, gap)| {
        let (eco, upd, year, month, confirm) = [
            ("2026-04-26", "2026-04-30", 2026, 5, "2026-10-23"),
            ("2026-05-15", "2026-05-22", 2026, 6, "2026-11-11"),
            ("2026-12-31", "2026-12-31", 2027, 1, "2027-06-29"),
            ("2028-02-29", "2028-02-29", 2028, 3, "2028-08-27"),
        ][sample];
        let date = BusinessDate::parse(eco)?;
        let upd = BusinessDate::parse(upd)?;
        let confirm = BusinessDate::parse(confirm)?;
        let day = |d| BusinessDate::new(year, month, d);
        let mut cal = BTreeMap::new();
        for d in 1..=22 {
            cal.insert(
                day(d)?,
                if d <= days_off {
                    DayKind::NonWorking
                } else if d == days_off + short {
                    DayKind::Shortened
                } else {
                    DayKind::Working
                },
            );
        }
        let stat = day(days_off + 10)?;
        let imp = day(20)?;
        let expect = [
            (
                (true, Export, false),
                MarketplaceBuyoutDomestic,
                ExemptFiledByMarketplace,
                Some(upd),
                None,
                None,
                None,
                upd,
            ),
            (
                (false, Export, true),
                DirectExportCustoms,
                Pending,
                None,
                Some(stat),
                None,
                Some(confirm),
                stat,
            ),
            (
                (false, Export, false),
                DirectExportB2cEcom,
                Pending,
                None,
                Some(stat),
                None,
                None,
                stat,
            ),
            (
                (false, Import, true),
                CrossBorderImport,
                Pending,
                None,
                Some(stat),
                Some(imp),
                None,
                stat.min(imp),
            ),
        ];
        let (mut buyouts, mut direct) = (BTreeSet::new(), BTreeSet::new());
        let mut rows = Vec::new();
        let count = choices.len() + 4;
        for (id, index) in (0..4).chain(choices).enumerate() {
            let (flags, track, status, buyout, customs, decl, zero, sla) = expect[index];
            let r = route_cross_border((date, Some(date)), flags, &policy(), &cal)?;
            prop_assert_eq!(
                (
                    r.track,
                    r.status,
                    r.buyout_due_on,
                    r.customs_stat_due_on,
                    r.import_declaration_due_on,
                    r.zero_rate_confirm_due_on,
                    r.sla_due_on
                ),
                (track, status, buyout, customs, decl, zero, sla)
            );
            if r.track == MarketplaceBuyoutDomestic {
                buyouts.insert(id);
            } else {
                direct.insert(id);
            }
            rows.push((id.to_string(), r));
        }
        prop_assert!(buyouts.is_disjoint(&direct));
        prop_assert_eq!(
            buyouts.union(&direct).copied().collect::<Vec<_>>(),
            (0..count).collect::<Vec<_>>()
        );
        verify_track_disjointness(rows.iter().map(|(id, r)| (id.as_str(), r)))?;
        let invalid = |status| Some((status, "aifina.validation.invalid_payload".to_string()));
        for index in 0..4 {
            let r = &rows[index].1;
            for other in [r, &rows[0].1, &rows[1].1] {
                prop_assert_eq!(
                    fault(verify_track_disjointness([("x", r), ("x", other)])),
                    invalid(409)
                );
            }
            let mut wrong = *r;
            wrong.zero_rate_confirm_due_on = if index == 1 { None } else { Some(date) };
            prop_assert_eq!(
                fault(verify_track_disjointness([("x", &wrong)])),
                invalid(409)
            );
        }
        cal.remove(&day(gap)?);
        for flags in [
            (true, Import, false),
            (false, Export, false),
            (false, Import, true),
        ] {
            prop_assert_eq!(
                fault(route_cross_border((date, None), flags, &policy(), &cal)),
                invalid(422)
            );
        }
        Ok(())
    })?;
    Ok(())
}
