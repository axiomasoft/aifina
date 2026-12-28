//! K16/K17/K18 single-shot full red storno, admission guards, tenant isolation, and recovery.
use aifina_core::{
    AccountId, ActorId, BusinessDate, CurrencyCode, DocumentId, JournalEntryId, Money, OrgId,
    PrefixedUlid, ProblemDetails, QtyMicro, canonicalize_jcs_string,
    domain::temporal::ValidInterval,
};
use aifina_ledger::{
    application::{
        posting_pipeline::PostingPipeline,
        red_storno_service::{
            FullStornoReceipt, FullStornoRecoveryStatus, FullStornoRepository, FullStornoRequest,
            RedStornoService, StockCompensationCheck, StockPositionCheck, StornoAdmissionContext,
            StornoSourceExpectation,
        },
        rollup_projection_builder::RollupProjectionBuilder,
    },
    domain::{
        coa::{
            AccountClass, AccountKind, AccountVersion, BookScope, FxRevalMode, LegInput, LegSide,
            ReportingRole,
        },
        dimensions::SubkontoSchema,
        journal::{
            JournalEntry, JournalLine, JournalPair, PostingGroup, ReconBridgeCode,
            sealed::SealedGroup, storno::StornoMode,
        },
    },
    ports::journal::JournalRepository,
};
use std::{
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    task::{Context, Poll, Waker},
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NOW_MS: i64 = 1_772_800_000_000;
const LINE1_MINOR: i64 = 10_000; // 100,00 RUB
const LINE2_MINOR: i64 = 24_050; // 240,50 RUB
const TOTAL_MINOR: i64 = 34_050; // 340,50 RUB

fn block_on<T, F: Future<Output = Result<T, ProblemDetails>>>(
    future: F,
) -> Result<T, ProblemDetails> {
    let mut fut = Box::pin(future);
    let mut cx = Context::from_waker(Waker::noop());
    match Pin::as_mut(&mut fut).poll(&mut cx) {
        Poll::Ready(out) => out,
        Poll::Pending => Err(ProblemDetails::from_code(
            "aifina.test.future_pending",
            "in-memory journal repository future yielded unexpectedly",
        )),
    }
}

#[derive(Clone, Default)]
struct TxLedgerState {
    accounts: BTreeMap<PrefixedUlid, AccountVersion>,
    groups_by_entry: BTreeMap<JournalEntryId, SealedGroup>,
    groups_by_id: BTreeMap<JournalEntryId, SealedGroup>,
    receipts_by_key: BTreeMap<(OrgId, String), FullStornoReceipt>,
    receipts_by_original_group: BTreeMap<(OrgId, JournalEntryId), FullStornoReceipt>,
}

#[derive(Clone)]
struct TransactionalStornoRepo {
    org_id: OrgId,
    committed: TxLedgerState,
    working: TxLedgerState,
    fail_before_commit: bool,
    drop_response_after_commit: bool,
}

impl TransactionalStornoRepo {
    fn new(org_id: OrgId, accounts: BTreeMap<PrefixedUlid, AccountVersion>) -> Self {
        let committed = TxLedgerState {
            accounts,
            ..Default::default()
        };
        Self {
            org_id,
            working: committed.clone(),
            committed,
            fail_before_commit: false,
            drop_response_after_commit: false,
        }
    }

    fn run_tx<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, ProblemDetails>,
    ) -> Result<T, ProblemDetails> {
        self.working = self.committed.clone();
        match f(self) {
            Ok(val) => {
                if self.fail_before_commit {
                    self.working = self.committed.clone();
                    return Err(ProblemDetails::from_code(
                        "aifina.tx.aborted_before_commit",
                        "connection dropped before transaction commit",
                    )
                    .with_status(503));
                }
                self.committed = self.working.clone();
                if self.drop_response_after_commit {
                    return Err(ProblemDetails::from_code(
                        "aifina.transport.response_dropped",
                        "response lost after transaction commit",
                    )
                    .with_status(503));
                }
                Ok(val)
            }
            Err(err) => {
                self.working = self.committed.clone();
                Err(err)
            }
        }
    }

    fn committed_storno_count(&self) -> usize {
        self.committed
            .groups_by_id
            .values()
            .filter(|g| g.identities.iter().any(|i| i.reversal.is_some()))
            .count()
    }

    fn committed_postings(&self) -> Vec<PostingGroup> {
        self.committed
            .groups_by_id
            .values()
            .map(|g| g.posting.clone())
            .collect()
    }
}

