// @vitest-environment happy-dom
import {createApp, h, nextTick} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {ContributionRegistry} from '../extensions/ContributionRegistry';
import {parsePrefixedUlid} from '../transport/apiClient';
import {
  ORG_STUDIO_FORBIDDEN_MESSAGE,
  ORG_STUDIO_PROD_REFUSED_MESSAGE,
  ORG_STUDIO_REVOKED_MESSAGE,
  ORG_STUDIO_SCREEN_ID,
  ORG_STUDIO_SOURCE_UNCONFIGURED_MESSAGE,
  isIsolatedSandboxTarget,
  parseOrgStudioSandbox,
  type OrgStudioListRequest,
  type OrgStudioListResponse,
  type OrgStudioOpenResult,
  type OrgStudioSandboxItem,
} from './orgAdminStudio';
import {
  PersonaProblem,
  type Destination,
  type Navigation,
  type Page,
  type PersonaTransport,
} from './personaTransport';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_SB = 'org_01J00000000000000000000099';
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
    orgTitle: 'ООО «Север»',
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
              {id: 'studio', component: 'AfSection', label: 'Разработка'},
            ],
          },
        },
      },
    },
  };
}

function makeSandboxP(overrides: Partial<OrgStudioSandboxItem> = {}): OrgStudioSandboxItem {
  return {
    projectId: 'proj_p',
    title: 'Проект П',
    version: 'v4',
    sandboxOrgId: ORG_SB,
    isSandbox: true,
    mode: 'ACTIVE',
    published: false,
    unavailableReason: '',
    orgId: ORG_A,
    sourceConfirmed: true,
    ...overrides,
  };
}

let activeApps: Array<{unmount: () => void}> = [];

