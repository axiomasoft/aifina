use super::*;
use crate::adapters::tax::transaction::Transaction;
use crate::engines::ports::{AdvanceSfLink, RuVatInvoiceKind, RuVatPackConfig, RuVatSheetKind};
use crate::engines::vat::advance_book_planner::{
    AdvanceClearBookInput, AdvanceOpenBookInput, plan_advance_open_books, plan_shipment_books,
};
use crate::engines::vat::vat_books_1137_service::{FourDateCutoffInput, VatBooks1137Service};
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, JournalEntryId, Money, OrgId,
    PartyId, SessionId, TaxId, TenantCtx, TenantId,
};
use aifina_docs::model::PrimaryDocument;
use aifina_docs::posting::{CreditMode, PrimaryDocRecorder, ReceiptPolicy, ReceiptVat};
use aifina_ledger::domain::settlement::TaxPeriodLockState;
use aifina_render::{BlueEsigStamp, PdfaProfile};
use encoding_rs::WINDOWS_1251;
use rusqlite::{Connection, params};
use serde_json::json;

fn bdate(y: i16, m: i8, d: i8) -> BusinessDate {
    BusinessDate::new(y, m, d).expect("valid BusinessDate")
}

fn load_ru_vat_pack() -> RuVatPackConfig {
    let a = |p| String::from_utf8(crate::engines::load_pack_asset(p).expect(p)).expect(p);
    RuVatPackConfig::from_atcp_json(
        &a("rules/rules.json"),
        &a("catalogs/vat_kvo_and_kkt1199.json"),
        &a("coa_profile.json"),
    )
    .expect("valid bundled RU VAT pack")
}

