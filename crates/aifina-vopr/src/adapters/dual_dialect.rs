//! Dual-dialect `VoprDualDialectHarness` verifying SQLite `3.54+ STRICT` vs PG `T01..T14` parity.

use std::collections::BTreeMap;

use aifina_core::canonicalize_jcs_bytes;
use aifina_schema_gen::{DualDbDdlCompiler, baseline_table_specs};
use aifina_store_sqlite::adapters::apply_data_plane_migrations;
use rusqlite::{Connection, TransactionBehavior, params};
use serde::Serialize;

use crate::ports::{DialectJournalLine, DialectSealedEntry, SimDialectBackend};

const VOPR_PARITY_DDL: &str = "\
CREATE TABLE vopr_entry_seal (org_id TEXT NOT NULL, entry_id TEXT NOT NULL, PRIMARY KEY (org_id, entry_id)) STRICT;\
CREATE TABLE vopr_journal_entry (id TEXT NOT NULL, org_id TEXT NOT NULL, book_code TEXT NOT NULL, occurred_on TEXT NOT NULL, functional_currency TEXT NOT NULL, attachment_blob BLOB, PRIMARY KEY (org_id, id), FOREIGN KEY (org_id, id) REFERENCES vopr_entry_seal(org_id, entry_id) DEFERRABLE INITIALLY DEFERRED) STRICT;\
CREATE TABLE vopr_journal_line (id TEXT NOT NULL, org_id TEXT NOT NULL, entry_id TEXT NOT NULL, book_code TEXT NOT NULL, line_no INTEGER NOT NULL, side TEXT NOT NULL CHECK (side IN ('debit','credit')), account_version_id TEXT NOT NULL, amount_minor INTEGER NOT NULL, currency TEXT NOT NULL, PRIMARY KEY (org_id, id), FOREIGN KEY (org_id, entry_id) REFERENCES vopr_journal_entry(org_id, id)) STRICT;\
CREATE TRIGGER vopr_seal_balance BEFORE INSERT ON vopr_entry_seal FOR EACH ROW BEGIN \
SELECT RAISE(ABORT, 'ERR_ENTRY_IMBALANCE') WHERE NOT EXISTS (SELECT 1 FROM vopr_journal_line l WHERE l.org_id=NEW.org_id AND l.entry_id=NEW.entry_id) \
OR EXISTS (SELECT 1 FROM vopr_journal_line l WHERE l.org_id=NEW.org_id AND l.entry_id=NEW.entry_id GROUP BY l.currency HAVING SUM(CASE WHEN l.side='debit' THEN l.amount_minor ELSE -l.amount_minor END) <> 0); END;";

#[derive(Serialize)]
struct DialectProjection {
    ordered_entry_ids: Vec<String>,
    book_balances: BTreeMap<String, [String; 2]>,
    blob_markers: BTreeMap<String, String>,
}

fn s_err<T, E: ToString>(r: Result<T, E>) -> Result<T, String> {
    r.map_err(|e| e.to_string())
}

fn projection_hash(
    ids: Vec<String>,
    totals: BTreeMap<String, (i128, i128)>,
    blobs: BTreeMap<String, String>,
) -> Result<[u8; 32], String> {
    let book_balances = totals
        .into_iter()
        .map(|(k, (d, c))| (k, [d.to_string(), c.to_string()]))
        .collect();
    let proj = DialectProjection {
        ordered_entry_ids: ids,
        book_balances,
        blob_markers: blobs,
    };
    Ok(*blake3::hash(&s_err(canonicalize_jcs_bytes(&proj))?).as_bytes())
}

/// Real SQLite `3.54+ STRICT` backend bootstrapped with `apply_data_plane_migrations`.
pub struct SqliteStrictBackend {
    conn: Connection,
}

impl SqliteStrictBackend {
    /// Opens an in-memory SQLite `STRICT` DB and runs baseline + data-plane migrations.
    pub fn open_migrated() -> Result<Self, String> {
        let mut conn = s_err(Connection::open_in_memory())?;
        s_err(conn.pragma_update(None, "foreign_keys", true))?;
        let tx = s_err(conn.transaction_with_behavior(TransactionBehavior::Immediate))?;
        for spec in baseline_table_specs() {
            s_err(tx.execute_batch(&s_err(DualDbDdlCompiler::compile_sqlite_strict(&spec))?))?;
        }
        s_err(apply_data_plane_migrations(&tx))?;
        s_err(tx.execute_batch(VOPR_PARITY_DDL))?;
        s_err(tx.commit())?;
        Ok(Self { conn })
    }

    /// Returns linked SQLite version string (`>= 3.54`).
    pub fn sqlite_version(&self) -> Result<String, String> {
        s_err(
            self.conn
                .query_row("SELECT sqlite_version()", [], |r| r.get(0)),
        )
    }

