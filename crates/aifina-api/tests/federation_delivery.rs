//! Receipt recovery with a deterministic cross-language key corpus.
#![forbid(unsafe_code)]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "../../aifina-bridges/tests/support/launch.rs"]
mod launch;
#[path = "support/licensed_bus.rs"]
mod licensed_bus;
#[path = "support/seat.rs"]
mod seat;
use aifina_store_pg::licensing::seat_lease_repo::with_seat_grant;

#[path = "support/sibling_host.rs"]
mod sibling_host;

use aifina_api::{
    ApiState, build_router,
    wire::{JtiReplayStore, WireSignatureInput, verify_axioma_wire_signature},
};
use aifina_bridges::sibling::saga::{Step, Subject};
use aifina_core::{
    CommandReceiptId, DocumentId, SessionId, TenantCtx, canonicalize_jcs_bytes, jcs_sha256_hex,
};
use aifina_ports::{CommandBus, CommandEnvelope, scenario::Direction};
use aifina_store_pg::{self as pg, TenantPrologueCtx, metadata_database as database};
use aifina_store_sqlite::adapters::scenario::sibling;
use aifina_testkit::TestPg19;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request},
};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, OnceLock},
};
use tower::ServiceExt;

type Error = Box<dyn std::error::Error>;
type Result<T = ()> = std::result::Result<T, Error>;
const DB: &str = "federation_delivery";
const ORG: &str = "org_01J00000000000000000000001";
const NOW: i64 = 1_800_000_000;
const DEAL: &str = "01963a80-7c10-7000-8000-0000000000da";
const SEED: u64 = 0x0011_2233_4455;
const VECTOR: &str = include_str!(
    "../../../tools/statutory_harness/fixtures/JCS-AGENTOOLS-SCENARIO-STEP-KEY-010.json"
);

// Restrict the variable part to a fixed-width hex suffix. The first run is the statutory vector.
fn corpus() -> Result<Vec<Step>> {
    let v: Value = serde_json::from_str(VECTOR)?;
    let tuple = &v["commands"][0]["facts"]["stepKeyTuple"];
    let mut keys = Vec::new();
    let mut steps = Vec::new();
    for suffix in SEED..SEED + 500 {
        let run = format!("019afe12-8b40-7d10-9a11-{suffix:012x}");
        let step: Step =
            serde_json::from_value(json!({"run_id":run,"scenario_id":tuple["scenario_id"],
            "step_id":tuple["step_id"],"steps":[tuple["step_id"]],"payload":{"dealUuid":DEAL}}))?;
        keys.extend([
            step.key(Direction::Execute)?,
            step.key(Direction::Compensate)?,
        ]);
        steps.push(step);
    }
    assert_eq!(
        keys[0],
        v["expected_registers"]["expectedPrefixedIdempotencyKey"]
    );
    if let Some(path) = std::env::var_os("AIFINA_EXTERNAL_STEP_KEYS") {
        let external: Vec<String> = serde_json::from_slice(&std::fs::read(path)?)?;
        assert_eq!(external.len(), 1000);
        for (i, key) in keys.iter().enumerate() {
            assert_eq!(
                key,
                &external[i],
                "seed={SEED:x} {:?} phase={}",
                steps[i / 2],
                ["execute", "compensate"][i % 2]
            );
        }
    }
    // PHP CLI SHA-256 of the JSON list, alternating execute/compensate for each run.
    assert_eq!(
        jcs_sha256_hex(&keys)?,
        "33649ba8497e6430841f8bd71143d1c35f69804c796a4e47e599e6c8ac6c6755"
    );
    Ok(steps)
}

fn subject() -> Subject {
    Subject {
        external_system: "EXT_DEALS".into(),
        subject_id: "01963a80-7c10-7000-8000-998877665544".into(),
        sibling_policy_epoch: 19,
    }
}

