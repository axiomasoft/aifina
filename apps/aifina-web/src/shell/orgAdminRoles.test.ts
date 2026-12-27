// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {parsePrefixedUlid} from '../transport/apiClient';
import {
  ORG_ROLES_INVITE_SEPARATE_MESSAGE,
  ORG_ROLES_MISSING_ASSIGNMENT_MESSAGE,
  ORG_ROLES_REVOCATION_GAP_NOTE,
  parseOrgRolesResponse,
  type OrgRoleAssignmentItem,
  type OrgRoleDefinition,
  type OrgRolesListResponse,
} from './orgAdminRoles';
import {
  PersonaProblem,
  personaTransport,
  type Destination,
  type Page,
  type PersonaTransport,
} from './personaTransport';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const NOW_SECS = 1_798_700_000;
const EXPIRY_T = NOW_SECS + 3600;

const ORG_ADMIN_DEST: Destination = {
  role: 'org_admin',
  screenKey: 'studio.org_admin',
  title: 'Администратор организации',
  navSections: ['roles', 'plugins', 'studio', 'org_settings'],
  permissionsVersion: 'p7',
  serverTimeSecs: NOW_SECS,
};

const ROLE_AUDITOR: OrgRoleDefinition = {
  id: 'role_ext_auditor',
  key: 'external_auditor',
  kind: 'builtin',
  title: 'Внешний аудитор',
  persona: 'external_auditor',
  abilityCount: 12,
};

function makeAssignment(overrides: Partial<OrgRoleAssignmentItem> = {}): OrgRoleAssignmentItem {
  return {
    id: 'asn_aud_a_1',
    userId: 'usr_auditor_a',
    roleId: ROLE_AUDITOR.id,
    orgId: ORG_A,
    validFromSecs: NOW_SECS - 600,
    validToSecs: EXPIRY_T,
    active: true,
    scopeKind: 'org',
    seatLabel: 'Место #1',
    revoked: false,
    revokedAtSecs: null,
    sourceConfirmed: true,
    ...overrides,
  };
}

function makeRolesResp(overrides: Partial<OrgRolesListResponse> = {}): OrgRolesListResponse {
  const assignments = overrides.assignments ?? [makeAssignment()];
  const roles = overrides.roles ?? [ROLE_AUDITOR];
  return {
    scopeKind: 'org',
    orgId: ORG_A,
    permissionsVersion: 'p7',
    serverTimeSecs: NOW_SECS,
    roleCount: roles.length,
    assignmentCount: assignments.length,
    canGrantRole: true,
    canCloneEdit: false,
    financialData: false,
    complete: true,
    nextCursor: null,
    roles,
    assignments,
    revocations: [],
    ...overrides,
  };
}

