//! Encrypted SQLite3MC predecessor upgrade, PRAGMA FK checks, WORM/scope isolation, fault/rollback & natural-key tests.
#![forbid(unsafe_code)]

use aifina_client_bridge::api::*;
use aifina_core::{OrgId, canonicalize_jcs_string};
use aifina_store_sqlite::adapters::tax;
use aifina_store_sqlite::standalone_db_opener::{
    DeviceProfile, SyncProfile, open_hardened_connection,
};
use aifina_testkit::{document_scenario::Call, tax_history, usn_scenario, vat_scenario::fixtures};
use serde_json::{Value, json};
use zeroize::Zeroizing;

#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
use journal_host::*;

const PASSWORD: &str = "StoreTesting#2026!";
const COA: &str = include_str!("../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
const Q_ORG: &str = "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES (?1,1000,?2,'RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING";
const Q_REV: &str =
    "SELECT lattice_rev FROM ru_usn_kudir_lot_lattice WHERE org_id=?1 AND root_cost_lot_id=?2";
const Q_PART: &str = "SELECT COUNT(*) FROM ru_usn_lot_event WHERE org_id=?1 AND source_line_id=?2";

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
macro_rules! stop {
    ($c:expr) => {{
        shutdown_graceful(&$c, 5000).await.map_err(err)?;
        drop($c);
    }};
}
macro_rules! col {
    ($c:expr, $sql:expr, $i:expr, $t:ty) => {{
        let mut st = $c.prepare($sql).map_err(err)?;
        let it = st.query_map([], |r| r.get::<_, $t>($i)).map_err(err)?;
        it.collect::<Result<Vec<_>, _>>().map_err(err)?
    }};
}

#[test]
fn encrypted_sqlite_predecessor_upgrade_is_idempotent_and_passes_foreign_key_pragmas()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(err)?;
    let (p, k) = (
        dir.path().join("predecessor.aifina"),
        Zeroizing::new([0x42u8; 32]),
    );
    let (c, _lk) =
        open_hardened_connection(&p, &k, false, SyncProfile::Normal, DeviceProfile::Desktop)
            .map_err(err)?;
    let ddl = format!(
        "PRAGMA foreign_keys = OFF;{}",
        fixtures::predecessor_p41_schema(false)?.0
    );
    c.execute_batch(&ddl).map_err(err)?;
    c.execute(Q_ORG, [fixtures::P41_ORG_ID, "P41"])
        .map_err(err)?;
    let seed = format!(
        "{}{}PRAGMA foreign_keys = ON;",
        tax_history::seed(false),
        fixtures::seed_p41_tax_event_history_sql(false)
    );
    c.execute_batch(&seed).map_err(err)?;
    let ev = || -> Result<(Vec<String>, Vec<String>), String> {
        Ok((
            col!(c, tax_history::EVIDENCE, 0, String),
            col!(c, fixtures::P41_TAX_EVIDENCE, 0, String),
        ))
    };
    let pre = ev()?;
    assert_eq!((pre.0.len(), pre.1.len()), (2, 1));
    for _ in 0..2 {
        let tx = c.unchecked_transaction().map_err(err)?;
        tax::migrate(&tx).map_err(err)?;
        tx.commit().map_err(err)?;
    }
    assert_eq!(ev()?, pre);
    let fk_specs: [(&str, &[&str]); 3] = [
        ("ru_usn_kudir_lot_lattice", &["tax_filing_unit"]),
        (
            "ru_usn_lot_event",
            &[
                "tax_filing_unit",
                "ru_usn_kudir_lot_lattice",
                "tax_event",
                "fin_journal_entry",
                "doc_line",
            ],
        ),
        (
            "ru_usn_kudir_entry",
            &[
                "tax_filing_unit",
                "ru_usn_kudir_lot_lattice",
                "tax_event",
                "fin_journal_entry",
            ],
        ),
    ];
    for (tbl, refs) in fk_specs {
        let targets = col!(c, &format!("PRAGMA foreign_key_list({tbl})"), 2, String);
        for exp in refs {
            assert!(targets.iter().any(|t| t == exp), "{tbl} missing FK {exp}");
        }
    }
    assert!(col!(c, "PRAGMA foreign_key_check", 0, String).is_empty());
    Ok(())
}

