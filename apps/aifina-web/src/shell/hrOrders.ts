import {defineComponent, h, nextTick, ref, watch, type PropType} from 'vue';
import {safeOpaqueRef} from './accessGuard';

export const HR_ORDERS_SCREEN_ID = 'aifina.hr_payroll.hr_orders';
export const HR_NEW_ORDER_ACTION_ID = 'new_order';
export const HR_PAYROLL_RUNS_SCREEN_ID = 'aifina.hr_payroll.payroll_runs';

export const HR_ORDERS_SOURCE_UNCONFIGURED_MESSAGE =
  'Источник кадровых документов не подключён (граница поставки: HTTP-маршрут чтения и подготовки hr_orders / H1 отсутствует в aifina-api; GET /api/v1/ui/screens/hr_payroll возвращает section_page). Действие «Подготовить приказ» закрыто без подстановки владельца или прежнего черновика.';
export const HR_ORDERS_FORBIDDEN_MESSAGE =
  'Доступ к кадровым документам закрыт или отозван (требуются hr.employee.read и hr.order.manage).';
export const HR_ORDERS_DATE_DENIED_MESSAGE =
  'Допуск к дате применения запрещён. Закрытый период не переоткрыт — обратитесь к ответственному за период.';
export const HR_ORDERS_BASIS_DENIED_MESSAGE =
  'Доступ к основанию приказа запрещён. Поля закрытого документа скрыты — показан только разрешённый уровень.';
export const HR_ORDERS_REVOKED_MESSAGE =
  'Права доступа изменились. Прежние кадровые данные закрыты; выполните повторную проверку допуска.';
export const HR_ORDERS_ROUTE_REVOKED_MESSAGE =
  'Назначение «Кадровые документы» отключено для текущей роли. Выполнен возврат на разрешённый раздел без прежних полей.';
export const HR_ORDERS_EMPTY_SELECT_LABEL = 'Выбрать сотрудника';
export const HR_ORDERS_EMPTY_NO_ACCESS_MESSAGE =
  'Нет доступных приказов. Шаг «Выбрать сотрудника» закрыт без прав hr.employee.read и hr.order.manage.';
export const HR_ORDERS_INCOMPLETE_NOTE =
  'Показана неполная выборка (последняя страница ещё не загружена). Вывод об отсутствии приказов запрещён.';
export const HR_ORDERS_READONLY_NOTE =
  'Кадры и расчёт: приказы и изменения за период. До утверждения видны дата применения, договор и месяц отражения; закрытый период не переоткрывается.';
export const HR_ORDERS_MISSING_TARGET_MESSAGE =
  'Запрошенный приказ не найден в текущем договоре или периоде. Соседний документ не подставляется.';
export const HR_ORDERS_ORG_MISMATCH_MESSAGE =
  'Ответ другой организации отклонён. Текущие кадровые данные не изменены.';
export const HR_ORDERS_UNKNOWN_OUTCOME_MESSAGE =
  'Ответ сохранения потерян. Повторная запись заблокирована до повторного чтения по ключу попытки.';

const INT_STR_RE = /^(?:0|-?[1-9][0-9]{0,24})$/;
const SAFE_ID_RE = /^[A-Za-z0-9._:-]{1,80}$/;
const SAFE_SECTION_RE = /^[a-z0-9_]{1,48}$/;
const SAFE_PERIOD_RE = /^\d{4}-\d{2}$/;
const SAFE_DAY_RE = /^\d{4}-\d{2}-\d{2}$/;

export type HrOrdersStatus =
  | 'idle'
  | 'unconfigured'
  | 'loading'
  | 'loading_more'
  | 'ok'
  | 'empty'
  | 'forbidden'
  | 'error';

export type HrOrderPanelMode = 'none' | 'detail' | 'prepare';

export type HrOrderPrepareStatus =
  | 'idle'
  | 'submitting'
  | 'unknown_outcome'
  | 'reconciling'
  | 'saved'
  | 'basis_denied'
  | 'date_denied'
  | 'forbidden'
  | 'error';

export type HrContractRef = {
  readonly employeeId: string;
  readonly employeeLabel: string;
  readonly contractId: string;
  readonly contractLabel: string;
  readonly orgId: string;
};

export type HrOrderSummary = {
  readonly orderId: string;
  readonly orgId: string;
  readonly employeeId: string;
  readonly employeeLabel: string;
  readonly contractId: string;
  readonly contractLabel: string;
  readonly orderKind: string;
  readonly effectiveDate: string;
  readonly postingPeriod: string;
  /** Canonical decimal string in thousandths of a day (e.g. '1000' = 1 day). */
  readonly durationDaysMilli: string;
  readonly version: string;
  readonly status: string;
  readonly consequenceSummary: string;
  readonly closedPeriodLabel?: string;
  readonly closedPeriodReopened?: boolean;
  readonly basisAllowed?: boolean;
  readonly dateAllowed?: boolean;
  readonly periodResponsible?: string;
};

