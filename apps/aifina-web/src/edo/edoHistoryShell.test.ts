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
import {
  createEdoHistoryController,
  readEdoHistoryRoute,
  writeEdoHistoryRoute,
  type EdoHistoryScope,
} from './edoHistory';
import { EDO_DELIVERIES_PATH, EDO_HISTORY_PATH, httpEdoHistoryTransport } from './edoHistoryHttp';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const DOC_ID = 'doc_01JDOC00000000000000000149';
const ORIG_REF = 'vault://sha256/2222222222222222222222222222222222222222222222222222222222222222';
const SCAN_REF = 'vault://sha256/1111111111111111111111111111111111111111111111111111111111111111';
const PRINT_REF = `/api/v1/docs/primary/${DOC_ID}/render-pdf`;

const ACCOUNTANT_DEST: Destination = {
  role: 'chief_accountant',
  title: 'Главный бухгалтер',
  screenKey: 'studio.chief_accountant_workspace',
  navSections: ['primary_docs', 'edo', 'approvals'],
  permissionsVersion: 'p7',
};

function makePage(orgId = ORG_A): Page {
  return {
    screen: structuredClone(fixture.chiefAccountant) as unknown as Page['screen'],
    orgId,
    orgTitle: orgId === ORG_A ? 'Организация А' : 'Организация Б',
    actorId: 'usr_acc',
    period: '2026-12',
    freshness: '2026-12-20T12:00:00Z',
  };
}

function makeWireHistory(orgId = ORG_A, includeExplicitRefs = true) {
  if (orgId !== ORG_A) {
    return {
      data: {
        documentId: DOC_ID,
        recipient: null,
        effectiveState: null,
        requiresReconciliation: false,
        titles: [],
        receipts: [],
        deliveries: [],
        originalRef: null,
        scanRef: null,
        printedViewRef: null,
        ledgerEffectsFromNotifications: 0,
        postingRequiresSeparateCommand: true,
      },
    };
  }
  return {
    data: {
      documentId: DOC_ID,
      recipient: '2BM-supplier',
      effectiveState: 'FINAL_REJECTED',
      requiresReconciliation: false,
      titles: [
        {
          envelopeId: 'env_seller',
          entityId: 'ent-149-orig',
          participant: '2BM-supplier',
          custodyRefs: [ORIG_REF],
          state: 'IN_RECEIVED_RAW',
          occurredAt: '2026-12-20T09:00:00Z',
        },
        {
          envelopeId: 'env_buyer',
          entityId: 'ent-149-reply',
          participant: '2BM-buyer',
          custodyRefs: ['vault://sha256/3333333333333333333333333333333333333333333333333333333333333333'],
          state: 'FINAL_REJECTED',
          occurredAt: '2026-12-20T11:00:00Z',
        },
      ],
      receipts: [
        {
          envelopeId: 'env_seller',
          operatorCode: 'DIADOC',
          boxId: 'box-a',
          documentId: DOC_ID,
          participant: '2BM-supplier',
          messageId: 'msg-1',
          entityId: 'ent-149-orig',
          state: 'IN_RECEIVED_RAW',
          kind: 'received',
          rank: 0,
          custodyRefs: [ORIG_REF],
          occurredAt: '2026-12-20T09:00:00Z',
          eventHistory: [{ state: 'IN_RECEIVED_RAW', occurredAt: '2026-12-20T09:00:00Z' }],
        },
      ],
      deliveries: [
        {
          deliveryKey: 'dlv_reply_1',
          jobId: 'job_1',
          state: 'FINAL_REJECTED',
          documentId: DOC_ID,
          envelopeId: 'env_seller',
          operatorCode: 'DIADOC',
          boxId: 'box-a',
          lastExchangeAt: '2026-12-20T11:00:00Z',
          reason: 'invalid_signature',
          deliveryConfirmed: false,
        },
      ],
      ...(includeExplicitRefs
        ? {
            originalRef: ORIG_REF,
            scanRef: SCAN_REF,
            printedViewRef: PRINT_REF,
          }
        : {}),
      ledgerEffectsFromNotifications: 0,
      postingRequiresSeparateCommand: true,
    },
  };
}

