// @vitest-environment happy-dom
import { createApp, h, nextTick, ref } from 'vue';
import { afterEach, describe, expect, it } from 'vitest';
import { AfBudgetRequestReviewPanel } from './AfBudgetRequestReviewPanel';
import { createBudgetRequestReviewHttpTransport } from './budgetRequestReviewHttp';
import AfPersonaShell from '../shell/AfPersonaShell.vue';
import type { PersonaTransport } from '../shell/personaTransport';
import {
  createBudgetRequestReviewController,
  evaluateLimitPreview,
  readReviewRoute,
  writeReviewRoute,
  type BudgetLineSnapshot,
  type BudgetReviewTransportPort,
  type PaymentRequestReviewItem,
  type ReplacementComparison,
  type ReviewHistoryEntry,
  type ReviewProblem,
  type ReviewScope,
} from './budgetRequestReview';
import type { CurrencyCode, MoneyDto } from '../transport/apiClient';

const RUB = 'RUB' as CurrencyCode;
const USD = 'USD' as CurrencyCode;
const rub = (minor: string): MoneyDto => ({ minor: minor as MoneyDto['minor'], currency: RUB });
const usd = (minor: string): MoneyDto => ({ minor: minor as MoneyDto['minor'], currency: USD });

const CFO_SCOPE_A: ReviewScope = {
  orgId: 'org_a',
  actorId: 'usr_cfo_a',
  roleId: 'cfo',
  canRead: true,
  canApprove: true,
  policyEpoch: 7,
};

const AUTHOR_SECOND_ROLE_A: ReviewScope = {
  orgId: 'org_a',
  actorId: 'usr_author_a',
  roleId: 'cfo',
  canRead: true,
  canApprove: true,
  policyEpoch: 7,
};

const OWNER_SCOPE_B: ReviewScope = {
  orgId: 'org_b',
  actorId: 'usr_owner_b',
  roleId: 'owner',
  canRead: true,
  canApprove: false,
  policyEpoch: 7,
};

