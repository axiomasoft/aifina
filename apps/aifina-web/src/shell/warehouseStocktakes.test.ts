// @vitest-environment happy-dom
import {createApp, h, nextTick, ref} from 'vue';
import {describe, expect, it, vi} from 'vitest';
import {
  WAREHOUSE_STOCKTAKES_EMPTY_ACTION_LABEL,
  WAREHOUSE_STOCKTAKES_FORBIDDEN_MESSAGE,
  WAREHOUSE_STOCKTAKES_INCOMPLETE_NOTE,
  WAREHOUSE_STOCKTAKES_ROUTE_REVOKED_MESSAGE,
  WAREHOUSE_STOCKTAKES_SCREEN_ID,
  WarehouseStocktakesPanel,
  buildStocktakeApproveUrl,
  buildStocktakeGetUrl,
  buildStocktakeRecordUrl,
  buildStocktakeReturnUrl,
  buildStocktakesListUrl,
  createStocktakeHttpClient,
  formatStocktakeShortageMicro,
  parseStocktakeList,
  parseStocktakeRecord,
  readWarehouseStocktakesRoute,
  writeWarehouseStocktakesRoute,
  type StocktakePanelStatus,
  type StocktakePendingAction,
  type StocktakeRecord,
} from './warehouseStocktakes';
import AfPersonaShell from './AfPersonaShell.vue';
import {parsePrefixedUlid} from '../transport/apiClient';
import type {Destination, Navigation, Page, PersonaTransport} from './personaTransport';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const WH_A = 'whs_01J00000000000000000000001';
const ITEM_A = 'itm_01J00000000000000000000001';
const SKU_A = 'sku_01J00000000000000000000001';
const ACC_A = 'acc_01J00000000000000000000001';
const MEM_1 = 'mem_01J00000000000000000000001';
const MEM_2 = 'mem_01J00000000000000000000002';
const MEM_3 = 'mem_01J00000000000000000000003';
const USR_1 = 'usr_01J00000000000000000000001';
const USR_2 = 'usr_01J00000000000000000000002';
const USR_3 = 'usr_01J00000000000000000000003';
const STK_V1 = 'stk_01J00000000000000000000001';
const STK_V2 = 'stk_01J00000000000000000000002';
const JRN_1 = 'jrn_01J00000000000000000000001';

function makeRecord(overrides: Partial<StocktakeRecord> = {}): StocktakeRecord {
  return {
    stocktakeId: STK_V2,
    orgId: ORG_A,
    status: 'CLOSED',
    revision: 2,
    previousStocktakeId: STK_V1,
    supersededByStocktakeId: null,
    returnReason: null,
    returnedBy: null,
    previousReturnReason: 'Recheck shelf',
    itemId: ITEM_A,
    itemVariantId: SKU_A,
    warehouseId: WH_A,
    custody: 'OWN',
    commission: {members: [MEM_1, MEM_2], accountId: ACC_A, method: 'FIFO'},
    quorum: 2,
    attestedMembers: [MEM_1, MEM_2],
    attestedActors: [USR_1, USR_2],
    quorumMet: true,
    recorder: USR_1,
    recorderMembershipId: MEM_1,
    approverMembershipId: MEM_3,
    approverUserId: USR_3,
    postingEntryId: JRN_1,
    snapshotSeq: '10',
    bookQtyMicro: '3000000',
    rawQtyMicro: '2000000',
    adjustedQtyMicro: '2000000',
    varianceQtyMicro: '-1000000',
    ...overrides,
  };
}

