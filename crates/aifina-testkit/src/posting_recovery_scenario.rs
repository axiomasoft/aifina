//! Shared persistent posting contract. The two hosts supply their own session and SQL lifecycle.
pub use crate::studio_indexes_scenario::{Res, send, view};
use crate::{
    document_scenario::Call,
    journal_fixture::{
        CASH_VERSION, JournalFixture, RECEIVABLE_VERSION, cash_and_receivable_accounts,
    },
    posting_guest::metered_guest,
};
use aifina_core::{
    DocumentId, ExtensionId, JournalEntryId, OrgId, TenantCtx, canonicalize_jcs_string,
    jcs_sha256_hex,
};
use aifina_ports::{CommandBus, SemanticQuery};
use serde_json::json;
use wasm_encoder::{BlockType, Instruction::*, MemArg};

/// Same document and wire key in unrelated organizations.
pub const DOC: &str = "doc_01J00000000000000000000010";
/// Control visible solely to the sibling organization.
pub const SIBLING: &str = "doc_01J00000000000000000000020";
const TOTAL: i64 = 12_200_000;
/// Fault injected into the last of three ordered components.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Case {
    /// Three additive pairs.
    Healthy,
    /// Debit and credit differ by one minor unit.
    Unbalanced,
    /// Attempt to negate both original legs.
    Remove,
    /// Charge the entire fuel budget in one bulk operation.
    Fuel,
    /// Lose the savepoint after journal staging.
    Cleanup,
    /// Exhaust the wall clock in runtime calls.
    Epoch,
}
/// Failure matrix and independent problem expectations.
pub const FAILURES: [(Case, u16, &str); 5] = [
    (Case::Unbalanced, 422, "posting-error"),
    (Case::Remove, 422, "posting-error"),
    (Case::Fuel, 422, "axioma.wasm.out_of_fuel"),
    (Case::Cleanup, 500, "aifina.tax.storage_error"),
    (Case::Epoch, 503, "INFRA_RETRYABLE"),
];
/// Statements that actually completed on the borrowed posting connection.
pub fn trace(case: Case, actual: &[&str]) {
    const BEGIN: &str = "SAVEPOINT sp_module_hook";
    const UNDO: &str = "ROLLBACK TO SAVEPOINT sp_module_hook";
    const END: &str = "RELEASE SAVEPOINT sp_module_hook";
    let expected: &[&str] = match case {
        Case::Healthy => &[BEGIN, END],
        Case::Cleanup => &[BEGIN],
        _ => &[BEGIN, UNDO, END],
    };
    assert_eq!(actual, expected);
}

fn manifest(id: u8, case: Case) -> Res<String> {
    component(id, case, TOTAL, "USD")
}

/// Epoch guest for the separate primary-document HTTP fixture.
pub fn primary_timeout() -> Res<String> {
    component(1, Case::Epoch, 14_884, "RUB")
}

