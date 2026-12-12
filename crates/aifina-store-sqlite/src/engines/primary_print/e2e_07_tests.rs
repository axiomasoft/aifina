use super::*;
use crate::adapters::tax::transaction::Transaction;
use crate::engines::ports::{AdvanceSfLink, RuVatPackConfig, RuVatSheetKind};
use crate::engines::vat::advance_book_planner::{AdvanceClearBookInput, plan_advance_clear_books};
use crate::engines::vat::vat_books_1137_service::{FourDateCutoffInput, VatBooks1137Service};
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, JournalEntryId, OrgId, PartyId, SessionId,
    TaxId, TenantCtx, TenantId,
};
use aifina_docs::model::PrimaryDocument;
use aifina_docs::posting::{CreditMode, PrimaryDocRecorder, ReceiptPolicy, ReceiptVat};
use aifina_ledger::domain::settlement::TaxPeriodLockState;
use aifina_render::{BlueEsigStamp, PdfaProfile};
use encoding_rs::WINDOWS_1251;
use rusqlite::Connection;
use serde_json::json;

fn bdate(y: i16, m: i8, d: i8) -> BusinessDate {
    BusinessDate::new(y, m, d).expect("valid BusinessDate")
}

fn load_ru_vat_pack() -> RuVatPackConfig {
    let rules = crate::engines::load_pack_asset("rules/rules.json").expect("rules");
    let catalogs =
        crate::engines::load_pack_asset("catalogs/vat_kvo_and_kkt1199.json").expect("catalogs");
    let coa = crate::engines::load_pack_asset("coa_profile.json").expect("coa");
    RuVatPackConfig::from_atcp_json(
        std::str::from_utf8(&rules).expect("utf8 rules"),
        std::str::from_utf8(&catalogs).expect("utf8 catalogs"),
        std::str::from_utf8(&coa).expect("utf8 coa"),
    )
    .expect("valid bundled RU VAT pack")
}

fn setup_e2e_07_sqlite() -> (Connection, TenantCtx) {
    let db = Connection::open_in_memory().expect("in-memory sqlite");
    db.execute_batch("PRAGMA foreign_keys = ON;")
        .expect("enable foreign keys");
    db.execute_batch(include_str!(
        "../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
    ))
    .expect("apply sdk baseline");
    db.execute_batch(include_str!("../../../sql/sys_outbox.sql"))
        .expect("apply sys_outbox");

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
    };

    db.execute(
        "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) \
         VALUES(?1,?2,1,'ООО Поставщик','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
        rusqlite::params![ctx.org_id.as_str(), ctx.tenant_id.as_str()],
    )
    .expect("insert org");
    db.execute_batch(
        &include_str!("../../../../../crates/aifina-testkit/fixtures/primary_document/seed.sql")
            .replace("{org}", ctx.org_id.as_str()),
    )
    .expect("seed primary doc fixture");
    db.execute(
        "INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) \
         VALUES (?1,'REGISTER','2026-03','OPEN',1,'fixture',0)",
        rusqlite::params![ctx.org_id.as_str()],
    )
    .expect("open 2026-03 register period");
    db.execute(
        "INSERT INTO doc_header(org_id,id,created_at,doc_type,status,number,posted_at,posted_by,economic_date,doc_date,direction_id,currency,total_minor,total_tax_minor,origin,ext,draft_revision) \
         VALUES (?1,'doc_01J00000000000000000000011',0,'ADVANCE','POSTED','АСЧФ-07',1,'fixture','2026-02-15',0,'dir_00000000000000000000000006','RUB',12200000,2200000,'NATIVE','{}',1)",
        rusqlite::params![ctx.org_id.as_str()],
    )
    .expect("seed advance invoice header");
    (db, ctx)
}