fn setup_e2e_07(pack: &RuVatPackConfig) -> (Connection, TenantCtx, TaxId, PartyId, TaxId) {
    let db = Connection::open_in_memory().expect("sqlite");
    db.execute_batch("PRAGMA foreign_keys = ON;").expect("fk");
    db.execute_batch(include_str!(
        "../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
    ))
    .expect("ddl");
    db.execute_batch(include_str!("../../../sql/sys_outbox.sql"))
        .expect("outbox");
    let ctx = TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "standalone_owner".into(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        correlation_id: CommandReceiptId::generate(),
        policy_epoch: 1,
        staff_epoch: 1,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let [pkg, jur, pki, reg, fu, ev] = std::array::from_fn(|_| TaxId::generate());
    let pty = PartyId::generate();
    let (org, ten, sha) = (ctx.org_id.as_str(), ctx.tenant_id.as_str(), "a".repeat(64));
    db.execute_batch(&format!(
        "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES('{org}','{ten}',1,'ООО Поставщик','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{{}}');
        INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) VALUES('{org}','REGISTER','2026-03','OPEN',1,'fixture',0);
        INSERT INTO party_party(id,org_id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES('{pty}','{org}',1,'LEGAL_ENTITY','ООО Покупатель','ооо покупатель','{{}}',1,0,'/');
        INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) VALUES('{pkg}',1,'2026.1.0','stable','global',2,'{{}}','{sha}','federal_base');
        INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from) VALUES('{jur}','RU','COUNTRY','Russia','RUB','2020-01-01');
        INSERT INTO tax_pack_install(id,tenant_id,org_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,status,installed_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,trust_state_jcs) VALUES('{pki}','{ten}','{org}','pack.ru.vat.2026','{jur}','2026.1.0','{sha}','fixture','ACTIVE',1,'{pkg}','{{}}','{{}}',X'504B','{{}}');
        INSERT INTO tax_regime(id,org_id,created_at,code,name_i18n,payer_kinds,compatible_with,pack_install_id,jurisdiction_id,name,tax_family,accounting_basis,deduction_mode,filing_cadence,valid_from,recorded_at_ms,config_json) VALUES('{reg}','{org}',1,'ru_osno','{{}}','[]','[]','{pki}','{jur}','OSNO','INDIRECT_VAT_GST','ACCRUAL','FULL_CREDIT','QUARTERLY','2020-01-01',1,'{{}}');
        INSERT INTO tax_filing_unit(id,tenant_id,org_id,jurisdiction_id,regime_id,reporting_currency,reporting_exponent,effective_from,recorded_at_ms,coa_profile_ref) VALUES('{fu}','{ten}','{org}','{jur}','{reg}','RUB',2,'2020-01-01',1,'rsbu_94n');
        INSERT INTO tax_event(id,tenant_id,org_id,filing_unit_id,idempotency_key,source_doc_type,source_doc_id,event_status,economic_date,tax_point_date,reporting_period,recorded_at_ms,pack_semver,pack_sha256,rule_snapshot_hash,currency_code,currency_exponent,fx_rate_num,fx_rate_den,supply_jurisdiction_id,taxability_reason,reporting_basis_minor,context_snapshot_jcs) VALUES('{ev}','{ten}','{org}','{fu}','e2e07-adv','ADVANCE','doc_01J00000000000000000000011','COMMITTED','2026-02-15','2026-02-15','2026-Q1',1,'2026.1.0','{sha}','{sha}','RUB',2,1,1,'{jur}','TAXABLE',12200000,'{{}}');"
    )).expect("seed org/tax");
    db.execute_batch(
        &include_str!("../../../../../crates/aifina-testkit/fixtures/primary_document/seed.sql")
            .replace("{org}", org),
    )
    .expect("seed");
    db.execute("INSERT INTO doc_header(org_id,id,created_at,doc_type,status,number,posted_at,posted_by,economic_date,doc_date,direction_id,currency,total_minor,total_tax_minor,origin,ext,draft_revision) VALUES(?1,'doc_01J00000000000000000000011',0,'ADVANCE','POSTED','АСЧФ-07',1,'fixture','2026-02-15',0,'dir_00000000000000000000000006','RUB',12200000,2200000,'NATIVE','{}',1)", params![org]).expect("adv header");

    let open = plan_advance_open_books(
        pack,
        AdvanceOpenBookInput {
            org_id: ctx.org_id.clone(),
            filing_unit_id: fu.clone(),
            tax_event_id: ev.clone(),
            buyer_party_id: pty.clone(),
            source_entry_id: JournalEntryId::generate(),
            invoice_kind: RuVatInvoiceKind::AdvanceAschf,
            number: "АСЧФ-07".into(),
            invoice_date: bdate(2026, 2, 15),
            orig_vat_invoice_id: None,
            open_item_id: None,
            gross: Money::new(12_200_000, CurrencyCode::RUB).expect("g"),
            vat: Money::new(2_200_000, CurrencyCode::RUB).expect("v"),
            vat_rate_code: "22/122".into(),
            kvo_code: "02".into(),
            allocation_key: "e2e07:adv".into(),
            ip_ogrnip: None,
            ip_ogrnip_date: None,
            now_ms: 1_800_000_000_000,
        },
    )
    .expect("plan open");
    let inv = &open.invoice;
    db.execute(
        "INSERT INTO ru_vat_invoice(id,org_id,tax_event_id,direction,invoice_kind,number,invoice_date,correction_no,counterparty_id,currency_code,net_minor,vat_minor,gross_minor,no_partial_split,created_at_ms) VALUES(?1,?2,?3,'ISSUED','ADVANCE_ASCHF',?4,?5,0,?6,'RUB',?7,?8,?9,0,?10)",
        params![inv.id.as_str(), org, ev.as_str(), &inv.number, inv.invoice_date.to_string(), pty.as_str(), inv.net.minor, inv.vat.minor, inv.gross.minor, inv.created_at_ms],
    ).expect("persist adv invoice");
    (db, ctx, fu, pty, open.invoice.id)
}

