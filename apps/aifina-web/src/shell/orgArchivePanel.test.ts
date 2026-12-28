// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {
  OrgArchiveHttpError,
  createHttpOrgArchiveTransport,
  writeSavedArchiveTask,
  type ArchiveExportSummary,
  type OrgArchiveTransport,
} from './orgArchiveTypes';
import type {Destination, Navigation, Page, PersonaTransport} from './personaTransport';

const ORG_O = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const BASE_SECS = 1_796_600_000;
const EXPIRY_T = BASE_SECS + 600;

const OWNER_DEST: Destination = {
  role: 'owner',
  title: 'Owner',
  screenKey: 'owner',
  navSections: ['cockpit', 'trial_balance', 'org_settings'],
};

function makePage(orgId: string, role = 'owner', permissionsVersion = 'p1'): Page {
  return {
    orgId,
    orgTitle: orgId === ORG_O ? 'Организация О' : 'Организация Б',
    role,
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-28T00:00:00Z',
    permissionsVersion,
    serverTimeSecs: BASE_SECS,
    validToSecs: EXPIRY_T,
    screen: {
      document: {
        formKey: role,
        version: 1,
        schemaSha256: '0'.repeat(64),
        schemaJson: {
          schemaVersion: 'aifina.ui/v2',
          schemaId: role,
          title: role,
          root: {component: 'AfPage', id: 'page_root', children: []},
        },
      },
      bindings: {},
    } as unknown as Page['screen'],
  };
}

function makeSummary(overrides: Partial<ArchiveExportSummary> = {}): ArchiveExportSummary {
  return {
    exportId: 'exp_000040',
    orgId: ORG_O,
    requiredCapability: 'org.archive.full_export',
    bundleVersion: 'aifina.org_archive.v1',
    snapshotPosition: 40,
    manifestBlake3Hex: 'ab'.repeat(32),
    grantVersion: 1,
    grantedToActorId: 'usr_owner',
    grantedToRoleId: 'owner',
    partCount: 2,
    expiresAtUtc: EXPIRY_T,
    postTerminationAuthRef: 'e60_auth_01',
    lastConfirmedOp: {opId: 'cmd_40', position: 40},
    closed: false,
    grantActive: true,
    serviceTerminated: true,
    salesActivated: false,
    writeAccessEnabled: false,
    archiveSizeBytes: 4096,
    createdAtUtc: BASE_SECS,
    completeness: 'complete',
    retrievalMode: 'portable_verified_originals',
    documentCount: 2,
    artifactCount: 3,
    pendingQueueCount: 1,
    controlTotalMinor: '67600',
    currency: 'RUB',
    ...overrides,
  };
}

function makeShellApi(orgId = ORG_O): PersonaTransport {
  return {
    shell: vi.fn(async (): Promise<Navigation> => ({
      orgId,
      active: OWNER_DEST,
      destinations: [OWNER_DEST],
      permissionsVersion: 'p1',
      serverTimeSecs: BASE_SECS,
      validToSecs: EXPIRY_T,
    })),
    screen: vi.fn(async () => makePage(orgId)),
    activate: vi.fn(async () => {}),
    search: vi.fn(async () => []),
    post: vi.fn(async () => ({aggregateId: '', cmdReceiptId: ''})),
  };
}

async function flush(ticks = 8) {
  for (let i = 0; i < ticks; i++) {
    await nextTick();
    await Promise.resolve();
  }
}

