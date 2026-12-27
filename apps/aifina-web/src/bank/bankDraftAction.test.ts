// @vitest-environment happy-dom
import { createApp, h, nextTick, ref, shallowRef } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { AfBankHistoryPanel } from './AfBankHistoryPanel';
import {
  DRAFT_AMBIGUOUS_LINK_NOTICE,
  DRAFT_CLOSED_PERIOD_NOTICE,
  DRAFT_NOT_FOUND_NOTICE,
  DRAFT_ROLLBACK_NOTICE,
  createBankDraftController,
  httpBankDraftClient,
  parseBankDraftLink,
  parseCategorizeResponse,
  resolveVerifiedDraftHref,
  type BankDraftAttemptState,
  type BankDraftClient,
  type BankDraftLink,
  type BankDraftRowSnapshot,
} from './bankDraftAction';
import type { BankHistoryPage, HistoryMovementRow, ScopeSignature } from './bankHistory';
import type { CurrencyCode, MoneyDto } from '../transport/apiClient';
import { bff } from '../transport/bffClient';

const RUB = 'RUB' as CurrencyCode;
const rub = (minor: string): MoneyDto => ({ minor: minor as MoneyDto['minor'], currency: RUB });
const SCOPE_A_ACC: ScopeSignature = { orgId: 'org_a', roleId: 'chief_accountant', policyEpoch: 1 };
const SCOPE_A_RO: ScopeSignature = { orgId: 'org_a', roleId: 'external_auditor', policyEpoch: 1 };
const SCOPE_B_ACC: ScopeSignature = { orgId: 'org_b', roleId: 'chief_accountant', policyEpoch: 2 };

function makeRow(overrides: Partial<HistoryMovementRow> = {}): HistoryMovementRow {
  return {
    txId: 'pay_01J000000000000000000001R',
    orgId: 'org_a',
    accountId: 'acc_s',
    bookingDate: '2026-12-21',
    amount: rub('7000000'),
    isCredit: false,
    status: 'POSTED_SETTLED',
    category: '60.01',
    matchTarget: 'req_rent_1',
    documentLink: null,
    version: 2,
    lastAuthor: 'acc_first',
    periodClosed: false,
    sources: [
      {
        sourceKind: 'FILE',
        sourceRefId: 'imp_file_1',
        sourceSha256: 'sha_1',
        lineIndex: 0,
        externalEntryId: 'ext-r-1',
        sbpTrxId: 'r',
        bookingDate: '2026-12-21',
        isCredit: false,
        amountMinor: '7000000',
        currency: RUB,
        replay: false,
      },
    ],
    categoryHistory: [
      { version: 1, category: '76.09', author: 'op_1', confirmed: true },
      { version: 2, category: '60.01', author: 'acc_first', confirmed: true },
    ],
    ...overrides,
  };
}

function mountPanel(initial: {
  page: BankHistoryPage;
  selectedRow: HistoryMovementRow | null;
  draftLink?: BankDraftLink | null;
  draftAttempt?: BankDraftAttemptState | null;
  allowDraftCreation?: boolean;
  canCreateDraft?: boolean;
  accessDenied?: boolean;
  scopeChanged?: boolean;
  onCreateDraft?: (row: HistoryMovementRow) => void;
  onRecoverDraftLink?: (row: HistoryMovementRow) => void;
  onOpenDraftDocument?: (row: HistoryMovementRow, link: BankDraftLink, href: string) => void;
}) {
  const host = document.createElement('div');
  document.body.append(host);
  const pageRef = shallowRef<BankHistoryPage>(initial.page);
  const selectedRef = shallowRef<HistoryMovementRow | null>(initial.selectedRow);
  const draftLinkRef = shallowRef<BankDraftLink | null>(initial.draftLink ?? null);
  const draftAttemptRef = shallowRef<BankDraftAttemptState | null>(initial.draftAttempt ?? null);
  const allowCreateRef = ref(initial.allowDraftCreation ?? true);
  const canCreateRef = ref(initial.canCreateDraft ?? false);
  const deniedRef = ref(initial.accessDenied ?? false);
  const scopeChangedRef = ref(initial.scopeChanged ?? false);

  const app = createApp({
    render: () =>
      h(AfBankHistoryPanel, {
        page: pageRef.value,
        selectedRow: selectedRef.value,
        draftLink: draftLinkRef.value,
        draftAttempt: draftAttemptRef.value,
        allowDraftCreation: allowCreateRef.value,
        canCreateDraft: canCreateRef.value,
        accessDenied: deniedRef.value,
        scopeChanged: scopeChangedRef.value,
        ...(initial.onCreateDraft ? { onCreateDraft: initial.onCreateDraft } : {}),
        ...(initial.onRecoverDraftLink ? { onRecoverDraftLink: initial.onRecoverDraftLink } : {}),
        ...(initial.onOpenDraftDocument ? { onOpenDraftDocument: initial.onOpenDraftDocument } : {}),
      }),
  });
  app.mount(host);
  return {
    host,
    app,
    pageRef,
    selectedRef,
    draftLinkRef,
    draftAttemptRef,
    allowCreateRef,
    canCreateRef,
    deniedRef,
    scopeChangedRef,
  };
}

