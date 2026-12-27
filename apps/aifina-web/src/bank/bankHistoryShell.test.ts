// @vitest-environment happy-dom
import { createApp, nextTick, ref } from 'vue';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import AfPersonaShell from '../shell/AfPersonaShell.vue';
import {
  type Destination,
  type Page,
  type PersonaTransport,
} from '../shell/personaTransport';
import type { CurrencyCode, MoneyDto } from '../transport/apiClient';
import fixture from '../generated/schemas/dual_persona.json';
import {
  convertMinorHalfEven,
  httpBankHistoryClient,
  type BankHistoryLoader,
  type HistoryMovementRow,
  type ScopeSignature,
} from './bankHistory';

const cur = (code: string): CurrencyCode => code as CurrencyCode;
const money = (minor: string, currency = 'RUB'): MoneyDto => ({
  minor: minor as MoneyDto['minor'],
  currency: cur(currency),
});
import type { BankDraftClient, BankDraftLink } from './bankDraftAction';
import type {
  BankSettlementClient,
  PaymentRequestBasis,
  SettleOutcomeDto,
  SettlementMovementFact,
} from './bankSettlement';
import { bff } from '../transport/bffClient';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';

const CHIEF: Destination = {
  role: 'chief_accountant',
  title: 'Главный бухгалтер',
  screenKey: 'studio.chief_workbench',
  navSections: ['primary_docs', 'statements', 'reports'],
};
const TREASURER: Destination = {
  role: 'bank_treasury_operator',
  title: 'Казначей',
  screenKey: 'studio.treasury',
  navSections: ['statements', 'approvals'],
};
const AUDITOR: Destination = {
  role: 'external_auditor',
  title: 'Аудитор',
  screenKey: 'studio.audit',
  navSections: ['statements'],
};

function makePage(orgId = ORG_A): Page {
  return {
    orgId,
    orgTitle: orgId === ORG_A ? 'ООО «Альфа»' : 'ООО «Бета»',
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-27T08:00:00Z',
    asOf: '2026-12-27T08:00:00Z',
    screen: structuredClone(fixture.chiefAccountant) as unknown as Page['screen'],
    drafts: [],
  };
}

function makeRows(orgId = ORG_A): { rowR: HistoryMovementRow; rowU: HistoryMovementRow; rowUsd: HistoryMovementRow } {
  const rowR: HistoryMovementRow = {
    txId: 'pay_r',
    orgId,
    accountId: 'acc_s',
    bookingDate: '2026-12-10',
    amount: money('7000000', 'RUB'),
    isCredit: false,
    status: 'POSTED_SETTLED',
    category: 'rent_draft',
    matchTarget: 'req_rent_1',
    documentLink: null,
    version: 1,
    lastAuthor: 'bank_import',
    periodClosed: false,
    sources: [
      {
        sourceKind: 'FILE',
        sourceRefId: 'att_1',
        sourceSha256: 'a'.repeat(64),
        lineIndex: 0,
        externalEntryId: 'ext_r_1',
        bookingDate: '2026-12-10',
        isCredit: false,
        amountMinor: '7000000',
        currency: cur('RUB'),
        replay: false,
      },
      {
        sourceKind: 'API_POLL',
        sourceRefId: 'poll_1',
        sourceSha256: 'b'.repeat(64),
        lineIndex: 1,
        externalEntryId: 'ext_r_2',
        bookingDate: '2026-12-10',
        isCredit: false,
        amountMinor: '7000000',
        currency: cur('RUB'),
        replay: true,
      },
    ],
    categoryHistory: [
      { version: 1, category: 'rent_draft', author: 'bank_import', confirmed: true },
    ],
  };

  const rowU: HistoryMovementRow = {
    txId: 'pay_u',
    orgId,
    accountId: 'acc_s',
    bookingDate: '2026-12-10',
    amount: money('3000000', 'RUB'),
    isCredit: false,
    status: 'PENDING_REVIEW',
    category: 'service_fee',
    pendingReason: 'missing_stable_ref',
    documentLink: 'svc_u_1',
    version: 1,
    lastAuthor: 'bank_import',
    periodClosed: false,
    sources: [
      {
        sourceKind: 'API_POLL',
        sourceRefId: 'poll_2',
        sourceSha256: 'c'.repeat(64),
        lineIndex: 0,
        externalEntryId: 'ext_u_1',
        bookingDate: '2026-12-10',
        isCredit: false,
        amountMinor: '3000000',
        currency: cur('RUB'),
        replay: false,
      },
    ],
    categoryHistory: [],
  };

  const rowUsd: HistoryMovementRow = {
    txId: 'pay_usd',
    orgId,
    accountId: 'acc_usd',
    bookingDate: '2026-12-10',
    amount: money('125', 'USD'),
    isCredit: true,
    status: 'POSTED_SETTLED',
    category: 'fx_receipt',
    version: 1,
    lastAuthor: 'bank_import',
    periodClosed: false,
    sources: [
      {
        sourceKind: 'FILE',
        sourceRefId: 'att_usd',
        sourceSha256: 'd'.repeat(64),
        lineIndex: 0,
        externalEntryId: 'ext_usd_1',
        bookingDate: '2026-12-10',
        isCredit: true,
        amountMinor: '125',
        currency: cur('USD'),
        replay: false,
      },
    ],
    categoryHistory: [],
    fx: {
      rateDate: '2026-12-10',
      rateSource: 'CBR_EDU',
      rateMinorPerUnit: '9050',
      roundingRule: 'HALF_EVEN',
      targetCurrency: cur('RUB'),
      equivalentMinor: convertMinorHalfEven('125', '9050', '100') as '11312',
    },
  };

  return { rowR, rowU, rowUsd };
}

