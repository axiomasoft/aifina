//! Portable journal and predecessor data.
use super::{ID, Res, UNIT, sha};
use crate::{journal_fixture::JournalFixture, vat_scenario::fixtures};
use aifina_core::{JournalEntryId, PrefixedUlid, TenantCtx, canonicalize_jcs_string};
use serde_json::json;
use std::fmt::Write;
fn filing(c: &TenantCtx, pg: bool) -> String {
    fixtures::seed_p41_tax_event_history_sql(pg)
        .replace(fixtures::P41_ORG_ID, c.org_id.as_str())
        .replace("ten_01J00000000000000000000001", c.tenant_id.as_str())
        .lines()
        .filter(|l| {
            [
                "tax_jurisdiction",
                "regc_package",
                "tax_pack_install",
                "tax_regime",
                "tax_filing_unit",
            ]
            .iter()
            .any(|t| l.starts_with(&format!("INSERT INTO {t}(")))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Populate a historical return and file using the frozen tax catalog.
pub fn predecessor(c: &TenantCtx, pg: bool) -> String {
    let org = &c.org_id;
    let payload = if pg {
        "decode('616263','hex')"
    } else {
        "X'616263'"
    };
    format!("{} INSERT INTO tax_return_snapshot(org_id,id,filing_unit_id,form_code,reporting_period,status,cel_critical_refusal_count,pack_id,pack_sha256,rule_snapshot_hash,regional_overlays_jcs,engine_version,xsd_sha256,cel_rules_sha256,knowledge_cutoff_at,input_snapshot_jcs,input_snapshot_sha256,exported_stale_pack)
    VALUES('{org}','{ID}','{UNIT}','0710099','2025','READY_FOR_SIGN',0,'tax_01J00000000000000000000411','{h}','{h}','[]','1','{h}','{h}',1,'{{}}','{}',FALSE);
    INSERT INTO tax_return_file(id,org_id,snapshot_id,encoding,content_sha256,payload) VALUES('tax_01J00000000000000000000812','{org}','{ID}','windows-1251','{}',{payload});",filing(c,pg),sha(b"{}"),sha(b"abc"),h="1".repeat(64))
}

/// Read the immutable evidence through both composite identities.
pub const SNAPSHOT: &str = "SELECT s.input_snapshot_jcs,s.input_snapshot_sha256,f.payload,f.content_sha256,f.id FROM tax_return_snapshot s JOIN tax_return_file f ON f.org_id=s.org_id AND f.snapshot_id=s.id WHERE s.org_id=$1 AND s.id=$2 AND s.status='READY_FOR_SIGN' AND s.cel_critical_refusal_count=0";
/// Table names and ordered composite foreign keys.
pub const TABLES: &[&str] = &["tax_return_snapshot", "tax_return_file"];
/// Child table, foreign column, parent and deferral policy.
pub const EDGES: &[(usize, &str, &str, bool)] = &[
    (0, "filing_unit_id", "tax_filing_unit", true),
    (0, "pack_id", "tax_pack_install", true),
    (0, "base_snapshot_id", "tax_return_snapshot", true),
    (1, "snapshot_id", "tax_return_snapshot", true),
];

/// Create the accounting corpus without relying on the statement mapper.
pub fn seed(c: &TenantCtx, pg: bool, full: bool) -> Res<String> {
    let org = &c.org_id;
    let mut profile = json!({"inn":"7701234567","kpp":"770101001","address":"Москва","authority":"7701","okopf":"12300","okfs":"16","surname":"Тест","givenName":"Тест","mandatoryAudit":full,"simplified":!full});
    if full {
        profile["auditor"] =
            json!({"name":"Аудит & Ко","taxId":"7701234567","registrationId":"1027700123456"});
    }
    let settings = canonicalize_jcs_string(&json!({"bfo":profile}))?;
    let mut sql = filing(c, pg);
    writeln!(sql,"UPDATE core_organization SET name='Annual',settings='{settings}',functional_currency='RUB' WHERE id='{org}' AND tenant_account_id='{}';
INSERT INTO tax_period_lock(id,org_id,filing_unit_id,reporting_period,period_start,period_end,lock_status,pack_sha256,rule_snapshot_hash)
VALUES('tax_01J00000000000000000000813','{org}','{UNIT}','2026','2026-01-01','2026-12-31','OPEN','{h}','{h}');",c.tenant_id,h="1".repeat(64))?;
    sql.push_str(&crate::lease_history_scenario::register::prior(org));
    writeln!(sql,"INSERT INTO fa_lease_contract(org_id,id,lease_contract_id,asset_id,currency_code,revision_seq,effective_on,accounting_mode,payment_timing,discount_method,rounding_mode,annual_rate_num,annual_rate_den,opening_rou_minor,opening_liability_minor)
 VALUES('{org}','{lease}','{lease}','ast_01J00000000000000000000190','RUB',1,'2026-12-31','DISCOUNTED','ARREARS','MONTHLY_NOMINAL','HALF_UP',12,100,200304055,200304055);
 INSERT INTO fa_lease_schedule(org_id,id,lease_contract_id,revision_seq,period_no,period_start,period_until,net_minor,vat_minor,rent_expense_minor,opening_liability_minor,interest_minor,principal_minor,closing_liability_minor,opening_rou_minor,depreciation_minor,closing_rou_minor) VALUES
 ('{org}','lsc_01J00000000000000000000815','{lease}',1,1,'2026-12-31','2027-12-31',93008403,0,0,200304055,0,93008403,107295652,200304055,93008403,107295652),
 ('{org}','lsc_01J00000000000000000000816','{lease}',1,2,'2027-12-31','2028-12-31',107295652,0,0,107295652,0,107295652,0,107295652,107295652,0);",lease="lse_01J00000000000000000000814")?;
    let mut versions = std::collections::BTreeMap::new();
    for (year, d, k, amount) in [
        (2024, "51", "80", 100_000_000),
        (2025, "51", "80", 100_000_000),
        (2026, "51", "80", 300_000_000),
        (2026, "60.02", "51", 122_000_000),
        (2026, "68", "76.ВА", 22_000_000),
        (2026, "01.03", "76.07.1", 200_304_055),
        (2026, "01", "83", 10_000_000),
        (2026, "83", "77", 2_000_000),
        (2026, "84", "02.01", 10_000_000),
        (2026, "84", "02.04", 5_000_000),
        (2026, "62", "90", 60_000_000),
        (2026, "84", "63", 3_000_000),
        (2026, "51", "62", 20_000_000),
    ] {
        for code in [d, k] {
            if versions.contains_key(code) {
                continue;
            }
            let account = PrefixedUlid::generate("acc")?;
            let version = PrefixedUlid::generate("acv")?;
            writeln!(sql,"INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES('{org}','{account}',1,'{code}','SHARED','active_passive','RUB','2024-01-01');
 INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at)
 VALUES('{org}','{version}',1,'{account}','{code}','balance','active_passive',TRUE,'{{}}','/','2024-01-01',1);")?;
            versions.insert(code, version.to_string());
        }
        let entry = JournalEntryId::generate();
        let date = format!("{year}-12-31");
        let mut f = JournalFixture::new(
            org.as_str(),
            c.actor_id.as_str(),
            entry.as_str(),
            &date,
            &versions[d],
            &versions[k],
        );
        f.statutory = true;
        f.amount = amount;
        sql.push_str(&f.sql()?.complete());
    }
    for month in 1..=12 {
        writeln!(
            sql,
            "INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) VALUES('{org}','RSBU','2026-{month:02}','OPEN',1,'{}',1) ON CONFLICT(org_id,book_code,period_id) DO NOTHING;",
            c.actor_id
        )?;
    }
    for (old, new) in [("OPEN", "SOFT_CLOSED"), ("SOFT_CLOSED", "HARD_CLOSED")] {
        writeln!(
            sql,
            "UPDATE fin_period_lock SET lock_status='{new}', lock_epoch=lock_epoch+1 WHERE org_id='{org}' AND book_code='RSBU' AND period_id BETWEEN '2026-01' AND '2026-12' AND lock_status='{old}';"
        )?;
    }
    Ok(sql)
}
