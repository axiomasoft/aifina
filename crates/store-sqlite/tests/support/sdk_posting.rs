//! Shared transactional posting and reversal checks for both SDK adapters.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use aifina_core::{BusinessDate, CurrencyCode, DocumentId, Money, PrefixedUlid};
use aifina_sdk_domain::PostingTransaction;
use aifina_sdk_testing::ComplianceSuitePorts;
use aifina_sdk_workflow::{LedgerLeg, PostingSide};

pub(super) async fn check_posting_guards(
    ports: &ComplianceSuitePorts,
) -> Result<(), Box<dyn std::error::Error>> {
    let ctx = &ports.ctx_org_a;
    let id = DocumentId::generate();
    let open = BusinessDate::new(2031, 1, 31)?;
    let closed = BusinessDate::new(2031, 2, 1)?;
    let amount = Money::new(123, CurrencyCode::RUB)?;
    let mut legs = Vec::new();
    for (account, side) in [("41", PostingSide::Debit), ("60", PostingSide::Credit)] {
        legs.push(LedgerLeg {
            line_id: PrefixedUlid::generate("jln")?,
            account_code: account.to_owned(),
            side,
            amount,
            memo: String::new(),
            dimensions: BTreeMap::new(),
        });
    }
    let post = |date| PostingTransaction {
        journal_posting: Some((format!("post-{id}"), id.clone(), date, legs.clone())),
        ..PostingTransaction::default()
    };
    let assert_closed = async |plan| -> Result<(), Box<dyn std::error::Error>> {
        let err = ports
            .tx_manager
            .commit_atomic(ctx, plan)
            .await
            .err()
            .ok_or("closed period accepted")?;
        assert_eq!(err.status, 409);
        assert_eq!(err.code.as_str(), "aifina.ledger.period_closed");
        Ok(())
    };
    let before = (ports.outbox_count)(ctx).await?;
    assert_closed(post(closed)).await?;
    assert_closed(PostingTransaction {
        accumulation_deltas: vec![(id.clone(), open, vec![]), (id.clone(), closed, vec![])],
        ..post(open)
    })
    .await?;
    assert_closed(PostingTransaction {
        accumulation_reversals: vec![(id.clone(), open), (id.clone(), closed)],
        ..post(open)
    })
    .await?;
    assert_eq!((ports.outbox_count)(ctx).await?, before);
    assert!(
        ports
            .derivations
            .find_journal_for_document(ctx, &id)
            .await?
            .is_none()
    );

    let original = ports
        .tx_manager
        .commit_atomic(ctx, post(open))
        .await?
        .journal_entry_id
        .ok_or("journal missing")?;
    assert_closed(PostingTransaction {
        journal_reversal: Some((original.clone(), closed, format!("closed-{id}"))),
        ..PostingTransaction::default()
    })
    .await?;

    // Direct ledger and accumulation port writes must also reject closed periods.
    let direct_jrn = ports
        .ledger
        .post_journal(
            ctx,
            aifina_sdk_domain::JournalPostRequest {
                idempotency_key: format!("direct-closed-{id}"),
                source_document_id: id.clone(),
                economic_date: closed,
                legs: legs.clone(),
            },
        )
        .await
        .err()
        .ok_or("direct post_journal accepted closed period")?;
    assert_eq!(
        (direct_jrn.status, direct_jrn.code.as_str()),
        (409, "aifina.ledger.period_closed")
    );
    let direct_rev = ports
        .ledger
        .reverse_journal(ctx, &original, closed, &format!("direct-rev-closed-{id}"))
        .await
        .err()
        .ok_or("direct reverse_journal accepted closed period")?;
    assert_eq!(
        (direct_rev.status, direct_rev.code.as_str()),
        (409, "aifina.ledger.period_closed")
    );
    let direct_acc = ports
        .accumulation_registers
        .record_deltas(ctx, &id, closed, vec![])
        .await
        .err()
        .ok_or("direct record_deltas accepted closed period")?;
    assert_eq!(
        (direct_acc.status, direct_acc.code.as_str()),
        (409, "aifina.ledger.period_closed")
    );
    let direct_acc_rev = ports
        .accumulation_registers
        .reverse_deltas(ctx, &id, closed)
        .await
        .err()
        .ok_or("direct reverse_deltas accepted closed period")?;
    assert_eq!(
        (direct_acc_rev.status, direct_acc_rev.code.as_str()),
        (409, "aifina.ledger.period_closed")
    );

    // Movement-free Posted transition in a closed period must also roll back with 409.
    let empty_doc = ports
        .documents
        .save_draft(
            ctx,
            aifina_sdk_domain::DocumentDraft {
                id: None,
                expected_version: None,
                doc_kind: "cas.empty".to_owned(),
                economic_date: closed,
                party_id: None,
                currency: CurrencyCode::RUB,
                total: Money::new(0, CurrencyCode::RUB)?,
                required_capability: None,
                header: serde_json::json!({}),
                lines: vec![],
            },
        )
        .await?;
    let empty_val = ports
        .documents
        .transition_status(
            ctx,
            aifina_sdk_domain::DocumentStatusTransition::new(
                empty_doc.id.clone(),
                aifina_sdk_workflow::DocumentStatus::Draft,
                1,
                aifina_sdk_workflow::DocumentStatus::Validated,
            ),
        )
        .await?;
    assert_closed(PostingTransaction {
        transition_status: Some(aifina_sdk_domain::DocumentStatusTransition::new(
            empty_val.id.clone(),
            aifina_sdk_workflow::DocumentStatus::Validated,
            2,
            aifina_sdk_workflow::DocumentStatus::Posted,
        )),
        ..PostingTransaction::default()
    })
    .await?;
    let direct_post = ports
        .documents
        .transition_status(
            ctx,
            aifina_sdk_domain::DocumentStatusTransition::new(
                empty_val.id.clone(),
                aifina_sdk_workflow::DocumentStatus::Validated,
                2,
                aifina_sdk_workflow::DocumentStatus::Posted,
            ),
        )
        .await
        .err()
        .ok_or("direct transition_status to Posted accepted closed period")?;
    assert_eq!(
        (direct_post.status, direct_post.code.as_str()),
        (409, "aifina.ledger.period_closed")
    );
    let still_val = ports
        .documents
        .get_document(ctx, &empty_val.id)
        .await?
        .ok_or("empty doc vanished")?;
    assert_eq!(
        (still_val.status, still_val.version),
        (aifina_sdk_workflow::DocumentStatus::Validated, 2)
    );

    let reversal = ports
        .ledger
        .reverse_journal(ctx, &original, open, &format!("reverse-{id}"))
        .await?;
    for target in [&original, &reversal.journal_entry_id] {
        let err = ports
            .ledger
            .reverse_journal(ctx, target, open, &format!("again-{target}"))
            .await
            .err()
            .ok_or("duplicate reversal accepted")?;
        assert_eq!(err.status, 409);
        assert_eq!(err.code.as_str(), "aifina.ledger.already_reversed");
    }
    assert_eq!(
        ports
            .derivations
            .find_journal_for_document(ctx, &id)
            .await?,
        Some(original)
    );
    Ok(())
}
