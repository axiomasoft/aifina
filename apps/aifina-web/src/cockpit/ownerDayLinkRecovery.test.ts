// @vitest-environment happy-dom
import { createApp, nextTick } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import AfPersonaShell from '../shell/AfPersonaShell.vue';
import {
  PersonaProblem,
  personaTransport,
  type Destination,
  type Navigation,
  type Page,
  type PersonaTransport,
} from '../shell/personaTransport';
import {
  buildForecastQueryString,
  parseForecastSnapshot,
  type ForecastSnapshot,
} from './cashDaySnapshot';
import type { CurrencyCode } from '../transport/apiClient';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const OWNER_SECTIONS = ['cockpit', 'cash', 'taxes', 'pnl', 'approvals'];
const OWNER: Destination = {
  role: 'owner',
  title: 'Руководитель',
  screenKey: 'studio.owner_cockpit',
  navSections: OWNER_SECTIONS,
};

function makeSnapshotS7Dec(): ForecastSnapshot {
  return parseForecastSnapshot({
    id: 's7_dec',
    orgId: ORG_A,
    permissionsVersion: 'p7',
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
      {
        day: '2026-12-29',
        p10: { minor: '11000000', currency: 'RUB' },
        p50: { minor: '11000000', currency: 'RUB' },
        p90: { minor: '11000000', currency: 'RUB' },
      },
    ],
    narrativeSummaryRu: 'Первый разрыв 26 декабря: не хватит 20 000 ₽. Минимум 28 декабря: −120 000 ₽.',
    drilldownTrace: [
      {
        day: '2026-12-26',
        sourceId: 'pay_01J00000000000000000000026',
        reason: 'Выплаты 26 декабря',
        contribution: {
          p10: { minor: '-44000000', currency: 'RUB' },
          p50: { minor: '-44000000', currency: 'RUB' },
          p90: { minor: '-44000000', currency: 'RUB' },
        },
      },
      {
        day: '2026-12-28',
        sourceId: 'pay_01J00000000000000000000028',
        reason: 'Дополнительный платёж 28 декабря',
        contribution: {
          p10: { minor: '-10000000', currency: 'RUB' },
          p50: { minor: '-10000000', currency: 'RUB' },
          p90: { minor: '-10000000', currency: 'RUB' },
        },
      },
      {
        day: '2026-12-29',
        sourceId: 'rec_01J00000000000000000000029',
        reason: 'Ожидаемое поступление',
        contribution: {
          p10: { minor: '23000000', currency: 'RUB' },
          p50: { minor: '23000000', currency: 'RUB' },
          p90: { minor: '23000000', currency: 'RUB' },
        },
      },
    ],
  });
}

function makeSnapshotS8Dec(): ForecastSnapshot {
  return parseForecastSnapshot({
    id: 's8_dec',
    orgId: ORG_A,
    permissionsVersion: 'p7',
    freshness: '2026-12-21T10:15:00Z',
    asOfDay: '2026-12-21',
    horizonDays: 30,
    currency: 'RUB',
    freeCashB0: { minor: '42000000', currency: 'RUB' },
    ensUpcomingReserve: { minor: '18000000', currency: 'RUB' },
    minBalance: {
      p10: { minor: '-12000000', currency: 'RUB' },
      p50: { minor: '-12000000', currency: 'RUB' },
      p90: { minor: '-12000000', currency: 'RUB' },
    },
    firstGapDays: ['2026-12-28', '2026-12-28', '2026-12-28'],
    dailySeries: [
      {
        day: '2026-12-28',
        p10: { minor: '-12000000', currency: 'RUB' },
        p50: { minor: '-12000000', currency: 'RUB' },
        p90: { minor: '-12000000', currency: 'RUB' },
      },
    ],
    narrativeSummaryRu: 'Первый разрыв и минимум 28 декабря: −120 000 ₽.',
    drilldownTrace: [
      {
        day: '2026-12-28',
        sourceId: 'pay_01J00000000000000000000180',
        reason: 'Аренда',
        contribution: {
          p10: { minor: '-18000000', currency: 'RUB' },
          p50: { minor: '-18000000', currency: 'RUB' },
          p90: { minor: '-18000000', currency: 'RUB' },
        },
      },
      {
        day: '2026-12-28',
        sourceId: 'pay_01J00000000000000000000360',
        reason: 'Поставщик',
        contribution: {
          p10: { minor: '-36000000', currency: 'RUB' },
          p50: { minor: '-36000000', currency: 'RUB' },
          p90: { minor: '-36000000', currency: 'RUB' },
        },
      },
    ],
  });
}

