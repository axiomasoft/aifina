// @vitest-environment happy-dom
import { createApp, h, nextTick, ref, shallowRef } from 'vue';
import { afterEach, describe, expect, it } from 'vitest';
import { AfBankHistoryPanel } from './AfBankHistoryPanel';
import {
  buildConflictDiff,
  convertMinorHalfEven,
  isScopeMatching,
  readBankHistoryRoute,
  writeBankHistoryRoute,
  type BankHistoryPage,
  type HistoryConflictState,
  type HistoryMovementRow,
  type ScopeSignature,
} from './bankHistory';
import type { CurrencyCode, MoneyDto } from '../transport/apiClient';

const RUB = 'RUB' as CurrencyCode;
const USD = 'USD' as CurrencyCode;
const rub = (minor: string): MoneyDto => ({ minor: minor as MoneyDto['minor'], currency: RUB });
const usd = (minor: string): MoneyDto => ({ minor: minor as MoneyDto['minor'], currency: USD });
const SCOPE_A: ScopeSignature = { orgId: 'org_a', roleId: 'chief_accountant', policyEpoch: 1 };
const SCOPE_B: ScopeSignature = { orgId: 'org_b', roleId: 'chief_accountant', policyEpoch: 2 };

function makeRow(overrides: Partial<HistoryMovementRow> = {}): HistoryMovementRow {
  return {
    txId: 'tx_r',
    orgId: 'org_a',
    accountId: 'acc_s',
    bookingDate: '2026-12-21',
    amount: rub('7000000'),
    isCredit: false,
    status: 'POSTED_SETTLED',
    category: 'Аренда',
    documentLink: 'doc_r_rent',
    version: 1,
    lastAuthor: 'user_1',
    periodClosed: false,
    sources: [
      {
        sourceKind: 'FILE',
        sourceRefId: 'imp_file_1',
        sourceSha256: 'sha_file_1',
        lineIndex: 0,
        externalEntryId: 'file-ext-r',
        sbpTrxId: 'r',
        bookingDate: '2026-12-21',
        isCredit: false,
        amountMinor: '7000000',
        currency: RUB,
        replay: false,
      },
    ],
    categoryHistory: [
      { version: 1, category: 'Аренда', author: 'user_1', confirmed: true },
    ],
    ...overrides,
  };
}

function mountHistory(opts: {
  page: BankHistoryPage | null;
  selectedRow?: HistoryMovementRow | null;
  conflict?: HistoryConflictState | null;
  accessDenied?: boolean;
  scopeChanged?: boolean;
  allowEditing?: boolean;
  onSearchIntent?: (k: string) => void;
  onLoadNextPage?: (cursor: string) => void;
  onSelectRow?: (row: HistoryMovementRow) => void;
  onSaveCategoryProposal?: (txId: string, cat: string) => void;
}) {
  const host = document.createElement('div');
  document.body.append(host);
  const pageRef = shallowRef<BankHistoryPage | null>(opts.page);
  const selectedRef = shallowRef<HistoryMovementRow | null>(opts.selectedRow ?? null);
  const conflictRef = shallowRef<HistoryConflictState | null>(opts.conflict ?? null);
  const deniedRef = ref(opts.accessDenied ?? false);
  const scopeChangedRef = ref(opts.scopeChanged ?? false);
  const allowEditRef = ref(opts.allowEditing ?? true);
  const app = createApp({
    render: () =>
      h(AfBankHistoryPanel, {
        page: pageRef.value,
        selectedRow: selectedRef.value,
        conflict: conflictRef.value,
        accessDenied: deniedRef.value,
        scopeChanged: scopeChangedRef.value,
        allowEditing: allowEditRef.value,
        ...(opts.onSearchIntent ? { onSearchIntent: opts.onSearchIntent } : {}),
        ...(opts.onLoadNextPage ? { onLoadNextPage: opts.onLoadNextPage } : {}),
        ...(opts.onSelectRow ? { onSelectRow: opts.onSelectRow } : {}),
        ...(opts.onSaveCategoryProposal ? { onSaveCategoryProposal: opts.onSaveCategoryProposal } : {}),
      }),
  });
  app.mount(host);
  return { host, app, pageRef, selectedRef, conflictRef, deniedRef, scopeChangedRef, allowEditRef };
}

afterEach(() => {
  document.body.innerHTML = '';
  window.history.replaceState(null, '', '/');
});

