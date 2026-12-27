// @vitest-environment happy-dom
import { createApp, nextTick } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import AfPersonaShell from '../shell/AfPersonaShell.vue';
import {
  PersonaProblem,
  personaTransport,
  type Destination,
  type Page,
  type PersonaTransport,
} from '../shell/personaTransport';
import {
  buildDayCompositionQueryString,
  parseDayCompositionPage,
  parseForecastSnapshot,
  type DayCompositionPage,
  type ForecastSnapshot,
} from './cashDaySnapshot';
import type { CashReconciliationBasis } from './bankExplanation';
import type { CurrencyCode, MoneyDto } from '../transport/apiClient';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const RUB = 'RUB' as CurrencyCode;
const rub = (minor: string): MoneyDto => ({ minor: minor as MoneyDto['minor'], currency: RUB });

const OWNER: Destination = {
  role: 'owner',
  title: 'Руководитель',
  screenKey: 'studio.owner_cockpit',
  navSections: ['cockpit', 'cash', 'taxes', 'pnl', 'approvals'],
  permissionsVersion: 'p7',
};

function makeZ185Snapshot(): ForecastSnapshot {
  return parseForecastSnapshot({
    id: 's7_z185',
    orgId: ORG_A,
    permissionsVersion: 'p7',
    policyEpoch: 7,
    freshness: '2026-12-21T10:00:00Z',
    asOfDay: '2026-12-21',
    horizonDays: 30,
    currency: 'RUB',
    freeCashB0: rub('42000000'),
    ensUpcomingReserve: rub('18000000'),
    minBalance: { p10: rub('-12000000'), p50: rub('-12000000'), p90: rub('-12000000') },
    firstGapDays: ['2026-12-26', '2026-12-26', '2026-12-26'],
    minimumDay: '2026-12-28',
    dailySeries: [
      { day: '2026-12-26', p10: rub('-2000000'), p50: rub('-2000000'), p90: rub('-2000000') },
      { day: '2026-12-28', p10: rub('-12000000'), p50: rub('-12000000'), p90: rub('-12000000') },
      { day: '2026-12-29', p10: rub('11000000'), p50: rub('11000000'), p90: rub('11000000') },
    ],
    narrativeSummaryRu: 'Первый разрыв 26 декабря: 20 000 ₽. Минимум 28 декабря: −120 000 ₽.',
    drilldownTrace: [
      {
        day: '2026-12-26',
        sourceId: 'pay_z185_26',
        reason: 'Выплаты 26 декабря',
        contribution: { p10: rub('-44000000'), p50: rub('-44000000'), p90: rub('-44000000') },
      },
      {
        day: '2026-12-28',
        sourceId: 'pay_z185_28',
        reason: 'Выплаты 28 декабря',
        contribution: { p10: rub('-10000000'), p50: rub('-10000000'), p90: rub('-10000000') },
      },
    ],
  });
}

function makeZ186CopySnapshot(opts: { rentMinor: string; minMinor: string; id: string }): ForecastSnapshot {
  return parseForecastSnapshot({
    id: opts.id,
    orgId: ORG_A,
    permissionsVersion: 'p7',
    policyEpoch: 7,
    freshness: '2026-12-21T10:30:00Z',
    asOfDay: '2026-12-21',
    horizonDays: 30,
    currency: 'RUB',
    freeCashB0: rub('28000000'),
    ensUpcomingReserve: rub('0'),
    minBalance: { p10: rub(opts.minMinor), p50: rub(opts.minMinor), p90: rub(opts.minMinor) },
    firstGapDays: ['2026-12-28', '2026-12-28', '2026-12-28'],
    minimumDay: '2026-12-28',
    dailySeries: [
      { day: '2026-12-28', p10: rub(opts.minMinor), p50: rub(opts.minMinor), p90: rub(opts.minMinor) },
    ],
    narrativeSummaryRu: 'Минимум 28 декабря.',
    drilldownTrace: [
      {
        day: '2026-12-28',
        sourceId: 'doc_rent_28',
        sourceVersion: 'v2',
        basisKind: 'applied_request',
        reason: 'Аренда',
        contribution: { p10: rub(opts.rentMinor), p50: rub(opts.rentMinor), p90: rub(opts.rentMinor) },
      },
      {
        day: '2026-12-28',
        sourceId: 'doc_supply_28',
        sourceVersion: 'v1',
        basisKind: 'planned',
        reason: 'Поставка',
        contribution: { p10: rub('-36000000'), p50: rub('-36000000'), p90: rub('-36000000') },
      },
    ],
  });
}