describe('L58 · warehouseStocktakes HTTP contract & Z224 UI', () => {
  it('builds live inventory stocktake URLs and rejects numeric qty/foreign org', () => {
    expect(buildStocktakesListUrl({status: 'OPEN', warehouseId: WH_A, limit: 20}))
      .toBe(`/api/v1/inventory/stocktakes?status=OPEN&warehouseId=${WH_A}&limit=20`);
    expect(buildStocktakeGetUrl(STK_V1)).toBe(`/api/v1/inventory/stocktakes/${STK_V1}`);
    expect(buildStocktakeRecordUrl(STK_V1)).toBe(`/api/v1/inventory/stocktakes/${STK_V1}/record`);
    expect(buildStocktakeReturnUrl(STK_V1)).toBe(`/api/v1/inventory/stocktakes/${STK_V1}/return`);
    expect(buildStocktakeApproveUrl(STK_V2)).toBe(`/api/v1/inventory/stocktakes/${STK_V2}/approve`);

    expect(parseStocktakeRecord(makeRecord(), ORG_A)?.stocktakeId).toBe(STK_V2);
    expect(parseStocktakeRecord(makeRecord(), ORG_B)).toBeNull();
    expect(parseStocktakeRecord({...makeRecord(), bookQtyMicro: 3000000}, ORG_A)).toBeNull();
    expect(
      parseStocktakeList({orgId: ORG_A, permissionsVersion: 'p7', items: [makeRecord()], complete: true, nextCursor: null}, ORG_A)?.items,
    ).toHaveLength(1);
    expect(
      parseStocktakeList({orgId: ORG_B, permissionsVersion: 'p7', items: [makeRecord()], complete: true, nextCursor: null}, ORG_A),
    ).toBeNull();
  });

  it('handles Z224 SOD-07 403, lost response unknownOutcome, and same-key retry', async () => {
    const fetchMock = vi.fn<typeof fetch>()
      .mockResolvedValueOnce(
        new Response(
          JSON.stringify({
            code: 'aifina.auth.sod_conflict',
            detail: 'SOD-07 violation',
            correlationId: 'req_01J00000000000000000000001',
          }),
          {status: 403, headers: {'content-type': 'application/json'}},
        ),
      )
      .mockRejectedValueOnce(new Error('network drop'))
      .mockResolvedValueOnce(
        new Response(
          JSON.stringify({data: {aggregateId: STK_V2}, meta: {idempotencyReplayed: true}}),
          {status: 200, headers: {'content-type': 'application/json'}},
        ),
      );
    const client = createStocktakeHttpClient(fetchMock);

    const sodDenied = await client.approve(STK_V2, 'idem-self');
    expect(sodDenied.ok).toBe(false);
    if (!sodDenied.ok) {
      expect(sodDenied.error.status).toBe(403);
      expect(sodDenied.error.code).toBe('aifina.auth.sod_conflict');
      expect(sodDenied.error.unknownOutcome).toBe(false);
    }

    const dropped = await client.approve(STK_V2, 'idem-chief-2');
    expect(dropped.ok).toBe(false);
    if (!dropped.ok) {
      expect(dropped.error.unknownOutcome).toBe(true);
    }

    const replayed = await client.approve(STK_V2, 'idem-chief-2');
    expect(replayed).toEqual({ok: true, data: {aggregateId: STK_V2}, idempotencyReplayed: true});
    const lastHeaders = fetchMock.mock.calls[2]?.[1]?.headers as Record<string, string>;
    expect(lastHeaders['idempotency-key']).toBe('idem-chief-2');
  });

  it('renders V2 reconciliation fields, V1 history jump, pending banner, and fail-closed p8', async () => {
    const v1 = makeRecord({
      stocktakeId: STK_V1,
      status: 'RETURNED',
      revision: 1,
      previousStocktakeId: null,
      supersededByStocktakeId: STK_V2,
      returnReason: 'Recheck shelf',
      returnedBy: USR_3,
      previousReturnReason: null,
      approverMembershipId: null,
      approverUserId: null,
      postingEntryId: null,
    });
    const v2 = makeRecord();
    const onSelectSheet = vi.fn();
    const onCheckPending = vi.fn();
    const onRetryPending = vi.fn();
    const onClearPending = vi.fn();

    const status = ref<StocktakePanelStatus>('ready');
    const items = ref<StocktakeRecord[]>([v2, v1]);
    const selected = ref<StocktakeRecord | null>(v2);
    const pendingAction = ref<StocktakePendingAction | null>({
      action: 'approve',
      stocktakeId: STK_V2,
      idempotencyKey: 'idem-chief-2',
      payload: {stocktakeId: STK_V2},
    });
    const host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp({
      render: () =>
        h(WarehouseStocktakesPanel, {
          status: status.value,
          items: items.value,
          selected: selected.value,
          complete: true,
          canRecord: false,
          canApprove: true,
          pendingAction: pendingAction.value,
          error: '',
          supportRef: '',
          notice: '',
          onSelectStatusFilter: vi.fn(),
          onSelectSheet,
          onRecordCount: vi.fn(),
          onOpenRevision: vi.fn(),
          onReturnSheet: vi.fn(),
          onApproveSheet: vi.fn(),
          onCheckPending,
          onRetryPending,
          onClearPending,
          onLoadMore: vi.fn(),
          onReload: vi.fn(),
        }),
    });
    try {
      app.mount(host);
      await nextTick();

      expect(host.querySelector('[data-af-stk-warehouse]')?.textContent).toBe(WH_A);
      expect(host.querySelector('[data-af-stk-method]')?.textContent).toBe('FIFO');
      expect(host.querySelector('[data-af-stk-account]')?.textContent).toBe(ACC_A);
      expect(host.querySelector('[data-af-stk-members]')?.textContent).toBe(`${MEM_1}, ${MEM_2}`);
      expect(host.querySelector('[data-af-stk-recorder]')?.textContent).toBe(USR_1);
      expect(host.querySelector('[data-af-stk-approver]')?.textContent).toBe(USR_3);
      expect(host.querySelector('[data-af-stk-posting]')?.textContent).toBe(JRN_1);
      expect(host.querySelector('[data-af-stk-return-reason]')?.textContent).toBe('Recheck shelf');

      (host.querySelector(`[data-af-stk-open-prev="${STK_V1}"]`) as HTMLButtonElement).click();
      expect(onSelectSheet).toHaveBeenCalledWith(STK_V1);

      (host.querySelector('[data-af-stk-check-pending]') as HTMLButtonElement).click();
      (host.querySelector('[data-af-stk-retry-pending]') as HTMLButtonElement).click();
      (host.querySelector('[data-af-stk-clear-pending]') as HTMLButtonElement).click();
      expect(onCheckPending).toHaveBeenCalledTimes(1);
      expect(onRetryPending).toHaveBeenCalledTimes(1);
      expect(onClearPending).toHaveBeenCalledTimes(1);

      status.value = 'forbidden';
      items.value = [];
      selected.value = null;
      pendingAction.value = null;
      await nextTick();
      expect(host.querySelector('[data-af-stk-forbidden]')?.textContent).toContain(
        WAREHOUSE_STOCKTAKES_FORBIDDEN_MESSAGE,
      );
      expect(host.querySelector('[data-af-stk-table]')).toBeNull();
      expect(host.querySelector('[data-af-stk-detail]')).toBeNull();
    } finally {
      app.unmount();
      host.remove();
    }
  });

  it('Z218: exact shortage 1000000 microunits, empty action, incomplete note, lost response -> 1 fact V1, return with 0 writeoffs, and AfPersonaShell popstate/p8', async () => {
    expect(formatStocktakeShortageMicro('-1000000')).toBe('1000000');
    expect(formatStocktakeShortageMicro('0')).toBeNull();
    expect(formatStocktakeShortageMicro('500')).toBeNull();

    window.history.replaceState({}, '', '/?section=stock');
    writeWarehouseStocktakesRoute({section: 'stocktakes', status: 'OPEN', warehouseId: WH_A, stocktakeId: STK_V1}, 'replace');
    expect(readWarehouseStocktakesRoute()).toEqual({
      section: 'stocktakes',
      status: 'OPEN',
      warehouseId: WH_A,
      stocktakeId: STK_V1,
    });

    const v1Open = makeRecord({
      stocktakeId: STK_V1,
      status: 'OPEN',
      revision: 1,
      previousStocktakeId: null,
      supersededByStocktakeId: null,
      returnReason: null,
      returnedBy: null,
      previousReturnReason: null,
      approverMembershipId: null,
      approverUserId: null,
      postingEntryId: null,
      bookQtyMicro: '3000000',
      rawQtyMicro: '2000000',
      adjustedQtyMicro: '2000000',
      varianceQtyMicro: '-1000000',
    });
    const v1Returned = makeRecord({
      ...v1Open,
      status: 'RETURNED',
      returnReason: 'Пересчитать полку',
      returnedBy: USR_3,
    });

    let phase: 'empty' | 'incomplete' | 'open' | 'returned' | 'revoked' = 'empty';
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async (input, init) => {
      const url = String(input);
      if (url === '/api/v1/inventory/stocktakes' || url.startsWith('/api/v1/inventory/stocktakes?')) {
        if (phase === 'revoked') {
          return new Response(
            JSON.stringify({code: 'aifina.auth.permission_denied', correlationId: 'req_01J000000000000000000000Z1'}),
            {status: 403, headers: {'content-type': 'application/json'}},
          );
        }
        if (phase === 'empty') {
          return new Response(
            JSON.stringify({orgId: ORG_A, permissionsVersion: 'p7', items: [], complete: true, nextCursor: null}),
            {status: 200, headers: {'content-type': 'application/json'}},
          );
        }
        const row = phase === 'returned' ? v1Returned : v1Open;
        return new Response(
          JSON.stringify({
            orgId: ORG_A,
            permissionsVersion: 'p7',
            items: [row],
            complete: phase !== 'incomplete',
            nextCursor: phase === 'incomplete' ? STK_V1 : null,
          }),
          {status: 200, headers: {'content-type': 'application/json'}},
        );
      }
      if (url === `/api/v1/inventory/stocktakes/${STK_V1}`) {
        if (phase === 'revoked') {
          return new Response(
            JSON.stringify({code: 'aifina.auth.permission_denied', correlationId: 'req_01J000000000000000000000Z1'}),
            {status: 403, headers: {'content-type': 'application/json'}},
          );
        }
        const row = phase === 'returned' ? v1Returned : v1Open;
        return new Response(JSON.stringify(row), {status: 200, headers: {'content-type': 'application/json'}});
      }
      if (url === `/api/v1/inventory/stocktakes/${STK_V1}/record` && init?.method === 'POST') {
        return new Response(
          JSON.stringify({data: {aggregateId: STK_V1}, meta: {idempotencyReplayed: true}}),
          {status: 200, headers: {'content-type': 'application/json'}},
        );
      }
      return new Response(JSON.stringify({orgId: ORG_A, items: []}), {
        status: 200,
        headers: {'content-type': 'application/json'},
      });
    });

    const dest: Destination = {
      role: 'warehouse_marketplace',
      title: 'Склад и площадки',
      screenKey: 'warehouse_marketplace',
      navSections: ['stock', 'movements', 'stocktakes', 'sellers'],
      rowHeightPx: 40,
    };
    const nav: Navigation = {active: dest, destinations: [dest], orgId: ORG_A, orgTitle: 'ООО «Альфа»', permissionsVersion: 'p7'};
    const page: Page = {
      orgId: ORG_A,
      orgTitle: 'ООО «Альфа»',
      role: 'warehouse_marketplace',
      permissionsVersion: 'p7',
      period: '2026-12-01 — 2026-12-31',
      freshness: '2026-12-20T09:00:00Z',
      screen: {
        bindings: {},
        document: {
          schemaJson: {
            schemaVersion: 'aifina.ui/v2',
            schemaId: 'warehouse_marketplace',
            entityRef: 'warehouse_marketplace',
            revisionId: parsePrefixedUlid('cst_00000000000000000000000002'),
            title: 'Склад и площадки',
            brandOklch: ['0', '0', '0'],
            root: {
              id: 'page_root',
              component: 'AfPage',
              children: [
                {id: 'stock', component: 'AfSection', label: 'Остатки'},
                {id: 'movements', component: 'AfSection', label: 'Движения'},
                {id: 'stocktakes', component: 'AfSection', label: 'Инвентаризация'},
                {id: 'sellers', component: 'AfSection', label: 'Площадки'},
              ],
            },
          },
        },
      },
    } as Page;
    const api: PersonaTransport = {
      shell: async () => nav,
      activate: async () => {},
      screen: async () => page,
      search: async () => [],
      post: async () => {
        throw new Error('Unexpected post');
      },
    };

    window.history.replaceState({}, '', '/?section=stocktakes');
    const host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfPersonaShell, {
      api,
      orgId: ORG_A,
      orgTitle: 'ООО «Альфа»',
    });
    const flush = async (n = 8) => {
      for (let i = 0; i < n; i++) {
        await Promise.resolve();
        await nextTick();
      }
    };
    try {
      app.mount(host);
      await flush();

      // 1. Empty state offers actionable «Выбрать склад и начать пересчёт» focusing warehouse input.
      const emptyBtn = host.querySelector('[data-af-stk-empty-start]') as HTMLButtonElement | null;
      expect(emptyBtn?.textContent).toBe(WAREHOUSE_STOCKTAKES_EMPTY_ACTION_LABEL);
      emptyBtn?.click();
      await flush(3);
      expect(document.activeElement).toBe(host.querySelector('[data-af-stk-warehouse-input]'));

      // 2. Incomplete pagination note shown when complete=false.
      phase = 'incomplete';
      (host.querySelector('[data-af-stk-reload]') as HTMLButtonElement).click();
      await flush();
      expect(host.querySelector(`[data-af-screen="${WAREHOUSE_STOCKTAKES_SCREEN_ID}"]`)).not.toBeNull();
      expect(host.querySelector('[data-af-stk-incomplete]')?.textContent).toBe(WAREHOUSE_STOCKTAKES_INCOMPLETE_NOTE);

      // 3. Returned V1 shows shortage 1000000 microunits, return reason, and 0 writeoffs (postingEntryId = —).
      phase = 'returned';
      window.history.replaceState({}, '', `/?section=stocktakes&stocktakeId=${STK_V1}&warehouseId=${WH_A}`);
      window.dispatchEvent(new PopStateEvent('popstate'));
      await flush();
      expect(host.querySelector('[data-af-stk-book]')?.textContent).toBe('3000000');
      expect(host.querySelector('[data-af-stk-raw]')?.textContent).toBe('2000000');
      expect(host.querySelector('[data-af-stk-variance]')?.textContent).toBe('-1000000');
      expect(host.querySelector('[data-af-stk-shortage]')?.textContent).toBe('1000000');
      expect(host.querySelector('[data-af-stk-posting]')?.textContent).toBe('—');
      expect(host.querySelector('[data-af-stk-decision-status]')?.textContent).toContain('0 списаний');
      expect(host.querySelector('[data-af-stk-return-reason]')?.textContent).toBe('Пересчитать полку');

      // 4. Revocation (p8) clears items, selected card, and exposes safe supportRef.
      phase = 'revoked';
      (host.querySelector('[data-af-stk-reload]') as HTMLButtonElement).click();
      await flush();
      expect(host.querySelector('[data-af-stk-forbidden]')?.textContent).toContain(
        WAREHOUSE_STOCKTAKES_FORBIDDEN_MESSAGE,
      );
      expect(host.querySelector('[data-af-stk-table]')).toBeNull();
      expect(host.querySelector('[data-af-stk-detail]')).toBeNull();
      expect(host.querySelector('[data-af-stk-support-ref]')?.textContent).toBe('req_01J000000000000000000000Z1');
      expect(fetchSpy).toHaveBeenCalled();

      // 5. Disabled assignment (navSections omits stocktakes) falls back to stock cleanly and clears URL params.
      app.unmount();
      host.innerHTML = '';
      fetchSpy.mockClear();
      const destNoStocktakes: Destination = {
        ...dest,
        navSections: ['stock', 'movements', 'sellers'],
      };
      const navNoStocktakes: Navigation = {
        active: destNoStocktakes,
        destinations: [destNoStocktakes],
        orgId: ORG_A,
        orgTitle: 'ООО «Альфа»',
        permissionsVersion: 'p8',
      };
      const apiNoStocktakes: PersonaTransport = {
        shell: async () => navNoStocktakes,
        activate: async () => {},
        screen: async () => ({...page, permissionsVersion: 'p8'}),
        search: async () => [],
        post: async () => {
          throw new Error('Unexpected post');
        },
      };
      window.history.replaceState({}, '', `/?section=stocktakes&stocktakeId=${STK_V1}&warehouseId=${WH_A}&status=OPEN`);
      const appNoStocktakes = createApp(AfPersonaShell, {
        api: apiNoStocktakes,
        orgId: ORG_A,
        orgTitle: 'ООО «Альфа»',
      });
      try {
        appNoStocktakes.mount(host);
        await flush();
        expect(host.textContent).toContain(WAREHOUSE_STOCKTAKES_ROUTE_REVOKED_MESSAGE);
        expect(host.querySelector(`[data-af-screen="${WAREHOUSE_STOCKTAKES_SCREEN_ID}"]`)).toBeNull();
        expect(window.location.search).toContain('section=stock');
        expect(window.location.search).not.toContain('stocktakes');
        expect(window.location.search).not.toContain('stocktakeId');
        expect(window.location.search).not.toContain('warehouseId');
        expect(window.location.search).not.toContain('status=');
        expect(window.location.search).not.toContain(STK_V1);
        expect(fetchSpy.mock.calls.some(([u]) => String(u).includes('/stocktakes'))).toBe(false);

        // popstate back to old disabled stocktakes URL resets and redirects cleanly again.
        window.history.replaceState({}, '', `/?section=stocktakes&stocktakeId=${STK_V1}&warehouseId=${WH_A}&status=OPEN`);
        window.dispatchEvent(new PopStateEvent('popstate'));
        await flush();
        expect(host.textContent).toContain(WAREHOUSE_STOCKTAKES_ROUTE_REVOKED_MESSAGE);
        expect(host.querySelector(`[data-af-screen="${WAREHOUSE_STOCKTAKES_SCREEN_ID}"]`)).toBeNull();
        expect(window.location.search).toContain('section=stock');
        expect(window.location.search).not.toContain('stocktakes');
        expect(window.location.search).not.toContain('stocktakeId');
        expect(window.location.search).not.toContain('warehouseId');
        expect(window.location.search).not.toContain('status=');
        expect(fetchSpy.mock.calls.some(([u]) => String(u).includes('/stocktakes'))).toBe(false);
      } finally {
        appNoStocktakes.unmount();
      }
    } finally {
      app.unmount();
      host.remove();
      vi.restoreAllMocks();
    }
  });
});
