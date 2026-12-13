//! Populated predecessors and independent settlement controls shared by both seller hosts.
use crate::{
    journal_fixture::{
        CASH_VERSION, JournalFixture, RECEIVABLE_VERSION, cash_and_receivable_accounts,
    },
    license::test_signing_key,
    tax_bundle::Release,
    vat_scenario::fixtures,
};
use aifina_core::{DocumentId, OrgId, canonicalize_jcs_string, jcs_sha256_hex};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{fmt::Write, path::Path};
type Check<T> = Result<T, Box<dyn std::error::Error>>;

/// Both archived catalogs must exist, even when exercising a single host.
pub fn baseline(dir: &Path, pg: bool, usn: bool) -> Check<String> {
    let sha = if usn { "aad0abc2" } else { "69f2a109" };
    let mut ddl = String::new();
    for (dialect, name) in [
        (true, "pg/0003_sdk_baseline_tables_paired_force_rls.sql"),
        (false, "sqlite/0003_sdk_baseline_tables_strict.sql"),
    ] {
        let out = std::process::Command::new("git")
            .args(["show", &format!("{sha}:migrations/{name}")])
            .output()?;
        assert!(
            out.status.success() && !out.stdout.is_empty(),
            "{sha} {name}"
        );
        let file = dir.join(format!("{sha}-{dialect}.sql"));
        std::fs::write(&file, out.stdout)?;
        if dialect == pg {
            ddl = std::fs::read_to_string(file)?;
        }
    }
    assert_eq!(ddl.contains("mkt_seller_report_line"), usn);
    assert!(!ddl.contains("mkt_reward_netting_period"));
    Ok(ddl)
}

/// Ordered child and parent key columns for the settlement graph.
pub fn edges() -> impl Iterator<Item = (&'static str, &'static str, &'static str, &'static str)> {
    include_str!("seller_scenario/edges.txt")
        .lines()
        .map(|line| {
            let mut cols = line.split_ascii_whitespace();
            let mut field = || cols.next().unwrap_or_default();
            (field(), field(), field(), field())
        })
}
/// Cabinet-scoped uniqueness of a monthly VAT rate.
pub const UNIQUE: &str = "(org_id, seller_cabinet_id, upd_period_key, vat_rate_code)";
/// Primary seller.
pub const CAB: &str = "cab_01J00000000000000000000001";
/// Second contract and cabinet in the same organization.
pub const OTHER: &str = "cab_01J00000000000000000000002";
/// External weekly reports and their closing adjustment.
pub const REPORTS: [(&str, &str, i64); 4] = [
    ("retail", "2026-04-10", 84900000),
    ("early", "2026-05-07", 6100000),
    ("late", "2026-05-14", 6100000),
    ("close", "2026-05-31", -15000000),
];
/// Stable source identities.
pub fn id(prefix: &str, i: usize) -> String {
    format!("{prefix}_01J{i:023}")
}

