// @vitest-environment happy-dom
import { createApp, h, nextTick } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { AfBatchPostingPanel } from './AfBatchPostingPanel';
import {
  computeBatchCounters,
  computeClientListDigest,
  createBatchPostingController,
  type BatchExceptionItem,
  type BatchPostingScope,
  type BatchPostingTransportPort,
  type PostingBatchRowView,
  type PostingBatchSnapshot,
} from './batchPostingResult';
import { httpBatchPostingTransport } from './batchPostingResultHttp';
import type { CurrencyCode, MoneyDto } from '../transport/apiClient';

const RUB = 'RUB' as CurrencyCode;
const money = (minor: string, currency: CurrencyCode = RUB): MoneyDto => ({
  minor: minor as MoneyDto['minor'],
  currency,
});

const SCOPE_APPROVER_P8: BatchPostingScope = {
  orgId: 'org_a',
  actorId: 'usr_approver',
  roleId: 'cfo',
  permissionVersion: 'p8',
  sessionExpired: false,
  canRead: true,
  canPost: false,
};

const SCOPE_CHIEF_P7: BatchPostingScope = {
  orgId: 'org_a',
  actorId: 'usr_chief',
  roleId: 'chief_accountant',
  permissionVersion: 'p7',
  sessionExpired: false,
  canRead: true,
  canPost: true,
};

function make47Rows(postedCount = 0, closedRowIdx = -1): PostingBatchRowView[] {
  return Array.from({ length: 47 }, (_, idx) => {
    const num = String(idx + 1).padStart(2, '0');
    const isPosted = idx < postedCount;
    const isClosed = idx === closedRowIdx;
    return {
      txId: `tx_${num}`,
      draftId: `doc_01J00000000000000000000${num}`,
      expectedRevision: 1,
      accountCode: '60.01',
      attemptKey: `row-att-${num}`,
      postingDate: isClosed ? '2026-11-15' : '2026-12-15',
      amount: money('10000'),
      isCredit: false,
      outcome: isPosted
        ? {
            kind: 'posted' as const,
            postingGroupId: `grp_${num}`,
            journalEntryId: `je_${num}`,
            sealedEntryCount: 2,
            postedRevision: 2,
          }
        : isClosed
          ? {
              kind: 'period_closed' as const,
              period: '2026-11',
              code: 'aifina.ledger.period_closed',
              detail: 'Период 2026-11 закрыт',
            }
          : { kind: 'open' as const, reason: null },
    };
  });
}

const THREE_EXCEPTIONS: readonly BatchExceptionItem[] = [
  { txId: 'tx_48', reason: 'Амбигуальное совпадение', amount: money('10000') },
  { txId: 'tx_49', reason: 'Неизвестный контрагент', amount: money('10000') },
  { txId: 'tx_50', reason: 'Нет основания', amount: money('10000') },
];

function makeSnapshot(overrides: Partial<PostingBatchSnapshot> = {}): PostingBatchSnapshot {
  const rows = overrides.rows ?? make47Rows(0);
  const queueIntentKey = overrides.queueIntentKey ?? 'queue-s-47';
  const orgId = overrides.orgId ?? 'org_a';
  return {
    orgId,
    version: 1,
    intentKey: 'batch-z146',
    queueIntentKey,
    priorBatchIntentKey: null,
    confirmedDigest: computeClientListDigest(orgId, queueIntentKey, rows),
    lastConfirmedVersion: 'v1',
    permissionVersion: 'p7',
    postingEnabled: true,
    paymentCommandsIssued: 0,
    queueDraftCount: 47,
    exceptionItems: THREE_EXCEPTIONS,
    rows,
    lastRefusalReason: null,
    ...overrides,
  };
}

let mountedApp: ReturnType<typeof createApp> | null = null;
let rootEl: HTMLDivElement | null = null;

