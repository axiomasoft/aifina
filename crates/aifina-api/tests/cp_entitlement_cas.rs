//! Control Plane P0-02 CAS, prod applier pool, 21-table GRANT matrix, `xid8` reconciler, `org_placement`.
#[path = "support/cp_pg_fixture.rs"]
mod fix;
use aifina_api::OidcServerConfig;
use aifina_licensing::{
    PlaneAState, TrustedKeyRing, VerifiedAxlicEnvelope as Env,
    axlic_issuer::sign_payload_value_as_axlic as sign_ax,
};
use aifina_ports::CommandEnvelope;
use aifina_store_pg::{
    CP_TABLE_OWNERSHIP_MATRIX as M, CursorReconciler, PgEntitlementStore, PgLicensingConfig,
    cp_cas_org_placement, licensing::state_cp::*, metadata_database::seed_pg_org_and_accounts,
};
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
    Ok(sign_ax(KID, &sk, p, &ring)?)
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
    let ia = "inst_01J0000000000000000000000A";
    let ib = "inst_01J0000000000000000000000B";
    let (a1, a2) = (axlic(ten, ia, 1, 2, 3)?, axlic(ten, ia, 2, 2, 4)?);
    let ap = |p, e| apply_envelope_to_cp(p, e, PlaneAState::Valid, NOW, NOW);
    assert_eq!(ap(&rt, &a1).await.err().ok_or("rt")?.status, 403);
    let vk = test_signing_key().verifying_key();
    let (tmp, stop) = (tempfile::tempdir()?, CancellationToken::new());
    let o = OidcServerConfig::default();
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
    let err = no_ap
        .activate_axlic_for_ctx(&ctx, &a1.envelope_jcs, NOW)
        .await
        .err()
        .ok_or("ap")?;
    assert_eq!(err.status, 503);
    let st = prod.entitlement_store.as_ref().ok_or("st")?;
    assert_eq!(
        st.activate_axlic_for_ctx(&ctx, &a1.envelope_jcs, NOW)
            .await?
            .0
            .envelope_seq,
        1
    );

    let (r1, r2) = tokio::join!(ap(&apl, &a1), ap(&apl, &a2));
    assert_eq!(r2?, AcceptedAdvance { envelope_seq: 2 });
    let r1 = r1?;
    let sr = StaleRejected {
        stored_seq: 2,
        incoming_seq: 1,
    };
    assert!(r1 == IdempotentNoop { envelope_seq: 1 } || r1 == sr);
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
    let sp = StalePolicyEpoch {
        stored_epoch: 3,
        incoming_epoch: 1,
    };
    assert_eq!(ap(&apl, &b3).await?, sp);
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
    let (p1, p2) = (
        drec.poll_committed_batch(&rt, dp, 1).await?,
        drec.poll_committed_batch(&rt, dp, 1).await?,
    );
    assert_eq!((p1[0].envelope_seq, p1[0].commit_xid), (201, 99));
    assert_eq!((p2[0].envelope_seq, p2[0].commit_xid), (202, 100));
    assert!(drec.poll_committed_batch(&rt, dp, 1).await?.is_empty());

    let pids = (org, ten, pod);
    assert_eq!(cp_cas_org_placement(&rt, pids, 0, "ACTIVE").await?, 1);
    assert_eq!(router.resolve(org).await?.placement_epoch, 1);
    let run = |k: &str| {
        let c = CommandEnvelope {
            command_key: "org.note".into(),
            idempotency_key: k.into(),
            payload: json!({}),
        };
        prod.command_bus.dispatch(&ctx, c)
    };
    assert_eq!(run("idem_place_guard_01").await?.status_code, 201);
    assert_eq!(cp_cas_org_placement(&rt, pids, 1, "ACTIVE").await?, 2);
    seed_pg_org_and_accounts(&su, ten, org, 2, "ACTIVE", false).await?;
    let s1 = run("idem_place_guard_02").await.err().ok_or("s1")?;
    assert!(s1.status == 409 && s1.code == "aifina.sys.placement_fenced");
    assert_eq!(router.resolve(org).await?.placement_epoch, 2);
    assert_eq!(run("idem_place_guard_03").await?.status_code, 201);
    assert_eq!(
        cp_cas_org_placement(&rt, pids, 2, "MIGRATING_FENCED").await?,
        3
    );
    let s2 = run("idem_place_guard_04").await.err().ok_or("s2")?;
    assert!(s2.status == 409 && s2.code == "aifina.sys.placement_fenced");
    stop.cancel();
    Ok(())
}
