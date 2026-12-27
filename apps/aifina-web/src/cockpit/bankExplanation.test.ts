// @vitest-environment happy-dom
import { createApp, h, nextTick, ref, shallowRef } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { AfCashDayPanel } from './AfCashDayPanel';
import {
  computeBankReconciliation,
  selectMonotonicReconciliationBasis,
  type CashBasisAccessState,
  type CashReconciliationBasis,
} from './bankExplanation';
import {
  parseForecastSnapshot,
  verifyCashDaySnapshot,
  writeCashDayRoute,
  type ForecastSnapshot,
} from './cashDaySnapshot';
import type { CurrencyCode, MoneyDto } from '../transport/apiClient';
import AfPersonaShell from '../shell/AfPersonaShell.vue';
import {
  PersonaProblem,
  type Destination,
  type Page,
  type PersonaTransport,
} from '../shell/personaTransport';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const RUB = 'RUB' as CurrencyCode;
const rub = (minor: string): MoneyDto => ({ minor: minor as MoneyDto['minor'], currency: RUB });
const OWNER: Destination = {
  role: 'owner',
  title: 'Руководитель',
  screenKey: 'studio.owner_cockpit',
  navSections: ['cockpit', 'cash', 'taxes', 'pnl', 'approvals'],
};

function makeZ125Snapshot(id: string, policyEpoch?: number): ForecastSnapshot {
  const payload = {
    data: {
      id,
      orgId: ORG_A,
      asOfDay: '2026-12-21',
      horizonDays: 30,
      currency: 'RUB',
      freeCashB0: rub('28000000'),
      ensUpcomingReserve: rub('0'),
      minBalance: { p10: rub('-19000000'), p50: rub('-19000000'), p90: rub('-19000000') },
      firstGapDays: ['2026-12-28', '2026-12-28', '2026-12-28'],
      dailySeries: [
        { day: '2026-12-28', p10: rub('-19000000'), p50: rub('-19000000'), p90: rub('-19000000') },
      ],
      narrativeSummaryRu: 'Минимум −190 000 ₽ на 28 декабря.',
      drilldownTrace: [
        {
          day: '2026-12-28',
          sourceId: 'doc_r_rent_01',
          sourceVersion: 'v2',
          basisKind: 'applied_request',
          reason: 'Аренда R (остаток заявки)',
          contribution: { p10: rub('-11000000'), p50: rub('-11000000'), p90: rub('-11000000') },
        },
        {
          day: '2026-12-28',
          sourceId: 'doc_supply_01',
          sourceVersion: 'v1',
          basisKind: 'planned',
          reason: 'Поставка',
          contribution: { p10: rub('-36000000'), p50: rub('-36000000'), p90: rub('-36000000') },
        },
      ],
    },
    ...(policyEpoch !== undefined ? { meta: { policyEpoch } } : {}),
  };
  return parseForecastSnapshot(payload);
}

function makeZ125Basis(overrides: Partial<CashReconciliationBasis> = {}): CashReconciliationBasis {
  return {
    currency: RUB,
    version: 1,
    snapshotId: 'snap_z125_v1',
    bankOpening: rub('42000000'),
    bankInflows: rub('0'),
    bankOutflows: rub('14000000'),
    bankClosing: rub('28000000'),
    bookClosing: rub('28000000'),
    restrictions: rub('0'),
    remainingRent: rub('11000000'),
    futureOutflows: rub('47000000'),
    lastConfirmedVersion: 'snap_z125_v1',
    ...overrides,
  };
}

function makeSnapshotForZ126(
  id: string,
  opening: string,
  series: Array<{ day: string; p50: string }>,
  firstGap: string,
  minimum: string,
  flows: Array<{ day: string; sourceId: string; reason: string; amount: string; basisKind?: string }>,
): ForecastSnapshot {
  return parseForecastSnapshot({
    id,
    orgId: ORG_A,
    asOfDay: '2026-12-21',
    horizonDays: 30,
    currency: 'RUB',
    freeCashB0: rub(opening),
    ensUpcomingReserve: rub('0'),
    minBalance: { p10: rub(minimum), p50: rub(minimum), p90: rub(minimum) },
    firstGapDays: [firstGap, firstGap, firstGap],
    dailySeries: series.map(p => ({ day: p.day, p10: rub(p.p50), p50: rub(p.p50), p90: rub(p.p50) })),
    narrativeSummaryRu: '',
    drilldownTrace: flows.map(f => ({
      day: f.day,
      sourceId: f.sourceId,
      reason: f.reason,
      ...(f.basisKind ? { basisKind: f.basisKind } : {}),
      contribution: { p10: rub(f.amount), p50: rub(f.amount), p90: rub(f.amount) },
    })),
  });
}

