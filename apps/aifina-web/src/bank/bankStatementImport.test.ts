// @vitest-environment happy-dom
import { createApp, h, nextTick, reactive, ref, shallowRef } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { AfBankStatementImportPanel } from './AfBankStatementImportPanel';
import {
  buildAcceptSelectionPayload,
  createBankImportSessionStore,
  httpBankStatementImportClient,
  parseImportAttempt,
  readBankImportRoute,
  writeBankImportRoute,
  type AcceptanceReceiptView,
  type ImportAttemptView,
  type UnprocessedReportView,
} from './bankStatementImport';
import { HttpProblem } from '../transport/http';
import type { CurrencyCode, MoneyDto } from '../transport/apiClient';

const RUB = 'RUB' as CurrencyCode;
const rub = (minor: string): MoneyDto => ({ minor: minor as MoneyDto['minor'], currency: RUB });
const SHA_A = 'a'.repeat(64);
const SHA_B = 'b'.repeat(64);

function mountImportPanel(opts: {
  attempt?: ImportAttemptView | null;
  receipt?: AcceptanceReceiptView | null;
  unprocessed?: UnprocessedReportView | null;
  authDenied?: boolean;
  allowNewSubmission?: boolean;
  errorCode?: string;
  errorMessage?: string;
  onAcceptSelected?: () => void;
  onCancelPreview?: () => void;
  onRecoverByIntent?: (key: string) => void;
  onUploadFile?: () => void;
  onRequestSync?: () => void;
  onOpenUnprocessed?: () => void;
  onRequestAccess?: () => void;
}) {
  const host = document.createElement('div');
  document.body.append(host);
  const session = reactive(createBankImportSessionStore('bank_treasury_operator'));
  const attemptRef = shallowRef<ImportAttemptView | null>(opts.attempt ?? null);
  const receiptRef = shallowRef<AcceptanceReceiptView | null>(opts.receipt ?? null);
  const unprocessedRef = shallowRef<UnprocessedReportView | null>(opts.unprocessed ?? null);
  const authDeniedRef = ref(opts.authDenied ?? false);
  const allowNewRef = ref(opts.allowNewSubmission ?? true);
  const errCodeRef = ref(opts.errorCode ?? '');
  const errMsgRef = ref(opts.errorMessage ?? '');

  const app = createApp({
    render: () =>
      h(AfBankStatementImportPanel, {
        session,
        attempt: attemptRef.value,
        receipt: receiptRef.value,
        unprocessed: unprocessedRef.value,
        authDenied: authDeniedRef.value,
        allowNewSubmission: allowNewRef.value,
        errorCode: errCodeRef.value,
        errorMessage: errMsgRef.value,
        onToggleLine: (idx: number) => {
          const i = session.selectedIndices.indexOf(idx);
          if (i >= 0) session.selectedIndices.splice(i, 1);
          else session.selectedIndices.push(idx);
        },
        ...(opts.onAcceptSelected ? { onAcceptSelected: opts.onAcceptSelected } : {}),
        ...(opts.onCancelPreview ? { onCancelPreview: opts.onCancelPreview } : {}),
        ...(opts.onRecoverByIntent ? { onRecoverByIntent: opts.onRecoverByIntent } : {}),
        ...(opts.onUploadFile ? { onUploadFile: opts.onUploadFile } : {}),
        ...(opts.onRequestSync ? { onRequestSync: opts.onRequestSync } : {}),
        ...(opts.onOpenUnprocessed ? { onOpenUnprocessed: opts.onOpenUnprocessed } : {}),
        ...(opts.onRequestAccess ? { onRequestAccess: opts.onRequestAccess } : {}),
      }),
  });
  app.mount(host);
  return { host, app, session, attemptRef, receiptRef, unprocessedRef, authDeniedRef, allowNewRef, errCodeRef, errMsgRef };
}

function jsonResp(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  });
}

afterEach(() => {
  document.body.innerHTML = '';
  window.history.replaceState(null, '', '/');
  vi.restoreAllMocks();
});