export type HrOrdersListRequest = {
  readonly orgId: string;
  readonly period?: string;
  readonly employeeId?: string;
  readonly contractId?: string;
  readonly cursor?: string;
  readonly limit?: number;
};

export type HrOrdersListResponse = {
  readonly orgId: string;
  readonly period: string;
  readonly canReadEmployee: boolean;
  readonly canManageOrder: boolean;
  readonly canAccessDate: boolean;
  readonly complete: boolean;
  readonly items: readonly HrOrderSummary[];
  readonly availableContracts?: readonly HrContractRef[];
  readonly periodResponsible?: string;
  readonly permissionsVersion?: string;
  readonly snapshotLabel?: string;
  readonly nextCursor?: string | null;
};

export type HrPrepareOrderRequest = {
  readonly orgId: string;
  readonly employeeId: string;
  readonly contractId: string;
  readonly orderKind: string;
  readonly effectiveDate: string;
  readonly postingPeriod: string;
  readonly durationDaysMilli: string;
  readonly note: string;
  readonly attemptKey: string;
};

export type HrPrepareOrderResult = {
  readonly orderId: string;
  readonly orgId: string;
  readonly employeeId: string;
  readonly employeeLabel: string;
  readonly contractId: string;
  readonly contractLabel: string;
  readonly orderKind: string;
  readonly effectiveDate: string;
  readonly postingPeriod: string;
  readonly durationDaysMilli: string;
  readonly version: string;
  readonly status: string;
  readonly attemptKey: string;
  readonly consequenceSummary: string;
  readonly closedPeriodLabel?: string;
  readonly closedPeriodReopened?: boolean;
  readonly basisAllowed?: boolean;
  readonly dateAllowed?: boolean;
  readonly periodResponsible?: string;
  readonly permissionsVersion?: string;
  readonly receiptRef?: string;
};

export type HrRereadOrderRequest = {
  readonly orgId: string;
  readonly attemptKey: string;
  readonly employeeId?: string;
  readonly contractId?: string;
};

export type HrOrderDraftState = {
  readonly employeeId: string;
  readonly contractId: string;
  readonly orderKind: string;
  readonly effectiveDate: string;
  readonly postingPeriod: string;
  readonly durationDaysMilli: string;
  readonly note: string;
  readonly attemptKey: string;
  readonly status: HrOrderPrepareStatus;
  readonly error: string;
  readonly supportRef: string;
  readonly periodResponsible: string;
  readonly receiptRef: string;
  readonly result: HrPrepareOrderResult | null;
};

export function createEmptyHrOrderDraft(defaultPeriod = '2026-04'): HrOrderDraftState {
  return {
    employeeId: '',
    contractId: '',
    orderKind: 'LATE_ABSENCE',
    effectiveDate: '',
    postingPeriod: SAFE_PERIOD_RE.test(defaultPeriod) ? defaultPeriod : '2026-04',
    durationDaysMilli: '1000',
    note: '',
    attemptKey: '',
    status: 'idle',
    error: '',
    supportRef: '',
    periodResponsible: '',
    receiptRef: '',
    result: null,
  };
}

export function isValidDurationDaysMilli(raw: string): boolean {
  const trimmed = raw.trim();
  if (!INT_STR_RE.test(trimmed)) return false;
  try {
    return BigInt(trimmed) > 0n;
  } catch {
    return false;
  }
}

export function formatDurationDaysRu(raw: string): string {
  const trimmed = raw.trim();
  if (!INT_STR_RE.test(trimmed)) return 'некорректная длительность';
  const val = BigInt(trimmed);
  const neg = val < 0n;
  const abs = neg ? -val : val;
  const whole = abs / 1000n;
  const frac = abs % 1000n;
  const fracStr = frac.toString().padStart(3, '0');
  return `${neg ? '-' : ''}${whole.toString()},${fracStr} дн. (${trimmed} тыс. дн.)`;
}

export function isValidEffectiveDate(raw: string): boolean {
  return SAFE_DAY_RE.test(raw.trim());
}

export function isValidPeriod(raw: string): boolean {
  return SAFE_PERIOD_RE.test(raw.trim());
}

export function mergeHrOrders(
  existing: readonly HrOrderSummary[],
  incoming: readonly HrOrderSummary[],
): HrOrderSummary[] {
  const byId = new Map<string, HrOrderSummary>();
  for (const item of existing) byId.set(item.orderId, item);
  for (const item of incoming) byId.set(item.orderId, item);
  return [...byId.values()];
}

export function filterHrOrdersByContract(
  items: readonly HrOrderSummary[],
  contractId: string,
): HrOrderSummary[] {
  const trimmed = contractId.trim();
  if (!trimmed) return [...items];
  return items.filter(item => item.contractId === trimmed);
}