afterEach(() => {
  vi.restoreAllMocks();
  document.body.innerHTML = '';
});

describe('B35d Vue draft link action, conflict diff, recovery, and rollback (Z118, Z122)', () => {
  it('Z122: creates one draft for R after pre-flight refresh, recovers after dropped reply without duplicate, isolates U, hides button for read-only, and keeps link on rollback', async () => {
    const rowR = makeRow({ txId: 'pay_r', category: '76.09', version: 2 });
    const rowU = makeRow({ txId: 'pay_u', category: '91.02', version: 1, matchTarget: null });
    const draftR: BankDraftLink = {
      draftId: 'doc_01J00000000000000000000R',
      statementTxId: 'pay_r',
      status: 'DRAFT',
      revision: 1,
      journalEntryId: null,
      accountCode: '76.09',
    };

    let clock = 1000;
    let persistedLinkR: BankDraftLink | null = null;
    let categorizeCalls = 0;
    let refreshCalls = 0;
    let dropNextReply = true;
    const seenKeys: string[] = [];

    const client: BankDraftClient = {
      async refreshRowAndLink(txId, scope): Promise<BankDraftRowSnapshot | null> {
        refreshCalls++;
        if (txId === 'pay_r') {
          return {
            row: rowR,
            draftLink: persistedLinkR,
            access: {
              scope,
              canReadHistory: true,
              canCreateDraft: scope.roleId === 'chief_accountant',
              periodClosed: false,
            },
          };
        }
        if (txId === 'pay_u') {
          return {
            row: rowU,
            draftLink: null,
            access: {
              scope,
              canReadHistory: true,
              canCreateDraft: scope.roleId === 'chief_accountant',
              periodClosed: false,
            },
          };
        }
        return null;
      },
      async categorizeDraft(txId, idempotencyKey) {
        categorizeCalls++;
        seenKeys.push(idempotencyKey);
        expect(txId).toBe('pay_r');
        // Server commits R's single DRAFT row before the network reply drops.
        persistedLinkR = draftR;
        if (dropNextReply) {
          dropNextReply = false;
          throw new TypeError('Failed to fetch');
        }
        return {
          aggregateId: draftR.draftId,
          draft: {
            statementTxId: txId,
            bankAccountId: 'acc_s',
            accountCode: '76.09',
          },
        };
      },
    };

    const controller = createBankDraftController({
      client,
      initialScope: SCOPE_A_ACC,
      nowMs: () => clock,
    });
    const page: BankHistoryPage = {
      items: [rowR, rowU],
      nextCursor: null,
      complete: true,
      scope: SCOPE_A_ACC,
      totalsByCurrency: { RUB: rub('14000000') },
      counts: { added: 2, duplicate: 0, pending: 0, rejected: 0 },
      coverageOpen: false,
    };

    const opened: string[] = [];
    const first = mountPanel({
      page,
      selectedRow: rowR,
      canCreateDraft: true,
      onCreateDraft: () => undefined,
      onRecoverDraftLink: () => undefined,
      onOpenDraftDocument: (_r, _l, href) => opened.push(href),
    });

    // Click create -> pre-flight refresh runs, server persists R, network reply drops -> unknown_outcome.
    expect(first.host.querySelector('[data-af-bank-create-draft]')).toBeTruthy();
    const attempt1 = await controller.createDraft(rowR, { allowDraftCreation: true, expectedVersion: 2 });
    expect(attempt1.status).toBe('unknown_outcome');
    expect(refreshCalls).toBe(1);
    expect(categorizeCalls).toBe(1);
    expect(attempt1.idempotencyKey).toMatch(/^cat-pay_r-v2-/);

    // Unmount panel (simulating resize / layout change / navigation) — state survives in controller!
    first.app.unmount();
    expect(controller.getReturnFocusTxId()).toBe('pay_r');
    expect(controller.getAttempt('pay_r')?.status).toBe('unknown_outcome');

    // Remount and recover by re-reading row links after 1.5s.
    clock += 1500;
    const second = mountPanel({
      page,
      selectedRow: rowR,
      draftAttempt: controller.getAttempt('pay_r'),
      canCreateDraft: true,
      onCreateDraft: () => undefined,
      onRecoverDraftLink: () => undefined,
      onOpenDraftDocument: (_r, _l, href) => opened.push(href),
    });
    try {
      expect(second.host.querySelector('[data-af-bank-draft-unknown]')).toBeTruthy();
      expect(second.host.querySelector('[data-af-bank-recover-draft]')).toBeTruthy();

      const recovered = await controller.refreshRow('pay_r');
      expect(recovered.status).toBe('confirmed');
      expect(recovered.recoveryMs).toBe(1500);
      expect(recovered.draftLink?.draftId).toBe(draftR.draftId);
      expect(recovered.draftLink?.status).toBe('DRAFT');
      expect(recovered.draftLink?.journalEntryId).toBeNull();
      expect(categorizeCalls).toBe(1); // Zero duplicate create commands!

      second.draftLinkRef.value = controller.getLink('pay_r');
      second.draftAttemptRef.value = recovered;
      await nextTick();
      const linkEl = second.host.querySelector<HTMLAnchorElement>('[data-af-bank-open-draft]')!;
      expect(linkEl).toBeTruthy();
      expect(second.host.querySelector('[data-af-bank-create-draft]')).toBeNull();
      expect(second.host.querySelector('[data-af-bank-draft-link]')?.textContent).toContain('не проведён');
      linkEl.click();
      expect(opened).toEqual([`/documents/drafts/${draftR.draftId}?sourceTx=pay_r`]);

      // Row U has NO draft link and cannot inherit R's draft link.
      second.selectedRef.value = rowU;
      second.draftLinkRef.value = controller.getLink('pay_u');
      second.draftAttemptRef.value = controller.getAttempt('pay_u');
      await nextTick();
      expect(resolveVerifiedDraftHref(rowU, draftR)).toBeNull();
      expect(second.host.querySelector('[data-af-bank-draft-link]')).toBeNull();
      expect(second.host.querySelector('[data-af-bank-open-draft]')).toBeNull();

      // Rollback mode: disable creation from row, keep reading existing R link!
      second.selectedRef.value = rowR;
      second.draftLinkRef.value = draftR;
      second.allowCreateRef.value = false;
      await nextTick();
      expect(second.host.querySelector('[data-af-bank-draft-rollback]')?.textContent).toContain(DRAFT_ROLLBACK_NOTICE);
      expect(second.host.querySelector('[data-af-bank-create-draft]')).toBeNull();
      expect(second.host.querySelector('[data-af-bank-open-draft]')).toBeTruthy();
      const blockedByRollback = await controller.createDraft(rowR, { allowDraftCreation: false, expectedVersion: 2 });
      expect(blockedByRollback.errorCode).toBe('aifina.bank.draft_creation_disabled');
      expect(categorizeCalls).toBe(1);

      // Read-only employee: history stays visible, draft link readable, create button absent & denied.
      second.allowCreateRef.value = true;
      second.canCreateRef.value = false;
      await nextTick();
      expect(second.host.querySelector('[data-af-bank-history-list]')).toBeTruthy();
      expect(second.host.querySelector('[data-af-bank-create-draft]')).toBeNull();
      const roController = createBankDraftController({ client, initialScope: SCOPE_A_RO });
      const roRes = await roController.createDraft(rowR, { allowDraftCreation: true, expectedVersion: 2 });
      expect(roRes.status).toBe('forbidden');
      expect(roRes.draftLink?.draftId).toBe(draftR.draftId);
      expect(categorizeCalls).toBe(1);
    } finally {
      second.app.unmount();
    }
  });

  it('Z118: compares device 1 vs device 2 conflict with immutable bank amount, locks closed period, hides all on revoke, and restores confirmed + proposal after re-grant', async () => {
    const serverRowV2 = makeRow({
      txId: 'pay_r',
      version: 2,
      lastAuthor: 'acc_device_1',
      category: '60.01',
      matchTarget: 'req_rent_1',
      periodClosed: false,
    });
    let periodClosed = false;
    let canRead = true;
    let canCreate = true;
    let categorizeCalls = 0;

    const client: BankDraftClient = {
      async refreshRowAndLink(_txId, scope) {
        return {
          row: { ...serverRowV2, periodClosed },
          draftLink: null,
          access: {
            scope,
            canReadHistory: canRead,
            canCreateDraft: canCreate,
            periodClosed,
          },
        };
      },
      async categorizeDraft() {
        categorizeCalls++;
        throw new Error('should not execute during conflict or closed period');
      },
    };

    const controller = createBankDraftController({ client, initialScope: SCOPE_A_ACC });
    // Device 2 opened v1 and edited match target + attempted changing bank amount.
    controller.setUnsavedProposal('pay_r', {
      category: '91.02',
      matchTarget: 'req_service_2',
      attemptedAmount: rub('7000001'),
    });

    const conflict = await controller.createDraft(
      makeRow({ txId: 'pay_r', version: 1, category: '76.09' }),
      { allowDraftCreation: true, expectedVersion: 1 },
    );
    expect(conflict.status).toBe('conflict');
    expect(conflict.lastConfirmedVersion).toBe(2);
    expect(conflict.conflict?.bankAmountImmutable.minor).toBe('7000000');
    expect(categorizeCalls).toBe(0);

    const page: BankHistoryPage = {
      items: [serverRowV2],
      nextCursor: null,
      complete: true,
      scope: SCOPE_A_ACC,
      totalsByCurrency: { RUB: rub('7000000') },
      counts: { added: 1, duplicate: 0, pending: 0, rejected: 0 },
      coverageOpen: false,
    };

    const mounted = mountPanel({
      page,
      selectedRow: serverRowV2,
      draftAttempt: conflict,
      canCreateDraft: true,
      onCreateDraft: () => undefined,
    });
    try {
      // Field-by-field comparison visible before revoke, bank amount immutable.
      expect(mounted.host.querySelector('[data-af-bank-conflict-field="category"]')).toBeTruthy();
      expect(mounted.host.querySelector('[data-af-bank-conflict-field="matchTarget"]')).toBeTruthy();
      expect(
        mounted.host.querySelector('[data-af-bank-conflict-field="bankAmount"]')?.getAttribute('data-af-bank-immutable'),
      ).toBe('true');
      expect(mounted.host.querySelector('[data-af-bank-draft-proposal]')?.textContent).toContain('91.02');

      // Close period before retry -> refused without rewrite.
      periodClosed = true;
      const closedRes = await controller.createDraft(serverRowV2, { allowDraftCreation: true, expectedVersion: 2 });
      expect(closedRes.status).toBe('period_closed');
      expect(closedRes.errorMessage).toBe(DRAFT_CLOSED_PERIOD_NOTICE);
      expect(categorizeCalls).toBe(0);

      // Revoke access -> everything hidden immediately!
      canRead = false;
      canCreate = false;
      const revoked = await controller.refreshRow('pay_r');
      expect(revoked.status).toBe('forbidden');
      expect(revoked.draftLink).toBeNull();
      expect(revoked.conflict).toBeNull();
      expect(revoked.unsavedProposal).toBeNull();
      mounted.deniedRef.value = true;
      mounted.draftAttemptRef.value = revoked;
      await nextTick();
      expect(mounted.host.querySelector('[data-af-bank-history-conflict]')).toBeNull();
      expect(mounted.host.querySelector('[data-af-bank-draft-proposal]')).toBeNull();
      expect(mounted.host.querySelector('[data-af-bank-history-hidden="access_denied"]')).toBeTruthy();

      // Re-grant access in same org -> confirmed decision v2 + unsaved proposal both visible; closed period unchanged.
      canRead = true;
      canCreate = true;
      const restored = await controller.refreshRow('pay_r');
      expect(restored.lastConfirmedVersion).toBe(2);
      expect(restored.lastConfirmedAuthor).toBe('acc_device_1');
      expect(restored.lastConfirmedCategory).toBe('60.01');
      expect(restored.unsavedProposal?.category).toBe('91.02');
      expect(restored.status).toBe('period_closed');
      mounted.deniedRef.value = false;
      mounted.draftAttemptRef.value = restored;
      await nextTick();
      expect(mounted.host.querySelector('[data-af-bank-conflict-period-closed]')).toBeTruthy();
      expect(mounted.host.querySelector('[data-af-bank-draft-proposal]')?.textContent).toContain('91.02');
    } finally {
      mounted.app.unmount();
    }
  });

  it('negative transitions: 409 ambiguous link fails closed, disappeared row never substitutes U, org switch clears state, and POSTED stays read-only', async () => {
    const rowR = makeRow({ txId: 'pay_r', version: 2 });
    const rowU = makeRow({ txId: 'pay_u', version: 1 });
    let mode: 'ambiguous' | 'missing' | 'org_b' | 'posted' = 'ambiguous';

    const client: BankDraftClient = {
      async refreshRowAndLink(txId, scope) {
        if (mode === 'missing') return null;
        if (mode === 'org_b') {
          return {
            row: rowR,
            draftLink: null,
            access: { scope: SCOPE_B_ACC, canReadHistory: true, canCreateDraft: true, periodClosed: false },
          };
        }
        if (mode === 'posted') {
          return {
            row: rowR,
            draftLink: {
              draftId: 'doc_posted_1',
              statementTxId: txId,
              status: 'POSTED',
              revision: 3,
              journalEntryId: 'jrn_01J000000000000000000001',
              accountCode: '60.01',
            },
            access: { scope, canReadHistory: true, canCreateDraft: true, periodClosed: false },
          };
        }
        return {
          row: txId === 'pay_u' ? rowU : rowR,
          draftLink: null,
          access: { scope, canReadHistory: true, canCreateDraft: true, periodClosed: false },
        };
      },
      async categorizeDraft() {
        throw Object.assign(new Error('Multiple drafts'), {
          status: 409,
          code: 'aifina.bank.ambiguous_draft_link',
        });
      },
    };

    const controller = createBankDraftController({ client, initialScope: SCOPE_A_ACC });

    // 409 ambiguous link fails closed without fabricating or choosing a draft.
    const amb = await controller.createDraft(rowR, { allowDraftCreation: true, expectedVersion: 2 });
    expect(amb.status).toBe('conflict');
    expect(amb.errorCode).toBe('aifina.bank.ambiguous_draft_link');
    expect(amb.errorMessage).toBe(DRAFT_AMBIGUOUS_LINK_NOTICE);
    expect(amb.draftLink).toBeNull();

    // Disappeared R never auto-substitutes U.
    mode = 'missing';
    const missing = await controller.createDraft(rowR, { allowDraftCreation: true, expectedVersion: 2 });
    expect(missing.status).toBe('not_found');
    expect(missing.errorMessage).toBe(DRAFT_NOT_FOUND_NOTICE);
    expect(missing.draftLink).toBeNull();

    // Posted draft returns confirmed read-only link and never re-creates.
    mode = 'posted';
    const posted = await controller.createDraft(rowR, { allowDraftCreation: true, expectedVersion: 2 });
    expect(posted.status).toBe('confirmed');
    expect(posted.draftLink?.status).toBe('POSTED');
    expect(posted.draftLink?.journalEntryId).toBe('jrn_01J000000000000000000001');

    // Cross-org response triggers scope reset and hides all previous org links.
    mode = 'org_b';
    const switched = await controller.refreshRow('pay_r');
    expect(controller.isScopeChanged()).toBe(true);
    expect(switched.errorCode).toBe('aifina.auth.scope_changed');
    expect(controller.getLink('pay_r')).toBeNull();
  });

  it('HTTP adapter contract: sends empty body {} and Idempotency-Key to real categorize endpoint and never fabricates missing draftLink', async () => {
    const spy = vi.spyOn(bff, 'request');
    spy.mockResolvedValueOnce(
      new Response(
        JSON.stringify({
          data: {
            aggregateId: 'doc_01J000000000000000000001',
            draft: {
              statementTxId: 'pay_r',
              bankAccountId: 'acc_s',
              accountCode: '51',
            },
          },
        }),
        { status: 200, headers: { 'content-type': 'application/json' } },
      ),
    );
    const created = await httpBankDraftClient.categorizeDraft('pay_r', 'idem-cat-001');
    expect(created.aggregateId).toBe('doc_01J000000000000000000001');
    expect(spy).toHaveBeenCalledWith(
      '/api/v1/bank/transactions/pay_r/categorize',
      expect.objectContaining({
        method: 'POST',
        body: '{}',
        headers: expect.objectContaining({
          'Idempotency-Key': 'idem-cat-001',
          'AiFina-Version': '2026-10-01',
        }),
      }),
    );

    // GET /api/v1/bank/transactions omits draftLink in current Rust view() -> parses as null, never fabricated.
    spy.mockResolvedValueOnce(
      new Response(
        JSON.stringify({
          data: [
            {
              id: 'pay_r',
              accountId: 'acc_s',
              entry: { amount: { minor: '7000000', currency: 'RUB' } },
              expired: false,
              journalEntryId: null,
            },
          ],
        }),
        { status: 200, headers: { 'content-type': 'application/json' } },
      ),
    );
    const txs = await httpBankDraftClient.listTransactions();
    expect(txs).toHaveLength(1);
    expect(txs[0]?.draftLink).toBeNull();

    // Reject mismatched statementTxId.
    expect(() =>
      parseCategorizeResponse(
        { data: { aggregateId: 'doc_x', draft: { statementTxId: 'pay_u', bankAccountId: 'acc_s', accountCode: '51' } } },
        'pay_r',
      ),
    ).toThrow(/statementTxId/);
    expect(parseBankDraftLink({ draftId: 'd1', statementTxId: 'pay_r', status: 'DRAFT', revision: '2' })?.revision).toBe(2);
    expect(parseBankDraftLink({ draftId: 'd1', statementTxId: 'pay_r', status: 'DRAFT', revision: 0 })).toBeNull();
  });

  it('B35D-03 regression: initial 401/403 in refreshRow returns forbidden state instead of null', async () => {
    const ctrl = createBankDraftController({
      initialScope: SCOPE_A_ACC,
      client: {
        async refreshRowAndLink() {
          throw Object.assign(new Error('Forbidden'), { status: 403, code: 'aifina.auth.forbidden' });
        },
        async categorizeDraft() {
          throw new Error('must not be called');
        },
      },
    });
    const res = await ctrl.refreshRow('pay_r');
    expect(res).not.toBeNull();
    expect(res.status).toBe('forbidden');
    expect(res.txId).toBe('pay_r');
    expect(res.draftLink).toBeNull();
    expect(ctrl.isAccessDenied()).toBe(true);
  });

  it('B35D-02 contract: httpBankDraftClient sends proposedAccountCode without duplicate txId and parses draftLink', async () => {
    const spy = vi.spyOn(bff, 'request');
    spy.mockResolvedValueOnce(
      new Response(
        JSON.stringify({
          data: {
            aggregateId: 'doc_1',
            draft: { statementTxId: 'pay_r', bankAccountId: 'acc_s', accountCode: '51' },
          },
        }),
        { status: 200, headers: { 'content-type': 'application/json' } },
      ),
    );
    await httpBankDraftClient.categorizeDraft('pay_r', 'idem-prop-1', undefined, '60.02');
    expect(spy).toHaveBeenCalledWith(
      '/api/v1/bank/transactions/pay_r/categorize',
      expect.objectContaining({
        method: 'POST',
        body: JSON.stringify({ proposedAccountCode: '60.02' }),
      }),
    );

    spy.mockResolvedValueOnce(
      new Response(
        JSON.stringify({
          data: [
            {
              id: 'pay_r',
              accountId: 'acc_s',
              entry: { amount: { minor: '7000000', currency: 'RUB' } },
              expired: false,
              journalEntryId: null,
              draftLink: {
                draftId: 'doc_1',
                statementTxId: 'pay_r',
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
    const list = await httpBankDraftClient.listTransactions();
    expect(list[0]?.draftLink?.draftId).toBe('doc_1');
  });
});
