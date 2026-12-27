// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {parsePrefixedUlid} from '../transport/apiClient';
import {
  INSTANCE_SYSTEM_FIELD_GAP_NOTE,
  INSTANCE_SYSTEM_MISSING_SERVICE_MESSAGE,
  INSTANCE_SYSTEM_UNKNOWN_MESSAGE,
  parseSystemSnapshotFromProbes,
  type InstanceSystemSnapshot,
} from './instanceAdminSystem';
import {
  PersonaProblem,
  personaTransport,
  type Destination,
  type Page,
  type PersonaTransport,
} from './personaTransport';

const ORG_A = 'org_01J00000000000000000000001';
const INST_U1 = 'inst_01J00000000000000000000001';
const INST_U2 = 'inst_01J00000000000000000000002';
const NOW_SECS = 1_798_700_000;
const BACKUP_UTC = '2026-12-28T08:00:00Z';
const CHECKED_UTC = '2026-12-28T08:40:00Z';

const INST_ADMIN_DEST: Destination = {
  role: 'instance_admin',
  screenKey: 'studio.instance_admin',
  title: 'Администратор установки',
  navSections: ['system', 'licensing', 'roles', 'plugins'],
  permissionsVersion: 'p7',
  serverTimeSecs: NOW_SECS,
  installId: INST_U1,
};

function makePage(orgId = ORG_A): Page {
  return {
    orgId,
    orgTitle: 'Установка У',
    role: 'instance_admin',
    permissionsVersion: 'p7',
    period: '2026-12-01 — 2026-12-31',
    freshness: CHECKED_UTC,
    screen: {
      bindings: {},
      document: {
        schemaJson: {
          schemaVersion: 'aifina.ui/v2',
          schemaId: 'instance_admin',
          entityRef: 'installation',
          revisionId: parsePrefixedUlid('cst_00000000000000000000000001'),
          title: 'Администратор установки',
          brandOklch: ['0', '0', '0'],
          root: {
            id: 'page_root',
            component: 'AfPage',
            children: [
              {id: 'system', component: 'AfSection', label: 'Состояние системы'},
              {id: 'licensing', component: 'AfSection', label: 'Лицензии и места'},
            ],
          },
        },
      },
    },
  };
}

function makeSnap(overrides: Partial<InstanceSystemSnapshot> = {}): InstanceSystemSnapshot {
  return {
    installationId: INST_U1,
    permissionsVersion: 'p7',
    canReadNodeStatus: true,
    nodeVersion: 'v5',
    lagSecs: 40,
    lastBackupUtc: BACKUP_UTC,
    checkedAtUtc: CHECKED_UTC,
    financialData: false,
    backupContentIncluded: false,
    complete: true,
    nextCursor: null,
    services: [{serviceId: 'api_health', label: 'aifina-server', state: 'ok', detail: 'GET /healthz'}],
    ...overrides,
  };
}

