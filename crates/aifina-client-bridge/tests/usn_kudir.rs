//! USN onboarding, L27 parity, WORM/scope, concurrency, fault/rollback, overlay, and encrypted SQLite3MC restart.
#![forbid(unsafe_code)]
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, canonicalize_jcs_string};
use aifina_store_sqlite::rusqlite::Connection;
use aifina_testkit::{document_scenario::Call, usn_scenario as sc, vat_scenario::fixtures};
use serde_json::{Value, json};
use std::error::Error;
use std::path::Path;
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
use journal_host::*;

type Res<T = ()> = Result<T, Box<dyn Error>>;
const PASSWORD: &str = "StoreTesting#2026!";
const COA: &str = include_str!("../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
const Q_ORG: &str = "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES (?1,1000,?2,'RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING";
const Q_BIND: &str = "INSERT INTO lic_org_scope_binding(org_id,scope_key,account_id,updated_at) SELECT ?1,scope_key,account_id,updated_at FROM lic_org_scope_binding WHERE org_id=?2";
const Q_OB: &str = "SELECT payload_jcs,(SELECT COUNT(*) FROM sys_outbox WHERE org_id=?1 AND topic='ru.usn.osno_catchup_isf') FROM sys_outbox WHERE org_id=?1 AND topic='ru.usn.osno_catchup_isf' AND status='PENDING'";
const Q_OV: &str = "SELECT COUNT(*) FROM tax_pack_install i JOIN tax_rule r ON r.org_id=i.org_id AND r.pack_install_id=i.id WHERE i.org_id=?1 AND i.semver='2026.9.2-test.2' AND i.status='ACTIVE' AND r.rule_code='ru.vat.22.h2_overlay' AND r.valid_from='2026-07-01'";
const Q_TOT: &str = "SELECT paid_cum_minor, sold_qty_cum_micro FROM ru_usn_kudir_lot_lattice WHERE org_id=?1 AND root_cost_lot_id=?2";
const Q_PART: &str = "SELECT COUNT(*) FROM ru_usn_lot_event WHERE org_id=?1 AND source_line_id=?2";
const Q_REV: &str =
    "SELECT lattice_rev FROM ru_usn_kudir_lot_lattice WHERE org_id=?1 AND root_cost_lot_id=?2";
const Q_PROP: &str = "SELECT COUNT(*) FROM tax_amendment_proposal WHERE org_id=?1 AND event_id=?2";

fn db<T>(p: &Path, f: impl FnOnce(&Connection) -> Res<T>) -> Res<T> {
    Ok(encrypted_connection::with_encrypted_conn(p, |c| {
        f(c).map_err(|e| e.to_string())
    })?)
}
fn q2i(c: &Connection, sql: &str, a: &str, b: &str) -> Res<i64> {
    Ok(c.query_row(sql, [a, b], |r| r.get(0))?)
}
macro_rules! stop {
    ($c:expr) => {{
        shutdown_graceful(&$c, 5000)
            .await
            .map_err(|e| e.to_string())?;
        drop($c);
    }};
}
macro_rules! dc {
    ($c:expr, $o:expr, $k:expr, $id:expr, $p:expr) => {
        async {
            let e = envelope(&$o, Call::new($k, $id, $p))?;
            Ok::<String, Box<dyn Error>>(
                dispatch_command(&$c, e)
                    .await
                    .map_err(|e| e.to_string())?
                    .aggregate_id,
            )
        }
    };
}
macro_rules! boot {
    ($c:expr, $o:expr, $t:expr, $pk:expr) => {{
        let coa = json!({"profileJcs":COA,"currency":"RUB","effectiveOn":"2024-01-01"});
        dc!($c, $o, "coa.profile.bootstrap", &format!("{}-c", $t), coa).await?;
        dc!($c, $o, "tax.install_pack", &format!("{}-p", $t), $pk).await?;
    }};
}
macro_rules! runner {
    ($c:expr, $o:expr) => {
        sc::UsnRunner(callbacks!(dispatch, $c, $o), callbacks!(query, $c))
    };
}

#[tokio::test]
async fn posted_cash_and_lot_sources_feed_the_scoped_book_and_survive_encrypted_restart() -> Res {
    let (root, dir, seal, org, init) = initialize().await?;
    stop!(init.core);
    let store = root.path().join("store");
    let now_s = jiff::Timestamp::now().as_second();
    let rel = fixtures::build_ru_vat_release(now_s)?;
    let rel2 = fixtures::build_ru_vat_later_pack(now_s)?;
    let (seed, sources, hard) = sc::seed_with_hardening(&org)?;
    let org_b = OrgId::generate();
    let (seed_b, late_b, bdocs) = sc::seed_backdated(&org_b)?;
    let pkg2 = sc::regc_package_sql(&rel2)?;
    db(&store, |c| {
        let tx = c.unchecked_transaction()?;
        for (id, nm) in [(&org, "USN"), (&org_b, "USN-B")] {
            tx.execute(Q_ORG, [id.as_str(), nm])?;
            tx.execute_batch(&fixtures::seed_ru_vat_sql(id, &rel, false)?)?;
        }
        tx.execute(Q_BIND, [org_b.as_str(), org.as_str()])?;
        tx.execute_batch(&format!("{pkg2}{seed}{seed_b}"))?;
        Ok(tx.commit()?)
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
    let core = open(&org).await.map_err(|e| e.to_string())?;
    boot!(core, org, "usn", rel.request.clone());
    let mut r = runner!(core, org);
    sc::exercise(&mut r.0, &mut r.1, &sources).await?;
    let (u1, u2, ref_ev) = r.l27_refund(&hard).await?;

    let (fs, xp, xs) = (&hard.docs[6], &hard.docs[7], &hard.docs[8]);
    let mut evs = Vec::new();
    for (k, d) in [
        ("h-ep", &xp.doc),
        ("h-es", &xs.doc),
        ("h-ef", &fs.doc),
        ("usn-doc-1", &sources[1].doc),
    ] {
        evs.push(dc!(core, org, "tax.commit", k, sc::commit_payload(&u1, d)).await?);
    }
    let lp1 = sc::lot_payload(&u1, &sources[1], &evs[3]);
    let (d1, d2) = tokio::join!(
        dc!(core, org, "tax.usn.record_lot_event", "h-da", lp1.clone()),
        dc!(core, org, "tax.usn.record_lot_event", "h-db", lp1.clone()),
    );
    assert!(d1.is_ok() || d2.is_ok());
    let (r1, r2) = tokio::try_join!(
        dc!(
            core,
            org,
            "tax.usn.record_lot_event",
            "h-lp",
            sc::lot_payload(&u1, xp, &evs[0])
        ),
        dc!(
            core,
            org,
            "tax.usn.record_lot_event",
            "h-ls",
            sc::lot_payload(&u1, xs, &evs[1])
        ),
    )?;
    assert_ne!(r1, r2);
    stop!(core);

    let q2 = sc::q2_exit_prep_sql(&org, &u2);
    let flt_on = sc::fault_sql(false, false)?;
    let os = org.as_str();
    db(&store, |c| {
        let dn = q2i(c, Q_PART, os, sources[1].line.as_str())?;
        let tot: (i64, i64) = c.query_row(Q_TOT, [os, hard.root.as_str()], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
        assert_eq!((dn, tot), (1, (12_200_000, 500_000)));
        for sql in [
            "UPDATE ru_usn_lot_event SET delta_paid_minor=9",
            "DELETE FROM ru_usn_lot_event",
            "UPDATE ru_usn_kudir_entry SET income_gr4_minor=9",
            "DELETE FROM ru_usn_kudir_entry",
        ] {
            let e = c.execute(sql, []).err().ok_or(sql)?.to_string();
            assert!(e.contains("ERR_WORM_IMMUTABLE"));
        }
        assert!(
            c.execute("DELETE FROM ru_usn_kudir_lot_lattice", [])
                .is_err()
        );
        Ok(c.execute_batch(&format!("{q2}{flt_on}"))?)
    })?;

    let core2 = open(&org).await.map_err(|e| e.to_string())?;
    let flt = sc::lot_payload(&u1, fs, &evs[2]);
    assert!(
        dc!(core2, org, "tax.usn.record_lot_event", "h-flt", flt.clone())
            .await
            .is_err()
    );
    stop!(core2);

    let flt_off = sc::fault_sql(false, true)?;
    db(&store, |c| {
        assert_eq!(q2i(c, Q_REV, os, hard.root.as_str())?, 6);
        assert_eq!(q2i(c, Q_PART, os, fs.line.as_str())?, 0);
        Ok(c.execute_batch(&flt_off)?)
    })?;

    let core3 = open(&org).await.map_err(|e| e.to_string())?;
    dc!(core3, org, "tax.usn.record_lot_event", "h-flt", flt).await?;
    let cf = json!({"filingUnitId":u1,"sourceEntryId":fs.entry,"sourceLineId":sources[1].line,"taxEventId":evs[2]});
    let cf_e = envelope(&org, Call::new("tax.usn.record_lot_event", "h-flt", cf))?;
    assert_eq!(
        dispatch_command(&core3, cf_e)
            .await
            .expect_err("409")
            .status,
        409
    );
    let mut r3 = runner!(core3, org);
    let osno_ev = r3.l27_exit_osno(&u1, &hard).await?;
    let pre = r3.snap_jcs(&u1).await?;
    dc!(core3, org, "tax.install_pack", "usn-ov", rel2.request).await?;
    stop!(core3);

    db(&store, |c| {
        let (p, n): (String, i64) = c.query_row(Q_OB, [os], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let ov: i64 = c.query_row(Q_OV, [os], |r| r.get(0))?;
        let mut st = c.prepare(
            "SELECT lattice_rev FROM ru_usn_lot_event WHERE org_id=?1 ORDER BY lattice_rev",
        )?;
        let revs: Vec<i64> = st
            .query_map([os], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        assert_eq!((n, ov, revs), (1, 1, vec![1, 2, 3, 4, 5, 6, 7]));
        Ok(sc::assert_catchup_outbox(&p, &osno_ev)?)
    })?;

    let core4 = open(&org).await.map_err(|e| e.to_string())?;
    let re = envelope(
        &org,
        Call::new(
            "tax.commit",
            "l27-ref7-ok",
            sc::commit_payload(&u1, &hard.docs[0].doc),
        ),
    )?;
    let rep = dispatch_command(&core4, re)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!((rep.aggregate_id, rep.idempotency_replayed), (ref_ev, true));
    assert_eq!(runner!(core4, org).snap_jcs(&u1).await?, pre);
    stop!(core4);

    let cb = open(&org_b).await.map_err(|e| e.to_string())?;
    let q_b = callbacks!(query, cb);
    let rows: Value = q_b(
        "tax.usn.kudir",
        json!({"filingUnitId":u1,"period":"2026-Q1"}),
    )
    .await?;
    assert_eq!(rows.as_array().ok_or("arr")?.len(), 0);
    assert!(
        dc!(cb, org_b, "tax.usn.record_lot_event", "b-x", lp1)
            .await
            .is_err()
    );
    boot!(cb, org_b, "b", rel.request);
    let (bu, be1) = runner!(cb, org_b).backdated_start(&bdocs).await?;
    stop!(cb);
    db(&store, |c| {
        let tx = c.unchecked_transaction()?;
        tx.execute_batch(&late_b)?;
        Ok(tx.commit()?)
    })?;
    let cb2 = open(&org_b).await.map_err(|e| e.to_string())?;
    runner!(cb2, org_b).backdated_finish(&bu, &bdocs).await?;
    stop!(cb2);
    db(&store, |c| {
        assert_eq!(q2i(c, Q_PROP, org_b.as_str(), be1.as_str())?, 2);
        Ok(())
    })
}
