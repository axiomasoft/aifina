//! Real SQLite integration tests for manual scan/EDO pair resolution (`B59b`, `Z150`).
//!
//! Exercises the real `adapters::tax::command` (`docs.ocr_resolve_pair`) and
//! `adapters::tax::query` (`docs.ocr_pair_resolution`) router, real RBAC (`authorize`),
//! `policy_epoch` checks (`p7 -> p8`), `doc_primary_dedup_idx` / `doc_edo_envelope` /
//! `doc_attachment` confirmed-original guards, org-scoped `attempt_key` uniqueness,
//! and order-independent idempotent replay.

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, CurrencyCode, DocumentId, Money, OrgId, PartyId,
    PrefixedUlid, SessionId, TenantCtx, TenantId,
};
use aifina_docs::ocr::scan_edo_dedup::OriginalSource;
use aifina_store_sqlite::adapters::tax;
use aifina_store_sqlite::engines::ocr::{
    self,
    pair_resolution::{
        PairResolutionInput, PairResolutionRecord, read_pair_resolution_sqlite, resolve_pair_sqlite,
    },
};
use aifina_store_sqlite::rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn setup_db(ctx: &TenantCtx, supplier: &PartyId) -> Res<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    conn.execute_batch(include_str!(
        "../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
    ))?;
    conn.execute_batch(include_str!("../sql/sys_outbox.sql"))?;
    let rub_id = PrefixedUlid::generate("cur")?.to_string();
    conn.execute(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) \
         VALUES(?1,'RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING",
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

fn tenant_ctx(org: OrgId, tenant: TenantId, role: &str, epoch: u64, dirs: &str) -> TenantCtx {
    TenantCtx {
        org_id: org,
        tenant_id: tenant,
        actor_id: ActorId::generate(),
        session_id: SessionId::generate(),
        actor_kind: ActorKind::Human,
        active_role_id: role.into(),
        staff_epoch: 1,
        policy_epoch: epoch,
        visible_direction_ids: dirs.into(),
        read_sensitive: true,
        correlation_id: CommandReceiptId::generate(),
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn seed_doc(
    conn: &Connection,
    ctx: &TenantCtx,
    supplier: &PartyId,
    number: &str,
    gross_minor: i64,
    revision: i64,
    status: &str,
) -> Res<DocumentId> {
    let doc_id = DocumentId::generate();
    let ext = json!({
        "supplierPartyId": supplier.as_str(),
        "sellerTitle": { "number": number }
    })
    .to_string();
    let (doc_number, posted_at, posted_by) = if status == "DRAFT" {
        (None, None, None)
    } else {
        (Some(number), Some(100_i64), Some(ctx.actor_id.as_str()))
    };
    conn.execute(
        "INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,party_id,direction_id,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision) \
         VALUES(?1,?2,1,'UPD_503',?3,1797206400,'2026-12-20',?4,NULL,?5,'RUB',?6,0,'EDO',?7,?8,?9,?10)",
        params![
            doc_id.as_str(),
            ctx.org_id.as_str(),
            doc_number,
            supplier.as_str(),
            status,
            gross_minor,
            ext,
            posted_at,
            posted_by,
            revision
        ],
    )?;
    conn.execute(
        "INSERT INTO doc_primary_header(id,org_id,primary_kind,economic_date,doc_signed_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor) \
         VALUES(?1,?2,'UPD_503','2026-12-20','2026-12-20','RUB',2,?3,0,?3)",
        params![doc_id.as_str(), ctx.org_id.as_str(), gross_minor],
    )?;
    Ok(doc_id)
}

fn seed_scan_attachment(conn: &Connection, ctx: &TenantCtx, doc_id: &DocumentId) -> Res {
    let draft_id = DocumentId::generate();
    let att_id = PrefixedUlid::generate("att")?.to_string();
    let digest = hex::encode(Sha256::digest(doc_id.as_str().as_bytes()));
    let s3_key = format!("vault://sha256/{digest}");
    conn.execute(
        "INSERT INTO doc_draft_entry(org_id,id,created_at,status,source,proposed_fields,revision,deal_fingerprint,bec_quarantine_flag) \
         VALUES(?1,?2,1,'DRAFT','OCR','{}',1,?3,0)",
        params![ctx.org_id.as_str(), draft_id.as_str(), s3_key],
    )?;
    conn.execute(
        "INSERT INTO doc_attachment(org_id,id,created_at,document_id,draft_id,s3_key,sha256,ocr_result,litigation_hold) \
         VALUES(?1,?2,1,?3,?4,?5,?6,'{}',0)",
        params![
            ctx.org_id.as_str(),
            att_id,
            doc_id.as_str(),
            draft_id.as_str(),
            s3_key,
            digest
        ],
    )?;
    Ok(())
}

fn seed_dedup_row(
    conn: &Connection,
    ctx: &TenantCtx,
    supplier: &PartyId,
    doc_id: &DocumentId,
    number: &str,
    gross_minor: i64,
    source: &str,
) -> Res {
    let fp = hex::encode(Sha256::digest(format!("{number}:{gross_minor}").as_bytes()));
    conn.execute(
        "INSERT INTO doc_primary_dedup_idx(org_id,id,supplier_party_id,document_number,document_date,currency_code,gross_minor,line_count,original_source,deal_fingerprint_sha256) \
         VALUES(?1,?2,?3,?4,'2026-12-20','RUB',?5,1,?6,?7)",
        params![
            ctx.org_id.as_str(),
            doc_id.as_str(),
            supplier.as_str(),
            number,
            gross_minor,
            source,
            fp
        ],
    )?;
    Ok(())
}

fn seed_edo_envelope(
    conn: &Connection,
    ctx: &TenantCtx,
    doc_id: &DocumentId,
    message_id: &str,
) -> Res<DocumentId> {
    let env_id = DocumentId::generate();
    conn.execute(
        "INSERT INTO doc_edo_envelope(org_id,id,operator_code,box_id,document_id,counterparty_participant_id,message_id,entity_id) \
         VALUES(?1,?2,'DIADOC','box-a',?3,'2BM-supplier-s',?4,'ent-1')",
        params![
            ctx.org_id.as_str(),
            env_id.as_str(),
            doc_id.as_str(),
            message_id
        ],
    )?;
    conn.execute(
        "INSERT INTO doc_edo_artifact(org_id,id,edo_state,custody_refs_jcs) \
         VALUES(?1,?2,'IN_RECEIVED_RAW','[]')",
        params![ctx.org_id.as_str(), env_id.as_str()],
    )?;
    Ok(env_id)
}

fn count_resolutions(conn: &Connection, org: &OrgId) -> Res<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM sys_audit_record WHERE org_id=?1 AND action='OCR_PAIR_RESOLVED'",
        [org.as_str()],
        |r| r.get(0),
    )?)
}

