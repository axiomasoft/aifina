//! Real SQLite integration tests for OCR source attempt binding (`B58a`, `Z148`, `Z155`).
//!
//! Exercises the real `adapters::tax::command` / `adapters::tax::query` production router,
//! legacy `ocr::storage::save` / `ocr::storage::get` compatibility (rollback proof),
//! real `authorize` role denials, exact `policy_epoch` checks (`p7 -> p8` & `p6`),
//! replay `attemptKey` recovery, `Some` vs `None` supplier conflict, and client version `426`.

use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DocumentId, Money, OrgId,
    PartyId, PrefixedUlid, SessionId, TenantCtx, TenantId,
};
use aifina_docs::ocr::scan_edo_dedup::{DealIdentity, OriginalSource};
use aifina_store_sqlite::adapters::tax;
use aifina_store_sqlite::engines::ocr::{
    self,
    attempt_binding::{
        SourceAttemptInput, UploadClassification, bind_source_sqlite, check_client_compatibility,
        classify_deal_candidate, recover_attempt_sqlite, replace_unreadable_source_sqlite,
    },
};
use aifina_store_sqlite::rusqlite::{Connection, TransactionBehavior};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn setup_db() -> TestResult<Connection> {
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
    Ok(conn)
}

fn seed_org(conn: &Connection, ctx: &TenantCtx) -> TestResult {
    conn.execute(
        "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) \
         VALUES(?1,?2,1,'Org A','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
        [ctx.org_id.as_str(), ctx.tenant_id.as_str()],
    )?;
    Ok(())
}