#[tokio::test]
async fn e2e_07_advance_12200000_line_5b_rnpt_books_11a_7a_and_render_saved() {
    const DOC_ID: &str = "doc_01J00000000000000000000007";
    const RNPT: &str = "00000001/000002/0000003/0004";
    const FILE_ID: &str = "ON_NSCHFDOPPR_7707083893_7708004723_20260330_00000007";
    const DETACHED_SIG: &[u8] = b"E2E07-CADES-DETACHED-SIG-12200000";

    let (db, ctx) = setup_e2e_07_sqlite();
    let raw_create = r#"{"document":{"header":{"id":"doc_01J00000000000000000000007","kind":"UPD_503","economic_date":"2026-03-30","doc_signed_on":"2026-03-30","edo_received_on":null,"accepted_on":null,"buyer_accept_code":null,"minor_exponent":2,"totals":{"net":{"currency":"RUB","minor":"10000000"},"vat":{"currency":"RUB","minor":"2200000"},"gross":{"currency":"RUB","minor":"12200000"}}},"lines":[{"id":"lin_01J00000000000000000000008","qty_scaled_11":"1000000000000","price_scaled_11":"1000000000000000","accepted_qty_scaled_11":null,"vat_rate":{"num":22,"den":100},"rounding":"HALF_UP","totals":{"net":{"currency":"RUB","minor":"10000000"},"vat":{"currency":"RUB","minor":"2200000"},"gross":{"currency":"RUB","minor":"12200000"}},"traces":[{"id":"trc_01J00000000000000000000009","code":"00000001/000002/0000003/0004"}]}],"advance_invoices":[{"id":"lnk_01J00000000000000000000010","advance_invoice_id":"doc_01J00000000000000000000011","invoice_number":"АСЧФ-07","invoice_date":"2026-02-15"}]},"directionId":"dir_00000000000000000000000006","renderData":{"sellerTitle":{"fileId":"ON_NSCHFDOPPR_7707083893_7708004723_20260330_00000007","number":"УПД-07","time":"12.00.00","seller":{"name":"ООО Поставщик","inn":"7707083893"},"buyer":{"name":"ООО Покупатель","inn":"7708004723"},"signerSurname":"Иванов","signerName":"Иван","payment":{"number":"ПП-101","date":"2026-02-14"}}}}"#;
    let mut create_payload: Value = serde_json::from_str(raw_create).expect("create json");
    create_payload["renderData"]["signature"] = json!(STANDARD.encode(DETACHED_SIG));

    // Save the primary document graph into SQLite through the production command path.
    db.execute_batch("BEGIN IMMEDIATE;").expect("begin tx");
    let created_json = crate::adapters::tax::command(
        &db,
        &ctx,
        aifina_docs::storage::CREATE,
        &create_payload,
        "e2e07-create-0001",
        1_800_000_000_000,
    )
    .expect("save E2E-07 primary document");
    db.execute_batch("COMMIT;").expect("commit tx");
    let created: Value = serde_json::from_str(&created_json).expect("create receipt");
    assert_eq!(created["aggregateId"], DOC_ID);

    // Query the immutable print projection over the same saved graph.
    let mut store = Transaction(&db);
    let page = query(
        &mut store,
        &ctx,
        aifina_docs::storage::PRINT,
        Some(DOC_ID),
        1_800_000_000_000,
    )
    .await
    .expect("query saved print projection");

    let saved_doc: PrimaryDocument =
        serde_json::from_value(page.data["document"].clone()).expect("saved PrimaryDocument");
    assert_eq!(saved_doc.header.totals.net.minor, 10_000_000);
    assert_eq!(saved_doc.header.totals.vat.minor, 2_200_000);
    assert_eq!(saved_doc.header.totals.gross.minor, 12_200_000);
    assert_eq!(saved_doc.lines[0].traces[0].code, RNPT);
    assert_eq!(saved_doc.advance_invoices[0].invoice_number, "АСЧФ-07");
    assert_eq!(
        saved_doc.advance_invoices[0].invoice_date,
        bdate(2026, 2, 15)
    );

    // 1. Build CP1251 XML attachment via `RuXmlProvider::build_attachment` and verify 5б АСЧФ.
    let attachment = RuXmlProvider
        .build_attachment(&saved_doc, Form::Upd, &page.data["renderData"])
        .expect("RuXmlProvider::build_attachment must succeed")
        .expect("Form::Upd must produce XML attachment");
    assert_eq!(attachment.filename, format!("{FILE_ID}.xml"));
    let (decoded_xml, _, had_errors) = WINDOWS_1251.decode(&attachment.bytes);
    assert!(!had_errors, "CP1251 decode must be lossless");
    assert!(decoded_xml.contains(r#"РеквНаимДок="АСЧФ""#));
    assert!(decoded_xml.contains(r#"РеквНомерДок="АСЧФ-07""#));
    assert!(decoded_xml.contains(r#"РеквДатаДок="15.02.2026""#));
    assert!(decoded_xml.contains(r#"СтТовБезНДС="100000.00""#));
    assert!(decoded_xml.contains(r#"СтТовУчНал="122000.00""#));
    assert!(decoded_xml.contains("<СумНал>22000.00</СумНал>"));

    // 2. Render saved snapshot via `render_saved` twice -> byte-for-byte determinism + facsimile guard.
    let snapshot_json = serde_json::to_string(&page.data).expect("serialize print snapshot");
    let blue = StampMode::BlueEsigStamp(BlueEsigStamp {
        cert_serial_hex: "01D9A8F400001234AB".to_owned(),
        signer_fio: "Иванов Иван Иванович".to_owned(),
        signer_title: "Главный бухгалтер".to_owned(),
        tsp_utc: "2026-03-30T12:00:00Z".to_owned(),
        mchd_003_guid: Some("550e8400-e29b-41d4-a716-446655440000".to_owned()),
    });
    let pdf1 = render_saved(&snapshot_json, blue.clone())
        .await
        .expect("first render_saved must succeed");
    let pdf2 = render_saved(&snapshot_json, blue)
        .await
        .expect("second render_saved must succeed");
    assert_eq!(pdf1.profile, PdfaProfile::Pdfa3uHybridXml);
    assert_eq!(pdf1.pdf_bytes, pdf2.pdf_bytes);
    assert_eq!(pdf1.blake3_hex, pdf2.blake3_hex);
    assert_eq!(
        blake3::hash(&pdf1.pdf_bytes).to_hex().as_str(),
        pdf1.blake3_hex
    );

    let fac_err = render_saved(
        &snapshot_json,
        StampMode::Facsimile {
            signer_name: "Иванов И.И.".to_owned(),
            signer_title: "Директор".to_owned(),
        },
    )
    .await
    .expect_err("facsimile on UPD must be rejected");
    assert_eq!(
        fac_err.code,
        "aifina.render.facsimile_forbidden_on_statutory_doc"
    );
    assert_eq!(fac_err.status, 422);

    // 3. Trace sales book col 11а and purchase book col 7а from the linked saved advance row.
    let pack = load_ru_vat_pack();
    let adv_link = &saved_doc.advance_invoices[0];
    let plan = plan_advance_clear_books(
        &pack,
        AdvanceClearBookInput {
            org_id: ctx.org_id.clone(),
            filing_unit_id: TaxId::generate(),
            tax_event_id: TaxId::generate(),
            buyer_party_id: PartyId::generate(),
            source_entry_id: JournalEntryId::generate(),
            shipment_sf_no: "УПД-07".to_owned(),
            shipment_sf_date: saved_doc.header.doc_signed_on,
            shipment_gross: saved_doc.header.totals.gross,
            shipment_vat: saved_doc.header.totals.vat,
            shipment_vat_rate_code: "22".to_owned(),
            advance_deducted_vat: saved_doc.header.totals.vat,
            primary_advance_invoice_id: TaxId::generate(),
            cleared_advance_refs: vec![AdvanceSfLink {
                advance_sf_no: adv_link.invoice_number.clone(),
                advance_sf_date: adv_link.invoice_date,
            }],
            sales_kvo: "01".to_owned(),
            advance_deduction_kvo: "22".to_owned(),
            allocation_key: format!("e2e07:{DOC_ID}"),
            ip_ogrnip: None,
            ip_ogrnip_date: None,
            now_ms: 1_800_000_000_000,
        },
    )
    .expect("plan E2E-07 advance clear books");

    assert_eq!(plan.sales_row.vat_period, "2026-Q1");
    assert_eq!(
        plan.sales_row.col_11a_advance_sf_line5b.as_deref(),
        Some("АСЧФ-07 от 2026-02-15")
    );
    assert_eq!(plan.sales_row.base_22.minor, 10_000_000);
    assert_eq!(plan.sales_row.vat_22.minor, 2_200_000);
    assert!(
        plan.shipment_invoice
            .line_5b_advance_sf_jcs
            .contains("АСЧФ-07")
    );

    let purchase = plan
        .advance_deduction_purchase_row
        .expect("KVO 22 purchase deduction row must exist");
    assert_eq!(purchase.vat_period, "2026-Q1");
    assert_eq!(purchase.kvo_code, "22");
    assert_eq!(purchase.deductible_vat.minor, 2_200_000);
    assert_eq!(
        purchase.col_7a_shipment_sf_ref.as_deref(),
        Some("УПД-07 от 2026-03-30")
    );
}

#[test]
fn quarter_boundary_both_receipt_date_variants_p61_s4() {
    let pack = load_ru_vat_pack();
    let svc = VatBooks1137Service::new(pack);

    let cutoff_input = |physical_receipt_date, sf_received_at_ms| FourDateCutoffInput {
        title_transfer_date: bdate(2026, 3, 30),
        physical_receipt_date,
        sf_received_at_ms,
        buyer_consent_at_ms: None,
        is_ukd_decrease: false,
        target_vat_period: "2026-Q1".to_owned(),
        target_sheet_kind: RuVatSheetKind::Main,
        period_lock_status: TaxPeriodLockState::Open,
        org_tz_offset_minutes: 180,
    };

    // Variant 1: shipment 2026-03-30, physical receipt 2026-04-03, signed 2026-04-05 -> Q1 blocked.
    let blocked = svc
        .evaluate_four_date_cutoff(&cutoff_input(bdate(2026, 4, 3), 1_775_379_600_000))
        .expect_err("physical receipt 2026-04-03 must be blocked for 2026-Q1");
    assert_eq!(blocked.code, "aifina.tax.deduction_period_too_early");
    assert_eq!(blocked.status, 422);

    // Variant 2: shipment 2026-03-30, physical receipt 2026-03-31, SF received 2026-04-25, OPEN -> Q1 allowed.
    let allowed = svc
        .evaluate_four_date_cutoff(&cutoff_input(bdate(2026, 3, 31), 1_777_107_600_000))
        .expect("physical receipt 2026-03-31 with SF on 2026-04-25 must be allowed in 2026-Q1");
    assert_eq!(allowed.resolved_vat_period, "2026-Q1");
    assert_eq!(allowed.resolved_sheet_kind, RuVatSheetKind::Main);

    // Cross-check both variants through `PrimaryDocRecorder::receipt` as well.
    let make_doc = |accepted_on, signed_on, edo_received_on| {
        let mut doc: PrimaryDocument = serde_json::from_str(
            r#"{"header":{"id":"doc_01J00000000000000000000020","kind":"UPD_503","economic_date":"2026-03-30","doc_signed_on":"2026-03-30","buyer_accept_code":"1","minor_exponent":2,"totals":{"net":{"currency":"RUB","minor":"10000000"},"vat":{"currency":"RUB","minor":"2200000"},"gross":{"currency":"RUB","minor":"12200000"}}},"lines":[{"id":"lin_01J00000000000000000000021","qty_scaled_11":"1000000000000","price_scaled_11":"1000000000000000","accepted_qty_scaled_11":"1000000000000","vat_rate":{"num":22,"den":100},"rounding":"HALF_UP","totals":{"net":{"currency":"RUB","minor":"10000000"},"vat":{"currency":"RUB","minor":"2200000"},"gross":{"currency":"RUB","minor":"12200000"}},"traces":[]}],"advance_invoices":[]}"#,
        )
        .expect("receipt fixture doc");
        doc.header.accepted_on = Some(accepted_on);
        doc.header.doc_signed_on = signed_on;
        doc.header.edo_received_on = Some(edo_received_on);
        doc
    };

    let policy = ReceiptPolicy {
        credit: CreditMode::FullCredit,
        registration: bdate(2026, 4, 25),
        original_state: TaxPeriodLockState::Open,
        receipt_cutoff_day: 25,
        deduction_years: 3,
    };

    let apr_receipt = PrimaryDocRecorder::receipt(
        &make_doc(bdate(2026, 4, 3), bdate(2026, 4, 5), bdate(2026, 4, 5)),
        &policy,
    )
    .expect("receipt on 2026-04-03 routes to Q2");
    let ReceiptVat::Deductible(apr_plan) = apr_receipt.vat else {
        panic!("expected deductible VAT plan");
    };
    assert_eq!(apr_plan.period.to_string(), "2026-Q2");

    let mar_receipt = PrimaryDocRecorder::receipt(
        &make_doc(bdate(2026, 3, 31), bdate(2026, 4, 10), bdate(2026, 4, 25)),
        &policy,
    )
    .expect("receipt on 2026-03-31 with SF on 2026-04-25 routes to Q1");
    let ReceiptVat::Deductible(mar_plan) = mar_receipt.vat else {
        panic!("expected deductible VAT plan");
    };
    assert_eq!(mar_plan.period.to_string(), "2026-Q1");
}
