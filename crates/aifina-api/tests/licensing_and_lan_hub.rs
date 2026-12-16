//! Run after cargo test -p aifina-server. Exercise the real sibling executable over TLS.
use aifina_core::{CommandReceiptId, canonicalize_jcs_string};
use aifina_testkit::{TestPg19, license};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::{Client, RequestBuilder};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    net::SocketAddr,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::OnceLock,
    time::Duration,
};
use tempfile::TempDir;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
const INST: &str = "inst_01J00000000000000000000001";
const ACTOR: &str = "usr_01J00000000000000000000002";
const OWNER: &str = "usr_01J00000000000000000000004";
const ADMIN: &str = "usr_01J00000000000000000000001";
const KID: &str = "axioma-lic-ed25519-2026-q4";
const PASS: &str = "local_test_admin";
const ACQUIRE: &str = "licensing/seats/acquire";
const PAIR: &str = "lan/pair";
const LOGIN: &str = "lan/login";
const SEATS: &str = "licensing/seats";
const DOC: &str = "doc_01J00000000000000000000001";
const HOST: &str = "office.test";
static PG: OnceLock<std::result::Result<TestPg19, String>> = OnceLock::new();

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Office {
    dir: TempDir,
    bin: PathBuf,
    addr: SocketAddr,
    public: String,
}