impl JournalRepository for TransactionalStornoRepo {
    async fn account_version(
        &mut self,
        id: &PrefixedUlid,
    ) -> Result<AccountVersion, ProblemDetails> {
        self.working
            .accounts
            .get(id)
            .cloned()
            .ok_or_else(|| ProblemDetails::from_code("aifina.ledger.unknown_account", "unknown"))
    }

    async fn original_group(&mut self, id: &JournalEntryId) -> Result<SealedGroup, ProblemDetails> {
        self.working
            .groups_by_entry
            .get(id)
            .cloned()
            .ok_or_else(|| ProblemDetails::from_code("aifina.ledger.not_found", "missing group"))
    }

    async fn seal_group(&mut self, group: &SealedGroup) -> Result<(), ProblemDetails> {
        self.working
            .groups_by_id
            .insert(group.id.clone(), group.clone());
        for identity in &group.identities {
            self.working
                .groups_by_entry
                .insert(identity.id.clone(), group.clone());
        }
        Ok(())
    }
}

impl FullStornoRepository for TransactionalStornoRepo {
    async fn find_full_storno_by_key(
        &mut self,
        org_id: &OrgId,
        idempotency_key: &str,
    ) -> Result<Option<(FullStornoReceipt, SealedGroup)>, ProblemDetails> {
        let Some(receipt) = self
            .working
            .receipts_by_key
            .get(&(org_id.clone(), idempotency_key.to_owned()))
            .cloned()
        else {
            return Ok(None);
        };
        let group = self
            .working
            .groups_by_id
            .get(&receipt.storno_posting_group_id)
            .cloned()
            .ok_or_else(|| {
                ProblemDetails::from_code("aifina.ledger.storage_error", "missing storno group")
            })?;
        Ok(Some((receipt, group)))
    }

    async fn find_full_storno_for_original_group(
        &mut self,
        org_id: &OrgId,
        original_posting_group_id: &JournalEntryId,
    ) -> Result<Option<FullStornoReceipt>, ProblemDetails> {
        Ok(self
            .working
            .receipts_by_original_group
            .get(&(org_id.clone(), original_posting_group_id.clone()))
            .cloned())
    }

    async fn record_full_storno_receipt(
        &mut self,
        receipt: &FullStornoReceipt,
    ) -> Result<(), ProblemDetails> {
        self.working.receipts_by_key.insert(
            (self.org_id.clone(), receipt.idempotency_key.clone()),
            receipt.clone(),
        );
        self.working.receipts_by_original_group.insert(
            (
                self.org_id.clone(),
                receipt.original_posting_group_id.clone(),
            ),
            receipt.clone(),
        );
        Ok(())
    }
}

