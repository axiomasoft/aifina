// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {OWNER_NAV_ITEMS} from './ownerNavigation';
import type {Destination, Navigation, Page, PersonaTransport} from './personaTransport';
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

function makeApi(opts: {sections?: string[]; empty?: boolean; withApproval?: boolean} = {}): PersonaTransport {
  const dest: Destination = {
    ...OWNER,
    ...(opts.sections ? {navSections: opts.sections} : {}),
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
    activate: async () => {},
    screen: async () => makeOwnerPage({empty: opts.empty ?? false, withApproval: opts.withApproval ?? true}),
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
      expect(host.querySelector('[data-af-owner-calendar-note]')).toBeTruthy();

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

  it('shows contract whenEmpty hints on empty bindings and old server responses without navSections', async () => {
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
  });
});
