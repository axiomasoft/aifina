use super::*;
use aifina_store_pg::{PgStoreError, PgTx2Hook, with_pg_tx_hook};
use tokio::sync::Barrier;

fn abort() -> PgStoreError {
    PgStoreError::Metadata(
        ProblemDetails::from_code(STORAGE, "injected before commit").with_status(500),
    )
}

// Observe the uncommitted writes in the real transaction. On a hit, reject the
// commit after delivery, progress and slot advancement have all been staged.
pub(super) fn interrupt(cursor: i64, confirmation: bool) -> PgTx2Hook {
    Arc::new(move |tx| {
        Box::pin(async move {
            let hit: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM finbridge_stream s
            WHERE (CASE WHEN $2 THEN confirmed_ack_cursor ELSE processed_cursor END)=$1
            AND EXISTS(SELECT FROM finbridge_delivery d WHERE d.stream_id=s.id AND cursor_seq=$1))",
            )
            .bind(cursor)
            .bind(confirmation)
            .fetch_one(tx.conn())
            .await
            .unwrap();
            if hit { Err(abort()) } else { Ok(()) }
        })
    })
}

async fn interrupted(name: &'static str, cursor: i64, prior: i64, index: &str) -> TestResult {
    let (h, w) = open(name).await?;
    let batch = facts();
    w.get(0, &batch);
    if prior == 2 {
        w.post(2, None);
    }
    let failure = with_pg_tx_hook(interrupt(cursor, false), w.tick())
        .await
        .unwrap_err();
    if prior == 2 {
        check(failure, 503, "aifina.infra.upstream_unavailable");
    } else {
        check(failure, 500, STORAGE);
    }
    assert_eq!(w.queued(), 0);
    let original = slot(&h).await?;
    assert_eq!(original.0, index);
    let saved: Value = serde_json::from_str(&original.1)?;
    assert_eq!(saved["positions"], json!(["2", "8", "19"]));
    let proof = page(&w.svc, &signer(), 0, &batch);
    assert_eq!(saved["collection"]["body"], proof.body);
    assert_eq!(saved["collection"]["signature"], proof.signature);
    let (h, w) = restart(h, w).await?;
    w.prefix((prior, prior, 0)).await?;
    effects(&h, if prior == 2 { &[2] } else { &[] }).await?;
    if prior == 2 {
        let mut foreign = w.receipt(2);
        foreign["subscriberRef"] = json!("another");
        for reply in [foreign, w.receipt(8)] {
            w.post(2, Some(reply));
            check(w.tick().await.unwrap_err(), 500, "aifina.finbridge.storage");
            w.prefix((2, 2, 0)).await?;
        }
        w.ack(2);
        w.gateway
            .0
            .lock()
            .unwrap()
            .front_mut()
            .unwrap()
            .reply
            .as_mut()
            .unwrap()
            .headers
            .clear();
        check(w.tick().await.unwrap_err(), 422, INVALID);
        w.prefix((2, 2, 0)).await?;
        w.ack(2);
    }
    check(
        with_pg_tx_hook(interrupt(cursor, false), w.tick())
            .await
            .unwrap_err(),
        500,
        STORAGE,
    );
    assert_eq!(slot(&h).await?, original);
    w.prefix((prior, prior, prior)).await?;
    w.ack(19);
    w.get(prior, &batch[2..]);
    w.tick().await?;
    assert_eq!(w.queued(), 1);
    w.prefix((19, 19, 19)).await?;
    effects(&h, &[2, 8, 19]).await?;
    assert_eq!(slot(&h).await?, ("inactive".into(), "{}".into()));
    let membership: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT cursor_seq,
        signature_evidence_jcs::jsonb->>'index',signature_evidence_jcs::jsonb#>>'{collection,body}'
        FROM finbridge_delivery ORDER BY cursor_seq",
    )
    .fetch_all(&h.owner)
    .await?;
    for ((pos, idx, body), expected) in membership.iter().zip([(2, "0"), (8, "1"), (19, "2")]) {
        assert_eq!((*pos, idx.as_str()), expected);
        assert_eq!(body, &proof.body);
    }
    Ok(())
}

#[tokio::test]
async fn retained_before_first_apply_and_partial_prefix_survive_rollback() -> TestResult {
    interrupted("before_first", 2, 0, "0").await?;
    interrupted("during_second", 8, 2, "1").await
}

