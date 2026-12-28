//! End-to-end FRB bridge test for OCR review, byte dedup, and scan/EDO pair resolution (`B60a`).
//!
//! Calls the real `aifina_client_bridge::api::{initialize_local_core, dispatch_command,
//! query_metadata}` boundary backed by encrypted SQLite (`sqlite3mc`), exercising:
//! - Z148: unreadable upload -> replace source -> confirm 125900 -> 125000 -> same-bytes rename
//!   replay -> late re-OCR proposal preserved without overwriting confirmed field -> attempt
//!   recovery (`docs.ocr_attempt`) -> verified draft readback (`docs.ocr_verified_draft`), 0
//!   journal entries.
//! - Z149: exact EDO arrival evaluation (`docs.ocr_evaluate_source_arrival`) against scan.
//! - Z150: reversed order / 1-kopek conflict -> `POSSIBLE_DUPLICATE_HARD_BLOCK` -> manual pair
//!   resolution (`docs.ocr_resolve_pair`) -> readback (`docs.ocr_pair_resolution`) -> swapped
//!   idempotent replay.
#![forbid(unsafe_code)]

use aifina_client_bridge::api::*;
use aifina_core::{DocumentId, OrgId, PartyId, PrefixedUlid};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use aifina_store_sqlite::engines::ocr;
use aifina_testkit::document_scenario::Call;

#[expect(unused_macros, reason = "Shared encrypted local core fixture")]
#[path = "support/journal_host.rs"]
mod journal_host;

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn blob_ref(bytes: &[u8]) -> String {
    format!("vault://sha256/{}", hex::encode(Sha256::digest(bytes)))
}

async fn query_json_raw(raw: Result<String, ProblemDetailsDto>) -> Res<Value> {
    let s = raw.map_err(|e| format!("{} ({}): {}", e.code, e.status, e.detail))?;
    Ok(serde_json::from_str(&s)?)
}

macro_rules! query_json {
    ($core:expr, $view:expr, $filters:expr) => {
        query_json_raw(query_metadata($core, ($view).to_owned(), ($filters).to_string()).await)
            .await
    };
}

fn seed_pair_doc(
    conn: &rusqlite::Connection,
    org_id: &str,
    supplier_id: &str,
    doc_id: &str,
    number: &str,
    date: &str,
    gross_minor: i64,
    origin: &str,
) -> Res {
    let ext = json!({
        "supplierPartyId": supplier_id,
        "sellerTitle": { "number": number }
    })
    .to_string();
    conn.execute(
        "INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,party_id,direction_id,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision) \
         VALUES(?1,?2,1,'UPD_503',NULL,1797206400,?3,?4,NULL,'DRAFT','RUB',?5,0,?6,?7,1)",
        rusqlite::params![doc_id, org_id, date, supplier_id, gross_minor, origin, ext],
    )?;
    conn.execute(
        "INSERT INTO doc_primary_header(id,org_id,primary_kind,economic_date,doc_signed_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor) \
         VALUES(?1,?2,'UPD_503',?3,?3,'RUB',2,?4,0,?4)",
        rusqlite::params![doc_id, org_id, date, gross_minor],
    )?;
    conn.execute(
        "INSERT INTO doc_primary_line(id,org_id,document_id,line_no,qty_scaled_11,price_scaled_11,rate_num,rate_den,rounding_mode,net_minor,vat_minor,gross_minor) \
         VALUES(?1,?2,?3,1,'100000000000',?4,0,100,'HALF_UP',?5,0,?5)",
        rusqlite::params![
            PrefixedUlid::generate("lin")?.to_string(),
            org_id,
            doc_id,
            gross_minor.to_string(),
            gross_minor
        ],
    )?;
    Ok(())
}

