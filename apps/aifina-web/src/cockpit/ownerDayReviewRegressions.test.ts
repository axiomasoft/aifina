// @vitest-environment happy-dom
import { createApp, nextTick } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import AfPersonaShell from '../shell/AfPersonaShell.vue';
import {
  PersonaProblem,
  type Destination,
  type Page,
  type PersonaTransport,
} from '../shell/personaTransport';
import {
  parseForecastSnapshot,
  verifyCashDaySnapshot,
  type ForecastSnapshot,
} from './cashDaySnapshot';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const OWNER_SECTIONS = ['cockpit', 'cash', 'taxes', 'pnl', 'approvals'];
const OWNER: Destination = {
  role: 'owner',
  title: 'Руководитель',
  screenKey: 'studio.owner_cockpit',
  navSections: OWNER_SECTIONS,
};

function makeS7DecEnvelope(policyEpoch = 7, includePermissionsVersion = false): Record<string, unknown> {
  return {
    data: {
      id: 's7_dec',
      orgId: ORG_A,
      ...(includePermissionsVersion ? { permissionsVersion: 'p7' } : {}),
      freshness: '2026-12-21T10:00:00Z',
      asOfDay: '2026-12-21',
      horizonDays: 30,
      currency: 'RUB',
      freeCashB0: { minor: '42000000', currency: 'RUB' },
      ensUpcomingReserve: { minor: '18000000', currency: 'RUB' },
      minBalance: {
        p10: { minor: '-15000000', currency: 'RUB' },
        p50: { minor: '-12000000', currency: 'RUB' },
        p90: { minor: '-9000000', currency: 'RUB' },
      },
      firstGapDays: ['2026-12-26', '2026-12-26', '2026-12-26'],
      minimumDay: '2026-12-28',
      dailySeries: [
        {
          day: '2026-12-26',
          p10: { minor: '-2000000', currency: 'RUB' },
          p50: { minor: '-2000000', currency: 'RUB' },
          p90: { minor: '-2000000', currency: 'RUB' },
        },
        {
          day: '2026-12-28',
          p10: { minor: '-12000000', currency: 'RUB' },
          p50: { minor: '-12000000', currency: 'RUB' },
          p90: { minor: '-12000000', currency: 'RUB' },
        },
      ],
      narrativeSummaryRu: 'Первый разрыв 26 декабря. Минимум 28 декабря.',
      drilldownTrace: [
        {
          day: '2026-12-26',
          sourceId: 'pay_26',
          reason: 'Выплаты 26 декабря',
          contribution: {
            p10: { minor: '-44000000', currency: 'RUB' },
            p50: { minor: '-44000000', currency: 'RUB' },
            p90: { minor: '-44000000', currency: 'RUB' },
          },
        },
        {
          day: '2026-12-28',
          sourceId: 'pay_28',
          reason: 'Платёж 28 декабря',
          contribution: {
            p10: { minor: '-10000000', currency: 'RUB' },
            p50: { minor: '-10000000', currency: 'RUB' },
            p90: { minor: '-10000000', currency: 'RUB' },
          },
        },
      ],
    },
    meta: policyEpoch >= 0 ? { policyEpoch } : {},
  };
}

function makeNovSnapshot(): ForecastSnapshot {
  return parseForecastSnapshot({
    data: {
      id: 's1_nov',
      orgId: ORG_A,
      freshness: '2026-11-18T09:00:00Z',
      asOfDay: '2026-11-18',
      horizonDays: 30,
      currency: 'RUB',
      freeCashB0: { minor: '31000000', currency: 'RUB' },
      ensUpcomingReserve: { minor: '0', currency: 'RUB' },
      minBalance: {
        p10: { minor: '-13500000', currency: 'RUB' },
        p50: { minor: '-13500000', currency: 'RUB' },
        p90: { minor: '-13500000', currency: 'RUB' },
      },
      firstGapDays: ['2026-11-25', '2026-11-25', '2026-11-25'],
      minimumDay: '2026-11-25',
      dailySeries: [
        {
          day: '2026-11-25',
          p10: { minor: '-13500000', currency: 'RUB' },
          p50: { minor: '-13500000', currency: 'RUB' },
          p90: { minor: '-13500000', currency: 'RUB' },
        },
      ],
      drilldownTrace: [
        {
          day: '2026-11-25',
          sourceId: 'pay_nov',
          reason: 'Плановые выплаты ноября',
          contribution: {
            p10: { minor: '-44500000', currency: 'RUB' },
            p50: { minor: '-44500000', currency: 'RUB' },
            p90: { minor: '-44500000', currency: 'RUB' },
          },
        },
      ],
    },
    meta: { policyEpoch: 7 },
  });
}