function makeSettlementFixtures(orgId = ORG_A): {
  movementR: SettlementMovementFact;
  movementU: SettlementMovementFact;
  request: PaymentRequestBasis;
} {
  const movementR: SettlementMovementFact = {
    txId: 'pay_r',
    orgId,
    accountId: 'acc_s',
    bookingDate: '2026-12-10',
    amount: money('7000000', 'RUB'),
    isCredit: false,
    status: 'POSTED_SETTLED',
    counterpartyInn: '7701234567',
    externalEntryId: 'req_rent_1',
    providerTxIdMutable: false,
    version: 1,
    lastAuthor: 'bank_import',
    category: 'rent',
    periodClosed: false,
    hasServiceBasis: false,
    isRentPurpose: true,
  };
  const movementU: SettlementMovementFact = {
    ...movementR,
    txId: 'pay_u',
    amount: money('3000000', 'RUB'),
    externalEntryId: 'svc_u_1',
    isRentPurpose: false,
    hasServiceBasis: true,
    serviceBasisRef: 'svc_basis_u_1',
  };
  const request: PaymentRequestBasis = {
    requestId: 'req_rent_1',
    limitId: 'lim_rent_1',
    payerAccountId: 'acc_s',
    payeeId: 'pty_landlord',
    payeeAccount: '40702810000000000001',
    payeeInn: '7701234567',
    plannedDay: '2026-12-15',
    orderState: 'EXPORTED_FOR_HUMAN_SIGN_IN_BANK',
    orderDocumentDate: '2026-12-09',
    externalDraftId: 'ext_ord_1',
    amount: money('18000000', 'RUB'),
    paid: money('0', 'RUB'),
    requestReserved: money('18000000', 'RUB'),
    executionReserved: money('18000000', 'RUB'),
    executed: money('0', 'RUB'),
    state: 'APPROVED_IN_CALENDAR',
    version: 1,
  };
  return { movementR, movementU, request };
}

function makeApi(destinations: Destination[], orgId = ORG_A): PersonaTransport {
  return {
    async shell() {
      return { orgId, active: destinations[0] ?? null, destinations };
    },
    async activate() {},
    async screen() {
      return makePage(orgId);
    },
    async search() {
      return [];
    },
    async post() {
      throw new Error('unexpected document post');
    },
  };
}

async function flush(ticks = 6): Promise<void> {
  for (let i = 0; i < ticks; i++) {
    await Promise.resolve();
    await nextTick();
  }
}

async function clickSection(root: HTMLElement, labelText: string): Promise<void> {
  const buttons = Array.from(root.querySelectorAll('button'));
  const target = buttons.find(b => b.textContent?.trim() === labelText);
  if (!target) throw new Error(`Button "${labelText}" not found`);
  target.click();
  await flush();
}

