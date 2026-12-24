//! Real SQLite integration tests for author-verified OCR field overlays (`B58b`, `Z148`, `Z150`).

use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, Money, OrgId, PartyId,
    SessionId, TenantCtx, TenantId,
};
use aifina_docs::ocr::scan_edo_dedup::{DealIdentity, OriginalSource};
use aifina_store_sqlite::engines::ocr::{
    attempt_binding::{SourceAttemptInput, bind_source_sqlite},
    verified_fields::{
        SourceArrivalDecision, confirm_field_edit_sqlite, evaluate_source_arrival,
        export_confirmed_for_f06_sqlite, read_snapshot_sqlite, record_late_reocr_proposal_sqlite,
    },
};
use aifina_store_sqlite::rusqlite::{Connection, TransactionBehavior};
use serde_json::Value;
use sha2::{Digest, Sha256};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn setup_db(ctx: &TenantCtx) -> TestResult<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    conn.execute_batch(include_str!(
        "../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
    ))?;
    conn.execute(
        "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) \
         VALUES(?1,?2,1,'Org A','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
        [ctx.org_id.as_str(), ctx.tenant_id.as_str()],
    )?;
    Ok(conn)
}

fn tenant_ctx(org: OrgId, tenant: TenantId, epoch: u64) -> TenantCtx {
    TenantCtx {
        org_id: org,
        tenant_id: tenant,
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

#[tokio::test]
async fn z148_author_fix_survives_late_reocr_and_stale_device_conflict() -> TestResult {
    let org = OrgId::generate();
    let tenant = TenantId::generate();
    let supplier = PartyId::generate();
    let author_1 = tenant_ctx(org.clone(), tenant.clone(), 7);
    let mut author_2 = tenant_ctx(org.clone(), tenant, 7);
    author_2.actor_id = ActorId::generate();

    let mut conn = setup_db(&author_1)?;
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

    // 2. Author confirms 125000 on page 1 over OCR proposal 125900.
    let confirmed = confirm_field_edit_sqlite(
        &tx,
        &author_1,
        &bound.draft_id,
        bound.revision,
        "gross_total",
        1,
        "125900",
        "125000",
        1_797_242_610,
    )
    .await?;
    tx.commit()?;

    assert_eq!(confirmed.revision, 2);
    assert_eq!(confirmed.last_confirmed_revision, 2);
    let overlay = &confirmed.verified_fields["gross_total"];
    assert_eq!(overlay.page, 1);
    assert_eq!(overlay.proposed_value, "125900");
    assert_eq!(overlay.confirmed_value, "125000");

    // 3. Late re-OCR proposes 125900 again -> MUST NOT revert confirmed 125000.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let after_reocr = record_late_reocr_proposal_sqlite(
        &tx,
        &author_1,
        &bound.draft_id,
        "att_b58b_reocr_late_02",
        "125900",
        "RUB",
        1_797_242_620,
    )
    .await?;
    tx.commit()?;

    assert_eq!(after_reocr.revision, 2);
    assert_eq!(
        after_reocr.verified_fields["gross_total"].confirmed_value,
        "125000"
    );
    assert_eq!(
        after_reocr.verified_fields["gross_total"].proposed_value,
        "125900"
    );
    assert_eq!(
        after_reocr.latest_ocr_proposed_minor.as_deref(),
        Some("125900")
    );
    assert_eq!(after_reocr.ocr_history_len, 2);

    // 4. Stale concurrent edit from second device (expected_revision=1) -> 409 preserving 125000.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let stale_err = confirm_field_edit_sqlite(
        &tx,
        &author_2,
        &bound.draft_id,
        1,
        "gross_total",
        1,
        "125900",
        "125001",
        1_797_242_630,
    )
    .await
    .expect_err("stale revision must return 409");
    assert_eq!(stale_err.status, 409);
    let conflict_detail: Value = serde_json::from_str(
        stale_err
            .instance
            .as_deref()
            .ok_or("missing conflict payload")?,
    )?;
    assert_eq!(conflict_detail["currentConfirmedValue"], "125000");
    assert_eq!(conflict_detail["unacceptedConfirmedValue"], "125001");
    assert_eq!(conflict_detail["proposedValue"], "125900");

    // 5. F06 handoff exports ONLY confirmed 125000 (not 125900) and re-checks permission.
    let f06 = export_confirmed_for_f06_sqlite(&tx, &author_1, &bound.draft_id, true).await?;
    assert_eq!(f06.confirmed_fields["gross_total"], "125000");
    assert_eq!(f06.ocr_proposals_for_comparison["gross_total"], "125900");
    assert_eq!(f06.field_pages["gross_total"], 1);
    assert_eq!(f06.confirmed_revision, 2);

    let revoked_export =
        export_confirmed_for_f06_sqlite(&tx, &author_1, &bound.draft_id, false).await;
    assert_eq!(revoked_export.err().map(|e| e.status), Some(403));
    let revoked_read = read_snapshot_sqlite(&tx, &author_1, &bound.draft_id, false).await;
    assert_eq!(revoked_read.err().map(|e| e.status), Some(403));
    drop(tx);

    // Confirm exactly 1 draft and 0 journal entries.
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
    assert_eq!(drafts, 1);
    assert_eq!(journals, 0);

    // 6. Z150 asymmetric EDO/scan arrival order + 1-kopek drift + revocation.
    let scan_125000 = DealIdentity {
        org: &org,
        supplier: &supplier,
        number: "UPD-90",
        date: BusinessDate::parse("2026-12-20")?,
        total: Money::new(125_000, CurrencyCode::RUB)?,
    };
    let edo_125001 = DealIdentity {
        total: Money::new(125_001, CurrencyCode::RUB)?,
        ..scan_125000
    };

    // EDO first, then scan -> stopped!
    assert_eq!(
        evaluate_source_arrival(
            true,
            &scan_125000,
            OriginalSource::Scan,
            1,
            &scan_125000,
            OriginalSource::Edo,
            &bound.draft_id,
        )?,
        SourceArrivalDecision::AutoMergeStopped {
            reason: "POSSIBLE_DUPLICATE_HARD_BLOCK",
            existing_source: OriginalSource::Edo,
            incoming_source: OriginalSource::Scan,
            existing_total_minor: "125000".into(),
            incoming_total_minor: "125000".into(),
        }
    );

    // Scan 125000 first, then EDO 125001 (1 line) -> stopped!
    assert_eq!(
        evaluate_source_arrival(
            true,
            &edo_125001,
            OriginalSource::Edo,
            1,
            &scan_125000,
            OriginalSource::Scan,
            &bound.draft_id,
        )?,
        SourceArrivalDecision::AutoMergeStopped {
            reason: "POSSIBLE_DUPLICATE_HARD_BLOCK",
            existing_source: OriginalSource::Scan,
            incoming_source: OriginalSource::Edo,
            existing_total_minor: "125000".into(),
            incoming_total_minor: "125001".into(),
        }
    );

    // Scan 125000 first, then exact EDO 125000 -> attaches to existing record (no second group).
    assert_eq!(
        evaluate_source_arrival(
            true,
            &scan_125000,
            OriginalSource::Edo,
            1,
            &scan_125000,
            OriginalSource::Scan,
            &bound.draft_id,
        )?,
        SourceArrivalDecision::AttachExactEdo {
            target_doc_id: bound.draft_id.clone(),
        }
    );

    // Revoked permission closes both sources (403).
    assert_eq!(
        evaluate_source_arrival(
            false,
            &scan_125000,
            OriginalSource::Edo,
            1,
            &scan_125000,
            OriginalSource::Scan,
            &bound.draft_id,
        )
        .err()
        .map(|e| e.status),
        Some(403)
    );
    Ok(())
}
