use super::*;
use crate::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use aifina_bridges::finbridge::{
    AppliedReceipt, BalanceCheckpoint, Reconciliation, ScheduleReduction, VatRule,
};
use aifina_core::*;
use aifina_ledger::domain::periods::statutory_policy::PinnedTaxRate;
use aifina_testkit::journal_fixture::cash_and_receivable_accounts;
use rusqlite::params;
use zeroize::Zeroizing;
pub(super) type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
mod fixtures;
mod recovery;
use fixtures::*;

#[tokio::test]
async fn scoped_storage_survives_reopen_with_original_evidence_and_live_balances() -> TestResult {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("books.db");
    let open = || {
        SqliteLifecycleHost::open(
            &path,
            &Zeroizing::new([61; 32]),
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            0,
        )
    };
    let host = open()?;
    let owner = ctx();
    let other = TenantCtx {
        tenant_id: owner.tenant_id.clone(),
        ..ctx()
    };
    let (fact, sig, raw) = signed_fact(&owner, 2)?;
    let reference = &fact.details().source_fact_ref;
    let cursor = fact.details().cursor_seq;
    let start = BusinessDate::parse("2026-04-01")?;
    let end = BusinessDate::parse("2026-05-31")?;
    let rule = PinnedTaxRate {
        rule_version_id: PrefixedUlid::generate("tax")?,
        rate: RationalRate::new(1, 4)?,
        rounding: RoundingMode::HalfEven,
        pack_sha256: "a".repeat(64),
        rule_snapshot_hash: "b".repeat(64),
    };
    let advances = &fact.details().settled_advance_refs;
    let hints = BTreeMap::from([
        (
            (
                advances[0].doc_no.clone(),
                advances[0].doc_date,
                advances[0].source_fact_ref.clone(),
            ),
            vec!["A".into(), "B".into()],
        ),
        (
            (
                advances[1].doc_no.clone(),
                advances[1].doc_date,
                advances[1].source_fact_ref.clone(),
            ),
            vec!["C".into()],
        ),
    ]);
    let receipt = AppliedReceipt {
        economic_digest: fact.economic_content_sha256().into(),
        vat_rule: VatRule {
            pinned: rule.clone(),
            hint_codes: vec!["historical".into()],
        },
        advance_vat_hints: hints.clone(),
    };
    let party = PartyId::generate();
    let contract = PrefixedUlid::generate("cnt")?;
    let proof = canonicalize_jcs_string(sig)?;
    let tx = host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    crate::adapters::apply_data_plane_migrations(conn)?;
    organization(conn, &owner)?;
    organization(conn, &other)?;
    conn.execute("INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES (?1,?2,0,'org','Buyer','buyer','{}',1,0,'/')",params![owner.org_id.as_str(),party.as_str()])?;
    conn.execute("INSERT INTO cat_contract(org_id,id,created_at,party_id,contract_number,contract_date,currency,is_active) VALUES (?1,?2,0,?3,'1','2026-04-01','RUB',1)",params![owner.org_id.as_str(),contract.as_str(),party.as_str()])?;
    conn.execute_batch(&cash_and_receivable_accounts(owner.org_id.as_str(), "RUB"))?;
    let (entry, group, line) = sealed_posting(conn, &owner)?;
    let mut store = storage(&tx, &owner).await?;
    let stream = store.subscription(&binding()).await?;
    let first = Delivery {
        reference: Some(reference),
        envelope: raw,
        proof: &proof,
        cursor,
        outcome: "POSTED",
        quarantine: None,
    };
    store.record_delivery(&stream, &first).await?;
    store
        .insert_receipt(&stream, &fact, &receipt, &group, 10)
        .await?;
    let (payment, payment_sig, payment_raw) = signed_fact(&owner, 0)?;
    let payment_ref = &payment.details().source_fact_ref;
    let (credit, credit_sig, credit_raw) = signed_fact(&owner, 3)?;
    let (payment_entry, recognition_group, recognition_line) = sealed_posting(conn, &owner)?;
    let (fx_entry, fx_group, fx_line) = sealed_posting(conn, &owner)?;
    for (f, header, body, posted_group) in [
        (&payment, payment_sig, payment_raw, &recognition_group),
        (&credit, credit_sig, credit_raw, &fx_group),
    ] {
        let delivery = Delivery {
            cursor: f.details().cursor_seq,
            reference: Some(&f.details().source_fact_ref),
            envelope: body,
            proof: &canonicalize_jcs_string(header)?,
            ..first
        };
        store.record_delivery(&stream, &delivery).await?;
        let related = AppliedReceipt {
            economic_digest: f.economic_content_sha256().into(),
            advance_vat_hints: BTreeMap::new(),
            vat_rule: receipt.vat_rule.clone(),
        };
        store
            .insert_receipt(&stream, f, &related, posted_group, 10)
            .await?;
    }
    store
        .insert_balance(
            BalanceKind::Invoice,
            reference,
            reference,
            money(4),
            money(1),
        )
        .await?;
    store
        .replace_balance(
            BalanceKind::Invoice,
            reference,
            (money(4), money(1)),
            (money(2), money(1)),
        )
        .await?;
    store
        .insert_balance(
            BalanceKind::Lot,
            payment_ref,
            payment_ref,
            money(2),
            money(1),
        )
        .await?;
    store
        .replace_balance(
            BalanceKind::Lot,
            payment_ref,
            (money(2), money(1)),
            (money(0), money(0)),
        )
        .await?;
    store
        .insert_schedule(
            &Schedule {
                invoice: reference,
                buyer: &party,
                contract: &contract,
                service: DateRange::new(start, end)?,
                total: money(3),
            },
            &BTreeMap::from([(start, money(1)), (end, money(2))]),
        )
        .await?;
    store
        .reduce_schedule(
            &credit.details().source_fact_ref,
            &ScheduleReduction {
                invoice_ref: reference.clone(),
                installments: BTreeMap::from([(end, money(1))]),
            },
        )
        .await?;
    assert!(
        store
            .update_schedule(reference, money(4), "ACTIVE")
            .await
            .is_err()
    );
    store
        .record_recognition(reference, start, "NU", &recognition_group, money(1))
        .await?;
    reject_line_claims(&mut store, cursor, &[(reference, &recognition_line, None)]).await?;
    store
        .record_recognition(reference, start, "MGMT", &recognition_group, money(1))
        .await?;
    // The credit owns the FX entry's group, and the invoice recognizes in that group.
    store
        .record_recognition(reference, end, "MGMT", &fx_group, money(1))
        .await?;
    let unrelated_fx = revaluation(conn, &owner, &party, &contract, &payment_entry, &fx_entry)?;
    let linked_fx = revaluation(conn, &owner, &party, &contract, &entry, &fx_entry)?;
    let (other_entry, _, _) = sealed_posting(conn, &owner)?;
    let other_fx = revaluation(conn, &owner, &party, &contract, &fx_entry, &other_entry)?;
    let credit_ref = credit.details().source_fact_ref.as_str();
    reject_line_claims(
        &mut store,
        credit.details().cursor_seq,
        &[
            (payment_ref, &line, None),
            (reference, &line, Some(&other_fx)),
            (payment_ref, &recognition_line, None),
            (reference, &recognition_line, Some(&other_fx)),
            (credit_ref, &fx_line, Some(&unrelated_fx)),
            (credit_ref, &fx_line, None),
            (credit_ref, &fx_line, Some(&other_fx)),
            (payment_ref, &fx_line, None),
            (reference, &fx_line, None),
            (reference, &fx_line, Some(&unrelated_fx)),
        ],
    )
    .await?;
    store.record_line(reference, &line, None, cursor, 1).await?;
    store
        .record_line(reference, &recognition_line, None, cursor, 3)
        .await?;
    store
        .record_line(reference, &fx_line, Some(&linked_fx), cursor, 3)
        .await?;
    let duplicate = Delivery {
        cursor: cursor + 2,
        envelope: r#"{"revision":2}"#,
        outcome: "DUPLICATE",
        ..first
    };
    store.record_delivery(&stream, &duplicate).await?;
    assert!(
        store
            .record_delivery(
                &stream,
                &Delivery {
                    reference: Some("other"),
                    ..duplicate
                }
            )
            .await
            .is_err()
    );
    let conflict = format!("sha256:{}", "d".repeat(64));
    let q = Quarantine {
        stream: &stream,
        cursor: cursor + 3,
        identity: QuarantineIdentity::Economic(reference, &conflict),
        envelope: r#"{"minor":"5"}"#,
        proof: "{}",
        reason: "PAYLOAD_CONFLICT_SAME_FACT_REF",
        adjustments: Some((CurrencyCode::RUB, 1, 2, "{}")),
        opened_ms: 12,
        version: 2,
    };
    let qid = store.open_quarantine(&q).await?;
    for (n, p, envelope) in [
        (0, "[1]", q.envelope),
        (1, "[2]", r#"{"minor":"5","hint":"alias"}"#),
    ] {
        let observed = Quarantine {
            cursor: q.cursor + n,
            envelope,
            proof: p,
            ..q
        };
        assert_eq!(store.open_quarantine(&observed).await?, qid);
        store
            .record_delivery(
                &stream,
                &Delivery {
                    cursor: q.cursor + n,
                    outcome: "QUARANTINED",
                    quarantine: Some(&qid),
                    envelope,
                    proof: p,
                    ..first
                },
            )
            .await?;
    }
    let latest = cursor + 4;
    let initial = store.progress(&stream).await?.unwrap();
    store
        .set_progress(&stream, &initial, latest, latest, 2)
        .await?;
    assert!(store.confirm_ack(&stream, cursor, "{").await.is_err());
    let after_rejection = store.progress(&stream).await?.unwrap();
    assert_eq!(
        (after_rejection.confirmed, after_rejection.ack_receipt),
        (0, None)
    );
    store.confirm_ack(&stream, cursor, "[1]").await?;
    let checkpoint = BalanceCheckpoint {
        scope: store.scope.clone(),
        cursor: latest,
        open_ar: money(10).into(),
        unapplied_cash: money(5).into(),
    };
    let mut recon = Reconciliation {
        checkpoint,
        gl_ar: 11,
        net_fx: 2,
        quarantine_ar: 1,
        gl_cash: 3,
        quarantine_cash: 2,
        delta_6201: 0,
        delta_6202: 0,
    };
    recon.delta_6201 = 1;
    assert!(
        store
            .record_reconciliation(&stream, 2, &recon, money(0).into(), "{}", 20)
            .await
            .is_err()
    );
    recon.delta_6201 = 0;
    recon.delta_6202 = 1;
    assert!(
        store
            .record_reconciliation(&stream, 2, &recon, money(0).into(), "{}", 20)
            .await
            .is_err()
    );
    recon.delta_6202 = 0;
    // A mathematically correct zero result with a false verified flag is invalid.
    let bad_flag = tx
        .conn()?
        .execute(
            include_str!("../../../sql/finbridge/record_reconciliation.sql"),
            params![
                owner.tenant_id.as_str(),
                owner.org_id.as_str(),
                id()?,
                stream,
                latest,
                2,
                "RUB",
                "{}",
                0,
                10,
                11,
                2,
                1,
                0,
                5,
                3,
                2,
                0,
                false,
                20
            ],
        )
        .unwrap_err();
    assert_eq!(
        bad_flag.sqlite_extended_error_code(),
        Some(crate::rusqlite::ffi::SQLITE_CONSTRAINT_CHECK)
    );
    store
        .record_reconciliation(&stream, 2, &recon, money(0).into(), "{}", 20)
        .await?;
    drop(store);
    tx.commit()?;
    drop(host);
    let host = open()?;
    let tx = host.begin_immediate_write().await?;
    let mut store = storage(&tx, &owner).await?;
    assert_eq!(store.subscription(&binding()).await?, stream);
    let persisted = store.receipt(reference).await?.unwrap();
    assert_eq!(persisted.economic_digest, receipt.economic_digest);
    assert_eq!(persisted.vat_rule.pinned, rule);
    assert_eq!(persisted.advance_vat_hints, hints);
    let b = store.invoice_balance(reference).await?.unwrap();
    assert_eq!((b.gross, b.vat), (money(2), money(1)));
    assert_eq!(
        store
            .lot_balance(BalanceKind::Lot, payment_ref)
            .await?
            .unwrap()
            .gross,
        money(0)
    );
    assert_eq!(
        store.pending_schedule(reference).await?.unwrap(),
        BTreeMap::from([(start, money(1)), (end, money(1))])
    );
    assert_eq!(
        store.adjustments(reference).await?[0]["reduction_minor"],
        "1"
    );
    let lines = store.provenance(reference, latest, 2).await?;
    assert_eq!(lines.len(), 1);
    assert_eq!(
        (&lines[0]["posting_group_id"], &lines[0]["line_id"]),
        (&group, &line)
    );
    assert_eq!(lines[0]["cursor_seq"], cursor.to_string());
    assert_eq!(
        store.delivery(&stream, cursor).await?.unwrap()["raw_envelope_jcs"],
        raw
    );
    assert_eq!(
        store.delivery(&stream, cursor + 2).await?.unwrap()["outcome"],
        "DUPLICATE"
    );
    assert_eq!(
        store.delivery(&stream, latest).await?.unwrap()["signature_evidence_jcs"],
        "[2]"
    );
    assert_eq!(
        store.delivery(&stream, latest).await?.unwrap()["raw_envelope_jcs"],
        r#"{"minor":"5","hint":"alias"}"#
    );
    let later = store.provenance(reference, latest, 3).await?;
    assert_eq!(later.len(), 3);
    assert!(later.iter().any(|r| r["posting_group_id"] == recognition_group && r["line_id"] == recognition_line));
    assert!(later.iter().any(|r| r["posting_group_id"] == fx_group
        && r["line_id"] == fx_line
        && r["fx_revaluation_id"] == linked_fx));
    let open = store.open_at(&stream, latest, 2).await?;
    assert_eq!(open.len(), 1);
    assert_eq!(open[0]["economic_content_sha256"], conflict);
    let progress = store.progress(&stream).await?.unwrap();
    assert_eq!(
        progress,
        StreamProgress {
            processed: latest,
            pending: latest,
            confirmed: cursor,
            version: 2,
            ack_receipt: Some("[1]".into())
        }
    );
    store
        .resolve_quarantine(&stream, &qid, latest, 3, 21)
        .await?;
    store
        .set_progress(&stream, &progress, latest, latest, 3)
        .await?;
    assert!(store.open_at(&stream, latest, 3).await?.is_empty());
    assert_eq!(store.open_at(&stream, latest, 2).await?.len(), 1);
    assert!(
        store
            .reconciliation(&stream, CurrencyCode::RUB, latest, 3)
            .await?
            .is_none()
    );
    assert_eq!(
        store
            .reconciliation(&stream, CurrencyCode::RUB, latest, 2)
            .await?
            .unwrap()["net_fx"],
        "2"
    );
    let mut foreign = storage(&tx, &other).await?;
    assert!(foreign.receipt(reference).await?.is_none());
    assert!(foreign.progress(&stream).await?.is_none());
    assert!(foreign.confirm_ack(&stream, latest, "{}").await.is_err());
    assert!(
        foreign
            .replace_balance(
                BalanceKind::Invoice,
                reference,
                (money(2), money(1)),
                (money(0), money(0))
            )
            .await
            .is_err()
    );
    let wrong = TenantCtx {
        tenant_id: TenantId::generate(),
        ..owner
    };
    assert!(storage(&tx, &wrong).await.is_err());
    Ok(())
}
