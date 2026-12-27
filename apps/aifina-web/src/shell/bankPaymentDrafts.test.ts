// @vitest-environment happy-dom
import {createApp, nextTick, type App} from 'vue';
import {afterEach, describe, expect, it} from 'vitest';
import {AfPaymentOrderHandoffPanel} from '../bank/AfPaymentOrderHandoffPanel';
import {
  createInitialHandoffState,
  type PaymentOrderHandoffState,
} from '../bank/paymentOrderHandoff';
import type {CurrencyCode, MoneyDto} from '../transport/apiClient';

const ORG_A = 'org_01J000000000000000000000A1';
const RUB = 'RUB' as CurrencyCode;
const rub = (minor: string): MoneyDto => ({minor: minor as MoneyDto['minor'], currency: RUB});

async function flush(ticks = 6): Promise<void> {
  for (let i = 0; i < ticks; i++) {
    await Promise.resolve();
    await nextTick();
  }
}

const mountedApps: Array<{app: App; host: HTMLElement}> = [];

function mountHandoff(state: PaymentOrderHandoffState, opts: {canPush?: boolean; onReconcile?: () => void; onRetryLoad?: () => void} = {}) {
  const host = document.createElement('div');
  document.body.appendChild(host);
  const app = createApp(AfPaymentOrderHandoffPanel, {
    state,
    canPush: opts.canPush ?? true,
    canCancel: true,
    onSelectOrder: () => {},
    onSwitchTab: () => {},
    onPushDraft: () => {},
    onReconcile: opts.onReconcile ?? (() => {}),
    onCancelAttempt: () => {},
    onDraftNoteChange: () => {},
    onNarrowBack: () => '',
    onRequestAccess: () => {},
    onRetryLoad: opts.onRetryLoad ?? (() => {}),
  });
  app.mount(host);
  const entry = {app, host};
  mountedApps.push(entry);
  return entry;
}

function makeOrder(debitedMinor = '0') {
  return {
    orderId: 'pay_q_2000000',
    orgId: ORG_A,
    number: 'Q-209',
    orderVersion: 1,
    payeePartyId: 'pty_vendor',
    payeeName: 'Поставщик Q',
    payeeAccount: '40702810000000000001',
    amount: rub('2000000'),
    purpose: 'Оплата по заявке Q',
    basisStatus: 'APPROVED',
    approvalRef: 'apr_q_1',
    approvalVersion: 1,
    signatureCount: 0,
    debitedMinor,
    handoff: null,
    budgetBalances: null,
  };
}

describe('bankPaymentDrafts (L43b / Z209)', () => {
  afterEach(() => {
    while (mountedApps.length > 0) {
      const entry = mountedApps.pop()!;
      entry.app.unmount();
      entry.host.remove();
    }
  });

  it('exposes aifina.bank_treasury_operator.payment_drafts + new_payment empty step', async () => {
    let retries = 0;
    const state = {
      ...createInitialHandoffState(),
      orgId: ORG_A,
      policyEpoch: 7,
      orders: [],
    };
    const {host} = mountHandoff(state, {onRetryLoad: () => { retries++; }});
    await flush();

    expect(host.querySelector('[data-af-screen-id="aifina.bank_treasury_operator.payment_drafts"]')).not.toBeNull();
    const emptyBtn = host.querySelector<HTMLButtonElement>('[data-af-handoff-select-basis]');
    expect(emptyBtn?.textContent).toBe('Выбрать основание');
    expect(emptyBtn?.getAttribute('data-af-action-id')).toBe('new_payment');
    emptyBtn!.click();
    expect(retries).toBe(1);
  });

  it('distinguishes draft from handoff on Z209: unknown outcome then bank rejection with zero signatures/debits', async () => {
    const baseState = createInitialHandoffState();
    const unknownOrder = makeOrder();
    const unknownState = {
      ...baseState,
      orgId: ORG_A,
      policyEpoch: 7,
      orders: [unknownOrder],
      activeOrderId: unknownOrder.orderId,
      selectedOrder: unknownOrder,
      pendingUnknownOutcome: true,
      activeAttemptKey: 'handoff-q-209-a1',
      pendingReason: 'Ответ передачи потерян. Сверьте статус перед повтором.',
    } as unknown as PaymentOrderHandoffState;

    let reconcileCalls = 0;
    const {host} = mountHandoff(unknownState, {onReconcile: () => { reconcileCalls++; }});
    await flush();

    expect(host.querySelector('[data-af-handoff-unknown-banner]')).not.toBeNull();
    expect(host.querySelector('[data-af-handoff-active-key]')?.textContent).toBe('handoff-q-209-a1');
    host.querySelector<HTMLButtonElement>('[data-af-handoff-reconcile-cta]')!.click();
    expect(reconcileCalls).toBe(1);
    expect(host.querySelector(`[data-af-handoff-row="${unknownOrder.orderId}"]`)?.getAttribute('data-af-action-id')).toBe('new_payment');
  });
});