fn receipt_34050_fixture()
-> Result<(OrgId, DocumentId, TransactionalStornoRepo, SealedGroup), Box<dyn std::error::Error>> {
    let org_id = OrgId::generate();
    let doc_id = DocumentId::generate();
    let date = BusinessDate::parse("2026-03-06")?;
    let cur = CurrencyCode::RUB;
    let mut accounts = BTreeMap::new();
    let mut entries = Vec::new();

    for book in [BookScope::Rsbu, BookScope::Mgmt] {
        let inv_id = PrefixedUlid::generate("acv")?;
        let ap_id = PrefixedUlid::generate("acv")?;
        for (id, code, kind) in [
            (&inv_id, "41.01", AccountKind::Active),
            (&ap_id, "60.01", AccountKind::Passive),
        ] {
            accounts.insert(
                id.clone(),
                AccountVersion {
                    id: id.clone(),
                    account_id: AccountId::generate(),
                    book_scope: book,
                    code: code.to_owned(),
                    name_i18n_jcs: "{}".to_owned(),
                    parent_path: "/".to_owned(),
                    account_class: AccountClass::Balance,
                    account_kind: kind,
                    is_postable: true,
                    disallow_negative_balance: false,
                    is_tax_tracked: false,
                    fx_reval_mode: FxRevalMode::None,
                    deferred_tax_category: "excluded".to_owned(),
                    subkonto_schema: SubkontoSchema {
                        required_dims: Default::default(),
                        turnovers_only: false,
                    },
                    reporting_role: ReportingRole::None,
                    valid: ValidInterval {
                        valid_from: date,
                        valid_to: None,
                    },
                    recorded_at_ms: 100,
                    superseded_at_ms: None,
                    superseded_by_id: None,
                },
            );
        }
        let m1 = Money::new(LINE1_MINOR, cur)?;
        let m2 = Money::new(LINE2_MINOR, cur)?;
        let total = Money::new(TOTAL_MINOR, cur)?;
        let zero = Money::zero(cur);
        entries.push(JournalEntry {
            book_code: book,
            occurred_on: None,
            lines: vec![
                JournalLine {
                    leg: LegInput {
                        account_version_id: inv_id.clone(),
                        side: LegSide::Debit,
                        amount: m1,
                        base_amount: m1,
                        hot_slots: Default::default(),
                        extra_dims: Default::default(),
                    },
                    nu_amount: zero,
                    qty_micro: QtyMicro(1_000_000),
                    dimension_set_id: None,
                    pbu18_origin: None,
                    tax_diff_code: None,
                    tax_calculation_id: None,
                },
                JournalLine {
                    leg: LegInput {
                        account_version_id: inv_id,
                        side: LegSide::Debit,
                        amount: m2,
                        base_amount: m2,
                        hot_slots: Default::default(),
                        extra_dims: Default::default(),
                    },
                    nu_amount: zero,
                    qty_micro: QtyMicro(1_000_000),
                    dimension_set_id: None,
                    pbu18_origin: None,
                    tax_diff_code: None,
                    tax_calculation_id: None,
                },
                JournalLine {
                    leg: LegInput {
                        account_version_id: ap_id,
                        side: LegSide::Credit,
                        amount: total,
                        base_amount: total,
                        hot_slots: Default::default(),
                        extra_dims: Default::default(),
                    },
                    nu_amount: zero,
                    qty_micro: QtyMicro(0),
                    dimension_set_id: None,
                    pbu18_origin: None,
                    tax_diff_code: None,
                    tax_calculation_id: None,
                },
            ],
            pairs: vec![
                JournalPair {
                    debit_line_no: 1,
                    credit_line_no: 3,
                    base_amount: m1,
                    nu_amount: zero,
                },
                JournalPair {
                    debit_line_no: 2,
                    credit_line_no: 3,
                    base_amount: m2,
                    nu_amount: zero,
                },
            ],
        });
    }

    let posting = PostingGroup {
        document_id: Some(doc_id.clone()),
        economic_date: date,
        doc_signed_on: date,
        edo_received_on: None,
        occurred_on: date,
        tax_period_nu: None,
        vat_period: None,
        vat_sheet_kind: None,
        functional_currency: cur,
        recon_bridge_code: ReconBridgeCode::Identical,
        entries,
    };

    let mut repo = TransactionalStornoRepo::new(org_id.clone(), accounts);
    let original =
        repo.run_tx(|r| block_on(PostingPipeline::commit_posting_group(r, posting, NOW_MS)))?;
    Ok((org_id, doc_id, repo, original))
}

