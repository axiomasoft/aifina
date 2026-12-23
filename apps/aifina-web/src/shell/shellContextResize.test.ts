// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {
  PersonaProblem,
  type Destination,
  type Navigation,
  type Page,
  type PersonaTransport,
} from './personaTransport';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const LONG_SECTION_KEY = 'very_long_management_report_section';
const OWNER_SECTIONS = ['cockpit', 'cash', 'taxes', 'pnl', 'approvals', LONG_SECTION_KEY];
const OWNER: Destination = {
  role: 'owner',
  title: 'Владелец бизнеса',
  screenKey: 'studio.owner_cockpit',
  navSections: OWNER_SECTIONS,
};
const CHIEF: Destination = {
  role: 'chief_accountant',
  title: 'Главный бухгалтер',
  screenKey: 'studio.chief_workbench',
  navSections: ['primary_docs', 'ledger', 'reports'],
};

function makeOwnerPage(opts: {
  orgId?: string;
  includeMeta?: boolean;
  minor?: string;
} = {}): Page {
  const base = structuredClone(fixture.owner) as unknown as Page['screen'];
  if (opts.minor !== undefined && base.bindings.free_cash) {
    base.bindings.free_cash.value = {minor: opts.minor, currency: 'RUB'};
  }
  return {
    screen: base,
    orgId: opts.orgId ?? ORG_A,
    ...(opts.includeMeta
      ? {
          orgTitle: 'ООО «Северная Логистика»',
          period: '2026-12-01 — 2026-12-31',
          freshness: '2026-12-21T10:00:00Z',
          selectedDay: '2026-12-28',
        }
      : {}),
  };
}

function setViewportWidth(width: number) {
  Object.defineProperty(window, 'innerWidth', {configurable: true, writable: true, value: width});
  window.dispatchEvent(new Event('resize'));
}

afterEach(() => {
  document.body.innerHTML = '';
  window.history.replaceState(null, '', '/');
  setViewportWidth(1366);
  vi.restoreAllMocks();
});

