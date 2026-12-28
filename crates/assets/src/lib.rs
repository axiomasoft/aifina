//! Asset commissioning, temporal estimates and depreciation calculations.
#![forbid(unsafe_code)]

pub mod adapters;
pub mod bfo_balancer;
pub mod capex_and_commissioning;
pub mod commands;
pub mod depreciation_engine;
pub mod lease;
pub mod model;
pub mod temporal_revision;

pub use bfo_balancer::{BalanceLine, BalancedStatement, MaturitySplit};

#[cfg(test)]
mod asset_core_smoke {
    use crate::{
        capex_and_commissioning::*, commands::*, depreciation_engine::*, model::*,
        temporal_revision::*,
    };
    use aifina_core::{
        BusinessDate, CurrencyCode, Money, OrgId, QtyScaled11, domain::temporal::ValidInterval,
    };

    fn rub(minor: i64) -> Money {
        Money {
            minor,
            currency: CurrencyCode::RUB,
        }
    }

    fn revision() -> Result<AssetRevision, AssetError> {
        let start = BusinessDate::new(2026, 1, 1)?;
        Ok(AssetRevision {
            key: AssetKey {
                org_id: OrgId::from_parts(1, 0, 1),
                asset_id: AssetId::from_parts(1, 0, 2),
            },
            class: AssetClass::Fixed,
            valid: ValidInterval {
                valid_from: start,
                valid_to: None,
            },
            opening: rub(150_000_000),
            estimate: BookEstimate {
                salvage: rub(30_000_000),
                months: 36,
                method: DepreciationMethod::Linear,
            },
            tax: TaxSchedule {
                start,
                basis: rub(150_000_000),
                months: 36,
            },
        })
    }

    fn boundary(date: BusinessDate) -> EffectiveChange {
        EffectiveChange {
            effective_on: date,
            locked_through: None,
            prior_units: 0,
        }
    }

    #[test]
    fn fsbu6_salv_012_telescopic_and_prospective_revision() -> Result<(), AssetError> {
        let original = revision()?;
        let cut = BusinessDate::new(2027, 1, 1)?;
        let split = supersede(
            &original,
            ReviseAsset {
                change: boundary(cut),
                valuation: Valuation::Unchanged,
                estimate: BookEstimate {
                    salvage: rub(14_000_000),
                    months: 24,
                    ..original.estimate
                },
            },
        )?;
        let (mut bu, mut nu) = (0, 0);
        let production = Production::default();
        for elapsed in 1..=37 {
            let next = BusinessDate::new(2026 + elapsed / 12, (elapsed % 12 + 1) as i8, 1)?;
            let end = next.checked_add_days(-1)?;
            let entry = depreciate(&original, end, production)?;
            bu += entry.bu.minor;
            nu += entry.nu.minor;
            match elapsed {
                1 => assert_eq!((entry.bu, entry.nu), (rub(3_333_333), rub(4_166_667))),
                2 => assert_eq!(entry.bu, rub(3_333_334)),
                36 => assert_eq!(
                    (entry.closing_nbv, entry.closing_nu),
                    (rub(30_000_000), rub(0))
                ),
                37 => assert_eq!((entry.bu, entry.nu), (rub(0), rub(0))),
                _ => {}
            }
            if end < cut {
                assert_eq!(depreciate(&split.history, end, production)?, entry);
                assert_eq!(
                    depreciate(&split.successor, end, production),
                    Err(AssetError::OutsideRevision)
                );
            } else {
                assert_eq!(
                    depreciate(&split.history, end, production),
                    Err(AssetError::OutsideRevision)
                );
                let revised = depreciate(&split.successor, end, production)?;
                assert_eq!(revised.bu, rub(if elapsed <= 36 { 4_000_000 } else { 0 }));
                assert_eq!(revised.nu, entry.nu);
            }
        }
        assert_eq!((bu, nu), (120_000_000, 150_000_000));
        assert_eq!(split.successor.opening, rub(110_000_000));
        assert_eq!(original.valid.valid_to, None);
        Ok(())
    }

