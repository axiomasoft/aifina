//! USN onboarding and book recognition on the encrypted native command/query paths.
#![forbid(unsafe_code)]
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, canonicalize_jcs_string};
use aifina_store_sqlite::adapters::tax;
use aifina_store_sqlite::rusqlite::Connection;
use aifina_store_sqlite::standalone_db_opener::{
    DeviceProfile, SyncProfile, open_hardened_connection,
};
use aifina_testkit::{
    document_scenario::Call, tax_history, usn_scenario as sc, vat_scenario::fixtures,
};
use serde_json::{Value, json};
use std::{error::Error, path::Path};
use zeroize::Zeroizing;
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
use journal_host::*;
type Res<T = ()> = Result<T, Box<dyn Error>>;
const PASSWORD: &str = "StoreTesting#2026!";
const COA: &str = include_str!("../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
const LOT: &str = "tax.usn.record_lot_event";
fn db<T>(p: &Path, f: impl FnOnce(&Connection) -> Res<T>) -> Res<T> {
    let g = |c: &Connection| f(c).map_err(|e| e.to_string());
    Ok(encrypted_connection::with_encrypted_conn(p, g)?)
}
fn q2(c: &Connection, k: &str, a: &str, b: &str) -> Res<i64> {
    Ok(c.query_row(&sc::sql_tpl(k)?, [a, b], |r| r.get(0))?)
}
fn col(c: &Connection, sql: &str, i: usize) -> Res<Vec<String>> {
    let mut st = c.prepare(sql)?;
    let rows = st.query_map([], |r| r.get::<_, String>(i))?;
    Ok(rows.collect::<Result<_, _>>()?)
}
macro_rules! dc {
    ($c:expr, $o:expr, $k:expr, $id:expr, $p:expr) => {
        async {
            let e = envelope(&$o, Call::new($k, $id, $p))?;
            let r = dispatch_command(&$c, e).await.map_err(|e| e.to_string())?;
            Ok::<String, Box<dyn Error>>(r.aggregate_id)
        }
    };
}
macro_rules! runr {
    ($c:expr, $o:expr) => {
        sc::UsnRunner(callbacks!(dispatch, $c, $o), callbacks!(query, $c))
    };
}
macro_rules! stop {
    ($c:expr) => {{
        let r = shutdown_graceful(&$c, 5000).await;
        drop($c);
        r.map_err(|e| e.to_string())?
    }};
}
#[test]
fn encrypted_sqlite_predecessor_upgrade_is_idempotent_and_passes_foreign_key_pragmas() -> Res {
    let dir = tempfile::tempdir()?;
    let (p, k) = (dir.path().join("pred.aifina"), Zeroizing::new([0x42u8; 32]));
    let (sp, dp) = (SyncProfile::Normal, DeviceProfile::Desktop);
    let (c, _lk) = open_hardened_connection(&p, &k, false, sp, dp)?;
    let ps = fixtures::predecessor_p41_schema(false)?.0;
    c.execute_batch(&format!("PRAGMA foreign_keys = OFF;{ps}"))?;
    c.execute(&sc::sql_tpl("org_sq")?, [fixtures::P41_ORG_ID, "P41"])?;
    let t1 = tax_history::seed(false);
    let t2 = fixtures::seed_p41_tax_event_history_sql(false);
    c.execute_batch(&format!("{t1}{t2}PRAGMA foreign_keys = ON;"))?;
    let ev = || -> Res<_> {
        let a = col(&c, tax_history::EVIDENCE, 0)?;
        Ok((a, col(&c, fixtures::P41_TAX_EVIDENCE, 0)?))
    };
    let pre = ev()?;
    assert_eq!((pre.0.len(), pre.1.len()), (2, 1));
    for _ in 0..2 {
        let tx = c.unchecked_transaction()?;
        tax::migrate(&tx)?;
        tx.commit()?;
    }
    assert_eq!(ev()?, pre);
    for spec in sc::list("fk_specs")? {
        let (tbl, refs) = spec.split_once(':').ok_or("spec")?;
        let targets = col(&c, &format!("PRAGMA foreign_key_list({tbl})"), 2)?;
        assert!(
            refs.split(',').all(|e| targets.iter().any(|t| t == e)),
            "{tbl}"
        );
    }
    assert!(col(&c, "PRAGMA foreign_key_check", 0)?.is_empty());
    Ok(())
}
#[tokio::test]
async fn posted_cash_and_lot_sources_feed_the_scoped_book_and_survive_encrypted_restart() -> Res {
    let (root, dir, seal, org, init) = initialize().await?;
    stop!(init.core);
    let (store, org_b) = (root.path().join("store"), OrgId::generate());
    let now = jiff::Timestamp::now().as_second();
    let rel = fixtures::build_ru_vat_release(now)?;
    let rel2 = fixtures::build_ru_vat_later_pack(now)?;
    let (seed, sources, hard) = sc::seed_with_hardening(&org)?;
    let (seed_b, late_b, bdocs) = sc::seed_backdated(&org_b)?;
    let pkg2 = sc::regc_package_sql(&rel2)?;
    db(&store, |c| {
        let tx = c.unchecked_transaction()?;
        for (id, nm) in [(&org, "USN"), (&org_b, "USN-B")] {
            tx.execute(&sc::sql_tpl("org_sq")?, [id.as_str(), nm])?;
            tx.execute_batch(&fixtures::seed_ru_vat_sql(id, &rel, false)?)?;
        }
        tx.execute(&sc::sql_tpl("bind_sq")?, [org_b.as_str(), org.as_str()])?;
        tx.execute_batch(&format!("{pkg2}{seed}{seed_b}"))?;
        Ok(tx.commit()?)
    })?;
    let open = |o: &OrgId| {
        let (d, s, id) = (dir.clone(), seal.clone(), o.to_string());
        let cr = KeystoreUnlockCredential::master_password(PASSWORD.into(), false);
        async move {
            let r = open_local_core(d, id, "in_memory_empty_test".into(), cr, s).await;
            r.map_err(|e| e.to_string())
        }
    };
    let coa = json!({"profileJcs":COA,"currency":"RUB","effectiveOn":"2024-01-01"});
    let core = open(&org).await?;
    dc!(core, org, "coa.profile.bootstrap", "usn-c", coa.clone()).await?;
    dc!(core, org, "tax.install_pack", "usn-p", rel.request.clone()).await?;
    let mut r = runr!(core, org);
    sc::exercise(&mut r.0, &mut r.1, &sources).await?;
    let (u1, u2, ref_ev) = r.l27_refund(&hard).await?;
    let (fs, xp, xs, xd) = (&hard.docs[6], &hard.docs[7], &hard.docs[8], &hard.docs[9]);
    let mut evs = Vec::new();
    for (k, d) in [("h-ep", xp), ("h-es", xs), ("h-ef", fs), ("h-ed", xd)] {
        evs.push(dc!(core, org, "tax.commit", k, sc::commit_payload(&u1, &d.doc)).await?);
    }
    stop!(core);
    let (os, rt) = (org.as_str(), hard.root.as_str());
    let chk = |ln: &str, n, rev| -> Res {
        let got = db(&store, |c| {
            Ok((q2(c, "part_sq", os, ln)?, q2(c, "rev_sq", os, rt)?))
        })?;
        assert_eq!(got, (n, rev));
        Ok(())
    };
    chk(xd.line.as_str(), 0, 4)?;
    let cd = open(&org).await?;
    let lpd = sc::lot_payload(&u1, xd, &evs[3]);
    let fa = dc!(cd, org, LOT, "h-da", lpd.clone());
    let fb = dc!(cd, org, LOT, "h-db", lpd.clone());
    let (d1, d2) = tokio::join!(fa, fb);
    assert!(d1.is_ok() || d2.is_ok());
    if let (Ok(a), Ok(b)) = (&d1, &d2) {
        assert_eq!(a, b);
    }
    stop!(cd);
    chk(xd.line.as_str(), 1, 5)?;
    let cc = open(&org).await?;
    let lp = sc::lot_payload(&u1, xp, &evs[0]);
    let ls = sc::lot_payload(&u1, xs, &evs[1]);
    let (r1, r2) = tokio::try_join!(dc!(cc, org, LOT, "h-lp", lp), dc!(cc, org, LOT, "h-ls", ls))?;
    assert_ne!(r1, r2);
    stop!(cc);
    let q2s = sc::q2_exit_prep_sql(&org, &u2)?;
    let flt_on = sc::fault_sql(false, false)?;
    db(&store, |c| {
        let qt = sc::sql_tpl("tot_sq")?;
        let tot: (i64, i64) = c.query_row(&qt, [os, rt], |r| Ok((r.get(0)?, r.get(1)?)))?;
        assert_eq!((q2(c, "rev_sq", os, rt)?, tot), (7, (12_200_000, 750_000)));
        for sql in sc::list("worm_sql")? {
            let err = c.execute(&sql, []).err().ok_or(sql)?.to_string();
            assert!(err.contains("ERR_WORM_IMMUTABLE"));
        }
        assert!(
            c.execute("DELETE FROM ru_usn_kudir_lot_lattice", [])
                .is_err()
        );
        Ok(c.execute_batch(&format!("{q2s}{flt_on}"))?)
    })?;
    let c2 = open(&org).await?;
    let flt = sc::lot_payload(&u1, fs, &evs[2]);
    assert!(dc!(c2, org, LOT, "h-flt", flt.clone()).await.is_err());
    stop!(c2);
    chk(fs.line.as_str(), 0, 7)?;
    let flt_off = sc::fault_sql(false, true)?;
    db(&store, |c| Ok(c.execute_batch(&flt_off)?))?;
    let c3 = open(&org).await?;
    dc!(c3, org, LOT, "h-flt", flt).await?;
    let cf = json!({"filingUnitId":u1,"sourceEntryId":fs.entry,"sourceLineId":sources[1].line,"taxEventId":evs[2]});
    let cf_e = envelope(&org, Call::new(LOT, "h-flt", cf))?;
    let s409 = dispatch_command(&c3, cf_e).await.expect_err("409").status;
    assert_eq!(s409, 409);
    let mut r3 = runr!(c3, org);
    let osno_ev = r3.run_seq("seq_l27_exit", &u1, &hard.docs).await?;
    let pre = r3.snap_jcs(&u1).await?;
    dc!(c3, org, "tax.install_pack", "usn-ov", rel2.request).await?;
    stop!(c3);
    db(&store, |c| {
        let ob = sc::sql_tpl("ob_sq")?;
        let (p, n): (String, i64) = c.query_row(&ob, [os], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let ov: i64 = c.query_row(&sc::sql_tpl("ov_sq")?, [os], |r| r.get(0))?;
        let mut st = c.prepare(&sc::sql_tpl("revs_sq")?)?;
        let revs: Vec<i64> = st
            .query_map([os], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        assert_eq!((n, ov, revs), (1, 1, vec![1, 2, 3, 4, 5, 6, 7, 8]));
        Ok(sc::assert_catchup_outbox(&p, &osno_ev)?)
    })?;
    let c4 = open(&org).await?;
    let cp = sc::commit_payload(&u1, &hard.docs[0].doc);
    let ce = envelope(&org, Call::new("tax.commit", "l27-ref7-ok", cp))?;
    let rep = dispatch_command(&c4, ce).await.map_err(|e| e.to_string())?;
    assert_eq!((rep.aggregate_id, rep.idempotency_replayed), (ref_ev, true));
    assert_eq!(runr!(c4, org).snap_jcs(&u1).await?, pre);
    stop!(c4);
    let cb = open(&org_b).await?;
    let qp = json!({"filingUnitId":u1,"period":"2026-Q1"});
    let rows: Value = callbacks!(query, cb)("tax.usn.kudir", qp).await?;
    assert_eq!(rows.as_array().ok_or("arr")?.len(), 0);
    assert!(dc!(cb, org_b, LOT, "b-x", lpd).await.is_err());
    dc!(cb, org_b, "coa.profile.bootstrap", "b-c", coa).await?;
    dc!(cb, org_b, "tax.install_pack", "b-p", rel.request).await?;
    let (bu, be1) = runr!(cb, org_b).backdated_start(&bdocs).await?;
    stop!(cb);
    let sql_b = format!("BEGIN;{late_b}COMMIT;");
    db(&store, |c| Ok(c.execute_batch(&sql_b)?))?;
    let cb2 = open(&org_b).await?;
    runr!(cb2, org_b)
        .run_seq("seq_bd_finish", &bu, &bdocs)
        .await?;
    stop!(cb2);
    assert_eq!(db(&store, |c| q2(c, "prop_sq", org_b.as_str(), &be1))?, 2);
    Ok(())
}
