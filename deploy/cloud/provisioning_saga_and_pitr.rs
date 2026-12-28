//! Signed host HTTP entrypoint, PG19 recovery and Caddy on a private Docker network.
mod deploy_identifiers;
mod recovery;
use erp_sdk_core::{PrefixedUlid, TenantCtx, canonicalize_jcs_bytes, jcs_sha256_hex};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey};
use aifina_host_deployer::router;
use aifina_licensing::{PlaneAState, TrustedKeyRing, verify_installed_axlic};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{os::unix::fs::MetadataExt, process::Command, sync::OnceLock};
use aifina_store_pg::{
    apply_control_plane_migrations,
    licensing::state_cp::{CpApplyEnvelopeOutcome, apply_envelope_to_cp},
    metadata_database::{apply_dp_ddl, seed_pg_org_and_accounts},
};
use aifina_store_sqlite::rusqlite;
use aifina_testkit::{
    TestPg19, human_ctx,
    license::{signed_license_for_account, test_signing_key},
};
use tower::ServiceExt;

type Res<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();
const KEY_ID: &str = "axioma-lic-ed25519-2026-q4";
const NOW: i64 = 1_780_000_000;
const CADDY: &str = "caddy@sha256:003a97808e781aa9f7e75cc2f43d34d461099031faf5e20faefb9f61126836f0";

fn docker(args: &[&str]) -> Res<String> {
    let out = Command::new("docker").args(args).output()?;
    if !out.status.success() {
        let message = [out.stderr, out.stdout].concat();
        return Err(String::from_utf8_lossy(&message).into_owned().into());
    }
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}
fn server() -> Res<&'static TestPg19> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../deploy/cloud");
    let file = format!("{dir}/Containerfile.postgres");
    let image = "dedicated-postgres:19";
    docker(&["build", "-q", "-f", &file, "-t", image, dir])?;
    let settings = [
        "archive_mode=on",
        "archive_command=pgbackrest --stanza=dedicated archive-push %p",
    ];
    let pg = PG.get_or_init(|| {
        TestPg19::start_recovery_image("dedicated", "control", "testpw", image, &settings)
    });
    Ok(pg.as_ref().map_err(String::to_owned)?)
}

fn license_keys() -> TrustedKeyRing {
    let mut keys = TrustedKeyRing::empty();
    keys.insert(KEY_ID, test_signing_key().verifying_key());
    keys
}
async fn activate(cp: &PgPool, tenant: &str, seq: i64) -> Res<String> {
    let raw = signed_license_for_account(&test_signing_key(), tenant, seq, "2029-12-31T23:59:59Z")?;
    // Switch plans on renewal. Existing holds retain the original tariff.
    let mut payload = serde_json::from_str::<Value>(&raw)?["envelope"]["payload"].take();
    let plan = if seq == 1 {
        "addon:ai_subscription"
    } else {
        "addon:ai_metered"
    };
    payload["planeCTariffler"]["activeSlots"] = json!(["app:accounting", plan]);
    payload["planeCTariffler"]["tarifflerPolicyEpoch"] = json!(seq);
    let envelope = aifina_licensing::axlic_issuer::sign_payload_value_as_axlic(
        KEY_ID,
        &test_signing_key(),
        &payload,
        &license_keys(),
    )?
    .envelope_jcs;
    let license = verify_installed_axlic(&envelope, &license_keys(), None)?;
    let result = apply_envelope_to_cp(cp, &license, PlaneAState::Valid, NOW, NOW).await?;
    assert_eq!(
        result,
        CpApplyEnvelopeOutcome::AcceptedAdvance { envelope_seq: seq }
    );
    Ok(license.payload_sha256_hex)
}

