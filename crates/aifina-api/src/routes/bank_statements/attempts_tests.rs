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
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::SigningKey;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex, RwLock,
    atomic::{AtomicUsize, Ordering::SeqCst},
};
use std::time::Instant;
use tower::ServiceExt;
use zeroize::Zeroizing;

type Error = Box<dyn std::error::Error>;

const DAY: &str = "2026-12-21";
const ACCOUNT_20: &str = "40702810400000000001";
const UNKNOWN_ACCOUNT_20: &str = "40702810400000009999";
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
struct Gateway {
    calls: AtomicUsize,
    on_before_reply: Mutex<Option<Box<dyn Fn() -> Result<(), String> + Send>>>,
}

impl EgressPort for Gateway {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            let body: Value =
                serde_json::from_slice(r.body_bytes.as_deref().expect("body")).expect("json");
            assert_eq!(body["operation"], "statement.fetch");
            self.calls.fetch_add(1, SeqCst);
            let hook = self.on_before_reply.lock().ok().and_then(|mut g| g.take());
            if let Some(hook) = hook {
                hook().map_err(|e| ProblemDetails::from_code("aifina.bank.upstream", e))?;
            }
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
    org: OrgId,
    conn: PaymentId,
    account: PaymentId,
    gateway: Arc<Gateway>,
}

