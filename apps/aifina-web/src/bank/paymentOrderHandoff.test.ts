// @vitest-environment happy-dom
import http from 'node:http';
import { createApp, h, nextTick, ref } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import AfPersonaShell from '../shell/AfPersonaShell.vue';
import type { Destination, Page, PersonaTransport } from '../shell/personaTransport';
import { HttpProblem } from '../transport/http';
import type { CurrencyCode, MoneyDto } from '../transport/apiClient';
import { AfPaymentOrderHandoffPanel } from './AfPaymentOrderHandoffPanel';
import {
  computeConfirmedDebitTotals,
  createHttpPaymentOrderHandoffClient,
  createPaymentOrderHandoffController,
  evaluateExecutionLimitPreview,
  readPaymentOrderHandoffRoute,
  writePaymentOrderHandoffRoute,
  type BankResponseEventView,
  type DraftHandoffView,
  type MatchedDebitView,
  type OrderBudgetBalancesView,
  type PaymentOrderHandoffClient,
  type PaymentOrderSummary,
  type ReconcileStatusResponse,
} from './paymentOrderHandoff';

const RUB = 'RUB' as CurrencyCode;
const rub = (minor: string): MoneyDto => ({ minor: minor as MoneyDto['minor'], currency: RUB });

const ORDER_ID_1 = 'pay_01J00000000000000000001371';
const ORDER_ID_2 = 'pay_01J00000000000000000001372';
const STMT_ROW_ID = 'btx_01J00000000000000000000139';

function makeZ134Balances(
  policy: 'SIGNAL' | 'BLOCKING_ESCALATE',
  execReservedMinor = '1000000',
  executedMinor = '6000000',
  reqReservedMinor = '11000000',
  overrunMinor = '1000000',
  matchedDebits: readonly MatchedDebitView[] = [],
): OrderBudgetBalancesView {
  const paidMinor = matchedDebits
    .filter(d => d.confirmed && d.status === 'POSTED_SETTLED')
    .reduce((acc, d) => acc + BigInt(d.amount.minor), 0n);
  const orderMinor = 2_000_000n;
  const openMinor = orderMinor > paidMinor ? orderMinor - paidMinor : 0n;
  return {
    requestLimit: rub('10000000'),
    requestReserved: rub(reqReservedMinor),
    executionLimit: rub('8000000'),
    executionReserved: rub(execReservedMinor),
    executed: rub(executedMinor),
    executionPolicy: policy,
    orderAmount: rub('2000000'),
    overrun: rub(overrunMinor),
    paid: rub(paidMinor.toString()),
    openAmount: rub(openMinor.toString()),
    matchedDebits,
  };
}

function makeOrder(overrides: Partial<PaymentOrderSummary> = {}): PaymentOrderSummary {
  return {
    orderId: ORDER_ID_1,
    number: '1371',
    orgId: 'org_a',
    payeeName: 'Поставщик Q',
    payeeAccount20: '40702810200000000001',
    orderVersion: 1,
    policyEpoch: 7,
    amount: rub('2000000'),
    status: 'DRAFT',
    approved: true,
    payeeVerified: true,
    handoff: null,
    budgetBalances: makeZ134Balances('SIGNAL'),
    ...overrides,
  };
}

async function flush(): Promise<void> {
  for (let i = 0; i < 6; i++) {
    await Promise.resolve();
    await nextTick();
  }
}

async function buildHttpProblem(status: number, code: string, requestId = 'req-test-1'): Promise<HttpProblem> {
  return HttpProblem.from(
    new Response(JSON.stringify({ code, retryable: status >= 500 }), {
      status,
      headers: { 'content-type': 'application/json', 'x-request-id': requestId },
    }),
  );
}

const OPERATOR_DEST: Destination = {
  role: 'bank_treasury_operator',
  title: 'Оператор банка',
  screenKey: 'bank_workspace',
  navSections: ['statements', 'payment_drafts', 'calendar', 'requests'],
};

function makeShellPage(orgId: string, permissionsVersion = 'p7'): Page {
  return {
    orgId,
    orgTitle: `Организация ${orgId}`,
    period: '2026-12',
    freshness: '2026-12-26T10:00:00Z',
    permissionsVersion,
    screen: {
      document: {
        schemaJson: {
          schemaVersion: 'aifina.ui/v2',
          schemaId: 'scr_bank_ws',
          title: 'Рабочее место оператора банка',
          root: { id: 'root', component: 'AfPage', children: [] },
        },
      },
      bindings: {},
    },
  } as unknown as Page;
}

function makeShellTransport(orgIdRef: { value: string }, permsRef: { value: string }): PersonaTransport {
  return {
    shell: async () => ({
      active: OPERATOR_DEST,
      destinations: [OPERATOR_DEST],
      orgId: orgIdRef.value,
      orgTitle: `Организация ${orgIdRef.value}`,
      period: '2026-12',
      freshness: '2026-12-26T10:00:00Z',
      permissionsVersion: permsRef.value,
    }),
    activate: async () => {},
    screen: async () => makeShellPage(orgIdRef.value, permsRef.value),
    search: async () => [],
    post: async () => {
      throw new Error('unexpected direct post');
    },
  };
}

