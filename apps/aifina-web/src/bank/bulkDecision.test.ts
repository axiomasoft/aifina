// @vitest-environment happy-dom
import { createApp, h, nextTick } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  computeSelectedTotals,
  createBulkDecisionController,
  type BulkDecisionController,
  type BulkDecisionScope,
  type BulkDecisionTransportPort,
  type BulkRowProposal,
  type ReviewComparisonReport,
  type SelectionAcceptRecord,
  type SelectionReviewSnapshot,
  type SnapshotCandidate,
  type SnapshotExclusion,
} from './bulkDecision';
import { httpBulkDecisionTransport } from './bulkDecisionHttp';
import { AfBulkDecisionPanel } from './AfBulkDecisionPanel';
import { parseMoneyDto, type CurrencyCode } from '../transport/apiClient';

const RUB = 'RUB' as CurrencyCode;

let mountedApp: ReturnType<typeof createApp> | null = null;
let rootEl: HTMLDivElement | null = null;

function mountPanel(ctrl: BulkDecisionController): HTMLDivElement {
  rootEl = document.createElement('div');
  document.body.appendChild(rootEl);
  mountedApp = createApp({
    render: () => h(AfBulkDecisionPanel, { controller: ctrl }),
  });
  mountedApp.mount(rootEl);
  return rootEl;
}

afterEach(() => {
  if (mountedApp) {
    mountedApp.unmount();
    mountedApp = null;
  }
  if (rootEl) {
    rootEl.remove();
    rootEl = null;
  }
});

function mkScope(overrides: Partial<BulkDecisionScope> = {}): BulkDecisionScope {
  return {
    orgId: 'org_01JTESTORG0000000000000001',
    actorId: 'usr_01JTESTACT0000000000000001',
    roleId: 'bank_treasury_operator',
    permissionVersion: 'v3',
    sessionExpired: false,
    canRead: true,
    canAccept: true,
    canEnqueue: true,
    ...overrides,
  };
}

function mkCandidates(count: number): SnapshotCandidate[] {
  return Array.from({ length: count }, (_, idx) => ({
    txId: `btx_${String(idx + 1).padStart(2, '0')}`,
    bookingDate: '2026-12-20',
    rowVersion: 1,
    suggestionKey: `sug_${idx + 1}`,
    proposedArticle: 'rent',
    amount: parseMoneyDto({ minor: '10000', currency: 'RUB' }),
    isCredit: false,
    econFpSha256: `fp_${idx + 1}`,
  }));
}

function mkExclusions(count: number): SnapshotExclusion[] {
  return Array.from({ length: count }, (_, idx) => ({
    txId: `bex_${String(idx + 1).padStart(2, '0')}`,
    bookingDate: '2026-12-20',
    rowVersion: 1,
    reason: 'ambiguous_proposal',
    amount: parseMoneyDto({ minor: '10000', currency: 'RUB' }),
    isCredit: false,
  }));
}

function mkSnapshot(orgId = 'org_01JTESTORG0000000000000001'): SelectionReviewSnapshot {
  const candidates = mkCandidates(47);
  const exclusions = mkExclusions(3);
  return {
    reviewId: 'pay_01JREVIEW000000000000001',
    intentKey: 'rev_s1',
    intentDigest: 'dig_intent_1',
    snapshotDigest: 'dig_snap_1',
    orgId,
    connectionId: 'pay_01JCONN00000000000000001',
    accountId: 'acc_01JACC000000000000000001',
    periodStart: '2026-12-01',
    periodEnd: '2026-12-31',
    criterion: 'unambiguous_expense',
    actorId: 'usr_01JTESTACT0000000000000001',
    roleId: 'bank_treasury_operator',
    policyEpoch: 1,
    createdAtMs: 1700000000000,
    candidates,
    exclusions,
    candidatesByCurrency: {
      RUB: { currency: RUB, count: 47, outflowMinor: '470000', inflowMinor: '0' },
    },
    exclusionsByCurrency: {
      RUB: { currency: RUB, count: 3, outflowMinor: '30000', inflowMinor: '0' },
    },
    totalByCurrency: {
      RUB: { currency: RUB, count: 50, outflowMinor: '500000', inflowMinor: '0' },
    },
    replayed: false,
  };
}

