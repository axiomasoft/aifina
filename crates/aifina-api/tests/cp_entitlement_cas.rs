//! Control Plane P0-02 CAS, split epochs, `cp_entitlement_applier` 21-table GRANT matrix,
//! `xid8` `CursorReconciler`, and `org_placement` `CommandBus` guard (`PG 19`).
use aifina_api::{PlacementGuardCommandBus, with_expected_placement_epoch};
use aifina_core::*;
use aifina_licensing::{
    PlaneAState, TrustedKeyRing, VerifiedAxlicEnvelope, axlic_issuer::sign_payload_value_as_axlic,
};
use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt};
use aifina_store_pg::{
    CP_TABLE_OWNERSHIP_MATRIX, CursorReconciler, PgPool, apply_control_plane_migrations,
    cp_cas_org_placement,
    licensing::state_cp::{CpApplyEnvelopeOutcome as Out, apply_envelope_to_cp},
};
use aifina_testkit::{
    TestPg19,
    license::{signed_license_for_account, test_signing_key},
};
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock};
use tokio::sync::OnceCell;
const DB: &str = "aifina_cp_cas";
const PW: &str = "cp_cas_pw";
const KID: &str = "axioma-lic-ed25519-2026-q4";
const NOW: i64 = 1_776_100_000;
const TS: u64 = 1_776_100_000_000;
type Res<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
async fn bootstrap() -> Res<(PgPool, PgPool, PgPool)> {
    static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    static INIT: OnceCell<Result<(), String>> = OnceCell::const_new();
    let pg = PG
        .get_or_init(|| TestPg19::start("cp-entitlement-cas", DB, PW))
        .as_ref()
        .map_err(Clone::clone)?;
    let su = PgPool::connect(&pg.dsn(DB, "postgres", PW)).await?;
    INIT.get_or_init(|| async {
        let r = include_str!("../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");
        sqlx::raw_sql(r).execute(&su).await.map_err(|e| e.to_string())?;
        apply_control_plane_migrations(&su).await.map_err(|e| e.to_string())?;
        let p = "ALTER ROLE aifina_cp_runtime PASSWORD 'rt_pw'; ALTER ROLE cp_entitlement_applier PASSWORD 'ap_pw';";
        sqlx::raw_sql(p).execute(&su).await.map_err(|e| e.to_string())?;
        Ok(())
    }).await.as_ref().map_err(Clone::clone)?;
    let rt = PgPool::connect(&pg.dsn(DB, "aifina_cp_runtime", "rt_pw")).await?;
    let ap = PgPool::connect(&pg.dsn(DB, "cp_entitlement_applier", "ap_pw")).await?;
    Ok((su, rt, ap))
}
fn axlic(acct: &str, inst: &str, seq: i64, ep: i64, orgs: u32) -> Res<VerifiedAxlicEnvelope> {
    let sk = test_signing_key();
    let raw = signed_license_for_account(&sk, acct, seq, "2029-12-31T23:59:59Z")?;
    let mut v: Value = serde_json::from_str(&raw)?;
    let p = &mut v["envelope"]["payload"];
    p["planeAInstance"]["instanceId"] = json!(inst);
    p["planeCTariffler"]["tarifflerPolicyEpoch"] = json!(ep);
    p["planeCTariffler"]["quotas"]["maxActiveOrgs"] = json!(orgs);
    let mut ring = TrustedKeyRing::empty();
    ring.insert(KID, sk.verifying_key());
    Ok(sign_payload_value_as_axlic(KID, &sk, p, &ring)?)
}
async fn apply(p: &PgPool, e: &VerifiedAxlicEnvelope) -> Res<Out> {
    Ok(apply_envelope_to_cp(p, e, PlaneAState::Valid, NOW, NOW).await?)
}
struct OkBus;
impl CommandBus for OkBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        let cmd_receipt_id = ctx.correlation_id.clone();
        Box::pin(async move {
            Ok(CommandReceipt {
                cmd_receipt_id,
                status_code: 201,
                data: json!({}),
                idempotency_replayed: false,
            })
        })
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cp_cas_21_table_matrix_xid8_reconciler_and_org_placement_guard() -> Res {
    let (su, rt, ap) = bootstrap().await?;
    let ten = TenantId::from_parts(TS, 0, 1);
    let org = OrgId::from_parts(TS, 0, 1);
    let pod = "pod_cas_01";
    sqlx::query("INSERT INTO aifina_cp.cp_tenant_account(id,owner_identity_id,display_name,tier_plan) VALUES($1,'usr_01J00000000000000000000001','T','PRO') ON CONFLICT DO NOTHING")
        .bind(ten.as_str()).execute(&su).await?;
    sqlx::query("INSERT INTO aifina_cp.cp_pod_catalog(pod_id,tier_kind,region_code,odyssey_rw_endpoint,odyssey_ro_endpoint,direct_pg_migrator_dsn_ref,capacity_max_orgs,status) VALUES($1,'DEDICATED_DB','ru-msk','pg://rw','pg://ro','pg://m',100,'ONLINE_ACCEPTING') ON CONFLICT DO NOTHING")
        .bind(pod).execute(&su).await?;
    sqlx::query("INSERT INTO aifina_cp.cp_tenant_placement(org_id,tenant_account_id,pod_id,db_name,placement_epoch,freeze_state) VALUES($1,$2,$3,$3,1,'ACTIVE') ON CONFLICT DO NOTHING")
        .bind(org.as_str()).bind(ten.as_str()).bind(pod).execute(&su).await?;
    let ia = "inst_01J0000000000000000000000A";
    let ib = "inst_01J0000000000000000000000B";
    let a1 = axlic(ten.as_str(), ia, 1, 2, 3)?;
    let a2 = axlic(ten.as_str(), ia, 2, 2, 4)?;
    let Err(e) = apply_envelope_to_cp(&rt, &a1, PlaneAState::Valid, NOW, NOW).await else {
        return Err("rt".into());
    };
    assert_eq!(e.status, 403);
    let (r1, r2) = tokio::join!(apply(&ap, &a1), apply(&ap, &a2));
    let r1 = r1?;
    let r2 = r2?;
    assert!(matches!(r2, Out::AcceptedAdvance { envelope_seq: 2 }));
    assert!(matches!(
        r1,
        Out::AcceptedAdvance { envelope_seq: 1 }
            | Out::StaleRejected {
                stored_seq: 2,
                incoming_seq: 1
            }
    ));
    let stale_ep = Out::StalePolicyEpoch {
        stored_epoch: 2,
        incoming_epoch: 1,
    };
    let cases = [
        (1, 2, 5, Out::AcceptedAdvance { envelope_seq: 1 }),
        (2, 1, 5, stale_ep),
        (1, 2, 5, Out::IdempotentNoop { envelope_seq: 1 }),
        (1, 2, 9, Out::ConflictQuarantine { stored_seq: 1 }),
    ];
    for (seq, ep, orgs, exp) in cases {
        let got = apply(&ap, &axlic(ten.as_str(), ib, seq, ep, orgs)?).await?;
        assert_eq!(got, exp);
    }
    assert_eq!(CP_TABLE_OWNERSHIP_MATRIX.len(), 21);
    let q = "SELECT has_table_privilege('cp_entitlement_applier',$1,'SELECT'),has_table_privilege('cp_entitlement_applier',$1,'INSERT'),has_table_privilege('cp_entitlement_applier',$1,'UPDATE'),has_table_privilege('cp_entitlement_applier',$1,'DELETE')";
    for (tbl, _, ap_sel, _) in CP_TABLE_OWNERSHIP_MATRIX {
        let fq = format!("aifina_cp.{tbl}");
        let p: (bool, bool, bool, bool) = sqlx::query_as(q).bind(&fq).fetch_one(&su).await?;
        assert_eq!(p, (ap_sel, false, false, false), "{fq}");
    }
    let sig = "aifina_cp.cp_apply_entitlement_envelope(text,text,text,text,text,text,bigint,text,text,text,text,text,text,text,jsonb,bigint,integer,integer,bigint,bigint,bigint,integer,integer,bigint,bigint,text)";
    let fq = "SELECT has_function_privilege('aifina_cp_runtime',$1,'EXECUTE'),has_function_privilege('cp_entitlement_applier',$1,'EXECUTE')";
    let ex: (bool, bool) = sqlx::query_as(fq).bind(sig).fetch_one(&su).await?;
    assert_eq!(ex, (false, true));
    let mut rec = CursorReconciler::default();
    let _ = rec.poll_committed_batch(&rt, pod, 100).await?;
    let ins = "INSERT INTO aifina_cp.cp_entitlement_outbox(tenant_account_id,scope_key,envelope_seq,payload_sha256,envelope_jcs,plane_a_state,target_pod_id) VALUES($1,$2,$3,$4,'{}','VALID',$5)";
    let (mut ta, mut tb) = (su.begin().await?, su.begin().await?);
    for (tx, tag, seq) in [(&mut ta, "a", 101i64), (&mut tb, "b", 102i64)] {
        sqlx::query(ins)
            .bind(ten.as_str())
            .bind(format!("{ten}::{tag}"))
            .bind(seq)
            .bind(tag.repeat(64))
            .bind(pod)
            .execute(&mut **tx)
            .await?;
    }
    tb.commit().await?;
    assert!(rec.poll_committed_batch(&rt, pod, 100).await?.is_empty());
    ta.commit().await?;
    let b = rec.poll_committed_batch(&rt, pod, 100).await?;
    assert_eq!(
        b.iter().map(|r| r.envelope_seq).collect::<Vec<_>>(),
        vec![101, 102]
    );
    assert!(
        b[0].commit_xid < b[1].commit_xid
            && rec.poll_committed_batch(&rt, pod, 100).await?.is_empty()
    );
    let bus = PlacementGuardCommandBus::new(Arc::new(OkBus), None, Some(rt.clone()));
    let ctx = TenantCtx {
        tenant_id: ten,
        org_id: org,
        actor_id: ActorId::from_parts(TS, 0, 1),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(TS, 0, 1),
        active_role_id: "builtin.chief_accountant".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
    };
    let ids = (ctx.org_id.as_str(), ctx.tenant_id.as_str(), pod);
    assert_eq!(cp_cas_org_placement(&rt, ids, 0, "ACTIVE").await?, 1);
    let disp = |ep| {
        let env = CommandEnvelope {
            command_key: "ledger.manual_memo.post".into(),
            idempotency_key: "k1".into(),
            payload: json!({}),
        };
        with_expected_placement_epoch(ep, bus.dispatch(&ctx, env))
    };
    const F: &str = "aifina.sys.placement_fenced";
    assert_eq!(disp(1).await?.status_code, 201);
    assert_eq!(cp_cas_org_placement(&rt, ids, 1, "ACTIVE").await?, 2);
    let s = disp(1).await.err().ok_or("stale")?;
    assert_eq!((s.status, s.code.as_str()), (409, F));
    assert_eq!(
        cp_cas_org_placement(&rt, ids, 2, "MIGRATING_FENCED").await?,
        3
    );
    let f = disp(3).await.err().ok_or("fenced")?;
    assert_eq!((f.status, f.code.as_str()), (409, F));
    Ok(())
}
