//! Published legal sources and retained dossiers on a live application-role connection.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "support/authenticated_http.rs"]
mod authenticated_http;
#[path = "support/journal_host.rs"]
#[expect(
    dead_code,
    reason = "Predecessor setup must precede the full data plane installer"
)]
mod journal_host;
#[path = "support/pg_session.rs"]
mod pg_session;
#[path = "../../aifina-client-bridge/tests/support/legal_publisher.rs"]
#[expect(
    dead_code,
    reason = "Native subprocess setup is not needed by the hosted registry"
)]
mod publisher;
use aifina_core::{PartyId, TenantCtx};
use aifina_ports::{CommandBus, CommandEnvelope, CustodyBlobRef, FileCustodyPort};
use aifina_store_pg::{metadata_database as database, *};
use aifina_store_sqlite::{
    adapters::legal_evidence::{CHECK, IMPORT, REFRESH, SEARCH},
    engines::art54_1_ru_registries::RegistryHost,
};
use aifina_testkit::{TestPg19, document_scenario::Call};
use authenticated_http::*;
use ed25519_dalek::SigningKey;
use journal_host::*;
use publisher::{Gateway, REGISTER, packages};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::{
    sync::{Arc, OnceLock, atomic::Ordering},
    time::Duration,
};

const DB: &str = "legal_restart";
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn catalog(pool: &PgPool) -> TestResult<Vec<String>> {
    Ok(sqlx::query_scalar("WITH t AS (SELECT * FROM pg_class WHERE relnamespace='public'::regnamespace
         AND relkind='r' AND (starts_with(relname,'kk_legal_') OR relname='pty_due_diligence_check'))
        SELECT concat(relname,relacl,relrowsecurity,relforcerowsecurity) FROM t
        UNION ALL SELECT concat(relname,pg_get_constraintdef(c.oid),convalidated) FROM pg_constraint c JOIN t ON t.oid=conrelid
        UNION ALL SELECT pg_get_indexdef(indexrelid) FROM pg_index JOIN t ON t.oid=indrelid
        UNION ALL SELECT pg_get_triggerdef(g.oid) FROM pg_trigger g JOIN t ON t.oid=tgrelid WHERE NOT tgisinternal
        UNION ALL SELECT p::text FROM pg_policies p WHERE tablename IN(SELECT relname FROM t)
        UNION ALL SELECT concat(proacl,prosecdef,proconfig) FROM pg_proc WHERE oid='axioma.install_legal_sources(text,text)'::regprocedure
        ORDER BY 1").fetch_all(pool).await?)
}

async fn setup(
    pg: &TestPg19,
    contexts: &[&TenantCtx],
    party: &PartyId,
) -> TestResult<(PgPool, Vec<String>, Vec<Value>)> {
    let admin = PgPool::connect(&pg.dsn(DB, "postgres", "metadata_admin")).await?;
    sqlx::raw_sql(include_str!(
        "../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"
    ))
    .execute(&admin)
    .await?;
    sqlx::raw_sql(
        "ALTER ROLE aifina_runtime PASSWORD 'metadata_runtime'; CREATE SCHEMA IF NOT EXISTS public",
    )
    .execute(&admin)
    .await?;
    sqlx::raw_sql("CREATE DATABASE legal_fresh")
        .execute(&admin)
        .await?;
    let fresh = initialize_in(pg, &[], "legal_fresh").await?;
    let expected = catalog(&fresh).await?;
    fresh.close().await;
    for ddl in [
        PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
        PG19_SDK_BASELINE_TABLES_RLS_SQL,
        DATA_PLANE_IDEMPOTENCY_DDL_SQL,
        ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
        ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL,
    ] {
        sqlx::raw_sql(AssertSqlSafe(ddl)).execute(&admin).await?;
    }
    for c in contexts {
        database::seed_pg_org_and_accounts(
            &admin,
            c.tenant_id.as_str(),
            c.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
    }
    apply_data_plane_p26_licensing_migrations(&admin).await?;
    let (app, _, _) = open(pg, contexts).await?;
    let prologue = TenantPrologueCtx::from_verified_tenant_ctx(contexts[0], 1, false)?;
    let mut tx = begin_write_tx(&app, &prologue).await?;
    sqlx::query("INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path)
        VALUES ($1,$2,0,'org','Buyer','buyer','{}',true,false,'/')")
        .bind(contexts[0].org_id.as_str()).bind(party.as_str()).execute(tx.conn()).await?;
    tx.commit().await?;
    app.close().await;
    let mut packs = Vec::new();
    for pack in packages()? {
        sqlx::query(REGISTER)
            .bind(pack.id)
            .bind(pack.metadata)
            .bind(pack.hash)
            .execute(&admin)
            .await?;
        packs.push(pack.payload);
    }
    Ok((admin, expected, packs))
}

fn envelope(key: &str, tag: &str, payload: Value) -> CommandEnvelope {
    CommandEnvelope {
        command_key: key.into(),
        idempotency_key: format!("legal-evidence-{tag}"),
        payload,
    }
}

async fn imports(
    pool: &PgPool,
    bus: &crate::pg_session::SessionBus,
    c: &TenantCtx,
    packs: &[Value],
) -> TestResult {
    let ready = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let signal = ready.clone();
    let wait = release.clone();
    let hook: PgTx2Hook = Arc::new(move |_| {
        let wait = wait.clone();
        signal.notify_one();
        Box::pin(async move {
            wait.notified().await;
            Ok(())
        })
    });
    let first = with_pg_tx_hook(
        hook,
        bus.dispatch(c, envelope(IMPORT, "initial", packs[0].clone())),
    );
    let race = async {
        ready.notified().await;
        let unlock = async {
            let mut reader = begin_read_tx(
                pool,
                &TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?,
            )
            .await?;
            loop {
                let waiting: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM pg_locks WHERE locktype='advisory'
                   AND database=(SELECT oid FROM pg_database WHERE datname=current_database())
                   AND objid=hashtext('legal.sources.import')::oid AND NOT granted",
                )
                .fetch_one(reader.conn())
                .await?;
                if waiting == 2 {
                    break;
                }
                tokio::task::yield_now().await;
            }
            assert_eq!(
                sqlx::query_scalar::<_, i64>("SELECT count(*) FROM kk_legal_doc_r0")
                    .fetch_one(reader.conn())
                    .await?,
                0
            );
            release.notify_one();
            reader.commit().await?;
            Ok::<_, Box<dyn std::error::Error>>(())
        };
        let (same, conflict, observed) = tokio::join!(
            bus.dispatch(c, envelope(IMPORT, "duplicate", packs[0].clone())),
            bus.dispatch(c, envelope(IMPORT, "changed", packs[1].clone())),
            unlock
        );
        observed?;
        let e = conflict.err().ok_or("unexpected success")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (409, "aifina.idempotency.payload_mismatch"),
            "{e}"
        );
        Ok::<_, Box<dyn std::error::Error>>(same?)
    };
    let (a, b) = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::try_join!(
            async { Ok::<_, Box<dyn std::error::Error>>(first.await?) },
            race
        )
    })
    .await??;
    for r in [a, b] {
        assert_eq!(r.status_code, 201);
        assert_eq!(r.data["aggregateId"], "pkg_01J00000000000000000000001");
        assert_eq!(r.data["revisions"], 2);
    }
    Ok(())
}

