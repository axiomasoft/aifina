//! Shared pre-lease register, chart, parent keys and rollback evidence.
use super::*;
use aifina_core::{AccountId, OrgId};
use aifina_schema_gen::{DualDbDdlCompiler, asset_tables};
use std::fmt::Write;

/// Ordered child and parent keys on both engines.
pub const PARENTS: &[&str] = &[
    "fa_asset:org_id>core_organization:id",
    "fa_lease_contract:org_id,asset_id,currency_code>fa_asset:org_id,id,currency_code",
    "fa_lease_contract:org_id,lease_contract_id,asset_id,currency_code>fa_lease_contract:org_id,id,asset_id,currency_code",
    "fa_lease_schedule:org_id,lease_contract_id,revision_seq>fa_lease_contract:org_id,lease_contract_id,revision_seq",
    "fa_lease_state:org_id,id>fa_lease_contract:org_id,id",
];

/// Start with an empty register and restore the old asset-class check and parent keys.
pub fn predecessor(pg: bool) -> Res<String> {
    let mut ddl = String::from(
        "DROP TABLE fa_lease_schedule; DROP TABLE fa_lease_state; DROP TABLE fa_lease_contract;",
    );
    if pg {
        ddl.push_str(
            "ALTER TABLE fa_asset DROP CONSTRAINT fa_asset_asset_class_check,
        DROP CONSTRAINT fa_asset_org_id_id_currency_code_key,
        ADD CHECK(asset_class IN ('FIXED','INTANGIBLE'));",
        );
    } else {
        let master = asset_tables::tables()
            .into_iter()
            .find(|t| t.name == "fa_asset")
            .ok_or("asset")?;
        ddl.push_str("DROP TABLE fa_asset;");
        ddl.push_str(
            &DualDbDdlCompiler::compile_sqlite_strict(&master)?
                .replace(",'LEASE_PPA_01_03'", "")
                .replace(",\n    UNIQUE (org_id, id, currency_code)", ""),
        );
    }
    Ok(ddl)
}

/// Use a real child revision so a destructive rebuild cannot pass.
pub fn prior(org: &OrgId) -> String {
    format!("INSERT INTO fa_asset(org_id,id,asset_class,currency_code) VALUES('{org}','ast_01J00000000000000000000190','FIXED','RUB');
INSERT INTO fa_asset_revision(org_id,id,asset_id,valid_from,recorded_at,opening_minor,salvage_minor,life_months,method,
 nu_start,nu_basis_minor,nu_life_months,nu_amort_bonus_bps)
 VALUES('{org}','rev_01J00000000000000000000190','ast_01J00000000000000000000190','2026-01-01',1000,120000,0,6,'LINEAR','2026-01-01',120000,6,0);")
}

/// Scoped prior identity and cost.
pub const PRIOR:&str="SELECT a.id||'|'||asset_class||'|'||currency_code||'|'||r.id||'|'||opening_minor||'|'||recorded_at
 FROM fa_asset a JOIN fa_asset_revision r ON r.org_id=a.org_id AND r.asset_id=a.id WHERE a.org_id=$1";

/// Chart for the statutory, management and tax books.
pub fn chart(org: &OrgId) -> Res<String> {
    let mut sql=format!("INSERT INTO org_setting(id,org_id,created_at,key,value,value_type,declaration_version,updated_at)
 VALUES('{}','{org}',1,'ledger.lease_subaccounts','true','json',1,1);",PrefixedUlid::generate("set")?);
    for code in [
        "01.03", "76.07.1", "76.07.5", "76.07.9", "91.02", "26", "02.03", "60", "19", "91.01",
    ] {
        let id = AccountId::generate();
        writeln!(sql,"INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on)
 VALUES('{org}','{id}',1,'{code}','SHARED','active','RUB','2026-01-01');
 INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at,is_tax_tracked_nu)
 VALUES('{org}','{}',1,'{id}','{code}','balance','active',TRUE,'{{}}','/','2026-01-01',1,'{code}' IN ('26','60'));", PrefixedUlid::generate("acv")?)?;
    }
    Ok(sql)
}

/// Hash complete schedules and the sealed posting payloads, including generated IDs.
pub async fn checkpoint(h: &impl Host) -> Res<String> {
    let mut data = Vec::new();
    for sql in [
        "SELECT id||asset_class||currency_code||coalesce(disposed_on,'') FROM fa_asset WHERE org_id=$1 ORDER BY id",
        "SELECT id||lease_contract_id||asset_id||revision_seq||effective_on||opening_liability_minor||opening_rou_minor FROM fa_lease_contract WHERE org_id=$1 ORDER BY id",
        "SELECT id||version||state_jcs FROM fa_lease_state WHERE org_id=$1 ORDER BY id",
        "SELECT id||payload FROM fin_posting_group WHERE org_id=$1 ORDER BY id",
        "SELECT id||posting_group_id||book_code||occurred_on||idempotency_key FROM fin_journal_entry WHERE org_id=$1 ORDER BY id",
        "SELECT id||entry_id||debit_account_ver_id||credit_account_ver_id||base_amount_minor||nu_amount_minor FROM fin_journal_corr_pair WHERE org_id=$1 ORDER BY id",
        "SELECT id||aggregate_id||idempotency_key||payload FROM sync_outbox WHERE org_id=$1 ORDER BY id",
        "SELECT id||entry_id||side||base_amount_minor||nu_amount_minor||account_version_id FROM fin_journal_line WHERE org_id=$1 ORDER BY id",
        "SELECT entry_id||sealed_at FROM fin_entry_seal WHERE org_id=$1 ORDER BY entry_id",
        "SELECT event_id||payload_jcs FROM sys_outbox WHERE org_id=$1 ORDER BY event_id",
        "SELECT idempotency_key FROM cmd_receipt WHERE org_id=$1 ORDER BY idempotency_key",
    ] {
        data.push(h.rows(sql).await?);
    }
    data.push(h.rows(&format!("SELECT id||'|'||lease_contract_id||'|'||revision_seq||'|'||{ROW} FROM fa_lease_schedule WHERE org_id=$1 ORDER BY id")).await?);
    Ok(jcs_sha256_hex(&data)?)
}
pub(super) const ROW:&str="period_no||'|'||period_start||'|'||period_until||'|'||net_minor||'|'||vat_minor||'|'||rent_expense_minor||'|'||
 opening_liability_minor||'|'||interest_minor||'|'||principal_minor||'|'||closing_liability_minor||'|'||opening_rou_minor||'|'||depreciation_minor||'|'||closing_rou_minor";

/// A new valid installment except for the absent revision parent.
pub fn orphan(org: &OrgId) -> String {
    format!("INSERT INTO fa_lease_schedule(org_id,id,lease_contract_id,revision_seq,period_no,period_start,period_until,net_minor,vat_minor,
 rent_expense_minor,opening_liability_minor,interest_minor,principal_minor,closing_liability_minor,opening_rou_minor,depreciation_minor,closing_rou_minor)
 VALUES('{org}','lsp_01J00000000000000000000191','{LEASE}',99,1,'2026-01-01','2026-02-01',100,22,0,100,0,100,0,100,100,0)")
}