fn component(id: u8, case: Case, total: i64, currency: &str) -> Res<String> {
    let priority = if id == 3 { 1 } else { 2 };
    let amount = match (id, case) {
        (_, Case::Remove) => -TOTAL,
        (1, _) => 11,
        (2, _) => 22,
        _ => 33,
    };
    // Patch the two ABI records from posting_guest at runtime. Separate
    // jln identities per extension and distinguish the order by amounts.
    let mem = MemArg {
        offset: 0,
        align: 0,
        memory_index: 0,
    };
    let mut ops = vec![
        I32Const(188),
        I32Const(i32::from(b'0' + id)),
        I32Store8(mem),
        I32Const(252),
        I32Const(i32::from(b'0' + id)),
        I32Store8(mem),
        I32Const(48),
        I64Const(amount),
        I64Store(mem),
        I32Const(112),
        I64Const(if case == Case::Unbalanced { 21 } else { amount }),
        I64Store(mem),
    ];
    match case {
        Case::Fuel => ops.extend([
            I32Const(153),
            MemoryGrow(0),
            Drop,
            I32Const(1024),
            I32Const(0),
            I32Const(10_000_000),
            MemoryFill(0),
        ]),
        Case::Epoch => ops.extend([
            Loop(BlockType::Empty),
            I32Const(0),
            MemoryGrow(0),
            Drop,
            Br(0),
            End,
        ]),
        _ => {}
    }
    let bytes = metered_guest(total, currency, 256, &ops)?;
    Ok(canonicalize_jcs_string(
        &json!({"postingHook":{"priority":priority,"componentHex":hex::encode(bytes)}}),
    )?)
}
/// Shared installation registry. Enable by organization independently.
pub fn plugins() -> Res<String> {
    let mut sql = String::new();
    for id in [2, 1, 3] {
        let ext = ExtensionId::from_parts(0, 0, id.into());
        let data = manifest(id, Case::Healthy)?;
        sql += &format!(
            "INSERT INTO ext_plugin VALUES('{ext}',1,'hook-{id}','1','1','{data}','ACTIVE','third_party_wasm',FALSE);"
        );
    }
    Ok(sql)
}
/// Replace only the component which executes last.
pub fn replace(case: Case) -> Res<String> {
    let ext = ExtensionId::from_parts(0, 0, 2);
    Ok(format!(
        "UPDATE ext_plugin SET manifest='{}' WHERE id='{ext}';",
        manifest(2, case)?
    ))
}
/// Scope the activations and historical account versions.
pub fn install(org: &OrgId) -> String {
    let mut sql = cash_and_receivable_accounts(org.as_str(), "USD");
    for id in [2, 1, 3] {
        let ext = ExtensionId::from_parts(0, 0, id);
        sql += &format!(
            "INSERT INTO ext_plugin_org VALUES('{ext}','{org}',1,'hook-{id}',TRUE,NULL,NULL);"
        );
    }
    sql
}
/// Seed, admit and edit a real register-and-journal draft.
pub async fn draft(bus: &dyn CommandBus, c: &TenantCtx, id: &str) -> Res<Call> {
    for (key, tag, body) in [
        (
            "register.period.open",
            "period",
            json!({"date":"2026-03-01"}),
        ),
        (
            "doc.draft.create",
            "create",
            json!({"docId":id,"directionId":"dir_01J00000000000000000000011","currency":"USD","docType":"REGISTER_AND_JOURNAL","economicDate":"2026-03-15"}),
        ),
        (
            "doc.draft.patch_lines",
            "patch",
            json!({"docId":id,"expectedDraftRevision":0,"updatedLines":[],"removedLineIds":[],"addedLines":[{
 "id":"lin_01J00000000000000000000012","lineNo":1,"quantity":"100000000000","amount":{"minor":"12200000","currency":"USD"},"tax":{"minor":"0","currency":"USD"},
 "resource":{"scopeKind":"STOCK_SKU","warehouseId":"whs_01J00000000000000000000011","itemVariantId":"sku_01J00000000000000000000011"}}]}),
        ),
    ] {
        assert!(
            !send(bus, c, Call::new(key, tag, body))
                .await?
                .idempotency_replayed
        );
    }
    let entry = JournalEntryId::from_parts(0, 0, 9);
    let mut f = JournalFixture::new(
        c.org_id.as_str(),
        c.actor_id.as_str(),
        entry.as_str(),
        "2026-03-15",
        CASH_VERSION,
        RECEIVABLE_VERSION,
    );
    f.amount = TOTAL;
    f.currency = "USD";
    f.statutory = true;
    f.document = Some(DocumentId::parse(id)?);
    Ok(Call::new(
        "doc.primary.post",
        "recover",
        json!({"docId":id,"expectedDraftRevision":1,"journal":f.posting()?}),
    ))
}

/// Read control, foreign read, and a rejected foreign command with valid journal inputs.
pub async fn isolated(
    bus: &dyn CommandBus,
    q: &dyn SemanticQuery,
    c: &TenantCtx,
    foreign: &Call,
) -> Res {
    let own = if foreign.body["docId"] == DOC {
        SIBLING
    } else {
        DOC
    };
    assert_eq!(
        view(q, c, "doc.header", json!({"docId":own})).await?["status"],
        "DRAFT"
    );
    assert_eq!(
        view(q, c, "doc.header", json!({"docId":foreign.body["docId"]})).await?,
        serde_json::Value::Null
    );
    let e = send(
        bus,
        c,
        Call::new(foreign.key, "foreign", foreign.body.clone()),
    )
    .await
    .err()
    .ok_or("foreign write")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (409, "aifina.ledger.draft_revision_conflict")
    );
    Ok(())
}
/// Portable outcome covering both books, their seals, numbering and the movement.
pub const BUSINESS:&str="SELECT 'line|'||book_code||'|'||line_no||'|'||side||'|'||account_version_id||'|'||amount_minor||'|'||currency||'|'||base_amount_minor FROM fin_journal_line WHERE org_id=$1
 UNION ALL SELECT 'pair|'||book_code||'|'||debit_line_no||'|'||credit_line_no||'|'||base_amount_minor FROM fin_journal_corr_pair WHERE org_id=$1
 UNION ALL SELECT 'seals|'||count(*) FROM fin_entry_seal WHERE org_id=$1
 UNION ALL SELECT 'groups|'||count(*) FROM fin_posting_group WHERE org_id=$1
 UNION ALL SELECT 'entries|'||count(*) FROM fin_journal_entry WHERE org_id=$1
 UNION ALL SELECT 'move|'||recorder_doc_id||'|'||qty_micro||'|'||amount_minor||'|'||currency FROM accum_generic_movement WHERE org_id=$1
 UNION ALL SELECT 'number|'||doc_type||'|'||fiscal_year||'|'||last_number FROM doc_number_sequence WHERE org_id=$1
 UNION ALL SELECT 'draft|'||id||'|'||status||'|'||coalesce(substr(number,length(number)-5),'-')||'|'||total_minor FROM doc_header WHERE org_id=$1 ORDER BY 1";