    #[test]
    fn capex_low_value_offbalance_and_oci83_disposal() -> Result<(), AssetError> {
        let old = revision()?;
        let mut row = CipCostItem {
            key: old.key.clone(),
            id: aifina_core::PrefixedUlid::from_parts("cip", 1, 0, 3)
                .map_err(|_| AssetError::Invalid("fixture id"))?,
            cost: rub(12_000_000),
        };
        let policy = CommissionPolicy {
            low_value_limit: rub(15_000_000),
            nu_amort_bonus_bps: 1000,
        };
        let commission = |row: &CipCostItem| {
            commission_asset(&old.key, old.class, std::slice::from_ref(row), policy)
        };
        assert_eq!(
            row.capitalize(old.class, CapitalCostSource::Supplier)?,
            JournalEffect {
                debit: "08.04",
                credit: "60",
                amount: row.cost
            }
        );
        let result = commission(&row)?;
        assert!(result.no_partial_split);
        assert_eq!(
            (result.book_basis, result.nu_expense, result.nu_basis),
            (rub(0), rub(1_200_000), rub(10_800_000))
        );
        assert_eq!(
            result.effects,
            [
                JournalEffect {
                    debit: "26",
                    credit: "08.04",
                    amount: row.cost
                },
                JournalEffect {
                    debit: "012",
                    credit: "000.OB",
                    amount: row.cost
                },
            ]
        );
        row.cost = rub(10_000_000);
        assert_eq!(commission(&row)?.nu_basis, rub(0));
        row.key.org_id = OrgId::from_parts(2, 0, 1);
        assert!(commission(&row).is_err());

        let fair_value = rub(166_666_667);
        let split = supersede(
            &old,
            ReviseAsset {
                change: boundary(BusinessDate::new(2026, 2, 1)?),
                estimate: BookEstimate {
                    salvage: rub(6_666_667),
                    months: 20,
                    ..old.estimate
                },
                valuation: Valuation::Revalue {
                    fair_value,
                    destination: TaxDestination::Oci83,
                    tax_rate: aifina_core::RationalRate::new(1, 4)?,
                },
            },
        )?;
        assert_eq!(
            split.effects,
            [
                JournalEffect {
                    debit: "01",
                    credit: "83",
                    amount: rub(20_000_000)
                },
                JournalEffect {
                    debit: "83.09",
                    credit: "77",
                    amount: rub(5_000_000)
                },
            ]
        );
        let march = BusinessDate::new(2026, 3, 1)?;
        let (final_revision, fact) = dispose_asset(&split.successor, boundary(march))?;
        assert_eq!(final_revision.valid.valid_to, Some(march));
        let event = fact
            .outbox(row.id, 123)
            .map_err(|_| AssetError::Invalid("invalid JCS"))?;
        assert_eq!(event.org_id, old.key.org_id);
        assert_eq!(event.topic, "AssetDisposedEvent");
        assert_eq!(
            event.payload_jcs,
            format!(
                r#"{{"assetId":"{}","carryingAmount":{{"currency":"RUB","minor":"158666667"}},"disposedOn":"2026-03-01","taxBasis":{{"currency":"RUB","minor":"141666667"}}}}"#,
                old.key.asset_id.as_str()
            )
        );
        Ok(())
    }

    #[test]
    fn diminishing_production_and_impairment_use_remaining_basis() -> Result<(), AssetError> {
        let mut asset = revision()?;
        asset.estimate.months = 3;
        asset.estimate.method = DepreciationMethod::Diminishing;
        let end = BusinessDate::new(2026, 1, 31)?;
        let entry = depreciate(&asset, end, Production::default())?;
        use aifina_ledger::ports::month_close::{AssetDepreciationClosePort, MonthCloseStageData};
        let stage = MonthCloseStageData {
            assets: vec![entry.close_input()],
            ..Default::default()
        };
        assert_eq!(stage.asset_schedules()[0].bu_minor, 60_000_000);
        let date = BusinessDate::new(2026, 2, 1)?;
        let revise = ReviseAsset {
            change: boundary(date),
            estimate: asset.estimate,
            valuation: Valuation::Impair {
                recoverable: rub(80_000_000),
            },
        };
        for (class, account) in [
            (AssetClass::Fixed, "02.04"),
            (AssetClass::Intangible, "05.04"),
        ] {
            asset.class = class;
            assert_eq!(
                supersede(&asset, revise)?.effects,
                [JournalEffect {
                    debit: "91.02",
                    credit: account,
                    amount: rub(10_000_000)
                }]
            );
        }
        let locked = ReviseAsset {
            change: EffectiveChange {
                locked_through: Some(date),
                ..revise.change
            },
            ..revise
        };
        assert!(matches!(
            supersede(&asset, locked),
            Err(AssetError::PeriodLocked)
        ));
        asset.estimate.method = DepreciationMethod::UnitsOfProd(QtyScaled11(300));
        assert_eq!(
            depreciate(
                &asset,
                end,
                Production {
                    before: 0,
                    after: 100
                }
            )?
            .bu,
            rub(40_000_000)
        );
        assert_eq!(nonlinear_pool_charge(rub(101), 5000)?, rub(51));
        let other = AssetId::from_parts(1, 0, 3);
        let members = [
            (asset.key.clone(), rub(1)),
            (
                AssetKey {
                    asset_id: other.clone(),
                    ..asset.key.clone()
                },
                rub(1),
            ),
        ]
        .into();
        let shares = allocate_nonlinear_pool(&members, 5000)?;
        assert_eq!(shares[asset.key.asset_id.as_str()], rub(1));
        assert_eq!(shares[other.as_str()], rub(0));
        Ok(())
    }
}

/// Re-exported pure asset depreciation/discounting primitives from `aifina-sdk-accounting`.
pub use aifina_sdk_accounting as sdk_accounting;