function makeFakeReviewServer(opts: {
  policy?: 'SIGNAL' | 'BLOCKING_ESCALATE';
  limitMinor?: string;
  reservedMinor?: string;
  amountMinor?: string;
  dropNextApprove?: boolean;
  emptyQueue?: boolean;
  failNextLoad?: ReviewProblem;
} = {}) {
  let budget: BudgetLineSnapshot = {
    limitId: 'lim_q',
    revisionNo: 1,
    currency: RUB,
    limit: rub(opts.limitMinor ?? '10000000'),
    reserved: rub(opts.reservedMinor ?? '9000000'),
    consumed: rub('0'),
    policy: opts.policy ?? 'SIGNAL',
  };

  let failNextLoad = opts.failNextLoad;
  let dropNextApprove = opts.dropNextApprove ?? false;
  let localOrderSeq = 0;
  let releaseCount = 0;
  const approvedAttempts = new Map<string, string>();
  const items = new Map<string, PaymentRequestReviewItem>();
  const history: ReviewHistoryEntry[] = [];
  const replacements: ReplacementComparison[] = [];

  if (!opts.emptyQueue) {
    const req: PaymentRequestReviewItem = {
      requestId: 'req_q1',
      orgId: 'org_a',
      attemptKey: 'att_q1_init',
      intentDigest: 'sha256:req_q1_2000000_acc1',
      initiatorId: 'usr_author_a',
      payeeId: 'pty_vendor',
      payeeName: 'Поставщик Q',
      payeeAccount: '40702810000000000001',
      payeeVerified: true,
      becQuarantineHold: false,
      amount: rub(opts.amountMinor ?? '2000000'),
      limitId: 'lim_q',
      budgetRevisionNo: 1,
      policy: budget.policy,
      state: budget.policy === 'BLOCKING_ESCALATE' ? 'ESCALATED_CFO' : 'WITHIN_LIMIT',
      holdReason: budget.policy === 'BLOCKING_ESCALATE' ? 'BUDGET_LIMIT_EXCEEDED' : 'NONE',
      overrun: rub('1000000'),
      nextApproverRole: budget.policy === 'BLOCKING_ESCALATE' ? 'Финдиректор' : null,
      approverContact: 'cfo-desk@example.test',
      decisionReason: null,
      warningCode: null,
      localOrderId: null,
      transmittedToBank: false,
      debitedMinor: '0',
      approvalId: null,
      invalidatedApprovalId: null,
      replacedByRequestId: null,
      linkedPreviousRequestId: null,
      revision: 1,
      policyEpoch: 7,
    };
    items.set(req.requestId, req);
    history.push({
      attemptKey: req.attemptKey,
      requestId: req.requestId,
      action: 'initial_check',
      state: req.state,
      holdReason: req.holdReason,
      actorId: req.initiatorId,
      actorRole: 'bank_treasury_operator',
      budgetRevisionNo: 1,
      reason: null,
      policyEpoch: 7,
    });
  }

  const transport: BudgetReviewTransportPort = {
    async listQueue(scope) {
      if (failNextLoad) {
        const err = failNextLoad;
        failNextLoad = undefined;
        throw err;
      }
      if (!scope.canRead) {
        throw { status: 403, code: 'aifina.auth.forbidden', message: '403 запрещено', retryable: false } satisfies ReviewProblem;
      }
      return {
        queue: Array.from(items.values()).filter(i => i.orgId === scope.orgId),
        history: [...history],
        budget,
        replacements: [...replacements],
      };
    },

    async approveRequest(scope, input) {
      if (!scope.canApprove) {
        throw { status: 403, code: 'aifina.auth.forbidden', message: 'Нет права', retryable: false } satisfies ReviewProblem;
      }
      const req = items.get(input.requestId);
      if (!req || req.orgId !== scope.orgId) {
        throw { status: 404, code: 'aifina.treasury.not_found', message: 'Не найдено', retryable: false } satisfies ReviewProblem;
      }
      if (req.initiatorId === scope.actorId) {
        throw { status: 403, code: 'aifina.treasury.self_approval_forbidden', message: 'Самоодобрение запрещено', retryable: false } satisfies ReviewProblem;
      }
      const priorDigest = approvedAttempts.get(input.attemptKey);
      if (priorDigest && priorDigest !== input.intentDigest) {
        throw { status: 409, code: 'aifina.idempotency.payload_mismatch', message: 'Ключ занят другим телом', retryable: false } satisfies ReviewProblem;
      }
      if (input.expectedBudgetRevisionNo !== budget.revisionNo) {
        throw { status: 409, code: 'aifina.treasury.stale_budget_revision', message: 'Устаревшая версия лимита', retryable: false } satisfies ReviewProblem;
      }
      if (input.amount.currency !== budget.currency) {
        throw { status: 422, code: 'aifina.treasury.budget_currency_mismatch', message: 'Неверная валюта', retryable: false } satisfies ReviewProblem;
      }
      if (req.becQuarantineHold || !req.payeeVerified) {
        const held: PaymentRequestReviewItem = {
          ...req,
          state: 'BEC_HOLD',
          holdReason: 'BEC_ACCOUNT_QUARANTINED',
          nextApproverRole: 'Казначей (проверка реквизитов)',
        };
        items.set(req.requestId, held);
        throw { status: 409, code: 'aifina.treasury.bec_hold', message: 'Реквизиты не подтверждены', retryable: false } satisfies ReviewProblem;
      }
      const preview = evaluateLimitPreview(budget, input.amount);
      if (preview.wouldExceed && budget.policy === 'BLOCKING_ESCALATE') {
        const escalated: PaymentRequestReviewItem = {
          ...req,
          state: 'ESCALATED_CFO',
          holdReason: 'BUDGET_LIMIT_EXCEEDED',
          overrun: preview.overrun,
          nextApproverRole: 'Финдиректор',
        };
        items.set(req.requestId, escalated);
        throw { status: 409, code: 'aifina.treasury.blocking_escalate', message: 'Превышение лимита: требуется повышение предела или отказ', retryable: false } satisfies ReviewProblem;
      }

      if (!priorDigest) {
        localOrderSeq += 1;
        approvedAttempts.set(input.attemptKey, input.intentDigest);
        budget = { ...budget, reserved: preview.projectedReserved };
      }
      const nextState = preview.wouldExceed ? 'SIGNALLED' : req.budgetRevisionNo < budget.revisionNo ? 'RE_REVIEW_APPROVED' : 'WITHIN_LIMIT';
      const updated: PaymentRequestReviewItem = {
        ...req,
        state: nextState,
        holdReason: 'NONE',
        overrun: preview.overrun,
        warningCode: preview.wouldExceed ? 'BUDGET_OVERRUN_SIGNAL' : null,
        localOrderId: `ord_local_${localOrderSeq}`,
        approvalId: `apr_${localOrderSeq}`,
        budgetRevisionNo: budget.revisionNo,
        nextApproverRole: null,
        decisionReason: input.reason ?? 'Одобрено',
        revision: req.revision + 1,
      };
      items.set(req.requestId, updated);
      const entry: ReviewHistoryEntry = {
        attemptKey: input.attemptKey,
        requestId: req.requestId,
        action: req.budgetRevisionNo < budget.revisionNo ? 're_review' : 'approve',
        state: nextState,
        holdReason: 'NONE',
        actorId: scope.actorId,
        actorRole: scope.roleId,
        budgetRevisionNo: budget.revisionNo,
        reason: updated.decisionReason,
        policyEpoch: scope.policyEpoch,
      };
      history.unshift(entry);
      if (dropNextApprove) {
        dropNextApprove = false;
        throw { status: 503, code: 'aifina.network.dropped', message: 'Ответ потерян после фиксации', retryable: true, supportRef: 'sup_b48_drop' } satisfies ReviewProblem;
      }
      return { item: updated, budget, historyEntry: entry };
    },

    async rejectRequest(scope, input) {
      const req = items.get(input.requestId)!;
      const rejected: PaymentRequestReviewItem = {
        ...req,
        state: 'REJECTED_WITH_REASON',
        decisionReason: input.reason,
        nextApproverRole: null,
        localOrderId: null,
        revision: req.revision + 1,
      };
      items.set(req.requestId, rejected);
      const entry: ReviewHistoryEntry = {
        attemptKey: input.attemptKey,
        requestId: req.requestId,
        action: 'reject',
        state: 'REJECTED_WITH_REASON',
        holdReason: req.holdReason,
        actorId: scope.actorId,
        actorRole: scope.roleId,
        budgetRevisionNo: budget.revisionNo,
        reason: input.reason,
        policyEpoch: scope.policyEpoch,
      };
      history.unshift(entry);
      return { item: rejected, budget, historyEntry: entry };
    },

    async recoverByAttemptKey(scope, attemptKey) {
      const foundHist = history.find(h => h.attemptKey === attemptKey);
      const item = foundHist ? (items.get(foundHist.requestId) ?? null) : null;
      return { item: item && item.orgId === scope.orgId ? item : null, budget, history: [...history] };
    },

    async replaceRequest(scope, input) {
      const src = items.get(input.sourceRequestId)!;
      if (src.transmittedToBank) {
        throw { status: 409, code: 'aifina.treasury.handoff_in_flight', message: 'Передача уже начата', retryable: false } satisfies ReviewProblem;
      }
      releaseCount += 1;
      const releasedMinor = BigInt(src.amount.minor);
      const newReserved = BigInt(budget.reserved.minor) - releasedMinor;
      budget = { ...budget, reserved: rub((newReserved > 0n ? newReserved : 0n).toString()) };

      const newReqId = `${src.requestId}_r${src.revision + 1}`;
      const cancelled: PaymentRequestReviewItem = {
        ...src,
        state: 'CANCELLED_FOR_REPLACEMENT',
        invalidatedApprovalId: src.approvalId,
        replacedByRequestId: newReqId,
        approvalId: null,
        localOrderId: null,
        revision: src.revision + 1,
      };
      items.set(src.requestId, cancelled);

      const replacement: PaymentRequestReviewItem = {
        ...src,
        requestId: newReqId,
        attemptKey: input.attemptKey,
        intentDigest: `sha256:${newReqId}_${input.newAmount.minor}_${input.newPayeeAccount}`,
        amount: input.newAmount,
        payeeId: input.newPayeeId,
        payeeAccount: input.newPayeeAccount,
        payeeVerified: input.payeeVerified,
        becQuarantineHold: !input.payeeVerified,
        state: input.payeeVerified ? 'ESCALATED_CFO' : 'BEC_HOLD',
        holdReason: input.payeeVerified ? 'BUDGET_LIMIT_EXCEEDED' : 'BEC_ACCOUNT_QUARANTINED',
        approvalId: null,
        invalidatedApprovalId: src.approvalId,
        linkedPreviousRequestId: src.requestId,
        replacedByRequestId: null,
        localOrderId: null,
        revision: 1,
        decisionReason: input.reason,
      };
      items.set(newReqId, replacement);

      const comparison: ReplacementComparison = {
        sourceRequestId: src.requestId,
        newRequestId: newReqId,
        oldAmount: src.amount,
        newAmount: input.newAmount,
        oldPayeeAccount: src.payeeAccount,
        newPayeeAccount: input.newPayeeAccount,
        invalidatedApprovalId: src.approvalId ?? 'none',
        releasedAmount: src.amount,
        requiresNewApproval: true,
        becHeld: !input.payeeVerified,
      };
      replacements.unshift(comparison);
      const entry: ReviewHistoryEntry = {
        attemptKey: input.attemptKey,
        requestId: newReqId,
        action: 'cancel_replace',
        state: replacement.state,
        holdReason: replacement.holdReason,
        actorId: scope.actorId,
        actorRole: scope.roleId,
        budgetRevisionNo: budget.revisionNo,
        reason: input.reason,
        policyEpoch: scope.policyEpoch,
      };
      history.unshift(entry);
      return { replacement, comparison, budget, historyEntry: entry };
    },
  };

  return {
    transport,
    getBudget: () => budget,
    getOrdersCount: () => localOrderSeq,
    getReleaseCount: () => releaseCount,
    publishLimit: (limitMinor: string) => {
      budget = { ...budget, revisionNo: budget.revisionNo + 1, limit: rub(limitMinor) };
    },
    addRequest: (req: PaymentRequestReviewItem) => items.set(req.requestId, req),
  };
}

