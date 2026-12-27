// @vitest-environment happy-dom
import { createApp, h, nextTick, ref, shallowRef } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { AfBankSettlementPanel } from './AfBankSettlementPanel';
import {
  SETTLE_ALREADY_ALLOCATED_NOTICE,
  SETTLE_CLOSED_PERIOD_NOTICE,
  SETTLE_EXCEEDS_REMAINING_NOTICE,
  SETTLE_HOLD_REJECTED_NOTICE,
  SETTLE_INN_MATCH_CONFIRM_NOTICE,
  SETTLE_MISSING_SERVICE_BASIS_NOTICE,
  SETTLE_ROLLBACK_NOTICE,
  buildCalendarProjection,
  createBankSettlementController,
  evaluateSettlementPreflight,
  httpTreasuryReadClient,
  parseSettleOutcome,
  type BankSettlementClient,
  type PaymentRequestBasis,
  type SettleOutcomeDto,
  type SettlementAttemptState,
  type SettlementMovementFact,
} from './bankSettlement';
import type { ScopeSignature } from './bankHistory';
import type { CurrencyCode, MoneyDto } from '../transport/apiClient';
import { bff } from '../transport/bffClient';

const RUB = 'RUB' as CurrencyCode;
const rub = (minor: string): MoneyDto => ({ minor: minor as MoneyDto['minor'], currency: RUB });
const SCOPE_A_TREASURER: ScopeSignature = { orgId: 'org_a', roleId: 'bank_treasury_operator', policyEpoch: 1 };
const SCOPE_B_TREASURER: ScopeSignature = { orgId: 'org_b', roleId: 'bank_treasury_operator', policyEpoch: 2 };

function makeRentRequest(overrides: Partial<PaymentRequestBasis> = {}): PaymentRequestBasis {
  return {
    requestId: 'req_rent_1',
    limitId: 'lim_rent_1',
    payerAccountId: 'acc_s',
    payeeId: 'pty_landlord',
    payeeAccount: '40702810200000000099',
    payeeInn: '7727406020',
    plannedDay: '2026-12-28',
    orderState: 'EXPORTED_FOR_HUMAN_SIGN_IN_BANK',
    orderDocumentDate: '2026-12-20',
    externalDraftId: 'ext_rent_1',
    amount: rub('18000000'),
    paid: rub('0'),
    requestReserved: rub('18000000'),
    executionReserved: rub('18000000'),
    executed: rub('0'),
    state: 'APPROVED_IN_CALENDAR',
    version: 1,
    ...overrides,
  };
}

function makeMovement(overrides: Partial<SettlementMovementFact> = {}): SettlementMovementFact {
  return {
    txId: 'pay_r',
    orgId: 'org_a',
    accountId: 'acc_s',
    bookingDate: '2026-12-21',
    amount: rub('7000000'),
    isCredit: false,
    status: 'POSTED_SETTLED',
    counterpartyInn: '7727406020',
    externalEntryId: 'ext_rent_1',
    providerTxIdMutable: false,
    version: 2,
    lastAuthor: 'acc_1',
    category: 'Аренда',
    periodClosed: false,
    hasServiceBasis: false,
    serviceBasisRef: null,
    isRentPurpose: true,
    allocatedRequestId: null,
    ...overrides,
  };
}

function mountSettlement(initial: {
  movement: SettlementMovementFact | null;
  request: PaymentRequestBasis | null;
  attempt?: SettlementAttemptState | null;
  canSettle?: boolean;
  allowSettlementMatching?: boolean;
  accessDenied?: boolean;
  scopeChanged?: boolean;
  onMatchWithRequest?: (m: SettlementMovementFact, r: PaymentRequestBasis) => void;
  onRecoverByIntent?: (txId: string, key: string) => void;
  onOpenCalendar?: (reqId: string, day: string) => void;
  onOpenServiceBasis?: (basisRef: string) => void;
}) {
  const host = document.createElement('div');
  document.body.append(host);
  const movementRef = shallowRef<SettlementMovementFact | null>(initial.movement);
  const requestRef = shallowRef<PaymentRequestBasis | null>(initial.request);
  const attemptRef = shallowRef<SettlementAttemptState | null>(initial.attempt ?? null);
  const canSettleRef = ref(initial.canSettle ?? true);
  const allowMatchRef = ref(initial.allowSettlementMatching ?? true);
  const deniedRef = ref(initial.accessDenied ?? false);
  const scopeChangedRef = ref(initial.scopeChanged ?? false);

  const app = createApp({
    render: () =>
      h(AfBankSettlementPanel, {
        movement: movementRef.value,
        request: requestRef.value,
        attempt: attemptRef.value,
        canSettle: canSettleRef.value,
        allowSettlementMatching: allowMatchRef.value,
        accessDenied: deniedRef.value,
        scopeChanged: scopeChangedRef.value,
        ...(initial.onMatchWithRequest ? { onMatchWithRequest: initial.onMatchWithRequest } : {}),
        ...(initial.onRecoverByIntent ? { onRecoverByIntent: initial.onRecoverByIntent } : {}),
        ...(initial.onOpenCalendar ? { onOpenCalendar: initial.onOpenCalendar } : {}),
        ...(initial.onOpenServiceBasis ? { onOpenServiceBasis: initial.onOpenServiceBasis } : {}),
      }),
  });
  app.mount(host);
  return { host, app, movementRef, requestRef, attemptRef, canSettleRef, allowMatchRef, deniedRef, scopeChangedRef };
}