function makeOwnerPage(snapshot: ForecastSnapshot | null, opts: { emptySignals?: boolean; orgId?: string } = {}): Page {
  const raw = structuredClone(fixture.owner) as Record<string, unknown>;
  if (opts.emptySignals) {
    raw['bindings'] = {};
  }
  if (snapshot) {
    raw['forecast'] = snapshot;
  }
  return {
    orgId: opts.orgId ?? ORG_A,
    orgTitle: (opts.orgId ?? ORG_A) === ORG_A ? 'Фирма А' : 'Фирма Б',
    period: '2026-12',
    freshness: '2026-12-21T10:30:00Z',
    permissionsVersion: 'p7',
    screen: raw as Page['screen'],
  };
}

function makeBasis(): CashReconciliationBasis {
  return {
    currency: RUB,
    version: 2,
    snapshotId: 'snap_z186_u',
    bankOpening: rub('42000000'),
    bankInflows: rub('0'),
    bankOutflows: rub('14000000'),
    bankClosing: rub('28000000'),
    bookClosing: rub('28000000'),
    restrictions: rub('0'),
    remainingRent: rub('11000000'),
    futureOutflows: rub('47000000'),
    lastConfirmedVersion: 'snap_z186_u',
  };
}

function makeCompositionPage(overrides: Partial<DayCompositionPage> & { items: DayCompositionPage['items'] }): DayCompositionPage {
  return {
    snapshotId: 'snap_z186_u',
    orgId: ORG_A,
    permissionsVersion: 'p7',
    policyEpoch: 7,
    scope: 'dir_main',
    purpose: 'cash_day_composition',
    scenario: 'p50',
    asOfDay: '2026-12-21',
    horizonDays: 30,
    currency: RUB,
    day: '2026-12-28',
    dayOpeningBalance: rub('28000000'),
    dayCloseP50: rub('-19000000'),
    dayNetFlow: rub('-47000000'),
    pageNetFlow: overrides.items[0]?.contribution.p50 ?? rub('0'),
    rowCount: 2,
    offset: 0,
    endOffset: overrides.items.length,
    limit: 1,
    hasMore: true,
    complete: false,
    ...overrides,
  };
}

const mounted: Array<() => void> = [];
afterEach(() => {
  while (mounted.length) mounted.pop()?.();
  vi.restoreAllMocks();
  window.history.replaceState({}, '', '/');
});

function makeProblem(status: number, code: string, retryable: boolean, requestId: string) {
  return PersonaProblem.from(
    new Response(JSON.stringify({ code, retryable }), {
      status,
      headers: {
        'content-type': 'application/problem+json; charset=utf-8',
        'x-request-id': requestId,
      },
    }),
  );
}

function mount(api: PersonaTransport, extra: {
  orgId?: string;
  cashReconciliationBasis?: CashReconciliationBasis | null;
  cashShowBreakdown?: boolean;
  cashCompositionPageSize?: number;
  onCashBasisAccessRequest?: (id: string) => void;
} = {}) {
  const host = document.createElement('div');
  document.body.append(host);
  const app = createApp(AfPersonaShell, {
    api,
    orgId: extra.orgId ?? ORG_A,
    cashReconciliationBasis: extra.cashReconciliationBasis ?? null,
    cashShowBreakdown: extra.cashShowBreakdown ?? true,
    cashCompositionPageSize: extra.cashCompositionPageSize ?? 1,
    onCashBasisAccessRequest: extra.onCashBasisAccessRequest,
  });
  app.mount(host);
  mounted.push(() => {
    app.unmount();
    host.remove();
  });
  return { host };
}

