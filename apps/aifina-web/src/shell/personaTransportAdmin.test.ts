// @vitest-environment happy-dom
import {afterEach, describe, expect, it, vi} from 'vitest';
import {personaTransport, PersonaProblem} from './personaTransport';
import {isIsolatedSandboxTarget} from './orgAdminStudio';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const ORG_SB = 'sbx_01J00000000000000000000001';

function jsonResponse(body: unknown, status = 200, contentType = 'application/json; charset=utf-8'): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: {'Content-Type': contentType, 'X-Request-Id': 'req_test_admin'},
  });
}

describe('personaTransport live admin endpoints (L66b / L67b)', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('calls GET /api/v1/plugins and /api/v1/plugins/{moduleId} and rejects foreign org', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.startsWith('/api/v1/plugins?')) {
        expect(url).toContain('scope=org');
        expect(url).toContain('limit=20');
        return jsonResponse({
          orgId: ORG_A,
          scopeKind: 'org',
          permissionsVersion: 'p7',
          canReadCatalog: true,
          canEnableOrg: true,
          complete: true,
          nextCursor: null,
          financialData: false,
          items: [
            {
              moduleId: 'mod_m',
              version: 'v3',
              generation: 3,
              title: 'Модуль М',
              origin: 'Каталог RegHub · vnd_1 · rel_1',
              mode: 'ACTIVE',
              requiredAbilities: ['doc.primary.read', 'plugin.org.enable'],
              compatible: true,
              compatibilityNote: '',
              unavailableReason: '',
              orgId: ORG_A,
              links: [{id: 'lnk_1', entity: 'mod_m.record'}],
              sourceConfirmed: true,
            },
          ],
        });
      }
      if (url.startsWith('/api/v1/plugins/mod_m')) {
        return jsonResponse({
          orgId: ORG_A,
          permissionsVersion: 'p7',
          financialData: false,
          module: {
            moduleId: 'mod_m',
            version: 'v3',
            generation: 4,
            title: 'Модуль М',
            origin: 'Каталог RegHub · vnd_1 · rel_1',
            mode: 'DISABLED',
            requiredAbilities: ['doc.primary.read', 'plugin.org.enable'],
            compatible: true,
            compatibilityNote: '',
            unavailableReason: 'Модуль отключён или отозван',
            orgId: ORG_A,
            links: [],
            sourceConfirmed: true,
          },
        });
      }
      if (url.startsWith('/api/v1/plugins/mod_foreign')) {
        return jsonResponse({
          orgId: ORG_B,
          permissionsVersion: 'p7',
          module: {
            moduleId: 'mod_foreign',
            version: 'v1',
            generation: 1,
            title: 'Чужой модуль',
            origin: 'Каталог RegHub',
            mode: 'ACTIVE',
            requiredAbilities: [],
            compatible: true,
            compatibilityNote: '',
            unavailableReason: '',
            orgId: ORG_B,
            links: [],
            sourceConfirmed: true,
          },
        });
      }
      return jsonResponse({code: 'aifina.auth.permission_denied', detail: 'denied'}, 403, 'application/problem+json');
    });
    vi.stubGlobal('fetch', fetchMock);

    const list = await personaTransport.listOrgPlugins!({orgId: ORG_A, limit: 20});
    expect(list.orgId).toBe(ORG_A);
    expect(list.canReadCatalog).toBe(true);
    expect(list.items).toHaveLength(1);
    expect(list.items[0]?.moduleId).toBe('mod_m');

    const review = await personaTransport.reviewOrgPlugin!({orgId: ORG_A, moduleId: 'mod_m', version: 'v3'});
    expect(review.module.mode).toBe('DISABLED');
    expect(review.module.unavailableReason).toContain('отключён');

    await expect(
      personaTransport.reviewOrgPlugin!({orgId: ORG_A, moduleId: 'mod_foreign'}),
    ).rejects.toBeInstanceOf(PersonaProblem);

    await expect(
      personaTransport.reviewOrgPlugin!({orgId: ORG_A, moduleId: 'mod_denied'}),
    ).rejects.toMatchObject({status: 403});
  });

  it('calls GET /api/v1/studio/sandboxes and rejects production target or foreign org', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url === '/api/v1/studio/sandboxes?limit=10') {
        return jsonResponse({
          orgId: ORG_A,
          permissionsVersion: 'p7',
          canReadStudio: true,
          canEditSandbox: true,
          canPublishProd: true,
          canChooseSample: true,
          complete: true,
          nextCursor: null,
          items: [
            {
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
            },
            {
              projectId: 'prod_only',
              title: 'Рабочее решение',
              version: 'v1',
              sandboxOrgId: '',
              isSandbox: false,
              mode: 'READ_ONLY',
              published: true,
              unavailableReason: 'Опубликованное решение рабочей базы; открытие песочницы недоступно',
              orgId: ORG_A,
              sourceConfirmed: true,
            },
          ],
        });
      }
      if (url === '/api/v1/studio/sandboxes/proj_p?version=v4') {
        return jsonResponse({
          orgId: ORG_A,
          permissionsVersion: 'p7',
          sampleFallbackAllowed: true,
          sandbox: {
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
          },
        });
      }
      if (url.startsWith('/api/v1/studio/sandboxes/prod_only')) {
        return jsonResponse(
          {code: 'aifina.studio.production_target_refused', detail: 'production target refused'},
          403,
          'application/problem+json',
        );
      }
      if (url.startsWith('/api/v1/studio/sandboxes/foreign')) {
        return jsonResponse({
          orgId: ORG_B,
          sandbox: {
            projectId: 'foreign',
            title: 'Foreign',
            version: 'v1',
            sandboxOrgId: 'sbx_b',
            isSandbox: true,
            mode: 'ACTIVE',
            published: false,
            unavailableReason: '',
            orgId: ORG_B,
            sourceConfirmed: true,
          },
        });
      }
      return jsonResponse({code: 'not_found'}, 404, 'application/problem+json');
    });
    vi.stubGlobal('fetch', fetchMock);

    const list = await personaTransport.listOrgSandboxes!({orgId: ORG_A, limit: 10});
    expect(list.items).toHaveLength(2);
    expect(isIsolatedSandboxTarget(list.items[0], ORG_A)).toBe(true);
    expect(isIsolatedSandboxTarget(list.items[1], ORG_A)).toBe(false);

    const opened = await personaTransport.openOrgSandbox!({orgId: ORG_A, projectId: 'proj_p', version: 'v4'});
    expect(opened.sandbox.sandboxOrgId).toBe(ORG_SB);
    expect(opened.sandbox.sandboxOrgId).not.toBe(ORG_A);

    await expect(
      personaTransport.openOrgSandbox!({orgId: ORG_A, projectId: 'prod_only'}),
    ).rejects.toMatchObject({status: 403});

    await expect(
      personaTransport.openOrgSandbox!({orgId: ORG_A, projectId: 'foreign'}),
    ).rejects.toMatchObject({status: 403});
  });

  it('calls GET /api/v1/plugins?scope=instance and /compatibility, recomputes incompatibleCount, and rejects foreign installationId', async () => {
    const INST_U1 = 'inst_01J00000000000000000000001';
    const INST_U2 = 'inst_01J00000000000000000000002';
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.startsWith('/api/v1/plugins?')) {
        expect(url).toContain('scope=instance');
        expect(url).toContain(`installationId=${INST_U1}`);
        return jsonResponse({
          installationId: INST_U1,
          orgId: ORG_A,
          scopeKind: 'instance',
          permissionsVersion: 'p7',
          canReadCatalog: true,
          canReadVersions: true,
          canEnableOrg: false,
          complete: true,
          nextCursor: null,
          financialData: false,
          items: [
            {
              moduleId: 'mod_m',
              version: 'v3',
              generation: 3,
              title: 'Пакет М',
              installationId: INST_U1,
              sourceConfirmed: true,
              unavailableReason: '',
              dependencies: [{dependencyId: 'dep_d', title: 'Д', requiredVersion: 'v2'}],
              affectedCompanies: [
                {orgId: ORG_A, orgTitle: 'Компания А', availableVersion: 'v2', compatible: true},
                {orgId: ORG_B, orgTitle: 'Компания Б', availableVersion: 'v1', compatible: false, reason: 'доступна только Д v1 вместо v2'},
              ],
              // Intentionally forged incompatibleCount=0; parser must recompute to 1.
              compatible: true,
              incompatibleCount: 0,
            },
          ],
        });
      }
      if (url === `/api/v1/plugins/mod_m/compatibility?installationId=${INST_U1}&version=v2`) {
        return jsonResponse({
          installationId: INST_U1,
          orgId: ORG_A,
          permissionsVersion: 'p7',
          financialData: false,
          plugin: {
            moduleId: 'mod_m',
            version: 'v2',
            generation: 3,
            title: 'Пакет М',
            installationId: INST_U1,
            sourceConfirmed: true,
            unavailableReason: '',
            dependencies: [{dependencyId: 'dep_d', title: 'Д', requiredVersion: 'v1'}],
            affectedCompanies: [
              {orgId: ORG_A, orgTitle: 'Компания А', availableVersion: 'v2', compatible: true},
              {orgId: ORG_B, orgTitle: 'Компания Б', availableVersion: 'v1', compatible: true},
            ],
            compatible: true,
            incompatibleCount: 0,
          },
        });
      }
      if (url.startsWith('/api/v1/plugins/mod_foreign/compatibility')) {
        return jsonResponse({
          installationId: INST_U2,
          orgId: ORG_A,
          plugin: {
            moduleId: 'mod_foreign',
            version: 'v1',
            generation: 1,
            title: 'Foreign',
            installationId: INST_U2,
            sourceConfirmed: true,
            unavailableReason: '',
            dependencies: [],
            affectedCompanies: [],
            compatible: true,
            incompatibleCount: 0,
          },
        });
      }
      return jsonResponse({code: 'aifina.auth.permission_denied', detail: 'denied'}, 403, 'application/problem+json');
    });
    vi.stubGlobal('fetch', fetchMock);

    const list = await personaTransport.listInstancePlugins!({installationId: INST_U1, limit: 20});
    expect(list.installationId).toBe(INST_U1);
    expect(list.canReadCatalog).toBe(true);
    expect(list.canReadVersions).toBe(true);
    expect(list.items).toHaveLength(1);
    expect(list.items[0]?.compatible).toBe(false);
    expect(list.items[0]?.incompatibleCount).toBe(1);

    const rollback = await personaTransport.checkInstancePluginCompatibility!({
      installationId: INST_U1,
      moduleId: 'mod_m',
      version: 'v2',
    });
    expect(rollback.plugin.compatible).toBe(true);
    expect(rollback.plugin.incompatibleCount).toBe(0);

    await expect(
      personaTransport.checkInstancePluginCompatibility!({
        installationId: INST_U1,
        moduleId: 'mod_foreign',
      }),
    ).rejects.toMatchObject({status: 403});

    await expect(
      personaTransport.checkInstancePluginCompatibility!({
        installationId: INST_U1,
        moduleId: 'mod_denied',
      }),
    ).rejects.toMatchObject({status: 403});
  });
});
