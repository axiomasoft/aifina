import {defineComponent, h, nextTick, ref, watch, type PropType} from 'vue';
import {safeOpaqueRef} from './accessGuard';
import {
  WAREHOUSE_STOCK_BASIS_DENIED_MESSAGE,
  WAREHOUSE_STOCK_FORBIDDEN_MESSAGE,
  WAREHOUSE_STOCK_INCOMPLETE_NOTE,
  WAREHOUSE_STOCK_SOURCE_UNCONFIGURED_MESSAGE,
  computeMoveCostDelta,
  type StockLotMove,
  type WarehouseStockLot,
  type WarehouseStockStatus,
} from './warehouseStock';

export const WAREHOUSE_MOVEMENTS_SCREEN_ID = 'aifina.warehouse_marketplace.movements';
export const WAREHOUSE_OPEN_SOURCE_ACTION_ID = 'open_source';
export const WAREHOUSE_MOVEMENTS_EMPTY_PERIOD_LABEL = 'Выбрать период';
export const WAREHOUSE_MOVEMENTS_READONLY_NOTE =
  'Повторное открытие и перечитывание цепочки не проводят поздний приход; старый отчёт остаётся воспроизводимым.';
export const WAREHOUSE_MOVEMENTS_ROUTE_REVOKED_MESSAGE =
  'Назначение «Движения» отключено для текущей роли. Выполнен возврат к остаткам без прежних полей.';