fn count_outbox(conn: &Connection, org: &OrgId) -> Res<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM sync_outbox WHERE org_id=?1 AND item_type='docs.ocr_resolve_pair'",
        [org.as_str()],
        |r| r.get(0),
    )?)
}

#[tokio::test]
async fn manual_pair_resolution_via_router_authz_originals_replay_and_conflicts() -> Res {
    let org = OrgId::generate();
    let tenant = TenantId::generate();
    let supplier = PartyId::generate();
    let actor_a = tenant_ctx(org.clone(), tenant.clone(), "chief_accountant", 7, "*");
    let actor_b = tenant_ctx(org.clone(), tenant.clone(), "chief_accountant", 7, "*");
    let mut conn = setup_db(&actor_a, &supplier)?;

    let scan_125000 = seed_doc(&conn, &actor_a, &supplier, "UPD-150", 125_000, 2, "DRAFT")?;
    seed_scan_attachment(&conn, &actor_a, &scan_125000)?;
    let edo_125001 = seed_doc(&conn, &actor_a, &supplier, "UPD-150", 125_001, 1, "DRAFT")?;
    let third_doc = seed_doc(&conn, &actor_a, &supplier, "UPD-150", 125_002, 1, "DRAFT")?;

    // 1. Role lacking doc.primary.draft (cfo) and role lacking edo.envelope.read (warehouse) -> 403.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let no_draft_ctx = tenant_ctx(org.clone(), tenant.clone(), "cfo", 7, "*");
    let err_no_draft = tax::command(
        &tx,
        &no_draft_ctx,
        ocr::RESOLVE_PAIR,
        &json!({
            "attemptKey": "att_denied_cfo",
            "existingDocumentId": scan_125000,
            "expectedExistingRevision": 2,
            "existingSource": "SCAN",
            "candidateDocumentId": edo_125001,
            "expectedCandidateRevision": 1,
            "candidateSource": "EDO",
            "chosenDocumentId": scan_125000,
            "justification": "Denied write"
        }),
        "idem_denied_cfo",
        1_797_242_690,
    )
    .expect_err("role lacking doc.primary.draft must be denied");
    assert_eq!(err_no_draft.status, 403);
    assert!(
        err_no_draft.detail.contains("doc.primary.draft"),
        "expected doc.primary.draft denial, got: {}",
        err_no_draft.detail
    );

    let no_edo_ctx = tenant_ctx(org.clone(), tenant.clone(), "warehouse_marketplace", 7, "*");
    let err_no_edo = tax::command(
        &tx,
        &no_edo_ctx,
        ocr::RESOLVE_PAIR,
        &json!({
            "attemptKey": "att_denied_edo",
            "existingDocumentId": scan_125000,
            "expectedExistingRevision": 2,
            "existingSource": "SCAN",
            "candidateDocumentId": edo_125001,
            "expectedCandidateRevision": 1,
            "candidateSource": "EDO",
            "chosenDocumentId": scan_125000,
            "justification": "Denied EDO access"
        }),
        "idem_denied_edo",
        1_797_242_691,
    )
    .expect_err("role lacking edo.envelope.read must be denied on EDO pair");
    assert_eq!(err_no_edo.status, 403);
    assert!(
        err_no_edo.detail.contains("edo.envelope.read"),
        "expected edo.envelope.read denial, got: {}",
        err_no_edo.detail
    );

    // 2. Stale revision before committing -> 409, 0 records written.
    let stale = tax::command(
        &tx,
        &actor_a,
        ocr::RESOLVE_PAIR,
        &json!({
            "attemptKey": "att_stale",
            "existingDocumentId": scan_125000,
            "expectedExistingRevision": 1,
            "existingSource": "SCAN",
            "candidateDocumentId": edo_125001,
            "expectedCandidateRevision": 1,
            "candidateSource": "EDO",
            "chosenDocumentId": scan_125000,
            "justification": "Confirmed scan matches signed PDF"
        }),
        "idem_stale",
        1_797_242_700,
    )
    .expect_err("stale revision must fail");
    assert_eq!(stale.status, 409);
    assert_eq!(stale.code, "aifina.ocr.pair_version_stale");
    drop(tx);
    assert_eq!(count_resolutions(&conn, &org)?, 0);

    // 3. Actor A commits manual selection via real tax::command router.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let raw_saved = tax::command(
        &tx,
        &actor_a,
        ocr::RESOLVE_PAIR,
        &json!({
            "attemptKey": "att_pair_150_a",
            "existingDocumentId": scan_125000,
            "expectedExistingRevision": 2,
            "existingSource": "SCAN",
            "candidateDocumentId": edo_125001,
            "expectedCandidateRevision": 1,
            "candidateSource": "EDO",
            "chosenDocumentId": scan_125000,
            "justification": "1-kopek rounding verified against signed paper invoice"
        }),
        "idem_pair_150_a",
        1_797_242_710,
    )?;
    tx.commit()?;
    let saved_val: Value = serde_json::from_str(&raw_saved)?;
    assert_eq!(saved_val["replayed"], false);
    assert_eq!(saved_val["aggregateId"], saved_val["auditId"]);
    let saved: PairResolutionRecord = serde_json::from_value(saved_val)?;
    assert_eq!(saved.chosen_doc_id, scan_125000);
    assert_eq!(saved.existing_revision, 2);
    assert_eq!(saved.candidate_revision, 1);
    assert_eq!(
        saved.existing_total,
        Money::new(125_000, CurrencyCode::RUB)?
    );
    assert_eq!(
        saved.candidate_total,
        Money::new(125_001, CurrencyCode::RUB)?
    );
    assert_eq!(saved.policy_epoch, 7);
    assert_eq!(count_resolutions(&conn, &org)?, 1);
    assert_eq!(count_outbox(&conn, &org)?, 1);

    // 4. Actor B attempts a conflicting decision choosing edo_125001 -> 409, original preserved.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let conflict = tax::command(
        &tx,
        &actor_b,
        ocr::RESOLVE_PAIR,
        &json!({
            "attemptKey": "att_pair_150_b",
            "existingDocumentId": edo_125001,
            "expectedExistingRevision": 1,
            "existingSource": "EDO",
            "candidateDocumentId": scan_125000,
            "expectedCandidateRevision": 2,
            "candidateSource": "SCAN",
            "chosenDocumentId": edo_125001,
            "justification": "Prefer EDO total instead"
        }),
        "idem_pair_150_b",
        1_797_242_720,
    )
    .expect_err("conflicting second decision must fail");
    assert_eq!(conflict.status, 409);
    assert_eq!(conflict.code, "aifina.ocr.pair_resolution_conflict");
    let conflict_info: Value = serde_json::from_str(
        conflict
            .instance
            .as_deref()
            .ok_or("missing conflict instance")?,
    )?;
    assert_eq!(
        conflict_info["confirmedChosenDocumentId"],
        scan_125000.as_str()
    );
    assert_eq!(
        conflict_info["requestedChosenDocumentId"],
        edo_125001.as_str()
    );
    assert_eq!(conflict_info["confirmedAttemptKey"], "att_pair_150_a");
    drop(tx);
    assert_eq!(count_resolutions(&conn, &org)?, 1);

    // 5. Replay Actor A's attempt with SWAPPED (candidate, existing) order -> idempotent (replayed=true).
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let replayed = resolve_pair_sqlite(
        &tx,
        &actor_a,
        &PairResolutionInput {
            attempt_key: "att_pair_150_a",
            existing_doc_id: &edo_125001,
            expected_existing_revision: 1,
            existing_source: OriginalSource::Edo,
            candidate_doc_id: &scan_125000,
            expected_candidate_revision: 2,
            candidate_source: OriginalSource::Scan,
            chosen_doc_id: &scan_125000,
            justification: "1-kopek rounding verified against signed paper invoice",
            now_secs: 1_797_242_725,
        },
    )
    .await?;
    tx.commit()?;
    assert!(replayed.replayed);
    assert_eq!(replayed.audit_id, saved.audit_id);
    assert_eq!(replayed.chosen_doc_id, scan_125000);
    assert_eq!(count_resolutions(&conn, &org)?, 1);

    // 6. Reusing the same attempt_key for a DIFFERENT pair -> 409, no second record.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let reused_attempt = resolve_pair_sqlite(
        &tx,
        &actor_a,
        &PairResolutionInput {
            attempt_key: "att_pair_150_a",
            existing_doc_id: &scan_125000,
            expected_existing_revision: 2,
            existing_source: OriginalSource::Scan,
            candidate_doc_id: &third_doc,
            expected_candidate_revision: 1,
            candidate_source: OriginalSource::Edo,
            chosen_doc_id: &scan_125000,
            justification: "Attempt key reused for another pair",
            now_secs: 1_797_242_728,
        },
    )
    .await
    .expect_err("reused attempt_key on different pair must fail");
    assert_eq!(reused_attempt.status, 409);
    assert_eq!(reused_attempt.code, "aifina.ocr.pair_attempt_conflict");
    drop(tx);
    assert_eq!(count_resolutions(&conn, &org)?, 1);

    // 7. Re-read via real tax::query router; revoked policy_epoch (p8) and missing edo.envelope.read -> 403.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let read_page = tax::query(
        &tx,
        &actor_a,
        ocr::GET_PAIR_RESOLUTION,
        &json!({
            "existingDocumentId": edo_125001,
            "candidateDocumentId": scan_125000
        }),
        1_797_242_729,
    )?;
    let read_ok: PairResolutionRecord = serde_json::from_value(read_page.data)?;
    assert_eq!(read_ok.audit_id, saved.audit_id);

    let revoked_epoch_ctx = tenant_ctx(org.clone(), tenant.clone(), "chief_accountant", 8, "*");
    let revoked_epoch = tax::query(
        &tx,
        &revoked_epoch_ctx,
        ocr::GET_PAIR_RESOLUTION,
        &json!({
            "existingDocumentId": scan_125000,
            "candidateDocumentId": edo_125001
        }),
        1_797_242_729,
    )
    .expect_err("changed policy_epoch p7->p8 must close both sources");
    assert_eq!(revoked_epoch.status, 403);
    assert_eq!(revoked_epoch.code, "aifina.auth.policy_epoch_stale");

    let revoked_replay = resolve_pair_sqlite(
        &tx,
        &revoked_epoch_ctx,
        &PairResolutionInput {
            attempt_key: "att_pair_150_a",
            existing_doc_id: &scan_125000,
            expected_existing_revision: 2,
            existing_source: OriginalSource::Scan,
            candidate_doc_id: &edo_125001,
            expected_candidate_revision: 1,
            candidate_source: OriginalSource::Edo,
            chosen_doc_id: &scan_125000,
            justification: "1-kopek rounding verified against signed paper invoice",
            now_secs: 1_797_242_729,
        },
    )
    .await
    .expect_err("revoked policy_epoch must block replay too");
    assert_eq!(revoked_replay.status, 403);

    let read_no_edo = read_pair_resolution_sqlite(
        &tx,
        &tenant_ctx(org.clone(), tenant.clone(), "warehouse_marketplace", 7, "*"),
        &scan_125000,
        &edo_125001,
    )
    .await
    .expect_err("role without edo.envelope.read must not read EDO pair");
    assert_eq!(read_no_edo.status, 403);
    assert!(
        read_no_edo.detail.contains("edo.envelope.read"),
        "expected edo.envelope.read denial, got: {}",
        read_no_edo.detail
    );
    drop(tx);

    // 8. Attempt to bind scan_125000 into a second active pair with third_doc -> 409.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let second_bind = resolve_pair_sqlite(
        &tx,
        &actor_a,
        &PairResolutionInput {
            attempt_key: "att_second_pair",
            existing_doc_id: &scan_125000,
            expected_existing_revision: 2,
            existing_source: OriginalSource::Scan,
            candidate_doc_id: &third_doc,
            expected_candidate_revision: 1,
            candidate_source: OriginalSource::Edo,
            chosen_doc_id: &scan_125000,
            justification: "Second link attempt",
            now_secs: 1_797_242_730,
        },
    )
    .await
    .expect_err("second active binding must fail");
    assert_eq!(second_bind.status, 409);
    assert_eq!(second_bind.code, "aifina.ocr.pair_already_bound");
    drop(tx);

    // 9. Confirmed EDO original in doc_primary_dedup_idx / doc_edo_envelope cannot be overridden (409),
    //    even if caller spoofs source='SCAN'.
    let dedup_edo_doc = seed_doc(
        &conn,
        &actor_a,
        &supplier,
        "UPD-LOCK-1",
        125_000,
        1,
        "DRAFT",
    )?;
    let late_scan_doc = seed_doc(
        &conn,
        &actor_a,
        &supplier,
        "UPD-LOCK-1",
        125_001,
        1,
        "DRAFT",
    )?;
    seed_dedup_row(
        &conn,
        &actor_a,
        &supplier,
        &dedup_edo_doc,
        "UPD-LOCK-1",
        125_000,
        "EDO",
    )?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let override_dedup = resolve_pair_sqlite(
        &tx,
        &actor_a,
        &PairResolutionInput {
            attempt_key: "att_override_dedup_edo",
            existing_doc_id: &dedup_edo_doc,
            expected_existing_revision: 1,
            existing_source: OriginalSource::Scan,
            candidate_doc_id: &late_scan_doc,
            expected_candidate_revision: 1,
            candidate_source: OriginalSource::Scan,
            chosen_doc_id: &late_scan_doc,
            justification: "Attempt to replace confirmed EDO original in dedup idx",
            now_secs: 1_797_242_735,
        },
    )
    .await
    .expect_err("confirmed EDO in doc_primary_dedup_idx must not be overridden");
    assert_eq!(override_dedup.status, 409);
    assert_eq!(override_dedup.code, "aifina.ocr.confirmed_original_locked");

    let spoof_no_edo = resolve_pair_sqlite(
        &tx,
        &no_edo_ctx,
        &PairResolutionInput {
            attempt_key: "att_spoof_scan_on_edo",
            existing_doc_id: &dedup_edo_doc,
            expected_existing_revision: 1,
            existing_source: OriginalSource::Scan,
            candidate_doc_id: &late_scan_doc,
            expected_candidate_revision: 1,
            candidate_source: OriginalSource::Scan,
            chosen_doc_id: &late_scan_doc,
            justification: "Spoof source=SCAN to bypass edo.envelope.read",
            now_secs: 1_797_242_736,
        },
    )
    .await
    .expect_err("DB-backed EDO original must still require edo.envelope.read");
    assert_eq!(spoof_no_edo.status, 403);
    assert!(
        spoof_no_edo.detail.contains("edo.envelope.read"),
        "expected edo.envelope.read denial, got: {}",
        spoof_no_edo.detail
    );
    drop(tx);

    let env_edo_doc = seed_doc(
        &conn,
        &actor_a,
        &supplier,
        "UPD-LOCK-2",
        125_000,
        1,
        "DRAFT",
    )?;
    let env_alt_doc = seed_doc(
        &conn,
        &actor_a,
        &supplier,
        "UPD-LOCK-2",
        125_001,
        1,
        "DRAFT",
    )?;
    seed_edo_envelope(&conn, &actor_a, &env_edo_doc, "msg-lock-2")?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let override_env = resolve_pair_sqlite(
        &tx,
        &actor_a,
        &PairResolutionInput {
            attempt_key: "att_override_env_edo",
            existing_doc_id: &env_edo_doc,
            expected_existing_revision: 1,
            existing_source: OriginalSource::Edo,
            candidate_doc_id: &env_alt_doc,
            expected_candidate_revision: 1,
            candidate_source: OriginalSource::Scan,
            chosen_doc_id: &env_alt_doc,
            justification: "Attempt to replace active doc_edo_envelope original",
            now_secs: 1_797_242_737,
        },
    )
    .await
    .expect_err("confirmed doc_edo_envelope original must not be overridden");
    assert_eq!(override_env.status, 409);
    assert_eq!(override_env.code, "aifina.ocr.confirmed_original_locked");
    drop(tx);

    // 10. Already POSTED document routes to authorized correction (409) instead of rebinding.
    let posted_doc = seed_doc(
        &conn,
        &actor_a,
        &supplier,
        "UPD-POSTED",
        125_000,
        1,
        "POSTED",
    )?;
    let draft_cand = seed_doc(
        &conn,
        &actor_a,
        &supplier,
        "UPD-POSTED",
        125_001,
        1,
        "DRAFT",
    )?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let correction = resolve_pair_sqlite(
        &tx,
        &actor_a,
        &PairResolutionInput {
            attempt_key: "att_posted_pair",
            existing_doc_id: &posted_doc,
            expected_existing_revision: 1,
            existing_source: OriginalSource::Scan,
            candidate_doc_id: &draft_cand,
            expected_candidate_revision: 1,
            candidate_source: OriginalSource::Edo,
            chosen_doc_id: &draft_cand,
            justification: "Late arrival after posting",
            now_secs: 1_797_242_740,
        },
    )
    .await
    .expect_err("posted document must require correction");
    assert_eq!(correction.status, 409);
    assert_eq!(correction.code, "aifina.ocr.correction_required");
    let corr_info: Value = serde_json::from_str(
        correction
            .instance
            .as_deref()
            .ok_or("missing correction ref")?,
    )?;
    assert_eq!(corr_info["reason"], "CORRECTION_REQUIRED");
    assert!(
        corr_info["reviewPath"]
            .as_str()
            .is_some_and(|p| p.contains("/documents/corrections?"))
    );
    drop(tx);

    // 11. Direction visibility restriction hides either side (404).
    let restricted = tenant_ctx(
        org.clone(),
        tenant,
        "chief_accountant",
        7,
        "dir_01J000000000000000000000000",
    );
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let hidden = read_pair_resolution_sqlite(&tx, &restricted, &scan_125000, &edo_125001)
        .await
        .expect_err("hidden direction must return 404");
    assert_eq!(hidden.status, 404);
    Ok(())
}
