//! Settlement decisions before the store binds receipts and seals the journal.
use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, JournalEntryId, Money, MoneyError, OrgId, PaymentId,
    WireMoney,
};
use aifina_ports::{
    AcquiringSlip, AcquiringSlipRegistry, BankStatementEntryStatus, RawBankStatementEntry,
};
use aifina_treasury::{
    acquiring::{
        AcquiringError,
        reconciliation_engine::{
            AcquiringReconciliationEngine as Engine, FiscalReceipt, MatchReferences, MatchRule,
            RegistryEvidence, SettlementMatch,
        },
        subset_sum_solver::ShiftCandidate,
    },
    dedup::{StatementDedupEngine, StatementRow, StatementScope},
};
use std::collections::BTreeMap;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn scope(org: u64, account: u64) -> StatementScope {
    StatementScope {
        org: OrgId::from_parts(0, 0, org),
        account: PaymentId::from_parts(0, 0, account).into(),
    }
}

fn credit() -> Result<StatementRow> {
    let entry = RawBankStatementEntry {
        external_entry_id: "settlement".into(),
        provider_tx_id_mutable: false,
        rrn: None,
        sbp_trx_id: None,
        settled_rail: None,
        status: BankStatementEntryStatus::PostedSettled,
        booking_date: BusinessDate::parse("2026-04-13")?,
        amount: Money::new(970, CurrencyCode::EUR)?,
        is_credit: true,
        counterparty_name: String::new(),
        counterparty_inn: String::new(),
        purpose: String::new(),
        occurrence_seq: 0,
    };
    StatementDedupEngine::merge(&scope(1, 1), &[], &[entry], || {
        PaymentId::from_parts(0, 0, 9).into()
    })?
    .pop()
    .ok_or_else(|| "missing bank credit".into())
}

fn network(id: &str) -> MatchReferences {
    MatchReferences {
        network_id: Some(id.into()),
        ..Default::default()
    }
}

fn registry() -> Result<AcquiringSlipRegistry> {
    let slip = |id: &str, gross, fee| -> Result<_> {
        Ok(AcquiringSlip {
            slip_id: id.into(),
            gross_amount: Money::new(gross, CurrencyCode::EUR)?,
            fee_amount: Money::new(fee, CurrencyCode::EUR)?,
            vat_rate_nano: 0,
            is_sbp: false,
        })
    };
    Ok(AcquiringSlipRegistry {
        settlement_date: BusinessDate::parse("2026-04-13")?,
        slips: vec![slip("B", 400, 12)?, slip("A", 600, 18)?],
    })
}

fn decide(
    row: &StatementRow,
    file: &AcquiringSlipRegistry,
    receipts: &[FiscalReceipt],
    shifts: &[ShiftCandidate],
) -> std::result::Result<SettlementMatch, AcquiringError> {
    let evidence = RegistryEvidence {
        scope: &scope(1, 1),
        registry: file,
        references: &BTreeMap::from([("A".into(), network("001")), ("B".into(), network("003"))]),
    };
    Engine::reconcile(row, Some(&evidence), receipts, shifts)
}

