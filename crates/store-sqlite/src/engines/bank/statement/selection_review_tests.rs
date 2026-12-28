//! Real SQLite tests for B54a selection review snapshots (Z144, Z147, scope, reorder, drift).
use super::{
    COMPARE_REVIEW_QUERY, CREATE_REVIEW_COMMAND, CreateSelectionReviewRequest,
    ReviewComparisonReport, RowProposalInput, SelectionReviewSnapshot, compare_selection_review,
    create_selection_review, load_review_checked,
};
use crate::adapters::tax::{self, transaction::Transaction as SqlTx};
use crate::engines::bank::{
    statement::{Account, merge},
    storage,
};
use aifina_core::{
    ActorId, BusinessDate, CommandReceiptId, CurrencyCode, DateRange, Money, OrgId, PaymentId,
    PrefixedUlid, SessionId, TenantCtx,
};
use aifina_ports::{BankStatementEntryStatus, RawBankStatementBatch, RawBankStatementEntry};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::json;

type Err = Box<dyn std::error::Error>;
type TestResult = Result<(), Err>;

const ACC20: &str = "40702810200000000001";
const DAY: &str = "2026-12-21";

fn make_ctx(org: &OrgId, role: &str, actor_n: u64, policy_epoch: u64) -> Result<TenantCtx, Err> {
    Ok(serde_json::from_value(json!({
        "tenantId": "ten_01J00000000000000000000001",
        "orgId": org,
        "actorId": ActorId::from_parts(1, 0, actor_n),
        "actorKind": "human",
        "sessionId": SessionId::generate(),
        "activeRoleId": role,
        "policyEpoch": policy_epoch,
        "staffEpoch": 1,
        "correlationId": CommandReceiptId::generate(),
        "visibleDirectionIds": "*",
        "readSensitive": true
    }))?)
}

async fn setup_statement_50() -> Result<
    (
        Connection,
        TenantCtx,
        TenantCtx,
        PaymentId,
        PrefixedUlid,
        Vec<PrefixedUlid>,
    ),
    Err,
> {
    let mut conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    let org_a = OrgId::from_parts(1, 0, 1);
    let org_b = OrgId::from_parts(1, 0, 2);
    let cid = PaymentId::from_parts(1, 0, 9);
    let acc_id = PrefixedUlid::from_parts("bnk", 1, 0, 1)?;
    let tenant = "ten_01J00000000000000000000001";

    let tx = conn.transaction()?;
    for spec in aifina_schema_gen::baseline_table_specs() {
        tx.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
            &spec,
        )?)?;
    }
    tax::migrate(&tx).map_err(|e| format!("tax::migrate: {e}"))?;
    for org in [&org_a, &org_b] {
        tx.execute(
            "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Org','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
            params![org.as_str(), tenant],
        )?;
    }
    tx.execute(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES(?1,'RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING",
        params![PrefixedUlid::from_parts("cur", 1, 0, 1)?.as_str()],
    )?;
    tx.execute(
        "INSERT INTO bnk_connection(org_id,id,provider_code,expires_at_ms,proxyma_secret_ref) VALUES(?1,?2,'tochka',4000000000000,'sec_01J00000000000000000000001')",
        params![org_a.as_str(), cid.as_str()],
    )?;
    tx.execute(
        "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES(?1,?2,?3,?4,'044525225','RUB')",
        params![org_a.as_str(), acc_id.as_str(), cid.as_str(), ACC20],
    )?;
    tx.commit()?;

    let ctx_a = make_ctx(&org_a, "primary_accountant", 1, 7)?;
    let ctx_b = make_ctx(&org_b, "primary_accountant", 2, 7)?;
    let day = BusinessDate::parse(DAY)?;
    let entries: Vec<RawBankStatementEntry> = (0..50)
        .map(|i| RawBankStatementEntry {
            external_entry_id: format!("ext-{i:02}"),
            provider_tx_id_mutable: false,
            rrn: None,
            sbp_trx_id: None,
            settled_rail: None,
            status: BankStatementEntryStatus::PostedSettled,
            booking_date: day,
            amount: Money::new(10_000, CurrencyCode::RUB).unwrap(),
            is_credit: false,
            counterparty_name: format!("Vendor {i:02}"),
            counterparty_inn: "0000000000".into(),
            purpose: format!("Expense line {i:02}"),
            occurrence_seq: 0,
        })
        .collect();
    let batch = RawBankStatementBatch {
        account20: ACC20.into(),
        period: DateRange::new(day, day)?,
        entries,
    };
    let account = Account {
        id: acc_id.clone(),
        currency: CurrencyCode::RUB,
        exponent: 2,
    };
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    merge(
        &mut SqlTx(&tx),
        &ctx_a,
        &account,
        &batch,
        Default::default(),
        None,
        false,
    )
    .await?;
    tx.commit()?;

    let mut stmt = conn.prepare(
        "SELECT id FROM bnk_statement_tx WHERE org_id=?1 AND account_id=?2 ORDER BY provider_tx_id",
    )?;
    let tx_ids: Vec<PrefixedUlid> = stmt
        .query_map(params![org_a.as_str(), acc_id.as_str()], |r| {
            r.get::<_, String>(0)
        })?
        .map(|s| s.unwrap().parse().unwrap())
        .collect();
    drop(stmt);
    assert_eq!(tx_ids.len(), 50);
    Ok((conn, ctx_a, ctx_b, cid, acc_id, tx_ids))
}