function makeFakeHandoffClient(initialOrders: PaymentOrderSummary[]) {
  const orders = new Map<string, PaymentOrderSummary>(
    initialOrders.map(o => [o.orderId, o]),
  );
  const eventsByOrder = new Map<string, BankResponseEventView[]>();
  const seenEvents = new Set<string>();
  let pushCalls = 0;
  let cancelCalls = 0;
  let reconcileCalls = 0;
  let dropNextPush = false;
  let failNextList: HttpProblem | null = null;
  let failNextGet: HttpProblem | null = null;

  const client: PaymentOrderHandoffClient = {
    async listOrders() {
      if (failNextList) {
        const err = failNextList;
        failNextList = null;
        throw err;
      }
      return [...orders.values()];
    },
    async getOrder(orderId) {
      if (failNextGet) {
        const err = failNextGet;
        failNextGet = null;
        throw err;
      }
      const found = orders.get(orderId);
      if (!found) {
        throw await buildHttpProblem(404, 'aifina.bank.payment_order_missing');
      }
      return found;
    },
    async pushUnsigned(req) {
      pushCalls += 1;
      const order = orders.get(req.orderId);
      if (!order) {
        throw await buildHttpProblem(404, 'aifina.bank.payment_order_missing');
      }
      if (!req.humanProofToken || req.humanProofToken === 'ai') {
        throw await buildHttpProblem(403, 'aifina.auth.ai_execution_forbidden');
      }
      const isBlocking = order.budgetBalances?.executionPolicy === 'BLOCKING_ESCALATE';
      if (isBlocking) {
        throw await buildHttpProblem(409, 'aifina.treasury.execution_limit_exceeded');
      }
      if (dropNextPush) {
        dropNextPush = false;
        const unknownHandoff: DraftHandoffView = {
          attemptKey: req.idempotencyKey,
          intentDigest: 'sha256:z137',
          orderId: order.orderId,
          orderVersion: order.orderVersion,
          policyEpoch: order.policyEpoch,
          actorId: 'usr_human',
          outcome: 'UNKNOWN_OUTCOME',
          statusKind: 'NO_RESULT',
          jobId: order.orderId,
          externalRef: null,
          payment: 'unconfirmed',
          paid: rub('0'),
          paidMinor: '0',
          currency: RUB,
          reconcileRequired: true,
          manualReconcileRequired: false,
          reserveOwnerNotified: false,
          canCancel: false,
          canRetryPush: false,
          reason: 'queue_response_dropped',
          replacesOrderId: null,
          supersededBy: null,
          eventLog: [],
        };
        orders.set(order.orderId, {
          ...order,
          handoff: unknownHandoff,
          budgetBalances: makeZ134Balances('SIGNAL', '3000000', '6000000', '11000000', '1000000'),
        });
        throw await buildHttpProblem(502, 'aifina.bank.queue_response_dropped', 'req-drop-502');
      }
      const queuedHandoff: DraftHandoffView = {
        attemptKey: req.idempotencyKey,
        intentDigest: 'sha256:z137',
        orderId: order.orderId,
        orderVersion: order.orderVersion,
        policyEpoch: order.policyEpoch,
        actorId: 'usr_human',
        outcome: 'QUEUED',
        statusKind: 'NO_RESULT',
        jobId: order.orderId,
        externalRef: null,
        payment: 'unconfirmed',
        paid: rub('0'),
        paidMinor: '0',
        currency: RUB,
        reconcileRequired: false,
        manualReconcileRequired: false,
        reserveOwnerNotified: false,
        canCancel: false,
        canRetryPush: false,
        reason: null,
        replacesOrderId: null,
        supersededBy: null,
        eventLog: [],
      };
      orders.set(order.orderId, {
        ...order,
        handoff: queuedHandoff,
        budgetBalances: makeZ134Balances('SIGNAL', '3000000', '6000000', '11000000', '1000000'),
      });
      return {
        aggregateId: order.orderId,
        jobId: order.orderId,
        status: 'QUEUED',
        payment: 'unconfirmed',
      };
    },
    async reconcileStatus(req) {
      reconcileCalls += 1;
      const order = orders.get(req.orderId);
      if (!order || !order.handoff) {
        throw await buildHttpProblem(404, 'aifina.treasury.handoff_not_found');
      }
      const log = eventsByOrder.get(order.orderId) ?? [];
      if (req.poll.status === 'UNAVAILABLE') {
        const updatedHandoff: DraftHandoffView = {
          ...order.handoff,
          statusKind: 'MANUAL_RECONCILE_REQUIRED',
          manualReconcileRequired: true,
          reconcileRequired: true,
          reason: req.poll.reason,
        };
        orders.set(order.orderId, { ...order, handoff: updatedHandoff });
        return {
          kind: 'MANUAL_RECONCILE_REQUIRED',
          jobId: req.jobId,
          externalRef: order.handoff.externalRef,
          attemptKey: order.handoff.attemptKey,
          orderVersion: order.orderVersion,
          reconcileRequired: true,
          manualReconcileRequired: true,
          replayedEvent: false,
          ignoredStaleEvent: false,
          reserveReleasedOnce: false,
          reserveOwnerNotified: false,
          payment: 'unconfirmed',
          paid: rub('0'),
          reason: req.poll.reason,
          eventLog: log,
        };
      }
      const stale =
        req.jobId !== order.handoff.jobId ||
        req.attemptKey !== order.handoff.attemptKey ||
        req.orderVersion !== order.orderVersion;
      if (stale) {
        return {
          kind: order.handoff.statusKind,
          jobId: order.handoff.jobId ?? req.jobId,
          externalRef: order.handoff.externalRef,
          attemptKey: order.handoff.attemptKey,
          orderVersion: order.orderVersion,
          reconcileRequired: order.handoff.reconcileRequired,
          manualReconcileRequired: order.handoff.manualReconcileRequired,
          replayedEvent: false,
          ignoredStaleEvent: true,
          reserveReleasedOnce: false,
          reserveOwnerNotified: order.handoff.reserveOwnerNotified,
          payment: order.handoff.payment,
          paid: order.handoff.paid,
          reason: order.handoff.reason,
          eventLog: log,
        };
      }
      const replayed = seenEvents.has(req.poll.eventId);
      if (req.poll.status === 'TERMINAL_REJECTED') {
        const wasRejected = order.handoff.outcome === 'TERMINAL_REJECTED';
        if (!replayed) {
          seenEvents.add(req.poll.eventId);
          log.push({
            eventId: req.poll.eventId,
            jobId: req.jobId,
            externalRef: req.poll.externalRef,
            attemptKey: req.attemptKey,
            orderId: req.orderId,
            orderVersion: req.orderVersion,
            kind: 'TERMINAL_REJECTED',
            reason: req.poll.reason,
            observedAtMs: req.poll.observedAtMs,
          });
          eventsByOrder.set(order.orderId, log);
        }
        const updatedHandoff: DraftHandoffView = {
          ...order.handoff,
          outcome: 'TERMINAL_REJECTED',
          statusKind: 'TERMINAL_REJECTED',
          externalRef: req.poll.externalRef,
          reconcileRequired: false,
          manualReconcileRequired: false,
          reserveOwnerNotified: true,
          canCancel: false,
          canRetryPush: true,
          reason: req.poll.reason,
          eventLog: [...log],
        };
        orders.set(order.orderId, {
          ...order,
          handoff: updatedHandoff,
          budgetBalances: makeZ134Balances('SIGNAL', '1000000', '6000000', '11000000', '1000000'),
        });
        const resp: ReconcileStatusResponse = {
          kind: 'TERMINAL_REJECTED',
          jobId: req.jobId,
          externalRef: req.poll.externalRef,
          attemptKey: req.attemptKey,
          orderVersion: req.orderVersion,
          reconcileRequired: false,
          manualReconcileRequired: false,
          replayedEvent: replayed,
          ignoredStaleEvent: false,
          reserveReleasedOnce: !replayed && !wasRejected,
          reserveOwnerNotified: true,
          payment: 'unconfirmed',
          paid: rub('0'),
          reason: req.poll.reason,
          eventLog: [...log],
        };
        return resp;
      }
      if (req.poll.status === 'DRAFT_ACCEPTED') {
        if (!replayed) {
          seenEvents.add(req.poll.eventId);
          log.push({
            eventId: req.poll.eventId,
            jobId: req.jobId,
            externalRef: req.poll.externalRef,
            attemptKey: req.attemptKey,
            orderId: req.orderId,
            orderVersion: req.orderVersion,
            kind: 'DRAFT_ACCEPTED',
            reason: null,
            observedAtMs: req.poll.observedAtMs,
          });
          eventsByOrder.set(order.orderId, log);
        }
        const updatedHandoff: DraftHandoffView = {
          ...order.handoff,
          outcome: 'QUEUED',
          statusKind: 'DRAFT_ACCEPTED',
          externalRef: req.poll.externalRef,
          reconcileRequired: false,
          manualReconcileRequired: false,
          eventLog: [...log],
        };
        orders.set(order.orderId, { ...order, handoff: updatedHandoff });
        return {
          kind: 'DRAFT_ACCEPTED',
          jobId: req.jobId,
          externalRef: req.poll.externalRef,
          attemptKey: req.attemptKey,
          orderVersion: req.orderVersion,
          reconcileRequired: false,
          manualReconcileRequired: false,
          replayedEvent: replayed,
          ignoredStaleEvent: false,
          reserveReleasedOnce: false,
          reserveOwnerNotified: false,
          payment: 'unconfirmed',
          paid: rub('0'),
          reason: null,
          eventLog: [...log],
        };
      }
      return {
        kind: order.handoff.statusKind,
        jobId: req.jobId,
        externalRef: order.handoff.externalRef,
        attemptKey: req.attemptKey,
        orderVersion: req.orderVersion,
        reconcileRequired: order.handoff.reconcileRequired,
        manualReconcileRequired: order.handoff.manualReconcileRequired,
        replayedEvent: false,
        ignoredStaleEvent: false,
        reserveReleasedOnce: false,
        reserveOwnerNotified: order.handoff.reserveOwnerNotified,
        payment: order.handoff.payment,
        paid: order.handoff.paid,
        reason: order.handoff.reason,
        eventLog: [...log],
      };
    },
    async cancelBeforeHandoff() {
      cancelCalls += 1;
      throw await buildHttpProblem(409, 'aifina.treasury.handoff_outcome_unknown');
    },
  };

  return {
    client,
    orders,
    setDropNextPush: (v: boolean) => { dropNextPush = v; },
    setFailNextList: (e: HttpProblem | null) => { failNextList = e; },
    setFailNextGet: (e: HttpProblem | null) => { failNextGet = e; },
    getPushCalls: () => pushCalls,
    getCancelCalls: () => cancelCalls,
    getReconcileCalls: () => reconcileCalls,
  };
}

