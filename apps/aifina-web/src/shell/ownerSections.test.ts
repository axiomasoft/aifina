// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {OWNER_NAV_ITEMS} from './ownerNavigation';
import {PersonaProblem, type Destination, type Navigation, type Page, type PersonaTransport} from './personaTransport';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const OWNER_SECTIONS = ['cockpit', 'cash', 'taxes', 'pnl', 'approvals'];
const OWNER: Destination = {
  role: 'owner',
  title: 'Руководитель',
  screenKey: 'studio.owner_cockpit',
  navSections: OWNER_SECTIONS,
};

function makeOwnerPage(opts: {empty?: boolean; withApproval?: boolean} = {}): Page {
  const screen = structuredClone(fixture.owner) as unknown as Page['screen'];
  if (opts.empty) {
    screen.bindings = {};
  }
  const approval = {
    requestState: 'pending',
    arguments: {cost_account: 'services'},
    bucket: 'urgent',
    proposal: {
      targetId: 'doc_01J00000000000000000000077',
      preview: {
        before: {minor: '100000', currency: 'RUB'},
        after: {minor: '250000', currency: 'RUB'},
      },
    },
  };
  return {
    screen,
    orgId: ORG_A,
    orgTitle: 'ООО «Альфа»',
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-21T10:00:00Z',
    selectedDay: '2026-12-28',
    ...(opts.withApproval ? {approvals: [approval]} : {}),
  } as Page;
}

function makeApi(opts: {
  sections?: string[];
  omitNavSections?: boolean;
  empty?: boolean;
  withApproval?: boolean;
  approvals?: unknown[];
  forecast?: unknown;
  failActivate?: () => boolean;
} = {}): PersonaTransport {
  const dest: Destination = opts.omitNavSections
    ? {role: OWNER.role, title: OWNER.title, screenKey: OWNER.screenKey}
    : {
        ...OWNER,
        ...(opts.sections !== undefined ? {navSections: opts.sections} : {}),
      };
  return {
    shell: async (): Promise<Navigation> => ({
      active: dest,
      destinations: [dest],
      orgId: ORG_A,
      orgTitle: 'ООО «Альфа»',
      period: '2026-12-01 — 2026-12-31',
      freshness: '2026-12-21T10:00:00Z',
      selectedDay: '2026-12-28',
    }),
    activate: async () => {
      if (opts.failActivate?.()) throw new Error('denied');
    },
    screen: async () => {
      const page = makeOwnerPage({empty: opts.empty ?? false, withApproval: opts.withApproval ?? true});
      if (opts.approvals !== undefined) {
        (page as unknown as {approvals: unknown[]}).approvals = opts.approvals;
      }
      if (opts.forecast !== undefined) {
        page.screen.forecast = opts.forecast;
      }
      return page;
    },
    search: async () => [],
    post: async () => { throw new Error('unexpected post'); },
  };
}

afterEach(() => {
  document.body.innerHTML = '';
  window.history.replaceState(null, '', '/');
  vi.restoreAllMocks();
});