#[tokio::test]
async fn independent_hosts_serialize_competing_selection_and_resume_after_lost_ack() -> TestResult {
    let (h, w) = open("contended").await?;
    let peer_pool = PgPool::connect_with((*h.runtime.connect_options()).clone()).await?;
    let peer = Worker::new(&peer_pool, &h.ctx)?;
    let barrier = Arc::new(Barrier::new(2));
    let gate = barrier.clone();
    let owner = h.owner.clone();
    let hold: PgTx2Hook = Arc::new(move |tx| {
        let (gate, owner) = (gate.clone(), owner.clone());
        Box::pin(async move {
            let (pid, cursor): (i32, i64) =
                sqlx::query_as("SELECT pg_backend_pid(),processed_cursor FROM finbridge_stream")
                    .fetch_one(tx.conn())
                    .await
                    .unwrap();
            if cursor == 8 {
                gate.wait().await;
                // The peer must actually block on the first worker's transaction.
                loop {
                    let blocked:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM pg_locks WHERE locktype='advisory' AND NOT granted AND pid<>$1 AND $1=ANY(pg_blocking_pids(pid)))").bind(pid).fetch_one(&owner).await.unwrap();
                    if blocked {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
                return Err(abort());
            }
            Ok(())
        })
    });
    let batch = facts();
    w.get(0, &batch);
    w.post(2, None);
    let replacement = page(&peer.svc, &signer(), 2, &batch[2..]);
    let compete = async {
        barrier.wait().await;
        peer.ingest(&replacement).await
    };
    let (first, second) = timeout(WAIT, async {
        tokio::join!(with_pg_tx_hook(hold, w.tick()), compete)
    })
    .await?;
    check(first.unwrap_err(), 503, "aifina.infra.upstream_unavailable");
    check(second.unwrap_err(), 409, CONFLICT);
    w.prefix((2, 2, 0)).await?;
    effects(&h, &[2]).await?;
    drop(w);
    h.runtime.close().await;
    peer.ack(2);
    peer.ack(19);
    peer.get(2, &batch[2..]);
    peer.tick().await?;
    assert_eq!(peer.queued(), 1);
    peer.prefix((19, 19, 19)).await?;
    effects(&h, &[2, 8, 19]).await?;
    peer_pool.close().await;
    Ok(())
}

#[tokio::test]
async fn signed_confirmation_rollback_preserves_full_width_cursors() -> TestResult {
    let (h, w) = open("wide").await?;
    const SAFE: i64 = 9_007_199_254_740_991;
    const WIDE: i64 = 9_007_199_254_740_992;
    w.get(0, &[member(&signer(), SAFE, false)]);
    w.ack(SAFE);
    w.tick().await?;
    FixtureDb::new(&h.owner, &h.ctx)
        .execute("UPDATE finbridge_stream SET effect_version=9007199254740991")
        .await?;
    w.get(SAFE, &[member(&signer(), WIDE, false)]);
    w.ack(WIDE);
    check(
        with_pg_tx_hook(interrupt(WIDE, true), w.tick())
            .await
            .unwrap_err(),
        500,
        STORAGE,
    );
    assert_eq!(w.queued(), 0);
    let (h, w) = restart(h, w).await?;
    w.prefix((WIDE, WIDE, SAFE)).await?;
    let count = async || {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM cmd_receipt WHERE command_type='finbridge.confirm_ack'",
        )
        .fetch_one(&h.owner)
        .await
    };
    assert_eq!(count().await?, 1);
    FixtureDb::new(&h.owner, &h.ctx)
        .execute("UPDATE finbridge_stream SET effect_version=9223372036854775806")
        .await?;
    w.ack(WIDE);
    w.get(WIDE, &[member(&signer(), i64::MAX, false)]);
    w.ack(i64::MAX);
    w.tick().await?;
    w.get(i64::MAX, &[]);
    w.tick().await?;
    assert_eq!(w.queued(), 0);
    assert_eq!(count().await?, 3);
    w.prefix((i64::MAX, i64::MAX, i64::MAX)).await?;
    for (cutoff, n) in [
        ("9007199254740991", 1),
        ("9007199254740992", 2),
        ("9223372036854775807", 3),
    ] {
        let data = w
            .svc
            .inspect(
                w.state.semantic_query.as_ref(),
                &w.ctx,
                json!({"cursor":cutoff,"effectVersion":cutoff}),
            )
            .await?
            .data;
        assert_eq!(data["openings"].as_array().unwrap().len(), n);
        assert_eq!(data["confirmed"], "9223372036854775807");
    }
    let raw: String = sqlx::query_scalar("SELECT ack_receipt_jcs FROM finbridge_stream")
        .fetch_one(&h.owner)
        .await?;
    let signed = signed_payload(&signer(), 0, &w.receipt(i64::MAX));
    let expected = json!({"cursor":"9223372036854775807","body":signed["body"],"signature":signed["signature"]});
    assert_eq!(raw, canonicalize_jcs_string(&expected)?);
    effects(&h, &[SAFE, WIDE, i64::MAX]).await?;
    Ok(())
}

#[tokio::test]
async fn pressure_retries_the_verified_page_before_new_egress() -> TestResult {
    let (h, w) = open("backpressure").await?;
    sqlx::raw_sql("CREATE FUNCTION disk_full() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN RAISE EXCEPTION 'storage full' USING ERRCODE='53100'; END $$;
        CREATE TRIGGER storage_full BEFORE INSERT ON sync_inbox FOR EACH ROW EXECUTE FUNCTION disk_full()").execute(&h.owner).await?;
    let batch = facts();
    w.get(0, &batch);
    for _ in 0..3 {
        let e = w.tick().await.unwrap_err();
        assert!(e.detail.contains("storage full"), "{e:?}");
        check(e, 500, STORAGE);
        assert_eq!(w.queued(), 0);
        w.prefix((0, 0, 0)).await?;
        let rows:i64=sqlx::query_scalar("SELECT (SELECT count(*) FROM sync_inbox)+(SELECT count(*) FROM finbridge_stream)+(SELECT count(*) FROM cmd_receipt)").fetch_one(&h.owner).await?;
        assert_eq!(rows, 0);
        check(
            w.direct(signed_payload(&signer(), 0, &batch[2])).await,
            503,
            "aifina.finbridge.storage",
        );
    }
    sqlx::query("DROP TRIGGER storage_full ON sync_inbox")
        .execute(&h.owner)
        .await?;
    w.ack(19);
    w.get(0, &batch[2..]);
    w.tick().await?;
    assert_eq!(w.queued(), 1);
    w.prefix((19, 19, 19)).await?;
    effects(&h, &[2, 8, 19]).await?;
    assert_eq!(slot(&h).await?, ("inactive".into(), "{}".into()));
    Ok(())
}
