//! Exercise the full HTTP pipeline against the same SQLite transactions as the native bridge.
use super::{bank_connections::QR, bank_runtime::BankRuntime};
use crate::{ApiConfig, ApiState, BearerSession, build_router};
use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
use axum::{Router, body::Body, http::Request};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use http_body_util::BodyExt;
use aifina_core::{
    ActorId, ActorKind, OrgId, PaymentId, SessionId, TenantCtx, TenantId, canonicalize_jcs_bytes,
};
use aifina_ports::*;
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock, RwLock};
use aifina_store_sqlite::engines::bank::{proxyma::Proxyma, webhook_verifier::Notice};
use aifina_store_sqlite::{
    adapters::tax,
    local_authority_anchor::{AuthoritySealPayload, LocalAuthorityAnchor},
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
    treasury::SqliteBankStore,
};
use tower::ServiceExt;
use aifina_treasury::sync_worker::*;
use zeroize::Zeroizing;
type Error = Box<dyn std::error::Error>;

struct Local(Arc<SqliteLifecycleHost>, OnceLock<TenantCtx>);
impl CommandBus for Local {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, aifina_core::ProblemDetails>> {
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
            Ok(CommandReceipt {
                cmd_receipt_id: ctx.correlation_id.clone(),
                idempotency_replayed: false,
                status_code: 202,
                data: serde_json::from_str(&raw).expect("receipt"),
            })
        })
    }
}
impl SemanticQuery for Local {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, aifina_core::ProblemDetails>> {
        Box::pin(async move {
            self.1.get_or_init(|| ctx.clone());
            let c = ctx.clone();
            self.0
                .with_reader(move |db| Ok(tax::query(db, &c, &q.view_key, &q.filters, 1)))
                .await
                .expect("reader")
        })
    }
}
#[derive(Default)]
struct Gateway(
    std::sync::atomic::AtomicUsize,
    std::sync::atomic::AtomicUsize,
);
impl EgressPort for Gateway {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, aifina_core::ProblemDetails>> {
        Box::pin(async move {
            let body: Value =
                serde_json::from_slice(r.body_bytes.as_deref().expect("body")).expect("JCS");
            let reply = match body["operation"].as_str() {
                Some("draft.upload") => {
                    self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    assert!(r.enforce_draft_only_payload_guard);
                    assert_eq!(
                        r.headers.get("Idempotency-Key"),
                        body["data"]["orderId"].as_str().map(str::to_owned).as_ref()
                    );
                    assert_eq!(body["data"]["102"], "0");
                    assert_eq!(body["data"]["status"], "for-sign");
                    json!({"bankDraftId":"external-17","bankSignoffUrl":"https://bank.test/drafts/17","bankStatus":"for-sign","uploadedAtEpochSeconds":1234})
                }
                Some("qr.register") => {
                    json!({"amount":body["data"]["amount"],"qrcId":"Q17","payloadUrl":"https://qr.nspk.ru/Q17","expiresAtEpochSeconds":4_000_000_000_i64})
                }
                Some("statement.fetch") => {
                    self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    json!({
                        "account20": body["data"].get("account20").unwrap_or(&json!("12345678901234567890")),
                        "period": body["data"].get("period").unwrap_or(&json!({"start":"2026-04-14","end":"2026-04-14"})),
                        "entries":[{"externalEntryId":"posted-17","status":"POSTED_SETTLED","bookingDate":"2026-04-14",
                        "amount":{"minor":"215","currency":"RUB"},"isCredit":true,"counterpartyInn":"321","counterpartyName":"Supplier",
                        "purpose":"Invoice 17","occurrenceSeq":0}]
                    })
                }
                _ => {
                    return Err(aifina_core::ProblemDetails::from_code(
                        "aifina.bank.ambiguous",
                        "no acknowledgement",
                    ));
                }
            };
            Ok(EgressResponse {
                status_code: 200,
                headers: Default::default(),
                body_bytes: canonicalize_jcs_bytes(&reply).expect("JCS"),
            })
        })
    }
}