enum Host<'a> {
    Http(&'a Router),
    Postgres(&'a pg::PgCommandBus, &'a TenantCtx),
}
struct Receipt {
    id: CommandReceiptId,
    draft: DocumentId,
    bytes: Vec<u8>,
}
impl Host<'_> {
    async fn dispatch(&self, step: &Step, undo: bool, retry: bool) -> Result<Receipt> {
        let cmd = if undo {
            sibling::COMPENSATE
        } else {
            sibling::STEP
        };
        let key = step.key(if undo {
            Direction::Compensate
        } else {
            Direction::Execute
        })?;
        let (id, data, replayed) = match self {
            Host::Http(app) => {
                let (kid, seed) = if retry { ("new", 8) } else { ("old", 7) };
                let claims = launch::claims(CommandReceiptId::generate().as_str(), NOW);
                let token = launch::sign(kid, seed, &claims)?;
                let path = if undo {
                    "/api/v1/seams/sibling/sagas/compensate"
                } else {
                    "/api/v1/seams/sibling/sagas/step"
                };
                let req = Request::post(path)
                    .header("X-Sibling-Token", token)
                    .header("Content-Type", "application/json")
                    .header("Idempotency-Key", key)
                    .body(Body::from(canonicalize_jcs_bytes(step)?))?;
                let (parts, body) = (*app).clone().oneshot(req).await?.into_parts();
                let bytes = to_bytes(body, 65536).await?;
                let response: Value = serde_json::from_slice(&bytes)?;
                assert_eq!(parts.status, 200, "seed={SEED:x} {step:?} {cmd} {response}");
                assert_eq!(canonicalize_jcs_bytes(&response)?, bytes.as_ref());
                assert_eq!(
                    parts.headers["X-Idempotency-Replayed"],
                    if retry { "true" } else { "false" }
                );
                let meta = &response["meta"];
                (
                    CommandReceiptId::parse(meta["cmdReceiptId"].as_str().ok_or("receipt")?)?,
                    response["data"].to_owned(),
                    meta["idempotencyReplayed"].as_bool().ok_or("replay")?,
                )
            }
            Host::Postgres(bus, c) => {
                let mut ctx = (*c).clone();
                ctx.session_id = SessionId::generate();
                ctx.correlation_id = CommandReceiptId::generate();
                let envelope = CommandEnvelope {
                    command_key: cmd.into(),
                    idempotency_key: key,
                    payload: json!(step),
                };
                let r = sibling::admitted(subject(), bus.dispatch(&ctx, envelope))
                    .await
                    .map_err(|e| format!("seed={SEED:x} {step:?} {cmd}: {e:?}"))?;
                (r.cmd_receipt_id, r.data, r.idempotency_replayed)
            }
        };
        assert_eq!(replayed, retry, "{step:?}");
        assert_eq!(
            data["status"],
            if undo { "reversed" } else { "executed" },
            "{step:?}"
        );
        let draft = DocumentId::parse(data["draftId"].as_str().ok_or("draft")?)?;
        let bytes = canonicalize_jcs_bytes(&json!({"cmdReceiptId":id,"data":data}))?;
        Ok(Receipt { id, draft, bytes })
    }
}

// Sign the canonical receipt projection, excluding per-request metadata. A lost
// push is recovered by re-requesting the same step after session rotation.
fn deliver(receipt: &Receipt, seen: &mut BTreeMap<String, String>, retry: bool) -> Result {
    verify_delivery("/receipts", &receipt.bytes)?;
    let body: Value = serde_json::from_slice(&receipt.bytes)?;
    let id = body["cmdReceiptId"].as_str().ok_or("missing id")?;
    let hash = jcs_sha256_hex(&body)?;
    if retry {
        assert_eq!(seen.get(id), Some(&hash));
    } else {
        assert!(seen.insert(id.to_owned(), hash).is_none());
    }
    Ok(())
}

fn verify_delivery(target: &str, bytes: &[u8]) -> Result {
    let key = SigningKey::from_bytes(&[18; 32]);
    let nonce = CommandReceiptId::generate();
    let input = WireSignatureInput {
        method: "POST",
        target,
        timestamp_secs: NOW,
        nonce: nonce.as_str(),
        jcs_body: bytes,
    };
    let mut headers = HeaderMap::new();
    headers.insert(
        "X-Axioma-Wire-Signature",
        input.header_value("sender", &key).parse()?,
    );
    let keys = [("sender".into(), key.verifying_key())].into();
    let store = JtiReplayStore::default();
    let verify = |body: &[u8]| {
        verify_axioma_wire_signature(&headers, "POST", target, body, &keys, &store, NOW)
    };
    let reject = |body: &[u8]| -> Result {
        let err = verify(body)
            .err()
            .ok_or("unexpected signature acceptance")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (401, "aifina.auth.unauthenticated")
        );
        Ok(())
    };
    reject(b"{}")?;
    assert_eq!(verify(bytes)?, "sender");
    reject(bytes)?;
    Ok(())
}

