// @vitest-environment happy-dom
import {createApp, nextTick, ref} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {parsePrefixedUlid} from '../transport/apiClient';
import {
  INSTANCE_PLUGINS_EMPTY_ACTION_LABEL,
  INSTANCE_PLUGINS_FORBIDDEN_MESSAGE,
  INSTANCE_PLUGINS_INST_MISMATCH_MESSAGE,
  INSTANCE_PLUGINS_MISSING_LINK_MESSAGE,
  INSTANCE_PLUGINS_SCREEN_ID,
  INSTANCE_PLUGINS_SOURCE_UNCONFIGURED_MESSAGE,
  summarizeCompatibility,
  type InstancePluginCompatibilityRequest,
  type InstancePluginCompatibilityResult,
  type InstancePluginItem,
  type InstancePluginListRequest,
  type InstancePluginListResponse,
} from './instanceAdminPlugins';
import {
  PersonaProblem,
  type Destination,
  type Navigation,
  type Page,
  type PersonaTransport,
} from './personaTransport';

const INST_U1 = 'inst_01J00000000000000000000001';
const INST_U2 = 'inst_01J00000000000000000000002';
const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';

const INSTANCE_ADMIN: Destination = {
  role: 'instance_admin',
  title: 'Instance Admin',
  screenKey: 'instance_admin',
  navSections: ['roles', 'licensing', 'plugins', 'system'],
};