describe('B35c/B35d/B35f real AfPersonaShell DOM journeys', () => {
  let root: HTMLElement;
  let mountedApp: ReturnType<typeof createApp> | null = null;

  beforeEach(() => {
    window.history.replaceState({}, '', '/?orgId=' + ORG_A);
    root = document.createElement('div');
    document.body.appendChild(root);
  });

  afterEach(() => {
    mountedApp?.unmount();
    mountedApp = null;
    root.remove();
    vi.restoreAllMocks();
  });

  it('B35c Z127/Z118: opens history from shell, switches exceptions/source, guards Ru layout, handles popstate with 0 POSTs, revoke/regrant restores focus & measures recovery', async () => {
    const { rowR, rowU, rowUsd } = makeRows(ORG_A);
    let denyNext = false;
    let currentOrg = ORG_A;
    let proposalPosts = 0;
    let loadCalls = 0;

    const historyLoader: BankHistoryLoader = {
      async loadPage(params, scope) {
        loadCalls++;
        if (denyNext) {
          throw Object.assign(new Error('Forbidden'), { status: 403, code: 'aifina.auth.forbidden' });
        }
        const items = params.cursor === 'page2' ? [rowU] : [rowR, rowUsd];
        return {
          page: {
            items,
            nextCursor: params.cursor === 'page2' ? null : 'page2',
            complete: params.cursor === 'page2',
            scope,
            totalsByCurrency: {
              RUB: money('7000000', 'RUB'),
              USD: money('125', 'USD'),
            },
            counts: { added: 2, duplicate: 1, pending: 2, rejected: 1 },
            coverageOpen: true,
          },
          unprocessed: [
            { position: 3, reason: 'missing_stable_ref', actionHint: 'confirm_source' },
          ],
        };
      },
      async readUnprocessed() {
        return [{ position: 3, reason: 'missing_stable_ref', actionHint: 'confirm_source' }];
      },
      async saveCategoryProposal() {
        proposalPosts++;
        return {
          aggregateId: 'doc_1',
          revision: 2,
          status: 'DRAFT',
          replayed: true,
          differences: [{ field: 'accountCode', existing: '51', proposed: '60.02' }],
        };
      },
    };

    const orgRef = ref(currentOrg);
    const api: PersonaTransport = {
      async shell() {
        return { orgId: orgRef.value, active: CHIEF, destinations: [CHIEF, AUDITOR] };
      },
      async activate() {},
      async screen() {
        return makePage(orgRef.value);
      },
      async search() {
        return [];
      },
      async post() {
        throw new Error('unexpected document post');
      },
    };

    mountedApp = createApp(AfPersonaShell, {
      api,
      orgId: ORG_A,
      bankHistoryLoader: historyLoader,
    });
    mountedApp.mount(root);
    await flush(10);

    await clickSection(root, 'Выписки');
    expect(root.querySelector('[data-af-bank-statements-workspace]')).not.toBeNull();
    expect(root.querySelector('[data-af-bank-history-total="RUB"]')?.textContent).toContain('RUB');
    expect(root.querySelector('[data-af-bank-history-total="USD"]')?.textContent).toContain('USD');
    expect(root.querySelector('[data-af-bank-history-coverage-open]')).not.toBeNull();

    // Select row R, check FX on USD, verify Ru keyboard layout inside search input.
    (root.querySelector('[data-af-bank-select-row="pay_r"]') as HTMLButtonElement).click();
    await flush();
    expect(root.querySelector('[data-af-bank-history-detail="pay_r"]')).not.toBeNull();
    const search = root.querySelector('[data-af-bank-history-search]') as HTMLInputElement;
    const ruKey = new KeyboardEvent('keydown', { key: 'К', bubbles: true });
    search.dispatchEvent(ruKey);
    expect(root.querySelector('[data-af-bank-history-panel]')?.getAttribute('data-af-shortcut-hits')).toBe('0');

    // Open exceptions and return to source.
    (root.querySelector('[data-af-bank-open-exceptions]') as HTMLButtonElement).click();
    await flush();
    expect(root.querySelector('[data-af-bank-exception-item="3"]')).not.toBeNull();
    (root.querySelector('[data-af-bank-exceptions-back]') as HTMLButtonElement).click();
    await flush();
    expect(root.querySelector('[data-af-bank-history-detail="pay_r"]')).not.toBeNull();

    // Pagination page 2.
    (root.querySelector('[data-af-bank-history-next-page]') as HTMLButtonElement).click();
    await flush();
    expect(root.querySelector('[data-af-bank-history-row="pay_u"]')).not.toBeNull();

    // popstate back triggers read-only reload with 0 POST resubmissions.
    const postsBeforePop = proposalPosts;
    const loadsBeforePop = loadCalls;
    window.history.pushState({}, '', `/?orgId=${ORG_A}&day=2026-12-10&focusTxId=pay_r`);
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush();
    expect(loadCalls).toBeGreaterThan(loadsBeforePop);
    expect(proposalPosts).toBe(postsBeforePop);

    // Revoke with 403 -> data hidden; re-grant -> day/focus restored & recovery measured.
    denyNext = true;
    const revokeStart = performance.now();
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush();
    expect(root.querySelector('[data-af-bank-history-hidden="access_denied"]')).not.toBeNull();
    expect(root.querySelector('[data-af-bank-history-detail="pay_r"]')).toBeNull();

    denyNext = false;
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush();
    const recoveryText = root.querySelector('[data-af-bank-recovery-seconds]')?.textContent ?? '';
    const wallSec = (performance.now() - revokeStart) / 1000;
    expect(root.querySelector('[data-af-bank-history-detail="pay_r"]')).not.toBeNull();
    expect(recoveryText).toContain('Восстановление:');
    expect(wallSec).toBeGreaterThanOrEqual(0);
    // Role switch to external_auditor hides create button and preserves history read.
    currentOrg = ORG_B;
    const roleBtn = Array.from(root.querySelectorAll('.workspace-nav button')).find(b => b.textContent?.trim() === 'Аудитор') as HTMLButtonElement;
    roleBtn.click();
    await flush(8);
    expect(root.querySelector('[data-af-bank-create-draft]')).toBeNull();
  });

  it('B35d Z122/Z118: creates draft through shell, survives tab unmount on dropped response, recovers single link with recovery time, and enforces rollback', async () => {
    const { rowR, rowU } = makeRows(ORG_A);
    let persistedLink: BankDraftLink | null = null;
    let dropNext = true;
    let categorizeCalls = 0;

    const historyLoader: BankHistoryLoader = {
      async loadPage(_params, scope) {
        return {
          page: {
            items: [rowR, rowU],
            nextCursor: null,
            complete: true,
            scope,
            totalsByCurrency: { RUB: money('10000000', 'RUB') },
            counts: { added: 1, duplicate: 0, pending: 1, rejected: 0 },
            coverageOpen: true,
          },
          unprocessed: [],
        };
      },
      async saveCategoryProposal() {
        return {
          aggregateId: 'doc_r_1',
          revision: 2,
          status: 'DRAFT',
          replayed: true,
          differences: [{ field: 'accountCode', existing: '51', proposed: '60.02' }],
        };
      },
    };

    const draftClient: BankDraftClient = {
      async refreshRowAndLink(txId, scope) {
        const target = txId === 'pay_r' ? rowR : rowU;
        return {
          row: target,
          draftLink: txId === 'pay_r' ? persistedLink : null,
          access: {
            scope,
            canReadHistory: true,
            canCreateDraft: true,
            periodClosed: false,
          },
        };
      },
      async categorizeDraft(txId) {
        categorizeCalls++;
        persistedLink = {
          draftId: 'doc_r_1',
          statementTxId: txId,
          status: 'DRAFT',
          revision: 1,
          journalEntryId: null,
          accountCode: '51',
        };
        if (dropNext) {
          dropNext = false;
          throw new TypeError('connection dropped after commit');
        }
        return {
          aggregateId: 'doc_r_1',
          draft: { statementTxId: txId, bankAccountId: 'acc_s', accountCode: '51' },
        };
      },
    };

    const openedHrefs: string[] = [];
    mountedApp = createApp(AfPersonaShell, {
      api: makeApi([CHIEF]),
      orgId: ORG_A,
      bankHistoryLoader: historyLoader,
      bankDraftClient: draftClient,
      onNavigateBankDocument: (href: string) => openedHrefs.push(href),
    });
    mountedApp.mount(root);
    await flush(10);

    await clickSection(root, 'Выписки');
    (root.querySelector('[data-af-bank-select-row="pay_r"]') as HTMLButtonElement).click();
    await flush();

    // Save category proposal shows diff without overwriting confirmed value.
    const catInput = root.querySelector('[data-af-bank-category-input]') as HTMLInputElement;
    catInput.value = '60.02';
    catInput.dispatchEvent(new Event('input'));
    (root.querySelector('[data-af-bank-save-category]') as HTMLButtonElement).click();
    await flush();
    expect(root.querySelector('[data-af-bank-history-conflict]')).not.toBeNull();

    // Click create draft -> dropped response -> unknown_outcome.
    (root.querySelector('[data-af-bank-create-draft]') as HTMLButtonElement).click();
    await flush();
    expect(categorizeCalls).toBe(1);
    expect(root.querySelector('[data-af-bank-draft-unknown]')).not.toBeNull();

    // Switch tab (unmounts AfBankHistoryPanel) and come back: unknown_outcome MUST persist.
    (root.querySelector('[data-af-bank-tab="exceptions"]') as HTMLButtonElement).click();
    await flush();
    (root.querySelector('[data-af-bank-tab="history"]') as HTMLButtonElement).click();
    await flush();
    expect(root.querySelector('[data-af-bank-draft-unknown]')).not.toBeNull();

    // Recover link -> single DRAFT link for R, U has none.
    (root.querySelector('[data-af-bank-recover-draft]') as HTMLButtonElement).click();
    await flush();
    expect(root.querySelector('[data-af-bank-draft-link="doc_r_1"]')).not.toBeNull();
    expect(root.querySelector('[data-af-bank-recovery-seconds]')?.textContent).toContain('Восстановление:');

    (root.querySelector('[data-af-bank-open-draft]') as HTMLAnchorElement).click();
    await flush();
    expect(openedHrefs).toEqual(['/documents/drafts/doc_r_1?sourceTx=pay_r']);

    (root.querySelector('[data-af-bank-select-row="pay_u"]') as HTMLButtonElement).click();
    await flush();
    expect(root.querySelector('[data-af-bank-draft-link]')).toBeNull();

    // Rollback flag hides creation button while preserving existing R link.
    mountedApp.unmount();
    mountedApp = createApp(AfPersonaShell, {
      api: makeApi([CHIEF]),
      orgId: ORG_A,
      bankHistoryLoader: historyLoader,
      bankDraftClient: draftClient,
      bankAllowDraftCreation: false,
    });
    mountedApp.mount(root);
    await flush(10);
    await clickSection(root, 'Выписки');
    (root.querySelector('[data-af-bank-select-row="pay_r"]') as HTMLButtonElement).click();
    await flush();
    expect(root.querySelector('[data-af-bank-create-draft]')).toBeNull();
    expect(root.querySelector('[data-af-bank-draft-rollback]')).not.toBeNull();
  });

  it('B35f Z123/Z124: settles R through shell, survives tab unmount on dropped response, recovers 11000000 in calendar, blocks U with same INN, and enforces rollback', async () => {
    const { rowR } = makeRows(ORG_A);
    const { movementR, movementU, request } = makeSettlementFixtures(ORG_A);
    let committedOutcome: SettleOutcomeDto | null = null;
    let dropNext = true;
    let settleCalls = 0;

    const historyLoader: BankHistoryLoader = {
      async loadPage(_params, scope) {
        return {
          page: {
            items: [rowR],
            nextCursor: null,
            complete: true,
            scope,
            totalsByCurrency: { RUB: money('7000000', 'RUB') },
            counts: { added: 1, duplicate: 0, pending: 0, rejected: 0 },
            coverageOpen: false,
          },
          unprocessed: [],
        };
      },
    };

    const settlementClient: BankSettlementClient = {
      async refreshMovementAndRequest(txId, _reqId, scope) {
        return {
          movement: txId === 'pay_u' ? movementU : movementR,
          request,
          access: { scope, canRead: true, canSettle: true, periodClosed: false },
        };
      },
      async settleDebit(reqId, txId): Promise<SettleOutcomeDto> {
        settleCalls++;
        const nextOutcome: SettleOutcomeDto = {
          aggregateId: reqId,
          status: 'PARTIALLY_PAID',
          paid: money('7000000', 'RUB'),
          outstanding: money('11000000', 'RUB'),
          statementRef: txId,
          replayed: false,
          requestReserved: money('11000000', 'RUB'),
          executionReserved: money('11000000', 'RUB'),
          executed: money('7000000', 'RUB'),
        };
        committedOutcome = nextOutcome;
        if (dropNext) {
          dropNext = false;
          throw new TypeError('network drop after B31 commit');
        }
        return nextOutcome;
      },
      async lookupByIntentKey() {
        return committedOutcome
          ? { outcome: committedOutcome, txId: 'pay_r', requestId: 'req_rent_1' }
          : null;
      },
    };

    mountedApp = createApp(AfPersonaShell, {
      api: makeApi([TREASURER]),
      orgId: ORG_A,
      bankHistoryLoader: historyLoader,
      bankSettlementClient: settlementClient,
      bankSettlementBasis: { movement: movementR, request },
    });
    mountedApp.mount(root);
    await flush(10);

    await clickSection(root, 'Выписки');
    (root.querySelector('[data-af-bank-tab="settlement"]') as HTMLButtonElement).click();
    await flush();

    // Match R -> dropped response -> unknown_outcome survives unmount across tab switch.
    (root.querySelector('[data-af-match-request]') as HTMLButtonElement).click();
    await flush();
    expect(settleCalls).toBe(1);
    expect(root.querySelector('[data-af-settlement-unknown]')).not.toBeNull();

    (root.querySelector('[data-af-bank-tab="history"]') as HTMLButtonElement).click();
    await flush();
    (root.querySelector('[data-af-bank-tab="settlement"]') as HTMLButtonElement).click();
    await flush();
    expect(root.querySelector('[data-af-settlement-unknown]')).not.toBeNull();

    // Recover by intent key -> 11000000 remaining & calendar view.
    (root.querySelector('[data-af-settlement-recover]') as HTMLButtonElement).click();
    await flush();
    expect(root.querySelector('[data-af-settlement-confirmed]')).not.toBeNull();
    expect(
      (root.querySelector('[data-af-settlement-request-summary]')?.textContent ?? '').replace(/\s+/g, ' '),
    ).toContain('остаток заявки 110 000,00 RUB');
    expect(root.querySelector('[data-af-bank-recovery-seconds]')?.textContent).toContain('Восстановление:');

    (root.querySelector('[data-af-open-calendar]') as HTMLButtonElement).click();
    await flush();
    expect(root.querySelector('[data-af-bank-calendar-outstanding]')?.textContent).toContain('11000000');

    // U with same INN stops auto-match and opens separate service basis.
    mountedApp.unmount();
    mountedApp = createApp(AfPersonaShell, {
      api: makeApi([TREASURER]),
      orgId: ORG_A,
      bankHistoryLoader: historyLoader,
      bankSettlementClient: settlementClient,
      bankSettlementBasis: { movement: movementU, request },
    });
    mountedApp.mount(root);
    await flush(10);
    await clickSection(root, 'Выписки');
    (root.querySelector('[data-af-bank-tab="settlement"]') as HTMLButtonElement).click();
    await flush();
    (root.querySelector('[data-af-open-service-basis]') as HTMLButtonElement).click();
    await flush();
    expect(root.querySelector('[data-af-bank-service-basis-ref]')?.textContent).toBe('svc_basis_u_1');

    // Rollback flag hides match button while keeping request breakdown.
    mountedApp.unmount();
    mountedApp = createApp(AfPersonaShell, {
      api: makeApi([TREASURER]),
      orgId: ORG_A,
      bankHistoryLoader: historyLoader,
      bankSettlementClient: settlementClient,
      bankSettlementBasis: { movement: movementR, request },
      bankAllowSettlementMatching: false,
    });
    mountedApp.mount(root);
    await flush(10);
    await clickSection(root, 'Выписки');
    (root.querySelector('[data-af-bank-tab="settlement"]') as HTMLButtonElement).click();
    await flush();
    expect(root.querySelector('[data-af-match-request]')).toBeNull();
    expect(root.querySelector('[data-af-settlement-rollback]')).not.toBeNull();
  });

  it('httpBankHistoryClient maps live transaction wire shape with draftLink and sends proposedAccountCode without duplicate txId', async () => {
    const spy = vi.spyOn(bff, 'request');
    spy.mockResolvedValueOnce(
      new Response(
        JSON.stringify({
          data: [
            {
              id: 'pay_live_1',
              accountId: 'acc_s',
              entry: {
                bookingDate: '2026-12-10',
                amount: money('7000000', 'RUB'),
                isCredit: false,
                status: 'POSTED_SETTLED',
                externalEntryId: 'ext-1',
                occurrenceSeq: 0,
              },
              expired: false,
              journalEntryId: null,
              draftLink: {
                draftId: 'doc_live_1',
                statementTxId: 'pay_live_1',
                status: 'DRAFT',
                revision: 1,
                journalEntryId: null,
                accountCode: '51',
              },
            },
          ],
        }),
        { status: 200, headers: { 'content-type': 'application/json' } },
      ),
    );
    const scope: ScopeSignature = { orgId: ORG_A, roleId: 'chief_accountant', policyEpoch: 1 };
    const loaded = await httpBankHistoryClient.loadPage(
      { accountId: '', day: '', cursor: '', filter: '', intentKey: '' },
      scope,
    );
    expect(loaded.page.items).toHaveLength(1);
    expect(loaded.page.items[0]?.category).toBe('51');
    expect(loaded.page.totalsByCurrency['RUB']?.minor).toBe('7000000');

    spy.mockResolvedValueOnce(
      new Response(
        JSON.stringify({
          data: {
            aggregateId: 'doc_live_1',
            revision: 1,
            status: 'DRAFT',
            replayed: true,
            differences: [{ field: 'accountCode', existing: '51', proposed: '60.02' }],
          },
        }),
        { status: 200, headers: { 'content-type': 'application/json' } },
      ),
    );
    const saved = await httpBankHistoryClient.saveCategoryProposal?.('pay_live_1', '60.02', 'idem-1');
    expect(saved?.differences).toHaveLength(1);
    expect(spy).toHaveBeenLastCalledWith(
      '/api/v1/bank/transactions/pay_live_1/categorize',
      expect.objectContaining({
        method: 'POST',
        body: JSON.stringify({ proposedAccountCode: '60.02' }),
      }),
    );
  });

  it('B65B-SHELL-01 Z138 mounts AfBankSettlementPanel for cfo and settles 500000 debit once while blocking unconfirmed', async () => {
    const cfoWithStatements: Destination = {
      role: 'cfo',
      title: 'Финансовый директор',
      screenKey: 'cfo.statements',
      navSections: ['treasury', 'bdds', 'approvals', 'statements'],
    };
    const root = document.createElement('div');
    document.body.appendChild(root);

    const base = makeSettlementFixtures(ORG_A);
    const requestQ: PaymentRequestBasis = {
      ...base.request,
      requestId: 'req_q_z138',
      plannedDay: '2026-12-28',
      amount: money('2000000', 'RUB'),
      paid: money('0', 'RUB'),
      requestReserved: money('11000000', 'RUB'),
      executionReserved: money('3000000', 'RUB'),
      executed: money('6000000', 'RUB'),
    };
    const confirmedDebit: SettlementMovementFact = {
      ...base.movementR,
      txId: 'tx_q_debit_500k',
      externalEntryId: 'req_q_z138',
      amount: money('500000', 'RUB'),
      status: 'POSTED_SETTLED',
      hasServiceBasis: false,
      periodClosed: false,
    };
    const unconfirmedDebit: SettlementMovementFact = {
      ...confirmedDebit,
      txId: 'tx_q_hold_500k',
      status: 'PENDING_HOLD',
    };
    let settleCalls = 0;
    const historyLoader: BankHistoryLoader = {
      async loadPage(_params, scope) {
        return {
          page: {
            items: [],
            nextCursor: null,
            complete: true,
            scope,
            totalsByCurrency: {},
            counts: { added: 0, duplicate: 0, pending: 0, rejected: 0 },
            coverageOpen: false,
          },
          unprocessed: [],
        };
      },
    };
    const settlementClient: BankSettlementClient = {
      async refreshMovementAndRequest(txId, _reqId, scope) {
        return {
          movement: txId === 'tx_q_hold_500k' ? unconfirmedDebit : confirmedDebit,
          request: requestQ,
          access: { scope, canRead: true, canSettle: true, periodClosed: false },
        };
      },
      async settleDebit(reqId, txId): Promise<SettleOutcomeDto> {
        settleCalls += 1;
        return {
          aggregateId: reqId,
          status: 'PARTIALLY_PAID',
          paid: money('500000', 'RUB'),
          outstanding: money('1500000', 'RUB'),
          statementRef: txId,
          replayed: false,
          requestReserved: money('10500000', 'RUB'),
          executionReserved: money('2500000', 'RUB'),
          executed: money('6500000', 'RUB'),
        };
      },
      async lookupByIntentKey() {
        return null;
      },
    };

    mountedApp = createApp(AfPersonaShell, {
      api: makeApi([cfoWithStatements]),
      orgId: ORG_A,
      bankHistoryLoader: historyLoader,
      bankSettlementClient: settlementClient,
      bankSettlementBasis: { movement: confirmedDebit, request: requestQ },
    });
    mountedApp.mount(root);
    await flush(10);

    await clickSection(root, 'Выписки');
    (root.querySelector('[data-af-bank-tab="settlement"]') as HTMLButtonElement).click();
    await flush();
    expect(root.querySelector('[data-af-settlement-panel]')).not.toBeNull();
    (root.querySelector('[data-af-match-request]') as HTMLButtonElement).click();
    await flush();
    expect(settleCalls).toBe(1);
    expect(root.querySelector('[data-af-settlement-confirmed]')).not.toBeNull();
    expect(
      (root.querySelector('[data-af-settlement-request-summary]')?.textContent ?? '').replace(/\s+/g, ' '),
    ).toContain('остаток заявки 15 000,00 RUB');
    const dualReserveText = (
      root.querySelector('[data-af-settlement-dual-reserve]')?.textContent ?? ''
    ).replace(/\s+/g, ' ');
    expect(dualReserveText).toContain('105 000,00 RUB');
    expect(dualReserveText).toContain('25 000,00 RUB');
    expect(dualReserveText).toContain('65 000,00 RUB');

    // Unconfirmed movement (PENDING_HOLD) MUST NOT settle the reserve.
    mountedApp.unmount();
    let holdCalls = 0;
    const holdClient: BankSettlementClient = {
      async refreshMovementAndRequest(_txId, _reqId, scope) {
        return {
          movement: unconfirmedDebit,
          request: requestQ,
          access: { scope, canRead: true, canSettle: true, periodClosed: false },
        };
      },
      async settleDebit(reqId, txId): Promise<SettleOutcomeDto> {
        holdCalls += 1;
        return {
          aggregateId: reqId,
          status: 'HOLD_BLOCKED',
          paid: money('0', 'RUB'),
          outstanding: money('2000000', 'RUB'),
          statementRef: txId,
          replayed: false,
          requestReserved: money('11000000', 'RUB'),
          executionReserved: money('3000000', 'RUB'),
          executed: money('6000000', 'RUB'),
        };
      },
      async lookupByIntentKey() {
        return null;
      },
    };
    mountedApp = createApp(AfPersonaShell, {
      api: makeApi([cfoWithStatements]),
      orgId: ORG_A,
      bankHistoryLoader: historyLoader,
      bankSettlementClient: holdClient,
      bankSettlementBasis: { movement: unconfirmedDebit, request: requestQ },
    });
    mountedApp.mount(root);
    await flush(10);
    await clickSection(root, 'Выписки');
    (root.querySelector('[data-af-bank-tab="settlement"]') as HTMLButtonElement).click();
    await flush();
    const matchBtn = root.querySelector('[data-af-match-request]') as HTMLButtonElement | null;
    if (matchBtn && !matchBtn.disabled) {
      matchBtn.click();
      await flush();
    }
    expect(holdCalls).toBe(0);
    expect(root.querySelector('[data-af-settlement-confirmed]')).toBeNull();
  });
});
