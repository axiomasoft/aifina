//! Portable fixtures and ordered projections. Only identifiers from typed fixture inputs enter DDL.
use super::{AGREEMENT, OTHER};
use aifina_core::OrgId;

/// Shared stock document and period, with independent contracts.
pub fn seed(org: &OrgId) -> String {
    let seed =
        include_str!("../../fixtures/primary_document/seed.sql").replace("{org}", org.as_str());
    format!("{seed}
    INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path)
    VALUES ('{org}','pty_00000000000000000000000011',0,'LEGAL_ENTITY','Supplier','supplier','{{}}',TRUE,FALSE,'/');
    INSERT INTO cat_contract(org_id,id,created_at,party_id,contract_number,contract_date,currency,is_active) VALUES
    ('{org}','{AGREEMENT}',0,'pty_00000000000000000000000011','A','2026-01-01','RUB',TRUE),
    ('{org}','{OTHER}',0,'pty_00000000000000000000000011','B','2026-01-01','RUB',TRUE);
    INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at)
    VALUES ('{org}','REGISTER','2026-03','HARD_CLOSED',2,'fixture',0);
    INSERT INTO doc_header(org_id,id,created_at,doc_type,status,economic_date,doc_date,direction_id,currency,total_minor,total_tax_minor,origin,ext,draft_revision)
    VALUES ('{org}','doc_00000000000000000000000031',0,'PRIMARY_DOCUMENT','DRAFT','2026-03-31',0,'dir_00000000000000000000000006','RUB',0,0,'NATIVE','{{}}',1);")
}

/// IDs present only in a peer. Retain one local coordinate per foreign stock probe.
pub fn foreign(org: &OrgId) -> String {
    seed(org)
        .replace(AGREEMENT, "ctr_00000000000000000000000099")
        .replace(
            "doc_00000000000000000000000005",
            "doc_00000000000000000000000099",
        )
        .replace(
            "whs_00000000000000000000000007",
            "whs_00000000000000000000000099",
        )
        + &format!(
            "INSERT INTO inv_availability_slot VALUES ('{org}','STOCK_SKU','whs_00000000000000000000000007','sku_00000000000000000000000099',0,0);"
        )
}

