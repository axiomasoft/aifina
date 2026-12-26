//! K16/K17/K18 single-shot full red storno, admission guards, and pre/post-commit drop recovery.
use aifina_core::{
    AccountId, ActorId, BusinessDate, CurrencyCode, DocumentId, JournalEntryId, Money, OrgId,
    PrefixedUlid, ProblemDetails, QtyMicro, domain::temporal::ValidInterval,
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

fn block_on<F: Future>(future: F) -> F::Output {
    let mut fut = Box::pin(future);
    let mut cx = Context::from_waker(Waker::noop());
    match Pin::as_mut(&mut fut).poll(&mut cx) {
        Poll::Ready(out) => out,
        Poll::Pending => panic!("in-memory journal repository future yielded unexpectedly"),
    }
}

#[derive(Clone, Default)]
struct TxLedgerState {
    accounts: BTreeMap<PrefixedUlid, AccountVersion>,
    groups_by_entry: BTreeMap<JournalEntryId, SealedGroup>,
    groups_by_id: BTreeMap<JournalEntryId, SealedGroup>,
    receipts_by_key: BTreeMap<(OrgId, String), FullStornoReceipt>,
    receipts_by_original: BTreeMap<(OrgId, JournalEntryId), FullStornoReceipt>,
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

    async fn find_full_storno_for_original(
        &mut self,
        org_id: &OrgId,
        original_entry_id: &JournalEntryId,
    ) -> Result<Option<FullStornoReceipt>, ProblemDetails> {
        Ok(self
            .working
            .receipts_by_original
            .get(&(org_id.clone(), original_entry_id.clone()))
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
        self.working.receipts_by_original.insert(
            (self.org_id.clone(), receipt.original_entry_id.clone()),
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

fn approved_stock_fixture() -> StockCompensationCheck {
    StockCompensationCheck::Approved {
        compensation_method: "full_red_storno_and_lot_return".to_owned(),
        lot_check_passed: true,
        verified_positions: vec![
            StockPositionCheck {
                line_key: "line-1".to_owned(),
                warehouse_id: "wh-main".to_owned(),
                lot_id: "lot-01".to_owned(),
                qty_micro: 1_000_000,
                amount_minor: LINE1_MINOR,
                lot_available: true,
            },
            StockPositionCheck {
                line_key: "line-2".to_owned(),
                warehouse_id: "wh-second".to_owned(),
                lot_id: "lot-02".to_owned(),
                qty_micro: 1_000_000,
                amount_minor: LINE2_MINOR,
                lot_available: true,
            },
        ],
    }
}

fn open_admission(org_id: &OrgId) -> StornoAdmissionContext {
    StornoAdmissionContext {
        actor_id: ActorId::generate(),
        org_id: org_id.clone(),
        has_reverse_permission: true,
        has_source_permission: true,
        period_open: true,
        allowed_fallback_period: None,
        current_source_version: 1,
        source_org_id: org_id.clone(),
        stock_compensation: approved_stock_fixture(),
    }
}

fn full_storno_request(
    org_id: &OrgId,
    doc_id: &DocumentId,
    original: &SealedGroup,
    key: &str,
) -> Result<FullStornoRequest, Box<dyn std::error::Error>> {
    Ok(FullStornoRequest {
        idempotency_key: key.to_owned(),
        source: StornoSourceExpectation {
            org_id: org_id.clone(),
            entry_id: original.identities[0].id.clone(),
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
fn k16_full_red_storno_writes_single_negative_34050_group_and_zeroes_intermediate_osv() -> TestResult
{
    let (org_id, doc_id, mut repo, original) = receipt_34050_fixture()?;
    let admission = open_admission(&org_id);
    let req = full_storno_request(&org_id, &doc_id, &original, "k16-storno-key-1")?;

    // Before confirm (cancel path): 0 storno groups, OSV equals original 34050.
    assert_eq!(repo.committed_storno_count(), 0);
    let before_cube = RollupProjectionBuilder::rebuild_from_genesis(&repo.committed_postings())?;
    assert!(!before_cube.totals.is_empty());

    // Confirm full storno -> single reverse group of -34050 / -34050.
    let receipt = repo.run_tx(|r| {
        block_on(RedStornoService::reverse_full_once(
            r,
            req,
            &admission,
            NOW_MS + 1,
        ))
    })?;

    assert!(!receipt.replayed);
    assert_eq!(receipt.total_debit_minor, -TOTAL_MINOR);
    assert_eq!(receipt.total_credit_minor, -TOTAL_MINOR);
    assert_eq!(receipt.original_entry_id, original.identities[0].id);
    assert_eq!(receipt.original_posting_group_id, original.id);
    assert_eq!(receipt.source_document_id, Some(doc_id));
    assert_eq!(repo.committed_storno_count(), 1);

    // Intermediate OSV across both books must net strictly to zero before replacement (33550).
    let after_cube = RollupProjectionBuilder::rebuild_from_genesis(&repo.committed_postings())?;
    let empty_cube = RollupProjectionBuilder::rebuild_from_genesis(&[])?;
    assert_eq!(after_cube, empty_cube);
    Ok(())
}

#[test]
fn k17_each_restriction_blocks_independently_and_prevents_competing_storno() -> TestResult {
    let (org_id, doc_id, mut repo, original) = receipt_34050_fixture()?;
    let base_req = full_storno_request(&org_id, &doc_id, &original, "k17-author-a")?;

    // 1. Closed period -> 409 period_closed with fallback hint, zero writes.
    let mut closed = open_admission(&org_id);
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
    let mut no_reverse = open_admission(&org_id);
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
    let mut wrong_org = open_admission(&org_id);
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
    let mut stale = open_admission(&org_id);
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
    let mut stock_blocked = open_admission(&org_id);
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

    // 6. Author A commits once; competing Author B with a different key is rejected with storno_overflow.
    let open = open_admission(&org_id);
    let first = repo.run_tx(|r| {
        block_on(RedStornoService::reverse_full_once(
            r,
            base_req.clone(),
            &open,
            NOW_MS + 6,
        ))
    })?;
    assert!(!first.replayed);

    let competing_req = full_storno_request(&org_id, &doc_id, &original, "k17-author-b-competing")?;
    let err = repo
        .run_tx(|r| {
            block_on(RedStornoService::reverse_full_once(
                r,
                competing_req,
                &open,
                NOW_MS + 7,
            ))
        })
        .unwrap_err();
    assert_eq!(err.code, "aifina.ledger.storno_overflow");
    assert_eq!(err.status, 409);
    assert_eq!(repo.committed_storno_count(), 1);
    Ok(())
}

#[test]
fn k18_drop_before_and_after_commit_recovers_single_storno_and_blocks_replacement_if_period_closed()
-> TestResult {
    let (org_id, doc_id, mut repo, original) = receipt_34050_fixture()?;
    let admission = open_admission(&org_id);
    let key = "k18-full-storno-key";
    let req = full_storno_request(&org_id, &doc_id, &original, key)?;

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

    // Client restarts and recovers by key: original + 1 storno, net 0 on both sides, replacement allowed.
    let recovered = repo.run_tx(|r| {
        block_on(RedStornoService::recover_full_storno_by_key(
            r, &org_id, key, &admission,
        ))
    })?;
    let committed_storno_id = match recovered {
        FullStornoRecoveryStatus::Committed(rec) => {
            assert!(rec.receipt.replayed);
            assert_eq!(rec.receipt.total_debit_minor, -TOTAL_MINOR);
            assert_eq!(rec.receipt.total_credit_minor, -TOTAL_MINOR);
            assert_eq!(rec.net_debit_minor, 0);
            assert_eq!(rec.net_credit_minor, 0);
            assert!(rec.replacement_allowed);
            assert!(rec.replacement_block_reason.is_none());
            rec.receipt.storno_entry_id
        }
        FullStornoRecoveryStatus::NotFound => panic!("expected committed storno on recovery"),
    };

    // Mutated payload under the same key -> 409 payload_mismatch.
    let mut mutated = req.clone();
    mutated.reason = "Другая причина на том же ключе".to_owned();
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

    // Part C: On a copy, close period between storno and replacement.
    let mut closed_copy = repo.clone();
    let mut closed_admission = admission.clone();
    closed_admission.period_open = false;
    closed_admission.allowed_fallback_period = Some("2026-04".to_owned());

    // Replaying the same key STILL shows the already-accepted receipt (no new storno, no hidden error).
    let replayed = closed_copy.run_tx(|r| {
        block_on(RedStornoService::reverse_full_once(
            r,
            req.clone(),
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
            assert_eq!(rec.net_debit_minor, 0);
            assert_eq!(rec.net_credit_minor, 0);
            assert!(!rec.replacement_allowed);
            assert!(
                rec.replacement_block_reason
                    .as_deref()
                    .unwrap_or("")
                    .contains("2026-04")
            );
        }
        FullStornoRecoveryStatus::NotFound => panic!("expected committed storno on closed copy"),
    }
    assert_eq!(closed_copy.committed_storno_count(), 1);
    Ok(())
}
