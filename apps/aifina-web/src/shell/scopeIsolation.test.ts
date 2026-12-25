// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {createMemoryHistory, createRouter, RouterView} from 'vue-router';
import {themeplyPlugin} from '@themeply/vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import Shell from '../Shell.vue';
import AfPersonaShell from './AfPersonaShell.vue';
import {AfDualPersonaShell} from './AfDualPersonaShell';
import AuthEntryGate from './AuthEntryGate.vue';
import {parsePrefixedUlid, validateUiSchemaCatalog, type UiSchemaV2} from '../transport/apiClient';
import {PersonaProblem, type Destination, type Draft, type Page, type PersonaTransport} from './personaTransport';
import type {InstanceOption} from '../transport/session';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const DOC_A: Draft = {
  id: 'doc_01J00000000000000000000099',
  orgId: ORG_A,
  cmdId: 'cmd_01J00000000000000000000001',
  revision: 1,
  idempotencyKey: 'post-a-99',
  date: '2026-04-15',
  number: 'Секретный А-99',
  ocrBoxes: [],
  resources: {},
  lines: [{id: 'l1', amount: {minor: '34050', currency: 'RUB'}}],
};
const DOC_B: Draft = {
  id: 'doc_01J00000000000000000000012',
  orgId: ORG_B,
  cmdId: 'cmd_01J00000000000000000000002',
  revision: 1,
  idempotencyKey: 'post-b-12',
  date: '2026-04-16',
  number: 'Документ Б-12',
  ocrBoxes: [],
  resources: {},
  lines: [{id: 'l1', amount: {minor: '50703', currency: 'RUB'}}],
};
const CHIEF: Destination = {role: 'chief_accountant', screenKey: 'studio.chief_workbench', title: 'Главбух'};
const OWNER: Destination = {role: 'owner', screenKey: 'studio.owner_cockpit', title: 'Руководитель'};
const CHIEF_PAGE = (drafts: Draft[]): Page => ({
  screen: fixture.chiefAccountant as unknown as Page['screen'],
  drafts,
});
const SCHEMA_V2: UiSchemaV2 = {
  schemaId: 'chief',
  schemaVersion: 'aifina.ui/v2',
  entityRef: 'doc',
  revisionId: parsePrefixedUlid('cst_00000000000000000000000001'),
  title: 'Форма',
  brandOklch: ['0', '0', '0'],
  root: {component: 'AfPage', id: 'root'},
};

afterEach(() => {
  document.body.innerHTML = '';
  sessionStorage.clear();
  vi.unstubAllGlobals();
});

function mountShell(props: Record<string, unknown>) {
  const host = document.createElement('div');
  document.body.append(host);
  const app = createApp(Shell, props).use(themeplyPlugin, {storageKey: null});
  app.component('UButton', {template: '<button><slot/></button>'});
  app.mount(host);
  return {host, app};
}

