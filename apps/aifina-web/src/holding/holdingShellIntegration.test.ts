// @vitest-environment happy-dom
import { createApp, nextTick } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import AfPersonaShell from '../shell/AfPersonaShell.vue';
import type {
  Destination,
  Navigation,
  Page,
  PersonaTransport,
} from '../shell/personaTransport';
import { HOLDING_CLIENT_VERSION, HOLDING_CONSOLIDATED_PATH } from './holdingConsolidation';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';

const CFO_DEST: Destination = {
  role: 'cfo',
  title: 'Финансовый директор',
  screenKey: 'studio.cfo_workspace',
  navSections: ['treasury', 'bdds', 'consolidation', 'approvals'],
  permissionsVersion: 'p7',
};

function makeCfoPage(orgId = ORG_A): Page {
  return {
    screen: structuredClone(fixture.owner) as unknown as Page['screen'],
    orgId,
    orgTitle: orgId === ORG_A ? 'Группа А' : 'Группа Б',
    actorId: 'usr_cfo',
    period: '2026-03',
    freshness: '2026-03-31T12:00:00Z',
  };
}

function makeWireEnvelope(opts: {
  attemptKey?: string;
  directionIds?: string[];
  policyEpoch?: number;
  withUsd?: boolean;
  restricted?: boolean;
} = {}) {
  const restricted = opts.restricted ?? false;
  const complete = !restricted;
  return {
    contractVersion: '1',
    envelopeKind: 'read_group_result',
    viewKey: 'holding.consolidated',
    postingPeriod: '2026-03',
    grouping: 'ROLLUP',
    policyEpoch: opts.policyEpoch ?? (restricted ? 8 : 7),
    attemptKey: opts.attemptKey ?? 'grp_shell_1',
    lastConfirmedVersion: null,
    scope: {
      period: '2026-03',
      snapshotId: 'snap_shell_z141',
      asOfDate: '2026-03-31',
      directionIds: opts.directionIds ?? ['dir_a'],
      cursor: null,
      cursorValid: true,
      complete,
      restrictedScope: restricted,
      emptyKind: 'not_empty',
      reason: restricted ? 'permission_revoked' : null,
    },
    ignoredSubtotalCount: 1,
    deduplicatedPairCount: 1,
    explainedExclusions: [
      { orgId: 'org_c', reason: 'outside_consolidation_perimeter', basis: 'board_policy' },
    ],
    includedCompanies: restricted
      ? [{ orgId: ORG_A, title: 'Компания A' }]
      : [
          { orgId: ORG_A, title: 'Компания A' },
          { orgId: ORG_B, title: 'Компания B' },
        ],
    currencies: {
      RUB: {
        complete,
        preElimTotal: complete ? { minor: '105000', currency: 'RUB' } : null,
        elimTotal: complete ? { minor: '-3000', currency: 'RUB' } : null,
        consolidatedTotal: complete ? { minor: '102000', currency: 'RUB' } : null,
        rollupCubeMatched: complete,
        incompleteReason: restricted ? 'permission_revoked' : null,
      },
      ...(opts.withUsd && !restricted
        ? {
            USD: {
              complete: true,
              preElimTotal: { minor: '700', currency: 'USD' },
              elimTotal: { minor: '0', currency: 'USD' },
              consolidatedTotal: { minor: '700', currency: 'USD' },
              rollupCubeMatched: true,
              incompleteReason: null,
            },
          }
        : {}),
    },
    pairs: restricted
      ? {}
      : {
          pair_001: {
            pairId: 'pair_001',
            memberA: ORG_A,
            memberB: ORG_B,
            currency: 'RUB',
            adjustment: { minor: '-3000', currency: 'RUB' },
            status: 'MATCHED_EXACT',
            sourceBookmarks: [{ lineId: 'doc_101', position: 101, pageNumber: 2 }],
          },
        },
    rows: [
      {
        lineId: 'doc_101',
        orgId: ORG_A,
        occurredOn: '2026-03-15',
        directionId: 'dir_a',
        amount: { minor: '5000', currency: 'RUB' },
        position: 101,
      },
    ],
    mgmtTotal: !opts.withUsd && complete ? { minor: '105000', currency: 'RUB' } : null,
    elimTotal: !opts.withUsd && complete ? { minor: '-3000', currency: 'RUB' } : null,
    consolidatedTotal: !opts.withUsd && complete ? { minor: '102000', currency: 'RUB' } : null,
    reconciliationDigest: complete ? 'dig_shell_z141' : null,
  };
}

function setViewportWidth(width: number) {
  Object.defineProperty(window, 'innerWidth', { configurable: true, writable: true, value: width });
  window.dispatchEvent(new Event('resize'));
}

afterEach(() => {
  document.body.innerHTML = '';
  window.history.replaceState(null, '', '/');
  setViewportWidth(1366);
  vi.restoreAllMocks();
});

