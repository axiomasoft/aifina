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
          return { ...previewFor(intentKey), state: 'ACCEPTED' };
        }
        return previewFor(intentKey);
      },
      async readReceipt(intentKey) {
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

      // Network restores -> recover via intentKey -> receipt + unprocessed report.
      failNextLookup = false;
      host.querySelector<HTMLButtonElement>('[data-af-bank-recover-intent]')!.click();
      await flush();
      const recoverySeconds = Number(((performance.now() - recoveryStart) / 1000).toFixed(4));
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
});
