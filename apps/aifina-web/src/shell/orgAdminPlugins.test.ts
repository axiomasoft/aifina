// @vitest-environment happy-dom
import {createApp, h, nextTick} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {ContributionRegistry} from '../extensions/ContributionRegistry';
import {parsePrefixedUlid} from '../transport/apiClient';
import {
  ORG_PLUGINS_DISABLED_MESSAGE,
  ORG_PLUGINS_FORBIDDEN_MESSAGE,
  ORG_PLUGINS_SCREEN_ID,
  ORG_PLUGINS_SOURCE_UNCONFIGURED_MESSAGE,
  parseOrgPluginRecord,
  type OrgPluginItem,
  type OrgPluginListRequest,
  type OrgPluginListResponse,
  type OrgPluginReviewResult,
} from './orgAdminPlugins';
import {
  PersonaProblem,
  type Destination,
  type Navigation,
  type Page,
  type PersonaTransport,
} from './personaTransport';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';

const ORG_ADMIN: Destination = {
  role: 'org_admin',
  title: 'Администратор организации',
  screenKey: 'org_admin',
  navSections: ['roles', 'plugins', 'studio', 'org_settings'],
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

async function flush(ticks = 6) {
  for (let i = 0; i < ticks; i++) {
    await Promise.resolve();
    await nextTick();
  }
}

function makeAdminPage(orgId = ORG_A, permissionsVersion = 'p7'): Page {
  return {
    orgId,
    orgTitle: orgId === ORG_A ? 'ООО «Север»' : 'ООО «Берег»',
    role: 'org_admin',
    permissionsVersion,
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-10T10:00:00Z',
    screen: {
      bindings: {},
      document: {
        schemaJson: {
          schemaVersion: 'aifina.ui/v2',
          schemaId: 'org_admin',
          entityRef: 'org',
          revisionId: parsePrefixedUlid('cst_00000000000000000000000001'),
          title: 'Администратор организации',
          brandOklch: ['0', '0', '0'],
          root: {
            id: 'page_root',
            component: 'AfPage',
            children: [
              {id: 'roles', component: 'AfSection', label: 'Сотрудники и доступ'},
              {id: 'plugins', component: 'AfSection', label: 'Расширения'},
            ],
          },
        },
      },
    },
  };
}

function makePluginM(overrides: Partial<OrgPluginItem> = {}): OrgPluginItem {
  return {
    moduleId: 'mod_m',
    version: 'v3',
    generation: 3,
    title: 'Модуль М',
    origin: 'Каталог RegHub · подписанный пакет',
    mode: 'ACTIVE',
    requiredAbilities: ['doc.primary.read', 'plugin.org.enable'],
    compatible: true,
    compatibilityNote: 'Совместим с ядром 2.0',
    unavailableReason: '',
    orgId: ORG_A,
    links: [{id: 'lnk_1', entity: 'mod_m.record'}],
    actionId: 'run_m',
    actionLabel: 'Выполнить М',
    sourceConfirmed: true,
    ...overrides,
  };
}

let activeApps: Array<{unmount: () => void}> = [];

function mountShell(api: PersonaTransport, onAction = vi.fn(), orgId = ORG_A) {
  const host = document.createElement('div');
  document.body.appendChild(host);
  const registry = new ContributionRegistry();
  let exposed: {applyModuleEpoch: (id: string, epoch: {moduleId: string; generation: number; state: 'ACTIVE' | 'PAUSED' | 'DISABLED' | 'KILLED'}) => void} | null = null;
  const app = createApp({
    setup() {
      return () =>
        h(AfPersonaShell, {
          api,
          registry,
          orgId,
          orgTitle: orgId === ORG_A ? 'ООО «Север»' : 'ООО «Берег»',
          onAction,
          ref: (inst: unknown) => {
            exposed = inst as typeof exposed;
          },
        });
    },
  });
  app.mount(host);
  activeApps.push({
    unmount: () => {
      app.unmount();
      host.remove();
    },
  });
  return {host, registry, onAction, getExposed: () => exposed};
}

afterEach(() => {
  for (const a of activeApps) a.unmount();
  activeApps = [];
  window.history.replaceState({}, '', '/');
  document.body.innerHTML = '';
});

describe('org_admin plugins view (L66b / Z232)', () => {
  it('opens plugins from roles menu, inspects module M v3, and stops old action when M is disabled (Z232)', async () => {
    // Labeled test substitution: live backend catalog list route is absent; stub simulates verified response.
    const modM = makePluginM();
    const listOrgPlugins = vi.fn(async (req: OrgPluginListRequest): Promise<OrgPluginListResponse> => ({
      orgId: req.orgId,
      permissionsVersion: 'p7',
      canReadCatalog: true,
      canEnableOrg: false,
      complete: true,
      nextCursor: null,
      items: [modM],
    }));
    const reviewOrgPlugin = vi.fn(async (req: {orgId: string; moduleId: string}): Promise<OrgPluginReviewResult> => ({
      orgId: req.orgId,
      permissionsVersion: 'p7',
      module: modM,
    }));
    const api: PersonaTransport = {
      shell: async (): Promise<Navigation> => ({
        orgId: ORG_A,
        orgTitle: 'ООО «Север»',
        permissionsVersion: 'p7',
        active: ORG_ADMIN,
        destinations: [ORG_ADMIN],
      }),
      activate: async () => undefined,
      screen: async () => makeAdminPage(ORG_A, 'p7'),
      search: async () => [],
      post: async () => {
        throw new Error('unexpected write');
      },
      listOrgPlugins,
      reviewOrgPlugin,
    };

    const onAction = vi.fn();
    const {host, getExposed} = mountShell(api, onAction);
    await flush();

    // Starts at `roles`, then navigate to `plugins` via menu button.
    const pluginsBtn = host.querySelector<HTMLButtonElement>('[data-af-section="plugins"]');
    expect(pluginsBtn).not.toBeNull();
    pluginsBtn!.click();
    await flush();

    const panel = host.querySelector(`[data-af-screen-id="${ORG_PLUGINS_SCREEN_ID}"]`);
    expect(panel).not.toBeNull();
    expect(listOrgPlugins).toHaveBeenCalledTimes(1);
    expect(listOrgPlugins.mock.calls[0]?.[0].orgId).toBe(ORG_A);

    // Module M v3 origin, required abilities, compatibility visible.
    expect(host.querySelector('[data-af-plugin-origin="mod_m"]')?.textContent).toContain('Каталог RegHub');
    expect(host.querySelector('[data-af-plugin-rights="mod_m"]')?.textContent).toContain('doc.primary.read');
    expect(host.querySelector('[data-af-plugin-compat="mod_m"]')?.textContent).toContain('совместим');

    // Review module opens detail card without enabling or granting.
    const reviewBtn = host.querySelector<HTMLButtonElement>('[data-af-plugin-review-btn="mod_m"]');
    reviewBtn!.click();
    await flush();
    expect(reviewOrgPlugin).toHaveBeenCalledTimes(1);
    expect(host.querySelector('[data-af-plugin-detail="mod_m"]')).not.toBeNull();
    expect(host.querySelector('[data-af-plugin-detail-enable-state]')?.textContent).toContain('Включение закрыто');
    expect(window.location.search).toContain('section=plugins');
    expect(window.location.search).toContain('plugin=mod_m');

    // Disable module M while list is open (Z232).
    getExposed()?.applyModuleEpoch('mod_m', {moduleId: 'mod_m', generation: 3, state: 'DISABLED'});
    await flush();

    expect(host.querySelector('[data-af-plugin-row="mod_m"]')?.getAttribute('data-af-plugin-mode')).toBe('DISABLED');
    expect(host.querySelector('[data-af-plugin-reason="mod_m"]')?.textContent).toContain(ORG_PLUGINS_DISABLED_MESSAGE);
    const oldActionBtn = host.querySelector<HTMLButtonElement>('[data-af-plugin-action-btn="mod_m"]');
    expect(oldActionBtn?.disabled).toBe(true);
    oldActionBtn?.click();
    await flush();
    expect(onAction).not.toHaveBeenCalled();

    // Closing detail restores focus to initiator review button.
    host.querySelector<HTMLButtonElement>('[data-af-plugin-detail-close]')?.click();
    await flush();
    expect(host.querySelector('[data-af-plugin-detail="mod_m"]')).toBeNull();
    expect(document.activeElement).toBe(host.querySelector('[data-af-plugin-review-btn="mod_m"]'));
  });

  it('keeps action closed when catalog source is not configured', async () => {
    const api: PersonaTransport = {
      shell: async () => ({orgId: ORG_A, permissionsVersion: 'p7', active: ORG_ADMIN, destinations: [ORG_ADMIN]}),
      activate: async () => undefined,
      screen: async () => makeAdminPage(ORG_A, 'p7'),
      search: async () => [],
      post: async () => {
        throw new Error('unexpected write');
      },
    };
    const {host} = mountShell(api);
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-section="plugins"]')?.click();
    await flush();

    expect(host.querySelector('[data-af-plugins-unconfigured]')?.textContent).toContain(ORG_PLUGINS_SOURCE_UNCONFIGURED_MESSAGE);
    expect(host.querySelector<HTMLButtonElement>('[data-af-plugin-review="review_module"]')?.disabled).toBe(true);
  });

  it('handles empty complete catalog, delayed last page error + retry, and back/forward history', async () => {
    const page2 = deferred<OrgPluginListResponse>();
    let callIdx = 0;
    const listOrgPlugins = vi.fn(async (req: OrgPluginListRequest): Promise<OrgPluginListResponse> => {
      callIdx++;
      if (callIdx === 1) {
        return {orgId: req.orgId, permissionsVersion: 'p7', canReadCatalog: true, canEnableOrg: false, complete: true, nextCursor: null, items: []};
      }
      if (!req.cursor) {
        return {
          orgId: req.orgId,
          permissionsVersion: 'p7',
          canReadCatalog: true,
          canEnableOrg: false,
          complete: false,
          nextCursor: 'cur_2',
          items: [makePluginM({moduleId: 'mod_a', title: 'Модуль А'})],
        };
      }
      return page2.promise;
    });
    const api: PersonaTransport = {
      shell: async () => ({orgId: ORG_A, permissionsVersion: 'p7', active: ORG_ADMIN, destinations: [ORG_ADMIN]}),
      activate: async () => undefined,
      screen: async () => makeAdminPage(ORG_A, 'p7'),
      search: async () => [],
      post: async () => {
        throw new Error('unexpected write');
      },
      listOrgPlugins,
    };

    const {host} = mountShell(api);
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-section="plugins"]')?.click();
    await flush();

    // Empty complete response shows "Открыть каталог" when plugin.catalog.read is granted.
    const openCat = host.querySelector<HTMLButtonElement>('[data-af-plugins-open-catalog]');
    expect(openCat?.textContent).toBe('Открыть каталог');
    openCat!.click();
    await flush();

    expect(host.querySelector('[data-af-plugin-row="mod_a"]')).not.toBeNull();
    const loadMore = host.querySelector<HTMLButtonElement>('[data-af-plugins-load-more]');
    expect(loadMore).not.toBeNull();
    loadMore!.click();
    await flush(2);
    expect(host.querySelector('[data-af-plugins-load-more]')?.textContent).toContain('Загрузка следующей страницы');

    // Source rejects delayed last page (503): shows error + retry without losing mod_a.
    page2.reject(await PersonaProblem.from(new Response(
      JSON.stringify({
        code: 'aifina.infra.upstream_unavailable',
        retryable: true,
        correlationId: 'req_plg_503',
      }),
      {
        status: 503,
        headers: {'content-type': 'application/problem+json', 'x-request-id': 'req_plg_503'},
      },
    )));
    await flush();

    expect(host.querySelector('[data-af-plugins-error]')?.textContent).toContain('req_plg_503');
    expect(host.querySelector('[data-af-plugin-row="mod_a"]')).not.toBeNull();
    expect(host.querySelector('[data-af-plugins-retry]')).not.toBeNull();

    // Back to `roles` via history popstate closes plugins view.
    window.history.replaceState({}, '', '/?role=org_admin&section=roles');
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush();
    expect(host.querySelector(`[data-af-screen-id="${ORG_PLUGINS_SCREEN_ID}"]`)).toBeNull();
  });

  it('rejects foreign org B data and hides revoked p8 module details on stale link + sleep/wake', async () => {
    window.history.replaceState({}, '', '/?role=org_admin&section=plugins&plugin=mod_secret');
    let deny = true;
    const listOrgPlugins = vi.fn(async (): Promise<OrgPluginListResponse> => {
      if (deny) {
        return {
          orgId: ORG_A,
          permissionsVersion: 'p8',
          canReadCatalog: false,
          canEnableOrg: false,
          complete: true,
          nextCursor: null,
          items: [makePluginM({moduleId: 'mod_secret', title: 'СЕКРЕТНЫЙ МОДУЛЬ'})],
        };
      }
      return {
        orgId: ORG_B,
        permissionsVersion: 'p8',
        canReadCatalog: true,
        canEnableOrg: false,
        complete: true,
        nextCursor: null,
        items: [makePluginM({moduleId: 'mod_b', orgId: ORG_B, title: 'ЧУЖАЯ КОМПАНИЯ Б'})],
      };
    });
    const api: PersonaTransport = {
      shell: async () => ({orgId: ORG_A, permissionsVersion: 'p8', active: ORG_ADMIN, destinations: [ORG_ADMIN]}),
      activate: async () => undefined,
      screen: async () => makeAdminPage(ORG_A, 'p8'),
      search: async () => [],
      post: async () => {
        throw new Error('unexpected write');
      },
      listOrgPlugins,
    };

    const {host} = mountShell(api);
    await flush();

    // p8 denied: closed text never leaks into DOM or tooltips.
    expect(host.querySelector('[data-af-plugins-forbidden]')?.textContent).toContain(ORG_PLUGINS_FORBIDDEN_MESSAGE);
    expect(host.textContent).not.toContain('СЕКРЕТНЫЙ МОДУЛЬ');
    expect(host.innerHTML).not.toContain('СЕКРЕТНЫЙ МОДУЛЬ');

    // Foreign org B payload triggers mismatch rejection with zero leak.
    deny = false;
    host.querySelector<HTMLButtonElement>('[data-af-plugins-reload]')?.click();
    await flush();
    expect(host.querySelector('[data-af-error-banner]')?.textContent).toContain('Контекст компании не совпадает');
    expect(host.textContent).not.toContain('ЧУЖАЯ КОМПАНИЯ Б');

    // Sleep locks view before first frame.
    Object.defineProperty(document, 'visibilityState', {configurable: true, value: 'hidden'});
    document.dispatchEvent(new Event('visibilitychange'));
    await flush();
    expect(host.querySelector(`[data-af-screen-id="${ORG_PLUGINS_SCREEN_ID}"]`)).toBeNull();
    Object.defineProperty(document, 'visibilityState', {configurable: true, value: 'visible'});
  });

  it('parses real backend reghub/installed/{module} shape safely', () => {
    const parsed = parseOrgPluginRecord(
      {
        moduleId: 'mod_m',
        generation: 4,
        title: 'Модуль М',
        mode: 'READ_ONLY',
        links: [{id: 'lnk_1', entity: 'mod_m.item'}],
      },
      ORG_A,
    );
    expect(parsed?.version).toBe('v4');
    expect(parsed?.mode).toBe('READ_ONLY');
    expect(parsed?.links).toHaveLength(1);
    expect(parseOrgPluginRecord({moduleId: '../bad'}, ORG_A)).toBeNull();
  });
});
