// @vitest-environment happy-dom
import { createApp, h, nextTick } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  createEdoHistoryController,
  resolveNextMonotonicEdoState,
  type EdoDeliveryRecord,
  type EdoHistoryController,
  type EdoHistoryScope,
  type EdoHistorySnapshot,
  type EdoHistoryTransportPort,
} from './edoHistory';
import { httpEdoHistoryTransport } from './edoHistoryHttp';
import { AfEdoHistoryPanel } from './AfEdoHistoryPanel';

let mountedApp: ReturnType<typeof createApp> | null = null;
let rootEl: HTMLDivElement | null = null;

function mountPanel(ctrl: EdoHistoryController): HTMLDivElement {
  rootEl = document.createElement('div');
  document.body.appendChild(rootEl);
  mountedApp = createApp({
    render: () => h(AfEdoHistoryPanel, { controller: ctrl }),
  });
  mountedApp.mount(rootEl);
  return rootEl;
}

afterEach(() => {
  if (mountedApp) {
    mountedApp.unmount();
    mountedApp = null;
  }
  if (rootEl) {
    rootEl.remove();
    rootEl = null;
  }
});

function mkScope(overrides: Partial<EdoHistoryScope> = {}): EdoHistoryScope {
  return {
    orgId: 'org_01JTESTORG0000000000000001',
    actorId: 'usr_01JTESTACT0000000000000001',
    roleId: 'chief_accountant',
    permissionVersion: 'v4',
    sessionExpired: false,
    canRead: true,
    canReply: true,
    sendEnabled: true,
    ...overrides,
  };
}

function mkSnapshot(overrides: Partial<EdoHistorySnapshot> = {}): EdoHistorySnapshot {
  return {
    documentId: 'doc_01JDOC00000000000000000001',
    recipient: '2BM-7707083893',
    effectiveState: 'OPERATOR_ACCEPTED',
    requiresReconciliation: false,
    titles: [
      {
        envelopeId: 'env_seller',
        entityId: 'ent_1',
        participant: 'seller_box',
        custodyRefs: ['blob://seller-title-1'],
        state: 'OPERATOR_ACCEPTED',
        occurredAt: '2026-12-20T10:00:00Z',
      },
      {
        envelopeId: 'env_buyer',
        entityId: 'ent_2',
        participant: 'buyer_box',
        custodyRefs: ['blob://buyer-title-2'],
        state: 'OPERATOR_ACCEPTED',
        occurredAt: '2026-12-20T10:05:00Z',
      },
    ],
    receipts: [
      {
        envelopeId: 'env_seller',
        operatorCode: 'diadoc',
        boxId: 'box_main',
        documentId: 'doc_01JDOC00000000000000000001',
        participant: '2BM-7707083893',
        messageId: 'msg_1',
        entityId: 'ent_1',
        state: 'OPERATOR_ACCEPTED',
        kind: 'accepted',
        rank: 1,
        custodyRefs: ['blob://seller-title-1'],
        occurredAt: '2026-12-20T10:00:00Z',
        eventHistory: [{ state: 'OPERATOR_ACCEPTED', occurredAt: '2026-12-20T10:00:00Z' }],
      },
    ],
    deliveries: [],
    ledgerEffectsFromNotifications: 0,
    postingRequiresSeparateCommand: true,
    lastExchangeAt: '2026-12-20T10:05:00Z',
    originalRef: 'blob://edo-original-xml',
    scanRef: 'blob://scan-pdf',
    printedViewRef: 'blob://print-pdf',
    ...overrides,
  };
}