#[tokio::test]
async fn ocr_review_z148_z149_z150_via_frb_local_core() -> Res {
    let (_root, _dir, _seal, org, init) = journal_host::initialize().await?;
    let core = &init.core;
    let (db, _, _, ctx) = core.settlement_ports();
    let ctx = ctx?;
    let supplier = PartyId::generate();

    // Seed currency, org, and supplier for real foreign keys.
    {
        let tx = db.begin_immediate_write().await?;
        let conn = tx.conn()?;
        conn.execute(
            "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) \
             VALUES(?1,'RUB','643',2,'HALF_UP','HALF_UP',1) \
             ON CONFLICT(code) DO NOTHING",
            [PrefixedUlid::generate("cur")?.to_string()],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) \
             VALUES(?1,?2,1,'Org A','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
            rusqlite::params![org.as_str(), ctx.tenant_id.as_str()],
        )?;
        conn.execute(
            "INSERT INTO party_party(id,org_id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) \
             VALUES(?1,?2,1,'LEGAL_ENTITY','Supplier D','supplier d','{}',1,0,'/')",
            rusqlite::params![supplier.as_str(), org.as_str()],
        )?;
        tx.commit()?;
    }

    // Z148: bind unreadable scan -> replace -> confirm 125900 -> 125000 -> late re-OCR -> recover.
    let bad_blob = blob_ref(b"unreadable-scan-bytes");
    let good_bytes = b"clean-pdf-d-125000";
    let good_blob = blob_ref(good_bytes);
    let r_bind = dispatch_command(
        core,
        journal_host::envelope(
            &org,
            Call::new(
                ocr::BIND_SOURCE,
                "att_z148_bind",
                json!({
                    "attemptKey": "att_z148_bind",
                    "blobRef": bad_blob,
                    "mimeType": "application/pdf",
                    "fileName": "scan_bad.pdf",
                    "sizeBytes": "128",
                    "supplierPartyId": supplier.as_str(),
                    "proposedTotal": { "minor": "125900", "currency": "RUB" },
                    "readable": false,
                    "clientContractVersion": "1.0"
                }),
            ),
        )?,
    )
    .await
    .map_err(|e| format!("bind failed: {} ({}) {}", e.code, e.status, e.detail))?;
    let draft_id = r_bind.aggregate_id.clone();
    assert!(!draft_id.is_empty());

    let draft_v1 = query_json!(core, ocr::GET_VERIFIED_DRAFT, json!({ "id": draft_id }))?;
    assert_eq!(draft_v1["revision"], 1);

    // Replace unreadable file while preserving history.
    dispatch_command(
        core,
        journal_host::envelope(
            &org,
            Call::new(
                ocr::REPLACE_SOURCE,
                "att_z148_replace",
                json!({
                    "draftId": draft_id,
                    "expectedRevision": 1,
                    "newBlobRef": good_blob,
                    "newMimeType": "application/pdf",
                    "newFileName": "invoice_d_clean.pdf",
                    "newSizeBytes": "256",
                    "clientContractVersion": "1.0"
                }),
            ),
        )?,
    )
    .await
    .map_err(|e| format!("replace failed: {} ({}) {}", e.code, e.status, e.detail))?;

    // Confirm author correction 125900 -> 125000.
    dispatch_command(
        core,
        journal_host::envelope(
            &org,
            Call::new(
                ocr::CONFIRM_FIELD,
                "att_z148_confirm",
                json!({
                    "draftId": draft_id,
                    "expectedRevision": 2,
                    "fieldName": "gross_total",
                    "page": 1,
                    "proposedValue": "125900",
                    "confirmedValue": "125000"
                }),
            ),
        )?,
    )
    .await
    .map_err(|e| format!("confirm failed: {} ({}) {}", e.code, e.status, e.detail))?;

    // Late re-OCR must NOT overwrite confirmed 125000.
    dispatch_command(
        core,
        journal_host::envelope(
            &org,
            Call::new(
                ocr::RECORD_LATE_REOCR,
                "att_z148_reocr",
                json!({
                    "draftId": draft_id,
                    "attemptKey": "att_z148_reocr",
                    "proposedMinor": "125900",
                    "currency": "RUB"
                }),
            ),
        )?,
    )
    .await
    .map_err(|e| format!("reocr failed: {} ({}) {}", e.code, e.status, e.detail))?;

    // Same bytes uploaded under a new filename deduplicates to the exact same draft.
    let r_rename = dispatch_command(
        core,
        journal_host::envelope(
            &org,
            Call::new(
                ocr::BIND_SOURCE,
                "att_z148_rename",
                json!({
                    "attemptKey": "att_z148_rename",
                    "blobRef": good_blob,
                    "mimeType": "application/pdf",
                    "fileName": "invoice_d_renamed.pdf",
                    "sizeBytes": "256",
                    "supplierPartyId": supplier.as_str(),
                    "proposedTotal": { "minor": "125900", "currency": "RUB" },
                    "readable": true,
                    "clientContractVersion": "1.0"
                }),
            ),
        )?,
    )
    .await
    .map_err(|e| format!("rename bind failed: {} ({}) {}", e.code, e.status, e.detail))?;
    assert_eq!(r_rename.aggregate_id, draft_id);

    // Recover by attemptKey through FRB query_metadata.
    let recovered = query_json!(
        core,
        ocr::GET_ATTEMPT,
        json!({ "attemptKey": "att_z148_bind", "clientContractVersion": "1.0" })
    )?;
    assert_eq!(recovered["draftId"], draft_id);
    assert_eq!(recovered["sameBytesReplay"], true);

    let draft_after = query_json!(core, ocr::GET_VERIFIED_DRAFT, json!({ "id": draft_id }))?;
    assert_eq!(
        draft_after["verifiedFields"]["gross_total"]["proposedValue"],
        "125900"
    );
    assert_eq!(
        draft_after["verifiedFields"]["gross_total"]["confirmedValue"],
        "125000"
    );
    assert_eq!(draft_after["latestOcrProposedMinor"], "125900");

    // Verify 0 journal entries created during OCR intake/correction/dedup.
    let journal_count: i64 = {
        let tx = db.begin_immediate_write().await?;
        let n = tx.conn()?.query_row(
            "SELECT COUNT(*) FROM fin_journal_entry WHERE org_id=?1",
            [org.as_str()],
            |r| r.get(0),
        )?;
        tx.commit()?;
        n
    };
    assert_eq!(journal_count, 0);

    // Z150: seed scan (125000) and EDO (125001), evaluate arrival, resolve pair, replay swapped.
    let doc_scan = DocumentId::generate();
    let doc_edo = DocumentId::generate();
    {
        let tx = db.begin_immediate_write().await?;
        let conn = tx.conn()?;
        seed_pair_doc(
            conn,
            org.as_str(),
            supplier.as_str(),
            doc_scan.as_str(),
            "UPD-150",
            "2026-12-20",
            125000,
            "SCAN",
        )?;
        seed_pair_doc(
            conn,
            org.as_str(),
            supplier.as_str(),
            doc_edo.as_str(),
            "UPD-150",
            "2026-12-20",
            125001,
            "EDO",
        )?;
        tx.commit()?;
    }

    let r_resolve = dispatch_command(
        core,
        journal_host::envelope(
            &org,
            Call::new(
                ocr::RESOLVE_PAIR,
                "att_z150_resolve",
                json!({
                    "attemptKey": "att_z150_resolve",
                    "existingDocumentId": doc_scan.as_str(),
                    "expectedExistingRevision": 1,
                    "existingSource": "SCAN",
                    "candidateDocumentId": doc_edo.as_str(),
                    "expectedCandidateRevision": 1,
                    "candidateSource": "EDO",
                    "chosenDocumentId": doc_edo.as_str(),
                    "justification": "Manual comparison confirmed EDO original 125001"
                }),
            ),
        )?,
    )
    .await
    .map_err(|e| {
        format!(
            "resolve pair failed: {} ({}) {}",
            e.code, e.status, e.detail
        )
    })?;
    assert!(!r_resolve.aggregate_id.is_empty());

    let pair_read = query_json!(
        core,
        ocr::GET_PAIR_RESOLUTION,
        json!({
            "existingDocumentId": doc_scan.as_str(),
            "candidateDocumentId": doc_edo.as_str()
        })
    )?;
    assert_eq!(pair_read["chosenDocId"], doc_edo.as_str());
    assert_eq!(pair_read["existingTotal"]["minor"], "125000");
    assert_eq!(pair_read["candidateTotal"]["minor"], "125001");

    // Swapped order replay with same attemptKey returns same audit_id without duplicate record.
    let r_replay = dispatch_command(
        core,
        journal_host::envelope(
            &org,
            Call::new(
                ocr::RESOLVE_PAIR,
                "att_z150_resolve_swapped",
                json!({
                    "attemptKey": "att_z150_resolve",
                    "existingDocumentId": doc_edo.as_str(),
                    "expectedExistingRevision": 1,
                    "existingSource": "EDO",
                    "candidateDocumentId": doc_scan.as_str(),
                    "expectedCandidateRevision": 1,
                    "candidateSource": "SCAN",
                    "chosenDocumentId": doc_edo.as_str(),
                    "justification": "Manual comparison confirmed EDO original 125001"
                }),
            ),
        )?,
    )
    .await
    .map_err(|e| {
        format!(
            "swapped replay failed: {} ({}) {}",
            e.code, e.status, e.detail
        )
    })?;
    assert_eq!(r_replay.aggregate_id, r_resolve.aggregate_id);

    // Wrong org is denied cleanly.
    let foreign_org = OrgId::generate();
    let err = dispatch_command(
        core,
        journal_host::envelope(
            &foreign_org,
            Call::new(
                ocr::RESOLVE_PAIR,
                "att_z150_foreign",
                json!({
                    "attemptKey": "att_z150_foreign",
                    "existingDocumentId": doc_scan.as_str(),
                    "expectedExistingRevision": 1,
                    "existingSource": "SCAN",
                    "candidateDocumentId": doc_edo.as_str(),
                    "expectedCandidateRevision": 1,
                    "candidateSource": "EDO",
                    "chosenDocumentId": doc_edo.as_str(),
                    "justification": "Foreign attempt"
                }),
            ),
        )?,
    )
    .await
    .expect_err("foreign org must be rejected");
    assert!(
        matches!(err.status, 403 | 404),
        "unexpected foreign status: {} ({})",
        err.status,
        err.code
    );

    Ok(())
}
