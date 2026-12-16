//! Exercise the published PG19 buyer endpoint with an actual restarted SQLite sender.
use super::{Check, root};
use aifina_api::{routes::reghub::CapabilityTokenStore, sign_ed25519_jws};
use aifina_core::{canonicalize_jcs_bytes as bytes, canonicalize_jcs_string as jcs};
use aifina_testkit::{TestPg19, human_ctx};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signature, Signer, SigningKey};
use reqwest::{Client, RequestBuilder, header};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::{path::Path, process::Command, sync::OnceLock, time::Duration};

#[path = "reghub.rs"]
mod local;

const SHA: &str = "d839c01096a7d787ef2e5eacc566a724b430c22513eb17806a17927a5ed7036f";
const HOST: &str = "ca5d68510835fdeae2e62b4214ae98dc8e4e46a0057900d8721b1388e02ff442";
const MODULE: &str = "demo.tourism";

struct Server(std::process::Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn client(role: &str, user: u8) -> Check<Client> {
    let now = jiff::Timestamp::now().as_second();
    let claims = json!({"sub":format!("usr_01J0000000000000000000000{user}"),"context":role,
        "iss":"test-portal","aud":"pubhub","channel":"aifina","iat":now,"exp":now+120,
        "instance_id":"inst_01J00000000000000000000001"});
    let token = sign_ed25519_jws("portal", None, &claims, &SigningKey::from_bytes(&[2; 32]))?;
    let mut headers = header::HeaderMap::new();
    headers.insert(header::AUTHORIZATION, format!("Bearer {token}").parse()?);
    Ok(Client::builder()
        .no_proxy()
        .default_headers(headers)
        .timeout(Duration::from_secs(40))
        .build()?)
}

async fn ok(request: RequestBuilder) -> Check<Value> {
    let response = request.send().await?;
    let status = response.status();
    let value: Value = serde_json::from_slice(&response.bytes().await?)?;
    assert_eq!(status, 200, "{value}");
    Ok(value)
}

async fn start(bin: &Path, work: &Path) -> Check<(Server, String, PgPool)> {
    static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let pg = PG
        .get_or_init(|| TestPg19::start("delivery", "catalog", "testpw"))
        .as_ref()
        .map_err(String::to_owned)?;
    let admin = PgPool::connect(&pg.dsn("catalog", "postgres", "testpw")).await?;
    sqlx::query("CREATE ROLE axioma_app LOGIN PASSWORD 'runtime'")
        .execute(&admin)
        .await?;
    let ddl = std::fs::read_to_string(work.join("pubhub/migrations/pg19/0001_publication.sql"))?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(ddl))
        .execute(&admin)
        .await?;
    sqlx::raw_sql("INSERT INTO ph_vendors VALUES ('vnd_01J00000000000000000000001',decode('6kpsY+KcUgq+9VB7Ey7F+ZVHdq6+vnuSQh7qaRRG0iw=','base64'));
        INSERT INTO ph_vendor_members VALUES ('vnd_01J00000000000000000000001','usr_01J00000000000000000000001');
        INSERT INTO ph_listings VALUES ('lst_01J00000000000000000000001','aifina','aifina','vnd_01J00000000000000000000001','demo.tourism')")
        .execute(&admin).await?;
    let addr = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
    let mut server = Server(
        Command::new(bin.join("pubhub"))
            .env(
                "PUBHUB_DATABASE_URL",
                pg.dsn("catalog", "axioma_app", "runtime"),
            )
            .env("PUBHUB_LISTEN", addr.to_string())
            .env("PUBHUB_ISSUER", "test-portal")
            .env(
                "PUBHUB_PORTAL_PUBLIC_KEY",
                hex::encode(SigningKey::from_bytes(&[2; 32]).verifying_key().as_bytes()),
            )
            .env("PUBHUB_TARGETS_SEED", hex::encode([3; 32]))
            .env("AIFINA_BIN", bin.join("aifina"))
            .env(
                "AIFINA_COMPATIBILITY",
                root().join("deploy/desktop/release-compatibility.json"),
            )
            .spawn()?,
    );
    tokio::time::timeout(Duration::from_secs(10), async {
        while tokio::net::TcpStream::connect(addr).await.is_err() {
            if server.0.try_wait()?.is_some() {
                return Err("catalog exited".into());
            }
            tokio::task::yield_now().await;
        }
        Check::Ok(())
    })
    .await??;
    Ok((server, format!("http://{addr}/v1"), admin))
}

pub(super) async fn exercise(bin: &Path, work: &Path) -> Check {
    let (_server, base, db) = start(bin, work).await?;
    let package = std::fs::read(work.join(format!("tourism/dist/{SHA}.afpkg")))?;
    let uploaded = ok(client("vendor", 1)?
        .post(format!(
            "{base}/listings/lst_01J00000000000000000000001/releases"
        ))
        .header("X-Filename", "tourism.afpkg")
        .body(package))
    .await?;
    assert_eq!(uploaded["status"], "pending");
    let release = uploaded["release_id"].as_str().ok_or("release")?;
    let url = format!("{base}/releases/{release}");
    let approve = ok(client("moderator", 3)?
        .post(format!("{url}/moderate"))
        .body(r#"{"decision":"approve","reason":"reviewed"}"#))
    .await?;
    assert_eq!(approve["decision"], "approve");
    let buyer = client("buyer", 4)?;
    let delivery = ok(buyer
        .post(format!("{url}/grant"))
        .body(bytes(&json!({"compatibility_sha256":HOST}))?))
    .await?;
    let id = delivery["delivery_id"].as_str().ok_or("delivery")?;
    let download = format!("{base}/deliveries/{id}");
    let response = ok(buyer.get(&download)).await?;
    let metadata = &response["metadata"];
    let key = SigningKey::from_bytes(&[3; 32]);
    let signature = hex::decode(
        metadata["signatures"][0]["sig"]
            .as_str()
            .ok_or("signature")?,
    )?;
    key.verifying_key().verify_strict(
        &bytes(&metadata["signed"])?,
        &Signature::from_slice(&signature)?,
    )?;
    let target = &metadata["signed"]["targets"][format!("{SHA}.afpkg")];
    assert_eq!(target["custom"]["release_id"], release);
    assert_eq!(target["custom"]["compatibility_sha256"], HOST);
    assert_eq!(target["hashes"]["sha256"], SHA);
    let package = STANDARD.decode(response["package"].as_str().ok_or("package")?)?;
    assert_eq!(hex::encode(Sha256::digest(&package)), SHA);

    // RegHub's separate org-scoped installation notice is a fixture. The catalog
    // issues a signed release target and a buyer grant, without the org context.
    let ctx = human_ctx("org_admin");
    let host_release = format!(
        "ext_{}",
        release.strip_prefix("rel_").ok_or("release prefix")?
    );
    let doc: Value = serde_json::from_slice(&package)?;
    let encoded = doc["payload"]["files"]["addon.json"]
        .as_str()
        .ok_or("manifest")?;
    let addon: Value = serde_json::from_slice(&STANDARD.decode(encoded)?)?;
    let mut att = addon["publishGates"]["attestation"]
        .as_object()
        .ok_or("attestation")?
        .to_owned();
    att.remove("signatureEd25519");
    let sign =
        |data: &Value| -> Check<String> { Ok(STANDARD.encode(key.sign(&bytes(data)?).to_bytes())) };
    let notice = json!({"action":"install","moduleId":MODULE,"orgId":ctx.org_id,"afpkgSha256":SHA,
        "releaseId":host_release,"vendorId":"pty_01J00000000000000000000001",
        "packageId":"ext_01J00000000000000000000001","publisherKey":doc["publicKey"],
        "scopes":["docs:voucher:read"],"attestationSignature":sign(&Value::Object(att))?});
    let grant = jcs(&json!({"payload":notice,"signatureEd25519":sign(&notice)?}))?;
    let (dir, host) = local::fixture(&ctx).await?;
    let sender = CapabilityTokenStore::sqlite(host).with_pubhub(key.verifying_key());
    let committed = sender
        .install(&ctx, &grant, std::str::from_utf8(&package)?, 1)
        .await?;
    assert!(!committed.idempotency_replayed);
    drop(sender);
    let reopened = local::open(&dir.path().join("books.db"))?;
    let sender = CapabilityTokenStore::sqlite(reopened).with_pubhub(key.verifying_key());
    // A successful HTTP status alone must never drain the outbox. Simulate
    // incomplete, negative and misrouted replies after the sender restarts.
    for ack in [
        json!({}),
        json!({"delivery_id":id,"installed":false}),
        json!({"delivery_id":"dlv_01J00000000000000000000001","installed":true}),
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let path = format!("/v1/deliveries/{id}/install-receipt");
        let url = format!("http://{}{path}", listener.local_addr()?);
        let reply = bytes(&ack)?;
        let app = axum::Router::new().route(&path, axum::routing::post(async move || reply));
        let result = tokio::select! {
            done = axum::serve(listener, app).into_future() => return Err(format!("receiver stopped: {done:?}").into()),
            result = sender.send_receipt(&ctx, &buyer, &url) => result,
        };
        let problem = result.err().ok_or("invalid acknowledgment accepted")?;
        assert_eq!(
            (problem.status, problem.code.as_str()),
            (503, "aifina.reghub.unavailable")
        );
    }
    let endpoint = format!("{download}/install-receipt");
    let payload = json!({"eventId":committed.cmd_receipt_id,"moduleId":MODULE,"releaseId":host_release,"afpkgSha256":SHA});
    let digest = hex::encode(Sha256::digest(bytes(&payload)?));
    // The receiver commits, but the sender never observes the response.
    let first = ok(buyer
        .post(&endpoint)
        .body(bytes(&json!({"receipt_digest":digest}))?))
    .await?;
    assert_eq!(
        first,
        json!({"delivery_id":id,"installed":true,"idempotent_replay":false})
    );
    drop(sender);
    let reopened = local::open(&dir.path().join("books.db"))?;
    let sender = CapabilityTokenStore::sqlite(reopened).with_pubhub(key.verifying_key());
    assert!(sender.send_receipt(&ctx, &buyer, &endpoint).await?);
    assert!(!sender.send_receipt(&ctx, &buyer, &endpoint).await?);
    let replay = ok(buyer
        .post(&endpoint)
        .body(bytes(&json!({"receipt_digest":digest}))?))
    .await?;
    assert_eq!(
        replay,
        json!({"delivery_id":id,"installed":true,"idempotent_replay":true})
    );
    let conflict = buyer
        .post(&endpoint)
        .body(bytes(&json!({"receipt_digest":"f".repeat(64)}))?)
        .send()
        .await?;
    assert_eq!(conflict.status(), 409);
    assert_eq!(
        conflict.headers()[header::CONTENT_TYPE],
        "application/problem+json"
    );
    let problem: Value = serde_json::from_slice(&conflict.bytes().await?)?;
    assert_eq!(problem["code"], "RECEIPT_DIGEST_CONFLICT");
    assert_eq!(problem["status"], 409);
    let stored: Vec<String> = sqlx::query_scalar("SELECT receipt_digest FROM ph_install_receipts")
        .fetch_all(&db)
        .await?;
    assert_eq!(stored, [digest]);
    Ok(())
}
