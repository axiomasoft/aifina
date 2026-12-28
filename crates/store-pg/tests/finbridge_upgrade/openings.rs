use super::*;

fn observation(stream: &str, cursor: i64) -> Quarantine<'_> {
    Quarantine {
        stream,
        cursor,
        identity: QuarantineIdentity::Economic(REFUND, REFUND_HASH),
        envelope: r#"{"hint":"third"}"#,
        proof: "[13]",
        reason: "VAT_HINT_MISMATCH",
        adjustments: Some((CurrencyCode::RUB, 9, -2, "[9,-2]")),
        opened_ms: 210,
        version: 8,
    }
}

fn delivery<'a>(q: &Quarantine<'a>, key: &'a str) -> Delivery<'a> {
    Delivery {
        cursor: q.cursor,
        reference: Some(REFUND),
        envelope: q.envelope,
        proof: q.proof,
        outcome: "QUARANTINED",
        quarantine: Some(key),
    }
}

#[tokio::test]
async fn quarantine_history_survives_reinstallation_and_changed_hints() -> TestResult {
    let mut host = Host::deployed("quarantine_history", Installed::Quarantine, false).await?;
    host.upgrade(1).await?;
    host.upgrade(2).await?;
    host.isolation(true).await?;
    let mut tx = host.write().await?;
    let peer = subscriber(&mut tx, &host.owner, "other").await?;
    let mut store = storage(&mut tx, &host.owner).await?;
    let same = Quarantine {
        version: 1,
        envelope: r#"{"hint":"first"}"#,
        proof: "[11]",
        ..observation(&peer, 10405)
    };
    let other = store.open_quarantine(&same).await?;
    assert_ne!(other, OPEN);
    store
        .record_delivery(&peer, &delivery(&same, &other))
        .await?;
    let start = store.progress(&peer).await?.ok_or("missing subscriber")?;
    store.set_progress(&peer, &start, 10405, 10405, 1).await?;
    store.confirm_ack(&peer, 10405, "[51]").await?;
    rejected(store.resolve_quarantine(&peer, OPEN, 10406, 7, 200).await);
    rejected(
        store
            .record_delivery(&peer, &delivery(&observation(&peer, 10406), OPEN))
            .await,
    );
    rejected(
        store
            .set_progress(&peer, &peer_progress(), 10406, 10406, 2)
            .await,
    );
    assert!(store.opening_deliveries(&peer, OPEN).await?.is_empty());
    assert_eq!(
        store.open_quarantine(&observation(STREAM, 10407)).await?,
        OPEN
    );
    store
        .resolve_quarantine(STREAM, OPEN, 10406, 7, 200)
        .await?;
    rejected(store.resolve_quarantine(STREAM, OPEN, 10406, 8, 201).await);
    let third = observation(STREAM, 10407);
    let next = store.open_quarantine(&third).await?;
    assert_ne!(next, OPEN);
    assert_ne!(next, other);
    store
        .record_delivery(STREAM, &delivery(&third, &next))
        .await?;
    store
        .set_progress(STREAM, &initial(), 10407, 10407, 8)
        .await?;
    store.confirm_ack(STREAM, 10406, "[43]").await?;
    drop(store);
    tx.commit().await?;
    host.reopen().await?;
    denied_links(&host, &peer, &next).await?;
    let mut tx = host.write().await?;
    let mut store = storage(&mut tx, &host.owner).await?;
    for (cursor, version, ids) in [
        (10402, 2, vec![CLOSED]),
        (10403, 2, vec![CLOSED]),
        (10403, 3, vec![OPAQUE]),
        (10404, 8, vec![OPAQUE]),
        (10405, 4, vec![OPAQUE]),
        (10405, 7, vec![OPAQUE, OPEN]),
        (10406, 6, vec![OPAQUE, OPEN]),
        (10406, 7, vec![OPAQUE]),
        (10406, 8, vec![OPAQUE]),
        (10407, 7, vec![OPAQUE]),
        (10407, 8, vec![OPAQUE, next.as_str()]),
    ] {
        let rows = store.open_at(STREAM, cursor, version).await?;
        assert_eq!(
            rows.iter().map(|r| r["id"].as_str()).collect::<Vec<_>>(),
            ids,
            "{cursor}/{version}"
        );
    }
    let old = store.opening_deliveries(STREAM, OPEN).await?;
    let new = store.opening_deliveries(STREAM, &next).await?;
    assert_eq!((old.len(), new.len()), (2, 1));
    for (row, (cursor, key, envelope, proof)) in old.iter().chain(&new).zip([
        ("10405", OPEN, r#"{"hint":"first"}"#, "[11]"),
        ("10406", OPEN, r#"{"hint":"second"}"#, "[12]"),
        ("10407", &next, r#"{"hint":"third"}"#, "[13]"),
    ]) {
        for (field, expected) in [
            ("cursor_seq", cursor),
            ("source_fact_ref", REFUND),
            ("quarantine_id", key),
            ("raw_envelope_jcs", envelope),
            ("signature_evidence_jcs", proof),
            ("outcome", "QUARANTINED"),
        ] {
            assert_eq!(row[field], expected);
        }
    }
    assert_eq!(
        store.progress(STREAM).await?,
        Some(StreamProgress {
            processed: 10407,
            pending: 10407,
            confirmed: 10406,
            version: 8,
            ack_receipt: Some("[43]".into())
        })
    );
    assert_eq!(store.progress(&peer).await?, Some(peer_progress()));
    let independent = store.open_at(&peer, 10407, 8).await?;
    assert_eq!(independent.len(), 1);
    assert_eq!(independent[0]["id"], other);
    assert_eq!(store.opening_deliveries(&peer, &other).await?.len(), 1);
    let checkpoint = store
        .reconciliation(STREAM, CurrencyCode::RUB, 10406, 6)
        .await?
        .ok_or("missing checkpoint")?;
    assert_eq!(
        (
            &checkpoint["signed_checkpoint_jcs"][..],
            &checkpoint["quarantine_ar"][..],
            &checkpoint["quarantine_cash"][..]
        ),
        ("[8]", "9", "-2")
    );
    drop(store);
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM finbridge_economic_identity WHERE source_fact_ref=$1 AND economic_content_sha256=$2")
        .bind(REFUND).bind(REFUND_HASH).fetch_one(tx.conn()).await?;
    assert_eq!(count, 1);
    tx.commit().await?;
    Ok(())
}

fn peer_progress() -> StreamProgress {
    StreamProgress {
        processed: 10405,
        pending: 10405,
        confirmed: 10405,
        version: 1,
        ack_receipt: Some("[51]".into()),
    }
}

async fn denied_links(host: &Host, peer: &str, next: &str) -> TestResult {
    let before = rows(&host.admin).await?;
    let mut tx = host.write().await?;
    let mut store = storage(&mut tx, &host.owner).await?;
    let duplicate = store
        .record_delivery(STREAM, &delivery(&observation(STREAM, 10405), next))
        .await;
    rejected(duplicate);
    let duplicate = store
        .record_delivery(
            STREAM,
            &Delivery {
                quarantine: None,
                outcome: "DUPLICATE",
                ..delivery(&observation(STREAM, 10405), next)
            },
        )
        .await
        .err()
        .ok_or("duplicate delivery accepted")?;
    assert_eq!(
        (duplicate.code.as_str(), duplicate.status),
        ("aifina.tax.conflict", 409)
    );
    drop(store);
    tx.rollback().await?;

    let mut tx = host.write().await?;
    let mut store = storage(&mut tx, &host.owner).await?;
    let failed = Quarantine {
        identity: QuarantineIdentity::Economic(INVOICE, INVOICE_HASH),
        ..observation(STREAM, 10408)
    };
    let key = store.open_quarantine(&failed).await?;
    rejected(
        store
            .record_delivery(
                peer,
                &Delivery {
                    reference: Some(INVOICE),
                    ..delivery(&failed, &key)
                },
            )
            .await,
    );
    drop(store);
    tx.rollback().await?;

    let mut tx = host.write().await?;
    let write = sqlx::query(
        "INSERT INTO finbridge_delivery VALUES
        ('ext_01J00000000000000000000031',$1,$2,$3,10408,$4,'{}','[]',$5,'QUARANTINED')",
    )
    .bind(host.owner.org_id.as_str())
    .bind(host.owner.tenant_id.as_str())
    .bind(peer)
    .bind(REFUND)
    .bind(next)
    .execute(tx.conn())
    .await;
    state(write, "23503");
    tx.rollback().await?;
    let mut tx = host.write().await?;
    let write = sqlx::query("INSERT INTO finbridge_quarantine
        (id,org_id,tenant_id,stream_id,cursor_seq,source_fact_ref,economic_content_sha256,
         raw_envelope_jcs,signature_evidence_jcs,quarantine_reason_code,opened_at_utc_ms,effect_version,status)
        VALUES ('ext_01J00000000000000000000032',$1,$2,$3,10408,$4,$5,'{}','[]','VAT_HINT_MISMATCH',220,9,'OPEN')")
        .bind(host.owner.org_id.as_str()).bind(host.owner.tenant_id.as_str()).bind(STREAM).bind(INVOICE).bind(INVOICE_HASH)
        .execute(tx.conn()).await;
    state(write, "23503");
    tx.rollback().await?;
    assert_eq!(rows(&host.admin).await?, before);
    Ok(())
}