describe('W07 scope isolation and stale response rejection', () => {
  it('shows selected company and role, aborts delayed Company A response on cross-tab switch to Company B', async () => {
    let releaseA!: (page: Page) => void;
    let signalA: AbortSignal | undefined;
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF, OWNER], orgId: ORG_A, orgTitle: 'Компания А'}),
      activate: async () => {},
      screen: (_key, _after, signal) => {
        signalA = signal;
        return new Promise<Page>(resolve => { releaseA = resolve; });
      },
      search: async () => [],
      post: async () => { throw new Error('unexpected'); },
    };
    const onReturn = vi.fn();
    const {host, app} = mountShell({
      orgId: ORG_A,
      orgTitle: 'Компания А',
      personaApi: api,
      showCompanySwitch: true,
      onReturnToCompanies: onReturn,
    });
    try {
      await vi.waitFor(() => expect(signalA).toBeDefined());
      expect(host.querySelector('[data-af-scope-org]')?.textContent).toBe('Компания А');
      expect(host.querySelector('[data-af-scope-role]')?.textContent).toBe('chief_accountant');

      // Another tab selects Company B while A's screen request is still delayed.
      window.dispatchEvent(new CustomEvent('aifina:scope-changed', {detail: {orgId: ORG_B}}));
      await nextTick();
      expect(signalA?.aborted).toBe(true);

      // Late response from A arrives after scope changed -> must never flash name or amount.
      releaseA(CHIEF_PAGE([DOC_A]));
      await nextTick();
      await Promise.resolve();
      expect(host.textContent).not.toContain('Секретный А-99');
      expect(host.textContent).not.toContain('340,50');
      expect(host.querySelector('[role="alert"]')?.textContent).toContain('Компания изменена в другой вкладке');

      const back = [...host.querySelectorAll('button')].find(b => b.textContent?.includes('Вернуться к списку компаний'));
      back?.click();
      expect(onReturn).toHaveBeenCalledTimes(1);
    } finally {
      app.unmount();
    }
  });

  it('rejects a response whose draft orgId or shell orgId mismatches the selected company', async () => {
    const onReturn = vi.fn();
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_B}),
      activate: async () => {},
      screen: async () => ({...CHIEF_PAGE([DOC_A])}),
      search: async () => [],
      post: async () => { throw new Error('unexpected'); },
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_B, orgTitle: 'Компания Б', onReturnToCompanies: onReturn});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[role="alert"]')).toBeTruthy());
      expect(host.querySelector('[role="alert"]')?.textContent).toContain('не совпадает с выбранной областью');
      expect(host.textContent).not.toContain('Секретный А-99');
      expect(host.textContent).not.toContain('340,50');
      const back = [...host.querySelectorAll('button')].find(b => b.textContent?.includes('Вернуться к списку компаний'));
      expect(back).toBeTruthy();
      back?.click();
      expect(onReturn).toHaveBeenCalledTimes(1);
    } finally {
      app.unmount();
    }

    // Also reject nav.orgId mismatch before even requesting a screen.
    const screenSpy = vi.fn();
    const host2 = document.createElement('div');
    document.body.append(host2);
    const app2 = createApp(AfPersonaShell, {
      api: {...api, shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}), screen: screenSpy},
      orgId: ORG_B,
    });
    app2.mount(host2);
    try {
      await vi.waitFor(() => expect(host2.querySelector('[role="alert"]')).toBeTruthy());
      expect(screenSpy).not.toHaveBeenCalled();
    } finally {
      app2.unmount();
    }
  });

  it('clears panels on role refusal (403) without auto-switching role, and recovers on allowed return', async () => {
    const activateCalls: string[] = [];
    let allowChief = true;
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF, OWNER], orgId: ORG_A}),
      activate: async role => {
        activateCalls.push(role);
        if (role === 'owner') {
          throw await PersonaProblem.from(Response.json({code: 'aifina.auth.permission_denied'}, {status: 403, headers: {'X-Request-Id': 'req_403_owner'}}));
        }
        if (role === 'chief_accountant' && !allowChief) {
          throw await PersonaProblem.from(Response.json({code: 'aifina.auth.permission_denied'}, {status: 403, headers: {'X-Request-Id': 'req_403_revoked'}}));
        }
      },
      screen: async (key, after) => {
        if (key === CHIEF.screenKey) {
          return {...CHIEF_PAGE([DOC_A]), orgId: ORG_A};
        }
        void after;
        return {screen: {document: {schemaJson: SCHEMA_V2}, bindings: {}}, orgId: ORG_A};
      },
      search: async () => [],
      post: async () => { throw new Error('unexpected'); },
    };
    const {host, app} = mountShell({orgId: ORG_A, orgTitle: 'Компания А', personaApi: api});
    try {
      await vi.waitFor(() => expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Секретный А-99'));
      const ownerBtn = [...host.querySelectorAll('button')].find(b => b.textContent === OWNER.title)!;
      ownerBtn.click();
      await vi.waitFor(() => expect(host.querySelector('[role="alert"]')?.textContent).toContain('aifina.auth.permission_denied'));
      expect(host.querySelector('[role="alert"]')?.textContent).toContain('req_403_owner');
      // Must clear previous chief panels and must NOT auto-switch back to chief_accountant.
      expect(host.textContent).not.toContain('Секретный А-99');
      expect(host.textContent).not.toContain('340,50');
      expect(activateCalls).toEqual(['owner']);
      expect(host.querySelector('[data-af-scope-role]')?.textContent).toBe('owner');

      // Revoked chief access clears too, then returning to allowed chief restores D.
      allowChief = false;
      const chiefBtn = [...host.querySelectorAll('button')].find(b => b.textContent === CHIEF.title)!;
      chiefBtn.click();
      await vi.waitFor(() => expect(host.querySelector('[role="alert"]')?.textContent).toContain('req_403_revoked'));
      expect(host.textContent).not.toContain('Секретный А-99');

      allowChief = true;
      chiefBtn.click();
      await vi.waitFor(() => expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Секретный А-99'));
    } finally {
      app.unmount();
    }
  });

  it('rejects unknown schema version cleanly and clears panels until retry succeeds', async () => {
    let failSchema = true;
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => {
        const page = {...CHIEF_PAGE([DOC_A]), orgId: ORG_A};
        if (failSchema) {
          const bad = {...SCHEMA_V2, schemaVersion: 'aifina.ui/v99'} as unknown as UiSchemaV2;
          validateUiSchemaCatalog(bad);
        }
        return page;
      },
      search: async () => [],
      post: async () => { throw new Error('unexpected'); },
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[role="alert"]')?.textContent).toContain('UNSUPPORTED_UI_SCHEMA_VERSION'));
      expect(host.textContent).not.toContain('Секретный А-99');
      failSchema = false;
      const retry = [...host.querySelectorAll('button')].find(b => b.textContent === 'Повторить')!;
      retry.click();
      await vi.waitFor(() => expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Секретный А-99'));
    } finally {
      app.unmount();
    }
  });

  it('handles cross-tab scope-changed via BroadcastChannel in AuthEntryGate and preserves target filter on return to Company A', async () => {
    const channels: FakeChannel[] = [];
    class FakeChannel {
      onmessage: ((e: MessageEvent<unknown>) => void) | null = null;
      constructor(public name: string) { channels.push(this); }
      postMessage(data: unknown) {
        for (const c of channels) {
          if (c !== this && c.name === this.name) {
            c.onmessage?.({data} as MessageEvent<unknown>);
          }
        }
      }
      close() {}
    }
    vi.stubGlobal('BroadcastChannel', FakeChannel);
    const instances: InstanceOption[] = [
      {id: 'inst_a', title: 'Компания А', orgId: ORG_A},
      {id: 'inst_b', title: 'Компания Б', orgId: ORG_B},
    ];
    const target = `/docs/primary/${DOC_A.id}?org=${ORG_A}&filter=open`;
    const fetchMock = vi.fn<typeof globalThis.fetch>().mockImplementation(async (input) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
      if (url.includes('/api/v1/auth/bff/session')) {
        return Response.json({sessionId: 'ses_test', csrfToken: 'csrf_test', expiresAtEpochSeconds: 4102444800});
      }
      return Response.json({
        active: {...CHIEF, navSections: ['docs'], rowHeightPx: 36},
        destinations: [{...CHIEF, navSections: ['docs'], rowHeightPx: 36}],
        orgId: ORG_A,
      });
    });
    vi.stubGlobal('fetch', fetchMock);
    const router = createRouter({
      history: createMemoryHistory(),
      routes: [{path: '/:pathMatch(.*)*', component: AuthEntryGate, props: {instances, initialTarget: target}}],
    });
    await router.push(target);
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(RouterView).use(router).use(themeplyPlugin, {storageKey: null});
    app.component('UButton', {template: '<button><slot/></button>'});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.textContent).toContain('Выберите установку'));
      // Try B first -> rejected, original filter preserved.
      ([...host.querySelectorAll('.instance-list button')][1] as HTMLButtonElement).click();
      await nextTick();
      expect(host.querySelector('[role="alert"]')?.textContent).toContain('другой компании');

      // Select allowed A -> opens with original target and filter.
      ([...host.querySelectorAll('.instance-list button')][0] as HTMLButtonElement).click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-scope-org]')?.textContent).toBe('Компания А'));
      expect(router.currentRoute.value.fullPath).toBe(target);

      // Simulate another tab posting scope-changed for B.
      const peer = new FakeChannel('aifina:session');
      peer.postMessage({type: 'scope-changed', orgId: ORG_B});
      await vi.waitFor(() => expect(host.querySelector('[role="alert"]')?.textContent).toContain('Компания изменена в другой вкладке'));
    } finally {
      app.unmount();
    }
  });

  it('clears pages on org change and org mismatch in AfDualPersonaShell', async () => {
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF, OWNER]}),
      activate: async () => {},
      screen: async () => CHIEF_PAGE([DOC_A]),
      search: async () => [],
      post: async () => { throw new Error('unexpected'); },
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfDualPersonaShell, {api, orgId: ORG_B});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[role="alert"]')).toBeTruthy());
      expect(host.textContent).not.toContain('Секретный А-99');
    } finally {
      app.unmount();
    }

    const host2 = document.createElement('div');
    document.body.append(host2);
    const app2 = createApp(AfDualPersonaShell, {
      api: {...api, screen: async () => CHIEF_PAGE([DOC_B])},
      orgId: ORG_B,
    });
    app2.mount(host2);
    try {
      await vi.waitFor(() => expect(host2.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Документ Б-12'));
    } finally {
      app2.unmount();
    }
  });

  it('blocks cross-company deep links through real AuthEntryGate with server org header and with legacy shell response', async () => {
    // 1) Server confirms ORG_A via X-Aifina-Org-Id header while URL asks for ORG_B & DOC_A.
    const screenSpy = vi.fn();
    const personaApi: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF]}),
      activate: async () => {},
      screen: screenSpy,
      search: async () => [],
      post: async () => { throw new Error('unexpected'); },
    };
    const target = `/docs/primary/${DOC_A.id}?org=${ORG_B}&filter=open`;
    const router = createRouter({
      history: createMemoryHistory(),
      routes: [{
        path: '/:pathMatch(.*)*',
        component: AuthEntryGate,
        props: {
          personaApi,
          probe: async () => ({status: 'authenticated', requestId: 'req_1', code: '', orgId: ORG_A}),
        },
      }],
    });
    await router.push(target);
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(RouterView).use(router).use(themeplyPlugin, {storageKey: null});
    app.component('UButton', {template: '<button><slot/></button>'});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-org-mismatch="1"]')).toBeTruthy());
      expect(screenSpy).not.toHaveBeenCalled();
      expect(host.textContent).not.toContain('Секретный А-99');
      expect(host.textContent).not.toContain('340,50');
      // Return to confirmed company home opens Company A cleanly.
      host.querySelector<HTMLButtonElement>('[data-af-open-confirmed-home]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-scope-org]')?.getAttribute('data-af-scope-org')).toBe(ORG_A));
      expect(router.currentRoute.value.fullPath).toBe('/');
    } finally {
      app.unmount();
    }

    // 2) Legacy server response WITHOUT orgId in shell: AuthEntryGate passes URL target ORG_B so screen DOC_A is still rejected.
    const personaLegacy: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF]}),
      activate: async () => {},
      screen: async () => CHIEF_PAGE([DOC_A]),
      search: async () => [],
      post: async () => { throw new Error('unexpected'); },
    };
    const router2 = createRouter({
      history: createMemoryHistory(),
      routes: [{
        path: '/:pathMatch(.*)*',
        component: AuthEntryGate,
        props: {
          personaApi: personaLegacy,
          probe: async () => ({status: 'authenticated', requestId: 'req_legacy', code: ''}),
        },
      }],
    });
    await router2.push(target);
    const host2 = document.createElement('div');
    document.body.append(host2);
    const app2 = createApp(RouterView).use(router2).use(themeplyPlugin, {storageKey: null});
    app2.component('UButton', {template: '<button><slot/></button>'});
    app2.mount(host2);
    try {
      await vi.waitFor(() => expect(host2.querySelector('[role="alert"]')?.textContent).toContain('не совпадает с выбранной областью'));
      expect(host2.textContent).not.toContain('Секретный А-99');
      expect(host2.textContent).not.toContain('340,50');
    } finally {
      app2.unmount();
    }
  });

  it('does not resurrect a hidden document when a delayed write 403 arrives after a page 403', async () => {
    const {DetailSplitDocWorkbench} = await import('../workbench/DetailSplitDocWorkbench');
    let rejectWrite!: (err: Error) => void;
    let screenCalls = 0;
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => {
        screenCalls++;
        throw await PersonaProblem.from(Response.json({code: 'aifina.auth.permission_denied'}, {status: 403}));
      },
      search: async () => [],
      post: () => new Promise((_, reject) => { rejectWrite = reject; }),
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: {...CHIEF_PAGE([DOC_A, {...DOC_A, id: 'doc_01J00000000000000000000098', number: 'Секретный А-98'}]), orgId: ORG_A},
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Секретный А-99'));
      const postBtn = [...host.querySelectorAll('button')].find(b => b.textContent?.includes('Post document'))!;
      postBtn.click();
      // Page fetch returns 403 first -> queue must clear.
      await vi.waitFor(() => expect(screenCalls).toBe(1));
      await vi.waitFor(() => expect(host.querySelector('[data-af-workbench-error="auth"]')).toBeTruthy());
      expect(host.textContent).not.toContain('Секретный А-99');

      // Delayed write 403 arrives second -> hidden document MUST NOT reappear, and stale pending entry is cleared.
      rejectWrite(await PersonaProblem.from(Response.json({code: 'aifina.auth.permission_denied'}, {status: 403})));
      await nextTick();
      await Promise.resolve();
      expect(host.querySelector<HTMLInputElement>('#axf-doc_number')).toBeNull();
      expect(host.textContent).not.toContain('Секретный А-99');
      expect(sessionStorage.getItem(`aifina:pending-posts:${ORG_A}`)).toBeNull();
    } finally {
      app.unmount();
    }

    // Reverse order: direct write 403 with no page 403 must also keep document hidden.
    const apiDirect: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => ({...CHIEF_PAGE([DOC_A]), orgId: ORG_A}),
      search: async () => [],
      post: async () => {
        throw await PersonaProblem.from(Response.json({code: 'aifina.auth.permission_denied'}, {status: 403}));
      },
    };
    const host2 = document.createElement('div');
    document.body.append(host2);
    const app2 = createApp(DetailSplitDocWorkbench, {
      page: {...CHIEF_PAGE([DOC_A]), orgId: ORG_A},
      api: apiDirect,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app2.mount(host2);
    try {
      await vi.waitFor(() => expect(host2.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Секретный А-99'));
      const postBtn = [...host2.querySelectorAll('button')].find(b => b.textContent?.includes('Post document'))!;
      postBtn.click();
      await vi.waitFor(() => expect(host2.querySelector('[data-af-workbench-error="auth"]')).toBeTruthy());
      expect(host2.textContent).not.toContain('Секретный А-99');
    } finally {
      app2.unmount();
    }
  });

  it('preserves unsaved draft and reconciles pending command across AuthEntryGate 401 re-login in same org, clearing on other org', async () => {
    const {clearAllStoredAttempts, saveStoredAttempts} = await import('../workbench/postAttempts');
    const {clearAllDraftSnapshots} = await import('../transport/sessionDraftRecovery');
    clearAllStoredAttempts();
    clearAllDraftSnapshots();
    let authedOrg = ORG_A;
    let authed = true;
    let postCalls = 0;
    const personaApi: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: authedOrg}),
      activate: async () => {},
      screen: async () => ({
        ...CHIEF_PAGE([]),
        orgId: authedOrg,
        queueCount: 0,
        queueEmptyConfirmed: true,
        queueComplete: true,
        canCreateDraft: true,
      }),
      search: async () => [],
      post: async () => {
        postCalls++;
        throw new Error('must not duplicate post on recovery');
      },
      reconcilePost: async () => ({
        outcome: 'posted',
        journalEntryId: 'jrn_01J00000000000000000000077',
        cmdReceiptId: 'cmd_01J00000000000000000000077',
      }),
    };
    const router = createRouter({
      history: createMemoryHistory(),
      routes: [{
        path: '/:pathMatch(.*)*',
        component: AuthEntryGate,
        props: {
          personaApi,
          probe: async () => authed
            ? {status: 'authenticated', requestId: 'req_ok', code: '', orgId: authedOrg}
            : {status: 'unauthenticated', requestId: 'req_401', code: 'aifina.auth.unauthenticated'},
        },
      }],
    });
    await router.push('/?filter=open');
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(RouterView).use(router).use(themeplyPlugin, {storageKey: null});
    app.component('UButton', {template: '<button><slot/></button>'});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-af-create-receipt]')).toBeTruthy());
      host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
      await vi.waitFor(() => expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')).toBeTruthy());
      const numInput = host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')!;
      numInput.value = 'ЧЕРНОВИК-340';
      numInput.dispatchEvent(new Event('input'));
      await nextTick();

      // Seed an uncertain post attempt for ORG_A.
      saveStoredAttempts(ORG_A, {
        [DOC_A.id]: {
          docId: DOC_A.id,
          orgId: ORG_A,
          revision: 1,
          idempotencyKey: 'idem-a-99',
          cmdId: 'cmd_01J00000000000000000000001',
          state: 'uncertain',
          cmdReceiptId: '',
          journalEntryId: null,
          reason: 'Ответ потерян',
          requestId: '',
        },
      });

      // Trigger 401 expiry (not explicit logout) -> Shell MUST hide during login!
      authed = false;
      window.dispatchEvent(new CustomEvent('aifina:session-expired', {detail: {reason: 'expired'}}));
      await vi.waitFor(() => expect(host.textContent).toContain('Вход в AiFina'));
      expect(host.querySelector('header')).toBeNull();
      expect(host.textContent).not.toContain('ЧЕРНОВИК-340');

      // Re-login into the SAME org -> draft, route filter, and attempt reconciliation survive with 0 duplicate posts!
      authed = true;
      window.dispatchEvent(new Event('aifina:session-ready'));
      await vi.waitFor(() => expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')?.value).toBe('ЧЕРНОВИК-340'));
      expect(router.currentRoute.value.fullPath).toBe('/?filter=open');
      const checkBtn = [...host.querySelectorAll('button')].find(b => b.textContent?.includes('Проверить результат'))!;
      expect(checkBtn).toBeTruthy();
      checkBtn.click();
      await vi.waitFor(() => expect(host.textContent).toContain('jrn_01J00000000000000000000077'));
      expect(postCalls).toBe(0);

      // Now expire and re-login into Company B -> Company A's draft MUST NOT be visible in Company B!
      authed = false;
      window.dispatchEvent(new CustomEvent('aifina:session-expired', {detail: {reason: 'expired'}}));
      await vi.waitFor(() => expect(host.textContent).toContain('Вход в AiFina'));
      authedOrg = ORG_B;
      authed = true;
      window.dispatchEvent(new Event('aifina:session-ready'));
      await vi.waitFor(() => expect(host.querySelector('[data-af-scope-org]')?.getAttribute('data-af-scope-org')).toBe(ORG_B));
      expect(host.textContent).not.toContain('ЧЕРНОВИК-340');
      expect(host.textContent).not.toContain('jrn_01J00000000000000000000077');
    } finally {
      app.unmount();
      clearAllStoredAttempts();
      clearAllDraftSnapshots();
    }
  });
});