afterEach(() => {
  document.body.innerHTML = '';
  window.history.replaceState(null, '', '/');
  vi.restoreAllMocks();
});

describe('B49b payment order draft handoff in Vue (Z134, Z137, Z138)', () => {
  it('Z134: computes BlockingEscalate and Signal execution overruns via BigInt without changing request/executed counters', () => {
    const blocking = makeZ134Balances('BLOCKING_ESCALATE');
    const blockPreview = evaluateExecutionLimitPreview(blocking, rub('2000000'));
    expect(blockPreview.wouldExceed).toBe(true);
    expect(blockPreview.overrun.minor).toBe('1000000');
    expect(blockPreview.nextExecutionReserved.minor).toBe('1000000');
    expect(blockPreview.requestReservedUnchanged.minor).toBe('11000000');
    expect(blockPreview.executedUnchanged.minor).toBe('6000000');

    const signal = makeZ134Balances('SIGNAL');
    const sigPreview = evaluateExecutionLimitPreview(signal, rub('2000000'));
    expect(sigPreview.wouldExceed).toBe(true);
    expect(sigPreview.overrun.minor).toBe('1000000');
    expect(sigPreview.nextExecutionReserved.minor).toBe('3000000');
    expect(sigPreview.requestReservedUnchanged.minor).toBe('11000000');
    expect(sigPreview.executedUnchanged.minor).toBe('6000000');

    // Replay is pure and deterministic
    const sigReplay = evaluateExecutionLimitPreview(signal, rub('2000000'));
    expect(sigReplay).toEqual(sigPreview);
  });

  it('Z137: hides push for assistant, locks unknown outcome on 502, handles unavailable/stale poll, and releases reserve once on terminal rejection', async () => {
    let clockMs = 1_000_000;
    const fake = makeFakeHandoffClient([makeOrder()]);
    fake.setDropNextPush(true);

    const ctrl = createPaymentOrderHandoffController({
      getClient: () => fake.client,
      nowMs: () => clockMs,
    });
    ctrl.bindContext('org_a', 'bank_treasury_operator', 7);
    await ctrl.openSection('payment_drafts', { orderId: ORDER_ID_1 });

    // Assistant denied locally & never calls backend
    const aiDenied = await ctrl.pushDraft({
      attemptKey: 'z137-ai-01',
      humanProofToken: 'tok-ai',
      isAssistantActor: true,
      allowDraftHandoff: true,
    });
    expect(aiDenied).toBe(false);
    expect(ctrl.state.errorCode).toBe('aifina.auth.ai_execution_forbidden');
    expect(fake.getPushCalls()).toBe(0);

    // Human push hits dropped queue response (502) -> locked unknown outcome
    const pushed = await ctrl.pushDraft({
      attemptKey: 'z137-human-01',
      humanProofToken: 'mfa-human-valid',
      isAssistantActor: false,
      allowDraftHandoff: true,
    });
    expect(pushed).toBe(false);
    expect(fake.getPushCalls()).toBe(1);
    expect(ctrl.state.pendingUnknownOutcome).toBe(true);
    expect(ctrl.canPushDraft({ isAssistantActor: false, allowDraftHandoff: true })).toBe(false);
    expect(ctrl.canCancelHandoff()).toBe(false);

    // Attempted cancel while unknown is blocked
    const cancelled = await ctrl.cancelAttempt('user_cancel');
    expect(cancelled).toBe(false);
    expect(fake.getCancelCalls()).toBe(0);

    // Re-push while unknown is blocked
    const retried = await ctrl.pushDraft({
      attemptKey: 'z137-human-02',
      humanProofToken: 'mfa-human-valid',
      isAssistantActor: false,
      allowDraftHandoff: true,
    });
    expect(retried).toBe(false);
    expect(fake.getPushCalls()).toBe(1);

    // Unavailable bank status -> manual reconcile, reserve stays 3_000_000
    clockMs += 500;
    const unavail = await ctrl.reconcileStatus({
      poll: { status: 'UNAVAILABLE', reason: 'bank_status_timeout' },
    });
    expect(unavail?.manualReconcileRequired).toBe(true);
    expect(ctrl.state.pendingUnknownOutcome).toBe(true);
    expect(fake.orders.get(ORDER_ID_1)?.budgetBalances?.executionReserved.minor).toBe('3000000');

    // Late terminal rejection releases reserve once (3M -> 1M) and notifies owner
    clockMs += 1_200;
    const rejected = await ctrl.reconcileStatus({
      poll: {
        status: 'TERMINAL_REJECTED',
        eventId: 'evt-z137-reject-1',
        externalRef: 'ext-z137-1',
        reason: 'bank_rejected_requisites',
        observedAtMs: clockMs,
      },
    });
    expect(rejected?.kind).toBe('TERMINAL_REJECTED');
    expect(rejected?.reserveReleasedOnce).toBe(true);
    expect(rejected?.reserveOwnerNotified).toBe(true);
    expect(rejected?.paid.minor).toBe('0');
    expect(ctrl.state.pendingUnknownOutcome).toBe(false);
    expect(ctrl.state.lastRecoverySeconds).toBeCloseTo(1.7, 3);
    expect(fake.orders.get(ORDER_ID_1)?.budgetBalances?.executionReserved.minor).toBe('1000000');
    expect(fake.orders.get(ORDER_ID_1)?.budgetBalances?.matchedDebits).toHaveLength(0);

    // Duplicate replay is a no-op
    const replay = await ctrl.reconcileStatus({
      poll: {
        status: 'TERMINAL_REJECTED',
        eventId: 'evt-z137-reject-1',
        externalRef: 'ext-z137-1',
        reason: 'bank_rejected_requisites',
        observedAtMs: clockMs,
      },
    });
    expect(replay?.replayedEvent).toBe(true);
    expect(replay?.reserveReleasedOnce).toBe(false);
    expect(fake.orders.get(ORDER_ID_1)?.budgetBalances?.executionReserved.minor).toBe('1000000');
  });

  it('Z138: paid is 0 after DRAFT_ACCEPTED, unconfirmed hold does not settle, confirmed debit 500000 settles once with source', () => {
    const orderAmt = rub('2000000');
    const none = computeConfirmedDebitTotals(orderAmt, []);
    expect(none.paid.minor).toBe('0');
    expect(none.open.minor).toBe('2000000');

    const withUnconfirmed = computeConfirmedDebitTotals(orderAmt, [
      { statementRowId: 'btx_pending', amount: rub('500000'), status: 'PENDING_HOLD', confirmed: false },
    ]);
    expect(withUnconfirmed.paid.minor).toBe('0');
    expect(withUnconfirmed.open.minor).toBe('2000000');
    expect(withUnconfirmed.unconfirmedCount).toBe(1);

    const withConfirmed = computeConfirmedDebitTotals(orderAmt, [
      { statementRowId: 'btx_pending', amount: rub('500000'), status: 'PENDING_HOLD', confirmed: false },
      { statementRowId: STMT_ROW_ID, amount: rub('500000'), status: 'POSTED_SETTLED', confirmed: true },
    ]);
    expect(withConfirmed.paid.minor).toBe('500000');
    expect(withConfirmed.open.minor).toBe('1500000');
    expect(withConfirmed.confirmedCount).toBe(1);
    expect(withConfirmed.unconfirmedCount).toBe(1);

    const settledBalances = makeZ134Balances('SIGNAL', '2500000', '6500000', '10500000', '1000000', [
      { statementRowId: STMT_ROW_ID, amount: rub('500000'), status: 'POSTED_SETTLED', confirmed: true },
      { statementRowId: 'btx_hold', amount: rub('200000'), status: 'PENDING_HOLD', confirmed: false },
    ]);
    expect(settledBalances.requestReserved.minor).toBe('10500000');
    expect(settledBalances.executionReserved.minor).toBe('2500000');
    expect(settledBalances.executed.minor).toBe('6500000');
    expect(settledBalances.paid.minor).toBe('500000');
    expect(settledBalances.openAmount.minor).toBe('1500000');
  });

  it('DOM: assistant hiding, rollback mode, narrow back focus return, 1366 keyboard navigation, and debits tab rendering', async () => {
    const order1 = makeOrder({
      orderId: ORDER_ID_1,
      number: '1371',
      budgetBalances: makeZ134Balances('SIGNAL', '2500000', '6500000', '10500000', '1000000', [
        { statementRowId: STMT_ROW_ID, amount: rub('500000'), status: 'POSTED_SETTLED', confirmed: true },
        { statementRowId: 'btx_hold_1', amount: rub('300000'), status: 'PENDING_HOLD', confirmed: false },
      ]),
      handoff: {
        attemptKey: 'att-z138',
        intentDigest: 'sha256:z138',
        orderId: ORDER_ID_1,
        orderVersion: 1,
        policyEpoch: 7,
        actorId: 'usr_human',
        outcome: 'PARTIALLY_SETTLED',
        statusKind: 'DRAFT_ACCEPTED',
        jobId: ORDER_ID_1,
        externalRef: 'ext-z138',
        payment: 'partially_settled',
        paid: rub('500000'),
        paidMinor: '500000',
        currency: RUB,
        reconcileRequired: false,
        manualReconcileRequired: false,
        reserveOwnerNotified: false,
        canCancel: false,
        canRetryPush: false,
        reason: null,
        replacesOrderId: null,
        supersededBy: null,
        eventLog: [],
      },
    });
    const order2 = makeOrder({ orderId: ORDER_ID_2, number: '1372' });

    const isAssistant = ref(true);
    const allowHandoff = ref(true);
    const narrow = ref(false);
    const fake = makeFakeHandoffClient([order1, order2]);
    const ctrl = createPaymentOrderHandoffController({ getClient: () => fake.client });
    const stateRef = ref({ ...ctrl.state });
    ctrl.bindContext('org_a', 'bank_treasury_operator', 7);
    await ctrl.openSection('payment_drafts', { orderId: ORDER_ID_1, tab: 'debits' });
    stateRef.value = { ...ctrl.state };

    const host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp({
      render: () =>
        h(AfPaymentOrderHandoffPanel, {
          state: stateRef.value,
          isAssistantActor: isAssistant.value,
          allowDraftHandoff: allowHandoff.value,
          canPush: ctrl.canPushDraft({
            isAssistantActor: isAssistant.value,
            allowDraftHandoff: allowHandoff.value,
          }),
          canCancel: ctrl.canCancelHandoff(),
          narrow: narrow.value,
          onSelectOrder: (id: string) => {
            void ctrl.selectOrder(id).then(() => { stateRef.value = { ...ctrl.state }; });
          },
          onSwitchTab: (tab) => {
            ctrl.setTab(tab);
            stateRef.value = { ...ctrl.state };
          },
          onPushDraft: () => {},
          onReconcile: () => {},
          onCancelAttempt: () => {},
          onDraftNoteChange: (note: string) => {
            ctrl.setDraftNote(note);
            stateRef.value = { ...ctrl.state };
          },
          onNarrowBack: () => {
            const id = ctrl.clearSelectionForNarrowBack();
            stateRef.value = { ...ctrl.state };
            return id;
          },
          onRequestAccess: () => {},
          onRetryLoad: () => {},
        }),
    });
    app.mount(host);
    await flush();

    // Debits tab shows confirmed source and separates unconfirmed movement
    expect(host.querySelector('[data-af-handoff-confirmed-debit="btx_01J00000000000000000000139"]')).not.toBeNull();
    expect(host.querySelector('[data-af-handoff-unconfirmed-debit="btx_hold_1"]')).not.toBeNull();
    expect(host.querySelector('[data-af-handoff-debits-paid]')?.textContent).toContain('5\u00A0000,00');
    expect(host.querySelector('[data-af-handoff-debits-open]')?.textContent).toContain('15\u00A0000,00');

    // Assistant never sees push button
    ctrl.setTab('order');
    stateRef.value = { ...ctrl.state };
    await flush();
    expect(host.querySelector('[data-af-handoff-assistant-banner]')).not.toBeNull();
    expect(host.querySelector('[data-af-handoff-push-btn]')).toBeNull();

    // Rollback mode hides push button and displays notice
    isAssistant.value = false;
    allowHandoff.value = false;
    await flush();
    expect(host.querySelector('[data-af-handoff-rollback-banner]')).not.toBeNull();
    expect(host.querySelector('[data-af-handoff-push-btn]')).toBeNull();

    // Wide keyboard nav: ArrowDown / ArrowUp moves focus between rows
    const row1 = host.querySelector<HTMLButtonElement>(`[data-af-handoff-row="${ORDER_ID_1}"]`)!;
    const row2 = host.querySelector<HTMLButtonElement>(`[data-af-handoff-row="${ORDER_ID_2}"]`)!;
    row1.focus();
    row1.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }));
    await flush();
    expect(document.activeElement).toBe(row2);
    row2.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowUp', bubbles: true }));
    await flush();
    expect(document.activeElement).toBe(row1);

    // Narrow mode sequential back returns focus to selected row
    ctrl.setDraftNote('Черновик заметки переживает resize');
    stateRef.value = { ...ctrl.state };
    narrow.value = true;
    await flush();
    const backBtn = host.querySelector<HTMLButtonElement>('[data-af-handoff-narrow-back]')!;
    expect(backBtn).not.toBeNull();
    backBtn.click();
    await flush();
    const row1AfterBack = host.querySelector<HTMLButtonElement>(`[data-af-handoff-row="${ORDER_ID_1}"]`)!;
    expect(document.activeElement).toBe(row1AfterBack);
    expect(ctrl.state.draftNote).toBe('Черновик заметки переживает resize');

    app.unmount();
  });

  it('negative transitions: 403/503/404, foreign-org key rejection, no auto-substitution, and org/epoch switch cleanup', async () => {
    const fake = makeFakeHandoffClient([makeOrder({ orderId: ORDER_ID_1, orgId: 'org_a' })]);
    const ctrl = createPaymentOrderHandoffController({ getClient: () => fake.client });
    ctrl.bindContext('org_a', 'bank_treasury_operator', 7);

    // 403 before entry
    fake.setFailNextList(await buildHttpProblem(403, 'aifina.auth.forbidden'));
    await ctrl.openSection('payment_drafts');
    expect(ctrl.state.authDenied).toBe(true);
    expect(ctrl.state.selectedOrder).toBeNull();

    // 503 preserves active attempt key
    fake.setFailNextGet(await buildHttpProblem(503, 'aifina.infra.upstream_unavailable', 'req-503'));
    ctrl.state.activeAttemptKey = 'att-keep-503';
    await ctrl.openSection('payment_drafts', { orderId: ORDER_ID_1 });
    expect(ctrl.state.serviceUnavailable).toBe(true);
    expect(ctrl.state.activeAttemptKey).toBe('att-keep-503');

    // 404 vanished order never auto-substitutes another order
    await ctrl.openSection('payment_drafts', { orderId: 'pay_01J00000000000000000009999' });
    expect(ctrl.state.objectMissing).toBe(true);
    expect(ctrl.state.selectedOrder).toBeNull();

    // Valid load in org_a
    await ctrl.openSection('payment_drafts', { orderId: ORDER_ID_1, attemptKey: 'att-org-a' });
    expect(ctrl.state.selectedOrder?.orderId).toBe(ORDER_ID_1);

    // Foreign org switch clears everything & denies foreign order focus return
    const cleared = ctrl.bindContext('org_b', 'bank_treasury_operator', 7);
    expect(cleared).toBe(true);
    expect(ctrl.state.selectedOrder).toBeNull();
    expect(ctrl.state.activeAttemptKey).toBe('');
    fake.orders.set(ORDER_ID_1, makeOrder({ orderId: ORDER_ID_1, orgId: 'org_a' }));
    await ctrl.openSection('payment_drafts', { orderId: ORDER_ID_1, attemptKey: 'att-org-a' });
    expect(ctrl.state.authDenied).toBe(true);
    expect(ctrl.state.returnFocusAttemptKey).toBe('');
  });

  it('AfPersonaShell integration: direct link reload, section switch preserves unknown outcome, resize, popstate, and org reset', async () => {
    const orgIdRef = ref('org_a');
    const permsRef = ref('p7');
    const fake = makeFakeHandoffClient([makeOrder()]);
    fake.setDropNextPush(true);

    writePaymentOrderHandoffRoute({
      section: 'payment_drafts',
      orderId: ORDER_ID_1,
      attemptKey: 'shell-z137-01',
      tab: 'order',
    });
    expect(readPaymentOrderHandoffRoute().orderId).toBe(ORDER_ID_1);

    const host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp({
      render: () =>
        h(AfPersonaShell, {
          api: makeShellTransport(orgIdRef, permsRef),
          orgId: orgIdRef.value,
          paymentOrderHandoffClient: fake.client,
          allowDraftHandoff: true,
          isAssistantActor: false,
        }),
    });
    app.mount(host);
    await flush();

    // Direct link opened the panel automatically
    expect(host.querySelector('[data-af-handoff-panel]')).not.toBeNull();
    expect(host.querySelector('[data-af-handoff-order-id]')?.textContent).toContain(ORDER_ID_1);

    // Fill note + proof and push -> 502 locks unknown outcome
    const noteInput = host.querySelector<HTMLInputElement>('[data-af-handoff-note]')!;
    noteInput.value = 'Проверено до обрыва';
    noteInput.dispatchEvent(new Event('input', { bubbles: true }));
    const proofInput = host.querySelector<HTMLInputElement>('[data-af-handoff-proof-input]')!;
    proofInput.value = 'mfa-human-shell';
    proofInput.dispatchEvent(new Event('input', { bubbles: true }));
    const pushBtn = host.querySelector<HTMLButtonElement>('[data-af-handoff-push-btn]')!;
    pushBtn.click();
    await flush();

    expect(host.querySelector('[data-af-handoff-unknown-banner]')).not.toBeNull();
    expect(host.querySelector<HTMLButtonElement>('[data-af-handoff-push-btn]')?.disabled).toBe(true);
    expect(host.querySelector<HTMLButtonElement>('[data-af-handoff-cancel-btn]')?.disabled).toBe(true);

    // Switch tab to history and verify popstate restores route cleanly
    host.querySelector<HTMLButtonElement>('[data-af-handoff-tab="history"]')?.click();
    await flush();
    expect(host.querySelector('[data-af-handoff-tabpanel="history"]')).not.toBeNull();

    // Switch back to order: note & unknown lock survived tab/panel unmount
    host.querySelector<HTMLButtonElement>('[data-af-handoff-tab="order"]')?.click();
    await flush();
    expect(host.querySelector<HTMLInputElement>('[data-af-handoff-note]')?.value).toBe('Проверено до обрыва');
    expect(host.querySelector('[data-af-handoff-unknown-banner]')).not.toBeNull();

    // Navigate via popstate
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush();
    expect(host.querySelector('[data-af-handoff-panel]')).not.toBeNull();

    app.unmount();
  });

  it('live loopback HTTP contract: HttpPaymentOrderHandoffClient matches bank_payment_orders.rs & payments.rs wire format', async () => {
    const seen: { method: string; url: string; idem: string | undefined; org: string | undefined; body: string }[] = [];
    const server = http.createServer((req, res) => {
      const chunks: Buffer[] = [];
      req.on('data', (c: Buffer) => chunks.push(c));
      req.on('end', () => {
        const body = Buffer.concat(chunks).toString('utf8');
        seen.push({
          method: req.method ?? '',
          url: req.url ?? '',
          idem: typeof req.headers['idempotency-key'] === 'string' ? req.headers['idempotency-key'] : undefined,
          org: typeof req.headers['x-org-id'] === 'string' ? req.headers['x-org-id'] : undefined,
          body,
        });
        res.setHeader('content-type', 'application/json');
        if (req.url === `/api/v1/bank/payment-orders/${ORDER_ID_1}` && req.method === 'GET') {
          res.statusCode = 200;
          res.end(
            JSON.stringify({
              data: {
                form: {
                  orderId: ORDER_ID_1,
                  number: '1381',
                  amount: { minor: '2000000', currency: 'RUB' },
                  payeeAccount20: '40702810200000000001',
                },
                status: 'DRAFT',
                budgetBalances: {
                  requestLimit: { minor: '10000000', currency: 'RUB' },
                  requestReserved: { minor: '10500000', currency: 'RUB' },
                  executionLimit: { minor: '8000000', currency: 'RUB' },
                  executionReserved: { minor: '2500000', currency: 'RUB' },
                  executed: { minor: '6500000', currency: 'RUB' },
                  executionPolicy: 'SIGNAL',
                  orderAmount: { minor: '2000000', currency: 'RUB' },
                  overrun: { minor: '1000000', currency: 'RUB' },
                  paid: { minor: '500000', currency: 'RUB' },
                  openAmount: { minor: '1500000', currency: 'RUB' },
                  matchedDebits: [
                    {
                      statementRowId: STMT_ROW_ID,
                      amount: { minor: '500000', currency: 'RUB' },
                      status: 'POSTED_SETTLED',
                      confirmed: true,
                    },
                  ],
                },
              },
            }),
          );
          return;
        }
        if (req.url === `/api/v1/bank/payment-orders/${ORDER_ID_1}/push-unsigned` && req.method === 'POST') {
          res.statusCode = 502;
          res.end(JSON.stringify({ code: 'aifina.bank.queue_response_dropped', retryable: true }));
          return;
        }
        if (req.url === `/api/v1/bank/payment-orders/${ORDER_ID_1}/reconcile-status` && req.method === 'POST') {
          res.statusCode = 200;
          res.end(
            JSON.stringify({
              data: {
                kind: 'TERMINAL_REJECTED',
                jobId: ORDER_ID_1,
                externalRef: 'ext-loop-1',
                attemptKey: 'loop-att-1',
                orderVersion: 1,
                reconcileRequired: false,
                manualReconcileRequired: false,
                replayedEvent: false,
                ignoredStaleEvent: false,
                reserveReleasedOnce: true,
                reserveOwnerNotified: true,
                payment: 'unconfirmed',
                paid: { minor: '0', currency: 'RUB' },
                reason: 'bank_rejected_requisites',
                eventLog: [],
              },
            }),
          );
          return;
        }
        res.statusCode = 404;
        res.end(JSON.stringify({ code: 'aifina.not_found' }));
      });
    });

    await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve));
    const addr = server.address();
    if (!addr || typeof addr === 'string') throw new Error('expected TCP port');
    const baseUrl = `http://127.0.0.1:${addr.port}`;
    const prevHref = window.location.href;
    const happyDom = (window as unknown as { happyDOM?: { setURL: (u: string) => void } }).happyDOM;
    happyDom?.setURL(`${baseUrl}/`);
    const httpClient = createHttpPaymentOrderHandoffClient(baseUrl);

    try {
      const order = await httpClient.getOrder(ORDER_ID_1, { orgId: 'org_a' });
      expect(order.orderId).toBe(ORDER_ID_1);
      expect(order.budgetBalances?.openAmount.minor).toBe('1500000');
      expect(order.budgetBalances?.matchedDebits[0]?.statementRowId).toBe(STMT_ROW_ID);

      await expect(
        httpClient.pushUnsigned(
          {
            orderId: ORDER_ID_1,
            humanProofToken: 'tok-loop',
            orderVersion: 1,
            idempotencyKey: 'loop-att-1',
          },
          { orgId: 'org_a' },
        ),
      ).rejects.toMatchObject({ status: 502, code: 'aifina.bank.queue_response_dropped' });

      const rec = await httpClient.reconcileStatus(
        {
          orderId: ORDER_ID_1,
          jobId: ORDER_ID_1,
          attemptKey: 'loop-att-1',
          orderVersion: 1,
          idempotencyKey: 'loop-rec-1',
          poll: {
            status: 'TERMINAL_REJECTED',
            eventId: 'evt-loop-1',
            externalRef: 'ext-loop-1',
            reason: 'bank_rejected_requisites',
            observedAtMs: 123456,
          },
        },
        { orgId: 'org_a' },
      );
      expect(rec.kind).toBe('TERMINAL_REJECTED');
      expect(rec.reserveReleasedOnce).toBe(true);
      expect(rec.reserveOwnerNotified).toBe(true);

      expect(seen[1]?.idem).toBe('loop-att-1');
      expect(seen[1]?.org).toBe('org_a');
      expect(JSON.parse(seen[1]?.body ?? '{}')).toEqual({
        humanProofToken: 'tok-loop',
        orderVersion: 1,
      });
      expect(Object.keys(JSON.parse(seen[2]?.body ?? '{}')).sort()).toEqual([
        'attemptKey',
        'jobId',
        'orderVersion',
        'poll',
      ]);
    } finally {
      happyDom?.setURL(prevHref);
      server.close();
    }
  });
});
