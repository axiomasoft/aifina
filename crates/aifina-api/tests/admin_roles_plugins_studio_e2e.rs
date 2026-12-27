//! Live HTTP + real SQLite3MC E2E verification for:
//! - `L75` / `Z241`: strict separation of `org_admin` and `instance_admin` across `roles`, `plugins`,
//!   `audit`, `ui/shell`, `ui/screens/*`, and `ui/command-palette/search`, plus expiry (`now >= T`).
//! - `L66b` / `Z232`: real `GET /api/v1/plugins` & `GET /api/v1/plugins/{moduleId}` over `reghub_*`
//!   tables, cross-org isolation, and live revocation (`mode = DISABLED` with `unavailableReason`).
//! - `L67b` / `Z233`: real `GET /api/v1/studio/sandboxes` & `GET /api/v1/studio/sandboxes/{projectId}`
//!   over `studio_schema_*` tables, isolated `sandboxOrgId`, production target `403`, and RBAC checks.

#[path = "support/jwt_harness.rs"]
mod jwt_harness;
#[path = "support/reghub.rs"]
mod reghub_fixture;

use aifina_api::{
    ApiConfig, ApiState, BearerSession, build_router, routes::reghub::CapabilityTokenStore,
};
use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
use aifina_core::{ActorId, ActorKind, OrgId, SessionId, TenantCtx, TenantId};
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

const ORG_A: &str = "org_01J00000000000000000000001";
const ORG_B: &str = "org_01J00000000000000000000002";
const TENANT: &str = "ten_01J00000000000000000000001";
const USR_ORG_ADMIN: &str = "usr_01J00000000000000000000101";
const USR_INST_ADMIN: &str = "usr_01J00000000000000000000102";
const USR_ORG_B_ADMIN: &str = "usr_01J00000000000000000000103";
const SES_ORG_A: &str = "ses_01J00000000000000000000101";
const SES_INST: &str = "ses_01J00000000000000000000102";
const SES_ORG_B: &str = "ses_01J00000000000000000000103";
const EXPIRY_T: i64 = 1_766_000_100;

fn assert_no_finance_fields(v: &Value, label: &str) {
    match v {
        Value::Object(map) => {
            for (k, val) in map {
                let kl = k.to_lowercase();
                for forbidden in [
                    "debit",
                    "credit",
                    "amount",
                    "minor",
                    "balance",
                    "saldo",
                    "bankaccount",
                    "bank_account",
                    "ledger",
                    "postinggroup",
                    "trialbalance",
                    "payrollrows",
                ] {
                    assert!(
                        !kl.contains(forbidden),
                        "{label} leaked financial field key `{k}`"
                    );
                }
                assert_no_finance_fields(val, label);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                assert_no_finance_fields(item, label);
            }
        }
        _ => {}
    }
}

async fn get_json(client: &Client, url: &str, token: &str) -> (StatusCode, Value) {
    let resp = client
        .get(url)
        .bearer_auth(token)
        .send()
        .await
        .expect("HTTP GET");
    let st = resp.status();
    let bytes = resp.bytes().await.expect("HTTP body");
    let body: Value = serde_json::from_slice(&bytes).expect("JSON response");
    (st, body)
}

async fn post_json(
    client: &Client,
    url: &str,
    token: &str,
    payload: &Value,
) -> (StatusCode, Value) {
    let resp = client
        .post(url)
        .bearer_auth(token)
        .header("content-type", "application/json")
        .body(payload.to_string())
        .send()
        .await
        .expect("HTTP POST");
    let st = resp.status();
    let bytes = resp.bytes().await.expect("HTTP body");
    let body: Value = serde_json::from_slice(&bytes).expect("JSON response");
    (st, body)
}

