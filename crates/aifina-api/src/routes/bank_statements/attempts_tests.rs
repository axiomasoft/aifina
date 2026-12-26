//! End-to-end 9-barrier HTTP contract tests for versioned (`v2`) interactive bank statement attempts.
use super::IMPORT_POLICY;
use crate::{
    ApiConfig, ApiState, BearerSession, build_router,
    routes::{bank_runtime::BankRuntime, bank_statements::attempts},
};
use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
use aifina_core::{
    ActorId, ActorKind, OrgId, PaymentId, ProblemDetails, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_bytes,
};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, EgressPort, EgressRequest,
    EgressResponse, QueryPage, QueryRequest, SemanticQuery,
};
use aifina_store_sqlite::{
    adapters::tax,
    engines::bank::proxyma::Proxyma,
    local_authority_anchor::{AuthoritySealPayload, LocalAuthorityAnchor},
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
    treasury::SqliteBankStore,
};
use aifina_treasury::statement_import::{
    ACCEPT_COMMAND, ImportContractPolicy, READ_RECEIPT_QUERY, REQUEST_SYNC_COMMAND,
    STAGE_FILE_COMMAND,
};
use axum::{Router, body::Body, http::Request};
use ed25519_dalek::SigningKey;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::{
    Arc, RwLock,
    atomic::{AtomicUsize, Ordering::SeqCst},
};
use std::time::Instant;
use tower::ServiceExt;
use zeroize::Zeroizing;

type Error = Box<dyn std::error::Error>;

const DAY: &str = "2026-12-21";
const ACCOUNT_20: &str = "40702810400000000001";
const SBP_R: &str = "A2000000000000000000000000000001";
const SBP_U: &str = "A2000000000000000000000000000002";

struct LocalBus(Arc<SqliteLifecycleHost>);

impl CommandBus for LocalBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            let tx = self.0.begin_immediate_write().await.expect("begin");
            let raw = tax::command(
                tx.conn().expect("conn"),
                ctx,
                &cmd.command_key,
                &cmd.payload,
                &cmd.idempotency_key,
                jiff::Timestamp::now().as_millisecond(),
            )?;
            tx.commit().expect("commit");
            let status_code = if cmd.command_key == REQUEST_SYNC_COMMAND {
                202
            } else {
                200
            };
            Ok(CommandReceipt {
                cmd_receipt_id: ctx.correlation_id.clone(),
                idempotency_replayed: false,
                status_code,
                data: serde_json::from_str(&raw).expect("receipt"),
            })
        })
    }
}

impl SemanticQuery for LocalBus {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            let c = ctx.clone();
            self.0
                .with_reader(move |db| Ok(tax::query(db, &c, &q.view_key, &q.filters, 1)))
                .await
                .expect("reader")
        })
    }
}

#[derive(Default)]
struct Gateway(AtomicUsize);

impl EgressPort for Gateway {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            let body: Value =
                serde_json::from_slice(r.body_bytes.as_deref().expect("body")).expect("json");
            assert_eq!(body["operation"], "statement.fetch");
            self.0.fetch_add(1, SeqCst);
            let reply = json!({
                "account20": ACCOUNT_20,
                "period": { "start": DAY, "end": DAY },
                "entries": [
                    {
                        "externalEntryId": "ext-r-1",
                        "bookingDate": DAY,
                        "amount": { "minor": "7000000", "currency": "RUB" },
                        "isCredit": false,
                        "counterpartyName": "Synthetic Lessor",
                        "counterpartyInn": "7707083893",
                        "purpose": "Rent payment R",
                        "status": "POSTED_SETTLED",
                        "sbpTrxId": SBP_R,
                        "settledRail": "SBP",
                        "occurrenceSeq": 0
                    },
                    {
                        "externalEntryId": "ext-u-2",
                        "bookingDate": DAY,
                        "amount": { "minor": "7000000", "currency": "RUB" },
                        "isCredit": false,
                        "counterpartyName": "Synthetic Lessor",
                        "counterpartyInn": "7707083893",
                        "purpose": "One-off service U",
                        "status": "POSTED_SETTLED",
                        "sbpTrxId": SBP_U,
                        "settledRail": "SBP",
                        "occurrenceSeq": 1
                    }
                ]
            });
            Ok(EgressResponse {
                status_code: 200,
                headers: Default::default(),
                body_bytes: canonicalize_jcs_bytes(&reply).expect("jcs"),
            })
        })
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    app: Router,
    host: Arc<SqliteLifecycleHost>,
    conn: PaymentId,
    account: PaymentId,
    gateway: Arc<Gateway>,
}