/// Stable within a run even when the response was lost.
pub const IDENTITIES: &str =
    "SELECT 'line|'||id||'|'||entry_id FROM fin_journal_line WHERE org_id=$1
 UNION ALL SELECT 'entry|'||id||'|'||posting_group_id FROM fin_journal_entry WHERE org_id=$1
 UNION ALL SELECT 'move|'||id||'|'||seq FROM accum_generic_movement WHERE org_id=$1
 UNION ALL SELECT 'doc|'||number FROM doc_header WHERE org_id=$1 AND number IS NOT NULL ORDER BY 1";
/// Independent expected amounts in priority and extension-id order, including both legs.
pub fn outcome(rows: &[String], id: &str, posted: bool) -> Res<String> {
    let mut expected = if posted {
        vec![
            format!("draft|{id}|POSTED|000001|12200000"),
            "groups|1".into(),
            "entries|2".into(),
            "seals|2".into(),
            format!("move|{id}|1000000|12200000|USD"),
            "number|REGISTER_AND_JOURNAL|2026|1".into(),
        ]
    } else {
        vec![
            format!("draft|{id}|DRAFT|-|12200000"),
            "groups|0".into(),
            "entries|0".into(),
            "seals|0".into(),
        ]
    };
    if posted {
        for book in ["MGMT", "RSBU"] {
            for (dr, cr, amount) in [(1, 2, 12200000), (3, 4, 33), (5, 6, 11), (7, 8, 22)] {
                expected.push(format!(
                    "line|{book}|{dr}|debit|acv_01J00000000000000000000051|{amount}|USD|{amount}"
                ));
                expected.push(format!(
                    "line|{book}|{cr}|credit|acv_01J00000000000000000000062|{amount}|USD|{amount}"
                ));
                expected.push(format!("pair|{book}|{dr}|{cr}|{amount}"));
            }
        }
    }
    expected.sort();
    assert_eq!(rows, expected);
    Ok(jcs_sha256_hex(&rows)?)
}
/// Ordered composite parent keys for the posted graph.
pub const PARENTS: [&str; 4] = [
    "doc_header:org_id,corrects_doc_id>doc_header:org_id,id",
    "doc_line:org_id,document_id>doc_header:org_id,id",
    "fin_journal_corr_pair:org_id,entry_id,credit_line_no>fin_journal_line:org_id,entry_id,line_no",
    "fin_journal_corr_pair:org_id,entry_id,debit_line_no>fin_journal_line:org_id,entry_id,line_no",
];
/// A populated pre-journal installation shares the original document and extension tables.
pub const PRIOR: [&str; 4] = [
    "core_organization",
    "ext_plugin",
    "ext_plugin_org",
    "doc_header",
];
/// Frozen history with a live activation and draft.
pub fn history(c: &TenantCtx) -> Res<String> {
    let org = &c.org_id;
    let ext = ExtensionId::from_parts(0, 0, 1);
    Ok(format!("{} INSERT INTO ext_plugin_org VALUES('{ext}','{org}',1,'hook-1',TRUE,NULL,NULL);
 INSERT INTO doc_header(org_id,id,created_at,doc_type,status,economic_date,doc_date,direction_id,currency,total_minor,total_tax_minor,origin,ext,draft_revision)
 VALUES('{org}','{DOC}',1,'REGISTER_AND_JOURNAL','DRAFT','2026-03-15',1,'dir_01J00000000000000000000011','USD',12200000,0,'NATIVE','{{}}',1);",plugins()?))
}
/// Identity and manifest retained by upgrade.
pub const HISTORY: &str = "SELECT d.id||'|'||d.total_minor||'|'||p.id||'|'||p.manifest FROM doc_header d JOIN ext_plugin_org o ON o.org_id=d.org_id AND o.enabled JOIN ext_plugin p USING(plugin_key) WHERE d.org_id=$1";

/// Live predecessor before journal installation. The SQL archive predates
/// the strict ULID checks emitted for these tables by the SDK.
pub fn sqlite_predecessor() -> Result<String, aifina_schema_gen::SchemaGenError> {
    use aifina_schema_gen::{DualDbDdlCompiler, baseline_table_specs};
    baseline_table_specs()
        .iter()
        .filter(|t| PRIOR.contains(&t.name))
        .map(DualDbDdlCompiler::compile_sqlite_strict)
        .collect()
}
