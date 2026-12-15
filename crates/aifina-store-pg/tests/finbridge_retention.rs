//! Numeric predecessor proofs, authenticated successor slots and PG isolation.
#![cfg(test)]
#![forbid(unsafe_code)]
use aifina_core::{
    ActorKind, CommandReceiptId, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
    ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL, PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PgSemanticQuery,
    TenantPrologueCtx, TenantTx,
    adapters::finbridge::{Delivery, Quarantine, QuarantineIdentity, StreamBinding, storage},
    apply_data_plane_p23_migrations, begin_write_tx,
};
use aifina_store_sqlite::adapters::finbridge::{
    fixtures::{
        facts::signed_payload,
        retained::{member, old_key, page},
        service,
    },
    service::{INGEST, REPLAY, Service},
};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, PgPool};
#[path = "support/mod.rs"]
pub mod support;
use support::metadata_database as database;
#[expect(
    dead_code,
    reason = "Signed receipt history starts on the deployed receipts layout"
)]
#[path = "support/finbridge_baseline.rs"]
mod finbridge_baseline;
#[path = "support/pg_databases.rs"]
mod pg_databases;
const DB: &str = "retention";
#[path = "finbridge_retention/isolation.rs"]
mod isolation;
#[expect(
    dead_code,
    reason = "Only placement and contexts are shared with the journal suite"
)]
#[path = "../../aifina-api/tests/support/journal_host.rs"]
mod journal_host;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn writer<'a>(pool: &'a PgPool, c: &TenantCtx) -> TestResult<TenantTx<'a>> {
    Ok(begin_write_tx(
        pool,
        &TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?,
    )
    .await?)
}

struct Prior {
    request: Value,
    id: CommandReceiptId,
    outcome: &'static str,
    opening: Option<String>,
}

// Recreate the predecessor's numeric proof, payload fingerprint and key. The
// request sent after migration uses the current decimal-string encoding.
async fn populate(
    pool: &PgPool,
    c: &TenantCtx,
    svc: &Service,
    key: &SigningKey,
) -> TestResult<Vec<Prior>> {
    let grant = jcs_sha256_hex(&(
        &c.actor_id,
        &c.active_role_id,
        &c.visible_direction_ids,
        c.read_sensitive,
    ))?;
    let mut tx = writer(pool, c).await?;
    let mut store = storage(&mut tx, c).await?;
    let source = &svc.source.source;
    let stream = store
        .subscription(&StreamBinding {
            tenant_ref: "tenant",
            subscriber: "accounting",
            installation: &source.installation_ref,
            environment: &source.environment,
            seller: &source.seller_ref,
        })
        .await?;
    let mut receipts = Vec::new();
    for (after, cursor, kind, version) in [
        (0, 2, "single", 1),
        (2, 8, "page", 2),
        (8, 19, "collection", 3),
        (19, 30, "collection", 4),
    ] {
        let refused = cursor == 30;
        let fact = member(key, cursor, refused);
        let collection = page(svc, key, after, std::slice::from_ref(&fact));
        let request = match kind {
            "single" => signed_payload(key, after, &fact),
            "page" => json!(collection.page_member(0)),
            _ => json!({"kind":"collection","grant":grant,"collection":collection,"index":0}),
        };
        let mut numeric = request.clone();
        let identity = if kind == "collection" {
            numeric["collection"]["after"] = json!(after);
            json!({"previous":after})
        } else {
            numeric["after"] = json!(after);
            numeric.clone()
        };
        let (outcome, opening, result) = if refused {
            (
                "REFUSED_GL_RANGE",
                None,
                json!({"aggregateId":c.org_id,"outcome":"REFUSED_GL_RANGE","evidence":numeric}),
            )
        } else {
            let proof = canonicalize_jcs_string(&numeric)?;
            let envelope = canonicalize_jcs_string(&fact)?;
            let previous = store
                .progress(&stream)
                .await?
                .ok_or("missing subscription")?;
            let opening = store
                .open_quarantine(&Quarantine {
                    stream: &stream,
                    cursor,
                    identity: QuarantineIdentity::Opaque,
                    envelope: &envelope,
                    proof: &proof,
                    reason: "UNKNOWN_SCHEMA_VERSION",
                    adjustments: None,
                    opened_ms: 1,
                    version,
                })
                .await?;
            store
                .record_delivery(
                    &stream,
                    &Delivery {
                        cursor,
                        reference: None,
                        envelope: &envelope,
                        proof: &proof,
                        outcome: "QUARANTINED",
                        quarantine: Some(&opening),
                    },
                )
                .await?;
            store
                .set_progress(&stream, &previous, cursor, cursor, version)
                .await?;
            let result = json!({"aggregateId":opening,"outcome":"QUARANTINED"});
            ("QUARANTINED", Some(opening), result)
        };
        let hash =
            jcs_sha256_hex(&json!({"commandKey":INGEST,"orgId":c.org_id,"payload":numeric}))?;
        let prior = Prior {
            request,
            id: CommandReceiptId::generate(),
            outcome,
            opening,
        };
        receipts.push((
            prior,
            old_key(c, svc, &identity)?,
            hash,
            canonicalize_jcs_string(&result)?,
        ));
    }
    let mut reply = json!(svc.source.ack_receipt_envelope());
    reply["ackedCursorSeq"] = json!("8");
    let signed = signed_payload(key, 0, &reply);
    let ack = canonicalize_jcs_string(
        &json!({"cursor":8,"body":signed["body"],"signature":signed["signature"]}),
    )?;
    store.confirm_ack(&stream, 8, &ack).await?;
    drop(store);
    let mut expected = Vec::new();
    for (prior, slot, hash, result) in receipts {
        sqlx::query("INSERT INTO cmd_receipt(id,org_id,command_type,idempotency_key,payload_sha256,status,status_code,result_json,created_at,updated_at)
            VALUES($1,$2,'finbridge.ingest',$3,$4,'COMPLETED',201,$5,1,1)")
            .bind(prior.id.as_str()).bind(c.org_id.as_str()).bind(slot).bind(hash).bind(result).execute(tx.conn()).await?;
        expected.push(prior);
    }
    tx.commit().await?;
    Ok(expected)
}

async fn snapshot(pool: &PgPool) -> TestResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT 'delivery'||d::text FROM finbridge_delivery d
        UNION ALL SELECT 'open'||q::text FROM finbridge_quarantine q
        UNION ALL SELECT 'stream'||s::text FROM finbridge_stream s
        UNION ALL SELECT 'receipt'||r::text FROM cmd_receipt r ORDER BY 1",
    )
    .fetch_all(pool)
    .await?)
}