describe('B34b Vue interactive bank statement import (Z108, Z109, Z110, Z111, Z117, Z119)', () => {
  it('Z108: distinguishes ZERO_LENGTH, CONFIRMED_EMPTY_DAY (42000000->42000000), MISSING_EVIDENCE, and 403 preserving role', async () => {
    const emptyBase: ImportAttemptView = {
      contractVersion: '2',
      attemptId: 'att_z108',
      intentKey: 'ik_z108',
      previewVersion: 1,
      state: 'REVIEWED',
      sourceKind: 'FILE',
      period: { start: '2026-12-21', end: '2026-12-21' },
      legacyFallbackUsed: false,
      accounts: [
        {
          accountId: 'acc_s',
          account20: '40702810400000000001',
          unknownAccount: false,
          coverage: 'ZERO_LENGTH',
          totalsByCurrency: {},
          items: [],
        },
      ],
    };
    const requested: string[] = [];
    const { host, app, session, attemptRef, authDeniedRef } = mountImportPanel({
      attempt: emptyBase,
      onAcceptSelected: () => {},
      onRequestAccess: () => requested.push('access'),
    });
    try {
      session.lastConfirmedVersion = 'v3';
      await nextTick();
      expect(host.querySelector('[data-af-bank-coverage-status]')?.textContent).toContain('ZERO_LENGTH');
      expect(host.querySelector('[data-af-bank-accept-selected]')).toBeNull();

      attemptRef.value = {
        ...emptyBase,
        accounts: [
          {
            ...emptyBase.accounts[0]!,
            coverage: 'CONFIRMED_EMPTY_DAY',
            openingBalance: rub('42000000'),
            closingBalance: rub('42000000'),
            previousDate: '2026-12-20',
          },
        ],
      };
      await nextTick();
      expect(host.querySelector('[data-af-bank-balance-pair]')?.textContent).toContain('420\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-bank-balance-pair]')?.textContent).toContain('2026-12-20');
      expect(host.querySelector('[data-af-bank-accept-selected]')).toBeTruthy();

      attemptRef.value = {
        ...emptyBase,
        accounts: [{ ...emptyBase.accounts[0]!, coverage: 'MISSING_EVIDENCE' }],
      };
      await nextTick();
      expect(host.querySelector('[data-af-bank-accept-selected]')).toBeNull();

      authDeniedRef.value = true;
      await nextTick();
      expect(host.querySelector('[data-af-bank-preview]')).toBeNull();
      expect(host.querySelector('[data-af-bank-support-contact]')).toBeTruthy();
      expect(host.querySelector('[data-af-bank-last-confirmed-version]')?.textContent).toContain('v3');
      expect(host.querySelector('[data-af-bank-import-panel]')?.getAttribute('data-af-bank-role')).toBe('bank_treasury_operator');
      host.querySelector<HTMLButtonElement>('[data-af-bank-request-access]')!.click();
      expect(requested).toEqual(['access']);
    } finally {
      app.unmount();
    }
  });

  it('Z109 & Z117: isolates unknown account X, renders lineErrors, cancels with focus return, and shows unprocessed report', async () => {
    let acceptCalls = 0;
    const preview: ImportAttemptView = {
      contractVersion: '2',
      attemptId: 'att_z117',
      intentKey: 'ik_z117',
      previewVersion: 2,
      state: 'REVIEWED',
      sourceKind: 'FILE',
      period: { start: '2026-12-21', end: '2026-12-21' },
      legacyFallbackUsed: false,
      lineErrors: [{ lineIndex: 5, reasonCode: 'INVALID_DATE', detail: 'bad booking date' }],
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
              duplicateOutflow: rub('7000000'),
            },
          },
          items: [
            { lineIndex: 0, disposition: 'NEW', selected: true, amount: rub('7000000') },
            { lineIndex: 1, disposition: 'NEW', selected: true, amount: rub('7000000') },
            { lineIndex: 2, disposition: 'DUPLICATE', selected: false },
            { lineIndex: 3, disposition: 'PENDING_REVIEW', selected: false, reasonCode: 'AMBIGUOUS_MATCH' },
            { lineIndex: 4, disposition: 'PENDING_REVIEW', selected: false, reasonCode: 'MISSING_CATEGORY' },
            { lineIndex: 5, disposition: 'REJECTED', selected: false, reasonCode: 'INVALID_DATE' },
          ],
        },
        {
          accountId: null,
          account20: '40702810499999999999',
          unknownAccount: true,
          coverage: 'MISSING_EVIDENCE',
          totalsByCurrency: {},
          items: [],
        },
      ],
    };

    const { host, app, session, attemptRef, receiptRef, unprocessedRef } = mountImportPanel({
      attempt: preview,
      onUploadFile: () => {},
      onAcceptSelected: () => { acceptCalls++; },
      onCancelPreview: () => { attemptRef.value = null; },
      onOpenUnprocessed: () => {
        unprocessedRef.value = {
          intentKey: 'ik_z117',
          accountId: 'acc_s',
          previewVersion: 2,
          coverageOpen: true,
          items: [
            { lineIndex: 3, disposition: 'PENDING_REVIEW', reasonCode: 'AMBIGUOUS_MATCH', availableAction: 'confirm_match' },
            { lineIndex: 4, disposition: 'PENDING_REVIEW', reasonCode: 'MISSING_CATEGORY', availableAction: 'assign_category' },
            { lineIndex: 5, disposition: 'REJECTED', reasonCode: 'INVALID_DATE', availableAction: 'fix_source' },
          ],
        };
      },
    });
    try {
      expect(host.querySelector('[data-af-bank-line-error="5"]')?.textContent).toContain('INVALID_DATE');
      expect(host.querySelector('[data-af-bank-group-counts]')?.textContent).toContain('Новые: 2 · Повтор: 1 · Ожидают: 2 · Отклонены: 1');
      expect(host.querySelector('[data-af-bank-currency-total="RUB"]')?.textContent).toContain('140\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-bank-unknown-account="true"]')).toBeTruthy();

      host.querySelector<HTMLInputElement>('[data-af-bank-select-line="0"]')!.click();
      host.querySelector<HTMLInputElement>('[data-af-bank-select-line="1"]')!.click();
      await nextTick();
      expect(session.selectedIndices).toEqual([0, 1]);

      host.querySelector<HTMLButtonElement>('[data-af-bank-cancel-preview]')!.click();
      await nextTick();
      expect(acceptCalls).toBe(0);
      expect(host.querySelector('[data-af-bank-preview]')).toBeNull();
      expect(document.activeElement).toBe(host.querySelector('[data-af-bank-upload-file]'));

      receiptRef.value = {
        contractVersion: '2',
        receiptId: 'rcp_z117',
        intentKey: 'ik_z117',
        accountId: 'acc_s',
        previewVersion: 2,
        lastConfirmedVersion: 2,
        addedCount: 2,
        duplicateCount: 1,
        pendingCount: 2,
        rejectedCount: 1,
        addedIds: ['tx_r', 'tx_u'],
        duplicateIds: ['tx_d'],
        documentLinks: { tx_r: 'doc_r_rent' },
        unknownAccounts: ['40702810499999999999'],
        coverageOpen: true,
        replayed: false,
      };
      await nextTick();
      expect(host.querySelector('[data-af-bank-receipt-summary]')?.textContent).toContain('Добавлено: 2, повтор: 1, ожидают: 2, отклонена: 1');
      expect(host.querySelector('[data-af-bank-doc-link="tx_r"]')?.textContent).toContain('doc_r_rent');
      expect(host.querySelector('[data-af-bank-coverage-open]')).toBeTruthy();

      host.querySelector<HTMLButtonElement>('[data-af-bank-open-unprocessed]')!.click();
      await nextTick();
      expect(host.querySelectorAll('[data-af-bank-unprocessed-item]').length).toBe(3);
      expect(host.querySelector('[data-af-bank-unprocessed-item="3"]')?.textContent).toContain('confirm_match');
    } finally {
      app.unmount();
    }
  });

  it('matches live attempts.rs wire contract: no duplicate IDs in body, unwraps { data }, hydrates rawBatches, reads pendingReviewCount & availableAction', async () => {
    window.history.replaceState(
      null,
      '',
      '/?section=statements&fileBase64=SECRET&account20=40702810400000000001&inn=7707083893&amount=7000000',
    );
    writeBankImportRoute({ section: 'statements', accountId: 'acc_s', intentKey: 'ik_1', view: 'preview' });
    expect(window.location.search).not.toMatch(/fileBase64|account20|inn=|amount=/);
    expect(readBankImportRoute()).toEqual({
      section: 'statements',
      accountId: 'acc_s',
      intentKey: 'ik_1',
      view: 'preview',
    });

    const rawEntryR = {
      externalEntryId: 'ext-r-1',
      bookingDate: '2026-12-21',
      amount: { minor: '7000000', currency: 'RUB' },
      isCredit: false,
      purpose: 'Rent payment R',
      status: 'POSTED_SETTLED',
      sbpTrxId: 'A2000000000000000000000000000001',
    };
    const rawEntryU = {
      externalEntryId: 'ext-u-2',
      bookingDate: '2026-12-21',
      amount: { minor: '7000000', currency: 'RUB' },
      isCredit: false,
      purpose: 'Service U',
      status: 'POSTED_SETTLED',
      sbpTrxId: 'A2000000000000000000000000000002',
    };
    const rawEntryBad = {
      externalEntryId: 'ext-bad',
      bookingDate: '2026-12-21',
      amount: { minor: '-1', currency: 'RUB' },
      isCredit: false,
      purpose: 'Bad line',
      status: 'POSTED_SETTLED',
    };

    const calls: Array<{ url: string; method: string; headers: Headers; body: string }> = [];
    vi.spyOn(globalThis, 'fetch').mockImplementation(async (input, init) => {
      const url = String(input);
      const method = (init?.method ?? 'GET').toUpperCase();
      const headers = new Headers(init?.headers);
      const body = typeof init?.body === 'string' ? init.body : '';
      calls.push({ url, method, headers, body });

      if (url.endsWith('/api/v2/bank/statements/capabilities')) {
        return jsonResp({
          coreVersion: '0.1.0',
          channel: 'WEB_OPEN_API',
          contractVersion: '2',
          announcedVersions: ['2'],
          lastConfirmedVersion: '2',
          bankWorkerAvailable: true,
          fallbackToLegacy: false,
        });
      }
      if (url.endsWith('/api/v1/bank/connections')) {
        return jsonResp({ data: [{ id: 'pay_conn_1', provider: 'tochka' }] });
      }
      if (url.endsWith('/api/v2/bank/statements/attempts/stage-file')) {
        // Live stage-file returns ImportAttemptView inside { data } WITHOUT rawBatches/sourceSha256/connectionId.
        return jsonResp({
          data: {
            contractVersion: '2',
            attemptId: 'att_stage_1',
            intentKey: 'ik_stage_1',
            previewVersion: 1,
            state: 'REVIEWED',
            sourceKind: 'FILE',
            period: { start: '2026-12-21', end: '2026-12-21' },
            legacyFallbackUsed: false,
            accounts: [
              {
                accountId: 'acc_s',
                account20: '40702810400000000001',
                unknownAccount: false,
                coverage: 'PARTIAL',
                totalsByCurrency: {
                  RUB: {
                    newInflow: { minor: '0', currency: 'RUB' },
                    newOutflow: { minor: '14000000', currency: 'RUB' },
                    duplicateInflow: { minor: '0', currency: 'RUB' },
                    duplicateOutflow: { minor: '0', currency: 'RUB' },
                  },
                },
                items: [
                  { lineIndex: 0, disposition: 'NEW', selected: false },
                  { lineIndex: 1, disposition: 'NEW', selected: false },
                  { lineIndex: 2, disposition: 'REJECTED', selected: false, reasonCode: 'INVALID_AMOUNT' },
                ],
              },
            ],
          },
        });
      }
      if (url.includes('/api/v2/bank/statements/attempts/by-intent/ik_stage_1')) {
        return jsonResp({
          data: {
            aggregateId: 'att_stage_1',
            connectionId: 'pay_conn_1',
            intentKey: 'ik_stage_1',
            mode: 'FILE_STAGE',
            status: 'REVIEWED',
            sourceSha256: SHA_A,
            rawBatches: [{ account20: '40702810400000000001', entries: [rawEntryR, rawEntryU, rawEntryBad] }],
            lineErrors: [{ lineIndex: 2, reasonCode: 'INVALID_AMOUNT', detail: 'negative minor' }],
            attempt: {
              contractVersion: '2',
              attemptId: 'att_stage_1',
              intentKey: 'ik_stage_1',
              previewVersion: 1,
              state: 'REVIEWED',
              sourceKind: 'FILE',
              period: { start: '2026-12-21', end: '2026-12-21' },
              legacyFallbackUsed: false,
              accounts: [
                {
                  accountId: 'acc_s',
                  account20: '40702810400000000001',
                  unknownAccount: false,
                  coverage: 'PARTIAL',
                  totalsByCurrency: {
                    RUB: {
                      newInflow: { minor: '0', currency: 'RUB' },
                      newOutflow: { minor: '14000000', currency: 'RUB' },
                      duplicateInflow: { minor: '0', currency: 'RUB' },
                      duplicateOutflow: { minor: '0', currency: 'RUB' },
                    },
                  },
                  items: [
                    { lineIndex: 0, disposition: 'NEW', selected: false },
                    { lineIndex: 1, disposition: 'NEW', selected: false },
                    { lineIndex: 2, disposition: 'REJECTED', selected: false, reasonCode: 'INVALID_AMOUNT' },
                  ],
                },
              ],
            },
          },
        });
      }
      if (url.includes('/statements/attempts/sync')) {
        const parsed = JSON.parse(body) as Record<string, unknown>;
        // Negative check matching attempts.rs bind_path: connectionId in body MUST cause 422!
        if ('connectionId' in parsed) {
          return jsonResp({ code: 'aifina.validation.invalid_payload', detail: 'bank resource ID supplied twice' }, 422);
        }
        return jsonResp({ data: { status: 'QUEUED' } }, 202);
      }
      if (url.includes('/accept')) {
        const parsed = JSON.parse(body) as Record<string, unknown>;
        // Negative check matching attempts.rs bind_path_str: intentKey in body MUST cause 422!
        if ('intentKey' in parsed) {
          return jsonResp({ code: 'aifina.validation.invalid_payload', detail: 'bank resource ID supplied twice' }, 422);
        }
        expect(parsed['isPartialSource']).toBe(true);
        expect(parsed['acceptEnabled']).toBe(true);
        expect((parsed['lineReasons'] as Record<string, string>)['2']).toBe('REJECTED:INVALID_AMOUNT');
        return jsonResp({
          data: {
            contractVersion: '2',
            receiptId: 'rcp_live_1',
            intentKey: 'ik_stage_1',
            accountId: 'acc_s',
            previewVersion: 1,
            lastConfirmedVersion: 2,
            addedIds: ['tx_r', 'tx_u'],
            duplicateIds: [],
            documentLinks: { tx_r: 'doc_r_rent' },
            report: {
              addedCount: 2,
              duplicateCount: 0,
              pendingReviewCount: 2,
              rejectedCount: 1,
              unselectedNewCount: 0,
              coverage: 'PARTIAL',
              disputedDaysOpen: true,
              unprocessed: [],
            },
            totalsByCurrency: {
              RUB: {
                currency: 'RUB',
                newInflowMinor: '0',
                newOutflowMinor: '14000000',
                duplicateInflowMinor: '0',
                duplicateOutflowMinor: '0',
              },
            },
            unknownAccounts: [],
            replayed: false,
          },
        });
      }
      if (url.includes('/receipt')) {
        return jsonResp({
          data: {
            contractVersion: '2',
            receiptId: 'rcp_live_1',
            intentKey: 'ik_stage_1',
            accountId: 'acc_s',
            previewVersion: 1,
            lastConfirmedVersion: 2,
            addedIds: ['tx_r', 'tx_u'],
            duplicateIds: [],
            report: { addedCount: 2, duplicateCount: 0, pendingReviewCount: 2, rejectedCount: 1, disputedDaysOpen: true },
            replayed: true,
          },
        });
      }
      if (url.includes('/unprocessed')) {
        return jsonResp({
          data: {
            version: 2,
            lastConfirmedVersion: 2,
            totalMatching: 1,
            hasMore: false,
            items: [{ lineIndex: 2, disposition: 'REJECTED', reasonCode: 'INVALID_AMOUNT', availableAction: 'fix_source' }],
          },
        });
      }
      return jsonResp({ error: 'unexpected route', url }, 404);
    });

    const caps = await httpBankStatementImportClient.capabilities();
    expect(caps.channel).toBe('WEB_OPEN_API');
    expect(caps.announcedVersions).toEqual(['2']);
    expect(caps.fallbackToLegacy).toBe(false);

    const conns = await httpBankStatementImportClient.listConnections!();
    expect(conns).toEqual([
      { connectionId: 'pay_conn_1', provider: 'tochka', accountId: '', account20: '', currency: 'RUB' },
    ]);

    const staged = await httpBankStatementImportClient.stageFile(
      {
        connectionId: 'pay_conn_1',
        format: 'CLIENT_BANK',
        period: { start: '2026-12-21', end: '2026-12-21' },
        fileBase64: btoa('stub'),
        intentKey: 'ik_stage_1',
      },
      'ik_stage_1',
      { orgId: 'org_a' },
    );
    expect(staged.sourceSha256).toBe(SHA_A);
    expect(staged.connectionId).toBe('pay_conn_1');
    expect(staged.lineErrors?.[0]?.reasonCode).toBe('INVALID_AMOUNT');
    expect(staged.accounts[0]?.items[0]?.rawEntry?.['externalEntryId']).toBe('ext-r-1');
    expect(calls.find(c => c.url.includes('stage-file'))?.headers.get('X-Aifina-Org-Id')).toBe('org_a');

    const queued = await httpBankStatementImportClient.requestSync(
      {
        connectionId: 'pay_conn_1',
        account20: '40702810400000000001',
        period: { start: '2026-12-21', end: '2026-12-21' },
        intentKey: 'ik_sync_9',
      },
      'idem_sync_9',
    );
    expect(queued).toEqual({ status: 'QUEUED', intentKey: 'ik_sync_9' });
    const syncCall = calls.find(c => c.url.includes('/statements/attempts/sync'))!;
    expect(syncCall.headers.get('Idempotency-Key')).toBe('idem_sync_9');
    expect(JSON.parse(syncCall.body)).not.toHaveProperty('connectionId');

    const acceptPayload = buildAcceptSelectionPayload(staged, [0, 1], { acceptedAtMs: 1766275200000 });
    const receipt = await httpBankStatementImportClient.acceptSelection(acceptPayload, 'ik_stage_1');
    expect(receipt.receiptId).toBe('rcp_live_1');
    expect(receipt.addedCount).toBe(2);
    expect(receipt.pendingCount).toBe(2);
    expect(receipt.rejectedCount).toBe(1);
    expect(receipt.coverageOpen).toBe(true);
    expect(receipt.totalsByCurrency?.['RUB']?.newOutflow).toEqual(rub('14000000'));
    const acceptCall = calls.find(c => c.url.includes('/accept'))!;
    expect(JSON.parse(acceptCall.body)).not.toHaveProperty('intentKey');

    const reRead = await httpBankStatementImportClient.readReceipt('ik_stage_1');
    expect(reRead?.replayed).toBe(true);
    expect(reRead?.pendingCount).toBe(2);

    const unproc = await httpBankStatementImportClient.readUnprocessed('ik_stage_1');
    expect(unproc.items).toEqual([
      { lineIndex: 2, disposition: 'REJECTED', reasonCode: 'INVALID_AMOUNT', availableAction: 'fix_source' },
    ]);
  });

  it('Z110, Z111, Z119: verifies duplicate replay with new key, stale/foreign-period rejection, and 409/422 conflict handling', async () => {
    // Z110: replay same bytes with a NEW intentKey returns 2 duplicate, 0 added, doc link preserved.
    vi.spyOn(globalThis, 'fetch').mockImplementation(async (input) => {
      const url = String(input);
      if (url.includes('/by-intent/ik_sync_z111')) {
        return jsonResp({
          data: {
            status: 'REJECTED',
            stageStatus: 'STALE_CONNECTION_PERIOD_MISMATCH',
            attempt: {
              contractVersion: '2',
              attemptId: 'att_z111',
              intentKey: 'ik_sync_z111',
              previewVersion: 0,
              state: 'REJECTED',
              sourceKind: 'API_POLL',
              period: { start: '2026-12-21', end: '2026-12-21' },
              accounts: [],
              legacyFallbackUsed: false,
            },
          },
        });
      }
      if (url.includes('/ik_z110_replay/accept')) {
        return jsonResp({
          data: {
            contractVersion: '2',
            receiptId: 'rcp_z110_replay',
            intentKey: 'ik_z110_replay',
            accountId: 'acc_s',
            previewVersion: 2,
            lastConfirmedVersion: 2,
            addedIds: [],
            duplicateIds: ['tx_r', 'tx_u'],
            documentLinks: { tx_r: 'doc_r_rent' },
            report: { addedCount: 0, duplicateCount: 2, pendingReviewCount: 0, rejectedCount: 0, disputedDaysOpen: false },
            replayed: false,
          },
        });
      }
      if (url.includes('/ik_z119_stale/accept')) {
        return jsonResp({ code: 'aifina.bank.stale_preview', detail: 'preview version changed' }, 409);
      }
      if (url.includes('/ik_z119_mismatch/accept')) {
        return jsonResp({ code: 'aifina.idempotency.fingerprint_mismatch', detail: 'payload mismatch' }, 422);
      }
      return jsonResp({ data: null }, 404);
    });

    // Z110 replay bytes with new key.
    const replayReceipt = await httpBankStatementImportClient.acceptSelection(
      {
        intentKey: 'ik_z110_replay',
        connectionId: 'pay_conn_1',
        accountId: 'acc_s',
        period: { start: '2026-12-21', end: '2026-12-21' },
        sourceSha256: SHA_B,
        expectedPreviewVersion: 2,
        isPartialSource: false,
        entries: [],
        selectedIndices: [],
        lineReasons: {},
        unknownAccounts: [],
        requestedCoverage: 'COMPLETE',
      },
      'ik_z110_replay',
    );
    expect(replayReceipt.addedCount).toBe(0);
    expect(replayReceipt.duplicateCount).toBe(2);
    expect(replayReceipt.documentLinks['tx_r']).toBe('doc_r_rent');

    // Z111 rejected stale connection / wrong period reply with zero movements.
    const z111 = await httpBankStatementImportClient.lookupByIntent('ik_sync_z111');
    expect(z111?.state).toBe('REJECTED');
    expect(z111?.stageStatus).toBe('STALE_CONNECTION_PERIOD_MISMATCH');

    // Z119 stale preview (409) and payload mismatch (422).
    await expect(
      httpBankStatementImportClient.acceptSelection(
        {
          intentKey: 'ik_z119_stale',
          connectionId: 'pay_conn_1',
          accountId: 'acc_s',
          period: { start: '2026-12-21', end: '2026-12-21' },
          sourceSha256: SHA_B,
          expectedPreviewVersion: 1,
          isPartialSource: false,
          entries: [],
          selectedIndices: [0],
          lineReasons: {},
          unknownAccounts: [],
          requestedCoverage: 'COMPLETE',
        },
        'ik_z119_stale',
      ),
    ).rejects.toMatchObject({ status: 409, code: 'aifina.bank.stale_preview' } satisfies Partial<HttpProblem>);

    await expect(
      httpBankStatementImportClient.acceptSelection(
        {
          intentKey: 'ik_z119_mismatch',
          connectionId: 'pay_conn_1',
          accountId: 'acc_s',
          period: { start: '2026-12-21', end: '2026-12-21' },
          sourceSha256: SHA_B,
          expectedPreviewVersion: 2,
          isPartialSource: false,
          entries: [],
          selectedIndices: [1],
          lineReasons: {},
          unknownAccounts: [],
          requestedCoverage: 'COMPLETE',
        },
        'ik_z119_mismatch',
      ),
    ).rejects.toMatchObject({ status: 422, code: 'aifina.idempotency.fingerprint_mismatch' } satisfies Partial<HttpProblem>);
  });

  it('B34B-FIX-02: parseImportAttempt and lookupByIntent return null on {data:null} or empty payloads instead of fabricating QUEUED', async () => {
    expect(parseImportAttempt(null)).toBeNull();
    expect(parseImportAttempt({ data: null })).toBeNull();
    expect(parseImportAttempt({ data: {} })).toBeNull();
    expect(parseImportAttempt({ data: { attemptId: 'att_no_state' } })).toBeNull();

    // Real live API_POLL QUEUED row from intent.rs still parses cleanly.
    const liveQueued = parseImportAttempt({
      data: {
        aggregateId: 'job_sync_1',
        connectionId: 'pay_conn_1',
        jobKind: 'STATEMENT',
        status: 'QUEUED',
        intentKey: 'ik_live_q',
        mode: 'REVIEW_ONLY',
      },
    });
    expect(liveQueued).not.toBeNull();
    expect(liveQueued?.state).toBe('QUEUED');
    expect(liveQueued?.attemptId).toBe('job_sync_1');
    expect(liveQueued?.intentKey).toBe('ik_live_q');

    vi.spyOn(globalThis, 'fetch').mockImplementation(async (input) => {
      const url = String(input);
      if (url.includes('/by-intent/ik_missing')) {
        return jsonResp({ data: null }, 200);
      }
      return jsonResp({ data: null }, 404);
    });

    const missing = await httpBankStatementImportClient.lookupByIntent('ik_missing');
    expect(missing).toBeNull();
  });
});
