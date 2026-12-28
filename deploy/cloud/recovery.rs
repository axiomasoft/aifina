//! Restore the control plane to before a renewal. The payment gateway and live pod survive.
use super::*;
use aifina_api::{
    ApiState, BffSessionStore, DistributedAuthEpochCache, build_router, sign_ed25519_jws,
};
use aifina_licensing::{CreditReserveRequest, CreditSettleRequest, Tx1LeaseBinding};
use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, HumanActorProof};
use aifina_store_pg::{
    ClaimDisasterRecoveryWriterCommand, CpRuntimeAuthorityIssuer, EffectDispatchGateway,
    ExternalEffectGatewayPort, ExternalEffectSendRequest, ExternalGatewayOutcome, PgCommandBus,
    PgEntitlementStore, PgLicensingConfig, PgStoreError, PlacementRouter,
    RuntimeAuthorityGuard as Guard, RuntimeAuthorityTokenV1, SignedReconciliationClearance,
    cp_bump_auth_epoch, generate_lineage_uuid_v4,
    licensing::{seat_lease_repo::with_seat_grant, state_cp::sync_account_org_quotas_cp_and_pod},
};
use aifina_store_pg::{TenantPrologueCtx, begin_write_tx, licensing::credits::CreditEvent};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

struct Gateway(std::path::PathBuf, AtomicUsize);
impl ExternalEffectGatewayPort for Gateway {
    fn send_effect<'a>(
        &'a self,
        key: &'a str,
        req: &'a ExternalEffectSendRequest,
    ) -> BoxFuture<'a, ExternalGatewayOutcome> {
        Box::pin(async move {
            self.1.fetch_add(1, Ordering::SeqCst);
            let path = self.0.join(key);
            match std::fs::write(path, req.effect_seq.to_string()) {
                Ok(()) => ExternalGatewayOutcome::Confirmed {
                    external_receipt_ref: "paid".into(),
                },
                Err(e) => ExternalGatewayOutcome::Rejected {
                    reason: e.to_string(),
                },
            }
        })
    }
    fn query_receipt<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async move {
            std::fs::read_to_string(self.0.join(key))
                .map(Some)
                .map_err(|e| e.to_string())
        })
    }
}

pub(super) fn pg_command(pg: &TestPg19, script: &str) -> Res<String> {
    let name = pg.container_name();
    docker(&["exec", "-u", "postgres", name, "sh", "-ec", script])
}

async fn snapshot(pg: &TestPg19, cp: &PgPool) -> Res {
    pg_command(pg, "pgbackrest --stanza=dedicated --type=full backup")?;
    sqlx::query("SELECT pg_create_restore_point('before_renewal')")
        .execute(cp)
        .await?;
    pg_command(pg, "pgbackrest --stanza=dedicated check")?;
    Ok(())
}

