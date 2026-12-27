// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, beforeEach, describe, expect, it} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {parsePrefixedUlid} from '../transport/apiClient';
import {
  WAREHOUSE_MOVEMENTS_EMPTY_PERIOD_LABEL,
  WAREHOUSE_MOVEMENTS_ROUTE_REVOKED_MESSAGE,
  WAREHOUSE_MOVEMENTS_SCREEN_ID,
  WAREHOUSE_OPEN_SOURCE_ACTION_ID,
} from './warehouseMovements';
import {
  WAREHOUSE_STOCK_BASIS_DENIED_MESSAGE,
  WAREHOUSE_STOCK_INCOMPLETE_NOTE,
  computeMoveCostDelta,
  parseStockLotMovesResponse,
  type StockLotMove,
  type StockLotMovesResponse,
  type WarehouseStockListResponse,
  type WarehouseStockLot,
} from './warehouseStock';
import type {Destination, Navigation, Page, PersonaTransport} from './personaTransport';

const ORG_A = 'org_01J00000000000000000000001';
const DIR_A = 'dir_A';
const WH_1 = 'wh_main';
const LOT_1 = 'lot_z217';
const MOVE_Z217 = 'mov_issue_1';
const SECRET_DOC = 'SECRET_LATE_RECEIPT_DOC_8811';

const WMS_DEST: Destination = {
  role: 'warehouse_marketplace',
  title: 'Склад и площадки',
  screenKey: 'warehouse_marketplace',
  navSections: ['stock', 'movements', 'stocktakes', 'sellers'],
};

const WMS_DEST_NO_MOV: Destination = {
  role: 'warehouse_marketplace',
  title: 'Склад и площадки',
  screenKey: 'warehouse_marketplace',
  navSections: ['stock', 'stocktakes', 'sellers'],
};

async function flush(ticks = 8) {
  for (let i = 0; i < ticks; i++) {
    await Promise.resolve();
    await nextTick();
  }
}