export function orderSummaryFromPrepareResult(r: HrPrepareOrderResult): HrOrderSummary {
  return {
    orderId: r.orderId,
    orgId: r.orgId,
    employeeId: r.employeeId,
    employeeLabel: r.employeeLabel,
    contractId: r.contractId,
    contractLabel: r.contractLabel,
    orderKind: r.orderKind,
    effectiveDate: r.effectiveDate,
    postingPeriod: r.postingPeriod,
    durationDaysMilli: r.durationDaysMilli,
    version: r.version,
    status: r.status,
    consequenceSummary: r.consequenceSummary,
    ...(r.closedPeriodLabel !== undefined ? {closedPeriodLabel: r.closedPeriodLabel} : {}),
    ...(r.closedPeriodReopened !== undefined ? {closedPeriodReopened: r.closedPeriodReopened} : {}),
    ...(r.basisAllowed !== undefined ? {basisAllowed: r.basisAllowed} : {}),
    ...(r.dateAllowed !== undefined ? {dateAllowed: r.dateAllowed} : {}),
    ...(r.periodResponsible !== undefined ? {periodResponsible: r.periodResponsible} : {}),
  };
}

export function makeHrOrderAttemptKey(): string {
  const raw =
    typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
      ? crypto.randomUUID().replaceAll('-', '')
      : `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 14)}`;
  return `hr_ord_${raw}`.slice(0, 80);
}

export function readHrOrdersRoute(
  search = typeof window !== 'undefined' ? window.location.search : '',
): {
  readonly section: string;
  readonly period: string;
  readonly employeeId: string;
  readonly contractId: string;
  readonly orderId: string;
} {
  const params = new URLSearchParams(search);
  const rawSection = (params.get('section') ?? '').trim();
  const rawPeriod = (params.get('hrPeriod') ?? '').trim();
  const rawEmp = (params.get('hrEmp') ?? '').trim();
  const rawContract = (params.get('hrContract') ?? '').trim();
  const rawOrder = (params.get('hrOrder') ?? '').trim();
  return {
    section: SAFE_SECTION_RE.test(rawSection) ? rawSection : '',
    period: SAFE_PERIOD_RE.test(rawPeriod) ? rawPeriod : '',
    employeeId: SAFE_ID_RE.test(rawEmp) ? rawEmp : '',
    contractId: SAFE_ID_RE.test(rawContract) ? rawContract : '',
    orderId: SAFE_ID_RE.test(rawOrder) ? rawOrder : '',
  };
}

export function writeHrOrdersRoute(
  next: {
    readonly section?: string;
    readonly period?: string;
    readonly employeeId?: string;
    readonly contractId?: string;
    readonly orderId?: string;
  },
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  let changed = false;
  const pairs: readonly [keyof typeof next, string, RegExp][] = [
    ['section', 'section', SAFE_SECTION_RE],
    ['period', 'hrPeriod', SAFE_PERIOD_RE],
    ['employeeId', 'hrEmp', SAFE_ID_RE],
    ['contractId', 'hrContract', SAFE_ID_RE],
    ['orderId', 'hrOrder', SAFE_ID_RE],
  ];
  for (const [key, param, validator] of pairs) {
    if (!(key in next)) continue;
    const raw = next[key] ?? '';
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
        afHrSection: next.section ?? '',
        afHrPeriod: next.period ?? '',
        afHrEmp: next.employeeId ?? '',
        afHrContract: next.contractId ?? '',
        afHrOrder: next.orderId ?? '',
      },
      '',
      target,
    );
  } else {
    window.history.replaceState(window.history.state, '', target);
  }
}

export const HrPayrollRunsEntryCard = defineComponent({
  name: 'HrPayrollRunsEntryCard',
  props: {
    period: {type: String, required: true},
    canOpenHrOrders: {type: Boolean, required: true},
    onOpenHrOrders: {type: Function as PropType<() => void>, required: true},
    canOpenTimesheets: {type: Boolean, default: false},
    onOpenTimesheets: {type: Function as PropType<() => void>, default: undefined},
  },
  setup(props) {
    return () =>
      h(
        'section',
        {
          class: 'hr-payroll-runs-entry',
          'data-ui-element-id': 'payroll_runs',
          'data-af-screen-id': HR_PAYROLL_RUNS_SCREEN_ID,
        },
        [
          h('header', {class: 'hr-orders-head'}, [
            h('h2', {'data-af-hr-payroll-runs-heading': 'true', tabindex: '-1'}, 'Расчёт зарплаты'),
            h('p', {'data-af-hr-payroll-runs-period': 'true'}, `Период: ${props.period || '2026-04'}`),
          ]),
          h('p', 'Расчёты и расхождения с прошлым периодом. Для позднего приказа перейдите в «Кадровые документы», для проверки отклонений — в «Табели».'),
          props.canOpenHrOrders
            ? h(
                'button',
                {
                  type: 'button',
                  'data-af-hr-open-hr-orders': 'true',
                  onClick: () => props.onOpenHrOrders(),
                },
                'Перейти к «Кадровые документы»',
              )
            : h(
                'p',
                {role: 'status', 'data-af-hr-orders-nav-disabled': 'true'},
                'Раздел «Кадровые документы» недоступен для текущей роли.',
              ),
          props.onOpenTimesheets
            ? props.canOpenTimesheets
              ? h(
                  'button',
                  {
                    type: 'button',
                    'data-af-hr-open-timesheets': 'true',
                    onClick: () => props.onOpenTimesheets?.(),
                  },
                  'Перейти к «Табели»',
                )
              : h(
                  'p',
                  {role: 'status', 'data-af-hr-timesheets-nav-disabled': 'true'},
                  'Раздел «Табели» недоступен для текущей роли.',
                )
            : null,
        ],
      );
  },
});