function makeWireDelivery() {
  return {
    data: {
      deliveryKey: 'dlv_reply_1',
      jobId: 'job_1',
      state: 'FINAL_REJECTED',
      documentId: DOC_ID,
      envelopeId: 'env_seller',
      operatorCode: 'DIADOC',
      boxId: 'box-a',
      lastExchangeAt: '2026-12-20T11:00:00Z',
      reason: 'invalid_signature',
      deliveryConfirmed: false,
    },
  };
}

function makeApi(getOrg: () => string, permsVersion: () => string): PersonaTransport {
  return {
    shell: async (): Promise<Navigation> => ({
      active: { ...ACCOUNTANT_DEST, permissionsVersion: permsVersion() },
      destinations: [{ ...ACCOUNTANT_DEST, permissionsVersion: permsVersion() }],
      orgId: getOrg(),
      orgTitle: getOrg() === ORG_A ? 'Организация А' : 'Организация Б',
      actorId: 'usr_acc',
      period: '2026-12',
      freshness: '2026-12-20T12:00:00Z',
      permissionsVersion: permsVersion(),
    }),
    activate: async () => {},
    screen: async () => makePage(getOrg()),
    search: async () => [],
    post: async () => {
      throw new Error('unexpected post');
    },
  };
}

afterEach(() => {
  document.body.innerHTML = '';
  window.history.replaceState(null, '', '/');
  vi.restoreAllMocks();
});

