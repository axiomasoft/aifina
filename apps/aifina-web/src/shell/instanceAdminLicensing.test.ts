// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {parsePrefixedUlid} from '../transport/apiClient';
import {
  INSTANCE_LICENSING_MISSING_LEASE_MESSAGE,
  INSTANCE_LICENSING_PINNED_UNSUPPORTED_MESSAGE,
  INSTANCE_LICENSING_UNKNOWN_OUTCOME_MESSAGE,
  parseLicensingSnapshotFromApis,
  type InstanceLicensingSnapshot,
} from './instanceAdminLicensing';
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
    freshness: '2026-12-10T10:00:00Z',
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

function makeSnap(overrides: Partial<InstanceLicensingSnapshot> = {}): InstanceLicensingSnapshot {
  return {
    installationId: INST_U1,
    permissionsVersion: 'p7',
    serverTimeSecs: NOW_SECS,
    edition: 'enterprise',
    planeAState: 'VALID',
    canReadEnvelope: true,
    canReadSeats: true,
    maxSeats: 3,
    pinnedCount: 2,
    pinnedSupported: true,
    financialData: false,
    complete: true,
    nextCursor: null,
    activeLeases: [{leaseId: 'lse_01J00000000000000000000001', clientKind: 'web_browser', expiresAtSecs: NOW_SECS + 120}],
    checkedAtSecs: NOW_SECS,
    ...overrides,
  };
}

function makeProblem(status: number, code: string, message: string, requestId = 'req_lic_1'): Promise<PersonaProblem> {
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
      throw new Error('post must not be called in L70b');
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

describe('instanceAdminLicensing parser & live transport (L70b)', () => {
  it('parses floating-only and pinned payloads, rejects financialData and foreign installationId', () => {
    const floating = parseLicensingSnapshotFromApis(
      {orgId: ORG_A, planeAState: 'VALID', mode: 'ACTIVE', maxSeats: 3},
      [{leaseId: 'lse_1', clientKind: 'web_browser', expiresAtSecs: NOW_SECS + 60}],
      INST_U1,
    );
    expect(floating.ok).toBe(true);
    if (floating.ok) {
      expect(floating.data.pinnedSupported).toBe(false);
      expect(floating.data.pinnedCount).toBeNull();
      expect(floating.data.activeLeases).toHaveLength(1);
    }

    const pinned = parseLicensingSnapshotFromApis(
      {installationId: INST_U1, edition: 'team', planeAState: 'VALID', maxSeats: 3, pinnedCount: 2},
      {activeLeases: [{leaseId: 'lse_2', clientKind: 'desktop', expiresAtSecs: NOW_SECS + 90}]},
      INST_U1,
    );
    expect(pinned.ok).toBe(true);
    if (pinned.ok) {
      expect(pinned.data.pinnedSupported).toBe(true);
      expect(pinned.data.pinnedCount).toBe(2);
    }

    expect(parseLicensingSnapshotFromApis({installationId: INST_U2, planeAState: 'VALID'}, [], INST_U1))
      .toEqual({ok: false, reason: 'scope'});
    expect(parseLicensingSnapshotFromApis({installationId: INST_U1, financialData: true}, [], INST_U1))
      .toEqual({ok: false, reason: 'financial'});
    expect(parseLicensingSnapshotFromApis({installationId: INST_U1}, {financialData: true, items: []}, INST_U1))
      .toEqual({ok: false, reason: 'financial'});
  });

  it('calls GET /api/v1/org/entitlements and /api/v1/licensing/seats via personaTransport (read-only)', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url === '/api/v1/org/entitlements') {
        return new Response(
          JSON.stringify({orgId: ORG_A, planeAState: 'VALID', mode: 'ACTIVE', maxSeats: 3, pinnedCount: 2}),
          {status: 200, headers: {'Content-Type': 'application/json'}},
        );
      }
      if (url === '/api/v1/licensing/seats') {
        return new Response(
          JSON.stringify([{leaseId: 'lse_live_1', clientKind: 'web_browser', expiresAtSecs: NOW_SECS + 100}]),
          {status: 200, headers: {'Content-Type': 'application/json'}},
        );
      }
      return new Response('{}', {status: 404});
    });
    vi.stubGlobal('fetch', fetchMock);

    const res = await personaTransport.getInstanceLicensing!({installationId: INST_U1});
    expect(res.maxSeats).toBe(3);
    expect(res.pinnedCount).toBe(2);
    expect(res.activeLeases[0]?.leaseId).toBe('lse_live_1');
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });
});

