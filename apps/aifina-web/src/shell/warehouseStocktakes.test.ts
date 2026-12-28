// @vitest-environment happy-dom
import {createApp, h, nextTick, ref} from 'vue';
import {describe, expect, it, vi} from 'vitest';
import {
  WAREHOUSE_STOCKTAKES_FORBIDDEN_MESSAGE,
  WarehouseStocktakesPanel,
  buildStocktakeApproveUrl,
  buildStocktakeGetUrl,
  buildStocktakeRecordUrl,
  buildStocktakeReturnUrl,
  buildStocktakesListUrl,
  createStocktakeHttpClient,
  parseStocktakeList,
  parseStocktakeRecord,
  type StocktakePanelStatus,
  type StocktakePendingAction,
  type StocktakeRecord,
} from './warehouseStocktakes';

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
});