afterEach(() => {
  vi.restoreAllMocks();
  document.body.innerHTML = '';
});

describe('B35f Vue debit settlement offset, dual reserve, conflict, recovery, and rollback (Z118, Z123, Z124)', () => {
  it('Z123: settles only R (7000000 against 18000000), shows 11000000 remaining & dual reserve, recovers after drop, replays with 0 extra consumption, blocks second request, and keeps U basis separate', async () => {
    const reqRent1 = makeRentRequest();
    const reqRent2 = makeRentRequest({ requestId: 'req_rent_2', externalDraftId: 'ext_rent_2' });
    const movR = makeMovement({ txId: 'pay_r' });
    const movU = makeMovement({
      txId: 'pay_u',
      isRentPurpose: false,
      hasServiceBasis: true,
      serviceBasisRef: 'svc_basis_u',
      externalEntryId: 'ext_u_service',
    });

    let clock = 5000;
    let settleCalls = 0;
    let dropFirst = true;
    const allocated = new Map<string, string>();
    const ledgerByKey = new Map<string, { outcome: SettleOutcomeDto; txId: string; requestId: string }>();

    const outcomeR: SettleOutcomeDto = {
      aggregateId: 'req_rent_1',
      status: 'PARTIALLY_PAID',
      paid: rub('7000000'),
      outstanding: rub('11000000'),
      statementRef: 'pay_r',
      replayed: false,
      requestReserved: rub('11000000'),
      executionReserved: rub('11000000'),
      executed: rub('7000000'),
    };

    const client: BankSettlementClient = {
      async refreshMovementAndRequest(txId, requestId, scope) {
        const mv = txId === 'pay_u' ? movU : { ...movR, allocatedRequestId: allocated.get(txId) ?? null };
        const req = requestId === 'req_rent_2' ? reqRent2 : reqRent1;
        return {
          movement: mv,
          request: req,
          access: { scope, canRead: true, canSettle: true, periodClosed: false },
        };
      },
      async settleDebit(requestId, txId, idempotencyKey) {
        settleCalls++;
        const existing = ledgerByKey.get(idempotencyKey);
        if (existing) {
          return { ...existing.outcome, replayed: true };
        }
        allocated.set(txId, requestId);
        ledgerByKey.set(idempotencyKey, { outcome: outcomeR, txId, requestId });
        if (dropFirst) {
          dropFirst = false;
          throw new TypeError('Network dropped after commit');
        }
        return outcomeR;
      },
      async lookupByIntentKey(idempotencyKey) {
        return ledgerByKey.get(idempotencyKey) ?? null;
      },
    };

    const controller = createBankSettlementController({
      client,
      initialScope: SCOPE_A_TREASURER,
      nowMs: () => clock,
    });

    // Drop reply -> unknown_outcome preserved outside component across unmount/remount.
    const firstAttempt = await controller.matchAndSettle(movR, reqRent1, {
      allowSettlementMatching: true,
      expectedVersion: 2,
      idempotencyKey: 'stl-z123-key-1',
    });
    expect(firstAttempt.status).toBe('unknown_outcome');
    expect(settleCalls).toBe(1);

    clock += 1200;
    const recovered = await controller.recoverByIntentKey('pay_r', 'stl-z123-key-1', reqRent1);
    expect(recovered.status).toBe('confirmed');
    expect(recovered.recoveryMs).toBe(1200);
    expect(recovered.outcome?.paid.minor).toBe('7000000');
    expect(recovered.outcome?.outstanding.minor).toBe('11000000');
    expect(recovered.outcome?.requestReserved.minor).toBe('11000000');
    expect(recovered.outcome?.executionReserved.minor).toBe('11000000');
    expect(recovered.outcome?.executed.minor).toBe('7000000');
    expect(recovered.calendarProjection?.cashOutflowMinor).toBe('-11000000');

    // Replay same key from second device -> replayed: true, 0 extra consumption.
    const replayed = await controller.matchAndSettle(
      { ...movR, allocatedRequestId: 'req_rent_1' },
      reqRent1,
      { allowSettlementMatching: true, expectedVersion: 2, idempotencyKey: 'stl-z123-key-1' },
    );
    expect(replayed.status).toBe('replayed');
    expect(replayed.outcome?.paid.minor).toBe('7000000');
    expect(replayed.outcome?.outstanding.minor).toBe('11000000');

    // Reusing R on second request MUST fail without changing reqRent2!
    const reuse = await controller.matchAndSettle(movR, reqRent2, {
      allowSettlementMatching: true,
      expectedVersion: 2,
      idempotencyKey: 'stl-z123-key-2',
    });
    expect(reuse.status).toBe('blocked_preflight');
    expect(reuse.errorMessage).toBe(SETTLE_ALREADY_ALLOCATED_NOTICE);
    expect(settleCalls).toBe(2);

    const calendarOpened: Array<[string, string]> = [];
    const basisOpened: string[] = [];
    const mounted = mountSettlement({
      movement: movR,
      request: reqRent1,
      attempt: recovered,
      canSettle: true,
      onMatchWithRequest: () => undefined,
      onOpenCalendar: (id, day) => calendarOpened.push([id, day]),
      onOpenServiceBasis: refId => basisOpened.push(refId),
    });
    try {
      expect(mounted.host.querySelector('[data-af-settlement-request-summary]')?.textContent).toContain('110\u00A0000,00 RUB');
      expect(mounted.host.querySelector('[data-af-settlement-dual-reserve]')?.textContent).toContain('70\u00A0000,00 RUB');
      mounted.host.querySelector<HTMLButtonElement>('[data-af-open-calendar]')!.click();
      expect(calendarOpened).toEqual([['req_rent_1', '2026-12-28']]);

      // Rollback disables new matching while keeping breakdown & intent lookup intact.
      mounted.allowMatchRef.value = false;
      await nextTick();
      expect(mounted.host.querySelector('[data-af-settlement-rollback]')?.textContent).toContain(SETTLE_ROLLBACK_NOTICE);
      expect(mounted.host.querySelector('[data-af-match-request]')).toBeNull();
      expect(controller.findOutcomeByKey('stl-z123-key-1')?.outstanding.minor).toBe('11000000');

      // Show U's separate service basis.
      mounted.movementRef.value = movU;
      mounted.attemptRef.value = null;
      await nextTick();
      mounted.host.querySelector<HTMLButtonElement>('[data-af-open-service-basis]')!.click();
      expect(basisOpened).toEqual(['svc_basis_u']);
    } finally {
      mounted.app.unmount();
    }
  });

  it('Z124: stops U with same INN from settling rent, stops missing service basis without confident total, and rejects hold and excess debit', () => {
    const reqRent = makeRentRequest();

    // U with same INN and service basis -> stopped until explicit confirmation.
    const uWithBasis = makeMovement({
      txId: 'pay_u',
      isRentPurpose: false,
      hasServiceBasis: true,
      serviceBasisRef: 'svc_u',
      externalEntryId: 'ext_rent_1',
    });
    const resInnStop = evaluateSettlementPreflight(uWithBasis, reqRent);
    expect(resInnStop.ok).toBe(false);
    expect(resInnStop.confidentTotal).toBe(false);
    expect(resInnStop.separatedAsServiceFact).toBe(true);
    expect(resInnStop.message).toBe(SETTLE_INN_MATCH_CONFIRM_NOTICE);

    // U with missing service basis -> no auto-offset, no confident total.
    const uNoBasis = makeMovement({
      txId: 'pay_u',
      isRentPurpose: false,
      hasServiceBasis: false,
      serviceBasisRef: null,
    });
    const resMissingBasis = evaluateSettlementPreflight(uNoBasis, reqRent);
    expect(resMissingBasis.ok).toBe(false);
    expect(resMissingBasis.confidentTotal).toBe(false);
    expect(resMissingBasis.message).toBe(SETTLE_MISSING_SERVICE_BASIS_NOTICE);

    // Hold rejected.
    const hold = makeMovement({ status: 'PENDING_HOLD' });
    const resHold = evaluateSettlementPreflight(hold, reqRent);
    expect(resHold.ok).toBe(false);
    expect(resHold.message).toBe(SETTLE_HOLD_REJECTED_NOTICE);

    // Excess over remaining rejected.
    const excess = makeMovement({ amount: rub('18000001') });
    const resExcess = evaluateSettlementPreflight(excess, reqRent);
    expect(resExcess.ok).toBe(false);
    expect(resExcess.message).toBe(SETTLE_EXCEEDS_REMAINING_NOTICE);

    // Calendar projection exact BigInt math: paid 7000000 - amount 18000000 = -11000000.
    expect(buildCalendarProjection(reqRent, '7000000')).toEqual({
      requestId: 'req_rent_1',
      plannedDay: '2026-12-28',
      accountId: 'acc_s',
      cashOutflowMinor: '-11000000',
      currency: RUB,
      outstandingMinor: '11000000',
    });
  });

  it('Z118 & negative access transitions: shows conflict with immutable bank amount, locks closed period, hides all on revoke, and restores confirmed + proposal', async () => {
    const reqRent = makeRentRequest();
    const movV2 = makeMovement({ version: 2, lastAuthor: 'acc_dev1', category: 'Аренда' });
    let periodClosed = false;
    let canRead = true;
    let canSettle = true;
    let returnScope: ScopeSignature = SCOPE_A_TREASURER;

    const client: BankSettlementClient = {
      async refreshMovementAndRequest() {
        return {
          movement: { ...movV2, periodClosed },
          request: reqRent,
          access: { scope: returnScope, canRead, canSettle, periodClosed },
        };
      },
      async settleDebit() {
        throw new Error('must not settle during conflict/closed/forbidden');
      },
      async lookupByIntentKey() {
        return null;
      },
    };

    const controller = createBankSettlementController({ client, initialScope: SCOPE_A_TREASURER });
    controller.setUnsavedProposal('pay_r', {
      requestId: 'req_rent_1',
      category: 'Услуга',
      matchTarget: 'req_other',
      attemptedAmount: rub('7000001'),
    });

    const conflict = await controller.matchAndSettle(makeMovement({ version: 1 }), reqRent, {
      allowSettlementMatching: true,
      expectedVersion: 1,
    });
    expect(conflict.status).toBe('conflict');
    expect(conflict.lastConfirmedVersion).toBe(2);
    expect(conflict.conflict?.bankAmountImmutable.minor).toBe('7000000');

    const mounted = mountSettlement({
      movement: movV2,
      request: reqRent,
      attempt: conflict,
      canSettle: true,
    });
    try {
      expect(mounted.host.querySelector('[data-af-settlement-conflict-field="bankAmount"]')?.getAttribute('data-af-settlement-immutable')).toBe('true');
      expect(mounted.host.querySelector('[data-af-settlement-proposal]')?.textContent).toContain('Услуга');

      // Closed period refusal.
      periodClosed = true;
      const closed = await controller.matchAndSettle(movV2, reqRent, {
        allowSettlementMatching: true,
        expectedVersion: 2,
      });
      expect(closed.status).toBe('period_closed');
      expect(closed.errorMessage).toBe(SETTLE_CLOSED_PERIOD_NOTICE);

      // Revoke access -> everything hidden immediately!
      canRead = false;
      canSettle = false;
      const revoked = await controller.matchAndSettle(movV2, reqRent, {
        allowSettlementMatching: true,
        expectedVersion: 2,
      });
      expect(revoked.status).toBe('forbidden');
      mounted.deniedRef.value = true;
      await nextTick();
      expect(mounted.host.querySelector('[data-af-settlement-conflict]')).toBeNull();
      expect(mounted.host.querySelector('[data-af-settlement-hidden="access_denied"]')).toBeTruthy();

      // Re-grant -> confirmed decision v2 + unsaved proposal visible; closed period unchanged.
      canRead = true;
      canSettle = true;
      const restored = await controller.matchAndSettle(movV2, reqRent, {
        allowSettlementMatching: true,
        expectedVersion: 2,
      });
      expect(restored.lastConfirmedVersion).toBe(2);
      expect(restored.unsavedProposal?.category).toBe('Услуга');
      expect(restored.status).toBe('period_closed');

      // Org change -> wipes all cached outcomes immediately!
      returnScope = SCOPE_B_TREASURER;
      await controller.matchAndSettle(movV2, reqRent, {
        allowSettlementMatching: true,
        expectedVersion: 2,
      });
      expect(controller.isScopeChanged()).toBe(true);
      expect(controller.getAttempt('pay_r')).toBeNull();
    } finally {
      mounted.app.unmount();
    }
  });

  it('backend contract parser: matches lifecycle.rs settle JSON and hits real treasury calendar/limits routes', async () => {
    const parsed = parseSettleOutcome({
      data: {
        aggregateId: 'req_rent_1',
        status: 'PARTIALLY_PAID',
        paid: { minor: '7000000', currency: 'RUB' },
        outstanding: { minor: '11000000', currency: 'RUB' },
        statementRef: 'pay_r',
        replayed: false,
        requestReserved: { minor: '11000000', currency: 'RUB' },
        executionReserved: { minor: '11000000', currency: 'RUB' },
        executed: { minor: '7000000', currency: 'RUB' },
      },
    });
    expect(parsed.outstanding.minor).toBe('11000000');
    expect(() => parseSettleOutcome({ data: { aggregateId: 'req_rent_1' } })).toThrow(/Incomplete/);

    const spy = vi.spyOn(bff, 'request');
    spy.mockResolvedValueOnce(
      new Response(JSON.stringify({ data: [] }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      }),
    );
    await httpTreasuryReadClient.readCalendar();
    expect(spy).toHaveBeenCalledWith(
      '/api/v1/treasury/calendar',
      expect.objectContaining({ method: 'GET' }),
    );
    spy.mockResolvedValueOnce(
      new Response(
        JSON.stringify({
          data: {
            aggregateId: 'req_rent_1',
            status: 'PARTIALLY_PAID',
            paid: { minor: '7000000', currency: 'RUB' },
            outstanding: { minor: '11000000', currency: 'RUB' },
            statementRef: 'pay_r',
            replayed: false,
            requestReserved: { minor: '11000000', currency: 'RUB' },
            executionReserved: { minor: '11000000', currency: 'RUB' },
            executed: { minor: '7000000', currency: 'RUB' },
          },
        }),
        { status: 201, headers: { 'content-type': 'application/json' } },
      ),
    );
    const settled = await httpTreasuryReadClient.settleDebit('req_rent_1', 'pay_r', 'stl-http-1');
    expect(settled.outstanding.minor).toBe('11000000');
    expect(spy).toHaveBeenCalledWith(
      '/api/v1/metadata/commands/treasury.payment_request.settle',
      expect.objectContaining({
        method: 'POST',
        body: JSON.stringify({ operation: 'settle', id: 'req_rent_1', statementId: 'pay_r' }),
      }),
    );
  });

  it('B35F-03 regression: no null return on 403 or scope change, and settleDebit catch enforces scopeEpoch', async () => {
    const mv = makeMovement();
    const req = makeRentRequest();
    const ctrl = createBankSettlementController({
      initialScope: SCOPE_A_TREASURER,
      client: {
        async refreshMovementAndRequest() {
          return { movement: mv, request: req, access: { scope: SCOPE_A_TREASURER, canRead: true, canSettle: true, periodClosed: false } };
        },
        async settleDebit() {
          throw Object.assign(new Error('Forbidden'), { status: 403, code: 'aifina.auth.forbidden' });
        },
        async lookupByIntentKey() {
          throw Object.assign(new Error('Forbidden'), { status: 403, code: 'aifina.auth.forbidden' });
        },
      },
    });

    const first403 = await ctrl.matchAndSettle(mv, req, { allowSettlementMatching: true, expectedVersion: mv.version });
    expect(first403).not.toBeNull();
    expect(first403.status).toBe('forbidden');
    expect(ctrl.isAccessDenied()).toBe(true);

    const recover403 = await ctrl.recoverByIntentKey('pay_u', 'stl-missing', req);
    expect(recover403).not.toBeNull();
    expect(recover403.status).toBe('forbidden');

    let rejectInFlight!: (e: unknown) => void;
    const ctrlScope = createBankSettlementController({
      initialScope: SCOPE_A_TREASURER,
      client: {
        async refreshMovementAndRequest() {
          return { movement: mv, request: req, access: { scope: SCOPE_A_TREASURER, canRead: true, canSettle: true, periodClosed: false } };
        },
        async settleDebit() {
          return new Promise<never>((_res, rej) => { rejectInFlight = rej; });
        },
        async lookupByIntentKey() {
          return null;
        },
      },
    });
    const pending = ctrlScope.matchAndSettle(mv, req, { allowSettlementMatching: true, expectedVersion: mv.version });
    await Promise.resolve();
    ctrlScope.resetForScopeChange(SCOPE_B_TREASURER);
    rejectInFlight(new TypeError('Failed to fetch from org A'));
    const afterScope = await pending;
    expect(afterScope).not.toBeNull();
    expect(afterScope.status).toBe('forbidden');
    expect(afterScope.errorCode).toBe('aifina.auth.scope_changed');
    expect(ctrlScope.getAttempt(mv.txId)).toBeNull();
  });
});
