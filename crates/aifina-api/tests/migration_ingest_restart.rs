//! Migration intake through authenticated HTTP and PostgreSQL custody.
#![forbid(unsafe_code)]
#[path = "support/seat.rs"]
mod seat;
#[path = "support/seat_client.rs"]
mod seat_client;
use aifina_core::{CommandReceiptId, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{CustodyBlobRef, FileCustodyPort};
use aifina_store_pg::{
    PgPool, ResumableCasStore, metadata_database as database, with_pg_custody_context,
};
use aifina_store_sqlite::three_slot_keystore::FileExternalRetentionKeyring;
use aifina_testkit::TestPg19;
use axum::{Router, body::Bytes};
use serde_json::{Value, json};
use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

#[path = "support/authenticated_http.rs"]
mod http;
#[expect(
    dead_code,
    reason = "This scenario sends commands through the HTTP pipeline"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/migration_projection.rs"]
mod projection;
#[path = "migration_ingest_restart/scope.rs"]
mod scope;
use projection::*;

const DB: &str = "migration_ingest";
const PATH: &str = "/api/v1/migration/ingest";
static SERVER: OnceLock<Result<TestPg19, String>> = OnceLock::new();

struct Host {
    pool: PgPool,
    app: Router,
    cas: Arc<ResumableCasStore>,
    custody: Arc<dyn FileCustodyPort>,
}

impl Host {
    async fn open(
        pg: &TestPg19,
        c: &TenantCtx,
        keys: &Arc<FileExternalRetentionKeyring>,
    ) -> Check<Self> {
        let mut handles = None;
        let (pool, app) = http::open_http_host(
            pg,
            DB,
            c,
            journal_host::placement,
            |bus, _| Ok(bus.with_migration_keyring(keys.clone())),
            &[
                ("operator", "chief_accountant"),
                ("viewer", "external_auditor"),
            ],
            |s| handles = Some((s.cas_store.clone(), s.custody.clone())),
        )
        .await?;
        let (cas, custody) = handles.ok_or("missing custody")?;
        Ok(Self {
            pool,
            app,
            cas,
            custody,
        })
    }

    fn upload(&self, c: &TenantCtx, case: &Case) -> Check<Value> {
        case.body(false, |bytes| {
            let id = blake3::hash(bytes).to_hex().to_string();
            let org = c.org_id.as_str();
            let upload = CommandReceiptId::generate();
            self.cas
                .init_upload(org, upload.as_str(), &id, u64::try_from(bytes.len())?)?;
            let result = self.cas.patch_chunk(org, upload.as_str(), 0, bytes, &id)?;
            assert!(result.complete);
            assert_eq!(result.confirmed_offset, u64::try_from(bytes.len())?);
            Ok(id)
        })
    }

    async fn retained(&self, c: &TenantCtx, case: &Case) -> Check {
        for bytes in std::iter::once(&case.bytes).chain(&case.sheet) {
            let reference = CustodyBlobRef(digest(bytes));
            let got = with_pg_custody_context(
                c.clone(),
                false,
                self.custody
                    .get_blob_stream(&c.org_id, &reference, None, None),
            )
            .await?;
            assert_eq!(digest(&got), reference.0);
        }
        Ok(())
    }

    async fn post(&self, key: &str, body: &Value, replay: bool) -> Check<Bytes> {
        let (status, replayed, raw) =
            http::http_post_as(&self.app, "operator", PATH, key, body).await?;
        sanitized(std::str::from_utf8(&raw)?);
        assert_eq!(status, 201, "{key} {raw:?}");
        assert_eq!(replayed, replay);
        let wire: Value = serde_json::from_slice(&raw)?;
        assert_eq!(canonicalize_jcs_bytes(&wire)?, raw);
        assert_eq!(wire["meta"]["idempotencyReplayed"], false);
        Ok(raw)
    }

    async fn reject(
        &self,
        token: &str,
        key: &str,
        body: &Value,
        status: u16,
        code: &str,
        kind: &str,
    ) -> Check {
        let (st, replay, raw) = http::http_post_as(&self.app, token, PATH, key, body).await?;
        sanitized(std::str::from_utf8(&raw)?);
        assert_eq!(st.as_u16(), status, "{key} {raw:?}");
        assert!(!replay);
        let problem: Value = serde_json::from_slice(&raw)?;
        assert_eq!(problem["code"], code, "{problem}");
        assert_eq!(problem["status"], status);
        assert_eq!(problem["type"], format!("urn:axioma:problem:{kind}"));
        Ok(())
    }
}

async fn inspect(
    db: &PgPool,
    c: &TenantCtx,
    case: &Case,
    key: &str,
    raw: &Bytes,
    inserted: usize,
) -> Check {
    let org = c.org_id.as_str();
    let wire: Value = serde_json::from_slice(raw)?;
    let id = wire["data"]["aggregateId"].as_str().ok_or("no batch")?;
    let (cmd, result): (String, String) = sqlx::query_as(
        "SELECT id,result_json FROM cmd_receipt
        WHERE org_id=$1 AND idempotency_key=$2 AND status='COMPLETED' AND status_code=201",
    )
    .bind(org)
    .bind(key)
    .fetch_one(db)
    .await?;
    CommandReceiptId::parse(&cmd)?;
    assert_eq!(wire["meta"]["cmdReceiptId"], cmd);
    assert_eq!(result.as_bytes(), raw.as_ref());
    let batch = sqlx::query_as(BATCH)
        .bind(org)
        .bind(id)
        .fetch_one(db)
        .await?;
    let rows = sqlx::query_as(ROWS)
        .bind(org)
        .bind(id)
        .fetch_all(db)
        .await?;
    case.check(org, &wire["data"], batch, rows, inserted)
}

async fn counts(db: &PgPool, c: &TenantCtx, want: [i64; 6]) -> Check {
    let counts: Vec<i64> = sqlx::query_scalar(
        "SELECT ARRAY[
        (SELECT count(*) FROM imp_batch WHERE org_id=$1),
        (SELECT count(*) FROM imp_row WHERE org_id=$1),
        (SELECT count(*) FROM pii_vault_subject WHERE org_id=$1),
        (SELECT count(*) FROM pii_vault_key WHERE org_id=$1),
        (SELECT count(*) FROM pii_vault_cipher WHERE org_id=$1),
        (SELECT count(*) FROM pii_vault_blind_index WHERE org_id=$1)]",
    )
    .bind(c.org_id.as_str())
    .fetch_one(db)
    .await?;
    assert_eq!(counts, want);
    let public: Vec<String> = sqlx::query_scalar(
        "SELECT to_jsonb(b)::text FROM imp_batch b WHERE org_id=$1
        UNION ALL SELECT raw FROM imp_row WHERE org_id=$1
        UNION ALL SELECT to_jsonb(r)::text FROM cmd_receipt r WHERE org_id=$1
        UNION ALL SELECT payload_jcs FROM sys_outbox WHERE org_id=$1",
    )
    .bind(c.org_id.as_str())
    .fetch_all(db)
    .await?;
    for text in public {
        sanitized(&text);
    }
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sys_outbox WHERE org_id=$1 AND topic='migration.ingest'",
    )
    .bind(c.org_id.as_str())
    .fetch_one(db)
    .await?;
    assert_eq!(n, want[0]);
    Ok(())
}

