//! Signed delivery through the hosted PG command and query adapters.
#![cfg(test)]
#![forbid(unsafe_code)]
use aifina_api::{
    ApiConfig, ApiState,
    workers::finbridge::{FinBridgeTransport, Subscription},
};
use aifina_core::{
    ActorKind, ProblemDetails, TenantCtx, canonicalize_jcs_bytes, canonicalize_jcs_string,
    jcs_sha256_hex,
};
use aifina_ports::{
    BoxFuture, EgressHttpMethod as Method, EgressPort, EgressRequest, EgressResponse,
};
use aifina_store_pg::{PgCommandBus, PgPool, PgSemanticQuery, metadata_database};
use aifina_store_sqlite::adapters::finbridge::{
    fixtures::{
        Case,
        facts::{delivery, signed_payload},
        retained::{member, page, range},
        service,
    },
    service::{INGEST, Service, SignedCollection},
};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

#[path = "../../store-pg/tests/support/finbridge_host.rs"]
mod finbridge_host;
use aifina_store_sqlite::adapters::finbridge::fixtures::Database;
use finbridge_host::{FixtureDb, Host};
use metadata_database as database;
const DB: &str = "settle";
#[path = "finbridge_delivery/collections.rs"]
mod collections;
#[path = "finbridge_delivery/failover.rs"]
mod failover;
#[expect(
    dead_code,
    reason = "This host reuses placement and licensed setup on isolated database clones"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/licensed_bus.rs"]
mod licensed_bus;
#[path = "../../store-pg/tests/support/signed_setup.rs"]
mod signed_setup;
#[path = "finbridge_delivery/wakeup.rs"]
mod wakeup;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
const SIG: &str = "x-axioma-wire-signature";
const DENIED: &str = "aifina.authz.access_denied";
const STORAGE: &str = "aifina.tax.storage_error";
const CONFLICT: &str = "aifina.finbridge.retained_conflict";
const INVALID: &str = "aifina.finbridge.invalid_contract";
const WAIT: Duration = Duration::from_secs(12);

fn signer() -> SigningKey {
    SigningKey::from_bytes(&[13; 32])
}
fn check(e: ProblemDetails, status: u16, code: &str) {
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e:?}");
}

struct Exchange {
    method: Method,
    path: String,
    wire: Value,
    reply: Option<EgressResponse>,
}

#[derive(Default)]
struct Gateway(Mutex<VecDeque<Exchange>>);
impl EgressPort for Gateway {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            let exchange = self
                .0
                .lock()
                .unwrap()
                .pop_front()
                .expect("unscheduled network request");
            assert_eq!(r.method, exchange.method);
            assert_eq!(
                r.target_uri,
                format!("https://subledger.test{}", exchange.path)
            );
            assert_eq!(r.connector_key, "subledger");
            assert_eq!(r.tls_pin_sha256, Some("ab".repeat(32)));
            let signed = signed_payload(&SigningKey::from_bytes(&[1; 32]), 0, &exchange.wire);
            assert_eq!(signed["signature"], r.headers[SIG]);
            assert_eq!(
                r.body_bytes,
                (r.method == Method::Post).then(|| canonicalize_jcs_bytes(&exchange.wire).unwrap())
            );
            exchange.reply.ok_or_else(|| {
                ProblemDetails::from_code("aifina.infra.upstream_unavailable", "ACK response lost")
                    .with_status(503)
            })
        })
    }
}