#[tokio::test]
async fn e2e_07_advance_12200000_line_5b_rnpt_books_11a_7a_and_render_saved() {
    const DOC_ID: &str = "doc_01J00000000000000000000007";
    const RNPT: &str = "00000001/000002/0000003/0004";
    const FILE_ID: &str = "ON_NSCHFDOPPR_7707083893_7708004723_20260330_00000007";
    const SIG: &[u8] = b"E2E07-CADES-DETACHED-SIG-12200000";

    let pack = load_ru_vat_pack();
    let (db, ctx, fu, pty, adv_id) = setup_e2e_07(&pack);
    let raw = r#"{"document":{"header":{"id":"doc_01J00000000000000000000007","kind":"UPD_503","economic_date":"2026-03-30","doc_signed_on":"2026-03-30","edo_received_on":null,"accepted_on":null,"buyer_accept_code":null,"minor_exponent":2,"totals":{"net":{"currency":"RUB","minor":"10000000"},"vat":{"currency":"RUB","minor":"2200000"},"gross":{"currency":"RUB","minor":"12200000"}}},"lines":[{"id":"lin_01J00000000000000000000008","qty_scaled_11":"1000000000000","price_scaled_11":"1000000000000000","accepted_qty_scaled_11":null,"vat_rate":{"num":22,"den":100},"rounding":"HALF_UP","totals":{"net":{"currency":"RUB","minor":"10000000"},"vat":{"currency":"RUB","minor":"2200000"},"gross":{"currency":"RUB","minor":"12200000"}},"traces":[{"id":"trc_01J00000000000000000000009","code":"00000001/000002/0000003/0004"}]}],"advance_invoices":[{"id":"lnk_01J00000000000000000000010","advance_invoice_id":"doc_01J00000000000000000000011","invoice_number":"АСЧФ-07","invoice_date":"2026-02-15"}]},"directionId":"dir_00000000000000000000000006","renderData":{"sellerTitle":{"fileId":"ON_NSCHFDOPPR_7707083893_7708004723_20260330_00000007","number":"УПД-07","time":"12.00.00","seller":{"name":"ООО Поставщик","inn":"7707083893"},"buyer":{"name":"ООО Покупатель","inn":"7708004723"},"signerSurname":"Иванов","signerName":"Иван","payment":{"number":"ПП-101","date":"2026-02-14"}}}}"#;
    let mut payload: Value = serde_json::from_str(raw).expect("json");
    payload["renderData"]["signature"] = json!(STANDARD.encode(SIG));

    db.execute_batch("BEGIN IMMEDIATE;").expect("tx");
    use crate::adapters::tax::command;
    use aifina_docs::storage::{CREATE, PRINT};
    let now = 1_800_000_000_000;
    let created = command(&db, &ctx, CREATE, &payload, "e2e07-create-0001", now).expect("save");
    db.execute_batch("COMMIT;").expect("commit");
    assert_eq!(
        serde_json::from_str::<Value>(&created).expect("rc")["aggregateId"],
        DOC_ID
    );

    let mut store = Transaction(&db);
    let page = query(&mut store, &ctx, PRINT, Some(DOC_ID), now)
        .await
        .expect("query");
    let doc: PrimaryDocument = serde_json::from_value(page.data["document"].clone()).expect("doc");
    assert_eq!(doc.header.totals.gross.minor, 12_200_000);
    assert_eq!(doc.lines[0].traces[0].code, RNPT);

    // 1. Validated CP1251 XML via `RuXmlProvider::build_attachment` carries 5б АСЧФ + РНПТ.
    let att = RuXmlProvider
        .build_attachment(&doc, Form::Upd, &page.data["renderData"])
        .expect("att")
        .expect("xml");
    assert_eq!(att.filename, format!("{FILE_ID}.xml"));
    let (xml, _, err) = WINDOWS_1251.decode(&att.bytes);
    assert!(!err);
    for n in [
        r#"РеквНаимДок="АСЧФ""#,
        r#"РеквНомерДок="АСЧФ-07""#,
        r#"РеквДатаДок="15.02.2026""#,
        r#"НомТовПрослеж="00000001/000002/0000003/0004""#,
        r#"КолВЕдПрослеж="10""#,
        r#"СтТовБезНДСПрослеж="100000.00""#,
        r#"СтТовБезНДС="100000.00""#,
        r#"СтТовУчНал="122000.00""#,
        "<СумНал>22000.00</СумНал>",
    ] {
        assert!(xml.contains(n), "missing {n}");
    }

    // 2. Render saved snapshot twice + reject statutory facsimile.
    let snap = serde_json::to_string(&page.data).expect("snap");
    let blue = StampMode::BlueEsigStamp(BlueEsigStamp {
        cert_serial_hex: "01D9A8F400001234AB".into(),
        signer_fio: "Иванов Иван Иванович".into(),
        signer_title: "Главный бухгалтер".into(),
        tsp_utc: "2026-03-30T12:00:00Z".into(),
        mchd_003_guid: Some("550e8400-e29b-41d4-a716-446655440000".into()),
    });
    let pdf1 = render_saved(&snap, blue.clone()).await.expect("render 1");
    let pdf2 = render_saved(&snap, blue).await.expect("render 2");
    assert_eq!(pdf1.profile, PdfaProfile::Pdfa3uHybridXml);
    assert_eq!(pdf1.pdf_bytes, pdf2.pdf_bytes);
    assert_eq!(
        blake3::hash(&pdf1.pdf_bytes).to_hex().as_str(),
        pdf1.blake3_hex
    );

    let fac = StampMode::Facsimile {
        signer_name: "Иванов И.И.".into(),
        signer_title: "Директор".into(),
    };
    let ferr = render_saved(&snap, fac).await.expect_err("facsimile");
    assert_eq!(
        ferr.code,
        "aifina.render.facsimile_forbidden_on_statutory_doc"
    );
    assert_eq!(ferr.status, 422);

    // 3. Resolve persisted advance `ru_vat_invoice.id` via saved link + propagate RNPT to VAT books.
    let lnk = &doc.advance_invoices[0];
    let sql = "SELECT i.id FROM ru_vat_invoice i JOIN tax_event e ON e.org_id=i.org_id AND e.id=i.tax_event_id WHERE i.org_id=?1 AND e.source_doc_id=?2 AND i.number=?3 AND i.invoice_date=?4";
    let (org, id, no, date) = (
        ctx.org_id.as_str(),
        lnk.advance_invoice_id.as_str(),
        &lnk.invoice_number,
        lnk.invoice_date.to_string(),
    );
    let raw_id: String = db
        .query_row(sql, params![org, id, no, date], |r| r.get(0))
        .expect("advance");
    let resolved_id = TaxId::parse(&raw_id).expect("id");
    assert_eq!(resolved_id, adv_id);

    use crate::adapters::ru_vat::SqliteVatDriver;
    use crate::engines::vat::sql_repo::SqlRuVatRepo;
    let mut repo = SqlRuVatRepo(SqliteVatDriver::with_ctx(&db, &ctx, "e2e07"));
    let plan = plan_shipment_books(
        &mut repo,
        &doc.header.id,
        &pack,
        AdvanceClearBookInput {
            org_id: ctx.org_id.clone(),
            filing_unit_id: fu,
            tax_event_id: TaxId::generate(),
            buyer_party_id: pty,
            source_entry_id: JournalEntryId::generate(),
            shipment_sf_no: "УПД-07".into(),
            shipment_sf_date: doc.header.doc_signed_on,
            shipment_gross: doc.header.totals.gross,
            shipment_vat: doc.header.totals.vat,
            shipment_vat_rate_code: "22".into(),
            advance_deducted_vat: doc.header.totals.vat,
            primary_advance_invoice_id: resolved_id.clone(),
            cleared_advance_refs: vec![AdvanceSfLink {
                advance_sf_no: lnk.invoice_number.clone(),
                advance_sf_date: lnk.invoice_date,
            }],
            sales_kvo: "01".into(),
            advance_deduction_kvo: "22".into(),
            allocation_key: format!("e2e07:{DOC_ID}"),
            ip_ogrnip: None,
            ip_ogrnip_date: None,
            now_ms: 1_800_000_000_000,
        },
    )
    .await
    .expect("plan clear");

    let s = &plan.sales_row;
    assert_eq!(s.vat_period, "2026-Q1");
    assert_eq!(
        s.col_11a_advance_sf_line5b.as_deref(),
        Some("АСЧФ-07 от 2026-02-15")
    );
    assert_eq!(
        (s.base_22.minor, s.vat_22.minor, s.rnpt_trace_cost.minor),
        (10_000_000, 2_200_000, 10_000_000)
    );
    assert!(
        plan.shipment_invoice
            .line_5b_advance_sf_jcs
            .contains("АСЧФ-07")
    );

    let p = plan.advance_deduction_purchase_row.expect("purchase row");
    assert_eq!(p.vat_period, "2026-Q1");
    assert_eq!(p.kvo_code, "22");
    assert_eq!(p.deductible_vat.minor, 2_200_000);
    assert_eq!(p.vat_invoice_id, resolved_id);
    assert_eq!(
        p.col_7a_shipment_sf_ref.as_deref(),
        Some("УПД-07 от 2026-03-30")
    );
    assert_eq!(p.rnpt_trace_jcs, format!(r#"["{RNPT}"]"#));
    use crate::engines::vat::dispatch_dto::RuVatDispatchPort;
    db.execute("INSERT INTO doc_line_marking_trace(org_id,line_id,id,trace_no,code) VALUES(?1,?2,'trc_01J00000000000000000000012',2,'00000001/000002/0000003/0005')",
        params![org,doc.lines[0].id.as_str()]).expect("second RNPT");
    let err = repo
        .shipment_traces(&doc.header.id)
        .await
        .expect_err("unallocated");
    assert_eq!(err.status, 422);
}

#[test]
fn quarter_boundary_both_receipt_date_variants_p61_s4() {
    let svc = VatBooks1137Service::new(load_ru_vat_pack());
    let cut = |d, ms| FourDateCutoffInput {
        title_transfer_date: bdate(2026, 3, 30),
        physical_receipt_date: d,
        sf_received_at_ms: ms,
        buyer_consent_at_ms: None,
        is_ukd_decrease: false,
        target_vat_period: "2026-Q1".into(),
        target_sheet_kind: RuVatSheetKind::Main,
        period_lock_status: TaxPeriodLockState::Open,
        org_tz_offset_minutes: 180,
    };
    let blk = svc
        .evaluate_four_date_cutoff(&cut(bdate(2026, 4, 3), 1_775_379_600_000))
        .expect_err("Q1");
    assert_eq!(
        (blk.code.as_str(), blk.status),
        ("aifina.tax.deduction_period_too_early", 422)
    );
    let ok = svc
        .evaluate_four_date_cutoff(&cut(bdate(2026, 3, 31), 1_777_107_600_000))
        .expect("Q1 ok");
    assert_eq!(ok.resolved_vat_period, "2026-Q1");
    assert_eq!(ok.resolved_sheet_kind, RuVatSheetKind::Main);
    let pol = ReceiptPolicy {
        credit: CreditMode::FullCredit,
        registration: bdate(2026, 4, 25),
        original_state: TaxPeriodLockState::Open,
        receipt_cutoff_day: 25,
        deduction_years: 3,
    };
    let base = r#"{"header":{"id":"doc_01J00000000000000000000020","kind":"UPD_503","economic_date":"2026-03-30","doc_signed_on":"2026-03-30","buyer_accept_code":"1","minor_exponent":2,"totals":{"net":{"currency":"RUB","minor":"10000000"},"vat":{"currency":"RUB","minor":"2200000"},"gross":{"currency":"RUB","minor":"12200000"}}},"lines":[{"id":"lin_01J00000000000000000000021","qty_scaled_11":"1000000000000","price_scaled_11":"1000000000000000","accepted_qty_scaled_11":"1000000000000","vat_rate":{"num":22,"den":100},"rounding":"HALF_UP","totals":{"net":{"currency":"RUB","minor":"10000000"},"vat":{"currency":"RUB","minor":"2200000"},"gross":{"currency":"RUB","minor":"12200000"}},"traces":[]}],"advance_invoices":[]}"#;
    for ((m1, d1), (m2, d2), (m3, d3), exp) in [
        ((4, 3), (4, 5), (4, 5), "2026-Q2"),
        ((3, 31), (4, 10), (4, 25), "2026-Q1"),
    ] {
        let mut d: PrimaryDocument = serde_json::from_str(base).expect("doc");
        d.header.accepted_on = Some(bdate(2026, m1, d1));
        d.header.doc_signed_on = bdate(2026, m2, d2);
        d.header.edo_received_on = Some(bdate(2026, m3, d3));
        let ReceiptVat::Deductible(p) = PrimaryDocRecorder::receipt(&d, &pol).expect("rc").vat
        else {
            panic!("deductible");
        };
        assert_eq!(p.period.to_string(), exp);
    }
}