#[tokio::test]
async fn encrypted_sqlite_worm_scope_isolation_fault_rollback_and_natural_keys()
-> Result<(), String> {
    let (root, dir, seal, org, init) = initialize().await?;
    stop!(init.core);
    let store = root.path().join("store");
    let rel = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    let (seed, sources, hard) = usn_scenario::seed_with_hardening(&org)?;
    let (xp, fs) = (&hard.docs[5], &hard.docs[4]);
    let org_b = OrgId::generate();
    encrypted_connection::with_encrypted_conn(&store, |c| {
        let tx = c.unchecked_transaction().map_err(err)?;
        for (id, nm) in [(&org, "USN-A"), (&org_b, "USN-B")] {
            tx.execute(Q_ORG, [id.as_str(), nm]).map_err(err)?;
        }
        let body = format!("{}{seed}", fixtures::seed_ru_vat_sql(&org, &rel, false)?);
        tx.execute_batch(&body).map_err(err)?;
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
    let core = open(&org).await.map_err(err)?;
    let w = callbacks!(dispatch, core, org);
    let coa = json!({"profileJcs":COA,"currency":"RUB","effectiveOn":"2024-01-01"});
    let r: Result<(String, bool), String> = w(Call::new("coa.profile.bootstrap", "h-c", coa)).await;
    r?;
    w(Call::new("tax.install_pack", "h-p", rel.request)).await?;
    let pu = json!({"packCode":"pack.ru.vat.2026","preset":"ru_usn_vat_5","period":"2026-Q1","start":"2026-02-01","end":"2026-03-31"});
    let (u, _) = w(Call::new("tax.provision_filing_unit", "h-u", pu)).await?;
    let (ev1, _) = w(Call::new(
        "tax.commit",
        "h-e1",
        json!({"filingUnitId":u,"sourceDocId":sources[1].doc}),
    ))
    .await?;
    let lp1 = json!({"filingUnitId":u,"sourceEntryId":sources[1].entry,"sourceLineId":sources[1].line,"taxEventId":ev1});
    let (l1, _) = w(Call::new("tax.usn.record_lot_event", "h-l1", lp1.clone())).await?;
    let (l1d, _) = w(Call::new(
        "tax.usn.record_lot_event",
        "h-l1-dup",
        lp1.clone(),
    ))
    .await?;
    assert_eq!(l1, l1d);
    let (ep, _) = w(Call::new(
        "tax.commit",
        "h-ep",
        json!({"filingUnitId":u,"sourceDocId":xp.doc}),
    ))
    .await?;
    let lpp =
        json!({"filingUnitId":u,"sourceEntryId":xp.entry,"sourceLineId":xp.line,"taxEventId":ep});
    w(Call::new("tax.usn.record_lot_event", "h-lp", lpp)).await?;
    let (evf, _) = w(Call::new(
        "tax.commit",
        "h-ef",
        json!({"filingUnitId":u,"sourceDocId":fs.doc}),
    ))
    .await?;
    w(Call::new(
        "tax.commit",
        "h-c4",
        json!({"filingUnitId":u,"sourceDocId":sources[4].doc}),
    ))
    .await?;
    stop!(core);

    encrypted_connection::with_encrypted_conn(&store, |c| {
        for sql in [
            "UPDATE ru_usn_lot_event SET delta_paid_minor=9",
            "DELETE FROM ru_usn_lot_event",
            "UPDATE ru_usn_kudir_entry SET income_gr4_minor=9",
            "DELETE FROM ru_usn_kudir_entry",
        ] {
            let msg = c.execute(sql, []).err().ok_or(sql)?.to_string();
            assert!(msg.contains("ERR_WORM_IMMUTABLE"), "{sql} -> {msg}");
        }
        assert!(
            c.execute("DELETE FROM ru_usn_kudir_lot_lattice", [])
                .is_err()
        );
        c.execute_batch(usn_scenario::fault_sql(false, false))
            .map_err(err)
    })?;

    let c2 = open(&org).await.map_err(err)?;
    let flt =
        json!({"filingUnitId":u,"sourceEntryId":fs.entry,"sourceLineId":fs.line,"taxEventId":evf});
    let fail: Result<(String, bool), String> =
        callbacks!(dispatch, c2, org)(Call::new("tax.usn.record_lot_event", "h-flt", flt.clone()))
            .await;
    assert!(fail.is_err());
    stop!(c2);

    encrypted_connection::with_encrypted_conn(&store, |c| {
        let rev: i64 = c
            .query_row(Q_REV, [org.as_str(), hard.root.as_str()], |r| r.get(0))
            .map_err(err)?;
        let part: i64 = c
            .query_row(Q_PART, [org.as_str(), fs.line.as_str()], |r| r.get(0))
            .map_err(err)?;
        assert_eq!((rev, part), (2, 0));
        c.execute_batch(usn_scenario::fault_sql(false, true))
            .map_err(err)
    })?;

    let c3 = open(&org).await.map_err(err)?;
    let w3 = callbacks!(dispatch, c3, org);
    let r3: Result<(String, bool), String> =
        w3(Call::new("tax.usn.record_lot_event", "h-flt", flt)).await;
    r3?;
    let cf = json!({"filingUnitId":u,"sourceEntryId":fs.entry,"sourceLineId":sources[1].line,"taxEventId":evf});
    assert!(
        w3(Call::new("tax.usn.record_lot_event", "h-flt", cf))
            .await
            .is_err()
    );
    stop!(c3);

    let cb = open(&org_b).await.map_err(err)?;
    let kp = json!({"filingUnitId":u,"period":"2026-Q1"});
    let rows: Value = callbacks!(query, cb)("tax.usn.kudir", kp).await?;
    assert_eq!(rows.as_array().ok_or("arr")?.len(), 0);
    let bad_b: Result<(String, bool), String> =
        callbacks!(dispatch, cb, org_b)(Call::new("tax.usn.record_lot_event", "b-x", lp1)).await;
    assert!(bad_b.is_err());
    stop!(cb);

    encrypted_connection::with_encrypted_conn(&store, |c| {
        let q = format!(
            "SELECT lattice_rev FROM ru_usn_lot_event WHERE org_id='{org}' ORDER BY lattice_rev"
        );
        assert_eq!(col!(c, &q, 0, i64), vec![1, 2, 3]);
        Ok(())
    })
}