async fn restore(pg: &TestPg19) -> Res<PgPool> {
    pg_command(pg,"path=/var/lib/postgresql/restored
        pgbackrest --stanza=dedicated --pg1-path=$path --type=name --target=before_renewal --target-action=promote restore
        pg_ctl -D $path -l /var/lib/postgresql/recovery.log -o '-p 5433 -c archive_mode=off -c hot_standby=off' -w start || { cat /var/lib/postgresql/recovery.log; exit 1; }")?;
    let addr = docker(&["port", pg.container_name(), "5433/tcp"])?;
    let cp = PgPool::connect(&format!("postgres://postgres:testpw@{addr}/control")).await?;
    let recovering: bool = sqlx::query_scalar("SELECT pg_is_in_recovery()")
        .fetch_one(&cp)
        .await?;
    assert!(!recovering);
    Ok(cp)
}

async fn session(cp: &PgPool, ctx: &TenantCtx, policy: u64, expected: u16, code: &str) -> Res {
    let mut api = ApiState::new(Default::default(), Default::default());
    api.set_clock_override_epoch_secs(Some(NOW));
    api.authz
        .set_governance_mode(&ctx.org_id, aifina_api::SodGovernanceMode::SoloFasttrack);
    api.authz.grant_role(
        aifina_authz::UserRoleAssignment {
            id: "asn_owner_recovery".into(),
            org_id: ctx.org_id.clone(),
            user_id: ctx.actor_id.to_string(),
            role_id: "builtin.owner".into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "usr_root".into(),
            grant_reason: "recovery_fixture".into(),
        },
        aifina_api::SodGovernanceMode::SoloFasttrack,
    )?;
    api.bff_sessions = Arc::new(BffSessionStore::with_cp_pool(Some(cp.clone())));
    api.auth_epochs = Arc::new(DistributedAuthEpochCache::with_cp_pool(Some(cp.clone())));
    let key = signer();
    api.oidc_jwks
        .register_verifying_key("portal", key.verifying_key());
    let claims = json!({"sub":ctx.actor_id.as_str(),"org":ctx.org_id.as_str(),"ten":ctx.tenant_id.as_str(),
        "sid":ctx.session_id.as_str(),"role":"builtin.owner","actor_kind":"human",
        "policy_epoch_gen":policy,"policy_epoch":1,"staff_epoch_gen":1,"staff_epoch":1,"exp":NOW+900});
    let token = sign_ed25519_jws("portal", Some("at+jwt"), &claims, &key)?;
    let req = Request::post("/api/v1/auth/bff/session")
        .header("Host", "app.aifina.ru")
        .header("Origin", "https://app.aifina.ru")
        .header("Sec-Fetch-Site", "same-origin")
        .header("Authorization", format!("Bearer {token}"))
        .body(Body::empty())?;
    let res = build_router(Arc::new(api)).oneshot(req).await?;
    assert_eq!(res.status().as_u16(), expected);
    if expected == 401 {
        let v: Value = serde_json::from_slice(&to_bytes(res.into_body(), 65536).await?)?;
        assert_eq!(v["code"], code);
    }
    Ok(())
}

fn issuer(cp: &PgPool) -> CpRuntimeAuthorityIssuer {
    CpRuntimeAuthorityIssuer::new(
        cp.clone(),
        "authority",
        SigningKey::from_bytes(&[33; 32]),
        Default::default(),
    )
}

fn entitlement(
    cp: &PgPool,
    dp: &PgPool,
    inst: &str,
) -> Res<(Arc<PlacementRouter>, PgEntitlementStore)> {
    let routes = Arc::new(PlacementRouter::with_control_plane(cp.clone()));
    routes.register_pod_pools(inst, dp.clone(), dp.clone());
    let store = PgEntitlementStore::try_new(
        routes.clone(),
        Some(cp.clone()),
        PgLicensingConfig {
            verifying_keys: license_keys(),
            custom_schema_json: None,
            local_instance_id: None,
            local_hw_traits: None,
        },
    )?;
    Ok((routes, store))
}

async fn dispatch_ai(
    store: &PgEntitlementStore,
    dp: &PgPool,
    ctx: &TenantCtx,
) -> Res<CreditSettleRequest> {
    let scope = TenantPrologueCtx::from_verified_tenant_ctx(ctx, 1, false)?;
    let mut tx = begin_write_tx(dp, &scope).await?;
    let id = erp_sdk_core::CommandReceiptId::generate().to_string();
    let lease = erp_sdk_core::CommandReceiptId::generate().to_string();
    sqlx::query("INSERT INTO cmd_receipt(org_id,id,command_type,idempotency_key,payload_sha256,status,
        lease_token,lease_until_epoch_secs,created_at,updated_at)
        VALUES($1,$2,'agent.provider_round',$2,repeat('a',64),'IN_PROGRESS',$3,extract(epoch from now())::bigint+300,1,1)")
        .bind(ctx.org_id.as_str()).bind(&id).bind(&lease).execute(tx.conn()).await?;
    tx.commit().await?;
    let reserve = CreditReserveRequest {
        tenant_account_id: ctx.tenant_id.to_string(),
        org_id: ctx.org_id.to_string(),
        billing_month: "2026-12".into(),
        plan_id: PrefixedUlid::generate("pln")?.to_string(),
        step: "1".into(),
        request_fingerprint: "a".repeat(64),
        max_estimated_minor: 5000,
        requested_ttl_secs: 300,
        tx1_binding: Some(Tx1LeaseBinding {
            cmd_receipt_id: id,
            lease_token: lease,
            deadline_epoch_secs: None,
        }),
    };
    let hold = store.reserve_ai_credits(ctx, &reserve).await?;
    let req = CreditSettleRequest {
        tenant_account_id: ctx.tenant_id.to_string(),
        billing_month: "2027-01".into(),
        operation_key: hold.operation_key_uuid,
        lease_token: hold.lease_token,
        actual_minor: 4321,
    };
    store
        .apply_credit_event(ctx, &req, CreditEvent::Dispatch)
        .await?;
    Ok(req)
}

async fn wallet(cp: &PgPool, ctx: &TenantCtx, state: &str, held: i64, spent: i64) -> Res {
    // Activation also seeds an empty wallet for the renewal month. Include
    // every reservation and every nonzero balance, even outside December.
    let rows: Vec<(String, String, i64, i64, i64, String, String)> = sqlx::query_as(
        "SELECT b.period_ym,r.state,b.reserved_minor,b.spent_minor,r.settled_minor,r.currency,r.tariff
         FROM aifina_cp.cp_account_ai_credit_budget b
         LEFT JOIN aifina_cp.cp_account_ai_credit_reservation r USING(tenant_account_id,period_ym)
         WHERE b.tenant_account_id=$1 AND
            (r.id IS NOT NULL OR b.spent_minor<>0 OR b.reserved_minor<>0 OR b.debt_minor<>0)",
    )
    .bind(ctx.tenant_id.as_str())
    .fetch_all(cp)
    .await?;
    assert_eq!(
        rows,
        [(
            "2026-12".into(),
            state.into(),
            held,
            spent,
            spent,
            "RUB".into(),
            "addon:ai_subscription@1".into()
        )]
    );
    Ok(())
}

pub(super) async fn exercise(
    pg: &TestPg19,
    cp: &PgPool,
    ap: &PgPool,
    dp: &PgPool,
    ctx: &TenantCtx,
    inst: &str,
) -> Res {
    let org = ctx.org_id.as_str();
    let staff = ctx.actor_id.as_str();
    let tenant = ctx.tenant_id.as_str();
    let dir = tempfile::tempdir()?;
    let gateway = Gateway(dir.path().into(), AtomicUsize::new(0));
    let original = issuer(cp);
    let at = NOW * 1000;
    sync_account_org_quotas_cp_and_pod(cp, dp, ctx, 1, tenant, 10, NOW).await?;
    let boot = async |issuer: &CpRuntimeAuthorityIssuer| -> Res<RuntimeAuthorityTokenV1> {
        let token = issuer.issue_token(org, inst, at, 120000).await?;
        let keys = issuer.trusted_keys();
        let admission =
            Guard::verify_boot_admission(dp, ctx, 1, issuer, Some(&token), keys, at).await?;
        assert!(admission.allow_workers);
        Ok(token)
    };
    let token = boot(&original).await?;
    session(cp, ctx, 1, 201, "").await?;
    let (_, original_store) = entitlement(cp, dp, inst)?;
    let usage = dispatch_ai(&original_store, dp, ctx).await?;
    snapshot(pg, cp).await?;
    // The provider observed usage after the restore point. Lose the SETTLE response.
    // Keep the provider receipt outside both databases. Discard the in-memory
    // request, so recovery can use only the independent record and restored data.
    let provider = tempfile::tempdir()?;
    let path = provider.path().join("usage.jcs");
    std::fs::write(
        &path,
        erp_sdk_core::canonicalize_jcs_bytes(&json!({
            "operation": usage.operation_key, "account": tenant,
            "usage": {"currency":"RUB", "minor":usage.actual_minor.to_string()}
        }))?,
    )?;
    original_store.settle_ai_credits(ctx, &usage).await?;
    drop(usage);
    drop(original_store);
    wallet(cp, ctx, "SETTLED", 0, 4321).await?;
    let payment = ExternalEffectSendRequest {
        org_id: org.into(),
        cmd_id: "cmd_01J00000000000000000000009".into(),
        effect_seq: 1,
        gateway_kind: "BANK".into(),
        payload_jcs: r#"{"amount":{"currency":"USD","minor":"2500"}}"#.into(),
    };
    let send = async |issuer: &CpRuntimeAuthorityIssuer, token: &RuntimeAuthorityTokenV1| {
        let keys = issuer.trusted_keys();
        EffectDispatchGateway::dispatch_effect(dp, ctx, issuer, token, keys, &gateway, &payment, at)
            .await
    };
    let sent = send(&original, &token).await?;
    assert_eq!(sent.state, "SENT");
    let paid = activate(ap, tenant, 2).await?;
    let revoked = cp_bump_auth_epoch(cp, "staff", staff, false).await?;
    assert_eq!(revoked.counter, 2);
    session(cp, ctx, 1, 401, "aifina.auth.partner_staff_revoked").await?;
    original.bump_writer_epoch_for_pitr(org, 1).await?;

    let restored = restore(pg).await?;
    let auth = issuer(&restored);
    let ledger = auth.load_ledger(org).await?.ok_or("missing ledger")?;
    assert_eq!(
        (ledger.expected_writer_epoch, ledger.high_water_effect_seq),
        (1, 0)
    );
    // 1. Independent gateway receipt survives the physical rewind.
    let receipt = gateway.query_receipt(&sent.idempotency_key).await?;
    let watermark: i64 = receipt.ok_or("receipt")?.parse()?;
    assert_eq!(watermark, 1);
    // 2. Fence before accepting traffic. A stale writer CAS cannot clear the fence.
    assert_eq!(auth.bump_writer_epoch_for_pitr(org, 1).await?, 2);
    let stale = sqlx::query("SELECT aifina_cp.cp_bump_writer_epoch_for_pitr($1,1)")
        .bind(org)
        .execute(&restored)
        .await
        .err()
        .ok_or("stale CAS accepted")?;
    let state = stale.as_database_error().and_then(|e| e.code());
    assert_eq!(state.as_deref(), Some("55000"));
    for (kind, id) in [("policy", org), ("staff", staff)] {
        let pair = cp_bump_auth_epoch(&restored, kind, id, true).await?;
        assert_eq!((pair.generation, pair.counter), (2, 1));
    }
    assert!(matches!(
        auth.issue_token(org, inst, at, 120000).await,
        Err(PgStoreError::AuthorityFenced(_))
    ));
    // 3. Reconcile the signed renewal against the external activation and receipt.
    let hash = || {
        sqlx::query_scalar::<_,String>("SELECT payload_sha256 FROM aifina_cp.cp_account_entitlement WHERE tenant_account_id=$1").bind(tenant).fetch_one(&restored)
    };
    assert_ne!(hash().await?, paid);
    let fenced = async || {
        Ok::<_, PgStoreError>(
            auth.load_ledger(org)
                .await?
                .is_some_and(|l| l.fenced_pitr_quarantine),
        )
    };
    assert!(fenced().await?);
    assert_eq!(activate(&restored, tenant, 2).await?, paid);
    assert_eq!(hash().await?, paid);
    wallet(&restored, ctx, "DISPATCHING", 5000, 0).await?;
    let record: Value = serde_json::from_slice(&std::fs::read(path)?)?;
    assert_eq!(record["account"], tenant);
    assert_eq!(record["usage"]["currency"], "RUB");
    let operation_key = record["operation"].as_str().ok_or("operation")?.to_owned();
    let lease_token = sqlx::query_scalar(
        "SELECT lease_token FROM aifina_cp.cp_account_ai_credit_reservation
         WHERE tenant_account_id=$1 AND org_id=$2 AND operation_key_uuid=$3 AND state='DISPATCHING'"
    ).bind(tenant).bind(org).bind(&operation_key).fetch_one(&restored).await?;
    let mut usage = CreditSettleRequest {
        tenant_account_id: tenant.to_owned(),
        billing_month: "2027-01".into(),
        operation_key,
        lease_token,
        actual_minor: record["usage"]["minor"].as_str().ok_or("usage")?.parse()?,
    };
    for _ in 0..2 {
        let (_, reopened) = entitlement(&restored, dp, inst)?;
        let result = reopened.settle_ai_credits(ctx, &usage).await?.ledger;
        assert_eq!(
            (
                result.reserved_minor,
                result.spent_minor,
                result.limit_minor
            ),
            (0, 4321, 500000)
        );
        wallet(&restored, ctx, "SETTLED", 0, 4321).await?;
    }
    usage.actual_minor = 4322;
    let (_, reopened) = entitlement(&restored, dp, inst)?;
    let conflict = reopened
        .settle_ai_credits(ctx, &usage)
        .await
        .err()
        .ok_or("accepted conflicting settlement")?;
    assert_eq!(
        (conflict.status, conflict.code.as_str()),
        (409, "aifina.conflict.revision_mismatch")
    );
    assert!(fenced().await?);
    // 4. Probe both stale dimensions and the still-unexpired zombie token while quarantined.
    session(&restored, ctx, 1, 401, "aifina.auth.policy_epoch_stale").await?;
    session(&restored, ctx, 2, 401, "aifina.auth.partner_staff_revoked").await?;
    let retry = send(&auth, &token).await;
    assert!(matches!(retry, Err(PgStoreError::WriterSuperseded(_))));
    assert_eq!(gateway.1.load(Ordering::SeqCst), 1);
    // 5. Only after all checks pass, explicitly promote and retry through the real gateway.
    let fresh = generate_lineage_uuid_v4()?;
    let owner = SigningKey::from_bytes(&[65; 32]);
    let claim = json!({"orgId":org,"originLineageId":ledger.origin_lineage_id,"proposedActiveLineageId":fresh,"recoveryNonce":"restore"});
    let signature = hex::encode(owner.sign(&canonicalize_jcs_bytes(&claim)?).to_bytes());
    let clearance = SignedReconciliationClearance::sign(
        org.into(),
        fresh.to_owned(),
        watermark,
        staff.into(),
        at,
        &owner,
    )?;
    let mut command = ClaimDisasterRecoveryWriterCommand {
        org_id: org.into(),
        proposed_active_lineage_id: fresh,
        recovery_nonce: "restore".into(),
        owner_recovery_signature_hex: signature,
        human_proof: HumanActorProof {
            actor_user_id: ctx.actor_id.clone(),
            session_id: ctx.session_id.clone(),
            proof_token: "confirmed".into(),
            issued_at_epoch_seconds: NOW,
            max_age_seconds: 60,
        },
        signed_clearance: None,
    };
    let migrator =
        PgPool::connect(&pg.dsn(&inst.to_lowercase(), "aifina_migrator", "migrate")).await?;
    let owner_key = owner.verifying_key();
    let promote = async |cmd: &ClaimDisasterRecoveryWriterCommand| {
        Guard::claim_disaster_recovery_writer(
            dp, &migrator, ctx, 1, &auth, &gateway, &owner_key, cmd, at,
        )
        .await
    };
    let err = promote(&command).await.err().ok_or("seat required")?;
    assert_eq!(err.to_problem_details().code, "SEAT_LEASE_INVALID");
    let (routes, store) = entitlement(&restored, dp, inst)?;
    let bus = PgCommandBus::new(routes, Default::default()).with_entitlement_store(store.into());
    let seat = bus.dispatch(ctx, CommandEnvelope {
        command_key: "lic.seat.acquire".into(),
        idempotency_key: erp_sdk_core::CommandReceiptId::generate().to_string(),
        payload: json!({"productCode":aifina_licensing::PRODUCT_CODE,"executionContextId":"recovery","clientKind":"web_browser"}),
    }).await?;
    let promoted = with_seat_grant(Some(serde_json::from_value(seat.data)?), async {
        let denied = promote(&command).await;
        assert!(matches!(&denied,Err(PgStoreError::AuthorityFenced(e)) if e=="signed reconciliation clearance required before activating DR writer"), "{denied:?}");
        assert!(fenced().await?);
        command.signed_clearance = Some(clearance);
        promote(&command).await
    }).await?;
    assert_eq!(
        (promoted.promoted_writer_epoch, promoted.quarantined_count),
        (3, 0)
    );
    assert!(!fenced().await?);
    wallet(&restored, ctx, "SETTLED", 0, 4321).await?;
    let live = boot(&auth).await?;
    let replay = send(&auth, &live).await?;
    assert_eq!(replay.external_receipt_ref.as_deref(), Some("paid"));
    assert_eq!(gateway.1.load(Ordering::SeqCst), 1);
    assert_eq!(std::fs::read_dir(dir.path())?.count(), 1);
    Ok(())
}

/// Run separately from the provisioning saga, which owns the same cluster and restore path.
#[tokio::test]
#[ignore = "requires exclusive use of the physical recovery fixture"]
async fn bff_epochs_after_physical_restore() -> Res {
    let pg = server()?;
    pg_command(pg, "pgbackrest --stanza=dedicated stanza-create")?;
    let ctx = human_ctx("builtin.owner");
    let inst = PrefixedUlid::generate("inst")?.to_string();
    let cp = bootstrap(pg, &ctx, &inst).await?;
    let org = ctx.org_id.as_str();
    let staff = ctx.actor_id.as_str();
    sqlx::query("SELECT aifina_cp.commit_dedicated_placement($1,$2,$3,lower($3))")
        .bind(ctx.tenant_id.as_str())
        .bind(org)
        .bind(&inst)
        .execute(&cp)
        .await?;
    session(&cp, &ctx, 1, 201, "").await?;
    snapshot(pg, &cp).await?;
    cp_bump_auth_epoch(&cp, "staff", staff, false).await?;
    session(&cp, &ctx, 1, 401, "aifina.auth.partner_staff_revoked").await?;

    let restored = restore(pg).await?;
    issuer(&restored).bump_writer_epoch_for_pitr(org, 1).await?;
    for (kind, id) in [("policy", org), ("staff", staff)] {
        let pair = cp_bump_auth_epoch(&restored, kind, id, true).await?;
        assert_eq!((pair.generation, pair.counter), (2, 1));
    }
    session(&restored, &ctx, 1, 401, "aifina.auth.policy_epoch_stale").await?;
    session(&restored, &ctx, 2, 401, "aifina.auth.partner_staff_revoked").await
}