describe('B64b AfPersonaShell integration (direct link, focus return, session expiry, org switch)', () => {
  it('reloads direct link, renders 3 separate artifact actions, restores focus to key, and measures recovery seconds', async () => {
    let currentOrg = ORG_A;
    let currentPerm = 'p7';
    let historyCalls = 0;
    let deliveryLookupCalls = 0;

    const fetchImpl: typeof globalThis.fetch = async (url, init) => {
      const target = String(url);
      const headers = new Headers(init?.headers);
      const reqOrg = headers.get('X-Aifina-Org-Id') ?? '';
      if (target.startsWith(`${EDO_HISTORY_PATH}`)) {
        historyCalls += 1;
        return new Response(JSON.stringify(makeWireHistory(reqOrg, true)), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        });
      }
      if (target === `${EDO_DELIVERIES_PATH}/dlv_reply_1`) {
        deliveryLookupCalls += 1;
        if (reqOrg !== ORG_A) {
          return new Response(
            JSON.stringify({ status: 404, code: 'aifina.edo.delivery_not_found', detail: 'Not found' }),
            { status: 404, headers: { 'content-type': 'application/problem+json' } },
          );
        }
        return new Response(JSON.stringify(makeWireDelivery()), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        });
      }
      return new Response(JSON.stringify({ code: 'NOT_FOUND' }), {
        status: 404,
        headers: { 'content-type': 'application/json' },
      });
    };

    // Set direct link before mounting (simulates browser tab reload on deep link).
    window.history.replaceState(
      null,
      '',
      `/?section=edo&edoDoc=${encodeURIComponent(DOC_ID)}&edoDelivery=dlv_reply_1&edoFocus=env_seller`,
    );
    const parsed = readEdoHistoryRoute();
    expect(parsed).toEqual({
      section: 'edo',
      documentId: DOC_ID,
      deliveryKey: 'dlv_reply_1',
      focusKey: 'env_seller',
    });

    const t0 = performance.now();
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {
      api: makeApi(() => currentOrg, () => currentPerm),
      orgId: ORG_A,
      edoHistoryTransport: httpEdoHistoryTransport({ fetchImpl }),
    });
    app.mount(host);
    try {
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-edo-history-panel][data-af-edo-history-status="ready"]')).not.toBeNull();
        expect(host.querySelector('[data-af-edo-delivery="dlv_reply_1"]')).not.toBeNull();
      });
      await nextTick();
      await nextTick();
      const recoverySecs = (performance.now() - t0) / 1000;
      console.log(`B64B_SHELL_RECOVERY_SECS=${recoverySecs.toFixed(6)}`);

      expect(historyCalls).toBeGreaterThanOrEqual(1);
      expect(deliveryLookupCalls).toBe(1);
      expect(host.querySelector('[data-af-edo-recipient]')?.textContent).toContain('2BM-supplier');
      expect(host.querySelector('[data-af-edo-delivery="dlv_reply_1"]')?.textContent).toContain('invalid_signature');

      // All 3 artifact buttons render from live edo_history.rs fields and open separately.
      const btnOrig = host.querySelector<HTMLButtonElement>('[data-af-edo-open-original]');
      const btnScan = host.querySelector<HTMLButtonElement>('[data-af-edo-open-scan]');
      const btnPrint = host.querySelector<HTMLButtonElement>('[data-af-edo-open-print]');
      expect(btnOrig).not.toBeNull();
      expect(btnScan).not.toBeNull();
      expect(btnPrint).not.toBeNull();

      btnOrig?.click();
      await nextTick();
      expect(host.querySelector('[data-af-edo-active-artifact="edo_original"]')?.textContent).toContain(ORIG_REF);
      btnScan?.click();
      await nextTick();
      expect(host.querySelector('[data-af-edo-active-artifact="scan"]')?.textContent).toContain(SCAN_REF);
      btnPrint?.click();
      await nextTick();
      expect(host.querySelector('[data-af-edo-active-artifact="printed_view"]')?.textContent).toContain(PRINT_REF);

      // Focus returned to the direct-link target envelope element.
      const focusTarget = host.querySelector<HTMLElement>('[data-af-edo-focus="env_seller"]');
      expect(focusTarget).not.toBeNull();
      expect(document.activeElement).toBe(focusTarget);

      // Verify clean foreign-org reload on the same direct URL returns empty mailbox with zero leaked details.
      app.unmount();
      host.innerHTML = '';
      currentOrg = ORG_B;
      currentPerm = 'p8';
      const appB = createApp(AfPersonaShell, {
        api: makeApi(() => currentOrg, () => currentPerm),
        orgId: ORG_B,
        edoHistoryTransport: httpEdoHistoryTransport({ fetchImpl }),
      });
      appB.mount(host);
      try {
        await vi.waitFor(() => {
          expect(host.querySelector('[data-af-edo-history-panel]')).not.toBeNull();
        });
        expect(host.querySelector('[data-af-edo-recipient]')).toBeNull();
        expect(host.querySelector('[data-af-edo-open-original]')).toBeNull();
        expect(host.querySelector('[data-af-edo-open-scan]')).toBeNull();
        expect(host.querySelector('[data-af-edo-open-print]')).toBeNull();
      } finally {
        appB.unmount();
      }
    } finally {
      host.remove();
    }
  });

  it('preserves focus key across same-org session expiry/restore and clears it on foreign-org switch', async () => {
    const scopeA: EdoHistoryScope = {
      orgId: ORG_A,
      actorId: 'usr_acc',
      roleId: 'chief_accountant',
      permissionVersion: 'p7',
      sessionExpired: false,
      canRead: true,
      canReply: true,
      sendEnabled: true,
    };
    const fetchImpl: typeof globalThis.fetch = async (url, init) => {
      const target = String(url);
      const reqOrg = new Headers(init?.headers).get('X-Aifina-Org-Id') ?? '';
      if (target.startsWith(EDO_HISTORY_PATH)) {
        return new Response(JSON.stringify(makeWireHistory(reqOrg, true)), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        });
      }
      if (target === `${EDO_DELIVERIES_PATH}/dlv_reply_1`) {
        return new Response(JSON.stringify(makeWireDelivery()), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        });
      }
      return new Response('{}', { status: 404 });
    };

    writeEdoHistoryRoute(
      { section: 'edo', documentId: DOC_ID, deliveryKey: 'dlv_reply_1', focusKey: 'env_seller' },
      'replace',
    );
    const ctrl = createEdoHistoryController({
      transport: httpEdoHistoryTransport({ fetchImpl }),
      initialScope: scopeA,
    });

    await ctrl.restoreFromRoute();
    expect(ctrl.status.value).toBe('ready');
    expect(ctrl.focusReturnKey.value).toBe('env_seller');

    // Expire session in same org: details scrubbed, focusReturnKey preserved.
    ctrl.switchScope({ ...scopeA, sessionExpired: true });
    expect(ctrl.status.value).toBe('forbidden');
    expect(ctrl.snapshot.value).toBeNull();
    expect(ctrl.deliveries.value).toEqual([]);
    expect(ctrl.focusReturnKey.value).toBe('env_seller');

    // Restore session in same org: reloads history/queue and restores focusReturnKey.
    const restoredSame = await ctrl.restoreSession({ ...scopeA, permissionVersion: 'p8' });
    expect(restoredSame).toBe(true);
    expect(ctrl.status.value).toBe('ready');
    expect(ctrl.focusReturnKey.value).toBe('env_seller');
    expect(ctrl.selectedDelivery.value?.state).toBe('FINAL_REJECTED');

    // Switch to foreign org: must reject restore and wipe focusReturnKey, pendingAttempt, snapshot, lastSyncAt.
    const restoredForeign = await ctrl.restoreSession({ ...scopeA, orgId: ORG_B });
    expect(restoredForeign).toBe(false);
    expect(ctrl.focusReturnKey.value).toBe('');
    expect(ctrl.pendingAttempt.value).toBeNull();
    expect(ctrl.snapshot.value).toBeNull();
    expect(ctrl.lastSyncAt.value).toBeNull();
    ctrl.dispose();
  });

  it('primary_accountant restores direct link ?section=edo, clears URL on incoming handoff, handles popstate back, drops stale org response, and enforces p8 revocation', async () => {
    const PRIMARY_DEST: Destination = {
      role: 'primary_accountant',
      title: 'Бухгалтер по первичке',
      screenKey: 'primary_accountant',
      navSections: ['primary_docs', 'edo', 'bank_statements', 'parties', 'recon'],
      permissionsVersion: 'p7',
    };
    let currentOrg = ORG_A;
    let currentPerm = 'p7';
    let holdFirstOrgAResponse = false;
    const delayedOrgA: { resolve: ((res: Response) => void) | null } = { resolve: null };
    const requestedOrgs: string[] = [];

    const fetchImpl: typeof globalThis.fetch = async (url, init) => {
      const target = String(url);
      const reqOrg = new Headers(init?.headers).get('X-Aifina-Org-Id') ?? '';
      if (target.startsWith(EDO_HISTORY_PATH)) {
        requestedOrgs.push(reqOrg);
        if (holdFirstOrgAResponse && reqOrg === ORG_A) {
          holdFirstOrgAResponse = false;
          return new Promise<Response>((resolve) => {
            delayedOrgA.resolve = resolve;
          });
        }
        if (currentPerm === 'p8') {
          return new Response(
            JSON.stringify({ status: 403, code: 'aifina.authz.forbidden', detail: 'Access revoked' }),
            { status: 403, headers: { 'content-type': 'application/problem+json' } },
          );
        }
        return new Response(
          JSON.stringify({
            data: {
              documentId: null,
              recipient: null,
              effectiveState: null,
              requiresReconciliation: false,
              titles: [],
              receipts: [],
              deliveries: [],
              originalRef: null,
              scanRef: null,
              printedViewRef: null,
              ledgerEffectsFromNotifications: 0,
              postingRequiresSeparateCommand: true,
            },
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }
      return new Response('{}', { status: 404, headers: { 'content-type': 'application/json' } });
    };
    const api: PersonaTransport = {
      shell: async () => ({
        active: { ...PRIMARY_DEST, permissionsVersion: currentPerm },
        destinations: [{ ...PRIMARY_DEST, permissionsVersion: currentPerm }],
        orgId: currentOrg,
        orgTitle: currentOrg === ORG_A ? 'Организация А' : 'Организация Б',
        actorId: 'usr_prim',
        period: '2026-12',
        freshness: '2026-12-20T12:00:00Z',
        permissionsVersion: currentPerm,
      }),
      activate: async () => {},
      screen: async () => makePage(currentOrg),
      search: async () => [],
      post: async () => {
        throw new Error('unexpected write post');
      },
    };

    // 1. Direct link /?section=edo restores primary_accountant EDO mailbox immediately without signing UI.
    window.history.replaceState(null, '', '/?section=edo');
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {
      api,
      orgId: ORG_A,
      edoHistoryTransport: httpEdoHistoryTransport({ fetchImpl }),
    });
    app.mount(host);
    try {
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-edo-history-panel]')).not.toBeNull();
        expect(host.querySelector('[data-af-edo-check-connection]')).not.toBeNull();
      });
      expect(host.querySelector('[data-af-ukep-panel]')).toBeNull();
      expect(host.querySelector('[data-af-edo-check-connection]')?.textContent).toContain('Проверить подключение');

      // 2. Click «Разобрать входящий»: opens AfOcrMatchPanel AND clears stale ?section=edo from URL.
      const openMatch = host.querySelector<HTMLButtonElement>('[data-af-edo-open-match]');
      expect(openMatch?.textContent).toContain('Разобрать входящий');
      openMatch!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-ocr-panel]')).not.toBeNull();
      });
      expect(window.location.search).not.toContain('section=edo');

      // 3. Browser Back (popstate) returns to /?section=edo and reopens AfEdoHistoryPanel.
      window.history.back();
      await vi.waitFor(() => {
        expect(window.location.search).toContain('section=edo');
        expect(host.querySelector('[data-af-edo-history-panel]')).not.toBeNull();
      });

      // 4. Stale Org A response arriving after switching to Org B must NOT leak Org A recipient/data.
      app.unmount();
      host.innerHTML = '';
      window.history.replaceState(null, '', '/?section=edo');
      const reqsBeforeDelayed = requestedOrgs.length;
      holdFirstOrgAResponse = true;
      currentOrg = ORG_A;
      const appDelayed = createApp(AfPersonaShell, {
        api,
        orgId: ORG_A,
        edoHistoryTransport: httpEdoHistoryTransport({ fetchImpl }),
      });
      appDelayed.mount(host);
      await vi.waitFor(() => {
        expect(requestedOrgs.length).toBeGreaterThan(reqsBeforeDelayed);
      });
      appDelayed.unmount();
      host.innerHTML = '';
      currentOrg = ORG_B;
      const appB = createApp(AfPersonaShell, {
        api,
        orgId: ORG_B,
        edoHistoryTransport: httpEdoHistoryTransport({ fetchImpl }),
      });
      appB.mount(host);
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-edo-history-panel]')).not.toBeNull();
      });
      delayedOrgA.resolve?.(
        new Response(JSON.stringify(makeWireHistory(ORG_A, true)), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        }),
      );
      await nextTick();
      await nextTick();
      expect(host.querySelector('[data-af-edo-recipient]')).toBeNull();
      appB.unmount();

      // 5. Revocation p8 denies access cleanly with zero leaked details.
      host.innerHTML = '';
      window.history.replaceState(null, '', '/?section=edo');
      currentOrg = ORG_A;
      currentPerm = 'p8';
      const appRevoked = createApp(AfPersonaShell, {
        api,
        orgId: ORG_A,
        edoHistoryTransport: httpEdoHistoryTransport({ fetchImpl }),
      });
      appRevoked.mount(host);
      await vi.waitFor(() => {
        expect(
          host
            .querySelector('[data-af-edo-history-panel]')
            ?.getAttribute('data-af-edo-history-status'),
        ).toBe('forbidden');
      });
      expect(host.querySelector('[data-af-edo-recipient]')).toBeNull();
      expect(host.querySelector('[data-af-ukep-panel]')).toBeNull();
      appRevoked.unmount();
    } finally {
      app.unmount();
      host.remove();
    }
  });
});