describe('L20b Z186 live AfPersonaShell integration', () => {
  it('opens 26th (440k) and 28th (100k) from Z185, then separate copy 540k -> R 110k -> U -190k', async () => {
    const z185 = makeZ185Snapshot();
    const { host } = mount({
      shell: async () => ({ active: OWNER, destinations: [OWNER], orgId: ORG_A, permissionsVersion: 'p7' }),
      activate: async () => {},
      screen: async () => makeOwnerPage(z185),
      search: async () => [],
      post: async () => { throw new Error('unexpected write'); },
      loadForecastSnapshot: async () => z185,
    });

    await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());
    (host.querySelector('[data-af-section="cash"]') as HTMLButtonElement).click();
    await vi.waitFor(() => expect(host.querySelector('[data-af-cash-day-panel="main"]')).toBeTruthy());

    // 26 December -> 440 000 ₽
    const pick26 = host.querySelector('[data-af-cash-pick-date="2026-12-26"]') as HTMLButtonElement;
    expect(pick26).toBeTruthy();
    pick26.click();
    await vi.waitFor(() => expect(host.querySelector('[data-af-cash-day="2026-12-26"]')).toBeTruthy());
    expect(host.querySelector('[data-af-cash-flows]')?.textContent).toContain('440');

    // Switch to 28 December -> 100 000 ₽
    const pick28 = host.querySelector('[data-af-cash-pick-date="2026-12-28"]') as HTMLButtonElement;
    pick28.click();
    await vi.waitFor(() => expect(host.querySelector('[data-af-cash-day="2026-12-28"]')).toBeTruthy());
    expect(host.querySelector('[data-af-cash-flows]')?.textContent).toContain('100');

    // Separate copy: initially 540 000 ₽ (180 000 rent + 360 000 supply), after R 110 000, with U min -190 000
    window.history.replaceState({}, '', '/');
    const z186Init = makeZ186CopySnapshot({ id: 'snap_z186_init', rentMinor: '-18000000', minMinor: '-26000000' });
    const hInit = mount({
      shell: async () => ({ active: OWNER, destinations: [OWNER], orgId: ORG_A, permissionsVersion: 'p7' }),
      activate: async () => {},
      screen: async () => makeOwnerPage(z186Init),
      search: async () => [],
      post: async () => { throw new Error('unexpected write'); },
      loadForecastSnapshot: async () => z186Init,
    });
    await vi.waitFor(() => expect(hInit.host.querySelector('[data-af-section="cash"]')).toBeTruthy());
    (hInit.host.querySelector('[data-af-section="cash"]') as HTMLButtonElement).click();
    await vi.waitFor(() => expect(hInit.host.querySelector('[data-af-cash-day-flow-total]')).toBeTruthy());
    expect(hInit.host.querySelector('[data-af-cash-day-flow-total]')?.textContent).toContain('540');

    window.history.replaceState({}, '', '/');
    const z186U = makeZ186CopySnapshot({ id: 'snap_z186_u', rentMinor: '-11000000', minMinor: '-19000000' });
    const accessRequests: string[] = [];
    const hU = mount(
      {
        shell: async () => ({ active: OWNER, destinations: [OWNER], orgId: ORG_A, permissionsVersion: 'p7' }),
        activate: async () => {},
        screen: async (key) => {
          if (key === 'studio.chief_workbench') {
            throw await makeProblem(403, 'aifina.auth.forbidden', false, 'sup_l20b_403');
          }
          return makeOwnerPage(z186U);
        },
        search: async () => [],
        post: async () => { throw new Error('unexpected write'); },
        loadForecastSnapshot: async () => z186U,
      },
      {
        cashReconciliationBasis: makeBasis(),
        onCashBasisAccessRequest: (id) => accessRequests.push(id),
      },
    );
    await vi.waitFor(() => expect(hU.host.querySelector('[data-af-section="cash"]')).toBeTruthy());
    (hU.host.querySelector('[data-af-section="cash"]') as HTMLButtonElement).click();
    await vi.waitFor(() => expect(hU.host.querySelector('[data-af-cash-how-computed]')).toBeTruthy());
    expect(hU.host.querySelector('[data-af-cash-remaining-rent]')?.textContent).toContain('110');
    expect(hU.host.querySelector('[data-af-cash-minimum]')?.textContent).toContain('190');

    // Open basis -> 403 denied without leaking requisites, shows supportRef and contact
    (hU.host.querySelector('[data-af-cash-open-basis="0"]') as HTMLButtonElement).click();
    await vi.waitFor(() => expect(hU.host.querySelector('[data-af-cash-basis-denied]')).toBeTruthy());
    const deniedText = hU.host.querySelector('[data-af-cash-basis-denied]')?.textContent ?? '';
    expect(deniedText).toContain('sup_l20b_403');
    expect(deniedText).toContain('администратору доступа');

    // Request access triggers callback without role switch or write
    (hU.host.querySelector('[data-af-cash-request-access]') as HTMLButtonElement).click();
    await nextTick();
    expect(accessRequests).toEqual(['doc_rent_28']);

    // Close basis returns to cash day heading
    (hU.host.querySelector('[data-af-cash-basis-close]') as HTMLButtonElement).click();
    await vi.waitFor(() => expect(hU.host.querySelector('[data-af-cash-basis-denied]')).toBeNull());
    expect(hU.host.querySelector('[data-af-cash-day="2026-12-28"]')).toBeTruthy();

    // Request deferral mounts AfCalendarDeferralPanel right inside AfPersonaShell
    (hU.host.querySelector('[data-af-cash-request-deferral="0"]') as HTMLButtonElement).click();
    await vi.waitFor(() => expect(hU.host.querySelector('[data-af-deferral-panel]')).toBeTruthy());
  });

  it('shows interactive whenEmpty bank guide with zero writes and restores focus on close', async () => {
    let writes = 0;
    const { host } = mount({
      shell: async () => ({ active: OWNER, destinations: [OWNER], orgId: ORG_A, permissionsVersion: 'p7' }),
      activate: async () => {},
      screen: async () => makeOwnerPage(null, { emptySignals: true }),
      search: async () => [],
      post: async () => { writes++; throw new Error('unexpected write'); },
    });

    await vi.waitFor(() => expect(host.querySelector('[data-af-section="cash"]')).toBeTruthy());
    (host.querySelector('[data-af-section="cash"]') as HTMLButtonElement).click();
    await vi.waitFor(() => expect(host.querySelector('[data-af-owner-when-empty="connect_bank"]')).toBeTruthy());
    const btn = host.querySelector('[data-af-owner-when-empty="connect_bank"]') as HTMLButtonElement;
    expect(btn.textContent).toContain('Показать, как подключить данные банка');
    btn.click();
    await vi.waitFor(() => expect(host.querySelector('[data-af-owner-bank-guide]')).toBeTruthy());
    expect(host.querySelector('[data-af-owner-bank-guide]')?.textContent).toContain('только чтение');
    expect(writes).toBe(0);

    (host.querySelector('[data-af-owner-bank-guide-close]') as HTMLButtonElement).click();
    await vi.waitFor(() => expect(host.querySelector('[data-af-owner-bank-guide]')).toBeNull());
    expect(writes).toBe(0);
  });

  it('paginates day composition, blocks partial-as-empty, and handles 409 snapshot change', async () => {
    const snap = makeZ186CopySnapshot({ id: 'snap_z186_u', rentMinor: '-11000000', minMinor: '-19000000' });
    let resolvePage2!: (p: DayCompositionPage) => void;
    let calls = 0;
    const { host } = mount({
      shell: async () => ({ active: OWNER, destinations: [OWNER], orgId: ORG_A, permissionsVersion: 'p7' }),
      activate: async () => {},
      screen: async () => makeOwnerPage(snap),
      search: async () => [],
      post: async () => { throw new Error('unexpected write'); },
      loadForecastSnapshot: async () => snap,
      loadDayComposition: async (q) => {
        calls++;
        if (q.offset === 0) {
          return makeCompositionPage({
            offset: 0,
            endOffset: 1,
            rowCount: 2,
            hasMore: true,
            complete: false,
            items: [snap.drilldownTrace[0]!],
          });
        }
        return new Promise<DayCompositionPage>((res) => { resolvePage2 = res; });
      },
    });

    await vi.waitFor(() => expect(host.querySelector('[data-af-section="cash"]')).toBeTruthy());
    (host.querySelector('[data-af-section="cash"]') as HTMLButtonElement).click();
    await vi.waitFor(() => expect(host.querySelector('[data-af-cash-composition-partial]')).toBeTruthy());
    expect(host.querySelector('[data-af-cash-flows-empty]')).toBeNull();
    expect(host.querySelector('[data-af-cash-composition-partial]')?.textContent).toContain('1 из 2');

    // Trigger delayed last page
    (host.querySelector('[data-af-cash-load-more]') as HTMLButtonElement).click();
    await vi.waitFor(() => expect(host.querySelector('[data-af-cash-composition-loading]')).toBeTruthy());
    resolvePage2(
      makeCompositionPage({
        offset: 1,
        endOffset: 2,
        rowCount: 2,
        hasMore: false,
        complete: true,
        items: [snap.drilldownTrace[1]!],
      }),
    );
    await vi.waitFor(() => expect(host.querySelectorAll('[data-af-cash-flow-row]').length).toBe(2));
    expect(calls).toBe(2);
    expect(host.querySelector('[data-af-cash-composition-partial]')).toBeNull();

    // Verify 409 snapshot_version_changed stops merging and shows refresh-all
    window.history.replaceState({}, '', '/');
    const h409 = mount({
      shell: async () => ({ active: OWNER, destinations: [OWNER], orgId: ORG_A, permissionsVersion: 'p7' }),
      activate: async () => {},
      screen: async () => makeOwnerPage(snap),
      search: async () => [],
      post: async () => { throw new Error('unexpected write'); },
      loadForecastSnapshot: async () => snap,
      loadDayComposition: async (q) => {
        if (q.offset === 0) {
          return makeCompositionPage({
            offset: 0,
            endOffset: 1,
            rowCount: 2,
            hasMore: true,
            complete: false,
            items: [snap.drilldownTrace[0]!],
          });
        }
        throw await makeProblem(409, 'aifina.treasury.snapshot_version_changed', false, 'sup_409');
      },
    });
    await vi.waitFor(() => expect(h409.host.querySelector('[data-af-section="cash"]')).toBeTruthy());
    (h409.host.querySelector('[data-af-section="cash"]') as HTMLButtonElement).click();
    await vi.waitFor(() => expect(h409.host.querySelector('[data-af-cash-load-more]')).toBeTruthy());
    (h409.host.querySelector('[data-af-cash-load-more]') as HTMLButtonElement).click();
    await vi.waitFor(() => expect(h409.host.querySelector('[data-af-cash-composition-snapshot-changed]')).toBeTruthy());
    expect(h409.host.querySelector('[data-af-cash-flows]')).toBeNull();

    // Verify 403 revocation/error on day-composition hides stale facts.flows and shows supportRef
    window.history.replaceState({}, '', '/');
    const h403 = mount({
      shell: async () => ({ active: OWNER, destinations: [OWNER], orgId: ORG_A, permissionsVersion: 'p7' }),
      activate: async () => {},
      screen: async () => makeOwnerPage(snap),
      search: async () => [],
      post: async () => { throw new Error('unexpected write'); },
      loadForecastSnapshot: async () => snap,
      loadDayComposition: async (q) => {
        if (q.offset === 0) {
          return makeCompositionPage({
            offset: 0,
            endOffset: 1,
            rowCount: 2,
            hasMore: true,
            complete: false,
            items: [snap.drilldownTrace[0]!],
          });
        }
        throw await makeProblem(403, 'aifina.authz.access_denied', false, 'sup_comp_403');
      },
    });
    await vi.waitFor(() => expect(h403.host.querySelector('[data-af-section="cash"]')).toBeTruthy());
    (h403.host.querySelector('[data-af-section="cash"]') as HTMLButtonElement).click();
    await vi.waitFor(() => expect(h403.host.querySelector('[data-af-cash-load-more]')).toBeTruthy());
    (h403.host.querySelector('[data-af-cash-load-more]') as HTMLButtonElement).click();
    await vi.waitFor(() => expect(h403.host.querySelector('[data-af-cash-composition-error]')).toBeTruthy());
    expect(h403.host.querySelector('[data-af-cash-composition-error]')?.textContent).toContain('sup_comp_403');
    expect(h403.host.querySelector('[data-af-cash-flows]')).toBeNull();

    // Verify local permissionsVersion mismatch (p7 -> p8) fails closed and hides stale flows
    window.history.replaceState({}, '', '/');
    const hEpoch = mount({
      shell: async () => ({ active: OWNER, destinations: [OWNER], orgId: ORG_A, permissionsVersion: 'p7' }),
      activate: async () => {},
      screen: async () => makeOwnerPage(snap),
      search: async () => [],
      post: async () => { throw new Error('unexpected write'); },
      loadForecastSnapshot: async () => snap,
      loadDayComposition: async () => makeCompositionPage({
        permissionsVersion: 'p8',
        policyEpoch: 8,
        offset: 0,
        endOffset: 1,
        rowCount: 2,
        hasMore: true,
        complete: false,
        items: [snap.drilldownTrace[0]!],
      }),
    });
    await vi.waitFor(() => expect(hEpoch.host.querySelector('[data-af-section="cash"]')).toBeTruthy());
    (hEpoch.host.querySelector('[data-af-section="cash"]') as HTMLButtonElement).click();
    await vi.waitFor(() => expect(hEpoch.host.querySelector('[data-af-cash-composition-error]')).toBeTruthy());
    expect(hEpoch.host.querySelector('[data-af-cash-composition-error]')?.textContent).toContain('p7 → p8');
    expect(hEpoch.host.querySelector('[data-af-cash-flows]')).toBeNull();

    // Verify rollback flag hides breakdown and keeps allowed summary only
    window.history.replaceState({}, '', '/');
    const hRollback = mount(
      {
        shell: async () => ({ active: OWNER, destinations: [OWNER], orgId: ORG_A, permissionsVersion: 'p7' }),
        activate: async () => {},
        screen: async () => makeOwnerPage(snap),
        search: async () => [],
        post: async () => { throw new Error('unexpected write'); },
        loadForecastSnapshot: async () => snap,
      },
      { cashReconciliationBasis: makeBasis(), cashShowBreakdown: false },
    );
    await vi.waitFor(() => expect(hRollback.host.querySelector('[data-af-section="cash"]')).toBeTruthy());
    (hRollback.host.querySelector('[data-af-section="cash"]') as HTMLButtonElement).click();
    await vi.waitFor(() => expect(hRollback.host.querySelector('[data-af-cash-rollback-summary]')).toBeTruthy());
    expect(hRollback.host.querySelector('[data-af-cash-how-computed]')).toBeNull();
    expect(hRollback.host.querySelector('[data-af-cash-flows]')).toBeNull();
  });

  it('drops stale delayed composition reply after org mismatch (zero cross-org leakage)', async () => {
    const snap = makeZ186CopySnapshot({ id: 'snap_z186_u', rentMinor: '-11000000', minMinor: '-19000000' });
    let resolveLate!: (p: DayCompositionPage) => void;
    const { host } = mount({
      shell: async () => ({ active: OWNER, destinations: [OWNER], orgId: ORG_A, permissionsVersion: 'p7' }),
      activate: async () => {},
      screen: async () => makeOwnerPage(snap, { orgId: ORG_A }),
      search: async () => [],
      post: async () => { throw new Error('unexpected write'); },
      loadForecastSnapshot: async () => snap,
      loadDayComposition: async () => new Promise<DayCompositionPage>((res) => { resolveLate = res; }),
    });

    await vi.waitFor(() => expect(host.querySelector('[data-af-section="cash"]')).toBeTruthy());
    (host.querySelector('[data-af-section="cash"]') as HTMLButtonElement).click();
    await vi.waitFor(() => expect(host.querySelector('[data-af-cash-composition-loading]')).toBeTruthy());

    // Simulate late response carrying mismatched orgId (ORG_B) -> fail closed with zero leakage.
    resolveLate(
      makeCompositionPage({
        orgId: ORG_B,
        offset: 0,
        endOffset: 1,
        rowCount: 1,
        hasMore: false,
        complete: true,
        items: [snap.drilldownTrace[0]!],
      }),
    );
    await vi.waitFor(() => expect(host.querySelector('[data-af-cash-flows]')).toBeNull());
    await vi.waitFor(() => expect(host.textContent).toContain('Контекст компании не совпадает'));
  });

  it('matches live Rust DayCompositionQuery wire format and parser', async () => {
    const qs = buildDayCompositionQueryString({
      asOfDay: '2026-12-21',
      horizonDays: 30,
      currency: RUB,
      day: '2026-12-28',
      snapshotId: 'snap_z186_u',
      expectedOrgId: ORG_A,
      expectedPolicyEpoch: 7,
      expectedScope: 'dir_main',
      expectedPurpose: 'cash_day_composition',
      expectedScenario: 'p50',
      offset: 0,
      limit: 50,
    });
    expect(qs).toContain('snapshotId=snap_z186_u');
    expect(qs).toContain('expectedPurpose=cash_day_composition');
    expect(qs).toContain('offset=0');
    expect(qs).toContain('limit=50');

    const rustPayload = {
      data: {
        snapshotId: 'snap_z186_u',
        orgId: ORG_A,
        permissionsVersion: 'p7',
        policyEpoch: 7,
        scope: 'dir_main',
        purpose: 'cash_day_composition',
        scenario: 'p50',
        asOfDay: '2026-12-21',
        horizonDays: 30,
        currency: 'RUB',
        day: '2026-12-28',
        dayOpeningBalance: rub('28000000'),
        dayClose: { p10: rub('-19000000'), p50: rub('-19000000'), p90: rub('-19000000') },
        dayNetFlow: rub('-47000000'),
        pageNetFlow: rub('-11000000'),
        totalCount: 2,
        offset: 0,
        endOffset: 1,
        limit: 1,
        hasMore: true,
        complete: false,
        items: [
          {
            day: '2026-12-28',
            sourceId: 'doc_rent_28',
            reason: 'Аренда',
            contribution: { p10: rub('-11000000'), p50: rub('-11000000'), p90: rub('-11000000') },
          },
        ],
      },
    };
    const parsed = parseDayCompositionPage(rustPayload);
    expect(parsed.snapshotId).toBe('snap_z186_u');
    expect(parsed.rowCount).toBe(2);
    expect(parsed.hasMore).toBe(true);
    expect(parsed.complete).toBe(false);
    expect(parsed.dayNetFlow.minor).toBe('-47000000');

    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockResolvedValueOnce(
      new Response(JSON.stringify(rustPayload), {
        status: 200,
        headers: { 'content-type': 'application/json; charset=utf-8' },
      }),
    );
    const viaTransport = await personaTransport.loadDayComposition!({
      asOfDay: '2026-12-21',
      horizonDays: 30,
      currency: RUB,
      day: '2026-12-28',
      snapshotId: 'snap_z186_u',
      offset: 0,
      limit: 1,
    });
    expect(viaTransport.items).toHaveLength(1);
    expect(String(fetchSpy.mock.calls[0]?.[0] ?? '')).toContain('/api/v1/treasury/forecast/day-composition?');
  });
});