function mountPanel(ctrl: ReturnType<typeof createBatchPostingController>) {
  rootEl = document.createElement('div');
  document.body.appendChild(rootEl);
  mountedApp = createApp({
    render: () => h(AfBatchPostingPanel, { controller: ctrl }),
  });
  mountedApp.mount(rootEl);
  return rootEl;
}

function unmountPanel() {
  mountedApp?.unmount();
  mountedApp = null;
  rootEl?.remove();
  rootEl = null;
}

afterEach(() => {
  unmountPanel();
  window.history.replaceState(null, '', '/');
});

describe('B57b confirmed batch posting outcome and recovery in Vue', () => {
  it('Z145: enqueue creates 47 distinct drafts with 3 exceptions open, recovers after disconnect, and never posts', async () => {
    let queueFailOnce = true;
    let postedCalls = 0;
    const initial = makeSnapshot({ queueDraftCount: 20 });
    const completeQueue = makeSnapshot({ queueDraftCount: 47 });

    const transport: BatchPostingTransportPort = {
      readBatchStatus: async () => initial,
      enqueueDrafts: async () => {
        if (queueFailOnce) {
          queueFailOnce = false;
          throw { status: 0, code: 'aifina.network.disconnected', message: 'Обрыв после 20 черновиков', retryable: true };
        }
        return completeQueue;
      },
      postConfirmedBatch: async () => {
        postedCalls++;
        return completeQueue;
      },
    };
    const ctrl = createBatchPostingController({ transport, initialScope: SCOPE_CHIEF_P7 });
    const el = mountPanel(ctrl);

    expect(await ctrl.openBatchHistory(initial.intentKey)).toBe(true);
    expect(ctrl.grantExplicitConsentForCurrentList()).toBe(true);
    expect(await ctrl.enqueueAcceptedDrafts('queue-s-47', initial.rows.map((r) => r.txId))).toBe(false);
    expect(ctrl.status.value).toBe('pending_recovery');

    // Replay completes missing drafts; posting is NEVER triggered by enqueue or history read.
    expect(await ctrl.enqueueAcceptedDrafts('queue-s-47', initial.rows.map((r) => r.txId))).toBe(true);
    await nextTick();
    expect(postedCalls).toBe(0);
    expect(el.querySelector('[data-af-batch-queue-count]')?.textContent).toBe('47');
    expect(el.querySelector('[data-af-batch-exceptions]')?.textContent).toBe('3');
    expect(el.querySelector('[data-af-batch-payment-commands]')?.textContent).toBe('0');
    ctrl.dispose();
  });

  it('Z146: revoked approver cannot post; accountant sees 12 posted after disconnect, resumes to 46+1 period refusal, then fixes to 47 with 0 money commands', async () => {
    let clockMs = 1_000;
    let stage: 'open' | 'after12' | 'after46_1refused' | 'after47' = 'open';
    const currentSnap = (): PostingBatchSnapshot => {
      if (stage === 'after12') {
        return makeSnapshot({ rows: make47Rows(12), lastRefusalReason: null });
      }
      if (stage === 'after46_1refused') {
        const rows = make47Rows(46, 46);
        return makeSnapshot({
          rows,
          lastRefusalReason: 'Период 2026-11 закрыт',
        });
      }
      if (stage === 'after47') {
        return makeSnapshot({ rows: make47Rows(47), lastRefusalReason: null });
      }
      return makeSnapshot({ rows: make47Rows(0) });
    };

    let postAttempt = 0;
    const transport: BatchPostingTransportPort = {
      readBatchStatus: async () => {
        clockMs += 150;
        return currentSnap();
      },
      enqueueDrafts: async () => currentSnap(),
      postConfirmedBatch: async () => {
        postAttempt++;
        if (postAttempt === 1) {
          stage = 'after12';
          throw { status: 0, code: 'aifina.network.disconnected', message: 'Потеря связи после 12 строк', retryable: true };
        }
        if (postAttempt === 2) {
          stage = 'after46_1refused';
          return currentSnap();
        }
        stage = 'after47';
        return currentSnap();
      },
    };

    // 1. Revoked approver (p8, canPost=false) gets 0 writes.
    const ctrl = createBatchPostingController({
      transport,
      initialScope: SCOPE_APPROVER_P8,
      clockMs: () => clockMs,
    });
    mountPanel(ctrl);
    expect(await ctrl.openBatchHistory('batch-z146')).toBe(false);
    // Permission version mismatch p7 vs p8 scrubs composition.
    ctrl.switchScope(SCOPE_CHIEF_P7);
    expect(await ctrl.openBatchHistory('batch-z146')).toBe(true);
    ctrl.switchScope({ ...SCOPE_APPROVER_P8, permissionVersion: 'p7' });
    expect(await ctrl.executeConfirmedPost('batch-z146')).toBe(false);
    expect(ctrl.postCallCount.value).toBe(0);

    // 2. Chief accountant confirms exact list, posts 12, loses connection.
    ctrl.switchScope(SCOPE_CHIEF_P7);
    expect(await ctrl.openBatchHistory('batch-z146')).toBe(true);
    expect(ctrl.grantExplicitConsentForCurrentList()).toBe(true);
    expect(await ctrl.executeConfirmedPost('batch-z146')).toBe(false);
    expect(ctrl.status.value).toBe('pending_recovery');

    // Destroy & remount panel — pending batch key survives resize/navigation.
    unmountPanel();
    const el2 = mountPanel(ctrl);
    expect(ctrl.pendingAttempt.value?.intentKey).toBe('batch-z146');

    // 3. Re-opening history is strictly read-only and shows 12 posted vs 35 open.
    expect(await ctrl.openBatchHistory('batch-z146')).toBe(true);
    await nextTick();
    expect(postAttempt).toBe(1);
    expect(computeBatchCounters(ctrl.snapshot.value).postedCount).toBe(12);
    expect(computeBatchCounters(ctrl.snapshot.value).unacceptedCount).toBe(35);
    expect(el2.querySelector('[data-af-batch-counts]')?.textContent).toContain('12 / 35');

    // 4. Resume open part -> 46 posted + 1 period_closed refusal.
    expect(ctrl.grantExplicitConsentForCurrentList()).toBe(true);
    expect(await ctrl.executeConfirmedPost('batch-z146')).toBe(true);
    await nextTick();
    expect(computeBatchCounters(ctrl.snapshot.value).postedCount).toBe(46);
    expect(computeBatchCounters(ctrl.snapshot.value).periodClosedCount).toBe(1);
    expect(el2.querySelector('[data-af-batch-last-refusal]')?.textContent).toContain('2026-11');

    // Filter to unaccepted -> only row 47 visible; jump to refusal & group.
    ctrl.setFilter('unaccepted');
    await nextTick();
    expect(el2.querySelectorAll('[data-af-batch-row]')).toHaveLength(1);
    ctrl.jumpToPeriodRefusal('tx_47');
    expect(ctrl.activeRefusalTxId.value).toBe('tx_47');
    ctrl.setFilter('posted');
    await nextTick();
    ctrl.jumpToPostingGroup('grp_01');
    expect(ctrl.activeGroupId.value).toBe('grp_01');

    // 5. After authorized fix & new confirmation -> 47 posted, 0 money commands.
    expect(ctrl.grantExplicitConsentForCurrentList()).toBe(true);
    expect(await ctrl.executeConfirmedPost('batch-z146-fix')).toBe(true);
    expect(computeBatchCounters(ctrl.snapshot.value).postedCount).toBe(47);
    expect(ctrl.snapshot.value?.paymentCommandsIssued).toBe(0);
    ctrl.dispose();
  });

  it('Z147: blocks consent carry-over and tampered doc key, hides foreign composition on org switch/expiry, keeps accepted group links in rollback mode', async () => {
    const snap = makeSnapshot({ rows: make47Rows(12) });
    let mode: 'ok' | '403' | '404' | '503' = 'ok';
    const ctrl = createBatchPostingController({
      transport: {
        readBatchStatus: async () => {
          if (mode === '403') throw { status: 403, code: 'aifina.auth.access_denied', message: 'Forbidden' };
          if (mode === '404') throw { status: 404, code: 'aifina.bank.batch_not_found', message: 'Missing' };
          if (mode === '503') throw { status: 503, code: 'aifina.infra.upstream_unavailable', message: 'Unavailable' };
          return snap;
        },
        enqueueDrafts: async () => snap,
        postConfirmedBatch: async () => snap,
      },
      initialScope: SCOPE_CHIEF_P7,
    });
    const el = mountPanel(ctrl);

    expect(await ctrl.openBatchHistory(snap.intentKey)).toBe(true);
    expect(ctrl.grantExplicitConsentForCurrentList()).toBe(true);

    // Tampered document key MUST be rejected before hitting transport.
    const tamperedRows = snap.rows.map((r, i) =>
      i === 0 ? { ...r, draftId: 'doc_TAMPERED_FOREIGN' } : r,
    );
    expect(
      await ctrl.executeConfirmedPost('batch-tamper', {
        overrideItems: tamperedRows,
        expectedDigest: snap.confirmedDigest,
      }),
    ).toBe(false);
    expect(ctrl.status.value).toBe('conflict');
    expect(ctrl.errorCode.value).toBe('aifina.bank.digest_mismatch');
    expect(ctrl.postCallCount.value).toBe(0);

    // Carrying consent over from a different list digest MUST be rejected.
    expect(
      await ctrl.executeConfirmedPost('batch-foreign-consent', {
        expectedDigest: 'different-list-digest',
      }),
    ).toBe(false);
    expect(ctrl.errorCode.value).toBe('aifina.bank.digest_mismatch');

    // Session expiry + switch to org_b hides org_a composition.
    ctrl.expireSession();
    expect(ctrl.snapshot.value).toBeNull();
    expect(await ctrl.restoreSession({ ...SCOPE_CHIEF_P7, orgId: 'org_b' })).toBe(false);
    expect(ctrl.snapshot.value).toBeNull();

    // 404 does not auto-substitute another batch; 503 returns unavailable.
    ctrl.switchScope(SCOPE_CHIEF_P7);
    mode = '404';
    expect(await ctrl.openBatchHistory('missing-batch')).toBe(false);
    expect(ctrl.status.value).toBe('not_found');
    mode = '503';
    expect(await ctrl.openBatchHistory('batch-z146')).toBe(false);
    expect(ctrl.status.value).toBe('unavailable');
    mode = '403';
    expect(await ctrl.openBatchHistory('batch-z146')).toBe(false);
    expect(ctrl.status.value).toBe('forbidden');

    // Rollback mode disables bulk post command while keeping links to accepted groups.
    const ctrlRollback = createBatchPostingController({
      transport: {
        readBatchStatus: async () => ({ ...snap, postingEnabled: false }),
        enqueueDrafts: async () => snap,
        postConfirmedBatch: async () => snap,
      },
      initialScope: SCOPE_CHIEF_P7,
      rollbackMode: true,
    });
    unmountPanel();
    const elRb = mountPanel(ctrlRollback);
    expect(await ctrlRollback.openBatchHistory(snap.intentKey)).toBe(true);
    await nextTick();
    expect(elRb.querySelector('[data-af-batch-rollback]')).not.toBeNull();
    expect((elRb.querySelector('[data-af-batch-post]') as HTMLButtonElement).disabled).toBe(true);
    expect(elRb.querySelectorAll('[data-af-batch-group-link]')).toHaveLength(12);
    expect(el).toBeDefined();
    ctrl.dispose();
    ctrlRollback.dispose();
  });

  it('B57B-01/B57B-HTTP-01 + revocation: httpBatchPostingTransport parses snake_case BatchRowOutcome, calls posting-queues routes, and scrub/switchScope clear pendingAttempt', async () => {
    const calls: { method: string; url: string; body: unknown }[] = [];
    const fetchMock = vi.fn<typeof globalThis.fetch>(async (input, init) => {
      const url = String(input);
      const method = String(init?.method ?? 'GET');
      const body = typeof init?.body === 'string' ? JSON.parse(init.body) : undefined;
      calls.push({ method, url, body });

      if (url.includes('/api/v1/bank/statements/posting-queues')) {
        return new Response(
          JSON.stringify({
            data: {
              recordKind: 'STATEMENT_POSTING_QUEUE',
              version: 1,
              orgId: 'org_a',
              intentKey: 'q-http-1',
              intentDigest: 'qdig-1',
              policyEpoch: 7,
              lastConfirmedVersion: 3,
              linkedCount: 1,
              openCount: 0,
              journalGroupsCreated: 0,
              openExclusions: [
                { txId: 'tx_ex_1', reason: 'MISSING_COUNTERPARTY', amountMinor: '5000', currency: 'RUB' },
              ],
              items: [
                {
                  itemLinkKey: 'lnk_1',
                  txId: 'tx_1',
                  draftId: 'doc_1',
                  documentRevision: 1,
                  draftAccountCode: '60.01',
                  status: 'linked',
                  reason: null,
                  amountMinor: '125000',
                  currency: 'RUB',
                  isCredit: false,
                },
              ],
            },
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }

      return new Response(
        JSON.stringify({
          data: {
            orgId: 'org_a',
            intentKey: 'batch-http-1',
            queueIntentKey: 'q-http-1',
            confirmedDigest: 'dig-http-1',
            policyEpoch: 7,
            lastConfirmedVersion: 2,
            paymentOrdersCreated: 0,
            postingEnabled: true,
            rows: [
              {
                txId: 'tx_1',
                draftId: 'doc_1',
                expectedRevision: 1,
                accountCode: '60.01',
                attemptKey: 'att_1',
                postingDate: '2026-12-01',
                amountMinor: '125000',
                currency: 'RUB',
                isCredit: false,
                outcome: {
                  kind: 'posted',
                  posting_group_id: 'grp_snake_1',
                  journal_entry_id: 'jrn_snake_1',
                  sealed_entry_count: 2,
                  posted_revision: 3,
                },
              },
              {
                txId: 'tx_2',
                draftId: 'doc_2',
                expectedRevision: 2,
                accountCode: '60.02',
                attemptKey: 'att_2',
                postingDate: '2026-12-01',
                amountMinor: '1000',
                currency: 'RUB',
                isCredit: false,
                outcome: {
                  kind: 'version_drift',
                  expected_revision: 2,
                  actual_revision: 5,
                },
              },
              {
                txId: 'tx_3',
                draftId: 'doc_3',
                expectedRevision: 1,
                accountCode: '60.03',
                attemptKey: 'att_3',
                postingDate: '2026-11-30',
                amountMinor: '2000',
                currency: 'RUB',
                isCredit: false,
                outcome: {
                  kind: 'period_closed',
                  period: '2026-11',
                  code: 'aifina.ledger.period_locked',
                  detail: 'closed period',
                },
              },
            ],
          },
        }),
        { status: 200, headers: { 'content-type': 'application/json' } },
      );
    });

    const http = httpBatchPostingTransport({ fetchImpl: fetchMock, clockMs: () => 1_700_000_000_000 });
    const statusSnap = await http.readBatchStatus({ orgId: 'org_a', intentKey: 'batch-http-1' });
    expect(statusSnap.rows[0]?.outcome).toEqual({
      kind: 'posted',
      postingGroupId: 'grp_snake_1',
      journalEntryId: 'jrn_snake_1',
      sealedEntryCount: 2,
      postedRevision: 3,
    });
    expect(statusSnap.rows[1]?.outcome).toEqual({
      kind: 'version_drift',
      expectedRevision: 2,
      actualRevision: 5,
    });
    expect(statusSnap.rows[2]?.outcome).toEqual({
      kind: 'period_closed',
      period: '2026-11',
      code: 'aifina.ledger.period_locked',
      detail: 'closed period',
    });
    expect(statusSnap.paymentCommandsIssued).toBe(0);

    // Queue handoff with acceptIntentKeys calls POST /posting-queues matching deny_unknown_fields schema.
    const queuePost = await http.enqueueDrafts({
      orgId: 'org_a',
      queueIntentKey: 'q-http-1',
      expectedDigest: 'qdig-1',
      acceptedTxIds: ['tx_1'],
      acceptIntentKeys: ['acc_1'],
      queueEnabled: true,
    });
    expect(queuePost.queueDraftCount).toBe(1);
    expect(queuePost.exceptionItems).toHaveLength(1);
    expect(queuePost.rows[0]?.outcome.kind).toBe('open');
    expect(calls[1]?.body).toEqual({
      acceptIntentKeys: ['acc_1'],
      intentKey: 'q-http-1',
      queueEnabled: true,
      queuedAtMs: 1_700_000_000_000,
      selectedTxIds: ['tx_1'],
    });

    // Queue status read without acceptIntentKeys calls GET /posting-queues/{key} (never /posting-batches/{key}).
    const queueGet = await http.enqueueDrafts({
      orgId: 'org_a',
      queueIntentKey: 'q-http-1',
      expectedDigest: 'qdig-1',
      acceptedTxIds: [],
    });
    expect(queueGet.rows[0]?.draftId).toBe('doc_1');
    expect(queueGet.rows[0]?.outcome.kind).toBe('open');

    await http.postConfirmedBatch({
      orgId: 'org_a',
      intentKey: 'batch-http-1',
      queueIntentKey: 'q-http-1',
      priorBatchIntentKey: null,
      confirmedDigest: 'dig-http-1',
      items: [
        {
          txId: 'tx_1',
          draftId: 'doc_1',
          expectedRevision: 1,
          accountCode: '60.01',
          attemptKey: 'att_1',
        },
      ],
      postingEnabled: true,
    });
    expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
      'GET /api/v1/bank/statements/posting-batches/batch-http-1',
      'POST /api/v1/bank/statements/posting-queues',
      'GET /api/v1/bank/statements/posting-queues/q-http-1',
      'POST /api/v1/bank/statements/posting-batches',
    ]);

    const snap = makeSnapshot({ intentKey: 'batch-rev-1', rows: make47Rows(12, -1) });
    const ctrl = createBatchPostingController({
      transport: {
        readBatchStatus: async () => snap,
        enqueueDrafts: async () => snap,
        postConfirmedBatch: async () => {
          throw { status: 0, code: 'aifina.network.disconnected', message: 'drop', retryable: true };
        },
      },
      initialScope: SCOPE_CHIEF_P7,
    });
    const el = mountPanel(ctrl);
    expect(await ctrl.openBatchHistory(snap.intentKey)).toBe(true);
    ctrl.grantExplicitConsentForCurrentList();
    expect(await ctrl.executeConfirmedPost(snap.intentKey)).toBe(false);
    await nextTick();
    expect(el.querySelector('[data-af-batch-recover]')).not.toBeNull();
    ctrl.scrubForRevocation('Отозвано', 'p8');
    await nextTick();
    expect(ctrl.pendingAttempt.value).toBeNull();
    expect(el.querySelector('[data-af-batch-recover]')).toBeNull();

    ctrl.switchScope({ ...SCOPE_CHIEF_P7, permissionVersion: 'p9' });
    expect(ctrl.snapshot.value).toBeNull();
    ctrl.dispose();
  });
});
