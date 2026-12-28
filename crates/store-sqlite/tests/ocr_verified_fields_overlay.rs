//! Real SQLite integration tests for author-verified OCR field overlays (`B58b`, `Z148`, `Z150`).
//!
//! Exercises the real `adapters::tax::command` / `adapters::tax::query` production router,
//! persisted `pendingUnacceptedEdit` read back in a new session after `409`, lock + CAS on
//! `record_late_reocr_proposal`, real `authorize` + exact `policy_epoch` checks (`p7 -> p8`),
//! F06 handoff validation against `doc_primary_header`, and real `ocr::storage::identify`
//! database checks for asymmetric EDO/scan arrival order (`Z150`).

use aifina_docs::ocr::scan_edo_dedup::{DealIdentity, OriginalSource};
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DocumentId, Money, OrgId,
    PartyId, PrefixedUlid, SessionId, TenantCtx, TenantId,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use aifina_store_sqlite::adapters::tax;
use aifina_store_sqlite::engines::ocr::{
    self,
    attempt_binding::{SourceAttemptInput, bind_source_sqlite},
    verified_fields::{
        SourceArrivalDecision, confirm_field_edit_sqlite, evaluate_source_arrival,
        export_confirmed_for_f06_sqlite, read_snapshot_sqlite, record_late_reocr_proposal_sqlite,
    },
};
use aifina_store_sqlite::rusqlite::{Connection, TransactionBehavior};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn setup_db(ctx: &TenantCtx, supplier: &PartyId) -> TestResult<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    conn.execute_batch(include_str!(
        "../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
    ))?;
    conn.execute_batch(include_str!("../sql/sys_outbox.sql"))?;
    let rub_id = PrefixedUlid::generate("cur")?.to_string();
    conn.execute(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) \
         VALUES(?1,'RUB','643',2,'HALF_UP','HALF_UP',1) \
         ON CONFLICT(code) DO NOTHING",
        [rub_id],
    )?;
    conn.execute(
        "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) \
         VALUES(?1,?2,1,'Org A','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
        [ctx.org_id.as_str(), ctx.tenant_id.as_str()],
    )?;
    conn.execute(
        "INSERT INTO party_party(id,org_id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) \
         VALUES(?1,?2,1,'LEGAL_ENTITY','Supplier S','supplier s','{}',1,0,'/')",
        [supplier.as_str(), ctx.org_id.as_str()],
    )?;
    Ok(conn)
}

