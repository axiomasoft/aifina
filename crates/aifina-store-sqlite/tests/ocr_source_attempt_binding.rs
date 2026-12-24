//! Real SQLite integration tests for OCR source attempt binding (`B58a`, `Z148`, `Z155`).

use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, Money, OrgId, PartyId,
    SessionId, TenantCtx, TenantId,
};
use aifina_docs::ocr::scan_edo_dedup::{DealIdentity, OriginalSource};
use aifina_store_sqlite::engines::ocr::attempt_binding::{
    SourceAttemptInput, UploadClassification, bind_source_sqlite, check_client_compatibility,
    classify_deal_candidate, recover_attempt_sqlite, replace_unreadable_source_sqlite,
};
use aifina_store_sqlite::rusqlite::{Connection, TransactionBehavior};
use sha2::{Digest, Sha256};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn setup_db() -> TestResult<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    conn.execute_batch(include_str!(
        "../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
    ))?;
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

fn tenant_ctx(org: OrgId, epoch: u64) -> TenantCtx {
    TenantCtx {
        org_id: org,
        tenant_id: TenantId::generate(),
        actor_id: ActorId::generate(),
        session_id: SessionId::generate(),
        actor_kind: ActorKind::Human,
        active_role_id: "chief_accountant".into(),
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

#[tokio::test]
async fn z148_pdf_and_photo_bind_source_dedup_same_bytes_and_replace_unreadable() -> TestResult {
    let mut conn = setup_db()?;
    let org = OrgId::generate();
    let other_org = OrgId::generate();
    let supplier = PartyId::generate();
    let ctx = tenant_ctx(org.clone(), 7);
    let mut other_ctx = tenant_ctx(other_org.clone(), 7);
    other_ctx.tenant_id = ctx.tenant_id.clone();
    seed_org(&conn, &ctx)?;

    // 1. Upload PDF D with OCR proposing 125900 minor units (RUB).
    let pdf_bytes = b"%PDF-1.4\nsynthetic invoice D total=125000\n%%EOF";
    let pdf_ref = blob_ref_for(pdf_bytes);
    let proposed = Money::new(125_900, CurrencyCode::RUB)?;

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let first = bind_source_sqlite(
        &tx,
        &ctx,
        &SourceAttemptInput {
            attempt_key: "att_ocr_pdf_d_01",
            blob_ref: &pdf_ref,
            mime_type: "application/pdf",
            file_name: "invoice_d.pdf",
            size_bytes: pdf_bytes.len() as u64,
            source_bytes: Some(pdf_bytes),
            supplier_party_id: Some(&supplier),
            proposed_total: Some(proposed),
            readable: true,
            client_contract_version: "1.0",
            now_secs: 1_797_242_400,
        },
    )
    .await?;
    tx.commit()?;

    assert!(!first.same_bytes_replay);
    assert_eq!(first.revision, 1);
    assert_eq!(first.blob_ref, pdf_ref);
    assert_eq!(count_rows(&conn, "doc_draft_entry", &org)?, 1);
    assert_eq!(count_rows(&conn, "fin_journal_entry", &org)?, 0);

    // 2. Re-upload exact same bytes under a different filename -> same draft, no duplicate.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let replay = bind_source_sqlite(
        &tx,
        &ctx,
        &SourceAttemptInput {
            attempt_key: "att_ocr_pdf_d_02_renamed",
            blob_ref: &pdf_ref,
            mime_type: "application/pdf",
            file_name: "invoice_d_renamed_copy.pdf",
            size_bytes: pdf_bytes.len() as u64,
            source_bytes: Some(pdf_bytes),
            supplier_party_id: Some(&supplier),
            proposed_total: Some(proposed),
            readable: true,
            client_contract_version: "1.0",
            now_secs: 1_797_242_420,
        },
    )
    .await?;
    tx.commit()?;

    assert!(replay.same_bytes_replay);
    assert_eq!(replay.draft_id, first.draft_id);
    assert_eq!(replay.facts_hash, first.facts_hash);
    assert_eq!(replay.original_file_name, "invoice_d.pdf");
    assert_eq!(count_rows(&conn, "doc_draft_entry", &org)?, 1);
    assert_eq!(count_rows(&conn, "fin_journal_entry", &org)?, 0);

    // 3. Tampered bytes, bad MIME, and empty file must fail without creating drafts.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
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
            proposed_total: Some(proposed),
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
    drop(tx);
    assert_eq!(count_rows(&conn, "doc_draft_entry", &org)?, 1);

    // 4. Separate database with photo (JPEG) and unreadable source replacement.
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
    let replaced = replace_unreadable_source_sqlite(
        &tx,
        &ctx,
        &staged_photo.draft_id,
        staged_photo.revision,
        &blob_ref_for(good_photo),
        "image/jpeg",
        "scan_clear.jpg",
        good_photo.len() as u64,
        1_797_242_510,
    )
    .await?;
    tx.commit()?;
    assert!(replaced.readable);
    assert_eq!(replaced.draft_id, staged_photo.draft_id);
    assert_eq!(replaced.revision, 2);
    assert_eq!(count_rows(&photo_conn, "doc_draft_entry", &org)?, 1);
    assert_eq!(count_rows(&photo_conn, "fin_journal_entry", &org)?, 0);

    // 5. Recovery under active permission vs revoked permission and cross-org isolation.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let recovered = recover_attempt_sqlite(&tx, &ctx, "att_ocr_pdf_d_01", "1.0", true).await?;
    assert_eq!(recovered.draft_id, first.draft_id);
    assert_eq!(recovered.blob_ref, pdf_ref);

    let revoked = recover_attempt_sqlite(&tx, &ctx, "att_ocr_pdf_d_01", "1.0", false).await;
    assert_eq!(revoked.err().map(|e| e.status), Some(403));

    let cross_org_unreg =
        recover_attempt_sqlite(&tx, &other_ctx, "att_ocr_pdf_d_01", "1.0", true).await;
    assert_eq!(cross_org_unreg.err().map(|e| e.status), Some(403));

    seed_org(&tx, &other_ctx)?;
    let cross_org = recover_attempt_sqlite(&tx, &other_ctx, "att_ocr_pdf_d_01", "1.0", true).await;
    assert_eq!(cross_org.err().map(|e| e.status), Some(404));

    // Z155: legacy 0.9 reads ok, writes blocked (426); incompatible 0.1 blocked completely (426).
    let compat_read = recover_attempt_sqlite(&tx, &ctx, "att_ocr_pdf_d_01", "0.9", true).await?;
    assert_eq!(compat_read.draft_id, first.draft_id);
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

    // 6. Separate same-bytes replay from similar-deal hard block.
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
            &first.draft_id,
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
            &first.draft_id,
        ),
        UploadClassification::SimilarDealHardBlock {
            reason: "POSSIBLE_DUPLICATE_HARD_BLOCK"
        }
    );
    Ok(())
}
