//! USN onboarding, L27 Dual-DB parity, and encrypted SQLite3MC host restart verification.
#![forbid(unsafe_code)]
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, canonicalize_jcs_string};
use aifina_testkit::{document_scenario::Call, usn_scenario, vat_scenario::fixtures};
use serde_json::json;
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
use journal_host::*;

const PASSWORD: &str = "StoreTesting#2026!";
const COA: &str = include_str!("../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
const Q_ORG: &str = "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES (?1,1000,?2,'RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING";
const Q_BIND: &str = "INSERT INTO lic_org_scope_binding(org_id,scope_key,account_id,updated_at) SELECT ?1,scope_key,account_id,updated_at FROM lic_org_scope_binding WHERE org_id=?2";
const Q_OB: &str = "SELECT payload_jcs,(SELECT COUNT(*) FROM sys_outbox WHERE org_id=?1 AND topic='ru.usn.osno_catchup_isf') FROM sys_outbox WHERE org_id=?1 AND topic='ru.usn.osno_catchup_isf' AND status='PENDING'";
const Q_PROP: &str = "SELECT COUNT(*) FROM tax_amendment_proposal WHERE org_id=?1 AND event_id=?2";

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
macro_rules! stop {
    ($c:expr) => {{
        shutdown_graceful(&$c, 5000).await.map_err(err)?;
        drop($c);
    }};
}

#[tokio::test]
async fn posted_cash_and_lot_sources_feed_the_scoped_book_and_survive_encrypted_restart()
-> Result<(), String> {
    let (root, dir, seal, org, init) = initialize().await?;
    stop!(init.core);
    let store = root.path().join("store");
    let rel = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    let (seed, sources, hard) = usn_scenario::seed_with_hardening(&org)?;
    let org_b = OrgId::generate();
    let (seed_b, late_b, bdocs) = usn_scenario::seed_backdated(&org_b)?;
    encrypted_connection::with_encrypted_conn(&store, |c| {
        let tx = c.unchecked_transaction().map_err(err)?;
        for (id, nm) in [(&org, "USN"), (&org_b, "USN-B")] {
            tx.execute(Q_ORG, [id.as_str(), nm]).map_err(err)?;
            tx.execute_batch(&fixtures::seed_ru_vat_sql(id, &rel, false)?)
                .map_err(err)?;
        }
        tx.execute(Q_BIND, [org_b.as_str(), org.as_str()])
            .map_err(err)?;
        tx.execute_batch(&format!("{seed}{seed_b}")).map_err(err)?;
        tx.commit().map_err(err)
    })?;

    let open = |o: &OrgId| {
        let cr = KeystoreUnlockCredential::master_password(PASSWORD.into(), false);
        open_local_core(
            dir.clone(),
            o.to_string(),
            "in_memory_empty_test".into(),
            cr,
            seal.clone(),
        )
    };
    let coa = json!({"profileJcs":COA,"currency":"RUB","effectiveOn":"2024-01-01"});

    let core = open(&org).await.map_err(err)?;
    let w = callbacks!(dispatch, core, org);
    let r: Result<(String, bool), String> =
        w(Call::new("coa.profile.bootstrap", "usn-coa", coa.clone())).await;
    r?;
    w(Call::new(
        "tax.install_pack",
        "usn-install",
        rel.request.clone(),
    ))
    .await?;
    usn_scenario::exercise(
        callbacks!(dispatch, core, org),
        callbacks!(query, core),
        &sources,
    )
    .await?;
    let (u1, u2, ref_ev) = usn_scenario::exercise_l27_refund(
        callbacks!(dispatch, core, org),
        callbacks!(query, core),
        &hard,
    )
    .await?;
    stop!(core);

    let q2 = usn_scenario::q2_exit_prep_sql(&org, &u2);
    encrypted_connection::with_encrypted_conn(&store, |c| c.execute_batch(&q2).map_err(err))?;
    let core2 = open(&org).await.map_err(err)?;
    let osno_ev = usn_scenario::exercise_l27_exit_and_osno(
        callbacks!(dispatch, core2, org),
        callbacks!(query, core2),
        &u1,
        &hard,
    )
    .await?;
    let pre = usn_scenario::snap_jcs(callbacks!(query, core2), &u1).await?;
    stop!(core2);

    encrypted_connection::with_encrypted_conn(&store, |c| {
        let (p, n): (String, i64) = c
            .query_row(Q_OB, [org.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(err)?;
        assert_eq!(n, 1);
        usn_scenario::assert_catchup_outbox(&p, &osno_ev)
    })?;

    let core3 = open(&org).await.map_err(err)?;
    let p_r = json!({"filingUnitId":u1,"sourceDocId":hard.docs[0].doc});
    let rep: Result<(String, bool), String> =
        callbacks!(dispatch, core3, org)(Call::new("tax.commit", "l27-ref-ok", p_r)).await;
    assert_eq!(rep?, (ref_ev, true));
    assert_eq!(
        usn_scenario::snap_jcs(callbacks!(query, core3), &u1).await?,
        pre
    );
    stop!(core3);

    // Backdated reassessment on org_b.
    let cb = open(&org_b).await.map_err(err)?;
    let wb = callbacks!(dispatch, cb, org_b);
    wb(Call::new("coa.profile.bootstrap", "b-c", coa)).await?;
    wb(Call::new("tax.install_pack", "b-p", rel.request)).await?;
    let (bu, be1) = usn_scenario::backdated_start(wb, &bdocs).await?;
    stop!(cb);
    encrypted_connection::with_encrypted_conn(&store, |c| {
        let tx = c.unchecked_transaction().map_err(err)?;
        tx.execute_batch(&late_b).map_err(err)?;
        tx.commit().map_err(err)
    })?;
    let cb2 = open(&org_b).await.map_err(err)?;
    usn_scenario::backdated_finish(
        callbacks!(dispatch, cb2, org_b),
        callbacks!(query, cb2),
        &bu,
        &bdocs,
    )
    .await?;
    stop!(cb2);
    encrypted_connection::with_encrypted_conn(&store, |c| {
        let n: i64 = c
            .query_row(Q_PROP, [org_b.as_str(), be1.as_str()], |r| r.get(0))
            .map_err(err)?;
        assert_eq!(n, 1);
        Ok(())
    })
}
