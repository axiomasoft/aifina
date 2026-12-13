//! Operator trace log and exact durable projections shared by native and server tests.
use crate::document_scenario::Call;
use aifina_core::{CommandReceiptId, OrgId, canonicalize_jcs_bytes};
use aifina_ports::{CommandBus, CommandEnvelope, CustodyBlobRef, FileCustodyPort};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    io::{Cursor, Write},
    path::Path,
};
use zip::{ZipWriter, write::SimpleFileOptions};

/// Portable host result.
pub type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;
/// Provider order within each trace group.
pub const OPS: [&str; 4] = ["DIADOC", "SABY", "GIS_EPD", "OFFLINE_ZIP"];
/// Query all business identities, independent of generated envelope primary keys.
macro_rules! projection {
    ($name:ident,$control:ident,$sql:literal) => {
        #[doc = "Recovery mailbox projection."]
        pub const $name: &str = concat!($sql, "'box' ORDER BY 1");
        #[doc = "Serial control projection."]
        pub const $control: &str = concat!($sql, "'serial' ORDER BY 1");
    };
}
projection!(ROWS,SERIAL_ROWS,"SELECT e.operator_code||'|'||e.message_id||'|'||e.entity_id||'|'||a.edo_state||'|'||a.custody_refs_jcs
 FROM doc_edo_envelope e LEFT JOIN doc_edo_artifact a ON a.org_id=e.org_id AND a.id=e.id WHERE e.org_id=$1 AND e.box_id=");
projection!(
    CURSORS,
    SERIAL_CURSORS,
    "SELECT operator_code||'|'||cursor_token FROM doc_edo_sync_cursor WHERE org_id=$1 AND box_id="
);
/// Signed receipt references must survive both staging and acknowledgement.
pub const LEGACY: &str = "SELECT effect_jcs FROM doc_edo_delivery WHERE org_id=$1 AND delivery_key='metadata-contract-legacy'";
/// Count unfinished effects, even when a page has zero rows.
pub const PENDING: &str =
    "SELECT delivery_key FROM doc_edo_delivery WHERE org_id=$1 AND state='PENDING' ORDER BY 1";
/// Ordered composite and tenant constraints in the mailbox family.
pub const PARENTS: [&str; 6] = [
    "doc_edo_artifact:org_id,id>doc_edo_envelope:org_id,id",
    "doc_edo_artifact:org_id>core_organization:id",
    "doc_edo_delivery:org_id>core_organization:id",
    "doc_edo_envelope:org_id,document_id>doc_primary_header:org_id,id",
    "doc_edo_envelope:org_id>core_organization:id",
    "doc_edo_sync_cursor:org_id>core_organization:id",
];
/// Prior linked-only DDL and a real linked document with a mailbox checkpoint.
pub fn predecessor(pg: bool) -> Res<String> {
    use aifina_schema_gen::{DualDbDdlCompiler, baseline_table_specs};
    let mut ddl = String::from("DROP TABLE doc_edo_artifact; DROP TABLE doc_edo_delivery;");
    if pg {
        ddl.push_str("ALTER TABLE doc_edo_envelope ALTER COLUMN document_id SET NOT NULL;");
    } else {
        let mut table = baseline_table_specs()
            .into_iter()
            .find(|t| t.name == "doc_edo_envelope")
            .ok_or("envelope spec")?;
        table
            .columns
            .iter_mut()
            .find(|c| c.name == "document_id")
            .ok_or("linked document")?
            .nullable = false;
        ddl.push_str("DROP TABLE doc_edo_envelope;");
        ddl.push_str(&DualDbDdlCompiler::compile_sqlite_strict(&table)?);
    }
    Ok(ddl)
}
/// Insert through the same authenticated tenant write boundary as new work.
pub fn history(org: &OrgId) -> String {
    let doc = "doc_01J00000000000000000000081";
    format!("
    INSERT INTO doc_header(id,org_id,created_at,doc_type,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision)
    VALUES('{doc}','{org}',1000,'UPD_503',1000,'2026-03-01','DRAFT','USD',120,20,'NATIVE','{{}}',1);
    INSERT INTO doc_primary_header(org_id,id,primary_kind,economic_date,doc_signed_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor)
    VALUES('{org}','{doc}','UPD_503','2026-03-01','2026-03-01','USD',2,100,20,120);
    INSERT INTO doc_edo_envelope(org_id,id,operator_code,box_id,document_id,counterparty_participant_id,message_id,entity_id)
    VALUES('{org}','doc_01J00000000000000000000082','DIADOC','prior','{doc}','sender','m','e');
    INSERT INTO doc_edo_sync_cursor(org_id,id,operator_code,box_id,cursor_token)
    VALUES('{org}','doc_01J00000000000000000000083','DIADOC','prior','{{\"afterIndexKey\":\"old\"}}');")
}
/// Linked record before and after each migration.
pub const HISTORY:&str="SELECT e.id||'|'||e.document_id||'|'||e.message_id||'|'||e.entity_id||'|'||c.id||'|'||c.cursor_token
 FROM doc_edo_envelope e JOIN doc_edo_sync_cursor c USING(org_id,operator_code,box_id) WHERE e.org_id=$1 AND e.box_id='prior'";
/// Independent predecessor values.
pub const PRIOR: &str = r#"doc_01J00000000000000000000082|doc_01J00000000000000000000081|m|e|doc_01J00000000000000000000083|{"afterIndexKey":"old"}"#;

/// Original operation key and business payload for a given trace.
pub fn sync(op: &str, n: usize) -> Call {
    Call::new(
        "edo.sync.trigger",
        &format!("{op}-{n}"),
        json!({"boxId":"box","operatorCode":op}),
    )
}
/// Preserve actual receipt and operation identities separately.
pub async fn stage(
    bus: &dyn CommandBus,
    ctx: &aifina_core::TenantCtx,
    c: &Call,
    replay: bool,
) -> Res<(String, String)> {
    let mut caller = ctx.clone();
    caller.correlation_id = CommandReceiptId::generate();
    let r = bus
        .dispatch(
            &caller,
            CommandEnvelope {
                command_key: c.key.into(),
                idempotency_key: c.idempotency.clone(),
                payload: c.body.clone(),
            },
        )
        .await?;
    assert_eq!(r.idempotency_replayed, replay);
    let operation = r.data["aggregateId"].as_str().ok_or("missing operation")?;
    CommandReceiptId::parse(operation)?;
    Ok((r.cmd_receipt_id.to_string(), operation.into()))
}
/// Immutable reference according to the CAS wire contract.
pub fn reference(bytes: &[u8]) -> String {
    format!("vault://sha256/{}", hex::encode(Sha256::digest(bytes)))
}
/// One reproducible ZIP archive per pickup, including a detached signature.
pub fn archive(dir: &Path, org: &OrgId, n: usize) -> Res<Vec<u8>> {
    let path = dir.join(org.as_str()).join("626f78/in");
    std::fs::create_dir_all(&path)?;
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().last_modified_time(zip::DateTime::default());
    zip.start_file("envelope.json", options)?;
    zip.write_all(&canonicalize_jcs_bytes(
        &json!({"operationId":format!("cmd_01J00000000000000000000{n:03}"),"sender":"offline"}),
    )?)?;
    for (name, data) in [
        ("title.xml", b"<Title/>".as_slice()),
        ("title.sig", b"detached"),
    ] {
        zip.start_file(name, options)?;
        zip.write_all(data)?;
    }
    let raw = zip.finish()?.into_inner();
    std::fs::write(path.join(format!("{n:03}.zip")), &raw)?;
    Ok(raw)
}
/// Independent expected log, with one quarantined event followed by ten intact events.
#[derive(Default)]
pub struct Log {
    rows: Vec<String>,
    originals: Vec<Vec<u8>>,
}
impl Log {
    /// Record the expected identities and original bytes before running a trace group.
    pub fn record(&mut self, n: usize, zip: Vec<u8>) {
        let mut add = |op: &str, msg: &str, id: &str, state: &str, bytes: Vec<Vec<u8>>| {
            let refs = bytes
                .iter()
                .map(|b| format!(r#""{}""#, reference(b)))
                .collect::<Vec<_>>()
                .join(",");
            self.rows.push(format!("{op}|{msg}|{id}|{state}|[{refs}]"));
            self.originals.extend(bytes);
        };
        let ok = "IN_RECEIVED_RAW";
        if n == 0 {
            add(
                "DIADOC",
                "d0",
                "bad",
                "QUARANTINED_BY_OPERATOR",
                vec![
                    br#"{"entityId":"bad","messageId":"d0","operatorError":"Quarantine"}"#.to_vec(),
                ],
            );
            for j in 1..=9 {
                add(
                    "DIADOC",
                    "d0",
                    &format!("next{j}"),
                    ok,
                    vec![format!("file-next{j}").into_bytes()],
                );
            }
        }
        add(
            "DIADOC",
            &format!("d{n}"),
            &format!("title{n}"),
            ok,
            vec![format!("file-title{n}").into_bytes()],
        );
        add(
            "SABY",
            &format!("s{n}"),
            &format!("a{n}"),
            ok,
            vec![
                format!("xml-{n}").into_bytes(),
                format!("sig-{n}").into_bytes(),
            ],
        );
        add(
            "GIS_EPD",
            &format!("g{n}"),
            &format!("t{n}"),
            ok,
            vec![format!("<T{}/>", n % 6 + 1).into_bytes()],
        );
        let id = format!("cmd_01J00000000000000000000{n:03}");
        add("OFFLINE_ZIP", &id, &id, ok, vec![zip]);
    }
    /// Exhaustive ordered comparison and original-byte readback after restart.
    pub async fn verify(&mut self, rows: &[String], cas: &dyn FileCustodyPort, org: &OrgId) -> Res {
        self.rows.sort();
        assert_eq!(rows.len(), self.rows.len());
        for (observed, expected) in rows.iter().zip(&self.rows) {
            assert_eq!(observed, expected);
        }
        for bytes in &self.originals {
            let original = cas
                .get_blob_stream(org, &CustodyBlobRef(reference(bytes)), None, None)
                .await?;
            assert_eq!(&original, bytes);
        }
        Ok(())
    }
}
/// Four exact persisted cursor tokens after a complete group.
pub fn cursors(n: usize) -> Vec<String> {
    vec![
        format!(r#"DIADOC|{{"afterIndexKey":"k{n}"}}"#),
        format!("GIS_EPD|g{n}"),
        format!(r#"OFFLINE_ZIP|"{n:03}.zip""#),
        format!(
            r#"SABY|{{"dateTimeFromUtc":"2026-01-01T00:{:02}:{:02}Z","lastDocumentId":"s{n}","lastEventId":"event{n}","ourOrg":{{"branchCode":"B","inn":"77","kpp":"01"}}}}"#,
            1 + n / 60,
            n % 60
        ),
    ]
}