describe('B64b EDO exchange history, titles, and delivery queue in Vue (Z149, Z153, Z154)', () => {
  it('Z149: separates original, scan, and printed view; keeps ledgerEffectsFromNotifications = 0; handles empty mailbox', async () => {
    const emptySnap = mkSnapshot({ titles: [], receipts: [], deliveries: [], effectiveState: null });
    const fullSnap = mkSnapshot();
    const transport: EdoHistoryTransportPort = {
      readHistory: vi.fn().mockResolvedValueOnce(emptySnap).mockResolvedValueOnce(fullSnap),
      readDeliveries: vi.fn(async () => []),
      lookupDelivery: vi.fn(),
      triggerSync: vi.fn(),
      sendUniversalMessage: vi.fn(),
    };
    const ctrl = createEdoHistoryController({ transport, initialScope: mkScope() });
    const el = mountPanel(ctrl);

    await ctrl.loadHistory();
    await nextTick();
    expect(ctrl.status.value).toBe('empty');
    expect(el.querySelector('[data-af-edo-check-connection]')).not.toBeNull();

    await ctrl.loadHistory('doc_01JDOC00000000000000000001');
    await nextTick();
    expect(ctrl.status.value).toBe('ready');
    expect(ctrl.snapshot.value?.ledgerEffectsFromNotifications).toBe(0);
    expect(el.querySelector('[data-af-edo-titles]')?.textContent).toContain('env_seller');
    expect(el.querySelector('[data-af-edo-titles]')?.textContent).toContain('env_buyer');
    expect(el.querySelector('[data-af-edo-recipient]')?.textContent).toContain('2BM-7707083893');

    (el.querySelector('[data-af-edo-open-original]') as HTMLButtonElement).click();
    await nextTick();
    expect(ctrl.activeArtifact.value).toEqual({
      kind: 'edo_original',
      ref: 'blob://edo-original-xml',
    });
    (el.querySelector('[data-af-edo-open-scan]') as HTMLButtonElement).click();
    await nextTick();
    expect(ctrl.activeArtifact.value).toEqual({ kind: 'scan', ref: 'blob://scan-pdf' });
    (el.querySelector('[data-af-edo-open-print]') as HTMLButtonElement).click();
    await nextTick();
    expect(ctrl.activeArtifact.value).toEqual({ kind: 'printed_view', ref: 'blob://print-pdf' });
  });

  it('Z153: surfaces 503 with lastExchangeAt, blocks blind resend after 504, recovers via queue lookup', async () => {
    const rejectedDelivery: EdoDeliveryRecord = {
      deliveryKey: 'dlv_reply_1',
      jobId: 'job_1',
      state: 'FINAL_REJECTED',
      documentId: 'doc_1',
      envelopeId: 'env_seller',
      operatorCode: 'diadoc',
      boxId: 'box_main',
      lastExchangeAt: '2026-12-20T11:00:00Z',
      reason: 'invalid_signature',
      deliveryConfirmed: false,
    };
    const sendFn = vi
      .fn()
      .mockRejectedValueOnce({
        status: 503,
        code: 'aifina.edo.unavailable',
        message: 'EDO gateway unavailable',
        lastExchangeAt: '2026-12-20T09:50:00Z',
      })
      .mockRejectedValueOnce({
        status: 504,
        code: 'aifina.net.timeout',
        message: 'Timeout after enqueue',
      });
    const transport: EdoHistoryTransportPort = {
      readHistory: vi.fn(async () => mkSnapshot()),
      readDeliveries: vi.fn(async () => [rejectedDelivery]),
      lookupDelivery: vi.fn(async () => rejectedDelivery),
      triggerSync: vi.fn(async () => ({
        jobId: 'job_sync_1',
        deliveryKey: 'sync_1',
        status: 'QUEUED',
      })),
      sendUniversalMessage: sendFn,
    };
    const ctrl = createEdoHistoryController({ transport, initialScope: mkScope() });

    // 503 gateway unavailable preserves lastExchangeAt.
    expect(
      await ctrl.sendReply({ envelopeId: 'env_seller', attemptKey: 'dlv_reply_1', code: 'US1999' }),
    ).toBeNull();
    expect(ctrl.status.value).toBe('gateway_unavailable');
    expect(ctrl.lastSyncAt.value).toBe('2026-12-20T09:50:00Z');

    // 504 unknown outcome blocks blind resend until queue is checked.
    expect(
      await ctrl.sendReply({ envelopeId: 'env_seller', attemptKey: 'dlv_reply_1', code: 'US1999' }),
    ).toBeNull();
    expect(ctrl.status.value).toBe('pending_queue_check');
    expect(ctrl.pendingAttempt.value?.state).toBe('unknown_outcome');

    expect(
      await ctrl.sendReply({ envelopeId: 'env_seller', attemptKey: 'dlv_reply_1', code: 'US1999' }),
    ).toBeNull();
    expect(ctrl.errorCode.value).toBe('aifina.edo.delivery_outcome_unknown');
    expect(sendFn).toHaveBeenCalledTimes(2);

    // Rollback mode disables sending while leaving queue check available.
    ctrl.switchScope(mkScope({ sendEnabled: false }));
    expect(ctrl.sendDisabledRollback.value).toBe(true);
    const list = await ctrl.checkQueue('dlv_reply_1');
    expect(list[0]?.state).toBe('FINAL_REJECTED');
    expect(list[0]?.reason).toBe('invalid_signature');
    expect(ctrl.pendingAttempt.value).toBeNull();
  });

  it('Z154: monotonic state never downgrades FINAL_REJECTED; role revocation hides details', async () => {
    expect(resolveNextMonotonicEdoState('FINAL_REJECTED', 'DELIVERED')).toBe('FINAL_REJECTED');
    expect(resolveNextMonotonicEdoState('OPERATOR_ACCEPTED', 'DISCREPANCY')).toBe('DISCREPANCY');
    expect(resolveNextMonotonicEdoState('DISCREPANCY', 'FINAL_REJECTED')).toBe('FINAL_REJECTED');

    const transport: EdoHistoryTransportPort = {
      readHistory: vi
        .fn()
        .mockResolvedValueOnce(mkSnapshot({ effectiveState: 'FINAL_REJECTED' }))
        .mockResolvedValueOnce(mkSnapshot({ effectiveState: 'DELIVERED' })),
      readDeliveries: vi.fn(async () => []),
      lookupDelivery: vi.fn(),
      triggerSync: vi.fn(),
      sendUniversalMessage: vi.fn(),
    };
    const ctrl = createEdoHistoryController({ transport, initialScope: mkScope() });
    await ctrl.loadHistory('doc_01JDOC00000000000000000001');
    expect(ctrl.snapshot.value?.effectiveState).toBe('FINAL_REJECTED');

    // Late replay cannot revert FINAL_REJECTED back to DELIVERED.
    await ctrl.loadHistory('doc_01JDOC00000000000000000001');
    expect(ctrl.snapshot.value?.effectiveState).toBe('FINAL_REJECTED');

    // Revocation hides details immediately.
    ctrl.switchScope(mkScope({ canRead: false, canReply: false }));
    expect(ctrl.status.value).toBe('forbidden');
    expect(ctrl.snapshot.value).toBeNull();
  });

  it('HTTP adapter matches edo.rs routes, parses 503 lastExchangeAt hint, excludes reply fields on sync', async () => {
    const calls: Array<{ url: string; method: string; body?: string; headers: Record<string, string> }> = [];
    const fetchImpl: typeof globalThis.fetch = async (url, init) => {
      calls.push({
        url: String(url),
        method: init?.method ?? 'GET',
        headers: (init?.headers ?? {}) as Record<string, string>,
        ...(typeof init?.body === 'string' ? { body: init.body } : {}),
      });
      if (String(url).includes('/sync/trigger')) {
        return new Response(
          JSON.stringify({
            status: 503,
            code: 'aifina.edo.unavailable',
            detail: 'EDO gateway unavailable',
            hint: 'reason=gateway_unavailable;lastExchangeAt=2026-12-20T08:00:00Z;queued=false',
          }),
          { status: 503, headers: { 'content-type': 'application/problem+json' } },
        );
      }
      return new Response(JSON.stringify({ data: mkSnapshot() }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      });
    };

    const http = httpEdoHistoryTransport({ baseUrl: 'https://api.test', fetchImpl });
    const snap = await http.readHistory({
      orgId: 'org_01JTESTORG0000000000000001',
      documentId: 'doc_1',
    });
    expect(snap.documentId).toBe('doc_01JDOC00000000000000000001');
    expect(calls[0]?.url).toBe('https://api.test/api/v1/edo/history?documentId=doc_1');

    // Sync excludes reply fields and surfaces 503 lastExchangeAt hint.
    await expect(
      http.triggerSync({
        orgId: 'org_01JTESTORG0000000000000001',
        attemptKey: 'sync_1',
        operatorCode: 'diadoc',
        boxId: 'box_1',
      }),
    ).rejects.toMatchObject({
      status: 503,
      code: 'aifina.edo.unavailable',
      lastExchangeAt: '2026-12-20T08:00:00Z',
    });
    const syncBody = JSON.parse(calls[1]?.body ?? '{}') as Record<string, unknown>;
    expect(Object.keys(syncBody).sort()).toEqual(['boxId', 'operatorCode']);
    expect(calls[1]?.headers['Idempotency-Key']).toBe('sync_1');
  });

  it('B64B-HTTP-01: parses live edo_history.rs JSON both without and with explicit originalRef/scanRef/printedViewRef', async () => {
    const docId = 'doc_01JDOC00000000000000000099';
    const legacyWirePayload = {
      data: {
        documentId: docId,
        recipient: '2BM-supplier',
        effectiveState: 'OPERATOR_ACCEPTED',
        requiresReconciliation: false,
        titles: [
          {
            envelopeId: 'env_print',
            entityId: 'ent-149-print',
            participant: '2BM-supplier',
            custodyRefs: ['vault://sha256/3333333333333333333333333333333333333333333333333333333333333333'],
            state: 'OPERATOR_ACCEPTED',
            occurredAt: '2026-12-20T09:05:00Z',
          },
          {
            envelopeId: 'env_orig',
            entityId: 'ent-149-orig',
            participant: '2BM-supplier',
            custodyRefs: ['vault://sha256/2222222222222222222222222222222222222222222222222222222222222222'],
            state: 'IN_RECEIVED_RAW',
            occurredAt: '2026-12-20T09:00:00Z',
          },
        ],
        receipts: [
          {
            envelopeId: 'env_orig',
            operatorCode: 'DIADOC',
            boxId: 'box-a',
            documentId: docId,
            participant: '2BM-supplier',
            messageId: 'msg-149-1',
            entityId: 'ent-149-orig',
            state: 'IN_RECEIVED_RAW',
            kind: 'received',
            rank: 0,
            custodyRefs: ['vault://sha256/2222222222222222222222222222222222222222222222222222222222222222'],
            occurredAt: '2026-12-20T09:00:00Z',
            eventHistory: [{ state: 'IN_RECEIVED_RAW', occurredAt: '2026-12-20T09:00:00Z' }],
          },
        ],
        deliveries: [],
        ledgerEffectsFromNotifications: 0,
        postingRequiresSeparateCommand: true,
      },
    };
    const fullWirePayload = {
      data: {
        ...legacyWirePayload.data,
        originalRef: 'vault://sha256/2222222222222222222222222222222222222222222222222222222222222222',
        scanRef: 'vault://sha256/1111111111111111111111111111111111111111111111111111111111111111',
        printedViewRef: `/api/v1/docs/primary/${docId}/render-pdf`,
      },
    };
    let useFull = false;
    const fetchImpl: typeof globalThis.fetch = async () =>
      new Response(JSON.stringify(useFull ? fullWirePayload : legacyWirePayload), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      });

    const http = httpEdoHistoryTransport({ baseUrl: 'https://api.test', fetchImpl });
    const ctrl = createEdoHistoryController({ transport: http, initialScope: mkScope() });
    const el = mountPanel(ctrl);

    // Legacy backend response WITHOUT originalRef/scanRef/printedViewRef fields:
    await ctrl.loadHistory(docId);
    await nextTick();
    expect(el.querySelector('[data-af-edo-open-original]')).not.toBeNull();
    expect(el.querySelector('[data-af-edo-open-print]')).not.toBeNull();
    expect(el.querySelector('[data-af-edo-open-scan]')).toBeNull();
    (el.querySelector('[data-af-edo-open-original]') as HTMLButtonElement).click();
    expect(ctrl.activeArtifact.value).toEqual({
      kind: 'edo_original',
      ref: 'vault://sha256/2222222222222222222222222222222222222222222222222222222222222222',
    });
    (el.querySelector('[data-af-edo-open-print]') as HTMLButtonElement).click();
    expect(ctrl.activeArtifact.value).toEqual({
      kind: 'printed_view',
      ref: `/api/v1/docs/primary/${docId}/render-pdf`,
    });

    // Updated backend response WITH explicit originalRef/scanRef/printedViewRef fields:
    useFull = true;
    await ctrl.loadHistory(docId);
    await nextTick();
    expect(el.querySelector('[data-af-edo-open-original]')).not.toBeNull();
    expect(el.querySelector('[data-af-edo-open-scan]')).not.toBeNull();
    expect(el.querySelector('[data-af-edo-open-print]')).not.toBeNull();
    (el.querySelector('[data-af-edo-open-scan]') as HTMLButtonElement).click();
    expect(ctrl.activeArtifact.value).toEqual({
      kind: 'scan',
      ref: 'vault://sha256/1111111111111111111111111111111111111111111111111111111111111111',
    });
  });
});
