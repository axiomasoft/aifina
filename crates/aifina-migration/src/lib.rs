//! 1C Migration & 3-Gate exact-kopeck reconciler (`aifina-migration`, 0 DuckDB).
//!
//! Hosts `mig_3gate_recon` moved from `aifina-olap` per `00-ARCHITECTURE-OVERRIDE.md §5`.

#![forbid(unsafe_code)]

pub mod ingest;
pub mod mig_3gate_recon;
#[cfg(feature = "opening")]
pub mod opening;

pub use aifina_olap::OlapError;
pub use mig_3gate_recon::{
    AccountSubcontoKey, Gate1Result, Gate2Result, Gate3Result, OpenItemRow, OsvBalanceRow,
    ReconDiscrepancy, ThreeGateReconReport, encode_3gate_report_arrow_ipc,
    run_3gate_reconciliation, verify_gate1_arrow_batches, verify_gate2_osv_parity,
    verify_gate3_open_items_60_62,
};

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-migration";

#[cfg(test)]
#[path = "../tests/bsl_safe_mode_static_audit_test.rs"]
mod bsl_safe_mode_static_audit_test;

/// Migration normalize rules.
pub mod normalize {
    pub mod party_inn_kpp_dedup;
}

/// Migration mapper rules.
pub mod mapper {
    pub mod ai_coa_mapper;
}

/// Migration posting rules.
pub mod posting {
    pub mod dual_000_opening_poster;
    pub mod seven_subledgers_seeder;
}

/// Migration reconcile rules.
pub mod reconcile {
    pub mod three_gate_service;
}

/// Migration parallel run rules.
pub mod parallel_run {
    pub mod delta_sync;
}

#[cfg(test)]
mod migration_core_smoke {
    use super::*;
    use aifina_core::{
        ActorId, BusinessDate, CurrencyCode, JournalEntryId, Money, OrgId, PartyId, PrefixedUlid,
        QtyMicro, RoundingMode, canonicalize_jcs_string,
    };
    use aifina_ledger::domain::{
        coa::{AccountClass, LegSide},
        journal::storno::StornoMode,
    };
    use mapper::ai_coa_mapper::{
        AiCoaMapper, ConfirmationPackage, EconomicClass, MappingDecision, MappingStatus,
        SubcontoType,
    };
    use normalize::party_inn_kpp_dedup::{
        ArchiveVat, DonorBalance, DonorParty, DonorProfile, deduplicate_parties,
    };
    use parallel_run::delta_sync::{DeltaAction, PostedVersion, delta_sync};
    use posting::{
        dual_000_opening_poster::{OpeningPlan, OpeningPosition},
        seven_subledgers_seeder::Subledger,
    };
    use reconcile::three_gate_service::reconcile_opening;
    use std::{collections::BTreeMap, error::Error};