/** Builds a realistic Rust `studio.owner_cockpit` v2 page WITHOUT any injected `screen.forecast`. */
function makeRealV2CockpitPage(
  snapshotId: string,
  period: string,
  freshness: string,
  forecastMinMinor: string,
  opts: { unavailable?: boolean; permissionsVersion?: string } = {},
): Page {
  const screen = structuredClone(fixture.owner) as unknown as Page['screen'];
  delete screen.forecast;
  const minBinding = screen.bindings['forecast_minimum']!;
  screen.bindings['forecast_minimum'] = {
    ...minBinding,
    value: { minor: forecastMinMinor, currency: 'RUB' },
    snapshotId,
    asOfDay: '2026-12-21',
    currency: 'RUB',
    horizonDays: 30,
    ...(opts.permissionsVersion ? { permissionsVersion: opts.permissionsVersion } : {}),
    state: opts.unavailable ? 'unavailable' : 'ready',
    ...(opts.unavailable
      ? {}
      : {
          firstGap: { day: '2026-12-26', balance: { minor: '-2000000', currency: 'RUB' } },
          minimum: { day: '2026-12-28', balance: { minor: forecastMinMinor, currency: 'RUB' } },
          actionTargets: {
            firstGap: {
              actionId: 'open_first_gap',
              command: 'cash.open_due',
              label: 'Первый разрыв: 26 декабря',
              day: '2026-12-26',
              snapshotId,
              asOfDay: '2026-12-21',
              horizonDays: 30,
              currency: 'RUB',
              scenario: 'p50',
              ...(opts.permissionsVersion ? { permissionsVersion: opts.permissionsVersion } : {}),
              isFirstGap: true,
            },
            minimum: {
              actionId: 'open_minimum',
              command: 'cash.open_due',
              label: 'Минимум: 28 декабря',
              day: '2026-12-28',
              snapshotId,
              asOfDay: '2026-12-21',
              horizonDays: 30,
              currency: 'RUB',
              scenario: 'p50',
              ...(opts.permissionsVersion ? { permissionsVersion: opts.permissionsVersion } : {}),
              isFirstGap: false,
            },
          },
        }),
  };
  return { screen, orgId: ORG_A, orgTitle: 'ООО «Альфа»', period, freshness };
}

function mountShell(api: PersonaTransport) {
  const host = document.createElement('div');
  document.body.append(host);
  const app = createApp(AfPersonaShell, { api, orgId: ORG_A });
  app.mount(host);
  return { host, app };
}

afterEach(() => {
  document.body.innerHTML = '';
  window.history.replaceState(null, '', '/');
  vi.restoreAllMocks();
});

