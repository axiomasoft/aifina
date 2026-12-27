// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {
  readQueueRoute,
  writeQueueRoute,
  PersonaProblem,
  type Destination,
  type Draft,
  type Page,
  type PersonaTransport,
} from './personaTransport';
import {parsePrefixedUlid, validateUiSchemaCatalog, type UiSchemaV2} from '../transport/apiClient';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const CHIEF: Destination = {role: 'chief_accountant', screenKey: 'studio.chief_workbench', title: 'Главбух'};
const OWNER: Destination = {role: 'owner', screenKey: 'studio.owner_cockpit', title: 'Руководитель'};
const DRAFTS: Draft[] = Array.from({length: 5}, (_, i) => ({
  id: `doc_01J0000000000000000000000${i + 1}`,
  orgId: ORG_A,
  cmdId: `cmd_01J0000000000000000000000${i + 1}`,
  revision: 1,
  idempotencyKey: `post-a-${i + 1}`,
  date: '2026-04-15',
  number: `Счёт А-0${i + 1}`,
  ocrBoxes: [],
  resources: {},
  lines: [{id: 'l1', amount: {minor: String(10000 + (i + 1) * 100), currency: 'RUB'}}],
}));
const DOC_BEYOND_PAGE1 = DRAFTS[4]!;
const SCHEMA_V2: UiSchemaV2 = {
  schemaId: 'studio.owner_cockpit',
  schemaVersion: 'aifina.ui/v2',
  entityRef: 'doc',
  revisionId: parsePrefixedUlid('cst_00000000000000000000000001'),
  title: 'Кокпит',
  brandOklch: ['0', '0', '0'],
  root: {component: 'AfPage', id: 'root'},
};

function makePage(after: string): Page {
  const filtered = after.startsWith('=')
    ? DRAFTS.filter(d => d.id >= after.slice(1)).slice(0, 3)
    : DRAFTS.slice(0, 3);
  return {
    orgId: ORG_A,
    screen: fixture.chiefAccountant as unknown as Page['screen'],
    drafts: filtered,
  };
}

afterEach(() => {
  document.body.innerHTML = '';
  window.history.replaceState(null, '', '/');
  vi.restoreAllMocks();
});

