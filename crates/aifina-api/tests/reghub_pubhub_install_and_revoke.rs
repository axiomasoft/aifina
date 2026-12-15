//! Signed Tourism delivery, crash recovery and revocation on both production backends.
use aifina_api::routes::reghub::CapabilityTokenStore as Store;
use aifina_core::{TenantCtx, canonicalize_jcs_string as jcs};
use aifina_reghub::{FLAG_HARD_REVOKED, KillReason};
use aifina_store_pg::{PgPool, metadata_database};
use aifina_testkit::{TestPg19, human_ctx};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use ed25519_dalek::{Signer, SigningKey};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    sync::{OnceLock, atomic::Ordering},
    time::Instant,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
#[path = "support/reghub.rs"]
mod local;
#[path = "support/placement.rs"]
mod placement;
type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;
const MODULE: &str = "demo.tourism";
const SCOPE: &str = "docs:voucher:read";
const RELEASE: &str = "ext_01J00000000000000000000002";
const TARGET: &str = "cst_01J00000000000000000000003";
const EDIT: &str =
    "UPDATE cst_record SET updated_at=20 WHERE org_id=$1 AND entity_key='demo.tourism.voucher'";
const LINK:&str="INSERT INTO cst_module_link(org_id,id,is_sandbox,source_entity,source_id,link_name,target_entity,target_id,ext_json,created_at)
VALUES($1,'cst_01J00000000000000000000004',false,'invoice','doc_01J00000000000000000000005','voucher','demo.tourism.voucher','cst_01J00000000000000000000003','{}',10)";
const RECORD: &str =
    "INSERT INTO cst_record(org_id,id,is_sandbox,entity_key,data_json,created_at,updated_at)
VALUES($1,'cst_01J00000000000000000000003',false,'demo.tourism.voucher','{}',10,10)";

