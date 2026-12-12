//! Encrypted SQLite3MC populated predecessor upgrade, idempotency, and PRAGMA FK checks.
#![forbid(unsafe_code)]
use aifina_store_sqlite::adapters::tax;
use aifina_store_sqlite::rusqlite::Connection;
use aifina_store_sqlite::standalone_db_opener::{
    DeviceProfile, SyncProfile, open_hardened_connection,
};
use aifina_testkit::{tax_history, vat_scenario::fixtures};
use std::error::Error;
use zeroize::Zeroizing;

const Q_ORG: &str = "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES (?1,1000,?2,'RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING";

fn col(c: &Connection, sql: &str, i: usize) -> Result<Vec<String>, Box<dyn Error>> {
    let mut st = c.prepare(sql)?;
    Ok(st
        .query_map([], |r| r.get::<_, String>(i))?
        .collect::<Result<_, _>>()?)
}

#[test]
fn encrypted_sqlite_predecessor_upgrade_is_idempotent_and_passes_foreign_key_pragmas()
-> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let (p, k) = (dir.path().join("pred.aifina"), Zeroizing::new([0x42u8; 32]));
    let (c, _lk) =
        open_hardened_connection(&p, &k, false, SyncProfile::Normal, DeviceProfile::Desktop)?;
    let ps = fixtures::predecessor_p41_schema(false)?.0;
    c.execute_batch(&format!("PRAGMA foreign_keys = OFF;{ps}"))?;
    c.execute(Q_ORG, [fixtures::P41_ORG_ID, "P41"])?;
    let (t1, t2) = (
        tax_history::seed(false),
        fixtures::seed_p41_tax_event_history_sql(false),
    );
    c.execute_batch(&format!("{t1}{t2}PRAGMA foreign_keys = ON;"))?;
    let ev = || {
        Ok::<_, Box<dyn Error>>((
            col(&c, tax_history::EVIDENCE, 0)?,
            col(&c, fixtures::P41_TAX_EVIDENCE, 0)?,
        ))
    };
    let pre = ev()?;
    assert_eq!((pre.0.len(), pre.1.len()), (2, 1));
    for _ in 0..2 {
        let tx = c.unchecked_transaction()?;
        tax::migrate(&tx)?;
        tx.commit()?;
    }
    assert_eq!(ev()?, pre);
    let specs = [
        ("ru_usn_kudir_lot_lattice", "tax_filing_unit"),
        (
            "ru_usn_lot_event",
            "tax_filing_unit,ru_usn_kudir_lot_lattice,tax_event,fin_journal_entry,doc_line",
        ),
        (
            "ru_usn_kudir_entry",
            "tax_filing_unit,ru_usn_kudir_lot_lattice,tax_event,fin_journal_entry",
        ),
    ];
    for (tbl, refs) in specs {
        let targets = col(&c, &format!("PRAGMA foreign_key_list({tbl})"), 2)?;
        for exp in refs.split(',') {
            assert!(targets.iter().any(|t| t == exp), "{tbl} missing FK {exp}");
        }
    }
    assert!(col(&c, "PRAGMA foreign_key_check", 0)?.is_empty());
    Ok(())
}