#[tokio::test]
async fn live_admin_z241_z232_z233_sqlite_http_e2e() -> Result<(), Box<dyn std::error::Error>> {
    let ten = TenantId::parse(TENANT)?;
    let org_a = OrgId::parse(ORG_A)?;
    let org_b = OrgId::parse(ORG_B)?;
    let act_org_a = ActorId::parse(USR_ORG_ADMIN)?;
    let act_inst = ActorId::parse(USR_INST_ADMIN)?;
    let act_org_b = ActorId::parse(USR_ORG_B_ADMIN)?;
    let ses_org_a = SessionId::parse(SES_ORG_A)?;
    let ses_inst = SessionId::parse(SES_INST)?;
    let ses_org_b = SessionId::parse(SES_ORG_B)?;

    let seed_ctx = TenantCtx {
        tenant_id: ten.clone(),
        org_id: org_a.clone(),
        actor_id: act_org_a.clone(),
        actor_kind: ActorKind::Human,
        session_id: ses_org_a.clone(),
        active_role_id: "org_admin".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: aifina_core::CommandReceiptId::from_parts(1, 0, 1),
        visible_direction_ids: String::new(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let (_dir, host) = reghub_fixture::fixture(&seed_ctx).await?;

    // Seed Org B, RegHub catalog module M v3, capability scopes, and Studio sandbox P v4 + prod-only module.
    {
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        db.execute(
            "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
             VALUES(?1,?2,1,'Company B','ZZ','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
            [ORG_B, TENANT],
        )?;
        db.execute(
            "INSERT INTO plg_module_epoch(module_id,generation,state,reason,updated_at_ms)
             VALUES('mod_m',3,'ACTIVE','NONE',1000)",
            [],
        )?;
        db.execute(
            "INSERT INTO reghub_delivery(org_id,module_id,id,release_id,package_id,vendor_id,display_name,version,afpkg_sha256,afpkg,installed_at_ms)
             VALUES(?1,'mod_m','dlv_01J00000000000000000000001','rel_01J00000000000000000000001','pkg_01J00000000000000000000001','vnd_01J00000000000000000000001','Модуль М','v3',
                    '0000000000000000000000000000000000000000000000000000000000000000','{}',1000)",
            [ORG_A],
        )?;
        db.execute(
            "INSERT INTO reghub_org_installation(org_id,module_id,id,release_id,package_id,status,installed_at_ms)
             VALUES(?1,'mod_m','ins_01J00000000000000000000001','rel_01J00000000000000000000001','pkg_01J00000000000000000000001','INSTALLED',1000)",
            [ORG_A],
        )?;
        db.execute(
            "INSERT INTO reghub_capability_tokens(org_id,module_id,id,granted_by_module)
             VALUES(?1,'mod_m','cap_01J00000000000000000000001','[\"doc.primary.read\",\"plugin.org.enable\"]')",
            [ORG_A],
        )?;
        db.execute(
            "INSERT INTO studio_schema_revision(org_id,is_sandbox,module_key,revision_id,parent_revision_id,bundle_ast_sha256,bundle_jcs)
             VALUES(?1,1,'proj_p','rev_01J00000000000000000000001',NULL,'0000000000000000000000000000000000000000000000000000000000000001',
                    '{\"title\":\"Проект П\",\"version\":\"v4\",\"sandboxOrgId\":\"sbx_01J00000000000000000000099\"}')",
            [ORG_A],
        )?;
        db.execute(
            "INSERT INTO studio_schema_head(org_id,is_sandbox,module_key,revision_id,generation)
             VALUES(?1,1,'proj_p','rev_01J00000000000000000000001',4)",
            [ORG_A],
        )?;
        db.execute(
            "INSERT INTO studio_schema_revision(org_id,is_sandbox,module_key,revision_id,parent_revision_id,bundle_ast_sha256,bundle_jcs)
             VALUES(?1,0,'prod_only','rev_01J00000000000000000000002',NULL,'0000000000000000000000000000000000000000000000000000000000000002',
                    '{\"title\":\"Рабочее решение\",\"version\":\"v1\"}')",
            [ORG_A],
        )?;
        db.execute(
            "INSERT INTO studio_schema_head(org_id,is_sandbox,module_key,revision_id,generation)
             VALUES(?1,0,'prod_only','rev_01J00000000000000000000002',1)",
            [ORG_A],
        )?;
        tx.commit()?;
    }

    let now = EXPIRY_T - 50;
    let mut state = ApiState::new(ApiConfig::default(), CancellationToken::new());
    state.reghub_capabilities = Some(CapabilityTokenStore::sqlite(host.clone()));
    state.set_clock_override_epoch_secs(Some(now));
    for (id, org, user, role, exp) in [
        (
            "asgn_org_a",
            org_a.clone(),
            USR_ORG_ADMIN,
            PersonaId::OrgAdmin.builtin_role_key(),
            Some(EXPIRY_T),
        ),
        (
            "asgn_inst",
            org_a.clone(),
            USR_INST_ADMIN,
            PersonaId::InstanceAdmin.builtin_role_key(),
            Some(EXPIRY_T),
        ),
        (
            "asgn_org_b",
            org_b.clone(),
            USR_ORG_B_ADMIN,
            PersonaId::OrgAdmin.builtin_role_key(),
            None,
        ),
    ] {
        state.authz.grant_role(
            UserRoleAssignment {
                id: id.into(),
                org_id: org,
                user_id: user.into(),
                role_id: role.into(),
                valid_from_secs: now - 10,
                valid_to_secs: exp,
                granted_by: "usr_root".into(),
                grant_reason: "z241_z232_z233".into(),
            },
            SodGovernanceMode::ControlledMatrix,
        )?;
    }

    let tok_org_a = jwt_harness::on(&state).reg(
        "org_admin_a",
        BearerSession {
            tenant_id: ten.clone(),
            org_id: org_a.clone(),
            actor_id: act_org_a,
            actor_kind: ActorKind::Human,
            session_id: ses_org_a,
            active_role_id: "org_admin".into(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: String::new(),
            read_sensitive: false,
        },
    );
    let tok_inst = jwt_harness::on(&state).reg(
        "inst_admin",
        BearerSession {
            tenant_id: ten.clone(),
            org_id: org_a.clone(),
            actor_id: act_inst,
            actor_kind: ActorKind::Human,
            session_id: ses_inst,
            active_role_id: "instance_admin".into(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: String::new(),
            read_sensitive: false,
        },
    );
    let tok_org_b = jwt_harness::on(&state).reg(
        "org_admin_b",
        BearerSession {
            tenant_id: ten,
            org_id: org_b,
            actor_id: act_org_b,
            actor_kind: ActorKind::Human,
            session_id: ses_org_b,
            active_role_id: "org_admin".into(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: String::new(),
            read_sensitive: false,
        },
    );
    let tok_org_a = tok_org_a.as_str();
    let tok_inst = tok_inst.as_str();
    let tok_org_b = tok_org_b.as_str();

    let app_state = Arc::new(state);
    let router = build_router(app_state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let base = format!("http://{addr}");
    let client = Client::builder().no_proxy().build()?;

    // --- Z241 (L75): dual admin scope separation ---
    let (st, org_roles) = get_json(&client, &format!("{base}/api/v1/roles"), tok_org_a).await;
    assert_eq!(st, StatusCode::OK, "{org_roles}");
    assert_eq!(org_roles["scopeKind"], "org");
    assert_eq!(org_roles["orgId"], ORG_A);
    assert_eq!(org_roles["financialData"], false);
    assert_eq!(org_roles["canGrantRole"], true);
    assert!(
        org_roles["roles"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["persona"] != "instance_admin")
    );
    assert_no_finance_fields(&org_roles, "org_admin /roles");

    let (st, inst_roles) = get_json(&client, &format!("{base}/api/v1/roles"), tok_inst).await;
    assert_eq!(st, StatusCode::OK, "{inst_roles}");
    assert_eq!(inst_roles["scopeKind"], "instance");
    assert!(inst_roles["orgId"].is_null());
    assert_eq!(inst_roles["financialData"], false);
    assert_eq!(inst_roles["canGrantRole"], false);
    assert_eq!(inst_roles["canCloneEdit"], false);
    assert!(
        inst_roles["roles"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["persona"] == "instance_admin")
    );
    assert_no_finance_fields(&inst_roles, "instance_admin /roles");

    // Swapped scopes & screens MUST return 403.
    let (st, _) = get_json(
        &client,
        &format!("{base}/api/v1/roles?scope=instance"),
        tok_org_a,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = get_json(&client, &format!("{base}/api/v1/roles?scope=org"), tok_inst).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = get_json(
        &client,
        &format!("{base}/api/v1/ui/screens/instance_admin"),
        tok_org_a,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = get_json(
        &client,
        &format!("{base}/api/v1/ui/screens/org_admin"),
        tok_inst,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Direct doc & finance routes denied for both admins.
    for tok in [tok_org_a, tok_inst] {
        let (st, _) = get_json(
            &client,
            &format!("{base}/api/v1/docs/primary/doc_01J00000000000000000000184"),
            tok,
        )
        .await;
        assert!(
            matches!(st, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND),
            "doc status {st}"
        );
        let (st, _) = get_json(&client, &format!("{base}/api/v1/reports/fls-ledger"), tok).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // Own admin screen returns scoped metadata, zero finance fields.
    let (st, org_scr) = get_json(
        &client,
        &format!("{base}/api/v1/ui/screens/org_admin"),
        tok_org_a,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{org_scr}");
    assert_eq!(org_scr["scope"]["scopeKind"], "org");
    assert_eq!(
        org_scr["scope"]["sectionEndpoints"]["plugins"],
        "/api/v1/plugins"
    );
    assert_no_finance_fields(&org_scr, "org_admin screen");

    let (st, inst_scr) = get_json(
        &client,
        &format!("{base}/api/v1/ui/screens/instance_admin"),
        tok_inst,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{inst_scr}");
    assert_eq!(inst_scr["scope"]["scopeKind"], "instance");
    assert!(
        inst_scr["scope"]["permittedSections"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s != "studio")
    );
    assert_no_finance_fields(&inst_scr, "instance_admin screen");

    // Search v1 returns distinct `roles` command targets.
    let (st, pal_org) = post_json(
        &client,
        &format!("{base}/api/v1/ui/command-palette/search"),
        tok_org_a,
        &json!({"schemaVersion":"aifina.search/v1","query":"roles","kinds":["command"]}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{pal_org}");
    assert_eq!(pal_org["items"][0]["screenId"], "aifina.org_admin.roles");

    let (st, pal_inst) = post_json(
        &client,
        &format!("{base}/api/v1/ui/command-palette/search"),
        tok_inst,
        &json!({"schemaVersion":"aifina.search/v1","query":"roles","kinds":["command"]}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{pal_inst}");
    assert_eq!(
        pal_inst["items"][0]["screenId"],
        "aifina.instance_admin.roles"
    );

    // Audit returns scoped non-financial entries; recovery to own /roles works after denials.
    let (st, aud_org) = get_json(&client, &format!("{base}/api/v1/audit"), tok_org_a).await;
    assert_eq!(st, StatusCode::OK, "{aud_org}");
    assert_eq!(aud_org["scopeKind"], "org");
    assert_no_finance_fields(&aud_org, "org_admin /audit");
    let (st, _) = get_json(&client, &format!("{base}/api/v1/roles"), tok_org_a).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        app_state
            .committed_business_writes
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );

    // --- Z232 (L66b): live plugins catalog, org B isolation, revocation ---
    let (st, plg_list) = get_json(
        &client,
        &format!("{base}/api/v1/plugins?scope=org"),
        tok_org_a,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{plg_list}");
    assert_eq!(plg_list["canReadCatalog"], true);
    assert_eq!(plg_list["canEnableOrg"], true);
    assert_eq!(plg_list["items"][0]["moduleId"], "mod_m");
    assert_eq!(plg_list["items"][0]["mode"], "ACTIVE");
    assert_eq!(
        plg_list["items"][0]["requiredAbilities"],
        json!(["doc.primary.read", "plugin.org.enable"])
    );

    let (st, plg_inst) = get_json(
        &client,
        &format!("{base}/api/v1/plugins?scope=instance"),
        tok_inst,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{plg_inst}");
    assert_eq!(plg_inst["canEnableOrg"], false);

    let (st, plg_b) = get_json(
        &client,
        &format!("{base}/api/v1/plugins?scope=org"),
        tok_org_b,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{plg_b}");
    assert_eq!(plg_b["items"].as_array().unwrap().len(), 0);

    let run_flutter_live = std::env::var("AIFINA_RUN_FLUTTER_ADMIN_LIVE").as_deref() == Ok("1");
    let client_dir = format!("{}/../../apps/aifina-client", env!("CARGO_MANIFEST_DIR"));
    let run_flutter_phase = |phase: String, token: String, base: String, dir: String| async move {
        if !run_flutter_live {
            return;
        }
        let status = tokio::process::Command::new("flutter")
            .current_dir(dir)
            .args([
                "test",
                "--plain-name",
                "Live loopback aifina-api E2E",
                "test/admin_http_sources_live_test.dart",
            ])
            .env("AIFINA_LIVE_ADMIN_URL", &base)
            .env("AIFINA_LIVE_PHASE", &phase)
            .env("AIFINA_BEARER_TOKEN", &token)
            .status()
            .await
            .expect("spawn flutter live test");
        assert!(
            status.success(),
            "flutter live test failed in phase={phase}"
        );
    };

    run_flutter_phase(
        "active".into(),
        tok_org_a.to_owned(),
        base.clone(),
        client_dir.clone(),
    )
    .await;
    run_flutter_phase(
        "org_b".into(),
        tok_org_b.to_owned(),
        base.clone(),
        client_dir.clone(),
    )
    .await;

    // Revoke mod_m in real DB -> mode becomes DISABLED with unavailableReason.
    {
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        db.execute("UPDATE plg_module_epoch SET state='SECURITY_REVOKED', generation=4 WHERE module_id='mod_m'", [])?;
        db.execute(
            "UPDATE reghub_delivery SET revoked_at_ms=2000 WHERE org_id=?1 AND module_id='mod_m'",
            [ORG_A],
        )?;
        db.execute("UPDATE reghub_org_installation SET status='PARKED' WHERE org_id=?1 AND module_id='mod_m'", [ORG_A])?;
        tx.commit()?;
    }
    let (st, plg_rev) = get_json(&client, &format!("{base}/api/v1/plugins/mod_m"), tok_org_a).await;
    assert_eq!(st, StatusCode::OK, "{plg_rev}");
    assert_eq!(plg_rev["module"]["mode"], "DISABLED");
    assert!(
        !plg_rev["module"]["unavailableReason"]
            .as_str()
            .unwrap_or("")
            .is_empty()
    );
    run_flutter_phase(
        "revoked".into(),
        tok_org_a.to_owned(),
        base.clone(),
        client_dir.clone(),
    )
    .await;

    // --- Z233 (L67b): live studio sandboxes, prod refusal, instance_admin 403 ---
    let (st, sb_list) = get_json(
        &client,
        &format!("{base}/api/v1/studio/sandboxes"),
        tok_org_a,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{sb_list}");
    assert_eq!(sb_list["canReadStudio"], true);
    assert_eq!(sb_list["items"].as_array().unwrap().len(), 2);

    let (st, sb_open) = get_json(
        &client,
        &format!("{base}/api/v1/studio/sandboxes/proj_p"),
        tok_org_a,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{sb_open}");
    assert_eq!(sb_open["sandbox"]["isSandbox"], true);
    assert_eq!(
        sb_open["sandbox"]["sandboxOrgId"],
        "sbx_01J00000000000000000000099"
    );
    assert_ne!(sb_open["sandbox"]["sandboxOrgId"], ORG_A);

    let (st, prod_err) = get_json(
        &client,
        &format!("{base}/api/v1/studio/sandboxes/prod_only"),
        tok_org_a,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{prod_err}");
    assert_eq!(prod_err["code"], "aifina.studio.production_target_refused");

    let (st, _) = get_json(
        &client,
        &format!("{base}/api/v1/studio/sandboxes"),
        tok_inst,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // --- Expiry boundary (now == EXPIRY_T): all admin reads fail closed ---
    app_state.set_clock_override_epoch_secs(Some(EXPIRY_T));
    for url in [
        format!("{base}/api/v1/roles"),
        format!("{base}/api/v1/plugins"),
        format!("{base}/api/v1/audit"),
        format!("{base}/api/v1/studio/sandboxes"),
        format!("{base}/api/v1/ui/shell"),
    ] {
        let (st, _) = get_json(&client, &url, tok_org_a).await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "expected 403 after expiry on {url}"
        );
    }
    run_flutter_phase(
        "expired".into(),
        tok_org_a.to_owned(),
        base.clone(),
        client_dir.clone(),
    )
    .await;

    server.abort();
    Ok(())
}