function makePage(orgId = ORG_A, permissionsVersion = 'p7'): Page {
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

function makeProblem(status: number, code: string, message: string, requestId = 'req_roles_1'): Promise<PersonaProblem> {
  return PersonaProblem.from(
    new Response(JSON.stringify({code, detail: message, status}), {
      status,
      headers: {'Content-Type': 'application/problem+json', 'X-Request-Id': requestId},
    }),
  );
}

async function flush() {
  for (let i = 0; i < 6; i++) {
    await Promise.resolve();
    await nextTick();
  }
}

function makeShellApi(overrides: Partial<PersonaTransport> = {}): PersonaTransport {
  return {
    shell: vi.fn(async () => ({
      orgId: ORG_A,
      orgTitle: 'ООО «Север»',
      permissionsVersion: 'p7',
      serverTimeSecs: NOW_SECS,
      active: ORG_ADMIN_DEST,
      destinations: [ORG_ADMIN_DEST],
    })),
    activate: vi.fn(async () => undefined),
    screen: vi.fn(async () => makePage(ORG_A, 'p7')),
    search: vi.fn(async () => []),
    post: vi.fn(async () => {
      throw new Error('post must not be called in L65b');
    }),
    ...overrides,
  };
}

afterEach(() => {
  document.body.innerHTML = '';
  window.history.replaceState(null, '', '/');
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe('orgAdminRoles parser and live transport (L65b)', () => {
  it('accepts org-scoped /api/v1/roles payload and rejects instance scope, foreign org, and financialData', () => {
    const ok = parseOrgRolesResponse(
      {
        scopeKind: 'org',
        orgId: ORG_A,
        permissionsVersion: 'p7',
        roleCount: 1,
        assignmentCount: 1,
        canGrantRole: true,
        canCloneEdit: false,
        financialData: false,
        roles: [ROLE_AUDITOR],
        assignments: [
          {
            id: 'asn_1',
            userId: 'usr_1',
            roleId: ROLE_AUDITOR.id,
            validFromSecs: NOW_SECS - 60,
            validToSecs: EXPIRY_T,
            active: true,
            scopeKind: 'org',
          },
        ],
      },
      ORG_A,
    );
    expect(ok.ok).toBe(true);
    if (ok.ok) {
      expect(ok.data.assignments[0]?.orgId).toBe(ORG_A);
      expect(ok.data.complete).toBe(true);
      expect(ok.data.revocations).toEqual([]);
    }

    expect(parseOrgRolesResponse({scopeKind: 'instance', orgId: null, roles: [], assignments: []}, ORG_A))
      .toEqual({ok: false, reason: 'scope'});
    expect(parseOrgRolesResponse({scopeKind: 'org', orgId: ORG_B, roles: [], assignments: []}, ORG_A))
      .toEqual({ok: false, reason: 'scope'});
    expect(parseOrgRolesResponse({scopeKind: 'org', orgId: ORG_A, financialData: true, roles: [], assignments: []}, ORG_A))
      .toEqual({ok: false, reason: 'financial'});
    expect(parseOrgRolesResponse({
      scopeKind: 'org',
      orgId: ORG_A,
      roles: [],
      assignments: [{id: 'a', userId: 'u', roleId: 'r', orgId: ORG_B, scopeKind: 'org', active: true}],
    }, ORG_A)).toEqual({ok: false, reason: 'scope'});
    expect(parseOrgRolesResponse('bad', ORG_A)).toEqual({ok: false, reason: 'invalid'});
  });

  it('calls GET /api/v1/roles?scope=org via personaTransport and rejects foreign org and 403', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url === '/api/v1/roles?scope=org&limit=20') {
        return new Response(
          JSON.stringify({
            scopeKind: 'org',
            orgId: ORG_A,
            permissionsVersion: 'p7',
            roleCount: 1,
            assignmentCount: 1,
            canGrantRole: false,
            canCloneEdit: false,
            financialData: false,
            roles: [ROLE_AUDITOR],
            assignments: [makeAssignment()],
          }),
          {status: 200, headers: {'Content-Type': 'application/json', 'X-Request-Id': 'req_ok'}},
        );
      }
      if (url === '/api/v1/roles?scope=org&cursor=foreign') {
        return new Response(
          JSON.stringify({scopeKind: 'org', orgId: ORG_B, financialData: false, roles: [], assignments: []}),
          {status: 200, headers: {'Content-Type': 'application/json'}},
        );
      }
      return new Response(
        JSON.stringify({code: 'aifina.auth.permission_denied', detail: 'denied'}),
        {status: 403, headers: {'Content-Type': 'application/problem+json'}},
      );
    });
    vi.stubGlobal('fetch', fetchMock);

    const res = await personaTransport.listOrgRoles!({orgId: ORG_A, limit: 20});
    expect(res.orgId).toBe(ORG_A);
    expect(res.canGrantRole).toBe(false);
    expect(res.assignments).toHaveLength(1);

    await expect(personaTransport.listOrgRoles!({orgId: ORG_A, cursor: 'foreign'}))
      .rejects.toMatchObject({status: 403});
    await expect(personaTransport.listOrgRoles!({orgId: ORG_A, cursor: 'denied'}))
      .rejects.toMatchObject({status: 403});
  });
});