describe('L03a owner five-section navigation bound to registry and data (E3)', () => {
  it('switches title, screenId, source, primary action and body across all 5 owner sections', async () => {
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api: makeApi(), orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());

      for (const expected of OWNER_NAV_ITEMS) {
        host.querySelector<HTMLButtonElement>(`[data-af-section="${expected.routeKey}"]`)!.click();
        await nextTick();
        const sectionEl = host.querySelector('[data-af-owner-section]')!;
        expect(sectionEl.getAttribute('data-af-owner-section')).toBe(expected.routeKey);
        expect(sectionEl.getAttribute('data-af-screen-id')).toBe(expected.screenId);
        expect(host.querySelector('[data-af-owner-heading]')?.textContent?.trim()).toBe(expected.label);
        expect(host.querySelector('[data-af-owner-source]')?.textContent).toContain(expected.sourceLabel);
        const primaryBtn = host.querySelector<HTMLButtonElement>('[data-af-owner-primary]')!;
        expect(primaryBtn.getAttribute('data-af-owner-primary')).toBe(expected.primary.actionId);
        expect(primaryBtn.textContent?.trim()).toBe(expected.primary.label);
      }

      // Check real content difference per section (not just focus shift).
      host.querySelector<HTMLButtonElement>('[data-af-section="taxes"]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-owner-view="taxes"]')).toBeTruthy();
      expect(host.querySelector('[data-af-tax-days]')?.textContent).toContain('5 / 25 / 28');
      expect(host.querySelector('[data-af-signal="free_cash"]')).toBeNull();

      host.querySelector<HTMLButtonElement>('[data-af-section="pnl"]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-owner-view="pnl"]')).toBeTruthy();
      expect(host.querySelector('[data-af-signal="profit_mtd"]')).toBeTruthy();
      expect(host.querySelector('[data-af-signal="tax_reserve"]')).toBeNull();

      host.querySelector<HTMLButtonElement>('[data-af-section="approvals"]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-owner-view="approvals"]')).toBeTruthy();
      expect(host.querySelector('[data-af-approval="doc_01J00000000000000000000077"]')).toBeTruthy();

      // Primary action "Рассмотреть" opens approval drawer.
      host.querySelector<HTMLButtonElement>('[data-af-owner-primary="review"]')!.click();
      await nextTick();
      expect(host.querySelector('aside[aria-label="review"]')).toBeTruthy();
    } finally {
      app.unmount();
    }
  });

  it('opens E3 search terms and restores previous section and filter on Back', async () => {
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api: makeApi(), orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-search]')).toBeTruthy());

      const cases: Array<{q: string; pick: string; section: string; filter: string}> = [
        {q: 'Продажи', pick: 'search_sales', section: 'pnl', filter: 'sales'},
        {q: 'Долги', pick: 'search_debts', section: 'cash', filter: 'receivables'},
        {q: 'Баланс', pick: 'search_balance', section: 'pnl', filter: 'balance'},
        {q: 'Календарь', pick: 'search_calendar', section: 'cash', filter: 'calendar'},
        {q: 'Платежи к согласованию', pick: 'search_pending_payments', section: 'approvals', filter: 'pending_payments'},
      ];

      for (const tc of cases) {
        const input = host.querySelector<HTMLInputElement>('[data-af-owner-search]')!;
        input.value = tc.q;
        input.dispatchEvent(new Event('input'));
        await nextTick();
        const pick = host.querySelector<HTMLButtonElement>(`[data-af-search-pick="${tc.pick}"]`)!;
        expect(pick).toBeTruthy();
        pick.click();
        await nextTick();
        expect(host.querySelector('[data-af-owner-section]')?.getAttribute('data-af-owner-section')).toBe(tc.section);
        expect(window.location.search).toContain(`section=${tc.section}`);
        expect(window.location.search).toContain(`navFilter=${tc.filter}`);
      }

      // Back restores previous section AND its filter ("Календарь" -> cash + calendar).
      host.querySelector<HTMLButtonElement>('[data-af-owner-back]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-owner-section]')?.getAttribute('data-af-owner-section')).toBe('cash');
      expect(window.location.search).toContain('navFilter=calendar');
      expect(host.querySelector('[data-af-owner-slice-unavailable="calendar"]')).toBeTruthy();

      // Primary action on cockpit navigates to cash + forecast_minimum filter and Back returns to cockpit.
      host.querySelector<HTMLButtonElement>('[data-af-section="cockpit"]')!.click();
      await nextTick();
      host.querySelector<HTMLButtonElement>('[data-af-owner-primary="open_risk"]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-owner-section]')?.getAttribute('data-af-owner-section')).toBe('cash');
      expect(window.location.search).toContain('navFilter=forecast_minimum');
      host.querySelector<HTMLButtonElement>('[data-af-owner-back]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-owner-section]')?.getAttribute('data-af-owner-section')).toBe('cockpit');
    } finally {
      app.unmount();
    }
  });

  it('resolves legacy URL aliases and refuses unresolved or unauthorized routes (deny_unresolved)', async () => {
    window.history.replaceState(null, '', '/?section=debts');
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api: makeApi(), orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="cash"]')).toBeTruthy());
      expect(window.location.search).toContain('section=cash');
      expect(window.location.search).toContain('navFilter=receivables');
      expect(host.querySelector('[data-af-signal="overdue_receivables"]')).toBeTruthy();
      expect(host.querySelector('[data-af-signal="free_cash"]')).toBeNull();
    } finally {
      app.unmount();
    }

    // Restricted owner (only cockpit & cash) opening taxes via URL -> refused, falls back to cockpit.
    window.history.replaceState(null, '', '/?section=taxes');
    const host2 = document.createElement('div');
    document.body.append(host2);
    const app2 = createApp(AfPersonaShell, {api: makeApi({sections: ['cockpit', 'cash']}), orgId: ORG_A});
    app2.mount(host2);
    try {
      await vi.waitFor(() => expect(host2.querySelector('[data-af-owner-route-error]')).toBeTruthy());
      expect(host2.querySelector('[data-af-owner-route-error]')?.textContent).toContain('taxes');
      expect(host2.querySelector('[data-af-owner-section]')?.getAttribute('data-af-owner-section')).toBe('cockpit');

      // Unknown search term shows unavailability without leaving cockpit.
      const input = host2.querySelector<HTMLInputElement>('[data-af-owner-search]')!;
      input.value = 'НесуществующийРаздел';
      input.dispatchEvent(new Event('input'));
      await nextTick();
      expect(host2.querySelector('[data-af-owner-search-empty]')).toBeTruthy();
      input.closest('form')!.dispatchEvent(new Event('submit', {cancelable: true}));
      await nextTick();
      expect(host2.querySelector('[data-af-owner-route-error]')?.textContent).toContain('НесуществующийРаздел');
      expect(host2.querySelector('[data-af-owner-section]')?.getAttribute('data-af-owner-section')).toBe('cockpit');

      // Recover button clears alert and keeps allowed page.
      host2.querySelector<HTMLButtonElement>('[data-af-owner-recover]')!.click();
      await nextTick();
      expect(host2.querySelector('[data-af-owner-route-error]')).toBeNull();
      expect(host2.querySelector('[data-af-owner-section]')?.getAttribute('data-af-owner-section')).toBe('cockpit');
    } finally {
      app2.unmount();
    }
  });

  it('shows contract whenEmpty hints on empty bindings and truly omits navSections on legacy responses', async () => {
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api: makeApi({empty: true, withApproval: false}), orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());
      for (const expected of OWNER_NAV_ITEMS) {
        host.querySelector<HTMLButtonElement>(`[data-af-section="${expected.routeKey}"]`)!.click();
        await nextTick();
        expect(host.textContent).toContain(expected.whenEmpty);
      }
    } finally {
      app.unmount();
    }

    // Legacy response where navSections property is completely absent -> allows only cockpit.
    const hostLegacy = document.createElement('div');
    document.body.append(hostLegacy);
    const appLegacy = createApp(AfPersonaShell, {api: makeApi({omitNavSections: true}), orgId: ORG_A});
    appLegacy.mount(hostLegacy);
    try {
      await vi.waitFor(() => expect(hostLegacy.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());
      expect(hostLegacy.querySelectorAll('[data-af-section]').length).toBe(0);
    } finally {
      appLegacy.unmount();
    }
  });

  it('B04: refuses explicit empty navSections and never reopens revoked taxes via Back after 403 -> retry', async () => {
    // Explicit empty navSections: [] must NOT silently become ['cockpit'].
    const hostEmpty = document.createElement('div');
    document.body.append(hostEmpty);
    const appEmpty = createApp(AfPersonaShell, {api: makeApi({sections: []}), orgId: ORG_A});
    appEmpty.mount(hostEmpty);
    try {
      await vi.waitFor(() => expect(hostEmpty.querySelector('[data-af-owner-no-sections]')).toBeTruthy());
      expect(hostEmpty.querySelector('[data-af-owner-section="cockpit"]')).toBeNull();
      expect(hostEmpty.querySelector('[data-af-signal="free_cash"]')).toBeNull();
      expect(hostEmpty.querySelector('[data-af-signal="tax_reserve"]')).toBeNull();
    } finally {
      appEmpty.unmount();
    }

    // Open taxes -> cash -> 403 on role switch -> retry with ['cockpit', 'cash'] -> Back cannot open taxes!
    let revoked = false;
    const chiefDest: Destination = {
      role: 'chief_accountant',
      title: 'Главный бухгалтер',
      screenKey: 'studio.chief_workbench',
      navSections: ['primary_docs'],
    };
    const api: PersonaTransport = {
      shell: async (): Promise<Navigation> => {
        const ownerDest: Destination = {
          ...OWNER,
          navSections: revoked ? ['cockpit', 'cash'] : OWNER_SECTIONS,
        };
        return {
          active: ownerDest,
          destinations: [ownerDest, chiefDest],
          orgId: ORG_A,
          orgTitle: 'ООО «Альфа»',
          period: '2026-12-01 — 2026-12-31',
          freshness: '2026-12-21T10:00:00Z',
        };
      },
      activate: async role => {
        if (role === 'chief_accountant') {
          revoked = true;
          throw await PersonaProblem.from(Response.json({code: 'aifina.auth.permission_denied'}, {status: 403}));
        }
      },
      screen: async () => makeOwnerPage({withApproval: true}),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-section="taxes"]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-section="taxes"]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-signal="tax_reserve"]')).toBeTruthy();

      host.querySelector<HTMLButtonElement>('[data-af-section="cash"]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-owner-section="cash"]')).toBeTruthy();

      const chiefBtn = [...host.querySelectorAll<HTMLButtonElement>('[aria-label="Workspace"] button')]
        .find(b => b.textContent === chiefDest.title)!;
      chiefBtn.click();
      await vi.waitFor(() => expect(host.querySelector('[role="alert"]')).toBeTruthy());

      [...host.querySelectorAll('button')].find(b => b.textContent === 'Повторить')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section]')).toBeTruthy());
      expect(host.querySelector('[data-af-section="taxes"]')).toBeNull();
      expect(host.querySelector('[data-af-owner-back]')).toBeNull();
      expect(host.querySelector('[data-af-signal="tax_reserve"]')).toBeNull();
    } finally {
      app.unmount();
    }
  });

  it('B05: primary actions render domain inspector headings, honest unavailability without unconfirmed Dec 28, and working return', async () => {
    const api: PersonaTransport = {
      shell: async () => ({
        active: OWNER,
        destinations: [OWNER],
        orgId: ORG_A,
        orgTitle: 'ООО «Альфа»',
        period: '2026-12-01 — 2026-12-31',
        freshness: '2026-12-21T10:00:00Z',
        // No selectedDay!
      }),
      activate: async () => {},
      screen: async () => ({
        screen: structuredClone(fixture.owner) as unknown as Page['screen'],
        orgId: ORG_A,
      }),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());

      // cash: no hardcoded "28 декабря" when selectedDay is absent; dedicated inspector heading + return.
      host.querySelector<HTMLButtonElement>('[data-af-section="cash"]')!.click();
      await nextTick();
      const cashPrimary = host.querySelector<HTMLButtonElement>('[data-af-owner-primary="open_due"]')!;
      expect(cashPrimary.textContent).not.toContain('28 декабря');
      cashPrimary.click();
      await nextTick();
      expect(host.querySelector('[data-af-owner-inspector-heading]')?.textContent).toContain('Платежи по дням');
      expect(host.querySelector('[data-af-owner-action-unavailable="open_due"]')?.textContent).toContain('Показать, как подключить данные банка');
      expect(host.querySelector('aside[aria-label="inspector"]')?.textContent).not.toContain('Owner Cockpit');
      host.querySelector<HTMLButtonElement>('[data-af-owner-inspector-return]')!.click();
      await nextTick();
      expect(host.querySelector('aside[aria-label="inspector"]')).toBeNull();

      // taxes: unconfirmed reference days + calendar setup guidance.
      host.querySelector<HTMLButtonElement>('[data-af-section="taxes"]')!.click();
      await nextTick();
      host.querySelector<HTMLButtonElement>('[data-af-owner-primary="open_deadline"]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-owner-inspector-heading]')?.textContent).toContain('Ближайший срок по налогам');
      expect(host.querySelector('[data-af-inspector-tax-days]')?.textContent).toContain('не подтверждённый календарь');
      expect(host.querySelector('[data-af-owner-action-unavailable="open_deadline"]')?.textContent).toContain('Проверить настройку календаря с бухгалтером');
      expect(host.querySelector('aside[aria-label="inspector"]')?.textContent).not.toContain('Owner Cockpit');
      host.querySelector<HTMLButtonElement>('[data-af-owner-inspector-return]')!.click();
      await nextTick();

      // pnl: dedicated explain_change heading + unavailability alert.
      host.querySelector<HTMLButtonElement>('[data-af-section="pnl"]')!.click();
      await nextTick();
      host.querySelector<HTMLButtonElement>('[data-af-owner-primary="explain_change"]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-owner-inspector-heading]')?.textContent).toContain('Состав изменения прибыли');
      expect(host.querySelector('[data-af-owner-action-unavailable="explain_change"]')?.textContent).toContain('Выбрать другой период');
      expect(host.querySelector('aside[aria-label="inspector"]')?.textContent).not.toContain('Owner Cockpit');
      host.querySelector<HTMLButtonElement>('[data-af-owner-inspector-return]')!.click();
      await nextTick();
      expect(host.querySelector('aside[aria-label="inspector"]')).toBeNull();
    } finally {
      app.unmount();
    }
  });

  it('B06: hides aggregate proxies for unconnected slices, renders real calendar snapshot when available, and filters mixed approvals queue', async () => {
    const mixedApprovals = [
      {
        requestState: 'pending',
        arguments: {cost_account: 'suppliers'},
        bucket: 'urgent',
        proposal: {targetId: 'pay_01J00000000000000000000001', preview: {before: {minor: '10000', currency: 'RUB'}, after: {minor: '20000', currency: 'RUB'}}},
      },
      {
        requestState: 'completed',
        arguments: {cost_account: 'suppliers'},
        bucket: 'review',
        proposal: {targetId: 'pay_01J00000000000000000000002', preview: {before: {minor: '10000', currency: 'RUB'}, after: {minor: '15000', currency: 'RUB'}}},
      },
      {
        requestState: 'pending',
        arguments: {cost_account: 'corrections'},
        bucket: 'correction',
        proposal: {targetId: 'doc_01J00000000000000000000003', preview: {before: {minor: '5000', currency: 'RUB'}, after: {minor: '4000', currency: 'RUB'}}},
      },
      {
        requestState: 'pending',
        kind: 'hr_order',
        arguments: {cost_account: 'hr'},
        bucket: 'review',
        proposal: {targetId: 'hr_01J00000000000000000000004', preview: {before: {minor: '0', currency: 'RUB'}, after: {minor: '1000', currency: 'RUB'}}},
      },
    ];

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api: makeApi({approvals: mixedApprovals}), orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-search]')).toBeTruthy());

      const pick = async (q: string, id: string) => {
        const input = host.querySelector<HTMLInputElement>('[data-af-owner-search]')!;
        input.value = q;
        input.dispatchEvent(new Event('input'));
        await nextTick();
        host.querySelector<HTMLButtonElement>(`[data-af-search-pick="${id}"]`)!.click();
        await nextTick();
      };

      // Продажи & Баланс hide profit_mtd aggregate when no slice source is connected.
      await pick('Продажи', 'search_sales');
      expect(host.querySelector('[data-af-owner-slice-unavailable="sales"]')).toBeTruthy();
      expect(host.querySelector('[data-af-signal="profit_mtd"]')).toBeNull();

      await pick('Баланс', 'search_balance');
      expect(host.querySelector('[data-af-owner-slice-unavailable="balance"]')).toBeTruthy();
      expect(host.querySelector('[data-af-signal="profit_mtd"]')).toBeNull();

      // Календарь without snapshot hides generic cash signals.
      await pick('Календарь', 'search_calendar');
      expect(host.querySelector('[data-af-owner-slice-unavailable="calendar"]')).toBeTruthy();
      expect(host.querySelector('[data-af-signal="free_cash"]')).toBeNull();

      // Долги shows only overdue_receivables.
      await pick('Долги', 'search_debts');
      expect(host.querySelector('[data-af-signal="overdue_receivables"]')).toBeTruthy();
      expect(host.querySelector('[data-af-signal="free_cash"]')).toBeNull();

      // Платежи к согласованию keeps ONLY pending payment item.
      await pick('Платежи к согласованию', 'search_pending_payments');
      expect(host.querySelector('[data-af-owner-approvals-filter-note]')).toBeTruthy();
      expect(host.querySelector('[data-af-approval="pay_01J00000000000000000000001"]')).toBeTruthy();
      expect(host.querySelector('[data-af-approval="pay_01J00000000000000000000002"]')).toBeNull();
      expect(host.querySelector('[data-af-approval="doc_01J00000000000000000000003"]')).toBeNull();
      expect(host.querySelector('[data-af-approval="hr_01J00000000000000000000004"]')).toBeNull();
    } finally {
      app.unmount();
    }

    // With real forecast snapshot, "Календарь" shows actual dated series.
    const forecast = {
      id: 'snap_cal_1',
      orgId: ORG_A,
      permissionsVersion: 'pv_1',
      freshness: '2026-12-21T10:00:00Z',
      asOfDay: '2026-12-21',
      horizonDays: 30,
      currency: 'RUB',
      freeCashB0: {minor: '42000000', currency: 'RUB'},
      ensUpcomingReserve: {minor: '18000000', currency: 'RUB'},
      minBalance: {p10: {minor: '-12000000', currency: 'RUB'}, p50: {minor: '-12000000', currency: 'RUB'}, p90: {minor: '-12000000', currency: 'RUB'}},
      firstGapDays: ['2026-12-26', '2026-12-26', '2026-12-26'],
      dailySeries: [
        {day: '2026-12-26', p10: {minor: '-2000000', currency: 'RUB'}, p50: {minor: '-2000000', currency: 'RUB'}, p90: {minor: '-2000000', currency: 'RUB'}},
        {day: '2026-12-28', p10: {minor: '-12000000', currency: 'RUB'}, p50: {minor: '-12000000', currency: 'RUB'}, p90: {minor: '-12000000', currency: 'RUB'}},
      ],
      narrativeSummaryRu: 'Прогноз',
      drilldownTrace: [],
    };
    const hostCal = document.createElement('div');
    document.body.append(hostCal);
    const appCal = createApp(AfPersonaShell, {api: makeApi({forecast}), orgId: ORG_A});
    appCal.mount(hostCal);
    try {
      await vi.waitFor(() => expect(hostCal.querySelector('[data-af-owner-search]')).toBeTruthy());
      const input = hostCal.querySelector<HTMLInputElement>('[data-af-owner-search]')!;
      input.value = 'Календарь';
      input.dispatchEvent(new Event('input'));
      await nextTick();
      hostCal.querySelector<HTMLButtonElement>('[data-af-search-pick="search_calendar"]')!.click();
      await nextTick();
      expect(hostCal.querySelector('[data-af-owner-slice-unavailable="calendar"]')).toBeNull();
      expect(hostCal.querySelector('[data-af-owner-calendar-days]')?.textContent).toContain('2026-12-26');
      expect(hostCal.querySelector('[data-af-owner-calendar-days]')?.textContent).toContain('2026-12-28');
    } finally {
      appCal.unmount();
    }
  });

  it('B07: keeps browser Back/Forward and in-app Back button strictly synchronized in one step each', async () => {
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api: makeApi(), orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-search]')).toBeTruthy());

      const pick = async (q: string, id: string) => {
        const input = host.querySelector<HTMLInputElement>('[data-af-owner-search]')!;
        input.value = q;
        input.dispatchEvent(new Event('input'));
        await nextTick();
        host.querySelector<HTMLButtonElement>(`[data-af-search-pick="${id}"]`)!.click();
        await nextTick();
      };

      await pick('Баланс', 'search_balance');
      expect(window.location.search).toContain('section=pnl');
      expect(window.location.search).toContain('navFilter=balance');

      await pick('Календарь', 'search_calendar');
      expect(window.location.search).toContain('section=cash');
      expect(window.location.search).toContain('navFilter=calendar');

      await pick('Платежи к согласованию', 'search_pending_payments');
      expect(window.location.search).toContain('section=approvals');
      expect(window.location.search).toContain('navFilter=pending_payments');

      // Browser Back -> Календарь
      window.history.back();
      await nextTick();
      expect(host.querySelector('[data-af-owner-section]')?.getAttribute('data-af-owner-section')).toBe('cash');
      expect(window.location.search).toContain('navFilter=calendar');

      // In-app Back immediately after browser Back -> Баланс in ONE click!
      host.querySelector<HTMLButtonElement>('[data-af-owner-back]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-owner-section]')?.getAttribute('data-af-owner-section')).toBe('pnl');
      expect(window.location.search).toContain('navFilter=balance');

      // Browser Forward -> Календарь
      window.history.forward();
      await nextTick();
      expect(host.querySelector('[data-af-owner-section]')?.getAttribute('data-af-owner-section')).toBe('cash');
      expect(window.location.search).toContain('navFilter=calendar');

      // Browser Forward -> Платежи к согласованию
      window.history.forward();
      await nextTick();
      expect(host.querySelector('[data-af-owner-section]')?.getAttribute('data-af-owner-section')).toBe('approvals');
      expect(window.location.search).toContain('navFilter=pending_payments');
    } finally {
      app.unmount();
    }
  });

  it('owner due inspector renders cash day panel without unavailable alert when snapshot is loaded, and shows alert when idle', async () => {
    const forecast = {
      id: 'snap_due_1',
      orgId: ORG_A,
      permissionsVersion: 'pv_1',
      freshness: '2026-12-21T10:00:00Z',
      asOfDay: '2026-12-21',
      horizonDays: 30,
      currency: 'RUB',
      freeCashB0: {minor: '42000000', currency: 'RUB'},
      ensUpcomingReserve: {minor: '18000000', currency: 'RUB'},
      minBalance: {p10: {minor: '-12000000', currency: 'RUB'}, p50: {minor: '-12000000', currency: 'RUB'}, p90: {minor: '-12000000', currency: 'RUB'}},
      firstGapDays: ['2026-12-26', '2026-12-26', '2026-12-26'],
      dailySeries: [
        {day: '2026-12-28', p10: {minor: '-12000000', currency: 'RUB'}, p50: {minor: '-12000000', currency: 'RUB'}, p90: {minor: '-12000000', currency: 'RUB'}},
      ],
      narrativeSummaryRu: 'Прогноз',
      drilldownTrace: [],
    };

    // Case 1: ownerInspectorMode==='due' with loaded forecast (cashPanelState.kind!=='idle')
    // and empty cashAccessRequestedMessage -> AfCashDayPanel renders WITHOUT unavailable alert.
    const hostLoaded = document.createElement('div');
    document.body.append(hostLoaded);
    const appLoaded = createApp(AfPersonaShell, {api: makeApi({forecast}), orgId: ORG_A});
    appLoaded.mount(hostLoaded);
    try {
      await vi.waitFor(() => expect(hostLoaded.querySelector('[data-af-section="cash"]')).toBeTruthy());
      hostLoaded.querySelector<HTMLButtonElement>('[data-af-section="cash"]')!.click();
      await nextTick();
      hostLoaded.querySelector<HTMLButtonElement>('[data-af-owner-primary="open_due"]')!.click();
      await vi.waitFor(() =>
        expect(hostLoaded.querySelector('aside[aria-label="inspector"] [data-af-cash-day-panel="inspector"]')).toBeTruthy(),
      );
      expect(hostLoaded.querySelector('[data-af-cash-access-requested-inspector]')).toBeNull();
      expect(hostLoaded.querySelector('[data-af-owner-action-unavailable="open_due"]')).toBeNull();
    } finally {
      appLoaded.unmount();
    }

    // Case 2: ownerInspectorMode==='due' without forecast snapshot (cashPanelState.kind==='idle')
    // -> unavailable alert renders WITHOUT AfCashDayPanel.
    const hostIdle = document.createElement('div');
    document.body.append(hostIdle);
    const appIdle = createApp(AfPersonaShell, {api: makeApi(), orgId: ORG_A});
    appIdle.mount(hostIdle);
    try {
      await vi.waitFor(() => expect(hostIdle.querySelector('[data-af-section="cash"]')).toBeTruthy());
      hostIdle.querySelector<HTMLButtonElement>('[data-af-section="cash"]')!.click();
      await nextTick();
      hostIdle.querySelector<HTMLButtonElement>('[data-af-owner-primary="open_due"]')!.click();
      await vi.waitFor(() =>
        expect(hostIdle.querySelector('aside[aria-label="inspector"] [data-af-owner-action-unavailable="open_due"]')).toBeTruthy(),
      );
      expect(hostIdle.querySelector('aside[aria-label="inspector"] [data-af-cash-day-panel="inspector"]')).toBeNull();
      expect(hostIdle.querySelector('[data-af-owner-action-unavailable="open_due"]')?.textContent).toContain(
        'Источник детализации платежей на выбранную дату не подключён.',
      );
      hostIdle.querySelector<HTMLButtonElement>('[data-af-owner-inspector-return]')!.click();
      await nextTick();
      expect(hostIdle.querySelector('aside[aria-label="inspector"]')).toBeNull();
    } finally {
      appIdle.unmount();
    }
  });
});