function mountPanel(
  snapshot: ForecastSnapshot,
  day: string,
  basis: CashReconciliationBasis | null,
  opts: {
    basisState?: CashBasisAccessState | null;
    showBreakdown?: boolean;
    onOpenBasis?: (flow: unknown) => void;
    onRequestAccess?: (id: string) => void;
    onRefreshAll?: () => void;
  } = {},
) {
  const host = document.createElement('div');
  document.body.append(host);
  const basisRef = shallowRef<CashReconciliationBasis | null>(basis);
  const basisStateRef = shallowRef<CashBasisAccessState | null>(opts.basisState ?? null);
  const showBreakdownRef = ref(opts.showBreakdown ?? true);
  const snapRef = shallowRef(snapshot);
  const app = createApp({
    render: () => {
      const verification = verifyCashDaySnapshot(snapRef.value, { day, orgId: ORG_A, currency: 'RUB' });
      return h(AfCashDayPanel, {
        state: { kind: 'verified', verification },
        reconciliationBasis: basisRef.value,
        basisState: basisStateRef.value,
        showBreakdown: showBreakdownRef.value,
        ...(opts.onOpenBasis ? { onOpenBasis: opts.onOpenBasis } : {}),
        ...(opts.onRequestAccess ? { onRequestAccess: opts.onRequestAccess } : {}),
        ...(opts.onRefreshAll ? { onRefreshAll: opts.onRefreshAll } : {}),
        onSwitchDay: () => {},
      });
    },
  });
  app.mount(host);
  return { host, app, basisRef, basisStateRef, showBreakdownRef, snapRef };
}

afterEach(() => {
  document.body.innerHTML = '';
  window.history.replaceState(null, '', '/');
  vi.restoreAllMocks();
});

