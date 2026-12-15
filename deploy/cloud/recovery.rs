//! Restore the control plane to before a renewal. The payment gateway and live pod survive.
use super::*;
use aifina_api::{ApiState, DistributedAuthEpochCache, build_router, sign_ed25519_jws};
use aifina_ports::{BoxFuture, HumanActorProof};
use aifina_store_pg::{
    ClaimDisasterRecoveryWriterCommand, CpRuntimeAuthorityIssuer, EffectDispatchGateway,
    ExternalEffectGatewayPort, ExternalEffectSendRequest, ExternalGatewayOutcome, PgStoreError,
    RuntimeAuthorityGuard, SignedReconciliationClearance, cp_bump_auth_epoch,
    generate_lineage_uuid_v4,
};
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

fn pg_command(pg: &TestPg19, script: &str) -> Res<String> {
    docker(&[
        "exec",
        "-u",
        "postgres",
        pg.container_name(),
        "sh",
        "-ec",
        script,
    ])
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
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT pg_is_in_recovery()")
            .fetch_one(&cp)
            .await?
    );
    Ok(cp)
}

async fn session(cp: &PgPool, ctx: &TenantCtx, policy: u64, expected: u16, code: &str) -> Res {
    let mut api = ApiState::new(Default::default(), Default::default());
    api.set_clock_override_epoch_secs(Some(NOW));
    api.auth_epochs = Arc::new(DistributedAuthEpochCache::with_cp_pool(Some(cp.clone())));
    let key = signer();
    api.oidc_jwks
        .register_verifying_key("portal", key.verifying_key());
    let claims = json!({"sub":ctx.actor_id.as_str(),"org":ctx.org_id.as_str(),"ten":ctx.tenant_id.as_str(),
        "sid":ctx.session_id.as_str(),"role":"builtin.owner","actor_kind":"human",
        "policy_epoch_gen":policy,"policy_epoch":1,"staff_epoch_gen":1,"staff_epoch":1,"exp":NOW+900});
    let token = sign_ed25519_jws("portal", Some("at+jwt"), &claims, &key)?;
    let req = Request::post("/api/v1/auth/bff/session")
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
    let token = original.issue_token(org, inst, at, 120000).await?;
    let boot = RuntimeAuthorityGuard::verify_boot_admission(
        dp,
        ctx,
        1,
        &original,
        Some(&token),
        original.trusted_keys(),
        at,
    )
    .await?;
    assert!(boot.allow_workers);
    session(cp, ctx, 1, 201, "").await?;
    snapshot(pg, cp).await?;
    let payment = ExternalEffectSendRequest {
        org_id: org.into(),
        cmd_id: "cmd_01J00000000000000000000009".into(),
        effect_seq: 1,
        gateway_kind: "BANK".into(),
        payload_jcs: r#"{"amount":{"currency":"USD","minor":"2500"}}"#.into(),
    };
    let sent = EffectDispatchGateway::dispatch_effect(
        dp,
        ctx,
        &original,
        &token,
        original.trusted_keys(),
        &gateway,
        &payment,
        at,
    )
    .await?;
    assert_eq!(sent.state, "SENT");
    let paid = activate(ap, tenant, 2).await?;
    assert_eq!(
        cp_bump_auth_epoch(cp, "staff", staff, false).await?.counter,
        2
    );
    session(cp, ctx, 1, 401, "aifina.auth.partner_staff_revoked").await?;
    original.bump_writer_epoch_for_pitr(org, 1).await?;

    let restored = restore(pg).await?;
    let auth = issuer(&restored);
    let ledger = auth
        .load_ledger(org)
        .await?
        .ok_or("restore missing ledger")?;
    assert_eq!(
        (ledger.expected_writer_epoch, ledger.high_water_effect_seq),
        (1, 0)
    );
    // 1. Independent gateway receipt survives the physical rewind.
    let watermark: i64 = gateway
        .query_receipt(&sent.idempotency_key)
        .await?
        .ok_or("receipt")?
        .parse()?;
    assert_eq!(watermark, 1);
    // 2. Fence before accepting traffic. A stale writer CAS cannot clear the fence.
    assert_eq!(auth.bump_writer_epoch_for_pitr(org, 1).await?, 2);
    let stale = sqlx::query("SELECT aifina_cp.cp_bump_writer_epoch_for_pitr($1,1)")
        .bind(org)
        .execute(&restored)
        .await
        .err()
        .ok_or("stale CAS accepted")?;
    assert_eq!(
        stale.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("55000")
    );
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
    assert!(
        auth.load_ledger(org)
            .await?
            .ok_or("missing fence")?
            .fenced_pitr_quarantine
    );
    assert_eq!(activate(&restored, tenant, 2).await?, paid);
    assert_eq!(hash().await?, paid);
    // 4. Probe both stale dimensions and the still-unexpired zombie token while quarantined.
    session(&restored, ctx, 1, 401, "aifina.auth.policy_epoch_stale").await?;
    session(&restored, ctx, 2, 401, "aifina.auth.partner_staff_revoked").await?;
    let retry = EffectDispatchGateway::dispatch_effect(
        dp,
        ctx,
        &auth,
        &token,
        auth.trusted_keys(),
        &gateway,
        &payment,
        at,
    )
    .await;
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
    let denied = RuntimeAuthorityGuard::claim_disaster_recovery_writer(
        dp, &migrator, ctx, 1, &auth, &gateway, &owner_key, &command, at,
    )
    .await;
    assert!(
        matches!(denied,Err(PgStoreError::AuthorityFenced(ref e)) if e.contains("signed reconciliation clearance required"))
    );
    assert!(
        auth.load_ledger(org)
            .await?
            .ok_or("lost ledger")?
            .fenced_pitr_quarantine
    );
    command.signed_clearance = Some(clearance);
    let promoted = RuntimeAuthorityGuard::claim_disaster_recovery_writer(
        dp, &migrator, ctx, 1, &auth, &gateway, &owner_key, &command, at,
    )
    .await?;
    assert_eq!(
        (promoted.promoted_writer_epoch, promoted.quarantined_count),
        (3, 0)
    );
    let live = auth.issue_token(org, inst, at, 120000).await?;
    let boot = RuntimeAuthorityGuard::verify_boot_admission(
        dp,
        ctx,
        1,
        &auth,
        Some(&live),
        auth.trusted_keys(),
        at,
    )
    .await?;
    assert!(boot.allow_workers);
    let replay = EffectDispatchGateway::dispatch_effect(
        dp,
        ctx,
        &auth,
        &live,
        auth.trusted_keys(),
        &gateway,
        &payment,
        at,
    )
    .await?;
    assert_eq!(replay.external_receipt_ref.as_deref(), Some("paid"));
    assert_eq!(gateway.1.load(Ordering::SeqCst), 1);
    assert_eq!(std::fs::read_dir(dir.path())?.count(), 1);
    Ok(())
}