fn hub() -> SigningKey {
    SigningKey::from_bytes(&[71; 32])
}
fn signed(payload: Value, key: &SigningKey) -> Res<String> {
    let sig = key.sign(jcs(&payload)?.as_bytes());
    Ok(jcs(
        &json!({"payload":payload,"signatureEd25519":B64.encode(sig.to_bytes()),"publicKey":B64.encode(key.verifying_key().as_bytes())}),
    )?)
}
struct Delivery {
    package: String,
    grant: String,
    revoke: String,
    digest: String,
}
fn delivery(c: &TenantCtx, bad_attestation: bool) -> Res<Delivery> {
    let author = SigningKey::from_bytes(&[19; 32]);
    let mut files = json!({});
    macro_rules! file {
        ($name:literal) => {
            files[$name] = B64
                .encode(include_bytes!(concat!(
                    "../../../examples/extensions/tourism/",
                    $name
                )))
                .into()
        };
    }
    file!("addon.json");
    file!("hooks/hook.wasm");
    file!("fixture.json");
    file!("templates/voucher.typ");
    file!("hooks/Cargo.toml");
    file!("hooks/Cargo.lock");
    file!("hooks/src/lib.rs");
    file!("hooks/aifina-docs.wit");
    files["release-compatibility.json"]=B64.encode(jcs(&json!({"moduleKey":MODULE,"version":"1.0.0","irVersion":"2.0","uiSchemaVersion":"UiSchemaV2","wasiWorld":"aifina:docs/doc-posting-hook@1.0.0","target":"wasm32-wasip2","tables":[]}))?).into();
    let package = signed(json!({"format":"afpkg.v1","files":files}), &author)?;
    let digest = hex::encode(Sha256::digest(package.as_bytes()));
    let mut ast: Value =
        serde_json::from_slice(&B64.decode(files["addon.json"].as_str().ok_or("IR")?)?)?;
    let att = &mut ast["publishGates"]["attestation"];
    att.as_object_mut()
        .ok_or("gate")?
        .remove("signatureEd25519");
    let signer = if bad_attestation { &author } else { &hub() };
    let sig = signer.sign(jcs(att)?.as_bytes());
    let mut p = json!({"action":"revoke","moduleId":MODULE,"releaseId":RELEASE,"orgId":c.org_id,"afpkgSha256":digest});
    let revoke = signed(p.clone(), &hub())?;
    p["action"] = "install".into();
    p["packageId"] = "ext_01J00000000000000000000001".into();
    p["vendorId"] = "pty_01J00000000000000000000001".into();
    p["publisherKey"] = B64.encode(author.verifying_key().as_bytes()).into();
    p["scopes"] = json!([SCOPE]);
    p["attestationSignature"] = B64.encode(sig.to_bytes()).into();
    Ok(Delivery {
        package,
        grant: signed(p, &hub())?,
        revoke,
        digest,
    })
}
async fn deliver(s: &Store, c: &TenantCtx, d: &Delivery, prior: Option<&str>) -> Res<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/install_receipt", listener.local_addr()?);
    let server = async {
        let (socket, _) = listener.accept().await?;
        let mut reader = tokio::io::BufReader::new(socket);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            if reader.read_line(&mut headers).await? == 0 || headers.len() > 8192 {
                return Err("invalid headers".into());
            }
        }
        assert!(headers.starts_with("POST /install_receipt HTTP/1.1"));
        let event = headers
            .lines()
            .find_map(|h| h.strip_prefix("idempotency-key: "))
            .ok_or("missing idempotency key")?;
        let expected = jcs(
            &json!({"eventId":event,"moduleId":MODULE,"releaseId":RELEASE,"afpkgSha256":d.digest}),
        )?;
        let mut body = vec![0; expected.len()];
        reader.read_exact(&mut body).await?;
        assert_eq!(body, expected.as_bytes());
        if prior.is_some() {
            reader
                .get_mut()
                .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
                .await?;
        }
        Res::Ok(event.to_owned())
    };
    let client = reqwest::Client::builder().no_proxy().build()?;
    let sender = async {
        if let Some(id) = prior {
            assert!(s.send_receipt(c, &client, &url).await?);
            assert!(!s.send_receipt(c, &client, &url).await?);
            return Res::Ok(id.to_string());
        }
        let (receipt, sent) = s
            .install_and_notify(c, &d.grant, &d.package, 3, &client, &url)
            .await?;
        assert!(!receipt.idempotency_replayed);
        let e = sent.err().ok_or("expected failure: lost response")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (503, "aifina.reghub.unavailable")
        );
        Res::Ok(receipt.cmd_receipt_id.to_string())
    };
    let (sent, received) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::try_join!(sender, server)
    })
    .await??;
    assert_eq!(sent, received);
    Ok(sent)
}
async fn install(s: &Store, c: &TenantCtx, d: &Delivery) -> Res<(String, String)> {
    let bad = delivery(c, true)?;
    let e = s
        .install(c, &bad.grant, &bad.package, 1)
        .await
        .err()
        .ok_or("expected failure: attestation")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (400, "axioma.validation.invalid_payload"),
        "{e:?}"
    );
    let e = s
        .install(c, &d.grant, "{}", 2)
        .await
        .err()
        .ok_or("expected failure: hash")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (403, "aifina.auth.permission_denied")
    );
    let event = deliver(s, c, d, None).await?;
    let live = s.live_modules(c).await?;
    let token = s
        .mint(c, MODULE, &[SCOPE.into()], 60, 100, &live.coordinator)
        .await
        .map_err(|_| "mint")?;
    assert_eq!(token.expires_at_epoch_ms, 160000);
    Ok((event, token.capability_token))
}
async fn resume(s: &Store, c: &TenantCtx, d: &Delivery, (id, token): (String, String)) -> Res {
    assert_eq!(s.stored_digest_count(c).await?, 1);
    let live = s.live_modules(c).await?;
    let coord = &live.coordinator;
    s.verify(c, &token, MODULE, SCOPE, 101, coord).await?;
    let e = s
        .verify(c, &token, MODULE, SCOPE, 160, coord)
        .await
        .err()
        .ok_or("expected failure: expired")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (401, "aifina.capability.revoked")
    );
    let replay = s.install(c, &d.grant, &d.package, 4).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(replay.cmd_receipt_id.as_str(), id);
    deliver(s, c, d, Some(&id)).await?;
    let ui = || {
        live.ui
            .resolve_slot("doc.sales_invoice.tabs", &Default::default())
    };
    assert_eq!(ui().len(), 1);
    let (_guard, flag, generation) = coord.acquire_in_flight(MODULE).map_err(|_| "inactive")?;
    assert_eq!(generation, 1);
    let start = Instant::now();
    assert_eq!(s.revoke(c, &d.revoke, 5).await?, 2);
    assert_eq!(flag.load(Ordering::Acquire), FLAG_HARD_REVOKED);
    assert!(ui().is_empty());
    assert!(start.elapsed().as_millis() < 50);
    assert!(matches!(
        coord.acquire_in_flight(MODULE),
        Err(KillReason::SecurityRevoked)
    ));
    assert_eq!(s.revoke(c, &d.revoke, 6).await?, 2);
    let e = s
        .verify(c, &token, MODULE, SCOPE, 102, coord)
        .await
        .err()
        .ok_or("expected failure: revoked")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (401, "aifina.capability.revoked")
    );
    assert_eq!(s.stored_digest_count(c).await?, 0);
    let r = s.module_response(c, MODULE).await;
    assert_eq!(r.status(), 200);
    let data: Value = serde_json::from_slice(&r.into_body().collect().await?.to_bytes())?;
    assert_eq!(
        data,
        json!({"generation":2,"title":"Туризм","mode":"READ_ONLY","links":[{"id":TARGET,"entity":"demo.tourism.voucher"}]})
    );
    Ok(())
}
#[tokio::test]
async fn sqlite_restart() -> Res {
    let c = human_ctx("org_admin");
    let d = delivery(&c, false)?;
    let (dir, host) = local::fixture(&c).await?;
    let s = Store::sqlite(host.clone()).with_pubhub(hub().verifying_key());
    let tx = host.begin_immediate_write().await?;
    let before: i64 = tx
        .conn()?
        .query_row("PRAGMA schema_version", [], |row| row.get(0))?;
    tx.commit()?;
    let saved = install(&s, &c, &d).await?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    assert_eq!(
        db.query_row("PRAGMA schema_version", [], |row| row.get::<_, i64>(0))?,
        before
    );
    db.execute(RECORD, [c.org_id.as_str()])?;
    db.execute(LINK, [c.org_id.as_str()])?;
    let hash: String = db.query_row(
        "SELECT token_sha256 FROM reghub_capability_tokens WHERE token_sha256 IS NOT NULL",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(hash, hex::encode(Sha256::digest(saved.1.as_bytes())));
    tx.commit()?;
    drop((s, host));
    let host = local::open(&dir.path().join("books.db"))?;
    let tx = host.begin_immediate_write().await?;
    aifina_store_sqlite::adapters::metadata::apply_metadata_migration(tx.conn()?)?;
    let fk: String = tx.conn()?.query_row(
        "PRAGMA foreign_key_list(reghub_capability_tokens)",
        [],
        |r| r.get(2),
    )?;
    assert_eq!(fk, "core_organization");
    tx.commit()?;
    resume(
        &Store::sqlite(host.clone()).with_pubhub(hub().verifying_key()),
        &c,
        &d,
        saved,
    )
    .await?;
    let tx = host.begin_immediate_write().await?;
    let err = tx
        .conn()?
        .execute(EDIT, [c.org_id.as_str()])
        .err()
        .ok_or("expected failure: read only")?;
    assert_eq!(err.to_string(), "ERR_PLG_MODULE_EPOCH_STALE");
    Ok(())
}
#[tokio::test]
async fn restored_revocation_keeps_the_epoch_fence() -> Res {
    let c = human_ctx("org_admin");
    let d = delivery(&c, false)?;
    let (_dir, host) = local::fixture(&c).await?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute("INSERT INTO reghub_delivery(org_id,id,package_id,vendor_id,release_id,module_id,display_name,version,afpkg_sha256,afpkg,installed_at_ms,revoked_at_ms)
        VALUES(?1,'cmd_01J00000000000000000000001','ext_01J00000000000000000000001','pty_01J00000000000000000000001',?2,'demo.tourism','Туризм','1.0.0',?3,?4,3,5)",
        [c.org_id.as_str(), RELEASE, &d.digest, &d.package])?;
    let epoch: (i64, String) = db.query_row(
        "SELECT generation,state FROM plg_module_epoch WHERE module_id='demo.tourism'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(epoch, (2, "SECURITY_REVOKED".into()));
    Ok(())
}
#[tokio::test]
async fn postgres_restart() -> Res {
    static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let db = "reghub";
    let pg = PG
        .get_or_init(|| TestPg19::start("reghub", db, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let admin = PgPool::connect(&pg.dsn(db, "postgres", "metadata_admin")).await?;
    sqlx::raw_sql(include_str!(
        "../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"
    ))
    .execute(&admin)
    .await?;
    sqlx::raw_sql("ALTER ROLE aifina_runtime PASSWORD 'metadata_runtime'")
        .execute(&admin)
        .await?;
    metadata_database::apply_dp_ddl(&admin).await?;
    let c = human_ctx("org_admin");
    let other = human_ctx("org_admin");
    for ctx in [&c, &other] {
        metadata_database::seed_pg_org_and_accounts(
            &admin,
            ctx.tenant_id.as_str(),
            ctx.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
    }
    let d = delivery(&c, false)?;
    let dsn = pg.dsn(db, "aifina_runtime", "metadata_runtime");
    let store = |pool: &PgPool| {
        Store::postgres(placement::placement_in(pool, &[&c, &other], db))
            .with_pubhub(hub().verifying_key())
    };
    let pool = PgPool::connect(&dsn).await?;
    let saved = install(&store(&pool), &c, &d).await?;
    let pro = aifina_store_pg::TenantPrologueCtx::from_verified_tenant_ctx(&c, 1, false)?;
    let mut tx = aifina_store_pg::begin_write_tx(&pool, &pro).await?;
    for sql in [RECORD, LINK] {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(c.org_id.as_str())
            .execute(tx.conn())
            .await?;
    }
    tx.commit().await?;
    pool.close().await;
    let pool = PgPool::connect(&dsn).await?;
    let pro = aifina_store_pg::TenantPrologueCtx::from_verified_tenant_ctx(&other, 1, false)?;
    let mut tx = aifina_store_pg::begin_read_tx(&pool, &pro).await?;
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM reghub_capability_tokens")
        .fetch_one(tx.conn())
        .await?;
    assert_eq!(n, 0);
    tx.commit().await?;
    resume(&store(&pool), &c, &d, saved).await?;
    let pro = aifina_store_pg::TenantPrologueCtx::from_verified_tenant_ctx(&c, 1, false)?;
    let mut tx = aifina_store_pg::begin_write_tx(&pool, &pro).await?;
    let title: String =
        sqlx::query_scalar("SELECT entity_type FROM axioma_ref_tombstone WHERE ref_id=$1")
            .bind(TARGET)
            .fetch_one(tx.conn())
            .await?;
    assert_eq!(title, "demo.tourism.voucher");
    let err = sqlx::query(EDIT)
        .bind(c.org_id.as_str())
        .execute(tx.conn())
        .await
        .err()
        .ok_or("expected failure: read only")?;
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("55000")
    );
    Ok(())
}
