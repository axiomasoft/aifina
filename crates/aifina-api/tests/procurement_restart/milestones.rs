use super::*;
use aifina_testkit::vat_scenario::fixtures::{DOC_ADV_2026 as ADV, DOC_SHP_2026 as SALE};
use std::fmt::Write;
const GROSS_SALE: &str = "doc_00000000000000000000000018";
const PARTY: &str = "pty_00000000000000000000000001";
const CONTRACT: &str = "cnt_00000000000000000000000001";
const MODES: [(&str, &str, &str); 3] = [
    ("FZ_275", "SPECIAL_55_IGK_275FZ", "275FZ"),
    ("FZ_223", "BANK_SUPPORT_223FZ", "223FZ"),
    ("FZ_44", "TREASURY_LS_44FZ", "44FZ"),
];
const ROLES: [&str; 3] = [
    "HEAD_CONTRACTOR",
    "SUBCONTRACTOR_BUYER",
    "SUBCONTRACTOR_SUPPLIER",
];
fn uuid(i: usize) -> String {
    format!("01963a80-7c10-7000-8000-{i:012}")
}
pub(super) fn contracts(unit: &str) -> Value {
    let mut map = json!({});
    for i in 1..=9 {
        map[uuid(i)] = json!({"contract":format!("cnt_{i:026}"),"article":ART,"filingUnit":unit,"direction":DIR,
            "profile":{"mode":MODES[(i-1)/3].1,"role":ROLES[(i-1)%3],"articles":{"BANK_FEES":{"articleId":ART},
            "POST_EIS_PROFIT_SWEEP":{"articleId":"art_00000000000000000000000002"}}}});
    }
    map
}
fn award(i: usize) -> Check<Value> {
    let mut v: Value = serde_json::from_str(include_str!(
        "../../../aifina-bridges/fixtures/procurement_award.json"
    ))?;
    let (law, mode, _) = MODES[(i - 1) / 3];
    v["contractUuid"] = json!(uuid(i));
    v["specialAccountNumber"] = json!(ACCOUNT);
    v["bankBic"] = json!("044525225");
    v["lawRegime"] = json!(law);
    v["treasuryAccountMode"] = json!(mode);
    v["role"] = json!(ROLES[(i - 1) % 3]);
    v["bidSecurityKind"] = json!(
        [
            "CASH",
            "INDEPENDENT_GUARANTEE_009",
            "INDEPENDENT_GUARANTEE_008"
        ][(i - 1) % 3]
    );
    Ok(v)
}
fn event(v: &mut Value, kind: &str, suffix: &str) -> Check {
    let producer = v["eventType"]
        .as_str()
        .and_then(|s| s.split_once('.'))
        .ok_or("event type")?
        .0;
    v["eventType"] = json!(format!("{producer}.{suffix}.v1"));
    v["eventKind"] = json!(kind);
    Ok(())
}
pub(super) async fn setup(h: &Host) -> Check<String> {
    let release = fixtures::build_ru_vat_release(h.now)?;
    let seed = fixtures::seed_ru_vat_sql(&context()?.org_id, &release, h.server.is_some())?;
    let mut sql = seed
        .split_once("INSERT INTO fin_account(")
        .ok_or("VAT parents")?
        .0
        .to_owned();
    for i in 1..=9 {
        if i != 1 {
            writeln!(sql,"INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path)
                VALUES('{ORG}','pty_{i:026}',1,'COMPANY','Buyer {i}','buyer {i}','{{}}',TRUE,FALSE,'/');
                INSERT INTO cat_contract(org_id,id,created_at,party_id,contract_number,contract_date,currency,is_active)
                VALUES('{ORG}','cnt_{i:026}',1,'pty_{i:026}','{i}','2026-01-01','RUB',TRUE);")?;
        }
        writeln!(sql,"INSERT INTO ext_identity_link(org_id,id,created_at,external_system,entity_kind,external_id,internal_id)
            VALUES('{ORG}','ext_{i:026}',1,'PROCUREMENT','contract','{}','cnt_{i:026}');",uuid(i))?;
    }
    writeln!(sql,"INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES('{ORG}','{DIR}',1,'Main','main',TRUE,'/');
        INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode)
        VALUES('{ORG}','{ART}',1,'Materials','materials',TRUE,'/',FALSE,'CF_OP','DEDUCTIBLE_100');
        INSERT INTO party_identifier_scheme(id,created_at,scheme_key,validation) VALUES('sch_00000000000000000000000001',1,'ru.inn','') ON CONFLICT(scheme_key) DO NOTHING;
        INSERT INTO party_identifier(id,org_id,created_at,party_id,scheme_id,value,source,valid_from,recorded_at)
        SELECT 'pid_00000000000000000000000001','{ORG}',1,'{PARTY}',id,'7707654321','registry',1,1 FROM party_identifier_scheme WHERE scheme_key='ru.inn';
        INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision,contract_id,party_id) VALUES
        ('{ADV}','{ORG}',1000,'vat_advance_22','AV-1',1000,'{DAY}','POSTED','RUB',366000000,66000000,'manual','{{}}',1000,'operator',1,'{CONTRACT}','{PARTY}'),
        ('{SALE}','{ORG}',1000,'vat_shipment_22','412',1000,'2026-04-15','POSTED','RUB',1000000000,220000000,'manual','{{}}',1000,'operator',1,'{CONTRACT}','{PARTY}'),
        ('{GROSS_SALE}','{ORG}',1000,'vat_shipment_22','418',1000,'2026-04-15','POSTED','RUB',1220000000,220000000,'manual','{{}}',1000,'operator',1,'{CONTRACT}','{PARTY}'),
        ('doc_00000000000000000000000019','{ORG}',1000,'payment','419',1000,'2026-04-19','POSTED','RUB',854000000,0,'manual','{{}}',1000,'operator',1,'{CONTRACT}','{PARTY}');")?;
    h.fixture(&sql).await?;
    // Service WIP is tracked by contract, without SKU or warehouse dimensions.
    let mut management: Value =
        serde_json::from_str(aifina_ledger::domain::coa::MGMT_BASELINE_PROFILE_JCS)?;
    let wip = management["accounts"]
        .as_array_mut()
        .ok_or("management chart")?
        .iter_mut()
        .find(|a| a["code"] == "M.INV")
        .ok_or("work in progress")?;
    wip["subkontoSchema"]["requiredDims"] = json!(["ARTICLE", "DIRECTION"]);
    wip["reportingRole"] = json!("pre_tax_profit");
    let management = aifina_core::canonicalize_jcs_string(&management)?;
    for (tag, profile) in [
        (
            "statutory",
            include_str!("../../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json"),
        ),
        ("management", management.as_str()),
    ] {
        h.send(
            "coa.profile.bootstrap",
            tag,
            json!({"profileJcs":profile,"currency":"RUB","effectiveOn":"2025-01-01"}),
        )
        .await?;
    }
    let accounts: Value = serde_json::from_str(include_str!(
        "../../../aifina-testkit/src/finbridge/settlement_accounts.json"
    ))?;
    h.send(
        "settlement.accounts.configure",
        "configure-accounts",
        json!({"effectiveOn":"2025-01-01","accounts":accounts}),
    )
    .await?;
    h.send("tax.install_pack", "install-catalog", release.request)
        .await?;
    let unit=h.send("tax.provision_filing_unit","provision-unit",json!({"packCode":"pack.ru.vat.2026","preset":"ru_osno_vat_22","period":"2026-Q2","start":"2026-04-01","end":"2026-06-30"})).await?;
    h.count(
        &format!(
            "tax_pack_install WHERE status='ACTIVE' AND content_sha256='{}'",
            release.digest
        ),
        1,
    )
    .await?;
    Ok(unit["aggregateId"].as_str().ok_or("filing unit")?.into())
}
async fn costs(h: &Host, i: usize, n: i64) -> Check {
    let contract = format!("cnt_{i:026}");
    let party = format!("pty_{i:026}");
    let dims = json!({"dimensions":[{"dimTypeCode":"IGK_REF","targetUlid":contract}]});
    h.send(
        "coa.dimension_set.intern",
        &format!("dimensions-{i}-{n}"),
        dims,
    )
    .await?;
    let set=h.one(&format!("SELECT dimension_set_id FROM fin_dimension_set_entry WHERE dim_type_code='IGK_REF' AND target_ulid='{contract}'")).await?;
    let mut entries = vec![];
    let money = |n: i64| json!({"minor":n.to_string(),"currency":"RUB"});
    for (book, dr, cr) in [("RSBU", "20.01", "60.01"), ("MGMT", "M.INV", "M.AP")] {
        let mut lines = vec![];
        for (code, side) in [(dr, "debit"), (cr, "credit")] {
            let version = h
                .one(&format!(
                    "SELECT id FROM fin_account_version WHERE code='{code}'"
                ))
                .await?;
            lines.push(json!({"leg":{"accountVersionId":version,"side":side,"amount":money(n),"baseAmount":money(n),
                "hotSlots":{"articleId":ART,"directionId":DIR,"partyId":party,"contractId":contract},"extraDims":{"IGK_REF":contract}},
                "dimensionSetId":set,"nuAmount":money(if code=="20.01"{n}else{0}),"qtyMicro":"0","pbu18Origin":"pnl_99"}));
        }
        entries.push(json!({"bookCode":book,"lines":lines,"pairs":[{"debitLineNo":1,"creditLineNo":2,"baseAmount":money(n),"nuAmount":money(0)}]}));
    }
    h.send("ledger.post_manual_memo",&format!("cost-{i}-{n}"),json!({"functionalCurrency":"RUB","economicDate":DAY,"docSignedOn":DAY,"occurredOn":DAY,"taxPeriodNu":"2026-Q2","vatPeriod":"2026-Q2","vatSheetKind":"main","reconBridgeCode":"IDENTICAL","entries":entries})).await?;
    Ok(())
}
async fn matrix(h: &Host, app: &Router) -> Check {
    for i in 1..=9 {
        let mut v = award(i)?;
        if i <= 3 {
            let mut bid = award(i)?;
            event(&mut bid, "BID_SECURITY_LOCKED", "bid_security.locked")?;
            h.post(app, &bid, &format!("bid-security-{i}"), 200, "")
                .await?;
        }
        if i == 1 {
            v["receipt"] = json!({"statement":"pay_00000000000000000000000008","document":ADV,"invoice_number":"AV-1"});
        }
        let key = format!("contract-award-{i}");
        let (a, b) = tokio::try_join!(
            h.post(app, &v, &key, 200, ""),
            h.post(app, &v, &key, 200, "")
        )?;
        assert_eq!(a["cmdReceiptId"], b["cmdReceiptId"]);
        assert_ne!(a["idempotencyReplayed"], b["idempotencyReplayed"]);
        assert_eq!(a["data"]["eventKind"], "CONTRACT_AWARDED");
        assert_eq!(a["data"]["entryId"].is_null(), i != 1);
        let digest = jcs_sha256_hex(&v)?;
        let (_, mode, regime) = MODES[(i - 1) / 3];
        let role = ROLES[(i - 1) % 3];
        h.count(&format!("procurement_contract p JOIN procurement_event_log e ON e.org_id=p.org_id AND e.contract_id=p.id
            JOIN tax_pack_install t ON t.org_id=p.org_id AND t.status='ACTIVE' WHERE p.role='{role}' AND p.mode='{mode}' AND p.regime='{regime}'
            AND p.local_contract_id='cnt_{i:026}' AND p.igk_code='{IGK}' AND p.status='ACTIVE_EXECUTION' AND e.digest='{digest}' AND e.result_jcs LIKE '%'||t.content_sha256||'%'"),1).await?;
        let mut changed = v.clone();
        changed["advanceTargetMinor"] = json!("1");
        let (saved, _) = tokio::try_join!(
            h.post(app, &v, &key, 200, ""),
            h.post(app, &changed, &key, 409, MISMATCH)
        )?;
        assert_eq!(saved["cmdReceiptId"], a["cmdReceiptId"]);
        h.post(
            app,
            &changed,
            &format!("changed-{key}"),
            409,
            "aifina.procurement.milestone_conflict",
        )
        .await?;
    }
    assert_eq!(h.rows("SELECT a.code||'/'||b.code||'/'||l.amount_minor||'/'||l.currency FROM procurement_event_log e
        JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.posting_entry_id
        JOIN fin_journal_line l ON l.org_id=s.org_id AND l.entry_id=s.entry_id AND l.side='debit'
        JOIN fin_journal_line r ON r.org_id=s.org_id AND r.entry_id=s.entry_id AND r.side='credit' AND r.amount_minor=l.amount_minor
        JOIN fin_account_version a ON a.id=l.account_version_id AND a.org_id=l.org_id JOIN fin_account_version b ON b.id=r.account_version_id AND b.org_id=r.org_id
        WHERE e.event_kind='BID_SECURITY_LOCKED' ORDER BY e.contract_id").await?,["55.04/51/122000000/RUB","009/000.OB/122000000/RUB","008/000.OB/122000000/RUB"]);
    Ok(())
}
async fn acceptance(h: &Host, id: &str) -> Check<Value> {
    let mut v = award(1)?;
    event(&mut v, "EIS_ACCEPTANCE_SIGNED", "eis_acceptance.signed")?;
    v["effectiveOn"] = json!("2026-04-15");
    let mut draft = aifina_testkit::primary_posting_scenario::draft()?.body;
    let title = draft["renderData"]["sellerTitle"].take();
    let mut doc = draft["document"].take();
    let totals = json!({"net":{"currency":"RUB","minor":"1000000000"},"vat":{"currency":"RUB","minor":"220000000"},"gross":{"currency":"RUB","minor":"1220000000"}});
    doc["header"]["id"] = json!(id);
    doc["header"]["accepted_on"] = json!("2026-04-15");
    doc["header"]["buyer_accept_code"] = json!("1");
    doc["header"]["totals"] = json!(totals);
    doc["lines"][0]["totals"] = totals;
    doc["lines"][0]["price_scaled_11"] = json!("500000000000000000");
    doc["lines"][0]["accepted_qty_scaled_11"] = json!("200000000000");
    doc["lines"][0]["traces"] = json!([]);
    doc["advance_invoices"] = json!([]);
    let bytes = canonicalize_jcs_bytes(&doc)?;
    let blob = h
        .vault
        .put_immutable_blob(
            &context()?.org_id,
            &bytes,
            "application/json",
            "eis-original",
        )
        .await?;
    assert_eq!(
        blob.blob_ref.0,
        format!("vault://sha256/{}", jcs_sha256_hex(&doc)?)
    );
    v["acceptance"] = json!({"document":doc,"title":title,"original":blob.blob_ref});
    Ok(v)
}
pub(super) async fn exercise(h: &Host, app: &Router, denied: &Router) -> Check<Value> {
    let mut v = award(1)?;
    let unsigned = h
        .dispatch(
            context()?,
            adapters::procurement::COMMAND,
            "unsigned-contract",
            v.clone(),
        )
        .await
        .err()
        .ok_or("unsigned command accepted")?;
    assert_eq!(
        (unsigned.status, unsigned.code.as_str()),
        (403, "axioma.auth.permission_denied")
    );
    h.post(
        app,
        &v,
        "invalid-signature",
        401,
        "aifina.auth.unauthenticated",
    )
    .await?;
    h.post(
        denied,
        &v,
        "missing-grant",
        403,
        "aifina.auth.permission_denied",
    )
    .await?;
    v["contractUuid"] = json!(uuid(10));
    h.post(
        app,
        &v,
        "foreign-contract",
        403,
        "axioma.auth.permission_denied",
    )
    .await?;
    v["contractUuid"] = json!(uuid(1));
    v["lawRegime"] = json!("FZ_44");
    h.post(app, &v, "wrong-mode", 422, INVALID).await?;
    matrix(h, app).await?;
    for (i, n) in [(1, 300000001), (1, 399999999), (2, 1234567)] {
        costs(h, i, n).await?;
    }
    let gross = acceptance(h, GROSS_SALE).await?;
    h.post(
        app,
        &gross,
        "gross-basis",
        409,
        "aifina.procurement.milestone_conflict",
    )
    .await?;
    let v = acceptance(h, SALE).await?;
    let mut partial = acceptance(h, SALE).await?;
    partial["acceptance"]["document"]["header"]["buyer_accept_code"] = json!("2");
    h.post(app, &partial, "partial-acceptance", 422, INVALID)
        .await?;
    let mut invalid = acceptance(h, SALE).await?;
    invalid["acceptance"]["title"]["seller"]["inn"] = json!("bad");
    h.post(app, &invalid, "wrong-schema", 422, INVALID).await?;
    h.count(
        "procurement_contract WHERE status='ACTIVE_EXECUTION' AND confirmed_profit_minor=0",
        9,
    )
    .await?;
    h.count("fin_open_item WHERE open_amount_minor=366000000 AND open_vat_minor=66000000 AND status='OPEN'",1).await?;
    h.count("procurement_event_log", 12).await?;
    let (fail, undo) = if h.server.is_some() {
        (
            "ALTER TABLE cmd_receipt ADD CONSTRAINT stop_eis CHECK(idempotency_key NOT LIKE '%accepted-title') NOT VALID",
            "ALTER TABLE cmd_receipt DROP CONSTRAINT stop_eis",
        )
    } else {
        (
            "CREATE TRIGGER stop_eis BEFORE INSERT ON cmd_receipt WHEN NEW.idempotency_key LIKE '%accepted-title' BEGIN SELECT RAISE(ABORT,'late refusal'); END",
            "DROP TRIGGER stop_eis",
        )
    };
    h.fixture(fail).await?;
    h.post(app, &v, "accepted-title", 500, "aifina.tax.storage_error")
        .await?;
    h.fixture(undo).await?;
    h.count("procurement_event_log", 12).await?;
    h.count("ru_vat_advance_clear", 0).await?;
    h.count(
        "fin_open_item WHERE open_amount_minor=366000000 AND open_vat_minor=66000000",
        1,
    )
    .await?;
    h.post(app, &v, "accepted-title", 200, "").await?;
    h.count(
        "fin_open_item WHERE open_amount_minor=854000000 AND status='OPEN'",
        1,
    )
    .await?;
    let amount = json!({"minor":"854000000","currency":"RUB"});
    h.send("settlement.payment.post","final-payment",json!({"documentId":"doc_00000000000000000000000019","partyId":PARTY,"contractId":CONTRACT,
        "directionId":DIR,"articleId":ART,"side":"AR","economicDate":"2026-04-19","occurredOn":"2026-04-19","amount":amount,"buBase":amount,
        "nuBase":amount,"functionalCurrency":"RUB","extraDims":{"IGK_REF":CONTRACT},"rounding":"HALF_UP"})).await?;
    Ok(v)
}
async fn persisted(h: &Host) -> Check {
    h.count(
        "fin_open_item WHERE open_amount_minor<>0 OR open_vat_minor<>0",
        0,
    )
    .await?;
    h.count(
        "procurement_contract WHERE confirmed_profit_minor=300000000 AND status='EIS_ACCEPTED'",
        1,
    )
    .await?;
    h.count("bnk_statement_tx t JOIN procurement_event_log e ON e.org_id=t.org_id AND e.posting_entry_id=t.journal_entry_id
        JOIN fin_entry_seal s ON s.entry_id=t.journal_entry_id AND s.org_id=t.org_id
        JOIN fin_journal_line l ON l.entry_id=s.entry_id AND l.org_id=s.org_id
        JOIN fin_account_version a ON a.id=l.account_version_id AND a.org_id=l.org_id
        WHERE e.event_kind='CONTRACT_AWARDED' AND a.code='55.ИГК' AND l.amount_minor=366000000
        AND l.currency='RUB' AND l.side='debit' AND t.id='pay_00000000000000000000000008'",1).await?;
    h.count(
        "(SELECT DISTINCT digest FROM procurement_event_log) AS events",
        13,
    )
    .await?;
    h.count("ru_vat_purchase_book WHERE kvo_code='22' AND deductible_vat_minor=66000000 AND currency_code='RUB'",1).await?;
    assert_eq!(h.rows("SELECT d.target_ulid||'/'||l.side||'/'||l.amount_minor||'/'||l.nu_amount_minor FROM fin_journal_line l JOIN fin_account_version a ON a.org_id=l.org_id AND a.id=l.account_version_id
        JOIN fin_dimension_set_entry d ON d.org_id=l.org_id AND d.dimension_set_id=l.dimension_set_id AND d.dim_type_code='IGK_REF'
        WHERE a.code='20.01' ORDER BY 1").await?,["cnt_00000000000000000000000001/credit/700000000/700000000",
        "cnt_00000000000000000000000001/debit/300000001/300000001","cnt_00000000000000000000000001/debit/399999999/399999999","cnt_00000000000000000000000002/debit/1234567/1234567"]);
    assert_eq!(h.rows("SELECT s.kvo_code||'/'||i.net_minor||'/'||i.vat_minor||'/'||s.sales_gross_minor||'/'||COALESCE(s.col_11a_advance_sf_line5b,'')
        FROM ru_vat_sales_book s JOIN ru_vat_invoice i ON i.id=s.vat_invoice_id AND i.org_id=s.org_id ORDER BY 1").await?,
        ["01/1000000000/220000000/1220000000/AV-1 от 2026-04-14","02/300000000/66000000/366000000/"] );
    Ok(())
}
pub(super) async fn restart(h: &Host, app: &Router, mut v: Value) -> Check {
    let mut replay = h.post(app, &v, "accepted-title", 200, "").await?;
    assert_eq!(replay["idempotencyReplayed"], true);
    let id = replay["cmdReceiptId"].as_str().ok_or("receipt")?;
    h.count(
        &format!(
            "cmd_receipt WHERE id='{id}' AND payload_sha256='{}'",
            jcs_sha256_hex(&v)?
        ),
        1,
    )
    .await?;
    let blob = serde_json::from_value(replay["data"]["sellerTitle"].take())?;
    let xml = h
        .vault
        .get_blob_stream(&context()?.org_id, &blob, None, None)
        .await?;
    // The title is encoded in Windows-1251. Match the attributes themselves.
    for marker in [
        // ИдГосКон
        b"\xc8\xe4\xc3\xee\xf1\xca\xee\xed=\"00000000000000000001\"".as_slice(),
        // РеквНомерДок
        b"\xd0\xe5\xea\xe2\xcd\xee\xec\xe5\xf0\xc4\xee\xea=\"AV-1\"".as_slice(),
        // РеквДатаДок
        b"\xd0\xe5\xea\xe2\xc4\xe0\xf2\xe0\xc4\xee\xea=\"14.04.2026\"".as_slice(),
        // ВерсФорм
        b"\xc2\xe5\xf0\xf1\xd4\xee\xf0\xec=\"5.03\"".as_slice(),
    ] {
        assert!(xml.windows(marker.len()).any(|s| s == marker), "{marker:?}");
    }
    v["acceptance"]["title"]["number"] = json!("413");
    h.post(app, &v, "accepted-title", 409, MISMATCH).await?;
    persisted(h).await
}