function makeProblem(status: number, code: string, message: string, requestId = 'req_sys_1'): Promise<PersonaProblem> {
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
      orgTitle: 'Установка У',
      permissionsVersion: 'p7',
      serverTimeSecs: NOW_SECS,
      installId: INST_U1,
      active: INST_ADMIN_DEST,
      destinations: [INST_ADMIN_DEST],
    })),
    activate: vi.fn(async () => undefined),
    screen: vi.fn(async () => makePage(ORG_A)),
    search: vi.fn(async () => []),
    post: vi.fn(async () => {
      throw new Error('post must not be called in L72b');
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

describe('instanceAdminSystem parser & live probes (L72b)', () => {
  it('parses live /healthz and /readyz without fabricating missing fields and rejects backupContent/financialData/foreign inst', () => {
    const ok = parseSystemSnapshotFromProbes(
      {status: 'ok', service: 'aifina-server'},
      {ready: true, enableMigrations: false, wasmReady: true},
      INST_U1,
      CHECKED_UTC,
    );
    expect(ok.ok).toBe(true);
    if (ok.ok) {
      expect(ok.data.nodeVersion).toBe('');
      expect(ok.data.lagSecs).toBeNull();
      expect(ok.data.lastBackupUtc).toBe('');
      expect(ok.data.services).toHaveLength(2);
    }

    expect(parseSystemSnapshotFromProbes({status: 'ok', financialData: true}, {ready: true}, INST_U1, CHECKED_UTC))
      .toEqual({ok: false, reason: 'financial'});
    expect(parseSystemSnapshotFromProbes({status: 'ok'}, {ready: true, backupContent: 'secret'}, INST_U1, CHECKED_UTC))
      .toEqual({ok: false, reason: 'backup'});
    expect(parseSystemSnapshotFromProbes({status: 'ok', installationId: INST_U2}, {ready: true}, INST_U1, CHECKED_UTC))
      .toEqual({ok: false, reason: 'scope'});
  });

  it('fetches /healthz and /readyz via personaTransport and rejects backupContent (403)', async () => {
    let leakBackup = false;
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url === '/healthz') {
        return new Response(JSON.stringify({status: 'ok', service: 'aifina-server'}), {
          status: 200,
          headers: {'Content-Type': 'application/json'},
        });
      }
      if (url === '/readyz') {
        return new Response(
          JSON.stringify(
            leakBackup
              ? {ready: true, wasmReady: true, backupContent: 'dump'}
              : {ready: true, wasmReady: true, enableMigrations: false},
          ),
          {status: 200, headers: {'Content-Type': 'application/json'}},
        );
      }
      return new Response('{}', {status: 404});
    });
    vi.stubGlobal('fetch', fetchMock);

    const res = await personaTransport.getInstanceSystemStatus!({installationId: INST_U1});
    expect(res.services[0]?.state).toBe('ok');
    expect(res.services[1]?.state).toBe('ready');

    leakBackup = true;
    await expect(personaTransport.getInstanceSystemStatus!({installationId: INST_U1}))
      .rejects.toMatchObject({status: 403});
  });
});

