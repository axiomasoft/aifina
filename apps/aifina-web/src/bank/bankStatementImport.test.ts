// @vitest-environment happy-dom
import { createApp, h, nextTick, reactive, ref, shallowRef } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { AfBankStatementImportPanel } from './AfBankStatementImportPanel';
import {
  createBankImportSessionStore,
  httpBankStatementImportClient,
  readBankImportRoute,
  writeBankImportRoute,
  type AcceptanceReceiptView,
  type ImportAttemptView,
  type UnprocessedReportView,
} from './bankStatementImport';
import type { CurrencyCode, MoneyDto } from '../transport/apiClient';

const RUB = 'RUB' as CurrencyCode;
const rub = (minor: string): MoneyDto => ({ minor: minor as MoneyDto['minor'], currency: RUB });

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
      // ZERO_LENGTH disables accept button.
      expect(host.querySelector('[data-af-bank-coverage-status]')?.textContent).toContain('ZERO_LENGTH');
      expect(host.querySelector('[data-af-bank-accept-selected]')).toBeNull();

      // CONFIRMED_EMPTY_DAY shows balance pair and previous date.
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

      // MISSING_EVIDENCE disables confirmation.
      attemptRef.value = {
        ...emptyBase,
        accounts: [{ ...emptyBase.accounts[0]!, coverage: 'MISSING_EVIDENCE' }],
      };
      await nextTick();
      expect(host.querySelector('[data-af-bank-accept-selected]')).toBeNull();

      // 403 hides preview, keeps role and lastConfirmedVersion, exposes contact & request access button.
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

  it('Z109 & Z117: isolates unknown account X, cancels with focus return, selects only R and U from 6 items, and renders unprocessed report', async () => {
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
            { lineIndex: 0, disposition: 'NEW', selected: true },
            { lineIndex: 1, disposition: 'NEW', selected: true },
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
            { lineIndex: 3, disposition: 'PENDING_REVIEW', reasonCode: 'AMBIGUOUS_MATCH', remediationAction: 'confirm_match' },
            { lineIndex: 4, disposition: 'PENDING_REVIEW', reasonCode: 'MISSING_CATEGORY', remediationAction: 'assign_category' },
            { lineIndex: 5, disposition: 'REJECTED', reasonCode: 'INVALID_DATE', remediationAction: 'fix_source' },
          ],
        };
      },
    });
    try {
      expect(host.querySelector('[data-af-bank-group-counts]')?.textContent).toContain('Новые: 2 · Повтор: 1 · Ожидают: 2 · Отклонены: 1');
      expect(host.querySelector('[data-af-bank-currency-total="RUB"]')?.textContent).toContain('140\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-bank-unknown-account="true"]')).toBeTruthy();

      // Select only R (#0) and U (#1).
      host.querySelector<HTMLInputElement>('[data-af-bank-select-line="0"]')!.click();
      host.querySelector<HTMLInputElement>('[data-af-bank-select-line="1"]')!.click();
      await nextTick();
      expect(session.selectedIndices).toEqual([0, 1]);

      // Cancel preview -> 0 accepts, focus returned to upload trigger.
      host.querySelector<HTMLButtonElement>('[data-af-bank-cancel-preview]')!.click();
      await nextTick();
      expect(acceptCalls).toBe(0);
      expect(host.querySelector('[data-af-bank-preview]')).toBeNull();
      expect(document.activeElement).toBe(host.querySelector('[data-af-bank-upload-file]'));

      // Re-open receipt + unprocessed report for Z117.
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
    } finally {
      app.unmount();
    }
  });

  it('Z110, Z111, Z119: shows QUEUED as non-movement, recovers via intent key after 504/409, and handles rollback mode', async () => {
    const recovered: string[] = [];
    const { host, app, session, attemptRef, errCodeRef, errMsgRef, allowNewRef } = mountImportPanel({
      attempt: {
        contractVersion: '2',
        attemptId: 'att_q',
        intentKey: 'ik_sync_1',
        previewVersion: 0,
        state: 'QUEUED',
        sourceKind: 'API_POLL',
        period: { start: '2026-12-21', end: '2026-12-21' },
        accounts: [],
        legacyFallbackUsed: false,
      },
      onUploadFile: () => {},
      onRequestSync: () => {},
      onRecoverByIntent: key => recovered.push(key),
    });
    try {
      expect(host.querySelector('[data-af-bank-queued]')?.textContent).toContain('не движение');
      host.querySelector<HTMLButtonElement>('[data-af-bank-check-status]')!.click();
      expect(recovered).toEqual(['ik_sync_1']);

      // Simulate 504 unknown outcome lock persisted on session store (outside destroyed view).
      session.activeIntentKey = 'ik_sync_1';
      session.pendingUnknownOutcome = true;
      session.pendingErrorCode = 'HTTP 504';
      session.pendingSupportRef = 'req-504';
      attemptRef.value = null;
      await nextTick();
      expect(host.querySelector('[data-af-bank-pending-banner]')?.textContent).toContain('Повторная запись заблокирована');
      expect(host.querySelector('[data-af-bank-support-ref]')?.textContent).toContain('req-504');
      host.querySelector<HTMLButtonElement>('[data-af-bank-recover-intent]')!.click();
      expect(recovered).toEqual(['ik_sync_1', 'ik_sync_1']);

      // Simulate 409 stale preview / payload mismatch error surface.
      errCodeRef.value = 'aifina.idempotency.payload_mismatch';
      errMsgRef.value = 'Тело запроса изменилось для того же ключа намерения.';
      await nextTick();
      expect(host.querySelector('[data-af-bank-error]')?.getAttribute('data-af-bank-error-code')).toBe('aifina.idempotency.payload_mismatch');

      // Rollback posture hides new submissions, preserves verified history path.
      allowNewRef.value = false;
      await nextTick();
      expect(host.querySelector('[data-af-bank-rollback-banner]')).toBeTruthy();
      expect(host.querySelector('[data-af-bank-upload-file]')).toBeNull();
      expect(host.querySelector('[data-af-bank-request-sync]')).toBeNull();
    } finally {
      app.unmount();
    }
  });

  it('strips sensitive params from URL and matches live /api/v2/bank/statements routes', async () => {
    window.history.replaceState(null, '', '/?section=statements&fileBase64=SECRET&account20=40702810400000000001&inn=7707083893&amount=7000000');
    writeBankImportRoute({ section: 'statements', accountId: 'acc_s', intentKey: 'ik_1', view: 'preview' });
    expect(window.location.search).not.toMatch(/fileBase64|account20|inn=|amount=/);
    expect(readBankImportRoute()).toEqual({
      section: 'statements',
      accountId: 'acc_s',
      intentKey: 'ik_1',
      view: 'preview',
    });

    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockResolvedValueOnce(
      new Response(JSON.stringify({ status: 'QUEUED', intentKey: 'ik_sync_9' }), {
        status: 202,
        headers: { 'content-type': 'application/json' },
      }),
    );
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
    expect(String(fetchSpy.mock.calls[0]?.[0] ?? '')).toContain(
      '/api/v2/bank/connections/pay_conn_1/statements/attempts/sync',
    );
    const sentHeaders = new Headers(fetchSpy.mock.calls[0]?.[1]?.headers);
    expect(sentHeaders.get('Idempotency-Key')).toBe('idem_sync_9');
    expect(String(fetchSpy.mock.calls[0]?.[1]?.body ?? '')).toContain('"contractVersion":"2"');
  });
});