describe('AfPersonaShell instance_admin licensing (L70b / Z236)', () => {
  it('stays fail-closed when getInstanceLicensing is unconfigured', async () => {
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

    host.querySelector<HTMLButtonElement>('[data-af-section="licensing"]')?.click();
    await flush();

    expect(host.querySelector('[data-af-licensing-unconfigured]')).toBeTruthy();
    expect(host.querySelector<HTMLButtonElement>('[data-af-licensing-show-seats]')?.disabled).toBe(true);
    app.unmount();
  });

  it('Z236: navigates from system -> licensing, shows pinned=2 vs active=1, handles unknown outcome, then reconciles to active=0 pinned=2', async () => {
    let phase: 'active1' | 'unknown' | 'released' = 'active1';
    const getInstanceLicensing = vi.fn(async () => {
      if (phase === 'active1') return makeSnap();
      if (phase === 'unknown') return makeSnap({outcomeUnknown: true});
      return makeSnap({activeLeases: [], canReadEnvelope: true});
    });
    const api = makeShellApi({getInstanceLicensing});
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

    host.querySelector<HTMLButtonElement>('[data-af-section="licensing"]')?.click();
    await flush();

    expect(host.querySelector('[data-af-licensing-max-seats]')?.textContent).toBe('3');
    expect(host.querySelector('[data-af-licensing-pinned]')?.textContent).toBe('2');
    expect(host.querySelector('[data-af-licensing-active-count]')?.textContent).toBe('1');

    phase = 'unknown';
    host.querySelector<HTMLButtonElement>('[data-af-licensing-reload]')?.click();
    await flush();
    expect(host.querySelector('[data-af-licensing-unknown]')?.textContent).toContain(INSTANCE_LICENSING_UNKNOWN_OUTCOME_MESSAGE);
    expect(host.querySelector('[data-af-licensing-active-count]')?.textContent).toBe('неизвестно');

    phase = 'released';
    host.querySelector<HTMLButtonElement>('[data-af-licensing-reconcile]')?.click();
    await flush();
    expect(host.querySelector('[data-af-licensing-active-count]')?.textContent).toBe('0');
    expect(host.querySelector('[data-af-licensing-pinned]')?.textContent).toBe('2');
    expect(host.querySelector('[data-af-licensing-max-seats]')?.textContent).toBe('3');
    expect(host.querySelector('[data-af-licensing-empty]')).toBeTruthy();
    expect(host.querySelector<HTMLButtonElement>('[data-af-licensing-check-envelope]')?.disabled).toBe(false);
    expect(api.post).not.toHaveBeenCalled();
    app.unmount();
  });

  it('shows unsupported pinned note, readonly empty guard, deep-link no-substitution, and delayed last-page error focus return', async () => {
    let mode: 'floating_empty' | 'paged' = 'floating_empty';
    let rejectPage2!: (err: unknown) => void;
    const getInstanceLicensing = vi.fn(async (req: {cursor?: string}) => {
      if (mode === 'floating_empty') {
        return makeSnap({pinnedSupported: false, pinnedCount: null, activeLeases: [], canReadEnvelope: false});
      }
      if (!req.cursor) {
        return makeSnap({
          activeLeases: [{leaseId: 'lse_p1', clientKind: 'web_browser', expiresAtSecs: NOW_SECS + 120}],
          complete: false,
          nextCursor: 'cur_last',
        });
      }
      return await new Promise<InstanceLicensingSnapshot>((_r, reject) => {
        rejectPage2 = reject;
      });
    });

    window.history.replaceState(null, '', `/?section=licensing&inst=${INST_U1}&lease=lse_missing`);
    const host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfPersonaShell, {
      api: makeShellApi({getInstanceLicensing}),
      installationId: INST_U1,
      orgId: ORG_A,
      clock: () => NOW_SECS * 1000,
    });
    app.mount(host);
    await flush();

    expect(host.querySelector('[data-af-licensing-pinned]')?.textContent).toContain(INSTANCE_LICENSING_PINNED_UNSUPPORTED_MESSAGE);
    expect(host.querySelector<HTMLButtonElement>('[data-af-licensing-check-envelope]')?.disabled).toBe(true);
    expect(host.querySelector('[data-af-licensing-notice]')?.textContent).toContain(INSTANCE_LICENSING_MISSING_LEASE_MESSAGE);

    mode = 'paged';
    host.querySelector<HTMLButtonElement>('[data-af-licensing-reload]')?.click();
    await flush();
    expect(host.querySelector('[data-af-seat-lease="lse_p1"]')).toBeTruthy();

    host.querySelector<HTMLButtonElement>('[data-af-licensing-load-more]')?.click();
    await flush();
    rejectPage2(await makeProblem(503, 'aifina.common.unavailable', 'Coordinator unavailable', 'req_lic_503'));
    await flush();

    expect(host.querySelector('[data-af-seat-lease="lse_p1"]')).toBeTruthy();
    expect(host.querySelector('[data-af-licensing-support-ref]')?.getAttribute('data-af-licensing-support-ref')).toBe('req_lic_503');
    expect(document.activeElement?.getAttribute('data-af-seat-btn')).toBe('lse_p1');
    app.unmount();
  });

  it('drops stale response on navigation switch and clears restricted data on p8 or foreign installationId', async () => {
    let call = 0;
    let resolveFirst!: (val: InstanceLicensingSnapshot) => void;
    const getInstanceLicensing = vi.fn(async () => {
      call += 1;
      if (call === 1) {
        return await new Promise<InstanceLicensingSnapshot>(resolve => {
          resolveFirst = resolve;
        });
      }
      if (call === 2) return makeSnap({activeLeases: [{leaseId: 'lse_fresh', clientKind: 'web_browser', expiresAtSecs: NOW_SECS + 60}]});
      if (call === 3) return makeSnap({installationId: INST_U2});
      return makeSnap({permissionsVersion: 'p8', activeLeases: [{leaseId: 'lse_secret_p8', clientKind: 'web_browser', expiresAtSecs: NOW_SECS + 60}]});
    });

    const host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfPersonaShell, {
      api: makeShellApi({getInstanceLicensing}),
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
    host.querySelector<HTMLButtonElement>('[data-af-section="licensing"]')?.click();
    await flush();

    resolveFirst(makeSnap({activeLeases: [{leaseId: 'lse_stale', clientKind: 'web_browser', expiresAtSecs: NOW_SECS + 60}]}));
    await flush();
    expect(host.querySelector('[data-af-seat-lease="lse_stale"]')).toBeNull();
    expect(host.querySelector('[data-af-seat-lease="lse_fresh"]')).toBeTruthy();

    host.querySelector<HTMLButtonElement>('[data-af-licensing-reload]')?.click();
    await flush();
    expect(host.querySelector('[data-af-licensing-forbidden]')).toBeTruthy();
    expect(host.querySelector('[data-af-seat-lease]')).toBeNull();

    host.querySelector<HTMLButtonElement>('[data-af-licensing-reload]')?.click();
    await flush();
    expect(host.textContent).not.toContain('lse_secret_p8');
    app.unmount();
  });
});