async fn catalog(pool: &PgPool) -> TestResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        "WITH t AS (SELECT oid,relname,relacl,relforcerowsecurity,relrowsecurity FROM pg_class
        WHERE relnamespace='public'::regnamespace AND relname IN
        ('finbridge_delivery','finbridge_quarantine','finbridge_stream','sync_inbox','cmd_receipt'))
        SELECT concat(relname,relacl,relforcerowsecurity,relrowsecurity) FROM t
        UNION ALL SELECT concat(relname,pg_get_constraintdef(c.oid),convalidated)
        FROM pg_constraint c JOIN t ON t.oid=c.conrelid WHERE contype='f' ORDER BY 1",
    )
    .fetch_all(pool)
    .await?)
}

#[tokio::test]
async fn numeric_evidence_and_refusal_keep_the_original_receipts_after_upgrade() -> TestResult {
    let pg =
        pg_databases::TestDatabases::create("retention", DB, Some("reference"), async |_| Ok(()))
            .await?;
    let reference = pg.superuser("reference").await?;
    database::apply_dp_ddl(&reference).await?;
    let fresh = catalog(&reference).await?;
    reference.close().await;
    let owner = pg.superuser(pg.src_db).await?;
    let layout = finbridge_baseline::Installed::Receipts.baseline()?;
    for ddl in [
        PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
        &layout,
        DATA_PLANE_IDEMPOTENCY_DDL_SQL,
        ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
        ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL,
    ] {
        sqlx::raw_sql(AssertSqlSafe(ddl)).execute(&owner).await?;
    }
    let c = TenantCtx {
        actor_kind: ActorKind::Service,
        ..journal_host::ctx()
    };
    let sibling = TenantCtx {
        tenant_id: c.tenant_id.clone(),
        ..journal_host::ctx()
    };
    let other = journal_host::ctx();
    for ctx in [&c, &sibling, &other] {
        database::seed_pg_org_and_accounts(
            &owner,
            ctx.tenant_id.as_str(),
            ctx.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
    }
    let dsn = pg.dsn(pg.src_db, "aifina_runtime", "aifina_rt_pw");
    let app = PgPool::connect(&dsn).await?;
    let key = SigningKey::from_bytes(&[13; 32]);
    let prior = populate(&app, &c, &service(&c, &key), &key).await?;
    let before = snapshot(&owner).await?;
    assert_eq!(before.len(), 11);
    app.close().await;
    owner.close().await;
    for _ in 0..2 {
        let admin = pg.superuser(pg.src_db).await?;
        apply_data_plane_p23_migrations(&admin).await?;
        admin.close().await;
        let reopened = pg.superuser(pg.src_db).await?;
        assert_eq!(catalog(&reopened).await?, fresh);
        assert_eq!(snapshot(&reopened).await?, before);
        reopened.close().await;
    }
    let pool = PgPool::connect(&dsn).await?;
    let router = journal_host::placement(&pool, &[&c, &other, &sibling]);
    let owner = TenantCtx {
        actor_kind: ActorKind::Human,
        ..c.clone()
    };
    let bus = seated_bus::SeatedBus::open(router.clone(), &owner, true).await?;
    let query = PgSemanticQuery::new(router);
    let svc = service(&c, &key);
    let p = svc.prefix(&query, &c).await?;
    assert_eq!((p.processed, p.pending, p.confirmed), (19, 19, 8));
    for old in &prior {
        let hit = svc.dispatch(&bus, &c, INGEST, old.request.clone()).await?;
        assert!(hit.idempotency_replayed);
        assert_eq!(hit.cmd_receipt_id, old.id);
        assert_eq!(hit.status_code, 201);
        assert_eq!(hit.data["outcome"], old.outcome);
        if let Some(id) = &old.opening {
            let payload = json!({"opening":id,"attempt":CommandReceiptId::generate()});
            let replay = svc.dispatch(&bus, &c, REPLAY, payload).await?;
            assert_eq!(replay.data["outcome"], "UNKNOWN_SCHEMA_VERSION");
        }
    }
    let refusal = &prior[3];
    for wrong in [
        TenantCtx {
            tenant_id: other.tenant_id.clone(),
            ..c.clone()
        },
        TenantCtx {
            org_id: sibling.org_id.clone(),
            ..c.clone()
        },
        TenantCtx {
            actor_id: other.actor_id.clone(),
            ..c.clone()
        },
        TenantCtx {
            active_role_id: "owner".into(),
            ..c.clone()
        },
    ] {
        let e = svc
            .dispatch(&bus, &wrong, INGEST, refusal.request.clone())
            .await
            .unwrap_err();
        assert_eq!(
            (e.status, e.code.as_str()),
            (403, "aifina.authz.access_denied")
        );
    }
    let different = page(&svc, &key, 19, &[member(&key, 90, false)]);
    let error = svc
        .dispatch(
            &bus,
            &c,
            INGEST,
            json!({"kind":"collection","collection":different,"index":0}),
        )
        .await
        .unwrap_err();
    assert_eq!(
        (error.status, error.code.as_str()),
        (409, "axioma.idempotency.fingerprint_mismatch")
    );
    for _ in 0..2 {
        let e = svc.resume(&bus, &query, &c).await.unwrap_err();
        assert_eq!(
            (e.status, e.code.as_str(), e.detail.as_str()),
            (
                409,
                "aifina.finbridge.retained_conflict",
                "REFUSED_GL_RANGE"
            )
        );
        let retained = svc
            .inspect(&query, &c, json!({"retained":true}))
            .await?
            .data;
        assert_eq!(
            retained["collection"]["body"],
            refusal.request["collection"]["body"]
        );
        assert_eq!(retained["index"], 0);
    }
    for (cursor, version, count) in [("2", "1", 1), ("8", "2", 2), ("19", "3", 3)] {
        let data = svc
            .inspect(&query, &c, json!({"cursor":cursor,"effectVersion":version}))
            .await?
            .data;
        assert_eq!(data["openings"].as_array().unwrap().len(), count);
        assert_eq!(data["effectVersion"], "3");
    }
    isolation::exercise(&pool, &c, &sibling, &other).await?;
    let p = svc.prefix(&query, &c).await?;
    assert_eq!((p.processed, p.pending, p.confirmed), (19, 19, 8));
    pool.close().await;
    Ok(())
}

#[path = "finbridge_retention/native_archive.rs"]
mod native_archive;

#[path = "../../aifina-api/tests/support/licensed_bus.rs"]
mod licensed_bus;
#[path = "../../aifina-api/tests/support/seated_bus.rs"]
mod seated_bus;