function makeSnapshotNov(): ForecastSnapshot {
  return parseForecastSnapshot({
    id: 's1_nov',
    orgId: ORG_A,
    permissionsVersion: 'p1',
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
    dailySeries: [
      {
        day: '2026-11-25',
        p10: { minor: '-13500000', currency: 'RUB' },
        p50: { minor: '-13500000', currency: 'RUB' },
        p90: { minor: '-13500000', currency: 'RUB' },
      },
    ],
    narrativeSummaryRu: '25 ноября не хватит 135 000 ₽.',
    drilldownTrace: [
      {
        day: '2026-11-25',
        sourceId: 'pay_01J00000000000000000000445',
        reason: 'Плановые выплаты ноября',
        contribution: {
          p10: { minor: '-44500000', currency: 'RUB' },
          p50: { minor: '-44500000', currency: 'RUB' },
          p90: { minor: '-44500000', currency: 'RUB' },
        },
      },
    ],
  });
}

function makeOwnerPage(snapshot: ForecastSnapshot | null, orgId = ORG_A): Page {
  const screen = structuredClone(fixture.owner) as unknown as Page['screen'];
  if (snapshot) {
    screen.forecast = snapshot;
  }
  return {
    screen,
    orgId,
    orgTitle: orgId === ORG_A ? 'ООО «Альфа»' : 'ООО «Бета»',
    period: snapshot?.asOfDay.startsWith('2026-11') ? '2026-11-01 — 2026-11-30' : '2026-12-01 — 2026-12-31',
    freshness: snapshot?.freshness ?? '2026-12-21T10:00:00Z',
  };
}

function setViewport(width: number) {
  Object.defineProperty(window, 'innerWidth', { value: width, writable: true, configurable: true });
  window.dispatchEvent(new Event('resize'));
}

function mountShell(api: PersonaTransport, orgId = ORG_A) {
  const host = document.createElement('div');
  document.body.append(host);
  const app = createApp(AfPersonaShell, { api, orgId });
  app.mount(host);
  return { host, app };
}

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

afterEach(() => {
  document.body.innerHTML = '';
  window.history.replaceState(null, '', '/');
  setViewport(1440);
  vi.restoreAllMocks();
});

