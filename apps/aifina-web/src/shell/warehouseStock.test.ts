// @vitest-environment happy-dom
import {createApp, h, nextTick} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {ContributionRegistry} from '../extensions/ContributionRegistry';
import {parsePrefixedUlid} from '../transport/apiClient';
import {
  WAREHOUSE_STOCK_ACTION_ID,
  WAREHOUSE_STOCK_BASIS_DENIED_MESSAGE,
  WAREHOUSE_STOCK_INCOMPLETE_NOTE,
  WAREHOUSE_STOCK_SCREEN_ID,
  WAREHOUSE_STOCK_SOURCE_UNCONFIGURED_MESSAGE,
  buildStockLotMovesPath,
  buildWarehouseStockBalancesPath,
  computeLotReconciliation,
  parseStockLotMovesResponse,
  parseWarehouseStockResponse,
  type StockLotMove,
  type StockLotMovesRequest,
  type StockLotMovesResponse,
  type WarehouseStockListRequest,
  type WarehouseStockListResponse,
  type WarehouseStockLot,
} from './warehouseStock';
import {
  PersonaProblem,
  personaTransport,
  type Destination,
  type Navigation,
  type Page,
  type PersonaTransport,
} from './personaTransport';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const DIR_A = 'dir_A';
const DIR_B = 'dir_B';
const WH_A = 'wh_A';
const WH_B = 'wh_B';
const LOT_Z216 = 'lot_z216';

const WMS_DEST: Destination = {
  role: 'warehouse_marketplace',
  title: 'Склад и площадки',
  screenKey: 'warehouse_marketplace',
  navSections: ['stock', 'movements', 'stocktakes', 'sellers'],
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return {promise, resolve, reject};
}

async function flush(ticks = 6) {
  for (let i = 0; i < ticks; i++) {
    await Promise.resolve();
    await nextTick();
  }
}

function makeWmsPage(orgId = ORG_A, permissionsVersion = 'p7', directionId = DIR_A): Page {
  return {
    orgId,
    orgTitle: orgId === ORG_A ? 'ООО «Альфа»' : 'ООО «Бета»',
    role: 'warehouse_marketplace',
    permissionsVersion,
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-25T10:00:00Z',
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
    ...(directionId ? ({directionId} as object) : {}),
  } as Page;
}

function makeLot(overrides: Partial<WarehouseStockLot> = {}): WarehouseStockLot {
  return {
    lotId: LOT_Z216,
    orgId: ORG_A,
    directionId: DIR_A,
    warehouseId: WH_A,
    warehouseLabel: 'Склад А',
    itemVariantId: 'sku_01',
    itemLabel: 'Товар Z216',
    openingQtyMicro: '3000000',
    openingCost: {minor: '10000', currency: 'RUB'},
    currentQtyMicro: '0',
    currentCost: {minor: '0', currency: 'RUB'},
    discrepancyQtyMicro: '0',
    asOf: '2026-12-25',
    ...overrides,
  };
}

function makeMove(idx: 1 | 2 | 3, minor: string, overrides: Partial<StockLotMove> = {}): StockLotMove {
  return {
    moveId: `mov_z216_${idx}`,
    lotId: LOT_Z216,
    orgId: ORG_A,
    directionId: DIR_A,
    warehouseId: WH_A,
    direction: 'OUT',
    qtyMicro: '1000000',
    cost: {minor, currency: 'RUB'},
    status: 'CONFIRMED',
    basisDocId: `doc_0${idx}`,
    occurredOn: `2026-12-0${idx}`,
    ...overrides,
  };
}

function mountShell(api: PersonaTransport, orgId = ORG_A) {
  const host = document.createElement('div');
  document.body.appendChild(host);
  let currentOrg = orgId;
  const app = createApp({
    render: () =>
      h(AfPersonaShell, {
        api,
        registry: new ContributionRegistry(),
        orgId: currentOrg,
        orgTitle: currentOrg === ORG_A ? 'ООО «Альфа»' : 'ООО «Бета»',
      }),
  });
  app.mount(host);
  return {
    host,
    app,
    unmount: () => {
      app.unmount();
      host.remove();
    },
    setOrg: (nextOrg: string) => {
      currentOrg = nextOrg;
      app._instance?.proxy?.$forceUpdate();
    },
  };
}