async fn history(pool: &PgPool) -> TestResult<Vec<String>> {
    let docs: Vec<(String, String)> = sqlx::query_as(
        "SELECT revision,evidence::jsonb->>'text' FROM kk_legal_doc_r0 ORDER BY revision",
    )
    .fetch_all(pool)
    .await?;
    assert_eq!(
        docs,
        [
            ("doc_01J00000000000000000000001".into(), "Clause 17".into()),
            ("doc_01J00000000000000000000002".into(), "Clause 23".into())
        ]
    );
    let rows:Vec<String>=sqlx::query_scalar("SELECT t::text FROM kk_legal_doc_r0 t
        UNION ALL SELECT t::text FROM kk_legal_norm_r1 t UNION ALL SELECT t::text FROM kk_legal_toc_r2 t
        UNION ALL SELECT t::text FROM kk_legal_cross_ref_edges t UNION ALL SELECT t::text FROM pty_due_diligence_check t ORDER BY 1").fetch_all(pool).await?;
    assert_eq!(rows.len(), 8);
    Ok(rows)
}

#[path = "legal_evidence_restart/privileges.rs"]
mod privileges;

#[tokio::test]
async fn signed_install_and_sealed_registry_retry_on_application_role() -> TestResult {
    static SERVER: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let pg = SERVER
        .get_or_init(|| TestPg19::start("legal", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let owner = ctx();
    let sibling = TenantCtx {
        tenant_id: owner.tenant_id.clone(),
        ..ctx()
    };
    let stranger = ctx();
    let contexts = [&owner, &sibling, &stranger];
    let party = PartyId::generate();
    let (admin, expected, packs) = setup(pg, &contexts, &party).await?;
    let (pool, bus, reads) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &contexts))?;
    let installer = |c: &TenantCtx| TenantCtx {
        active_role_id: "org_admin".into(),
        ..c.clone()
    };
    let e = bus
        .dispatch(&owner, envelope(IMPORT, "denied", packs[0].clone()))
        .await
        .err()
        .ok_or("unauthorized import")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (403, "aifina.authz.access_denied")
    );
    imports(&pool, &bus, &installer(&owner), &packs).await?;
    let gateway = Arc::new(Gateway {
        pause: Some(tokio::sync::Barrier::new(2)),
        ..Default::default()
    });
    let registry = Arc::new(RegistryHost {
        gateway: gateway.clone(),
        signer: SigningKey::from_bytes(&[29; 32]),
        config: serde_json::from_value(
            json!({"uri":"https://registry.example/check","pin":"f".repeat(64),"threshold":{"minor":"100000","currency":"RUB"}}),
        )?,
    });
    let refresh = || {
        envelope(
            REFRESH,
            "registry",
            json!({"as_of":"2026-03-15","party_id":party,"amount":{"minor":"43","currency":"RUB"},"prepayment":true}),
        )
    };
    let bus = bus.with_registry(registry.clone());
    let cut: PgTx2Hook = Arc::new(|tx| {
        Box::pin(async move {
            let staged:i64=sqlx::query_scalar("SELECT count(*) FROM pty_due_diligence_check d JOIN custody_blob b ON b.org_id=d.org_id AND b.blob_ref=d.dossier_ref WHERE hold_mode='LEGAL_HOLD'")
            .fetch_one(tx.conn()).await.map_err(|e|PgStoreError::Backend(e.to_string()))?;
            assert_eq!(staged, 1);
            Err(PgStoreError::Metadata(
                aifina_core::ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "after seal",
                )
                .with_status(503),
            ))
        })
    });
    let during = async {
        let pause = gateway.pause.as_ref().ok_or("missing reader barrier")?;
        pause.wait().await;
        assert_eq!(
            query(&reads, &owner, CHECK, json!({"party_id":party})).await?,
            json!({"partyId":party,"disposition":"Incomplete"})
        );
        pause.wait().await;
        Ok::<_, String>(())
    };
    let failed = with_pg_tx_hook(cut, bus.dispatch(&owner, refresh()));
    let (failure, observed) = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::join!(failed, during)
    })
    .await?;
    observed?;
    let e = failure.err().ok_or("unexpected success")?;
    assert_eq!(
        (e.status, e.code.as_str(), e.detail.as_str()),
        (503, "aifina.infra.upstream_unavailable", "after seal")
    );
    let held=CustodyBlobRef(sqlx::query_scalar("SELECT blob_ref FROM custody_blob WHERE hold_mode='LEGAL_HOLD' AND content_type='application/pdf' AND blob_ref='vault://sha256/'||encode(sha256(payload_bytes),'hex')").fetch_one(&admin).await?);
    let absent:(i64,i64)=sqlx::query_as("SELECT (SELECT count(*) FROM pty_due_diligence_check),(SELECT count(*) FROM cmd_receipt WHERE command_type='party.diligence.refresh')").fetch_one(&admin).await?;
    assert_eq!(absent, (0, 0));
    drop((bus, reads));
    pool.close().await;
    let (pool, bus, _) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &contexts))?;
    let bus = bus.with_registry(registry);
    let mut changed = refresh();
    changed.payload["amount"]["minor"] = json!("44");
    let e = bus
        .dispatch(&owner, changed)
        .await
        .err()
        .ok_or("unexpected success")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (409, "aifina.idempotency.payload_mismatch")
    );
    let success = bus.dispatch(&owner, refresh()).await?;
    assert_eq!(success.data["dossierRef"], held.0);
    assert!(!success.idempotency_replayed);
    drop(bus);
    pool.close().await;
    let before = history(&admin).await?;
    for sql in [
        "UPDATE kk_legal_doc_r0 SET evidence='{}'",
        "DELETE FROM kk_legal_cross_ref_edges",
    ] {
        privileges::state(sqlx::query(sql).execute(&admin).await, "55000");
    }
    for _ in 0..2 {
        apply_data_plane_p23_migrations(&admin).await?;
        assert_eq!(catalog(&admin).await?, expected);
        assert_eq!(history(&admin).await?, before);
    }
    let (pool, bus, reads) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &contexts))?;
    let replay = bus.dispatch(&owner, refresh()).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(replay.cmd_receipt_id, success.cmd_receipt_id);
    assert_eq!(replay.data["dossierRef"], held.0);
    assert_eq!(gateway.calls.load(Ordering::Relaxed), 1);
    let bindings: Vec<(String, String)> = sqlx::query_as(
        "SELECT d.dossier_ref,encode(sha256(b.payload_bytes),'hex')
         FROM pty_due_diligence_check d LEFT JOIN custody_blob b
         ON b.org_id=d.org_id AND b.blob_ref=d.dossier_ref AND b.hold_mode='LEGAL_HOLD'",
    )
    .fetch_all(&admin)
    .await?;
    assert_eq!(bindings.len(), 1);
    assert_eq!(bindings[0].0, held.0);
    assert_eq!(format!("vault://sha256/{}", bindings[0].1), held.0);
    privileges::verify(&pool, &contexts, &party).await?;
    for (date, quote) in [("2026-02-28", "Clause 17"), ("2026-03-01", "Clause 23")] {
        let page = query(
            &reads,
            &owner,
            SEARCH,
            json!({"query":"Clause","economic_date":date}),
        )
        .await?;
        assert_eq!(page["cards"][0]["quote"], quote);
    }
    let custody = PgFileCustody::new(
        placement(&pool, &contexts),
        Arc::new(PerOrgTokenBucket::new()),
    );
    let e = with_pg_custody_context(
        owner.clone(),
        false,
        custody.delete_blob(&owner.org_id, &held),
    )
    .await
    .err()
    .ok_or("unexpected success")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (423, "aifina.archive.legal_hold_locked")
    );
    for c in [&sibling, &stranger] {
        let e = with_pg_custody_context(
            c.clone(),
            false,
            custody.get_blob_stream(&c.org_id, &held, None, None),
        )
        .await
        .err()
        .ok_or("unexpected success")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (404, "aifina.resource.not_found")
        );
        assert_eq!(
            query(&reads, c, CHECK, json!({"party_id":party})).await?,
            json!({"partyId":party,"disposition":"Incomplete"})
        );
        let e = bus
            .dispatch(
                &installer(c),
                envelope(IMPORT, "foreign", json!({"dossier_ref":held.0})),
            )
            .await
            .err()
            .ok_or("unexpected success")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (422, "aifina.validation.invalid_payload")
        );
    }
    let (http, app) = open_http_host(
        pg,
        DB,
        &owner,
        placement,
        |bus, _| Ok(bus),
        &[("publisher", "org_admin")],
        |_| {},
    )
    .await?;
    let path = "/api/v1/metadata/commands/legal.sources.import";
    let (status, _, body) = http_post_as(
        &app,
        "publisher",
        path,
        "legal-evidence-http-conflict",
        &packs[1],
    )
    .await?;
    assert_eq!(status.as_u16(), 409, "{}", String::from_utf8_lossy(&body));
    let problem: Value = serde_json::from_slice(&body)?;
    assert_eq!(problem["code"], "aifina.idempotency.payload_mismatch");
    assert_eq!(problem["status"], 409);
    let (id, replayed) = command(
        &bus,
        &installer(&owner),
        Call::new(IMPORT, "verified", packs[0].clone()),
    )
    .await?;
    assert_eq!(id, "pkg_01J00000000000000000000001");
    assert!(!replayed);
    let events:Vec<String>=sqlx::query_scalar("SELECT payload_jcs FROM sys_outbox WHERE topic IN ('legal.sources.import','party.diligence.refresh')").fetch_all(&admin).await?;
    assert_eq!(events.len(), 4);
    for raw in events {
        let v: Value = serde_json::from_str(&raw)?;
        assert_eq!(v.as_object().ok_or("missing event")?.len(), 1);
        assert_eq!(
            v["requestDigest"].as_str().ok_or("missing digest")?.len(),
            64
        );
    }
    assert_eq!(history(&admin).await?, before);
    drop(app);
    http.close().await;
    pool.close().await;
    admin.close().await;
    Ok(())
}

impl pg_session::SessionBus {
    fn with_registry(mut self, registry: Arc<RegistryHost>) -> Self {
        self.inner = self.inner.with_registry(Some(registry));
        self
    }
}
