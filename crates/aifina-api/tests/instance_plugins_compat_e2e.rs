//! Live HTTP + real SQLite3MC E2E verification for `L71b` / `Z237`:
//! installation-scoped plugin versions, cross-company dependency compatibility (`M v3 -> D v2`),
//! installation switch (`U1 -> U2`), rollback check on compatible previous version (`M v2`),
//! zero business writes, zero financial fields, cross-role/expiry `403`, unknown version `404`,
//! and revoked package fencing (`sourceConfirmed = false`).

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

const TENANT: &str = "ten_01J00000000000000000000001";
const ORG_A: &str = "org_01J00000000000000000000001";
const ORG_B: &str = "org_01J00000000000000000000002";
const ORG_C: &str = "org_01J00000000000000000000003";
const INST_U1: &str = "inst_01J00000000000000000000001";
const INST_U2: &str = "inst_01J00000000000000000000002";
const USR_INST_ADMIN: &str = "usr_01J00000000000000000000201";
const USR_ORG_ADMIN: &str = "usr_01J00000000000000000000202";
const SES_INST: &str = "ses_01J00000000000000000000201";
const SES_ORG: &str = "ses_01J00000000000000000000202";
const EXPIRY_T: i64 = 1_766_000_200;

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

#[tokio::test]
async fn live_instance_plugins_z237_rollback_and_fencing() -> Result<(), Box<dyn std::error::Error>>
{
    let ten = TenantId::parse(TENANT)?;
    let org_a = OrgId::parse(ORG_A)?;
    let act_inst = ActorId::parse(USR_INST_ADMIN)?;
    let act_org = ActorId::parse(USR_ORG_ADMIN)?;
    let ses_inst = SessionId::parse(SES_INST)?;
    let ses_org = SessionId::parse(SES_ORG)?;

    let seed_ctx = TenantCtx {
        tenant_id: ten.clone(),
        org_id: org_a.clone(),
        actor_id: act_inst.clone(),
        actor_kind: ActorKind::Human,
        session_id: ses_inst.clone(),
        active_role_id: "instance_admin".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: aifina_core::CommandReceiptId::from_parts(1, 0, 2),
        visible_direction_ids: String::new(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let (_dir, host) = reghub_fixture::fixture(&seed_ctx).await?;

    let afpkg_m = json!({
        "dependencies": [{"dependencyId": "dep_d", "title": "Д", "requiredVersion": "v2"}],
        "previousVersions": [
            {
                "version": "v2",
                "dependencies": [{"dependencyId": "dep_d", "title": "Д", "requiredVersion": "v1"}]
            }
        ]
    })
    .to_string();

    {
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        // Bind ORG_A (created by fixture) to U1, add ORG_B (U1) and ORG_C (U2).
        db.execute(
            "UPDATE core_organization SET name='Компания А', settings=?2 WHERE id=?1",
            [ORG_A, &json!({"installationId": INST_U1}).to_string()],
        )?;
        db.execute(
            "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
             VALUES(?1,?2,1,'Компания Б','ZZ','RUB','LEGAL_ENTITY',1,'ACTIVE',?3)",
            [ORG_B, TENANT, &json!({"installationId": INST_U1}).to_string()],
        )?;
        db.execute(
            "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
             VALUES(?1,?2,1,'Компания В (У2)','ZZ','RUB','LEGAL_ENTITY',1,'ACTIVE',?3)",
            [ORG_C, TENANT, &json!({"installationId": INST_U2}).to_string()],
        )?;
        // Module epochs
        for m in ["mod_m", "dep_d", "mod_u2_only"] {
            db.execute(
                "INSERT INTO plg_module_epoch(module_id,generation,state,reason,updated_at_ms)
                 VALUES(?1,3,'ACTIVE','NONE',1000)",
                [m],
            )?;
        }
        // U1 / ORG_A: mod_m v3 (requires dep_d v2, previous v2 requires dep_d v1) + dep_d v2
        db.execute(
            "INSERT INTO reghub_delivery(org_id,module_id,id,release_id,package_id,vendor_id,display_name,version,afpkg_sha256,afpkg,installed_at_ms)
             VALUES(?1,'mod_m','dlv_01J00000000000000000000011','rel_01J00000000000000000000011','pkg_01J00000000000000000000011','vnd_01J00000000000000000000011','Пакет М','v3',
                    '0000000000000000000000000000000000000000000000000000000000000011',?2,1000)",
            [ORG_A, afpkg_m.as_str()],
        )?;
        db.execute(
            "INSERT INTO reghub_delivery(org_id,module_id,id,release_id,package_id,vendor_id,display_name,version,afpkg_sha256,afpkg,installed_at_ms)
             VALUES(?1,'dep_d','dlv_01J00000000000000000000012','rel_01J00000000000000000000012','pkg_01J00000000000000000000012','vnd_01J00000000000000000000012','Пакет Д','v2',
                    '0000000000000000000000000000000000000000000000000000000000000012','{}',1000)",
            [ORG_A],
        )?;
        // U1 / ORG_B: only dep_d v1 (incompatible with mod_m v3, compatible with mod_m v2)
        db.execute(
            "INSERT INTO reghub_delivery(org_id,module_id,id,release_id,package_id,vendor_id,display_name,version,afpkg_sha256,afpkg,installed_at_ms)
             VALUES(?1,'dep_d','dlv_01J00000000000000000000013','rel_01J00000000000000000000013','pkg_01J00000000000000000000012','vnd_01J00000000000000000000012','Пакет Д','v1',
                    '0000000000000000000000000000000000000000000000000000000000000013','{}',1000)",
            [ORG_B],
        )?;
        // U2 / ORG_C: mod_u2_only v1
        db.execute(
            "INSERT INTO reghub_delivery(org_id,module_id,id,release_id,package_id,vendor_id,display_name,version,afpkg_sha256,afpkg,installed_at_ms)
             VALUES(?1,'mod_u2_only','dlv_01J00000000000000000000014','rel_01J00000000000000000000014','pkg_01J00000000000000000000014','vnd_01J00000000000000000000014','Пакет У2','v1',
                    '0000000000000000000000000000000000000000000000000000000000000014','{}',1000)",
            [ORG_C],
        )?;
        tx.commit()?;
    }

    let now = EXPIRY_T - 50;
    let mut state = ApiState::new(ApiConfig::default(), CancellationToken::new());
    state.reghub_capabilities = Some(CapabilityTokenStore::sqlite(host.clone()));
    state.set_clock_override_epoch_secs(Some(now));
    for (id, user, role) in [
        (
            "asgn_inst",
            USR_INST_ADMIN,
            PersonaId::InstanceAdmin.builtin_role_key(),
        ),
        (
            "asgn_org",
            USR_ORG_ADMIN,
            PersonaId::OrgAdmin.builtin_role_key(),
        ),
    ] {
        state.authz.grant_role(
            UserRoleAssignment {
                id: id.into(),
                org_id: org_a.clone(),
                user_id: user.into(),
                role_id: role.into(),
                valid_from_secs: now - 10,
                valid_to_secs: Some(EXPIRY_T),
                granted_by: "usr_root".into(),
                grant_reason: "z237_e2e".into(),
            },
            SodGovernanceMode::ControlledMatrix,
        )?;
    }

    let tok_inst = jwt_harness::on(&state).reg(
        "inst_z237",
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
    let tok_org = jwt_harness::on(&state).reg(
        "org_z237",
        BearerSession {
            tenant_id: ten,
            org_id: org_a,
            actor_id: act_org,
            actor_kind: ActorKind::Human,
            session_id: ses_org,
            active_role_id: "org_admin".into(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: String::new(),
            read_sensitive: false,
        },
    );

    let app_state = Arc::new(state);
    let router = build_router(app_state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let base = format!("http://{addr}");
    let client = Client::builder().no_proxy().build()?;

    // 1. Z237 list for U1: shows mod_m v3 (1 incompatibility across A/B), never leaks U2.
    let (st, list_u1) = get_json(
        &client,
        &format!("{base}/api/v1/plugins?scope=instance&installationId={INST_U1}"),
        &tok_inst,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{list_u1}");
    assert_eq!(list_u1["installationId"], INST_U1);
    assert_eq!(list_u1["canReadCatalog"], true);
    assert_eq!(list_u1["canReadVersions"], true);
    assert_eq!(list_u1["canEnableOrg"], false);
    assert_eq!(list_u1["financialData"], false);
    assert_no_finance_fields(&list_u1, "list_u1");
    let items_u1 = list_u1["items"].as_array().unwrap();
    assert!(items_u1.iter().all(|i| i["moduleId"] != "mod_u2_only"));
    let mod_m = items_u1
        .iter()
        .find(|i| i["moduleId"] == "mod_m")
        .expect("mod_m in U1");
    assert_eq!(mod_m["compatible"], false);
    assert_eq!(mod_m["incompatibleCount"], 1);
    assert_eq!(mod_m["affectedCompanies"].as_array().unwrap().len(), 2);

    // 2. Z237 compatibility endpoint + repeat writes nothing.
    let compat_url = format!("{base}/api/v1/plugins/mod_m/compatibility?installationId={INST_U1}");
    let (st, c1) = get_json(&client, &compat_url, &tok_inst).await;
    assert_eq!(st, StatusCode::OK, "{c1}");
    assert_eq!(c1["plugin"]["compatible"], false);
    assert_eq!(c1["plugin"]["incompatibleCount"], 1);
    let org_b_row = c1["plugin"]["affectedCompanies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["orgId"] == ORG_B)
        .expect("ORG_B row");
    assert_eq!(org_b_row["compatible"], false);
    assert_eq!(org_b_row["availableVersion"], "v1");
    assert_no_finance_fields(&c1, "compat_v3");

    let (st, c2) = get_json(&client, &compat_url, &tok_inst).await;
    assert_eq!(st, StatusCode::OK, "{c2}");
    assert_eq!(c1, c2);
    assert_eq!(
        app_state
            .committed_business_writes
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );

    // 3. Rollback check on compatible previous version M v2 -> 0 incompatibilities across A/B.
    let (st, rollback) = get_json(
        &client,
        &format!("{base}/api/v1/plugins/mod_m/compatibility?installationId={INST_U1}&version=v2"),
        &tok_inst,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rollback}");
    assert_eq!(rollback["plugin"]["version"], "v2");
    assert_eq!(rollback["plugin"]["compatible"], true);
    assert_eq!(rollback["plugin"]["incompatibleCount"], 0);
    assert_eq!(
        rollback["plugin"]["affectedCompanies"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // 4. Switch installation to U2 -> only mod_u2_only, zero mod_m.
    let (st, list_u2) = get_json(
        &client,
        &format!("{base}/api/v1/plugins?scope=instance&installationId={INST_U2}"),
        &tok_inst,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{list_u2}");
    assert_eq!(list_u2["installationId"], INST_U2);
    let items_u2 = list_u2["items"].as_array().unwrap();
    assert_eq!(items_u2.len(), 1);
    assert_eq!(items_u2[0]["moduleId"], "mod_u2_only");

    // 5. Unknown version -> 404; org_admin -> 403; mod_m on U2 -> 404.
    let (st, _) = get_json(
        &client,
        &format!("{base}/api/v1/plugins/mod_m/compatibility?installationId={INST_U1}&version=v999"),
        &tok_inst,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = get_json(
        &client,
        &format!("{base}/api/v1/plugins/mod_m/compatibility?installationId={INST_U2}"),
        &tok_inst,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = get_json(&client, &compat_url, &tok_org).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = get_json(
        &client,
        &format!("{base}/api/v1/plugins?scope=instance&installationId={INST_U1}"),
        &tok_org,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 6. Revoked package -> sourceConfirmed = false with unavailableReason.
    {
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        db.execute(
            "UPDATE plg_module_epoch SET state='SECURITY_REVOKED', generation=4 WHERE module_id='mod_m'",
            [],
        )?;
        db.execute(
            "UPDATE reghub_delivery SET revoked_at_ms=2000 WHERE org_id=?1 AND module_id='mod_m'",
            [ORG_A],
        )?;
        tx.commit()?;
    }
    let (st, rev) = get_json(&client, &compat_url, &tok_inst).await;
    assert_eq!(st, StatusCode::OK, "{rev}");
    assert_eq!(rev["plugin"]["sourceConfirmed"], false);
    assert!(
        !rev["plugin"]["unavailableReason"]
            .as_str()
            .unwrap_or("")
            .is_empty()
    );

    // 7. Expiry boundary (now >= EXPIRY_T) -> 403.
    app_state.set_clock_override_epoch_secs(Some(EXPIRY_T));
    let (st, _) = get_json(&client, &compat_url, &tok_inst).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    server.abort();
    Ok(())
}