describe('L10 review blocker regressions (L10-01..L10-05)', () => {
  it('L10-01 & L10-02: enters from real Rust AxfSignalDetails without screen.forecast and verifies day opening balance math', async () => {
    let forecastReads = 0;
    let writes = 0;
    const s7 = parseForecastSnapshot(makeS7DecEnvelope(7));
    const api: PersonaTransport = {
      shell: async () => ({
        active: OWNER,
        destinations: [OWNER],
        orgId: ORG_A,
        orgTitle: 'ООО «Альфа»',
        period: '2026-12-01 — 2026-12-31',
        freshness: '2026-12-21T10:00:00Z',
      }),
      activate: async () => {},
      screen: async () =>
        makeRealV2CockpitPage('s7_dec', '2026-12-01 — 2026-12-31', '2026-12-21T10:00:00Z', '-12000000', {
          permissionsVersion: 'epoch:7',
        }),
      search: async () => [],
      post: async () => {
        writes++;
        throw new Error('unexpected write');
      },
      loadForecastSnapshot: async () => {
        forecastReads++;
        return s7;
      },
    };

    const { host, app } = mountShell(api);
    try {
      // Standard cockpit has NO screen.forecast yet, only Rust AxfSignalDetails actionTargets.
      await vi.waitFor(() => expect(host.querySelector('[data-af-open-first-gap="2026-12-26"]')).toBeTruthy());
      expect(host.querySelector('[data-af-cockpit-snapshot-meta]')?.textContent).toContain('s7_dec');
      expect(host.querySelector('[data-af-open-minimum="2026-12-28"]')).toBeTruthy();

      // Open 26 Dec via server action target.
      host.querySelector<HTMLButtonElement>('[data-af-open-first-gap="2026-12-26"]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-day="2026-12-26"]')).toBeTruthy());
      expect(host.querySelector('[data-af-cash-opening]')?.textContent).toContain('420\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-cash-day-flow-total]')?.textContent).toContain('−440\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-cash-closing]')?.textContent).toContain('−20\u00A0000,00 RUB');

      // Switch to 28 Dec: opening MUST be -20 000 RUB, net flow -100 000 RUB, closing -120 000 RUB.
      host.querySelector<HTMLButtonElement>('[data-af-cash-pick-date="2026-12-28"]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-day="2026-12-28"]')).toBeTruthy());
      expect(host.querySelector('[data-af-cash-opening]')?.textContent).toContain('−20\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-cash-start]')?.textContent).toContain('420\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-cash-day-flow-total]')?.textContent).toContain('−100\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-cash-closing]')?.textContent).toContain('−120\u00A0000,00 RUB');
      expect(forecastReads).toBeGreaterThanOrEqual(2);
      expect(writes).toBe(0);
    } finally {
      app.unmount();
    }

    // Unavailable v2 signal stops drilldown cleanly with no buttons.
    window.history.replaceState(null, '', '/');
    const unavailApi: PersonaTransport = {
      ...api,
      screen: async () =>
        makeRealV2CockpitPage('s7_dec', '2026-12-01 — 2026-12-31', '2026-12-21T10:00:00Z', '-12000000', {
          unavailable: true,
        }),
    };
    const u = mountShell(unavailApi);
    try {
      await vi.waitFor(() => expect(u.host.querySelector('[data-af-cockpit-unavailable]')).toBeTruthy());
      expect(u.host.querySelector('[data-af-open-first-gap]')).toBeNull();
      expect(u.host.querySelector('[data-af-open-minimum]')).toBeNull();
    } finally {
      u.app.unmount();
    }
  });

  it('L10-03: halts reveal on meta.policyEpoch change, unproven permissions, and 401 expiry + history back without writes', async () => {
    const s7Epoch7 = parseForecastSnapshot(makeS7DecEnvelope(7));
    const s7Epoch8 = parseForecastSnapshot(makeS7DecEnvelope(8));
    const s7NoPerm = parseForecastSnapshot(makeS7DecEnvelope(-1));
    const s7SameLabelNewEpoch = parseForecastSnapshot(makeS7DecEnvelope(8, true));

    // Direct verifier checks: changed epoch, missing epoch (fail-closed!), and same label with changed policyEpoch.
    expect(
      verifyCashDaySnapshot(s7Epoch8, { snapshotId: 's7_dec', permissionsVersion: 'epoch:7', day: '2026-12-28' }).status,
    ).toBe('permissions_changed');
    expect(
      verifyCashDaySnapshot(s7NoPerm, { snapshotId: 's7_dec', permissionsVersion: 'epoch:7', day: '2026-12-28' }).status,
    ).toBe('permissions_changed');
    expect(
      verifyCashDaySnapshot(s7SameLabelNewEpoch, {
        snapshotId: 's7_dec',
        permissionsVersion: 'p7',
        policyEpoch: 7,
        day: '2026-12-28',
      }).status,
    ).toBe('permissions_changed');

    let serverMode: 'e7' | 'e8' | '401' = 'e7';
    let writes = 0;
    const api: PersonaTransport = {
      shell: async () => ({
        active: OWNER,
        destinations: [OWNER],
        orgId: ORG_A,
        period: '2026-12-01 — 2026-12-31',
      }),
      activate: async () => {},
      screen: async () =>
        makeRealV2CockpitPage('s7_dec', '2026-12-01 — 2026-12-31', '2026-12-21T10:00:00Z', '-12000000', {
          permissionsVersion: 'epoch:7',
        }),
      search: async () => [],
      post: async () => {
        writes++;
        throw new Error('unexpected write');
      },
      loadForecastSnapshot: async () => {
        if (serverMode === '401') {
          throw await PersonaProblem.from(
            new Response(JSON.stringify({ code: 'aifina.auth.session_expired', retryable: false }), {
              status: 401,
              headers: { 'content-type': 'application/problem+json', 'x-request-id': 'req-401' },
            }),
          );
        }
        return serverMode === 'e7' ? s7Epoch7 : s7Epoch8;
      },
    };

    const { host, app } = mountShell(api);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-open-minimum="2026-12-28"]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-open-minimum="2026-12-28"]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-state="ok"]')).toBeTruthy());

      // Changing meta.policyEpoch from 7 to 8 halts reveal with zero flow rows and hides single refresh.
      serverMode = 'e8';
      host.querySelector<HTMLButtonElement>('[data-af-cash-refresh]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-state="permissions_changed"]')).toBeTruthy());
      expect(host.querySelector('[data-af-cash-flows]')).toBeNull();
      expect(host.querySelector('[data-af-cash-refresh]')).toBeNull();

      // Session expiry (401) during explicit full refresh closes rows cleanly; popstate back re-checks access with 0 writes.
      serverMode = '401';
      host.querySelector<HTMLButtonElement>('[data-af-cash-refresh-all]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-state="error"]')).toBeTruthy());
      expect(host.querySelector('[data-af-cash-flows]')).toBeNull();
      expect(host.querySelector('[data-af-cash-support-ref]')?.textContent).toContain('req-401');

      window.dispatchEvent(new PopStateEvent('popstate'));
      await nextTick();
      expect(writes).toBe(0);
      expect(s7Epoch7.policyEpoch).toBe(7);
    } finally {
      app.unmount();
    }
  });

  it('L10-04: refreshAll reloads both header screen and forecast, and popstate syncs Nov↔Dec period in both directions', async () => {
    let screenCalls = 0;
    let headerPeriod = '2026-12-01 — 2026-12-31';
    let headerFreshness = '2026-12-21T10:00:00Z';
    let headerMin = '-12000000';
    let activeSnap = parseForecastSnapshot(makeS7DecEnvelope(7));
    const novSnap = makeNovSnapshot();
    let writes = 0;

    const api: PersonaTransport = {
      shell: async () => ({
        active: OWNER,
        destinations: [OWNER],
        orgId: ORG_A,
        period: headerPeriod,
        freshness: headerFreshness,
      }),
      activate: async () => {},
      screen: async () => {
        screenCalls++;
        return makeRealV2CockpitPage(activeSnap.id, headerPeriod, headerFreshness, headerMin, {
          permissionsVersion: 'epoch:7',
        });
      },
      search: async () => [],
      post: async () => {
        writes++;
        throw new Error('unexpected write');
      },
      loadForecastSnapshot: async (q) => (q.asOfDay.startsWith('2026-11') ? novSnap : activeSnap),
    };

    const { host, app } = mountShell(api);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-open-minimum="2026-12-28"]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-open-minimum="2026-12-28"]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-day="2026-12-28"]')).toBeTruthy());
      expect(host.querySelector('[data-af-context-period]')?.textContent).toContain('2026-12-01 — 2026-12-31');

      // Popstate to November link while December is already active: header period + cash panel MUST switch together.
      window.history.replaceState(
        null,
        '',
        '/?section=cash&asOfDay=2026-11-18&day=2026-11-25&snapshotId=s1_nov&horizonDays=30&currency=RUB&period=2026-11-01+%E2%80%94+2026-11-30',
      );
      window.dispatchEvent(new PopStateEvent('popstate'));
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-day="2026-11-25"]')).toBeTruthy());
      expect(host.querySelector('[data-af-context-period]')?.textContent).toContain('2026-11-01 — 2026-11-30');
      expect(host.querySelector('[data-af-cash-period]')?.textContent).toContain('2026-11-01 — 2026-11-30');

      // Popstate back to December: header period + cash panel MUST switch back together.
      window.history.replaceState(
        null,
        '',
        '/?section=cash&asOfDay=2026-12-21&day=2026-12-28&snapshotId=s7_dec&horizonDays=30&currency=RUB&period=2026-12-01+%E2%80%94+2026-12-31',
      );
      window.dispatchEvent(new PopStateEvent('popstate'));
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-day="2026-12-28"]')).toBeTruthy());
      expect(host.querySelector('[data-af-context-period]')?.textContent).toContain('2026-12-01 — 2026-12-31');

      // Refresh All re-reads BOTH header screen and forecast snapshot.
      const beforeScreenCalls = screenCalls;
      headerPeriod = '2026-12-01 — 2026-12-31';
      headerFreshness = '2026-12-21T10:30:00Z';
      headerMin = '-12000000';
      activeSnap = parseForecastSnapshot(makeS7DecEnvelope(8));
      host.querySelector<HTMLButtonElement>('[data-af-cash-refresh]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-state="permissions_changed"]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-cash-refresh-all]')!.click();
      await vi.waitFor(() => expect(screenCalls).toBe(beforeScreenCalls + 1));
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-state="ok"]')).toBeTruthy());
      expect(host.textContent).toContain('2026-12-21T10:30:00Z');
      expect(writes).toBe(0);
    } finally {
      app.unmount();
    }
  });

  it('L10-05: uses server-provided dayComposition facts verbatim and rejects inconsistent server totals', () => {
    const base = makeS7DecEnvelope(7);
    const data = base['data'] as Record<string, unknown>;
    data['dayComposition'] = {
      snapshotId: 's7_dec',
      asOfDay: '2026-12-21',
      horizonDays: 30,
      currency: 'RUB',
      day: '2026-12-28',
      dayOpeningBalance: { minor: '-2000000', currency: 'RUB' },
      snapshotStartBalance: { minor: '42000000', currency: 'RUB' },
      dayNetFlow: { minor: '-10000000', currency: 'RUB' },
      dayClose: {
        p10: { minor: '-12000000', currency: 'RUB' },
        p50: { minor: '-12000000', currency: 'RUB' },
        p90: { minor: '-12000000', currency: 'RUB' },
      },
      firstGapDay: '2026-12-26',
      minimumDay: '2026-12-28',
      policyEpoch: 7,
      totalCount: 1,
      offset: 0,
      limit: 50,
      hasMore: false,
      complete: true,
    };
    const okSnap = parseForecastSnapshot(base);
    const okCheck = verifyCashDaySnapshot(okSnap, {
      snapshotId: 's7_dec',
      permissionsVersion: 'epoch:7',
      day: '2026-12-28',
    });
    expect(okCheck.status).toBe('ok');
    if (okCheck.status === 'ok') {
      expect(okCheck.facts?.opening.minor).toBe('-2000000');
      expect(okCheck.facts?.netFlow.minor).toBe('-10000000');
      expect(okCheck.facts?.closing.minor).toBe('-12000000');
    }

    // Broken server math (opening + netFlow != closing) fails closed.
    const bad = makeS7DecEnvelope(7);
    const badData = bad['data'] as Record<string, unknown>;
    badData['dayComposition'] = {
      ...(data['dayComposition'] as Record<string, unknown>),
      dayNetFlow: { minor: '-99999999', currency: 'RUB' },
    };
    const badSnap = parseForecastSnapshot(bad);
    expect(
      verifyCashDaySnapshot(badSnap, {
        snapshotId: 's7_dec',
        permissionsVersion: 'epoch:7',
        day: '2026-12-28',
      }).status,
    ).toBe('context_mismatch');
  });
});
