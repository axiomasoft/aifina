//! Pure scenario projections and verified narrative assembly.

pub use aifina_analytics::cfo_whatif::ephemeral_ledger_overlay;
pub use aifina_analytics::cfo_whatif::verified_narrative_assembler;
pub use aifina_analytics::cfo_whatif::whatif_shocks_and_tax_matrix;

#[cfg(test)]
mod tests {
    use super::ephemeral_ledger_overlay::EphemeralLedgerOverlay;
    use super::verified_narrative_assembler::{
        NarrativePart, NumberSlot, VerifiedNarrative, VerifiedPart,
    };
    use super::whatif_shocks_and_tax_matrix::{
        HireStaffShock, LeaseCapexShock, PriceVolumeShock, RegimeRate, TaxRegimeMatrix,
        TaxRegimeShock,
    };
    use crate::copilots::month_close::osv_before_after_simulator::{TrialBalance, TrialBalanceRow};
    use aifina_core::{CurrencyCode, RationalRate, RoundingMode, WireMoney};
    use std::collections::BTreeMap;

    #[test]
    fn copilot_cfo_whatif_overlay_and_slots_smoke() -> Result<(), Box<dyn std::error::Error>> {
        let money = |minor| WireMoney::new(minor, CurrencyCode::RUB);
        let base = TrialBalance {
            currency: CurrencyCode::RUB,
            rows: BTreeMap::from([(
                "expense".into(),
                TrialBalanceRow {
                    opening_minor: 10,
                    ..Default::default()
                },
            )]),
        };
        let mut overlay = EphemeralLedgerOverlay::new(&base);
        let shock = HireStaffShock {
            staff: 2,
            months: 3,
            monthly_wage: money(250),
            expense_account: "expense",
            payable_account: "payable",
        };
        shock.apply(&mut overlay)?;
        assert_eq!(overlay.balance("expense").closing_minor(), Ok(1510));
        assert_eq!(overlay.balance("payable").closing_minor(), Ok(-1500));
        assert_eq!(base.rows["expense"].closing_minor(), Ok(10));
        let changes: Vec<_> = overlay.changes().collect();
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].before, base.rows["expense"]);
        assert_eq!(changes[0].after.debit_turnover_minor, 1500);
        let before_failure = overlay.balance("expense");
        assert!(
            overlay
                .post("untouched", "expense", money(i64::MIN))
                .is_err()
        );
        assert_eq!(overlay.balance("expense"), before_failure);
        assert_eq!(overlay.balance("untouched"), TrialBalanceRow::default());

        assert!(
            overlay
                .post("expense", "payable", WireMoney::new(1, CurrencyCode::EUR))
                .is_err()
        );
        let rate = RationalRate::new(1, 10)?;
        PriceVolumeShock::Sales {
            receivable: "customers",
            revenue: "sales",
        }
        .apply(&mut overlay, money(1005), 1, 2, rate, RoundingMode::HalfUp)?;
        PriceVolumeShock::Purchases {
            cost: "cost",
            payable: "vendors",
        }
        .apply(
            &mut overlay,
            money(1005),
            1,
            1,
            rate,
            RoundingMode::HalfEven,
        )?;
        assert_eq!(overlay.balance("customers").closing_minor()?, 1207);
        assert_eq!(overlay.balance("vendors").closing_minor()?, -100);
        let lease = LeaseCapexShock::Lease {
            asset: "use_right",
            liability: "lease",
        };
        lease.apply(&mut overlay, money(1800))?;
        let mut purchase = EphemeralLedgerOverlay::new(&base);
        LeaseCapexShock::Purchase {
            asset: "equipment",
            funding: "cash",
        }
        .apply(&mut purchase, money(2000))?;
        assert_eq!(overlay.balance("lease").closing_minor()?, -1800);
        assert_eq!(purchase.balance("cash").closing_minor()?, -2000);
        assert_eq!(overlay.balance("cash").closing_minor()?, 0);
        let rates = TaxRegimeMatrix(BTreeMap::from([
            (
                "standard".into(),
                RegimeRate {
                    rate,
                    rounding: RoundingMode::HalfEven,
                },
            ),
            (
                "alternate".into(),
                RegimeRate {
                    rate: RationalRate::new(1, 5)?,
                    rounding: RoundingMode::Floor,
                },
            ),
        ]));
        let taxes = rates.compare(money(1005))?;
        assert_eq!(taxes["standard"], money(100));
        assert_eq!(taxes["alternate"], money(201));
        TaxRegimeShock {
            booked: taxes["standard"],
            projected: taxes["alternate"],
            expense: "tax_expense",
            payable: "tax_due",
        }
        .apply(&mut overlay)?;
        assert_eq!(overlay.balance("tax_due").closing_minor()?, -101);
        let amount = money(overlay.balance("payable").credit_turnover_minor);
        let day = aifina_core::BusinessDate::parse("2026-03-31")?;
        let scope = aifina_analytics::drilldown::uri_codec::DrilldownScope {
            org: aifina_core::OrgId::generate(),
            actor: aifina_core::ActorId::generate(),
            book: aifina_ledger::domain::coa::BookScope::Mgmt,
            account: aifina_core::AccountId::generate(),
            currency: amount.currency,
            period: aifina_core::DateRange::new(day, day)?,
        };
        let key = [73; 32];
        let uri = aifina_analytics::drilldown::uri_codec::DrilldownToken::issue(
            scope.clone(),
            1,
            &[],
            &key,
        )?;
        let slot = NumberSlot::from_trace(amount, uri.clone(), &scope, &key)?;
        let slots = BTreeMap::from([("wages".to_owned(), slot)]);
        let verified = VerifiedNarrative::assemble(
            &[
                NarrativePart::Text("Projected wages "),
                NarrativePart::Slot("wages"),
            ],
            &slots,
        )?;
        assert!(
            matches!(verified.parts(), [VerifiedPart::Text("Projected wages "), VerifiedPart::Number(slot)] if slot.amount == money(1500) && slot.drilldown_uri() == uri)
        );
        assert!(matches!(
            VerifiedNarrative::assemble(&[NarrativePart::Text("Wages +1,500")], &slots),
            Err(p) if p.code == "aifina.ai.raw_number_forbidden" && p.hint.is_some()
        ));
        assert!(matches!(
            VerifiedNarrative::assemble(&[NarrativePart::Slot("revenue")], &slots),
            Err(p) if p.code == "aifina.ai.unknown_number_slot"
        ));
        Ok(())
    }
}