function makeWmsPage(orgId = ORG_A): Page {
  return {
    orgId,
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
          revisionId: parsePrefixedUlid('cst_00000000000000000000000001'),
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
}

const LOT: WarehouseStockLot = {
  lotId: LOT_1,
  orgId: ORG_A,
  directionId: DIR_A,
  warehouseId: WH_1,
  warehouseLabel: 'Основной склад',
  itemVariantId: 'sku_1',
  itemLabel: 'Товар Z217',
  openingQtyMicro: '1000000',
  openingCost: {minor: '3300', currency: 'RUB'},
  currentQtyMicro: '0',
  currentCost: {minor: '0', currency: 'RUB'},
};

const MOVE: StockLotMove = {
  moveId: MOVE_Z217,
  lotId: LOT_1,
  orgId: ORG_A,
  directionId: DIR_A,
  warehouseId: WH_1,
  direction: 'OUT',
  qtyMicro: '1000000',
  cost: {minor: '3400', currency: 'RUB'},
  status: 'CONFIRMED',
  basisDocId: SECRET_DOC,
  occurredOn: '2026-12-20',
  provisionalCost: {minor: '3300', currency: 'RUB'},
  lateReceiptActualCost: {minor: '3400', currency: 'RUB'},
  economicDate: '2026-11-30',
  correctionPeriod: '2026-12',
  snapshotVersion: 'snap_v1',
  isLateReceipt: true,
};

function makeTransport(
  dest: Destination,
  movesResp: (canReadBasis?: boolean) => StockLotMovesResponse,
): PersonaTransport {
  return {
    shell: async (): Promise<Navigation> => ({
      active: dest,
      destinations: [dest],
      orgId: ORG_A,
      orgTitle: 'ООО «Альфа»',
      permissionsVersion: 'p7',
    }),
    activate: async () => {},
    screen: async () => makeWmsPage(),
    search: async () => [],
    post: async () => {
      throw new Error('Unexpected write in read-only movements view');
    },
    listWarehouseStock: async (): Promise<WarehouseStockListResponse> => ({
      orgId: ORG_A,
      directionId: DIR_A,
      permissionsVersion: 'p7',
      canReadStock: true,
      allowedWarehouses: [{id: WH_1, label: 'Основной склад'}],
      complete: true,
      items: [LOT],
    }),
    listStockLotMoves: async () => movesResp(),
  };
}

function mountShell(api: PersonaTransport) {
  const host = document.createElement('div');
  document.body.appendChild(host);
  const app = createApp(AfPersonaShell, {api, orgId: ORG_A, orgTitle: 'ООО «Альфа»'});
  app.mount(host);
  return {
    host,
    unmount: () => {
      app.unmount();
      host.remove();
    },
  };
}

describe('L51b WarehouseMovementsPanel & Z217', () => {
  beforeEach(() => {
    window.history.replaceState({}, '', '/');
    document.body.innerHTML = '';
  });

  afterEach(() => {
    document.body.innerHTML = '';
  });

  it('computes exact +100 minor delta and parses Z217 fields without leaking basis when denied', () => {
    const delta = computeMoveCostDelta(MOVE);
    expect(delta).toEqual({deltaMinor: '100', currency: 'RUB', formatted: '+100 коп. RUB'});

    const parsedDenied = parseStockLotMovesResponse({
      orgId: ORG_A,
      lotId: LOT_1,
      openingQtyMicro: '1000000',
      openingCost: {minor: '3300', currency: 'RUB'},
      canReadStock: true,
      canReadSourceBasis: false,
      complete: true,
      moves: [
        {
          moveId: MOVE_Z217,
          qtyDeltaMicro: '-1000000',
          amount: {minor: '3400', currency: 'RUB'},
          provisionalAmount: {minor: '3300', currency: 'RUB'},
          lateReceiptActualAmount: {minor: '3400', currency: 'RUB'},
          sourceDocRef: SECRET_DOC,
          snapshotVersion: 'snap_v1',
          isLateReceipt: true,
          confirmed: true,
          occurredOn: '2026-12-20',
        },
      ],
    });
    expect(parsedDenied?.canReadBasis).toBe(false);
    expect(parsedDenied?.moves[0]?.basisDocId).toBeUndefined();
    expect(parsedDenied?.moves[0]?.snapshotVersion).toBe('snap_v1');
  });

  it('opens Z217 late-receipt source basis with +100 delta, reproducible snapshot, focus return, and 0 postings', async () => {
    window.history.replaceState({}, '', `/?section=movements&dir=${DIR_A}&lot=${LOT_1}`);
    const shell = mountShell(
      makeTransport(WMS_DEST, () => ({
        orgId: ORG_A,
        directionId: DIR_A,
        warehouseId: WH_1,
        lotId: LOT_1,
        permissionsVersion: 'p7',
        canReadStock: true,
        canReadBasis: true,
        openingQtyMicro: '1000000',
        openingCost: {minor: '3300', currency: 'RUB'},
        complete: true,
        moves: [MOVE],
      })),
    );
    await flush(10);

    expect(shell.host.querySelector(`[data-af-screen-id="${WAREHOUSE_MOVEMENTS_SCREEN_ID}"]`)).not.toBeNull();
    const openBtn = shell.host.querySelector<HTMLButtonElement>(`[data-af-action-id="${WAREHOUSE_OPEN_SOURCE_ACTION_ID}"]`);
    expect(openBtn).not.toBeNull();
    openBtn!.click();
    await flush();

    expect(shell.host.querySelector('[data-af-mov-provisional="3300"]')).not.toBeNull();
    expect(shell.host.querySelector('[data-af-mov-actual="3400"]')).not.toBeNull();
    expect(shell.host.querySelector('[data-af-mov-source-delta="100"]')?.textContent).toContain('+100 коп. RUB');
    expect(shell.host.querySelector('[data-af-mov-snapshot="snap_v1"]')).not.toBeNull();
    expect(shell.host.querySelector('[data-af-mov-no-posting]')).not.toBeNull();

    // Closing source panel returns focus to the triggering move button.
    shell.host.querySelector<HTMLButtonElement>('[data-af-mov-source-close]')!.click();
    await flush();
    expect(document.activeElement).toBe(openBtn);
    shell.unmount();
  });

  it('handles empty period step, incomplete page, denied basis, and route revocation', async () => {
    window.history.replaceState({}, '', `/?section=movements&dir=${DIR_A}&lot=${LOT_1}`);
    let mode: 'empty' | 'incomplete' | 'basis_denied' = 'empty';
    const shell = mountShell(
      makeTransport(WMS_DEST, () => {
        if (mode === 'empty') {
          return {
            orgId: ORG_A,
            directionId: DIR_A,
            warehouseId: WH_1,
            lotId: LOT_1,
            permissionsVersion: 'p7',
            canReadStock: true,
            canReadBasis: true,
            openingQtyMicro: '0',
            openingCost: {minor: '0', currency: 'RUB'},
            complete: true,
            moves: [],
          };
        }
        if (mode === 'incomplete') {
          return {
            orgId: ORG_A,
            directionId: DIR_A,
            warehouseId: WH_1,
            lotId: LOT_1,
            permissionsVersion: 'p7',
            canReadStock: true,
            canReadBasis: true,
            openingQtyMicro: '1000000',
            openingCost: {minor: '3300', currency: 'RUB'},
            complete: false,
            nextCursor: 'cur_2',
            moves: [],
          };
        }
        const {basisDocId: _omitted, ...moveWithoutBasis} = MOVE;
        return {
          orgId: ORG_A,
          directionId: DIR_A,
          warehouseId: WH_1,
          lotId: LOT_1,
          permissionsVersion: 'p7',
          canReadStock: true,
          canReadBasis: false,
          openingQtyMicro: '1000000',
          openingCost: {minor: '3300', currency: 'RUB'},
          complete: true,
          moves: [moveWithoutBasis],
        };
      }),
    );
    await flush(10);
    expect(shell.host.querySelector('[data-af-mov-empty-period]')?.textContent).toBe(
      WAREHOUSE_MOVEMENTS_EMPTY_PERIOD_LABEL,
    );

    mode = 'incomplete';
    shell.host.querySelector<HTMLButtonElement>('[data-af-mov-reload]')!.click();
    await flush(10);
    expect(shell.host.querySelector('[data-af-mov-incomplete]')?.textContent).toContain(
      WAREHOUSE_STOCK_INCOMPLETE_NOTE,
    );

    mode = 'basis_denied';
    shell.host.querySelector<HTMLButtonElement>('[data-af-mov-reload]')!.click();
    await flush(10);
    expect(shell.host.querySelector('[data-af-mov-forbidden]')?.textContent).toContain(
      WAREHOUSE_STOCK_BASIS_DENIED_MESSAGE,
    );
    expect(shell.host.textContent).not.toContain(SECRET_DOC);
    expect(shell.host.querySelector(`[data-af-mov-row="${MOVE_Z217}"]`)).toBeNull();
    shell.unmount();

    // Route revocation falls back to stock without leaking movements.
    window.history.replaceState({}, '', `/?section=movements&dir=${DIR_A}&lot=${LOT_1}`);
    const revokedShell = mountShell(
      makeTransport(WMS_DEST_NO_MOV, () => ({
        orgId: ORG_A,
        directionId: DIR_A,
        warehouseId: WH_1,
        lotId: LOT_1,
        permissionsVersion: 'p7',
        canReadStock: true,
        canReadBasis: true,
        openingQtyMicro: '0',
        openingCost: {minor: '0', currency: 'RUB'},
        complete: true,
        moves: [MOVE],
      })),
    );
    await flush(10);
    expect(revokedShell.host.textContent).toContain(WAREHOUSE_MOVEMENTS_ROUTE_REVOKED_MESSAGE);
    expect(revokedShell.host.querySelector(`[data-af-screen-id="${WAREHOUSE_MOVEMENTS_SCREEN_ID}"]`)).toBeNull();
    revokedShell.unmount();
  });
});
