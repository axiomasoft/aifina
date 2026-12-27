// @vitest-environment happy-dom
import { createApp, h, nextTick, ref } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import AfPersonaShell from '../shell/AfPersonaShell.vue';
import type { Destination, Page, PersonaTransport } from '../shell/personaTransport';
import { HttpProblem } from '../transport/http';
import type { CurrencyCode, MoneyDto } from '../transport/apiClient';
import type {
  AcceptanceReceiptView,
  BankAccountOption,
  BankImportCapabilities,
  BankStatementImportClient,
  ImportAttemptView,
} from './bankStatementImport';

const RUB = 'RUB' as CurrencyCode;
const rub = (minor: string): MoneyDto => ({ minor: minor as MoneyDto['minor'], currency: RUB });
const SHA = 'c'.repeat(64);

const OPERATOR_DEST: Destination = {
  role: 'bank_treasury_operator',
  title: 'Оператор банка',
  screenKey: 'bank_workspace',
  navSections: ['statements', 'payment_drafts', 'calendar'],
};

function makePage(orgId: string): Page {
  return {
    orgId,
    orgTitle: `Org ${orgId}`,
    period: '2026-12-21',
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

function makeTransport(orgIdRef: { value: string }): PersonaTransport {
  return {
    shell: async () => ({
      active: OPERATOR_DEST,
      destinations: [OPERATOR_DEST],
      orgId: orgIdRef.value,
      orgTitle: `Org ${orgIdRef.value}`,
      period: '2026-12-21',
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

async function flush() {
  for (let i = 0; i < 6; i++) {
    await Promise.resolve();
    await nextTick();
  }
}

function makeFile(name = 'statement.txt', content = '1CClientBankExchange'): File {
  const f = new File([content], name, { type: 'text/plain' });
  Object.defineProperty(f, 'arrayBuffer', {
    value: async () => new TextEncoder().encode(content).buffer,
  });
  return f;
}

afterEach(() => {
  document.body.innerHTML = '';
  window.history.replaceState(null, '', '/');
  vi.restoreAllMocks();
});

describe('B34b AfPersonaShell «Выписки» menu integration (B34B-01, B34B-03)', () => {
  it('completes menu -> stage -> cancel (0 accepts, focus return) -> accept -> 504 lock persists across section switch -> intent recovery -> unprocessed -> rollback -> 403 -> org switch', async () => {
    const orgIdRef = ref('org_alpha');
    let announced = ['2'];
    let denyNextStage = false;
    let failNextLookup = false;
    let dropNextAccept = true;
    let acceptCalls = 0;
    let readReceiptCalls = 0;
    let committedIntentKey = '';
    const accounts: BankAccountOption[] = [
      {
        connectionId: 'conn_1',
        provider: 'tochka',
        accountId: 'acc_s',
        account20: '40702810400000000001',
        currency: RUB,
      },
    ];
    let currentAccounts = accounts;

    const previewFor = (intentKey: string): ImportAttemptView => ({
      contractVersion: '2',
      attemptId: 'att_shell_1',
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
            {
              lineIndex: 0,
              disposition: 'NEW',
              selected: false,
              amount: rub('7000000'),
              rawEntry: { externalEntryId: 'r1', amount: { minor: '7000000', currency: 'RUB' }, isCredit: false },
            },
            {
              lineIndex: 1,
              disposition: 'NEW',
              selected: false,
              amount: rub('7000000'),
              rawEntry: { externalEntryId: 'u1', amount: { minor: '7000000', currency: 'RUB' }, isCredit: false },
            },
            { lineIndex: 2, disposition: 'REJECTED', selected: false, reasonCode: 'INVALID_DATE' },
          ],
        },
      ],
    });

    const receiptFor = (intentKey: string): AcceptanceReceiptView => ({
      contractVersion: '2',
      receiptId: 'rcp_shell_1',
      intentKey,
      accountId: 'acc_s',
      previewVersion: 1,
      lastConfirmedVersion: 2,
      addedCount: 2,
      duplicateCount: 0,
      pendingCount: 0,
      rejectedCount: 1,
      addedIds: ['tx_r', 'tx_u'],
      duplicateIds: [],
      documentLinks: { tx_r: 'doc_r_rent' },
      unknownAccounts: [],
      coverageOpen: true,
      replayed: true,
    });

    const bankClient: BankStatementImportClient = {
      async capabilities(): Promise<BankImportCapabilities> {
        return {
          contractVersion: '2',
          announcedVersions: announced,
          lastConfirmedVersion: '2',
          bankWorkerAvailable: true,
          fallbackToLegacy: false,
        };
      },
      async listConnections() {
        return currentAccounts;
      },
      async stageFile(payload) {
        if (denyNextStage) {
          throw await HttpProblem.from(
            new Response(JSON.stringify({ code: 'aifina.auth.forbidden', detail: 'Access denied' }), {
              status: 403,
              headers: { 'content-type': 'application/json', 'x-request-id': 'req-403' },
            }),
          );
        }
        return previewFor(payload.intentKey);
      },
      async requestSync(payload) {
        return { status: 'QUEUED', intentKey: payload.intentKey };
      },
      async acceptSelection(payload) {
        acceptCalls++;
        committedIntentKey = payload.intentKey;
        if (dropNextAccept) {
          dropNextAccept = false;
          throw await HttpProblem.from(
            new Response(JSON.stringify({ code: 'aifina.transport.timeout', detail: 'Connection lost after commit' }), {
              status: 504,
              headers: { 'content-type': 'application/json', 'x-request-id': 'req-504' },
            }),
          );
        }
        return receiptFor(payload.intentKey);
      },
      async lookupByIntent(intentKey) {
        if (failNextLookup) {
          throw await HttpProblem.from(
            new Response(JSON.stringify({ code: 'aifina.transport.unavailable', detail: 'Temporary network outage' }), {
              status: 503,
              headers: { 'content-type': 'application/json', 'x-request-id': 'req-503' },
            }),
          );
        }
        if (committedIntentKey && intentKey === committedIntentKey) {
          // Live accept.rs saves receipt separately and does NOT mutate stage/poll state from PARSED/REVIEWED.
          return { ...previewFor(intentKey), state: 'PARSED' };
        }
        return previewFor(intentKey);
      },
      async readReceipt(intentKey) {
        readReceiptCalls++;
        return committedIntentKey === intentKey ? receiptFor(intentKey) : null;
      },
      async readUnprocessed(intentKey) {
        return {
          intentKey,
          previewVersion: 1,
          lastConfirmedVersion: 2,
          items: [{ lineIndex: 2, disposition: 'REJECTED', reasonCode: 'INVALID_DATE', availableAction: 'fix_source' }],
          coverageOpen: true,
        };
      },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp({
      render: () =>
        h(AfPersonaShell, {
          api: makeTransport(orgIdRef),
          orgId: orgIdRef.value,
          bankImportClient: bankClient,
        }),
    });
    app.mount(host);
    await flush();

    try {
      // 1. Enter «Выписки» from shell menu.
      host.querySelector<HTMLButtonElement>('[data-af-section="statements"]')!.click();
      await flush();
      expect(host.querySelector('[data-af-bank-import-panel]')).toBeTruthy();
      expect(host.querySelector('[data-af-bank-last-confirmed-version]')?.textContent).toContain('2');
      expect(window.location.search).toContain('section=statements');

      // Select account.
      const sel = host.querySelector<HTMLSelectElement>('[data-af-bank-account-select]')!;
      sel.value = 'acc_s';
      sel.dispatchEvent(new Event('change'));
      await flush();

      // 2. Cancel file picker returns focus to upload trigger.
      const input = host.querySelector<HTMLInputElement>('[data-af-bank-file-input]')!;
      input.dispatchEvent(new Event('cancel'));
      await flush();
      expect(document.activeElement).toBe(host.querySelector('[data-af-bank-upload-file]'));

      // 3. Pick file -> preview with lineErrors -> cancel preview (0 accepts).
      Object.defineProperty(input, 'files', { value: [makeFile()], configurable: true });
      input.dispatchEvent(new Event('change'));
      await flush();
      expect(host.querySelector('[data-af-bank-preview]')).toBeTruthy();
      expect(host.querySelector('[data-af-bank-line-error="2"]')?.textContent).toContain('INVALID_DATE');
      expect(window.location.search).not.toMatch(/fileBase64|account20|inn=|amount=/);

      host.querySelector<HTMLButtonElement>('[data-af-bank-cancel-preview]')!.click();
      await flush();
      expect(acceptCalls).toBe(0);
      expect(host.querySelector('[data-af-bank-preview]')).toBeNull();
      expect(document.activeElement).toBe(host.querySelector('[data-af-bank-upload-file]'));

      // 4. Stage again, select R & U, accept hits 504 -> pendingUnknownOutcome lock persists across section switch.
      input.dispatchEvent(new Event('change'));
      await flush();
      host.querySelector<HTMLInputElement>('[data-af-bank-select-line="0"]')!.click();
      host.querySelector<HTMLInputElement>('[data-af-bank-select-line="1"]')!.click();
      await flush();

      const recoveryStart = performance.now();
      host.querySelector<HTMLButtonElement>('[data-af-bank-accept-selected]')!.click();
      await flush();
      expect(acceptCalls).toBe(1);
      expect(host.querySelector('[data-af-bank-pending-banner]')).toBeTruthy();
      expect(host.querySelector('[data-af-bank-support-ref]')?.textContent).toContain('req-504');

      // Navigate away (panel unmounts) while network is still down (503) and return -> pendingUnknownOutcome lock STILL active!
      failNextLookup = true;
      host.querySelector<HTMLButtonElement>('[data-af-section="calendar"]')!.click();
      await flush();
      expect(host.querySelector('[data-af-bank-import-panel]')).toBeNull();
      host.querySelector<HTMLButtonElement>('[data-af-section="statements"]')!.click();
      await flush();
      expect(host.querySelector('[data-af-bank-pending-banner]')).toBeTruthy();

      // Network restores -> recover via intentKey -> by-intent returns PARSED (live Rust shape),
      // recoverByIntent MUST still call readReceipt and open receipt without duplicate accept!
      failNextLookup = false;
      const receiptCallsBeforeRecover = readReceiptCalls;
      host.querySelector<HTMLButtonElement>('[data-af-bank-recover-intent]')!.click();
      await flush();
      const recoverySeconds = Number(((performance.now() - recoveryStart) / 1000).toFixed(4));
      expect(readReceiptCalls).toBeGreaterThan(receiptCallsBeforeRecover);
      expect(host.querySelector('[data-af-bank-pending-banner]')).toBeNull();
      expect(host.querySelector('[data-af-bank-receipt-summary]')?.textContent).toContain('Добавлено: 2');
      expect(host.querySelector('[data-af-bank-doc-link="tx_r"]')?.textContent).toContain('doc_r_rent');
      expect(acceptCalls).toBe(1); // Recovered by read-only lookup, ZERO duplicate accept!

      host.querySelector<HTMLButtonElement>('[data-af-bank-open-unprocessed]')!.click();
      await flush();
      expect(host.querySelector('[data-af-bank-unprocessed-item="2"]')?.textContent).toContain('fix_source');
      console.info(JSON.stringify({ shellRecoverySeconds: recoverySeconds, acceptCalls }));

      // 5. Missing account guard: no silent auto-substitution when account vanishes.
      currentAccounts = [
        {
          connectionId: 'conn_2',
          provider: 'other',
          accountId: 'acc_other',
          account20: '40702810400000000099',
          currency: RUB,
        },
      ];
      host.querySelector<HTMLButtonElement>('[data-af-section="statements"]')!.click();
      await flush();
      expect(host.querySelector('[data-af-bank-account-missing]')?.textContent).toContain('acc_s');
      expect(host.querySelector<HTMLSelectElement>('[data-af-bank-account-select]')?.value).toBe('');

      // 6. Rollback posture hides new submissions while keeping receipt read intact.
      announced = [];
      currentAccounts = accounts;
      host.querySelector<HTMLButtonElement>('[data-af-section="statements"]')!.click();
      await flush();
      expect(host.querySelector('[data-af-bank-rollback-banner]')).toBeTruthy();
      expect(host.querySelector('[data-af-bank-upload-file]')).toBeNull();
      expect(host.querySelector('[data-af-bank-request-sync]')).toBeNull();

      // 7. 403 hides preview, preserves role & lastConfirmedVersion, exposes access request.
      announced = ['2'];
      denyNextStage = true;
      host.querySelector<HTMLButtonElement>('[data-af-section="statements"]')!.click();
      await flush();
      const input2 = host.querySelector<HTMLInputElement>('[data-af-bank-file-input]')!;
      Object.defineProperty(input2, 'files', { value: [makeFile()], configurable: true });
      input2.dispatchEvent(new Event('change'));
      await flush();
      expect(host.querySelector('[data-af-bank-auth-denied]')).toBeTruthy();
      expect(host.querySelector('[data-af-bank-import-panel]')?.getAttribute('data-af-bank-role')).toBe('bank_treasury_operator');
      expect(host.querySelector('[data-af-bank-last-confirmed-version]')?.textContent).toContain('2');
      host.querySelector<HTMLButtonElement>('[data-af-bank-request-access]')!.click();
      await flush();
      expect(host.querySelector('[data-af-bank-access-requested]')).toBeTruthy();

      // 8. popstate restores safe bank route without sensitive URL params.
      denyNextStage = false;
      window.history.pushState({}, '', `/?section=statements&accountId=acc_s&intentKey=${committedIntentKey}&bankView=receipt&inn=7707083893`);
      window.dispatchEvent(new PopStateEvent('popstate'));
      await flush();
      expect(window.location.search).not.toContain('inn=');
      expect(host.querySelector('[data-af-bank-receipt]')).toBeTruthy();

      // 9. Org switch clears prior org bank state and URL parameters.
      orgIdRef.value = 'org_beta';
      await flush();
      expect(host.querySelector('[data-af-bank-receipt]')).toBeNull();
      expect(window.location.search).not.toContain(`intentKey=${committedIntentKey}`);
    } finally {
      app.unmount();
    }
  });

  it('B34B-FIX-02 & B34B-FIX-03: handles {data:null} without fake QUEUED and completes live requestSync without account20 in connections through AfPersonaShell', async () => {
    const orgIdRef = ref('org_alpha');
    let syncCalls = 0;
    let lastSyncAccount20 = '';
    let pollPhase: 'missing' | 'rejected' | 'parsed' = 'missing';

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
      async listConnections(): Promise<readonly BankAccountOption[]> {
        // Live GET /api/v1/bank/connections returns only { id, provider } -> empty accountId/account20.
        return [
          {
            connectionId: 'pay_conn_1',
            provider: 'tochka',
            accountId: '',
            account20: '',
            currency: RUB,
          },
        ];
      },
      async stageFile() {
        throw await HttpProblem.from(
          new Response(JSON.stringify({ code: 'aifina.transport.timeout', detail: 'Dropped before commit' }), {
            status: 504,
            headers: { 'content-type': 'application/json', 'x-request-id': 'req-precommit-504' },
          }),
        );
      },
      async requestSync(payload) {
        syncCalls++;
        lastSyncAccount20 = payload.account20;
        return { status: 'QUEUED', intentKey: payload.intentKey };
      },
      async acceptSelection() {
        throw new Error('unexpected accept');
      },
      async lookupByIntent(intentKey) {
        if (pollPhase === 'missing') {
          return null;
        }
        if (pollPhase === 'rejected') {
          return {
            contractVersion: '2',
            attemptId: 'att_sync_z111',
            intentKey,
            previewVersion: 0,
            state: 'REJECTED',
            sourceKind: 'API_POLL',
            stageStatus: 'STALE_CONNECTION_PERIOD_MISMATCH',
            connectionId: 'pay_conn_1',
            period: { start: '2026-12-21', end: '2026-12-21' },
            accounts: [],
            legacyFallbackUsed: false,
          };
        }
        return {
          contractVersion: '2',
          attemptId: 'att_sync_z111',
          intentKey,
          previewVersion: 1,
          state: 'PARSED',
          sourceKind: 'API_POLL',
          stageStatus: 'PARSED_AWAITING_REVIEW',
          connectionId: 'pay_conn_1',
          sourceSha256: SHA,
          period: { start: '2026-12-21', end: '2026-12-21' },
          legacyFallbackUsed: false,
          accounts: [
            {
              accountId: 'acc_s',
              account20: '40702810400000000001',
              unknownAccount: false,
              coverage: 'COMPLETE',
              totalsByCurrency: {
                RUB: {
                  newInflow: rub('0'),
                  newOutflow: rub('7000000'),
                  duplicateInflow: rub('0'),
                  duplicateOutflow: rub('0'),
                },
              },
              items: [
                {
                  lineIndex: 0,
                  disposition: 'NEW',
                  selected: false,
                  amount: rub('7000000'),
                },
              ],
            },
          ],
        };
      },
      async readReceipt() {
        return null;
      },
      async readUnprocessed(intentKey) {
        return { intentKey, previewVersion: 1, items: [], coverageOpen: false };
      },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp({
      render: () =>
        h(AfPersonaShell, {
          api: makeTransport(orgIdRef),
          orgId: orgIdRef.value,
          bankImportClient: bankClient,
        }),
    });
    app.mount(host);
    await flush();

    try {
      host.querySelector<HTMLButtonElement>('[data-af-section="statements"]')!.click();
      await flush();

      // Select live connection without account20.
      const sel = host.querySelector<HTMLSelectElement>('[data-af-bank-account-select]')!;
      sel.value = 'pay_conn_1';
      sel.dispatchEvent(new Event('change'));
      await flush();

      // B34B-FIX-02: drop before commit -> recoverByIntent gets null -> MUST NOT fabricate QUEUED.
      const input = host.querySelector<HTMLInputElement>('[data-af-bank-file-input]')!;
      Object.defineProperty(input, 'files', { value: [makeFile()], configurable: true });
      input.dispatchEvent(new Event('change'));
      await flush();
      expect(host.querySelector('[data-af-bank-pending-banner]')).toBeTruthy();

      host.querySelector<HTMLButtonElement>('[data-af-bank-recover-intent]')!.click();
      await flush();
      expect(host.querySelector('[data-af-bank-pending-banner]')).toBeNull();
      expect(host.querySelector('[data-af-bank-queued]')).toBeNull();
      expect(host.querySelector('[data-af-bank-error]')?.getAttribute('data-af-bank-error-code')).toBe('ATTEMPT_NOT_FOUND');

      // B34B-FIX-03: manual 20-digit account20 validation & requestSync flow.
      const accInput = host.querySelector<HTMLInputElement>('[data-af-bank-account20-input]')!;
      expect(accInput).toBeTruthy();

      // Empty account20 rejected without calling requestSync.
      host.querySelector<HTMLButtonElement>('[data-af-bank-request-sync]')!.click();
      await flush();
      expect(syncCalls).toBe(0);
      expect(host.querySelector('[data-af-bank-error]')?.getAttribute('data-af-bank-error-code')).toBe('MISSING_ACCOUNT_20');

      // Short/invalid account20 rejected without calling requestSync.
      accInput.value = '40702';
      accInput.dispatchEvent(new Event('input'));
      await flush();
      host.querySelector<HTMLButtonElement>('[data-af-bank-request-sync]')!.click();
      await flush();
      expect(syncCalls).toBe(0);
      expect(host.querySelector('[data-af-bank-error]')?.getAttribute('data-af-bank-error-code')).toBe('INVALID_ACCOUNT_20');

      // Valid 20-digit account20 succeeds -> QUEUED (not movement) and account20 NEVER enters URL.
      accInput.value = '40702810400000000001';
      accInput.dispatchEvent(new Event('input'));
      await flush();
      host.querySelector<HTMLButtonElement>('[data-af-bank-request-sync]')!.click();
      await flush();
      expect(syncCalls).toBe(1);
      expect(lastSyncAccount20).toBe('40702810400000000001');
      expect(host.querySelector('[data-af-bank-queued]')?.textContent).toContain('не движение');
      expect(window.location.search).not.toMatch(/account20|40702810400000000001/);

      // Z111: stale connection / wrong period rejected without movement or receipt.
      pollPhase = 'rejected';
      host.querySelector<HTMLButtonElement>('[data-af-bank-check-status]')!.click();
      await flush();
      expect(host.querySelector('[data-af-bank-attempt-rejected]')?.textContent).toContain('STALE_CONNECTION_PERIOD_MISMATCH');
      expect(host.querySelector('[data-af-bank-receipt]')).toBeNull();
      expect(host.querySelector('[data-af-bank-preview]')).toBeNull();

      // Z111: valid PARSED batch transitions to preview with version.
      pollPhase = 'parsed';
      host.querySelector<HTMLButtonElement>('[data-af-bank-check-status]')!.click();
      await flush();
      expect(host.querySelector('[data-af-bank-attempt-rejected]')).toBeNull();
      expect(host.querySelector('[data-af-bank-preview]')?.getAttribute('data-af-bank-preview-version')).toBe('1');
    } finally {
      app.unmount();
    }
  });

  it('Z208 treasury statements: empty prompt, 14000000 receipt recovery, duplicate bytes, held 7000001, back clears stale receipt, stale org error dropped, p8 revoke', async () => {
    const orgIdRef = ref('org_alpha');
    let currentAccounts: BankAccountOption[] = [];
    let stageMode: 'initial' | 'duplicate' | 'modified' | 'forbidden' = 'initial';
    let acceptCalls = 0;
    let committedKey = '';
    let dropAccept = true;
    const lateReceiptDeferred: { reject: ((err: unknown) => void) | null } = { reject: null };
    let lateLookup404 = false;

    const previewInitial = (intentKey: string): ImportAttemptView => ({
      contractVersion: '2',
      attemptId: 'att_z208_1',
      intentKey,
      previewVersion: 1,
      state: 'REVIEWED',
      sourceKind: 'FILE',
      connectionId: 'conn_1',
      sourceSha256: SHA,
      period: { start: '2026-12-21', end: '2026-12-21' },
      legacyFallbackUsed: false,
      accounts: [
        {
          accountId: 'acc_s',
          account20: '40702810400000000001',
          unknownAccount: false,
          coverage: 'COMPLETE',
          totalsByCurrency: {
            RUB: {
              newInflow: rub('0'),
              newOutflow: rub('14000000'),
              duplicateInflow: rub('0'),
              duplicateOutflow: rub('0'),
            },
          },
          items: [
            { lineIndex: 0, disposition: 'NEW', selected: false, amount: rub('7000000'), rawEntry: { externalEntryId: 'r', amount: { minor: '7000000', currency: 'RUB' }, isCredit: false } },
            { lineIndex: 1, disposition: 'NEW', selected: false, amount: rub('7000000'), rawEntry: { externalEntryId: 'u', amount: { minor: '7000000', currency: 'RUB' }, isCredit: false } },
          ],
        },
      ],
    });

    const previewDuplicate = (intentKey: string): ImportAttemptView => ({
      contractVersion: '2',
      attemptId: 'att_z208_dup',
      intentKey,
      previewVersion: 2,
      state: 'PARSED',
      sourceKind: 'FILE',
      connectionId: 'conn_1',
      sourceSha256: SHA,
      period: { start: '2026-12-21', end: '2026-12-21' },
      legacyFallbackUsed: false,
      accounts: [
        {
          accountId: 'acc_s',
          account20: '40702810400000000001',
          unknownAccount: false,
          coverage: 'COMPLETE',
          totalsByCurrency: {
            RUB: {
              newInflow: rub('0'),
              newOutflow: rub('0'),
              duplicateInflow: rub('0'),
              duplicateOutflow: rub('14000000'),
            },
          },
          items: [
            { lineIndex: 0, disposition: 'DUPLICATE', selected: false, amount: rub('7000000'), reasonCode: 'EXACT_DUPLICATE' },
            { lineIndex: 1, disposition: 'DUPLICATE', selected: false, amount: rub('7000000'), reasonCode: 'EXACT_DUPLICATE' },
          ],
        },
      ],
    });

    const previewModified = (intentKey: string): ImportAttemptView => ({
      contractVersion: '2',
      attemptId: 'att_z208_mod',
      intentKey,
      previewVersion: 3,
      state: 'PARSED',
      sourceKind: 'FILE',
      connectionId: 'conn_1',
      sourceSha256: 'd'.repeat(64),
      period: { start: '2026-12-21', end: '2026-12-21' },
      legacyFallbackUsed: false,
      lineErrors: [{ lineIndex: 0, reasonCode: 'AMOUNT_MISMATCH', detail: '7000001 != 7000000' }],
      accounts: [
        {
          accountId: 'acc_s',
          account20: '40702810400000000001',
          unknownAccount: false,
          coverage: 'PARTIAL',
          totalsByCurrency: {},
          items: [
            { lineIndex: 0, disposition: 'PENDING_REVIEW', selected: false, amount: rub('7000001'), reasonCode: 'AMOUNT_MISMATCH' },
          ],
        },
      ],
    });

    const receiptFor = (intentKey: string): AcceptanceReceiptView => ({
      contractVersion: '2',
      receiptId: 'rcp_z208_1',
      intentKey,
      accountId: 'acc_s',
      previewVersion: 1,
      lastConfirmedVersion: 2,
      addedCount: 2,
      duplicateCount: 0,
      pendingCount: 0,
      rejectedCount: 0,
      addedIds: ['tx_r', 'tx_u'],
      duplicateIds: [],
      documentLinks: { tx_r: 'doc_r', tx_u: 'doc_u' },
      unknownAccounts: [],
      coverageOpen: false,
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
        if (stageMode === 'forbidden') {
          throw await HttpProblem.from(
            new Response(JSON.stringify({ code: 'aifina.auth.permission_denied', detail: 'revoked p8' }), {
              status: 403,
              headers: { 'content-type': 'application/problem+json', 'x-request-id': 'req-p8-403' },
            }),
          );
        }
        if (stageMode === 'duplicate') return previewDuplicate(payload.intentKey);
        if (stageMode === 'modified') return previewModified(payload.intentKey);
        return previewInitial(payload.intentKey);
      },
      async requestSync(payload) {
        return { status: 'QUEUED', intentKey: payload.intentKey };
      },
      async acceptSelection(payload) {
        acceptCalls += 1;
        committedKey = payload.intentKey;
        if (dropAccept) {
          dropAccept = false;
          throw await HttpProblem.from(
            new Response(JSON.stringify({ code: 'aifina.transport.timeout', detail: 'dropped' }), {
              status: 504,
              headers: { 'content-type': 'application/problem+json', 'x-request-id': 'req-z208-504' },
            }),
          );
        }
        return receiptFor(payload.intentKey);
      },
      async lookupByIntent(intentKey) {
        if (lateLookup404) {
          throw await HttpProblem.from(
            new Response(JSON.stringify({ code: 'aifina.bank.not_found', detail: 'missing' }), {
              status: 404,
              headers: { 'content-type': 'application/problem+json' },
            }),
          );
        }
        return intentKey === committedKey ? { ...previewInitial(intentKey), state: 'PARSED' } : null;
      },
      async readReceipt(intentKey) {
        if (lateLookup404) {
          return await new Promise<AcceptanceReceiptView | null>((_resolve, reject) => {
            lateReceiptDeferred.reject = reject;
          });
        }
        return intentKey === committedKey ? receiptFor(intentKey) : null;
      },
      async readUnprocessed(intentKey) {
        return { intentKey, previewVersion: 1, items: [], coverageOpen: false };
      },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp({
      render: () =>
        h(AfPersonaShell, {
          api: makeTransport(orgIdRef),
          orgId: orgIdRef.value,
          bankImportClient: bankClient,
        }),
    });
    app.mount(host);
    await flush();

    try {
      // 1. Empty state shows «Выбрать счёт и файл» and «Загрузить выписку».
      host.querySelector<HTMLButtonElement>('[data-af-section="statements"]')!.click();
      await flush();
      expect(host.querySelector('[data-af-bank-empty-state]')?.textContent).toContain('Выбрать счёт и файл');
      expect(host.querySelector('[data-af-bank-upload-file]')?.textContent).toContain('Загрузить выписку');

      // 2. Load account S, preview R+U (14000000 RUB, 0 accepts).
      currentAccounts = [
        { connectionId: 'conn_1', provider: 'tochka', accountId: 'acc_s', account20: '40702810400000000001', currency: RUB },
      ];
      host.querySelector<HTMLButtonElement>('[data-af-section="statements"]')!.click();
      await flush();
      const sel = host.querySelector<HTMLSelectElement>('[data-af-bank-account-select]')!;
      sel.value = 'acc_s';
      sel.dispatchEvent(new Event('change'));
      await flush();

      const input = host.querySelector<HTMLInputElement>('[data-af-bank-file-input]')!;
      Object.defineProperty(input, 'files', { value: [makeFile('s.txt')], configurable: true });
      input.dispatchEvent(new Event('change'));
      await flush();
      expect(acceptCalls).toBe(0);
      expect(host.querySelector('[data-af-bank-preview]')).toBeTruthy();

      // 3. Accept R & U -> 504 drop -> recover receipt (1 receipt, 2 added, 0 duplicate accept).
      host.querySelector<HTMLInputElement>('[data-af-bank-select-line="0"]')!.click();
      host.querySelector<HTMLInputElement>('[data-af-bank-select-line="1"]')!.click();
      await flush();
      host.querySelector<HTMLButtonElement>('[data-af-bank-accept-selected]')!.click();
      await flush();
      expect(acceptCalls).toBe(1);
      expect(host.querySelector('[data-af-bank-pending-banner]')).toBeTruthy();
      host.querySelector<HTMLButtonElement>('[data-af-bank-recover-intent]')!.click();
      await flush();
      expect(host.querySelector('[data-af-bank-receipt]')?.getAttribute('data-af-bank-receipt-id')).toBe('rcp_z208_1');
      expect(host.querySelector('[data-af-bank-receipt-summary]')?.textContent).toContain('Добавлено: 2');
      expect(acceptCalls).toBe(1);

      // 4. Back (popstate) to /?section=statements clears stale receipt.
      window.history.pushState({}, '', '/?section=statements');
      window.dispatchEvent(new PopStateEvent('popstate'));
      await flush();
      expect(host.querySelector('[data-af-bank-receipt]')).toBeNull();
      expect(host.querySelector('[data-af-bank-preview]')).toBeNull();

      // 5. Re-upload same bytes -> 2 duplicates, 0 added, no checkboxes.
      stageMode = 'duplicate';
      input.dispatchEvent(new Event('change'));
      await flush();
      expect(host.querySelector('[data-af-bank-group-counts]')?.textContent).toContain('Новые: 0 · Повтор: 2');
      expect(host.querySelectorAll('[data-af-bank-select-line]').length).toBe(0);

      // 6. Modified r = 7000001 -> held (PENDING_REVIEW / AMOUNT_MISMATCH), no checkbox to accept.
      stageMode = 'modified';
      input.dispatchEvent(new Event('change'));
      await flush();
      expect(host.querySelector('[data-af-bank-line-error="0"]')?.textContent).toContain('AMOUNT_MISMATCH');
      expect(host.querySelector('[data-af-bank-line="0"]')?.getAttribute('data-af-bank-disposition')).toBe('PENDING_REVIEW');
      expect(host.querySelector('[data-af-bank-select-line="0"]')).toBeNull();

      // 7. Late 404 -> readReceipt error from org_alpha after switch to org_beta is dropped.
      lateLookup404 = true;
      window.history.pushState({}, '', '/?section=statements&intentKey=stale-alpha&bankView=receipt');
      window.dispatchEvent(new PopStateEvent('popstate'));
      await flush();
      orgIdRef.value = 'org_beta';
      await flush();
      const lateErr = await HttpProblem.from(
        new Response(JSON.stringify({ code: 'aifina.transport.unavailable', detail: 'late alpha 503' }), {
          status: 503,
          headers: { 'content-type': 'application/problem+json' },
        }),
      );
      lateReceiptDeferred.reject?.(lateErr);
      await flush();
      expect(host.querySelector('[data-af-bank-error]')).toBeNull();
      expect(host.querySelector('[data-af-bank-receipt]')).toBeNull();

      // 8. p8 revocation (403) clears preview/receipt and preserves role.
      lateLookup404 = false;
      stageMode = 'forbidden';
      host.querySelector<HTMLButtonElement>('[data-af-section="statements"]')!.click();
      await flush();
      const sel2 = host.querySelector<HTMLSelectElement>('[data-af-bank-account-select]')!;
      sel2.value = 'acc_s';
      sel2.dispatchEvent(new Event('change'));
      await flush();
      const input2 = host.querySelector<HTMLInputElement>('[data-af-bank-file-input]')!;
      Object.defineProperty(input2, 'files', { value: [makeFile('s.txt')], configurable: true });
      input2.dispatchEvent(new Event('change'));
      await flush();
      expect(host.querySelector('[data-af-bank-auth-denied]')).toBeTruthy();
      expect(host.querySelector('[data-af-bank-preview]')).toBeNull();
      expect(host.querySelector('[data-af-bank-receipt]')).toBeNull();
      expect(host.querySelector('[data-af-bank-import-panel]')?.getAttribute('data-af-bank-role')).toBe('bank_treasury_operator');
    } finally {
      app.unmount();
    }
  });
});