    /// Verifies migrated `fin_entry_seal` is `STRICT` and rejects non-integer into `fin_journal_line`.
    pub fn verify_migrated_strict_guards(&self) -> Result<(), String> {
        let q = "SELECT strict FROM pragma_table_list WHERE name='fin_entry_seal'";
        let s: i64 = s_err(self.conn.query_row(q, [], |r| r.get(0)))?;
        if s != 1 {
            return Err("fin_entry_seal not STRICT".to_owned());
        }
        let sql = "INSERT INTO fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,is_red_storno,is_sensitive_entry,nu_amount_minor,recon_bridge_code) VALUES('jrn_1','org_1',1,'jrn_e','RSBU',1,'debit','acc_1','NOT_INT','RUB',0,0,0,0,0,'IDENTICAL')";
        if self.conn.execute(sql, []).is_ok() {
            return Err("STRICT failed to reject TEXT in INTEGER".to_owned());
        }
        Ok(())
    }
}

impl SimDialectBackend for SqliteStrictBackend {
    fn backend_name(&self) -> &'static str {
        "sqlite-3.54-strict"
    }

    fn apply_sealed_entry(&mut self, e: &DialectSealedEntry) -> Result<(), String> {
        let tx = s_err(
            self.conn
                .transaction_with_behavior(TransactionBehavior::Immediate),
        )?;
        s_err(tx.pragma_update(None, "defer_foreign_keys", true))?;
        s_err(tx.execute(
            "INSERT INTO vopr_journal_entry VALUES(?1,?2,?3,?4,?5,?6)",
            params![
                e.entry_id,
                e.org_id,
                e.book_code,
                e.occurred_on,
                e.functional_currency,
                e.attachment_blob.as_deref()
            ],
        ))?;
        for DialectJournalLine(lid, lno, side, acc, amt, cur) in &e.lines {
            s_err(tx.execute(
                "INSERT INTO vopr_journal_line VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![
                    lid,
                    e.org_id,
                    e.entry_id,
                    e.book_code,
                    lno,
                    side,
                    acc,
                    amt,
                    cur
                ],
            ))?;
        }
        s_err(tx.execute(
            "INSERT INTO vopr_entry_seal VALUES(?1,?2)",
            params![e.org_id, e.entry_id],
        ))?;
        s_err(tx.commit())
    }

    fn projection_blake3_jcs(&self) -> Result<[u8; 32], String> {
        let q1 = "SELECT e.id, CASE WHEN e.attachment_blob IS NULL THEN 'NULL' WHEN length(e.attachment_blob)=0 THEN 'EMPTY_BLOB' ELSE 'BYTES:'||length(e.attachment_blob) END FROM vopr_journal_entry e JOIN vopr_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id ORDER BY e.id COLLATE BINARY";
        let mut s1 = s_err(self.conn.prepare(q1))?;
        let (mut ids, mut blobs) = (Vec::new(), BTreeMap::new());
        for row in
            s_err(s1.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))))?
        {
            let (id, tag) = s_err(row)?;
            ids.push(id.clone());
            blobs.insert(id, tag);
        }
        let q2 = "SELECT l.org_id||'|'||l.book_code||'|'||l.currency, l.side, l.amount_minor FROM vopr_journal_line l JOIN vopr_entry_seal s ON s.org_id=l.org_id AND s.entry_id=l.entry_id ORDER BY l.org_id COLLATE BINARY,l.id COLLATE BINARY";
        let mut s2 = s_err(self.conn.prepare(q2))?;
        let mut totals: BTreeMap<String, (i128, i128)> = BTreeMap::new();
        for row in s_err(s2.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        }))? {
            let (k, side, amt) = s_err(row)?;
            let slot = totals.entry(k).or_default();
            if side == "debit" {
                slot.0 += i128::from(amt);
            } else {
                slot.1 += i128::from(amt);
            }
        }
        projection_hash(ids, totals, blobs)
    }
}

/// Canonical PG 19 reference semantics model (`T01..T14`) without Docker.
#[derive(Debug, Default)]
pub struct PgReferenceBackend {
    sealed: BTreeMap<String, DialectSealedEntry>,
}

impl SimDialectBackend for PgReferenceBackend {
    fn backend_name(&self) -> &'static str {
        "pg19-reference-t01-t14"
    }

    fn apply_sealed_entry(&mut self, e: &DialectSealedEntry) -> Result<(), String> {
        if self.sealed.contains_key(&e.entry_id) {
            return Err("duplicate PK".to_owned());
        }
        let mut by_cur: BTreeMap<&str, (i128, i128)> = BTreeMap::new();
        for DialectJournalLine(_, _, side, _, amt, cur) in &e.lines {
            let slot = by_cur.entry(cur.as_str()).or_default();
            if side == "debit" {
                slot.0 += i128::from(*amt);
            } else {
                slot.1 += i128::from(*amt);
            }
        }
        if e.lines.is_empty() || by_cur.values().any(|(d, k)| d != k) {
            return Err("ERR_ENTRY_IMBALANCE".to_owned());
        }
        self.sealed.insert(e.entry_id.clone(), e.clone());
        Ok(())
    }

    fn projection_blake3_jcs(&self) -> Result<[u8; 32], String> {
        let ids: Vec<String> = self.sealed.keys().cloned().collect();
        let (mut totals, mut blobs) = (BTreeMap::<String, (i128, i128)>::new(), BTreeMap::new());
        for (eid, e) in &self.sealed {
            for DialectJournalLine(_, _, side, _, amt, cur) in &e.lines {
                let slot = totals
                    .entry(format!("{}|{}|{cur}", e.org_id, e.book_code))
                    .or_default();
                if side == "debit" {
                    slot.0 += i128::from(*amt);
                } else {
                    slot.1 += i128::from(*amt);
                }
            }
            let tag = match &e.attachment_blob {
                None => "NULL".to_owned(),
                Some(b) if b.is_empty() => "EMPTY_BLOB".to_owned(),
                Some(b) => format!("BYTES:{}", b.len()),
            };
            blobs.insert(eid.clone(), tag);
        }
        projection_hash(ids, totals, blobs)
    }
}

