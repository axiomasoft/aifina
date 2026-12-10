use super::*;
use rusqlite::types::Value;
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read};

pub(super) fn deployed_ddl() -> TestResult<String> {
    baseline(
        include_bytes!("../../../../../sql/finbridge/tests/installed_quarantine.zip"),
        "cf5e1d0753820479e846dec44956ccfaddbe006edcc211ec33621300e5d56566",
    )
}

pub(super) fn baseline(bytes: &[u8], sha256: &str) -> TestResult<String> {
    let mut ddl = String::new();
    zip::ZipArchive::new(Cursor::new(bytes))?
        .by_name("baseline.sql")?
        .read_to_string(&mut ddl)?;
    assert_eq!(hex::encode(Sha256::digest(&ddl)), sha256);
    Ok(ddl)
}

// Compare every stored column with its original SQLite type, including original IDs and NULLs.
pub(super) fn data(
    db: &Connection,
    additional_tables: &[&str],
) -> TestResult<Vec<Vec<Vec<Value>>>> {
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
        "fin_journal_corr_pair",
        "sys_migration_cdc_log",
    ]
    .into_iter()
    .chain(additional_tables.iter().copied())
    {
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
pub(super) fn foreign_keys(db: &Connection, exclude: &str) -> rusqlite::Result<Vec<String>> {
    db.prepare(
        "SELECT t.name || ':' || fk.[table] || ':' || fk.seq || ':' || fk.[from] || ':' || fk.[to]
        FROM sqlite_schema t, pragma_foreign_key_list(t.name) fk
        WHERE t.type='table' AND t.name LIKE 'finbridge_%' AND t.name NOT IN (?1,'finbridge_fact_posting_group')
            AND fk.[table]<>?1 ORDER BY 1",
    )?
    .query_map([exclude], |r| r.get(0))?
    .collect()
}

pub(super) async fn seed(tx: &LocalImmediateTx, owner: &TenantCtx) -> TestResult {
    let db = tx.conn()?;
    let org = owner.org_id.as_str();
    let tenant = owner.tenant_id.as_str();
    db.execute_batch(&cash_and_receivable_accounts(org, "RUB"))?;
    let (entry, group, line) = sealed_posting(db, owner)?;
    let mut store = storage(tx, owner).await?;
    let stream = store.subscription(&binding()).await?;
    let fact = seed_receipt(tx, owner, &stream, 2, &group).await?;
    let reference = &fact.details().source_fact_ref;
    let cursor = fact.details().cursor_seq;
    db.execute(
        "INSERT INTO finbridge_posting_provenance (tenant_id,org_id,id,source_fact_ref,
        cursor_seq,effect_version,posting_group_id,entry_id,line_id)
        VALUES (?1,?2,?3,?4,?5,1,?6,?7,?8)",
        params![
            tenant,
            org,
            id()?,
            reference,
            cursor,
            group,
            entry.as_str(),
            line
        ],
    )?;
    // Exercise the deployed shape directly, including a delivery that c1 linked to an already closed ID.
    let has_identities: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='finbridge_economic_identity')",
        [],
        |r| r.get(0),
    )?;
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
        if has_identities && let Some(hash) = &hash {
            db.execute("INSERT INTO finbridge_economic_identity(id,tenant_id,org_id,source_fact_ref,economic_content_sha256)
                VALUES(?1,?2,?3,?4,?5)",params![id()?,tenant,org,reference,hash])?;
        }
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
    // The pinned predecessor DDL fixes the order of its reconciliation columns.
    db.execute(
        "INSERT INTO finbridge_acc62_recon VALUES
        (?1,?2,?3,?4,?5,2,'RUB','[8]',0,12,3,0,9,0,1,3,-2,0,1,110)",
        params![id()?, org, tenant, stream, cursor + 1],
    )?;
    Ok(())
}

pub(super) async fn seed_receipt(
    tx: &LocalImmediateTx,
    owner: &TenantCtx,
    stream: &str,
    index: usize,
    group: &str,
) -> TestResult<aifina_bridges::finbridge::ValidatedFact> {
    let db = tx.conn()?;
    let tenant = owner.tenant_id.as_str();
    let org = owner.org_id.as_str();
    let mut store = storage(tx, owner).await?;
    let (fact, sig, envelope) = signed_fact(owner, index)?;
    let cursor = fact.details().cursor_seq;
    let reference = &fact.details().source_fact_ref;
    let proof = canonicalize_jcs_string(sig)?;
    store
        .record_delivery(
            stream,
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
    let rule = pinned_rate()?;
    db.execute("INSERT INTO finbridge_inbox_fact (tenant_id,org_id,id,stream_id,cursor_seq,
        source_fact_ref,economic_content_sha256,spec_revision,fact_kind,schema_version,payload_jcs,
        currency,posting_group_id,processing_state,received_at_utc_ms,vat_rule_jcs,hint_codes_jcs,advance_vat_hints_jcs)
        VALUES (?1,?2,?3,?4,?5,?6,?7,?8,json_extract(?9,'$.factType'),json_extract(?9,'$.schema'),?9,
                'RUB',?10,'POSTED_GL',100,?11,?12,'[]')",
        params![tenant,org,id()?,stream,cursor,reference,fact.economic_content_sha256(),
                fact.details().spec_revision,envelope,group,canonicalize_jcs_string(&rule)?,r#"["original"]"#])?;
    Ok(fact)
}

// Admission and CDC triggers are emitted in table order by the production build.
pub(super) fn predecessor_cdc(db: &Connection) -> rusqlite::Result<String> {
    let cdc =
        crate::adapters::schema_upgrade::predecessor_recon_cdc(db, crate::PRE_ATTENDANCE_CDC_SQL)?;
    let start = cdc
        .find("CREATE TRIGGER IF NOT EXISTS trg_finbridge_fact_posting_group_write_admission_ins")
        .unwrap();
    let end = cdc
        .find("CREATE TRIGGER IF NOT EXISTS trg_finbridge_balance_write_admission_ins")
        .unwrap();
    Ok(format!("{}{}", &cdc[..start], &cdc[end..]))
}