struct Worker {
    state: Arc<ApiState>,
    sub: Arc<Subscription>,
    svc: Arc<Service>,
    gateway: Arc<Gateway>,
    ctx: TenantCtx,
}
impl Worker {
    fn new(pool: &PgPool, host: &Host) -> TestResult<Self> {
        let owner = &host.ctx;
        let ctx = TenantCtx {
            actor_kind: ActorKind::Service,
            ..owner.clone()
        };
        let router = journal_host::placement(pool, &[&ctx]);
        let admission = Arc::default();
        let bus = finbridge_host::seated_bus::SeatedBus {
            bus: PgCommandBus::new(router.clone(), Arc::clone(&admission)),
            grant: host.bus.grant.clone(),
        };
        let query = PgSemanticQuery::new(router.clone());
        let mut state = ApiState::with_pg_components(
            ApiConfig::default(),
            router,
            admission,
            Arc::new(bus),
            Arc::new(query),
            CancellationToken::new(),
        );
        state.authz.grant_role(
            aifina_authz::UserRoleAssignment {
                id: aifina_core::PrefixedUlid::generate("asn")?.to_string(),
                org_id: ctx.org_id.clone(),
                user_id: ctx.actor_id.to_string(),
                role_id: "builtin.chief_accountant".into(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "owner".into(),
                grant_reason: "subscription".into(),
            },
            aifina_authz::SodGovernanceMode::SoloFasttrack,
        )?;
        let svc = service(&ctx, &signer());
        state
            .wire_verifying_keys
            .extend(svc.source.source.keys.clone());
        let gateway = Arc::new(Gateway::default());
        let transport = FinBridgeTransport::new(
            "https://subledger.test",
            "ab".repeat(32),
            "billing".into(),
            SigningKey::from_bytes(&[1; 32]),
            gateway.clone(),
        )?;
        let sub = Arc::new(Subscription::new(svc.clone(), ctx.clone(), transport, 3)?);
        state.finbridge.push(sub.clone());
        Ok(Self {
            state: Arc::new(state),
            sub,
            svc,
            gateway,
            ctx,
        })
    }
    fn enqueue(&self, method: Method, path: String, wire: Value, reply: Option<Value>) {
        let reply = reply.map(|v| {
            let signed = signed_payload(&signer(), 0, &v);
            EgressResponse {
                status_code: 200,
                body_bytes: canonicalize_jcs_bytes(&v).unwrap(),
                headers: [(SIG.into(), signed["signature"].as_str().unwrap().into())].into(),
            }
        });
        self.gateway.0.lock().unwrap().push_back(Exchange {
            method,
            path,
            wire,
            reply,
        });
    }
    fn envelope(&self, schema: &str) -> Value {
        json!({"schema":schema,"environment":"prod","tenantRef":"tenant","subscriberRef":"accounting",
            "installationRef":self.svc.source.source.installation_ref,"sellerRef":self.svc.source.source.seller_ref})
    }
    fn get(&self, after: i64, facts: &[Value]) {
        let path = aifina_api::workers::finbridge::SellerRoute::default()
            .facts_target(&self.svc.source.source.seller_ref, after, 3)
            .unwrap();
        let mut wire = self.envelope("finbridge.accounting.request.v1");
        wire["method"] = json!("GET");
        wire["target"] = json!(path);
        let mut body = range(&self.svc, after, facts);
        body["facts"] = json!(facts);
        self.enqueue(Method::Get, path, wire, Some(body));
    }
    fn receipt(&self, cursor: i64) -> Value {
        let mut body = self.envelope("finbridge.accounting.ack_receipt.v1");
        body["ackedCursorSeq"] = json!(cursor.to_string());
        body
    }
    fn post(&self, cursor: i64, reply: Option<Value>) {
        let mut wire = self.envelope("finbridge.accounting.ack.v1");
        wire["ackedCursorSeq"] = json!(cursor.to_string());
        self.enqueue(
            Method::Post,
            aifina_api::workers::finbridge::SellerRoute::default()
                .ack_target(&self.svc.source.source.seller_ref)
                .unwrap(),
            wire,
            reply,
        );
    }
    fn ack(&self, cursor: i64) {
        self.post(cursor, Some(self.receipt(cursor)));
    }
    fn queued(&self) -> usize {
        self.gateway.0.lock().unwrap().len()
    }
    async fn tick(&self) -> Result<(), ProblemDetails> {
        timeout(WAIT, self.sub.tick(&self.state))
            .await
            .expect("bounded delivery")
    }
    async fn prefix(&self, expected: (i64, i64, i64)) -> TestResult {
        let p = self
            .svc
            .prefix(self.state.semantic_query.as_ref(), &self.ctx)
            .await?;
        assert_eq!((p.processed, p.pending, p.confirmed), expected);
        Ok(())
    }
    async fn ingest(&self, c: &SignedCollection) -> Result<i64, ProblemDetails> {
        self.svc
            .ingest_collection(self.state.command_bus.as_ref(), &self.ctx, c)
            .await
    }
    async fn direct(&self, proof: Value) -> ProblemDetails {
        self.svc
            .dispatch(self.state.command_bus.as_ref(), &self.ctx, INGEST, proof)
            .await
            .unwrap_err()
    }
}

async fn open(name: &'static str) -> TestResult<(Host, Worker)> {
    let h = Host::fresh(name).await?;
    let w = Worker::new(&h.runtime, &h)?;
    Ok((h, w))
}

async fn restart(h: Host, w: Worker) -> TestResult<(Host, Worker)> {
    drop(w);
    let h = h.reopen().await?;
    let w = Worker::new(&h.runtime, &h)?;
    Ok((h, w))
}

fn facts() -> [Value; 3] {
    [2, 8, 19].map(|cursor| member(&signer(), cursor, false))
}

async fn slot(h: &Host) -> TestResult<(String, String)> {
    let rows = sqlx::query_as(
        "SELECT status,payload FROM sync_inbox WHERE item_type='finbridge.signed_collection'",
    )
    .fetch_all(&h.owner)
    .await?;
    assert_eq!(rows.len(), 1);
    Ok(rows.into_iter().next().unwrap())
}

async fn effects(h: &Host, expected: &[i64]) -> TestResult {
    let rows: Vec<i64>=sqlx::query_scalar("SELECT d.cursor_seq FROM finbridge_delivery d JOIN finbridge_quarantine q ON q.id=d.quarantine_id AND q.cursor_seq=d.cursor_seq WHERE q.status='OPEN' AND q.quarantine_reason_code='UNKNOWN_SCHEMA_VERSION' AND d.outcome='QUARANTINED' ORDER BY 1").fetch_all(&h.owner).await?;
    assert_eq!(rows, expected);
    let counts:(i64,i64,i64)=sqlx::query_as("SELECT (SELECT count(*) FROM finbridge_delivery),(SELECT count(*) FROM finbridge_quarantine),(SELECT count(*) FROM cmd_receipt WHERE command_type='finbridge.ingest')").fetch_one(&h.owner).await?;
    let n = i64::try_from(expected.len())?;
    assert_eq!(counts, (n, n, n));
    Ok(())
}