const cleanup: Array<() => void> = [];
afterEach(() => {
  while (cleanup.length > 0) cleanup.pop()?.();
  window.history.replaceState({}, '', '/');
});

function mountReview(
  controller: ReturnType<typeof createBudgetRequestReviewController>,
  scope: ReviewScope,
  showApprovalActions = true,
) {
  const host = document.createElement('div');
  document.body.append(host);
  const showRef = ref(showApprovalActions);
  const app = createApp({
    render: () =>
      h(AfBudgetRequestReviewPanel, {
        controller,
        scope,
        showApprovalActions: showRef.value,
      }),
  });
  app.mount(host);
  const unmount = () => {
    app.unmount();
    host.remove();
  };
  cleanup.push(unmount);
  return { host, showRef, unmount };
}

describe('B48b budget request review and replacement in Vue (Z130-Z132, Z135-Z136)', () => {
  it('Z130 Signal: preview 1M available / 1M overrun, dropped approve recovered across unmount with single order and zero bank transfer', async () => {
    const srv = makeFakeReviewServer({ policy: 'SIGNAL', dropNextApprove: true });
    let clockMs = 5_000_000;
    const ctrl = createBudgetRequestReviewController(srv.transport, CFO_SCOPE_A, () => clockMs);
    await ctrl.load();

    const m1 = mountReview(ctrl, CFO_SCOPE_A);
    await nextTick();
    expect(m1.host.querySelector('[data-af-review-available]')?.textContent).toContain('10');
    expect(m1.host.querySelector('[data-af-review-overrun]')?.textContent).toContain('10');
    expect(m1.host.querySelector('[data-af-review-settlement]')?.textContent).toContain('Нет передачи в банк');

    const res = await ctrl.approve({
      attemptKey: 'att_z130_apr',
      intentDigest: 'sha256:req_q1_2000000_acc1',
      expectedBudgetRevisionNo: 1,
    });
    expect(res).toBeNull();
    expect(ctrl.phase.value).toBe('unknown_outcome');
    m1.unmount(); // simulates resize/panel destroy

    clockMs += 180;
    const recovered = await ctrl.recoverByAttemptKey('att_z130_apr');
    expect(recovered?.state).toBe('SIGNALLED');
    expect(recovered?.warningCode).toBe('BUDGET_OVERRUN_SIGNAL');
    expect(recovered?.localOrderId).toBe('ord_local_1');
    expect(recovered?.transmittedToBank).toBe(false);
    expect(srv.getBudget().reserved.minor).toBe('11000000');
    expect(srv.getOrdersCount()).toBe(1);
    expect(ctrl.lastRecoverySeconds.value).toBe(0.18);

    console.info(
      'B48B_METRICS',
      JSON.stringify({
        z130_recovery_secs: ctrl.lastRecoverySeconds.value,
        z130_reserved_after: srv.getBudget().reserved.minor,
        z130_local_orders: srv.getOrdersCount(),
      }),
    );
  });

  it('Z131 & Z132 BlockingEscalate: reject keeps 9M reserve; publish 11M rejects stale rev & self-approval; peer approves once', async () => {
    const srv = makeFakeReviewServer({ policy: 'BLOCKING_ESCALATE' });
    const ctrl = createBudgetRequestReviewController(srv.transport, CFO_SCOPE_A);
    await ctrl.load();
    const m = mountReview(ctrl, CFO_SCOPE_A);
    await nextTick();
    expect(m.host.querySelector('[data-af-review-next-approver]')?.textContent).toContain('Финдиректор');
    expect(srv.getBudget().reserved.minor).toBe('9000000');

    // Reject with reason -> reserve remains 9M, zero orders
    const rej = await ctrl.reject({ attemptKey: 'att_z131_rej', reason: 'Нет бюджета в декабре' });
    expect(rej?.state).toBe('REJECTED_WITH_REASON');
    expect(srv.getBudget().reserved.minor).toBe('9000000');
    expect(srv.getOrdersCount()).toBe(0);

    // Z132 branch: publish 11M limit -> stale rev rejected, self-approval rejected, peer succeeds
    const srv2 = makeFakeReviewServer({ policy: 'BLOCKING_ESCALATE' });
    srv2.publishLimit('11000000');
    const cAuthor = createBudgetRequestReviewController(srv2.transport, AUTHOR_SECOND_ROLE_A);
    await cAuthor.load();
    expect(
      await cAuthor.approve({
        attemptKey: 'att_z132_self',
        intentDigest: 'sha256:req_q1_2000000_acc1',
        expectedBudgetRevisionNo: 2,
      }),
    ).toBeNull();
    expect(cAuthor.phase.value).toBe('denied');

    const cPeer = createBudgetRequestReviewController(srv2.transport, CFO_SCOPE_A);
    await cPeer.load();
    expect(
      await cPeer.approve({
        attemptKey: 'att_z132_stale',
        intentDigest: 'sha256:req_q1_2000000_acc1',
        expectedBudgetRevisionNo: 1,
      }),
    ).toBeNull();
    expect(cPeer.phase.value).toBe('conflict');

    const ok = await cPeer.approve({
      attemptKey: 'att_z132_ok',
      intentDigest: 'sha256:req_q1_2000000_acc1',
      expectedBudgetRevisionNo: 2,
    });
    expect(ok?.state).toBe('RE_REVIEW_APPROVED');
    expect(srv2.getBudget().reserved.minor).toBe('11000000');
    expect(srv2.getOrdersCount()).toBe(1);
  });

  it('Z135 boundary race (1M free) & currency mismatch USD/RUB abort without partial write', async () => {
    const srv = makeFakeReviewServer({ policy: 'BLOCKING_ESCALATE', limitMinor: '10000000', reservedMinor: '9000000', amountMinor: '1000000' });
    srv.addRequest({
      requestId: 'req_q2',
      orgId: 'org_a',
      attemptKey: 'att_q2_init',
      intentDigest: 'sha256:q2',
      initiatorId: 'usr_other',
      payeeId: 'pty_2',
      payeeName: 'Второй поставщик',
      payeeAccount: '40702810000000000002',
      payeeVerified: true,
      becQuarantineHold: false,
      amount: rub('1000000'),
      limitId: 'lim_q',
      budgetRevisionNo: 1,
      policy: 'BLOCKING_ESCALATE',
      state: 'WITHIN_LIMIT',
      holdReason: 'NONE',
      overrun: rub('0'),
      nextApproverRole: null,
      approverContact: 'cfo-desk@example.test',
      decisionReason: null,
      warningCode: null,
      localOrderId: null,
      transmittedToBank: false,
      debitedMinor: '0',
      approvalId: null,
      invalidatedApprovalId: null,
      replacedByRequestId: null,
      linkedPreviousRequestId: null,
      revision: 1,
      policyEpoch: 7,
    });

    const c1 = createBudgetRequestReviewController(srv.transport, CFO_SCOPE_A);
    const c2 = createBudgetRequestReviewController(srv.transport, CFO_SCOPE_A);
    await c1.load();
    await c2.load();
    c1.selectRequest('req_q1');
    c2.selectRequest('req_q2');

    const first = await c1.approve({ attemptKey: 'att_race_1', intentDigest: 'sha256:req_q1_2000000_acc1', expectedBudgetRevisionNo: 1 });
    expect(first?.state).toBe('WITHIN_LIMIT');
    expect(srv.getBudget().reserved.minor).toBe('10000000');

    const second = await c2.approve({ attemptKey: 'att_race_2', intentDigest: 'sha256:q2', expectedBudgetRevisionNo: 1 });
    expect(second).toBeNull();
    expect(c2.phase.value).toBe('conflict');
    expect(srv.getBudget().reserved.minor).toBe('10000000');

    // Currency mismatch throws cleanly with zero partial mutation
    expect(() => evaluateLimitPreview(srv.getBudget(), usd('1000000'))).toThrow('budget_currency_mismatch');
  });

  it('Z136 replacement invalidates old approval, releases reserve once, holds unverified payee, empty queue, URL reload, rollback', async () => {
    const srv = makeFakeReviewServer({ policy: 'SIGNAL' });
    const ctrl = createBudgetRequestReviewController(srv.transport, CFO_SCOPE_A);
    await ctrl.load();
    await ctrl.approve({
      attemptKey: 'att_z136_base',
      intentDigest: 'sha256:req_q1_2000000_acc1',
      expectedBudgetRevisionNo: 1,
    });
    expect(srv.getBudget().reserved.minor).toBe('11000000');

    // Replay same key with different digest -> 409 payload mismatch
    const tampered = await ctrl.approve({
      attemptKey: 'att_z136_base',
      intentDigest: 'sha256:tampered_2100000',
      expectedBudgetRevisionNo: 1,
    });
    expect(tampered).toBeNull();
    expect(ctrl.phase.value).toBe('conflict');

    // Replace with unverified payee at same amount -> old approval invalidated, reserve released once, BEC_HOLD
    const cmp = await ctrl.replace({
      attemptKey: 'att_z136_rep_payee',
      newAmount: rub('2000000'),
      newPayeeAccount: '40702810999999999999',
      newPayeeId: 'pty_new',
      payeeVerified: false,
      reason: 'Смена реквизитов получателя',
    });
    expect(cmp?.invalidatedApprovalId).toBe('apr_1');
    expect(cmp?.becHeld).toBe(true);
    expect(srv.getReleaseCount()).toBe(1);
    expect(srv.getBudget().reserved.minor).toBe('9000000');

    // Deep-link URL strips forbidden money/account params & restores by key
    window.history.replaceState({}, '', '/?requestId=req_q1_r2&attemptKey=att_z136_rep_payee&amountMinor=2000000&payeeAccount=407028');
    writeReviewRoute({ requestId: 'req_q1_r2', attemptKey: 'att_z136_rep_payee' });
    expect(window.location.search).not.toContain('amountMinor');
    expect(window.location.search).not.toContain('payeeAccount');
    const restored = await ctrl.restoreFromRoute(readReviewRoute());
    expect(restored).toBe('att_z136_rep_payee');

    // Rollback hides approve buttons while keeping history & approver contact visible
    const m = mountReview(ctrl, CFO_SCOPE_A, false);
    await nextTick();
    expect(m.host.querySelector('[data-af-review-actions]')).toBeNull();
    expect(m.host.querySelector('[data-af-review-rollback-contact]')?.textContent).toContain('cfo-desk@example.test');
    expect(m.host.querySelector('[data-af-review-history]')).not.toBeNull();

    // Empty queue shows history fallback
    const emptySrv = makeFakeReviewServer({ emptyQueue: true });
    const emptyCtrl = createBudgetRequestReviewController(emptySrv.transport, CFO_SCOPE_A);
    await emptyCtrl.load();
    expect(emptyCtrl.showHistoryFallback.value).toBe(true);

    // Org switch clears state & vanished key does not substitute
    ctrl.setScope(OWNER_SCOPE_B);
    expect(ctrl.activeItem.value).toBeNull();
    expect(ctrl.focusReturnKey.value).toBe('');
    expect(await ctrl.recoverByAttemptKey('att_missing')).toBeNull();
    expect(ctrl.phase.value).toBe('vanished');
    const miss = await emptyCtrl.recoverByAttemptKey('att_missing');
    expect(miss).toBeNull();
    expect(emptyCtrl.phase.value).toBe('vanished');

    // 403 before entry fails closed
    const deniedSrv = makeFakeReviewServer({
      failNextLoad: { status: 403, code: 'aifina.auth.forbidden', message: '403 до входа', retryable: false, supportRef: 'sup_403_rev' },
    });
    const deniedCtrl = createBudgetRequestReviewController(deniedSrv.transport, CFO_SCOPE_A);
    await deniedCtrl.load();
    expect(deniedCtrl.phase.value).toBe('denied');
    expect(deniedCtrl.supportRef.value).toBe('sup_403_rev');
  });

  it('B48B-02 panel generates revision-aware attemptKeys and executes UI replacement form', async () => {
    const srv = makeFakeReviewServer({ policy: 'BLOCKING_ESCALATE' });
    const seenKeys: string[] = [];
    const wrapped: BudgetReviewTransportPort = {
      ...srv.transport,
      async approveRequest(scope, input) {
        seenKeys.push(input.attemptKey);
        return srv.transport.approveRequest(scope, input);
      },
      async reReviewRequest(scope, input) {
        seenKeys.push(input.attemptKey);
        return srv.transport.approveRequest(scope, input);
      },
    };
    const ctrl = createBudgetRequestReviewController(wrapped, CFO_SCOPE_A);
    await ctrl.load();
    const m = mountReview(ctrl, CFO_SCOPE_A);
    await nextTick();

    // First click on rev1 escalates / conflicts; key must contain rev1 (never hardcoded apr_req_q1).
    m.host.querySelector<HTMLButtonElement>('[data-af-review-approve-btn]')?.click();
    await nextTick();
    await new Promise(r => setTimeout(r, 0));
    await nextTick();
    expect(seenKeys[0]).toMatch(/_req_q1_rev1_a1$/);

    // Publish rev2 and click re-review; new attemptKey must contain rev2 and be distinct from rev1.
    srv.publishLimit('11000000');
    await ctrl.load();
    await nextTick();
    m.host.querySelector<HTMLButtonElement>('[data-af-review-approve-btn]')?.click();
    await nextTick();
    await new Promise(r => setTimeout(r, 0));
    await nextTick();
    expect(seenKeys[1]).toMatch(/_req_q1_rev2_a2$/);
    expect(seenKeys[1]).not.toBe(seenKeys[0]);
    expect(ctrl.activeItem.value?.state).toBe('RE_REVIEW_APPROVED');

    // UI replacement form triggers Z136 replacement directly from panel.
    srv.addRequest({
      ...ctrl.activeItem.value!,
      requestId: 'req_q_rep_src',
      state: 'SIGNALLED',
      approvalId: 'apr_src_1',
    });
    await ctrl.load();
    ctrl.selectRequest('req_q_rep_src');
    await nextTick();
    const amtInput = m.host.querySelector<HTMLInputElement>('[data-af-review-replace-amount]')!;
    amtInput.value = '2100000';
    amtInput.dispatchEvent(new Event('input'));
    const acctInput = m.host.querySelector<HTMLInputElement>('[data-af-review-replace-account]')!;
    acctInput.value = '40702810999999999999';
    acctInput.dispatchEvent(new Event('input'));
    m.host.querySelector<HTMLButtonElement>('[data-af-review-replace-btn]')?.click();
    await nextTick();
    await new Promise(r => setTimeout(r, 0));
    await nextTick();
    expect(ctrl.activeComparison.value?.newAmount.minor).toBe('2100000');
    expect(ctrl.activeComparison.value?.becHeld).toBe(true);
    expect(m.host.querySelector('[data-af-review-replacement-compare]')).not.toBeNull();
  });

  it('B48B-01 real HTTP transport and AfPersonaShell approvals entry wire real endpoints', async () => {
    const calls: Array<{ path: string; method: string; headers: Record<string, string>; body: string }> = [];
    const http = createBudgetRequestReviewHttpTransport({
      getHumanProofToken: () => 'proof-tok',
      fetchImpl: async (path, init) => {
        const hdrs: Record<string, string> = {};
        new Headers(init?.headers).forEach((v, k) => {
          hdrs[k.toLowerCase()] = v;
        });
        calls.push({ path, method: init?.method ?? 'GET', headers: hdrs, body: String(init?.body ?? '') });
        if (path === '/api/v1/treasury/bdds-limits') {
          return new Response(
            JSON.stringify({
              data: [
                {
                  id: 'lim_http',
                  revisionNo: 2,
                  policy: 'BLOCKING_ESCALATE',
                  limit: { minor: '11000000', currency: 'RUB' },
                  reserved: { minor: '9000000', currency: 'RUB' },
                  consumed: { minor: '0', currency: 'RUB' },
                },
              ],
            }),
            { status: 200, headers: { 'Content-Type': 'application/json' } },
          );
        }
        if (path === '/api/v1/treasury/approval-queue') {
          return new Response(
            JSON.stringify({
              data: {
                orgId: 'org_a',
                policyEpoch: 7,
                activeBudgetRevisionNo: 2,
                requests: [
                  {
                    requestId: 'pay_01J00000000000000000000001',
                    orgId: 'org_a',
                    dayIso: '2026-12-28',
                    limitId: 'lim_http',
                    payeeId: 'pty_01J00000000000000000000001',
                    payeeName: 'Payee Alpha',
                    payeeAccount: '40702810200000000001',
                    payeeVerified: true,
                    amount: { minor: '2000000', currency: 'RUB' },
                    limitAmount: { minor: '10000000', currency: 'RUB' },
                    reservedBefore: { minor: '9000000', currency: 'RUB' },
                    availableBefore: { minor: '1000000', currency: 'RUB' },
                    overrunAmount: { minor: '1000000', currency: 'RUB' },
                    policy: 'BLOCKING_ESCALATE',
                    budgetRevisionNo: 2,
                    requestRevisionNo: 1,
                    state: 'ESCALATED_CFO',
                    initiatorId: 'usr_init_1',
                    nextApproverRole: 'cfo',
                    holdReason: 'BUDGET_LIMIT_EXCEEDED',
                    orderState: 'none',
                    paymentState: 'unconfirmed',
                  },
                  {
                    requestId: 'pay_01J00000000000000000000002',
                    orgId: 'org_a',
                    dayIso: '2026-12-28',
                    limitId: 'lim_http',
                    payeeId: 'pty_01J00000000000000000000002',
                    payeeName: 'Payee Quarantine',
                    payeeAccount: '40702810999999999999',
                    payeeVerified: false,
                    amount: { minor: '2000000', currency: 'RUB' },
                    limitAmount: { minor: '10000000', currency: 'RUB' },
                    reservedBefore: { minor: '9000000', currency: 'RUB' },
                    availableBefore: { minor: '1000000', currency: 'RUB' },
                    overrunAmount: { minor: '1000000', currency: 'RUB' },
                    policy: 'SIGNAL',
                    budgetRevisionNo: 2,
                    requestRevisionNo: 1,
                    state: 'BEC_HOLD',
                    initiatorId: 'usr_init_1',
                    nextApproverRole: '',
                    holdReason: 'BEC_ACCOUNT_QUARANTINED',
                    orderState: 'none',
                    paymentState: 'unconfirmed',
                  },
                ],
                history: [
                  {
                    attemptKey: 'att-reject-esc-1',
                    requestId: 'pay_01J00000000000000000000001',
                    action: 'treasury.payment_request.reject_escalation',
                    outcome: 'REJECTED_WITH_REASON',
                    budgetRevisionNo: 2,
                    policyEpoch: 7,
                    actorRole: 'cfo',
                    overrun: { minor: '1000000', currency: 'RUB' },
                    reservedDelta: { minor: '0', currency: 'RUB' },
                    intentDigest: 'sha256:rej1',
                    orderState: 'none',
                    paymentState: 'unconfirmed',
                    reason: 'over budget limit',
                    linkedNewRequestId: '',
                  },
                ],
              },
            }),
            { status: 200, headers: { 'Content-Type': 'application/json' } },
          );
        }
        if (path.endsWith('/re-review')) {
          return new Response(
            JSON.stringify({
              data: {
                aggregateId: 'pay_01J00000000000000000000001',
                status: 'APPROVED_IN_CALENDAR',
                budgetRevisionNo: 2,
                reservedAfter: { minor: '11000000', currency: 'RUB' },
                order: 'draft',
              },
            }),
            { status: 200, headers: { 'Content-Type': 'application/json' } },
          );
        }
        if (path.startsWith('/api/v1/actions/')) {
          return new Response(
            JSON.stringify({
              data: {
                orgId: 'org_a',
                result: {
                  aggregateId: 'pay_01J00000000000000000000001',
                  status: 'SIGNALLED',
                  warning: 'budget_overrun_signalled',
                },
              },
            }),
            { status: 200, headers: { 'Content-Type': 'application/json' } },
          );
        }
        if (path.endsWith('/reject-escalation')) {
          return new Response(
            JSON.stringify({ data: { aggregateId: 'pay_01J00000000000000000000001', status: 'CANCELLED' } }),
            { status: 200, headers: { 'Content-Type': 'application/json' } },
          );
        }
        if (path.endsWith('/replace')) {
          const payload = JSON.parse(String(init?.body ?? '{}')) as Record<string, unknown>;
          return new Response(
            JSON.stringify({
              data: {
                newRequestId: payload['newRequestId'],
                newState: 'BEC_HOLD',
                releasedAmount: { minor: '2000000', currency: 'RUB' },
                reservedAfter: { minor: '9000000', currency: 'RUB' },
                lineage: { priorApprovalId: 'apr_1' },
              },
            }),
            { status: 200, headers: { 'Content-Type': 'application/json' } },
          );
        }
        return new Response(JSON.stringify({ code: 'not_found' }), {
          status: 404,
          headers: { 'Content-Type': 'application/json' },
        });
      },
    });

    const list = await http.listQueue(CFO_SCOPE_A);
    expect(calls.some(c => c.path === '/api/v1/treasury/approval-queue' && c.method === 'GET')).toBe(true);
    expect(calls.some(c => c.path === '/api/v1/treasury/calendar')).toBe(false);
    expect(list.budget.limitId).toBe('lim_http');
    expect(list.queue).toHaveLength(2);
    expect(list.queue[0]?.state).toBe('ESCALATED_CFO');
    expect(list.queue[0]?.holdReason).toBe('BUDGET_LIMIT_EXCEEDED');
    expect(list.queue[0]?.payeeAccount).toBe('40702810200000000001');
    expect(list.queue[0]?.overrun.minor).toBe('1000000');
    expect(list.queue[0]?.nextApproverRole).toBe('cfo');
    expect(list.queue[0]?.localOrderId).toBeNull();
    expect(list.queue[1]?.state).toBe('BEC_HOLD');
    expect(list.queue[1]?.holdReason).toBe('BEC_ACCOUNT_QUARANTINED');
    expect(list.queue[1]?.payeeVerified).toBe(false);
    expect(list.history).toHaveLength(1);
    expect(list.history[0]?.attemptKey).toBe('att-reject-esc-1');
    expect(list.history[0]?.action).toBe('reject');
    expect(list.history[0]?.reason).toBe('over budget limit');

    // Cross-org approval-queue payload MUST fail closed with 403.
    const crossOrgHttp = createBudgetRequestReviewHttpTransport({
      fetchImpl: async (path) => {
        if (path === '/api/v1/treasury/bdds-limits') {
          return new Response(JSON.stringify({ data: [] }), { status: 200, headers: { 'Content-Type': 'application/json' } });
        }
        return new Response(
          JSON.stringify({ data: { orgId: 'org_b', policyEpoch: 7, requests: [], history: [] } }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      },
    });
    await expect(crossOrgHttp.listQueue(CFO_SCOPE_A)).rejects.toMatchObject({ status: 403 });
    const rev = await http.reReviewRequest!(CFO_SCOPE_A, {
      requestId: 'pay_01J00000000000000000000001',
      attemptKey: 'rev_http_1',
      intentDigest: 'd',
      expectedBudgetRevisionNo: 2,
      amount: rub('2000000'),
      payeeAccount: '40702810200000000001',
    });
    expect(rev.item.state).toBe('RE_REVIEW_APPROVED');
    expect(rev.budget.reserved.minor).toBe('11000000');

    const rec = await http.recoverByAttemptKey(CFO_SCOPE_A, 'rev_http_1');
    expect(rec.item?.state).toBe('SIGNALLED');
    await http.rejectRequest(CFO_SCOPE_A, {
      requestId: 'pay_01J00000000000000000000001',
      attemptKey: 'rej_http_1',
      reason: 'Отказ',
    });
    const rep1 = await http.replaceRequest(CFO_SCOPE_A, {
      sourceRequestId: 'pay_01J00000000000000000000001',
      attemptKey: 'rep_http_1',
      newAmount: rub('2100000'),
      newPayeeId: 'pty_01J00000000000000000000001',
      newPayeeAccount: '40702810999999999999',
      payeeVerified: false,
      reason: 'Смена реквизитов',
    });
    const rep2 = await http.replaceRequest(CFO_SCOPE_A, {
      sourceRequestId: 'pay_01J00000000000000000000001',
      attemptKey: 'rep_http_2',
      newAmount: rub('2100000'),
      newPayeeId: 'pty_01J00000000000000000000001',
      newPayeeAccount: '40702810999999999999',
      payeeVerified: false,
      reason: 'Повторная замена',
    });
    const ulidRe = /^pay_[0-7][0-9A-HJKMNP-TV-Z]{25}$/;
    expect(rep1.replacement.requestId).toMatch(ulidRe);
    expect(rep2.replacement.requestId).toMatch(ulidRe);
    expect(rep2.replacement.requestId).not.toBe(rep1.replacement.requestId);
    expect(calls.every(c => c.headers['x-aifina-org-id'] === 'org_a')).toBe(true);
    expect(calls.every(c => c.headers['x-aifina-client-version'] === '1')).toBe(true);
    expect(calls.some(c => c.path.endsWith('/re-review') && c.headers['x-human-actor-proof'] === 'proof-tok')).toBe(true);
    expect(calls.some(c => c.path.endsWith('/replace') && c.headers['x-human-actor-proof'] === 'proof-tok')).toBe(true);

    // Mount AfPersonaShell as CFO and click 'approvals' ('Согласования') -> renders AfBudgetRequestReviewPanel.
    const srv = makeFakeReviewServer({ policy: 'SIGNAL' });
    const fakeApi: PersonaTransport = {
      async shell() {
        const dest = {
          role: 'cfo',
          title: 'Финансовый директор',
          screenKey: 'cfo_approvals',
          navSections: ['approvals'],
          rowHeightPx: 40,
        };
        return {
          active: dest,
          destinations: [dest],
          orgId: 'org_a',
          period: '2026-12',
          freshness: '2026-12-26T12:00:00Z',
        };
      },
      async activate() {},
      async screen() {
        return {
          orgId: 'org_a',
          period: '2026-12',
          screen: {
            document: {
              schemaJson: {
                schemaVersion: 'aifina.ui/v2',
                schemaId: 'cfo_home',
                revisionId: 'cst_01J9Z8K4M2N6P8Q0R2S4T6V8W0',
                title: 'CFO',
                entityRef: 'treasury.request',
                brandOklch: ['0.62', '0.14', '245'],
                root: { id: 'root', component: 'AfPage', children: [] },
              },
            },
            bindings: {},
          },
          drafts: [],
          freshness: '2026-12-26T12:00:00Z',
        } as unknown as Awaited<ReturnType<PersonaTransport['screen']>>;
      },
      async search() {
        return [];
      },
      async post() {
        throw new Error('unexpected post');
      },
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {
      api: fakeApi,
      orgId: 'org_a',
      budgetReviewTransport: srv.transport,
    });
    app.mount(host);
    cleanup.push(() => {
      app.unmount();
      host.remove();
    });
    await new Promise(r => setTimeout(r, 20));
    await nextTick();
    const btn = host.querySelector<HTMLButtonElement>('[data-af-section="approvals"]');
    btn?.click();
    await new Promise(r => setTimeout(r, 20));
    await nextTick();
    expect(host.querySelector('[data-af-budget-review-panel]')).not.toBeNull();
  });
});
