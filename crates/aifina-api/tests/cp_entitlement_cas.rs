//! Control Plane P0-02 CAS, prod applier pool, 21-table GRANT matrix, `xid8` reconciler, `org_placement`.
#[path = "support/cp_pg_fixture.rs"]
mod fix;
#[path = "support/seat.rs"]
mod seat;
use aifina_licensing::versioned::axlic_issuer::sign_payload_value_as_axlic as sign_ax;
use aifina_licensing::{PlaneAState, TrustedKeyRing, VerifiedAxlicEnvelope as Env};
use aifina_ports::CommandEnvelope;
use aifina_store_pg::licensing::seat_lease_repo::with_seat_grant;
use aifina_store_pg::metadata_database::seed_pg_org_and_accounts;
use aifina_store_pg::{CP_TABLE_OWNERSHIP_MATRIX as M, licensing::state_cp::*, *};
use fix::*;
use serde_json::{Value, json};
use std::sync::Arc;
const KID: &str = "axioma-lic-ed25519-2026-q4";
const NOW: i64 = 1_776_100_000;
type Acct = (i64, String, String, Option<String>, i64);
fn axlic(acct: &str, inst: &str, seq: i64, ep: i64, orgs: u32) -> Res<Env> {
    let sk = test_signing_key();
    let raw = signed_license_for_account(&sk, acct, seq, "2029-12-31T23:59:59Z")?;
    let mut v: Value = serde_json::from_str(&raw)?;
    let p = &mut v["envelope"]["payload"];
    p["planeAInstance"]["instanceId"] = json!(inst);
    p["planeCTariffler"]["tarifflerPolicyEpoch"] = json!(ep);
    p["planeCTariffler"]["quotas"]["maxActiveOrgs"] = json!(orgs);
    let mut ring = TrustedKeyRing::empty();
    ring.insert(KID, sk.verifying_key());
    let mut issuer = aifina_licensing::versioned::TrustedKeyRing::empty();
    issuer.insert(KID, sk.verifying_key());
    let signed = sign_ax(KID, &sk, p, &issuer)?;
    Ok(aifina_licensing::verify_installed_axlic(
        &signed.envelope_jcs,
        &ring,
        None,
    )?)
}
fn tup(e: &Env, s: i64, i: &str, ep: i64) -> Acct {
    let (h, j) = (e.payload_sha256_hex.clone(), e.envelope_jcs.clone());
    (s, h, j, Some(i.into()), ep)
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cp_cas_21_table_matrix_xid8_reconciler_and_org_placement_guard() -> Res {
    use CpApplyEnvelopeOutcome::*;
    let (ctx, pod) = (human_ctx("builtin.owner"), "pod_cas_01");
    let (db, su, rt, apl) = open_pg("aifina_cp_cas", pod, &ctx).await?;
    let (ten, org) = (ctx.tenant_id.as_str(), ctx.org_id.as_str());
    let (ia, ib) = (
        "inst_01J0000000000000000000000A",
        "inst_01J0000000000000000000000B",
    );
    let (a1, a2) = (axlic(ten, ia, 1, 2, 3)?, axlic(ten, ia, 2, 2, 4)?);
    let ap = |p, e| apply_envelope_to_cp(p, e, PlaneAState::Valid, NOW, NOW);
    assert_eq!(ap(&rt, &a1).await.err().ok_or("rt")?.status, 403);
    let (o, vk) = (<_>::default(), test_signing_key().verifying_key());
    let (tmp, stop) = (tempfile::tempdir()?, CancellationToken::new());
    let prod = boot(&db, (pod, tmp.path(), vk), o, &ctx, stop.clone()).await?;
    let router = Arc::clone(prod.placement_router.as_ref().ok_or("r")?);
    let mut ring = TrustedKeyRing::empty();
    ring.insert(KID, vk);
    let lc = PgLicensingConfig {
        verifying_keys: ring,
        custom_schema_json: None,
        local_instance_id: None,
        local_hw_traits: None,
    };
    let no_ap = PgEntitlementStore::try_new(router.clone(), Some(rt.clone()), lc)?;
    let r = no_ap
        .activate_axlic_for_ctx(&ctx, &a1.envelope_jcs, NOW)
        .await;
    assert_eq!(r.err().ok_or("ap")?.status, 503);
    let st = prod.entitlement_store.as_ref().ok_or("st")?;
    let a1_r = st
        .activate_axlic_for_ctx(&ctx, &a1.envelope_jcs, NOW)
        .await?;
    assert_eq!(a1_r.0.envelope_seq, 1);
    let (r1, r2) = tokio::join!(ap(&apl, &a1), ap(&apl, &a2));
    assert_eq!(r2?, AcceptedAdvance { envelope_seq: 2 });
    let r1 = r1?;
    assert!(matches!(
        r1,
        IdempotentNoop { envelope_seq: 1 }
            | StaleRejected {
                stored_seq: 2,
                incoming_seq: 1
            }
    ));
    let (b1, b2) = (axlic(ten, ib, 1, 2, 5)?, axlic(ten, ib, 2, 3, 6)?);
    let (b3, b2c) = (axlic(ten, ib, 3, 1, 6)?, axlic(ten, ib, 2, 3, 9)?);
    assert_eq!(ap(&apl, &b1).await?, AcceptedAdvance { envelope_seq: 1 });
    const QA: &str = "SELECT last_accepted_envelope_seq,payload_sha256,envelope_jcs,instance_id,account_policy_epoch FROM aifina_cp.cp_account_entitlement WHERE tenant_account_id=$1";
    const QI: &str = "SELECT instance_envelope_seq,payload_sha256 FROM aifina_cp.cp_entitlement_instance_seq WHERE scope_key=$1";
    let ga: Acct = sqlx::query_as(QA).bind(ten).fetch_one(&su).await?;
    assert_eq!(ga, tup(&a2, 2, ia, 2));
    let sc = format!("{ten}::{ib}");
    let ib_r: (i64, String) = sqlx::query_as(QI).bind(&sc).fetch_one(&su).await?;
    assert_eq!(ib_r, (1, b1.payload_sha256_hex.clone()));
    assert_eq!(ap(&apl, &b2).await?, AcceptedAdvance { envelope_seq: 2 });
    let gb: Acct = sqlx::query_as(QA).bind(ten).fetch_one(&su).await?;
    assert_eq!(gb, tup(&b2, 2, ib, 3));
    assert!(matches!(
        ap(&apl, &b3).await?,
        StalePolicyEpoch {
            stored_epoch: 3,
            incoming_epoch: 1
        }
    ));
    assert_eq!(ap(&apl, &b2).await?, IdempotentNoop { envelope_seq: 2 });
    assert_eq!(ap(&apl, &b2c).await?, ConflictQuarantine { stored_seq: 2 });
    let rows: Vec<_> = M.split(',').collect();
    assert_eq!(rows.len(), 21);
    const QM: &str = "SELECT ARRAY[has_table_privilege('cp_entitlement_applier',$1,'SELECT'),has_table_privilege('cp_entitlement_applier',$1,'INSERT'),has_table_privilege('cp_entitlement_applier',$1,'UPDATE'),has_table_privilege('cp_entitlement_applier',$1,'DELETE'),has_table_privilege('aifina_cp_runtime',$1,'SELECT'),has_table_privilege('aifina_cp_runtime',$1,'UPDATE'),has_table_privilege('aifina_cp_runtime',$1,'DELETE')],pg_get_userbyid(c.relowner) FROM pg_class c WHERE c.oid=$1::regclass";
    for spec in rows {
        let (tbl, f) = spec.split_once(':').ok_or("spec")?;
        let fq = format!("aifina_cp.{tbl}");
        let p: (Vec<bool>, String) = sqlx::query_as(QM).bind(&fq).fetch_one(&su).await?;
        let (a, r) = (f.as_bytes()[0] == b'1', f.as_bytes()[1] == b'1');
        let want = vec![a, false, false, false, true, r, false];
        assert_eq!(p, (want, "aifina_cp_owner".into()), "{fq}");
    }
    const SIG: &str = "aifina_cp.cp_apply_entitlement_envelope(text,text,text,text,text,text,bigint,text,text,text,text,text,text,text,jsonb,bigint,integer,integer,bigint,bigint,bigint,integer,integer,bigint,bigint,text)";
    const QF: &str = "SELECT has_function_privilege('aifina_cp_runtime',$1,'EXECUTE'),has_function_privilege('cp_entitlement_applier',$1,'EXECUTE')";
    let ex: (bool, bool) = sqlx::query_as(QF).bind(SIG).fetch_one(&su).await?;
    assert_eq!(ex, (false, true));
    let mut rec = CursorReconciler::default();
    let _ = rec.poll_committed_batch(&rt, pod, 100).await?;
    const INS: &str = "INSERT INTO aifina_cp.cp_entitlement_outbox(tenant_account_id,scope_key,envelope_seq,payload_sha256,envelope_jcs,plane_a_state,target_pod_id) VALUES($1,$1||'::'||$2,$3,repeat($2,64),'{}','VALID',$4)";
    let (mut ta, mut tb) = (su.begin().await?, su.begin().await?);
    for (tx, tag, seq) in [(&mut ta, "a", 101i64), (&mut tb, "b", 102i64)] {
        let q = sqlx::query(INS).bind(ten).bind(tag).bind(seq).bind(pod);
        q.execute(&mut **tx).await?;
    }
    tb.commit().await?;
    assert!(rec.poll_committed_batch(&rt, pod, 100).await?.is_empty());
    ta.commit().await?;
    let b = rec.poll_committed_batch(&rt, pod, 100).await?;
    assert!(b.iter().map(|r| r.envelope_seq).eq([101, 102]) && b[0].commit_xid < b[1].commit_xid);
    assert!(rec.poll_committed_batch(&rt, pod, 100).await?.is_empty());
    const INSX: &str = "INSERT INTO aifina_cp.cp_entitlement_outbox(tenant_account_id,scope_key,envelope_seq,payload_sha256,envelope_jcs,plane_a_state,target_pod_id,commit_xid) VALUES($1,$1||'::c',201,repeat('c',64),'{}','VALID',$2,'99'::xid8),($1,$1||'::d',202,repeat('d',64),'{}','VALID',$2,'100'::xid8)";
    let dp = "pod_digit_01";
    sqlx::query(INSX).bind(ten).bind(dp).execute(&su).await?;
    let mut drec = CursorReconciler::default();
    let p1 = drec.poll_committed_batch(&rt, dp, 1).await?;
    let p2 = drec.poll_committed_batch(&rt, dp, 1).await?;
    assert_eq!((p1[0].envelope_seq, p1[0].commit_xid), (201, 99));
    assert_eq!((p2[0].envelope_seq, p2[0].commit_xid), (202, 100));
    assert!(drec.poll_committed_batch(&rt, dp, 1).await?.is_empty());
    let (pids, pod2, db2) = ((org, ten, pod), "pod_cas_02", "db_cas_02");
    let dp = db.dsn("aifina_runtime", "aifina_rt_pw");
    const POD2: &str = "INSERT INTO aifina_cp.cp_pod_catalog(pod_id,tier_kind,region_code,odyssey_rw_endpoint,odyssey_ro_endpoint,direct_pg_migrator_dsn_ref,capacity_max_orgs,status) VALUES($1,'DEDICATED_DB','ru-msk',$2,$2,'pg://m',100,'ONLINE_ACCEPTING') ON CONFLICT DO NOTHING";
    sqlx::query(POD2).bind(pod2).bind(&dp).execute(&su).await?;
    let ocp = |e, s| cp_cas_org_placement(&rt, pids, e, s);
    let cas = |e, p, d, s| TenantPodRepo::cas_placement_epoch(&rt, org, e, p, d, s);
    let seed = |e| seed_pg_org_and_accounts(&su, ten, org, e, "ACTIVE", false);
    assert_eq!(ocp(0, "ACTIVE").await?, 1);
    assert_eq!(router.resolve(org).await?.placement_epoch, 1);
    let run = |k: &str, grant| {
        let c = CommandEnvelope {
            command_key: "org.note".into(),
            idempotency_key: k.into(),
            payload: json!({}),
        };
        with_seat_grant(Some(grant), prod.command_bus.dispatch(&ctx, c))
    };
    let is_f = |r: Result<_, aifina_core::ProblemDetails>| {
        r.is_err_and(|e| e.status == 409 && e.code == "aifina.sys.placement_fenced")
    };
    let is_rf = |r: Result<_, PgStoreError>| matches!(r, Err(PgStoreError::PlacementFenced(_)));
    let grant = seat::acquire(prod.command_bus.as_ref(), &ctx).await?;
    assert_eq!(run("idem_place_01", grant.clone()).await?.status_code, 201);
    assert_eq!(cas(1, pod, pod, "MIGRATING_FENCED").await?, 2);
    assert!(is_f(run("idem_place_02", grant).await) && is_rf(router.resolve(org).await));
    const QO: &str = "SELECT placement_epoch,freeze_state,pod_id,db_name FROM aifina_cp.org_placement WHERE org_id=$1";
    let sync: (i64, String, String, String) = sqlx::query_as(QO).bind(org).fetch_one(&su).await?;
    assert_eq!(sync, (2, "MIGRATING_FENCED".into(), pod.into(), pod.into()));
    assert_eq!(cas(2, pod2, db2, "ACTIVE").await?, 3);
    seed(3).await?;
    let r3 = router.resolve(org).await?;
    assert!((r3.placement_epoch, r3.pod_id.as_str(), r3.db_name.as_str()) == (3, pod2, db2));
    let grant = seat::acquire(prod.command_bus.as_ref(), &ctx).await?;
    assert_eq!(run("idem_place_03", grant.clone()).await?.status_code, 201);
    assert_eq!(ocp(3, "ACTIVE").await?, 4);
    seed(4).await?;
    assert!(is_f(run("idem_place_04", grant).await));
    let r4 = router.resolve(org).await?;
    assert!((r4.placement_epoch, r4.pod_id.as_str(), r4.db_name.as_str()) == (4, pod, pod));
    let grant = seat::acquire(prod.command_bus.as_ref(), &ctx).await?;
    assert_eq!(run("idem_place_05", grant.clone()).await?.status_code, 201);
    assert_eq!(ocp(4, "MIGRATING_FENCED").await?, 5);
    assert!(is_f(run("idem_place_06", grant.clone()).await) && is_rf(router.resolve(org).await));
    assert_eq!(ocp(5, "ACTIVE").await?, 6);
    assert_eq!(router.resolve(org).await?.placement_epoch, 6);
    const OOB_TP: &str = "UPDATE aifina_cp.cp_tenant_placement SET placement_epoch=7,pod_id=$2,db_name=$3,freeze_state='MIGRATING_FENCED' WHERE org_id=$1";
    let q = sqlx::query(OOB_TP).bind(org).bind(pod2).bind(db2);
    q.execute(&su).await?;
    let get = || TenantPodRepo::get_org_placement(&rt, org);
    let w = get().await?.ok_or("w")?;
    let wp = (w.placement_epoch, &*w.freeze_state, &*w.pod_id, &*w.db_name);
    assert_eq!(wp, (7, "MIGRATING_FENCED", pod2, db2));
    assert!(is_f(run("idem_place_07", grant).await) && is_rf(router.resolve(org).await));
    assert!(ocp(6, "ACTIVE").await.is_err());
    const OOB_OP: &str = "UPDATE aifina_cp.org_placement SET placement_epoch=7,freeze_state='ACTIVE' WHERE org_id=$1";
    sqlx::query(OOB_OP).bind(org).execute(&su).await?;
    let eq = get().await?.ok_or("eq")?;
    assert!((eq.placement_epoch, eq.freeze_state.as_str()) == (7, "MIGRATING_FENCED"));
    assert!(is_rf(router.resolve(org).await));
    stop.cancel();
    Ok(())
}