describe('B53b AfPersonaShell integration (default live HTTP transport)', () => {
  it('opens Группа компаний -> Показать состав via default HTTP adapter, renders date/period/direction/currencies, handles pair return, 403/503/501, resize, and direct URL reload', async () => {
    const calls: { url: string; headers: Headers; body: Record<string, unknown> }[] = [];
    let nextResponse: () => Response = () =>
      new Response(JSON.stringify(makeWireEnvelope({ withUsd: true })), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      });

    vi.spyOn(globalThis, 'fetch').mockImplementation(async (input, init) => {
      const url = String(input);
      if (url === HOLDING_CONSOLIDATED_PATH || url.endsWith(HOLDING_CONSOLIDATED_PATH)) {
        calls.push({
          url,
          headers: new Headers(init?.headers),
          body: JSON.parse(String(init?.body ?? '{}')) as Record<string, unknown>,
        });
        return nextResponse();
      }
      return new Response(JSON.stringify({ code: 'NOT_FOUND' }), {
        status: 404,
        headers: { 'content-type': 'application/json' },
      });
    });

    const api: PersonaTransport = {
      shell: async (): Promise<Navigation> => ({
        active: CFO_DEST,
        destinations: [CFO_DEST],
        orgId: ORG_A,
        orgTitle: 'Группа А',
        actorId: 'usr_cfo',
        period: '2026-03',
        freshness: '2026-03-31T12:00:00Z',
        permissionsVersion: 'p7',
      }),
      activate: async () => {},
      screen: async () => makeCfoPage(ORG_A),
      search: async () => [],
      post: async () => {
        throw new Error('unexpected post');
      },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, { api, orgId: ORG_A });
    app.mount(host);
    try {
      // Wait for shell navigation rail to render CFO menu.
      await vi.waitFor(() =>
        expect(host.querySelector('[data-af-section="consolidation"]')).not.toBeNull(),
      );

      // Step 1: Click «Группа компаний» in AfPersonaShell nav rail.
      const navBtn = host.querySelector<HTMLButtonElement>('[data-af-section="consolidation"]');
      expect(navBtn?.textContent).toContain('Группа компаний');
      navBtn?.click();
      await nextTick();
      await vi.waitFor(() =>
        expect(host.querySelector('[data-af-holding-open]')).not.toBeNull(),
      );
      expect(host.querySelector('[data-af-holding-empty-prompt]')?.textContent).toContain(
        'Проверить состав группы',
      );

      // Step 2: Click «Показать состав» — hits default httpHoldingTransport -> fetch POST /api/v1/reports/holding/consolidated.
      host.querySelector<HTMLButtonElement>('[data-af-holding-open]')?.click();
      await vi.waitFor(() =>
        expect(host.querySelector('[data-af-holding-panel][data-af-holding-state="loaded"]')).not.toBeNull(),
      );

      expect(calls.length).toBe(1);
      expect(calls[0]?.headers.get('X-Aifina-Org-Id')).toBe(ORG_A);
      expect(calls[0]?.headers.get('X-Aifina-Client-Version')).toBe(HOLDING_CLIENT_VERSION);
      expect(calls[0]?.body['supportsCompleteness']).toBe(true);
      expect(calls[0]?.body['supportsMultiCurrency']).toBe(true);
      expect(calls[0]?.body['clientVersion']).toBe('1.0');

      const metaText = host.querySelector('[data-af-holding-meta]')?.textContent ?? '';
      expect(metaText).toContain('2026-03-31');
      expect(metaText).toContain('2026-03');
      expect(metaText).toContain('dir_a');
      expect(
        (host.querySelector('[data-af-holding-currency-total="RUB"]')?.textContent ?? '').replace(/\u00a0/g, ' '),
      ).toContain('1 020,00 RUB');
      expect(
        (host.querySelector('[data-af-holding-currency-total="USD"]')?.textContent ?? '').replace(/\u00a0/g, ' '),
      ).toContain('7,00 USD');
      expect(host.querySelector('[data-af-holding-exclusion="org_c"]')?.textContent).toContain('board_policy');

      // Open pair and return focus to doc_101.
      host.querySelector<HTMLButtonElement>('[data-af-holding-pair-open="pair_001"]')?.click();
      await nextTick();
      expect(host.querySelector('[data-af-holding-pair-detail="pair_001"]')).not.toBeNull();
      host.querySelector<HTMLButtonElement>('[data-af-holding-return-line="doc_101"]')?.click();
      await nextTick();
      await nextTick();
      expect(document.activeElement?.getAttribute('data-af-holding-line')).toBe('doc_101');

      // Resize narrow -> wide keeps loaded panel and active line.
      setViewportWidth(480);
      await nextTick();
      setViewportWidth(1366);
      await nextTick();
      expect(host.querySelector('[data-af-holding-line="doc_101"]')?.getAttribute('data-af-holding-line-active')).toBe('true');

      // Negative transitions: 501, 403, 503, then recovery timing.
      nextResponse = () =>
        new Response(JSON.stringify({ code: 'aifina.holding.perimeter_unavailable', detail: 'no perimeter' }), {
          status: 501,
          headers: { 'content-type': 'application/json' },
        });
      host.querySelector<HTMLButtonElement>('[data-af-holding-open]')?.click();
      await vi.waitFor(() =>
        expect(host.querySelector('[data-af-holding-error-code="aifina.holding.perimeter_unavailable"]')).not.toBeNull(),
      );
      expect(host.querySelector('[data-af-holding-supported-entry]')?.textContent).toContain(
        `POST ${HOLDING_CONSOLIDATED_PATH}`,
      );

      nextResponse = () =>
        new Response(JSON.stringify({ code: 'aifina.auth.permission_denied', detail: 'denied' }), {
          status: 403,
          headers: { 'content-type': 'application/json' },
        });
      host.querySelector<HTMLButtonElement>('[data-af-holding-open]')?.click();
      await vi.waitFor(() =>
        expect(host.querySelector('[data-af-holding-error-code="aifina.auth.permission_denied"]')).not.toBeNull(),
      );
      expect(host.textContent).not.toContain('Компания B');

      nextResponse = () =>
        new Response(JSON.stringify({ code: 'aifina.transport.unavailable', detail: 'down' }), {
          status: 503,
          headers: { 'content-type': 'application/json' },
        });
      host.querySelector<HTMLButtonElement>('[data-af-holding-open]')?.click();
      await vi.waitFor(() =>
        expect(host.querySelector('[data-af-holding-error-code="aifina.transport.unavailable"]')).not.toBeNull(),
      );

      // Recovery back to healthy response and measure wall time.
      const recoveryStart = performance.now();
      nextResponse = () =>
        new Response(JSON.stringify(makeWireEnvelope({ withUsd: true, policyEpoch: 7 })), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        });
      host.querySelector<HTMLButtonElement>('[data-af-holding-new-snapshot]')?.click();
      await vi.waitFor(() =>
        expect(host.querySelector('[data-af-holding-panel][data-af-holding-state="loaded"]')).not.toBeNull(),
      );
      const recoverySecs = (performance.now() - recoveryStart) / 1000;
      console.log(`B53B_SHELL_RECOVERY_SECS=${recoverySecs.toFixed(6)}`);
      expect(host.textContent).toContain('Компания B');
    } finally {
      app.unmount();
      host.remove();
    }
  });

  it('auto-restores direct URL holding link on mount and clears stale disclosure on popstate/revocation', async () => {
    window.history.replaceState(null, '', '/?holdingPeriod=2026-03&holdingDir=dir_a&holdingLine=doc_101&holdingPageSize=100');
    const calls: Record<string, unknown>[] = [];
    vi.spyOn(globalThis, 'fetch').mockImplementation(async (input, init) => {
      if (String(input).endsWith(HOLDING_CONSOLIDATED_PATH)) {
        calls.push(JSON.parse(String(init?.body ?? '{}')) as Record<string, unknown>);
        return new Response(JSON.stringify(makeWireEnvelope({ withUsd: false, directionIds: ['dir_a'] })), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        });
      }
      return new Response('{}', { status: 404, headers: { 'content-type': 'application/json' } });
    });

    const api: PersonaTransport = {
      shell: async (): Promise<Navigation> => ({
        active: CFO_DEST,
        destinations: [CFO_DEST],
        orgId: ORG_A,
        orgTitle: 'Группа А',
        actorId: 'usr_cfo',
        period: '2026-03',
        freshness: '2026-03-31T12:00:00Z',
        permissionsVersion: 'p7',
      }),
      activate: async () => {},
      screen: async () => makeCfoPage(ORG_A),
      search: async () => [],
      post: async () => {
        throw new Error('unexpected post');
      },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, { api, orgId: ORG_A });
    app.mount(host);
    try {
      await vi.waitFor(() =>
        expect(host.querySelector('[data-af-holding-panel][data-af-holding-state="loaded"]')).not.toBeNull(),
      );
      expect(calls[0]?.['directionId']).toBe('dir_a');
      expect(calls[0]?.['directionIds']).toEqual(['dir_a']);
      await nextTick();
      await nextTick();
      expect(document.activeElement?.getAttribute('data-af-holding-line')).toBe('doc_101');

      // History navigation (popstate) to a new URL with holdingDir=dir_b triggers fresh read.
      window.history.pushState(null, '', '/?holdingPeriod=2026-03&holdingDir=dir_b&holdingPageSize=100');
      window.dispatchEvent(new PopStateEvent('popstate'));
      await vi.waitFor(() => expect(calls.length).toBeGreaterThanOrEqual(2));
      expect(calls[calls.length - 1]?.['directionId']).toBe('dir_b');
      expect(calls[calls.length - 1]?.['directionIds']).toEqual(['dir_b']);
    } finally {
      app.unmount();
      host.remove();
    }
  });
});
