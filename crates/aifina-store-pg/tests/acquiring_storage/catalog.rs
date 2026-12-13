//! Frozen historical schemas and literal catalog contracts shared by both stores.
use super::{Test, seed::*};
use aifina_core::{OrgId, TenantId};
pub(super) const HISTORIES: [&str; 3] = ["parent_only", "register_only", "before_channels"];
const OTHER_ACCOUNT: &str = "pay_01J00000000000000000000021";
const OLD_BATCH: &str = "pay_01J00000000000000000000014";

pub(super) fn predecessor(
    kind: &str,
    pg: bool,
    baseline: &str,
    org: &OrgId,
    tenant: &TenantId,
) -> Test<String> {
    use std::fmt::Write;
    let snapshot = match (kind, pg) {
        ("parent_only", _) => "",
        ("register_only", true) => include_str!("register_only_pg.sql"),
        ("register_only", false) => include_str!("register_only_sqlite.sql"),
        ("before_channels", true) => include_str!("prior_pg.sql"),
        ("before_channels", false) => include_str!("prior_sqlite.sql"),
        _ => return Err("unknown history".into()),
    };
    let schema = if pg { "public." } else { "" };
    let (before, _) = baseline
        .split_once(&format!(
            "CREATE TABLE IF NOT EXISTS {schema}bnk_acquiring_batch ("
        ))
        .ok_or("batch marker")?;
    let end = baseline
        .find(&format!(
            "CREATE TABLE IF NOT EXISTS {schema}trs_bdds_limit ("
        ))
        .ok_or("after slips")?;
    let mut sql = format!("{before}{snapshot}{}{RUBLE};", &baseline[end..]);
    for (owner, account) in [(org, ACCOUNT), (&OrgId::generate(), OTHER_ACCOUNT)] {
        write!(
            sql,
            "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES('{owner}','{tenant}',1,'Bank','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{{}}');"
        )?;
        sql.push_str(
            &seed(owner)?
                .split_once("INSERT INTO bnk_statement_import")
                .ok_or("missing bank seed")?
                .0
                .replace(ACCOUNT, account),
        );
    }
    if kind == "parent_only" {
        return Ok(sql);
    }
    let (cols, amounts) = if kind == "register_only" {
        ("", "90,10,10,0")
    } else {
        (",refunds_minor", "80,10,10,0,10")
    };
    write!(sql,"INSERT INTO bnk_acquiring_batch(org_id,id,account_id,settlement_date,currency_code,status,gross_minor,net_minor,fee_gross_minor,fee_net_minor,fee_vat_minor{cols}) VALUES('{org}','{OLD_BATCH}','{ACCOUNT}','2026-04-13','RUB','REGISTERED',100,{amounts});
    INSERT INTO bnk_acquiring_slip(org_id,id,batch_id,provider_slip_id,is_sbp,network_id,gross_minor,net_minor,fee_gross_minor,fee_net_minor,fee_vat_minor) VALUES('{org}','pay_01J00000000000000000000017','{OLD_BATCH}','legacy',TRUE,'old',100,90,10,10,0);
    CREATE INDEX legacy_slip_lookup ON bnk_acquiring_slip(org_id,network_id);")?;
    if kind == "before_channels" {
        write!(
            sql,
            "INSERT INTO bnk_acquiring_receipt(org_id,id,account_id,shift_id,closed_on,currency_code,gross_minor,expected_minor,network_id,batch_id) VALUES('{org}','doc_01J00000000000000000000015','{ACCOUNT}','doc_01J00000000000000000000016','2026-04-13','RUB',100,90,'old','{OLD_BATCH}');"
        )?;
    }
    sql.push_str(if pg{
        "CREATE FUNCTION legacy_guard() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'legacy slip' USING ERRCODE='P0001'; END $$;
         CREATE TRIGGER legacy_slip_guard BEFORE UPDATE OF provider_slip_id ON bnk_acquiring_slip FOR EACH ROW EXECUTE FUNCTION legacy_guard();"
    }else{
        "CREATE TRIGGER legacy_slip_guard BEFORE UPDATE OF provider_slip_id ON bnk_acquiring_slip BEGIN SELECT RAISE(ABORT,'legacy slip'); END;"
    });
    Ok(sql)
}

pub(super) fn preserved(kind: &str, org: &OrgId) -> Vec<(String, i64)> {
    let rows = i64::from(kind != "parent_only");
    let receipts = i64::from(kind == "before_channels");
    let (net, refunds) = if receipts == 1 { (80, 10) } else { (90, 0) };
    vec![
        (format!("SELECT count(*) FROM bnk_account WHERE org_id='{org}' AND id='{ACCOUNT}' AND currency_code='RUB'"),1),
        (format!("SELECT count(*) FROM bnk_account WHERE org_id<>'{org}' AND id='{OTHER_ACCOUNT}'"),1),
        (format!("SELECT count(*) FROM bnk_acquiring_batch WHERE org_id='{org}'"),rows),
        (format!("SELECT count(*) FROM bnk_acquiring_slip WHERE org_id='{org}'"),rows),
        (format!("SELECT count(*) FROM bnk_acquiring_receipt WHERE org_id='{org}'"),receipts),
        (format!("SELECT count(*) FROM bnk_acquiring_batch b JOIN bnk_acquiring_slip s ON s.org_id=b.org_id AND s.batch_id=b.id
        WHERE b.org_id='{org}' AND b.id='{OLD_BATCH}' AND b.account_id='{ACCOUNT}' AND b.gross_minor=100 AND b.net_minor={net} AND b.refunds_minor={refunds} AND b.fee_gross_minor=10 AND b.channel_kind IS NULL AND b.status='REGISTERED'
         AND s.id='pay_01J00000000000000000000017' AND s.network_id='old' AND s.provider_slip_id='legacy' AND s.evidence_jcs IS NULL AND s.gross_minor=100 AND s.net_minor=90 AND s.fee_net_minor=10 AND s.fee_vat_minor=0"),rows),
        (format!("SELECT count(*) FROM bnk_acquiring_receipt WHERE org_id='{org}' AND batch_id='{OLD_BATCH}' AND id='doc_01J00000000000000000000015' AND network_id='old' AND gross_minor=100 AND expected_minor=90 AND evidence_jcs IS NULL"),receipts)
    ]
}
pub(super) const TRIGGER_PROBE: &str =
    "UPDATE bnk_acquiring_slip SET provider_slip_id='edited' WHERE provider_slip_id='legacy'";

pub(super) fn keys(table: &str) -> (Vec<&'static str>, Vec<&'static str>) {
    let mut foreign = vec!["core_organization:org_id=id"];
    let mut unique = vec!["org_id,id"];
    match table {
        "bnk_acquiring_batch" => {
            foreign.extend([
                "bnk_account:org_id=org_id,account_id=id",
                "bnk_statement_tx:org_id=org_id,settlement_tx_id=id",
                "fin_journal_entry:org_id=org_id,journal_entry_id=id",
                "fin_journal_entry:org_id=org_id,fee_entry_id=id",
                "ru_vat_invoice:org_id=org_id,fee_upd_invoice_id=id",
            ]);
            unique.extend(["org_id,settlement_tx_id", "org_id,carry_from_id"]);
        }
        "bnk_acquiring_receipt" => {
            foreign.extend([
                "bnk_account:org_id=org_id,account_id=id",
                "bnk_acquiring_batch:org_id=org_id,batch_id=id",
            ]);
            unique.push("org_id,account_id,network_id");
        }
        _ => {
            foreign.extend([
                "bnk_acquiring_batch:org_id=org_id,batch_id=id",
                "bnk_acquiring_receipt:org_id=org_id,receipt_id=id",
                "doc_header:org_id=org_id,fee_document_id=id",
                "tax_filing_unit:org_id=org_id,filing_unit_id=id",
            ]);
            unique.extend([
                "org_id,batch_id,provider_slip_id",
                "org_id,receipt_id",
                "org_id,fee_document_id",
            ]);
        }
    }
    foreign.sort_unstable();
    unique.sort_unstable();
    (foreign, unique)
}

// Each negative changes one invariant from an otherwise valid INSERT.
pub(super) fn inserts(org: &OrgId, history: bool) -> Vec<(String, &'static str)> {
    let mut cases = Vec::new();
    for (i, net, base, vat, code) in [
        (0, 90, 10, 0, "ok"),
        (1, 89, 10, 0, "23514"),
        (2, 90, 9, 0, "23514"),
        (3, 90, 9, 1, "23514"),
    ] {
        let batch=format!("INSERT INTO bnk_acquiring_batch(org_id,id,account_id,settlement_date,currency_code,status,gross_minor,net_minor,fee_gross_minor,fee_net_minor,fee_vat_minor,channel_kind)
        VALUES('{org}','pay_01J0000000000000000000009{i}','{ACCOUNT}','2026-04-13','RUB','REGISTERED',100,{net},10,{base},{vat},'SBP_NSPK_EXEMPT')");
        if code == "ok" && history {
            cases.push((batch.replace(ACCOUNT, OTHER_ACCOUNT), "23503"));
        }
        cases.push((batch, code));
        let slip=format!("INSERT INTO bnk_acquiring_slip(org_id,id,batch_id,provider_slip_id,is_sbp,gross_minor,net_minor,fee_gross_minor,fee_net_minor,fee_vat_minor)
        SELECT org_id,'pay_01J0000000000000000000008{i}',id,'probe{i}',TRUE,100,{net},10,{base},{vat} FROM bnk_acquiring_batch WHERE org_id='{org}' AND id='pay_01J00000000000000000000090'");
        cases.push((slip, code));
    }
    // A refund distinguishes the current payout equation from the register-only CHECK.
    cases.push((format!("INSERT INTO bnk_acquiring_batch(org_id,id,account_id,settlement_date,currency_code,status,gross_minor,net_minor,fee_gross_minor,fee_net_minor,fee_vat_minor,refunds_minor)
        VALUES('{org}','pay_01J00000000000000000000094','{ACCOUNT}','2026-04-13','RUB','REGISTERED',100,80,10,10,0,10)"),"ok"));
    cases
}
