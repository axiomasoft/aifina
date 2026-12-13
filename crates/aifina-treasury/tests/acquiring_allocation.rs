//! Candidate eligibility before allocation and independently computed signed balances.
#![forbid(unsafe_code)]
use aifina_core::{BusinessDate, CurrencyCode, Money, OrgId, PrefixedUlid};
use aifina_ports::{AcquiringSlip, AcquiringSlipRegistry, tabular::*};
use aifina_treasury::{
    acquiring::{AcquiringError, reconciliation_engine::*},
    dedup::StatementScope,
};
use std::collections::BTreeMap;
type Test = Result<(), Box<dyn std::error::Error>>;

#[test]
fn signed_payout_preserves_debt_and_rejects_negative_credit() -> Test {
    assert_eq!(payout(1000, 30, [10, 8, 5, 40, 10, 7, 4])?, (930, 4));
    assert_eq!(payout(100, 5, [150, 0, 0, 0, 0, 0, 0])?, (0, -55));
    assert_eq!(payout(190, 5, [0, 0, 0, 0, 0, -55, 0])?, (130, 0));
    assert_eq!(
        payout(0, 0, [100, 0, 0, 0, 0, 0, -99]),
        Err(AcquiringError::InvalidSlip)
    );
    assert_eq!(
        payout(i64::MAX, 0, [0, 0, 1, 0, 0, 0, 0]),
        Err(AcquiringError::Money(aifina_core::MoneyError::Overflow))
    );
    Ok(())
}

#[test]
fn namespace_operation_terminal_clock_and_exclusivity() -> Test {
    use Channel::*;
    use MatchRule::*;
    let date = BusinessDate::parse("2026-04-10")?;
    let scope = StatementScope {
        org: OrgId::from_parts(0, 0, 1),
        account: PrefixedUlid::from_parts("pay", 0, 0, 2)?,
    };
    let gross = Money::new(700, CurrencyCode::RUB)?;
    let base = SlipEvidence {
        channel: Card,
        namespace: None,
        operation: SlipOperation::Sale,
        operation_date: date,
        terminal: Some("T1".into()),
        authorization: Some("00001".into()),
        rrn: None,
        timestamp_ms: 1000,
    };
    let check = |a: &SlipEvidence,
                 b: &SlipEvidence,
                 left: &str,
                 right: &str,
                 count: usize,
                 slips: usize|
     -> Result<_, Box<dyn std::error::Error>> {
        let mut file = ParsedAcquiringRegistry {
            registry: AcquiringSlipRegistry {
                settlement_date: date,
                slips: vec![],
            },
            network_ids: BTreeMap::new(),
            evidence_v2: BTreeMap::new(),
        };
        for i in 0..slips {
            let id = i.to_string();
            file.network_ids.insert(id.clone(), left.into());
            file.evidence_v2.insert(id.clone(), a.clone());
            file.registry.slips.push(AcquiringSlip {
                slip_id: id,
                gross_amount: gross,
                fee_amount: Money::zero(CurrencyCode::RUB),
                vat_rate_nano: 0,
                is_sbp: a.channel == SbpNspkExempt,
            });
        }
        let mut receipts = Vec::new();
        let mut facts = ReceiptEvidence::new();
        for n in 0..count {
            let id = PrefixedUlid::from_parts("doc", 0, 0, n.try_into()?)?;
            facts.insert(id.to_string(), b.clone());
            receipts.push(FiscalReceipt {
                scope: scope.clone(),
                id,
                date,
                gross,
                references: MatchReferences {
                    network_id: Some(right.into()),
                    ..Default::default()
                },
            });
        }
        Ok(
            AcquiringReconciliationEngine::allocate(&scope, &file, &receipts, &facts)?
                .map(|links| links[0].rule),
        )
    };
    for (delta, expected) in [
        (119_999, Some(TerminalAuthorization)),
        (120_000, Some(TerminalAuthorization)),
        (120_001, None),
    ] {
        let other = SlipEvidence {
            timestamp_ms: 1000 + delta,
            ..base.clone()
        };
        assert_eq!(check(&base, &other, "", "", 1, 1)?, expected);
        assert_eq!(check(&other, &base, "", "", 1, 1)?, expected);
    }
    let rrn = SlipEvidence {
        rrn: Some("001".into()),
        ..base.clone()
    };
    assert_eq!(check(&rrn, &rrn, "", "", 1, 1)?, Some(RetrievalReference));
    for other in [
        SlipEvidence {
            rrn: Some("002".into()),
            ..rrn.clone()
        },
        SlipEvidence {
            terminal: Some("T2".into()),
            ..rrn.clone()
        },
        SlipEvidence {
            operation: SlipOperation::Refund,
            ..rrn.clone()
        },
    ] {
        assert_eq!(check(&rrn, &other, "", "", 1, 1)?, None);
    }
    for (channel, namespace, width) in [
        (SbpNspkExempt, ReferenceKind::Qrc, 32),
        (SbpPsp, ReferenceKind::Sbp, 32),
        (Digital, ReferenceKind::Sbp, 36),
        (Bnpl, ReferenceKind::Bnpl, 10),
    ] {
        let item = SlipEvidence {
            channel,
            namespace: Some(namespace),
            ..base.clone()
        };
        let id = "A".repeat(width);
        assert_eq!(check(&item, &item, &id, &id, 1, 1)?, Some(NetworkId));
        assert_eq!(check(&item, &item, &id, &"B".repeat(width), 1, 1)?, None);
        if channel != Bnpl {
            assert!(!item.valid(&"A".repeat(68 - width)));
        }
    }
    assert_eq!(check(&rrn, &rrn, "", "", 1, 2)?, None);
    assert_eq!(check(&rrn, &rrn, "", "", 2, 1)?, None);
    Ok(())
}
