// @vitest-environment happy-dom
import { createApp, h, nextTick, ref } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import AfPersonaShell from '../shell/AfPersonaShell.vue';
import type { Destination, Page, PersonaTransport } from '../shell/personaTransport';
import { parseMoneyDto, type CurrencyCode } from '../transport/apiClient';
import type { BankAccountOption, BankStatementImportClient } from './bankStatementImport';
import type {
  BulkDecisionTransportPort,
  BulkRowProposal,
  ReviewComparisonReport,
  SelectionAcceptRecord,
  SelectionReviewSnapshot,
} from './bulkDecision';

const RUB = 'RUB' as CurrencyCode;

const OPERATOR_DEST: Destination = {
  role: 'bank_treasury_operator',
  title: 'Оператор банка',
  screenKey: 'bank_workspace',
  navSections: ['statements', 'payment_drafts', 'calendar'],
};

const CHIEF_DEST: Destination = {
  role: 'chief_accountant',
  title: 'Главный бухгалтер',
  screenKey: 'chief_workspace',
  navSections: ['statements', 'approvals'],
};

function makePage(orgId: string): Page {
  return {
    orgId,
    orgTitle: `Org ${orgId}`,
    period: '2026-12',
    freshness: '2026-12-21T10:00:00Z',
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

function makePersonaTransport(orgIdRef: { value: string }, destRef: { value: Destination }): PersonaTransport {
  return {
    shell: async () => ({
      active: destRef.value,
      destinations: [destRef.value],
      orgId: orgIdRef.value,
      orgTitle: `Org ${orgIdRef.value}`,
      period: '2026-12',
      freshness: '2026-12-21T10:00:00Z',
    }),
    activate: async () => {},
    screen: async () => makePage(orgIdRef.value),
    search: async () => [],
    post: async () => {
      throw new Error('unexpected direct post');
    },
  };
}

function makeBankClient(accounts: BankAccountOption[]): BankStatementImportClient {
  return {
    async capabilities() {
      return {
        contractVersion: '2',
        announcedVersions: ['2'],
        lastConfirmedVersion: '2',
        bankWorkerAvailable: true,
        fallbackToLegacy: false,
      };
    },
    async listConnections() {
      return accounts;
    },
    async stageFile() {
      throw new Error('unused');
    },
    async requestSync() {
      throw new Error('unused');
    },
    async acceptSelection() {
      throw new Error('unused');
    },
    async lookupByIntent() {
      throw new Error('unused');
    },
    async readReceipt() {
      return null;
    },
    async readUnprocessed() {
      throw new Error('unused');
    },
  };
}

function makeSnapshot(orgId: string, connectionId: string, accountId: string): SelectionReviewSnapshot {
  const candidates = Array.from({ length: 47 }, (_, idx) => ({
    txId: `btx_${String(idx + 1).padStart(2, '0')}`,
    bookingDate: '2026-12-20',
    rowVersion: 1,
    suggestionKey: `sug_${idx + 1}`,
    proposedArticle: 'rent',
    amount: parseMoneyDto({ minor: '10000', currency: 'RUB' }),
    isCredit: false,
    econFpSha256: `fp_${idx + 1}`,
  }));
  const exclusions = Array.from({ length: 3 }, (_, idx) => ({
    txId: `bex_${String(idx + 1).padStart(2, '0')}`,
    bookingDate: '2026-12-20',
    rowVersion: 1,
    reason: 'ambiguous_proposal',
    amount: parseMoneyDto({ minor: '10000', currency: 'RUB' }),
    isCredit: false,
  }));
  return {
    reviewId: 'pay_01JREVIEWSHELL0000000001',
    intentKey: 'rev_shell_s1',
    intentDigest: 'dig_intent_shell',
    snapshotDigest: 'dig_snap_shell',
    orgId,
    connectionId,
    accountId,
    periodStart: '2026-12-01',
    periodEnd: '2026-12-31',
    criterion: 'unambiguous_expense',
    actorId: 'usr_01JSHELL0000000000000001',
    roleId: 'bank_treasury_operator',
    policyEpoch: 1,
    createdAtMs: 1700000000000,
    candidates,
    exclusions,
    candidatesByCurrency: { RUB: { currency: RUB, count: 47, outflowMinor: '470000', inflowMinor: '0' } },
    exclusionsByCurrency: { RUB: { currency: RUB, count: 3, outflowMinor: '30000', inflowMinor: '0' } },
    totalByCurrency: { RUB: { currency: RUB, count: 50, outflowMinor: '500000', inflowMinor: '0' } },
    replayed: false,
  };
}

async function flush() {
  for (let i = 0; i < 8; i++) {
    await Promise.resolve();
    await nextTick();
  }
}

afterEach(() => {
  document.body.innerHTML = '';
  window.history.replaceState(null, '', '/');
  vi.restoreAllMocks();
});

describe('B56b AfPersonaShell «Выписки → Предложения» integration (B56B-SHELL-01, B56B-PROOF-01)', () => {
  it('loads snapshot on open click, runs Z144 drift/reconfirm, recovers Z145 via direct link with measured recovery time, and enforces Z147 scope isolation', async () => {
    const orgIdRef = ref('org_01JALPHA0000000000000001');
    const destRef = ref<Destination>(OPERATOR_DEST);
    const accounts: BankAccountOption[] = [
      {
        connectionId: 'pay_01JCONN00000000000000001',
        provider: 'tochka',
        accountId: 'acc_01JACC000000000000000001',
        account20: '40702810400000000001',
        currency: RUB,
      },
    ];
    const snap = makeSnapshot(orgIdRef.value, accounts[0]!.connectionId, accounts[0]!.accountId);
    const proposals: BulkRowProposal[] = snap.candidates.map((c) => ({
      txId: c.txId,
      rowVersion: 1,
      proposedArticle: c.proposedArticle,
      suggestionKey: c.suggestionKey,
    }));

    const cmp: ReviewComparisonReport = {
      reviewId: snap.reviewId,
      snapshotDigest: snap.snapshotDigest,
      snapshotDigestMatches: false,
      orderChangedOnly: false,
      autoExpanded: false,
      unchanged: snap.candidates.slice(1),
      drifted: [
        {
          txId: snap.candidates[0]!.txId,
          reason: 'article_changed',
          snapshotRowVersion: 1,
          currentRowVersion: 2,
          snapshotArticle: 'rent',
          currentArticle: 'utilities',
          snapshotSuggestionKey: snap.candidates[0]!.suggestionKey,
          currentSuggestionKey: 'sug_1_v2',
          amount: snap.candidates[0]!.amount,
          isCredit: false,
        },
      ],
      originalExclusions: snap.exclusions,
      newUnreviewedTxIds: [],
      unchangedByCurrency: { RUB: { currency: RUB, count: 46, outflowMinor: '460000', inflowMinor: '0' } },
      driftedByCurrency: { RUB: { currency: RUB, count: 1, outflowMinor: '10000', inflowMinor: '0' } },
      exclusionsByCurrency: snap.exclusionsByCurrency,
    };

    const acceptRec: SelectionAcceptRecord = {
      orgId: snap.orgId,
      connectionId: snap.connectionId,
      reviewId: snap.reviewId,
      snapshotDigest: snap.snapshotDigest,
      intentKey: 'sel_pay_01JREVIEWSHELL0000000001_46',
      intentDigest: 'dig_acc_shell',
      actorId: snap.actorId,
      roleId: 'bank_treasury_operator',
      policyEpoch: 1,
      lastConfirmedVersion: 2,
      decidedAtMs: 1700000001000,
      stoppedReason: null,
      items: snap.candidates.slice(1).map((c) => ({
        itemResultKey: `sel:${c.txId}`,
        txId: c.txId,
        outcome: 'accepted' as const,
        reason: null,
        snapshotRowVersion: 1,
        currentRowVersion: 1,
        snapshotArticle: 'rent',
        currentArticle: 'rent',
        suggestionKey: c.suggestionKey,
        amount: c.amount,
        isCredit: false,
      })),
      acceptedCount: 46,
      staleCount: 1,
      notStartedCount: 0,
      acceptedByCurrency: { RUB: { currency: RUB, count: 46, outflowMinor: '460000', inflowMinor: '0' } },
      staleByCurrency: { RUB: { currency: RUB, count: 1, outflowMinor: '10000', inflowMinor: '0' } },
      notStartedByCurrency: {},
      originalExclusions: snap.exclusions,
      exclusionsByCurrency: snap.exclusionsByCurrency,
      replayed: false,
    };

    let dropNextAccept = true;
    let createCalls = 0;
    let acceptCalls = 0;
    let readAcceptCalls = 0;
    const bulkTransport: BulkDecisionTransportPort = {
      createReview: vi.fn(async (input) => {
        createCalls++;
        expect(input.orgId).toBe(orgIdRef.value);
        expect(input.accountId).toBe(accounts[0]!.accountId);
        expect(input.connectionId).toBe(accounts[0]!.connectionId);
        expect(input.proposals.length).toBe(47);
        return snap;
      }),
      compareReview: vi.fn(async () => cmp),
      acceptSelection: vi.fn(async () => {
        acceptCalls++;
        if (dropNextAccept) {
          dropNextAccept = false;
          throw { status: 503, code: 'aifina.net.timeout', message: 'Обрыв ответа после фиксации' };
        }
        return acceptRec;
      }),
      readAcceptStatus: vi.fn(async () => {
        readAcceptCalls++;
        return acceptRec;
      }),
      enqueueToPostingQueue: vi.fn(async () => ({
        intentKey: 'q_sel_pay_01JREVIEWSHELL0000000001_46',
        linkedCount: 46,
        exceptionCount: 3,
        postingEnabled: true,
      })),
    };

    const host = document.createElement('div');
    document.body.append(host);
    let app = createApp({
      render: () =>
        h(AfPersonaShell, {
          api: makePersonaTransport(orgIdRef, destRef),
          orgId: orgIdRef.value,
          bankImportClient: makeBankClient(accounts),
          bulkDecisionTransport: bulkTransport,
          bulkDecisionProposals: proposals,
          clock: () => 1700000000000,
        }),
    });
    app.mount(host);
    await flush();

    // 1. Open «Выписки» -> click «Предложения (массовое решение)» -> createSnapshot fires automatically!
    host.querySelector<HTMLButtonElement>('[data-af-section="statements"]')!.click();
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-bulk-open-btn]')!.click();
    await flush();

    expect(createCalls).toBe(1);
    expect(host.querySelector('[data-af-bulk-totals]')?.textContent).toContain('Выбрано: 47 из 47');
    expect(host.querySelector('[data-af-bulk-totals]')?.textContent).toContain('Исключено: 3');
    expect(host.querySelector('[data-af-bulk-currency="RUB"]')?.textContent).toContain('470000');

    // 2. Z144: compare -> drifted row blocks stale confirm -> select only unchanged -> accept triggers 503 unknown_outcome.
    host.querySelector<HTMLButtonElement>('[data-af-bulk-compare]')!.click();
    await flush();
    expect(host.querySelector('[data-af-bulk-drifted-row="btx_01"]')).toBeTruthy();
    expect(host.querySelector<HTMLButtonElement>('[data-af-bulk-accept]')!.disabled).toBe(true);

    host.querySelector<HTMLButtonElement>('[data-af-bulk-select-unchanged]')!.click();
    await flush();
    expect(host.querySelector('[data-af-bulk-totals]')?.textContent).toContain('Выбрано: 46 из 47');

    const recoveryStart = performance.now();
    host.querySelector<HTMLButtonElement>('[data-af-bulk-accept]')!.click();
    await flush();

    expect(acceptCalls).toBe(1);
    expect(host.querySelector('[data-af-bulk-panel]')?.getAttribute('data-af-bulk-status')).toBe('pending_recovery');
    expect(window.location.search).toContain('bulkAcceptKey=sel_pay_01JREVIEWSHELL0000000001_46');
    expect(window.location.search).not.toMatch(/470000|460000|40702810|rent/);

    // 3. Simulate full tab reload on the direct link (B56B-PROOF-01)!
    const directUrl = window.location.href;
    app.unmount();
    host.innerHTML = '';
    window.history.replaceState(null, '', directUrl);

    app = createApp({
      render: () =>
        h(AfPersonaShell, {
          api: makePersonaTransport(orgIdRef, destRef),
          orgId: orgIdRef.value,
          bankImportClient: makeBankClient(accounts),
          bulkDecisionTransport: bulkTransport,
          bulkDecisionProposals: proposals,
          clock: () => 1700000001000,
        }),
    });
    app.mount(host);
    await flush();
    const recoverySecs = (performance.now() - recoveryStart) / 1000;
    console.info(`B56B_SHELL_RECOVERY_SECS=${recoverySecs.toFixed(6)}`);

    expect(readAcceptCalls).toBe(1);
    expect(acceptCalls).toBe(1); // zero duplicate mutations on reload recovery
    expect(host.querySelector('[data-af-bulk-accept-counts]')?.textContent).toContain('Принято: 46');
    expect(host.querySelector('[data-af-bulk-accept-counts]')?.textContent).toContain('На повторный просмотр: 1');

    // Enqueue button visible for bank_treasury_operator -> 46 linked, 3 open exclusions.
    host.querySelector<HTMLButtonElement>('[data-af-bulk-enqueue]')!.click();
    await flush();
    expect(host.querySelector('[data-af-bulk-queue-handoff]')?.textContent).toContain('черновиков 46');
    expect(host.querySelector('[data-af-bulk-queue-handoff]')?.textContent).toContain('исключений открыто 3');

    // 4. Z147: chief_accountant cannot enqueue (separate permission gate in AfPersonaShell), and switching org hides & clears route.
    app.unmount();
    host.innerHTML = '';
    destRef.value = CHIEF_DEST;
    app = createApp({
      render: () =>
        h(AfPersonaShell, {
          api: makePersonaTransport(orgIdRef, destRef),
          orgId: orgIdRef.value,
          bankImportClient: makeBankClient(accounts),
          bulkDecisionTransport: bulkTransport,
          bulkDecisionProposals: proposals,
        }),
    });
    app.mount(host);
    await flush();
    expect(host.querySelector('[data-af-bulk-accept-counts]')?.textContent).toContain('Принято: 46');
    expect(host.querySelector('[data-af-bulk-enqueue]')).toBeNull();

    // Switching org via shell remount on stale direct link hides foreign data and clears URL params.
    app.unmount();
    host.innerHTML = '';
    orgIdRef.value = 'org_01JOTHER0000000000000002';
    window.history.replaceState(null, '', '/?section=statements&bulkAcceptKey=sel_pay_01JREVIEWSHELL0000000001_46&bulkFocus=btx_02');
    app = createApp({
      render: () =>
        h(AfPersonaShell, {
          api: makePersonaTransport(orgIdRef, destRef),
          orgId: orgIdRef.value,
          bankImportClient: makeBankClient([]),
          bulkDecisionTransport: {
            ...bulkTransport,
            readAcceptStatus: vi.fn(async () => ({ ...acceptRec, orgId: 'org_01JALPHA0000000000000001' })),
            createReview: vi.fn(async () => ({ ...snap, orgId: 'org_01JALPHA0000000000000001' })),
          },
        }),
    });
    app.mount(host);
    await flush();
    expect(host.querySelector('[data-af-bulk-accept-counts]')).toBeNull();
    expect(host.querySelector('[data-af-bulk-panel]')?.getAttribute('data-af-bulk-status')).toBe('forbidden');
    expect(host.querySelector('[data-af-bulk-error]')?.getAttribute('data-af-bulk-error-code')).toBe('aifina.auth.org_mismatch');

    app.unmount();
  });
});