fn approved_stock_fixture() -> Result<StockCompensationCheck, Box<dyn std::error::Error>> {
    Ok(StockCompensationCheck::Approved {
        compensation_method: "full_red_storno_and_lot_return".to_owned(),
        lot_check_passed: true,
        verified_positions: vec![
            StockPositionCheck {
                line_key: "line-1".to_owned(),
                warehouse_id: "wh-main".to_owned(),
                lot_id: "lot-01".to_owned(),
                qty_micro: QtyMicro(1_000_000),
                amount: Money::new(LINE1_MINOR, CurrencyCode::RUB)?,
                lot_available: true,
            },
            StockPositionCheck {
                line_key: "line-2".to_owned(),
                warehouse_id: "wh-second".to_owned(),
                lot_id: "lot-02".to_owned(),
                qty_micro: QtyMicro(1_000_000),
                amount: Money::new(LINE2_MINOR, CurrencyCode::RUB)?,
                lot_available: true,
            },
        ],
    })
}

fn open_admission(org_id: &OrgId) -> Result<StornoAdmissionContext, Box<dyn std::error::Error>> {
    Ok(StornoAdmissionContext {
        actor_id: ActorId::generate(),
        org_id: org_id.clone(),
        has_reverse_permission: true,
        has_source_permission: true,
        period_open: true,
        allowed_fallback_period: None,
        current_source_version: 1,
        source_org_id: org_id.clone(),
        stock_compensation: approved_stock_fixture()?,
    })
}

fn full_storno_request_for_entry(
    org_id: &OrgId,
    doc_id: &DocumentId,
    original: &SealedGroup,
    entry_index: usize,
    key: &str,
) -> Result<FullStornoRequest, Box<dyn std::error::Error>> {
    Ok(FullStornoRequest {
        idempotency_key: key.to_owned(),
        source: StornoSourceExpectation {
            org_id: org_id.clone(),
            entry_id: original.identities[entry_index].id.clone(),
            posting_group_id: original.id.clone(),
            source_document_id: Some(doc_id.clone()),
            expected_version: 1,
        },
        occurred_on: BusinessDate::parse("2026-03-06")?,
        reason: "Исправление цены второй позиции с 240,50 на 235,50 RUB".to_owned(),
        mode: StornoMode::RedNegative,
        tax_period_nu: None,
        vat_period: None,
        vat_sheet_kind: None,
    })
}