describe('AfPersonaShell instance_admin system (L72b / Z238)', () => {
  it('stays fail-closed when getInstanceSystemStatus is unconfigured', async () => {
    const host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfPersonaShell, {
      api: makeShellApi(),
      installationId: INST_U1,
      orgId: ORG_A,
      clock: () => NOW_SECS * 1000,
    });
    app.mount(host);
    await flush();

    expect(host.querySelector('[data-af-system-unconfigured]')).toBeTruthy();
    expect(host.querySelector<HTMLButtonElement>('[data-af-system-show-status]')?.disabled).toBe(true);
    app.unmount();
  });

  it('Z238: shows v5, lag 40s, backup 08:00 UTC, checkedAt; on link loss marks unknown while preserving dated backup label and help', async () => {
    let phase: 'ok' | 'lost' | 'restored' = 'ok';
    const getInstanceSystemStatus = vi.fn(async () => {
      if (phase === 'ok') return makeSnap();
      if (phase === 'lost') return makeSnap({connectionLost: true});
      return makeSnap({nodeVersion: '', lagSecs: null, lastBackupUtc: ''});
    });
    const api = makeShellApi({getInstanceSystemStatus});
    const host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfPersonaShell, {
      api,
      installationId: INST_U1,
      orgId: ORG_A,
      clock: () => NOW_SECS * 1000,
    });
    app.mount(host);
    await flush();

    expect(host.querySelector('[data-af-system-version]')?.textContent).toBe('v5');
    expect(host.querySelector('[data-af-system-lag]')?.textContent).toBe('40 с');
    expect(host.querySelector('[data-af-system-backup]')?.textContent).toBe(BACKUP_UTC);
    expect(host.querySelector('[data-af-system-checked-at]')?.textContent).toBe(CHECKED_UTC);

    phase = 'lost';
    host.querySelector<HTMLButtonElement>('[data-af-system-reload]')?.click();
    await flush();
    expect(host.querySelector('[data-af-system-unknown]')?.textContent).toContain(INSTANCE_SYSTEM_UNKNOWN_MESSAGE);
    expect(host.querySelector('[data-af-system-stale-backup]')?.textContent).toContain(BACKUP_UTC);
    expect(host.querySelector('[data-af-system-version]')?.textContent).toBe('неизвестно');
    expect(host.querySelector('[data-af-system-help]')).toBeTruthy();

    phase = 'restored';
    host.querySelector<HTMLButtonElement>('[data-af-system-retry]')?.click();
    await flush();
    expect(host.querySelector('[data-af-system-field-gap]')?.textContent).toContain(INSTANCE_SYSTEM_FIELD_GAP_NOTE);
    expect(api.post).not.toHaveBeenCalled();
    app.unmount();
  });

  it('checks empty state guard, missing deep-link no-substitution, and delayed last-page error focus return', async () => {
    let mode: 'empty' | 'paged' = 'empty';
    let rejectPage2!: (err: unknown) => void;
    const getInstanceSystemStatus = vi.fn(async (req: {cursor?: string}) => {
      if (mode === 'empty') return makeSnap({services: []});
      if (!req.cursor) {
        return makeSnap({
          services: [{serviceId: 'svc_p1', label: 'Node API', state: 'ok', detail: ''}],
          complete: false,
          nextCursor: 'cur_last',
        });
      }
      return await new Promise<InstanceSystemSnapshot>((_r, reject) => {
        rejectPage2 = reject;
      });
    });

    window.history.replaceState(null, '', `/?section=system&inst=${INST_U1}&svc=svc_missing`);
    const host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfPersonaShell, {
      api: makeShellApi({getInstanceSystemStatus}),
      installationId: INST_U1,
      orgId: ORG_A,
      clock: () => NOW_SECS * 1000,
    });
    app.mount(host);
    await flush();

    expect(host.querySelector('[data-af-system-empty]')).toBeTruthy();
    expect(host.querySelector<HTMLButtonElement>('[data-af-system-clarify-btn]')?.disabled).toBe(false);
    expect(host.querySelector('[data-af-system-notice]')?.textContent).toContain(INSTANCE_SYSTEM_MISSING_SERVICE_MESSAGE);

    mode = 'paged';
    host.querySelector<HTMLButtonElement>('[data-af-system-reload]')?.click();
    await flush();
    expect(host.querySelector('[data-af-system-service="svc_p1"]')).toBeTruthy();
    host.querySelector<HTMLButtonElement>('[data-af-system-load-more]')?.click();
    await flush();
    rejectPage2(await makeProblem(503, 'aifina.common.unavailable', 'Node timeout', 'req_sys_503'));
    await flush();

    expect(host.querySelector('[data-af-system-service="svc_p1"]')).toBeTruthy();
    expect(host.querySelector('[data-af-system-support-ref]')?.getAttribute('data-af-system-support-ref')).toBe('req_sys_503');
    expect(document.activeElement?.getAttribute('data-af-svc-btn')).toBe('svc_p1');
    app.unmount();
  });

  it('drops stale response on navigation switch and clears backup timestamp on p8/backupContent rejection', async () => {
    let call = 0;
    let resolveFirst!: (val: InstanceSystemSnapshot) => void;
    const getInstanceSystemStatus = vi.fn(async () => {
      call += 1;
      if (call === 1) {
        return await new Promise<InstanceSystemSnapshot>(resolve => {
          resolveFirst = resolve;
        });
      }
      if (call === 2) return makeSnap({services: [{serviceId: 'svc_fresh', label: 'Fresh', state: 'ok', detail: ''}]});
      if (call === 3) return makeSnap({backupContentIncluded: true as unknown as false});
      return makeSnap({permissionsVersion: 'p8', lastBackupUtc: '2026-12-28T09:99:99Z'});
    });

    const host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfPersonaShell, {
      api: makeShellApi({getInstanceSystemStatus}),
      installationId: INST_U1,
      orgId: ORG_A,
      clock: () => NOW_SECS * 1000,
    });
    app.mount(host);
    await flush();

    host.querySelector<HTMLButtonElement>('[data-af-section="licensing"]')?.click();
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-section="system"]')?.click();
    await flush();

    resolveFirst(makeSnap({services: [{serviceId: 'svc_stale', label: 'Stale', state: 'ok', detail: ''}]}));
    await flush();
    expect(host.querySelector('[data-af-system-service="svc_stale"]')).toBeNull();
    expect(host.querySelector('[data-af-system-service="svc_fresh"]')).toBeTruthy();

    host.querySelector<HTMLButtonElement>('[data-af-system-reload]')?.click();
    await flush();
    expect(host.querySelector('[data-af-system-forbidden]')).toBeTruthy();
    expect(host.textContent).not.toContain(BACKUP_UTC);

    host.querySelector<HTMLButtonElement>('[data-af-system-reload]')?.click();
    await flush();
    expect(host.textContent).not.toContain('09:99:99Z');
    app.unmount();
  });
});