async fn failure(admin: &PgPool, h: &Host, c: &TenantCtx, body: &Value) -> Check<Case> {
    h.reject(
        "viewer",
        "migration-missing-fields",
        &json!({}),
        403,
        "aifina.auth.permission_denied",
        "auth:permission-denied",
    )
    .await?;
    h.reject(
        "operator",
        "migration-missing-fields",
        &json!({}),
        422,
        "aifina.validation.invalid_payload",
        "validation:invalid-payload",
    )
    .await?;
    let bad = corrupt()?;
    h.reject(
        "operator",
        BAD,
        &h.upload(c, &bad)?,
        400,
        "aifina.validation.invalid_payload",
        "validation:invalid-payload",
    )
    .await?;
    h.retained(c, &bad).await?;
    sqlx::raw_sql("CREATE FUNCTION stop_cipher() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN RAISE EXCEPTION 'interrupted vault write'; END $$;
        CREATE TRIGGER stop_cipher BEFORE INSERT ON pii_vault_cipher FOR EACH ROW EXECUTE FUNCTION stop_cipher()")
        .execute(admin).await?;
    h.reject(
        "operator",
        FIRST,
        body,
        500,
        "aifina.tax.storage_error",
        "unknown:aifina:tax:storage_error",
    )
    .await?;
    sqlx::raw_sql("DROP TRIGGER stop_cipher ON pii_vault_cipher; DROP FUNCTION stop_cipher()")
        .execute(admin)
        .await?;
    counts(admin, c, [0; 6]).await?;
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM cmd_receipt WHERE org_id=$1 AND idempotency_key IN ($2,$3)
        AND status='IN_PROGRESS' AND lease_until_epoch_secs=0 AND result_json IS NULL",
    )
    .bind(c.org_id.as_str())
    .bind(FIRST)
    .bind(BAD)
    .fetch_one(admin)
    .await?;
    assert_eq!(n, 2);
    Ok(bad)
}

async fn race(a: &Host, b: &Host, body: &Value) -> Check<[Bytes; 2]> {
    let pid = async |h: &Host| {
        sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()")
            .fetch_one(&h.pool)
            .await
    };
    assert_ne!(pid(a).await?, pid(b).await?);
    let barrier = tokio::sync::Barrier::new(2);
    let send = async |host: &Host, key: &str| {
        barrier.wait().await;
        host.post(key, body, false).await
    };
    let (one, two) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::try_join!(send(a, FIRST), send(b, RIVAL))
    })
    .await??;
    Ok([one, two])
}

