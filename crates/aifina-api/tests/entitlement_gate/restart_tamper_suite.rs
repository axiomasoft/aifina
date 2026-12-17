//! P2.6 §4.6 E2E suite: restart persistence, clock rollback tamper, pair tamper, CP->pod outbox sync,
//! and direct CommandBus bypass defense.

use std::sync::Arc;

use aifina_api::{ApiConfig, ApiState};
use aifina_core::{ActorId, ActorKind, CommandReceiptId, SessionId, TenantCtx};
use aifina_licensing::compile_axlic_schema_validator;
use aifina_ports::CommandEnvelope;
use aifina_store_pg::licensing::state_cp::{apply_envelope_to_cp, sync_cp_outbox_to_pod};
use aifina_store_pg::{
    PerOrgTokenBucket, PgCommandBus, PgEntitlementStore, PgLicensingConfig, PlacementRouter,
};
use hyper::{Method, StatusCode};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::fixtures::{EntitlementPgHarness, build_signed_axlic, http_call, now_utc_secs};

#[tokio::test]
async fn persistence_restart_clock_rollback_pair_tamper_cp_outbox_and_bypass() -> Result<(), String>
{
    let h = EntitlementPgHarness::start("aifina_p26_tamper").await?;
    let now_s = now_utc_secs();

    // 1. Fail-closed startup checks without CP authority key / axlic verifying keys:
    let mut cfg_no_auth = h.pg_config();
    cfg_no_auth.cp_authority_signing_key_path = None;
    assert!(
        ApiState::new_production_pg(ApiConfig::default(), cfg_no_auth, CancellationToken::new())
            .await
            .is_err(),
        "must fail closed when cp_authority_signing_key_path missing"
    );
    let mut cfg_no_axlic = h.pg_config();
    cfg_no_axlic.axlic_verifying_keys_json = None;
    assert!(
        ApiState::new_production_pg(ApiConfig::default(), cfg_no_axlic, CancellationToken::new())
            .await
            .is_err(),
        "must fail closed when axlic verifying keys missing"
    );

    // 2. Insert pre-existing unverified lic_state row -> apply migration -> verify locked fail-closed!
    sqlx::query(
        "INSERT INTO public.lic_state (id, created_at, verification_state, updated_at)
         VALUES ('lic_01J00000000000000000000999', 1000, 'LEGACY_ACTIVE', 1000)",
    )
    .execute(&h.su)
    .await
    .map_err(|e| e.to_string())?;
    aifina_store_pg::apply_data_plane_p26_licensing_migrations(&h.su)
        .await
        .map_err(|e| e.to_string())?;
    let ver_state: String = sqlx::query_scalar(
        "SELECT verification_state FROM public.lic_state WHERE id = 'lic_01J00000000000000000000999'",
    )
    .fetch_one(&h.su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(ver_state, "UNVERIFIED_LOCKED");

    // 3. Boot Server 1 -> activate seq=1 -> verify CP outbox delivery for seq=2 -> test 300s vs 600s rollback!
    let (state1, addr1) = h.boot_server().await?;
    let auth_admin = "Bearer tok_admin";
    let auth_owner = "Bearer tok_owner";
    let env1 = build_signed_axlic(
        h.ten_id.as_str(),
        1,
        None,
        Some("2028-12"),
        &["app:accounting", "addon:ai_autopilot"],
        5,
        "100000",
    )?;
    let (st1, _, _, _) = http_call(
        addr1,
        Method::POST,
        "/api/v1/org/entitlements/activate-axlic",
        &[
            ("authorization", auth_admin),
            ("x-human-actor-proof", "proof_hum_p26"),
            ("idempotency-key", "idem_p26_t2_act1_000001"),
        ],
        Some(json!({ "envelope": env1 })),
    )
    .await?;
    assert_eq!(st1, StatusCode::OK);

    // Apply seq=2 via CP -> verify outbox syncs cleanly to pod!
    let env2 = build_signed_axlic(
        h.ten_id.as_str(),
        2,
        None,
        Some("2028-12"),
        &["app:accounting", "addon:ai_autopilot"],
        5,
        "100000",
    )?;
    let store1 = state1.entitlement_store.as_ref().ok_or("missing store1")?;
    let keys = h
        .pg_config()
        .axlic_verifying_keys_json
        .ok_or("missing keys")?;
    let ring = aifina_licensing::TrustedKeyRing::from_json_str(&keys).map_err(|e| e.to_string())?;
    let val = compile_axlic_schema_validator(aifina_licensing::AXLIC_SCHEMA_JSON)
        .map_err(|e| e.to_string())?;
    let ver2 = aifina_licensing::parse_and_verify_axlic(&env2.to_string(), &ring, Some(&val))
        .map_err(|e| e.to_string())?;
    apply_envelope_to_cp(
        &h.su,
        &ver2,
        aifina_licensing::PlaneAState::Valid,
        now_s,
        now_s,
    )
    .await
    .map_err(|e| e.to_string())?;
    let synced = sync_cp_outbox_to_pod(store1, &h.pod_id, &h.su, now_s)
        .await
        .map_err(|e| e.to_string())?;
    assert!(
        synced >= 1,
        "CP entitlement outbox must deliver seq=2 to pod"
    );

    let seat = crate::seat_header::acquire(addr1, "tok_owner").await?;
    // Test 300s clock tolerance (anchor ahead by +300s -> allowed!)
    let scope_key = PgEntitlementStore::scope_key_for(h.ten_id.as_str(), None);
    sqlx::query("UPDATE public.lic_clock_anchor SET hwm_epoch_secs = $2 WHERE scope_key = $1")
        .bind(&scope_key)
        .bind(now_s + 300)
        .execute(&h.su)
        .await
        .map_err(|e| e.to_string())?;

    let direction =
        json!({"id":"dir_01J00000000000000000000522","name":"Clock tolerance boundary"});
    let (st_300, _, raw_300, _) = http_call(
        addr1,
        Method::POST,
        "/api/v1/metadata/commands/org.direction.create",
        &[
            ("authorization", auth_owner),
            ("idempotency-key", "idem_p26_300s_ok_000001"),
            ("X-Seat-Grant", &seat),
        ],
        Some(direction.clone()),
    )
    .await?;
    assert_eq!(
        st_300,
        StatusCode::CREATED,
        "300s clock skew must be permitted: {raw_300}"
    );

    // Advance HWM +600s -> direct PgCommandBus::dispatch detects rollback, rolls back business TX,
    // commits TAMPER_FAIL_CLOSED, and returns 403 aifina.license.clock_rollback_detected!
    sqlx::query("UPDATE public.lic_clock_anchor SET hwm_epoch_secs = $2 WHERE scope_key = $1")
        .bind(&scope_key)
        .bind(now_s + 600)
        .execute(&h.su)
        .await
        .map_err(|e| e.to_string())?;

    let cp_rt =
        super::fixtures::connect_raw(&h.pg.direct_dsn("aifina_cp_runtime", "aifina_cp_pw")).await?;
    let rw_rt = super::fixtures::connect_raw(&h.pg.odyssey_runtime_dsn()).await?;
    let router_direct = Arc::new(PlacementRouter::with_control_plane(cp_rt.clone()));
    router_direct.register_pod_pools(h.pod_id.clone(), rw_rt.clone(), rw_rt);
    let direct_store = Arc::new(
        PgEntitlementStore::try_new(
            Arc::clone(&router_direct),
            Some(cp_rt),
            PgLicensingConfig {
                verifying_keys: ring,
                custom_schema_json: None,
                local_instance_id: None,
                local_hw_traits: None,
            },
        )
        .map_err(|e| e.to_string())?,
    );
    let direct_bus = PgCommandBus::new(router_direct, Arc::new(PerOrgTokenBucket::new()))
        .with_entitlement_store(direct_store);
    let bypass_ctx = TenantCtx {
        tenant_id: h.ten_id.clone(),
        org_id: h.org_1.clone(),
        actor_id: ActorId::parse("usr_01J00000000000000000000712").map_err(|e| e.to_string())?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::parse("ses_01J00000000000000000000712")
            .map_err(|e| e.to_string())?,
        active_role_id: "builtin.owner".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let grant = serde_json::from_str(&seat).map_err(|e| e.to_string())?;
    let direct_err = aifina_store_pg::licensing::seat_lease_repo::with_seat_grant(
        Some(grant),
        aifina_ports::CommandBus::dispatch(
            &direct_bus,
            &bypass_ctx,
            CommandEnvelope {
                command_key: "doc.primary.create".to_owned(),
                idempotency_key: "idem_p26_direct_rollback_1".to_owned(),
                payload: json!({ "amount": { "minor": "100", "currency": "RUB" } }),
            },
        ),
    )
    .await
    .err()
    .ok_or_else(|| "direct CommandBus must reject >300s clock rollback".to_owned())?;
    assert_eq!(direct_err.status, 403);
    assert_eq!(direct_err.code, "aifina.license.clock_rollback_detected");

    // Restart Server 2 and bring OS anchor back <= now -> TAMPER_FAIL_CLOSED STILL persists across restart!
    sqlx::query("UPDATE public.lic_clock_anchor SET hwm_epoch_secs = $2 WHERE scope_key = $1")
        .bind(&scope_key)
        .bind(now_s)
        .execute(&h.su)
        .await
        .map_err(|e| e.to_string())?;
    let (_, addr2) = h.boot_server().await?;
    let (st_after_restart, _, _, j_after_restart) = http_call(
        addr2,
        Method::POST,
        "/api/v1/metadata/commands/org.direction.create",
        &[
            ("authorization", auth_owner),
            ("idempotency-key", "idem_p26_after_restart_tamper_1"),
        ],
        Some(direction),
    )
    .await?;
    assert_eq!(st_after_restart, StatusCode::FORBIDDEN);
    assert_eq!(
        j_after_restart["code"],
        "aifina.license.clock_rollback_detected"
    );

    // Corrupt pair (downgrade lic_state.envelope_seq while lic_clock_anchor has seq 2) -> fail closed!
    sqlx::query("UPDATE public.lic_state SET tamper_detected = FALSE, plane_a_state = 'VALID', envelope_seq = 1 WHERE scope_key = $1")
        .bind(&scope_key)
        .execute(&h.su)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query("UPDATE public.lic_clock_anchor SET tamper_detected = FALSE WHERE scope_key = $1")
        .bind(&scope_key)
        .execute(&h.su)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query("UPDATE public.lic_scope_state SET tamper_detected = FALSE WHERE scope_key = $1")
        .bind(&scope_key)
        .execute(&h.su)
        .await
        .map_err(|e| e.to_string())?;
    let (st_pair, _, _, j_pair) = http_call(
        addr2,
        Method::GET,
        "/api/v1/org/entitlements",
        &[("authorization", auth_owner)],
        None,
    )
    .await?;
    assert_eq!(st_pair, StatusCode::FORBIDDEN);
    assert_eq!(j_pair["code"], "aifina.license.clock_rollback_detected");
    Ok(())
}