describe('L10 addressable cash day recovery in Vue (E11, E21, negative transitions)', () => {
  it('E11: restores selected day via URL reload without storing amounts, refreshes, and returns focus to signal', async () => {
    setViewport(1440);
    let current = makeSnapshotS7Dec();
    let forecastReads = 0;
    let writes = 0;
    const api: PersonaTransport = {
      shell: async (): Promise<Navigation> => ({
        active: OWNER,
        destinations: [OWNER],
        orgId: ORG_A,
        orgTitle: 'ООО «Альфа»',
        period: '2026-12-01 — 2026-12-31',
        freshness: current.freshness ?? '',
      }),
      activate: async () => {},
      screen: async () => makeOwnerPage(current),
      search: async () => [],
      post: async () => {
        writes++;
        throw new Error('unexpected write');
      },
      loadForecastSnapshot: async (q) => {
        forecastReads++;
        expect(q).toEqual({ asOfDay: '2026-12-21', horizonDays: 30, currency: 'RUB', snapshotId: 's7_dec' });
        return current;
      },
    };

    // 1. Start on cockpit and open 28 December minimum.
    const first = mountShell(api);
    try {
      await vi.waitFor(() => expect(first.host.querySelector('[data-af-open-minimum="2026-12-28"]')).toBeTruthy());
      first.host.querySelector<HTMLButtonElement>('[data-af-open-minimum="2026-12-28"]')!.click();
      await vi.waitFor(() => expect(first.host.querySelector('[data-af-cash-state="ok"]')).toBeTruthy());

      expect(first.host.querySelector('[data-af-cash-day]')?.getAttribute('data-af-cash-day')).toBe('2026-12-28');
      expect(first.host.querySelector('[data-af-cash-snapshot]')?.getAttribute('data-af-cash-snapshot')).toBe('s7_dec');
      expect(first.host.querySelector('[data-af-cash-opening]')?.textContent).toContain('−20\u00A0000,00 RUB');
      expect(first.host.querySelector('[data-af-cash-start]')?.textContent).toContain('420\u00A0000,00 RUB');
      expect(first.host.querySelector('[data-af-cash-day-flow-total]')?.textContent).toContain('−100\u00A0000,00 RUB');
      expect(first.host.querySelector('[data-af-cash-closing]')?.textContent).toContain('−120\u00A0000,00 RUB');
      expect(first.host.querySelector('[data-af-owner-primary="open_due"]')?.textContent?.trim()).toBe('Показать платежи на 28 декабря');

      // URL must hold addressable state and ZERO monetary amounts.
      const savedSearch = window.location.search;
      expect(savedSearch).toContain('section=cash');
      expect(savedSearch).toContain('asOfDay=2026-12-21');
      expect(savedSearch).toContain('day=2026-12-28');
      expect(savedSearch).toContain('snapshotId=s7_dec');
      expect(savedSearch).not.toMatch(/minor|amount|opening|minimum=|sum|120000|420000|540000/i);

      // Refresh increments read count cleanly with zero writes.
      first.host.querySelector<HTMLButtonElement>('[data-af-cash-refresh]')!.click();
      await vi.waitFor(() => expect(forecastReads).toBe(2));
      expect(writes).toBe(0);

      // Back to signal returns to cockpit and focuses the origin signal button.
      first.host.querySelector<HTMLButtonElement>('[data-af-cash-back-signal]')!.click();
      await vi.waitFor(() => expect(first.host.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());
      await nextTick();
      const trigger = first.host.querySelector<HTMLButtonElement>('[data-af-signal-trigger="forecast_minimum"]');
      expect(trigger).toBeTruthy();
      expect(document.activeElement).toBe(trigger);

      // Simulate full browser reload on the saved link with injected fake amount params.
      window.history.replaceState(null, '', `/${savedSearch}&amount=-99999999&minor=1`);
    } finally {
      first.app.unmount();
    }

    const reloaded = mountShell(api);
    try {
      await vi.waitFor(() => expect(reloaded.host.querySelector('[data-af-cash-state="ok"]')).toBeTruthy());
      expect(reloaded.host.querySelector('[data-af-cash-day]')?.getAttribute('data-af-cash-day')).toBe('2026-12-28');
      expect(reloaded.host.querySelector('[data-af-cash-closing]')?.textContent).toContain('−120\u00A0000,00 RUB');
      expect(window.location.search).not.toContain('amount=');
      expect(window.location.search).not.toContain('minor=');
      expect(writes).toBe(0);
    } finally {
      reloaded.app.unmount();
    }
  });

  it('E11 (2nd dataset, mobile 320px): shows November exact figures and restores across URL reload', async () => {
    setViewport(320);
    const nov = makeSnapshotNov();
    let writes = 0;
    const api: PersonaTransport = {
      shell: async () => ({
        active: OWNER,
        destinations: [OWNER],
        orgId: ORG_A,
        orgTitle: 'ООО «Альфа»',
        period: '2026-11-01 — 2026-11-30',
        freshness: nov.freshness ?? '',
      }),
      activate: async () => {},
      screen: async () => makeOwnerPage(nov),
      search: async () => [],
      post: async () => {
        writes++;
        throw new Error('unexpected write');
      },
      loadForecastSnapshot: async () => nov,
    };

    const { host, app } = mountShell(api);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-open-first-gap="2026-11-25"]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-open-first-gap="2026-11-25"]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-state="ok"]')).toBeTruthy());

      expect(host.querySelector('[data-af-cash-opening]')?.textContent).toContain('310\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-cash-day-flow-total]')?.textContent).toContain('−445\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-cash-closing]')?.textContent).toContain('−135\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-owner-primary="open_due"]')?.textContent?.trim()).toBe('Показать платежи на 25 ноября');
      expect(window.location.search).toContain('day=2026-11-25');
      expect(window.location.search).toContain('snapshotId=s1_nov');
      expect(writes).toBe(0);
    } finally {
      app.unmount();
    }
  });

  it('E21: separates 26th vs 28th on s7, halts reveal on s7→s8 switch until explicit refresh all, and handles unavailable s7', async () => {
    setViewport(1440);
    let serverSnapshot = makeSnapshotS7Dec();
    let return404 = false;
    let writes = 0;
    const api: PersonaTransport = {
      shell: async () => ({
        active: OWNER,
        destinations: [OWNER],
        orgId: ORG_A,
        orgTitle: 'ООО «Альфа»',
        period: '2026-12-01 — 2026-12-31',
        freshness: serverSnapshot.freshness ?? '',
      }),
      activate: async () => {},
      screen: async () => makeOwnerPage(serverSnapshot),
      search: async () => [],
      post: async () => {
        writes++;
        throw new Error('unexpected write');
      },
      loadForecastSnapshot: async () => {
        if (return404) {
          throw await makeProblem(404, 'aifina.treasury.forecast_missing', false, 'req-404');
        }
        return serverSnapshot;
      },
    };

    const { host, app } = mountShell(api);
    try {
      // Open first gap (26 Dec) on s7.
      await vi.waitFor(() => expect(host.querySelector('[data-af-open-first-gap="2026-12-26"]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-open-first-gap="2026-12-26"]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-day="2026-12-26"]')).toBeTruthy());

      expect(host.querySelector('[data-af-cash-day-flow-total]')?.textContent).toContain('−440\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-cash-closing]')?.textContent).toContain('−20\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-owner-primary="open_due"]')?.textContent?.trim()).toBe('Показать платежи на 26 декабря');

      // Switch to minimum (28 Dec) on the same s7 snapshot: only -100 000,00 RUB on 28th!
      host.querySelector<HTMLButtonElement>('[data-af-cash-pick-date="2026-12-28"]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-day="2026-12-28"]')).toBeTruthy());
      expect(host.querySelector('[data-af-cash-day-flow-total]')?.textContent).toContain('−100\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-cash-flows]')?.textContent).not.toContain('−540\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-owner-primary="open_due"]')?.textContent?.trim()).toBe('Показать платежи на 28 декабря');

      // Open wide inspector via open_due and confirm synchronization.
      host.querySelector<HTMLButtonElement>('[data-af-owner-primary="open_due"]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-day-panel="inspector"]')).toBeTruthy());
      expect(host.querySelector('[data-af-cash-day-panel="inspector"]')?.textContent).toContain('−100\u00A0000,00 RUB');

      // Now publish s8 (same minimum -120 000 on 28th, but -540 000 outflow).
      serverSnapshot = makeSnapshotS8Dec();
      host.querySelector<HTMLButtonElement>('[data-af-cash-refresh]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-state="snapshot_changed"]')).toBeTruthy());

      // Reveal MUST be halted with ZERO flow rows and NO -540 000 leak.
      expect(host.querySelector('[data-af-cash-flows]')).toBeNull();
      expect(host.textContent).not.toContain('540\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-expected-snapshot="s7_dec"]')).toBeTruthy();
      expect(host.querySelector('[data-af-actual-snapshot="s8_dec"]')).toBeTruthy();

      // Explicit "Обновить всё" loads s8 atomically.
      host.querySelector<HTMLButtonElement>('[data-af-cash-refresh-all]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-cash-snapshot="s8_dec"]')).toBeTruthy());
      expect(host.querySelector('[data-af-cash-day-flow-total]')?.textContent).toContain('−540\u00A0000,00 RUB');
      expect(host.querySelector('[data-af-cash-flows]')?.textContent).toContain('Аренда');
      expect(host.querySelector('[data-af-cash-flows]')?.textContent).toContain('Поставщик');

      // Unavailable s7 (404) stops reveal until full refresh.
      window.history.replaceState(null, '', '/?section=cash&asOfDay=2026-12-21&day=2026-12-28&snapshotId=s7_dec&horizonDays=30&currency=RUB');
      return404 = true;
    } finally {
      app.unmount();
    }

    const unavail = mountShell(api);
    try {
      await vi.waitFor(() => expect(unavail.host.querySelector('[data-af-cash-state="snapshot_unavailable"]')).toBeTruthy());
      expect(unavail.host.querySelector('[data-af-cash-flows]')).toBeNull();
      expect(unavail.host.querySelector('[data-af-cash-support-ref]')?.textContent).toContain('req-404');
      expect(unavail.host.querySelector('[data-af-cash-period-preserved]')?.textContent).toContain('2026-12-01 — 2026-12-31');

      return404 = false;
      unavail.host.querySelector<HTMLButtonElement>('[data-af-cash-refresh-all]')!.click();
      await vi.waitFor(() => expect(unavail.host.querySelector('[data-af-cash-snapshot="s8_dec"]')).toBeTruthy());
      expect(writes).toBe(0);
    } finally {
      unavail.app.unmount();
    }
  });

  it('handles negative transitions: 403, 503 retry, missing day, role restriction, org switch, mixed currency, resize, and legacy bare response', async () => {
    // 1. 403 hides rows and marks non-retryable.
    window.history.replaceState(null, '', '/?section=cash&asOfDay=2026-12-21&day=2026-12-28&snapshotId=s7_dec&horizonDays=30&currency=RUB');
    let mode: '403' | '503' | 'ok' | 'missing_day' = '403';
    const api403: PersonaTransport = {
      shell: async () => ({
        active: OWNER,
        destinations: [OWNER],
        orgId: ORG_A,
        period: '2026-12-01 — 2026-12-31',
      }),
      activate: async () => {},
      screen: async () => makeOwnerPage(null),
      search: async () => [],
      post: async () => { throw new Error('unexpected write'); },
      loadForecastSnapshot: async () => {
        if (mode === '403') throw await makeProblem(403, 'aifina.authz.access_denied', false, 'trace-403');
        if (mode === '503') throw await makeProblem(503, 'aifina.infra.unavailable', true, 'trace-503');
        const snap = makeSnapshotS7Dec();
        if (mode === 'missing_day') {
          return { ...snap, dailySeries: snap.dailySeries.filter(p => p.day !== '2026-12-28') };
        }
        return snap;
      },
    };
    const h1 = mountShell(api403);
    try {
      await vi.waitFor(() => expect(h1.host.querySelector('[data-af-cash-state="error"]')).toBeTruthy());
      expect(h1.host.querySelector('[data-af-cash-flows]')).toBeNull();
      expect(h1.host.querySelector('[data-af-cash-support-ref]')?.textContent).toContain('trace-403');
      expect(h1.host.querySelector('[data-af-cash-retry]')).toBeNull();
    } finally {
      h1.app.unmount();
    }

    // 2. 503 allows retry and recovers cleanly; resize preserves selected day & snapshot.
    mode = '503';
    const h2 = mountShell(api403);
    try {
      await vi.waitFor(() => expect(h2.host.querySelector('[data-af-cash-retry]')).toBeTruthy());
      expect(h2.host.querySelector('[data-af-cash-support-ref]')?.textContent).toContain('trace-503');
      mode = 'ok';
      h2.host.querySelector<HTMLButtonElement>('[data-af-cash-retry]')!.click();
      await vi.waitFor(() => expect(h2.host.querySelector('[data-af-cash-state="ok"]')).toBeTruthy());

      // Resize 1440 → 360 → 1440 preserves selected day and snapshot.
      setViewport(360);
      await nextTick();
      expect(h2.host.querySelector('[data-af-cash-day]')?.getAttribute('data-af-cash-day')).toBe('2026-12-28');
      expect(h2.host.querySelector('[data-af-cash-snapshot]')?.getAttribute('data-af-cash-snapshot')).toBe('s7_dec');
      setViewport(1440);
      await nextTick();
      expect(h2.host.querySelector('[data-af-cash-day]')?.getAttribute('data-af-cash-day')).toBe('2026-12-28');
    } finally {
      h2.app.unmount();
    }

    // 3. Missing day does NOT auto-substitute another date and preserves period.
    mode = 'missing_day';
    const h3 = mountShell(api403);
    try {
      await vi.waitFor(() => expect(h3.host.querySelector('[data-af-cash-state="day_missing"]')).toBeTruthy());
      expect(h3.host.querySelector('[data-af-cash-flows]')).toBeNull();
      expect(h3.host.querySelector('[data-af-cash-period-preserved]')?.textContent).toContain('2026-12-01 — 2026-12-31');
      expect(h3.host.querySelector('[data-af-cash-refresh-all]')?.textContent?.trim()).toBe('Пересчитать');
    } finally {
      h3.app.unmount();
    }

    // 4. Restricted owner without `cash` permission triggers 0 forecast reads.
    let restrictedReads = 0;
    const restrictedOwner: Destination = { ...OWNER, navSections: ['cockpit'] };
    const h4 = mountShell({
      shell: async () => ({ active: restrictedOwner, destinations: [restrictedOwner], orgId: ORG_A }),
      activate: async () => {},
      screen: async () => makeOwnerPage(makeSnapshotS7Dec()),
      search: async () => [],
      post: async () => { throw new Error('unexpected write'); },
      loadForecastSnapshot: async () => {
        restrictedReads++;
        return makeSnapshotS7Dec();
      },
    });
    try {
      await vi.waitFor(() => expect(h4.host.querySelector('[data-af-owner-route-error]')).toBeTruthy());
      expect(restrictedReads).toBe(0);
    } finally {
      h4.app.unmount();
    }

    // 5. Late orgA response after switching to orgB is discarded.
    let resolveOrgA!: (v: ForecastSnapshot) => void;
    const orgAState = makeSnapshotS7Dec();
    const orgBState = { ...makeSnapshotNov(), orgId: ORG_B, id: 's1_org_b' };
    const apiOrgA: PersonaTransport = {
      shell: async () => ({ active: OWNER, destinations: [OWNER], orgId: ORG_A }),
      activate: async () => {},
      screen: async () => makeOwnerPage(orgAState, ORG_A),
      search: async () => [],
      post: async () => { throw new Error('unexpected write'); },
      loadForecastSnapshot: async () => new Promise<ForecastSnapshot>(r => { resolveOrgA = r; }),
    };
    const apiOrgB: PersonaTransport = {
      shell: async () => ({ active: OWNER, destinations: [OWNER], orgId: ORG_B }),
      activate: async () => {},
      screen: async () => makeOwnerPage(orgBState, ORG_B),
      search: async () => [],
      post: async () => { throw new Error('unexpected write'); },
      loadForecastSnapshot: async () => orgBState,
    };
    window.history.replaceState(null, '', '/?section=cash&asOfDay=2026-12-21&day=2026-12-28&snapshotId=s7_dec&horizonDays=30&currency=RUB');
    const hostOrg = document.createElement('div');
    document.body.append(hostOrg);
    const { ref: vueRef, h } = await import('vue');
    const activeApi = vueRef<PersonaTransport>(apiOrgA);
    const activeOrgId = vueRef(ORG_A);
    const orgApp = createApp({
      render: () => h(AfPersonaShell, { api: activeApi.value, orgId: activeOrgId.value }),
    });
    orgApp.mount(hostOrg);
    try {
      await vi.waitFor(() => expect(resolveOrgA).toBeTypeOf('function'));
      activeApi.value = apiOrgB;
      activeOrgId.value = ORG_B;
      await vi.waitFor(() => expect(hostOrg.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());
      resolveOrgA(orgAState);
      await nextTick();
      expect(hostOrg.querySelector('[data-af-cockpit-snapshot-meta]')?.textContent).toContain('s1_org_b');
      expect(hostOrg.textContent).not.toContain('s7_dec');
    } finally {
      orgApp.unmount();
    }

    // 6. Mixed currency (EUR inside RUB snapshot) fails closed.
    expect(() =>
      parseForecastSnapshot({
        ...makeSnapshotS7Dec(),
        drilldownTrace: [
          {
            day: '2026-12-28',
            reason: 'bad_fx',
            contribution: {
              p10: { minor: '-100', currency: 'EUR' },
              p50: { minor: '-100', currency: 'EUR' },
              p90: { minor: '-100', currency: 'EUR' },
            },
          },
        ],
      }),
    ).toThrow(/currency_mismatch/);

    // 7. Browser popstate re-verifies snapshot/role without issuing writes.
    let popWrites = 0;
    let popReads = 0;
    window.history.replaceState(null, '', '/?section=cockpit');
    const hPop = mountShell({
      shell: async () => ({ active: OWNER, destinations: [OWNER], orgId: ORG_A }),
      activate: async () => {},
      screen: async () => makeOwnerPage(makeSnapshotS7Dec()),
      search: async () => [],
      post: async () => { popWrites++; throw new Error('unexpected write'); },
      loadForecastSnapshot: async () => { popReads++; return makeSnapshotS7Dec(); },
    });
    try {
      await vi.waitFor(() => expect(hPop.host.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());
      window.history.replaceState(null, '', '/?section=cash&navFilter=forecast_minimum&asOfDay=2026-12-21&day=2026-12-26&snapshotId=s7_dec&horizonDays=30&currency=RUB&dayKind=first_gap');
      window.dispatchEvent(new PopStateEvent('popstate'));
      await vi.waitFor(() => expect(hPop.host.querySelector('[data-af-cash-day="2026-12-26"]')).toBeTruthy());
      expect(popReads).toBe(1);
      expect(popWrites).toBe(0);
    } finally {
      hPop.app.unmount();
    }

    // 6. Legacy bare response without snapshot id or firstGapDays renders honestly.
    const legacyRaw = {
      asOfDay: '2026-12-21',
      horizonDays: 30,
      currency: 'RUB',
      freeCashB0: { minor: '42000000', currency: 'RUB' },
      ensUpcomingReserve: { minor: '0', currency: 'RUB' },
      minBalance: {
        p10: { minor: '-12000000', currency: 'RUB' },
        p50: { minor: '-12000000', currency: 'RUB' },
        p90: { minor: '-12000000', currency: 'RUB' },
      },
      dailySeries: [
        {
          day: '2026-12-28',
          p10: { minor: '-12000000', currency: 'RUB' },
          p50: { minor: '-12000000', currency: 'RUB' },
          p90: { minor: '-12000000', currency: 'RUB' },
        },
      ],
      drilldownTrace: [],
    };
    const legacy = parseForecastSnapshot(legacyRaw);
    expect(legacy.legacyBare).toBe(true);
    expect(legacy.id).toBe('');
    window.history.replaceState(null, '', '/?section=cash&asOfDay=2026-12-21&day=2026-12-28&horizonDays=30&currency=RUB');
    const hLegacy = mountShell({
      shell: async () => ({ active: OWNER, destinations: [OWNER], orgId: ORG_A }),
      activate: async () => {},
      screen: async () => makeOwnerPage(legacy),
      search: async () => [],
      post: async () => { throw new Error('unexpected write'); },
      loadForecastSnapshot: async () => legacy,
    });
    try {
      await vi.waitFor(() => expect(hLegacy.host.querySelector('[data-af-cash-meta]')).toBeTruthy());
      expect(hLegacy.host.querySelector('[data-af-cash-meta]')?.textContent).toContain('без версии (прежний формат)');
    } finally {
      hLegacy.app.unmount();
    }
  });

  it('matches live Rust CashGapForecastReadQuery wire contract (optional snapshotId pin)', async () => {
    const qs = buildForecastQueryString({
      asOfDay: '2026-12-21',
      horizonDays: 30,
      currency: 'RUB' as CurrencyCode,
    });
    expect(qs).toBe('asOfDay=2026-12-21&horizonDays=30&currency=RUB');
    expect(qs).not.toContain('snapshotId');

    const pinnedQs = buildForecastQueryString({
      asOfDay: '2026-12-21',
      horizonDays: 30,
      currency: 'RUB' as CurrencyCode,
      snapshotId: 's7_dec',
    });
    expect(pinnedQs).toBe('asOfDay=2026-12-21&horizonDays=30&currency=RUB&snapshotId=s7_dec');

    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockResolvedValueOnce(
      new Response(JSON.stringify(makeSnapshotS7Dec()), {
        status: 200,
        headers: { 'content-type': 'application/json; charset=utf-8' },
      }),
    );
    const snap = await personaTransport.loadForecastSnapshot!({
      asOfDay: '2026-12-21',
      horizonDays: 30,
      currency: 'RUB' as CurrencyCode,
      snapshotId: 's7_dec',
    });
    expect(snap.id).toBe('s7_dec');
    expect(fetchSpy).toHaveBeenCalledTimes(1);
    const calledUrl = String(fetchSpy.mock.calls[0]?.[0] ?? '');
    expect(calledUrl).toContain('/api/v1/treasury/forecast?asOfDay=2026-12-21&horizonDays=30&currency=RUB&snapshotId=s7_dec');
  });
});
