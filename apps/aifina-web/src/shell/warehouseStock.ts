import {defineComponent, h, nextTick, ref, watch, type PropType} from 'vue';
import {safeOpaqueRef} from './accessGuard';

export const WAREHOUSE_STOCK_SCREEN_ID = 'aifina.warehouse_marketplace.stock';
export const WAREHOUSE_STOCK_ACTION_ID = 'show_moves';
export const WAREHOUSE_STOCK_SOURCE_UNCONFIGURED_MESSAGE =
  'Источник остатков и движений партий не подключён. Сервер возвращает оболочку раздела (section_page); метод inventory.balance возвращает только доступный остаток SKU без истории партий и стоимости.';
export const WAREHOUSE_STOCK_FORBIDDEN_MESSAGE =
  'Недостаточно прав для просмотра остатков склада (требуется inventory.stock.read и доступ к выбранному направлению).';
export const WAREHOUSE_STOCK_BASIS_DENIED_MESSAGE =
  'Доступ к основанию движений партии запрещён. Показан только разрешённый уровень без прежних полей.';
export const WAREHOUSE_STOCK_DIRECTION_MISMATCH_MESSAGE =
  'Ответ другого склада или направления отклонён. Текущий срез не изменён.';
export const WAREHOUSE_STOCK_INCOMPLETE_NOTE =
  'Последняя страница движений ещё не получена. Итоговый нулевой остаток и сумма расходов не подтверждены.';
export const WAREHOUSE_STOCK_EMPTY_MESSAGE =
  'В выбранном направлении и складе нет строк остатков.';
export const WAREHOUSE_STOCK_REVOKED_MESSAGE =
  'Права доступа изменились. Прежние данные склада закрыты; войдите заново для проверки допуска.';
export const WAREHOUSE_STOCK_READONLY_NOTE =
  'Режим просмотра: открытие и перечитывание движений не создают новых записей и списаний.';

const INT_RE = /^-?\d+$/;
const SAFE_ID_RE = /^[A-Za-z0-9._:-]{1,80}$/;
const SAFE_SECTION_RE = /^[a-z0-9_]{1,48}$/;

export type WireMoney = {
  readonly minor: string;
  readonly currency: string;
};

export type WarehouseStockLot = {
  readonly lotId: string;
  readonly orgId: string;
  readonly directionId: string;
  readonly warehouseId: string;
  readonly warehouseLabel: string;
  readonly itemVariantId: string;
  readonly itemLabel: string;
  readonly openingQtyMicro: string;
  readonly openingCost: WireMoney;
  readonly currentQtyMicro: string;
  readonly currentCost: WireMoney;
  readonly discrepancyQtyMicro?: string;
  readonly asOf?: string;
};

export type StockLotMoveStatus = 'CONFIRMED' | 'PENDING' | 'CANCELLED';

export type StockLotMove = {
  readonly moveId: string;
  readonly lotId: string;
  readonly orgId: string;
  readonly directionId: string;
  readonly warehouseId: string;
  readonly direction: 'IN' | 'OUT';
  readonly qtyMicro: string;
  readonly cost: WireMoney;
  readonly status: StockLotMoveStatus;
  readonly basisDocId?: string;
  readonly occurredOn: string;
};

export type WarehouseStockListRequest = {
  readonly orgId: string;
  readonly directionId: string;
  readonly warehouseId?: string;
  readonly cursor?: string;
  readonly limit?: number;
};

export type WarehouseStockListResponse = {
  readonly orgId: string;
  readonly directionId: string;
  readonly permissionsVersion?: string;
  readonly canReadStock: boolean;
  readonly allowedWarehouses: readonly {readonly id: string; readonly label: string}[];
  readonly complete: boolean;
  readonly nextCursor?: string | null;
  readonly items: readonly WarehouseStockLot[];
};

export type StockLotMovesRequest = {
  readonly orgId: string;
  readonly directionId: string;
  readonly warehouseId: string;
  readonly lotId: string;
  readonly cursor?: string;
  readonly limit?: number;
};

