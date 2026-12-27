// @vitest-environment happy-dom
import { createApp, h, nextTick, ref } from 'vue';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import type {
  Destination,
  Page,
  PersonaTransport,
  SupplierMatchCandidate,
} from './personaTransport';
import { HttpProblem } from '../transport/http';
import type { CurrencyCode, MoneyDto } from '../transport/apiClient';
import type {
  AcceptanceReceiptView,
  BankAccountOption,
  BankImportCapabilities,
  BankStatementImportClient,
  ImportAttemptView,
} from '../bank/bankStatementImport';
import type {
  BudgetLineSnapshot,
  BudgetReviewTransportPort,
  PaymentRequestReviewItem,
} from '../bank/budgetRequestReview';
import type { PaymentRequestBasis, SettlementMovementFact } from '../bank/bankSettlement';
import { clearAllStoredSupplierAttempts } from '../workbench/supplierPicker';

const RUB = 'RUB' as CurrencyCode;
const rub = (minor: string): MoneyDto => ({ minor: minor as MoneyDto['minor'], currency: RUB });
const SHA = 'a'.repeat(64);
const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';

const PRIMARY_DEST: Destination = {
  role: 'primary_accountant',
  title: 'Accountant Primary / AP-AR',
  screenKey: 'primary_accountant',
  navSections: ['primary_docs', 'edo', 'bank_statements', 'parties', 'recon'],
};

const TREASURY_DEST: Destination = {
  role: 'bank_treasury_operator',
  title: 'Bank & Treasury Operator',
  screenKey: 'bank_treasury_operator',
  navSections: ['statements', 'payment_drafts', 'calendar', 'requests'],
};

function makePage(orgId: string, schemaId: string): Page {
  return {
    orgId,
    orgTitle: `Org ${orgId}`,
    actorId: 'usr_actor_1',
    period: '2026-12-21',
    freshness: '2026-12-21T10:00:00Z',
    screen: {
      document: {
        schemaJson: {
          schemaVersion: 'aifina.ui/v2',
          schemaId,
          title: schemaId,
          root: { id: 'root', component: 'AfPage', children: [] },
        },
      },
      bindings: {},
    },
  } as unknown as Page;
}

function makeBaseTransport(
  dest: Destination,
  orgIdRef: { value: string },
  overrides: Partial<PersonaTransport> = {},
): PersonaTransport {
  return {
    shell: async () => ({
      active: dest,
      destinations: [dest],
      orgId: orgIdRef.value,
      orgTitle: `Org ${orgIdRef.value}`,
      period: '2026-12-21',
      freshness: '2026-12-21T10:00:00Z',
    }),
    activate: async () => {},
    screen: async () => makePage(orgIdRef.value, dest.screenKey),
    search: async () => [],
    post: async () => {
      throw new Error('unexpected post');
    },
    ...overrides,
  };
}

function makeFile(name = 'statement-z205.txt', content = '1CClientBankExchange'): File {
  const f = new File([content], name, { type: 'text/plain' });
  Object.defineProperty(f, 'arrayBuffer', {
    value: async () => new TextEncoder().encode(content).buffer,
  });
  return f;
}

async function flush(times = 6): Promise<void> {
  for (let i = 0; i < times; i++) {
    await Promise.resolve();
    await nextTick();
  }
}

async function httpProblem(status: number, code: string, detail: string, reqId = 'req-test'): Promise<HttpProblem> {
  return HttpProblem.from(
    new Response(JSON.stringify({ code, status, detail }), {
      status,
      headers: { 'content-type': 'application/problem+json', 'x-request-id': reqId },
    }),
  );
}

beforeEach(() => {
  clearAllStoredSupplierAttempts();
  sessionStorage.clear();
  window.history.replaceState(null, '', '/');
});

afterEach(() => {
  document.body.innerHTML = '';
  clearAllStoredSupplierAttempts();
  sessionStorage.clear();
  window.history.replaceState(null, '', '/');
  vi.restoreAllMocks();
});