function mountShell(api: PersonaTransport, onAction = vi.fn(), orgId = ORG_A) {
  const host = document.createElement('div');
  document.body.appendChild(host);
  const registry = new ContributionRegistry();
  let exposed: {revokeOrgSandbox: (projectId: string) => void} | null = null;
  const app = createApp({
    setup() {
      return () =>
        h(AfPersonaShell, {
          api,
          registry,
          orgId,
          orgTitle: 'ООО «Север»',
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
  return {host, onAction, getExposed: () => exposed};
}

afterEach(() => {
  for (const a of activeApps) a.unmount();
  activeApps = [];
  window.history.replaceState({}, '', '/');
  document.body.innerHTML = '';
});

describe('org_admin studio sandbox view (L67b / Z233)', () => {
  it('opens isolated sandbox proj_p v4 from roles menu, handles cross-tab revoke + sample choice, and refuses prod link (Z233)', async () => {
    // Labeled test substitution: live backend sandbox list route is absent; stub simulates verified response.
    const sbP = makeSandboxP();
    const listOrgSandboxes = vi.fn(async (req: OrgStudioListRequest): Promise<OrgStudioListResponse> => ({
      orgId: req.orgId,
      permissionsVersion: 'p7',
      canReadStudio: true,
      canEditSandbox: false,
      canPublishProd: false,
      canChooseSample: true,
      complete: true,
      nextCursor: null,
      items: [sbP],
    }));
    const openOrgSandbox = vi.fn(async (req: {orgId: string; projectId: string}): Promise<OrgStudioOpenResult> => {
      if (req.projectId === 'proj_prod') {
        return {
          orgId: req.orgId,
          permissionsVersion: 'p7',
          sandbox: makeSandboxP({projectId: 'proj_prod', title: 'Рабочая база', sandboxOrgId: ORG_A, isSandbox: false}),
        };
      }
      return {orgId: req.orgId, permissionsVersion: 'p7', sandbox: sbP};
    });
    const post = vi.fn(async () => {
      throw new Error('unexpected write');
    });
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
      post,
      listOrgSandboxes,
      openOrgSandbox,
    };

    const {host, getExposed} = mountShell(api);
    await flush();

    // Navigate from `roles` to `studio`.
    host.querySelector<HTMLButtonElement>('[data-af-section="studio"]')?.click();
    await flush();

    expect(host.querySelector(`[data-af-screen-id="${ORG_STUDIO_SCREEN_ID}"]`)).not.toBeNull();
    expect(host.querySelector('[data-af-studio-env="proj_p"]')?.textContent).toContain(ORG_SB);

    // Open sandbox P v4 -> shows isolated org ID and read-only guard.
    host.querySelector<HTMLButtonElement>('[data-af-studio-open-btn="proj_p"]')?.click();
    await flush();
    expect(openOrgSandbox).toHaveBeenCalledTimes(1);
    expect(host.querySelector('[data-af-studio-opened-env]')?.textContent).toContain(ORG_SB);
    expect(host.querySelector('[data-af-studio-opened-rights]')?.textContent).toContain('Правка: закрыта');
    expect(host.querySelector('[data-af-studio-opened-rights]')?.textContent).toContain('Публикация: закрыта');
    expect(window.location.search).toContain('sandbox=proj_p');

    // Cross-tab revocation removes closed sandbox data and offers sample choice by right.
    getExposed()?.revokeOrgSandbox('proj_p');
    await flush();
    expect(host.querySelector('[data-af-studio-opened="proj_p"]')).toBeNull();
    expect(host.querySelector('[data-af-studio-row="proj_p"]')).toBeNull();
    expect(host.querySelector('[data-af-studio-notice]')?.textContent).toContain(ORG_STUDIO_REVOKED_MESSAGE);
    expect(host.querySelector('[data-af-studio-revoked-sample]')).not.toBeNull();
    expect(window.location.search).not.toContain('sandbox=proj_p');

    // Repeat with stale link pointing to working company ORG_A: refused cleanly!
    window.history.replaceState({}, '', `/?role=org_admin&section=studio&sandbox=${ORG_A}`);
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush();
    expect(host.querySelector('[data-af-studio-opened]')).toBeNull();
    expect(host.querySelector('[data-af-studio-notice]')?.textContent).toContain(ORG_STUDIO_PROD_REFUSED_MESSAGE);
    expect(post).not.toHaveBeenCalled();
  });

  it('keeps open_sandbox closed when source is not configured', async () => {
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
    host.querySelector<HTMLButtonElement>('[data-af-section="studio"]')?.click();
    await flush();

    expect(host.querySelector('[data-af-studio-unconfigured]')?.textContent).toContain(ORG_STUDIO_SOURCE_UNCONFIGURED_MESSAGE);
    expect(host.querySelector<HTMLButtonElement>('[data-af-studio-open="open_sandbox"]')?.disabled).toBe(true);
  });

  it('handles empty complete list, delayed last page 503 + retry, and back/forward history', async () => {
    const page2 = deferred<OrgStudioListResponse>();
    let callIdx = 0;
    const listOrgSandboxes = vi.fn(async (req: OrgStudioListRequest): Promise<OrgStudioListResponse> => {
      callIdx++;
      if (callIdx === 1) {
        return {
          orgId: req.orgId,
          permissionsVersion: 'p7',
          canReadStudio: true,
          canEditSandbox: false,
          canPublishProd: false,
          canChooseSample: true,
          complete: true,
          nextCursor: null,
          items: [],
        };
      }
      if (!req.cursor) {
        return {
          orgId: req.orgId,
          permissionsVersion: 'p7',
          canReadStudio: true,
          canEditSandbox: false,
          canPublishProd: false,
          canChooseSample: true,
          complete: false,
          nextCursor: 'cur_sb_2',
          items: [makeSandboxP()],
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
      listOrgSandboxes,
    };

    const {host} = mountShell(api);
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-section="studio"]')?.click();
    await flush();

    const sampleBtn = host.querySelector<HTMLButtonElement>('[data-af-studio-choose-sample]');
    expect(sampleBtn?.textContent).toBe('Выбрать образец');
    sampleBtn!.click();
    await flush();

    expect(host.querySelector('[data-af-studio-row="proj_p"]')).not.toBeNull();
    host.querySelector<HTMLButtonElement>('[data-af-studio-load-more]')?.click();
    await flush(2);
    expect(host.querySelector('[data-af-studio-load-more]')?.textContent).toContain('Загрузка следующей страницы');

    page2.reject(await PersonaProblem.from(new Response(
      JSON.stringify({code: 'aifina.infra.upstream_unavailable', retryable: true, correlationId: 'req_sb_503'}),
      {status: 503, headers: {'content-type': 'application/problem+json', 'x-request-id': 'req_sb_503'}},
    )));
    await flush();
    expect(host.querySelector('[data-af-studio-error]')?.textContent).toContain('req_sb_503');
    expect(host.querySelector('[data-af-studio-row="proj_p"]')).not.toBeNull();

    // Closing opened sandbox returns focus to initiator button.
    host.querySelector<HTMLButtonElement>('[data-af-studio-open-btn="proj_p"]')?.click();
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-studio-close]')?.click();
    await flush();
    expect(document.activeElement).toBe(host.querySelector('[data-af-studio-open-btn="proj_p"]'));

    // Back to roles via history.
    window.history.replaceState({}, '', '/?role=org_admin&section=roles');
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush();
    expect(host.querySelector(`[data-af-screen-id="${ORG_STUDIO_SCREEN_ID}"]`)).toBeNull();
  });

  it('rejects foreign org B data and hides revoked p8 details on stale link + sleep/wake', async () => {
    window.history.replaceState({}, '', '/?role=org_admin&section=studio&sandbox=proj_secret');
    let deny = true;
    const listOrgSandboxes = vi.fn(async (): Promise<OrgStudioListResponse> => {
      if (deny) {
        return {
          orgId: ORG_A,
          permissionsVersion: 'p8',
          canReadStudio: false,
          canEditSandbox: false,
          canPublishProd: false,
          canChooseSample: false,
          complete: true,
          nextCursor: null,
          items: [makeSandboxP({projectId: 'proj_secret', title: 'СЕКРЕТНАЯ ПЕСОЧНИЦА'})],
        };
      }
      return {
        orgId: ORG_B,
        permissionsVersion: 'p8',
        canReadStudio: true,
        canEditSandbox: false,
        canPublishProd: false,
        canChooseSample: false,
        complete: true,
        nextCursor: null,
        items: [makeSandboxP({projectId: 'proj_b', orgId: ORG_B, title: 'ЧУЖОЙ ПРОЕКТ Б'})],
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
      listOrgSandboxes,
    };

    const {host} = mountShell(api);
    await flush();

    expect(host.querySelector('[data-af-studio-forbidden]')?.textContent).toContain(ORG_STUDIO_FORBIDDEN_MESSAGE);
    expect(host.innerHTML).not.toContain('СЕКРЕТНАЯ ПЕСОЧНИЦА');

    deny = false;
    host.querySelector<HTMLButtonElement>('[data-af-studio-reload]')?.click();
    await flush();
    expect(host.querySelector('[data-af-error-banner]')?.textContent).toContain('Контекст компании не совпадает');
    expect(host.textContent).not.toContain('ЧУЖОЙ ПРОЕКТ Б');

    Object.defineProperty(document, 'visibilityState', {configurable: true, value: 'hidden'});
    document.dispatchEvent(new Event('visibilitychange'));
    await flush();
    expect(host.querySelector(`[data-af-screen-id="${ORG_STUDIO_SCREEN_ID}"]`)).toBeNull();
    Object.defineProperty(document, 'visibilityState', {configurable: true, value: 'visible'});
  });

  it('validates isolation predicate and sandbox parser', () => {
    expect(isIsolatedSandboxTarget(makeSandboxP(), ORG_A)).toBe(true);
    expect(isIsolatedSandboxTarget(makeSandboxP({sandboxOrgId: ORG_A}), ORG_A)).toBe(false);
    expect(isIsolatedSandboxTarget(makeSandboxP({isSandbox: false}), ORG_A)).toBe(false);
    expect(isIsolatedSandboxTarget(makeSandboxP({mode: 'REVOKED'}), ORG_A)).toBe(false);
    expect(parseOrgStudioSandbox({projectId: '../bad'}, ORG_A)).toBeNull();
  });
});