export type StockLotMovesResponse = {
  readonly orgId: string;
  readonly directionId: string;
  readonly warehouseId: string;
  readonly lotId: string;
  readonly permissionsVersion?: string;
  readonly canReadStock: boolean;
  readonly canReadBasis: boolean;
  readonly openingQtyMicro: string;
  readonly openingCost: WireMoney;
  readonly complete: boolean;
  readonly nextCursor?: string | null;
  readonly moves: readonly StockLotMove[];
};

export type WarehouseStockStatus =
  | 'idle'
  | 'unconfigured'
  | 'loading'
  | 'loading_more'
  | 'ok'
  | 'empty'
  | 'forbidden'
  | 'error';

export type LotReconciliation = {
  readonly openingQtyMicro: string;
  readonly openingCostMinor: string;
  readonly currency: string;
  readonly confirmedIssueQtyMicro: string;
  readonly confirmedIssueCostMinor: string;
  readonly confirmedReceiptQtyMicro: string;
  readonly confirmedReceiptCostMinor: string;
  readonly pendingMoveCount: number;
  readonly remainingQtyMicro: string;
  readonly remainingCostMinor: string;
  readonly complete: boolean;
  readonly zeroVerified: boolean;
};

export function parseIntStr(raw: string): bigint | null {
  const trimmed = raw.trim();
  if (!INT_RE.test(trimmed)) return null;
  try {
    return BigInt(trimmed);
  } catch {
    return null;
  }
}

export function computeLotReconciliation(
  openingQtyMicro: string,
  openingCost: WireMoney,
  moves: readonly StockLotMove[],
  complete: boolean,
): LotReconciliation | null {
  const openQty = parseIntStr(openingQtyMicro);
  const openMinor = parseIntStr(openingCost.minor);
  if (openQty === null || openMinor === null) return null;

  let issueQty = 0n;
  let issueMinor = 0n;
  let receiptQty = 0n;
  let receiptMinor = 0n;
  let pendingCount = 0;

  for (const m of moves) {
    if (m.cost.currency !== openingCost.currency) return null;
    const qty = parseIntStr(m.qtyMicro);
    const minor = parseIntStr(m.cost.minor);
    if (qty === null || minor === null) return null;
    if (m.status === 'PENDING') {
      pendingCount += 1;
      continue;
    }
    if (m.status !== 'CONFIRMED') continue;
    if (m.direction === 'OUT') {
      issueQty += qty;
      issueMinor += minor;
    } else {
      receiptQty += qty;
      receiptMinor += minor;
    }
  }

  const remainingQty = openQty + receiptQty - issueQty;
  const remainingMinor = openMinor + receiptMinor - issueMinor;
  return {
    openingQtyMicro: openQty.toString(),
    openingCostMinor: openMinor.toString(),
    currency: openingCost.currency,
    confirmedIssueQtyMicro: issueQty.toString(),
    confirmedIssueCostMinor: issueMinor.toString(),
    confirmedReceiptQtyMicro: receiptQty.toString(),
    confirmedReceiptCostMinor: receiptMinor.toString(),
    pendingMoveCount: pendingCount,
    remainingQtyMicro: remainingQty.toString(),
    remainingCostMinor: remainingMinor.toString(),
    complete,
    zeroVerified: complete && remainingQty === 0n && remainingMinor === 0n,
  };
}

export function mergeStockLots(
  existing: readonly WarehouseStockLot[],
  incoming: readonly WarehouseStockLot[],
): WarehouseStockLot[] {
  const byId = new Map<string, WarehouseStockLot>();
  for (const item of existing) byId.set(item.lotId, item);
  for (const item of incoming) byId.set(item.lotId, item);
  return [...byId.values()];
}

export function mergeStockMoves(
  existing: readonly StockLotMove[],
  incoming: readonly StockLotMove[],
): StockLotMove[] {
  const byId = new Map<string, StockLotMove>();
  for (const item of existing) byId.set(item.moveId, item);
  for (const item of incoming) byId.set(item.moveId, item);
  return [...byId.values()];
}