function baseApi(overrides: Partial<PersonaTransport> = {}): PersonaTransport {
  const nav: Navigation = {
    active: WMS_DEST,
    destinations: [WMS_DEST],
    orgId: ORG_A,
    orgTitle: 'ООО «Альфа»',
    permissionsVersion: 'p7',
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-25T10:00:00Z',
  };
  return {
    shell: vi.fn(async () => nav),
    activate: vi.fn(async () => {}),
    screen: vi.fn(async () => makeWmsPage()),
    search: vi.fn(async () => []),
    post: vi.fn(async () => {
      throw new Error('unexpected write');
    }),
    ...overrides,
  };
}

afterEach(() => {
  window.history.replaceState({}, '', '/');
  document.body.innerHTML = '';
});

describe('L50b · warehouse_marketplace stock & show_moves (Z216)', () => {
  it('computes exact Z216 zero balance from decimal strings without floats', () => {
    const moves: StockLotMove[] = [makeMove(1, '3333'), makeMove(2, '3333'), makeMove(3, '3334')];
    const incomplete = computeLotReconciliation('3000000', {minor: '10000', currency: 'RUB'}, moves.slice(0, 2), false);
    expect(incomplete?.complete).toBe(false);
    expect(incomplete?.zeroVerified).toBe(false);
    expect(incomplete?.remainingQtyMicro).toBe('1000000');
    expect(incomplete?.remainingCostMinor).toBe('3334');

    const full = computeLotReconciliation('3000000', {minor: '10000', currency: 'RUB'}, moves, true);
    expect(full?.openingQtyMicro).toBe('3000000');
    expect(full?.confirmedIssueQtyMicro).toBe('3000000');
    expect(full?.confirmedIssueCostMinor).toBe('10000');
    expect(full?.remainingQtyMicro).toBe('0');
    expect(full?.remainingCostMinor).toBe('0');
    expect(full?.zeroVerified).toBe(true);
  });

  it('shows honest unconfigured state when no lot-moves endpoint is bound (section_page gap)', async () => {
    const api = baseApi();
    const {host, unmount} = mountShell(api);
    await flush();

    const panel = host.querySelector(`[data-af-screen-id="${WAREHOUSE_STOCK_SCREEN_ID}"]`);
    expect(panel).not.toBeNull();
    expect(host.querySelector('[data-af-stock-unconfigured]')?.textContent).toContain(
      WAREHOUSE_STOCK_SOURCE_UNCONFIGURED_MESSAGE,
    );
    expect(host.querySelector('[data-af-stock-list]')).toBeNull();
    unmount();
  });

  it('renders Z216 lot, shows moves on action, reconciles 3000000 → 0 / 10000 → 0, and returns focus on close', async () => {
    const listCalls: WarehouseStockListRequest[] = [];
    const moveCalls: StockLotMovesRequest[] = [];
    const api = baseApi({
      listWarehouseStock: vi.fn(async (req): Promise<WarehouseStockListResponse> => {
        listCalls.push(req);
        return {
          orgId: ORG_A,
          directionId: DIR_A,
          permissionsVersion: 'p7',
          canReadStock: true,
          allowedWarehouses: [{id: WH_A, label: 'Склад А'}],
          complete: true,
          items: [makeLot()],
        };
      }),
      listStockLotMoves: vi.fn(async (req): Promise<StockLotMovesResponse> => {
        moveCalls.push(req);
        if (!req.cursor) {
          return {
            orgId: ORG_A,
            directionId: DIR_A,
            warehouseId: WH_A,
            lotId: LOT_Z216,
            permissionsVersion: 'p7',
            canReadStock: true,
            canReadBasis: true,
            openingQtyMicro: '3000000',
            openingCost: {minor: '10000', currency: 'RUB'},
            complete: false,
            nextCursor: 'cur_last',
            moves: [makeMove(1, '3333'), makeMove(2, '3333')],
          };
        }
        return {
          orgId: ORG_A,
          directionId: DIR_A,
          warehouseId: WH_A,
          lotId: LOT_Z216,
          permissionsVersion: 'p7',
          canReadStock: true,
          canReadBasis: true,
          openingQtyMicro: '3000000',
          openingCost: {minor: '10000', currency: 'RUB'},
          complete: true,
          nextCursor: null,
          moves: [makeMove(3, '3334')],
        };
      }),
    });

    const {host, unmount} = mountShell(api);
    await flush();

    expect(listCalls).toHaveLength(1);
    const btn = host.querySelector<HTMLButtonElement>(`[data-af-stock-show-moves="${LOT_Z216}"]`);
    expect(btn?.getAttribute('data-af-action-id')).toBe(WAREHOUSE_STOCK_ACTION_ID);
    btn?.click();
    await flush();

    // Incomplete page must NOT claim zero balance yet.
    expect(host.querySelector('[data-af-moves-incomplete]')?.textContent).toContain(
      WAREHOUSE_STOCK_INCOMPLETE_NOTE,
    );
    expect(host.querySelector('[data-af-recon-remaining]')?.getAttribute('data-af-recon-zero-verified')).toBe('false');

    // Load last page.
    host.querySelector<HTMLButtonElement>('[data-af-moves-load-more]')?.click();
    await flush();

    expect(moveCalls).toHaveLength(2);
    expect(host.querySelector('[data-af-moves-incomplete]')).toBeNull();
    expect(host.querySelector('[data-af-recon-opening]')?.textContent).toContain('3000000 мкед. / 10000 коп. RUB');
    expect(host.querySelector('[data-af-recon-issues]')?.textContent).toContain('3000000 мкед. / 10000 коп. RUB');
    const rem = host.querySelector('[data-af-recon-remaining]');
    expect(rem?.getAttribute('data-af-recon-zero-verified')).toBe('true');
    expect(rem?.textContent).toContain('0 мкед. / 0 коп. RUB');

    // Closing moves returns focus to the initiator button.
    host.querySelector<HTMLButtonElement>('[data-af-stock-moves-close]')?.click();
    await flush();
    expect(document.activeElement?.getAttribute('data-af-stock-show-moves')).toBe(LOT_Z216);
    unmount();
  });

  it('shows empty CTA "Проверить выбранный склад" on full empty response', async () => {
    const listWarehouseStock = vi.fn(async (): Promise<WarehouseStockListResponse> => ({
      orgId: ORG_A,
      directionId: DIR_A,
      permissionsVersion: 'p7',
      canReadStock: true,
      allowedWarehouses: [{id: WH_A, label: 'Склад А'}],
      complete: true,
      items: [],
    }));
    const {host, unmount} = mountShell(baseApi({listWarehouseStock}));
    await flush();

    expect(host.querySelector('[data-af-stock-empty]')).not.toBeNull();
    const cta = host.querySelector<HTMLButtonElement>('[data-af-stock-empty-cta]');
    expect(cta?.textContent).toContain('Проверить выбранный склад');
    cta?.click();
    await flush();
    expect(listWarehouseStock).toHaveBeenCalledTimes(2);
    unmount();
  });

  it('fences delayed last page from direction A when switching direction to B', async () => {
    const delayedMovesA = deferred<StockLotMovesResponse>();
    const listWarehouseStock = vi.fn(async (req: WarehouseStockListRequest): Promise<WarehouseStockListResponse> => ({
      orgId: ORG_A,
      directionId: req.directionId,
      permissionsVersion: 'p7',
      canReadStock: true,
      allowedWarehouses: req.directionId === DIR_A ? [{id: WH_A, label: 'Склад А'}] : [{id: WH_B, label: 'Склад Б'}],
      complete: true,
      items: [
        req.directionId === DIR_A
          ? makeLot()
          : makeLot({lotId: 'lot_b', directionId: DIR_B, warehouseId: WH_B, warehouseLabel: 'Склад Б', itemLabel: 'Товар Б', currentQtyMicro: '5000000', currentCost: {minor: '25000', currency: 'RUB'}}),
      ],
    }));
    const listStockLotMoves = vi.fn(async (req: StockLotMovesRequest): Promise<StockLotMovesResponse> => {
      if (req.directionId === DIR_A && !req.cursor) {
        return {
          orgId: ORG_A,
          directionId: DIR_A,
          warehouseId: WH_A,
          lotId: LOT_Z216,
          permissionsVersion: 'p7',
          canReadStock: true,
          canReadBasis: true,
          openingQtyMicro: '3000000',
          openingCost: {minor: '10000', currency: 'RUB'},
          complete: false,
          nextCursor: 'cur_a_2',
          moves: [makeMove(1, '3333')],
        };
      }
      return delayedMovesA.promise;
    });

    window.history.replaceState({}, '', `/?role=warehouse_marketplace&section=stock&dir=${DIR_A}&wh=${WH_A}`);
    const {host, unmount} = mountShell(baseApi({listWarehouseStock, listStockLotMoves}));
    await flush();

    host.querySelector<HTMLButtonElement>(`[data-af-stock-show-moves="${LOT_Z216}"]`)?.click();
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-moves-load-more]')?.click();
    await flush();

    // Navigate via Back/popstate to direction B before delayed page A resolves.
    window.history.pushState({}, '', `/?role=warehouse_marketplace&section=stock&dir=${DIR_B}&wh=${WH_B}`);
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush();

    expect(host.querySelector('[data-af-stock-lot-row="lot_b"]')).not.toBeNull();
    expect(host.textContent).not.toContain('Товар Z216');

    // Now resolve stale page from direction A — must NOT pollute direction B.
    delayedMovesA.resolve({
      orgId: ORG_A,
      directionId: DIR_A,
      warehouseId: WH_A,
      lotId: LOT_Z216,
      permissionsVersion: 'p7',
      canReadStock: true,
      canReadBasis: true,
      openingQtyMicro: '3000000',
      openingCost: {minor: '10000', currency: 'RUB'},
      complete: true,
      nextCursor: null,
      moves: [makeMove(2, '3333'), makeMove(3, '3334')],
    });
    await flush();

    expect(host.querySelector('[data-af-stock-lot-row="lot_b"]')).not.toBeNull();
    expect(host.querySelector('[data-af-stock-moves-panel]')).toBeNull();
    expect(host.textContent).not.toContain('Товар Z216');
    expect(window.location.search).toContain(`dir=${DIR_B}`);
    unmount();
  });

  it('clears basis fields on 403 denied basis and keeps only safe support reference', async () => {
    const {host, unmount} = mountShell(baseApi({
      listWarehouseStock: vi.fn(async () => ({
        orgId: ORG_A,
        directionId: DIR_A,
        permissionsVersion: 'p7',
        canReadStock: true,
        allowedWarehouses: [{id: WH_A, label: 'Склад А'}],
        complete: true,
        items: [makeLot()],
      })),
      listStockLotMoves: vi.fn(async () => {
        throw await PersonaProblem.from(
          new Response(
            JSON.stringify({
              type: 'about:blank',
              title: 'Forbidden',
              status: 403,
              detail: 'Secret basis hidden',
              code: 'aifina.auth.permission_denied',
              category: 'auth',
              retryable: false,
            }),
            {
              status: 403,
              headers: {
                'content-type': 'application/problem+json',
                'x-request-id': 'req_basis_403',
              },
            },
          ),
        );
      }),
    }));
    await flush();

    host.querySelector<HTMLButtonElement>(`[data-af-stock-show-moves="${LOT_Z216}"]`)?.click();
    await flush();

    const alert = host.querySelector('[data-af-moves-forbidden]');
    expect(alert?.textContent).toContain(WAREHOUSE_STOCK_BASIS_DENIED_MESSAGE);
    expect(alert?.textContent).toContain('req_basis_403');
    expect(alert?.textContent).not.toContain('Secret basis hidden');
    expect(host.querySelector('[data-af-moves-list]')).toBeNull();
    expect(host.querySelector('[data-af-moves-reconciliation]')).toBeNull();
    unmount();
  });

  it('locks workspace on p7 -> p8 permissionsVersion revocation and discards old data', async () => {
    const {host, unmount} = mountShell(baseApi({
      listWarehouseStock: vi.fn(async () => ({
        orgId: ORG_A,
        directionId: DIR_A,
        permissionsVersion: 'p8',
        canReadStock: true,
        allowedWarehouses: [{id: WH_A, label: 'Склад А'}],
        complete: true,
        items: [makeLot()],
      })),
    }));
    await flush();

    expect(host.querySelector('[data-af-stock-lot-row]')).toBeNull();
    expect(host.textContent).not.toContain('Товар Z216');
    expect(host.textContent).toContain('Права доступа изменились');
    unmount();
  });

  it('drops stale response from org A after switching to org B', async () => {
    const delayedOrgA = deferred<WarehouseStockListResponse>();
    const listWarehouseStock = vi.fn(async (req: WarehouseStockListRequest) => {
      if (req.orgId === ORG_A) return delayedOrgA.promise;
      return {
        orgId: ORG_B,
        directionId: DIR_A,
        permissionsVersion: 'p7',
        canReadStock: true,
        allowedWarehouses: [{id: WH_B, label: 'Склад Б'}],
        complete: true,
        items: [makeLot({lotId: 'lot_org_b', orgId: ORG_B, warehouseId: WH_B, warehouseLabel: 'Склад Б', itemLabel: 'Товар Беты'})],
      };
    });
    const host = document.createElement('div');
    document.body.appendChild(host);
    const api: PersonaTransport = {
      shell: vi.fn(async () => ({
        active: WMS_DEST,
        destinations: [WMS_DEST],
        orgId: ORG_A,
        orgTitle: 'ООО «Альфа»',
        permissionsVersion: 'p7',
      })),
      activate: vi.fn(async () => {}),
      screen: vi.fn(async () => makeWmsPage(ORG_A)),
      search: vi.fn(async () => []),
      post: vi.fn(async () => {
        throw new Error('unexpected write');
      }),
      listWarehouseStock,
    };
    const appA = createApp({
      render: () => h(AfPersonaShell, {api, registry: new ContributionRegistry(), orgId: ORG_A}),
    });
    appA.mount(host);
    await flush();
    appA.unmount();

    // Mount org B while org A promise is still in flight.
    const apiB: PersonaTransport = {
      ...api,
      shell: vi.fn(async () => ({
        active: WMS_DEST,
        destinations: [WMS_DEST],
        orgId: ORG_B,
        orgTitle: 'ООО «Бета»',
        permissionsVersion: 'p7',
      })),
      screen: vi.fn(async () => makeWmsPage(ORG_B)),
    };
    const appB = createApp({
      render: () => h(AfPersonaShell, {api: apiB, registry: new ContributionRegistry(), orgId: ORG_B}),
    });
    appB.mount(host);
    await flush();

    // Resolve stale org A response.
    delayedOrgA.resolve({
      orgId: ORG_A,
      directionId: DIR_A,
      permissionsVersion: 'p7',
      canReadStock: true,
      allowedWarehouses: [{id: WH_A, label: 'Склад А'}],
      complete: true,
      items: [makeLot({itemLabel: 'СЕКРЕТ АЛЬФЫ'})],
    });
    await flush();

    expect(host.textContent).toContain('Товар Беты');
    expect(host.textContent).not.toContain('СЕКРЕТ АЛЬФЫ');
    appB.unmount();
    host.remove();
  });

  it('rejects foreign orgId response mismatch without displaying rows', async () => {
    const {host, unmount} = mountShell(baseApi({
      listWarehouseStock: vi.fn(async () => ({
        orgId: ORG_B,
        directionId: DIR_A,
        permissionsVersion: 'p7',
        canReadStock: true,
        allowedWarehouses: [{id: WH_B, label: 'Склад Б'}],
        complete: true,
        items: [makeLot({orgId: ORG_B, itemLabel: 'Чужая партия'})],
      })),
    }));
    await flush();

    expect(host.textContent).not.toContain('Чужая партия');
    expect(host.querySelector('[data-af-stock-lot-row]')).toBeNull();
    unmount();
  });

  it('wires live HTTP inventory balances and lot moves matching stock_views.rs wire format', async () => {
    expect(buildWarehouseStockBalancesPath({directionId: DIR_A, warehouseId: WH_A, limit: 20}))
      .toBe(`/api/v1/inventory/balances?directionId=${DIR_A}&warehouseId=${WH_A}&limit=20`);
    expect(buildStockLotMovesPath({lotId: LOT_Z216, directionId: DIR_A, warehouseId: WH_A, limit: 2}))
      .toBe(`/api/v1/inventory/lots/${LOT_Z216}/moves?directionId=${DIR_A}&warehouseId=${WH_A}&limit=2`);

    const liveBalances = {
      orgId: ORG_A,
      directionId: DIR_A,
      warehouseId: WH_A,
      canReadStock: true,
      complete: true,
      permissionsVersion: 'p7',
      allowedWarehouses: [WH_A],
      items: [{
        lotId: LOT_Z216,
        itemId: 'itm_01',
        itemName: 'Товар А',
        warehouseId: WH_A,
        warehouseLabel: 'Склад А',
        directionId: DIR_A,
        orgId: ORG_A,
        qtyMicro: '0',
        cost: {minor: '0', currency: 'RUB'},
        discrepancyQtyMicro: '0',
      }],
      nextCursor: null,
    };
    const parsedBal = parseWarehouseStockResponse(liveBalances);
    expect(parsedBal?.allowedWarehouses).toEqual([{id: WH_A, label: 'Склад А'}]);
    expect(parsedBal?.items[0]?.currentQtyMicro).toBe('0');
    expect(parsedBal?.items[0]?.currentCost).toEqual({minor: '0', currency: 'RUB'});

    const liveMoves = {
      orgId: ORG_A,
      directionId: DIR_A,
      warehouseId: WH_A,
      lotId: LOT_Z216,
      canReadStock: true,
      canReadSourceBasis: false,
      complete: true,
      permissionsVersion: 'p7',
      openingQtyMicro: '3000000',
      openingCost: {minor: '10000', currency: 'RUB'},
      closingQtyMicro: '0',
      closingCost: {minor: '0', currency: 'RUB'},
      totalIssueCost: {minor: '10000', currency: 'RUB'},
      moves: [
        {moveId: 'mov_1', lotId: LOT_Z216, warehouseId: WH_A, directionId: DIR_A, orgId: ORG_A, qtyDeltaMicro: '-1000000', amount: {minor: '3333', currency: 'RUB'}, confirmed: true, label: 'Расход со склада', sourceDocRef: 'SECRET-DOC'},
        {moveId: 'mov_2', lotId: LOT_Z216, warehouseId: WH_A, directionId: DIR_A, orgId: ORG_A, qtyDeltaMicro: '-1000000', amount: {minor: '3333', currency: 'RUB'}, confirmed: true, label: 'Расход со склада', sourceDocRef: ''},
        {moveId: 'mov_3', lotId: LOT_Z216, warehouseId: WH_A, directionId: DIR_A, orgId: ORG_A, qtyDeltaMicro: '-1000000', amount: {minor: '3334', currency: 'RUB'}, confirmed: true, label: 'Расход со склада', sourceDocRef: ''},
      ],
      pendingOutflows: [],
      nextCursor: null,
    };
    const parsedMoves = parseStockLotMovesResponse(liveMoves);
    expect(parsedMoves?.canReadBasis).toBe(false);
    expect(parsedMoves?.moves[0]?.basisDocId).toBeUndefined();
    const recon = computeLotReconciliation(
      parsedMoves!.openingQtyMicro,
      parsedMoves!.openingCost,
      parsedMoves!.moves,
      parsedMoves!.complete,
    );
    expect(recon?.remainingQtyMicro).toBe('0');
    expect(recon?.remainingCostMinor).toBe('0');
    expect(recon?.confirmedIssueCostMinor).toBe('10000');
    expect(recon?.zeroVerified).toBe(true);

    const fetchSpy = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.startsWith('/api/v1/inventory/balances')) {
        return new Response(JSON.stringify(liveBalances), {status: 200, headers: {'Content-Type': 'application/json'}});
      }
      if (url.startsWith(`/api/v1/inventory/lots/${LOT_Z216}/moves`)) {
        return new Response(JSON.stringify(liveMoves), {status: 200, headers: {'Content-Type': 'application/json'}});
      }
      return new Response(JSON.stringify({}), {status: 404, headers: {'Content-Type': 'application/json'}});
    });
    vi.stubGlobal('fetch', fetchSpy);
    try {
      const bal = await personaTransport.listWarehouseStock!({orgId: ORG_A, directionId: DIR_A, warehouseId: WH_A, limit: 20});
      expect(bal.orgId).toBe(ORG_A);
      const mv = await personaTransport.listStockLotMoves!({orgId: ORG_A, directionId: DIR_A, warehouseId: WH_A, lotId: LOT_Z216, limit: 20});
      expect(mv.moves).toHaveLength(3);
      expect(fetchSpy).toHaveBeenCalledTimes(2);
      await expect(
        personaTransport.listWarehouseStock!({orgId: ORG_B, directionId: DIR_A, warehouseId: WH_A, limit: 20}),
      ).rejects.toMatchObject({status: 403});
    } finally {
      vi.unstubAllGlobals();
    }
  });
});