const ORG_ADMIN: Destination = {
  role: 'org_admin',
  title: 'Organization Admin',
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

async function flush(ticks = 8) {
  for (let i = 0; i < ticks; i++) {
    await Promise.resolve();
    await nextTick();
  }
}

function makeScreen(key: string): Page {
  return {
    screen: {
      document: {
        schemaJson: {
          schemaId: key,
          schemaVersion: 'aifina.ui/v2',
          entityRef: key,
          revisionId: parsePrefixedUlid('cst_00000000000000000000000001'),
          title: key,
          brandOklch: ['0', '0', '0'],
          root: {component: 'AfPage', id: 'page_root', children: []},
        },
      },
      bindings: {},
    },
  };
}

// Labeled test stub fixtures for Z237 (real backend list/compatibility endpoint is not yet exposed).
function makePluginM(instId = INST_U1): InstancePluginItem {
  return {
    moduleId: 'mod_m',
    version: 'v3',
    generation: 3,
    title: 'Пакет М',
    installationId: instId,
    sourceConfirmed: true,
    unavailableReason: '',
    dependencies: [{dependencyId: 'dep_d', title: 'Д', requiredVersion: 'v2'}],
    affectedCompanies: [
      {
        orgId: ORG_A,
        orgTitle: 'Компания А',
        availableVersion: 'v2',
        compatible: true,
      },
      {
        orgId: ORG_B,
        orgTitle: 'Компания Б',
        availableVersion: 'v1',
        compatible: false,
        reason: 'доступна только Д v1 вместо v2',
      },
    ],
    compatible: false,
    incompatibleCount: 1,
  };
}

function makePluginU2(): InstancePluginItem {
  return {
    moduleId: 'mod_u2_only',
    version: 'v1',
    generation: 1,
    title: 'Пакет У2',
    installationId: INST_U2,
    sourceConfirmed: true,
    unavailableReason: '',
    dependencies: [],
    affectedCompanies: [
      {
        orgId: ORG_A,
        orgTitle: 'Компания А (У2)',
        availableVersion: 'v1',
        compatible: true,
      },
    ],
    compatible: true,
    incompatibleCount: 0,
  };
}

function makeTransport(overrides: Partial<PersonaTransport> = {}): PersonaTransport {
  return {
    shell: async () => ({
      active: INSTANCE_ADMIN,
      destinations: [INSTANCE_ADMIN],
      installationId: INST_U1,
      permissionsVersion: 'p7',
    }) as Navigation,
    activate: async () => {},
    screen: async key => makeScreen(key),
    search: async () => [],
    post: async () => {
      throw new Error('Unexpected write/post call during read-only compatibility check');
    },
    ...overrides,
  };
}

describe('L71b instance_admin plugins compatibility (Z237)', () => {
  const cleanups: Array<() => void> = [];

  afterEach(() => {
    while (cleanups.length) cleanups.pop()?.();
    window.history.replaceState(null, '', '/');
    vi.restoreAllMocks();
  });

  function mountShell(opts: {
    api: PersonaTransport;
    orgId?: string;
    installationId?: string;
  }) {
    const host = document.createElement('div');
    document.body.append(host);
    const instRef = ref(opts.installationId);
    const orgRef = ref(opts.orgId);
    const apiRef = ref(opts.api);
    const app = createApp(AfPersonaShell, {
      get api() { return apiRef.value; },
      get orgId() { return orgRef.value; },
      get installationId() { return instRef.value; },
    });
    app.mount(host);
    cleanups.push(() => {
      app.unmount();
      host.remove();
    });
    return {host, instRef, orgRef, apiRef};
  }

  it('starts at system, opens plugins via menu, and closes action when backend source is unconfigured', async () => {
    const post = vi.fn(async () => {
      throw new Error('Unexpected write');
    });
    const api = makeTransport({post});
    const {host} = mountShell({api, installationId: INST_U1});
    await flush();

    // Starts at system
    const sysBtn = host.querySelector<HTMLButtonElement>('[data-af-section="system"]');
    expect(sysBtn?.getAttribute('aria-pressed')).toBe('true');

    // Open «Пакеты установки» via menu
    const pluginsBtn = host.querySelector<HTMLButtonElement>('[data-af-section="plugins"]');
    expect(pluginsBtn?.textContent).toBe('Пакеты установки');
    pluginsBtn!.click();
    await flush();

    const panel = host.querySelector<HTMLElement>(`[data-af-screen-id="${INSTANCE_PLUGINS_SCREEN_ID}"]`);
    expect(panel).toBeTruthy();
    expect(panel?.textContent).toContain(INSTANCE_PLUGINS_SOURCE_UNCONFIGURED_MESSAGE);

    const compatBtn = panel?.querySelector<HTMLButtonElement>('[data-af-instance-plugin-compat="show_compatibility"]');
    expect(compatBtn?.disabled).toBe(true);
    expect(post).not.toHaveBeenCalled();
  });

  it('Z237: shows 1 incompatibility in permitted perimeter, repeat writes nothing, and close restores focus', async () => {
    const pluginM = makePluginM(INST_U1);
    const post = vi.fn(async () => {
      throw new Error('Unexpected write');
    });
    const checkCompatibility = vi.fn(async (req: InstancePluginCompatibilityRequest): Promise<InstancePluginCompatibilityResult> => ({
      installationId: req.installationId,
      permissionsVersion: 'p7',
      plugin: pluginM,
    }));
    const listPlugins = vi.fn(async (req: InstancePluginListRequest): Promise<InstancePluginListResponse> => ({
      installationId: req.installationId,
      permissionsVersion: 'p7',
      canReadCatalog: true,
      canReadVersions: true,
      complete: true,
      nextCursor: null,
      items: [pluginM],
    }));

    const {host} = mountShell({
      api: makeTransport({post, listInstancePlugins: listPlugins, checkInstancePluginCompatibility: checkCompatibility}),
      installationId: INST_U1,
    });
    await flush();

    host.querySelector<HTMLButtonElement>('[data-af-section="plugins"]')!.click();
    await flush();

    expect(window.location.search).toContain('section=plugins');
    expect(window.location.search).toContain(`inst=${INST_U1}`);

    const row = host.querySelector<HTMLElement>('[data-af-instance-plugin-row="mod_m"]');
    expect(row?.getAttribute('data-af-instance-plugin-incompatible-count')).toBe('1');
    expect(row?.textContent).toContain('Д v2');

    // Click «Проверить совместимость»
    const checkBtn = host.querySelector<HTMLButtonElement>('[data-af-instance-plugin-check-btn="mod_m"]')!;
    checkBtn.click();
    await flush();

    expect(checkCompatibility).toHaveBeenCalledTimes(1);
    const detail = host.querySelector<HTMLElement>('[data-af-instance-plugin-detail="mod_m"]');
    expect(detail?.getAttribute('data-af-instance-plugin-detail-incompat-count')).toBe('1');
    expect(detail?.textContent).toContain('Доступный периметр: 2. Несовместимостей: 1.');
    expect(detail?.querySelectorAll('[data-af-instance-plugin-company]')).toHaveLength(2);
    expect(detail?.querySelector('[data-af-instance-plugin-company-compat="false"]')?.textContent).toContain('Компания Б');

    // Repeat check must stay read-only (0 writes/installs)
    detail!.querySelector<HTMLButtonElement>('[data-af-instance-plugin-detail-recheck="mod_m"]')!.click();
    await flush();
    expect(checkCompatibility).toHaveBeenCalledTimes(2);
    expect(post).not.toHaveBeenCalled();

    // Close detail -> focus returns to row button
    detail!.querySelector<HTMLButtonElement>('[data-af-instance-plugin-detail-close]')!.click();
    await flush();
    expect(host.querySelector('[data-af-instance-plugin-detail]')).toBeNull();
    expect(document.activeElement).toBe(checkBtn);
  });

  it('drops stale U1 list on installation switch to U2 and rejects mismatched installationId response', async () => {
    const u1Deferred = deferred<InstancePluginListResponse>();
    const u2Plugin = makePluginU2();
    const listPlugins = vi.fn(async (req: InstancePluginListRequest): Promise<InstancePluginListResponse> => {
      if (req.installationId === INST_U1) return u1Deferred.promise;
      return {
        installationId: INST_U2,
        permissionsVersion: 'p7',
        canReadCatalog: true,
        canReadVersions: true,
        complete: true,
        nextCursor: null,
        items: [u2Plugin],
      };
    });
    const api = makeTransport({
      shell: async () => ({
        active: INSTANCE_ADMIN,
        destinations: [INSTANCE_ADMIN],
        permissionsVersion: 'p7',
      }) as Navigation,
      listInstancePlugins: listPlugins,
    });

    // Note: use a reactive wrapper so updating installationId triggers Vue watcher on AfPersonaShell
    const inst = ref(INST_U1);
    const host = document.createElement('div');
    document.body.append(host);
    const Wrapper = {
      components: {AfPersonaShell},
      setup: () => ({inst, api}),
      template: '<AfPersonaShell :api="api" :installation-id="inst" />',
    };
    const app = createApp(Wrapper);
    app.mount(host);
    cleanups.push(() => {
      app.unmount();
      host.remove();
    });
    await flush();

    host.querySelector<HTMLButtonElement>('[data-af-section="plugins"]')!.click();
    await flush();

    // Switch installation while U1 request is still in flight
    inst.value = INST_U2;
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-section="plugins"]')?.click();
    await flush();

    // Late U1 response arrives — must be ignored
    u1Deferred.resolve({
      installationId: INST_U1,
      permissionsVersion: 'p7',
      canReadCatalog: true,
      canReadVersions: true,
      complete: true,
      nextCursor: null,
      items: [makePluginM(INST_U1)],
    });
    await flush();

    expect(host.querySelector('[data-af-instance-plugin-row="mod_m"]')).toBeNull();
    expect(host.textContent).not.toContain('Пакет М');
    expect(host.querySelector('[data-af-instance-plugin-row="mod_u2_only"]')).toBeTruthy();

    // Now test response with wrong installationId
    const mismatchApi = makeTransport({
      listInstancePlugins: async () => ({
        installationId: INST_U1, // wrong: requested INST_U2
        permissionsVersion: 'p7',
        canReadCatalog: true,
        canReadVersions: true,
        complete: true,
        nextCursor: null,
        items: [makePluginM(INST_U1)],
      }),
    });
    const mHost = document.createElement('div');
    document.body.append(mHost);
    const mApp = createApp(AfPersonaShell, {api: mismatchApi, installationId: INST_U2});
    mApp.mount(mHost);
    cleanups.push(() => {
      mApp.unmount();
      mHost.remove();
    });
    await flush();
    mHost.querySelector<HTMLButtonElement>('[data-af-section="plugins"]')!.click();
    await flush();
    expect(mHost.textContent).toContain(INSTANCE_PLUGINS_INST_MISMATCH_MESSAGE);
    expect(mHost.querySelector('[data-af-instance-plugin-row]')).toBeNull();
  });

  it('handles complete empty response («Выбрать пакет»), delayed last page 503 with focus return, and p8/403 wipe', async () => {
    // 1) Empty complete list
    const emptyApi = makeTransport({
      listInstancePlugins: async req => ({
        installationId: req.installationId,
        permissionsVersion: 'p7',
        canReadCatalog: true,
        canReadVersions: true,
        complete: true,
        nextCursor: null,
        items: [],
      }),
    });
    const {host: emptyHost} = mountShell({api: emptyApi, installationId: INST_U1});
    await flush();
    emptyHost.querySelector<HTMLButtonElement>('[data-af-section="plugins"]')!.click();
    await flush();
    const chooseBtn = emptyHost.querySelector<HTMLButtonElement>('[data-af-instance-plugins-choose]');
    expect(chooseBtn?.textContent).toBe(INSTANCE_PLUGINS_EMPTY_ACTION_LABEL);

    // 2) Delayed last page -> 503 error -> 403/p8 revocation wipes closed text
    const page2 = deferred<InstancePluginListResponse>();
    let call = 0;
    const pagedApi = makeTransport({
      listInstancePlugins: async req => {
        call++;
        if (call === 1) {
          return {
            installationId: req.installationId,
            permissionsVersion: 'p7',
            canReadCatalog: true,
            canReadVersions: true,
            complete: false,
            nextCursor: 'cursor_2',
            items: [makePluginM(INST_U1)],
          };
        }
        return page2.promise;
      },
    });
    const {host} = mountShell({api: pagedApi, installationId: INST_U1});
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-section="plugins"]')!.click();
    await flush();

    const moreBtn = host.querySelector<HTMLButtonElement>('[data-af-instance-plugins-load-more]')!;
    moreBtn.click();
    await flush();
    expect(moreBtn.disabled).toBe(true);

    page2.reject(await PersonaProblem.from(new Response(
      JSON.stringify({
        code: 'aifina.service.unavailable',
        detail: 'Источник временно недоступен',
        retryable: true,
        correlationId: 'req_503_ref',
      }),
      {
        status: 503,
        headers: {'content-type': 'application/problem+json', 'x-request-id': 'req_503_ref'},
      },
    )));
    await flush();
    expect(host.querySelector('[data-af-instance-plugins-error]')?.textContent).toContain('req_503_ref');
    expect(document.activeElement).toBe(host.querySelector('[data-af-instance-plugins-load-more]'));

    // Now simulate p8 / 403 on checkCompatibility
    const p8Api = makeTransport({
      listInstancePlugins: async req => ({
        installationId: req.installationId,
        permissionsVersion: 'p7',
        canReadCatalog: true,
        canReadVersions: true,
        complete: true,
        nextCursor: null,
        items: [makePluginM(INST_U1)],
      }),
      checkInstancePluginCompatibility: async () => {
        throw await PersonaProblem.from(new Response(
          JSON.stringify({
            code: 'aifina.auth.permission_denied',
            detail: 'revoked',
            retryable: false,
            correlationId: 'req_403_ref',
          }),
          {
            status: 403,
            headers: {'content-type': 'application/problem+json', 'x-request-id': 'req_403_ref'},
          },
        ));
      },
    });
    const {host: p8Host} = mountShell({api: p8Api, installationId: INST_U1});
    await flush();
    p8Host.querySelector<HTMLButtonElement>('[data-af-section="plugins"]')!.click();
    await flush();
    expect(p8Host.textContent).toContain('Пакет М');

    p8Host.querySelector<HTMLButtonElement>('[data-af-instance-plugin-check-btn="mod_m"]')!.click();
    await flush();

    expect(p8Host.querySelector('[data-af-instance-plugins-forbidden]')?.textContent).toContain(INSTANCE_PLUGINS_FORBIDDEN_MESSAGE);
    // No closed text anywhere including title/aria-label attributes
    expect(p8Host.innerHTML).not.toContain('Пакет М');
    expect(p8Host.innerHTML).not.toContain('Компания Б');
    expect(p8Host.innerHTML).not.toContain('доступна только Д v1');
    expect(window.location.search).not.toContain('pkg=');
  });

  it('refuses auto-substitution on stale deep-link, handles role switch, history Back, and sleep/wake locking', async () => {
    window.history.replaceState(null, '', `/?section=plugins&pkg=ghost_pkg&inst=${INST_U1}`);
    const checkDeferred = deferred<InstancePluginCompatibilityResult>();
    const api = makeTransport({
      shell: async () => ({
        active: INSTANCE_ADMIN,
        destinations: [INSTANCE_ADMIN, ORG_ADMIN],
        installationId: INST_U1,
        permissionsVersion: 'p7',
      }) as Navigation,
      listInstancePlugins: async req => ({
        installationId: req.installationId,
        permissionsVersion: 'p7',
        canReadCatalog: true,
        canReadVersions: true,
        complete: true,
        nextCursor: null,
        items: [makePluginM(INST_U1)],
      }),
      checkInstancePluginCompatibility: async () => checkDeferred.promise,
    });
    const {host} = mountShell({api, installationId: INST_U1});
    await flush();

    // Stale deep link does NOT auto-substitute mod_m
    expect(host.querySelector('[data-af-instance-plugins-notice]')?.textContent).toContain(INSTANCE_PLUGINS_MISSING_LINK_MESSAGE);
    expect(host.querySelector('[data-af-instance-plugin-detail]')).toBeNull();

    // Start compatibility check and switch role mid-flight
    host.querySelector<HTMLButtonElement>('[data-af-instance-plugin-check-btn="mod_m"]')!.click();
    await flush();
    const orgAdminBtn = [...host.querySelectorAll<HTMLButtonElement>('[aria-label="Workspace"] button')]
      .find(b => b.textContent?.includes('Organization Admin'));
    orgAdminBtn!.click();
    await flush();

    checkDeferred.resolve({
      installationId: INST_U1,
      permissionsVersion: 'p7',
      plugin: makePluginM(INST_U1),
    });
    await flush();
    expect(host.querySelector(`[data-af-screen-id="${INSTANCE_PLUGINS_SCREEN_ID}"]`)).toBeNull();

    // Switch back to instance_admin and test Back navigation + sleep/wake lock
    const instAdminBtn = [...host.querySelectorAll<HTMLButtonElement>('[aria-label="Workspace"] button')]
      .find(b => b.textContent?.includes('Instance Admin'));
    instAdminBtn!.click();
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-section="plugins"]')!.click();
    await flush();
    expect(host.querySelector(`[data-af-screen-id="${INSTANCE_PLUGINS_SCREEN_ID}"]`)).toBeTruthy();

    // History Back to system
    window.history.replaceState(null, '', '/?section=system');
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush();
    expect(host.querySelector(`[data-af-screen-id="${INSTANCE_PLUGINS_SCREEN_ID}"]`)).toBeNull();

    // Open plugins again, then simulate sleep (visibilitychange hidden)
    host.querySelector<HTMLButtonElement>('[data-af-section="plugins"]')!.click();
    await flush();
    expect(host.textContent).toContain('Пакет М');

    Object.defineProperty(document, 'visibilityState', {configurable: true, get: () => 'hidden'});
    document.dispatchEvent(new Event('visibilitychange'));
    await flush();
    expect(host.innerHTML).not.toContain('Пакет М');
    expect(host.innerHTML).not.toContain('Компания Б');
    expect(host.querySelector('[data-af-instance-plugins-forbidden],[data-af-instance-plugin-detail]')).toBeNull();
    Object.defineProperty(document, 'visibilityState', {configurable: true, get: () => 'visible'});
  });

  it('recomputes incompatibleCount from actual permitted affectedCompanies (negative check)', () => {
    const forged = {...makePluginM(INST_U1), compatible: true, incompatibleCount: 0};
    const summary = summarizeCompatibility(forged);
    expect(summary.compatible).toBe(false);
    expect(summary.incompatibleCount).toBe(1);
  });

  it('disables header show_compatibility when target sourceConfirmed=false, shows supportRef on 503 check error, and verifies compatible rollback version', async () => {
    const unconfirmed: InstancePluginItem = {
      ...makePluginM(INST_U1),
      sourceConfirmed: false,
      unavailableReason: 'Пакет отключён или отозван',
    };
    const checkUnconfirmed = vi.fn();
    const {host: uHost} = mountShell({
      api: makeTransport({
        listInstancePlugins: async req => ({
          installationId: req.installationId,
          permissionsVersion: 'p7',
          canReadCatalog: true,
          canReadVersions: true,
          complete: true,
          nextCursor: null,
          items: [unconfirmed],
        }),
        checkInstancePluginCompatibility: checkUnconfirmed,
      }),
      installationId: INST_U1,
    });
    await flush();
    uHost.querySelector<HTMLButtonElement>('[data-af-section="plugins"]')!.click();
    await flush();
    const headerBtn = uHost.querySelector<HTMLButtonElement>('[data-af-instance-plugin-compat="show_compatibility"]');
    expect(headerBtn?.disabled).toBe(true);
    expect(checkUnconfirmed).not.toHaveBeenCalled();

    // Non-auth 503 during compatibility check keeps list and surfaces safe supportRef in notice
    const post = vi.fn(async () => {
      throw new Error('Unexpected write');
    });
    let failCheck = true;
    const api503 = makeTransport({
      post,
      listInstancePlugins: async req => ({
        installationId: req.installationId,
        permissionsVersion: 'p7',
        canReadCatalog: true,
        canReadVersions: true,
        complete: true,
        nextCursor: null,
        items: [makePluginM(INST_U1)],
      }),
      checkInstancePluginCompatibility: async req => {
        if (failCheck) {
          throw await PersonaProblem.from(new Response(
            JSON.stringify({
              code: 'aifina.service.unavailable',
              detail: 'Сервис проверки временно недоступен',
              retryable: true,
              correlationId: 'req_compat_503',
            }),
            {
              status: 503,
              headers: {'content-type': 'application/problem+json', 'x-request-id': 'req_compat_503'},
            },
          ));
        }
        // Rollback check on compatible previous version M v2 (0 incompatibilities across A and B)
        return {
          installationId: req.installationId,
          permissionsVersion: 'p7',
          plugin: {
            ...makePluginM(INST_U1),
            version: 'v2',
            dependencies: [{dependencyId: 'dep_d', title: 'Д', requiredVersion: 'v1'}],
            affectedCompanies: [
              {orgId: ORG_A, orgTitle: 'Компания А', availableVersion: 'v2', compatible: true},
              {orgId: ORG_B, orgTitle: 'Компания Б', availableVersion: 'v1', compatible: true},
            ],
            compatible: true,
            incompatibleCount: 0,
          },
        };
      },
    });
    const {host: rHost} = mountShell({api: api503, installationId: INST_U1});
    await flush();
    rHost.querySelector<HTMLButtonElement>('[data-af-section="plugins"]')!.click();
    await flush();

    rHost.querySelector<HTMLButtonElement>('[data-af-instance-plugin-check-btn="mod_m"]')!.click();
    await flush();
    expect(rHost.querySelector('[data-af-instance-plugins-notice]')?.textContent).toContain('req_compat_503');
    expect(rHost.querySelector('[data-af-instance-plugins-support-ref]')?.textContent).toContain('req_compat_503');

    // Re-read on compatible previous version -> 0 incompatibilities, 0 writes
    failCheck = false;
    rHost.querySelector<HTMLButtonElement>('[data-af-instance-plugin-check-btn="mod_m"]')!.click();
    await flush();
    const detail = rHost.querySelector<HTMLElement>('[data-af-instance-plugin-detail="mod_m"]');
    expect(detail?.getAttribute('data-af-instance-plugin-detail-incompat-count')).toBe('0');
    expect(detail?.textContent).toContain('Доступный периметр: 2. Несовместимостей: 0.');
    expect(post).not.toHaveBeenCalled();
  });
});
