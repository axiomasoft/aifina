// @vitest-environment happy-dom
import {createApp, h, nextTick, reactive} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {
  PersonaProblem,
  type Destination,
  type Draft,
  type Navigation,
  type Page,
  type PersonaTransport,
} from './personaTransport';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const DOC_184 = 'doc_01J00000000000000000000184';
const ENTRY_184 = 'jrn_01J00000000000000000000184';
const MASKED_SECRET = 'ИНН-7701999888-РАСКРЫТО';
const BASE_SECS = 1_796_000_000;
const EXPIRY_T = BASE_SECS + 60;

const CHIEF: Destination = {
  role: 'chief_accountant',
  title: 'Главный бухгалтер',
  screenKey: 'studio.chief_workbench',
  navSections: ['primary_docs', 'ledger', 'reports'],
};
const OWNER: Destination = {
  role: 'owner',
  title: 'Руководитель',
  screenKey: 'studio.owner_cockpit',
  navSections: ['cockpit', 'cash', 'taxes', 'pnl', 'approvals'],
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return {promise, resolve, reject};
}

function makeDraft184(): Draft {
  return {
    id: DOC_184,
    orgId: ORG_A,
    cmdId: 'cmd_184',
    revision: 1,
    idempotencyKey: 'idem_post_184_k1',
    date: '2026-12-10',
    number: 'УПД №184',
    docKind: 'receipt',
    ocrBoxes: [],
    lines: [
      {
        id: 'line_1',
        lineNo: 1,
        amount: {minor: '34050', currency: 'RUB'},
        description: 'Поставка Кедр',
      },
    ],
    resources: {
      line_1: {scopeKind: 'stock', warehouseId: 'wh_main', itemVariantId: 'var_1'},
    },
  };
}

function makeChiefPage(opts: {
  validToSecs?: number;
  serverTimeSecs?: number;
  permissionsVersion?: string;
  draftNumber?: string;
} = {}): Page {
  const screen = structuredClone(fixture.chiefAccountant) as unknown as Page['screen'];
  const draft = makeDraft184();
  if (opts.draftNumber) draft.number = opts.draftNumber;
  return {
    screen,
    orgId: ORG_A,
    orgTitle: 'ООО «Север»',
    role: 'chief_accountant',
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-10T10:00:00Z',
    ...(opts.validToSecs !== undefined ? {validToSecs: opts.validToSecs} : {}),
    ...(opts.serverTimeSecs !== undefined ? {serverTimeSecs: opts.serverTimeSecs} : {}),
    ...(opts.permissionsVersion !== undefined ? {permissionsVersion: opts.permissionsVersion} : {}),
    drafts: [draft],
    queueCount: 1,
    queueComplete: true,
  };
}

function makeOwnerPage(opts: {
  validToSecs?: number;
  serverTimeSecs?: number;
  permissionsVersion?: string;
} = {}): Page {
  const screen = structuredClone(fixture.owner) as unknown as Page['screen'];
  return {
    screen,
    orgId: ORG_A,
    orgTitle: 'ООО «Север»',
    role: 'owner',
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-10T10:00:00Z',
    ...(opts.validToSecs !== undefined ? {validToSecs: opts.validToSecs} : {}),
    ...(opts.serverTimeSecs !== undefined ? {serverTimeSecs: opts.serverTimeSecs} : {}),
    ...(opts.permissionsVersion !== undefined ? {permissionsVersion: opts.permissionsVersion} : {}),
  };
}

async function flush(ticks = 6) {
  for (let i = 0; i < ticks; i++) {
    await nextTick();
    await Promise.resolve();
  }
}

function setVisibility(state: 'visible' | 'hidden') {
  Object.defineProperty(document, 'visibilityState', {
    configurable: true,
    get: () => state,
  });
  document.dispatchEvent(new Event('visibilitychange'));
}

