//! Real SQLite integration tests for manual scan/EDO pair resolution.

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, CurrencyCode, DocumentId, Money, OrgId, PartyId,
    PrefixedUlid, SessionId, TenantCtx, TenantId,
};
use aifina_docs::ocr::scan_edo_dedup::OriginalSource;
use aifina_store_sqlite::engines::ocr::pair_resolution::{
    PairResolutionInput, read_pair_resolution_sqlite, resolve_pair_sqlite,
};
use aifina_store_sqlite::rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Value, json};

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn setup_db(ctx: &TenantCtx, supplier: &PartyId) -> Res<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    conn.execute_batch(include_str!(
        "../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
    ))?;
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

fn tenant_ctx(org: OrgId, tenant: TenantId, epoch: u64, dirs: &str) -> TenantCtx {
    TenantCtx {
        org_id: org,
        tenant_id: tenant,
        actor_id: ActorId::generate(),
        session_id: SessionId::generate(),
        actor_kind: ActorKind::Human,
        active_role_id: "chief_accountant".into(),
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

fn count_resolutions(conn: &Connection, org: &OrgId) -> Res<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM sys_audit_record WHERE org_id=?1 AND action='OCR_PAIR_RESOLVED'",
        [org.as_str()],
        |r| r.get(0),
    )?)
}

#[tokio::test]
async fn manual_pair_resolution_replay_conflict_posted_and_revocation() -> Res {
    let org = OrgId::generate();
    let tenant = TenantId::generate();
    let supplier = PartyId::generate();
    let actor_a = tenant_ctx(org.clone(), tenant.clone(), 7, "*");
    let actor_b = tenant_ctx(org.clone(), tenant.clone(), 7, "*");
    let mut conn = setup_db(&actor_a, &supplier)?;

    let scan_125000 = seed_doc(&conn, &actor_a, &supplier, "UPD-150", 125_000, 2, "DRAFT")?;
    let edo_125001 = seed_doc(&conn, &actor_a, &supplier, "UPD-150", 125_001, 1, "DRAFT")?;
    let third_doc = seed_doc(&conn, &actor_a, &supplier, "UPD-150", 125_002, 1, "DRAFT")?;

    // 1. Stale revision from device before committing -> 409, 0 records written.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let stale = resolve_pair_sqlite(
        &tx,
        &actor_a,
        true,
        &PairResolutionInput {
            attempt_key: "att_stale",
            existing_doc_id: &scan_125000,
            expected_existing_revision: 1,
            existing_source: OriginalSource::Scan,
            candidate_doc_id: &edo_125001,
            expected_candidate_revision: 1,
            candidate_source: OriginalSource::Edo,
            chosen_doc_id: &scan_125000,
            justification: "Confirmed scan matches signed PDF",
            now_secs: 1_797_242_700,
        },
    )
    .await
    .expect_err("stale revision must fail");
    assert_eq!(stale.status, 409);
    assert_eq!(stale.code, "aifina.ocr.pair_version_stale");
    drop(tx);
    assert_eq!(count_resolutions(&conn, &org)?, 0);

    // 2. Actor A commits manual selection of scan_125000 with both versions and justification.
    let input_a = PairResolutionInput {
        attempt_key: "att_pair_150_a",
        existing_doc_id: &scan_125000,
        expected_existing_revision: 2,
        existing_source: OriginalSource::Scan,
        candidate_doc_id: &edo_125001,
        expected_candidate_revision: 1,
        candidate_source: OriginalSource::Edo,
        chosen_doc_id: &scan_125000,
        justification: "1-kopek rounding verified against signed paper invoice",
        now_secs: 1_797_242_710,
    };
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let saved = resolve_pair_sqlite(&tx, &actor_a, true, &input_a).await?;
    tx.commit()?;
    assert!(!saved.replayed);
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

    // 3. Actor B attempts a conflicting decision choosing edo_125001 -> 409, original preserved.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let conflict = resolve_pair_sqlite(
        &tx,
        &actor_b,
        true,
        &PairResolutionInput {
            attempt_key: "att_pair_150_b",
            existing_doc_id: &edo_125001,
            expected_existing_revision: 1,
            existing_source: OriginalSource::Edo,
            candidate_doc_id: &scan_125000,
            expected_candidate_revision: 2,
            candidate_source: OriginalSource::Scan,
            chosen_doc_id: &edo_125001,
            justification: "Prefer EDO total instead",
            now_secs: 1_797_242_720,
        },
    )
    .await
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

    // 4. Replay Actor A's first attempt after simulated disconnect -> idempotent, 0 extra rows.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let replayed = resolve_pair_sqlite(&tx, &actor_a, true, &input_a).await?;
    tx.commit()?;
    assert!(replayed.replayed);
    assert_eq!(replayed.audit_id, saved.audit_id);
    assert_eq!(replayed.chosen_doc_id, scan_125000);
    assert_eq!(count_resolutions(&conn, &org)?, 1);

    // 5. Re-read under active permission succeeds; revoked permission (p8) closes both sources.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let read_ok =
        read_pair_resolution_sqlite(&tx, &actor_a, true, &scan_125000, &edo_125001).await?;
    assert_eq!(read_ok.audit_id, saved.audit_id);
    let revoked = read_pair_resolution_sqlite(
        &tx,
        &tenant_ctx(org.clone(), tenant.clone(), 8, "*"),
        false,
        &scan_125000,
        &edo_125001,
    )
    .await
    .expect_err("revoked access must close both sources");
    assert_eq!(revoked.status, 403);
    drop(tx);

    // 6. Attempt to bind scan_125000 into a second active pair with third_doc -> 409.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let second_bind = resolve_pair_sqlite(
        &tx,
        &actor_a,
        true,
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

    // 7. Already POSTED document routes to authorized correction (409) instead of rebinding.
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
        true,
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

    // 8. Direction visibility restriction hides either side (404).
    let restricted = tenant_ctx(org.clone(), tenant, 7, "dir_01J000000000000000000000000");
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let hidden = read_pair_resolution_sqlite(&tx, &restricted, true, &scan_125000, &edo_125001)
        .await
        .expect_err("hidden direction must return 404");
    assert_eq!(hidden.status, 404);
    Ok(())
}
