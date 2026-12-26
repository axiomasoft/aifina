// @vitest-environment happy-dom
import { createApp, h, nextTick, ref } from 'vue';
import { afterEach, describe, expect, it } from 'vitest';
import { AfBudgetPlanFactPanel } from './AfBudgetPlanFactPanel';
import {
  computePlanFactMetrics,
  createBudgetPlanFactController,
  previewRequestAgainstRevision,
  readPlanFactRoute,
  writePlanFactRoute,
  type BudgetPlanFactTransportPort,
  type BudgetPlanRevision,
  type PlanFactProblem,
  type PlanFactScope,
  type PublishPlanInput,
} from './budgetPlanFact';
import type { CurrencyCode, MoneyDto } from '../transport/apiClient';

const RUB = 'RUB' as CurrencyCode;
const rub = (minor: string): MoneyDto => ({ minor: minor as MoneyDto['minor'], currency: RUB });

const CFO_V1_SCOPE_A: PlanFactScope = {
  orgId: 'org_a',
  actorId: 'usr_cfo_a',
  roleId: 'cfo',
  canRead: true,
  canPublish: true,
  policyEpoch: 7,
  allowedPeriods: ['2026-12', '2027-01'],
  clientVersion: '1.0',
};

const CFO_V09_SCOPE_A: PlanFactScope = {
  ...CFO_V1_SCOPE_A,
  clientVersion: '0.9',
};

const INCOMPAT_SCOPE_A: PlanFactScope = {
  ...CFO_V1_SCOPE_A,
  clientVersion: '0.5',
};

const ORG_B_SCOPE: PlanFactScope = {
  ...CFO_V1_SCOPE_A,
  orgId: 'org_b',
  allowedPeriods: ['2026-11'],
};

function makeFakePlanServer(opts: { empty?: boolean; dropNextPublish?: boolean } = {}) {
  let dropNextPublish = opts.dropNextPublish ?? false;
  const revisions: BudgetPlanRevision[] = [];
  const byAttempt = new Map<string, BudgetPlanRevision>();

  if (!opts.empty) {
    const dec: BudgetPlanRevision = {
      orgId: 'org_a',
      revisionId: 'bdr_2026_12_v1',
      versionNo: 1,
      period: '2026-12',
      articleId: 'lim_q',
      articleTitle: 'Статья Q',
      currency: RUB,
      planAmount: rub('10000000'),
      confirmedFact: rub('6000000'),
      reservedAmount: rub('0'),
      requestPolicy: 'SIGNAL',
      executionPolicy: 'BLOCKING_ESCALATE',
      authorId: 'usr_cfo_a',
      basisSummary: 'Утверждение декабря v1',
      validFrom: '2026-12-01',
      validTo: '2026-12-31',
      publishedAt: '2026-12-01T09:00:00Z',
      attemptKey: 'att_dec_v1',
      factBasis: [
        { basisId: 'doc_fact_1', label: 'Подтверждённый расход', amount: rub('6000000'), confirmedAt: '2026-12-20' },
      ],
    };
    revisions.push(dec);
    byAttempt.set(dec.attemptKey, dec);
  }

  const transport: BudgetPlanFactTransportPort = {
    async loadRevisions(scope, period) {
      if (!scope.canRead) {
        throw { status: 403, code: 'aifina.auth.forbidden', message: '403 запрещено', retryable: false } satisfies PlanFactProblem;
      }
      const list = scope.orgId === 'org_a' ? [...revisions] : [];
      const periods = Array.from(new Set(list.map(r => r.period))).sort();
      const filtered = period ? list.filter(r => r.period === period || periods.includes(r.period)) : list;
      return { revisions: filtered, publishedPeriods: periods };
    },

    async publishRevision(scope, input: PublishPlanInput) {
      if (!scope.canPublish) {
        throw { status: 403, code: 'aifina.auth.forbidden', message: 'Нет права публикации', retryable: false } satisfies PlanFactProblem;
      }
      const existing = byAttempt.get(input.attemptKey);
      if (existing) {
        if (existing.planAmount.minor !== input.planAmount.minor || existing.period !== input.period) {
          throw { status: 409, code: 'aifina.idempotency.payload_mismatch', message: 'Ключ занят другим телом', retryable: false } satisfies PlanFactProblem;
        }
        return existing;
      }
      const latestForPeriod = revisions.find(r => r.period === input.period && r.articleId === input.articleId);
      const currentVer = latestForPeriod?.versionNo ?? 0;
      if (input.expectedVersionNo !== currentVer) {
        throw { status: 409, code: 'aifina.treasury.publication_conflict', message: 'Конкурентная публикация: обновите историю версий', retryable: false } satisfies PlanFactProblem;
      }
      const nextVer = currentVer + 1;
      const saved: BudgetPlanRevision = {
        orgId: scope.orgId,
        revisionId: `bdr_${input.period.replace('-', '_')}_v${nextVer}`,
        versionNo: nextVer,
        period: input.period,
        articleId: input.articleId,
        articleTitle: input.articleTitle,
        currency: input.planAmount.currency,
        planAmount: input.planAmount,
        confirmedFact: rub('0'),
        reservedAmount: rub('0'),
        requestPolicy: input.requestPolicy,
        executionPolicy: input.executionPolicy,
        authorId: scope.actorId,
        basisSummary: input.basisSummary,
        validFrom: input.validFrom,
        validTo: input.validTo,
        publishedAt: '2027-01-01T00:01:00Z',
        attemptKey: input.attemptKey,
        factBasis: [],
      };
      revisions.unshift(saved);
      byAttempt.set(saved.attemptKey, saved);
      if (dropNextPublish) {
        dropNextPublish = false;
        throw { status: 503, code: 'aifina.network.dropped', message: 'Публикация прервалась после фиксации', retryable: true, supportRef: 'sup_b47_drop' } satisfies PlanFactProblem;
      }
      return saved;
    },

    async lookupByAttemptKey(scope, attemptKey) {
      if (!scope.canRead) {
        throw { status: 403, code: 'aifina.auth.forbidden', message: '403 запрещено', retryable: false } satisfies PlanFactProblem;
      }
      if (scope.orgId !== 'org_a') return null;
      return byAttempt.get(attemptKey) ?? null;
    },
  };

  return {
    transport,
    effectCount: () => revisions.length,
  };
}