export function readWarehouseStockRoute(
  search = typeof window !== 'undefined' ? window.location.search : '',
): {
  readonly section: string;
  readonly directionId: string;
  readonly warehouseId: string;
  readonly lotId: string;
} {
  const params = new URLSearchParams(search);
  const rawSection = (params.get('section') ?? '').trim();
  const rawDir = (params.get('dir') ?? '').trim();
  const rawWh = (params.get('wh') ?? '').trim();
  const rawLot = (params.get('lot') ?? '').trim();
  return {
    section: SAFE_SECTION_RE.test(rawSection) ? rawSection : '',
    directionId: SAFE_ID_RE.test(rawDir) ? rawDir : '',
    warehouseId: SAFE_ID_RE.test(rawWh) ? rawWh : '',
    lotId: SAFE_ID_RE.test(rawLot) ? rawLot : '',
  };
}

export function writeWarehouseStockRoute(
  next: {
    readonly section?: string;
    readonly directionId?: string;
    readonly warehouseId?: string;
    readonly lotId?: string;
  },
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  let changed = false;
  const pairs: readonly [keyof typeof next, string][] = [
    ['section', 'section'],
    ['directionId', 'dir'],
    ['warehouseId', 'wh'],
    ['lotId', 'lot'],
  ];
  for (const [key, param] of pairs) {
    if (!(key in next)) continue;
    const raw = next[key] ?? '';
    const validator = key === 'section' ? SAFE_SECTION_RE : SAFE_ID_RE;
    const val = raw && validator.test(raw) ? raw : '';
    const prev = url.searchParams.get(param) ?? '';
    if (val !== prev) {
      if (val) url.searchParams.set(param, val);
      else url.searchParams.delete(param);
      changed = true;
    }
  }
  if (!changed) return;
  const target = `${url.pathname}${url.search}${url.hash}`;
  if (mode === 'push') {
    window.history.pushState(
      {
        afWmsSection: next.section ?? '',
        afWmsDir: next.directionId ?? '',
        afWmsWh: next.warehouseId ?? '',
        afWmsLot: next.lotId ?? '',
      },
      '',
      target,
    );
  } else {
    window.history.replaceState(window.history.state, '', target);
  }
}