struct Stack {
    net: String,
    dir: tempfile::TempDir,
    inst: String,
}
impl Drop for Stack {
    fn drop(&mut self) {
        let prefix = format!("sample-{}", self.inst.to_lowercase().replace('_', "-"));
        for i in [1, 2] {
            let _ = docker(&["rm", "-fv", &format!("{prefix}-{i}")]);
        }
        let _ = docker(&["rm", "-fv", &self.net]);
        let _ = docker(&["network", "rm", &self.net]);
    }
}
impl Stack {
    fn start(pg: &TestPg19) -> Res<Self> {
        let inst = PrefixedUlid::generate("inst")?.to_string();
        let net = format!("edge-{}", inst.to_lowercase());
        docker(&["network", "create", &net])?;
        let stack = Self {
            net,
            inst,
            dir: tempfile::tempdir()?,
        };
        let path = stack.dir.path();
        std::fs::write(
            path.join("Caddyfile"),
            "{\n auto_https off\n admin unix//edge/admin.sock\n}\n:8080 {\n respond 404\n}\n",
        )?;
        docker(&[
            "run",
            "-d",
            // Caddy restricts its admin socket to its owner. Match the test
            // directory owner without granting another user access to the API.
            "--user",
            &format!("{}:{}", path.metadata()?.uid(), path.metadata()?.gid()),
            "--name",
            &stack.net,
            "--network",
            &stack.net,
            "-p",
            "127.0.0.1::8080",
            "-v",
            &format!("{}:/edge", path.display()),
            CADDY,
            "caddy",
            "run",
            "--config",
            "/edge/Caddyfile",
        ])?;
        std::fs::create_dir(path.join("runtime"))?;
        let env = path.join("runtime/server.env");
        std::fs::write(&env, "")?;
        let cfg = json!({"portal_key":hex::encode(signer().verifying_key().to_bytes()),
            "license_keys":{(KEY_ID):STANDARD.encode(test_signing_key().verifying_key().to_bytes())},
            "network":stack.net,"caddy_socket":path.join("admin.sock"),"runtime_env":env,
            "template_db":"dedicated_template","migration_dsn":pg.dsn("{database}","aifina_migrator","migrate"),"dp_dsn":pg.dsn("{database}","aifina_runtime","runtime")});
        std::fs::write(path.join("host.json"), canonicalize_jcs_bytes(&cfg)?)?;
        let releases = canonicalize_jcs_bytes(&[release()])?;
        std::fs::write(path.join("release_allowlist.json"), releases)?;
        Ok(stack)
    }
}
fn release() -> Value {
    json!({"product_code":"sample","image_ref":CADDY,"env_prefix":"SAMPLE_","control_plane_schema":"aifina_cp",
        "base_domain":"example.test","env_template":{"DB":"{database}"},"port":80,"health_program":"caddy","health_argument":"version"})
}
fn signer() -> SigningKey {
    SigningKey::from_bytes(&[37; 32])
}

async fn post(app: &Router, cmd: &Value, key: &SigningKey, status: u16) -> Res<Value> {
    let sig = key.sign(&canonicalize_jcs_bytes(cmd)?);
    let bytes = canonicalize_jcs_bytes(
        &json!({"command":cmd,"signature_ed25519_hex":hex::encode(sig.to_bytes())}),
    )?;
    let response = app
        .clone()
        .oneshot(Request::post("/v1/deploy").body(Body::from(bytes))?)
        .await?;
    let actual = response.status().as_u16();
    let mime = if status == 200 {
        "application/json"
    } else {
        "application/problem+json"
    };
    assert_eq!(response.headers()["content-type"], mime, "{cmd} {actual}");
    let v: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65536).await?)?;
    assert_eq!(actual, status, "{v}");
    if status != 200 {
        assert_eq!(v["status"], status);
    }
    Ok(v)
}

async fn reject(app: &Router, cmd: &Value, key: &SigningKey, status: u16, code: &str) -> Res {
    let problem = post(app, cmd, key, status).await?;
    assert_eq!(problem["code"], code);
    Ok(())
}

fn caddy_admin(socket: &std::path::Path) -> Res<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .unix_socket(socket.to_path_buf())
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}

async fn caddy_routes(admin: &reqwest::Client) -> Res<Vec<Value>> {
    let resp = admin
        .get("http://localhost/config/apps/http/servers/srv0/routes")
        .send()
        .await?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(Vec::new());
    }
    let body = resp.error_for_status()?.bytes().await?;
    if body.is_empty() || body.as_ref() == b"null" {
        return Ok(Vec::new());
    }
    Ok(serde_json::from_slice(&body)?)
}

