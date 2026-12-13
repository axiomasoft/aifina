//! Historical catalog and immutable primary sources for both engines.
use super::cases::*;
use aifina_core::*;
use aifina_testkit::{journal_fixture::JournalFixture, period_scenario::tax_pack_seed::*};
use serde_json::json;
use std::fmt::Write;

pub(super) const TABLES: [&str; 11] = [
    "inv_short_position",
    "inv_short_position_cover",
    "inv_unbilled_receipt_link",
    "inv_cost_adjustment_allocation",
    "inv_movement_sequence",
    "inv_stocktake",
    "inv_stocktake_line",
    "inv_sscc_container",
    "inv_marking_unit",
    "inv_customs_batch",
    "inv_rnpt_report_entry",
];
pub(super) const BASES: [&str; 2] = ["12ea1318", "aa757b40"];
pub(super) fn baseline(sha: &str, pg: bool) -> Check<String> {
    let dir = tempfile::tempdir()?;
    let mut selected = String::new();
    for (server, file) in [
        (true, "pg/0003_sdk_baseline_tables_paired_force_rls.sql"),
        (false, "sqlite/0003_sdk_baseline_tables_strict.sql"),
    ] {
        let blob = std::process::Command::new("git")
            .args(["show", &format!("{sha}:migrations/{file}")])
            .output()?;
        assert!(blob.status.success(), "{sha} {file}");
        let path = dir.path().join(file.replace('/', "-"));
        std::fs::write(&path, blob.stdout)?;
        let ddl = std::fs::read_to_string(path)?;
        assert!(ddl.contains("inv_cost_lot_state") && !ddl.contains("inv_marking_unit"));
        assert_eq!(ddl.contains("inv_short_position"), sha == BASES[1]);
        if server == pg {
            selected = ddl;
        }
    }
    Ok(selected)
}
pub(super) fn seed(c: &TenantCtx, peer: bool, sha: &str) -> Check<String> {
    let org = &c.org_id;
    let tenant = &c.tenant_id;
    let actor = &c.actor_id;
    let wh = id("whs", if peer { 2 } else { 1 });
    let sku = id("sku", 1);
    let marked = id("sku", 2);
    let item = id("itm", 1);
    let account = id("acc", 1);
    let task_key = hex::encode(
        aifina_testkit::license::test_signing_key()
            .verifying_key()
            .as_bytes(),
    );
    let policy = canonicalize_jcs_string(
        &json!({"inventory":{"orderBased":true,"shortUnitCost":{"minor":"100","currency":"RUB"}},
        "traceability":{"skus":{&marked:{"marked":true,"customs":true,"channel":"OZON_FBS"}},
        "taxProfiles":{"2026-01-01":"OSNO","2026-04-01":"USN_VAT_5","2026-07-01":"EXEMPT_145"},
        "confirmationKeys":{CONFIRM:task_key}}}),
    )?;
    let mut sql=format!("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES('{org}','{tenant}',1,'Trade','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{policy}');
    INSERT INTO cst_record(org_id,id,entity_key,data_json,is_sandbox,created_at,updated_at) VALUES
    ('{org}','{wh}','warehouse','{{}}',FALSE,1,1),('{org}','{item}','item','{{}}',FALSE,1,1),
    ('{org}','{sku}','item_variant','{{\"itemId\":\"{item}\"}}',FALSE,1,1),
    ('{org}','{marked}','item_variant','{{\"itemId\":\"{item}\"}}',FALSE,1,1);");
    for (i, user) in [(1, actor.to_string()), (2, id("usr", 2)), (3, id("usr", 3))] {
        writeln!(
            sql,
            "INSERT INTO core_membership(org_id,id,created_at,user_id,role) VALUES('{org}','{}',1,'{user}','owner');",
            id("mem", i)
        )?;
    }
    for (n, code) in [
        "41.01",
        "60.неотф",
        "M.INV",
        "M.AP",
        "90.02.1",
        "M.COGS",
        "94",
        "M.OPEX",
        "60.01",
        "91.02",
        "19.03",
        "M.VAT_REC",
    ]
    .iter()
    .enumerate()
    {
        let rsbu = !code.starts_with("M.");
        let book = if rsbu { "RSBU" } else { "MGMT" };
        let a = id("acc", n + 1);
        let v = id("acv", n + 1);
        writeln!(sql,"INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES('{org}','{a}',1,'{code}','{book}','active','RUB','2020-01-01');
        INSERT INTO fin_account_version(org_id,id,account_id,code,created_at,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at,is_tax_tracked_nu) VALUES('{org}','{v}','{a}','{code}',1,'balance','active',TRUE,'{{}}','/','2020-01-01',1,{rsbu});")?;
    }
    for (i, qty, net) in DOCS {
        let doc = id("doc", i);
        let line = id("lin", i);
        let product = if i >= 20 { &marked } else { &sku };
        let kind = if i == 14 {
            "LANDED_COST_DELTA"
        } else {
            "STOCK"
        };
        let date = date(i);
        writeln!(sql,"INSERT INTO doc_header(org_id,id,created_at,doc_type,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision) VALUES('{org}','{doc}',1,'{kind}',1,'{date}','DRAFT','RUB',{net},0,'UI','{{}}',1);
        INSERT INTO doc_line(org_id,id,document_id,line_no,created_at,product_ref,qty_scaled11,price_minor,amount_minor,tax_amount_minor,ext) VALUES('{org}','{line}','{doc}',1,1,'{product}','{qty}00000000000',{net},{net},0,'{{}}');
        UPDATE doc_header SET number=id,status='POSTED',posted_at=1,posted_by='{actor}' WHERE org_id='{org}' AND id='{doc}';")?;
    }
    let root = id("stk", 1);
    let inbound = id("mov", 1);
    let sale = id("mov", 2);
    let receipt = id("doc", 1);
    let dims = format!("'{org}','{item}','{sku}','{wh}','OWN'");
    writeln!(sql,"INSERT INTO inv_stock_movement(org_id,item_id,item_variant_id,warehouse_id,custody,id,basis_id,qty_micro) VALUES({dims},'{inbound}','{receipt}',1000000),({dims},'{sale}','{}',-1000000);
    INSERT INTO inv_cost_lot_state(org_id,item_id,item_variant_id,warehouse_id,custody,id,account_id,currency,method,movement_id,root_lot_id,lot_seq,orig_acquisition_date,orig_qty_micro,orig_cost_minor,orig_reserve_minor,remaining_qty_micro,remaining_cost_minor,remaining_reserve_minor)
    VALUES({dims},'{root}','{account}','RUB','FIFO','{inbound}','{root}',1,'2026-01-01',1000000,100,0,0,0,0);
    INSERT INTO inv_cost_consumption(org_id,id,movement_id,lot_id,take_qty_micro,cost_minor,reserve_minor) VALUES('{org}','{}','{sale}','{root}',1000000,100,0);",id("doc",2),id("con",1))?;
    if sha == BASES[1] {
        writeln!(
            sql,
            "INSERT INTO inv_unbilled_receipt_link(org_id,id,order_id,cost_lot_id,account_id,currency,provisional_minor) VALUES('{org}','{}','{receipt}','{root}','{account}','RUB',100);",
            id("lnk", 1)
        )?;
    }
    for (n, d, k) in [(1, 3, 4), (2, 6, 3)] {
        let entry = JournalEntryId::generate();
        let (debit, credit) = (id("acv", d), id("acv", k));
        let mut fixture = JournalFixture::new(
            org.as_str(),
            actor.as_str(),
            entry.as_str(),
            date(n),
            &debit,
            &credit,
        );
        fixture.document = Some(DocumentId::parse(&id("doc", n))?);
        fixture.amount = 100;
        sql.push_str(&fixture.sql()?.complete());
    }
    Ok(sql)
}
pub(super) fn valuation(c: &TenantCtx) -> Check<String> {
    let policy = canonicalize_jcs_string(
        &json!({"materiality":{"currency":"RUB","minor":"100000"},"simplified":true,"vatReceiptCutoffDay":25,"vatDeductionYears":3,"art54ClaimYears":3,"packSha256":TEST_PACK_SHA256,"ruleSnapshotHash":TEST_POLICY_SNAPSHOT_HASH,
        "roles":{"operatingExpenseCode":"90.02.1","operatingIncomeCode":"90.01.1","pnlExpenseCode":"91.02","pnlIncomeCode":"91.01","equityExpenseCode":"84.01","equityIncomeCode":"84.01","vatInputCode":"19.03","vatOutputCode":"68.02","payableCode":"60.01","receivableCode":"62.01","mgmtExpenseCode":"M.COGS","mgmtIncomeCode":"M.REV","mgmtPayableCode":"M.AP","mgmtReceivableCode":"M.AR","mgmtVatInputCode":"M.VAT_REC","mgmtVatOutputCode":"M.VAT_PAY"}}),
    )?;
    Ok(format!(
        "{} INSERT INTO fin_statutory_policy_version(org_id,id,valid_from,recorded_at,policy_jcs) VALUES('{}','{}','2020-01-01',1,'{policy}');",
        seed_tax_pack_sql(),
        c.org_id,
        id("pol", 1)
    ))
}
pub(super) const HISTORY: &str = "SELECT g.payload FROM fin_posting_group g JOIN fin_entry_seal e ON e.org_id=g.org_id AND e.entry_id=g.entry_id JOIN inv_cost_lot_state l ON l.org_id=g.org_id JOIN inv_cost_consumption x ON x.org_id=l.org_id AND x.lot_id=l.id WHERE l.lot_seq=1 AND l.remaining_qty_micro=0 AND l.orig_cost_minor=x.cost_minor AND g.sequence<=2 ORDER BY g.org_id,g.sequence";
pub(super) fn checks(org: &OrgId, sha: &str, pg: bool) -> Vec<(String, i64)> {
    let receipts = if pg {
        "cmd_receipt WHERE status='COMPLETED' AND status_code BETWEEN 200 AND 299"
    } else {
        "local_cmd_receipt WHERE TRUE"
    };
    let sku = id("sku", 1);
    let links = if sha == BASES[1] { 6 } else { 5 };
    let mut list = vec![
        (
            format!(
                "count(*) FROM {receipts} AND command_type LIKE 'inventory.%' AND org_id='{org}'"
            ),
            if pg { 19 } else { 18 },
        ),
        (
            format!(
                "count(*) FROM inv_availability_slot WHERE org_id='{org}' AND item_variant_id='{sku}'"
            ),
            16,
        ),
        (
            format!(
                "count(*) FROM inv_cost_lot_state WHERE org_id='{org}' AND item_variant_id='{sku}' AND remaining_qty_micro=15000000 AND remaining_cost_minor=1500 AND orig_qty_micro=20000000"
            ),
            1,
        ),
    ];
    for (sql, expected) in [
        (
            "count(*) FROM inv_short_position WHERE status='COVERED' AND open_qty_micro=0 AND open_provisional_minor=0 AND org_id=",
            2,
        ),
        (
            "count(*) FROM inv_short_position_cover c JOIN inv_cost_lot_state l ON l.org_id=c.org_id AND l.id=c.cost_lot_id AND l.id=c.root_lot_id JOIN fin_entry_seal e ON e.org_id=c.org_id AND e.entry_id=c.posting_entry_id WHERE c.actual_minor=c.released_minor+c.delta_minor AND l.remaining_qty_micro=0 AND c.currency='RUB' AND c.org_id=",
            3,
        ),
        (
            "sum(actual_minor) FROM inv_short_position_cover WHERE org_id=",
            440,
        ),
        (
            "sum(released_minor) FROM inv_short_position_cover WHERE org_id=",
            400,
        ),
        (
            "count(DISTINCT root_lot_id) FROM inv_short_position_cover WHERE org_id=",
            2,
        ),
        (
            "count(*) FROM inv_unbilled_receipt_link WHERE invoice_id IS NULL AND org_id=",
            links,
        ),
        (
            "count(*) FROM inv_cost_adjustment_allocation a JOIN inv_cost_consumption c ON c.org_id=a.org_id AND a.consumption_id=c.id AND a.cost_lot_id=c.lot_id JOIN fin_journal_line l ON l.org_id=a.org_id AND l.entry_id=a.posting_entry_id AND l.line_no=a.posting_line_no WHERE a.terminal_type='SOLD_AT_PERIOD' AND a.delta_minor=30 AND l.amount_minor=30 AND l.currency='RUB' AND a.org_id=",
            1,
        ),
        (
            "count(*) FROM inv_movement_sequence WHERE seq BETWEEN 1 AND 13 AND org_id=",
            13,
        ),
        (
            "count(*) FROM inv_stocktake t JOIN inv_stocktake_line l ON t.org_id=l.org_id AND l.stocktake_id=t.id JOIN fin_entry_seal e ON e.org_id=t.org_id AND e.entry_id=t.posting_entry_id WHERE t.status='CLOSED' AND t.quorum=2 AND t.approver_membership_id<>l.recorder_membership_id AND l.book_qty_micro=20000000 AND l.raw_qty_micro=18000000 AND l.adjusted_qty_micro=19000000 AND l.variance_qty_micro=-1000000 AND t.org_id=",
            1,
        ),
        (
            "count(*) FROM fin_journal_line l JOIN fin_account_version v ON l.org_id=v.org_id AND l.account_version_id=v.id WHERE v.code='94' AND l.side='debit' AND l.amount_minor=100 AND l.currency='RUB' AND l.org_id=",
            1,
        ),
        ("count(*) FROM fin_entry_seal WHERE org_id=", 36),
        ("count(*) FROM inv_sscc_container WHERE org_id=", 3),
        (
            "count(*) FROM inv_marking_unit u JOIN inv_sscc_container b ON u.org_id=b.org_id AND b.id=u.container_id WHERE b.sscc='000000000000000024' AND u.kiz_state='IN_STOCK' AND u.org_id=",
            10,
        ),
        (
            "count(*) FROM inv_marking_unit WHERE kiz_state='WITHDRAWN_SOLD' AND container_id IS NULL AND org_id=",
            10,
        ),
        (
            "count(*) FROM inv_cost_lot_state l JOIN inv_customs_batch b ON b.org_id=l.org_id AND b.root_lot_id=l.id WHERE l.remaining_qty_micro=10000000 AND l.remaining_cost_minor=1000 AND l.trace_ref=b.rnpt AND l.org_id=",
            1,
        ),
        ("count(*) FROM inv_rnpt_report_entry WHERE org_id=", 2),
        (
            "count(*) FROM inv_rnpt_report_entry r JOIN inv_customs_batch b ON r.org_id=b.org_id AND r.batch_id=b.id JOIN doc_header d ON d.org_id=r.org_id AND r.document_id=d.id WHERE r.basis_operation_id=d.id AND b.ex_vat_minor=2001 AND b.currency='RUB' AND b.rnpt='00000001/000002/0000003/0004' AND ((d.economic_date='2026-03-31' AND r.destination='VAT_SECTION_8' AND r.ex_vat_minor=2001 AND r.qty_micro=20000000) OR (d.economic_date='2026-04-01' AND r.destination='VAT_SECTION_9' AND r.ex_vat_minor=1001 AND r.qty_micro=10000000)) AND r.org_id=",
            2,
        ),
        (
            "count(*) FROM sys_outbox WHERE topic='StockAtpChangedEvent' AND org_id=",
            13,
        ),
        (
            "count(*) FROM sys_outbox WHERE topic IN ('SellerHandoff','SellerWithdrawalTask','WithdrawalConfirmed','StockPackingAccepted') AND payload_jcs NOT LIKE '%92sig%' AND org_id=",
            4,
        ),
    ] {
        list.push((format!("{sql}'{org}'"), expected));
    }
    list.into_iter()
        .map(|(sql, n)| (format!("SELECT CAST((SELECT {sql}) AS BIGINT)"), n))
        .collect()
}

pub(super) const OPEN_COUNT:&str="SELECT count(*) FROM inv_stocktake t WHERE t.org_id=$1 AND t.status='OPEN' AND t.posting_entry_id IS NULL
    AND NOT EXISTS(SELECT 1 FROM inv_stock_movement m WHERE m.org_id=t.org_id AND m.basis_id=t.id)
    AND NOT EXISTS(SELECT 1 FROM fin_journal_line l JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id WHERE l.org_id=t.org_id AND v.code='94')";