describe('B56b bulk decision review, acceptance, and queue handoff (Z144, Z145, Z147)', () => {
  it('Z144: shows 47/470000 and 3/30000, recalculates on toggle, blocks stale confirm on drift, accepts 46 unchanged', async () => {
    const snap = mkSnapshot();
    const drifted = snap.candidates[0]!;
    const unchanged = snap.candidates.slice(1);
    const cmp: ReviewComparisonReport = {
      reviewId: snap.reviewId,
      snapshotDigest: snap.snapshotDigest,
      snapshotDigestMatches: false,
      orderChangedOnly: false,
      autoExpanded: false,
      unchanged,
      drifted: [
        {
          txId: drifted.txId,
          reason: 'article_changed',
          snapshotRowVersion: 1,
          currentRowVersion: 2,
          snapshotArticle: 'rent',
          currentArticle: 'utilities',
          snapshotSuggestionKey: drifted.suggestionKey,
          currentSuggestionKey: 'sug_1_v2',
          amount: drifted.amount,
          isCredit: false,
        },
      ],
      originalExclusions: snap.exclusions,
      newUnreviewedTxIds: [],
      unchangedByCurrency: {
        RUB: { currency: RUB, count: 46, outflowMinor: '460000', inflowMinor: '0' },
      },
      driftedByCurrency: {
        RUB: { currency: RUB, count: 1, outflowMinor: '10000', inflowMinor: '0' },
      },
      exclusionsByCurrency: snap.exclusionsByCurrency,
    };
    const acceptRec: SelectionAcceptRecord = {
      orgId: snap.orgId,
      connectionId: snap.connectionId,
      reviewId: snap.reviewId,
      snapshotDigest: snap.snapshotDigest,
      intentKey: 'sel_z144',
      intentDigest: 'dig_acc_1',
      actorId: snap.actorId,
      roleId: snap.roleId,
      policyEpoch: 1,
      lastConfirmedVersion: 2,
      decidedAtMs: 1700000001000,
      stoppedReason: null,
      items: unchanged.map((c) => ({
        itemResultKey: `sel_z144:${c.txId}`,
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
      acceptedByCurrency: {
        RUB: { currency: RUB, count: 46, outflowMinor: '460000', inflowMinor: '0' },
      },
      staleByCurrency: {
        RUB: { currency: RUB, count: 1, outflowMinor: '10000', inflowMinor: '0' },
      },
      notStartedByCurrency: {},
      originalExclusions: snap.exclusions,
      exclusionsByCurrency: snap.exclusionsByCurrency,
      replayed: false,
    };

    const transport: BulkDecisionTransportPort = {
      createReview: vi.fn(async () => snap),
      compareReview: vi.fn(async () => cmp),
      acceptSelection: vi.fn(async () => acceptRec),
      readAcceptStatus: vi.fn(async () => acceptRec),
    };
    const ctrl = createBulkDecisionController({ transport, initialScope: mkScope() });
    const el = mountPanel(ctrl);

    const proposals: BulkRowProposal[] = snap.candidates.map((c) => ({
      txId: c.txId,
      rowVersion: 1,
      proposedArticle: c.proposedArticle,
      suggestionKey: c.suggestionKey,
    }));
    await ctrl.createSnapshot({
      connectionId: snap.connectionId,
      accountId: snap.accountId,
      periodStart: snap.periodStart,
      periodEnd: snap.periodEnd,
      criterion: snap.criterion,
      intentKey: 'rev_s1',
      proposals,
    });
    await nextTick();

    expect(el.querySelector('[data-af-bulk-totals]')?.textContent).toContain('Выбрано: 47 из 47');
    expect(el.querySelector('[data-af-bulk-totals]')?.textContent).toContain('Исключено: 3');
    expect(el.querySelector('[data-af-bulk-currency="RUB"]')?.textContent).toContain('470000');

    // Toggle one off -> recalculate -> restore.
    ctrl.toggleCandidate(drifted.txId);
    const afterUncheck = computeSelectedTotals(snap.candidates, ctrl.selectedTxIds.value, 3);
    expect(afterUncheck.selectedCount).toBe(46);
    expect(afterUncheck.byCurrency[0]?.outflowMinor).toBe('460000');
    ctrl.toggleCandidate(drifted.txId);
    expect(ctrl.selectedTxIds.value.size).toBe(47);

    // Drift detected -> old confirmation blocked until explicit selectOnlyUnchanged.
    await ctrl.compareCurrent();
    await nextTick();
    expect(ctrl.requiresFreshConfirm.value).toBe(true);
    expect(await ctrl.acceptSelected({ intentKey: 'sel_z144' })).toBeNull();
    expect(ctrl.errorCode.value).toBe('aifina.bank.stale_confirmation_blocked');

    ctrl.selectOnlyUnchanged();
    expect(ctrl.selectedTxIds.value.size).toBe(46);
    const res = await ctrl.acceptSelected({ intentKey: 'sel_z144' });
    await nextTick();
    expect(res?.acceptedCount).toBe(46);
    expect(res?.staleCount).toBe(1);
    expect(el.querySelector('[data-af-bulk-accept-counts]')?.textContent).toContain('Принято: 46');
    expect(el.querySelector('[data-af-bulk-accept-counts]')?.textContent).toContain('На повторный просмотр: 1');
  });

  it('Z145 & Z147: recovers from 503 unknown outcome, hides foreign org on switch, enforces enqueue permission', async () => {
    const snap = mkSnapshot();
    const acceptRec: SelectionAcceptRecord = {
      orgId: snap.orgId,
      connectionId: snap.connectionId,
      reviewId: snap.reviewId,
      snapshotDigest: snap.snapshotDigest,
      intentKey: 'sel_z145',
      intentDigest: 'dig_acc_2',
      actorId: snap.actorId,
      roleId: snap.roleId,
      policyEpoch: 1,
      lastConfirmedVersion: 2,
      decidedAtMs: 1700000002000,
      stoppedReason: null,
      items: snap.candidates.map((c) => ({
        itemResultKey: `sel_z145:${c.txId}`,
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
      acceptedCount: 47,
      staleCount: 0,
      notStartedCount: 0,
      acceptedByCurrency: snap.candidatesByCurrency,
      staleByCurrency: {},
      notStartedByCurrency: {},
      originalExclusions: snap.exclusions,
      exclusionsByCurrency: snap.exclusionsByCurrency,
      replayed: false,
    };

    const transport: BulkDecisionTransportPort = {
      createReview: vi.fn(async () => snap),
      compareReview: vi.fn(),
      acceptSelection: vi.fn(async () => {
        throw { status: 503, code: 'aifina.net.timeout', message: 'Обрыв ответа' };
      }),
      readAcceptStatus: vi.fn(async () => acceptRec),
      enqueueToPostingQueue: vi.fn(async () => ({
        intentKey: 'q_sel_z145',
        linkedCount: 47,
        exceptionCount: 3,
        postingEnabled: true,
      })),
    };

    const ctrl = createBulkDecisionController({
      transport,
      initialScope: mkScope({ canEnqueue: false }),
    });
    await ctrl.createSnapshot({
      connectionId: snap.connectionId,
      accountId: snap.accountId,
      periodStart: snap.periodStart,
      periodEnd: snap.periodEnd,
      criterion: snap.criterion,
      intentKey: 'rev_z145',
      proposals: [],
    });

    // 503 marks pendingAttempt as unknown_outcome (not lost).
    expect(await ctrl.acceptSelected({ intentKey: 'sel_z145' })).toBeNull();
    expect(ctrl.status.value).toBe('pending_recovery');
    expect(ctrl.pendingAttempt.value?.state).toBe('unknown_outcome');

    // Session expiry scrubs composition but keeps same-org pendingAttempt for recovery.
    ctrl.switchScope(mkScope({ sessionExpired: true, canRead: false, canAccept: false }));
    expect(ctrl.snapshot.value).toBeNull();
    expect(ctrl.pendingAttempt.value?.intentKey).toBe('sel_z145');

    // Re-auth in same org -> recover from history.
    ctrl.switchScope(mkScope({ canEnqueue: false }));
    const recovered = await ctrl.recoverAcceptance('sel_z145');
    expect(recovered?.acceptedCount).toBe(47);
    expect(ctrl.pendingAttempt.value).toBeNull();

    // Enqueue denied without separate canEnqueue permission.
    expect(await ctrl.enqueueAccepted({ queueIntentKey: 'q_sel_z145' })).toBeNull();
    expect(ctrl.status.value).toBe('forbidden');

    // Grant canEnqueue -> succeeds without posting.
    ctrl.switchScope(mkScope({ canEnqueue: true }));
    const enq = await ctrl.enqueueAccepted({ queueIntentKey: 'q_sel_z145' });
    expect(enq?.linkedCount).toBe(47);
    expect(enq?.exceptionCount).toBe(3);

    // Switching org hides everything and clears pendingAttempt.
    ctrl.switchScope(mkScope({ orgId: 'org_01JOTHERORG000000000000002' }));
    expect(ctrl.acceptRecord.value).toBeNull();
    expect(ctrl.pendingAttempt.value).toBeNull();
  });

  it('HTTP adapter matches bank_statements.rs selection-reviews & selection-accepts wire routes', async () => {
    const calls: Array<{ url: string; method: string; headers: Record<string, string>; body?: string }> = [];
    const snap = mkSnapshot();
    const fetchImpl: typeof globalThis.fetch = async (url, init) => {
      const headers = (init?.headers ?? {}) as Record<string, string>;
      calls.push({
        url: String(url),
        method: init?.method ?? 'GET',
        headers,
        ...(typeof init?.body === 'string' ? { body: init.body } : {}),
      });
      if (String(url).endsWith('/selection-reviews') && init?.method === 'POST') {
        return new Response(
          JSON.stringify({
            data: {
              ...snap,
              period: { start: snap.periodStart, end: snap.periodEnd },
            },
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }
      if (String(url).includes('/selection-accepts/')) {
        return new Response(
          JSON.stringify({
            status: 403,
            code: 'aifina.auth.permission_revoked',
            detail: 'Role revoked',
          }),
          { status: 403, headers: { 'content-type': 'application/problem+json' } },
        );
      }
      return new Response('{}', { status: 404, headers: { 'content-type': 'application/json' } });
    };

    const http = httpBulkDecisionTransport({ baseUrl: 'https://api.test', fetchImpl });
    const created = await http.createReview({
      orgId: snap.orgId,
      connectionId: snap.connectionId,
      accountId: snap.accountId,
      periodStart: '2026-12-01',
      periodEnd: '2026-12-31',
      criterion: 'unambiguous_expense',
      intentKey: 'rev_http_1',
      proposals: [],
      createdAtMs: 1700000000000,
    });
    expect(created.reviewId).toBe(snap.reviewId);
    expect(calls[0]?.url).toBe('https://api.test/api/v1/bank/statements/selection-reviews');
    expect(calls[0]?.headers['Idempotency-Key']).toBe('rev_http_1');

    // Negative case: 403 problem+json propagates structured error.
    await expect(
      http.readAcceptStatus({ orgId: snap.orgId, intentKey: 'sel_missing' }),
    ).rejects.toMatchObject({ status: 403, code: 'aifina.auth.permission_revoked' });
  });

  it('Z145 HTTP contract: parseQueueHandoff reads openExclusions and exact linkedCount from live PostingQueueRecord', async () => {
    const snap = mkSnapshot();
    let mode: 'full' | 'partial_zero' | 'priority' = 'full';
    const fetchImpl: typeof globalThis.fetch = async (url, init) => {
      expect(String(url)).toBe('https://api.test/api/v1/bank/statements/posting-queues');
      expect(init?.method).toBe('POST');
      if (mode === 'full') {
        // Exact camelCase shape of crates/aifina-store-sqlite/src/engines/bank/statement/posting_queue.rs::PostingQueueRecord
        return new Response(
          JSON.stringify({
            data: {
              recordKind: 'STATEMENT_POSTING_QUEUE',
              version: 1,
              orgId: snap.orgId,
              connectionId: snap.connectionId,
              intentKey: 'q_live_z145',
              intentDigest: 'dig_q_1',
              acceptIntentKeys: ['sel_z145'],
              actorId: snap.actorId,
              roleId: 'bank_treasury_operator',
              policyEpoch: 1,
              lastConfirmedVersion: 2,
              queuedAtMs: 1700000003000,
              stoppedReason: null,
              items: snap.candidates.map((c) => ({
                itemLinkKey: `q_live_z145:${c.txId}`,
                txId: c.txId,
                sourceAcceptIntentKey: 'sel_z145',
                sourceReviewId: snap.reviewId,
                status: 'linked',
                reason: null,
                draftId: `doc_${c.txId}`,
                documentRevision: 1,
                documentStatus: 'DRAFT',
                journalEntryId: null,
                acceptedArticle: 'rent',
                draftAccountCode: '60.01',
                amountMinor: c.amount.minor,
                currency: 'RUB',
                isCredit: false,
              })),
              linkedCount: 47,
              openCount: 0,
              linkedByCurrency: {},
              openByCurrency: {},
              openExclusions: snap.exclusions.map((e) => ({
                txId: e.txId,
                bookingDate: e.bookingDate,
                rowVersion: e.rowVersion,
                reason: e.reason,
                amountMinor: e.amount.minor,
                currency: 'RUB',
                isCredit: false,
              })),
              exclusionsByCurrency: {},
              journalGroupsCreated: 0,
              replayed: false,
            },
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }
      if (mode === 'partial_zero') {
        return new Response(
          JSON.stringify({
            data: {
              intentKey: 'q_live_zero',
              linkedCount: 0,
              openCount: 2,
              openExclusions: [],
              items: [
                { txId: 'btx_01', status: 'not_started' },
                { txId: 'btx_02', status: 'not_started' },
              ],
            },
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }
      return new Response(
        JSON.stringify({
          data: {
            intentKey: 'q_priority',
            linkedCount: 5,
            openExclusions: [
              { txId: 'bex_01', reason: 'ambiguous' },
              { txId: 'bex_02', reason: 'missing' },
              { txId: 'bex_03', reason: 'conflict' },
            ],
            exceptionCount: 99,
            exceptions: [{ txId: 'legacy_only' }],
            items: [],
          },
        }),
        { status: 200, headers: { 'content-type': 'application/json' } },
      );
    };

    const http = httpBulkDecisionTransport({ baseUrl: 'https://api.test', fetchImpl });
    const full = await http.enqueueToPostingQueue!({
      orgId: snap.orgId,
      queueIntentKey: 'q_live_z145',
      acceptIntentKeys: ['sel_z145'],
      selectedTxIds: snap.candidates.map((c) => c.txId),
      queuedAtMs: 1700000003000,
    });
    expect(full.intentKey).toBe('q_live_z145');
    expect(full.linkedCount).toBe(47);
    expect(full.exceptionCount).toBe(3);

    mode = 'partial_zero';
    const zero = await http.enqueueToPostingQueue!({
      orgId: snap.orgId,
      queueIntentKey: 'q_live_zero',
      acceptIntentKeys: ['sel_z145'],
      selectedTxIds: ['btx_01', 'btx_02'],
      queuedAtMs: 1700000004000,
    });
    expect(zero.linkedCount).toBe(0);
    expect(zero.exceptionCount).toBe(0);

    mode = 'priority';
    const prio = await http.enqueueToPostingQueue!({
      orgId: snap.orgId,
      queueIntentKey: 'q_priority',
      acceptIntentKeys: ['sel_z145'],
      selectedTxIds: [],
      queuedAtMs: 1700000005000,
    });
    expect(prio.exceptionCount).toBe(3);
  });
});