export const WarehouseMovementsPanel = defineComponent({
  name: 'WarehouseMovementsPanel',
  props: {
    status: {type: String as PropType<WarehouseStockStatus>, required: true},
    movesStatus: {type: String as PropType<WarehouseStockStatus>, required: true},
    directionId: {type: String, required: true},
    period: {type: String, required: true},
    lots: {type: Array as PropType<readonly WarehouseStockLot[]>, required: true},
    selectedLot: {type: Object as PropType<WarehouseStockLot | null>, default: null},
    moves: {type: Array as PropType<readonly StockLotMove[]>, required: true},
    selectedMoveId: {type: String, required: true},
    movesComplete: {type: Boolean, required: true},
    movesNextCursor: {type: String as PropType<string | null>, default: null},
    canReadStock: {type: Boolean, required: true},
    canReadBasis: {type: Boolean, required: true},
    error: {type: String, required: true},
    supportRef: {type: String, required: true},
    notice: {type: String, required: true},
    focusTarget: {type: String, required: true},
    onSelectPeriod: {type: Function as PropType<(period: string) => void>, required: true},
    onSelectLot: {type: Function as PropType<(lotId: string) => void>, required: true},
    onOpenSource: {type: Function as PropType<(moveId: string) => void>, required: true},
    onCloseSource: {type: Function as PropType<() => void>, required: true},
    onLoadMoreMoves: {type: Function as PropType<() => void>, required: true},
    onReload: {type: Function as PropType<() => void>, required: true},
    onOpenHelp: {type: Function as PropType<() => void>, required: true},
  },
  setup(props) {
    const periodInputRef = ref<HTMLInputElement | null>(null);
    const closeSourceBtnRef = ref<HTMLButtonElement | null>(null);
    const sourceButtons = new Map<string, HTMLButtonElement>();

    const setSourceBtn = (moveId: string, el: unknown) => {
      if (el instanceof HTMLButtonElement) sourceButtons.set(moveId, el);
      else sourceButtons.delete(moveId);
    };

    watch(
      () => props.focusTarget,
      target => {
        if (!target) return;
        void nextTick(() => {
          if (target === 'period') periodInputRef.value?.focus();
          else if (target === 'source_close') closeSourceBtnRef.value?.focus();
          else if (target.startsWith('move:')) {
            sourceButtons.get(target.slice('move:'.length))?.focus();
          }
        });
      },
      {immediate: true},
    );

    return () => {
      const errRef = safeOpaqueRef(props.supportRef);
      const selectedMove = props.selectedMoveId
        ? props.moves.find(m => m.moveId === props.selectedMoveId) ?? null
        : null;
      const visibleMoves = props.period
        ? props.moves.filter(m => !m.occurredOn || m.occurredOn.startsWith(props.period))
        : props.moves;

      const children = [
        h('header', {class: 'wms-movements-head'}, [
          h('h2', {'data-af-mov-heading': 'true', tabindex: '-1'}, 'Движения'),
          h('p', {'data-af-mov-readonly': 'true'}, WAREHOUSE_MOVEMENTS_READONLY_NOTE),
          h('div', {'data-af-mov-admissions': 'true'}, [
            h('span', {'data-af-mov-perm-stock': props.canReadStock ? 'true' : 'false'}, `inventory.stock.read: ${props.canReadStock ? 'разрешено' : 'закрыто'}`),
            h('span', {'data-af-mov-perm-basis': props.canReadBasis ? 'true' : 'false'}, `doc.primary.read: ${props.canReadBasis ? 'разрешено' : 'закрыто'}`),
          ]),
          h('div', {class: 'wms-movements-controls'}, [
            h('label', {for: 'af-mov-period'}, 'Период: '),
            h('input', {
              ref: periodInputRef,
              id: 'af-mov-period',
              type: 'text',
              placeholder: 'YYYY-MM',
              'data-af-mov-period': 'true',
              value: props.period,
              onChange: (ev: Event) => {
                props.onSelectPeriod((ev.target as HTMLInputElement).value.trim());
              },
            }),
            props.lots.length > 0
              ? h(
                  'select',
                  {
                    'data-af-mov-lot-select': 'true',
                    value: props.selectedLot?.lotId ?? '',
                    onChange: (ev: Event) => {
                      const next = (ev.target as HTMLSelectElement).value;
                      if (next) props.onSelectLot(next);
                    },
                  },
                  [
                    h('option', {value: ''}, 'Выберите партию'),
                    ...props.lots.map(lot =>
                      h('option', {key: lot.lotId, value: lot.lotId}, `${lot.itemLabel} — ${lot.warehouseLabel}`),
                    ),
                  ],
                )
              : null,
            h(
              'button',
              {type: 'button', 'data-af-mov-reload': 'true', onClick: () => props.onReload()},
              'Обновить',
            ),
            h(
              'button',
              {type: 'button', 'data-af-mov-help': 'true', onClick: () => props.onOpenHelp()},
              'Помощь',
            ),
          ]),
        ]),
      ];

      if (props.notice) {
        children.push(h('p', {role: 'status', 'data-af-mov-notice': 'true'}, props.notice));
      }

      if (props.status === 'unconfigured') {
        children.push(
          h('div', {role: 'status', 'data-af-mov-unconfigured': 'true'}, WAREHOUSE_STOCK_SOURCE_UNCONFIGURED_MESSAGE),
        );
      } else if (props.status === 'forbidden' || props.movesStatus === 'forbidden') {
        children.push(
          h('div', {role: 'alert', 'data-af-mov-forbidden': 'true'}, [
            h('p', props.error || WAREHOUSE_STOCK_FORBIDDEN_MESSAGE),
            errRef ? h('p', {'data-af-mov-support-ref': errRef}, `Код обращения: ${errRef}`) : null,
          ]),
        );
      } else if (props.status === 'error' || props.movesStatus === 'error') {
        children.push(
          h('div', {role: 'alert', 'data-af-mov-error': 'true'}, [
            h('p', props.error || 'Не удалось загрузить движения.'),
            errRef ? h('p', {'data-af-mov-support-ref': errRef}, `Код обращения: ${errRef}`) : null,
          ]),
        );
      } else {
        if (!props.movesComplete && props.movesStatus !== 'loading' && props.selectedLot) {
          children.push(
            h('p', {role: 'status', 'data-af-mov-incomplete': 'true'}, WAREHOUSE_STOCK_INCOMPLETE_NOTE),
          );
        }

        if (props.status === 'loading' || props.movesStatus === 'loading') {
          children.push(h('p', {role: 'status', 'data-af-mov-loading': 'true'}, 'Загрузка движений...'));
        } else if (visibleMoves.length === 0) {
          if (props.movesComplete || !props.selectedLot) {
            children.push(
              h('div', {'data-af-mov-empty': 'true'}, [
                h('p', 'За выбранный период и партию движений нет.'),
                props.canReadStock
                  ? h(
                      'button',
                      {
                        type: 'button',
                        'data-af-mov-empty-period': 'true',
                        onClick: () => periodInputRef.value?.focus(),
                      },
                      WAREHOUSE_MOVEMENTS_EMPTY_PERIOD_LABEL,
                    )
                  : null,
              ]),
            );
          }
        } else {
          children.push(
            h(
              'ul',
              {'data-af-mov-list': 'true'},
              visibleMoves.map(m => {
                const delta = computeMoveCostDelta(m);
                return h('li', {key: m.moveId, 'data-af-mov-row': m.moveId}, [
                  h('span', [
                    `${m.occurredOn} · ${m.direction === 'OUT' ? 'Расход' : 'Приход'} · ${m.qtyMicro} мкед. · ${m.cost.minor} коп. ${m.cost.currency} · ${m.status}`,
                    m.isLateReceipt ? h('span', {'data-af-mov-late-badge': m.moveId}, ' · Поздний приход') : null,
                    delta ? h('span', {'data-af-mov-delta': m.moveId}, ` · Разница: ${delta.formatted}`) : null,
                  ]),
                  h(
                    'button',
                    {
                      ref: el => setSourceBtn(m.moveId, el),
                      type: 'button',
                      'data-af-mov-open-source': m.moveId,
                      'data-af-action-id': WAREHOUSE_OPEN_SOURCE_ACTION_ID,
                      disabled: !props.canReadStock,
                      onClick: () => props.onOpenSource(m.moveId),
                    },
                    'Открыть основание',
                  ),
                ]);
              }),
            ),
          );
        }

        if (!props.movesComplete && props.movesNextCursor) {
          children.push(
            h(
              'button',
              {
                type: 'button',
                'data-af-mov-load-more': 'true',
                disabled: props.movesStatus === 'loading_more',
                onClick: () => props.onLoadMoreMoves(),
              },
              props.movesStatus === 'loading_more' ? 'Загрузка...' : 'Загрузить ещё',
            ),
          );
        }
      }

      if (selectedMove) {
        const delta = computeMoveCostDelta(selectedMove);
        children.push(
          h(
            'aside',
            {
              role: 'region',
              'aria-label': `Основание движения ${selectedMove.moveId}`,
              'data-af-mov-source-panel': selectedMove.moveId,
            },
            [
              h('h3', `Основание движения ${selectedMove.moveId}`),
              !props.canReadBasis
                ? h('div', {role: 'alert', 'data-af-mov-basis-denied': 'true'}, [
                    h('p', WAREHOUSE_STOCK_BASIS_DENIED_MESSAGE),
                    selectedMove.correctionPeriod
                      ? h('p', `Доступный период исправления: ${selectedMove.correctionPeriod}`)
                      : null,
                  ])
                : h('div', {'data-af-mov-basis-body': 'true'}, [
                    selectedMove.basisDocId
                      ? h('p', {'data-af-mov-basis-doc': selectedMove.basisDocId}, `Документ-основание: ${selectedMove.basisDocId}`)
                      : h('p', 'Документ-основание не привязан.'),
                    selectedMove.provisionalCost
                      ? h(
                          'p',
                          {'data-af-mov-provisional': selectedMove.provisionalCost.minor},
                          `Исходная предварительная оценка: ${selectedMove.provisionalCost.minor} коп. ${selectedMove.provisionalCost.currency}`,
                        )
                      : null,
                    selectedMove.lateReceiptActualCost
                      ? h(
                          'p',
                          {'data-af-mov-actual': selectedMove.lateReceiptActualCost.minor},
                          `Оценка позднего прихода: ${selectedMove.lateReceiptActualCost.minor} коп. ${selectedMove.lateReceiptActualCost.currency}`,
                        )
                      : null,
                    delta
                      ? h('p', {'data-af-mov-source-delta': delta.deltaMinor}, `Разница по стоимости расхода: ${delta.formatted}`)
                      : null,
                    selectedMove.economicDate
                      ? h('p', `Дата операции: ${selectedMove.economicDate}`)
                      : null,
                    selectedMove.correctionPeriod
                      ? h('p', `Период исправления: ${selectedMove.correctionPeriod}`)
                      : null,
                    selectedMove.snapshotVersion
                      ? h('p', {'data-af-mov-snapshot': selectedMove.snapshotVersion}, `Версия старого отчёта: ${selectedMove.snapshotVersion}`)
                      : null,
                    h('p', {'data-af-mov-no-posting': 'true'}, 'Повторное открытие цепочки не проводит приход.'),
                  ]),
              h(
                'button',
                {
                  ref: closeSourceBtnRef,
                  type: 'button',
                  'data-af-mov-source-close': 'true',
                  onClick: () => props.onCloseSource(),
                },
                'Вернуться к движению',
              ),
            ],
          ),
        );
      }

      return h(
        'section',
        {
          class: 'wms-movements-panel',
          'data-ui-element-id': 'movements',
          'data-af-screen-id': WAREHOUSE_MOVEMENTS_SCREEN_ID,
          'data-af-direction-id': props.directionId,
        },
        children,
      );
    };
  },
});
