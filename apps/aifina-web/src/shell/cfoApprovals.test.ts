// @vitest-environment happy-dom
import {createApp, nextTick, type App} from 'vue';
import {afterEach, beforeEach, describe, expect, it} from 'vitest';
import {AfBudgetRequestReviewPanel} from '../bank/AfBudgetRequestReviewPanel';
import {
  createBudgetRequestReviewController,
  type BudgetLineSnapshot,
  type BudgetReviewTransportPort,
  type PaymentRequestReviewItem,
  type ReviewHistoryEntry,
  type ReviewScope,
} from '../bank/budgetRequestReview';

import type {CurrencyCode, MoneyDto} from '../transport/apiClient';

const ORG_A = 'org_01J000000000000000000000A1';
const RUB = 'RUB' as CurrencyCode;
const rub = (minor: string): MoneyDto => ({minor: minor as MoneyDto['minor'], currency: RUB});

function makeBudget(policy: 'BLOCKING_ESCALATE' | 'SIGNAL', reservedMinor: string): BudgetLineSnapshot {
  return {
    limitId: 'lim_dec_2026',
    revisionNo: 1,
    currency: RUB,
    limit: rub('10000000'),
    reserved: rub(reservedMinor),
    consumed: rub('0'),
    policy,
  };
}

function makeRequestQ(policy: 'BLOCKING_ESCALATE' | 'SIGNAL'): PaymentRequestReviewItem {
  return {
    requestId: 'req_Q',
    orgId: ORG_A,
    attemptKey: 'init_q_1',
    intentDigest: 'dig_q_1',
    initiatorId: 'actor_author',
    payeeId: 'pty_vendor',
    payeeName: 'Поставщик Q',
    payeeAccount: '40702810000000000001',
    payeeVerified: true,
    becQuarantineHold: false,
    amount: rub('2000000'),
    limitId: 'lim_dec_2026',
    budgetRevisionNo: 1,
    policy,
    state: policy === 'BLOCKING_ESCALATE' ? 'ESCALATED_CFO' : 'WITHIN_LIMIT',
    holdReason: 'BUDGET_LIMIT_EXCEEDED',
    overrun: rub('1000000'),
    nextApproverRole: 'cfo',
    approverContact: 'Финансовый директор',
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
}

async function flush(ticks = 6): Promise<void> {
  for (let i = 0; i < ticks; i++) {
    await Promise.resolve();
    await nextTick();
  }
}

const mountedApps: Array<{app: App; host: HTMLElement}> = [];

function mountPanel(
  controller: ReturnType<typeof createBudgetRequestReviewController>,
  scope: ReviewScope,
) {
  const host = document.createElement('div');
  document.body.appendChild(host);
  const app = createApp(AfBudgetRequestReviewPanel, {controller, scope});
  app.mount(host);
  const entry = {app, host};
  mountedApps.push(entry);
  return entry;
}

describe('cfo approvals (L28b / Z194)', () => {
  beforeEach(() => {
    window.history.replaceState({}, '', '/?section=approvals');
  });

  afterEach(() => {
    while (mountedApps.length > 0) {
      const entry = mountedApps.pop()!;
      entry.app.unmount();
      entry.host.remove();
    }
    window.history.replaceState({}, '', '/');
  });

  it('exposes aifina.cfo.approvals + review_limit, blocks self-approval, and preserves reserved on reject', async () => {
    let budget = makeBudget('BLOCKING_ESCALATE', '9000000');
    let item = makeRequestQ('BLOCKING_ESCALATE');
    const history: ReviewHistoryEntry[] = [];
    let rejectCalls = 0;

    const transport: BudgetReviewTransportPort = {
      listQueue: async () => ({queue: [item], history, budget, replacements: []}),
      approveRequest: async scope => {
        if (scope.actorId === item.initiatorId) {
          throw {
            status: 403,
            code: 'aifina.authz.sod_self_approval_denied',
            message: 'Автор не может одобрить свою заявку даже под второй ролью',
            retryable: false,
            supportRef: 'req-sod-1',
          };
        }
        budget = makeBudget('BLOCKING_ESCALATE', '11000000');
        item = {...item, state: 'RE_REVIEW_APPROVED', localOrderId: 'po_local_1'};
        const entry: ReviewHistoryEntry = {
          attemptKey: 'apr_1',
          requestId: item.requestId,
          action: 'approve',
          state: item.state,
          holdReason: 'NONE',
          actorId: scope.actorId,
          actorRole: 'cfo',
          budgetRevisionNo: 1,
          reason: null,
          policyEpoch: 7,
        };
        history.push(entry);
        return {budget, item, historyEntry: entry};
      },
      rejectRequest: async (scope, input) => {
        rejectCalls++;
        item = {...item, state: 'REJECTED_WITH_REASON', decisionReason: input.reason};
        const entry: ReviewHistoryEntry = {
          attemptKey: input.attemptKey,
          requestId: item.requestId,
          action: 'reject',
          state: item.state,
          holdReason: 'BUDGET_LIMIT_EXCEEDED',
          actorId: scope.actorId,
          actorRole: 'cfo',
          budgetRevisionNo: 1,
          reason: input.reason,
          policyEpoch: 7,
        };
        history.push(entry);
        return {budget, item, historyEntry: entry};
      },
      recoverByAttemptKey: async () => ({item, budget, history}),
      replaceRequest: async () => {
        throw new Error('unused');
      },
    };

    const authorScope: ReviewScope = {
      orgId: ORG_A,
      actorId: 'actor_author',
      roleId: 'cfo',
      canRead: true,
      canApprove: true,
      policyEpoch: 7,
    };
    const ctrl = createBudgetRequestReviewController(transport, authorScope);
    await ctrl.load();
    const {host} = mountPanel(ctrl, authorScope);
    await flush();

    expect(host.querySelector('[data-af-screen-id="aifina.cfo.approvals"]')).not.toBeNull();
    expect(host.querySelector('[data-af-action-id="review_limit"]')).not.toBeNull();
    // Overrun = 2000000 - (10000000 - 9000000) = 1000000 kop (10 000 ₽).
    expect(host.querySelector('[data-af-review-overrun]')?.textContent).toContain('10');

    // Self-approval under author's second role (cfo) MUST fail.
    host.querySelector<HTMLButtonElement>('[data-af-review-approve-btn]')!.click();
    await flush();
    expect(host.querySelector('[data-af-review-error]')?.textContent).toContain('Самоодобрение автором');
    expect(budget.reserved.minor).toBe('9000000');

    // Independent CFO rejects with reason -> reserved stays 9000000, zero bank debit.
    const otherScope: ReviewScope = {
      orgId: ORG_A,
      actorId: 'actor_cfo_2',
      roleId: 'cfo',
      canRead: true,
      canApprove: true,
      policyEpoch: 7,
    };
    ctrl.setScope(otherScope);
    const reasonInput = host.querySelector<HTMLInputElement>('[data-af-review-reject-reason]')!;
    reasonInput.value = 'Превышение лимита';
    reasonInput.dispatchEvent(new Event('input'));
    host.querySelector<HTMLButtonElement>('[data-af-review-reject-btn]')!.click();
    await flush();
    expect(rejectCalls).toBe(1);
    expect(budget.reserved.minor).toBe('9000000');
    expect(host.querySelector('[data-af-review-settlement]')?.textContent).toContain('Нет передачи в банк');
    expect(host.querySelector('[data-af-review-decision-reason]')?.textContent).toContain('Превышение лимита');
  });

  it('approves Signal request independently with reserved 11000000, one local order, and zero bank transfer', async () => {
    let budget = makeBudget('SIGNAL', '9000000');
    let item = makeRequestQ('SIGNAL');
    const history: ReviewHistoryEntry[] = [];

    const transport: BudgetReviewTransportPort = {
      listQueue: async () => ({queue: [item], history, budget, replacements: []}),
      approveRequest: async scope => {
        budget = makeBudget('SIGNAL', '11000000');
        item = {...item, state: 'RE_REVIEW_APPROVED', localOrderId: 'po_sig_1', transmittedToBank: false, debitedMinor: '0'};
        const entry: ReviewHistoryEntry = {
          attemptKey: 'apr_sig_1',
          requestId: item.requestId,
          action: 'approve',
          state: item.state,
          holdReason: 'NONE',
          actorId: scope.actorId,
          actorRole: 'cfo',
          budgetRevisionNo: 1,
          reason: null,
          policyEpoch: 7,
        };
        history.push(entry);
        return {budget, item, historyEntry: entry};
      },
      rejectRequest: async () => {
        throw new Error('unused');
      },
      recoverByAttemptKey: async () => ({item, budget, history}),
      replaceRequest: async () => {
        throw new Error('unused');
      },
    };

    const scope: ReviewScope = {
      orgId: ORG_A,
      actorId: 'actor_cfo_2',
      roleId: 'cfo',
      canRead: true,
      canApprove: true,
      policyEpoch: 7,
    };
    const ctrl = createBudgetRequestReviewController(transport, scope);
    await ctrl.load();
    const {host} = mountPanel(ctrl, scope);
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-review-approve-btn]')!.click();
    await flush();
    expect(budget.reserved.minor).toBe('11000000');
    expect(host.querySelector('[data-af-review-local-order]')?.textContent).toContain('po_sig_1');
    expect(host.querySelector('[data-af-review-settlement]')?.textContent).toContain('Нет передачи в банк');
  });

  it('shows empty-queue history action when queue is empty', async () => {
    const scope: ReviewScope = {
      orgId: ORG_A,
      actorId: 'actor_cfo_2',
      roleId: 'cfo',
      canRead: true,
      canApprove: true,
      policyEpoch: 7,
    };
    const transport: BudgetReviewTransportPort = {
      listQueue: async () => ({
        queue: [],
        history: [{
          attemptKey: 'hist_1',
          requestId: 'req_Q',
          action: 'reject',
          state: 'REJECTED_WITH_REASON',
          holdReason: 'BUDGET_LIMIT_EXCEEDED',
          actorId: 'actor_cfo_2',
          actorRole: 'cfo',
          budgetRevisionNo: 1,
          reason: 'Лимит',
          policyEpoch: 7,
        }],
        budget: makeBudget('SIGNAL', '9000000'),
        replacements: [],
      }),
      approveRequest: async () => {
        throw new Error('unused');
      },
      rejectRequest: async () => {
        throw new Error('unused');
      },
      recoverByAttemptKey: async () => ({item: null, budget: makeBudget('SIGNAL', '9000000'), history: []}),
      replaceRequest: async () => {
        throw new Error('unused');
      },
    };
    const ctrl = createBudgetRequestReviewController(transport, scope);
    await ctrl.load();
    const {host} = mountPanel(ctrl, scope);
    await flush();
    expect(host.querySelector('[data-af-review-open-history]')?.textContent).toBe('Открыть историю');
    expect(host.querySelector('[data-af-review-open-history]')?.getAttribute('data-af-action-id')).toBe('review_limit');
  });
});