describe('W08 queue route recovery beyond the first page', () => {
  it('parses and updates queue route params without clobbering unrelated query params or hash', () => {
    window.history.replaceState(null, '', '/docs/primary/doc_01J00000000000000000000005?org=org_1&tab=2#section');
    expect(readQueueRoute()).toEqual({docId: 'doc_01J00000000000000000000005', filter: ''});
    expect(readQueueRoute('?doc=bad/path&filter=' + 'x'.repeat(200), '/')).toEqual({
      docId: '',
      filter: 'x'.repeat(160),
    });
    writeQueueRoute({docId: 'doc_01J00000000000000000000005', filter: '05'});
    expect(window.location.search).toContain('org=org_1');
    expect(window.location.search).toContain('tab=2');
    expect(window.location.search).toContain('doc=doc_01J00000000000000000000005');
    expect(window.location.search).toContain('filter=05');
    expect(window.location.hash).toBe('#section');
  });

  it('binds filter and selected doc to URL and restores D beyond page 1 after reload', async () => {
    const order: string[] = [];
    const api: PersonaTransport = {
      shell: async () => {
        order.push('shell');
        return {active: CHIEF, destinations: [CHIEF, OWNER], orgId: ORG_A};
      },
      activate: async () => {},
      screen: async (key, after = '') => {
        order.push(`screen:${key}:${after}`);
        return makePage(after);
      },
      search: async q => DRAFTS
        .filter(d => !q || d.number.includes(q) || d.id.includes(q))
        .map(d => ({id: d.id, label: d.number})),
      post: async () => { throw new Error('unexpected'); },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Счёт А-01'));
      const paletteBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Command palette')!;
      paletteBtn.click();
      await nextTick();
      const input = host.querySelector<HTMLInputElement>('[aria-label="Search drafts"]')!;
      input.value = '05';
      input.dispatchEvent(new Event('input'));
      await vi.waitFor(() => expect(host.querySelector('[aria-label="Command palette"]')?.textContent).toContain('Счёт А-05'));
      const pick = [...host.querySelectorAll<HTMLButtonElement>('[aria-label="Command palette"] button')]
        .find(b => b.textContent === 'Счёт А-05')!;
      pick.click();
      await vi.waitFor(() => expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Счёт А-05'));
      expect(window.location.search).toContain(`doc=${DOC_BEYOND_PAGE1.id}`);
      expect(window.location.search).toContain('filter=05');
    } finally {
      app.unmount();
    }

    // Simulate full browser reload at the saved URL.
    order.length = 0;
    const host2 = document.createElement('div');
    document.body.append(host2);
    const app2 = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app2.mount(host2);
    try {
      await vi.waitFor(() => expect(host2.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Счёт А-05'));
      // Scope check (shell) must run before exact doc screen fetch.
      expect(order[0]).toBe('shell');
      expect(order[1]).toBe(`screen:${CHIEF.screenKey}:=${DOC_BEYOND_PAGE1.id}`);
      // Filter is restored in command palette input.
      const paletteBtn = [...host2.querySelectorAll('button')].find(b => b.textContent === 'Command palette')!;
      paletteBtn.click();
      await nextTick();
      expect(host2.querySelector<HTMLInputElement>('[aria-label="Search drafts"]')?.value).toBe('05');
    } finally {
      app2.unmount();
    }
  });

  it('reloads available queue preserving filter when missing D returns empty or neighbor, and handles 403 without substituting', async () => {
    // Case 1: server returns empty drafts for after==D (where D > all available docs).
    window.history.replaceState(null, '', '/?doc=doc_01J00000000000000000000099&filter=01');
    const calls: string[] = [];
    const apiEmpty: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async (_key, after = '') => {
        calls.push(after);
        if (after === '=doc_01J00000000000000000000099') {
          return {orgId: ORG_A, screen: fixture.chiefAccountant as unknown as Page['screen'], drafts: []};
        }
        return makePage('');
      },
      search: async () => [DRAFTS[0]].filter(Boolean).map(d => ({id: d!.id, label: d!.number})),
      post: async () => { throw new Error('unexpected'); },
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api: apiEmpty, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[role="status"]')?.textContent).toContain('не найден в доступной очереди'));
      expect(calls).toEqual(['=doc_01J00000000000000000000099', '']);
      expect(host.querySelector('[data-af-detail-pane]')).toBeNull();
      expect(host.querySelector(`[data-af-queue-row="${DRAFTS[0]!.id}"]`)?.textContent).toContain('Счёт А-01');
      expect(window.location.search).toContain('filter=01');
    } finally {
      app.unmount();
    }

    // Case 2: server returns neighboring doc (id > D) instead of exact D -> reload base queue and do NOT pretend neighbor is D.
    calls.length = 0;
    window.history.replaceState(null, '', '/?doc=doc_01J00000000000000000000004&filter=04');
    const apiNeighbor: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async (_key, after = '') => {
        calls.push(after);
        if (after === '=doc_01J00000000000000000000004') {
          return {orgId: ORG_A, screen: fixture.chiefAccountant as unknown as Page['screen'], drafts: [DRAFTS[4]!]};
        }
        return makePage('');
      },
      search: async () => [],
      post: async () => { throw new Error('unexpected'); },
    };
    const host2 = document.createElement('div');
    document.body.append(host2);
    const app2 = createApp(AfPersonaShell, {api: apiNeighbor, orgId: ORG_A});
    app2.mount(host2);
    try {
      await vi.waitFor(() => expect(host2.querySelector('[role="status"]')?.textContent).toContain('doc_01J00000000000000000000004 не найден'));
      expect(calls).toEqual(['=doc_01J00000000000000000000004', '']);
      expect(host2.querySelector('[data-af-detail-pane]')).toBeNull();
      expect(host2.querySelector('[data-af-filtered-empty="1"]')).toBeTruthy();
      expect(window.location.search).toContain('filter=04');
    } finally {
      app2.unmount();
    }

    // Case 3: server returns 403 for requested D -> clears view and shows refusal without substituting neighbor.
    window.history.replaceState(null, '', '/?doc=doc_01J00000000000000000000005');
    const api403: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async (_key, after = '') => {
        if (after === '=doc_01J00000000000000000000005') {
          throw await PersonaProblem.from(Response.json({code: 'aifina.auth.permission_denied'}, {status: 403}));
        }
        return makePage('');
      },
      search: async () => [],
      post: async () => { throw new Error('unexpected'); },
    };
    const host3 = document.createElement('div');
    document.body.append(host3);
    const app3 = createApp(AfPersonaShell, {api: api403, orgId: ORG_A});
    app3.mount(host3);
    try {
      await vi.waitFor(() => expect(host3.querySelector('[role="alert"]')?.textContent).toContain('aifina.auth.permission_denied'));
      expect(host3.textContent).not.toContain('Счёт А-01');
      expect(host3.textContent).not.toContain('Счёт А-05');
    } finally {
      app3.unmount();
    }
  });

  it('safely ignores malformed percent-encoding in queue URLs without crashing shell startup', async () => {
    expect(readQueueRoute('', '/docs/primary/%')).toEqual({docId: '', filter: ''});
    expect(readQueueRoute('', '/docs/primary/%E0%A4%A')).toEqual({docId: '', filter: ''});
    window.history.replaceState(null, '', '/docs/primary/%');
    const screenCalls: string[] = [];
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async (_key, after = '') => {
        screenCalls.push(after);
        return makePage(after);
      },
      search: async () => [],
      post: async () => { throw new Error('unexpected'); },
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Счёт А-01'));
      expect(screenCalls).toEqual(['']);
    } finally {
      app.unmount();
    }

    // Subsequent valid deep link works normally.
    window.history.replaceState(null, '', `/?doc=${DOC_BEYOND_PAGE1.id}&filter=05`);
    const host2 = document.createElement('div');
    document.body.append(host2);
    const app2 = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app2.mount(host2);
    try {
      await vi.waitFor(() => expect(host2.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Счёт А-05'));
    } finally {
      app2.unmount();
    }
  });

  it('disables only the unsupported route on unknown schema version and lets user return or retry', async () => {
    window.history.replaceState(null, '', `/?doc=${DOC_BEYOND_PAGE1.id}&filter=05`);
    let ownerBroken = true;
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF, OWNER], orgId: ORG_A}),
      activate: async () => {},
      screen: async (key, after = '') => {
        if (key === OWNER.screenKey) {
          if (ownerBroken) {
            validateUiSchemaCatalog({...SCHEMA_V2, schemaVersion: 'aifina.ui/v99'} as unknown as UiSchemaV2);
          }
          return {orgId: ORG_A, screen: {document: {schemaJson: SCHEMA_V2}, bindings: {}}};
        }
        return makePage(after);
      },
      search: async () => [],
      post: async () => { throw new Error('unexpected'); },
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Счёт А-05'));
      const navButtons = () => [...host.querySelectorAll<HTMLButtonElement>('[aria-label="Workspace"] button')];
      navButtons()[1]!.click();
      await vi.waitFor(() => expect(host.querySelector('[role="alert"]')?.textContent).toContain('UNSUPPORTED_UI_SCHEMA_VERSION'));
      // Only owner route is disabled; chief route remains enabled.
      expect(navButtons()[1]!.disabled).toBe(true);
      expect(navButtons()[1]!.getAttribute('data-af-unsupported-route')).toBe('true');
      expect(navButtons()[0]!.disabled).toBe(false);

      // First verify Retry after schema fix re-enables and opens owner route.
      ownerBroken = false;
      const retryBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Повторить')!;
      retryBtn.click();
      await vi.waitFor(() => expect(navButtons()[1]!.disabled).toBe(false));
      expect(navButtons()[1]!.getAttribute('data-af-unsupported-route')).toBeNull();
      expect(host.textContent).toContain('Кокпит');

      // Break owner again and verify Return restores chief queue with D and original filter.
      ownerBroken = true;
      navButtons()[0]!.click();
      await vi.waitFor(() => expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Счёт А-05'));
      navButtons()[1]!.click();
      await vi.waitFor(() => expect(host.querySelector('[role="alert"]')?.textContent).toContain('UNSUPPORTED_UI_SCHEMA_VERSION'));
      expect(navButtons()[1]!.disabled).toBe(true);
      expect(navButtons()[0]!.disabled).toBe(false);
      const backBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Вернуться')!;
      backBtn.click();
      await vi.waitFor(() => expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Счёт А-05'));
      expect(window.location.search).toContain('filter=05');
    } finally {
      app.unmount();
    }
  });

  it('preserves queue target and filter across role refusal so returning to allowed queue restores D', async () => {
    window.history.replaceState(null, '', `/?doc=${DOC_BEYOND_PAGE1.id}&filter=05`);
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF, OWNER], orgId: ORG_A}),
      activate: async role => {
        if (role === 'owner') {
          throw await PersonaProblem.from(Response.json({code: 'aifina.auth.permission_denied'}, {status: 403}));
        }
      },
      screen: async (_key, after = '') => makePage(after),
      search: async () => [],
      post: async () => { throw new Error('unexpected'); },
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Счёт А-05'));
      const navButtons = () => [...host.querySelectorAll<HTMLButtonElement>('[aria-label="Workspace"] button')];
      navButtons()[1]!.click();
      await vi.waitFor(() => expect(host.querySelector('[role="alert"]')?.textContent).toContain('aifina.auth.permission_denied'));
      expect(window.location.search).toContain(`doc=${DOC_BEYOND_PAGE1.id}`);
      expect(window.location.search).toContain('filter=05');
      expect(navButtons()[0]!.disabled).toBe(false);

      navButtons()[0]!.click();
      await vi.waitFor(() => expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Счёт А-05'));
      expect(window.location.search).toContain('filter=05');
    } finally {
      app.unmount();
    }
  });
});