describe('B35c Vue bank history, lineage, FX, conflict, and pagination (Z112, Z113, Z116, Z117, Z118, Z127)', () => {
  it('Z112 & Z113: tracks file/API replays by stable sbpTrxId without new debits and holds ambiguous duplicate pending', () => {
    const rowR = makeRow({
      txId: 'tx_r',
      sources: [
        {
          sourceKind: 'FILE',
          sourceRefId: 'imp_file_1',
          sourceSha256: 'sha_1',
          lineIndex: 0,
          externalEntryId: 'file-1',
          sbpTrxId: 'r',
          bookingDate: '2026-12-21',
          isCredit: false,
          amountMinor: '7000000',
          currency: RUB,
          replay: false,
        },
        {
          sourceKind: 'API_POLL',
          sourceRefId: 'poll_1',
          sourceSha256: 'sha_2',
          lineIndex: 1,
          externalEntryId: 'api-mut-99',
          sbpTrxId: 'r',
          bookingDate: '2026-12-21',
          isCredit: false,
          amountMinor: '7000000',
          currency: RUB,
          replay: true,
        },
      ],
    });
    const rowPending = makeRow({
      txId: 'tx_dup_amb',
      status: 'PENDING_REVIEW',
      pendingReason: 'NO_STABLE_ID_PARTIAL_BATCH',
      documentLink: null,
      sources: [
        {
          sourceKind: 'API_POLL',
          sourceRefId: 'poll_partial',
          sourceSha256: 'sha_3',
          lineIndex: 0,
          externalEntryId: 'api-mut-new',
          sbpTrxId: null,
          bookingDate: '2026-12-21',
          isCredit: false,
          amountMinor: '7000000',
          currency: RUB,
          replay: false,
        },
      ],
    });

    const page: BankHistoryPage = {
      items: [rowR, rowPending],
      nextCursor: null,
      complete: true,
      scope: SCOPE_A,
      totalsByCurrency: { RUB: rub('14000000') },
      counts: { added: 2, duplicate: 3, pending: 1, rejected: 0 },
      coverageOpen: true,
    };

    const { host, app } = mountHistory({ page, selectedRow: rowR });
    try {
      expect(host.querySelectorAll('[data-af-bank-source-ref]').length).toBe(2);
      expect(host.querySelector('[data-af-bank-source-ref="1"]')?.textContent).toContain('повтор');
      expect(host.querySelector('[data-af-bank-detail-doc-link]')?.textContent).toContain('doc_r_rent');
      expect(host.querySelector('[data-af-bank-row-reason]')?.textContent).toContain('NO_STABLE_ID_PARTIAL_BATCH');
    } finally {
      app.unmount();
    }
  });

  it('Z116: converts 125 USD cents at 9050 half-even to 11312 kopecks, separates RUB/USD totals, and keeps category revisions', async () => {
    expect(convertMinorHalfEven('125', '9050', '100')).toBe('11312');
    // Check tie-to-even odd case too: 125 * 9054 = 1131750 -> 11317.5 -> 11318 (even)
    expect(convertMinorHalfEven('125', '9054', '100')).toBe('11318');

    const usdNoRate = makeRow({
      txId: 'tx_usd',
      amount: usd('125'),
      fx: null,
      categoryHistory: [{ version: 1, category: 'Не указана', author: 'op_1', confirmed: true }],
    });
    const page: BankHistoryPage = {
      items: [usdNoRate],
      nextCursor: null,
      complete: true,
      scope: SCOPE_A,
      totalsByCurrency: { RUB: rub('14000000'), USD: usd('125') },
      counts: { added: 1, duplicate: 0, pending: 0, rejected: 0 },
      coverageOpen: false,
    };

    const { host, app, selectedRef } = mountHistory({ page, selectedRow: usdNoRate });
    try {
      expect(host.querySelector('[data-af-bank-detail-fx-missing]')).toBeTruthy();
      expect(host.querySelector('[data-af-bank-history-total="RUB"]')?.textContent).toContain('140\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-bank-history-total="USD"]')?.textContent).toContain('1,25 USD');

      selectedRef.value = {
        ...usdNoRate,
        version: 2,
        category: 'Услуги связи',
        fx: {
          rateDate: '2026-12-21',
          rateSource: 'CBR',
          rateMinorPerUnit: '9050',
          roundingRule: 'HALF_EVEN',
          targetCurrency: RUB,
          equivalentMinor: convertMinorHalfEven('125', '9050', '100'),
        },
        categoryHistory: [
          { version: 1, category: 'Не указана', author: 'op_1', confirmed: true },
          { version: 2, category: 'Услуги связи', author: 'acc_2', confirmed: false },
        ],
      };
      await nextTick();
      expect(host.querySelector('[data-af-bank-detail-fx]')?.textContent).toContain('113,12 RUB');
      expect(host.querySelector('[data-af-bank-detail-fx]')?.textContent).toContain('HALF_EVEN');
      expect(host.querySelectorAll('[data-af-bank-category-rev]').length).toBe(2);
      expect(host.querySelector('[data-af-bank-category-rev="2"]')?.textContent).toContain('предложение');
    } finally {
      app.unmount();
    }
  });

  it('Z117 & Z118: compares field-by-field conflict with immutable bank amount, locks closed period, and hides on revoke', async () => {
    const conflict: HistoryConflictState = {
      txId: 'tx_r',
      bankAmountImmutable: rub('7000000'),
      serverVersion: 2,
      serverAuthor: 'acc_first',
      serverCategory: 'Аренда',
      serverMatchTarget: 'req_1',
      proposalCategory: 'Услуга',
      proposalMatchTarget: 'req_2',
      proposalAttemptedAmount: rub('7000001'),
      periodClosed: true,
    };
    const diff = buildConflictDiff(conflict);
    expect(diff.find(d => d.field === 'bankAmount')?.immutable).toBe(true);

    const page: BankHistoryPage = {
      items: [makeRow({ txId: 'tx_r', periodClosed: true, version: 2, lastAuthor: 'acc_first' })],
      nextCursor: null,
      complete: true,
      scope: SCOPE_A,
      totalsByCurrency: { RUB: rub('7000000') },
      counts: { added: 2, duplicate: 1, pending: 2, rejected: 1 },
      coverageOpen: true,
    };

    const { host, app, deniedRef } = mountHistory({
      page,
      selectedRow: page.items[0]!,
      conflict,
    });
    try {
      expect(host.querySelector('[data-af-bank-history-counts]')?.textContent).toContain('Добавлено: 2, повтор: 1, ожидают: 2, отклонена: 1');
      expect(host.querySelector('[data-af-bank-conflict-field="bankAmount"]')?.getAttribute('data-af-bank-immutable')).toBe('true');
      expect(host.querySelector('[data-af-bank-conflict-period-closed]')).toBeTruthy();
      expect(host.querySelector('[data-af-bank-category-editor]')).toBeNull();

      // Revoke access -> hide everything!
      deniedRef.value = true;
      await nextTick();
      expect(host.querySelector('[data-af-bank-history-list]')).toBeNull();
      expect(host.querySelector('[data-af-bank-history-conflict]')).toBeNull();
      expect(host.querySelector('[data-af-bank-history-hidden="access_denied"]')).toBeTruthy();
    } finally {
      app.unmount();
    }
  });

  it('Z127: paginates without dropping U, hides stale org response on scope switch, preserves URL filter without PII, and handles rollback', async () => {
    expect(isScopeMatching(SCOPE_A, SCOPE_B)).toBe(false);
    window.history.replaceState(null, '', '/?accountId=acc_s&day=2026-12-21&amount=7000000&inn=7707083893');
    writeBankHistoryRoute({ accountId: 'acc_s', day: '2026-12-21', filter: 'tx_u', focusTxId: 'tx_u', intentKey: 'ik_127' });
    expect(window.location.search).not.toMatch(/amount=|inn=/);
    expect(readBankHistoryRoute()).toEqual({
      accountId: 'acc_s',
      day: '2026-12-21',
      intentKey: 'ik_127',
      cursor: '',
      filter: 'tx_u',
      focusTxId: 'tx_u',
    });

    const searched: string[] = [];
    const nextCursors: string[] = [];
    const page1: BankHistoryPage = {
      items: [makeRow({ txId: 'tx_r' })],
      nextCursor: 'cur_page_2',
      complete: false,
      scope: SCOPE_A,
      totalsByCurrency: { RUB: rub('14000000') },
      counts: { added: 2, duplicate: 0, pending: 0, rejected: 0 },
      coverageOpen: false,
    };

    const { host, app, pageRef, scopeChangedRef, allowEditRef } = mountHistory({
      page: page1,
      selectedRow: makeRow({ txId: 'tx_r' }),
      onSearchIntent: k => searched.push(k),
      onLoadNextPage: c => nextCursors.push(c),
    });
    try {
      // Load page 2 with U.
      host.querySelector<HTMLButtonElement>('[data-af-bank-history-next-page]')!.click();
      expect(nextCursors).toEqual(['cur_page_2']);
      pageRef.value = {
        ...page1,
        items: [makeRow({ txId: 'tx_r' }), makeRow({ txId: 'tx_u', documentLink: null, category: 'Услуга' })],
        nextCursor: null,
        complete: true,
      };
      await nextTick();
      expect(host.querySelectorAll('[data-af-bank-history-row]').length).toBe(2);

      // Russian layout typing in search box does not throw and searches by intentKey.
      const input = host.querySelector<HTMLInputElement>('[data-af-bank-history-search]')!;
      input.value = 'ik_127';
      input.dispatchEvent(new Event('input'));
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'К', bubbles: true }));
      host.querySelector<HTMLButtonElement>('[data-af-bank-history-search-btn]')!.click();
      expect(searched).toEqual(['ik_127']);

      // Rollback mode disables editing while keeping intentKey search.
      allowEditRef.value = false;
      await nextTick();
      expect(host.querySelector('[data-af-bank-history-readonly]')).toBeTruthy();
      expect(host.querySelector('[data-af-bank-category-editor]')).toBeNull();
      expect(host.querySelector('[data-af-bank-history-search]')).toBeTruthy();

      // Org switch in sibling tab hides stale response immediately.
      scopeChangedRef.value = true;
      await nextTick();
      expect(host.querySelector('[data-af-bank-history-list]')).toBeNull();
      expect(host.querySelector('[data-af-bank-history-hidden="scope_changed"]')).toBeTruthy();
    } finally {
      app.unmount();
    }
  });
});
