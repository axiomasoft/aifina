// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {createMemoryHistory, createRouter, RouterView} from 'vue-router';
import {themeplyPlugin} from '@themeply/vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import AuthEntryGate from './AuthEntryGate.vue';
import {DetailSplitDocWorkbench} from '../workbench/DetailSplitDocWorkbench';
import {bff, createBffClient} from '../transport/bffClient';
import {
  clearAllDraftSnapshots,
  consumeUnsavedReceiptSnapshot,
  saveUnsavedReceiptSnapshot,
} from '../transport/sessionDraftRecovery';
import {
  clearAllStoredAttempts,
  loadStoredAttempts,
} from '../workbench/postAttempts';
import {
  PersonaProblem,
  type Ack,
  type Destination,
  type Draft,
  type Page,
  type PersonaTransport,
} from './personaTransport';
import type {InstanceOption, SessionProbeResult} from '../transport/session';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const ACTOR_A = 'act_01J00000000000000000000001';
const ACTOR_B = 'act_01J00000000000000000000002';
const DOC_A_ID = 'doc_01J00000000000000000000017';
const CMD_RECEIPT_A = 'cmd_01J00000000000000000000017';
const JRN_A = 'jrn_01J00000000000000000000017';

const CHIEF: Destination = {
  role: 'chief_accountant',
  screenKey: 'studio.chief_workbench',
  title: 'Главбух',
  navSections: ['primary_docs'],
};

const DOC_A: Draft = {
  id: DOC_A_ID,
  orgId: ORG_A,
  cmdId: CMD_RECEIPT_A,
  revision: 1,
  idempotencyKey: 'idem-f8-a-doc17-r1',
  date: '2026-12-20',
  number: 'Заголовок-А-17',
  ocrBoxes: [],
  resources: {},
  lines: [{id: 'l1', amount: {minor: '51200', currency: 'RUB'}}],
};

function makeChiefPage(orgId: string, drafts: Draft[]): Page {
  return {
    screen: structuredClone(fixture.chiefAccountant) as unknown as Page['screen'],
    orgId,
    drafts,
    queueCount: drafts.length,
    queueComplete: true,
    queueEmptyConfirmed: drafts.length === 0,
    canCreateDraft: true,
  };
}

function setVisibility(state: 'visible' | 'hidden') {
  Object.defineProperty(document, 'visibilityState', {
    configurable: true,
    get: () => state,
  });
  document.dispatchEvent(new Event('visibilitychange'));
}

function deferred<T>() {
  let resolve!: (v: T) => void;
  let reject!: (e: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return {promise, resolve, reject};
}

function makeFakeBroadcastChannel() {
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
    close() {
      const idx = channels.indexOf(this);
      if (idx >= 0) channels.splice(idx, 1);
    }
  }
  return FakeChannel;
}

afterEach(() => {
  document.body.innerHTML = '';
  sessionStorage.clear();
  clearAllDraftSnapshots();
  clearAllStoredAttempts();
  bff.clear();
  vi.unstubAllGlobals();
  Object.defineProperty(document, 'visibilityState', {
    configurable: true,
    get: () => 'visible',
  });
});