    #[test]
    fn migration_core_smoke_opening_and_3gate_guards() -> Result<(), Box<dyn Error>> {
        let org = OrgId::generate();
        let run = PrefixedUlid::generate("mig")?;
        let cutoff = BusinessDate::parse("2024-03-01")?;
        let chart = BTreeMap::from([
            ("41.01".into(), EconomicClass::CurrentAsset),
            ("60.01".into(), EconomicClass::CurrentLiability),
        ]);
        let mapper = AiCoaMapper::from_profiles(&BTreeMap::new(), &BTreeMap::new(), &chart)?;
        let debit = mapper.map(&org, &run, "41.01", EconomicClass::CurrentAsset, None)?;
        let credit = mapper.map(&org, &run, "60.01", EconomicClass::CurrentLiability, None)?;
        let plan = |dr: Option<&MappingDecision>,
                    cr: Option<&MappingDecision>|
         -> Result<_, Box<dyn Error>> {
            let mut rows = vec![];
            for (code, side, mapping) in [
                ("41.01", LegSide::Debit, dr),
                ("60.01", LegSide::Credit, cr),
            ] {
                let balance = DonorBalance {
                    code,
                    side,
                    is_postable: true,
                    class: AccountClass::Balance,
                    amount: Money::new(200, CurrencyCode::USD)?,
                    base_amount: Money::new(12345, CurrencyCode::RUB)?,
                    qty: Some(QtyMicro(0)),
                    is_tax_tracked_nu: true,
                    archive_vat: Some((ArchiveVat::Eighteen, RoundingMode::HalfUp)),
                }
                .normalize()?;
                rows.push(OpeningPosition {
                    balance,
                    subconto: None,
                    mapping,
                });
            }
            Ok(OpeningPlan::build(
                &org,
                &run,
                cutoff,
                CurrencyCode::RUB,
                rows,
            )?)
        };
        let opening = plan(Some(&debit), Some(&credit))?;
        assert_eq!(opening.date.to_string(), "2024-02-29");
        let entry = &opening.entries()[0];
        assert_eq!(
            (
                entry.account.as_str(),
                entry.contra,
                entry.base_amount.minor
            ),
            ("41.01", "000.BAL", 12345)
        );
        assert!(entry.is_tax_tracked_nu);
        assert_eq!(
            entry.archive_vat,
            Some(ArchiveVat::Eighteen.rule(RoundingMode::HalfUp)?)
        );
        let wire = canonicalize_jcs_string(entry)?;
        for required in [
            r#""amount":{"currency":"USD","minor":"200"}"#,
            r#""base_amount":{"currency":"RUB","minor":"12345"}"#,
            r#""qty":"0""#,
            "zero_qty_residual_lot",
        ] {
            assert!(wire.contains(required));
        }
        for (rate, num) in [(ArchiveVat::Eighteen, 18), (ArchiveVat::Twenty, 20)] {
            let (fraction, rounding) = rate.rule(RoundingMode::HalfUp)?;
            assert_eq!(
                (fraction.num(), fraction.den(), rounding),
                (num, 100 + num, RoundingMode::HalfUp)
            );
        }
        let mut status: BTreeMap<_, _> = Subledger::ALL
            .into_iter()
            .map(|k| (k.role().to_owned(), "EXTRACTED".into()))
            .collect();
        let controls = [
            OsvBalanceRow {
                account: "41.01".into(),
                opening_debit_minor: 12345,
                closing_debit_minor: 12345,
                ..Default::default()
            },
            OsvBalanceRow {
                account: "60.01".into(),
                opening_credit_minor: 12345,
                closing_credit_minor: 12345,
                ..Default::default()
            },
        ];
        let seeds = BTreeMap::from([
            (
                Subledger::Inventory,
                vec![OpenItemRow {
                    account: "41.01".into(),
                    open_debit_minor: 12345,
                    ..Default::default()
                }],
            ),
            (
                Subledger::ArAp,
                vec![OpenItemRow {
                    account: "60.01".into(),
                    open_credit_minor: 12345,
                    ..Default::default()
                }],
            ),
        ]);
        let check =
            |p: &OpeningPlan, s: &BTreeMap<_, _>| reconcile_opening(p, &controls, s, &seeds, &[]);
        let good = check(&opening, &status)?;
        assert!(good.passed);
        assert_eq!(good.subledgers.len(), 7);
        let mut incomplete = seeds.clone();
        incomplete.remove(&Subledger::Inventory);
        let empty_lots = reconcile_opening(&opening, &controls, &status, &incomplete, &[])?;
        assert!(
            !empty_lots.gates.gate3.passed
                && empty_lots.blockers.contains(&"MIG_SUBLEDGER_MISSING")
        );
        let mut other_control = controls.clone();
        other_control[0].opening_debit_minor -= 1;
        assert!(
            !reconcile_opening(&opening, &other_control, &status, &seeds, &[])?
                .gates
                .gate2
                .passed
        );
        let quarantine = check(&plan(None, None)?, &status)?;
        assert!(!quarantine.passed);
        assert_eq!(
            (
                quarantine.gates.gate1.account_000_net_minor.as_str(),
                quarantine.gates.gate1.account_000_unm_rows
            ),
            ("0", 2)
        );
        let mismatch = mapper.map(&org, &run, "41.01", EconomicClass::NoncurrentAsset, None)?;
        let blocked = check(&plan(Some(&mismatch), Some(&credit))?, &status)?;
        assert!(!blocked.passed && blocked.blockers.contains(&"ERR_MIG_ECON_CLASS_MISMATCH"));
        let approval = ConfirmationPackage {
            reviewer: ActorId::generate(),
            approved: mismatch.mapping().clone(),
        };
        assert!(
            check(
                &plan(Some(&mismatch.confirm(&approval)?), Some(&credit))?,
                &status
            )?
            .passed
        );
        status.insert(
            Subledger::ArAp.role().into(),
            "UNIMPLEMENTED_ADAPTER".into(),
        );
        let missing = check(&opening, &status)?;
        assert!(!missing.passed && missing.blockers.contains(&"MIG_SUBLEDGER_MISSING"));
        // Gate 1's functional-currency totals can exceed i64 even when each entry fits.
        use arrow::array::{ArrayRef, Int64Array, RecordBatch, StringArray};
        use std::sync::Arc;
        let batch = RecordBatch::try_from_iter(vec![
            (
                "account",
                Arc::new(StringArray::from(vec!["51", "51"])) as ArrayRef,
            ),
            ("debit_minor", Arc::new(Int64Array::from(vec![i64::MAX; 2]))),
            (
                "credit_minor",
                Arc::new(Int64Array::from(vec![i64::MAX; 2])),
            ),
        ])?;
        assert_eq!(
            verify_gate1_arrow_batches(&[batch])?.total_debit_minor,
            "18446744073709551614"
        );
        let imbalance = RecordBatch::try_from_iter(vec![
            (
                "account",
                Arc::new(StringArray::from(vec!["000.BAL", "51"])) as ArrayRef,
            ),
            ("debit_minor", Arc::new(Int64Array::from(vec![1, 0]))),
            ("credit_minor", Arc::new(Int64Array::from(vec![0, 1]))),
        ])?;
        let result = verify_gate1_arrow_batches(&[imbalance])?;
        assert!(!result.passed && result.account_000_net_minor == "1");
        let large_control = vec![
            OsvBalanceRow {
                account: "60.01".into(),
                closing_debit_minor: i64::MAX,
                ..Default::default()
            };
            2
        ];
        let large_items = vec![
            OpenItemRow {
                account: "60.01".into(),
                open_debit_minor: i64::MAX,
                ..Default::default()
            };
            2
        ];
        assert!(verify_gate2_osv_parity(&large_control, &large_control)?.passed);
        assert!(verify_gate3_open_items_60_62(&large_control, &large_items)?.passed);
        Ok(())
    }