type Effects = BTreeMap<String, String>;
async fn exercise(host: Host<'_>) -> Result<Effects> {
    let mut effects = Effects::new();
    let mut seen = BTreeMap::new();
    for (i, step) in corpus()?.iter().enumerate() {
        let mut draft = None;
        for undo in [false, true].into_iter().take(1 + i % 2) {
            let first = host.dispatch(step, undo, false).await?;
            let pushed = i % 3 != 0;
            if pushed {
                deliver(&first, &mut seen, false)?;
            }
            let recovered = host.dispatch(step, undo, true).await?;
            assert_eq!(first.id, recovered.id, "{step:?}");
            assert_eq!(first.draft, recovered.draft, "{step:?}");
            if let Some(id) = draft {
                assert_eq!(id, recovered.draft, "{step:?}");
            }
            deliver(&recovered, &mut seen, pushed)?;
            draft = Some(recovered.draft);
        }
        let status = ["PENDING_CHIEF_ACCOUNTANT:1", "VOIDED_BY_SAGA:2"][i % 2];
        let value = format!("{}:{status}:none", draft.ok_or("no draft")?);
        assert!(
            effects
                .insert(step.key(Direction::Execute)?, value)
                .is_none()
        );
    }
    assert_eq!(seen.len(), 750);
    Ok(effects)
}