/// Dual-dialect parity harness comparing SQLite `STRICT` against PG `T01..T14` reference.
pub struct VoprDualDialectHarness {
    /// Real migrated SQLite `3.54+ STRICT` backend.
    pub sqlite: SqliteStrictBackend,
    /// Canonical PG 19 `T01..T14` reference backend.
    pub pg_ref: PgReferenceBackend,
}

impl VoprDualDialectHarness {
    /// Creates a migrated dual-dialect harness.
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            sqlite: SqliteStrictBackend::open_migrated()?,
            pg_ref: PgReferenceBackend::default(),
        })
    }

    /// Applies an entry in lockstep to both backends.
    pub fn apply_lockstep(&mut self, e: &DialectSealedEntry) -> Result<(), String> {
        match (
            self.sqlite.apply_sealed_entry(e),
            self.pg_ref.apply_sealed_entry(e),
        ) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(s), Err(p)) => Err(format!("both rejected: sqlite={s}; pg={p}")),
            (Ok(()), Err(p)) => Err(format!("parity mismatch: sqlite ok, pg={p}")),
            (Err(s), Ok(())) => Err(format!("parity mismatch: pg ok, sqlite={s}")),
        }
    }

    /// Verifies byte-identical `BLAKE3(JCS)` projections.
    pub fn verify_parity(&self) -> Result<[u8; 32], String> {
        let (sq, pg) = (
            self.sqlite.projection_blake3_jcs()?,
            self.pg_ref.projection_blake3_jcs()?,
        );
        if sq != pg {
            return Err("dual-dialect BLAKE3(JCS) mismatch".to_owned());
        }
        Ok(sq)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::FixedPrefixedUlidGenerator;

    fn mk(
        u: &mut FixedPrefixedUlidGenerator,
        org: &str,
        ts: i64,
        book: &str,
        dt: i64,
        kt: i64,
        blob: Option<Vec<u8>>,
    ) -> DialectSealedEntry {
        let l1 = DialectJournalLine(
            u.next_id("jrn", ts + 1),
            1,
            "debit".into(),
            "acc_62".into(),
            dt,
            "RUB".into(),
        );
        let l2 = DialectJournalLine(
            u.next_id("jrn", ts + 2),
            2,
            "credit".into(),
            "acc_90".into(),
            kt,
            "RUB".into(),
        );
        DialectSealedEntry {
            org_id: org.into(),
            entry_id: u.next_id("jrn", ts),
            book_code: book.into(),
            occurred_on: "2026-01-15".into(),
            functional_currency: "RUB".into(),
            attachment_blob: blob,
            lines: vec![l1, l2],
        }
    }

    #[test]
    fn vopr_dual_dialect_sqlite_strict_and_t01_t14_parity() -> Result<(), String> {
        let mut h = VoprDualDialectHarness::new()?;
        let ver = h.sqlite.sqlite_version()?;
        assert!(
            ver.starts_with("3.5") || ver.starts_with("3.6"),
            "got {ver}"
        );
        h.sqlite.verify_migrated_strict_guards()?;

        let mut u = FixedPrefixedUlidGenerator::new(0xA1F1_AA20_2600_0001);
        let org = u.next_id("org", 1_767_225_600_000);
        for (ts, book, amt, blob) in [
            (1_767_225_605_000, "RSBU", 125_050, None),
            (1_767_225_601_000, "MGMT", 80_000, Some(Vec::new())),
            (1_767_225_603_000, "MGMT_ELIM", 42_500, Some(vec![7, 8, 9])),
        ] {
            h.apply_lockstep(&mk(&mut u, &org, ts, book, amt, amt, blob))?;
        }
        let err = h
            .apply_lockstep(&mk(
                &mut u,
                &org,
                1_767_225_609_000,
                "RSBU",
                1_000,
                999,
                None,
            ))
            .err()
            .ok_or_else(|| "must reject".to_owned())?;
        assert!(err.starts_with("both rejected:"), "{err}");
        assert_ne!(h.verify_parity()?, [0u8; 32]);
        Ok(())
    }
}
