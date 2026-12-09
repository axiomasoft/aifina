//! Shared predecessor catalog and immutable history for both database upgrade tests.
use aifina_schema_gen::{
    DualDbDdlCompiler, rls_manifest::pre_tax_table_specs, settlement_tables,
    universal_journal_tables,
};
use std::collections::BTreeSet;

/// Build the accepted predecessor catalog before any universal journal extensions exist.
pub fn predecessor_schema(postgres: bool) -> Result<String, String> {
    let new: BTreeSet<_> = universal_journal_tables::new_tables()
        .into_iter()
        .chain(aifina_schema_gen::period_tables::new_tables())
        .map(|t| t.name)
        .collect();
    let mut ddl = String::new();
    for mut table in pre_tax_table_specs() {
        if new.contains(table.name)
            || settlement_tables::is_settlement_table(table.name)
            || aifina_schema_gen::fx_revaluation_tables::is_fx_revaluation_table(table.name)
            || aifina_schema_gen::month_close_tables::is_month_close_table(table.name)
            || aifina_schema_gen::payroll_tables::is_payroll_table(table.name)
        {
            continue;
        }
        let added = universal_journal_tables::columns(table.name);
        table
            .columns
            .retain(|c| !added.iter().any(|a| a.name == c.name));
        table.indexes.retain(|i| {
            !matches!(
                i.name,
                "fin_entry_anchor_uq"
                    | "fin_line_number_uq"
                    | "fin_journal_line_party_contract_idx"
            )
        });
        if matches!(table.name, "fin_journal_entry" | "fin_posting_group") {
            table.rls.direction_column = None;
            table.rls.sensitive_column = None;
        }
        let mut sql = if postgres {
            DualDbDdlCompiler::compile_pg19(&table)
        } else {
            DualDbDdlCompiler::compile_sqlite_strict(&table)
        }
        .map_err(|e| e.to_string())?;
        if table.name == "fin_journal_line" {
            sql = sql.replace(
                ",\n    FOREIGN KEY (org_id, book_code, open_item_id) REFERENCES fin_open_item (org_id, book_code, id) ON DELETE RESTRICT",
                "",
            );
        }
        ddl.push_str(&sql);
    }
    Ok(ddl)
}

/// A sealed one-to-one history, or a many-to-many history for which no allocation was recorded.
pub fn history(ambiguous: bool) -> String {
    let org = "org_01J00000000000000000000001";
    let header = "jrn_01J00000000000000000000001";
    let account = "acc_01J00000000000000000000001";
    let version = "acv_01J00000000000000000000001";
    let mut sql=format!("
        INSERT INTO fin_account(id,org_id,code,book_scope,created_at,kind,currency,opened_on)
          VALUES('{account}','{org}','A1','MGMT',1000,'active','USD','2025-01-01');
        INSERT INTO fin_account_version(id,org_id,account_id,code,created_at,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at)
          VALUES('{version}','{org}','{account}','A1',1000,'balance','active',TRUE,'{{}}','/','2025-01-01',1000);
        INSERT INTO fin_posting_group(id,org_id,created_at,entry_id,sequence,effective_date,payload)
          VALUES('{GROUP}','{org}',2000,'{header}',37,'2026-03-06','{{}}');
        INSERT INTO fin_journal_entry(id,org_id,created_at,seal_entry_id,book_code,occurred_on,posting_period,posted_at,description,entry_kind,is_red_storno,posted_by,functional_currency)
          VALUES('{header}','{org}',2000,'{header}','MGMT','2026-03-06','2026-03',2000,'historical','regular',FALSE,'operator','USD');
    ");
    sql.push_str(&format!("
        INSERT INTO fin_account(id,org_id,code,book_scope,created_at,kind,currency,opened_on)
          VALUES('acc_01J00000000000000000000002','{org}','A2','RSBU',1000,'active','USD','2025-01-01');
        INSERT INTO fin_account_version(id,org_id,account_id,code,created_at,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at,is_tax_tracked_nu)
          VALUES('acv_01J00000000000000000000002','{org}','acc_01J00000000000000000000002','A2',1000,'balance','active',TRUE,'{{}}','/','2025-01-01',1000,TRUE);"));
    let digest = "a".repeat(64);
    sql.push_str(&format!("CREATE TABLE tax_period_lock(org_id TEXT,tax_regime TEXT,period_id TEXT,lock_epoch BIGINT,lock_status TEXT,filing_unit_id TEXT,pack_sha256 TEXT,rule_snapshot_hash TEXT);
        INSERT INTO tax_period_lock VALUES('{org}','VAT','2025-Q3',4,'DECLARATION_FILED','{account}','{digest}','{digest}'),('{org}','VAT','2025-Q4',7,'CAMERAL_CLOSED_SEALED','{account}','{digest}','{digest}');"));
    let count = if ambiguous { 4 } else { 2 };
    for n in 1..=count {
        let side = if n % 2 == 1 { "debit" } else { "credit" };
        sql.push_str(&format!("
            INSERT INTO fin_journal_line(id,org_id,entry_id,created_at,book_code,line_no,account_version_id,side,amount_minor,base_amount_minor,qty_micro,currency,is_red_storno,is_sensitive_entry)
              VALUES('jln_01J0000000000000000000000{n}','{org}','{header}',2000,'MGMT',{n},'{version}','{side}',951,951,8,'USD',FALSE,TRUE);
        "));
    }
    sql.push_str(&format!("INSERT INTO fin_entry_seal(org_id,entry_id,sealed_at,sealed_by) VALUES('{org}','{header}',2000,'operator');"));
    sql
}
/// Preserved group ID included in migration errors.
pub const GROUP: &str = "jrn_01J00000000000000000000002";
/// Expected normalized history, including original identities, witness, sequence, and measures.
pub const RECOVERED: &str = "SELECT count(*) FROM fin_posting_group g
 JOIN fin_journal_entry h ON h.org_id=g.org_id AND h.posting_group_id=g.id
 JOIN fin_journal_line l ON l.org_id=h.org_id AND l.entry_id=h.id
 JOIN fin_entry_seal s ON s.org_id=h.org_id AND s.entry_id=h.id
 JOIN fin_journal_corr_pair p ON p.org_id=h.org_id AND p.entry_id=h.id
 JOIN fin_journal_sequence seq ON seq.org_id=g.org_id
 WHERE g.id='jrn_01J00000000000000000000002' AND g.legacy_payload='{}'
 AND h.id='jrn_01J00000000000000000000001' AND h.description='historical'
 AND l.id='jln_01J00000000000000000000001' AND l.qty_micro=8 AND l.base_amount_minor=951
 AND s.sealed_at=2000 AND h.sequence=37 AND seq.committed_seq=37
 AND (SELECT count(*) FROM fin_tax_period_lock t WHERE t.org_id=g.org_id AND ((t.lock_status='DECLARATION_FILED' AND t.lock_epoch=4) OR (t.lock_status='CAMERAL_CLOSED_SEALED' AND t.lock_epoch=7)) AND length(t.rule_snapshot_hash)=64 AND length(t.pack_sha256)=64 AND t.filing_unit_id='acc_01J00000000000000000000001')=2
 AND p.debit_line_no=1 AND p.credit_line_no=2 AND p.base_amount_minor=951";