describe('A07c scope headers, F7 sleep/A->B->A/revoke/offline, and F8 logout/re-login recovery', () => {
  it('binds X-Aifina-Org-Id and X-Aifina-Actor-Id on requests and restore, omits on fresh login, and clears on logout', async () => {
    const client = createBffClient(vi.fn());
    const fetchMock = vi.fn<typeof globalThis.fetch>()
      .mockResolvedValueOnce(Response.json({sessionId: 's1', csrfToken: 'c1', expiresAtEpochSeconds: 4102444800}))
      .mockResolvedValueOnce(Response.json({ok: true}))
      .mockResolvedValueOnce(Response.json({loggedOut: true}))
      .mockResolvedValueOnce(Response.json({sessionId: 's2', csrfToken: 'c2', expiresAtEpochSeconds: 4102444800}, {status: 201}));
    vi.stubGlobal('fetch', fetchMock);

    client.setExpectedScope({orgId: ORG_A, actorId: ACTOR_A});
    await client.restore();
    await client.request('/api/v1/actions/idem-1/result');

    const restoreHeaders = new Headers(fetchMock.mock.calls[0]?.[1]?.headers);
    expect(restoreHeaders.get('X-Aifina-Org-Id')).toBe(ORG_A);
    expect(restoreHeaders.get('X-Aifina-Actor-Id')).toBe(ACTOR_A);

    const readHeaders = new Headers(fetchMock.mock.calls[1]?.[1]?.headers);
    expect(readHeaders.get('X-Aifina-Org-Id')).toBe(ORG_A);
    expect(readHeaders.get('X-Aifina-Actor-Id')).toBe(ACTOR_A);

    await client.logout();
    const logoutHeaders = new Headers(fetchMock.mock.calls[2]?.[1]?.headers);
    expect(logoutHeaders.has('X-Aifina-Org-Id')).toBe(false);
    expect(logoutHeaders.has('X-Aifina-Actor-Id')).toBe(false);

    // Fresh login into B must never send stale A scope headers.
    await client.login('bearer-for-b');
    const loginHeaders = new Headers(fetchMock.mock.calls[3]?.[1]?.headers);
    expect(loginHeaders.has('X-Aifina-Org-Id')).toBe(false);
    expect(loginHeaders.has('X-Aifina-Actor-Id')).toBe(false);
  });

  it('F7: sleeping tab + cross-tab A->B->A + role revocation discards stale A response and blocks Back restore', async () => {
    const FakeChannel = makeFakeBroadcastChannel();
    vi.stubGlobal('BroadcastChannel', FakeChannel);

    const staleProbeA = deferred<SessionProbeResult>();
    const wakeProbe = deferred<SessionProbeResult>();
    let probeCall = 0;

    const screenCalls: string[] = [];
    const personaApi: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async key => {
        screenCalls.push(key);
        return makeChiefPage(ORG_A, [DOC_A]);
      },
      search: async () => [],
      post: async () => { throw new Error('unexpected'); },
    };

    const instances: InstanceOption[] = [
      {id: 'inst_a', title: 'Компания А', orgId: ORG_A},
      {id: 'inst_b', title: 'Компания Б', orgId: ORG_B},
    ];
    const router = createRouter({
      history: createMemoryHistory(),
      routes: [{
        path: '/:pathMatch(.*)*',
        component: AuthEntryGate,
        props: {
          loadInstances: async () => instances,
          personaApi,
          probe: (signal?: AbortSignal) => {
            probeCall++;
            if (probeCall === 1) {
              signal?.addEventListener('abort', () => {/* aborted on sleep */});
              return staleProbeA.promise;
            }
            return wakeProbe.promise;
          },
        },
      }],
    });
    await router.push(`/docs/primary/${DOC_A_ID}?org=${ORG_A}`);
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(RouterView).use(router).use(themeplyPlugin, {storageKey: null});
    app.component('UButton', {template: '<button><slot/></button>'});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(probeCall).toBe(1));

      // Sleep tab while A is loading.
      setVisibility('hidden');

      // Sibling tab switches A -> B -> A and revokes role.
      const peer = new FakeChannel('aifina:session');
      peer.postMessage({type: 'scope-changed', orgId: ORG_B});
      peer.postMessage({type: 'scope-changed', orgId: ORG_A});

      // Wake first tab -> must re-check with server.
      setVisibility('visible');
      await vi.waitFor(() => expect(probeCall).toBe(2));

      // Deliver late stale A response from before sleep.
      staleProbeA.resolve({status: 'authenticated', requestId: 'req_stale', code: '', orgId: ORG_A, actorId: ACTOR_A});
      await nextTick();
      await Promise.resolve();
      expect(host.textContent).not.toContain('Заголовок-А-17');
      expect(screenCalls).toEqual([]);

      // Server now rejects revoked role with 403.
      wakeProbe.resolve({status: 'forbidden', requestId: 'req_revoked_403', code: 'aifina.auth.permission_denied'});
      await vi.waitFor(() => expect(host.querySelector('[data-af-forbidden="1"]')).toBeTruthy());
      expect(host.textContent).toContain('req_revoked_403');
      expect(host.textContent).not.toContain('Заголовок-А-17');

      // Press Back -> must never restore Company A content.
      window.dispatchEvent(new PopStateEvent('popstate'));
      await nextTick();
      expect(host.querySelector('[data-af-forbidden="1"]')).toBeTruthy();
      expect(host.textContent).not.toContain('Заголовок-А-17');
      expect(screenCalls).toEqual([]);
    } finally {
      app.unmount();
    }
  });

  it('F7: handles unconfirmed logout offline without displaying Company A data', async () => {
    vi.stubGlobal('confirm', () => true);
    const fetchMock = vi.fn<typeof globalThis.fetch>()
      .mockRejectedValueOnce(new TypeError('offline'));
    vi.stubGlobal('fetch', fetchMock);

    const personaApi: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makeChiefPage(ORG_A, [DOC_A]),
      search: async () => [],
      post: async () => { throw new Error('unexpected'); },
    };

    let online = true;
    const router = createRouter({
      history: createMemoryHistory(),
      routes: [{
        path: '/:pathMatch(.*)*',
        component: AuthEntryGate,
        props: {
          personaApi,
          probe: async () => online
            ? {status: 'authenticated', requestId: 'req_ok', code: '', orgId: ORG_A, actorId: ACTOR_A}
            : {status: 'error', requestId: '', code: 'aifina.transport.network_error'},
        },
      }],
    });
    await router.push('/');
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(RouterView).use(router).use(themeplyPlugin, {storageKey: null});
    app.component('UButton', {template: '<button><slot/></button>'});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Заголовок-А-17'));

      // Network drops and user logs out -> server logout fails, UI closes locally with alert and 0 A data.
      online = false;
      const logoutBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Выйти')!;
      logoutBtn.click();
      await vi.waitFor(() => expect(host.textContent).toContain('Не удалось подтвердить выход на сервере'));
      expect(host.textContent).not.toContain('Заголовок-А-17');
      expect(host.querySelector('header')).toBeNull();
    } finally {
      app.unmount();
    }
  });

  it('F8: separates unsaved draft and sent operation ref across logout, hides A from employee B (same & other org), and reconciles single receipt/version on A return', async () => {
    vi.stubGlobal('confirm', () => true);
    vi.stubGlobal('fetch', vi.fn<typeof globalThis.fetch>().mockResolvedValue(Response.json({loggedOut: true})));

    let currentSession: {orgId: string; actorId: string} | null = {orgId: ORG_A, actorId: ACTOR_A};
    let postCalls = 0;
    let reconcileCalls = 0;
    const rejectInFlight = deferred<Ack>();

    const personaApi: PersonaTransport = {
      shell: async () => ({
        active: CHIEF,
        destinations: [CHIEF],
        orgId: currentSession?.orgId ?? '',
      }),
      activate: async () => {},
      screen: async () => {
        if (currentSession?.orgId === ORG_A) {
          return makeChiefPage(ORG_A, currentSession.actorId === ACTOR_A ? [DOC_A] : []);
        }
        return makeChiefPage(ORG_B, []);
      },
      search: async () => [],
      post: async () => {
        postCalls++;
        return rejectInFlight.promise;
      },
      reconcilePost: async (docId, rev, key) => {
        reconcileCalls++;
        expect(currentSession).toEqual({orgId: ORG_A, actorId: ACTOR_A});
        expect(docId).toBe(DOC_A_ID);
        expect(rev).toBe(1);
        expect(key).toBe(DOC_A.idempotencyKey);
        return {
          outcome: 'posted',
          cmdReceiptId: CMD_RECEIPT_A,
          journalEntryId: JRN_A,
        };
      },
    };

    const router = createRouter({
      history: createMemoryHistory(),
      routes: [{
        path: '/:pathMatch(.*)*',
        component: AuthEntryGate,
        props: {
          personaApi,
          probe: async () => currentSession
            ? {status: 'authenticated', requestId: 'req_s', code: '', orgId: currentSession.orgId, actorId: currentSession.actorId}
            : {status: 'unauthenticated', requestId: 'req_401', code: 'aifina.auth.unauthenticated'},
        },
      }],
    });
    await router.push('/');
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(RouterView).use(router).use(themeplyPlugin, {storageKey: null});
    app.component('UButton', {template: '<button><slot/></button>'});
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Заголовок-А-17'));

      // 1) User sends change in A, response is dropped/in-flight.
      const postBtn = [...host.querySelectorAll('button')].find(b => b.textContent?.includes('Post document'))!;
      postBtn.click();
      await nextTick();
      expect(postCalls).toBe(1);

      // Save an unsaved draft owned by ACTOR_A in ORG_A (separate from sent operation ref).
      saveUnsavedReceiptSnapshot(ORG_A, {
        number: 'ЧЕРНОВИК-АВТОРА-А',
        date: '2026-12-20',
        counterparty: 'ООО Альфа',
        sumText: '512.00',
        note: 'Личный черновик',
        lines: [{id: 'line_1', lineNo: 1, description: 'Позиция', amountText: '512.00'}],
        resources: {},
      }, ACTOR_A);

      // 2) User logs out while response is still pending.
      const logoutBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Выйти')!;
      logoutBtn.click();
      await vi.waitFor(() => expect(host.textContent).toContain('Вход в AiFina'));
      rejectInFlight.reject(new TypeError('network cut'));
      await nextTick();

      // Verify minimal opaque attempt reference kept in sessionStorage (NO title/amount/draft body).
      const storedRaw = sessionStorage.getItem(`aifina:pending-posts:${ORG_A}`) ?? '';
      expect(storedRaw).toContain(DOC_A.idempotencyKey);
      expect(storedRaw).toContain(ACTOR_A);
      expect(storedRaw).not.toContain('Заголовок-А-17');
      expect(storedRaw).not.toContain('51200');
      expect(storedRaw).not.toContain('ЧЕРНОВИК-АВТОРА-А');

      // 3) Employee B enters Company B -> ZERO title/draft/attempt from A.
      currentSession = {orgId: ORG_B, actorId: ACTOR_B};
      window.dispatchEvent(new Event('aifina:session-ready'));
      await vi.waitFor(() => expect(host.querySelector('[data-af-scope-org]')?.getAttribute('data-af-scope-org')).toBe(ORG_B));
      expect(host.textContent).not.toContain('Заголовок-А-17');
      expect(host.textContent).not.toContain('ЧЕРНОВИК-АВТОРА-А');
      expect(host.querySelector(`[data-af-attempt-doc="${DOC_A_ID}"]`)).toBeNull();
      expect(loadStoredAttempts(ORG_B, undefined, ACTOR_B)).toEqual({});
      expect(consumeUnsavedReceiptSnapshot(ORG_B, ACTOR_B)).toBeNull();

      // 4) Employee B enters Company A (different actor in SAME org) -> STILL zero A draft and zero A sent ref.
      expect(loadStoredAttempts(ORG_A, undefined, ACTOR_B)).toEqual({});
      expect(consumeUnsavedReceiptSnapshot(ORG_A, ACTOR_B)).toBeNull();

      // 5) Restore authorized Employee A in Company A -> recovers BOTH the sent op ref and author-only unsaved input.
      currentSession = {orgId: ORG_A, actorId: ACTOR_A};
      host.querySelector<HTMLButtonElement>('button')!.click(); // logout
      await vi.waitFor(() => expect(host.textContent).toContain('Вход в AiFina'));
      window.dispatchEvent(new Event('aifina:session-ready'));
      await vi.waitFor(() => expect(host.querySelector(`[data-af-attempt-doc="${DOC_A_ID}"]`)?.getAttribute('data-af-attempt-state')).toBe('uncertain'));
      expect(host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')?.value).toBe('ЧЕРНОВИК-АВТОРА-А');

      // Reconcile outcome in original A scope -> exact same receipt, single version, 0 duplicate posts!
      const checkBtn = [...host.querySelectorAll('button')].find(b => b.textContent?.includes('Проверить результат'))!;
      checkBtn.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-attempt-doc="${DOC_A_ID}"]`)?.getAttribute('data-af-attempt-state')).toBe('posted'));
      expect(reconcileCalls).toBe(1);
      expect(postCalls).toBe(1);
      expect(host.textContent).toContain(JRN_A);
    } finally {
      app.unmount();
    }
  });

  it('F8: rejected-before-commit restores unsaved draft only for authorized author, keeping attempt isolated', async () => {
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makeChiefPage(ORG_A, [DOC_A]),
      search: async () => [],
      post: async () => {
        throw await PersonaProblem.from(Response.json({code: 'aifina.ledger.draft_revision_conflict'}, {status: 409}));
      },
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makeChiefPage(ORG_A, [DOC_A]),
      api,
      active: true,
      orgId: ORG_A,
      actorId: ACTOR_A,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Заголовок-А-17'));
      const postBtn = [...host.querySelectorAll('button')].find(b => b.textContent?.includes('Post document'))!;
      postBtn.click();
      await vi.waitFor(() => expect(host.textContent).toContain('Конфликт редакции документа'));
      // Draft remains in queue after definitive pre-commit rejection; no stuck pending attempt.
      expect(host.querySelector(`[data-af-attempt-doc="${DOC_A_ID}"]`)).toBeNull();
      expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Заголовок-А-17');
    } finally {
      app.unmount();
    }
  });
});