#[test]
fn k16_full_red_storno_writes_single_negative_34050_group_and_jcs_money_qty_wire() -> TestResult {
    let (org_id, doc_id, mut repo, original) = receipt_34050_fixture()?;
    let admission = open_admission(&org_id)?;
    let req = full_storno_request_for_entry(&org_id, &doc_id, &original, 0, "k16-storno-key-1")?;

    // Before confirm (cancel path): 0 storno groups, OSV equals original 34050.
    assert_eq!(repo.committed_storno_count(), 0);
    let before_cube = RollupProjectionBuilder::rebuild_from_genesis(&repo.committed_postings())?;
    assert!(!before_cube.totals.is_empty());

    // Confirm full storno -> single reverse group of -34050 / -34050 RUB.
    let receipt = repo.run_tx(|r| {
        block_on(RedStornoService::reverse_full_once(
            r,
            req,
            &admission,
            NOW_MS + 1,
        ))
    })?;

    assert!(!receipt.replayed);
    assert_eq!(
        receipt.total_debit,
        Money::new(-TOTAL_MINOR, CurrencyCode::RUB)?
    );
    assert_eq!(
        receipt.total_credit,
        Money::new(-TOTAL_MINOR, CurrencyCode::RUB)?
    );
    assert_eq!(receipt.original_entry_id, original.identities[0].id);
    assert_eq!(receipt.original_posting_group_id, original.id);
    assert_eq!(receipt.source_document_id, Some(doc_id));
    assert_eq!(repo.committed_storno_count(), 1);

    // F16-B4: JCS wire format strictly uses decimal strings + explicit ISO currency.
    let receipt_jcs = canonicalize_jcs_string(&receipt)?;
    assert!(
        receipt_jcs.contains(r#""totalDebit":{"currency":"RUB","minor":"-34050"}"#),
        "unexpected receipt JCS: {receipt_jcs}"
    );
    assert!(
        receipt_jcs.contains(r#""totalCredit":{"currency":"RUB","minor":"-34050"}"#),
        "unexpected receipt JCS: {receipt_jcs}"
    );
    let stock_jcs = canonicalize_jcs_string(&approved_stock_fixture()?)?;
    assert!(
        stock_jcs.contains(r#""qtyMicro":"1000000""#),
        "unexpected stock JCS: {stock_jcs}"
    );
    assert!(
        stock_jcs.contains(r#""amount":{"currency":"RUB","minor":"24050"}"#),
        "unexpected stock JCS: {stock_jcs}"
    );

    // Intermediate OSV across both books must net strictly to zero before replacement (33550).
    let after_cube = RollupProjectionBuilder::rebuild_from_genesis(&repo.committed_postings())?;
    let empty_cube = RollupProjectionBuilder::rebuild_from_genesis(&[])?;
    assert_eq!(after_cube, empty_cube);
    Ok(())
}

#[test]
fn k17_restrictions_counter_entry_multibook_duplicate_and_cross_tenant_isolation() -> TestResult {
    let (org_id, doc_id, mut repo, original) = receipt_34050_fixture()?;
    let base_req = full_storno_request_for_entry(&org_id, &doc_id, &original, 0, "k17-author-a")?;

    // 0. F16-B3: CounterEntry is rejected (422) and never interchangeable with RedNegative.
    let mut counter_req = base_req.clone();
    counter_req.mode = StornoMode::CounterEntry;
    let open = open_admission(&org_id)?;
    let err = repo
        .run_tx(|r| {
            block_on(RedStornoService::reverse_full_once(
                r,
                counter_req,
                &open,
                NOW_MS,
            ))
        })
        .unwrap_err();
    assert_eq!(err.code, "aifina.ledger.invalid_storno_mode");
    assert_eq!(err.status, 422);
    assert_eq!(repo.committed_storno_count(), 0);

    // 1. Closed period -> 409 period_closed with fallback hint, zero writes.
    let mut closed = open_admission(&org_id)?;
    closed.period_open = false;
    closed.allowed_fallback_period = Some("2026-04".to_owned());
    let err = repo
        .run_tx(|r| {
            block_on(RedStornoService::reverse_full_once(
                r,
                base_req.clone(),
                &closed,
                NOW_MS + 1,
            ))
        })
        .unwrap_err();
    assert_eq!(err.code, "aifina.ledger.period_closed");
    assert_eq!(err.status, 409);
    assert!(err.detail.contains("2026-04"));
    assert_eq!(repo.committed_storno_count(), 0);

    // 2. Revoked reverse permission -> 403 forbidden, zero writes.
    let mut no_reverse = open_admission(&org_id)?;
    no_reverse.has_reverse_permission = false;
    let err = repo
        .run_tx(|r| {
            block_on(RedStornoService::reverse_full_once(
                r,
                base_req.clone(),
                &no_reverse,
                NOW_MS + 2,
            ))
        })
        .unwrap_err();
    assert_eq!(err.code, "aifina.authz.forbidden");
    assert_eq!(err.status, 403);
    assert_eq!(repo.committed_storno_count(), 0);

    // 3. Foreign organization -> 403 tenant_mismatch, zero writes.
    let mut wrong_org = open_admission(&org_id)?;
    wrong_org.source_org_id = OrgId::generate();
    let err = repo
        .run_tx(|r| {
            block_on(RedStornoService::reverse_full_once(
                r,
                base_req.clone(),
                &wrong_org,
                NOW_MS + 3,
            ))
        })
        .unwrap_err();
    assert_eq!(err.code, "aifina.authz.tenant_mismatch");
    assert_eq!(err.status, 403);

    // 4. Stale source version -> 409 stale_source_version, zero writes.
    let mut stale = open_admission(&org_id)?;
    stale.current_source_version = 2;
    let err = repo
        .run_tx(|r| {
            block_on(RedStornoService::reverse_full_once(
                r,
                base_req.clone(),
                &stale,
                NOW_MS + 4,
            ))
        })
        .unwrap_err();
    assert_eq!(err.code, "aifina.ledger.stale_source_version");
    assert_eq!(err.status, 409);

    // 5. F17c stock lot consumed / blocked -> 409 storno_stock_compensation_blocked, zero writes.
    let mut stock_blocked = open_admission(&org_id)?;
    stock_blocked.stock_compensation = StockCompensationCheck::Blocked {
        reason: "lot-02 already consumed".to_owned(),
        escalate_to: "methodologist".to_owned(),
    };
    let err = repo
        .run_tx(|r| {
            block_on(RedStornoService::reverse_full_once(
                r,
                base_req.clone(),
                &stock_blocked,
                NOW_MS + 5,
            ))
        })
        .unwrap_err();
    assert_eq!(err.code, "aifina.ledger.storno_stock_compensation_blocked");
    assert_eq!(err.status, 409);
    assert_eq!(repo.committed_storno_count(), 0);

    // 6. Author A commits once on RSBU entry (identities[0]).
    let first = repo.run_tx(|r| {
        block_on(RedStornoService::reverse_full_once(
            r,
            base_req.clone(),
            &open,
            NOW_MS + 6,
        ))
    })?;
    assert!(!first.replayed);

    // 7. F16-B3: Competing Author B targeting the SECOND book's entry_id (MGMT, identities[1])
    //    is still blocked with 409 storno_overflow (group-level uniqueness).
    let competing_mgmt_req =
        full_storno_request_for_entry(&org_id, &doc_id, &original, 1, "k17-author-b-mgmt")?;
    let err = repo
        .run_tx(|r| {
            block_on(RedStornoService::reverse_full_once(
                r,
                competing_mgmt_req,
                &open,
                NOW_MS + 7,
            ))
        })
        .unwrap_err();
    assert_eq!(err.code, "aifina.ledger.storno_overflow");
    assert_eq!(err.status, 409);
    assert_eq!(repo.committed_storno_count(), 1);

    // 8. F16-B2: Cross-tenant actor attempting replay OR recovery on committed key gets 403.
    let mut foreign_actor = open_admission(&org_id)?;
    foreign_actor.org_id = OrgId::generate();
    let replay_leak_err = repo
        .run_tx(|r| {
            block_on(RedStornoService::reverse_full_once(
                r,
                base_req.clone(),
                &foreign_actor,
                NOW_MS + 8,
            ))
        })
        .unwrap_err();
    assert_eq!(replay_leak_err.code, "aifina.authz.tenant_mismatch");
    assert_eq!(replay_leak_err.status, 403);

    let recover_leak_err = repo
        .run_tx(|r| {
            block_on(RedStornoService::recover_full_storno_by_key(
                r,
                &org_id,
                "k17-author-a",
                &foreign_actor,
            ))
        })
        .unwrap_err();
    assert_eq!(recover_leak_err.code, "aifina.authz.tenant_mismatch");
    assert_eq!(recover_leak_err.status, 403);

    // 9. F16-B2: Revoked permission actor attempting replay OR recovery gets 403 forbidden.
    let mut revoked_actor = open_admission(&org_id)?;
    revoked_actor.has_source_permission = false;
    let replay_forbidden = repo
        .run_tx(|r| {
            block_on(RedStornoService::reverse_full_once(
                r,
                base_req,
                &revoked_actor,
                NOW_MS + 9,
            ))
        })
        .unwrap_err();
    assert_eq!(replay_forbidden.code, "aifina.authz.forbidden");
    assert_eq!(replay_forbidden.status, 403);

    let recover_forbidden = repo
        .run_tx(|r| {
            block_on(RedStornoService::recover_full_storno_by_key(
                r,
                &org_id,
                "k17-author-a",
                &revoked_actor,
            ))
        })
        .unwrap_err();
    assert_eq!(recover_forbidden.code, "aifina.authz.forbidden");
    assert_eq!(recover_forbidden.status, 403);
    Ok(())
}

#[test]
fn k18_drop_recovery_full_payload_mismatch_qty_reconciliation_and_closed_period() -> TestResult {
    let (org_id, doc_id, mut repo, original) = receipt_34050_fixture()?;
    let admission = open_admission(&org_id)?;
    let key = "k18-full-storno-key";
    let req = full_storno_request_for_entry(&org_id, &doc_id, &original, 0, key)?;

    // Part A: Drop BEFORE commit -> rollback leaves 0 storno groups, recovery returns NotFound.
    repo.fail_before_commit = true;
    let pre_err = repo
        .run_tx(|r| {
            block_on(RedStornoService::reverse_full_once(
                r,
                req.clone(),
                &admission,
                NOW_MS + 10,
            ))
        })
        .unwrap_err();
    assert_eq!(pre_err.code, "aifina.tx.aborted_before_commit");
    assert_eq!(repo.committed_storno_count(), 0);
    repo.fail_before_commit = false;

    let before_recovery = repo.run_tx(|r| {
        block_on(RedStornoService::recover_full_storno_by_key(
            r, &org_id, key, &admission,
        ))
    })?;
    assert!(matches!(
        before_recovery,
        FullStornoRecoveryStatus::NotFound
    ));

    // Part B: Retry with same key, drop response AFTER commit -> 1 storno group committed.
    repo.drop_response_after_commit = true;
    let post_err = repo
        .run_tx(|r| {
            block_on(RedStornoService::reverse_full_once(
                r,
                req.clone(),
                &admission,
                NOW_MS + 11,
            ))
        })
        .unwrap_err();
    assert_eq!(post_err.code, "aifina.transport.response_dropped");
    assert_eq!(repo.committed_storno_count(), 1);
    repo.drop_response_after_commit = false;

    // Client restarts and recovers by key: original + 1 storno, net 0 on both sides & units.
    let recovered = repo.run_tx(|r| {
        block_on(RedStornoService::recover_full_storno_by_key(
            r, &org_id, key, &admission,
        ))
    })?;
    let (committed_storno_id, committed_storno_group_id) = match recovered {
        FullStornoRecoveryStatus::Committed(rec) => {
            assert!(rec.receipt.replayed);
            assert_eq!(
                rec.receipt.total_debit,
                Money::new(-TOTAL_MINOR, CurrencyCode::RUB)?
            );
            assert_eq!(
                rec.receipt.total_credit,
                Money::new(-TOTAL_MINOR, CurrencyCode::RUB)?
            );
            assert_eq!(rec.net_debit, Money::zero(CurrencyCode::RUB));
            assert_eq!(rec.net_credit, Money::zero(CurrencyCode::RUB));
            assert!(rec.replacement_allowed);
            assert!(rec.replacement_block_reason.is_none());
            (
                rec.receipt.storno_entry_id,
                rec.receipt.storno_posting_group_id,
            )
        }
        FullStornoRecoveryStatus::NotFound => {
            return Err("expected committed storno on recovery".into());
        }
    };

    // F16-B3: Mutating ANY field on the same key -> 409 payload_mismatch.
    let mut mutated_cases = Vec::new();
    let mut m_reason = req.clone();
    m_reason.reason = "Другая причина".to_owned();
    mutated_cases.push(m_reason);

    let mut m_doc = req.clone();
    m_doc.source.source_document_id = Some(DocumentId::generate());
    mutated_cases.push(m_doc);

    let mut m_ver = req.clone();
    m_ver.source.expected_version = 2;
    mutated_cases.push(m_ver);

    let mut m_nu = req.clone();
    m_nu.tax_period_nu = Some("2026-Q2".to_owned());
    mutated_cases.push(m_nu);

    let mut m_vat = req.clone();
    m_vat.vat_period = Some("2026-Q2".to_owned());
    mutated_cases.push(m_vat);

    let mut m_sheet = req.clone();
    m_sheet.vat_sheet_kind = Some("additional_sheet".to_owned());
    mutated_cases.push(m_sheet);

    for mutated in mutated_cases {
        let mismatch = repo
            .run_tx(|r| {
                block_on(RedStornoService::reverse_full_once(
                    r,
                    mutated,
                    &admission,
                    NOW_MS + 12,
                ))
            })
            .unwrap_err();
        assert_eq!(mismatch.code, "aifina.idempotency.payload_mismatch");
        assert_eq!(mismatch.status, 409);
    }

    // F16-B3: Corrupted qty_micro in stored storno fails line-level unit cancellation check.
    let mut qty_drift_copy = repo.clone();
    if let Some(storno) = qty_drift_copy
        .committed
        .groups_by_id
        .get_mut(&committed_storno_group_id)
    {
        storno.posting.entries[0].lines[1].qty_micro = QtyMicro(-500_000);
    }
    let drift_recovery = qty_drift_copy.run_tx(|r| {
        block_on(RedStornoService::recover_full_storno_by_key(
            r, &org_id, key, &admission,
        ))
    })?;
    match drift_recovery {
        FullStornoRecoveryStatus::Committed(rec) => {
            assert!(!rec.replacement_allowed);
            assert!(
                rec.replacement_block_reason
                    .as_deref()
                    .unwrap_or("")
                    .contains("quantity")
            );
        }
        FullStornoRecoveryStatus::NotFound => {
            return Err("expected committed storno on qty drift copy".into());
        }
    }

    // Part C: On a copy, close period between storno and replacement.
    let mut closed_copy = repo.clone();
    let mut closed_admission = admission.clone();
    closed_admission.period_open = false;
    closed_admission.allowed_fallback_period = Some("2026-04".to_owned());

    // Replaying the same key STILL shows the already-accepted receipt (no new storno).
    let replayed = closed_copy.run_tx(|r| {
        block_on(RedStornoService::reverse_full_once(
            r,
            req,
            &closed_admission,
            NOW_MS + 13,
        ))
    })?;
    assert!(replayed.replayed);
    assert_eq!(replayed.storno_entry_id, committed_storno_id);
    assert_eq!(closed_copy.committed_storno_count(), 1);

    // Recovery keeps both groups, verifies net 0, and blocks replacement with closed-period reason.
    let closed_recovery = closed_copy.run_tx(|r| {
        block_on(RedStornoService::recover_full_storno_by_key(
            r,
            &org_id,
            key,
            &closed_admission,
        ))
    })?;
    match closed_recovery {
        FullStornoRecoveryStatus::Committed(rec) => {
            assert_eq!(rec.receipt.storno_entry_id, committed_storno_id);
            assert_eq!(rec.net_debit, Money::zero(CurrencyCode::RUB));
            assert_eq!(rec.net_credit, Money::zero(CurrencyCode::RUB));
            assert!(!rec.replacement_allowed);
            assert!(
                rec.replacement_block_reason
                    .as_deref()
                    .unwrap_or("")
                    .contains("2026-04")
            );
        }
        FullStornoRecoveryStatus::NotFound => {
            return Err("expected committed storno on closed copy".into());
        }
    }
    assert_eq!(closed_copy.committed_storno_count(), 1);
    Ok(())
}