pub use fixtures::build_ru_vat_release as release;
fn cabinet(org: &OrgId, i: usize) -> String {
    let (cab, ctr, vk) = (
        id("cab", i),
        id("ctr", i),
        STANDARD.encode(test_signing_key().verifying_key().as_bytes()),
    );
    format!("INSERT INTO mkt_seller_account(org_id,id,profile,external_cabinet_id,credential_ref,source_verifying_key,contract_id,payer_identifier,fbo_warehouse_id)
        VALUES('{org}','{cab}','WB','c{i}','vault:c','{vk}','{ctr}','9714053621','cst_01J00000000000000000000009');")
}
fn opening(org: &OrgId, doc: &str, entry: &str, archive: bool) -> Check<String> {
    let (day, d, c) = if archive {
        ("2026-01-10", RECEIVABLE_VERSION, CASH_VERSION)
    } else {
        ("2026-01-05", CASH_VERSION, RECEIVABLE_VERSION)
    };
    let mut j = JournalFixture::new(org.as_str(), "operator", entry, day, d, c);
    j.statutory = true;
    j.document = Some(DocumentId::parse(doc)?);
    if !archive {
        j.amount = 2400000000;
    }
    Ok(j.sql()?.complete())
}
/// Historical cabinet owners, held source, bank credit and (on the second baseline) staged and posted reports.
pub fn predecessor(org: &OrgId, usn: bool) -> Check<String> {
    let sha = jcs_sha256_hex(&json!({"report":"archive","minor":"10000"}))?;
    let mut sql=format!("UPDATE core_organization SET country_jurisdiction_id='RU',functional_currency='RUB' WHERE id='{org}';
    INSERT INTO cst_record(org_id,id,entity_key,data_json,created_at,updated_at,is_sandbox) VALUES('{org}','cst_01J00000000000000000000009','warehouse','{{}}',1,1,FALSE);
    INSERT INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref) VALUES('{org}','bnk_01J00000000000000000000001','bank','vault:b');
    INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES('{org}','acc_01J00000000000000000000091','bnk_01J00000000000000000000001','00000000000000000000','000000000','RUB');
    INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end) VALUES('{org}','imp_01J00000000000000000000001','acc_01J00000000000000000000091','{sha}','2026-01-01','2026-04-30');");
    sql += &format!(include_str!("seller_scenario/archive.sql"), org = org);
    for i in 1..=2 {
        let [party, ctr, doc, rpt, line] = ["pty", "ctr", "doc", "rpt", "lin"].map(|k| id(k, i));
        write!(sql,"INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES('{org}','{party}',1,'org','MP','mp','{{}}',TRUE,FALSE,'/');
        INSERT INTO cat_contract(org_id,id,created_at,party_id,contract_number,contract_date,currency,is_active) VALUES('{org}','{ctr}',1,'{party}','MP-{i}','2026-01-01','RUB',TRUE);
        INSERT INTO doc_header(org_id,id,created_at,doc_type,doc_date,economic_date,contract_id,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision) VALUES('{org}','{doc}',1,'SELLER_REPORT',1,'2026-01-10','{ctr}','DRAFT','RUB',10000,0,'IMPORT','{{}}',1);
        INSERT INTO doc_attachment(org_id,id,created_at,document_id,s3_key,sha256,litigation_hold) VALUES('{org}','{}',1,'{doc}','vault://sha256/{sha}','{sha}',TRUE);",id("att",i))?;
        if !usn {
            continue;
        }
        sql += &cabinet(org, i);
        let (status, journal) = if i == 1 {
            sql += &cash_and_receivable_accounts(org.as_str(), "RUB");
            let entry = id("jrn", 1);
            sql += &opening(org, &doc, &entry, true)?;
            ("POSTED", format!("'{entry}'"))
        } else {
            ("INGESTED", "NULL".into())
        };
        let fp = format!("{i:064}");
        let facts = canonicalize_jcs_string(
            &json!({"operation":"SALE","fingerprint":fp,"qtyMicro":"1000000","buyerSegment":"B2C_KVO26","netForPay":{"currency":"RUB","minor":"10000"}}),
        )?;
        let cab = id("cab", i);
        write!(sql,"INSERT INTO mkt_seller_report(org_id,id,seller_cabinet_id,external_report_id,document_id,period_start,period_end,payout_due_on,currency,control_for_pay_minor,bank_payout_minor,calculated_lines_net_minor,reconciliation_delta_minor,posting_status,custody_ref,page_cursor,batch_index,page_acknowledged,complete,journal_entry_id)
        VALUES('{org}','{rpt}','{cab}','archive','{doc}','2026-01-10','2026-01-10','2026-01-10','RUB',10000,10000,10000,0,'{status}','vault://sha256/{sha}','p1',0,TRUE,TRUE,{journal});
        INSERT INTO mkt_seller_report_line(org_id,id,seller_cabinet_id,report_id,line_fingerprint_blake3,op_kind,qty_micro,net_for_pay_minor,economic_facts_jcs) VALUES('{org}','{line}','{cab}','{rpt}','{fp}','SALE',1000000,10000,'{facts}');")?;
    }
    Ok(sql)
}
/// Read the same historical rows and their seal identities across each migration.
pub fn history(org: &OrgId, usn: bool) -> String {
    let mut sql = format!(
        "SELECT a.id||a.sha256||a.s3_key||b.id||b.econ_fp_sha256||d.contract_id AS evidence FROM doc_attachment a JOIN doc_header d ON d.org_id=a.org_id AND d.id=a.document_id JOIN bnk_statement_tx b ON b.org_id=a.org_id AND b.dedup_slot_key='archive' WHERE a.org_id='{org}'"
    );
    if usn {
        sql += &format!(
            " UNION ALL SELECT r.id||r.seller_cabinet_id||r.posting_status||coalesce(s.entry_id,'')||l.id||l.economic_facts_jcs FROM mkt_seller_report r JOIN mkt_seller_report_line l ON l.org_id=r.org_id AND l.report_id=r.id LEFT JOIN fin_entry_seal s ON s.org_id=r.org_id AND s.entry_id=r.journal_entry_id WHERE r.org_id='{org}' AND r.external_report_id='archive'"
        );
    }
    sql + " ORDER BY 1"
}
/// Existing bank import, followed by its confirmed settlement.
pub fn statement(org: &OrgId, entry: &str) -> String {
    format!(
        include_str!("seller_scenario/bank.sql"),
        org = org,
        entry = entry
    )
}

/// Provision only the external trust anchor and currencies, leaving installation to CQRS.
pub fn catalog(org: &OrgId, rel: &Release, pg: bool) -> Check<String> {
    // Publish the manifest key separately from the root, under the package digest.
    let targets: Value = serde_json::from_str(
        rel.request["metadata"]["targets"]
            .as_str()
            .ok_or("targets")?,
    )?;
    let publisher =
        &targets["signed"]["delegations"]["keys"]["ru-test-publisher"]["keyval"]["public"];
    let meta = canonicalize_jcs_string(
        &json!({"publisherVerifyingKeyHex":publisher,"trustedRootJcs":rel.root}),
    )?;
    let sql = fixtures::seed_ru_vat_sql(org, rel, pg)?.replace(
        &canonicalize_jcs_string(&json!({"trustedRootJcs":rel.root}))?,
        &meta,
    );
    Ok(sql
        .split_once(';')
        .ok_or("VAT org boundary")?
        .1
        .split_once("INSERT INTO party_party")
        .ok_or("VAT catalog boundary")?
        .0
        .to_owned())
}
/// Report documents, active chart, fiscal eligibility and unsold stock.
pub fn sources(org: &OrgId, usn: bool) -> Check<String> {
    let mut sql = String::new();
    if usn {
        let doc = id("doc", 8);
        let settings = canonicalize_jcs_string(
            &json!({"taxRegimeCode":"USN_15","headcount":1,"residualAssets":{"currency":"RUB","minor":"0"}}),
        )?;
        write!(sql,"UPDATE core_organization SET settings='{settings}' WHERE id='{org}';
        INSERT INTO doc_header(id,org_id,created_at,doc_type,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision) VALUES ('{doc}','{org}',1000,'cash_receipt',1000,'2026-01-05','DRAFT','RUB',2400000000,0,'manual','{{}}',1);
        UPDATE doc_header SET number='{doc}',posted_at=1000,posted_by='operator',status='POSTED' WHERE org_id='{org}' AND id='{doc}';")?;
        sql += &opening(org, &doc, &id("jrn", 8), false)?;
    } else {
        sql += &cabinet(org, 1);
        sql += &cabinet(org, 2);
    }
    sql += &format!(
        include_str!("seller_scenario/sources.sql"),
        org = org,
        usn = usn
    );
    Ok(sql)
}
/// Settled supplier costs existing when the three items were sold.
pub fn paid_lots(org: &OrgId, unit: &str) -> Check<String> {
    Ok(format!(
        include_str!("seller_scenario/paid.sql"),
        org = org,
        unit = unit
    ))
}

fn query(sql: &str, org: &OrgId, pg: bool) -> String {
    let receipts = ["local_cmd_receipt", "cmd_receipt"][usize::from(pg)];
    sql.replace("{receipts}", receipts)
        .replace("{org}", org.as_str())
        .replace("{doc}", &id("doc", 10))
        .replace("{CAB}", CAB)
}
/// A failed sale cannot leave any receipt, stock, accounting, tax or settlement evidence.
pub fn rollback(org: &OrgId, pg: bool) -> String {
    query(include_str!("seller_scenario/rollback.sql"), org, pg)
}
/// Compare business values, posting sequence, tag multiplicity and durable source links.
pub fn snapshot_sql(org: &OrgId, pg: bool) -> String {
    query(include_str!("seller_scenario/snapshot.sql"), org, pg).replace("{facts}", &evidence(org))
}
/// Sealed correspondences and VAT allocations, including multiplicity.
pub fn evidence(org: &OrgId) -> String {
    query(include_str!("seller_scenario/evidence.sql"), org, false)
}
/// Independent line and register expectations for the two tax regimes.
pub fn verify(rows: &[String], usn: bool, linked: bool) -> Check<()> {
    let amounts = if usn {
        include_str!("seller_scenario/usn.txt")
    } else {
        include_str!("seller_scenario/osno.txt")
    };
    let mut expected = amounts.lines().collect::<Vec<_>>();
    if linked {
        expected.extend(include_str!("seller_scenario/settled.txt").lines());
    } else {
        expected.extend(["links:0", "events:1"]);
    }
    expected.sort_unstable();
    assert_eq!(rows, expected, "USN={usn}, linked={linked}");
    Ok(())
}