impl Office {
    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.bin);
        cmd.env("AIFINA_LAN_HOME", self.dir.path())
            .env("AIFINA_BIND_ADDR", self.addr.to_string())
            .env("RUST_LOG", "warn");
        cmd
    }
    fn read(&self, name: &str) -> Result<Value> {
        Ok(serde_json::from_slice(&fs::read(
            self.dir.path().join(name),
        )?)?)
    }
    fn create(pg: &TestPg19) -> Result<Self> {
        let mut me = Self {
            dir: tempfile::tempdir()?,
            bin: std::env::current_exe()?
                .parent()
                .and_then(|p| p.parent())
                .ok_or("target dir")?
                .join(format!("aifina-server{}", std::env::consts::EXE_SUFFIX)),
            addr: std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?,
            public: String::new(),
        };
        let out = me.command().arg("--lan-identity").output()?;
        assert!(out.status.success());
        me.public = String::from_utf8(out.stdout)?.trim().to_owned();
        let staff = |actor: &str, role: &str, key: &str| {
            json!({"actor":actor,"role":role,"directions":"*",
            "access_sha256":hex::encode(Sha256::digest(key.repeat(64)))})
        };
        let config = json!({"host":HOST,"instance":INST,"pg_port":pg.port(),
            "name":"Office","org":"org_01J00000000000000000000001","jurisdiction":"ZZ",
            "currency":"USD","numeric_code":"840","minor_exponent":2,"portal":"https://127.0.0.1:1",
            "staff":[staff(ADMIN,"instance_admin","a"),staff(OWNER,"owner","d"),staff(ACTOR,"chief_accountant","b"),
            staff("usr_01J00000000000000000000003","primary_accountant","c")]});
        fs::write(
            me.dir.path().join("hub.json"),
            canonicalize_jcs_string(&config)?,
        )?;
        license::write_test_axlic_keys(me.dir.path())?;
        fs::rename(
            me.dir.path().join("axlic-verifying-keys.json"),
            me.dir.path().join("issuer.json"),
        )?;
        Ok(me)
    }

    fn envelope(&self, instance: &str, seq: i64, cap: i64, edition: &str) -> Result<String> {
        let key = license::test_signing_key();
        let mut fixture: Value = serde_json::from_str(&license::signed_license_until(
            &key,
            seq,
            "2029-12-31T23:59:59Z",
        )?)?;
        let p = &mut fixture["envelope"]["payload"];
        p["edition"] = json!(edition);
        if edition == "base" {
            p["planeCTariffler"]["activeSlots"] = json!(["app:accounting"]);
        }
        p["planeAInstance"]["instanceId"] = json!(instance);
        p["planeAInstance"]["hubIdentityPubKey"] = json!(self.public);
        p["planeCTariffler"]["quotas"]["maxConcurrentSeats"] = json!(cap);
        p["planeCTariffler"]["tarifflerPolicyEpoch"] = json!(seq);
        let mut ring = aifina_licensing::versioned::TrustedKeyRing::empty();
        ring.insert(KID, key.verifying_key());
        let signed = aifina_licensing::versioned::axlic_issuer::sign_payload_value_as_axlic(
            KID, &key, p, &ring,
        )
        .map_err(|e| format!("{e:?}"))?;
        fs::write(self.dir.path().join("hub.axlic"), &signed.envelope_jcs)?;
        Ok(signed.envelope_jcs)
    }

    fn activate(&self) -> Result<Value> {
        let out = self.command().arg("--lan-activate").output()?;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(serde_json::from_slice(&out.stdout)?)
    }

    async fn start(&self) -> Result<(Server, Client)> {
        let mut child = Server(self.command().stdout(Stdio::null()).spawn()?);
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if let Some(exit) = child.0.try_wait()? {
                    return Err(format!("Hub exited {exit}").into());
                }
                if self.dir.path().join("pair.json").exists()
                    && tokio::net::TcpStream::connect(self.addr).await.is_ok()
                {
                    return Result::Ok(());
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        })
        .await??;
        assert!(self.command().arg("--healthcheck").status()?.success());
        let signed = self.read("binding.json")?;
        assert_eq!(signed["binding"]["hub_id"], INST);
        let der = STANDARD.decode(signed["certificate"].as_str().ok_or("leaf")?)?;
        let client = Client::builder()
            .no_proxy()
            .resolve(HOST, self.addr)
            .tls_built_in_root_certs(false)
            .add_root_certificate(reqwest::Certificate::from_der(&der)?)
            .min_tls_version(reqwest::tls::Version::TLS_1_3)
            .timeout(Duration::from_secs(10))
            .build()?;
        Ok((child, client))
    }

    fn url(&self, path: &str) -> String {
        format!("https://{HOST}:{}/api/v1/{path}", self.addr.port())
    }
    fn post(&self, c: &Client, path: &str, data: Value) -> Result<RequestBuilder> {
        Ok(c.post(self.url(path))
            .header("Content-Type", "application/json")
            .header("Idempotency-Key", CommandReceiptId::generate().as_str())
            .body(canonicalize_jcs_string(&data)?))
    }

    async fn pair(&self, c: &Client) -> Result<Value> {
        let mut wrong = self.read("pair.json")?;
        let original = wrong["pin"].take();
        wrong["pin"] = json!("bad");
        for (status, code) in [(403, "LAN_PAIR_DENIED"); 4]
            .into_iter()
            .chain([(429, "LAN_PIN_ROTATED")])
        {
            let req = self.post(c, PAIR, json!(&wrong))?;
            assert_eq!(response(req, status).await?["code"], code);
        }
        let display = self.read("pair.json")?;
        assert_ne!(display["pin"], original);
        let mut grant = response(self.post(c, PAIR, display)?, 200).await?;
        assert_eq!(grant["tls"]["binding"]["hub_id"], INST);
        Ok(grant["device"].take())
    }
    async fn login(&self, c: &Client, device: &Value, actor: &str, ch: &str) -> Result<String> {
        let body = json!({"actor":actor,"device":device,"access":ch.repeat(64)});
        let v = response(self.post(c, LOGIN, body)?, 200).await?;
        Ok(v["accessToken"].as_str().ok_or("missing session")?.into())
    }
    fn acquire(&self, c: &Client, jwt: &str, desk: &str) -> Result<RequestBuilder> {
        Ok(self.post(c,ACQUIRE,json!({"productCode":"aifina","clientKind":"flutter_desktop","executionContextId":desk}))?.bearer_auth(jwt))
    }
    async fn send_without_reading(
        &self,
        jwt: &str,
    ) -> Result<tokio_rustls::client::TlsStream<tokio::net::TcpStream>> {
        use tokio::io::AsyncWriteExt;
        use tokio_rustls::{
            TlsConnector,
            rustls::{ClientConfig, RootCertStore},
        };
        let signed = self.read("binding.json")?;
        let mut roots = RootCertStore::empty();
        roots.add(
            STANDARD
                .decode(signed["certificate"].as_str().ok_or("leaf")?)?
                .into(),
        )?;
        // Workspace builds enable both providers. Match the API's ring TLS client.
        #[expect(
            deprecated,
            reason = "The API selects ring in its tokio-rustls dependency"
        )]
        let provider = tokio_rustls::rustls::crypto::ring::default_provider();
        let tls = ClientConfig::builder_with_provider(provider.into())
            .with_protocol_versions(&[&tokio_rustls::rustls::version::TLS13])?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let mut stream = TlsConnector::from(std::sync::Arc::new(tls))
            .connect(
                HOST.try_into()?,
                tokio::net::TcpStream::connect(self.addr).await?,
            )
            .await?;
        let body = canonicalize_jcs_string(
            &json!({"productCode":"aifina","clientKind":"flutter_desktop","executionContextId":"desk"}),
        )?;
        let request = format!(
            "POST /api/v1/{ACQUIRE} HTTP/1.1\r\nHost: {HOST}\r\nAuthorization: Bearer {jwt}\r\nIdempotency-Key: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            CommandReceiptId::generate(),
            body.len()
        );
        stream.write_all(request.as_bytes()).await?;
        stream.flush().await?;
        Ok(stream)
    }

    async fn post_document(&self, c: &Client, jwt: &str, grant: &Value) -> Result {
        let line = json!({"id":"lin_01J00000000000000000000001","quantity":"100000000000","amount":{"minor":"1250","currency":"USD"},
            "tax":{"minor":"0","currency":"USD"},"lineNo":1,"resource":{"scopeKind":"STOCK_SKU",
            "warehouseId":"whs_01J00000000000000000000001","itemVariantId":"sku_01J00000000000000000000001"}});
        for (key, body) in [
            (
                "doc.draft.create",
                json!({"docId":DOC,"docType":"REGISTER_MOVEMENT","directionId":"dir_01J00000000000000000000001","economicDate":"2026-03-02","currency":"USD"}),
            ),
            (
                "doc.draft.patch_lines",
                json!({"docId":DOC,"expectedDraftRevision":0,"addedLines":[line],"updatedLines":[],"removedLineIds":[]}),
            ),
            (
                "doc.register.post",
                json!({"docId":DOC,"expectedDraftRevision":1}),
            ),
        ] {
            let req = self
                .post(c, &format!("metadata/commands/{key}"), body)?
                .bearer_auth(jwt)
                .header("X-Seat-Grant", canonicalize_jcs_string(grant)?);
            response(req, 201).await?;
        }
        Ok(())
    }
}