fn tenant_ctx(org: OrgId, role: &str, epoch: u64) -> TenantCtx {
    TenantCtx {
        org_id: org,
        tenant_id: TenantId::generate(),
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

fn count_rows(conn: &Connection, table: &str, org: &OrgId) -> TestResult<i64> {
    let sql = format!("SELECT COUNT(*) FROM {table} WHERE org_id=?1");
    Ok(conn.query_row(&sql, [org.as_str()], |r| r.get(0))?)
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[tokio::test]
async fn z148_pdf_and_photo_bind_source_via_router_and_legacy_reader() -> TestResult {
    let mut conn = setup_db()?;
    let org = OrgId::generate();
    let other_org = OrgId::generate();
    let supplier = PartyId::generate();
    let ctx = tenant_ctx(org.clone(), "chief_accountant", 7);
    let mut other_ctx = tenant_ctx(other_org.clone(), "chief_accountant", 7);
    other_ctx.tenant_id = ctx.tenant_id.clone();
    seed_org(&conn, &ctx)?;

    // 1. Bind PDF D through real CommandBus router (`docs.ocr_bind_source`).
    let pdf_bytes = b"%PDF-1.4\nsynthetic invoice D total=125000\n%%EOF";
    let pdf_ref = blob_ref_for(pdf_bytes);
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let raw_first = tax::command(
        &tx,
        &ctx,
        ocr::BIND_SOURCE,
        &json!({
            "attemptKey": "att_ocr_pdf_d_01",
            "blobRef": pdf_ref,
            "mimeType": "application/pdf",
            "fileName": "invoice_d.pdf",
            "sizeBytes": pdf_bytes.len().to_string(),
            "sourceBytesBase64": base64_encode(pdf_bytes),
            "supplierPartyId": supplier,
            "proposedTotal": { "minor": "125900", "currency": "RUB" },
            "readable": true,
            "clientContractVersion": "1.0"
        }),
        "idem_b58a_pdf_01",
        1_797_242_400,
    )?;
    tx.commit()?;
    let first: Value = serde_json::from_str(&raw_first)?;
    let draft_id = DocumentId::parse(first["draftId"].as_str().ok_or("missing draftId")?)?;
    assert_eq!(first["sameBytesReplay"], false);
    assert_eq!(first["revision"], 1);
    assert_eq!(first["blobRef"], pdf_ref);
    assert_eq!(count_rows(&conn, "doc_draft_entry", &org)?, 1);
    assert_eq!(count_rows(&conn, "fin_journal_entry", &org)?, 0);

    // 2. Re-upload exact same bytes under a new filename AND new attemptKey via router.
    let mut ctx_replay = ctx.clone();
    ctx_replay.correlation_id = CommandReceiptId::generate();
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let raw_replay = tax::command(
        &tx,
        &ctx_replay,
        ocr::BIND_SOURCE,
        &json!({
            "attemptKey": "att_ocr_pdf_d_02_renamed",
            "blobRef": pdf_ref,
            "mimeType": "application/pdf",
            "fileName": "invoice_d_renamed_copy.pdf",
            "sizeBytes": pdf_bytes.len().to_string(),
            "sourceBytesBase64": base64_encode(pdf_bytes),
            "supplierPartyId": supplier,
            "proposedTotal": { "minor": "125900", "currency": "RUB" },
            "readable": true,
            "clientContractVersion": "1.0"
        }),
        "idem_b58a_pdf_02",
        1_797_242_420,
    )?;
    tx.commit()?;
    let replay: Value = serde_json::from_str(&raw_replay)?;
    assert_eq!(replay["sameBytesReplay"], true);
    assert_eq!(replay["draftId"], draft_id.as_str());
    assert_eq!(replay["originalFileName"], "invoice_d.pdf");
    assert_eq!(replay["attemptKey"], "att_ocr_pdf_d_02_renamed");
    assert_eq!(count_rows(&conn, "doc_draft_entry", &org)?, 1);
    assert_eq!(count_rows(&conn, "fin_journal_entry", &org)?, 0);

    // 3. Supplier None vs Some mismatch must be rejected with 409 (B58A-03).
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let supplier_mismatch = bind_source_sqlite(
        &tx,
        &ctx,
        &SourceAttemptInput {
            attempt_key: "att_ocr_pdf_d_03_missing_supplier",
            blob_ref: &pdf_ref,
            mime_type: "application/pdf",
            file_name: "invoice_d_no_supplier.pdf",
            size_bytes: pdf_bytes.len() as u64,
            source_bytes: Some(pdf_bytes),
            supplier_party_id: None,
            proposed_total: None,
            readable: true,
            client_contract_version: "1.0",
            now_secs: 1_797_242_425,
        },
    )
    .await;
    assert_eq!(supplier_mismatch.err().map(|e| e.status), Some(409));

    // 4. Tampered bytes, bad MIME, and unauthorized role must fail without creating drafts.
    let tampered = bind_source_sqlite(
        &tx,
        &ctx,
        &SourceAttemptInput {
            attempt_key: "att_bad_digest",
            blob_ref: &pdf_ref,
            mime_type: "application/pdf",
            file_name: "tampered.pdf",
            size_bytes: pdf_bytes.len() as u64,
            source_bytes: Some(b"%PDF-1.4\ntampered invoice D total=999999\n%%EOF"),
            supplier_party_id: Some(&supplier),
            proposed_total: None,
            readable: true,
            client_contract_version: "1.0",
            now_secs: 1_797_242_430,
        },
    )
    .await;
    assert_eq!(tampered.err().map(|e| e.status), Some(422));

    let bad_mime = bind_source_sqlite(
        &tx,
        &ctx,
        &SourceAttemptInput {
            attempt_key: "att_bad_mime",
            blob_ref: &blob_ref_for(b"exe"),
            mime_type: "application/x-msdownload",
            file_name: "bad.exe",
            size_bytes: 3,
            source_bytes: Some(b"exe"),
            supplier_party_id: Some(&supplier),
            proposed_total: None,
            readable: false,
            client_contract_version: "1.0",
            now_secs: 1_797_242_431,
        },
    )
    .await;
    assert_eq!(bad_mime.err().map(|e| e.status), Some(422));

    let mut viewer_ctx = ctx.clone();
    viewer_ctx.active_role_id = "cfo".into();
    let denied_write = tax::command(
        &tx,
        &viewer_ctx,
        ocr::BIND_SOURCE,
        &json!({
            "attemptKey": "att_denied_role",
            "blobRef": pdf_ref,
            "mimeType": "application/pdf",
            "fileName": "invoice_d.pdf",
            "sizeBytes": pdf_bytes.len().to_string(),
            "clientContractVersion": "1.0"
        }),
        "idem_b58a_denied_01",
        1_797_242_432,
    );
    assert_eq!(denied_write.err().map(|e| e.status), Some(403));
    drop(tx);
    assert_eq!(count_rows(&conn, "doc_draft_entry", &org)?, 1);

    // 5. Recover BOTH initial AND renamed replay attempt keys through real SemanticQuery.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let rec_initial = tax::query(
        &tx,
        &ctx,
        ocr::GET_ATTEMPT,
        &json!({ "attemptKey": "att_ocr_pdf_d_01", "clientContractVersion": "1.0" }),
        1_797_242_440,
    )?;
    assert_eq!(rec_initial.data["draftId"], draft_id.as_str());
    assert_eq!(rec_initial.data["blobRef"], pdf_ref);

    let rec_renamed = tax::query(
        &tx,
        &ctx,
        ocr::GET_ATTEMPT,
        &json!({ "attemptKey": "att_ocr_pdf_d_02_renamed", "clientContractVersion": "1.0" }),
        1_797_242_441,
    )?;
    assert_eq!(rec_renamed.data["draftId"], draft_id.as_str());
    assert_eq!(rec_renamed.data["originalFileName"], "invoice_d.pdf");
    assert_eq!(rec_renamed.data["attemptKey"], "att_ocr_pdf_d_02_renamed");

    // 6. Rollback proof: legacy reader (`docs.ocr_draft` / `ocr::storage::get`) reads the exact draft
    // and legacy `ocr::storage::save` accepts a same-bytes replay without 422.
    let legacy_page = tax::query(
        &tx,
        &ctx,
        ocr::GET,
        &json!({ "id": draft_id.as_str() }),
        1_797_242_442,
    )?;
    assert_eq!(legacy_page.data["orgId"], org.as_str());
    assert_eq!(legacy_page.data["draftId"], draft_id.as_str());
    assert_eq!(legacy_page.data["facts"]["blobRef"], pdf_ref);
    assert_eq!(
        legacy_page.data["facts"]["supplierPartyId"],
        supplier.as_str()
    );
    assert_eq!(
        legacy_page.data["facts"]["amount"],
        json!({ "minor": "125900", "currency": "RUB" })
    );
    let mut legacy_ctx = ctx.clone();
    legacy_ctx.correlation_id = CommandReceiptId::generate();
    let saved_via_legacy = tax::command(
        &tx,
        &legacy_ctx,
        ocr::INTAKE,
        &legacy_page.data["facts"],
        "idem_b58a_legacy_replay",
        1_797_242_443,
    )?;
    let saved_legacy_val: Value = serde_json::from_str(&saved_via_legacy)?;
    assert_eq!(saved_legacy_val["aggregateId"], draft_id.as_str());
    assert_eq!(saved_legacy_val["factsHash"], replay["factsHash"]);

    // 7. Revocation (p7 -> p8), stale tab (p6), revoked role, and cross-org isolation (B58A-02).
    let mut revoked_p8 = ctx.clone();
    revoked_p8.policy_epoch = 8;
    let err_p8 = recover_attempt_sqlite(&tx, &revoked_p8, "att_ocr_pdf_d_01", "1.0").await;
    assert_eq!(err_p8.err().map(|e| e.status), Some(403));

    let mut stale_p6 = ctx.clone();
    stale_p6.policy_epoch = 6;
    let err_p6 = recover_attempt_sqlite(&tx, &stale_p6, "att_ocr_pdf_d_01", "1.0").await;
    assert_eq!(err_p6.err().map(|e| e.status), Some(403));

    let mut revoked_role = ctx.clone();
    revoked_role.active_role_id = "guest".into();
    let err_role = recover_attempt_sqlite(&tx, &revoked_role, "att_ocr_pdf_d_01", "1.0").await;
    assert_eq!(err_role.err().map(|e| e.status), Some(403));

    let cross_org_unreg = recover_attempt_sqlite(&tx, &other_ctx, "att_ocr_pdf_d_01", "1.0").await;
    assert_eq!(cross_org_unreg.err().map(|e| e.status), Some(403));

    seed_org(&tx, &other_ctx)?;
    let cross_org = recover_attempt_sqlite(&tx, &other_ctx, "att_ocr_pdf_d_01", "1.0").await;
    assert_eq!(cross_org.err().map(|e| e.status), Some(404));

    // Z155: legacy 0.9 reads ok, writes blocked (426); incompatible 0.1 blocked completely (426).
    let compat_read = recover_attempt_sqlite(&tx, &ctx, "att_ocr_pdf_d_01", "0.9").await?;
    assert_eq!(compat_read.draft_id, draft_id);
    assert_eq!(
        check_client_compatibility("0.9", true)
            .err()
            .map(|e| e.status),
        Some(426)
    );
    assert_eq!(
        check_client_compatibility("0.1", false)
            .err()
            .map(|e| e.status),
        Some(426)
    );
    drop(tx);

    // 8. Separate database with photo (JPEG) and unreadable source replacement + version gate.
    let mut photo_conn = setup_db()?;
    seed_org(&photo_conn, &ctx)?;
    let bad_photo = b"\xff\xd8\xff\xe0corrupted-photo";
    let good_photo = b"\xff\xd8\xff\xe0clean-photo-invoice-d";
    let tx = photo_conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let staged_photo = bind_source_sqlite(
        &tx,
        &ctx,
        &SourceAttemptInput {
            attempt_key: "att_ocr_photo_01",
            blob_ref: &blob_ref_for(bad_photo),
            mime_type: "image/jpeg",
            file_name: "scan_blurry.jpg",
            size_bytes: bad_photo.len() as u64,
            source_bytes: Some(bad_photo),
            supplier_party_id: Some(&supplier),
            proposed_total: None,
            readable: false,
            client_contract_version: "1.0",
            now_secs: 1_797_242_500,
        },
    )
    .await?;
    assert!(!staged_photo.readable);
    let legacy_replace = replace_unreadable_source_sqlite(
        &tx,
        &ctx,
        &staged_photo.draft_id,
        staged_photo.revision,
        &blob_ref_for(good_photo),
        "image/jpeg",
        "scan_clear.jpg",
        good_photo.len() as u64,
        "0.9",
        1_797_242_505,
    )
    .await;
    assert_eq!(legacy_replace.err().map(|e| e.status), Some(426));

    let replaced = replace_unreadable_source_sqlite(
        &tx,
        &ctx,
        &staged_photo.draft_id,
        staged_photo.revision,
        &blob_ref_for(good_photo),
        "image/jpeg",
        "scan_clear.jpg",
        good_photo.len() as u64,
        "1.0",
        1_797_242_510,
    )
    .await?;
    tx.commit()?;
    assert!(replaced.readable);
    assert_eq!(replaced.draft_id, staged_photo.draft_id);
    assert_eq!(replaced.revision, 2);
    assert_eq!(count_rows(&photo_conn, "doc_draft_entry", &org)?, 1);
    assert_eq!(count_rows(&photo_conn, "fin_journal_entry", &org)?, 0);

    // 9. Separate same-bytes replay from similar-deal hard block.
    let d1 = DealIdentity {
        org: &org,
        supplier: &supplier,
        number: "UPD-42",
        date: BusinessDate::parse("2026-12-20")?,
        total: Money::new(125_000, CurrencyCode::RUB)?,
    };
    let d2 = DealIdentity {
        total: Money::new(125_001, CurrencyCode::RUB)?,
        ..d1
    };
    assert_eq!(
        classify_deal_candidate(
            &pdf_ref,
            &pdf_ref,
            &d1,
            OriginalSource::Scan,
            1,
            &d1,
            OriginalSource::Scan,
            &draft_id,
        ),
        UploadClassification::SameBytesReplay
    );
    assert_eq!(
        classify_deal_candidate(
            &pdf_ref,
            &blob_ref_for(good_photo),
            &d2,
            OriginalSource::Scan,
            1,
            &d1,
            OriginalSource::Scan,
            &draft_id,
        ),
        UploadClassification::SimilarDealHardBlock {
            reason: "POSSIBLE_DUPLICATE_HARD_BLOCK"
        }
    );
    Ok(())
}