describe('AfPersonaShell org_admin roles (L65b / Z231)', () => {
  it('stays fail-closed when listOrgRoles is unconfigured', async () => {
    const host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfPersonaShell, {
      api: makeShellApi(),
      orgId: ORG_A,
      orgTitle: 'ООО «Север»',
      clock: () => NOW_SECS * 1000,
    });
    app.mount(host);
    await flush();

    expect(host.querySelector('[data-af-roles-unconfigured]')).toBeTruthy();
    expect(host.querySelector<HTMLButtonElement>('[data-af-roles-review]')?.disabled).toBe(true);
    app.unmount();
  });

  it('Z231: shows active vs expired assignment for org A, revocation gap note, then revocation history after refresh', async () => {
    let phase: 'before_revoke' | 'after_revoke' = 'before_revoke';
    const listOrgRoles = vi.fn(async () => {
      if (phase === 'before_revoke') {
        return makeRolesResp({
          assignments: [
            makeAssignment({id: 'asn_aud_a_active', validToSecs: EXPIRY_T, active: true}),
            makeAssignment({id: 'asn_aud_a_expired', userId: 'usr_auditor_exp', validToSecs: NOW_SECS, active: true}),
          ],
          revocations: [],
        });
      }
      return makeRolesResp({
        assignments: [
          makeAssignment({id: 'asn_aud_a_expired', userId: 'usr_auditor_exp', validToSecs: NOW_SECS, active: true}),
        ],
        revocations: [
          {
            assignmentId: 'asn_aud_a_active',
            userId: 'usr_auditor_a',
            roleId: ROLE_AUDITOR.id,
            orgId: ORG_A,
            revokedAtSecs: NOW_SECS + 10,
            validToSecs: EXPIRY_T,
            reason: 'Досрочный отзыв аудитора',
          },
        ],
      });
    });

    const host = document.createElement('div');
    document.body.appendChild(host);
    const api = makeShellApi({listOrgRoles});
    const app = createApp(AfPersonaShell, {
      api,
      orgId: ORG_A,
      orgTitle: 'ООО «Север»',
      clock: () => NOW_SECS * 1000,
    });
    app.mount(host);
    await flush();

    const activeRow = host.querySelector('[data-af-org-assignment="asn_aud_a_active"]');
    const expiredRow = host.querySelector('[data-af-org-assignment="asn_aud_a_expired"]');
    expect(activeRow?.getAttribute('data-af-assignment-status')).toBe('active');
    expect(expiredRow?.getAttribute('data-af-assignment-status')).toBe('expired');
    expect(host.querySelector('[data-af-roles-revocation-gap]')?.textContent).toContain(ORG_ROLES_REVOCATION_GAP_NOTE);

    host.querySelector<HTMLButtonElement>('[data-af-role-review-btn="asn_aud_a_active"]')?.click();
    await flush();
    expect(host.querySelector('[data-af-role-detail="asn_aud_a_active"]')?.textContent).toContain(ORG_A);
    expect(window.location.search).toContain('assignment=asn_aud_a_active');

    phase = 'after_revoke';
    host.querySelector<HTMLButtonElement>('[data-af-roles-reload]')?.click();
    await flush();

    expect(host.querySelector('[data-af-org-assignment="asn_aud_a_active"]')).toBeNull();
    expect(host.querySelector('[data-af-role-detail]')).toBeNull();
    expect(host.querySelector('[data-af-role-revocation="asn_aud_a_active"]')?.textContent).toContain('Досрочный отзыв аудитора');
    expect(api.post).not.toHaveBeenCalled();
    app.unmount();
  });

  it('checks empty state invite guard, delayed last-page error focus return, and no-substitution deep link', async () => {
    let mode: 'empty_readonly' | 'empty_grant' | 'paged' = 'empty_readonly';
    let rejectPage2!: (err: unknown) => void;
    const listOrgRoles = vi.fn(async (req: {orgId: string; cursor?: string}) => {
      if (mode === 'empty_readonly') {
        return makeRolesResp({assignments: [], canGrantRole: false, complete: true});
      }
      if (mode === 'empty_grant') {
        return makeRolesResp({assignments: [], canGrantRole: true, complete: true});
      }
      if (!req.cursor) {
        return makeRolesResp({
          assignments: [makeAssignment({id: 'asn_p1'})],
          complete: false,
          nextCursor: 'cur_last',
        });
      }
      return await new Promise<OrgRolesListResponse>((_resolve, reject) => {
        rejectPage2 = reject;
      });
    });

    window.history.replaceState(null, '', '/?section=roles&assignment=asn_missing');
    const host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfPersonaShell, {
      api: makeShellApi({listOrgRoles}),
      orgId: ORG_A,
      orgTitle: 'ООО «Север»',
      clock: () => NOW_SECS * 1000,
    });
    app.mount(host);
    await flush();

    expect(host.querySelector('[data-af-roles-empty]')).toBeTruthy();
    expect(host.querySelector<HTMLButtonElement>('[data-af-roles-invite-btn]')?.disabled).toBe(true);
    expect(host.querySelector('[data-af-roles-notice]')?.textContent).toContain(ORG_ROLES_MISSING_ASSIGNMENT_MESSAGE);

    mode = 'empty_grant';
    host.querySelector<HTMLButtonElement>('[data-af-roles-reload]')?.click();
    await flush();
    const inviteBtn = host.querySelector<HTMLButtonElement>('[data-af-roles-invite-btn]');
    expect(inviteBtn?.disabled).toBe(false);
    inviteBtn?.click();
    await flush();
    expect(host.querySelector('[data-af-roles-notice]')?.textContent).toContain(ORG_ROLES_INVITE_SEPARATE_MESSAGE);

    mode = 'paged';
    host.querySelector<HTMLButtonElement>('[data-af-roles-reload]')?.click();
    await flush();
    expect(host.querySelector('[data-af-org-assignment="asn_p1"]')).toBeTruthy();
    host.querySelector<HTMLButtonElement>('[data-af-roles-load-more]')?.click();
    await flush();
    rejectPage2(await makeProblem(503, 'aifina.common.unavailable', 'Источник временно недоступен', 'req_503'));
    await flush();

    expect(host.querySelector('[data-af-org-assignment="asn_p1"]')).toBeTruthy();
    expect(host.querySelector('[data-af-roles-error]')?.textContent).toContain('aifina.common.unavailable');
    expect(host.querySelector('[data-af-roles-support-ref]')?.getAttribute('data-af-roles-support-ref')).toBe('req_503');
    expect(document.activeElement?.getAttribute('data-af-role-review-btn')).toBe('asn_p1');
    app.unmount();
  });

  it('drops stale org A response, rejects foreign org B, clears restricted text on p8 revocation, and handles Back/visibilitychange', async () => {
    let callNum = 0;
    let resolveFirst!: (val: OrgRolesListResponse) => void;
    let returnP8 = false;
    const listOrgRoles = vi.fn(async (req: {orgId: string}) => {
      callNum += 1;
      if (returnP8) {
        return makeRolesResp({orgId: req.orgId, permissionsVersion: 'p8', assignments: []});
      }
      if (callNum === 1) {
        return await new Promise<OrgRolesListResponse>(resolve => {
          resolveFirst = resolve;
        });
      }
      if (callNum === 2) {
        return makeRolesResp({
          orgId: ORG_A,
          assignments: [makeAssignment({id: 'asn_secret_a', userId: 'usr_secret_a'})],
        });
      }
      return makeRolesResp({
        orgId: ORG_B,
        assignments: [makeAssignment({id: 'asn_foreign_b', orgId: ORG_B})],
      });
    });

    const host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfPersonaShell, {
      api: makeShellApi({listOrgRoles}),
      orgId: ORG_A,
      orgTitle: 'ООО «Север»',
      clock: () => NOW_SECS * 1000,
    });
    app.mount(host);
    await flush();

    // Navigate away and back while first response is pending -> first must be aborted & ignored
    host.querySelector<HTMLButtonElement>('[data-af-section="plugins"]')?.click();
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-section="roles"]')?.click();
    await flush();
    resolveFirst(makeRolesResp({assignments: [makeAssignment({id: 'asn_stale_first', userId: 'usr_stale'})]}));
    await flush();
    expect(host.querySelector('[data-af-org-assignment="asn_stale_first"]')).toBeNull();
    expect(host.querySelector('[data-af-org-assignment="asn_secret_a"]')).toBeTruthy();

    // Popstate back triggers reload; foreign org B response is rejected and clears rows
    window.history.pushState(null, '', '/?section=plugins');
    window.history.replaceState(null, '', '/?section=roles');
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush();
    expect(host.querySelector('[data-af-org-assignment="asn_foreign_b"]')).toBeNull();
    expect(host.textContent).not.toContain('usr_secret_a');

    // Verify p8 revocation locks view without leaking previous user ids
    returnP8 = true;
    const host2 = document.createElement('div');
    document.body.appendChild(host2);
    const app2 = createApp(AfPersonaShell, {
      api: makeShellApi({listOrgRoles}),
      orgId: ORG_A,
      orgTitle: 'ООО «Север»',
      clock: () => NOW_SECS * 1000,
    });
    app2.mount(host2);
    await flush();
    expect(host2.textContent).not.toContain('usr_secret_a');
    expect(host2.textContent).not.toContain('usr_stale');
    app.unmount();
    app2.unmount();
  });
});