const EFFECTS: &str = "SELECT deal_fingerprint,id||':'||status||':'||revision||':'||COALESCE(journal_entry_id,'none') FROM doc_draft_entry WHERE org_id=$1 ORDER BY deal_fingerprint";
#[tokio::test]
async fn signed_session_recovery() -> Result {
    let mut state = ApiState::new(Default::default(), Default::default());
    let (_dir, host) = sibling_host::configure(&mut state).await?;
    state.set_clock_override_epoch_secs(Some(NOW));
    for (kid, seed) in [("old", 7), ("new", 8)] {
        state.sibling_verifying_keys.insert(
            kid.into(),
            SigningKey::from_bytes(&[seed; 32]).verifying_key(),
        );
    }
    state.authz.with_lock(|s| {
        s.direction_scopes.insert(
            (ORG.into(), "usr_01J00000000000000000000001".into()),
            vec!["dir_00000000000000000000000006".into()],
        );
        Ok(())
    })?;
    let tx = host.begin_immediate_write().await?;
    tx.conn()?.execute_batch(
        &include_str!("../../aifina-testkit/fixtures/primary_document/seed.sql")
            .replace("{org}", ORG),
    )?;
    tx.commit()?;
    let app = build_router(Arc::new(state));
    let token = launch::sign("old", 7, &launch::claims("expired-launch", NOW - 51))?;
    let response = app
        .clone()
        .oneshot(
            Request::get("/api/v1/org/current")
                .header("X-Sibling-Token", token)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), 401);
    let p: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65536).await?)?;
    assert_eq!(p["code"], "axioma.auth.unauthenticated");
    assert_eq!(p["status"], 401);
    missed_invoice(&app, &host).await?;
    let expected = exercise(Host::Http(&app)).await?;
    let tx = host.begin_immediate_write().await?;
    let rows = tx
        .conn()?
        .prepare(EFFECTS)?
        .query_map([ORG], |r| r.try_into())?
        .collect::<rusqlite::Result<Vec<(String, String)>>>()?;
    assert_eq!(rows, expected.into_iter().collect::<Vec<_>>());
    Ok(())
}
#[tokio::test]
async fn postgres_receipt_recovery() -> Result {
    static SERVER: OnceLock<std::result::Result<TestPg19, String>> = OnceLock::new();
    let server = SERVER
        .get_or_init(|| TestPg19::start("metadata", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let c = journal_host::ctx();
    let admin = journal_host::initialize(server, &[&c]).await?;
    let scope = TenantPrologueCtx::from_verified_tenant_ctx(&c, 1, false)?;
    let mut tx = pg::begin_write_tx(&admin, &scope).await?;
    sqlx::query("INSERT INTO ext_identity_link (id,org_id,external_system,entity_kind,external_id,internal_id,created_at,valid_from)
 VALUES ('ext_01J00000000000000000000005',$1,'EXT_DEALS','deal',$2,'dir_00000000000000000000000006',1,1)")
        .bind(c.org_id.as_str()).bind(DEAL).execute(tx.conn()).await?;
    tx.commit().await?;
    admin.close().await;
    let (pool, bus, reads) = journal_host::open(server, &[&c]).await?;
    let bus = licensed_bus::licensed_bus(bus, journal_host::placement(&pool, &[&c]))?;
    licensed_bus::activate_license(&bus, &c, 1).await?;
    let grant = seat::acquire(&bus, &c).await?;
    let expected = with_seat_grant(Some(grant), exercise(Host::Postgres(&bus, &c))).await?;
    let mut tx = pg::begin_read_tx(&pool, &scope).await?;
    let rows: Vec<(String, String)> = sqlx::query_as(EFFECTS)
        .bind(c.org_id.as_str())
        .fetch_all(tx.conn())
        .await?;
    assert_eq!(rows, expected.into_iter().collect::<Vec<_>>());
    drop(tx);
    let view = sibling::admitted(
        subject(),
        journal_host::query(&reads, &c, sibling::SETTLEMENT, json!({"dealUuid":DEAL})),
    )
    .await?;
    assert_eq!(view, json!({"invoices":[],"paymentEvents":[]}));
    pool.close().await;
    Ok(())
}

// Simulate a closed tab. Pull before the outbox is delivered, then consume
// the late signed event by document identity without duplicating the row.
async fn missed_invoice(
    app: &Router,
    host: &aifina_store_sqlite::standalone_db_opener::SqliteLifecycleHost,
) -> Result {
    use aifina_store_sqlite::{
        adapters::ru_regimes::SqliteAusnOutboxRelay, engines::regimes::AusnOutboxRelayStore,
    };
    const ID: &str = "doc_00000000000000000000000001";
    let path = format!("/api/v1/seams/sibling/deals/{DEAL}/invoices");
    let send = async |req: axum::http::request::Builder,
                      body: Body,
                      token: &str,
                      status: u16|
           -> Result<Value> {
        let req = req
            .header("X-Sibling-Token", token)
            .header("Content-Type", "application/json")
            .body(body)?;
        let (parts, body) = app.clone().oneshot(req).await?.into_parts();
        let data: Value = serde_json::from_slice(&to_bytes(body, 65536).await?)?;
        assert_eq!(parts.status, status, "{data}");
        Ok(data)
    };
    let form: Value = serde_json::from_str(include_str!(
        "../../aifina-testkit/fixtures/primary_document/create.json"
    ))?;
    let old = launch::sign("old", 7, &launch::claims("invoice-before-close", NOW))?;
    let created = send(
        Request::post(&path).header("Idempotency-Key", "invoice-before-close"),
        Body::from(canonicalize_jcs_bytes(&form)?),
        &old,
        201,
    )
    .await?;
    assert_eq!(created["data"]["invoiceId"], ID);
    let replay = send(Request::get(&path), Body::empty(), &old, 401).await?;
    assert_eq!(replay["code"], "axioma.auth.sibling_token_replayed");
    assert_eq!(replay["status"], 401);
    let new = launch::sign("new", 8, &launch::claims("invoice-after-close", NOW))?;
    let pulled = send(Request::get(&path), Body::empty(), &new, 200).await?;
    let rows = pulled["data"]["invoices"].as_array().ok_or("register")?;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["invoiceId"], ID);
    assert_eq!(row["kind"], "UPD_503");
    assert_eq!(row["status"], "DRAFT");
    assert_eq!(row["totalGross"], json!({"minor":"14884","currency":"RUB"}));
    assert_eq!(row["vat"], json!({"minor":"2684","currency":"RUB"}));
    let org = aifina_core::OrgId::parse(ORG)?;
    let events = host
        .with_reader(move |conn| {
            use futures_util::FutureExt;
            Ok(SqliteAusnOutboxRelay::new(conn)
                .load_pending_events(&org, "sibling.deal.create_invoice")
                .now_or_never())
        })
        .await?
        .ok_or("SQLite read yielded")??;
    let [event] = events.as_slice() else {
        return Err("expected one invoice event".into());
    };
    let bytes = event.payload_jcs.as_bytes();
    verify_delivery("/invoices", bytes)?;
    let event: Value = serde_json::from_slice(bytes)?;
    let id = event["invoiceId"]
        .as_str()
        .or_else(|| event["document"]["header"]["id"].as_str())
        .ok_or("event id")?;
    assert_eq!(id, ID);
    let fresh = launch::sign("new", 8, &launch::claims("after-late-event", NOW))?;
    let refreshed = send(Request::get(&path), Body::empty(), &fresh, 200).await?;
    let [only] = refreshed["data"]["invoices"]
        .as_array()
        .ok_or("late register")?
        .as_slice()
    else {
        return Err("expected exactly one invoice after late delivery".into());
    };
    assert_eq!(only["invoiceId"], ID);
    assert_eq!(only["paid"], json!({"minor":"0","currency":"RUB"}));
    Ok(())
}