const cleanup: Array<() => void> = [];
afterEach(() => {
  while (cleanup.length > 0) cleanup.pop()?.();
  window.history.replaceState({}, '', '/');
});

function mountPlanFact(
  controller: ReturnType<typeof createBudgetPlanFactController>,
  scope: PlanFactScope,
  showPublishButton = true,
) {
  const host = document.createElement('div');
  document.body.append(host);
  const showRef = ref(showPublishButton);
  const app = createApp({
    render: () =>
      h(AfBudgetPlanFactPanel, {
        controller,
        scope,
        showPublishButton: showRef.value,
      }),
  });
  app.mount(host);
  const unmount = () => {
    app.unmount();
    host.remove();
  };
  cleanup.push(unmount);
  return { host, showRef, unmount };
}

describe('B47b budget plan-fact and version history in Vue (Z130, Z133, Z155)', () => {
  it('Z130 preview against published plan Q shows 1M available, 1M overrun, Signal reserve 11M without transfer', () => {
    const rev: BudgetPlanRevision = {
      orgId: 'org_a',
      revisionId: 'bdr_q_v1',
      versionNo: 1,
      period: '2026-12',
      articleId: 'lim_q',
      articleTitle: 'Статья Q',
      currency: RUB,
      planAmount: rub('10000000'),
      confirmedFact: rub('0'),
      reservedAmount: rub('9000000'),
      requestPolicy: 'SIGNAL',
      executionPolicy: 'BLOCKING_ESCALATE',
      authorId: 'usr_cfo_a',
      basisSummary: 'Z130',
      validFrom: '2026-12-01',
      validTo: '2026-12-31',
      publishedAt: '2026-12-01T09:00:00Z',
      attemptKey: 'att_q_v1',
      factBasis: [],
    };
    const preview = previewRequestAgainstRevision(rev, rub('2000000'));
    expect(preview.availableBefore.minor).toBe('1000000');
    expect(preview.overrun.minor).toBe('1000000');
    expect(preview.projectedReserved.minor).toBe('11000000');
    expect(preview.consequence).toContain('передачи и списания нет');
  });

  it('Z133 Dec v1 (-4M variance) → midnight Jan v2 publish drop/retry → conflict → return to Dec without re-offering publish', async () => {
    // Empty DB shows no hidden default plan, while authorized v1 user CAN publish the first plan (B47B-02)
    const emptySrv = makeFakePlanServer({ empty: true });
    const emptyCtrl = createBudgetPlanFactController(emptySrv.transport, CFO_V1_SCOPE_A);
    await emptyCtrl.load();
    expect(emptyCtrl.phase.value).toBe('empty');
    expect(emptyCtrl.activeRevision.value).toBeNull();
    expect(emptyCtrl.offerRepublishForPeriod.value).toBe(true);
    const mEmpty = createApp({
      render: () =>
        h(AfBudgetPlanFactPanel, {
          controller: emptyCtrl,
          scope: CFO_V1_SCOPE_A,
          showPublishButton: true,
          onPublishDraft: () => ({
            attemptKey: 'att_first_empty',
            period: '2026-12',
            articleId: 'lim_q',
            articleTitle: 'Статья Q',
            expectedVersionNo: 0,
            planAmount: rub('10000000'),
            requestPolicy: 'SIGNAL' as const,
            executionPolicy: 'BLOCKING_ESCALATE' as const,
            basisSummary: 'Первая публикация',
            validFrom: '2026-12-01',
            validTo: '2026-12-31',
          }),
        }),
    });
    const emptyHost = document.createElement('div');
    document.body.append(emptyHost);
    mEmpty.mount(emptyHost);
    await nextTick();
    expect(emptyHost.querySelector('[data-af-plan-publish-btn]')).not.toBeNull();
    mEmpty.unmount();
    emptyHost.remove();

    // Populated DB: Dec v1 plan 10M, fact 6M -> -4M variance
    const srv = makeFakePlanServer({ dropNextPublish: true });
    let clockMs = 9_000_000;
    const ctrl = createBudgetPlanFactController(srv.transport, CFO_V1_SCOPE_A, () => clockMs);
    await ctrl.load('2026-12');
    const decRev = ctrl.activeRevision.value!;
    expect(computePlanFactMetrics(decRev).varianceFactMinusPlan.minor).toBe('-4000000');
    const m1 = mountPlanFact(ctrl, CFO_V1_SCOPE_A);
    await nextTick();
    expect(m1.host.querySelector('[data-af-plan-variance]')?.textContent).toContain('−');
    expect(m1.host.querySelector('[data-af-plan-policies]')?.textContent).toBe('SIGNAL / BLOCKING_ESCALATE');

    // Cross midnight to Jan v2 (12M, new policy), publish drops with 503
    const janPub = await ctrl.publish({
      attemptKey: 'att_jan_v2',
      period: '2027-01',
      articleId: 'lim_q',
      articleTitle: 'Статья Q',
      expectedVersionNo: 0,
      planAmount: rub('12000000'),
      requestPolicy: 'BLOCKING_ESCALATE',
      executionPolicy: 'BLOCKING_ESCALATE',
      basisSummary: 'Бюджет января v2',
      validFrom: '2027-01-01',
      validTo: '2027-01-31',
    });
    expect(janPub).toBeNull();
    expect(ctrl.phase.value).toBe('unknown_outcome');
    expect(srv.effectCount()).toBe(2);
    m1.unmount();

    // Second device / remount recovers by attempt key
    clockMs += 120;
    const recovered = await ctrl.recoverByAttemptKey('att_jan_v2');
    expect(recovered?.period).toBe('2027-01');
    expect(recovered?.planAmount.minor).toBe('12000000');
    expect(srv.effectCount()).toBe(2);
    expect(ctrl.lastRecoverySeconds.value).toBe(0.12);
    const z133RecoverySecs = ctrl.lastRecoverySeconds.value;

    // Competing publish on stale expectedVersionNo=0 sees 409 conflict
    const conflict = await ctrl.publish({
      attemptKey: 'att_jan_competitor',
      period: '2027-01',
      articleId: 'lim_q',
      articleTitle: 'Статья Q',
      expectedVersionNo: 0,
      planAmount: rub('13000000'),
      requestPolicy: 'SIGNAL',
      executionPolicy: 'SIGNAL',
      basisSummary: 'Конкурент',
      validFrom: '2027-01-01',
      validTo: '2027-01-31',
    });
    expect(conflict).toBeNull();
    expect(ctrl.phase.value).toBe('conflict');

    // Return to December: exact same -4M variance and publish NOT offered again!
    ctrl.selectPeriod('2026-12');
    expect(ctrl.activeRevision.value?.revisionId).toBe('bdr_2026_12_v1');
    expect(computePlanFactMetrics(ctrl.activeRevision.value!).varianceFactMinusPlan.minor).toBe('-4000000');
    expect(ctrl.offerRepublishForPeriod.value).toBe(false);

    // Deep-link strips monetary amounts and restores attempt key
    window.history.replaceState({}, '', '/?period=2027-01&attemptKey=att_jan_v2&planMinor=12000000');
    writePlanFactRoute({ period: '2027-01', attemptKey: 'att_jan_v2' });
    expect(window.location.search).not.toContain('planMinor');
    expect(await ctrl.restoreFromRoute(readPlanFactRoute())).toBe('att_jan_v2');

    // Rollback mode hides publish button while keeping read-only history
    const m2 = mountPlanFact(ctrl, CFO_V1_SCOPE_A, false);
    await nextTick();
    expect(m2.host.querySelector('[data-af-plan-publish-btn]')).toBeNull();
    expect(m2.host.querySelector('[data-af-plan-history]')).not.toBeNull();

    console.info(
      'B47B_METRICS',
      JSON.stringify({
        z133_recovery_secs: z133RecoverySecs,
        z133_effects_after_drop_and_recover: srv.effectCount(),
        z133_dec_variance_minor: computePlanFactMetrics(decRev).varianceFactMinusPlan.minor,
        z133_jan_plan_minor: recovered?.planAmount.minor,
      }),
    );
  });

  it('Z155 client compatibility: v0.9 read-only, org switch clears report, incompatible v0.5 blocked without losing server log', async () => {
    const srv = makeFakePlanServer();
    const ctrl = createBudgetPlanFactController(srv.transport, CFO_V1_SCOPE_A);
    await ctrl.load('2026-12');
    expect(ctrl.activeRevision.value?.revisionId).toBe('bdr_2026_12_v1');

    // Compatible older client v0.9: reads prior outcome under current permission, writes blocked
    ctrl.setScope(CFO_V09_SCOPE_A);
    expect(ctrl.compatibility.value.mode).toBe('old_client_new_core');
    expect(ctrl.compatibility.value.readAllowed).toBe(true);
    expect(ctrl.compatibility.value.writeAllowed).toBe(false);
    expect(await ctrl.recoverByAttemptKey('att_dec_v1')).not.toBeNull();
    const blockedWrite = await ctrl.publish({
      attemptKey: 'att_v09_write',
      period: '2027-01',
      articleId: 'lim_q',
      articleTitle: 'Статья Q',
      expectedVersionNo: 0,
      planAmount: rub('12000000'),
      requestPolicy: 'SIGNAL',
      executionPolicy: 'SIGNAL',
      basisSummary: 'Попытка старого клиента',
      validFrom: '2027-01-01',
      validTo: '2027-01-31',
    });
    expect(blockedWrite).toBeNull();
    expect(srv.effectCount()).toBe(1);

    // Org switch clears report & restores allowed period
    ctrl.setScope({ ...ORG_B_SCOPE, clientVersion: '1.0' });
    expect(ctrl.activeRevision.value).toBeNull();
    expect(ctrl.revisions.value).toEqual([]);
    expect(ctrl.activePeriod.value).toBe('2026-11');

    // Return to org A then open unsupported v0.5 -> blocked, server effect intact
    ctrl.setScope(INCOMPAT_SCOPE_A);
    expect(ctrl.phase.value).toBe('incompatible');
    expect(ctrl.compatibility.value.readAllowed).toBe(false);
    expect(ctrl.compatibility.value.writeAllowed).toBe(false);
    expect(ctrl.activeRevision.value).toBeNull();
    expect(srv.effectCount()).toBe(1);
  });
});