fn build_proposals_47_3(tx_ids: &[PrefixedUlid]) -> Vec<RowProposalInput> {
    tx_ids
        .iter()
        .enumerate()
        .map(|(i, id)| {
            if i < 47 {
                RowProposalInput {
                    tx_id: id.clone(),
                    row_version: 1,
                    proposed_article: Some("60.01".into()),
                    suggestion_key: Some(format!("sug_{i:02}")),
                    ambiguous: false,
                    exclusion_reason: None,
                    currency_code: Some("RUB".into()),
                }
            } else {
                RowProposalInput {
                    tx_id: id.clone(),
                    row_version: 1,
                    proposed_article: None,
                    suggestion_key: None,
                    ambiguous: true,
                    exclusion_reason: Some("needs_manual_classification".into()),
                    currency_code: Some("RUB".into()),
                }
            }
        })
        .collect()
}

fn side_effect_counts(conn: &Connection) -> Result<(i64, i64, i64), Err> {
    let drafts: i64 = conn.query_row("SELECT COUNT(*) FROM doc_draft_entry", [], |r| r.get(0))?;
    let journals: i64 =
        conn.query_row("SELECT COUNT(*) FROM fin_journal_entry", [], |r| r.get(0))?;
    let orders: i64 = conn.query_row("SELECT COUNT(*) FROM bnk_payment_order_58n", [], |r| {
        r.get(0)
    })?;
    Ok((drafts, journals, orders))
}