fn register_role_with_actor(
    state: &mut ApiState,
    token: &str,
    org: &OrgId,
    tenant: &TenantId,
    role: PersonaId,
    actor_id: ActorId,
) -> Result<(), Error> {
    let session = BearerSession {
        org_id: org.clone(),
        tenant_id: tenant.clone(),
        actor_id,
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

fn register_role(
    state: &mut ApiState,
    token: &str,
    org: &OrgId,
    tenant: &TenantId,
    role: PersonaId,
) -> Result<ActorId, Error> {
    let actor = ActorId::generate();
    register_role_with_actor(state, token, org, tenant, role, actor.clone())?;
    Ok(actor)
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
    let operator_actor = register_role(
        &mut state,
        "operator",
        &org,
        &tenant,
        PersonaId::BankTreasuryOperator,
    )?;
    register_role_with_actor(
        &mut state,
        "operator_refreshed",
        &org,
        &tenant,
        PersonaId::BankTreasuryOperator,
        operator_actor,
    )?;
    register_role(&mut state, "reader", &org, &tenant, PersonaId::Cfo)?;
    register_role(
        &mut state,
        "reader_refreshed",
        &org,
        &tenant,
        PersonaId::Cfo,
    )?;
    let app = build_router(Arc::new(state));
    Ok(Fixture {
        _dir: dir,
        app,
        host,
        org,
        conn,
        account,
        gateway,
    })
}

async fn send_with_origin(
    app: &Router,
    method: &str,
    path: &str,
    token: &str,
    idem: &str,
    origin: Option<&str>,
    body: Option<&Value>,
) -> Result<(u16, Value), Error> {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("Authorization", format!("Bearer {token}"))
        .header("Idempotency-Key", idem)
        .header("Content-Type", "application/json");
    if let Some(o) = origin {
        builder = builder.header("Origin", o);
    }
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

async fn send(
    app: &Router,
    method: &str,
    path: &str,
    token: &str,
    idem: &str,
    body: Option<&Value>,
) -> Result<(u16, Value), Error> {
    send_with_origin(app, method, path, token, idem, None, body).await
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

    // W06 Origin guard: evil/null Origin rejected (403) on v2 writes and reads; allowed Origin passes;
    // missing Origin fails BFF allowlist check.
    assert!(!crate::router::bff_auth::bff_origin_allowed_with_list(
        None, None
    ));
    assert!(!crate::router::bff_auth::bff_origin_allowed_with_list(
        Some("https://evil.example"),
        None
    ));
    assert!(crate::router::bff_auth::bff_origin_allowed_with_list(
        Some("https://app.aifina.ru"),
        None
    ));
    let (st, orig_ok) = send_with_origin(
        &f.app,
        "GET",
        attempts::CAPABILITIES,
        "reader",
        "cap-origin-ok",
        Some("https://app.aifina.ru"),
        None,
    )
    .await?;
    assert_eq!(st, 200);
    assert_eq!(orig_ok["channel"], "WEB_OPEN_API");
    for (method, path, key, origin, body) in [
        (
            "POST",
            sync_path.as_str(),
            "evil-orig-sync-01",
            "https://evil.example",
            Some(&sync_body),
        ),
        (
            "POST",
            attempts::STAGE_FILE,
            "evil-orig-stage-1",
            "https://evil.example",
            Some(&json!({ "contractVersion": "2" })),
        ),
        (
            "POST",
            accept_path.as_str(),
            "null-orig-accept1",
            "null",
            Some(&json!({ "contractVersion": "2" })),
        ),
        (
            "GET",
            attempts::CAPABILITIES,
            "evil-orig-caps-01",
            "https://evil.example",
            None,
        ),
    ] {
        let (st, err) =
            send_with_origin(&f.app, method, path, "operator", key, Some(origin), body).await?;
        assert_eq!(st, 403, "origin {origin} must fail on {method} {path}");
        assert_eq!(err["code"], "aifina.auth.origin_forbidden");
    }

    // W09 seat lease admission wiring: all 3 mutating v2 endpoints are NOT exempt from Barrier 7
    // seat enforcement (verified against real Axum MatchedPath), GET is exempt, and X-Seat-Grant
    // rejects missing/float payloads while parsing valid grants.
    let probe = Router::new()
        .route(attempts::STAGE_FILE, axum::routing::post(|| async { "" }))
        .route(attempts::SYNC, axum::routing::post(|| async { "" }))
        .route(attempts::ACCEPT, axum::routing::post(|| async { "" }))
        .route(attempts::BY_INTENT, axum::routing::get(|| async { "" }))
        .route_layer(axum::middleware::from_fn(
            |req: Request<Body>, next: axum::middleware::Next| async move {
                let exempt = crate::middleware::inv_bill2_bypass::exempt(&req);
                let code = if exempt { 204 } else { 200 };
                let _ = next;
                axum::http::StatusCode::from_u16(code).unwrap_or(axum::http::StatusCode::OK)
            },
        ));
    for (method, path, expect_exempt) in [
        ("POST", attempts::STAGE_FILE, false),
        ("POST", sync_path.as_str(), false),
        ("POST", accept_path.as_str(), false),
        ("GET", "/api/v2/bank/statements/attempts/by-intent/k", true),
    ] {
        let resp = probe
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .body(Body::empty())?,
            )
            .await?;
        let is_exempt = resp.status().as_u16() == 204;
        assert_eq!(
            is_exempt, expect_exempt,
            "unexpected seat exemption for {method} {path}"
        );
    }
    let bad_seat_req = Request::builder()
        .method("POST")
        .uri(accept_path.as_str())
        .header("X-Seat-Grant", r#"{"fencingSeq":1.5}"#)
        .body(Body::empty())?;
    assert!(crate::middleware::inv_bill2_bypass::grant(&bad_seat_req).is_none());
    let empty_seat_req = Request::builder()
        .method("POST")
        .uri(accept_path.as_str())
        .body(Body::empty())?;
    assert!(crate::middleware::inv_bill2_bypass::grant(&empty_seat_req).is_none());
    let sample_grant = aifina_ports::licensing::seat_lease::SeatLeaseGrant {
        lease_id: aifina_core::PrefixedUlid::parse_with_prefix(
            "lse",
            "lse_01J00000000000000000000001",
        )?,
        lease_token: "seat-tok-1".to_owned(),
        fencing_seq: 1,
        pool_epoch: 1,
        placement_epoch: 1,
        heartbeat_after_sec: 30,
        expires_at_secs: 4_000_000_000,
    };
    let good_seat_req = Request::builder()
        .method("POST")
        .uri(accept_path.as_str())
        .header(
            "X-Seat-Grant",
            aifina_core::canonicalize_jcs_string(&sample_grant)?,
        )
        .body(Body::empty())?;
    assert!(crate::middleware::inv_bill2_bypass::grant(&good_seat_req).is_some());

    // Z109: Happy-path POST stage-file with real parser worker (R+U=14000000, invalid date, unknown X),
    // corrupted container (422), GET attempt, and GET unprocessed — all leaving 0 durable movements.
    let z109_file = format!(
        "1CClientBankExchange\nКодировка=UTF-8\n\
СекцияРасчСчет\nРасчСчет={ACCOUNT_20}\nДатаНачала=21.12.2026\nДатаКонца=21.12.2026\nНачальныйОстаток=420000.00\nКонечныйОстаток=280000.00\nКонецРасчСчет\n\
СекцияДокумент=Платежное поручение\nНомер=1\nДата=21.12.2026\nСумма=70000.00\nПлательщикСчет={ACCOUNT_20}\nПолучательСчет=40702810200000000100\nПолучательИНН=7707083893\nПолучатель=SyntheticLessor\nНазначениеПлатежа=Rent R\nДатаСписано=21.12.2026\nКонецДокумента\n\
СекцияДокумент=Платежное поручение\nНомер=2\nДата=21.12.2026\nСумма=70000.00\nПлательщикСчет={ACCOUNT_20}\nПолучательСчет=40702810200000000100\nПолучательИНН=7707083893\nПолучатель=SyntheticLessor\nНазначениеПлатежа=Service U\nДатаСписано=21.12.2026\nКонецДокумента\n\
СекцияДокумент=Платежное поручение\nНомер=3\nДата=21.12.2026\nСумма=1000.00\nПлательщикСчет={ACCOUNT_20}\nПолучательСчет=40702810200000000100\nПолучательИНН=7707083893\nПолучатель=SyntheticBadDate\nНазначениеПлатежа=Broken\nДатаСписано=99.13.2026\nКонецДокумента\n\
СекцияРасчСчет\nРасчСчет={UNKNOWN_ACCOUNT_20}\nДатаНачала=21.12.2026\nДатаКонца=21.12.2026\nНачальныйОстаток=100.00\nКонечныйОстаток=100.00\nКонецРасчСчет\n\
КонецФайла\n"
    );
    let stage_intent = "web-v2-z109-stage-01";
    let (st, staged) = send(
        &f.app,
        "POST",
        attempts::STAGE_FILE,
        "operator",
        "web-stage-z109-01",
        Some(&json!({
            "connectionId": f.conn,
            "format": "CLIENT_BANK",
            "period": { "start": DAY, "end": DAY },
            "fileBase64": STANDARD.encode(&z109_file),
            "intentKey": stage_intent,
            "contractVersion": "2"
        })),
    )
    .await?;
    assert_eq!(st, 200, "stage-file failed: {staged}");
    let stage_data = &staged["data"];
    let stage_accounts = stage_data["accounts"].as_array().ok_or("stage accounts")?;
    let acc_s = stage_accounts
        .iter()
        .find(|a| a["account20"] == ACCOUNT_20)
        .ok_or("missing S")?;
    let acc_x = stage_accounts
        .iter()
        .find(|a| a["account20"] == UNKNOWN_ACCOUNT_20)
        .ok_or("missing X")?;
    assert_eq!(
        acc_s["totalsByCurrency"]["RUB"]["newOutflow"]["minor"],
        "14000000"
    );
    assert_eq!(acc_s["items"][2]["disposition"], "REJECTED");
    assert_eq!(acc_s["items"][2]["reasonCode"], "invalid_booking_date");
    assert_eq!(acc_x["unknownAccount"], true);
    assert_eq!(count_txs(&f.host).await?, 0);

    // Corrupted container rejected as whole file (422) with zero movements.
    let (st, _) = send(
        &f.app,
        "POST",
        attempts::STAGE_FILE,
        "operator",
        "web-stage-z109-bad",
        Some(&json!({
            "connectionId": f.conn,
            "format": "CLIENT_BANK",
            "period": { "start": DAY, "end": DAY },
            "fileBase64": STANDARD.encode("NOT A BANK FILE"),
            "intentKey": "web-v2-z109-broken",
            "contractVersion": "2"
        })),
    )
    .await?;
    assert_eq!(st, 422);
    assert_eq!(count_txs(&f.host).await?, 0);

    // GET /api/v2/bank/statements/attempts/by-intent/{stage_intent} reads back the staged file attempt
    // via a refreshed session of the owning actor (history::read_attempt indexes accept:/sync jobs).
    let (st, stage_by_intent) = send(
        &f.app,
        "GET",
        &format!("/api/v2/bank/statements/attempts/by-intent/{stage_intent}"),
        "operator_refreshed",
        "att-stage-by-int",
        None,
    )
    .await?;
    assert_eq!(st, 200, "GET stage by-intent failed: {stage_by_intent}");
    assert_eq!(stage_by_intent["data"]["intentKey"], stage_intent);
    assert_eq!(
        stage_by_intent["data"]["lineErrors"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(count_txs(&f.host).await?, 0);

    // 4. Unknown and old client versions ("99" and "1") rejected before write (426) on write and read.
    for bad_ver in ["99", "1"] {
        let bad_sync = json!({
            "account20": ACCOUNT_20,
            "period": { "start": DAY, "end": DAY },
            "contractVersion": bad_ver
        });
        let (st, err) = send(
            &f.app,
            "POST",
            &sync_path,
            "operator",
            &format!("bad-ver-sync-000{bad_ver}"),
            Some(&bad_sync),
        )
        .await?;
        assert_eq!(st, 426, "version {bad_ver} must fail on sync");
        assert_eq!(err["code"], "aifina.bank.unsupported_import_version");
        let (st, _) = send(
            &f.app,
            "POST",
            attempts::STAGE_FILE,
            "operator",
            &format!("bad-ver-stage-00{bad_ver}"),
            Some(&json!({ "contractVersion": bad_ver })),
        )
        .await?;
        assert_eq!(st, 426, "version {bad_ver} must fail on stage-file");
        let (st, _) = send(
            &f.app,
            "POST",
            &accept_path,
            "operator",
            &format!("bad-ver-accept-0{bad_ver}"),
            Some(&json!({ "contractVersion": bad_ver })),
        )
        .await?;
        assert_eq!(st, 426, "version {bad_ver} must fail on accept");
        for read_path in [
            format!(
                "/api/v2/bank/statements/attempts/{accept_key}/receipt?contractVersion={bad_ver}"
            ),
            format!(
                "/api/v2/bank/statements/attempts/by-intent/{sync_key}?contractVersion={bad_ver}"
            ),
            format!("/api/v2/bank/statements/attempts/{stage_intent}?contractVersion={bad_ver}"),
            format!(
                "/api/v2/bank/statements/attempts/{stage_intent}/unprocessed?contractVersion={bad_ver}"
            ),
        ] {
            let (st, _) = send(
                &f.app,
                "GET",
                &read_path,
                "reader",
                &format!("bad-ver-read-000{bad_ver}"),
                None,
            )
            .await?;
            assert_eq!(st, 426, "version {bad_ver} must fail on {read_path}");
        }
    }
    assert_eq!(count_txs(&f.host).await?, 0);

    // Z111: Late worker reply from previous connection generation (token_generation bumped mid-flight)
    // is fenced out with zero movements written and job never marked DONE.
    let stale_host = f.host.clone();
    let stale_org = f.org.clone();
    let stale_conn = f.conn.clone();
    let stale_done = Arc::new(tokio::sync::Notify::new());
    let stale_notify = stale_done.clone();
    if let Ok(mut guard) = f.gateway.on_before_reply.lock() {
        *guard = Some(Box::new(move || {
            let h = stale_host.clone();
            let o = stale_org.clone();
            let c = stale_conn.clone();
            let rt = tokio::runtime::Handle::current();
            std::thread::spawn(move || {
                rt.block_on(async move {
                    let tx = h.begin_immediate_write().await.map_err(|e| e.to_string())?;
                    tx.conn()
                        .map_err(|e| e.to_string())?
                        .execute(
                            "UPDATE bnk_connection SET token_generation = token_generation + 1 WHERE org_id=?1 AND id=?2",
                            [o.as_str(), c.as_str()],
                        )
                        .map_err(|e| e.to_string())?;
                    tx.commit().map_err(|e| e.to_string())
                })
            })
            .join()
            .map_err(|_| "bump thread panicked".to_owned())??;
            stale_notify.notify_one();
            Ok(())
        }));
    }
    let stale_key = "web-v2-sync-stale-01";
    let (st, _) = send(
        &f.app,
        "POST",
        &sync_path,
        "operator",
        stale_key,
        Some(&sync_body),
    )
    .await?;
    assert_eq!(st, 202);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(3), stale_done.notified()).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let stale_state: String = f
        .host
        .with_reader({
            let key = stale_key.to_owned();
            move |db| {
                Ok(db
                    .query_row(
                        "SELECT state FROM bnk_sync_job WHERE request_key=?1",
                        [key],
                        |r| r.get(0),
                    )
                    .expect("stale state"))
            }
        })
        .await?;
    assert_ne!(stale_state, "DONE");
    assert_eq!(count_txs(&f.host).await?, 0);
    let calls_before_valid_sync = f.gateway.calls.load(SeqCst);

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
    // Cross-actor read of another actor's in-flight intent is denied (403, B23a INT-02 isolation).
    let (cross_st, cross_err) = send(
        &f.app,
        "GET",
        &by_intent_path,
        "reader",
        "rec-cross-0001",
        None,
    )
    .await?;
    assert_eq!(cross_st, 403, "cross-actor by-intent must be denied");
    assert_eq!(cross_err["code"], "aifina.authz.access_denied");
    // Refreshed session for the owning actor recovers the attempt.
    let mut recovered = Value::Null;
    let mut last_env = Value::Null;
    for _ in 0..40 {
        let (s, env) = send(
            &f.app,
            "GET",
            &by_intent_path,
            "operator_refreshed",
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
            f.gateway.calls.load(SeqCst)
        );
    }
    assert_eq!(recovered["status"], "DONE");
    assert_eq!(recovered["mode"], "REVIEW_ONLY");
    assert_eq!(recovered["stageStatus"], "PARSED_AWAITING_REVIEW");
    assert_eq!(f.gateway.calls.load(SeqCst), calls_before_valid_sync + 1);
    assert_eq!(count_txs(&f.host).await?, 0);

    // Replay same Idempotency-Key returns same result without second bank call; conflict yields 422.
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
    assert_eq!(f.gateway.calls.load(SeqCst), calls_before_valid_sync + 1);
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
    // Z119: Stale preview version rejected before write (409), atomic accept R+U (200),
    // exact replay (200, 0 extra txs), body conflict (422), stale version after commit (409).
    let mut stale_accept = accept_body.clone();
    stale_accept["expectedPreviewVersion"] = json!(99);
    let (st, stale_err) = send(
        &f.app,
        "POST",
        &format!("/api/v2/bank/statements/attempts/stale-before-01/accept"),
        "operator",
        "accept-stale-before",
        Some(&stale_accept),
    )
    .await?;
    assert_eq!(st, 409);
    assert_eq!(stale_err["code"], "aifina.bank.stale_preview");
    assert_eq!(count_txs(&f.host).await?, 0);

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

    // Exact replay of POST .../accept returns 200 without duplicating movements.
    let (st, replay_rec) = send(
        &f.app,
        "POST",
        &accept_path,
        "operator",
        accept_key,
        Some(&accept_body),
    )
    .await?;
    assert_eq!(st, 200, "accept replay failed: {replay_rec}");
    assert_eq!(count_txs(&f.host).await?, 2);

    // Body change under the same Idempotency-Key is rejected (422 fingerprint_mismatch).
    let mut conflict_accept = accept_body.clone();
    conflict_accept["selectedIndices"] = json!([0]);
    let (st, conflict_err) = send(
        &f.app,
        "POST",
        &accept_path,
        "operator",
        accept_key,
        Some(&conflict_accept),
    )
    .await?;
    assert_eq!(st, 422);
    assert_eq!(
        conflict_err["code"],
        "aifina.idempotency.fingerprint_mismatch"
    );
    assert_eq!(count_txs(&f.host).await?, 2);

    // Outdated expectedPreviewVersion=1 under a new key after commit is rejected (409).
    let (st, stale_after) = send(
        &f.app,
        "POST",
        &format!("/api/v2/bank/statements/attempts/stale-after-01/accept"),
        "operator",
        "accept-stale-after",
        Some(&accept_body),
    )
    .await?;
    assert_eq!(st, 409);
    assert_eq!(stale_after["code"], "aifina.bank.stale_preview");
    assert_eq!(count_txs(&f.host).await?, 2);

    let receipt_path = format!("/api/v2/bank/statements/attempts/{accept_key}/receipt");
    let (st, read_rec) = send(
        &f.app,
        "GET",
        &receipt_path,
        "reader_refreshed",
        "rec-ro-0001",
        None,
    )
    .await?;
    assert_eq!(st, 200);
    let read_rec = &read_rec["data"];
    assert_eq!(read_rec["addedIds"].as_array().map(Vec::len), Some(2));
    assert_eq!(read_rec["lastConfirmedVersion"], 2);

    // GET /api/v2/bank/statements/attempts/{intent_key} and .../unprocessed on sync and accepted attempts.
    let (st, sync_att) = send(
        &f.app,
        "GET",
        &format!("/api/v2/bank/statements/attempts/{sync_key}"),
        "operator_refreshed",
        "sync-att-read-01",
        None,
    )
    .await?;
    assert_eq!(st, 200, "GET sync attempt failed: {sync_att}");
    assert_eq!(sync_att["data"]["intentKey"], sync_key);
    assert_eq!(sync_att["data"]["status"], "PARSED_AWAITING_REVIEW");
    let (st, sync_unproc) = send(
        &f.app,
        "GET",
        &format!("/api/v2/bank/statements/attempts/{sync_key}/unprocessed"),
        "operator_refreshed",
        "sync-unproc-read",
        None,
    )
    .await?;
    assert_eq!(st, 200, "GET sync unprocessed failed: {sync_unproc}");
    assert!(sync_unproc["data"]["items"].is_array());

    let (st, acc_att) = send(
        &f.app,
        "GET",
        &format!("/api/v2/bank/statements/attempts/{accept_key}"),
        "reader_refreshed",
        "acc-att-read-001",
        None,
    )
    .await?;
    assert_eq!(st, 200, "GET accept attempt failed: {acc_att}");
    assert_eq!(acc_att["data"]["intentKey"], accept_key);
    assert_eq!(acc_att["data"]["lastConfirmedVersion"], 2);
    assert_eq!(acc_att["data"]["counts"]["added"], 2);
    assert_eq!(
        acc_att["data"]["movements"].as_array().map(Vec::len),
        Some(2)
    );
    let (st, acc_unproc) = send(
        &f.app,
        "GET",
        &format!("/api/v2/bank/statements/attempts/{accept_key}/unprocessed"),
        "reader_refreshed",
        "acc-unproc-read1",
        None,
    )
    .await?;
    assert_eq!(st, 200, "GET accept unprocessed failed: {acc_unproc}");
    assert_eq!(acc_unproc["data"]["lastConfirmedVersion"], 2);
    assert!(acc_unproc["data"]["items"].is_array());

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

            // Historical v2 reads and legacy v1 read remain available after rollback
            // (by-intent via owning actor's refreshed session; receipt and v1 list via read-only CFO).
            let (st, _) = send(
                &f.app,
                "GET",
                &by_intent_path,
                "operator_refreshed",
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
            "egressCalls": f.gateway.calls.load(SeqCst),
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
                "gatewayCalls": f.gateway.calls.load(SeqCst),
            })
        );
    }
    Ok(())
}