async fn response(req: RequestBuilder, expected: u16) -> Result<Value> {
    let r = req.send().await?;
    if expected >= 400 {
        assert_eq!(
            r.headers()["content-type"],
            "application/problem+json; charset=utf-8"
        );
    }
    let status = r.status();
    let raw = r.bytes().await?;
    assert_eq!(status, expected, "{}", String::from_utf8_lossy(&raw));
    Ok(serde_json::from_slice(&raw)?)
}

#[tokio::test]
async fn offline_office_restart_and_live_upgrade() -> Result {
    let pg = PG
        .get_or_init(|| TestPg19::start("office", "postgres", PASS))
        .as_ref()
        .map_err(Clone::clone)?;
    let h = Office::create(pg)?;
    h.envelope("inst_01J00000000000000000000002", 1, 2, "base")?;
    let bad = h.command().arg("--lan-activate").output()?;
    assert!(!bad.status.success());
    assert_eq!(
        String::from_utf8(bad.stderr)?.trim(),
        "Error: \"409 KEY_ALREADY_BOUND\""
    );
    let base = h.envelope(INST, 1, 2, "base")?;
    // Discard the original activation response. Restart the installer with the same signed activation.
    assert!(
        h.command()
            .env("AIFINA_LAN_PG_PASSWORD", PASS)
            .arg("--lan-provision")
            .stdout(Stdio::null())
            .status()?
            .success()
    );
    let replay = h.activate()?;
    assert_eq!(replay["replayed"], true);
    assert_eq!(replay["envelope"], base);
    let (first, c) = h.start().await?;
    let device = h.pair(&c).await?;
    let denied = h.post(
        &c,
        LOGIN,
        json!({"actor":ACTOR,"device":device,"access":"a".repeat(64)}),
    )?;
    assert_eq!(response(denied, 401).await?["code"], "LAN_LOGIN_DENIED");
    let jwt = h.login(&c, &device, ACTOR, "b").await?;
    // Send a complete request but never poll the TLS reader. Observe the commit from
    // a separate session, then kill the server before delivering any response.
    let unacknowledged = h.send_without_reading(&jwt).await?;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let seats = response(c.get(h.url(SEATS)).bearer_auth(&jwt), 200).await?;
            match seats.as_array().map(Vec::len) {
                Some(1) => return Result::Ok(()),
                Some(0) => tokio::task::yield_now().await,
                _ => return Err("unexpected seat count".into()),
            }
        }
    })
    .await??;
    drop(first);
    drop(unacknowledged);
    let (second, c) = h.start().await?;
    let grant = response(h.acquire(&c, &jwt, "desk")?, 200).await?;
    assert_eq!(grant["fencingSeq"], 2);
    let active = response(c.get(h.url(SEATS)).bearer_auth(&jwt), 200).await?;
    assert_eq!(active.as_array().map(Vec::len), Some(1));
    let beat = |g: &Value| -> Result<RequestBuilder> {
        Ok(h.post(&c, "licensing/seats/heartbeat", json!({}))?
            .bearer_auth(&jwt)
            .header("X-Seat-Grant", canonicalize_jcs_string(g)?))
    };
    // Change only fencingSeq, retaining even the current token and placement.
    let mut stale = json!(&grant);
    stale["fencingSeq"] = json!(1);
    assert_eq!(
        response(beat(&stale)?, 403).await?["code"],
        "SEAT_LEASE_INVALID"
    );
    let second_user = h
        .login(&c, &device, "usr_01J00000000000000000000003", "c")
        .await?;
    let other_grant = response(h.acquire(&c, &second_user, "desk")?, 200).await?;
    let owner = h.login(&c, &device, OWNER, "d").await?;
    let base_diag = response(c.get(h.url("org/entitlements")).bearer_auth(&jwt), 200).await?;
    assert_eq!(base_diag["activeSlots"], json!(["app:accounting"]));
    assert_eq!(base_diag["maxConcurrentSeats"], 2);
    assert_eq!(
        response(h.acquire(&c, &owner, "extra")?, 429).await?["code"],
        "SEAT_POOL_EXHAUSTED"
    );
    let open = |who: &str, g: &Value| -> Result<RequestBuilder> {
        Ok(h.post(
            &c,
            "metadata/commands/register.period.open",
            json!({"date":"2026-03-01"}),
        )?
        .bearer_auth(who)
        .header("X-Seat-Grant", canonicalize_jcs_string(g)?))
    };
    assert_eq!(
        response(open(&jwt, &grant)?, 403).await?["code"],
        "aifina.auth.permission_denied"
    );
    let release = h
        .post(&c, "licensing/seats/release", json!({}))?
        .bearer_auth(&second_user)
        .header("X-Seat-Grant", canonicalize_jcs_string(&other_grant)?);
    assert_eq!(response(release, 200).await?["released"], true);
    let owner_grant = response(h.acquire(&c, &owner, "extra")?, 200).await?;
    response(open(&owner, &owner_grant)?, 201).await?;
    h.envelope(INST, 2, 22, "prof")?;
    assert_eq!(h.activate()?["replayed"], false);
    assert_eq!(response(beat(&grant)?, 200).await?["fencingSeq"], 2);
    response(h.acquire(&c, &second_user, "desk")?, 200).await?;
    let diag = response(c.get(h.url("org/entitlements")).bearer_auth(&jwt), 200).await?;
    assert_eq!(diag["maxConcurrentSeats"], 22);
    assert_eq!(diag["tarifflerPolicyEpoch"], 2);
    assert!(
        diag["activeSlots"]
            .as_array()
            .is_some_and(|slots| slots.contains(&json!("conf:payroll_zup")))
    );
    h.post_document(&c, &jwt, &grant).await?;
    drop(second);
    // Cold PG19 backup, restore the copy as the active database and boot against it.
    let admin = sqlx::PgPool::connect(&pg.dsn("template1", "postgres", PASS)).await?;
    for stmt in [
        "CREATE DATABASE office_backup TEMPLATE postgres",
        "ALTER DATABASE postgres RENAME TO original",
        "ALTER DATABASE office_backup RENAME TO postgres",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(stmt))
            .execute(&admin)
            .await?;
    }
    let (_restored, c) = h.start().await?;
    let mut url = reqwest::Url::parse(&h.url("metadata/views/doc.header"))?;
    url.query_pairs_mut()
        .append_pair("filters", &canonicalize_jcs_string(&json!({"docId":DOC}))?);
    let header = response(c.get(url).bearer_auth(&jwt), 200).await?;
    assert_eq!(header["data"]["status"], "POSTED");
    assert_eq!(
        header["data"]["total"],
        json!({"minor":"1250","currency":"USD"})
    );
    Ok(())
}
