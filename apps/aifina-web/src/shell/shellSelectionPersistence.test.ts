// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {OWNER_NAV_ITEMS} from './ownerNavigation';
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
const APPROVAL_URGENT = 'doc_01J00000000000000000000077';
const APPROVAL_REVIEW = 'doc_01J00000000000000000000088';
const OWNER_SECTIONS = ['cockpit', 'cash', 'taxes', 'pnl', 'approvals'];
const OWNER: Destination = {
  role: 'owner',
  title: 'Руководитель',
  screenKey: 'studio.owner_cockpit',
  navSections: OWNER_SECTIONS,
};
const CHIEF: Destination = {
  role: 'chief_accountant',
  title: 'Главный бухгалтер',
  screenKey: 'studio.chief_workbench',
  navSections: ['primary_docs', 'ledger', 'reports'],
};

function makeOwnerPage(opts: {orgId?: string; includeApprovals?: boolean} = {}): Page {
  return {
    screen: structuredClone(fixture.owner) as unknown as Page['screen'],
    orgId: opts.orgId ?? ORG_A,
    orgTitle: 'ООО «Альфа»',
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-21T10:00:00Z',
    selectedDay: '2026-12-28',
    approvals: opts.includeApprovals === false ? [] : [
      {
        requestState: 'req_urgent_77',
        arguments: {cost_account: 'services'},
        bucket: 'urgent',
        proposal: {
          targetId: APPROVAL_URGENT,
          preview: {
            before: {minor: '100000', currency: 'RUB'},
            after: {minor: '250000', currency: 'RUB'},
          },
        },
      },
      {
        requestState: 'req_review_88',
        arguments: {cost_account: 'logistics'},
        bucket: 'review',
        proposal: {
          targetId: APPROVAL_REVIEW,
          preview: {
            before: {minor: '50000', currency: 'RUB'},
            after: {minor: '75000', currency: 'RUB'},
          },
        },
      },
    ],
  } as Page;
}