describe('B36b Vue cash explanation & reconciliation (Z120, Z121, Z125, Z126, Z128)', () => {
  it('Z120: shows 0 movement variance and -70 000 book variance, clears warning once book matches 280 000', async () => {
    const snap = makeZ125Snapshot('snap_z120');
    const basisUnreconciled = makeZ125Basis({
      snapshotId: 'snap_z120',
      bookClosing: rub('35000000'),
    });
    const summaryBefore = computeBankReconciliation(basisUnreconciled);
    expect(summaryBefore.movementVariance.minor).toBe('0');
    expect(summaryBefore.bookVariance.minor).toBe('-7000000');
    expect(summaryBefore.needsReconciliation).toBe(true);
    expect(summaryBefore.forecastConfident).toBe(false);

    const { host, app, basisRef } = mountPanel(snap, '2026-12-28', basisUnreconciled);
    try {
      expect(host.querySelector('[data-af-cash-movement-variance]')?.textContent).toContain('0,00 RUB');
      expect(host.querySelector('[data-af-cash-book-variance]')?.textContent).toContain('−70\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-cash-reconciliation-warning]')).toBeTruthy();

      // After separate accounting check updates book to 28 000 000:
      basisRef.value = makeZ125Basis({ snapshotId: 'snap_z120', version: 2, bookClosing: rub('28000000') });
      await nextTick();
      expect(host.querySelector('[data-af-cash-movement-variance]')?.textContent).toContain('0,00 RUB');
      expect(host.querySelector('[data-af-cash-book-variance]')?.textContent).toContain('0,00 RUB');
      expect(host.querySelector('[data-af-cash-reconciliation-warning]')).toBeNull();
    } finally {
      app.unmount();
    }
  });

  it('Z121: detects -1 movement variance, continuity gap, missing pair, and rejects stale out-of-order reply', async () => {
    const snap = makeZ125Snapshot('snap_z121');
    const broken = makeZ125Basis({
      snapshotId: 'snap_z121',
      version: 1,
      bankClosing: rub('28000001'),
      bookClosing: rub('28000001'),
      continuityGap: {
        day: '2026-12-22',
        previousClosing: rub('28000001'),
        currentOpening: rub('27999000'),
      },
      missingBalancePairDate: '2026-12-23',
    });
    const summary = computeBankReconciliation(broken);
    expect(summary.movementVariance.minor).toBe('-1');
    expect(summary.bookVariance.minor).toBe('0');
    expect(summary.forecastConfident).toBe(false);

    // Fixed version v2 arrives first, then stale v1 arrives out of order and MUST NOT overwrite v2.
    const fixedV2 = makeZ125Basis({ snapshotId: 'snap_z121_v2', version: 2 });
    expect(selectMonotonicReconciliationBasis(fixedV2, broken)).toBe(fixedV2);

    const { host, app, basisRef } = mountPanel(snap, '2026-12-28', broken);
    try {
      expect(host.querySelector('[data-af-cash-movement-variance]')?.textContent).toContain('−0,01 RUB');
      expect(host.querySelector('[data-af-cash-book-variance]')?.textContent).toContain('0,00 RUB');
      expect(host.querySelector('[data-af-cash-continuity-gap]')?.textContent).toContain('22 декабря');
      expect(host.querySelector('[data-af-cash-continuity-gap]')?.textContent).toContain('280\u00A0000,01 RUB');
      expect(host.querySelector('[data-af-cash-continuity-gap]')?.textContent).toContain('279\u00A0990,00 RUB');
      expect(host.querySelector('[data-af-cash-missing-pair]')?.textContent).toContain('23 декабря');
      expect(host.querySelector('[data-af-cash-reconciliation-warning]')).toBeTruthy();

      basisRef.value = selectMonotonicReconciliationBasis(basisRef.value, fixedV2);
      await nextTick();
      // Stale v1 reply arrives late:
      basisRef.value = selectMonotonicReconciliationBasis(basisRef.value, broken);
      await nextTick();
      expect(host.querySelector('[data-af-cash-reconciliation-warning]')).toBeNull();
      expect(host.querySelector('[data-af-cash-continuity-gap]')).toBeNull();
      expect(host.querySelector('[data-af-cash-missing-pair]')).toBeNull();
    } finally {
      app.unmount();
    }
  });

  it('Z125: displays exact start 280 000, rent 110 000, future outflows 470 000, min -190 000 on 28 Dec, and separates R vs U', () => {
    const snapFile = makeZ125Snapshot('snap_z125_v1');
    const snapApi = makeZ125Snapshot('snap_z125_v1');
    expect(snapApi.freeCashB0.minor).toBe(snapFile.freeCashB0.minor);
    expect(snapApi.dailySeries).toEqual(snapFile.dailySeries);
    expect(snapApi.drilldownTrace).toEqual(snapFile.drilldownTrace);

    const { host, app } = mountPanel(snapFile, '2026-12-28', makeZ125Basis());
    try {
      expect(host.querySelector('[data-af-cash-start]')?.textContent).toContain('280\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-cash-remaining-rent]')?.textContent).toContain('110\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-cash-future-outflows]')?.textContent).toContain('470\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-cash-first-gap]')?.textContent).toContain('28 декабря');
      expect(host.querySelector('[data-af-cash-minimum]')?.textContent).toContain('28 декабря');
      expect(host.querySelector('[data-af-cash-minimum]')?.textContent).toContain('−190\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-cash-flow-kind="applied_request"]')?.textContent).toContain('погашение заявки');
      expect(host.querySelectorAll('[data-af-cash-flow-row]').length).toBe(2);
    } finally {
      app.unmount();
    }
  });

  it('Z126: keeps E9-part, E9-full, and E7 completely separate with exact figures and dates', () => {
    const e9Part = makeSnapshotForZ126(
      'snap_e9_part',
      '35000000',
      [{ day: '2026-12-28', p50: '-12000000' }],
      '2026-12-28',
      '-12000000',
      [
        { day: '2026-12-28', sourceId: 'rent_rem', reason: 'Аренда', amount: '-11000000', basisKind: 'applied_request' },
        { day: '2026-12-28', sourceId: 'supply', reason: 'Поставка', amount: '-36000000' },
      ],
    );
    const e9Full = makeSnapshotForZ126(
      'snap_e9_full',
      '24000000',
      [{ day: '2026-12-28', p50: '-12000000' }],
      '2026-12-28',
      '-12000000',
      [{ day: '2026-12-28', sourceId: 'supply', reason: 'Поставка', amount: '-36000000' }],
    );
    const e7 = makeSnapshotForZ126(
      'snap_e7',
      '42000000',
      [
        { day: '2026-12-26', p50: '-2000000' },
        { day: '2026-12-28', p50: '-12000000' },
      ],
      '2026-12-26',
      '-12000000',
      [
        { day: '2026-12-26', sourceId: 'p26', reason: 'Выплаты 26-го', amount: '-44000000' },
        { day: '2026-12-28', sourceId: 'p28', reason: 'Выплаты 28-го', amount: '-10000000' },
      ],
    );

    const p1 = mountPanel(e9Part, '2026-12-28', null);
    const p2 = mountPanel(e9Full, '2026-12-28', null);
    const p3 = mountPanel(e7, '2026-12-26', null);
    try {
      expect(p1.host.querySelector('[data-af-cash-start]')?.textContent).toContain('350\u00A0000,00 RUB');
      expect(p1.host.querySelector('[data-af-cash-closing]')?.textContent).toContain('−120\u00A0000,00 RUB');
      expect(p2.host.querySelector('[data-af-cash-start]')?.textContent).toContain('240\u00A0000,00 RUB');
      expect(p2.host.querySelector('[data-af-cash-closing]')?.textContent).toContain('−120\u00A0000,00 RUB');
      expect(p3.host.querySelector('[data-af-cash-day]')?.getAttribute('data-af-cash-day')).toBe('2026-12-26');
      expect(p3.host.querySelector('[data-af-cash-closing]')?.textContent).toContain('−20\u00A0000,00 RUB');
      expect(p3.host.querySelector('[data-af-cash-pick-date="2026-12-28"]')).toBeTruthy();
    } finally {
      p1.app.unmount();
      p2.app.unmount();
      p3.app.unmount();
    }
  });

  it('Z128: revokes basis mid-flight hiding details with access request, restores R version, prompts refresh on snapshot change, and supports rollback mode', async () => {
    const snap = makeZ125Snapshot('snap_z128_v1', 1);
    const opened: string[] = [];
    const requested: string[] = [];
    const refreshed: number[] = [];

    const { host, app, basisStateRef, showBreakdownRef } = mountPanel(snap, '2026-12-28', makeZ125Basis({ snapshotId: 'snap_z128_v1', lastConfirmedVersion: 'snap_z128_v1' }), {
      onOpenBasis: flow => opened.push((flow as { sourceId?: string }).sourceId ?? ''),
      onRequestAccess: id => requested.push(id),
      onRefreshAll: () => refreshed.push(1),
    });
    try {
      // 1. Open basis R from row button.
      host.querySelector<HTMLButtonElement>('[data-af-cash-open-basis="0"]')!.click();
      expect(opened).toEqual(['doc_r_rent_01']);

      // 2. Access revoked between click and response: hide rows & requisites, show lastConfirmedVersion + request button.
      basisStateRef.value = {
        kind: 'denied',
        sourceId: 'doc_r_rent_01',
        lastConfirmedVersion: 'snap_z128_v1',
        message: 'Доступ к основанию R отозван.',
        supportRef: 'req-z128-403',
      };
      await nextTick();
      expect(host.querySelector('[data-af-cash-flows]')).toBeNull();
      expect(host.querySelector('[data-af-cash-basis-detail]')).toBeNull();
      expect(host.querySelector('[data-af-cash-last-confirmed-version]')?.textContent).toContain('snap_z128_v1');
      expect(host.textContent).not.toContain('doc_r_rent_01');
      host.querySelector<HTMLButtonElement>('[data-af-cash-request-access]')!.click();
      expect(requested).toEqual(['doc_r_rent_01']);

      // 3. Access restored: document R shown with its own version.
      basisStateRef.value = {
        kind: 'allowed',
        sourceId: 'doc_r_rent_01',
        version: 'v2',
        title: 'Счёт аренды R',
        amount: rub('7000000'),
        note: 'Погашено по заявке; остаток аренды 110 000 ₽.',
      };
      await nextTick();
      expect(host.querySelector('[data-af-cash-basis-version]')?.textContent).toContain('doc_r_rent_01');
      expect(host.querySelector('[data-af-cash-basis-version]')?.textContent).toContain('v2');

      // 4. Snapshot changed: prompts full refresh with return to target date.
      basisStateRef.value = {
        kind: 'snapshot_changed',
        expectedSnapshotId: 'snap_z128_v1',
        actualSnapshotId: 'snap_z128_v2',
        targetDay: '2026-12-28',
      };
      await nextTick();
      expect(host.querySelector('[data-af-cash-basis-snapshot-changed]')?.textContent).toContain('28 декабря');
      host.querySelector<HTMLButtonElement>('[data-af-cash-refresh-all]')!.click();
      expect(refreshed).toEqual([1]);

      // 5. Rollback mode hides breakdown details, leaves approved summary + date.
      showBreakdownRef.value = false;
      await nextTick();
      expect(host.querySelector('[data-af-cash-flows]')).toBeNull();
      expect(host.querySelector('[data-af-cash-how-computed]')).toBeNull();
      expect(host.querySelector('[data-af-cash-rollback-summary]')?.textContent).toContain('−190\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-cash-rollback-summary]')?.textContent).toContain('28 декабря');
    } finally {
      app.unmount();
    }
  });

  it('detects meta.policyEpoch change, pending reload, and history after logout/re-login with recovery timing', async () => {
    const epoch1 = makeZ125Snapshot('snap_ep', 1);
    const epoch2 = makeZ125Snapshot('snap_ep', 2);
    const v = verifyCashDaySnapshot(epoch2, {
      snapshotId: 'snap_ep',
      permissionsVersion: epoch1.permissionsVersion ?? '',
      day: '2026-12-28',
    });
    expect(v.status).toBe('permissions_changed');

    // Simulate direct URL link + pending reload + logout (403) + history popstate + re-login.
    writeCashDayRoute({ asOfDay: '2026-12-21', day: '2026-12-28', snapshotId: 'snap_ep', horizonDays: 30, currency: 'RUB' });
    window.history.replaceState(null, '', `/?section=cash${window.location.search.replace('?', '&')}`);
    let loggedOut = false;
    let writes = 0;
    let activeSnap = epoch1;
    let resolvePending: ((s: ForecastSnapshot) => void) | undefined;
    const makePage = (snap: ForecastSnapshot): Page => {
      const screen = structuredClone(fixture.owner) as unknown as Page['screen'];
      screen.forecast = snap;
      return { screen, orgId: ORG_A, period: '2026-12-01 — 2026-12-31', freshness: '2026-12-21T10:00:00Z' };
    };
    const api: PersonaTransport = {
      shell: async () => ({ active: OWNER, destinations: [OWNER], orgId: ORG_A, period: '2026-12-01 — 2026-12-31' }),
      activate: async () => {},
      screen: async () => makePage(activeSnap),
      search: async () => [],
      post: async () => { writes++; throw new Error('unexpected write'); },
      loadForecastSnapshot: async () => {
        if (loggedOut) {
          throw await PersonaProblem.from(new Response(JSON.stringify({ code: 'aifina.authz.access_denied', retryable: false }), {
            status: 403,
            headers: { 'content-type': 'application/problem+json', 'x-request-id': 'req-logout' },
          }));
        }
        return new Promise<ForecastSnapshot>(resolve => { resolvePending = resolve; });
      },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app1 = createApp(AfPersonaShell, { api, orgId: ORG_A });
    app1.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-state="loading"]')).toBeTruthy());
      // Reload while request is still pending: unmounting cancels stale promise.
    } finally {
      app1.unmount();
    }
    const finishPending = resolvePending as ((s: ForecastSnapshot) => void) | undefined;
    finishPending?.(epoch1);

    loggedOut = true;
    const app2 = createApp(AfPersonaShell, { api, orgId: ORG_A });
    app2.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-state="error"]')).toBeTruthy());
      expect(host.querySelector('[data-af-cash-flows]')).toBeNull();
      // Browser history back/forward while logged out must NOT reveal cached basis details.
      window.dispatchEvent(new PopStateEvent('popstate'));
      await nextTick();
      expect(host.querySelector('[data-af-cash-flows]')).toBeNull();
      expect(host.textContent).not.toContain('doc_r_rent_01');
    } finally {
      app2.unmount();
    }

    // Re-login with fresh access and updated snapshot epoch2: verify full recovery and measure elapsed time.
    loggedOut = false;
    activeSnap = epoch2;
    const apiRestored: PersonaTransport = {
      ...api,
      loadForecastSnapshot: async () => epoch2,
    };
    const t0 = performance.now();
    const app3 = createApp(AfPersonaShell, { api: apiRestored, orgId: ORG_A });
    app3.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-state="ok"]')).toBeTruthy());
      const recoveryMs = Math.round(performance.now() - t0);
      expect(host.querySelector('[data-af-cash-day]')?.getAttribute('data-af-cash-day')).toBe('2026-12-28');
      expect(host.querySelector('[data-af-cash-closing]')?.textContent).toContain('−190\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-cash-meta]')?.textContent).toContain('epoch:2');
      expect(host.querySelectorAll('[data-af-cash-flow-row]').length).toBe(2);
      expect(writes).toBe(0);
      expect(recoveryMs).toBeGreaterThanOrEqual(0);
      console.info(`B36B_RELOGIN_RECOVERY_MS=${recoveryMs} B36B_RELOGIN_RECOVERY_SECS=${(recoveryMs / 1000).toFixed(6)} WRITES=${writes}`);
    } finally {
      app3.unmount();
    }
  });
});