fn tenant_ctx(org: OrgId, tenant: TenantId, role: &str, epoch: u64) -> TenantCtx {
    TenantCtx {
        org_id: org,
        tenant_id: tenant,
        actor_id: ActorId::generate(),
        session_id: SessionId::generate(),
        actor_kind: ActorKind::Human,
        active_role_id: role.into(),
        staff_epoch: 1,
        policy_epoch: epoch,
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        correlation_id: CommandReceiptId::generate(),
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn blob_ref_for(bytes: &[u8]) -> String {
    format!("vault://sha256/{}", hex::encode(Sha256::digest(bytes)))
}

fn seed_primary_doc(
    conn: &Connection,
    ctx: &TenantCtx,
    supplier: &PartyId,
    number: &str,
    date: &str,
    gross_minor: i64,
) -> TestResult<DocumentId> {
    let doc_id = DocumentId::generate();
    let line_id = PrefixedUlid::generate("lin")?.to_string();
    let ext = json!({
        "supplierPartyId": supplier.as_str(),
        "sellerTitle": { "number": number }
    })
    .to_string();
    conn.execute(
        "INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,party_id,direction_id,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision) \
         VALUES(?1,?2,1,'UPD_503',NULL,1797206400,?3,?4,NULL,'DRAFT','RUB',?5,0,'EDO',?6,1)",
        aifina_store_sqlite::rusqlite::params![
            doc_id.as_str(),
            ctx.org_id.as_str(),
            date,
            supplier.as_str(),
            gross_minor,
            ext
        ],
    )?;
    conn.execute(
        "INSERT INTO doc_primary_header(id,org_id,primary_kind,economic_date,doc_signed_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor) \
         VALUES(?1,?2,'UPD_503',?3,?3,'RUB',2,?4,0,?4)",
        aifina_store_sqlite::rusqlite::params![doc_id.as_str(), ctx.org_id.as_str(), date, gross_minor],
    )?;
    conn.execute(
        "INSERT INTO doc_primary_line(id,org_id,document_id,line_no,qty_scaled_11,price_scaled_11,rate_num,rate_den,rounding_mode,net_minor,vat_minor,gross_minor) \
         VALUES(?1,?2,?3,1,'100000000000',?4,0,100,'HALF_UP',?5,0,?5)",
        aifina_store_sqlite::rusqlite::params![
            line_id,
            ctx.org_id.as_str(),
            doc_id.as_str(),
            gross_minor.to_string(),
            gross_minor
        ],
    )?;
    Ok(doc_id)
}

#[tokio::test]
async fn z148_author_fix_survives_late_reocr_and_persists_conflict_across_sessions() -> TestResult {
    let org = OrgId::generate();
    let tenant = TenantId::generate();
    let supplier = PartyId::generate();
    let author_1 = tenant_ctx(org.clone(), tenant.clone(), "chief_accountant", 7);
    let author_2 = tenant_ctx(org.clone(), tenant, "chief_accountant", 7);

    let mut conn = setup_db(&author_1, &supplier)?;
    let pdf_bytes = b"%PDF-1.4\ninvoice D 125000\n%%EOF";
    let pdf_ref = blob_ref_for(pdf_bytes);

    // 1. Bind source with initial OCR proposal 125900 (minor RUB).
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let bound = bind_source_sqlite(
        &tx,
        &author_1,
        &SourceAttemptInput {
            attempt_key: "att_b58b_01",
            blob_ref: &pdf_ref,
            mime_type: "application/pdf",
            file_name: "invoice_d.pdf",
            size_bytes: pdf_bytes.len() as u64,
            source_bytes: Some(pdf_bytes),
            supplier_party_id: Some(&supplier),
            proposed_total: Some(Money::new(125_900, CurrencyCode::RUB)?),
            readable: true,
            client_contract_version: "1.0",
            now_secs: 1_797_242_600,
        },
    )
    .await?;

    // Reject float money strings before writing.
    let bad_float = confirm_field_edit_sqlite(
        &tx,
        &author_1,
        &bound.draft_id,
        bound.revision,
        "gross_total",
        1,
        "125900",
        "1250.00",
        1_797_242_605,
    )
    .await;
    assert_eq!(bad_float.err().map(|e| e.status), Some(422));
    tx.commit()?;

    // 2. Author confirms 125000 on page 1 over OCR proposal 125900 via real CommandBus router.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let confirm_raw = tax::command(
        &tx,
        &author_1,
        ocr::CONFIRM_FIELD,
        &json!({
            "draftId": bound.draft_id,
            "expectedRevision": bound.revision,
            "fieldName": "gross_total",
            "page": 1,
            "proposedValue": "125900",
            "confirmedValue": "125000"
        }),
        "idem_b58b_confirm_01",
        1_797_242_610,
    )?;
    tx.commit()?;
    tax::check_receipt(ocr::CONFIRM_FIELD, &confirm_raw)?;
    let confirmed: Value = serde_json::from_str(&confirm_raw)?;
    assert_eq!(confirmed["revision"], 2);
    assert_eq!(confirmed["lastConfirmedRevision"], 2);
    assert_eq!(confirmed["verifiedFields"]["gross_total"]["page"], 1);
    assert_eq!(
        confirmed["verifiedFields"]["gross_total"]["proposedValue"],
        "125900"
    );
    assert_eq!(
        confirmed["verifiedFields"]["gross_total"]["confirmedValue"],
        "125000"
    );

    // 3. Late re-OCR proposes 125900 again via real router -> MUST NOT revert confirmed 125000.
    let mut reocr_ctx = author_1.clone();
    reocr_ctx.correlation_id = CommandReceiptId::generate();
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let reocr_raw = tax::command(
        &tx,
        &reocr_ctx,
        ocr::RECORD_LATE_REOCR,
        &json!({
            "draftId": bound.draft_id,
            "attemptKey": "att_b58b_reocr_late_02",
            "proposedMinor": "125900",
            "currency": "RUB"
        }),
        "idem_b58b_reocr_01",
        1_797_242_620,
    )?;
    tx.commit()?;
    let after_reocr: Value = serde_json::from_str(&reocr_raw)?;
    assert_eq!(after_reocr["revision"], 2);
    assert_eq!(
        after_reocr["verifiedFields"]["gross_total"]["confirmedValue"],
        "125000"
    );
    assert_eq!(
        after_reocr["verifiedFields"]["gross_total"]["proposedValue"],
        "125900"
    );
    assert_eq!(after_reocr["latestOcrProposedMinor"], "125900");
    assert_eq!(after_reocr["ocrHistoryLen"], 2);

    // 4. Direct helper rejects stale revision with 409 without mutating the draft,
    // then real CommandBus router (`tax::command`) commits durable `pendingUnacceptedEdit` +
    // `OCR_FIELD_EDIT_CONFLICT` with `outcome = "DRAFT_REVISION_CONFLICT"` (rolls back on `Err`),
    // and `tax::check_receipt` translates the committed receipt into `409` both immediately and
    // on replay (`B58B-R1-01`).
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let direct_stale = confirm_field_edit_sqlite(
        &tx,
        &author_2,
        &bound.draft_id,
        1,
        "gross_total",
        1,
        "125900",
        "125099",
        1_797_242_629,
    )
    .await
    .expect_err("direct confirm_field_edit must reject stale revision");
    assert_eq!(direct_stale.status, 409);
    let unchanged = read_snapshot_sqlite(&tx, &author_1, &bound.draft_id).await?;
    assert!(unchanged.pending_unaccepted_edit.is_none());
    drop(tx);

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let stale_res = tax::command(
        &tx,
        &author_2,
        ocr::CONFIRM_FIELD,
        &json!({
            "draftId": bound.draft_id,
            "expectedRevision": 1,
            "fieldName": "gross_total",
            "page": 1,
            "proposedValue": "125900",
            "confirmedValue": "125001"
        }),
        "idem_b58b_stale_01",
        1_797_242_630,
    );
    let stale_raw = match stale_res {
        Ok(raw) => {
            tx.commit()?;
            raw
        }
        Err(err) => {
            drop(tx);
            return Err(err.into());
        }
    };
    let stale_receipt: Value = serde_json::from_str(&stale_raw)?;
    assert_eq!(stale_receipt["outcome"], "DRAFT_REVISION_CONFLICT");
    assert_eq!(stale_receipt["revision"], 2);
    assert_eq!(stale_receipt["aggregateId"], bound.draft_id.as_str());
    let stale_err = tax::check_receipt(ocr::CONFIRM_FIELD, &stale_raw)
        .expect_err("committed conflict receipt must translate to 409");
    let replay_err = tax::check_receipt(ocr::CONFIRM_FIELD, &stale_raw)
        .expect_err("replayed conflict receipt must translate to 409");
    assert_eq!(stale_err, replay_err);
    assert_eq!(stale_err.status, 409);
    assert_eq!(stale_err.code, "aifina.ocr.draft_revision_conflict");
    let conflict_detail: Value = serde_json::from_str(
        stale_err
            .instance
            .as_deref()
            .ok_or("missing conflict payload")?,
    )?;
    assert_eq!(conflict_detail["currentConfirmedValue"], "125000");
    assert_eq!(conflict_detail["unacceptedConfirmedValue"], "125001");
    assert_eq!(conflict_detail["proposedValue"], "125900");
    assert_eq!(
        tax::check_receipt(ocr::CONFIRM_FIELD, "{")
            .err()
            .map(|e| e.code),
        Some("aifina.bank.invalid_request".to_owned())
    );

    // Read draft, source, confirmed value, and pending unaccepted edit in a FRESH session!
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let snap_page = tax::query(
        &tx,
        &author_1,
        ocr::GET_VERIFIED_DRAFT,
        &json!({ "id": bound.draft_id }),
        1_797_242_635,
    )?;
    assert_eq!(snap_page.data["sourceBlobRef"], pdf_ref);
    assert_eq!(
        snap_page.data["verifiedFields"]["gross_total"]["confirmedValue"],
        "125000"
    );
    assert_eq!(
        snap_page.data["pendingUnacceptedEdit"]["unacceptedConfirmedValue"],
        "125001"
    );
    assert_eq!(
        snap_page.data["pendingUnacceptedEdit"]["currentConfirmedValue"],
        "125000"
    );

    // 5. F06 handoff via real CommandBus router: rejects mismatched primary (125900),
    // accepts matching primary (125000), persists `f06Handoff` and audit record.
    let wrong_primary =
        seed_primary_doc(&tx, &author_1, &supplier, "UPD-W", "2026-12-20", 125_900)?;
    let good_primary = seed_primary_doc(&tx, &author_1, &supplier, "UPD-G", "2026-12-20", 125_000)?;
    let mismatch_f06 = export_confirmed_for_f06_sqlite(
        &tx,
        &author_1,
        &bound.draft_id,
        Some(&wrong_primary),
        1_797_242_640,
    )
    .await;
    assert_eq!(mismatch_f06.err().map(|e| e.status), Some(422));

    let mut f06_ctx = author_1.clone();
    f06_ctx.correlation_id = CommandReceiptId::generate();
    let f06_raw = tax::command(
        &tx,
        &f06_ctx,
        ocr::EXPORT_CONFIRMED_F06,
        &json!({
            "draftId": bound.draft_id,
            "targetDocumentId": good_primary
        }),
        "idem_b58b_f06_01",
        1_797_242_641,
    )?;
    tx.commit()?;
    let f06: Value = serde_json::from_str(&f06_raw)?;
    assert_eq!(f06["confirmedFields"]["gross_total"], "125000");
    assert_eq!(f06["ocrProposalsForComparison"]["gross_total"], "125900");
    assert_eq!(f06["fieldPages"]["gross_total"], 1);
    assert_eq!(f06["confirmedRevision"], 2);
    assert_eq!(f06["targetDocumentId"], good_primary.as_str());

    // 6. Revocation (p7 -> p8) & unauthorized role fail closed with 403 (B58B-03).
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut revoked_p8 = author_1.clone();
    revoked_p8.policy_epoch = 8;
    assert_eq!(
        read_snapshot_sqlite(&tx, &revoked_p8, &bound.draft_id)
            .await
            .err()
            .map(|e| e.status),
        Some(403)
    );
    assert_eq!(
        record_late_reocr_proposal_sqlite(
            &tx,
            &revoked_p8,
            &bound.draft_id,
            "att_revoked",
            "125999",
            "RUB",
            1_797_242_645
        )
        .await
        .err()
        .map(|e| e.status),
        Some(403)
    );
    assert_eq!(
        export_confirmed_for_f06_sqlite(
            &tx,
            &revoked_p8,
            &bound.draft_id,
            Some(&good_primary),
            1_797_242_646
        )
        .await
        .err()
        .map(|e| e.status),
        Some(403)
    );
    let mut guest_ctx = author_1.clone();
    guest_ctx.active_role_id = "guest".into();
    assert_eq!(
        read_snapshot_sqlite(&tx, &guest_ctx, &bound.draft_id)
            .await
            .err()
            .map(|e| e.status),
        Some(403)
    );
    drop(tx);

    // Confirm exactly 1 draft, 0 journal entries, and persisted conflict + handoff audits.
    let drafts: i64 = conn.query_row(
        "SELECT COUNT(*) FROM doc_draft_entry WHERE org_id=?1",
        [org.as_str()],
        |r| r.get(0),
    )?;
    let journals: i64 = conn.query_row(
        "SELECT COUNT(*) FROM fin_journal_entry WHERE org_id=?1",
        [org.as_str()],
        |r| r.get(0),
    )?;
    let handoff_audits: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sys_audit_record WHERE org_id=?1 AND action='OCR_CONFIRMED_F06_EXPORTED'",
        [org.as_str()],
        |r| r.get(0),
    )?;
    let conflict_audits: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sys_audit_record WHERE org_id=?1 AND action='OCR_FIELD_EDIT_CONFLICT'",
        [org.as_str()],
        |r| r.get(0),
    )?;
    let outbox_conflicts: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sync_outbox WHERE org_id=?1 AND item_type='docs.ocr_confirm_field' \
         AND json_extract(payload, '$.outcome')='DRAFT_REVISION_CONFLICT'",
        [org.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(drafts, 1);
    assert_eq!(journals, 0);
    assert_eq!(handoff_audits, 1);
    assert_eq!(conflict_audits, 1);
    assert_eq!(outbox_conflicts, 1);
    Ok(())
}