export const HrOrdersPanel = defineComponent({
  name: 'HrOrdersPanel',
  props: {
    status: {type: String as PropType<HrOrdersStatus>, required: true},
    period: {type: String, required: true},
    selectedEmployeeId: {type: String, required: true},
    selectedContractId: {type: String, required: true},
    availableContracts: {
      type: Array as PropType<readonly HrContractRef[]>,
      required: true,
    },
    items: {type: Array as PropType<readonly HrOrderSummary[]>, required: true},
    selectedOrder: {type: Object as PropType<HrOrderSummary | null>, default: null},
    panelMode: {type: String as PropType<HrOrderPanelMode>, required: true},
    draft: {type: Object as PropType<HrOrderDraftState>, required: true},
    canReadEmployee: {type: Boolean, required: true},
    canManageOrder: {type: Boolean, required: true},
    canAccessDate: {type: Boolean, required: true},
    periodResponsible: {type: String, required: true},
    complete: {type: Boolean, required: true},
    nextCursor: {type: String as PropType<string | null>, default: null},
    snapshotLabel: {type: String, required: true},
    error: {type: String, required: true},
    supportRef: {type: String, required: true},
    notice: {type: String, required: true},
    focusTarget: {type: String, required: true},
    onSelectContract: {type: Function as PropType<(employeeId: string, contractId: string) => void>, required: true},
    onOpenOrder: {type: Function as PropType<(orderId: string) => void>, required: true},
    onCloseDetail: {type: Function as PropType<() => void>, required: true},
    onReturnToDateAndContract: {type: Function as PropType<() => void>, required: true},
    onOpenPrepare: {type: Function as PropType<() => void>, required: true},
    onSelectEmployeeStep: {type: Function as PropType<() => void>, required: true},
    onUpdateDraft: {type: Function as PropType<(patch: Partial<HrOrderDraftState>) => void>, required: true},
    onSubmitPrepare: {type: Function as PropType<() => void>, required: true},
    onRereadPending: {type: Function as PropType<() => void>, required: true},
    onClosePrepare: {type: Function as PropType<() => void>, required: true},
    onLoadMore: {type: Function as PropType<() => void>, required: true},
    onReload: {type: Function as PropType<() => void>, required: true},
    onOpenHelp: {type: Function as PropType<() => void>, required: true},
  },
  setup(props) {
    const headingEl = ref<HTMLElement | null>(null);
    const detailCloseEl = ref<HTMLButtonElement | null>(null);
    const dateInputEl = ref<HTMLInputElement | null>(null);
    const newOrderBtnEl = ref<HTMLButtonElement | null>(null);
    const rowButtons = new Map<string, HTMLButtonElement>();

    watch(
      () => props.focusTarget,
      target => {
        if (!target) return;
        void nextTick(() => {
          if (target === 'heading') {
            headingEl.value?.focus();
          } else if (target === 'detail_close') {
            detailCloseEl.value?.focus();
          } else if (target === 'prepare_date') {
            dateInputEl.value?.focus();
          } else if (target === 'new_order') {
            newOrderBtnEl.value?.focus();
          } else if (target.startsWith('order:')) {
            const id = target.slice('order:'.length);
            rowButtons.get(id)?.focus();
          }
        });
      },
      {immediate: true},
    );

    const setRowButton = (orderId: string, el: unknown) => {
      if (el instanceof HTMLButtonElement) rowButtons.set(orderId, el);
      else rowButtons.delete(orderId);
    };

    const canStartPrepare = () =>
      props.status !== 'unconfigured' &&
      props.status !== 'forbidden' &&
      props.canReadEmployee &&
      props.canManageOrder;

    const findContractLabel = (contractId: string): string => {
      if (!contractId) return 'не выбран';
      const found = props.availableContracts.find(c => c.contractId === contractId);
      return found ? `${found.employeeLabel} / ${found.contractLabel}` : contractId;
    };

    return () => {
      const errRef = safeOpaqueRef(props.supportRef);
      const draftErrRef = safeOpaqueRef(props.draft.supportRef);
      const visibleItems = filterHrOrdersByContract(props.items, props.selectedContractId);
      const draftPendingLocked =
        props.draft.status === 'submitting' ||
        props.draft.status === 'unknown_outcome' ||
        props.draft.status === 'reconciling';

      const children = [
        h('header', {class: 'hr-orders-head'}, [
          h(
            'h2',
            {
              ref: headingEl,
              'data-af-hr-orders-heading': 'true',
              tabindex: '-1',
            },
            'Кадровые документы',
          ),
          h('div', {class: 'hr-orders-actions'}, [
            h(
              'button',
              {
                ref: newOrderBtnEl,
                type: 'button',
                'data-af-hr-new-order': 'true',
                'data-af-action-id': HR_NEW_ORDER_ACTION_ID,
                disabled: !canStartPrepare(),
                onClick: () => props.onOpenPrepare(),
              },
              'Подготовить приказ',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-hr-reload': 'true',
                disabled: props.status === 'loading' || props.status === 'loading_more',
                onClick: () => props.onReload(),
              },
              'Обновить',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-hr-help': 'true',
                onClick: () => props.onOpenHelp(),
              },
              'Помощь',
            ),
          ]),
        ]),
        h('p', {'data-af-hr-readonly-note': 'true'}, HR_ORDERS_READONLY_NOTE),
        h('div', {class: 'hr-orders-admissions', 'data-af-hr-admissions': 'true'}, [
          h(
            'span',
            {'data-af-hr-perm-read': props.canReadEmployee ? 'true' : 'false'},
            `hr.employee.read: ${props.canReadEmployee ? 'разрешено' : 'закрыто'}`,
          ),
          h(
            'span',
            {'data-af-hr-perm-manage': props.canManageOrder ? 'true' : 'false'},
            `hr.order.manage: ${props.canManageOrder ? 'разрешено' : 'закрыто'}`,
          ),
          h(
            'span',
            {'data-af-hr-perm-date': props.canAccessDate ? 'true' : 'false'},
            `Допуск даты: ${props.canAccessDate ? 'разрешён' : 'закрыт'}`,
          ),
          h(
            'span',
            {'data-af-hr-period': props.period || '2026-04'},
            `Период отражения: ${props.period || '2026-04'}`,
          ),
          props.snapshotLabel
            ? h('span', {'data-af-hr-snapshot': 'true'}, `Срез: ${props.snapshotLabel}`)
            : null,
        ]),
      ];

      if (props.status === 'unconfigured') {
        children.push(
          h(
            'div',
            {role: 'status', 'data-af-hr-unconfigured': 'true'},
            HR_ORDERS_SOURCE_UNCONFIGURED_MESSAGE,
          ),
        );
      }

      if (props.notice) {
        children.push(
          h('p', {role: 'status', 'data-af-hr-notice': 'true'}, props.notice),
        );
      }

      if (props.status === 'forbidden') {
        children.push(
          h('div', {role: 'alert', 'data-af-hr-forbidden': 'true'}, [
            h('p', props.error || HR_ORDERS_FORBIDDEN_MESSAGE),
            props.periodResponsible
              ? h(
                  'p',
                  {'data-af-hr-period-responsible': 'true'},
                  `Ответственный за период: ${props.periodResponsible}`,
                )
              : null,
            errRef
              ? h('p', {'data-af-hr-support-ref': errRef}, `Код обращения: ${errRef}`)
              : null,
          ]),
        );
      } else if (props.status === 'error') {
        children.push(
          h('div', {role: 'alert', 'data-af-hr-error': 'true'}, [
            h('p', props.error || 'Не удалось загрузить кадровые документы. Повторите чтение.'),
            errRef
              ? h('p', {'data-af-hr-support-ref': errRef}, `Код обращения: ${errRef}`)
              : null,
          ]),
        );
      }

      if (!props.canAccessDate && props.status !== 'unconfigured' && props.status !== 'forbidden') {
        children.push(
          h('div', {role: 'status', 'data-af-hr-date-denied': 'true'}, [
            h('p', HR_ORDERS_DATE_DENIED_MESSAGE),
            props.periodResponsible
              ? h(
                  'p',
                  {'data-af-hr-period-responsible': 'true'},
                  `Ответственный за период: ${props.periodResponsible}`,
                )
              : null,
          ]),
        );
      }

      // Always keep recovery bar visible if an in-flight/unknown_outcome draft exists on the shell.
      if (props.draft.status === 'unknown_outcome' || props.draft.status === 'reconciling') {
        children.push(
          h(
            'div',
            {role: 'alert', 'data-af-hr-pending-recovery': 'true'},
            [
              h('p', HR_ORDERS_UNKNOWN_OUTCOME_MESSAGE),
              props.draft.attemptKey
                ? h(
                    'p',
                    {'data-af-hr-attempt-key': props.draft.attemptKey},
                    `Ключ попытки: ${props.draft.attemptKey}`,
                  )
                : null,
              h(
                'button',
                {
                  type: 'button',
                  'data-af-hr-reread-pending': 'true',
                  disabled: props.draft.status === 'reconciling',
                  onClick: () => props.onRereadPending(),
                },
                props.draft.status === 'reconciling'
                  ? 'Проверка...'
                  : 'Повторно проверить приказ',
              ),
            ],
          ),
        );
      }

      if (props.status !== 'unconfigured' && props.status !== 'forbidden') {
        children.push(
          h('div', {class: 'hr-orders-filter', 'data-af-hr-contract-bar': 'true'}, [
            h('label', {for: 'af-hr-contract-select'}, 'Сотрудник и договор: '),
            h(
              'select',
              {
                id: 'af-hr-contract-select',
                'data-af-hr-contract-filter': 'true',
                value: props.selectedContractId,
                onChange: (ev: Event) => {
                  const nextContract = (ev.target as HTMLSelectElement).value;
                  if (!nextContract) {
                    props.onSelectContract('', '');
                    return;
                  }
                  const match = props.availableContracts.find(c => c.contractId === nextContract);
                  props.onSelectContract(match?.employeeId ?? '', nextContract);
                },
              },
              [
                h('option', {value: ''}, 'Все доступные договоры'),
                ...props.availableContracts.map(c =>
                  h(
                    'option',
                    {key: `${c.employeeId}::${c.contractId}`, value: c.contractId},
                    `${c.employeeLabel} — ${c.contractLabel}`,
                  ),
                ),
              ],
            ),
          ]),
        );

        if (!props.complete && props.status !== 'loading') {
          children.push(
            h('p', {role: 'status', 'data-af-hr-orders-incomplete': 'true'}, HR_ORDERS_INCOMPLETE_NOTE),
          );
        }

        if (props.status === 'loading') {
          children.push(h('p', {role: 'status', 'data-af-hr-loading': 'true'}, 'Загрузка кадровых документов...'));
        } else if (visibleItems.length === 0) {
          if (props.complete && props.status === 'empty' || (props.complete && props.items.length > 0)) {
            children.push(
              h('div', {'data-af-hr-empty': 'true'}, [
                h(
                  'p',
                  props.canReadEmployee && props.canManageOrder
                    ? 'За выбранный период и договор приказов нет.'
                    : HR_ORDERS_EMPTY_NO_ACCESS_MESSAGE,
                ),
                props.canReadEmployee && props.canManageOrder
                  ? h(
                      'button',
                      {
                        type: 'button',
                        'data-af-hr-select-employee': 'true',
                        onClick: () => props.onSelectEmployeeStep(),
                      },
                      HR_ORDERS_EMPTY_SELECT_LABEL,
                    )
                  : null,
              ]),
            );
          }
        } else {
          children.push(
            h(
              'ul',
              {'data-af-hr-orders-list': 'true'},
              visibleItems.map(order => {
                const basisAllowed = order.basisAllowed !== false;
                return h('li', {key: order.orderId, 'data-af-hr-order-row': order.orderId}, [
                  basisAllowed
                    ? h('div', {'data-af-hr-order-summary': order.orderId}, [
                        h('strong', `${order.orderId} (${order.version})`),
                        ` · ${order.orderKind} · ${order.employeeLabel} · договор ${order.contractLabel}`,
                        ` · дата действия ${order.effectiveDate} · отражение ${order.postingPeriod}`,
                        ` · ${formatDurationDaysRu(order.durationDaysMilli)} · ${order.status}`,
                        order.closedPeriodLabel
                          ? h(
                              'span',
                              {'data-af-hr-closed-period': order.orderId},
                              ` · Период ${order.closedPeriodLabel}: ${order.closedPeriodReopened ? 'переоткрыт' : 'не переоткрыт'}`,
                            )
                          : null,
                      ])
                    : h('div', {'data-af-hr-order-masked': order.orderId}, [
                        h('strong', `${order.orderId} (${order.version})`),
                        ` · ${HR_ORDERS_BASIS_DENIED_MESSAGE}`,
                        order.periodResponsible
                          ? h(
                              'span',
                              {'data-af-hr-period-responsible': 'true'},
                              ` · Ответственный за период: ${order.periodResponsible}`,
                            )
                          : null,
                      ]),
                  h(
                    'button',
                    {
                      ref: el => setRowButton(order.orderId, el),
                      type: 'button',
                      'data-af-hr-open-order': order.orderId,
                      onClick: () => props.onOpenOrder(order.orderId),
                    },
                    'Открыть приказ',
                  ),
                ]);
              }),
            ),
          );
        }

        if (!props.complete && props.nextCursor) {
          children.push(
            h(
              'button',
              {
                type: 'button',
                'data-af-hr-orders-load-more': 'true',
                disabled: props.status === 'loading_more',
                onClick: () => props.onLoadMore(),
              },
              props.status === 'loading_more' ? 'Загрузка...' : 'Показать ещё',
            ),
          );
        }
      }

      if (props.panelMode === 'detail' && props.selectedOrder) {
        const order = props.selectedOrder;
        const basisAllowed = order.basisAllowed !== false;
        const dateAllowed = order.dateAllowed !== false;
        children.push(
          h(
            'aside',
            {
              role: 'region',
              'aria-label': `Приказ ${order.orderId}`,
              'data-af-hr-detail': order.orderId,
            },
            [
              h('h3', `Приказ ${order.orderId} (${order.version})`),
              !basisAllowed
                ? h('div', {role: 'alert', 'data-af-hr-detail-basis-denied': 'true'}, [
                    h('p', HR_ORDERS_BASIS_DENIED_MESSAGE),
                    order.periodResponsible || props.periodResponsible
                      ? h(
                          'p',
                          {'data-af-hr-period-responsible': 'true'},
                          `Ответственный за период: ${order.periodResponsible || props.periodResponsible}`,
                        )
                      : null,
                  ])
                : h('dl', {'data-af-hr-detail-fields': 'true'}, [
                    h('dt', 'Сотрудник'),
                    h('dd', order.employeeLabel),
                    h('dt', 'Договор'),
                    h('dd', {'data-af-hr-detail-contract': order.contractId}, order.contractLabel),
                    h('dt', 'Дата действия'),
                    h(
                      'dd',
                      {'data-af-hr-detail-effective-date': order.effectiveDate},
                      dateAllowed ? order.effectiveDate : 'Скрыта (нет допуска даты)',
                    ),
                    h('dt', 'Месяц отражения'),
                    h('dd', {'data-af-hr-detail-posting-period': order.postingPeriod}, order.postingPeriod),
                    h('dt', 'Длительность'),
                    h('dd', formatDurationDaysRu(order.durationDaysMilli)),
                    h('dt', 'Последствия'),
                    h('dd', {'data-af-hr-detail-consequence': 'true'}, order.consequenceSummary),
                    order.closedPeriodLabel
                      ? h('dt', `Период ${order.closedPeriodLabel}`)
                      : null,
                    order.closedPeriodLabel
                      ? h(
                          'dd',
                          {'data-af-hr-detail-closed-status': order.closedPeriodReopened ? 'reopened' : 'closed'},
                          order.closedPeriodReopened ? 'переоткрыт' : 'не переоткрыт',
                        )
                      : null,
                  ]),
              h('div', {class: 'hr-orders-detail-actions'}, [
                h(
                  'button',
                  {
                    type: 'button',
                    'data-af-hr-return-date-contract': 'true',
                    onClick: () => props.onReturnToDateAndContract(),
                  },
                  'Вернуться к дате и договору',
                ),
                h(
                  'button',
                  {
                    ref: detailCloseEl,
                    type: 'button',
                    'data-af-hr-detail-close': 'true',
                    onClick: () => props.onCloseDetail(),
                  },
                  'Закрыть',
                ),
              ]),
            ],
          ),
        );
      }

      if (props.panelMode === 'prepare') {
        const d = props.draft;
        const previewContract = findContractLabel(d.contractId);
        const submitDisabled =
          !canStartPrepare() ||
          draftPendingLocked ||
          !props.canAccessDate ||
          !d.contractId ||
          !isValidEffectiveDate(d.effectiveDate) ||
          !isValidPeriod(d.postingPeriod) ||
          !isValidDurationDaysMilli(d.durationDaysMilli);

        children.push(
          h(
            'aside',
            {
              role: 'region',
              'aria-label': 'Подготовка позднего приказа',
              'data-af-hr-prepare-panel': 'true',
            },
            [
              h('h3', 'Подготовка приказа (позднее отсутствие)'),
              h('div', {class: 'hr-orders-form'}, [
                h('label', {for: 'af-hr-draft-contract'}, 'Сотрудник и договор'),
                h(
                  'select',
                  {
                    id: 'af-hr-draft-contract',
                    'data-af-hr-draft-contract': 'true',
                    value: d.contractId,
                    disabled: draftPendingLocked,
                    onChange: (ev: Event) => {
                      const nextContract = (ev.target as HTMLSelectElement).value;
                      const found = props.availableContracts.find(c => c.contractId === nextContract);
                      props.onUpdateDraft({
                        employeeId: found?.employeeId ?? '',
                        contractId: nextContract,
                      });
                    },
                  },
                  [
                    h('option', {value: ''}, 'Выберите сотрудника и договор'),
                    ...props.availableContracts.map(c =>
                      h(
                        'option',
                        {key: `${c.employeeId}::${c.contractId}`, value: c.contractId},
                        `${c.employeeLabel} — ${c.contractLabel}`,
                      ),
                    ),
                  ],
                ),
                h('label', {for: 'af-hr-draft-date'}, 'Дата действия'),
                h('input', {
                  ref: dateInputEl,
                  id: 'af-hr-draft-date',
                  type: 'text',
                  'data-af-hr-draft-date': 'true',
                  value: d.effectiveDate,
                  placeholder: '2026-03-18',
                  disabled: draftPendingLocked,
                  onInput: (ev: Event) => {
                    props.onUpdateDraft({effectiveDate: (ev.target as HTMLInputElement).value});
                  },
                }),
                h('label', {for: 'af-hr-draft-duration'}, 'Длительность (тысячные доли дня)'),
                h('input', {
                  id: 'af-hr-draft-duration',
                  type: 'text',
                  'data-af-hr-draft-duration': 'true',
                  value: d.durationDaysMilli,
                  placeholder: '1000',
                  disabled: draftPendingLocked,
                  onInput: (ev: Event) => {
                    props.onUpdateDraft({durationDaysMilli: (ev.target as HTMLInputElement).value});
                  },
                }),
                h('label', {for: 'af-hr-draft-period'}, 'Месяц отражения'),
                h('input', {
                  id: 'af-hr-draft-period',
                  type: 'text',
                  'data-af-hr-draft-period': 'true',
                  value: d.postingPeriod,
                  placeholder: '2026-04',
                  disabled: draftPendingLocked,
                  onInput: (ev: Event) => {
                    props.onUpdateDraft({postingPeriod: (ev.target as HTMLInputElement).value});
                  },
                }),
                h('label', {for: 'af-hr-draft-note'}, 'Примечание'),
                h('input', {
                  id: 'af-hr-draft-note',
                  type: 'text',
                  'data-af-hr-draft-note': 'true',
                  value: d.note,
                  disabled: draftPendingLocked,
                  onInput: (ev: Event) => {
                    props.onUpdateDraft({note: (ev.target as HTMLInputElement).value});
                  },
                }),
              ]),
              h('div', {'data-af-hr-preview': 'true'}, [
                h('h4', 'Предварительные последствия до утверждения'),
                h('p', `Дата действия: ${d.effectiveDate || 'не указана'}`),
                h('p', `Договор: ${previewContract}`),
                h('p', `Месяц отражения: ${d.postingPeriod || 'не указан'}`),
                h('p', `Длительность: ${formatDurationDaysRu(d.durationDaysMilli)}`),
                h(
                  'p',
                  {'data-af-hr-preview-closed-rule': 'true'},
                  'Закрытый период не переоткрывается; корректировка отражается в текущем расчётном месяце.',
                ),
              ]),
              d.error
                ? h('div', {role: 'alert', 'data-af-hr-draft-error': 'true'}, [
                    h('p', d.error),
                    d.periodResponsible
                      ? h(
                          'p',
                          {'data-af-hr-period-responsible': 'true'},
                          `Ответственный за период: ${d.periodResponsible}`,
                        )
                      : null,
                    draftErrRef
                      ? h('p', {'data-af-hr-draft-support-ref': draftErrRef}, `Код обращения: ${draftErrRef}`)
                      : null,
                  ])
                : null,
              d.status === 'saved' && d.result
                ? h('div', {role: 'status', 'data-af-hr-draft-saved': d.result.orderId}, [
                    h(
                      'p',
                      `Сохранена одна версия ${d.result.orderId} (${d.result.version}) · дата ${d.result.effectiveDate} · договор ${d.result.contractLabel} · отражение ${d.result.postingPeriod}.`,
                    ),
                    d.result.closedPeriodLabel
                      ? h(
                          'p',
                          {'data-af-hr-draft-closed-status': d.result.closedPeriodReopened ? 'reopened' : 'closed'},
                          `Период ${d.result.closedPeriodLabel}: ${d.result.closedPeriodReopened ? 'переоткрыт' : 'не переоткрыт'}`,
                        )
                      : null,
                  ])
                : null,
              h('div', {class: 'hr-orders-detail-actions'}, [
                h(
                  'button',
                  {
                    type: 'button',
                    'data-af-hr-submit-order': 'true',
                    disabled: submitDisabled,
                    onClick: () => props.onSubmitPrepare(),
                  },
                  d.status === 'submitting' ? 'Сохранение...' : 'Сохранить черновик приказа',
                ),
                h(
                  'button',
                  {
                    type: 'button',
                    'data-af-hr-prepare-close': 'true',
                    onClick: () => props.onClosePrepare(),
                  },
                  'Закрыть форму',
                ),
              ]),
            ],
          ),
        );
      }

      return h(
        'section',
        {
          class: 'hr-orders-panel',
          'data-ui-element-id': 'hr_orders',
          'data-af-screen-id': HR_ORDERS_SCREEN_ID,
          'data-af-hr-period-scope': props.period || '2026-04',
        },
        children,
      );
    };
  },
});
