// @vitest-environment happy-dom
import {createApp, nextTick, type App} from 'vue';
import {afterEach, describe, expect, it} from 'vitest';
import {AfBudgetPlanFactPanel} from '../bank/AfBudgetPlanFactPanel';
import {
  createBudgetPlanFactController,
  type BudgetPlanFactTransportPort,
  type BudgetPlanRevision,
  type PlanFactScope,
} from '../bank/budgetPlanFact';
import type {CurrencyCode, MoneyDto} from '../transport/apiClient';

const ORG_A = 'org_01J000000000000000000000A1';
const RUB = 'RUB' as CurrencyCode;
const rub = (minor: string): MoneyDto => ({minor: minor as MoneyDto['minor'], currency: RUB});

function decV1(): BudgetPlanRevision {
  return {
    revisionId: 'rev_dec_v1',
    orgId: ORG_A,
    period: '2026-12',
    versionNo: 1,
    articleId: 'art_rent',
    articleTitle: 'Аренда',
    currency: RUB,
    attemptKey: 'pub_dec_v1',
    planAmount: rub('10000000'),
    confirmedFact: rub('6000000'),
    reservedAmount: rub('0'),
    requestPolicy: 'SIGNAL',
    executionPolicy: 'SIGNAL',
    authorId: 'usr_cfo',
    basisSummary: 'Бюджет декабря v1',
    publishedAt: '2026-12-01T09:00:00Z',
    validFrom: '2026-12-01',
    validTo: '2026-12-31',
    factBasis: [
      {
        basisId: 'mov_1',
        label: 'Движение аренды',
        amount: rub('6000000'),
        confirmedAt: '2026-12-15T10:00:00Z',
      },
    ],
  };
}

function janV2(): BudgetPlanRevision {
  return {
    ...decV1(),
    revisionId: 'rev_jan_v2',
    period: '2027-01',
    versionNo: 2,
    attemptKey: 'pub_jan_v2',
    planAmount: rub('12000000'),
    confirmedFact: rub('0'),
    basisSummary: 'Бюджет января v2',
    publishedAt: '2026-12-31T23:59:00Z',
    validFrom: '2027-01-01',
    validTo: '2027-01-31',
    factBasis: [],
  };
}

async function flush(ticks = 6): Promise<void> {
  for (let i = 0; i < ticks; i++) {
    await Promise.resolve();
    await nextTick();
  }
}

const mountedApps: Array<{app: App; host: HTMLElement}> = [];

describe('cfoBdds (L25b / Z191)', () => {
  afterEach(() => {
    while (mountedApps.length > 0) {
      const entry = mountedApps.pop()!;
      entry.app.unmount();
      entry.host.remove();
    }
  });

  it('exposes aifina.cfo.bdds + explain_variance and keeps Dec v1 variance -4000000 separate from Jan v2', async () => {
    const revisions = [decV1(), janV2()];
    const transport: BudgetPlanFactTransportPort = {
      loadRevisions: async () => ({
        revisions,
        publishedPeriods: ['2026-12', '2027-01'],
      }),
      publishRevision: async () => {
        throw new Error('read-only');
      },
      lookupByAttemptKey: async () => null,
    };

    const scope: PlanFactScope = {
      orgId: ORG_A,
      actorId: 'usr_cfo',
      roleId: 'cfo',
      canRead: true,
      canPublish: false,
      policyEpoch: 7,
      allowedPeriods: ['2026-12', '2027-01'],
      clientVersion: '1.0',
    };
    const ctrl = createBudgetPlanFactController(transport, scope);
    await ctrl.load('2026-12');
    const host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfBudgetPlanFactPanel, {controller: ctrl, scope, showPublishButton: false});
    app.mount(host);
    mountedApps.push({app, host});
    await flush();

    expect(host.querySelector('[data-af-screen-id="aifina.cfo.bdds"]')).not.toBeNull();
    expect(host.querySelector('[data-af-action-id="explain_variance"]')).not.toBeNull();
    expect(host.querySelector('[data-af-plan-period-version]')?.textContent).toContain('2026-12 · v1');
    expect(host.querySelector('[data-af-plan-variance]')?.textContent).toContain('40');

    // Switch to Jan v2, then return to Dec v1 -> Jan plan must never replace Dec.
    ctrl.selectRevision('rev_jan_v2');
    await flush();
    expect(host.querySelector('[data-af-plan-period-version]')?.textContent).toContain('2027-01 · v2');
    ctrl.selectRevision('rev_dec_v1');
    await flush();
    expect(host.querySelector('[data-af-plan-period-version]')?.textContent).toContain('2026-12 · v1');
    expect(host.querySelector('[data-af-plan-fact-basis]')?.textContent).toContain('Движение аренды');

    // Revoking read permission hides all movement fields.
    ctrl.setScope({...scope, canRead: false});
    await flush();
    expect(host.querySelector('[data-af-plan-fact-basis]')).toBeNull();
    expect(host.querySelector('[data-af-plan-variance]')).toBeNull();
  });

  it('shows empty-state step Выбрать опубликованный план when no plan is published', async () => {
    const transport: BudgetPlanFactTransportPort = {
      loadRevisions: async () => ({
        revisions: [],
        publishedPeriods: [],
      }),
      publishRevision: async () => {
        throw new Error('read-only');
      },
      lookupByAttemptKey: async () => null,
    };

    const scope: PlanFactScope = {
      orgId: ORG_A,
      actorId: 'usr_cfo',
      roleId: 'cfo',
      canRead: true,
      canPublish: false,
      policyEpoch: 7,
      allowedPeriods: ['2026-12'],
      clientVersion: '1.0',
    };
    const ctrl = createBudgetPlanFactController(transport, scope);
    await ctrl.load('2026-12');
    const host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfBudgetPlanFactPanel, {controller: ctrl, scope, showPublishButton: false});
    app.mount(host);
    mountedApps.push({app, host});
    await flush();

    const btn = host.querySelector<HTMLButtonElement>('[data-af-plan-select-published]');
    expect(btn?.textContent).toBe('Выбрать опубликованный план');
    expect(btn?.getAttribute('data-af-action-id')).toBe('explain_variance');
    expect(host.querySelector('[data-af-plan-variance]')).toBeNull();
  });
});