#[tokio::test]
async fn z150_asymmetric_source_arrival_via_real_identify_db() -> TestResult {
    let org = OrgId::generate();
    let tenant = TenantId::generate();
    let supplier = PartyId::generate();
    let ctx = tenant_ctx(org.clone(), tenant, "chief_accountant", 7);
    let scan_blob = blob_ref_for(b"scan-125000");

    // Branch A: EDO arrives first (125000), then scan (125000) -> auto-merge STOPPED!
    let mut conn_a = setup_db(&ctx, &supplier)?;
    let edo_first = seed_primary_doc(&conn_a, &ctx, &supplier, "UPD-150A", "2026-12-20", 125_000)?;
    let scan_second =
        seed_primary_doc(&conn_a, &ctx, &supplier, "UPD-150A", "2026-12-20", 125_000)?;
    let tx = conn_a.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let r1: Value = serde_json::from_str(&tax::command(
        &tx,
        &ctx,
        ocr::EVALUATE_SOURCE_ARRIVAL,
        &json!({ "documentId": edo_first, "source": "EDO" }),
        "idem_z150_a1",
        1_797_242_700,
    )?)?;
    assert_eq!(r1["decision"], "distinct");
    let mut ctx_a2 = ctx.clone();
    ctx_a2.correlation_id = CommandReceiptId::generate();
    let r2: Value = serde_json::from_str(&tax::command(
        &tx,
        &ctx_a2,
        ocr::EVALUATE_SOURCE_ARRIVAL,
        &json!({
            "documentId": scan_second,
            "source": "SCAN",
            "supplierPartyId": supplier,
            "blobRef": scan_blob
        }),
        "idem_z150_a2",
        1_797_242_701,
    )?)?;
    tx.commit()?;
    assert_eq!(r2["decision"], "autoMergeStopped");
    assert_eq!(r2["reason"], "POSSIBLE_DUPLICATE_HARD_BLOCK");
    assert_eq!(r2["existingSource"], "EDO");
    assert_eq!(r2["incomingSource"], "SCAN");
    assert!(
        r2["reviewPath"]
            .as_str()
            .is_some_and(|p| p.starts_with("/documents/compare?"))
    );
    let idx_count_a: i64 = conn_a.query_row(
        "SELECT COUNT(*) FROM doc_primary_dedup_idx WHERE org_id=?1",
        [org.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(idx_count_a, 1);

    // Branch B: Scan 125000 first, then EDO 125001 (1 line) -> stopped; exact EDO 125000 -> attaches!
    let mut conn_b = setup_db(&ctx, &supplier)?;
    let scan_first = seed_primary_doc(&conn_b, &ctx, &supplier, "UPD-150B", "2026-12-20", 125_000)?;
    let edo_drift = seed_primary_doc(&conn_b, &ctx, &supplier, "UPD-150B", "2026-12-20", 125_001)?;
    let edo_exact = seed_primary_doc(&conn_b, &ctx, &supplier, "UPD-150B", "2026-12-20", 125_000)?;
    let tx = conn_b.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut ctx_b1 = ctx.clone();
    ctx_b1.correlation_id = CommandReceiptId::generate();
    let _ = tax::command(
        &tx,
        &ctx_b1,
        ocr::EVALUATE_SOURCE_ARRIVAL,
        &json!({
            "documentId": scan_first,
            "source": "SCAN",
            "supplierPartyId": supplier,
            "blobRef": scan_blob
        }),
        "idem_z150_b1",
        1_797_242_710,
    )?;
    let mut ctx_b2 = ctx.clone();
    ctx_b2.correlation_id = CommandReceiptId::generate();
    let drift_res: Value = serde_json::from_str(&tax::command(
        &tx,
        &ctx_b2,
        ocr::EVALUATE_SOURCE_ARRIVAL,
        &json!({ "documentId": edo_drift, "source": "EDO" }),
        "idem_z150_b2",
        1_797_242_711,
    )?)?;
    assert_eq!(drift_res["decision"], "autoMergeStopped");
    assert_eq!(drift_res["existingTotalMinor"], "125000");
    assert_eq!(drift_res["incomingTotalMinor"], "125001");

    let mut ctx_b3 = ctx.clone();
    ctx_b3.correlation_id = CommandReceiptId::generate();
    let exact_res: Value = serde_json::from_str(&tax::command(
        &tx,
        &ctx_b3,
        ocr::EVALUATE_SOURCE_ARRIVAL,
        &json!({ "documentId": edo_exact, "source": "EDO" }),
        "idem_z150_b3",
        1_797_242_712,
    )?)?;
    tx.commit()?;
    assert_eq!(exact_res["decision"], "attachExactEdo");
    assert_eq!(exact_res["targetDocId"], scan_first.as_str());
    let idx_count_b: i64 = conn_b.query_row(
        "SELECT COUNT(*) FROM doc_primary_dedup_idx WHERE org_id=?1",
        [org.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(idx_count_b, 1);

    // Pure helper also enforces real authorize() (revoked role -> 403).
    let scan_125000 = DealIdentity {
        org: &org,
        supplier: &supplier,
        number: "UPD-90",
        date: BusinessDate::parse("2026-12-20")?,
        total: Money::new(125_000, CurrencyCode::RUB)?,
    };
    let mut guest_ctx = ctx.clone();
    guest_ctx.active_role_id = "guest".into();
    assert_eq!(
        evaluate_source_arrival(
            &guest_ctx,
            &scan_125000,
            OriginalSource::Edo,
            1,
            &scan_125000,
            OriginalSource::Scan,
            &scan_first,
            true,
        )
        .err()
        .map(|e| e.status),
        Some(403)
    );
    assert_eq!(
        evaluate_source_arrival(
            &ctx,
            &scan_125000,
            OriginalSource::Edo,
            1,
            &scan_125000,
            OriginalSource::Scan,
            &scan_first,
            true,
        )?,
        SourceArrivalDecision::AttachExactEdo {
            target_doc_id: scan_first
        }
    );
    Ok(())
}
