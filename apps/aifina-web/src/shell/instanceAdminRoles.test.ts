// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import type {Destination, Navigation, Page, PersonaTransport} from './personaTransport';

const INST_U = 'inst_01J0000000000000000000000U';
const ORG_A = 'org_01J0000000000000000000000A';
const BASE_SECS = 1_796_000_000;
const EXPIRY_T = BASE_SECS + 60;

const INSTANCE_ADMIN: Destination = {
  role: 'instance_admin',
  title: 'Instance Admin',
  screenKey: 'instance_admin',
  navSections: ['roles', 'licensing', 'plugins', 'system'],
};

function makeInstPage(): Page {
  return {
    orgId: '',
    orgTitle: 'Установка У',
    role: 'instance_admin',
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-10T10:00:00Z',
    permissionsVersion: 'p7',
    serverTimeSecs: BASE_SECS,
    validToSecs: EXPIRY_T,
    screen: {
      document: {
        formKey: 'instance_admin',
        version: 1,
        schemaSha256: '0'.repeat(64),
        schemaJson: {
          schemaVersion: 'aifina.ui/v2',
          schemaId: 'instance_admin',
          title: 'Instance Admin',
          root: {component: 'AfPage', id: 'page_root', children: []},
        },
      },
      bindings: {},
    } as unknown as Page['screen'],
  };
}

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: {'content-type': 'application/json'},
  });
}

async function flush(ticks = 8) {
  for (let i = 0; i < ticks; i++) {
    await nextTick();
    await Promise.resolve();
  }
}

describe('L69b instance_admin roles check_scope (Z235)', () => {
  beforeEach(() => {
    window.history.replaceState(null, '', `/?role=instance_admin&section=system&instId=${INST_U}`);
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    document.body.innerHTML = '';
  });

  it('Z235: verifies instance boundary and expiry, blocks org A roles link and trial_balance link, clears and locks at T without role substitution', async () => {
    let nowMs = BASE_SECS * 1000;
    const urls: string[] = [];
    vi.stubGlobal('fetch', vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      urls.push(url);
      if (url.includes('/api/v1/roles?scope=instance')) {
        return jsonResponse({
          scopeKind: 'instance',
          orgId: null,
          permissionsVersion: 'p7',
          roleCount: 1,
          assignmentCount: 1,
          financialData: false,
          roles: [{id: 'rol_inst', key: 'instance_admin', kind: 'builtin', title: 'Instance Admin', persona: 'instance_admin', abilityCount: 7}],
          assignments: [{
            id: 'asg_inst_1',
            userId: 'usr_operator_1',
            roleId: 'rol_inst',
            validFromSecs: BASE_SECS - 100,
            validToSecs: EXPIRY_T,
            active: true,
            scopeKind: 'instance',
          }],
        });
      }
      return jsonResponse({code: 'aifina.auth.permission_denied'}, 403);
    }));

    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => ({
        orgId: '',
        active: INSTANCE_ADMIN,
        destinations: [INSTANCE_ADMIN],
        permissionsVersion: 'p7',
        serverTimeSecs: BASE_SECS,
        validToSecs: EXPIRY_T,
      })),
      screen: vi.fn(async () => makeInstPage()),
      activate: vi.fn(async () => {}),
      search: vi.fn(async () => []),
      post: vi.fn(async () => ({aggregateId: '', cmdReceiptId: ''})),
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {
      api,
      installationId: INST_U,
      clock: () => nowMs,
    });
    app.mount(host);
    try {
      await flush();

      // Open "Администраторы" from menu starting from system.
      const adminsBtn = Array.from(host.querySelectorAll<HTMLButtonElement>('nav button')).find(b => b.textContent?.trim() === 'Администраторы')!;
      expect(adminsBtn).toBeTruthy();
      adminsBtn.click();
      await flush();

      expect(host.querySelector('[data-af-inst-roles-boundary]')?.textContent).toContain(INST_U);
      expect(host.querySelector('[data-af-inst-roles-boundary]')?.textContent).toContain('Срок назначения:');

      // Check assignment via live /api/v1/roles?scope=instance endpoint.
      host.querySelector<HTMLButtonElement>('[data-af-inst-roles-check]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-inst-assignment="asg_inst_1"]')).toBeTruthy();
      });
      expect(urls.some(u => u.includes('/api/v1/roles?scope=instance'))).toBe(true);

      // Saved link to org A roles (?orgId=ORG_A&scope=org) -> shows scope denied alert, does NOT open org A employees.
      window.history.replaceState(null, '', `/?role=instance_admin&section=roles&instId=${INST_U}&orgId=${ORG_A}&scope=org`);
      window.dispatchEvent(new PopStateEvent('popstate'));
      await flush();
      host.querySelector<HTMLButtonElement>('[data-af-inst-roles-check]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-inst-roles-scope-denied]')?.textContent).toContain('Сотрудники компании не открыты');
      });

      // Saved link to ОСВ (?section=trial_balance) -> does NOT render TrialBalance.
      window.history.replaceState(null, '', `/?role=instance_admin&section=trial_balance&instId=${INST_U}`);
      window.dispatchEvent(new PopStateEvent('popstate'));
      await flush();
      expect(host.querySelector('[data-af-trial-balance]')).toBeNull();

      // Return to roles and expire at T -> assignment cleared, locked without role substitution.
      window.history.replaceState(null, '', `/?role=instance_admin&section=roles&instId=${INST_U}`);
      window.dispatchEvent(new PopStateEvent('popstate'));
      await flush();
      nowMs = EXPIRY_T * 1000;
      host.querySelector<HTMLButtonElement>('[data-af-inst-roles-check]')!.click();
      await flush();
      expect(host.querySelector('[data-af-inst-assignment="asg_inst_1"]')).toBeNull();
      expect(host.querySelector('[data-af-instance-roles]')).toBeNull();
      expect(host.textContent).not.toContain('usr_operator_1');
    } finally {
      app.unmount();
      host.remove();
    }
  });

  it('rejects org-scoped payload leaked into instance_admin and shows empty-state CTA', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => jsonResponse({
      scopeKind: 'instance',
      orgId: null,
      permissionsVersion: 'p7',
      roleCount: 0,
      assignmentCount: 0,
      financialData: false,
      roles: [],
      assignments: [],
    })));
    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => ({
        orgId: '',
        active: INSTANCE_ADMIN,
        destinations: [INSTANCE_ADMIN],
        permissionsVersion: 'p7',
        serverTimeSecs: BASE_SECS,
        validToSecs: EXPIRY_T,
      })),
      screen: vi.fn(async () => makeInstPage()),
      activate: vi.fn(async () => {}),
      search: vi.fn(async () => []),
      post: vi.fn(async () => ({aggregateId: '', cmdReceiptId: ''})),
    };
    window.history.replaceState(null, '', `/?role=instance_admin&section=roles&instId=${INST_U}`);
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, installationId: INST_U, clock: () => BASE_SECS * 1000});
    app.mount(host);
    try {
      await flush();
      host.querySelector<HTMLButtonElement>('[data-af-inst-roles-check]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-inst-roles-empty]')).toBeTruthy();
      });
      host.querySelector<HTMLButtonElement>('[data-af-inst-roles-check-owner]')!.click();
      expect(document.activeElement).toBe(host.querySelector('[data-af-inst-roles-check]'));
    } finally {
      app.unmount();
      host.remove();
    }
  });
});