async fn call(
    app: &Router,
    path: &str,
    body: Option<&Value>,
    sig: &str,
) -> Result<(u16, Vec<u8>), Error> {
    call_with_key(app, path, body, sig, "bank-registration-0001").await
}

async fn call_with_key(
    app: &Router,
    path: &str,
    body: Option<&Value>,
    sig: &str,
    key: &str,
) -> Result<(u16, Vec<u8>), Error> {
    let builder = if body.is_some() {
        Request::post(path)
    } else {
        Request::get(path)
    };
    let request = builder
        .header("Authorization", "Bearer operator")
        .header("Idempotency-Key", key)
        .header("X-Proxyma-Signature", sig)
        .header("Content-Type", "application/json")
        .body(Body::from(
            body.map(canonicalize_jcs_bytes)
                .transpose()?
                .unwrap_or_default(),
        ))?;
    let r = app.clone().oneshot(request).await?;
    Ok((
        r.status().as_u16(),
        r.into_body().collect().await?.to_bytes().to_vec(),
    ))
}

async fn wait_for(host: &SqliteLifecycleHost, sql: &'static str) -> Result<(), Error> {
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let value = host
                .with_reader(move |db| {
                    Ok(db
                        .query_row(sql, [], |r| r.get::<_, i64>(0))
                        .expect("projection"))
                })
                .await
                .expect("reader");
            if value == 1 {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await?;
    Ok(())
}

fn install_journal_tables(db: &aifina_store_sqlite::rusqlite::Connection) -> Result<(), Error> {
    // Use the shipped definitions, including the journal and draft constraints.
    let baseline =
        include_str!("../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql");
    for name in [
        "ref_currency",
        "fin_account",
        "fin_account_version",
        "fin_journal_entry",
        "fin_journal_line",
        "fin_entry_seal",
        "doc_draft_entry",
        "fin_period_lock",
        "info_register_version",
    ] {
        let prefix = format!("CREATE TABLE IF NOT EXISTS {name} (");
        let body = baseline
            .split_once(&prefix)
            .expect("generated table")
            .1
            .split_once(") STRICT;")
            .expect("STRICT")
            .0;
        db.execute_batch(&format!("{prefix}{body}) STRICT;"))?;
    }
    Ok(())
}

struct BankFixture {
    _dir: tempfile::TempDir,
    app: Router,
    host: Arc<SqliteLifecycleHost>,
    local: Arc<Local>,
    store: Arc<SqliteBankStore>,
    sk: SigningKey,
    org: OrgId,
    conn: PaymentId,
    account: PaymentId,
    state: Arc<ApiState>,
    gateway: Arc<Gateway>,
}
async fn setup() -> Result<BankFixture, Error> {
    setup_for(false).await
}
async fn setup_for(payment: bool) -> Result<BankFixture, Error> {
    setup_schema(payment, false).await
}
async fn setup_schema(payment: bool, acquiring: bool) -> Result<BankFixture, Error> {
    setup_with_provider(
        payment,
        acquiring,
        "tochka",
        SigningKey::from_bytes(&[9; 32]),
    )
    .await
}
async fn setup_with_provider(
    payment: bool,
    acquiring: bool,
    provider: &str,
    sk: SigningKey,
) -> Result<BankFixture, Error> {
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
    db.execute_batch("CREATE TABLE _aifina_authority_state(id INTEGER PRIMARY KEY,writer_epoch INTEGER,active_lineage_id TEXT) STRICT;
        INSERT INTO _aifina_authority_state VALUES(1,1,'local');")?;
    if acquiring {
        acquiring::install(db, &org, &tenant)?;
    } else {
        db.execute_batch("CREATE TABLE core_organization(id TEXT PRIMARY KEY,tenant_account_id TEXT,settings TEXT NOT NULL DEFAULT '{}') STRICT;
        CREATE TABLE sync_outbox(org_id TEXT,id TEXT,created_at INTEGER,idempotency_key TEXT,item_type TEXT,aggregate_id TEXT,logical_version INTEGER,payload TEXT,policy TEXT,status TEXT,attempt_count INTEGER) STRICT;")?;
        db.execute(
            "INSERT INTO core_organization(id,tenant_account_id) VALUES(?1,?2)",
            [org.as_str(), tenant.as_str()],
        )?;
    }
    tax::migrate(db)?;
    db.execute("INSERT INTO bnk_connection(id,org_id,provider_code,proxyma_secret_ref,expires_at_ms) VALUES(?1,?2,?3,'sec_01J00000000000000000000001',4000000000000)",[conn.as_str(),org.as_str(),provider])?;
    db.execute(
        "INSERT INTO bnk_account VALUES(?1,?2,?3,'12345678901234567890','123456789','RUB')",
        [account.as_str(), org.as_str(), conn.as_str()],
    )?;
    tx.commit()?;
    let mut state = ApiState::new(ApiConfig::default(), Default::default());
    let store = Arc::new(SqliteBankStore(host.clone(), Arc::new(RwLock::new(seal))));
    let mut keys = aifina_licensing::TrustedKeyRing::empty();
    keys.insert(provider, sk.verifying_key());
    let gateway = Arc::new(Gateway::default());
    state.bank = Some(Arc::new(BankRuntime {
        payment_mfa_keys: {
            let mut issuers = aifina_licensing::TrustedKeyRing::empty();
            issuers.insert("operator-mfa", sk.verifying_key());
            issuers
        },
        preflight_dir: dir.path().join("preflight"),
        keys,
        invalid_webhook_signatures: Default::default(),
        store: store.clone(),
        transport: Arc::new(Proxyma {
            egress: gateway.clone(),
            endpoint: "https://bank.test/proxyma".into(),
            pin: "00".repeat(32),
        }),
    }));
    let local = Arc::new(Local(host.clone(), OnceLock::new()));
    state.command_bus = if payment {
        Arc::new(crate::authz_cqrs::AuthzCommandBus::new(
            local.clone(),
            state.authz.clone(),
            None,
            Arc::new(|| jiff::Timestamp::now().as_second()),
        ))
    } else {
        local.clone()
    };
    state.semantic_query = local.clone();
    let role = PersonaId::BankTreasuryOperator;
    let session = BearerSession {
        org_id: org.clone(),
        tenant_id: tenant,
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
            id: "fixture".into(),
            org_id: org.clone(),
            user_id: session.actor_id.to_string(),
            role_id: role.builtin_role_key().into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "bank smoke".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    state.register_bearer_session("operator", session);
    let state = Arc::new(state);
    let app = build_router(state.clone());
    Ok(BankFixture {
        _dir: dir,
        app,
        host,
        local,
        store,
        sk,
        org,
        conn,
        account,
        state,
        gateway,
    })
}

#[tokio::test]
async fn bank_smoke_router_queue_ticket_webhook_and_refresh_cas() -> Result<(), Error> {
    let BankFixture {
        _dir,
        app,
        host,
        local,
        store,
        sk,
        org,
        conn,
        account,
        ..
    } = setup().await?;
    let draft_path = format!("/api/v1/bank/payment-orders/{account}/push-draft");
    assert_eq!(call(&app, &draft_path, Some(&json!({})), "").await?.0, 403);
    let (status, raw) = call(&app, "/api/v1/bank/connections", None, "").await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    assert_eq!(
        serde_json::from_slice::<Value>(&raw)?["data"],
        json!([{"id":conn,"provider":"tochka"}])
    );
    let ctx = local.1.get().expect("authenticated query context");
    let qr = json!({"accountId":account,"amount":{"minor":"215","currency":"RUB"},"paymentPurpose":"Invoice 17","ttlSeconds":300});
    let receipt = call(&app, QR, Some(&qr), "").await?;
    assert_eq!(receipt.0, 202, "{}", String::from_utf8_lossy(&receipt.1));
    assert_eq!(receipt, call(&app, QR, Some(&qr), "").await?);
    wait_for(&host,"SELECT count(*) FROM bnk_sbp_qr WHERE qrc_id='Q17' AND currency_code='RUB' AND amount_minor=215").await?;
    let tx = host.begin_immediate_write().await?;
    tx.conn()?
        .execute("UPDATE bnk_connection SET expires_at_ms=0", [])?;
    tx.commit()?;
    let n = Notice {
        org_id: org,
        connection_id: conn.clone(),
        provider: "tochka".into(),
        event_id: "statement-17".into(),
    };
    let event = json!({"connectionId":conn,"eventId":n.event_id});
    let sig = URL_SAFE_NO_PAD.encode(sk.sign(&canonicalize_jcs_bytes(&n)?).to_bytes());
    let path = "/api/v1/webhooks/bank/tochka";
    let notice = call(&app, path, Some(&event), &sig).await?;
    assert_eq!(notice.0, 202, "{}", String::from_utf8_lossy(&notice.1));
    assert_eq!(notice, call(&app, path, Some(&event), &sig).await?);
    let (status, body) = call(&app, path, Some(&event), "bad").await?;
    assert_eq!(status, 401);
    let error = serde_json::from_slice::<Value>(&body)?;
    assert_eq!(error["code"], "aifina.auth.unauthenticated");
    // The test transport lost the refresh acknowledgement. Its persistent lease blocks a second call.
    wait_for(&host, "SELECT refresh_pending FROM bnk_connection").await?;
    let tx = host.begin_immediate_write().await?;
    let sql = "SELECT refresh_job_id, refresh_lease_until_ms FROM bnk_connection";
    let (job, until): (String, i64) = tx
        .conn()?
        .query_row(sql, [], |r| Ok((r.get(0)?, r.get(1)?)))?;
    tx.commit()?;
    let now = until - 1;
    assert!(matches!(
        store.apply(ctx, Transition::Claim(n.key()?), now).await?,
        Progress::Idle
    ));
    let mut w = Reservation {
        dispatch_fence: 0,
        job: PaymentId::generate(),
        connection: conn,
        provider: "tochka".into(),
        credential: "sec_01J00000000000000000000001".to_string().try_into()?,
        lease: aifina_treasury::RefreshLease {
            expected_generation: 0,
            fencing_token_seq: 1,
        },
        operation: Operation::Refresh,
    };
    let rotated = Reply::Rotated(Rotation {
        new_secret_ref: "sec_01J00000000000000000000002".to_string().try_into()?,
        expires_at_ms: 4_000_000_000_000,
    });
    let ack = |w| store.apply(ctx, Transition::Complete(Box::new(w), rotated.clone()), now);
    assert!(matches!(ack(w.clone()).await?, Progress::Idle));
    w.job = job.parse()?;
    w.lease.fencing_token_seq = 0;
    assert!(matches!(ack(w.clone()).await?, Progress::Idle));
    w.lease.fencing_token_seq = 1;
    assert!(matches!(ack(w.clone()).await?, Progress::Applied));
    assert!(matches!(ack(w).await?, Progress::Idle));
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let jobs: i64 = db.query_row("SELECT count(*) FROM bnk_sync_job", [], |r| r.get(0))?;
    assert_eq!(jobs, 2);
    assert_eq!(db.query_row("SELECT token_generation FROM bnk_connection WHERE refresh_pending=0 AND proxyma_secret_ref='sec_01J00000000000000000000002'",[],|r|r.get::<_,i64>(0))?,1);
    Ok(())
}

#[path = "acquiring_smoke.rs"]
mod acquiring;
#[path = "bank_notifications.rs"]
mod notifications;
#[path = "payment_order_handoff_tests.rs"]
mod payment_order_handoff;
#[path = "payment_order_status_tests.rs"]
mod payment_order_status;
#[path = "payment_order_smoke.rs"]
mod payment_orders;
#[path = "statement_smoke.rs"]
mod statements;
#[path = "treasury_smoke.rs"]
mod treasury;
#[path = "treasury_review_tests.rs"]
mod treasury_review;

#[path = "edo_smoke.rs"]
mod edo;
#[path = "edo/delivery_queue_tests.rs"]
mod edo_delivery_queue;
#[path = "forecast_smoke.rs"]
mod forecast;
#[path = "owner_insights_smoke.rs"]
mod owner_insights;
#[path = "primary_doc_smoke.rs"]
mod primary_docs;
#[path = "ukep/confirmation_receipt_tests.rs"]
mod ukep_confirmation;
#[path = "ukep/prepare_intent_tests.rs"]
mod ukep_intent;