fn assert_receipt(receipt: &Value, cmd: &Value, state: &str, replay: bool) -> Res<String> {
    let obj = receipt.as_object().ok_or("receipt must be object")?;
    let mut keys: Vec<_> = obj.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "idempotent_replay",
            "operation_id",
            "payload_sha256",
            "state"
        ]
    );
    let sha = jcs_sha256_hex(cmd)?;
    assert_eq!(receipt["operation_id"], cmd["operation_id"]);
    assert_eq!(receipt["payload_sha256"], sha);
    assert_eq!(receipt["state"], state);
    assert_eq!(receipt["idempotent_replay"], replay);
    Ok(sha)
}

fn order_and_op(
    db: &rusqlite::Connection,
    line: &str,
    op: &str,
) -> Res<(String, String, String, String)> {
    let order_state: String = db.query_row(
        "SELECT state FROM orders WHERE origin_order_line_id=?1",
        [line],
        |r| r.get(0),
    )?;
    let (target, op_state, sha): (String, String, String) = db.query_row(
        "SELECT target,state,payload_sha256 FROM operations WHERE operation_id=?1",
        [op],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    Ok((order_state, target, op_state, sha))
}

fn transitions_csv(db: &rusqlite::Connection) -> Res<String> {
    Ok(db.query_row(
        "SELECT group_concat(state,',' ORDER BY rowid) FROM transitions",
        [],
        |r| r.get(0),
    )?)
}

fn replica_ids(inst: &str) -> Res<Vec<String>> {
    let out = docker(&[
        "ps",
        "-q",
        "--filter",
        &format!("label=axioma.instance={inst}"),
    ])?;
    let mut ids: Vec<String> = out
        .lines()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    ids.sort();
    Ok(ids)
}

async fn bootstrap(pg: &TestPg19, ctx: &TenantCtx, inst: &str) -> Res<PgPool> {
    let cp = PgPool::connect(&pg.dsn("control", "postgres", "testpw")).await?;
    sqlx::raw_sql(include_str!(
        "../../infra/pg19/init/00_cluster_roles_and_extensions.sql"
    ))
    .execute(&cp)
    .await?;
    apply_control_plane_migrations(&cp).await?;
    sqlx::raw_sql("ALTER ROLE aifina_migrator PASSWORD 'migrate'; ALTER ROLE aifina_runtime PASSWORD 'runtime'; ALTER ROLE cp_entitlement_applier PASSWORD 'apply';").execute(&cp).await?;
    sqlx::raw_sql(include_str!("placement.sql"))
        .execute(&cp)
        .await?;
    sqlx::query("CREATE DATABASE dedicated_template")
        .execute(&cp)
        .await?;
    let template = PgPool::connect(&pg.dsn("dedicated_template", "postgres", "testpw")).await?;
    sqlx::raw_sql(include_str!(
        "../../infra/pg19/init/00_cluster_roles_and_extensions.sql"
    ))
    .execute(&template)
    .await?;
    apply_dp_ddl(&template).await?;
    template.close().await;
    sqlx::raw_sql(
        "CREATE ROLE host_deployer LOGIN CREATEDB PASSWORD 'host' IN ROLE aifina_cp_runtime;
        ALTER DATABASE dedicated_template OWNER TO host_deployer;",
    )
    .execute(&cp)
    .await?;
    sqlx::query("INSERT INTO aifina_cp.cp_tenant_account(id,owner_identity_id,display_name,tier_plan) VALUES($1,$2,'test','PRO')")
        .bind(ctx.tenant_id.as_str()).bind(ctx.actor_id.as_str()).execute(&cp).await?;
    sqlx::query("INSERT INTO aifina_cp.cp_pod_catalog(pod_id,tier_kind,odyssey_rw_endpoint,odyssey_ro_endpoint,direct_pg_migrator_dsn_ref,capacity_max_orgs,status)
        VALUES($1,'DEDICATED_DB',$2,$2,'pg://migration',1,'ONLINE_ACCEPTING')")
        .bind(inst).bind(pg.dsn(&inst.to_lowercase(),"aifina_runtime","runtime")).execute(&cp).await?;
    Ok(cp)
}

#[tokio::test]
async fn signed_provisioning_restart_and_physical_restore() -> Res {
    let pg = server()?;
    recovery::pg_command(pg, "pgbackrest --stanza=dedicated stanza-create")?;
    let ctx = human_ctx("builtin.owner");
    let stack = Stack::start(pg)?;
    let inst = &stack.inst;
    let tenant = ctx.tenant_id.as_str();
    let cp = bootstrap(pg, &ctx, inst).await?;
    let ap = PgPool::connect(&pg.dsn("control", "cp_entitlement_applier", "apply")).await?;
    // A previous account snapshot predates this placement. No initial delivery target.
    activate(&ap, tenant, 1).await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM aifina_cp.cp_entitlement_outbox")
            .fetch_one(&cp)
            .await?,
        0
    );
    let dsn = pg.dsn("control", "host_deployer", "host");
    let dir = stack.dir.path();
    let mut app = router(dir, &dsn).await?;
    let command = |n: u8, action: &str| {
        json!({"operation_id":format!("op_01J0000000000000000000000{n}"),"action":action,
        "order":{"origin_order_line_id":"pord_01J00000000000000000000001","tenant_id":tenant,"org_id":ctx.org_id.as_str(),
        "instance_id":inst,"slug":"blue","release":release()}})
    };
    let db = rusqlite::Connection::open(dir.join("host.sqlite"))?;
    assert_eq!(
        db.query_row("PRAGMA journal_mode", [], |row| row.get::<_, String>(0))?,
        "wal"
    );
    db.execute_batch("CREATE TABLE transitions(state TEXT);
        CREATE TRIGGER capture_payment AFTER INSERT ON orders BEGIN INSERT INTO transitions VALUES(NEW.state); END;
        CREATE TRIGGER capture_step AFTER UPDATE OF state ON orders BEGIN INSERT INTO transitions VALUES(NEW.state); END;")?;
    let key = signer();
    deploy_identifiers::reject_invalid(&app, &db, || command(1, "RESERVE_INSTANCE")).await?;
    let payment = command(1, "RESERVE_INSTANCE");
    let wrong_key = test_signing_key();
    reject(&app, &payment, &wrong_key, 401, "INVALID_SIGNATURE").await?;
    let mut denied = command(1, "RESERVE_INSTANCE");
    denied["order"]["release"]["image_ref"] = json!("sample:latest");
    reject(&app, &denied, &key, 403, "RELEASE_DENIED").await?;
    let receipt = post(&app, &payment, &key, 200).await?;
    assert_receipt(&receipt, &payment, "INSTANCE_RESERVED", false)?;
    let early = command(6, "ADMIT_RUNTIME");
    reject(&app, &early, &key, 409, "INVALID_TRANSITION").await?;
    db.execute_batch(
        "CREATE TRIGGER simulated_disk_failure BEFORE UPDATE OF state ON operations
        WHEN NEW.state='DATABASE_READY' BEGIN SELECT RAISE(ABORT,'lost response'); END;",
    )?;
    let create = command(2, "CREATE_DATABASE");
    let create_sha = jcs_sha256_hex(&create)?;
    reject(&app, &create, &key, 503, "HOST_UNAVAILABLE").await?;
    drop(app);
    let count = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pg_database WHERE datname LIKE 'inst_%'")
            .fetch_one(&cp)
    };
    let line_id = "pord_01J00000000000000000000001";
    let db_before_reconcile = count().await?;
    assert_eq!(db_before_reconcile, 1);
    let z6_before = order_and_op(&db, line_id, "op_01J00000000000000000000002")?;
    assert_eq!(
        z6_before,
        (
            "INSTANCE_RESERVED".into(),
            "DATABASE_READY".into(),
            "PENDING".into(),
            create_sha.clone()
        )
    );
    let z6_trans_before = transitions_csv(&db)?;
    assert_eq!(z6_trans_before, "PAYMENT_CONFIRMED,INSTANCE_RESERVED");
    db.execute_batch("DROP TRIGGER simulated_disk_failure")?;
    app = router(dir, &dsn).await?;
    // Before reconciling CREATE_DATABASE, COMMIT_PLACEMENT must be rejected.
    reject(
        &app,
        &command(3, "COMMIT_PLACEMENT"),
        &key,
        409,
        "INVALID_TRANSITION",
    )
    .await?;
    eprintln!(
        "PROTOCOL_JSON={}",
        json!({
            "stage": "z6_before_reconcile",
            "db_count": db_before_reconcile,
            "orders_state": z6_before.0,
            "operation_target": z6_before.1,
            "operation_state": z6_before.2,
            "transitions": z6_trans_before,
            "commit_placement_before_reconcile_status": 409,
            "commit_placement_before_reconcile_code": "INVALID_TRANSITION",
        })
    );
    let saved = "SELECT origin_order_line_id FROM operations WHERE operation_id='op_01J00000000000000000000001'";
    let line: String = db.query_row(saved, [], |row| row.get(0))?;
    assert_eq!(line, line_id);
    // Two workers concurrently resume the same CREATE_DATABASE key.
    let (w1, w2) = tokio::join!(
        post(&app, &create, &key, 200),
        post(&app, &create, &key, 200)
    );
    assert_receipt(&w1?, &create, "DATABASE_READY", true)?;
    assert_receipt(&w2?, &create, "DATABASE_READY", true)?;
    let mut redelivery = command(8, "RESERVE_INSTANCE");
    redelivery["operation_id"] = json!("op_7ZZZZZZZZZZZZZZZZZZZZZZZZZ");
    for c in [&payment, &redelivery] {
        assert_receipt(
            &post(&app, c, &key, 200).await?,
            c,
            "INSTANCE_RESERVED",
            true,
        )?;
    }
    // The two reservation operation IDs have independent receipts for the
    // same order. Only one instance and one CREATE_DATABASE step may exist.
    assert_eq!(db.query_row("SELECT count(*) FROM orders WHERE origin_order_line_id=?1 AND instance_id=?2 AND state='DATABASE_READY'",
        [&line, inst], |row| row.get::<_,i64>(0))?, 1);
    assert_eq!(db.query_row("SELECT group_concat(target,',' ORDER BY target) FROM operations WHERE origin_order_line_id=?1 AND state=target",
        [&line], |row| row.get::<_,String>(0))?, "DATABASE_READY,INSTANCE_RESERVED,INSTANCE_RESERVED");
    assert_eq!(
        transitions_csv(&db)?,
        "PAYMENT_CONFIRMED,INSTANCE_RESERVED,DATABASE_READY"
    );
    let drift = command(2, "COMMIT_PLACEMENT");
    reject(&app, &drift, &key, 409, "OPERATION_PAYLOAD_CONFLICT").await?;
    let db_after_reconcile = count().await?;
    assert_eq!(db_after_reconcile, 1);
    let z6_after = order_and_op(&db, &line, "op_01J00000000000000000000002")?;
    assert_eq!(
        z6_after,
        (
            "DATABASE_READY".into(),
            "DATABASE_READY".into(),
            "DATABASE_READY".into(),
            create_sha
        )
    );
    eprintln!(
        "PROTOCOL_JSON={}",
        json!({
            "stage": "z6_after_reconcile",
            "db_count": db_after_reconcile,
            "orders_state": z6_after.0,
            "operation_target": z6_after.1,
            "operation_state": z6_after.2,
            "transitions": transitions_csv(&db)?,
            "drift_status": 409,
            "drift_code": "OPERATION_PAYLOAD_CONFLICT",
            "concurrent_workers": 2,
        })
    );
    let name = inst.to_lowercase();
    let admin = PgPool::connect(&pg.dsn(&name, "postgres", "testpw")).await?;

    for (n, action, state) in [
        (3, "COMMIT_PLACEMENT", "PLACEMENT_COMMITTED"),
        (4, "APPLY_ENTITLEMENT", "ENTITLEMENT_APPLIED"),
        (5, "ADMIT_RUNTIME", "RUNTIME_ADMITTED"),
    ] {
        let cmd = command(n, action);
        let r = post(&app, &cmd, &key, 200).await?;
        assert_receipt(&r, &cmd, state, false)?;
    }
    let publish = command(6, "PUBLISH_ROUTE");
    let mut malformed = publish.clone();
    malformed["unexpected"] = json!(true);
    reject(&app, &malformed, &key, 400, "INVALID_COMMAND").await?;
    assert_eq!(
        db.query_row::<String, _, _>(
            "SELECT state FROM orders WHERE origin_order_line_id=?1",
            [&line],
            |r| r.get(0)
        )?,
        "RUNTIME_ADMITTED"
    );
    assert_eq!(
        db.query_row::<i64, _, _>(
            "SELECT count(*) FROM operations WHERE operation_id='op_01J00000000000000000000006'",
            [],
            |r| r.get(0)
        )?,
        0
    );
    let caddy = caddy_admin(&dir.join("admin.sock"))?;
    let base_routes = caddy_routes(&caddy).await?;
    let publish_receipt = post(&app, &publish, &key, 200).await?;
    let publish_sha = assert_receipt(&publish_receipt, &publish, "READY", false)?;
    let expected_transitions = "PAYMENT_CONFIRMED,INSTANCE_RESERVED,DATABASE_READY,PLACEMENT_COMMITTED,ENTITLEMENT_APPLIED,RUNTIME_ADMITTED,ROUTE_READY,READY";
    assert_eq!(transitions_csv(&db)?, expected_transitions);
    let z8_before = order_and_op(&db, &line, "op_01J00000000000000000000006")?;
    assert_eq!(
        z8_before,
        (
            "READY".into(),
            "ROUTE_READY".into(),
            "READY".into(),
            publish_sha.clone()
        )
    );
    let ops_before: i64 = db.query_row("SELECT count(*) FROM operations", [], |r| r.get(0))?;
    assert_eq!(ops_before, 7);
    let routes_before = caddy_routes(&caddy).await?;
    let instance_routes = |routes: &[Value]| {
        routes
            .iter()
            .filter(|r| r.get("@id").is_some_and(|v| v == &name))
            .count()
    };
    assert_eq!(routes_before.len(), base_routes.len() + 1);
    assert_eq!(instance_routes(&routes_before), 1);
    assert_eq!(routes_before[0]["@id"], name);
    assert_eq!(routes_before[0]["match"][0]["host"][0], "blue.example.test");
    assert_eq!(
        routes_before[0]["handle"][0]["upstreams"]
            .as_array()
            .map(Vec::len),
        Some(2)
    );
    let replicas_before = replica_ids(inst)?;
    assert_eq!(replicas_before.len(), 2);
    let db_before_replay = count().await?;
    assert_eq!(db_before_replay, 1);
    eprintln!(
        "PROTOCOL_JSON={}",
        json!({
            "stage": "z8_before_restart_replay",
            "db_count": db_before_replay,
            "base_caddy_routes": base_routes.len(),
            "total_caddy_routes": routes_before.len(),
            "instance_route_count": instance_routes(&routes_before),
            "operations_count": ops_before,
            "orders_state": z8_before.0,
            "operation_target": z8_before.1,
            "operation_state": z8_before.2,
            "receipt_state": publish_receipt["state"],
            "payload_sha256": publish_sha,
            "transitions": expected_transitions,
            "replicas_count": replicas_before.len(),
            "malformed_status": 400,
            "malformed_code": "INVALID_COMMAND",
        })
    );
    // Restart agent and replay the saved PUBLISH_ROUTE command plus conflicting bodies.
    drop(app);
    app = router(dir, &dsn).await?;
    let publish_replay = post(&app, &publish, &key, 200).await?;
    assert_receipt(&publish_replay, &publish, "READY", true)?;
    let publish_action_drift = command(6, "ADMIT_RUNTIME");
    reject(
        &app,
        &publish_action_drift,
        &key,
        409,
        "OPERATION_PAYLOAD_CONFLICT",
    )
    .await?;
    let mut publish_slug_drift = publish.clone();
    publish_slug_drift["order"]["slug"] = json!("green");
    reject(
        &app,
        &publish_slug_drift,
        &key,
        409,
        "OPERATION_PAYLOAD_CONFLICT",
    )
    .await?;
    let z8_after = order_and_op(&db, &line, "op_01J00000000000000000000006")?;
    assert_eq!(z8_after, z8_before);
    let ops_after: i64 = db.query_row("SELECT count(*) FROM operations", [], |r| r.get(0))?;
    assert_eq!(ops_after, ops_before);
    assert_eq!(transitions_csv(&db)?, expected_transitions);
    let routes_after = caddy_routes(&caddy).await?;
    assert_eq!(routes_after, routes_before);
    let db_after_replay = count().await?;
    assert_eq!(db_after_replay, 1);
    let replicas_after = replica_ids(inst)?;
    assert_eq!(replicas_after, replicas_before);
    eprintln!(
        "PROTOCOL_JSON={}",
        json!({
            "stage": "z8_after_restart_replay",
            "db_count": db_after_replay,
            "total_caddy_routes": routes_after.len(),
            "instance_route_count": instance_routes(&routes_after),
            "operations_count": ops_after,
            "orders_state": z8_after.0,
            "operation_target": z8_after.1,
            "operation_state": z8_after.2,
            "replay_state": publish_replay["state"],
            "replay_idempotent": publish_replay["idempotent_replay"],
            "transitions": transitions_csv(&db)?,
            "replicas_unchanged": replicas_after == replicas_before,
            "action_drift_status": 409,
            "slug_drift_status": 409,
        })
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status FROM aifina_cp.cp_entitlement_outbox")
            .fetch_one(&cp)
            .await?,
        "DELIVERED"
    );
    for i in [1, 2] {
        let replica = format!("sample-{}-{i}", name.replace('_', "-"));
        let policy = docker(&[
            "inspect",
            "--format",
            r#"{{.Config.User}} {{.HostConfig.ReadonlyRootfs}} {{.HostConfig.Memory}} {{.HostConfig.NanoCpus}} {{.HostConfig.PidsLimit}} {{index .Config.Labels "axioma.product"}} {{.HostConfig.CapDrop}} {{.HostConfig.SecurityOpt}}"#,
            &replica,
        ])?;
        assert_eq!(
            policy,
            "65532:65532 true 2147483648 2000000000 256 sample [ALL] [no-new-privileges]"
        );
    }
    let address = docker(&["port", &stack.net, "8080/tcp"])?;
    let edge = reqwest::Client::builder()
        .no_proxy()
        .build()?
        .get(format!("http://{address}"))
        .header("host", "blue.example.test")
        .send()
        .await?;
    assert_eq!(edge.status(), 200);
    seed_pg_org_and_accounts(&admin, tenant, ctx.org_id.as_str(), 1, "ACTIVE", false).await?;
    let dp = PgPool::connect(&pg.dsn(&name, "aifina_runtime", "runtime")).await?;
    recovery::exercise(pg, &cp, &ap, &dp, &ctx, inst).await?;
    // Rollback verification: remove the test route and confirm only one DB exists.
    caddy
        .delete(format!("http://localhost/id/{name}"))
        .send()
        .await?
        .error_for_status()?;
    assert_eq!(
        caddy
            .get(format!("http://localhost/id/{name}"))
            .send()
            .await?
            .status(),
        reqwest::StatusCode::NOT_FOUND
    );
    let after_remove = reqwest::Client::builder()
        .no_proxy()
        .build()?
        .get(format!("http://{address}"))
        .header("host", "blue.example.test")
        .send()
        .await?;
    assert_eq!(after_remove.status(), 404);
    let routes_removed = caddy_routes(&caddy).await?;
    assert_eq!(routes_removed, base_routes);
    assert_eq!(instance_routes(&routes_removed), 0);
    let db_after_rollback = count().await?;
    assert_eq!(db_after_rollback, 1);
    eprintln!(
        "PROTOCOL_JSON={}",
        json!({
            "stage": "rollback",
            "route_removed_status": 404,
            "total_caddy_routes": routes_removed.len(),
            "instance_route_count": instance_routes(&routes_removed),
            "db_count": db_after_rollback,
        })
    );
    Ok(())
}