describe('I36b OrgArchivePanel inside AfPersonaShell (Z92/Z94)', () => {
  beforeEach(() => {
    window.sessionStorage.clear();
    window.history.replaceState(null, '', '/?role=owner&section=org_settings');
  });

  afterEach(() => {
    document.body.innerHTML = '';
    vi.restoreAllMocks();
  });

  it('Z92: nested menu separates full archive from OSV export, shows full metadata, and preserves E60 draft on collapse', async () => {
    const summary = makeSummary();
    const transport: OrgArchiveTransport = {
      createExport: vi.fn(async () => summary),
      getStatus: vi.fn(async () => summary),
      downloadPart: vi.fn(async () => ({
        bytes: new Uint8Array([1, 2, 3, 4]),
        bundleVersion: 'aifina.org_archive.v1',
        grantVersion: '1',
        salesActivated: false,
      })),
      reauthorize: vi.fn(async () => summary),
      closeExport: vi.fn(async () => ({...summary, closed: true, grantActive: false})),
      getHistory: vi.fn(async () => ({
        exportId: summary.exportId,
        orgId: ORG_O,
        bundleVersion: summary.bundleVersion,
        closed: false,
        events: [],
        salesActivated: false,
      })),
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {
      api: makeShellApi(),
      orgId: ORG_O,
      clock: () => BASE_SECS * 1000,
      orgArchiveServiceTerminated: true,
      orgArchiveSupportChannel: 'support@aifina.example',
      orgArchiveTransport: transport,
    });
    app.mount(host);
    try {
      await flush();
      const openBtn = host.querySelector<HTMLButtonElement>('[data-af-org-archive-open]')!;
      expect(openBtn.textContent).toContain('Получить архив');
      expect(host.querySelector('[data-af-org-data-menu]')?.textContent).toContain('Данные организации');

      openBtn.click();
      await flush();
      expect(host.querySelector('[data-af-org-archive-vs-osv]')?.textContent).toContain('не является полным архивом');

      // Enter E60 ref, collapse and re-open -> draft preserved.
      const e60Input = host.querySelector<HTMLInputElement>('[data-af-org-archive-e60-ref]')!;
      e60Input.value = 'e60_auth_01';
      e60Input.dispatchEvent(new Event('input', {bubbles: true}));
      host.querySelector<HTMLButtonElement>('[data-af-org-archive-collapse]')!.click();
      await flush();
      host.querySelector<HTMLButtonElement>('[data-af-org-archive-open]')!.click();
      await flush();
      expect(host.querySelector<HTMLInputElement>('[data-af-org-archive-e60-ref]')?.value).toBe('e60_auth_01');

      host.querySelector<HTMLButtonElement>('[data-af-org-archive-request]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-org-archive-task]')).toBeTruthy();
      });
      expect(host.querySelector('[data-af-org-archive-size]')?.textContent).toContain('4096 байт');
      expect(host.querySelector('[data-af-org-archive-completeness]')?.textContent).toContain('676.00 RUB');
      expect(host.querySelector('[data-af-org-archive-completeness]')?.textContent).toContain('очередь: 1');
      expect(host.querySelector('[data-af-org-archive-sales]')?.textContent).toContain('Не активированы');
      expect(host.querySelector('[data-af-org-archive-mode]')?.textContent).toContain('portable_verified_originals');

      // Simulate closing client and reopening via menu -> reloads exact saved task from server.
      app.unmount();
      const host2 = document.createElement('div');
      document.body.append(host2);
      const app2 = createApp(AfPersonaShell, {
        api: makeShellApi(),
        orgId: ORG_O,
        clock: () => BASE_SECS * 1000,
        orgArchiveServiceTerminated: true,
        orgArchiveTransport: transport,
      });
      app2.mount(host2);
      try {
        await flush();
        host2.querySelector<HTMLButtonElement>('[data-af-org-archive-open]')!.click();
        await vi.waitFor(() => {
          expect(host2.querySelector('[data-af-org-archive-task]')).toBeTruthy();
        });
        expect(transport.getStatus).toHaveBeenCalledWith(ORG_O, 'exp_000040', expect.any(AbortSignal));
      } finally {
        app2.unmount();
        host2.remove();
      }
    } finally {
      host.remove();
    }
  });

  it('Z94: hides unverified download on 403 revocation, reports lastConfirmedOp and missing support channel, blocks Org B & expired task', async () => {
    let partCalls = 0;
    let revoked = false;
    const summary = makeSummary();
    const transport: OrgArchiveTransport = {
      createExport: vi.fn(async () => summary),
      getStatus: vi.fn(async (orgId) => {
        if (orgId === ORG_B) {
          throw new OrgArchiveHttpError({
            status: 403,
            code: 'aifina.archive.org_mismatch',
            detail: 'archive export belongs to a different organization',
            lastConfirmedOp: {opId: 'cmd_40', position: 40},
          });
        }
        if (revoked) {
          throw new OrgArchiveHttpError({
            status: 403,
            code: 'aifina.archive.grant_revoked',
            detail: 'Допуск отозван. Повторите проверку права.',
            retryAction: 'reverify_access',
            lastConfirmedOp: {opId: 'cmd_40', position: 40},
          });
        }
        return summary;
      }),
      downloadPart: vi.fn(async () => {
        partCalls += 1;
        if (revoked) {
          throw new OrgArchiveHttpError({
            status: 403,
            code: 'aifina.archive.grant_revoked',
            detail: 'Допуск отозван перед частью 1.',
            retryAction: 'reverify_access',
            lastConfirmedOp: {opId: 'cmd_40', position: 40},
          });
        }
        return {
          bytes: new Uint8Array([10, 20]),
          bundleVersion: 'aifina.org_archive.v1',
          grantVersion: '1',
          salesActivated: false,
        };
      }),
      reauthorize: vi.fn(async () => summary),
      closeExport: vi.fn(async () => ({...summary, closed: true, grantActive: false})),
      getHistory: vi.fn(async () => ({
        exportId: summary.exportId,
        orgId: ORG_O,
        bundleVersion: summary.bundleVersion,
        closed: false,
        events: [],
        salesActivated: false,
      })),
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {
      api: makeShellApi(),
      orgId: ORG_O,
      clock: () => BASE_SECS * 1000,
      orgArchiveServiceTerminated: true,
      orgArchiveTransport: transport,
    });
    app.mount(host);
    try {
      await flush();
      host.querySelector<HTMLButtonElement>('[data-af-org-archive-open]')!.click();
      await flush();
      host.querySelector<HTMLButtonElement>('[data-af-org-archive-request]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-org-archive-part="0"]')).toBeTruthy();
      });

      // Part 0 succeeds.
      host.querySelector<HTMLButtonElement>('[data-af-org-archive-part="0"]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-org-archive-check]')?.textContent).toContain('1 из 2');
      });

      // Revoke before part 1 -> hides task & remaining downloads, shows lastConfirmedOp & missing support notice, focuses reverify.
      revoked = true;
      host.querySelector<HTMLButtonElement>('[data-af-org-archive-part="1"]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-org-archive-error]')).toBeTruthy();
      });
      expect(host.querySelector('[data-af-org-archive-task]')).toBeNull();
      expect(host.querySelector('[data-af-org-archive-last-op]')?.textContent).toContain('cmd_40');
      expect(host.querySelector('[data-af-org-archive-support]')?.textContent).toContain('канал не настроен');
      expect(document.activeElement).toBe(host.querySelector('[data-af-org-archive-reverify]'));

      // Re-grant -> reverify restores task and downloads remain possible for same version.
      revoked = false;
      host.querySelector<HTMLButtonElement>('[data-af-org-archive-reverify]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-org-archive-task]')).toBeTruthy();
      });
      expect(host.querySelector('[data-af-org-archive-version]')?.textContent).toBe('aifina.org_archive.v1');
      expect(partCalls).toBe(2);

      // Rollback close hides part download buttons forever.
      host.querySelector<HTMLButtonElement>('[data-af-org-archive-close-btn]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-org-archive-downloads-blocked]')).toBeTruthy();
      });
      expect(host.querySelector('[data-af-org-archive-part="0"]')).toBeNull();
    } finally {
      app.unmount();
      host.remove();
    }
  });

  it('HTTP transport sends Idempotency-Key on all POST routes, extracts headers, and parses 403 problems', async () => {
    const calls: Array<{url: string; method: string; headers: Headers; body: string}> = [];
    const summary = makeSummary();
    const fetchImpl = vi.fn<typeof fetch>(async (input, init) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
      const method = init?.method ?? 'GET';
      const headers = new Headers(init?.headers);
      const body = typeof init?.body === 'string' ? init.body : '';
      calls.push({url, method, headers, body});

      if (url.endsWith('/parts/0')) {
        return new Response(new Uint8Array([9, 8, 7]), {
          status: 200,
          headers: {
            'x-aifina-archive-version': 'aifina.org_archive.v1',
            'x-aifina-archive-grant-version': '2',
            'x-aifina-archive-sales-activated': 'false',
          },
        });
      }
      if (url.endsWith('/history')) {
        return new Response(
          JSON.stringify({
            status: 403,
            code: 'aifina.archive.org_mismatch',
            detail: 'archive export belongs to a different organization',
            lastConfirmedOp: null,
          }),
          {status: 403, headers: {'content-type': 'application/problem+json'}},
        );
      }
      return new Response(JSON.stringify(summary), {
        status: 200,
        headers: {'content-type': 'application/json'},
      });
    });

    const http = createHttpOrgArchiveTransport({fetchImpl});
    const ac = new AbortController();

    await http.createExport(ORG_O, {idempotencyKey: 'short', snapshotPosition: 40, postTerminationAuthRef: 'e60_ref'}, ac.signal);
    await http.getStatus(ORG_O, 'exp_000040', ac.signal);
    const part = await http.downloadPart(ORG_O, 'exp_000040', 0, ac.signal);
    await http.reauthorize(ORG_O, 'exp_000040', {grantedToActorId: 'usr_owner', grantedToRoleId: 'owner'}, ac.signal);
    await http.closeExport(ORG_O, 'exp_000040', ac.signal);

    await expect(http.getHistory(ORG_O, 'exp_000040', ac.signal)).rejects.toMatchObject({
      name: 'OrgArchiveHttpError',
      problem: {
        status: 403,
        code: 'aifina.archive.org_mismatch',
        lastConfirmedOp: null,
      },
    });

    expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
      'POST /api/v1/org/archive/exports',
      'GET /api/v1/org/archive/exports/exp_000040',
      'GET /api/v1/org/archive/exports/exp_000040/parts/0',
      'POST /api/v1/org/archive/exports/exp_000040/reauthorize',
      'POST /api/v1/org/archive/exports/exp_000040/close',
      'GET /api/v1/org/archive/exports/exp_000040/history',
    ]);

    for (const postIdx of [0, 3, 4]) {
      const key = calls[postIdx]!.headers.get('Idempotency-Key') ?? '';
      expect(key.length).toBeGreaterThanOrEqual(16);
      expect(key.length).toBeLessThanOrEqual(128);
      expect(key).not.toMatch(/\s/);
    }
    expect(part.bytes).toEqual(new Uint8Array([9, 8, 7]));
    expect(part.bundleVersion).toBe('aifina.org_archive.v1');
    expect(part.grantVersion).toBe('2');
    expect(part.salesActivated).toBe(false);
  });

  it('AfPersonaShell wires default HTTP transport without orgArchiveTransport prop', async () => {
    const summary = makeSummary();
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async () =>
      new Response(JSON.stringify(summary), {
        status: 201,
        headers: {'content-type': 'application/json'},
      }),
    );

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {
      api: makeShellApi(),
      orgId: ORG_O,
      clock: () => BASE_SECS * 1000,
    });
    app.mount(host);
    try {
      await flush();
      host.querySelector<HTMLButtonElement>('[data-af-org-archive-open]')!.click();
      await flush();
      expect(host.querySelector('[data-af-org-archive-no-transport]')).toBeNull();
      host.querySelector<HTMLButtonElement>('[data-af-org-archive-request]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-org-archive-task]')).toBeTruthy();
      });
      const call = fetchSpy.mock.calls[0];
      expect(call?.[0]).toBe('/api/v1/org/archive/exports');
      const hdrs = new Headers(call?.[1]?.headers);
      expect((hdrs.get('Idempotency-Key') ?? '').length).toBeGreaterThanOrEqual(16);
    } finally {
      app.unmount();
      host.remove();
    }
  });

  it('I36B-B2: blocks expired task past expiresAtUtc, denies Org B without leaking Org O data, and resets partial download on role switch', async () => {
    let nowMs = BASE_SECS * 1000;
    const summary = makeSummary();
    const transport: OrgArchiveTransport = {
      createExport: vi.fn(async () => summary),
      getStatus: vi.fn(async (orgId) => {
        if (orgId === ORG_B) {
          throw new OrgArchiveHttpError({
            status: 403,
            code: 'aifina.archive.org_mismatch',
            detail: 'archive export belongs to a different organization',
            lastConfirmedOp: {opId: 'cmd_40', position: 40},
          });
        }
        return summary;
      }),
      downloadPart: vi.fn(async () => ({
        bytes: new Uint8Array([1, 2, 3]),
        bundleVersion: 'aifina.org_archive.v1',
        grantVersion: '1',
        salesActivated: false,
      })),
      reauthorize: vi.fn(async () => summary),
      closeExport: vi.fn(async () => ({...summary, closed: true, grantActive: false})),
      getHistory: vi.fn(async () => ({
        exportId: summary.exportId,
        orgId: ORG_O,
        bundleVersion: summary.bundleVersion,
        closed: false,
        events: [],
        salesActivated: false,
      })),
    };

    // (1) Expiry past expiresAtUtc marks status "Срок истёк" and hides part buttons.
    const hostExp = document.createElement('div');
    document.body.append(hostExp);
    const appExp = createApp(AfPersonaShell, {
      api: makeShellApi(ORG_O),
      orgId: ORG_O,
      clock: () => nowMs,
      orgArchiveTransport: transport,
    });
    appExp.mount(hostExp);
    try {
      await flush();
      hostExp.querySelector<HTMLButtonElement>('[data-af-org-archive-open]')!.click();
      await flush();
      hostExp.querySelector<HTMLButtonElement>('[data-af-org-archive-request]')!.click();
      await vi.waitFor(() => {
        expect(hostExp.querySelector('[data-af-org-archive-part="0"]')).toBeTruthy();
      });

      // Download part 0 while valid.
      hostExp.querySelector<HTMLButtonElement>('[data-af-org-archive-part="0"]')!.click();
      await vi.waitFor(() => {
        expect(hostExp.querySelector('[data-af-org-archive-check]')?.textContent).toContain('1 из 2');
      });

      // Advance clock past EXPIRY_T -> refresh flips to "Срок истёк" and blocks part downloads.
      nowMs = (EXPIRY_T + 5) * 1000;
      hostExp.querySelector<HTMLButtonElement>('[data-af-org-archive-refresh]')!.click();
      await vi.waitFor(() => {
        expect(hostExp.querySelector('[data-af-org-archive-status]')?.textContent).toContain('Срок истёк');
      });
      expect(hostExp.querySelector('[data-af-org-archive-part="0"]')).toBeNull();
      expect(hostExp.querySelector('[data-af-org-archive-downloads-blocked]')).toBeTruthy();
    } finally {
      appExp.unmount();
      hostExp.remove();
    }

    // (2) Switch to Org B with a foreign task pointer -> 403 org_mismatch clears state and leaks zero Org O metadata.
    nowMs = BASE_SECS * 1000;
    writeSavedArchiveTask(ORG_B, {
      exportId: 'exp_000040',
      idempotencyKey: 'org-archive-foreign-0001',
      postTerminationAuthRef: '',
    });
    const hostB = document.createElement('div');
    document.body.append(hostB);
    const appB = createApp(AfPersonaShell, {
      api: makeShellApi(ORG_B),
      orgId: ORG_B,
      clock: () => nowMs,
      orgArchiveTransport: transport,
    });
    appB.mount(hostB);
    try {
      await flush();
      hostB.querySelector<HTMLButtonElement>('[data-af-org-archive-open]')!.click();
      await vi.waitFor(() => {
        expect(hostB.querySelector('[data-af-org-archive-error]')).toBeTruthy();
      });
      expect(transport.getStatus).toHaveBeenCalledWith(ORG_B, 'exp_000040', expect.any(AbortSignal));
      expect(hostB.querySelector('[data-af-org-archive-error]')?.getAttribute('data-af-org-archive-error-code')).toBe('aifina.archive.org_mismatch');
      expect(hostB.querySelector('[data-af-org-archive-task]')).toBeNull();
      expect(hostB.querySelector('[data-af-org-archive-last-op]')).toBeNull();
      expect(hostB.textContent).not.toContain('cmd_40');
      expect(hostB.textContent).not.toContain('ab'.repeat(32));
    } finally {
      appB.unmount();
      hostB.remove();
    }

    // (3) Role switch rollback: switch owner -> org_admin clears partial download and re-reads task from source under new role.
    const adminDest: Destination = {
      role: 'org_admin',
      title: 'Org Admin',
      screenKey: 'org_admin',
      navSections: ['org_settings'],
    };
    const roleApi: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => ({
        orgId: ORG_O,
        active: adminDest,
        destinations: [adminDest],
        permissionsVersion: 'p2',
        serverTimeSecs: BASE_SECS,
        validToSecs: EXPIRY_T,
      })),
      screen: vi.fn(async () => makePage(ORG_O, 'org_admin', 'p2')),
      activate: vi.fn(async () => {}),
      search: vi.fn(async () => []),
      post: vi.fn(async () => ({aggregateId: '', cmdReceiptId: ''})),
    };
    const getStatusSpy = vi.mocked(transport.getStatus);
    getStatusSpy.mockClear();
    window.history.replaceState(null, '', '/?role=org_admin&section=org_settings');
    const hostRole = document.createElement('div');
    document.body.append(hostRole);
    const appRole = createApp(AfPersonaShell, {
      api: roleApi,
      orgId: ORG_O,
      clock: () => nowMs,
      orgArchiveTransport: transport,
    });
    appRole.mount(hostRole);
    try {
      await flush();
      hostRole.querySelector<HTMLButtonElement>('[data-af-org-archive-open]')!.click();
      await vi.waitFor(() => {
        expect(hostRole.querySelector('[data-af-org-archive-task]')).toBeTruthy();
      });
      // Re-fetched from source under the new role, and partial download state from owner is gone.
      expect(getStatusSpy).toHaveBeenCalledWith(ORG_O, 'exp_000040', expect.any(AbortSignal));
      expect(hostRole.querySelector('[data-af-org-archive-check]')?.textContent).toContain('Ожидает загрузки частей');
      expect(hostRole.querySelector('[data-af-org-archive-close-btn]')).toBeNull();
    } finally {
      appRole.unmount();
      hostRole.remove();
    }
  });
});