describe('AfPersonaShell context preservation on resize and zoom (E2)', () => {
  it('preserves context, full labels, no 2-letter codes across 1367 -> 1366 -> 1365 -> 480 -> 320 -> 1366', async () => {
    setViewportWidth(1367);
    const api: PersonaTransport = {
      shell: async (): Promise<Navigation> => ({
        active: OWNER,
        destinations: [OWNER, CHIEF],
        orgId: ORG_A,
        orgTitle: 'ООО «Северная Логистика»',
        period: '2026-12-01 — 2026-12-31',
        freshness: '2026-12-21T10:00:00Z',
        selectedDay: '2026-12-28',
      }),
      activate: async () => {},
      screen: async () => makeOwnerPage({includeMeta: true, minor: '-12000000'}),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-context-bar]')).toBeTruthy());
      const ctxBar = () => host.querySelector('[data-af-context-bar]')!;
      const rail = () => host.querySelector<HTMLElement>('#af-shell-rail')!;
      const toggle = () => host.querySelector<HTMLButtonElement>('[data-af-menu-toggle]')!;

      // Full metadata visible; panel never auto-opens.
      expect(ctxBar().textContent).toContain('ООО «Северная Логистика»');
      expect(ctxBar().textContent).toContain('Владелец бизнеса');
      expect(ctxBar().textContent).toContain('2026-12-01 — 2026-12-31');
      expect(ctxBar().textContent).toContain('2026-12-21T10:00:00Z');
      expect(ctxBar().textContent).toContain('2026-12-28');
      expect(host.querySelector('aside')).toBeNull();

      // At 1367: rail expanded, full section labels, no 2-letter abbreviations.
      expect(rail().style.display).not.toBe('none');
      expect(toggle().textContent?.trim()).toBe('Свернуть меню');
      const labels = [...rail().querySelectorAll<HTMLButtonElement>('[data-af-section]')].map(b => b.textContent?.trim());
      expect(labels).toEqual(['Обзор', 'Деньги', 'Налоги', 'Прибыль', 'Согласования', LONG_SECTION_KEY]);
      for (const label of labels) {
        expect((label ?? '').length).toBeGreaterThan(2);
      }

      // Select "Деньги" (cash), then resize 1367 -> 1366 -> 1365.
      rail().querySelector<HTMLButtonElement>('[data-af-section="cash"]')!.click();
      await nextTick();
      expect(ctxBar().textContent).toContain('Раздел · Деньги');

      setViewportWidth(1366);
      await nextTick();
      expect(rail().style.display).not.toBe('none');
      expect(toggle().textContent?.trim()).toBe('Свернуть меню');
      expect(ctxBar().textContent).toContain('Раздел · Деньги');

      // Manual collapse and re-expand on wide viewport.
      toggle().click();
      await nextTick();
      expect(rail().style.display).toBe('none');
      expect(toggle().textContent?.trim()).toBe('Меню');
      toggle().click();
      await nextTick();
      expect(rail().style.display).not.toBe('none');

      // Below 1366 (1365 -> 480 -> 320): menu collapses behind toggle with full labels inside.
      for (const w of [1365, 480, 320]) {
        setViewportWidth(w);
        await nextTick();
        expect(rail().style.display).toBe('none');
        expect(toggle().getAttribute('aria-expanded')).toBe('false');
        expect(ctxBar().textContent).toContain('ООО «Северная Логистика»');
        expect(ctxBar().textContent).toContain('2026-12-01 — 2026-12-31');
        expect(ctxBar().textContent).toContain('2026-12-21T10:00:00Z');
      }

      // At 320: open menu, press Esc -> closes menu and restores focus to toggle.
      toggle().click();
      await nextTick();
      expect(rail().style.display).not.toBe('none');
      window.dispatchEvent(new KeyboardEvent('keydown', {code: 'Escape'}));
      await nextTick();
      expect(rail().style.display).toBe('none');
      expect(document.activeElement).toBe(toggle());

      // Open menu again and choose long label.
      toggle().click();
      await nextTick();
      rail().querySelector<HTMLButtonElement>(`[data-af-section="${LONG_SECTION_KEY}"]`)!.click();
      await nextTick();
      expect(rail().style.display).toBe('none');
      expect(ctxBar().textContent).toContain(`Раздел · ${LONG_SECTION_KEY}`);

      // Negative sign, amount and unit remain present.
      expect(host.textContent).toMatch(/[−-]120[\s\u00a0]000,00[\s\u00a0]RUB/);

      // Open day detail route in narrow window -> URL gets detail & day, close returns focus to day button.
      const dayBtn = host.querySelector<HTMLButtonElement>('[data-af-day="2026-12-28"]')!;
      dayBtn.click();
      await nextTick();
      expect(window.location.search).toContain('day=2026-12-28');
      expect(window.location.search).toContain('detail=inspector');
      expect(host.querySelector('[data-af-inspector-day]')?.textContent).toContain('2026-12-28');
      expect(document.activeElement?.textContent?.trim()).toBe('Назад к дню');

      // Close via Escape -> detail cleared, day kept in URL, focus restored to day button.
      window.dispatchEvent(new KeyboardEvent('keydown', {code: 'Escape'}));
      await nextTick();
      expect(host.querySelector('aside')).toBeNull();
      expect(window.location.search).toContain('day=2026-12-28');
      expect(window.location.search).not.toContain('detail=');
      expect(document.activeElement).toBe(dayBtn);

      // Resize back to 1366: day, section, period and company preserved.
      setViewportWidth(1366);
      await nextTick();
      expect(rail().style.display).not.toBe('none');
      expect(ctxBar().textContent).toContain('2026-12-28');
      expect(ctxBar().textContent).toContain(`Раздел · ${LONG_SECTION_KEY}`);
      expect(ctxBar().textContent).toContain('2026-12-01 — 2026-12-31');
    } finally {
      app.unmount();
    }
  });

  it('supports old response format without metadata fields without inventing values', async () => {
    const api: PersonaTransport = {
      shell: async () => ({active: OWNER, destinations: [OWNER], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makeOwnerPage({includeMeta: false}),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-context-bar]')).toBeTruthy());
      const text = host.querySelector('[data-af-context-bar]')!.textContent ?? '';
      expect(text).toContain(`Компания · ${ORG_A}`);
      expect(text).toContain('Период · не указан');
      expect(text).toContain('Свежесть · не указана');
      expect(host.querySelector('[data-af-day]')).toBeNull();
    } finally {
      app.unmount();
    }
  });

  it('clears stale context and metadata on 403 refusal and recovers on retry', async () => {
    let fail = false;
    let shellCalls = 0;
    const api: PersonaTransport = {
      shell: async () => {
        shellCalls++;
        if (fail) {
          throw await PersonaProblem.from(Response.json({code: 'aifina.auth.permission_denied'}, {status: 403}));
        }
        return {
          active: OWNER,
          destinations: [OWNER, CHIEF],
          orgId: ORG_A,
          orgTitle: 'ООО «Северная Логистика»',
          period: '2026-12-01 — 2026-12-31',
          freshness: '2026-12-21T10:00:00Z',
          selectedDay: '2026-12-28',
        };
      },
      activate: async role => {
        if (role === 'chief_accountant' && fail) {
          throw await PersonaProblem.from(Response.json({code: 'aifina.auth.permission_denied'}, {status: 403}));
        }
      },
      screen: async () => makeOwnerPage({includeMeta: true, minor: '-12000000'}),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-context-bar]')).toBeTruthy());
      expect(host.textContent).toMatch(/[−-]120[\s\u00a0]000,00[\s\u00a0]RUB/);
      fail = true;
      const chiefBtn = [...host.querySelectorAll('[aria-label="Workspace"] button')].find(b => b.textContent === CHIEF.title) as HTMLButtonElement;
      chiefBtn.click();
      await vi.waitFor(() => expect(host.querySelector('[role="alert"]')?.textContent).toContain('aifina.auth.permission_denied'));
      expect(host.querySelector('[data-af-context-bar]')).toBeNull();
      expect(host.textContent).not.toMatch(/120[\s\u00a0]000,00/);
      expect(host.textContent).not.toContain('2026-12-01 — 2026-12-31');

      fail = false;
      const callsBefore = shellCalls;
      const retryBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Повторить')!;
      retryBtn.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-context-bar]')).toBeTruthy());
      expect(shellCalls).toBe(callsBefore + 1);
      expect(host.textContent).toMatch(/[−-]120[\s\u00a0]000,00[\s\u00a0]RUB/);
    } finally {
      app.unmount();
    }
  });

  it('clears day/detail URL params on org switch so no foreign context leaks', async () => {
    window.history.replaceState(null, '', '/?day=2026-12-28&detail=inspector');
    const api: PersonaTransport = {
      shell: async () => ({active: OWNER, destinations: [OWNER], orgId: ORG_A, selectedDay: '2026-12-28'}),
      activate: async () => {},
      screen: async () => makeOwnerPage({orgId: ORG_A, includeMeta: true}),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_B});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[role="alert"]')).toBeTruthy());
      expect(host.querySelector('[data-af-context-bar]')).toBeNull();
      expect(window.location.search).not.toContain('day=');
      expect(window.location.search).not.toContain('detail=');
    } finally {
      app.unmount();
    }
  });
});