describe('B36b real AfPersonaShell integration (B36B-01, B36B-02)', () => {
  const ORG_B = 'org_01J00000000000000000000002';

  function makeShellSnapshot(
    id: string,
    basis: CashReconciliationBasis | null,
    opts: { orgId?: string; policyEpoch?: number; opening?: string; day?: string; minimum?: string } = {},
  ): ForecastSnapshot {
    const orgId = opts.orgId ?? ORG_A;
    const day = opts.day ?? '2026-12-28';
    const min = opts.minimum ?? '-19000000';
    return parseForecastSnapshot({
      data: {
        id,
        orgId,
        asOfDay: '2026-12-21',
        horizonDays: 30,
        currency: 'RUB',
        freeCashB0: rub(opts.opening ?? '28000000'),
        ensUpcomingReserve: rub('0'),
        minBalance: { p10: rub(min), p50: rub(min), p90: rub(min) },
        firstGapDays: [day, day, day],
        dailySeries: [{ day, p10: rub(min), p50: rub(min), p90: rub(min) }],
        narrativeSummaryRu: 'Минимум −190 000 ₽ на 28 декабря.',
        drilldownTrace: [
          {
            day,
            sourceId: 'doc_r_rent_01',
            sourceVersion: 'v2',
            basisKind: 'applied_request',
            reason: 'Аренда R (остаток заявки)',
            contribution: { p10: rub('-11000000'), p50: rub('-11000000'), p90: rub('-11000000') },
          },
          {
            day,
            sourceId: 'doc_supply_01',
            sourceVersion: 'v1',
            basisKind: 'planned',
            reason: 'Поставка',
            contribution: { p10: rub('-36000000'), p50: rub('-36000000'), p90: rub('-36000000') },
          },
        ],
        ...(basis ? { reconciliationBasis: basis } : {}),
      },
      meta: { policyEpoch: opts.policyEpoch ?? 1 },
    });
  }

  function makeOwnerPageWithSnapshot(snap: ForecastSnapshot, orgId = ORG_A): Page {
    const screen = structuredClone(fixture.owner) as unknown as Page['screen'];
    screen.forecast = snap;
    return {
      screen,
      orgId,
      period: '2026-12-01 — 2026-12-31',
      freshness: '2026-12-21T10:00:00Z',
    };
  }

  it('shell Z120/Z121/Z125: wires How Computed into AfPersonaShell, clears variance after reconciliation, and rejects stale out-of-order basis', async () => {
    let current = makeShellSnapshot(
      'snap_shell_z120',
      makeZ125Basis({ snapshotId: 'snap_shell_z120', version: 1, bookClosing: rub('35000000') }),
    );
    let writes = 0;
    const api: PersonaTransport = {
      shell: async () => ({ active: OWNER, destinations: [OWNER], orgId: ORG_A, period: '2026-12-01 — 2026-12-31' }),
      activate: async () => {},
      screen: async () => makeOwnerPageWithSnapshot(current),
      search: async () => [],
      post: async () => { writes++; throw new Error('unexpected write'); },
      loadForecastSnapshot: async () => current,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, { api, orgId: ORG_A });
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-open-first-gap="2026-12-28"]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-open-first-gap="2026-12-28"]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-how-computed]')).toBeTruthy());

      // Z120 before book fix + Z125 exact figures inside real shell.
      expect(host.querySelector('[data-af-cash-start]')?.textContent).toContain('280\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-cash-remaining-rent]')?.textContent).toContain('110\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-cash-future-outflows]')?.textContent).toContain('470\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-cash-book-variance]')?.textContent).toContain('−70\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-cash-reconciliation-warning]')).toBeTruthy();
      expect(host.querySelector('[data-af-cash-flow-kind="applied_request"]')?.textContent).toContain('погашение заявки');

      // Z120/Z121 fixed v2 arrives.
      current = makeShellSnapshot(
        'snap_shell_z120',
        makeZ125Basis({ snapshotId: 'snap_shell_z120', version: 2, bookClosing: rub('28000000') }),
      );
      host.querySelector<HTMLButtonElement>('[data-af-cash-refresh]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-reconciliation-warning]')).toBeNull());
      expect(host.querySelector('[data-af-cash-book-variance]')?.textContent).toContain('0,00 RUB');

      // Stale v1 with continuity gap arrives out of order — MUST NOT overwrite v2.
      current = makeShellSnapshot(
        'snap_shell_z120',
        makeZ125Basis({
          snapshotId: 'snap_shell_z120',
          version: 1,
          bankClosing: rub('28000001'),
          bookClosing: rub('28000001'),
          continuityGap: { day: '2026-12-22', previousClosing: rub('28000001'), currentOpening: rub('27999000') },
          missingBalancePairDate: '2026-12-23',
        }),
      );
      host.querySelector<HTMLButtonElement>('[data-af-cash-refresh]')!.click();
      await nextTick();
      await new Promise(r => setTimeout(r, 20));
      expect(host.querySelector('[data-af-cash-reconciliation-warning]')).toBeNull();
      expect(host.querySelector('[data-af-cash-continuity-gap]')).toBeNull();
      expect(host.querySelector('[data-af-cash-missing-pair]')).toBeNull();
      expect(writes).toBe(0);
    } finally {
      app.unmount();
    }
  });

  it('shell Z128: revokes basis mid-flight through PersonaTransport, requests access, drops stale reply, restores R, handles snapshot change, org switch, and rollback', async () => {
    let current = makeShellSnapshot(
      'snap_z128_v1',
      makeZ125Basis({ snapshotId: 'snap_z128_v1', version: 1, lastConfirmedVersion: 'snap_z128_v1' }),
    );
    let basisMode: 'deny_pending' | 'allow' = 'deny_pending';
    let denyPendingBasis: ((err: Error) => void) | undefined;
    let resolveStaleBasis: ((page: Page) => void) | undefined;
    let basisCall = 0;
    let writes = 0;
    const makeBasisPage = (id: string, num: string, revision: number, orgId = ORG_A): Page => ({
      screen: structuredClone(fixture.owner) as unknown as Page['screen'],
      orgId,
      drafts: [{
        id,
        orgId,
        cmdId: 'cmd_r',
        revision,
        idempotencyKey: 'ik_r',
        date: '2026-12-21',
        number: num,
        docKind: 'Счёт аренды',
        ocrBoxes: [],
        lines: [],
        resources: {},
      }],
    });

    const api: PersonaTransport = {
      shell: async () => ({ active: OWNER, destinations: [OWNER], orgId: ORG_A, period: '2026-12-01 — 2026-12-31' }),
      activate: async () => {},
      screen: async (key, after) => {
        if (key === 'studio.chief_workbench' && after === '=doc_r_rent_01') {
          basisCall++;
          if (basisMode === 'deny_pending') {
            return new Promise<Page>((resolve, reject) => {
              if (basisCall === 1) {
                denyPendingBasis = reject;
              } else {
                resolveStaleBasis = resolve;
              }
            });
          }
          return makeBasisPage('doc_r_rent_01', 'R-01', 2);
        }
        return makeOwnerPageWithSnapshot(current);
      },
      search: async () => [],
      post: async () => { writes++; throw new Error('unexpected write'); },
      loadForecastSnapshot: async () => current,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, { api, orgId: ORG_A });
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-open-first-gap="2026-12-28"]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-open-first-gap="2026-12-28"]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-open-basis="0"]')).toBeTruthy());

      // 1. Click basis R; access revoked mid-flight (403).
      const t0 = performance.now();
      host.querySelector<HTMLButtonElement>('[data-af-cash-open-basis="0"]')!.click();
      await vi.waitFor(() => expect(denyPendingBasis).toBeDefined());
      denyPendingBasis!(await PersonaProblem.from(new Response(JSON.stringify({ code: 'aifina.authz.access_denied', retryable: false }), {
        status: 403,
        headers: { 'content-type': 'application/problem+json', 'x-request-id': 'req-z128-403' },
      })));
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-basis-denied]')).toBeTruthy());
      expect(host.querySelector('[data-af-cash-flows]')).toBeNull();
      expect(host.querySelector('[data-af-cash-basis-detail]')).toBeNull();
      expect(host.querySelector('[data-af-cash-last-confirmed-version]')?.textContent).toContain('snap_z128_v1');
      expect(host.querySelector('[data-af-cash-support-ref]')?.textContent).toContain('req-z128-403');
      expect(host.textContent).not.toContain('doc_r_rent_01');

      // 2. Request access shows confirmation without leaking document ID.
      host.querySelector<HTMLButtonElement>('[data-af-cash-request-access]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-cash-access-requested]')?.textContent).toContain('snap_z128_v1');
      expect(host.querySelector('[data-af-cash-access-requested]')?.textContent).not.toContain('doc_r_rent_01');

      // 3. Re-open day after access restored; first start a slow stale call, then fresh allow call.
      host.querySelector<HTMLButtonElement>('[data-af-cash-refresh]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-open-basis="0"]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-cash-open-basis="0"]')!.click();
      await vi.waitFor(() => expect(resolveStaleBasis).toBeDefined());

      basisMode = 'allow';
      host.querySelector<HTMLButtonElement>('[data-af-cash-open-basis="0"]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-basis-detail]')).toBeTruthy());
      const recoveryMs = Math.round(performance.now() - t0);
      expect(host.querySelector('[data-af-cash-basis-version]')?.textContent).toContain('doc_r_rent_01');
      expect(host.querySelector('[data-af-cash-basis-version]')?.textContent).toContain('v2 (r2)');

      // Late stale response must NOT overwrite R-01 v2 (r2).
      resolveStaleBasis!(makeBasisPage('doc_r_rent_01', 'STALE-99', 1));
      await nextTick();
      await new Promise(r => setTimeout(r, 20));
      expect(host.querySelector('[data-af-cash-basis-detail]')?.textContent).toContain('R-01');
      expect(host.querySelector('[data-af-cash-basis-detail]')?.textContent).not.toContain('STALE-99');

      // 4. Snapshot changed mid-session stops reveal until explicit full refresh returning to 28 Dec.
      current = makeShellSnapshot(
        'snap_z128_v2',
        makeZ125Basis({ snapshotId: 'snap_z128_v2', version: 2, lastConfirmedVersion: 'snap_z128_v2' }),
      );
      host.querySelector<HTMLButtonElement>('[data-af-cash-refresh]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-state="snapshot_changed"]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-cash-refresh-all]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-snapshot="snap_z128_v2"]')).toBeTruthy());
      expect(host.querySelector('[data-af-cash-day]')?.getAttribute('data-af-cash-day')).toBe('2026-12-28');

      // 5. Mismatched reconciliationBasis.snapshotId stops reveal without mixing versions.
      current = makeShellSnapshot(
        'snap_z128_v2',
        makeZ125Basis({ snapshotId: 'snap_foreign_v9', version: 9 }),
      );
      host.querySelector<HTMLButtonElement>('[data-af-cash-refresh]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-basis-snapshot-changed]')).toBeTruthy());
      expect(host.querySelector('[data-af-cash-how-computed]')).toBeNull();
      expect(host.querySelector('[data-af-cash-flows]')).toBeNull();

      // 6. Org switch clears previous org's snapshot and lastConfirmedVersion.
      window.dispatchEvent(new CustomEvent('aifina:scope-changed', { detail: { orgId: ORG_B } }));
      await nextTick();
      expect(host.querySelector('[data-af-cash-basis-snapshot-changed]')).toBeNull();
      expect(host.textContent).not.toContain('snap_z128_v2');
      expect(writes).toBe(0);
      console.info(`B36B_Z128_SHELL_RECOVERY_MS=${recoveryMs} B36B_Z128_SHELL_RECOVERY_SECS=${(recoveryMs / 1000).toFixed(6)} WRITES=${writes}`);
    } finally {
      app.unmount();
    }
  });

  it('shell rollback mode (cashShowBreakdown=false) hides details and keeps approved summary + date', async () => {
    const current = makeShellSnapshot(
      'snap_rb',
      makeZ125Basis({ snapshotId: 'snap_rb', version: 1, bookClosing: rub('35000000') }),
    );
    const api: PersonaTransport = {
      shell: async () => ({ active: OWNER, destinations: [OWNER], orgId: ORG_A, period: '2026-12-01 — 2026-12-31' }),
      activate: async () => {},
      screen: async () => makeOwnerPageWithSnapshot(current),
      search: async () => [],
      post: async () => { throw new Error('unexpected write'); },
      loadForecastSnapshot: async () => current,
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, { api, orgId: ORG_A, cashShowBreakdown: false });
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-open-first-gap="2026-12-28"]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-open-first-gap="2026-12-28"]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-rollback-summary]')).toBeTruthy());
      expect(host.querySelector('[data-af-cash-how-computed]')).toBeNull();
      expect(host.querySelector('[data-af-cash-flows]')).toBeNull();
      expect(host.querySelector('[data-af-cash-rollback-summary]')?.textContent).toContain('28 декабря');
      expect(host.querySelector('[data-af-cash-rollback-summary]')?.textContent).toContain('−190\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-cash-rollback-summary]')?.textContent).toContain('требуется сверка с книгой');
    } finally {
      app.unmount();
    }
  });
});