function makeChiefPage(orgId = ORG_A): Page {
  return {
    screen: structuredClone(fixture.chiefAccountant) as unknown as Page['screen'],
    orgId,
    orgTitle: 'ООО «Альфа»',
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-21T10:00:00Z',
    drafts: [
      {
        id: 'doc_01J00000000000000000000011',
        orgId,
        cmdId: 'cmd_01J00000000000000000000011',
        revision: 1,
        idempotencyKey: 'post-chief-11',
        date: '2026-12-21',
        number: 'Счёт ГБ-11',
        ocrBoxes: [],
        lines: [{id: 'l1', amount: {minor: '42000', currency: 'RUB'}}],
        resources: {l1: {scopeKind: 'STOCK_SKU', warehouseId: 'wh_1', itemVariantId: 'sku_1'}},
      },
    ],
    dimensions: [{warehouse: 'wh_1', variant: 'sku_1'}],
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

describe('Y12b owner section, filter and row history with unsaved-edit role switch guard (Z12)', () => {
  it('walks all 5 owner sections after collapse, binds section+filter+row to URL, isolates sections, and restores on popstate', async () => {
    const api: PersonaTransport = {
      shell: async (): Promise<Navigation> => ({
        active: OWNER,
        destinations: [OWNER, CHIEF],
        orgId: ORG_A,
        orgTitle: 'ООО «Альфа»',
        period: '2026-12-01 — 2026-12-31',
        freshness: '2026-12-21T10:00:00Z',
        selectedDay: '2026-12-28',
      }),
      activate: async () => {},
      screen: async key => (key === CHIEF.screenKey ? makeChiefPage() : makeOwnerPage()),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());

      // Collapse on narrow viewport (390px) -> reopen via "Меню" -> all 5 sections with full labels visible.
      setViewportWidth(390);
      await nextTick();
      const rail = host.querySelector<HTMLElement>('#af-shell-rail')!;
      const toggle = host.querySelector<HTMLButtonElement>('[data-af-menu-toggle]')!;
      expect(rail.style.display).toBe('none');
      toggle.click();
      await nextTick();
      expect(rail.style.display).not.toBe('none');
      const labels = [...rail.querySelectorAll<HTMLButtonElement>('[data-af-section]')].map(b => b.textContent?.trim());
      expect(labels).toEqual(OWNER_NAV_ITEMS.map(item => item.label));
      for (const l of labels) expect((l ?? '').length).toBeGreaterThan(2);

      // Navigate across all 5 sections and verify distinct section IDs & URL binding.
      for (const expected of OWNER_NAV_ITEMS) {
        if (rail.style.display === 'none') {
          toggle.click();
          await nextTick();
        }
        rail.querySelector<HTMLButtonElement>(`[data-af-section="${expected.routeKey}"]`)!.click();
        await nextTick();
        expect(host.querySelector('[data-af-owner-section]')?.getAttribute('data-af-owner-section')).toBe(expected.routeKey);
        expect(window.location.search).toContain(`section=${expected.routeKey}`);
      }

      // On approvals: filter by urgent, select row APPROVAL_URGENT -> URL stores section+filter+row.
      window.history.replaceState(null, '', '/?section=approvals&navFilter=urgent');
      window.dispatchEvent(new PopStateEvent('popstate'));
      await nextTick();
      expect(host.querySelector(`[data-af-approval="${APPROVAL_URGENT}"]`)).toBeTruthy();
      expect(host.querySelector(`[data-af-approval="${APPROVAL_REVIEW}"]`)).toBeNull();

      const rowBtn = host.querySelector<HTMLButtonElement>(`[data-af-owner-row-select="${APPROVAL_URGENT}"]`)!;
      rowBtn.click();
      await nextTick();
      expect(rowBtn.getAttribute('aria-pressed')).toBe('true');
      expect(window.location.search).toContain('section=approvals');
      expect(window.location.search).toContain('navFilter=urgent');
      expect(window.location.search).toContain(`row=${APPROVAL_URGENT}`);

      // Switch to taxes -> selected row from approvals MUST NOT leak into taxes URL.
      toggle.click();
      await nextTick();
      rail.querySelector<HTMLButtonElement>('[data-af-section="taxes"]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-owner-section]')?.getAttribute('data-af-owner-section')).toBe('taxes');
      expect(window.location.search).not.toContain(`row=${APPROVAL_URGENT}`);

      // Browser Back (popstate) restores approvals + filter + selected row + focus!
      window.history.replaceState(null, '', `/?section=approvals&navFilter=urgent&row=${APPROVAL_URGENT}`);
      window.dispatchEvent(new PopStateEvent('popstate'));
      await nextTick();
      await nextTick();
      expect(host.querySelector('[data-af-owner-section]')?.getAttribute('data-af-owner-section')).toBe('approvals');
      expect(host.querySelector('[data-af-owner-filter]')?.textContent).toContain('Срочно');
      const restoredBtn = host.querySelector<HTMLButtonElement>(`[data-af-owner-row-select="${APPROVAL_URGENT}"]`)!;
      expect(restoredBtn.getAttribute('aria-pressed')).toBe('true');
      expect(document.activeElement).toBe(restoredBtn);
    } finally {
      app.unmount();
    }
  });

  it('does not auto-substitute a missing/filtered-out row on return and offers filter reset', async () => {
    window.history.replaceState(null, '', `/?section=approvals&navFilter=review&row=${APPROVAL_URGENT}`);
    const api: PersonaTransport = {
      shell: async () => ({active: OWNER, destinations: [OWNER], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makeOwnerPage(),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-row-missing]')).toBeTruthy());
      expect(host.querySelector('[data-af-owner-row-missing]')?.textContent).toContain(APPROVAL_URGENT);
      // Must NOT auto-select APPROVAL_REVIEW instead!
      expect(host.querySelector(`[data-af-owner-row-select="${APPROVAL_REVIEW}"]`)?.getAttribute('aria-pressed')).toBe('false');

      // Reset filter reveals APPROVAL_URGENT and clears missing notice.
      host.querySelector<HTMLButtonElement>('[data-af-owner-row-reset-filter]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-owner-row-missing]')).toBeNull();
      expect(host.querySelector(`[data-af-approval="${APPROVAL_URGENT}"]`)).toBeTruthy();
      expect(window.location.search).not.toContain('navFilter=');
    } finally {
      app.unmount();
    }
  });

  it('safely refuses a revoked section on browser Back and clears selection', async () => {
    const restrictedOwner: Destination = {...OWNER, navSections: ['cockpit', 'cash']};
    const api: PersonaTransport = {
      shell: async () => ({active: restrictedOwner, destinations: [restrictedOwner], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makeOwnerPage(),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());

      // Simulate browser Back into previously visited "taxes" section after permission revocation.
      window.history.replaceState(null, '', '/?section=taxes&row=tax_reserve');
      window.dispatchEvent(new PopStateEvent('popstate'));
      await nextTick();
      expect(host.querySelector('[data-af-owner-route-error]')?.textContent).toContain('taxes');
      expect(host.querySelector('[data-af-owner-section]')?.getAttribute('data-af-owner-section')).toBe('cockpit');
      expect(host.querySelector('[data-af-owner-view="taxes"]')).toBeNull();
    } finally {
      app.unmount();
    }
  });

  it('guards role switch with unsaved edits on BOTH Alt+P and click, hides old role response after switching, and respects keep vs discard', async () => {
    const activate = vi.fn(async () => {});
    const api: PersonaTransport = {
      shell: async () => ({active: OWNER, destinations: [OWNER, CHIEF], orgId: ORG_A}),
      activate,
      screen: async key => (key === CHIEF.screenKey ? makeChiefPage() : makeOwnerPage()),
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy());

      // Create an unsaved edit inside approval drawer.
      host.querySelector<HTMLButtonElement>('[data-af-open-panel="review"]')!.click();
      await nextTick();
      const input = host.querySelector<HTMLInputElement>('[data-af-approval-account]')!;
      input.value = 'audit_26';
      input.dispatchEvent(new Event('input'));
      await nextTick();

      // Try switching via Alt+P hotkey -> MUST NOT bypass guard!
      window.dispatchEvent(new KeyboardEvent('keydown', {altKey: true, code: 'KeyP'}));
      await nextTick();
      expect(host.querySelector('[data-af-role-switch-guard]')).toBeTruthy();
      expect(activate).not.toHaveBeenCalled();

      // Choose "Остаться" -> stays on owner, edit preserved.
      host.querySelector<HTMLButtonElement>('[data-af-switch-stay]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-role-switch-guard]')).toBeNull();
      expect(host.querySelector('[data-af-owner-section="cockpit"]')).toBeTruthy();
      expect(host.querySelector<HTMLInputElement>('[data-af-approval-account]')?.value).toBe('audit_26');

      // Try switching via workspace button -> guard opens again.
      const chiefBtn = [...host.querySelectorAll<HTMLButtonElement>('[aria-label="Workspace"] button')]
        .find(b => b.textContent === CHIEF.title)!;
      chiefBtn.click();
      await nextTick();
      expect(host.querySelector('[data-af-role-switch-guard]')).toBeTruthy();
      expect(activate).not.toHaveBeenCalled();

      // Choose "Сохранить черновик и перейти" -> switches to chief, hides owner content completely.
      host.querySelector<HTMLButtonElement>('[data-af-switch-keep-draft]')!.click();
      await vi.waitFor(() => expect(activate).toHaveBeenCalledWith('chief_accountant', expect.any(AbortSignal)));
      await vi.waitFor(() => expect(host.textContent).toContain('Счёт ГБ-11'));
      expect(host.querySelector('[data-af-owner-section]')).toBeNull();
      expect(host.querySelector('aside[aria-label="review"]')).toBeNull();
      expect(host.textContent).not.toContain('audit_26');

      // Return to owner -> draft saved per (orgId, owner) is still available in owner!
      const ownerBtn = [...host.querySelectorAll<HTMLButtonElement>('[aria-label="Workspace"] button')]
        .find(b => b.textContent === OWNER.title)!;
      ownerBtn.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-open-panel="review"]')!.click();
      await nextTick();
      expect(host.querySelector<HTMLInputElement>('[data-af-approval-account]')?.value).toBe('audit_26');

      // Switch again choosing "Отбросить правки и перейти" -> draft is discarded!
      chiefBtn.click();
      await nextTick();
      host.querySelector<HTMLButtonElement>('[data-af-switch-discard]')!.click();
      await vi.waitFor(() => expect(host.textContent).toContain('Счёт ГБ-11'));

      ownerBtn.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-open-panel="review"]')!.click();
      await nextTick();
      expect(host.querySelector<HTMLInputElement>('[data-af-approval-account]')?.value).toBe('services');
    } finally {
      app.unmount();
    }
  });

  it('hides chief uncertain post attempt details after switching to owner and restores them on return', async () => {
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF, OWNER], orgId: ORG_A}),
      activate: async () => {},
      screen: async key => (key === CHIEF.screenKey ? makeChiefPage() : makeOwnerPage()),
      search: async () => [],
      post: async () => { throw new TypeError('Failed to fetch'); },
      reconcilePost: async () => ({outcome: 'unknown', reason: 'Ожидает подтверждения'}),
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.textContent).toContain('Post document'));
      [...host.querySelectorAll('button')].find(b => b.textContent === 'Post document')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-pending-last-action]')).toBeTruthy());
      expect(host.textContent).toContain('post-chief-11');

      // Switch to owner -> chief's uncertain post details MUST be hidden!
      const ownerBtn = [...host.querySelectorAll<HTMLButtonElement>('[aria-label="Workspace"] button')]
        .find(b => b.textContent === OWNER.title)!;
      ownerBtn.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-owner-section]')).toBeTruthy());
      expect(host.querySelector('[data-af-pending-last-action]')).toBeNull();
      expect(host.textContent).not.toContain('post-chief-11');

      // Return to chief -> chief's own reconcilable attempt is intact!
      const chiefBtn = [...host.querySelectorAll<HTMLButtonElement>('[aria-label="Workspace"] button')]
        .find(b => b.textContent === CHIEF.title)!;
      chiefBtn.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-pending-last-action]')).toBeTruthy());
      expect(host.textContent).toContain('post-chief-11');
    } finally {
      app.unmount();
    }
  });

  it('clears owner section, filter and row URL params on org mismatch and 403 refusal', async () => {
    window.history.replaceState(null, '', `/?section=approvals&navFilter=urgent&row=${APPROVAL_URGENT}`);
    const api: PersonaTransport = {
      shell: async () => ({active: OWNER, destinations: [OWNER], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => {
        throw await PersonaProblem.from(Response.json({code: 'aifina.auth.org_mismatch'}, {status: 409}));
      },
      search: async () => [],
      post: async () => { throw new Error('unexpected post'); },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_B});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[role="alert"]')).toBeTruthy());
      expect(window.location.search).not.toContain('section=');
      expect(window.location.search).not.toContain('navFilter=');
      expect(window.location.search).not.toContain('row=');
      expect(host.querySelector('[data-af-owner-section]')).toBeNull();
    } finally {
      app.unmount();
    }
  });
});