#[test]
fn unique_shifts_require_exclusive_registry_links_before_finalization() -> Result {
    let mut row = credit()?;
    let shift = |n, day, minor| -> Result<_> {
        Ok(ShiftCandidate {
            scope: scope(1, 1),
            shift_id: DocumentId::from_parts(0, 0, n).into(),
            closed_on: BusinessDate::parse(day)?,
            net: WireMoney::new(minor, CurrencyCode::EUR),
        })
    };
    let shifts = [
        shift(3, "2026-04-12", 388)?,
        shift(2, "2026-04-11", 100)?,
        shift(1, "2026-04-10", 582)?,
        shift(4, "2026-04-13", 970)?,
    ];
    let receipt = |n, gross, id: &str, owner| -> Result<_> {
        Ok(FiscalReceipt {
            scope: owner,
            id: DocumentId::from_parts(0, 0, n).into(),
            date: BusinessDate::parse(if id == "001" {
                "2026-04-10"
            } else {
                "2026-04-12"
            })?,
            gross: Money::new(gross, CurrencyCode::EUR)?,
            references: network(id),
        })
    };
    let receipts = [
        receipt(4, 600, "001", scope(2, 1))?,
        receipt(5, 400, "003", scope(1, 2))?,
        receipt(6, 600, "001", scope(1, 1))?,
        receipt(7, 400, "003", scope(1, 1))?,
    ];
    let unique = &shifts[..3];
    let SettlementMatch::SubsetSumProvisional(ids) =
        Engine::reconcile(&row, None, &receipts, unique)?
    else {
        return Err("expected provisional settlement".into());
    };
    assert_eq!(
        ids.iter().map(|id| id.as_str()).collect::<Vec<_>>(),
        [
            "doc_00000000000000000000000001",
            "doc_00000000000000000000000003"
        ]
    );
    assert_eq!(
        Engine::reconcile(&row, None, &receipts, &shifts)?,
        SettlementMatch::DiscrepancyHold
    );

    let file = registry()?;
    let SettlementMatch::Reconciled {
        settlement_tx_id,
        links,
    } = decide(&row, &file, &receipts, unique)?
    else {
        return Err("expected registry allocation".into());
    };
    assert_eq!(settlement_tx_id.as_str(), "pay_00000000000000000000000009");
    const EXPECT: [(&str, &str, MatchRule); 2] = [
        ("B", "doc_00000000000000000000000007", MatchRule::NetworkId),
        ("A", "doc_00000000000000000000000006", MatchRule::NetworkId),
    ];
    assert_eq!(
        links
            .iter()
            .map(|l| (l.slip_id.as_str(), l.receipt_id.as_str(), l.rule))
            .collect::<Vec<_>>(),
        EXPECT
    );
    // A foreign receipt cannot fill a gap, even with a unique provisional subset.
    assert_eq!(
        decide(&row, &file, &receipts[..3], unique)?,
        SettlementMatch::DiscrepancyHold
    );
    let competing = [
        receipt(6, 600, "001", scope(1, 1))?,
        receipt(7, 400, "003", scope(1, 1))?,
        receipt(8, 400, "003", scope(1, 1))?,
    ];
    assert_eq!(
        decide(&row, &file, &competing, unique)?,
        SettlementMatch::DiscrepancyHold
    );
    for minor in [969, 971] {
        row.entry.amount = Money::new(minor, CurrencyCode::EUR)?;
        assert_eq!(
            decide(&row, &file, &receipts, unique)?,
            SettlementMatch::DiscrepancyHold
        );
    }
    row.entry.amount = Money::new(970, CurrencyCode::EUR)?;
    row.journal_entry_id = Some(JournalEntryId::from_parts(0, 0, 8));
    assert_eq!(
        decide(&row, &file, &receipts, unique)?,
        SettlementMatch::DiscrepancyHold
    );
    Ok(())
}

#[test]
fn invalid_registry_economics_and_repeated_slips_fail_before_allocation() -> Result {
    let row = credit()?;
    let mut duplicate = registry()?;
    duplicate.slips[1].slip_id = "B".into();
    assert_eq!(
        decide(&row, &duplicate, &[], &[]),
        Err(AcquiringError::InvalidSlip)
    );
    let mut file = registry()?;
    for fee in [-1, 401] {
        file.slips[0].fee_amount = Money::new(fee, CurrencyCode::EUR)?;
        assert_eq!(
            decide(&row, &file, &[], &[]),
            Err(AcquiringError::InvalidSlip)
        );
    }
    file.slips[0].fee_amount = Money::new(12, CurrencyCode::USD)?;
    assert_eq!(
        decide(&row, &file, &[], &[]),
        Err(AcquiringError::Money(MoneyError::CurrencyMismatch {
            left: CurrencyCode::EUR,
            right: CurrencyCode::USD,
        }))
    );
    Ok(())
}