#[tokio::test]
async fn z144_z147_selection_review_reorder_article_drift_replay_and_scope() -> TestResult {
    let (mut conn, ctx_a, ctx_b, cid, acc_id, tx_ids) = setup_statement_50().await?;
    let day = BusinessDate::parse(DAY)?;
    let period = DateRange::new(day, day)?;
    let proposals = build_proposals_47_3(&tx_ids);

    // 1. Create immutable selection review snapshot (47 candidates = 470000 RUB, 3 exclusions = 30000 RUB).
    let req = CreateSelectionReviewRequest {
        connection_id: cid.clone(),
        account_id: acc_id.clone(),
        period,
        criterion: "unambiguous_rule_suggestion".into(),
        intent_key: "rev_intent_z144_1".into(),
        proposals: proposals.clone(),
        created_at_ms: 1_766_300_000_000,
    };
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let snap = create_selection_review(&mut SqlTx(&tx), &ctx_a, &req).await?;
    tx.commit()?;
    assert!(!snap.replayed);
    assert_eq!(snap.candidates.len(), 47);
    assert_eq!(snap.exclusions.len(), 3);
    assert_eq!(snap.candidates_by_currency["RUB"].count, 47);
    assert_eq!(snap.candidates_by_currency["RUB"].outflow_minor, "470000");
    assert_eq!(snap.exclusions_by_currency["RUB"].count, 3);
    assert_eq!(snap.exclusions_by_currency["RUB"].outflow_minor, "30000");
    assert_eq!(snap.total_by_currency["RUB"].count, 50);
    assert_eq!(snap.total_by_currency["RUB"].outflow_minor, "500000");
    // Review must NOT create drafts, postings, or payment orders.
    assert_eq!(side_effect_counts(&conn)?, (0, 0, 0));

    // 2. Idempotent replay with same intent key returns same review_id; tampered payload -> 409.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let replay = create_selection_review(&mut SqlTx(&tx), &ctx_a, &req).await?;
    assert!(replay.replayed);
    assert_eq!(replay.review_id, snap.review_id);
    let mut tampered = req.proposals.clone();
    tampered[0].proposed_article = Some("91.02".into());
    let err_tamper = create_selection_review(
        &mut SqlTx(&tx),
        &ctx_a,
        &CreateSelectionReviewRequest {
            proposals: tampered,
            ..req
        },
    )
    .await
    .expect_err("tampered payload with same intentKey must fail");
    assert_eq!(err_tamper.status, 409);
    assert_eq!(err_tamper.code, "aifina.idempotency.payload_mismatch");
    tx.commit()?;

    // 3. Reordering visible rows alone must NOT produce drift.
    let mut reordered = proposals.clone();
    reordered.reverse();
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let cmp_order =
        compare_selection_review(&mut SqlTx(&tx), &ctx_a, &snap.review_id, &reordered).await?;
    assert!(cmp_order.order_changed_only);
    assert!(cmp_order.snapshot_digest_matches);
    assert!(!cmp_order.auto_expanded);
    assert_eq!(cmp_order.unchanged.len(), 47);
    assert!(cmp_order.drifted.is_empty());
    tx.commit()?;

    // 4. Z144: change article on 1 selected row + reverse order -> 46 unchanged (460000), 1 drifted (10000), 3 exclusions (30000).
    let mut drifted_props = proposals.clone();
    let changed_tx = drifted_props[46].tx_id.clone();
    drifted_props[46].proposed_article = Some("26.01".into());
    drifted_props[46].row_version = 2;
    drifted_props.reverse();
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let cmp =
        compare_selection_review(&mut SqlTx(&tx), &ctx_a, &snap.review_id, &drifted_props).await?;
    assert!(!cmp.snapshot_digest_matches);
    assert!(!cmp.order_changed_only);
    assert!(!cmp.auto_expanded);
    assert_eq!(cmp.unchanged.len(), 46);
    assert_eq!(cmp.unchanged_by_currency["RUB"].outflow_minor, "460000");
    assert_eq!(cmp.drifted.len(), 1);
    assert_eq!(cmp.drifted[0].tx_id, changed_tx);
    assert_eq!(cmp.drifted[0].snapshot_article, "60.01");
    assert_eq!(cmp.drifted[0].current_article.as_deref(), Some("26.01"));
    assert_eq!(cmp.drifted_by_currency["RUB"].outflow_minor, "10000");
    assert_eq!(cmp.original_exclusions.len(), 3);
    assert_eq!(cmp.exclusions_by_currency["RUB"].outflow_minor, "30000");
    tx.commit()?;
    assert_eq!(side_effect_counts(&conn)?, (0, 0, 0));

    // 4b. Dispatch through real bank::storage query endpoint with a 51st unreviewed row -> never auto-expanded.
    let mut with_extra = drifted_props.clone();
    let extra_tx = PrefixedUlid::from_parts("bnk", 1, 0, 999)?;
    with_extra.push(RowProposalInput {
        tx_id: extra_tx.clone(),
        row_version: 1,
        proposed_article: Some("60.01".into()),
        suggestion_key: Some("sug_extra".into()),
        ambiguous: false,
        exclusion_reason: None,
        currency_code: Some("RUB".into()),
    });
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let cmp_raw = storage::query(
        &mut SqlTx(&tx),
        &ctx_a,
        COMPARE_REVIEW_QUERY,
        &serde_json::to_string(&json!({
            "reviewId": snap.review_id,
            "currentProposals": with_extra,
        }))?,
    )
    .await?;
    let cmp_via_storage: ReviewComparisonReport = serde_json::from_str(&cmp_raw)?;
    assert!(!cmp_via_storage.auto_expanded);
    assert_eq!(cmp_via_storage.new_unreviewed_tx_ids, vec![extra_tx]);
    assert_eq!(cmp_via_storage.unchanged.len(), 46);
    assert_eq!(cmp_via_storage.drifted.len(), 1);
    assert_eq!(
        CREATE_REVIEW_COMMAND,
        "bank.statements.selection_review.create"
    );
    let _: SelectionReviewSnapshot = snap.clone();
    tx.commit()?;

    // 5. Z147: cross-org read and older policy_epoch fail closed (403, no foreign details).
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let err_xorg = load_review_checked(&mut SqlTx(&tx), &ctx_b, &snap.review_id)
        .await
        .expect_err("org B must not read org A review");
    assert_eq!(err_xorg.status, 403);
    let org_a = OrgId::from_parts(1, 0, 1);
    let ctx_stale = make_ctx(&org_a, "primary_accountant", 1, 6)?;
    let err_epoch = load_review_checked(&mut SqlTx(&tx), &ctx_stale, &snap.review_id)
        .await
        .expect_err("stale policy epoch must fail closed");
    assert_eq!(err_epoch.status, 403);
    // Restricted direction scope fails before counting totals.
    let mut ctx_partial = make_ctx(&org_a, "primary_accountant", 1, 7)?;
    ctx_partial.visible_direction_ids = "dir_01J00000000000000000000001".into();
    let err_scope = create_selection_review(
        &mut SqlTx(&tx),
        &ctx_partial,
        &CreateSelectionReviewRequest {
            connection_id: cid.clone(),
            account_id: acc_id.clone(),
            period,
            criterion: "unambiguous_rule_suggestion".into(),
            intent_key: "rev_intent_partial".into(),
            proposals: proposals.clone(),
            created_at_ms: 1_766_300_000_001,
        },
    )
    .await
    .expect_err("partial direction scope must be denied before counting");
    assert_eq!(err_scope.status, 403);
    tx.commit()?;

    // 6. B54A-01 & B54A-02: Real CommandBus/SemanticQuery path via tax::command and tax::query.
    // 6a. Authorized role (primary_accountant) creates & compares through tax::command / tax::query.
    let create_payload = json!({
        "connectionId": cid,
        "accountId": acc_id,
        "period": period,
        "criterion": "unambiguous_rule_suggestion",
        "intentKey": "rev_intent_tax_bus_1",
        "proposals": proposals,
        "createdAtMs": 1_766_300_000_100i64,
    });
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let bus_raw = tax::command(
        &tx,
        &ctx_a,
        CREATE_REVIEW_COMMAND,
        &create_payload,
        "idem-rev-tax-bus-1",
        1_766_300_000_100,
    )?;
    tx.commit()?;
    let bus_snap: SelectionReviewSnapshot = serde_json::from_str(&bus_raw)?;
    assert_eq!(bus_snap.candidates.len(), 47);
    assert_eq!(bus_snap.exclusions.len(), 3);

    // 6b. standalone_owner routes through Route::Bank (never Route::Tax/tks).
    let ctx_standalone = make_ctx(&org_a, "standalone_owner", 1, 7)?;
    let bus_cmp_owner = tax::query(
        &conn,
        &ctx_standalone,
        COMPARE_REVIEW_QUERY,
        &json!({
            "reviewId": bus_snap.review_id,
            "currentProposals": drifted_props,
        }),
        1_766_300_000_200,
    )?;
    let owner_report: ReviewComparisonReport = serde_json::from_value(bus_cmp_owner.data)?;
    assert_eq!(owner_report.unchanged.len(), 46);
    assert_eq!(owner_report.drifted.len(), 1);

    // 6c. Role without capability (cfo lacks import_match; hr_payroll lacks read & import_match) rejected with 403 before counting.
    let ctx_cfo = make_ctx(&org_a, "cfo", 3, 7)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let err_cfo_create = tax::command(
        &tx,
        &ctx_cfo,
        CREATE_REVIEW_COMMAND,
        &json!({
            "connectionId": cid,
            "accountId": acc_id,
            "period": period,
            "criterion": "unambiguous_rule_suggestion",
            "intentKey": "rev_intent_cfo_denied",
            "proposals": proposals,
            "createdAtMs": 1_766_300_000_250i64,
        }),
        "idem-rev-cfo-denied",
        1_766_300_000_250,
    )
    .expect_err("cfo lacks bank.statement.import_match");
    assert_eq!(err_cfo_create.status, 403);
    tx.commit()?;

    // 6d. Z147 p7 -> p8 role revocation blocks create and compare with 403 (no snapshot details leaked).
    let ctx_revoked_p8 = make_ctx(&org_a, "hr_payroll", 1, 8)?;
    let err_revoked_cmp = tax::query(
        &conn,
        &ctx_revoked_p8,
        COMPARE_REVIEW_QUERY,
        &json!({
            "reviewId": bus_snap.review_id,
            "currentProposals": drifted_props,
        }),
        1_766_300_000_300,
    )
    .expect_err("revoked role at p8 must be denied compare");
    assert_eq!(err_revoked_cmp.status, 403);
    assert!(!err_revoked_cmp.detail.contains("60.01"));
    assert!(!err_revoked_cmp.detail.contains("460000"));
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let err_revoked_create = tax::command(
        &tx,
        &ctx_revoked_p8,
        CREATE_REVIEW_COMMAND,
        &create_payload,
        "idem-rev-p8-denied",
        1_766_300_000_301,
    )
    .expect_err("revoked role at p8 must be denied create");
    assert_eq!(err_revoked_create.status, 403);
    tx.commit()?;

    // 6e. Re-granting primary_accountant at p8 restores compare access cleanly with zero side effects.
    let ctx_regranted_p8 = make_ctx(&org_a, "primary_accountant", 1, 8)?;
    let restored_page = tax::query(
        &conn,
        &ctx_regranted_p8,
        COMPARE_REVIEW_QUERY,
        &json!({
            "reviewId": bus_snap.review_id,
            "currentProposals": drifted_props,
        }),
        1_766_300_000_400,
    )?;
    let restored_report: ReviewComparisonReport = serde_json::from_value(restored_page.data)?;
    assert_eq!(restored_report.unchanged.len(), 46);
    assert_eq!(restored_report.drifted.len(), 1);
    assert_eq!(restored_report.original_exclusions.len(), 3);
    assert_eq!(side_effect_counts(&conn)?, (0, 0, 0));
    Ok(())
}
