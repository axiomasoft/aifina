use super::*;
use rusqlite::types::Value;
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read};

pub(super) fn deployed_ddl() -> TestResult<String> {
    let mut ddl = String::new();
    zip::ZipArchive::new(Cursor::new(include_bytes!(
        "../../../../../sql/finbridge/tests/installed_quarantine.zip"
    )))?
    .by_name("baseline.sql")?
    .read_to_string(&mut ddl)?;
    assert_eq!(
        hex::encode(Sha256::digest(&ddl)),
        "cf5e1d0753820479e846dec44956ccfaddbe006edcc211ec33621300e5d56566"
    );
    Ok(ddl)
}

// Compare every stored column with its original SQLite type, including original IDs and NULLs.
pub(super) fn data(db: &Connection) -> TestResult<Vec<Vec<Vec<Value>>>> {
    let mut tables = Vec::new();
    for table in [
        "finbridge_stream",
        "finbridge_quarantine",
        "finbridge_delivery",
        "finbridge_inbox_fact",
        "finbridge_posting_provenance",
        "finbridge_acc62_recon",
        "fin_journal_entry",
        "fin_posting_group",
        "fin_journal_line",
        "fin_entry_seal",
        "sys_migration_cdc_log",
    ] {
        let mut stmt = db.prepare(&format!("SELECT * FROM {table} ORDER BY 1,2"))?;
        let width = stmt.column_count();
        tables.push(
            stmt.query_map([], |r| {
                (0..width)
                    .map(|i| r.get(i))
                    .collect::<rusqlite::Result<Vec<Value>>>()
            })?
            .collect::<rusqlite::Result<_>>()?,
        );
    }
    Ok(tables)
}

// SQLite renumbers composite FK constraints when a new one is appended. Compare their columns.
pub(super) fn foreign_keys(db: &Connection) -> rusqlite::Result<Vec<String>> {
    db.prepare(
        "SELECT t.name || ':' || fk.[table] || ':' || fk.seq || ':' || fk.[from] || ':' || fk.[to]
        FROM sqlite_schema t, pragma_foreign_key_list(t.name) fk
        WHERE t.type='table' AND t.name LIKE 'finbridge_%' AND t.name<>'finbridge_economic_identity'
            AND fk.[table]<>'finbridge_economic_identity' ORDER BY 1",
    )?
    .query_map([], |r| r.get(0))?
    .collect()
}

pub(super) async fn seed(tx: &LocalImmediateTx, owner: &TenantCtx) -> TestResult {
    let db = tx.conn()?;
    let org = owner.org_id.as_str();
    let tenant = owner.tenant_id.as_str();
    db.execute_batch(&cash_and_receivable_accounts(org, "RUB"))?;
    let (_, group, line) = sealed_posting(db, owner)?;
    let mut store = storage(tx, owner).await?;
    let stream = store.subscription(&binding()).await?;
    let (fact, sig, envelope) = signed_fact(owner, 2)?;
    let cursor = fact.details().cursor_seq;
    let reference = &fact.details().source_fact_ref;
    let proof = canonicalize_jcs_string(sig)?;
    store
        .record_delivery(
            &stream,
            &Delivery {
                cursor,
                reference: Some(reference),
                envelope,
                proof: &proof,
                outcome: "POSTED",
                quarantine: None,
            },
        )
        .await?;
    let receipt = AppliedReceipt {
        economic_digest: fact.economic_content_sha256().into(),
        vat_rule: VatRule {
            pinned: PinnedTaxRate {
                rule_version_id: PrefixedUlid::generate("tax")?,
                rate: RationalRate::new(1, 4)?,
                rounding: RoundingMode::HalfEven,
                pack_sha256: "a".repeat(64),
                rule_snapshot_hash: "b".repeat(64),
            },
            hint_codes: vec!["original".into()],
        },
        advance_vat_hints: BTreeMap::new(),
    };
    store
        .insert_receipt(&stream, &fact, &receipt, &group, 100)
        .await?;
    store.record_line(reference, &line, None, cursor, 1).await?;
    // Exercise the deployed shape directly, including a delivery that c1 linked to an already closed ID.
    for (n, status, opaque) in [
        (1, "OPEN", false),
        (2, "REPLAYED_RESOLVED", false),
        (4, "OPEN", true),
    ] {
        let at = cursor + n;
        let key = id()?;
        let r = (!opaque).then_some(reference);
        let hash = (!opaque).then(|| format!("sha256:{n:064}"));
        let raw = opaque.then(|| hex::encode(Sha256::digest("{}")));
        db.execute("INSERT INTO finbridge_quarantine(id,org_id,tenant_id,stream_id,cursor_seq,
            source_fact_ref,economic_content_sha256,raw_bytes_sha256,raw_envelope_jcs,signature_evidence_jcs,
            quarantine_reason_code,currency,ar_delta_minor,cash_delta_minor,delta_basis_jcs,opened_at_utc_ms,
            effect_version,resolved_at_utc_ms,resolved_version,resolved_cursor,status)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8,'{}','[1]',?9,?10,?11,?12,?13,100,2,?14,?15,?16,?17)",
            params![key,org,tenant,stream,at,r,hash,raw,if opaque {"UNKNOWN_SCHEMA_VERSION"} else {"VAT_HINT_MISMATCH"},
                (!opaque).then_some("RUB"),(!opaque).then_some(9),(!opaque).then_some(-2),(!opaque).then_some("[9,-2]"),
                (n==2).then_some(200),(n==2).then_some(3),(n==2).then_some(at),status])?;
        for pos in at..=at + i64::from(n == 2) {
            db.execute("INSERT INTO finbridge_delivery (id,org_id,tenant_id,stream_id,cursor_seq,source_fact_ref,
                raw_envelope_jcs,signature_evidence_jcs,outcome,quarantine_id) VALUES (?1,?2,?3,?4,?5,?6,'{}',?7,'QUARANTINED',?8)",
                params![id()?,org,tenant,stream,pos,r,format!("[{pos}]"),key])?;
        }
    }
    let initial = store.progress(&stream).await?.unwrap();
    store
        .set_progress(&stream, &initial, cursor + 4, cursor + 4, 4)
        .await?;
    store.confirm_ack(&stream, cursor + 2, "[9]").await?;
    store
        .record_reconciliation(
            &stream,
            2,
            &recon(&store, cursor + 1),
            money(0).into(),
            "[8]",
            110,
        )
        .await?;
    Ok(())
}