    #[test]
    fn migration_core_smoke_mapper_pii_and_delta_plan() -> Result<(), Box<dyn Error>> {
        let cutoff = BusinessDate::parse("2026-01-01")?;
        let profile=DonorProfile::preflight(br#"{"transition_date":"2026-01-01","donor_topology":"ACCOUNTING_SINGLE","safe_mode":true}"#,cutoff)?;
        assert!(DonorProfile::preflight(b"{}", cutoff).is_err());
        let org = OrgId::generate();
        let org_key = PrefixedUlid::parse(org.as_str())?;
        let xml=br#"<Message FormatVersion='1.20'><Body><Catalog.Items><Ref>PrivateName</Ref></Catalog.Items></Body></Message>"#;
        let import = profile.normalize(
            &ingest::EnterpriseDataAdapter {
                xml,
                topology: profile.topology(),
                currency: CurrencyCode::RUB,
            },
            &org_key,
            &[],
        )?;
        assert_eq!(import.batches[0].rows().len(), 1);
        assert!(!std::str::from_utf8(&import.batches[0].rows()[0].raw)?.contains("PrivateName"));
        let party = |inn, kpp| DonorParty {
            inn,
            kpp,
            party_id: PartyId::generate(),
        };
        let staged = deduplicate_parties(&[
            party("7707083893", Some("770701001")),
            party("7707083893", Some("770701001")),
            party("7707083893", Some("770702001")),
            party("500100732259", None),
            party("500100732259", None),
        ])?;
        assert_eq!(staged[0], staged[1]);
        assert_ne!(staged[0], staged[2]);
        assert_eq!(staged[3], staged[4]);
        let wire = canonicalize_jcs_string(&staged)?;
        assert!(!wire.contains("7707083893") && !wire.contains("500100732259"));
        let prompt = AiCoaMapper::prompt(
            1,
            "77.09",
            "PrivateName 500100732259 1250050",
            &[SubcontoType::Party],
        )?;
        assert_eq!(prompt, r#"{"code":"77.09","subconto_types":["party"]}"#);
        assert!(AiCoaMapper::prompt(2, "77", "", &[]).is_err());
        assert!(AiCoaMapper::prompt(1, "500100732259", "", &[]).is_err());
        let run = PrefixedUlid::generate("mig")?;
        let roles = BTreeMap::from([("goods_inventory".into(), "41.01".into())]);
        let chart = BTreeMap::from([("41.01".into(), EconomicClass::CurrentAsset)]);
        let donor = BTreeMap::from([("goods_inventory".into(), "41.02".into())]);
        let mapper = AiCoaMapper::from_profiles(&donor, &roles, &chart)?;
        assert_eq!(
            mapper
                .map(&org, &run, "41.02", EconomicClass::CurrentAsset, None)?
                .posting_code(),
            Some("41.01")
        );
        let draft = mapper.map(
            &org,
            &run,
            "77.09",
            EconomicClass::CurrentAsset,
            Some("41.01"),
        )?;
        assert_eq!(draft.status(), MappingStatus::ProposedDraft);
        assert_eq!(draft.posting_code(), None);
        let package = ConfirmationPackage {
            reviewer: ActorId::generate(),
            approved: draft.mapping().clone(),
        };
        assert_eq!(draft.confirm(&package)?.posting_code(), Some("41.01"));
        let current = PostedVersion {
            version_hash_sha256: [1; 32],
            entry: JournalEntryId::generate(),
        };
        let reverse = || DeltaAction::Reverse {
            entry: current.entry.clone(),
            mode: StornoMode::RedNegative,
        };
        assert!(delta_sync(Some(&current), Some([1; 32])).is_empty());
        assert_eq!(
            delta_sync(Some(&current), Some([2; 32])),
            [reverse(), DeltaAction::Post([2; 32])]
        );
        assert_eq!(delta_sync(Some(&current), None), [reverse()]);
        assert_eq!(
            delta_sync(None, Some([3; 32])),
            [DeltaAction::Post([3; 32])]
        );
        Ok(())
    }
}