describe('AfPersonaShell workspace revocation lifecycle (L83b / Z248 / Z215)', () => {
  const cleanups: Array<() => void> = [];

  afterEach(() => {
    while (cleanups.length) cleanups.pop()?.();
    vi.useRealTimers();
    sessionStorage.clear();
    window.history.replaceState({}, '', '/');
    Object.defineProperty(document, 'visibilityState', {
      configurable: true,
      get: () => 'visible',
    });
  });

  function mountShell(api: PersonaTransport, clock: () => number) {
    const host = document.createElement('div');
    document.body.appendChild(host);
    const props = reactive<{api: PersonaTransport; orgId: string; orgTitle: string; clock: () => number}>({
      api,
      orgId: ORG_A,
      orgTitle: 'ООО «Север»',
      clock,
    });
    const app = createApp({render: () => h(AfPersonaShell, props)});
    app.mount(host);
    cleanups.push(() => {
      app.unmount();
      host.remove();
    });
    return {host, props};
  }

  it('Z248: closes open screen at exact expiry T even with unchanged p7 and strips names, labels, and commands', async () => {
    vi.useFakeTimers();
    let nowMs = BASE_SECS * 1000;
    const clock = () => nowMs;

    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => ({
        active: {...CHIEF, validToSecs: EXPIRY_T},
        destinations: [{...CHIEF, validToSecs: EXPIRY_T}],
        orgId: ORG_A,
        orgTitle: 'ООО «Север»',
        permissionsVersion: 'p7',
        serverTimeSecs: BASE_SECS,
        validToSecs: EXPIRY_T,
      })),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async () =>
        makeChiefPage({validToSecs: EXPIRY_T, serverTimeSecs: BASE_SECS, permissionsVersion: 'p7'}),
      ),
      search: vi.fn(async () => [{id: DOC_184, label: 'УПД №184'}]),
      post: vi.fn(async () => ({aggregateId: DOC_184, cmdReceiptId: 'rcp_184', journalEntryId: ENTRY_184})),
    };

    const {host} = mountShell(api, clock);
    await flush();

    expect(host.textContent).toContain('ООО «Север»');
    expect(host.textContent).toContain('УПД №184');
    expect(host.querySelector('[data-af-open-panel="inspector"]')).not.toBeNull();
    expect(host.querySelector('[data-af-context-bar]')).not.toBeNull();

    // Advance clock to T (no change in permissionsVersion — still p7).
    nowMs = EXPIRY_T * 1000;
    await vi.advanceTimersByTimeAsync(60_000);
    await flush();

    expect(host.textContent).not.toContain('УПД №184');
    expect(host.textContent).not.toContain('ООО «Север»');
    expect(host.textContent).not.toContain(MASKED_SECRET);
    expect(host.querySelector('[data-af-open-panel="inspector"]')).toBeNull();
    expect(host.querySelector('[data-af-open-panel="chat"]')).toBeNull();
    expect(host.querySelector('[data-af-context-bar]')).toBeNull();
    expect(host.querySelector('.workspace-nav button')).toBeNull();
    expect(host.querySelector('[data-af-error-banner]')).not.toBeNull();
    expect(host.querySelector('[data-af-error-help-btn]')).not.toBeNull();
    expect(window.location.search).not.toContain(DOC_184);
  });

  it('Z248 + Z215: hides data before first frame on sleep, blocks stale p7 reveal on wake, refuses offline snapshot on network loss, and opens only p9 area', async () => {
    let nowMs = BASE_SECS * 1000;
    const clock = () => nowMs;
    const delayedReveal = deferred<Array<{id: string; label: string}>>();
    const lateAfterP9Reveal = deferred<Array<{id: string; label: string}>>();
    const wakeShellDeferred = deferred<Navigation>();
    let shellCall = 0;
    let searchCall = 0;

    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => {
        shellCall++;
        if (shellCall === 1) {
          return {
            active: {...CHIEF, validToSecs: EXPIRY_T},
            destinations: [{...CHIEF, validToSecs: EXPIRY_T}],
            orgId: ORG_A,
            orgTitle: 'ООО «Север»',
            permissionsVersion: 'p7',
            serverTimeSecs: BASE_SECS,
            validToSecs: EXPIRY_T,
          };
        }
        return wakeShellDeferred.promise;
      }),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async (key: string) =>
        key === 'studio.owner_cockpit'
          ? makeOwnerPage({permissionsVersion: 'p9', serverTimeSecs: EXPIRY_T + 10, validToSecs: EXPIRY_T + 600})
          : makeChiefPage({permissionsVersion: 'p7', serverTimeSecs: BASE_SECS, validToSecs: EXPIRY_T}),
      ),
      search: vi.fn(() => {
        searchCall++;
        return searchCall === 1 ? delayedReveal.promise : lateAfterP9Reveal.promise;
      }),
      post: vi.fn(async () => ({aggregateId: DOC_184, cmdReceiptId: 'rcp_184', journalEntryId: ENTRY_184})),
    };

    const {host} = mountShell(api, clock);
    await flush();
    expect(host.textContent).toContain('УПД №184');

    // Start URL bookmark and trigger search (in-flight Z215 reveal response).
    window.history.replaceState({}, '', `/?doc=${DOC_184}&filter=184&role=chief_accountant`);
    const filterInput = host.querySelector<HTMLInputElement>('[data-af-queue-filter]');
    if (filterInput) {
      filterInput.value = '184';
      filterInput.dispatchEvent(new Event('input'));
      await flush(2);
    }

    // Put tab to sleep before T.
    setVisibility('hidden');
    await flush(2);

    // First frame while hidden/before wake answer: zero old data, titles, labels, commands, or URL params.
    expect(host.textContent).not.toContain('УПД №184');
    expect(host.textContent).not.toContain('ООО «Север»');
    expect(host.querySelector('[data-af-open-panel="inspector"]')).toBeNull();
    expect(host.querySelector('[data-af-context-bar]')).toBeNull();
    expect(window.location.search).toBe('');

    // Advance past T and wake up while server check is still pending.
    nowMs = (EXPIRY_T + 5) * 1000;
    setVisibility('visible');
    await flush(2);

    // Still locked before shell() resolves.
    expect(host.querySelector('[data-af-resume-checking]')).not.toBeNull();
    expect(host.textContent).not.toContain('УПД №184');
    expect(host.querySelector('[data-af-help-toggle]')).not.toBeNull();

    // Deliver late Z215 reveal response after p7 was suspended.
    delayedReveal.resolve([{id: DOC_184, label: MASKED_SECRET}]);
    await flush(3);
    expect(host.textContent).not.toContain(MASKED_SECRET);

    // Attempt Back/popstate while verification is pending — must NOT restore old screen.
    window.history.replaceState({}, '', `/?role=chief_accountant&doc=${DOC_184}`);
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush(2);
    expect(host.textContent).not.toContain('УПД №184');

    // Network fails during wake check after p8 — must NOT keep offline snapshot!
    wakeShellDeferred.reject(
      PersonaProblem.unexpectedContentType(503, 'req_safe_503'),
    );
    await flush(4);
    expect(host.querySelector('[data-af-error-banner]')).not.toBeNull();
    expect(host.textContent).not.toContain('УПД №184');
    expect(host.textContent).not.toContain('ООО «Север»');
    expect(host.textContent).not.toContain('Показан разрешённый снимок');
    expect(host.querySelector('[data-af-error-help-btn]')).not.toBeNull();
    expect(host.querySelector('[data-af-support-ref]')?.textContent).toContain('req_safe_503');

    // Now p9 grants ONLY owner (not chief_accountant).
    (api.shell as ReturnType<typeof vi.fn>).mockResolvedValueOnce({
      active: {...OWNER, validToSecs: EXPIRY_T + 600},
      destinations: [{...OWNER, validToSecs: EXPIRY_T + 600}],
      orgId: ORG_A,
      orgTitle: 'ООО «Север»',
      permissionsVersion: 'p9',
      serverTimeSecs: EXPIRY_T + 10,
      validToSecs: EXPIRY_T + 600,
    });
    const retryBtn = Array.from(host.querySelectorAll('button')).find(b => b.textContent?.includes('Повторить'));
    expect(retryBtn).toBeDefined();
    retryBtn!.click();
    await flush(8);

    // Only p9 owner area is open; chief_accountant and doc 184 are gone.
    expect(host.querySelector('[data-af-owner-section="cockpit"]')).not.toBeNull();
    expect(host.textContent).not.toContain('УПД №184');
    expect(host.textContent).not.toContain(MASKED_SECRET);
    const navButtons = Array.from(host.querySelectorAll('.workspace-nav button')).map(b => b.textContent);
    expect(navButtons).toEqual(['Руководитель']);

    // Late p7 reveal arriving AFTER p9 must still be ignored and keep owner intact.
    lateAfterP9Reveal.resolve([{id: DOC_184, label: MASKED_SECRET}]);
    await flush(3);
    expect(host.querySelector('[data-af-owner-section="cockpit"]')).not.toBeNull();
    expect(host.textContent).not.toContain('УПД №184');
    expect(host.textContent).not.toContain(MASKED_SECRET);
  });

  it('Z248: re-verifies permissionsVersion and tightens validToSecs on same-role popstate', async () => {
    vi.useFakeTimers();
    let nowMs = BASE_SECS * 1000;
    const clock = () => nowMs;
    let shellCall = 0;

    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => {
        shellCall++;
        if (shellCall === 1) {
          return {
            active: {...CHIEF, validToSecs: EXPIRY_T + 600},
            destinations: [{...CHIEF, validToSecs: EXPIRY_T + 600}],
            orgId: ORG_A,
            orgTitle: 'ООО «Север»',
            permissionsVersion: 'p7',
            serverTimeSecs: BASE_SECS,
            validToSecs: EXPIRY_T + 600,
          };
        }
        if (shellCall === 2) {
          // Same p7, but validToSecs tightened to BASE_SECS + 15.
          return {
            active: {...CHIEF, validToSecs: BASE_SECS + 15},
            destinations: [{...CHIEF, validToSecs: BASE_SECS + 15}],
            orgId: ORG_A,
            orgTitle: 'ООО «Север»',
            permissionsVersion: 'p7',
            serverTimeSecs: BASE_SECS,
            validToSecs: BASE_SECS + 15,
          };
        }
        // Subsequent popstate sees bumped permissionsVersion p8.
        return {
          active: {...CHIEF, validToSecs: EXPIRY_T + 600},
          destinations: [{...CHIEF, validToSecs: EXPIRY_T + 600}],
          orgId: ORG_A,
          orgTitle: 'ООО «Север»',
          permissionsVersion: 'p8',
          serverTimeSecs: BASE_SECS,
          validToSecs: EXPIRY_T + 600,
        };
      }),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async () =>
        makeChiefPage({validToSecs: EXPIRY_T + 600, serverTimeSecs: BASE_SECS, permissionsVersion: 'p7'}),
      ),
      search: vi.fn(async () => []),
      post: vi.fn(async () => ({aggregateId: DOC_184, cmdReceiptId: 'rcp_184', journalEntryId: ENTRY_184})),
    };

    const {host} = mountShell(api, clock);
    await flush();
    expect(host.textContent).toContain('УПД №184');

    // Same-role popstate tightens expiry from +660s to +15s.
    window.history.replaceState({}, '', '/?role=chief_accountant');
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush(4);
    expect(host.textContent).toContain('УПД №184');

    nowMs = (BASE_SECS + 15) * 1000;
    await vi.advanceTimersByTimeAsync(15_000);
    await flush(3);
    expect(host.textContent).not.toContain('УПД №184');
    expect(host.querySelector('[data-af-error-banner]')).not.toBeNull();
  });

  it('Z248: locks immediately when same-role popstate observes bumped permissionsVersion (p7 -> p8)', async () => {
    let shellCall = 0;
    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => {
        shellCall++;
        return {
          active: {...CHIEF, validToSecs: EXPIRY_T + 600},
          destinations: [{...CHIEF, validToSecs: EXPIRY_T + 600}],
          orgId: ORG_A,
          orgTitle: 'ООО «Север»',
          permissionsVersion: shellCall === 1 ? 'p7' : 'p8',
          serverTimeSecs: BASE_SECS,
          validToSecs: EXPIRY_T + 600,
        };
      }),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async () =>
        makeChiefPage({validToSecs: EXPIRY_T + 600, serverTimeSecs: BASE_SECS, permissionsVersion: 'p7'}),
      ),
      search: vi.fn(async () => []),
      post: vi.fn(async () => ({aggregateId: DOC_184, cmdReceiptId: 'rcp_184', journalEntryId: ENTRY_184})),
    };

    const {host} = mountShell(api, () => BASE_SECS * 1000);
    await flush();
    expect(host.textContent).toContain('УПД №184');

    window.history.replaceState({}, '', '/?role=chief_accountant');
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush(4);
    expect(host.textContent).not.toContain('УПД №184');
    expect(host.querySelector('[data-af-error-banner]')?.textContent).toContain('Версия прав изменилась');
  });

  it('Z248: rejects late p7 screen response with mismatched permissionsVersion and preserves safe local help on logout/pagehide', async () => {
    let nowMs = BASE_SECS * 1000;
    const clock = () => nowMs;
    const staleScreen = deferred<Page>();

    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => ({
        active: {...CHIEF, validToSecs: EXPIRY_T},
        destinations: [{...CHIEF, validToSecs: EXPIRY_T}],
        orgId: ORG_A,
        orgTitle: 'ООО «Север»',
        permissionsVersion: 'p8',
        serverTimeSecs: BASE_SECS,
        validToSecs: EXPIRY_T,
      })),
      activate: vi.fn(async () => {}),
      screen: vi.fn(() => staleScreen.promise),
      search: vi.fn(async () => []),
      post: vi.fn(async () => ({aggregateId: DOC_184, cmdReceiptId: 'rcp_184', journalEntryId: ENTRY_184})),
    };

    const {host} = mountShell(api, clock);
    await flush(3);

    // Return a stale p7 screen when nav already declared p8.
    staleScreen.resolve(
      makeChiefPage({permissionsVersion: 'p7', serverTimeSecs: BASE_SECS, validToSecs: EXPIRY_T}),
    );
    await flush(4);

    expect(host.textContent).not.toContain('УПД №184');
    expect(host.textContent).not.toContain('ООО «Север»');
    expect(host.querySelector('[data-af-error-banner]')).not.toBeNull();

    // Local help works without revealing any data.
    host.querySelector<HTMLButtonElement>('[data-af-error-help-btn]')?.click();
    await flush(2);
    expect(host.querySelector('[data-af-local-help]')).not.toBeNull();
    expect(host.querySelector('[data-af-local-help]')?.textContent).not.toContain('УПД №184');
    expect(host.querySelector('[data-af-local-help]')?.textContent).not.toContain(MASKED_SECRET);

    // Explicit logout / pagehide keeps protected view locked.
    window.dispatchEvent(new Event('aifina:logout'));
    await flush(2);
    expect(host.querySelector('[data-af-context-bar]')).toBeNull();
    expect(host.querySelector('.workspace-nav button')).toBeNull();
  });

  it('rejects shell() returning expired validToSecs and closes workspace immediately', async () => {
    const nowMs = EXPIRY_T * 1000;
    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => ({
        active: {...CHIEF, validToSecs: EXPIRY_T},
        destinations: [{...CHIEF, validToSecs: EXPIRY_T}],
        orgId: ORG_A,
        orgTitle: 'ООО «Север»',
        permissionsVersion: 'p7',
        serverTimeSecs: EXPIRY_T,
        validToSecs: EXPIRY_T,
      })),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async () => makeChiefPage({validToSecs: EXPIRY_T, serverTimeSecs: EXPIRY_T, permissionsVersion: 'p7'})),
      search: vi.fn(async () => []),
      post: vi.fn(async () => ({aggregateId: DOC_184, cmdReceiptId: 'rcp_184', journalEntryId: ENTRY_184})),
    };

    const {host} = mountShell(api, () => nowMs);
    await flush(4);

    expect(api.screen).not.toHaveBeenCalled();
    expect(host.textContent).not.toContain('ООО «Север»');
    expect(host.textContent).not.toContain('УПД №184');
    expect(host.querySelector('[data-af-error-banner]')).not.toBeNull();
    expect(host.querySelector('[data-af-error-help-btn]')).not.toBeNull();
  });

  it('checks layout breakpoint boundaries 1365 / 1366 / 1367 px after opening workspace', async () => {
    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => ({
        active: OWNER,
        destinations: [OWNER],
        orgId: ORG_A,
        orgTitle: 'ООО «Север»',
        permissionsVersion: 'p9',
        serverTimeSecs: BASE_SECS,
        validToSecs: BASE_SECS + 3600,
      })),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async () => makeOwnerPage({permissionsVersion: 'p9', serverTimeSecs: BASE_SECS, validToSecs: BASE_SECS + 3600})),
      search: vi.fn(async () => []),
      post: vi.fn(async () => ({aggregateId: DOC_184, cmdReceiptId: 'rcp_184', journalEntryId: ENTRY_184})),
    };

    const {host} = mountShell(api, () => BASE_SECS * 1000);
    await flush();

    for (const [width, expectNarrow] of [
      [1365, true],
      [1366, false],
      [1367, false],
    ] as const) {
      Object.defineProperty(window, 'innerWidth', {configurable: true, value: width});
      window.dispatchEvent(new Event('resize'));
      await flush(2);
      const layout = host.querySelector('.layout');
      expect(layout).not.toBeNull();
      expect(layout!.classList.contains('layout-narrow')).toBe(expectNarrow);
    }
  });
});