export const WarehouseStockPanel = defineComponent({
  name: 'WarehouseStockPanel',
  props: {
    status: {type: String as PropType<WarehouseStockStatus>, required: true},
    directionId: {type: String, required: true},
    warehouseId: {type: String, required: true},
    allowedWarehouses: {
      type: Array as PropType<readonly {readonly id: string; readonly label: string}[]>,
      required: true,
    },
    items: {type: Array as PropType<readonly WarehouseStockLot[]>, required: true},
    selectedLot: {type: Object as PropType<WarehouseStockLot | null>, default: null},
    movesStatus: {type: String as PropType<WarehouseStockStatus>, required: true},
    moves: {type: Array as PropType<readonly StockLotMove[]>, required: true},
    movesComplete: {type: Boolean, required: true},
    movesNextCursor: {type: String as PropType<string | null>, default: null},
    reconciliation: {type: Object as PropType<LotReconciliation | null>, default: null},
    canReadStock: {type: Boolean, required: true},
    canReadBasis: {type: Boolean, required: true},
    complete: {type: Boolean, required: true},
    nextCursor: {type: String as PropType<string | null>, default: null},
    error: {type: String, required: true},
    supportRef: {type: String, required: true},
    movesError: {type: String, required: true},
    movesSupportRef: {type: String, required: true},
    notice: {type: String, required: true},
    focusLotId: {type: String, required: true},
    onSelectWarehouse: {type: Function as PropType<(warehouseId: string) => void>, required: true},
    onShowMoves: {type: Function as PropType<(lotId: string) => void>, required: true},
    onLoadMoreLots: {type: Function as PropType<() => void>, required: true},
    onLoadMoreMoves: {type: Function as PropType<() => void>, required: true},
    onCheckWarehouse: {type: Function as PropType<() => void>, required: true},
    onReload: {type: Function as PropType<() => void>, required: true},
    onCloseMoves: {type: Function as PropType<() => void>, required: true},
    onOpenHelp: {type: Function as PropType<() => void>, required: true},
  },
  setup(props) {
    const checkBtnRef = ref<HTMLButtonElement | null>(null);
    const listElRef = ref<HTMLElement | null>(null);

    watch(
      () => [props.selectedLot?.lotId ?? '', props.focusLotId] as const,
      ([selectedId, focusId]) => {
        if (selectedId || !focusId) return;
        void nextTick(() => {
          const btn = listElRef.value?.querySelector<HTMLElement>(
            `[data-af-stock-show-moves="${CSS.escape(focusId)}"]`,
          );
          btn?.focus();
        });
      },
    );

    return () => {
      const children = [
        h('header', {class: 'wms-stock-header'}, [
          h('h2', {'data-af-stock-heading': 'true', tabindex: -1}, 'Остатки'),
          h('p', {class: 'wms-stock-meta'}, [
            `Направление: ${props.directionId || 'не выбрано'}`,
            ' · ',
            `Экран: ${WAREHOUSE_STOCK_SCREEN_ID}`,
            ' · ',
            WAREHOUSE_STOCK_READONLY_NOTE,
          ]),
          h('div', {class: 'wms-stock-controls'}, [
            props.allowedWarehouses.length > 0
              ? h('label', {class: 'wms-wh-label'}, [
                  'Склад ',
                  h(
                    'select',
                    {
                      'data-af-stock-warehouse-select': 'true',
                      value: props.warehouseId,
                      onChange: (ev: Event) => {
                        const target = ev.target as HTMLSelectElement;
                        props.onSelectWarehouse(target.value);
                      },
                    },
                    [
                      h('option', {value: ''}, 'Все разрешённые склады'),
                      ...props.allowedWarehouses.map(wh =>
                        h('option', {key: wh.id, value: wh.id}, wh.label),
                      ),
                    ],
                  ),
                ])
              : null,
            h(
              'button',
              {
                ref: checkBtnRef,
                type: 'button',
                'data-af-stock-check-warehouse': 'true',
                onClick: () => props.onCheckWarehouse(),
              },
              'Проверить выбранный склад',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-stock-reload': 'true',
                onClick: () => props.onReload(),
              },
              'Перечитать остатки',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-stock-help': 'true',
                onClick: () => props.onOpenHelp(),
              },
              'Помощь',
            ),
          ]),
        ]),
      ];

      if (props.notice) {
        children.push(
          h('p', {role: 'status', 'data-af-stock-notice': 'true'}, props.notice),
        );
      }

      if (props.status === 'unconfigured') {
        children.push(
          h('div', {role: 'status', 'data-af-stock-unconfigured': 'true'}, [
            h('p', WAREHOUSE_STOCK_SOURCE_UNCONFIGURED_MESSAGE),
          ]),
        );
        return h(
          'section',
          {
            class: 'wms-stock-panel',
            'data-ui-element-id': 'stock',
            'data-af-screen-id': WAREHOUSE_STOCK_SCREEN_ID,
            'data-af-direction-id': props.directionId,
          },
          children,
        );
      }

      if (props.status === 'forbidden') {
        const refCode = safeOpaqueRef(props.supportRef);
        children.push(
          h('div', {role: 'alert', 'data-af-stock-forbidden': 'true'}, [
            h('p', props.error || WAREHOUSE_STOCK_FORBIDDEN_MESSAGE),
            refCode
              ? h('p', {'data-af-stock-support-ref': refCode}, `Код обращения: ${refCode}`)
              : null,
          ]),
        );
        return h(
          'section',
          {
            class: 'wms-stock-panel',
            'data-ui-element-id': 'stock',
            'data-af-screen-id': WAREHOUSE_STOCK_SCREEN_ID,
            'data-af-direction-id': props.directionId,
          },
          children,
        );
      }

      if (props.status === 'error') {
        const refCode = safeOpaqueRef(props.supportRef);
        children.push(
          h('div', {role: 'alert', 'data-af-stock-error': 'true'}, [
            h('p', props.error || 'Не удалось загрузить остатки склада.'),
            refCode
              ? h('p', {'data-af-stock-support-ref': refCode}, `Код обращения: ${refCode}`)
              : null,
          ]),
        );
      }

      if (props.status === 'loading') {
        children.push(
          h('p', {role: 'status', 'data-af-stock-loading': 'true'}, 'Загрузка остатков...'),
        );
      } else if (props.status === 'empty' || (props.status === 'ok' && props.items.length === 0)) {
        children.push(
          h('div', {role: 'status', 'data-af-stock-empty': 'true'}, [
            h('p', WAREHOUSE_STOCK_EMPTY_MESSAGE),
            h(
              'button',
              {
                type: 'button',
                'data-af-stock-empty-cta': 'true',
                onClick: () => props.onCheckWarehouse(),
              },
              'Проверить выбранный склад',
            ),
          ]),
        );
      } else if (props.items.length > 0) {
        children.push(
          h(
            'ul',
            {ref: listElRef, class: 'wms-stock-list', 'data-af-stock-list': 'true'},
            props.items.map(lot =>
              h(
                'li',
                {
                  key: lot.lotId,
                  'data-af-stock-lot-row': lot.lotId,
                  'data-af-warehouse-id': lot.warehouseId,
                  'data-af-lot-selected': props.selectedLot?.lotId === lot.lotId ? 'true' : 'false',
                },
                [
                  h('div', {class: 'wms-lot-summary'}, [
                    h('strong', lot.itemLabel),
                    ' · ',
                    h('span', lot.warehouseLabel),
                    ' · ',
                    h('span', {'data-af-lot-qty': lot.lotId}, `${lot.currentQtyMicro} мкед.`),
                    ' · ',
                    h(
                      'span',
                      {'data-af-lot-cost': lot.lotId},
                      `${lot.currentCost.minor} коп. ${lot.currentCost.currency}`,
                    ),
                    lot.discrepancyQtyMicro && lot.discrepancyQtyMicro !== '0'
                      ? h(
                          'span',
                          {'data-af-lot-discrepancy': lot.lotId},
                          ` · Расхождение: ${lot.discrepancyQtyMicro} мкед.`,
                        )
                      : null,
                  ]),
                  h(
                    'button',
                    {
                      type: 'button',
                      'data-af-stock-show-moves': lot.lotId,
                      'data-af-action-id': WAREHOUSE_STOCK_ACTION_ID,
                      disabled: !props.canReadStock,
                      onClick: () => props.onShowMoves(lot.lotId),
                    },
                    'Показать движения',
                  ),
                ],
              ),
            ),
          ),
        );
        if (!props.complete && props.nextCursor) {
          children.push(
            h(
              'button',
              {
                type: 'button',
                'data-af-stock-load-more': 'true',
                disabled: props.status === 'loading_more',
                onClick: () => props.onLoadMoreLots(),
              },
              props.status === 'loading_more' ? 'Загрузка...' : 'Загрузить ещё партии',
            ),
          );
        }
      }

      if (props.selectedLot) {
        const lot = props.selectedLot;
        const recon = props.reconciliation;
        const moveErrRef = safeOpaqueRef(props.movesSupportRef);
        children.push(
          h(
            'aside',
            {
              class: 'wms-lot-moves',
              'data-af-stock-moves-panel': lot.lotId,
              'aria-label': `Движения партии ${lot.lotId}`,
            },
            [
              h('div', {class: 'wms-moves-header'}, [
                h('h3', {'data-af-moves-heading': 'true'}, `Движения партии: ${lot.itemLabel}`),
                h(
                  'button',
                  {
                    type: 'button',
                    'data-af-stock-moves-close': 'true',
                    onClick: () => props.onCloseMoves(),
                  },
                  'Закрыть движения',
                ),
              ]),
              props.movesStatus === 'loading'
                ? h('p', {role: 'status', 'data-af-moves-loading': 'true'}, 'Загрузка движений...')
                : null,
              props.movesStatus === 'forbidden'
                ? h('div', {role: 'alert', 'data-af-moves-forbidden': 'true'}, [
                    h('p', props.movesError || WAREHOUSE_STOCK_BASIS_DENIED_MESSAGE),
                    moveErrRef
                      ? h('p', {'data-af-moves-support-ref': moveErrRef}, `Код обращения: ${moveErrRef}`)
                      : null,
                  ])
                : null,
              props.movesStatus === 'error'
                ? h('div', {role: 'alert', 'data-af-moves-error': 'true'}, [
                    h('p', props.movesError || 'Не удалось загрузить движения партии.'),
                    moveErrRef
                      ? h('p', {'data-af-moves-support-ref': moveErrRef}, `Код обращения: ${moveErrRef}`)
                      : null,
                  ])
                : null,
              recon && props.movesStatus !== 'forbidden'
                ? h('dl', {'data-af-moves-reconciliation': 'true'}, [
                    h('dt', 'Начало'),
                    h(
                      'dd',
                      {'data-af-recon-opening': 'true'},
                      `${recon.openingQtyMicro} мкед. / ${recon.openingCostMinor} коп. ${recon.currency}`,
                    ),
                    h('dt', 'Подтверждённый расход'),
                    h(
                      'dd',
                      {'data-af-recon-issues': 'true'},
                      `${recon.confirmedIssueQtyMicro} мкед. / ${recon.confirmedIssueCostMinor} коп. ${recon.currency}`,
                    ),
                    h('dt', 'Остаток'),
                    h(
                      'dd',
                      {
                        'data-af-recon-remaining': 'true',
                        'data-af-recon-zero-verified': recon.zeroVerified ? 'true' : 'false',
                      },
                      recon.complete
                        ? `${recon.remainingQtyMicro} мкед. / ${recon.remainingCostMinor} коп. ${recon.currency}`
                        : `Неполная выборка (предварительно ${recon.remainingQtyMicro} мкед.)`,
                    ),
                  ])
                : null,
              !props.movesComplete && props.movesStatus !== 'forbidden'
                ? h('p', {role: 'status', 'data-af-moves-incomplete': 'true'}, WAREHOUSE_STOCK_INCOMPLETE_NOTE)
                : null,
              props.movesStatus !== 'forbidden' && props.moves.length > 0
                ? h(
                    'ul',
                    {'data-af-moves-list': 'true'},
                    props.moves.map(m =>
                      h('li', {key: m.moveId, 'data-af-move-row': m.moveId}, [
                        `${m.occurredOn} · ${m.direction === 'OUT' ? 'Расход' : 'Приход'} · ${m.qtyMicro} мкед. · ${m.cost.minor} коп. ${m.cost.currency} · ${m.status}`,
                        props.canReadBasis && m.basisDocId
                          ? h('span', {'data-af-move-basis': m.moveId}, ` · Основание: ${m.basisDocId}`)
                          : null,
                      ]),
                    ),
                  )
                : null,
              !props.movesComplete && props.movesNextCursor && props.movesStatus !== 'forbidden'
                ? h(
                    'button',
                    {
                      type: 'button',
                      'data-af-moves-load-more': 'true',
                      disabled: props.movesStatus === 'loading_more',
                      onClick: () => props.onLoadMoreMoves(),
                    },
                    props.movesStatus === 'loading_more' ? 'Загрузка...' : 'Загрузить последнюю страницу',
                  )
                : null,
            ],
          ),
        );
      }

      return h(
        'section',
        {
          class: 'wms-stock-panel',
          'data-ui-element-id': 'stock',
          'data-af-screen-id': WAREHOUSE_STOCK_SCREEN_ID,
          'data-af-direction-id': props.directionId,
        },
        children,
      );
    };
  },
});