describe('L39b / L40b / L41b / L44b / L45b role route integration in AfPersonaShell', () => {
  it('L39b (Z205): primary_accountant navigates primary_docs -> bank_statements, cancels with 0 writes, recovers receipt, blocks late/403/org leak', async () => {
    const orgIdRef = ref(ORG_A);
    let currentAccounts: BankAccountOption[] = [];
    let acceptCalls = 0;
    let dropNextAccept = true;
    let denyStage = false;
    let committedIntentKey = '';

    const preview = (intentKey: string): ImportAttemptView => ({
      contractVersion: '2',
      attemptId: 'att_z205',
      intentKey,
      previewVersion: 1,
      state: 'REVIEWED',
      sourceKind: 'FILE',
      connectionId: 'conn_1',
      sourceSha256: SHA,
      period: { start: '2026-12-21', end: '2026-12-21' },
      legacyFallbackUsed: false,
      lineErrors: [{ lineIndex: 2, reasonCode: 'INVALID_DATE', detail: 'bad date' }],
      accounts: [
        {
          accountId: 'acc_s',
          account20: '40702810400000000001',
          unknownAccount: false,
          coverage: 'PARTIAL',
          totalsByCurrency: {
            RUB: {
              newInflow: rub('0'),
              newOutflow: rub('14000000'),
              duplicateInflow: rub('0'),
              duplicateOutflow: rub('0'),
            },
          },
          items: [
            { lineIndex: 0, disposition: 'NEW', selected: false, amount: rub('7000000'), rawEntry: { externalEntryId: 'r' } },
            { lineIndex: 1, disposition: 'NEW', selected: false, amount: rub('7000000'), rawEntry: { externalEntryId: 'u' } },
            { lineIndex: 2, disposition: 'REJECTED', selected: false, reasonCode: 'INVALID_DATE' },
          ],
        },
        {
          accountId: 'acc_x',
          account20: '40702810400000009999',
          unknownAccount: true,
          coverage: 'MISSING_EVIDENCE',
          totalsByCurrency: {},
          items: [],
        },
      ],
    });

    const receiptFor = (intentKey: string): AcceptanceReceiptView => ({
      contractVersion: '2',
      receiptId: 'rcp_z205',
      intentKey,
      accountId: 'acc_s',
      previewVersion: 1,
      lastConfirmedVersion: 2,
      addedCount: 0,
      duplicateCount: 2,
      pendingCount: 0,
      rejectedCount: 1,
      addedIds: [],
      duplicateIds: ['tx_r', 'tx_u'],
      documentLinks: { tx_r: 'doc_r', tx_u: 'doc_u' },
      unknownAccounts: ['40702810400000009999'],
      coverageOpen: true,
      replayed: true,
    });

    const bankClient: BankStatementImportClient = {
      async capabilities(): Promise<BankImportCapabilities> {
        return {
          contractVersion: '2',
          announcedVersions: ['2'],
          lastConfirmedVersion: '2',
          bankWorkerAvailable: true,
          fallbackToLegacy: false,
        };
      },
      async listConnections() {
        return currentAccounts;
      },
      async stageFile(payload) {
        if (denyStage) throw await httpProblem(403, 'aifina.auth.permission_denied', 'denied');
        return preview(payload.intentKey);
      },
      async requestSync(payload) {
        return { status: 'QUEUED', intentKey: payload.intentKey };
      },
      async acceptSelection(payload) {
        acceptCalls += 1;
        committedIntentKey = payload.intentKey;
        if (dropNextAccept) {
          dropNextAccept = false;
          throw await httpProblem(504, 'aifina.transport.timeout', 'dropped', 'req-z205-504');
        }
        return receiptFor(payload.intentKey);
      },
      async lookupByIntent(intentKey) {
        return preview(intentKey);
      },
      async readReceipt(intentKey) {
        return intentKey === committedIntentKey ? receiptFor(intentKey) : null;
      },
      async readUnprocessed(intentKey) {
        return { intentKey, previewVersion: 1, items: [], coverageOpen: true };
      },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp({
      render: () =>
        h(AfPersonaShell, {
          api: makeBaseTransport(PRIMARY_DEST, orgIdRef),
          orgId: orgIdRef.value,
          bankImportClient: bankClient,
        }),
    });
    app.mount(host);
    await flush();

    try {
      // Navigate primary_docs -> bank_statements with empty accounts first.
      host.querySelector<HTMLButtonElement>('[data-af-section="bank_statements"]')!.click();
      await flush();
      expect(host.querySelector('[data-af-bank-import-panel]')?.getAttribute('data-af-bank-role')).toBe('primary_accountant');
      expect(host.querySelector('[data-af-bank-upload-file]')).toBeTruthy();

      // Load account, stage Z205 file with unknown account X and INVALID_DATE.
      currentAccounts = [{ connectionId: 'conn_1', provider: 'tochka', accountId: 'acc_s', account20: '40702810400000000001', currency: RUB }];
      host.querySelector<HTMLButtonElement>('[data-af-section="bank_statements"]')!.click();
      await flush();
      const sel = host.querySelector<HTMLSelectElement>('[data-af-bank-account-select]')!;
      sel.value = 'acc_s';
      sel.dispatchEvent(new Event('change'));
      await flush();

      const input = host.querySelector<HTMLInputElement>('[data-af-bank-file-input]')!;
      Object.defineProperty(input, 'files', { value: [makeFile()], configurable: true });
      input.dispatchEvent(new Event('change'));
      await flush();
      expect(host.querySelector('[data-af-bank-unknown-account="true"]')).toBeTruthy();
      expect(host.querySelector('[data-af-bank-line-error="2"]')?.textContent).toContain('INVALID_DATE');
      // Unknown account X card must NOT offer accept button.
      expect(host.querySelector('[data-af-bank-account-card="40702810400000009999"] [data-af-bank-accept-selected]')).toBeNull();

      // Cancel produces 0 accepts and returns focus.
      host.querySelector<HTMLButtonElement>('[data-af-bank-cancel-preview]')!.click();
      await flush();
      expect(acceptCalls).toBe(0);
      expect(document.activeElement).toBe(host.querySelector('[data-af-bank-upload-file]'));

      // Re-stage & accept -> 504 -> recover receipt (2 duplicates, r & u linked, 1 accept call total).
      input.dispatchEvent(new Event('change'));
      await flush();
      host.querySelector<HTMLButtonElement>('[data-af-bank-accept-selected]')!.click();
      await flush();
      expect(acceptCalls).toBe(1);
      expect(host.querySelector('[data-af-bank-pending-banner]')).toBeTruthy();
      host.querySelector<HTMLButtonElement>('[data-af-bank-recover-intent]')!.click();
      await flush();
      expect(host.querySelector('[data-af-bank-receipt-summary]')?.textContent).toContain('повтор: 2');
      expect(host.querySelector('[data-af-bank-doc-link="tx_r"]')?.textContent).toContain('doc_r');
      expect(host.querySelector('[data-af-bank-doc-link="tx_u"]')?.textContent).toContain('doc_u');
      expect(acceptCalls).toBe(1);

      // 403 hides preview and preserves role.
      denyStage = true;
      input.dispatchEvent(new Event('change'));
      await flush();
      expect(host.querySelector('[data-af-bank-auth-denied]')).toBeTruthy();
      expect(host.querySelector('[data-af-bank-import-panel]')?.getAttribute('data-af-bank-role')).toBe('primary_accountant');

      // Org switch clears prior org state & URL intentKey.
      orgIdRef.value = ORG_B;
      await flush();
      expect(window.location.search).not.toContain(committedIntentKey);
    } finally {
      app.unmount();
    }
  });

  it('L40b (Z206): primary_accountant navigates to parties, handles empty state, duplicate winner, late response drop, and org isolation', async () => {
    const orgIdRef = ref(ORG_A);
    const deferredMatch: { resolve: ((val: { matches: SupplierMatchCandidate[]; duplicateFound: boolean; created: boolean }) => void) | null } = {
      resolve: null,
    };
    let matchCount = 0;

    const api = makeBaseTransport(PRIMARY_DEST, orgIdRef, {
      async matchSuppliers() {
        matchCount += 1;
        if (matchCount === 1) return { matches: [], duplicateFound: false, created: false };
        return await new Promise(resolve => {
          deferredMatch.resolve = resolve;
        });
      },
      async createSupplier() {
        throw await HttpProblem.from(
          new Response(
            JSON.stringify({
              code: 'aifina.party.duplicate_detected',
              status: 409,
              detail: 'Duplicate exists',
              violations: [{ field: 'dedupFingerprint', code: 'DUPLICATE', message: 'pty_winner_1 · ООО Поставщик А' }],
            }),
            { status: 409, headers: { 'content-type': 'application/problem+json' } },
          ),
        );
      },
    });

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp({
      render: () => h(AfPersonaShell, { api, orgId: orgIdRef.value }),
    });
    app.mount(host);
    await flush();

    try {
      host.querySelector<HTMLButtonElement>('[data-af-section="parties"]')!.click();
      await flush();
      expect(host.querySelector('[data-af-parties-section]')).toBeTruthy();
      expect(host.querySelector('[data-af-parties-empty]')?.textContent).toContain('Добавить первого контрагента');

      host.querySelector<HTMLButtonElement>('[data-af-parties-new]')!.click();
      await flush();
      const nameInput = host.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')!;
      const fpInput = host.querySelector<HTMLInputElement>('[data-af-supplier-field="fingerprint"]')!;
      nameInput.value = 'ООО Поставщик А';
      nameInput.dispatchEvent(new Event('input'));
      fpInput.value = '7707083893';
      fpInput.dispatchEvent(new Event('input'));
      await flush();

      // Empty match allows manual create; concurrent duplicate resolves to single winner.
      host.querySelector<HTMLButtonElement>('[data-af-supplier-match]')!.click();
      await flush();
      host.querySelector<HTMLButtonElement>('[data-af-supplier-create]')!.click();
      await flush();
      expect(host.querySelector('[data-af-supplier-duplicate-warning="detected"]')).toBeTruthy();
      host.querySelector<HTMLButtonElement>('[data-af-supplier-candidate="pty_winner_1"]')!.click();
      await flush();
      expect(host.querySelector('[data-af-parties-selected]')?.textContent).toContain('pty_winner_1');
      expect(window.location.search).toContain('partyId=pty_winner_1');
      expect(window.location.search).not.toContain('7707083893');

      // Start delayed match in ORG_A, switch to ORG_B before it resolves -> stale response dropped!
      host.querySelector<HTMLButtonElement>('[data-af-parties-new]')!.click();
      await flush();
      const nameInput2 = host.querySelector<HTMLInputElement>('[data-af-supplier-field="name"]')!;
      nameInput2.value = 'Секрет А';
      nameInput2.dispatchEvent(new Event('input'));
      await flush();
      host.querySelector<HTMLButtonElement>('[data-af-supplier-match]')!.click();
      await flush();

      orgIdRef.value = ORG_B;
      await flush();
      deferredMatch.resolve?.({
        matches: [{ partyId: 'pty_leak_a', name: 'Секрет А', kind: 'org', matchReason: 'query' }],
        duplicateFound: true,
        created: false,
      });
      await flush();
      expect(host.querySelector('[data-af-parties-selected]')).toBeNull();
      expect(host.textContent).not.toContain('Секрет А');
      expect(host.textContent).not.toContain('pty_winner_1');
    } finally {
      app.unmount();
    }
  });

  it('L41b (Z207): primary_accountant opens recon in read-only comparison mode without write controls', async () => {
    const orgIdRef = ref(ORG_A);
    const movement: SettlementMovementFact = {
      txId: 'tx_r',
      orgId: ORG_A,
      accountId: 'acc_s',
      bookingDate: '2026-12-21',
      amount: rub('7000000'),
      isCredit: false,
      status: 'POSTED_SETTLED',
      counterpartyInn: '7707083893',
      externalEntryId: 'ext_r',
      providerTxIdMutable: false,
      version: 1,
      lastAuthor: 'usr_actor_1',
      category: 'rent',
      periodClosed: false,
      hasServiceBasis: true,
      serviceBasisRef: 'srv_u_basis',
      isRentPurpose: true,
      allocatedRequestId: 'req_rent',
    };
    const request: PaymentRequestBasis = {
      requestId: 'req_rent',
      limitId: 'lim_rent',
      payerAccountId: 'acc_s',
      payeeId: 'pty_landlord',
      payeeAccount: '40702810400000000001',
      payeeInn: '7707083893',
      plannedDay: '2026-12-28',
      orderState: 'DRAFT',
      orderDocumentDate: '2026-12-21',
      externalDraftId: 'drf_1',
      amount: rub('18000000'),
      paid: rub('7000000'),
      requestReserved: rub('11000000'),
      executionReserved: rub('0'),
      executed: rub('7000000'),
      state: 'PARTIALLY_PAID',
      version: 1,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp({
      render: () =>
        h(AfPersonaShell, {
          api: makeBaseTransport(PRIMARY_DEST, orgIdRef),
          orgId: orgIdRef.value,
          bankSettlementBasis: { movement, request },
        }),
    });
    app.mount(host);
    await flush();

    try {
      host.querySelector<HTMLButtonElement>('[data-af-section="recon"]')!.click();
      await flush();
      expect(host.querySelector('[data-af-recon-section]')).toBeTruthy();
      expect(host.querySelector('[data-af-settlement-panel]')).toBeTruthy();
      expect(host.querySelector('[data-af-settlement-movement="tx_r"]')).toBeTruthy();
      expect(host.querySelector('[data-af-settlement-service-basis="srv_u_basis"]')).toBeTruthy();
      // Read-only for primary_accountant: no settle/match button rendered.
      expect(host.querySelector('[data-af-settlement-match-btn]')).toBeNull();
    } finally {
      app.unmount();
    }
  });

  it('L44b (Z210) & L45b (Z211): bank_treasury_operator opens calendar empty-range and requests queue without self-approval', async () => {
    const orgIdRef = ref(ORG_A);
    const budget: BudgetLineSnapshot = {
      limitId: 'lim_rent',
      revisionNo: 1,
      currency: RUB,
      limit: rub('10000000'),
      reserved: rub('9000000'),
      consumed: rub('0'),
      policy: 'BLOCKING_ESCALATE',
    };
    const itemQ: PaymentRequestReviewItem = {
      requestId: 'req_q',
      orgId: ORG_A,
      attemptKey: 'att_q',
      intentDigest: 'dig_q',
      initiatorId: 'bank_treasury_operator',
      payeeId: 'pty_1',
      payeeName: 'ООО Поставщик',
      payeeAccount: '40702810400000000001',
      payeeVerified: true,
      becQuarantineHold: false,
      amount: rub('2000000'),
      limitId: 'lim_rent',
      budgetRevisionNo: 1,
      policy: 'BLOCKING_ESCALATE',
      state: 'ESCALATED_CFO',
      holdReason: 'BUDGET_LIMIT_EXCEEDED',
      overrun: rub('1000000'),
      nextApproverRole: 'cfo',
      approverContact: 'cfo@aifina.local',
      decisionReason: 'Превышен свободный лимит',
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

    const budgetReviewTransport: BudgetReviewTransportPort = {
      async listQueue() {
        return {
          queue: [itemQ],
          history: [],
          budget,
          replacements: [],
        };
      },
      async approveRequest() {
        throw new Error('operator must not self-approve');
      },
      async reReviewRequest() {
        throw new Error('operator must not re-review');
      },
      async rejectRequest() {
        throw new Error('operator must not reject escalation');
      },
      async replaceRequest() {
        throw new Error('unexpected replace');
      },
      async recoverByAttemptKey() {
        return { item: null, budget, history: [] };
      },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp({
      render: () =>
        h(AfPersonaShell, {
          api: makeBaseTransport(TREASURY_DEST, orgIdRef),
          orgId: orgIdRef.value,
          budgetReviewTransport,
        }),
    });
    app.mount(host);
    await flush();

    try {
      // L44b: calendar empty state offers "Изменить диапазон" and mounts AfCalendarDeferralPanel.
      host.querySelector<HTMLButtonElement>('[data-af-section="calendar"]')!.click();
      await flush();
      expect(host.querySelector('[data-af-calendar-section]')).toBeTruthy();
      expect(host.querySelector('[data-af-calendar-empty]')).toBeTruthy();
      expect(host.querySelector('[data-af-calendar-change-range]')?.textContent).toContain('Изменить диапазон');
      expect(host.querySelector('[data-af-deferral-panel]')).toBeTruthy();

      // L45b: requests opens AfBudgetRequestReviewPanel with next approver and NO approve controls for operator.
      host.querySelector<HTMLButtonElement>('[data-af-section="requests"]')!.click();
      await flush();
      expect(host.querySelector('[data-af-budget-review-panel]')).toBeTruthy();
      expect(host.querySelector('[data-af-review-next-approver]')?.textContent).toContain('cfo');
      expect(host.querySelector('[data-af-review-reserved]')?.textContent).toContain('9');
      expect(host.querySelector('[data-af-review-decision-reason]')?.textContent).toContain('Превышен свободный лимит');
      expect(host.querySelector('[data-af-review-approve-btn]')).toBeNull();

      // Org switch hides prior org request item.
      orgIdRef.value = ORG_B;
      await flush();
      expect(host.querySelector('[data-af-review-active-item="req_q"]')).toBeNull();
    } finally {
      app.unmount();
    }
  });
});