fn register_role(
    state: &mut ApiState,
    token: &str,
    org: &OrgId,
    tenant: &TenantId,
    role: PersonaId,
) -> Result<(), Error> {
    let session = BearerSession {
        org_id: org.clone(),
        tenant_id: tenant.clone(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: role.as_str().into(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: "*".into(),
        read_sensitive: true,
    };
    state.authz.grant_role(
        UserRoleAssignment {
            id: format!("grant-{token}"),
            org_id: org.clone(),
            user_id: session.actor_id.to_string(),
            role_id: role.builtin_role_key().into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "bank v2 contract test".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    state.register_bearer_session(token, session);
    Ok(())
}

async fn setup() -> Result<Fixture, Error> {
    let dir = tempfile::tempdir()?;
    let db_dir = dir.path().join("db");
    std::fs::create_dir(&db_dir)?;
    let host = Arc::new(SqliteLifecycleHost::open(
        db_dir.join("bank.db"),
        &Zeroizing::new([7; 32]),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?);
    let sk = SigningKey::from_bytes(&[9; 32]);
    let seal = LocalAuthorityAnchor::initialize_new(
        dir.path().join("seal"),
        &db_dir,
        AuthoritySealPayload {
            origin_lineage_id: "local".into(),
            active_lineage_id: "local".into(),
            expected_writer_epoch: 1,
            high_water_effect_seq: 0,
            high_water_doc_numbers: Default::default(),
        },
        &sk,
    )?;
    let org = OrgId::generate();
    let tenant = TenantId::generate();
    let conn = PaymentId::generate();
    let account = PaymentId::generate();
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute_batch(
        "CREATE TABLE _aifina_authority_state(id INTEGER PRIMARY KEY,writer_epoch INTEGER,active_lineage_id TEXT) STRICT;
         INSERT INTO _aifina_authority_state VALUES(1,1,'local');",
    )?;
    aifina_store_sqlite::adapters::apply_data_plane_migrations(db)?;
    db.execute(
        "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
         VALUES(?1,?2,1,'Synthetic Org','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
        [org.as_str(), tenant.as_str()],
    )?;
    db.execute(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
         VALUES(?1,'RUB','643',2,'HALF_EVEN','HALF_EVEN',1) ON CONFLICT(code) DO NOTHING",
        [PaymentId::generate().as_str()],
    )?;
    db.execute(
        "INSERT INTO bnk_connection(id,org_id,provider_code,proxyma_secret_ref,expires_at_ms)
         VALUES(?1,?2,'tochka','sec_01J00000000000000000000001',4000000000000)",
        [conn.as_str(), org.as_str()],
    )?;
    db.execute(
        "INSERT INTO bnk_account VALUES(?1,?2,?3,?4,'044525225','RUB')",
        [account.as_str(), org.as_str(), conn.as_str(), ACCOUNT_20],
    )?;
    tx.commit()?;

    let mut state = ApiState::new(ApiConfig::default(), Default::default());
    let store = Arc::new(SqliteBankStore(host.clone(), Arc::new(RwLock::new(seal))));
    let gateway = Arc::new(Gateway::default());
    state.bank = Some(Arc::new(BankRuntime {
        payment_mfa_keys: aifina_licensing::TrustedKeyRing::empty(),
        preflight_dir: dir.path().join("preflight"),
        keys: aifina_licensing::TrustedKeyRing::empty(),
        invalid_webhook_signatures: Default::default(),
        store,
        transport: Arc::new(Proxyma {
            egress: gateway.clone(),
            endpoint: "https://bank.test/proxyma".into(),
            pin: "00".repeat(32),
        }),
    }));
    let local = Arc::new(LocalBus(host.clone()));
    state.command_bus = local.clone();
    state.semantic_query = local;
    register_role(
        &mut state,
        "operator",
        &org,
        &tenant,
        PersonaId::BankTreasuryOperator,
    )?;
    register_role(&mut state, "reader", &org, &tenant, PersonaId::Cfo)?;
    let app = build_router(Arc::new(state));
    Ok(Fixture {
        _dir: dir,
        app,
        host,
        conn,
        account,
        gateway,
    })
}

async fn send(
    app: &Router,
    method: &str,
    path: &str,
    token: &str,
    idem: &str,
    body: Option<&Value>,
) -> Result<(u16, Value), Error> {
    let builder = Request::builder()
        .method(method)
        .uri(path)
        .header("Authorization", format!("Bearer {token}"))
        .header("Idempotency-Key", idem)
        .header("Content-Type", "application/json");
    let req = builder.body(Body::from(
        body.map(canonicalize_jcs_bytes)
            .transpose()?
            .unwrap_or_default(),
    ))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status().as_u16();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, json))
}

async fn count_txs(host: &SqliteLifecycleHost) -> Result<i64, Error> {
    Ok(host
        .with_reader(|db| {
            Ok(db
                .query_row("SELECT count(*) FROM bnk_statement_tx", [], |r| r.get(0))
                .expect("count"))
        })
        .await?)
}

#[tokio::test]
async fn v2_bank_attempts_rbac_idempotency_recovery_and_rollback() -> Result<(), Error> {
    let f = setup().await?;
    let sync_path = format!(
        "/api/v2/bank/connections/{}/statements/attempts/sync",
        f.conn
    );
    let sync_key = "web-v2-sync-intent-0001";
    let accept_key = "web-v2-accept-intent-01";
    let accept_path = format!("/api/v2/bank/statements/attempts/{accept_key}/accept");

    // 1. Capabilities report (WebOpenApi channel, no implicit fallback).
    let (st, caps) = send(
        &f.app,
        "GET",
        attempts::CAPABILITIES,
        "reader",
        "cap-1",
        None,
    )
    .await?;
    assert_eq!(st, 200);
    assert_eq!(caps["channel"], "WEB_OPEN_API");
    assert_eq!(caps["lastConfirmedVersion"], "2");
    assert_eq!(caps["bankWorkerAvailable"], true);
    assert_eq!(caps["fallbackToLegacy"], false);
    assert_eq!(
        caps["commands"][ACCEPT_COMMAND]["ability"],
        "bank.statement.post"
    );
    assert_eq!(
        caps["commands"][REQUEST_SYNC_COMMAND]["ability"],
        "bank.statement.import_match"
    );

    // 2. Read-only role (CFO) denied writes (403).
    let sync_body = json!({
        "account20": ACCOUNT_20,
        "period": { "start": DAY, "end": DAY },
        "contractVersion": "2"
    });
    let (st, _) = send(
        &f.app,
        "POST",
        &sync_path,
        "reader",
        "ro-deny-sync-0001",
        Some(&sync_body),
    )
    .await?;
    assert_eq!(st, 403);
    let (st, _) = send(
        &f.app,
        "POST",
        &accept_path,
        "reader",
        "ro-deny-accept-01",
        Some(&json!({})),
    )
    .await?;
    assert_eq!(st, 403);

    // 3. Duplicate ID in path and body rejected (422).
    let dup_sync = json!({
        "connectionId": f.conn,
        "account20": ACCOUNT_20,
        "period": { "start": DAY, "end": DAY },
        "contractVersion": "2"
    });
    let (st, _) = send(
        &f.app,
        "POST",
        &sync_path,
        "operator",
        "dup-conn-id-00001",
        Some(&dup_sync),
    )
    .await?;
    assert_eq!(st, 422);
    let dup_accept = json!({ "intentKey": accept_key, "contractVersion": "2" });
    let (st, _) = send(
        &f.app,
        "POST",
        &accept_path,
        "operator",
        "dup-intent-id-001",
        Some(&dup_accept),
    )
    .await?;
    assert_eq!(st, 422);

    // 4. Unknown version rejected before write (426) on write and read.
    let bad_sync = json!({
        "account20": ACCOUNT_20,
        "period": { "start": DAY, "end": DAY },
        "contractVersion": "99"
    });
    let (st, err) = send(
        &f.app,
        "POST",
        &sync_path,
        "operator",
        "bad-ver-sync-0001",
        Some(&bad_sync),
    )
    .await?;
    assert_eq!(st, 426);
    assert_eq!(err["code"], "aifina.bank.unsupported_import_version");
    let (st, _) = send(
        &f.app,
        "GET",
        &format!("/api/v2/bank/statements/attempts/{accept_key}/receipt?contractVersion=99"),
        "reader",
        "bad-ver-read-0001",
        None,
    )
    .await?;
    assert_eq!(st, 426);
    assert_eq!(count_txs(&f.host).await?, 0);

    // 5. POST sync returns 202 QUEUED (distinct from confirmation), worker stages review reply (0 txs).
    let (st, queued) = send(
        &f.app,
        "POST",
        &sync_path,
        "operator",
        sync_key,
        Some(&sync_body),
    )
    .await?;
    assert_eq!(st, 202);
    assert_eq!(queued["data"]["status"], "QUEUED");

    let recover_start = Instant::now();
    let by_intent_path = format!("/api/v2/bank/statements/attempts/by-intent/{sync_key}");
    let mut recovered = Value::Null;
    let mut last_env = Value::Null;
    for _ in 0..40 {
        let (s, env) = send(
            &f.app,
            "GET",
            &by_intent_path,
            "reader",
            "rec-read-0001",
            None,
        )
        .await?;
        assert_eq!(s, 200);
        last_env = env.clone();
        let v = &env["data"];
        if v["status"] == "DONE" {
            recovered = v.clone();
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let recovery_ms = recover_start.elapsed().as_millis();
    if recovered["status"] != "DONE" {
        let rows = f
            .host
            .with_reader(|db| {
                let mut stmt = db
                    .prepare("SELECT request_key,state,dispatch_fence,substr(request_jcs,1,120) FROM bnk_sync_job")
                    .expect("prep");
                let out: Vec<String> = stmt
                    .query_map([], |r| {
                        Ok(format!(
                            "key={} state={} fence={} jcs={}",
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, i64>(2)?,
                            r.get::<_, String>(3)?
                        ))
                    })
                    .expect("map")
                    .map(|r| r.expect("row"))
                    .collect();
                Ok(out)
            })
            .await?;
        panic!(
            "not DONE after {recovery_ms}ms; last_env={last_env}; jobs={rows:?}; gateway_calls={}",
            f.gateway.0.load(SeqCst)
        );
    }
    assert_eq!(recovered["status"], "DONE");
    assert_eq!(recovered["mode"], "REVIEW_ONLY");
    assert_eq!(recovered["stageStatus"], "PARSED_AWAITING_REVIEW");
    assert_eq!(f.gateway.0.load(SeqCst), 1);
    assert_eq!(count_txs(&f.host).await?, 0);

    // Replay same Idempotency-Key returns same result without second bank call; conflict yields 409.
    let (st, _) = send(
        &f.app,
        "POST",
        &sync_path,
        "operator",
        sync_key,
        Some(&sync_body),
    )
    .await?;
    assert_eq!(st, 202);
    assert_eq!(f.gateway.0.load(SeqCst), 1);
    let mod_sync = json!({
        "account20": ACCOUNT_20,
        "period": { "start": "2026-12-22", "end": "2026-12-22" },
        "contractVersion": "2"
    });
    let (st, mismatch) = send(
        &f.app,
        "POST",
        &sync_path,
        "operator",
        sync_key,
        Some(&mod_sync),
    )
    .await?;
    assert_eq!(st, 422);
    assert_eq!(mismatch["code"], "aifina.idempotency.fingerprint_mismatch");

    // 6. Accept R and U atomically; read receipt via fresh read-only role (CFO).
    let entry = |ext: &str, sbp: &str, purpose: &str, seq: u64| {
        json!({
            "externalEntryId": ext,
            "bookingDate": DAY,
            "amount": { "minor": "7000000", "currency": "RUB" },
            "isCredit": false,
            "counterpartyName": "Synthetic Lessor",
            "counterpartyInn": "7707083893",
            "purpose": purpose,
            "status": "POSTED_SETTLED",
            "sbpTrxId": sbp,
            "settledRail": "SBP",
            "occurrenceSeq": seq
        })
    };
    let accept_body = json!({
        "connectionId": f.conn,
        "accountId": f.account,
        "period": { "start": DAY, "end": DAY },
        "sourceSha256": "b".repeat(64),
        "expectedPreviewVersion": 1,
        "isPartialSource": false,
        "entries": [
            entry("ext-r-1", SBP_R, "Rent payment R", 0),
            entry("ext-u-2", SBP_U, "One-off service U", 1)
        ],
        "selectedIndices": [0, 1],
        "lineReasons": {},
        "unknownAccounts": [],
        "requestedCoverage": "COMPLETE",
        "acceptedAtMs": 1_766_275_200_000_i64,
        "acceptEnabled": true,
        "contractVersion": "2"
    });
    let (st, rec) = send(
        &f.app,
        "POST",
        &accept_path,
        "operator",
        accept_key,
        Some(&accept_body),
    )
    .await?;
    assert_eq!(st, 200, "accept failed: {rec}");
    let rec = &rec["data"];
    assert_eq!(rec["report"]["addedCount"], 2);
    assert_eq!(rec["lastConfirmedVersion"], 2);
    assert_eq!(count_txs(&f.host).await?, 2);

    let receipt_path = format!("/api/v2/bank/statements/attempts/{accept_key}/receipt");
    let (st, read_rec) = send(&f.app, "GET", &receipt_path, "reader", "rec-ro-0001", None).await?;
    assert_eq!(st, 200);
    let read_rec = &read_rec["data"];
    assert_eq!(read_rec["addedIds"].as_array().map(Vec::len), Some(2));
    assert_eq!(read_rec["lastConfirmedVersion"], 2);

    // 7. Rollback: disable new v2 writes; keep v2 recovery/receipt and legacy v1 reads open.
    let rollback = ImportContractPolicy::v2_enabled().rollback_disable_v2_announcement();
    IMPORT_POLICY
        .scope(rollback, async {
            let (st, rb_caps) = send(
                &f.app,
                "GET",
                attempts::CAPABILITIES,
                "reader",
                "rb-cap-1",
                None,
            )
            .await?;
            assert_eq!(st, 200);
            assert_eq!(rb_caps["announcedVersions"], json!([]));
            assert_eq!(rb_caps["lastConfirmedVersion"], "2");
            assert_eq!(
                rb_caps["queries"][READ_RECEIPT_QUERY]["readOnlyHistorical"],
                true
            );

            for (path, key, body) in [
                (sync_path.as_str(), "rb-sync-00000001", &sync_body),
                (
                    attempts::STAGE_FILE,
                    "rb-stage-0000001",
                    &json!({ "contractVersion": "2" }),
                ),
                (accept_path.as_str(), "rb-accept-000001", &accept_body),
            ] {
                let (st, err) = send(&f.app, "POST", path, "operator", key, Some(body)).await?;
                assert_eq!(st, 409, "rollback must block {path}");
                assert_eq!(err["code"], "aifina.bank.import_version_disabled");
            }
            assert_eq!(
                rb_caps["commands"][STAGE_FILE_COMMAND]["unavailableReason"],
                "version_disabled_by_rollback"
            );

            // Historical v2 reads and legacy v1 read remain available.
            let (st, _) = send(
                &f.app,
                "GET",
                &by_intent_path,
                "reader",
                "rb-by-intent-01",
                None,
            )
            .await?;
            assert_eq!(st, 200);
            let (st, rb_read) = send(
                &f.app,
                "GET",
                &receipt_path,
                "reader",
                "rb-receipt-0001",
                None,
            )
            .await?;
            assert_eq!(st, 200);
            assert_eq!(rb_read["data"]["report"]["addedCount"], 2);
            let (st, legacy_txs) = send(
                &f.app,
                "GET",
                "/api/v1/bank/transactions",
                "reader",
                "rb-v1-list-0001",
                None,
            )
            .await?;
            assert_eq!(st, 200);
            assert_eq!(legacy_txs["data"].as_array().map(Vec::len), Some(2));
            Ok::<_, Error>(())
        })
        .await?;

    assert_eq!(count_txs(&f.host).await?, 2);
    eprintln!(
        "BANK_API_V2_METRICS={}",
        json!({
            "recoveryMs": recovery_ms,
            "txsAfterAccept": 2,
            "egressCalls": f.gateway.0.load(SeqCst),
            "lastConfirmedVersion": 2,
        })
    );
    Ok(())
}

#[tokio::test]
async fn v2_bank_attempts_live_z109_corrupt_and_flutter_e2e() -> Result<(), Error> {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let f = setup().await?;
    // 1. Z109 corrupted container through real aifina-parser-worker must reject with zero writes.
    let corrupt_body = json!({
        "connectionId": f.conn,
        "format": "CLIENT_BANK",
        "period": { "start": DAY, "end": DAY },
        "fileBase64": STANDARD.encode(b"NOT_A_VALID_1C_STATEMENT\x00\x01corrupt"),
        "intentKey": "z109-corrupt-container-01",
        "contractVersion": "2"
    });
    let (st, err) = send(
        &f.app,
        "POST",
        attempts::STAGE_FILE,
        "operator",
        "z109-corrupt-container-01",
        Some(&corrupt_body),
    )
    .await?;
    assert!(
        st >= 400 && st < 500,
        "corrupt container must fail, got {st}: {err}"
    );
    assert_eq!(count_txs(&f.host).await?, 0);

    // 2. Optional live loopback TCP bridge driving the real Flutter HttpBankStatementImportDataSource.
    if std::env::var("AIFINA_RUN_FLUTTER_LIVE_E2E").as_deref() == Ok("1") {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server_app = f.app.clone();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, server_app).await;
        });
        let client_dir =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../apps/aifina-client");
        let metrics_out = std::env::var("AIFINA_LIVE_METRICS_OUT").unwrap_or_default();
        let mut cmd = tokio::process::Command::new("flutter");
        cmd.current_dir(&client_dir)
            .args([
                "test",
                "test/bank_statement_live_contract_test.dart",
                "--plain-name",
                "Live loopback aifina-api E2E",
                "--reporter=expanded",
            ])
            .env("AIFINA_LIVE_BANK_URL", format!("http://{addr}"))
            .env("AIFINA_LIVE_CONN_ID", f.conn.as_str())
            .env("AIFINA_LIVE_ACC_ID", f.account.as_str())
            .env("AIFINA_LIVE_ACC_20", ACCOUNT_20)
            .env("AIFINA_BEARER_TOKEN", "operator");
        if !metrics_out.is_empty() {
            cmd.env("AIFINA_LIVE_METRICS_OUT", &metrics_out);
        }
        let status = cmd.status().await?;
        server.abort();
        assert!(status.success(), "flutter live E2E failed: {status}");
        assert_eq!(count_txs(&f.host).await?, 2);
        eprintln!(
            "FLUTTER_LIVE_DB_CHECK={}",
            json!({
                "corruptStatus": st,
                "corruptCode": err["code"],
                "txsInSqliteAfterFlutterAccept": count_txs(&f.host).await?,
                "gatewayCalls": f.gateway.0.load(SeqCst),
            })
        );
    }
    Ok(())
}