#[tokio::test]
async fn authenticated_intake_survives_rollback_contention_and_reopen() -> Check {
    let logs = record_logs()?;
    let pg = SERVER
        .get_or_init(|| TestPg19::start("migration", DB, "metadata_admin"))
        .as_ref()
        .map_err(String::as_str)?;
    let c = journal_host::ctx();
    let sibling = TenantCtx {
        tenant_id: c.tenant_id.clone(),
        ..journal_host::ctx()
    };
    let foreign = journal_host::ctx();
    let db = journal_host::initialize(pg, &[&c, &sibling, &foreign]).await?;
    let root = tempfile::tempdir()?;
    let keys = || -> Check<_> {
        Ok(Arc::new(FileExternalRetentionKeyring::open_outside_db_dir(
            root.path().join("retention.json"),
            &root.path().join("data"),
        )?))
    };
    let h = Host::open(pg, &c, &keys()?).await?;
    let first = original()?;
    let body = h.upload(&c, &first)?;
    let bad = failure(&db, &h, &c, &body).await?;
    h.retained(&c, &first).await?;
    h.pool.close().await;
    drop(h);
    let ring = keys()?;
    let h = Host::open(pg, &c, &ring).await?;
    let peer = Host::open(pg, &c, &ring).await?;
    let wires = race(&h, &peer, &body).await?;
    peer.pool.close().await;
    drop(peer);
    let mut winners = Vec::new();
    let mut batch_ids = std::collections::BTreeSet::new();
    for (key, wire) in [FIRST, RIVAL].into_iter().zip(&wires) {
        let v: Value = serde_json::from_slice(wire)?;
        let batch = v["data"]["aggregateId"].as_str().ok_or("no batch")?;
        assert!(batch_ids.insert(batch.to_owned()));
        let n = usize::try_from(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM imp_row WHERE org_id=$1 AND batch_id=$2",
            )
            .bind(c.org_id.as_str())
            .bind(batch)
            .fetch_one(&db)
            .await?,
        )?;
        winners.push(n);
        inspect(&db, &c, &first, key, wire, n).await?;
    }
    winners.sort();
    assert_eq!(winners, [0, 503]);
    h.reject(
        "operator",
        FIRST,
        &json!({}),
        422,
        "aifina.idempotency.fingerprint_mismatch",
        "idempotency:fingerprint-mismatch",
    )
    .await?;
    assert_eq!(h.post(FIRST, &body, true).await?, wires[0]);
    counts(&db, &c, [2, 503, 1, 2, 2, 1]).await?;
    let org = c.org_id.as_str();
    let subject = vault(
        ring.as_ref(),
        org,
        sqlx::query_as(SLOTS).bind(org).fetch_all(&db).await?,
    )?;
    let mut saved = Vec::new();
    for case in matrix()? {
        let request = h.upload(&c, &case)?;
        let raw = h.post(case.key, &request, false).await?;
        h.retained(&c, &case).await?;
        inspect(&db, &c, &case, case.key, &raw, case.inserted).await?;
        saved.push((case, request, raw));
    }
    counts(&db, &c, [11, 2006, 1, 2, 2, 1]).await?;
    h.pool.close().await;
    drop((h, ring));
    let ring = keys()?;
    let h = Host::open(pg, &c, &ring).await?;
    h.retained(&c, &bad).await?;
    h.retained(&c, &first).await?;
    assert_eq!(
        vault(
            ring.as_ref(),
            org,
            sqlx::query_as(SLOTS).bind(org).fetch_all(&db).await?
        )?,
        subject
    );
    for (key, wire) in [FIRST, RIVAL].into_iter().zip(wires) {
        assert_eq!(h.post(key, &body, true).await?, wire);
    }
    for (case, request, wire) in saved {
        assert_eq!(h.post(case.key, &request, true).await?, wire);
        h.retained(&c, &case).await?;
        inspect(&db, &c, &case, case.key, &wire, case.inserted).await?;
    }
    counts(&db, &c, [11, 2006, 1, 2, 2, 1]).await?;
    scope::isolation(&h.pool, &c, [&sibling, &foreign]).await?;
    h.pool.close().await;
    for other in [&sibling, &foreign] {
        let peer = Host::open(pg, other, &ring).await?;
        peer.reject(
            "operator",
            FIRST,
            &body,
            404,
            "axioma.resource.not_found",
            "resource:not-found",
        )
        .await?;
        let error = with_pg_custody_context(
            other.clone(),
            false,
            peer.custody.get_blob_stream(
                &other.org_id,
                &CustodyBlobRef(digest(&first.bytes)),
                None,
                None,
            ),
        )
        .await
        .err()
        .ok_or("foreign custody read")?;
        assert_eq!(
            (error.status, error.code.as_str()),
            (404, "aifina.resource.not_found")
        );
        counts(&db, other, [0; 6]).await?;
        let input = peer.upload(other, &first)?;
        let receipt = peer.post(FIRST, &input, false).await?;
        inspect(&db, other, &first, FIRST, &receipt, 503).await?;
        counts(&db, other, [1, 503, 1, 2, 2, 1]).await?;
        peer.pool.close().await;
    }
    scope::upgrade(pg, &db).await?;
    db.close().await;
    check_logs(&logs)
}