/// Before the additive cash extension, all four original graph tables contain live rows.
pub fn history(org: &OrgId) -> String {
    format!("INSERT INTO doc_header(org_id,id,created_at,doc_type,status,economic_date,doc_date,direction_id,currency,total_minor,total_tax_minor,origin,ext,draft_revision)
    VALUES ('{org}','doc_00000000000000000000000001',0,'PRIMARY_DOCUMENT','DRAFT','2026-04-15',0,'dir_00000000000000000000000006','RUB',14884,2684,'NATIVE','{{}}',1);
    INSERT INTO doc_primary_header(org_id,id,primary_kind,economic_date,doc_signed_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor)
    VALUES ('{org}','doc_00000000000000000000000001','UPD_503','2026-04-15','2026-04-15','RUB',2,12200,2684,14884);
    INSERT INTO doc_primary_line(org_id,id,document_id,line_no,qty_scaled_11,price_scaled_11,rate_num,rate_den,rounding_mode,net_minor,vat_minor,gross_minor)
    VALUES ('{org}','lin_00000000000000000000000002','doc_00000000000000000000000001',1,'200000000000','6100000000000',22,100,'HALF_UP',12200,2684,14884);
    INSERT INTO doc_advance_invoice_link(org_id,id,document_id,advance_invoice_id,link_no,invoice_number,invoice_date)
    VALUES ('{org}','lnk_00000000000000000000000004','doc_00000000000000000000000001','doc_00000000000000000000000005',1,'А-7','2026-02-13');
    INSERT INTO doc_line_marking_trace(org_id,id,line_id,trace_no,code)
    VALUES ('{org}','trc_00000000000000000000000003','lin_00000000000000000000000002',1,'LOT-7');")
}

/// The installed hook adds 17 minor in both books. Its input guard checks the locked gross.
#[cfg(feature = "wasm-guest")]
pub fn hook(org: &OrgId) -> super::Res<String> {
    let wasm = hex::encode(crate::posting_guest::guest(14884, "RUB")?);
    let manifest = aifina_core::canonicalize_jcs_string(
        &serde_json::json!({"postingHook":{"priority":1,"componentHex":wasm}}),
    )?;
    let accounts = crate::journal_fixture::cash_and_receivable_accounts(org.as_str(), "RUB");
    let ext = aifina_core::ExtensionId::generate();
    Ok(format!("{accounts}
        INSERT INTO ext_plugin VALUES('{ext}',1,'receipt-{org}','1','1','{manifest}','ACTIVE','third_party_wasm',FALSE);
        INSERT INTO ext_plugin_org VALUES('{ext}','{org}',1,'receipt-{org}',TRUE,NULL,NULL);"))
}

/// Ordered FK signatures, including both references carried by one advance.
pub const PARENTS: &[&str] = &[
    "doc_advance_invoice_link:org_id,advance_invoice_id>doc_header:org_id,id",
    "doc_advance_invoice_link:org_id,document_id>doc_primary_header:org_id,id",
    "doc_line_marking_trace:org_id,line_id>doc_primary_line:org_id,id",
    "doc_primary_cash:org_id,agreement_id>cat_contract:org_id,id",
    "doc_primary_cash:org_id,id>doc_primary_header:org_id,id",
    "doc_primary_header:org_id,id>doc_header:org_id,id",
    "doc_primary_line:org_id,document_id>doc_primary_header:org_id,id",
];

/// Exact original business graph, independent of engine column affinity.
pub const GRAPH: &str = "SELECT 'header|'||id||'|'||primary_kind||'|'||economic_date||'|'||doc_signed_on||'|'||currency_code||'|'||minor_exponent||'|'||net_minor||'|'||vat_minor||'|'||gross_minor FROM doc_primary_header WHERE org_id=$1
 UNION ALL SELECT 'line|'||id||'|'||document_id||'|'||line_no||'|'||qty_scaled_11||'|'||price_scaled_11||'|'||rate_num||'|'||rate_den||'|'||rounding_mode||'|'||net_minor||'|'||vat_minor||'|'||gross_minor FROM doc_primary_line WHERE org_id=$1
 UNION ALL SELECT 'advance|'||id||'|'||document_id||'|'||advance_invoice_id||'|'||link_no||'|'||invoice_number||'|'||invoice_date FROM doc_advance_invoice_link WHERE org_id=$1
 UNION ALL SELECT 'trace|'||id||'|'||line_id||'|'||trace_no||'|'||code FROM doc_line_marking_trace WHERE org_id=$1 ORDER BY 1";

/// Literal graph for both the frozen predecessor and production create.
pub const ORIGINAL: &[&str] = &[
    "advance|lnk_00000000000000000000000004|doc_00000000000000000000000001|doc_00000000000000000000000005|1|А-7|2026-02-13",
    "header|doc_00000000000000000000000001|UPD_503|2026-04-15|2026-04-15|RUB|2|12200|2684|14884",
    "line|lin_00000000000000000000000002|doc_00000000000000000000000001|1|200000000000|6100000000000|22|100|HALF_UP|12200|2684|14884",
    "trace|trc_00000000000000000000000003|lin_00000000000000000000000002|1|LOT-7",
];

pub(super) const MOVES: &str = "SELECT recorder_doc_id||'|'||scope_kind||'|'||warehouse_id||'|'||item_variant_id||'|'||movement_sign||'|'||qty_micro||'|'||amount_minor||'|'||currency FROM accum_generic_movement WHERE org_id=$1 ORDER BY 1";
pub(super) const JOURNAL: &str = "SELECT book_code||'|'||side||'|'||account_version_id||'|'||currency||'|'||amount_minor||'|'||base_amount_minor FROM fin_journal_line WHERE org_id=$1 ORDER BY 1";
pub(super) const CASH: &str = "SELECT agreement_id||'|'||SUM(paid_minor) FROM doc_primary_cash WHERE org_id=$1 AND paid_minor IS NOT NULL GROUP BY agreement_id ORDER BY 1";
pub(super) const BUSINESS: &[&str] = &[
    GRAPH,
    MOVES,
    JOURNAL,
    CASH,
    "SELECT id||'|'||status||'|'||draft_revision||'|'||total_minor||'|'||total_tax_minor FROM doc_header WHERE org_id=$1 ORDER BY 1",
    "SELECT id||'|'||agreement_id||'|'||COALESCE(CAST(paid_minor AS TEXT),'-') FROM doc_primary_cash WHERE org_id=$1 ORDER BY 1",
    "SELECT scope_kind||'|'||warehouse_id||'|'||item_variant_id||'|'||slot_no||'|'||available_qty_micro FROM inv_availability_slot WHERE org_id=$1 ORDER BY 1",
];
pub(super) const GENERATED: &[&str] = &[
    "SELECT id||'|'||seq FROM accum_generic_movement WHERE org_id=$1 ORDER BY 1",
    "SELECT id||'|'||entry_id FROM fin_journal_line WHERE org_id=$1 ORDER BY 1",
    "SELECT id||'|'||COALESCE(number,'-') FROM doc_header WHERE org_id=$1 ORDER BY 1",
    "SELECT event_id FROM sys_outbox WHERE org_id=$1 ORDER BY 1",
];

/// Live predecessor before the additive link. Native installs use the SDK compiler
/// (the older checked-in SQL snapshot predates strict ULID validation).
pub fn sqlite_predecessor() -> Result<String, aifina_schema_gen::SchemaGenError> {
    use aifina_schema_gen::{DualDbDdlCompiler, baseline_table_specs};
    baseline_table_specs()
        .iter()
        .filter(|t| {
            matches!(
                t.name,
                "ref_currency"
                    | "core_organization"
                    | "ref_direction"
                    | "party_party"
                    | "cat_contract"
                    | "fin_period_lock"
                    | "inv_availability_slot"
                    | "doc_header"
                    | "doc_primary_header"
                    | "doc_primary_line"
                    | "doc_advance_invoice_link"
                    | "doc_line_marking_trace"
            )
        })
        .map(DualDbDdlCompiler::compile_sqlite_strict)
        .collect()
}
