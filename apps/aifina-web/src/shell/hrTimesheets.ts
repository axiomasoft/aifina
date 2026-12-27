import {defineComponent, h, nextTick, ref, watch, type PropType} from 'vue';
import {safeOpaqueRef} from './accessGuard';

export const HR_TIMESHEETS_SCREEN_ID = 'aifina.hr_payroll.timesheets';
export const HR_CHECK_TIME_ACTION_ID = 'check_time';

export const HR_TIMESHEETS_SOURCE_UNCONFIGURED_MESSAGE =
  'Источник табелей не подключён (граница поставки: HTTP-маршрут чтения и проверки отклонений timesheets / check_time отсутствует в aifina-api; GET /api/v1/ui/screens/hr_payroll возвращает section_page только с pii_cards и open_employee, а POST /api/v1/seams/attendance/batches предназначен только для подписанного импорта ЗУП). Действие «Проверить отклонения» закрыто без подстановки владельца или тестовых данных.';
export const HR_TIMESHEETS_FORBIDDEN_MESSAGE =
  'Доступ к табелям закрыт или отозван (требуется hr.employee.read и отдельное право на табель подразделения).';
export const HR_TIMESHEETS_DEPT_DENIED_MESSAGE =
  'Право на табель выбранного подразделения отсутствует. Строки других подразделений не раскрываются.';
export const HR_TIMESHEETS_BASIS_DENIED_MESSAGE =
  'Доступ к основанию отклонения (приказ) запрещён. Поля закрытого документа скрыты.';
export const HR_TIMESHEETS_REVOKED_MESSAGE =
  'Права доступа изменились. Прежние данные табеля закрыты; выполните повторный вход или проверку допуска.';
export const HR_TIMESHEETS_ROUTE_REVOKED_MESSAGE =
  'Назначение «Табели» отключено для текущей роли. Выполнен возврат на разрешённый раздел без прежних полей.';
export const HR_TIMESHEETS_EMPTY_SELECT_LABEL = 'Выбрать месяц и подразделение';
export const HR_TIMESHEETS_EMPTY_NO_ACCESS_MESSAGE =
  'Нет доступных строк табеля. Шаг «Выбрать месяц и подразделение» закрыт без прав hr.employee.read и допуска к табелю подразделения.';
export const HR_TIMESHEETS_INCOMPLETE_NOTE =
  'Показана неполная выборка (последняя страница ещё не загружена). Вывод об отсутствии отклонений запрещён.';
export const HR_TIMESHEETS_READONLY_NOTE =
  'Кадры и расчёт: месяц и отклонения времени по подразделениям. Автоматическое начисление при отсутствии основания запрещено.';
export const HR_TIMESHEETS_MISSING_TARGET_MESSAGE =
  'Запрошенная строка отклонения не найдена в текущем месяце или подразделении. Соседняя строка не подставляется.';
export const HR_TIMESHEETS_UNKNOWN_OUTCOME_MESSAGE =
  'Ответ запроса уточнения потерян. Повторная отправка заблокирована до повторного чтения по ключу попытки.';

const INT_STR_RE = /^(?:0|-?[1-9][0-9]{0,24})$/;
const SAFE_ID_RE = /^[A-Za-z0-9._:-]{1,80}$/;
const SAFE_SECTION_RE = /^[a-z0-9_]{1,48}$/;
const SAFE_PERIOD_RE = /^\d{4}-\d{2}$/;

export type HrTimesheetsStatus =
  | 'idle'
  | 'unconfigured'
  | 'loading'
  | 'loading_more'
  | 'ok'
  | 'empty'
  | 'forbidden'
  | 'error';

export type HrTimesheetPanelMode = 'none' | 'detail';

export type HrTimesheetClarifyStatus =
  | 'idle'
  | 'submitting'
  | 'unknown_outcome'
  | 'reconciling'
  | 'notified'
  | 'linked'
  | 'basis_denied'
  | 'forbidden'
  | 'error';

export type HrDepartmentRef = {
  readonly departmentId: string;
  readonly departmentLabel: string;
  readonly orgId: string;
};

export type HrTimesheetDeviationRow = {
  readonly rowId: string;
  readonly orgId: string;
  readonly period: string;
  readonly departmentId: string;
  readonly departmentLabel: string;
  readonly employeeId: string;
  readonly employeeLabel: string;
  readonly contractId: string;
  readonly contractLabel: string;
  /** Scheduled/initial days in thousandths of a day (e.g. '20000' = 20 days). */
  readonly initialDaysMilli: string;
  /** Absence/deviation duration in thousandths of a day (e.g. '1000' = 1 day). */
  readonly deviationDaysMilli: string;
  /** Optional linked basis order ID (e.g. 'H1'), null when missing. */
  readonly basisOrderId: string | null;
  readonly basisAllowed?: boolean;
  readonly departmentAllowed?: boolean;
  readonly displacedDaysMilli?: string;
  readonly remainingDaysMilli?: string;
  readonly autoAccrualCount: string;
  readonly status: string;
  readonly note?: string;
  readonly responsible?: string;
};

export type HrTimesheetsListRequest = {
  readonly orgId: string;
  readonly period: string;
  readonly departmentId?: string;
  readonly cursor?: string;
  readonly limit?: number;
};

export type HrTimesheetsListResponse = {
  readonly orgId: string;
  readonly period: string;
  readonly canReadEmployee: boolean;
  readonly canReadDepartmentTimesheet: boolean;
  readonly allowedDepartmentIds: readonly string[];
  readonly availableDepartments?: readonly HrDepartmentRef[];
  readonly complete: boolean;
  readonly items: readonly HrTimesheetDeviationRow[];
  readonly permissionsVersion?: string;
  readonly snapshotLabel?: string;
  readonly nextCursor?: string | null;
  readonly responsible?: string;
};

export type HrTimesheetClarifyRequest = {
  readonly orgId: string;
  readonly period: string;
  readonly departmentId: string;
  readonly rowId: string;
  readonly attemptKey: string;
};

export type HrTimesheetClarifyResult = {
  readonly orgId: string;
  readonly rowId: string;
  readonly departmentId: string;
  readonly attemptKey: string;
  readonly receiptRef?: string;
  readonly basisOrderId: string | null;
  readonly basisAllowed?: boolean;
  readonly displacedDaysMilli?: string;
  readonly remainingDaysMilli?: string;
  readonly autoAccrualCount: string;
  readonly status: string;
  readonly updatedRow?: HrTimesheetDeviationRow;
  readonly duplicateOfExisting?: boolean;
  readonly permissionsVersion?: string;
  readonly responsible?: string;
};

export type HrTimesheetRereadRequest = {
  readonly orgId: string;
  readonly attemptKey: string;
  readonly rowId?: string;
  readonly departmentId?: string;
};

export type HrTimesheetClarifyState = {
  readonly rowId: string;
  readonly departmentId: string;
  readonly attemptKey: string;
  readonly status: HrTimesheetClarifyStatus;
  readonly receiptRef: string;
  readonly error: string;
  readonly supportRef: string;
  readonly responsible: string;
  readonly duplicateOfExisting: boolean;
  readonly result: HrTimesheetClarifyResult | null;
};

export function createEmptyClarifyState(): HrTimesheetClarifyState {
  return {
    rowId: '',
    departmentId: '',
    attemptKey: '',
    status: 'idle',
    receiptRef: '',
    error: '',
    supportRef: '',
    responsible: '',
    duplicateOfExisting: false,
    result: null,
  };
}

export function isValidTimesheetPeriod(raw: string): boolean {
  return SAFE_PERIOD_RE.test(raw.trim());
}

export function formatMilliDaysRu(raw: string | undefined | null): string {
  const trimmed = (raw ?? '').trim();
  if (!INT_STR_RE.test(trimmed)) return '—';
  const val = BigInt(trimmed);
  const neg = val < 0n;
  const abs = neg ? -val : val;
  const whole = abs / 1000n;
  const frac = abs % 1000n;
  return `${neg ? '-' : ''}${whole.toString()},${frac.toString().padStart(3, '0')} дн. (${trimmed} тыс. дн.)`;
}

/**
 * Pure BigInt balance computation for a timesheet row (Z213).
 * Never triggers automatic accrual and never computes displacement before basis order is linked.
 */
export function computeTimesheetBalance(row: HrTimesheetDeviationRow): {
  readonly initialMilli: string;
  readonly deviationMilli: string;
  readonly displacedMilli: string;
  readonly remainingMilli: string;
  readonly basisLinked: boolean;
  readonly autoAccrualBlocked: boolean;
} {
  const initial = INT_STR_RE.test(row.initialDaysMilli.trim())
    ? BigInt(row.initialDaysMilli.trim())
    : 0n;
  const deviation = INT_STR_RE.test(row.deviationDaysMilli.trim())
    ? BigInt(row.deviationDaysMilli.trim())
    : 0n;
  const hasBasis = Boolean(row.basisOrderId && row.basisOrderId.trim()) && row.basisAllowed !== false;
  if (!hasBasis) {
    return {
      initialMilli: initial.toString(),
      deviationMilli: deviation.toString(),
      displacedMilli: '0',
      remainingMilli: initial.toString(),
      basisLinked: false,
      autoAccrualBlocked: true,
    };
  }
  const displaced =
    row.displacedDaysMilli && INT_STR_RE.test(row.displacedDaysMilli.trim())
      ? BigInt(row.displacedDaysMilli.trim())
      : deviation;
  const remaining =
    row.remainingDaysMilli && INT_STR_RE.test(row.remainingDaysMilli.trim())
      ? BigInt(row.remainingDaysMilli.trim())
      : initial - displaced;
  return {
    initialMilli: initial.toString(),
    deviationMilli: deviation.toString(),
    displacedMilli: displaced.toString(),
    remainingMilli: remaining.toString(),
    basisLinked: true,
    autoAccrualBlocked: false,
  };
}

export function mergeTimesheetRows(
  existing: readonly HrTimesheetDeviationRow[],
  incoming: readonly HrTimesheetDeviationRow[],
): HrTimesheetDeviationRow[] {
  const byId = new Map<string, HrTimesheetDeviationRow>();
  for (const item of existing) byId.set(item.rowId, item);
  for (const item of incoming) byId.set(item.rowId, item);
  return [...byId.values()];
}

export function filterAllowedDepartmentRows(
  items: readonly HrTimesheetDeviationRow[],
  allowedDepartmentIds: readonly string[],
  selectedDepartmentId: string,
): HrTimesheetDeviationRow[] {
  const allowed = new Set(allowedDepartmentIds);
  const wantDept = selectedDepartmentId.trim();
  return items.filter(row => {
    if (row.departmentAllowed === false) return false;
    if (allowed.size > 0 && !allowed.has(row.departmentId)) return false;
    if (wantDept && row.departmentId !== wantDept) return false;
    return true;
  });
}

export function makeTimesheetAttemptKey(): string {
  const raw =
    typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
      ? crypto.randomUUID().replaceAll('-', '')
      : `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 14)}`;
  return `hr_ts_${raw}`.slice(0, 80);
}

export function readHrTimesheetsRoute(
  search = typeof window !== 'undefined' ? window.location.search : '',
): {
  readonly section: string;
  readonly period: string;
  readonly departmentId: string;
  readonly rowId: string;
} {
  const params = new URLSearchParams(search);
  const rawSection = (params.get('section') ?? '').trim();
  const rawPeriod = (params.get('tsPeriod') ?? '').trim();
  const rawDept = (params.get('tsDept') ?? '').trim();
  const rawRow = (params.get('tsRow') ?? '').trim();
  return {
    section: SAFE_SECTION_RE.test(rawSection) ? rawSection : '',
    period: SAFE_PERIOD_RE.test(rawPeriod) ? rawPeriod : '',
    departmentId: SAFE_ID_RE.test(rawDept) ? rawDept : '',
    rowId: SAFE_ID_RE.test(rawRow) ? rawRow : '',
  };
}

export function writeHrTimesheetsRoute(
  next: {
    readonly section?: string;
    readonly period?: string;
    readonly departmentId?: string;
    readonly rowId?: string;
  },
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  let changed = false;
  const pairs: readonly [keyof typeof next, string, RegExp][] = [
    ['section', 'section', SAFE_SECTION_RE],
    ['period', 'tsPeriod', SAFE_PERIOD_RE],
    ['departmentId', 'tsDept', SAFE_ID_RE],
    ['rowId', 'tsRow', SAFE_ID_RE],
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
        afTsSection: next.section ?? '',
        afTsPeriod: next.period ?? '',
        afTsDept: next.departmentId ?? '',
        afTsRow: next.rowId ?? '',
      },
      '',
      target,
    );
  } else {
    window.history.replaceState(window.history.state, '', target);
  }
}

export const HrTimesheetsPanel = defineComponent({
  name: 'HrTimesheetsPanel',
  props: {
    status: {type: String as PropType<HrTimesheetsStatus>, required: true},
    period: {type: String, required: true},
    selectedDepartmentId: {type: String, required: true},
    availableDepartments: {
      type: Array as PropType<readonly HrDepartmentRef[]>,
      required: true,
    },
    allowedDepartmentIds: {
      type: Array as PropType<readonly string[]>,
      required: true,
    },
    items: {
      type: Array as PropType<readonly HrTimesheetDeviationRow[]>,
      required: true,
    },
    selectedRow: {
      type: Object as PropType<HrTimesheetDeviationRow | null>,
      default: null,
    },
    panelMode: {type: String as PropType<HrTimesheetPanelMode>, required: true},
    clarify: {type: Object as PropType<HrTimesheetClarifyState>, required: true},
    canReadEmployee: {type: Boolean, required: true},
    canReadDepartmentTimesheet: {type: Boolean, required: true},
    responsible: {type: String, required: true},
    complete: {type: Boolean, required: true},
    nextCursor: {type: String as PropType<string | null>, default: null},
    snapshotLabel: {type: String, required: true},
    error: {type: String, required: true},
    supportRef: {type: String, required: true},
    notice: {type: String, required: true},
    focusTarget: {type: String, required: true},
    onSelectPeriodAndDept: {
      type: Function as PropType<(period: string, departmentId: string) => void>,
      required: true,
    },
    onCheckTime: {type: Function as PropType<() => void>, required: true},
    onOpenRow: {type: Function as PropType<(rowId: string) => void>, required: true},
    onCloseDetail: {type: Function as PropType<() => void>, required: true},
    onRequestClarification: {
      type: Function as PropType<(rowId: string) => void>,
      required: true,
    },
    onRereadPending: {type: Function as PropType<() => void>, required: true},
    onSelectEmptyStep: {type: Function as PropType<() => void>, required: true},
    onLoadMore: {type: Function as PropType<() => void>, required: true},
    onReload: {type: Function as PropType<() => void>, required: true},
    onOpenHelp: {type: Function as PropType<() => void>, required: true},
  },
  setup(props) {
    const headingEl = ref<HTMLElement | null>(null);
    const checkBtnEl = ref<HTMLButtonElement | null>(null);
    const detailCloseEl = ref<HTMLButtonElement | null>(null);
    const periodInputEl = ref<HTMLInputElement | null>(null);
    const rowButtons = new Map<string, HTMLButtonElement>();

    watch(
      () => props.focusTarget,
      target => {
        if (!target) return;
        void nextTick(() => {
          if (target === 'heading') headingEl.value?.focus();
          else if (target === 'check_time') checkBtnEl.value?.focus();
          else if (target === 'detail_close') detailCloseEl.value?.focus();
          else if (target === 'period_picker') periodInputEl.value?.focus();
          else if (target.startsWith('row:')) {
            rowButtons.get(target.slice('row:'.length))?.focus();
          }
        });
      },
      {immediate: true},
    );

    const setRowButton = (rowId: string, el: unknown) => {
      if (el instanceof HTMLButtonElement) rowButtons.set(rowId, el);
      else rowButtons.delete(rowId);
    };

    const canRunCheck = () =>
      props.status !== 'unconfigured' &&
      props.status !== 'forbidden' &&
      props.canReadEmployee &&
      props.canReadDepartmentTimesheet;

    return () => {
      const errRef = safeOpaqueRef(props.supportRef);
      const clarifyRef = safeOpaqueRef(props.clarify.supportRef);
      const visibleItems = filterAllowedDepartmentRows(
        props.items,
        props.allowedDepartmentIds,
        props.selectedDepartmentId,
      );
      const clarifyLocked =
        props.clarify.status === 'submitting' ||
        props.clarify.status === 'unknown_outcome' ||
        props.clarify.status === 'reconciling';

      const children = [
        h('header', {class: 'hr-timesheets-head'}, [
          h(
            'h2',
            {ref: headingEl, 'data-af-ts-heading': 'true', tabindex: '-1'},
            'Табели',
          ),
          h('div', {class: 'hr-timesheets-actions'}, [
            h(
              'button',
              {
                ref: checkBtnEl,
                type: 'button',
                'data-af-ts-check-time': 'true',
                'data-af-action-id': HR_CHECK_TIME_ACTION_ID,
                disabled: !canRunCheck(),
                onClick: () => props.onCheckTime(),
              },
              'Проверить отклонения',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-ts-reload': 'true',
                disabled: props.status === 'loading' || props.status === 'loading_more',
                onClick: () => props.onReload(),
              },
              'Обновить',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-ts-help': 'true',
                onClick: () => props.onOpenHelp(),
              },
              'Помощь',
            ),
          ]),
        ]),
        h('p', {'data-af-ts-readonly-note': 'true'}, HR_TIMESHEETS_READONLY_NOTE),
        h('div', {'data-af-ts-admissions': 'true'}, [
          h(
            'span',
            {'data-af-ts-perm-emp': props.canReadEmployee ? 'true' : 'false'},
            `hr.employee.read: ${props.canReadEmployee ? 'разрешено' : 'закрыто'}`,
          ),
          h(
            'span',
            {'data-af-ts-perm-dept': props.canReadDepartmentTimesheet ? 'true' : 'false'},
            `Табель подразделения: ${props.canReadDepartmentTimesheet ? 'разрешён' : 'закрыт'}`,
          ),
          h(
            'span',
            {'data-af-ts-period': props.period || '2026-03'},
            `Месяц табеля: ${props.period || '2026-03'}`,
          ),
          props.snapshotLabel
            ? h('span', {'data-af-ts-snapshot': 'true'}, `Срез: ${props.snapshotLabel}`)
            : null,
        ]),
      ];

      if (props.status === 'unconfigured') {
        children.push(
          h('div', {role: 'status', 'data-af-ts-unconfigured': 'true'}, HR_TIMESHEETS_SOURCE_UNCONFIGURED_MESSAGE),
        );
      }

      if (props.notice) {
        children.push(h('p', {role: 'status', 'data-af-ts-notice': 'true'}, props.notice));
      }

      if (props.clarify.status === 'unknown_outcome' || props.clarify.status === 'reconciling') {
        children.push(
          h('div', {role: 'alert', 'data-af-ts-pending-recovery': 'true'}, [
            h('p', HR_TIMESHEETS_UNKNOWN_OUTCOME_MESSAGE),
            props.clarify.attemptKey
              ? h('p', {'data-af-ts-attempt-key': props.clarify.attemptKey}, `Ключ попытки: ${props.clarify.attemptKey}`)
              : null,
            h(
              'button',
              {
                type: 'button',
                'data-af-ts-reread-pending': 'true',
                disabled: props.clarify.status === 'reconciling',
                onClick: () => props.onRereadPending(),
              },
              props.clarify.status === 'reconciling' ? 'Проверка...' : 'Повторно проверить уведомление',
            ),
          ]),
        );
      }

      if (props.status === 'forbidden') {
        children.push(
          h('div', {role: 'alert', 'data-af-ts-forbidden': 'true'}, [
            h('p', props.error || HR_TIMESHEETS_FORBIDDEN_MESSAGE),
            props.responsible
              ? h('p', {'data-af-ts-responsible': 'true'}, `Ответственный: ${props.responsible}`)
              : null,
            errRef ? h('p', {'data-af-ts-support-ref': errRef}, `Код обращения: ${errRef}`) : null,
          ]),
        );
      } else if (props.status === 'error') {
        children.push(
          h('div', {role: 'alert', 'data-af-ts-error': 'true'}, [
            h('p', props.error || 'Не удалось загрузить табель. Повторите чтение.'),
            errRef ? h('p', {'data-af-ts-support-ref': errRef}, `Код обращения: ${errRef}`) : null,
          ]),
        );
      }

      if (props.status !== 'unconfigured' && props.status !== 'forbidden') {
        children.push(
          h('div', {'data-af-ts-filter-bar': 'true'}, [
            h('label', {for: 'af-ts-period-input'}, 'Месяц: '),
            h('input', {
              ref: periodInputEl,
              id: 'af-ts-period-input',
              type: 'text',
              'data-af-ts-period-input': 'true',
              value: props.period,
              onChange: (ev: Event) => {
                const nextPeriod = (ev.target as HTMLInputElement).value.trim();
                if (isValidTimesheetPeriod(nextPeriod)) {
                  props.onSelectPeriodAndDept(nextPeriod, props.selectedDepartmentId);
                }
              },
            }),
            h('label', {for: 'af-ts-dept-select'}, ' Подразделение: '),
            h(
              'select',
              {
                id: 'af-ts-dept-select',
                'data-af-ts-dept-filter': 'true',
                value: props.selectedDepartmentId,
                onChange: (ev: Event) => {
                  const nextDept = (ev.target as HTMLSelectElement).value;
                  props.onSelectPeriodAndDept(props.period, nextDept);
                },
              },
              [
                h('option', {value: ''}, 'Доступные подразделения'),
                ...props.availableDepartments
                  .filter(d => props.allowedDepartmentIds.length === 0 || props.allowedDepartmentIds.includes(d.departmentId))
                  .map(d =>
                    h('option', {key: d.departmentId, value: d.departmentId}, d.departmentLabel),
                  ),
              ],
            ),
          ]),
        );

        if (!props.complete && props.status !== 'loading') {
          children.push(h('p', {role: 'status', 'data-af-ts-incomplete': 'true'}, HR_TIMESHEETS_INCOMPLETE_NOTE));
        }

        if (props.status === 'loading') {
          children.push(h('p', {role: 'status', 'data-af-ts-loading': 'true'}, 'Загрузка табеля...'));
        } else if (visibleItems.length === 0) {
          if (props.complete && (props.status === 'empty' || props.items.length > 0)) {
            children.push(
              h('div', {'data-af-ts-empty': 'true'}, [
                h(
                  'p',
                  props.canReadEmployee && props.canReadDepartmentTimesheet
                    ? 'За выбранный месяц и подразделение отклонений не найдено.'
                    : HR_TIMESHEETS_EMPTY_NO_ACCESS_MESSAGE,
                ),
                props.canReadEmployee && props.canReadDepartmentTimesheet
                  ? h(
                      'button',
                      {
                        type: 'button',
                        'data-af-ts-empty-step': 'true',
                        onClick: () => props.onSelectEmptyStep(),
                      },
                      HR_TIMESHEETS_EMPTY_SELECT_LABEL,
                    )
                  : null,
              ]),
            );
          }
        } else {
          children.push(
            h(
              'ul',
              {'data-af-ts-list': 'true'},
              visibleItems.map(row => {
                const bal = computeTimesheetBalance(row);
                const basisDenied = row.basisAllowed === false;
                return h('li', {key: row.rowId, 'data-af-ts-row': row.rowId}, [
                  basisDenied
                    ? h('div', {'data-af-ts-row-masked': row.rowId}, [
                        h('strong', `${row.employeeLabel} · ${row.departmentLabel}`),
                        ` · ${HR_TIMESHEETS_BASIS_DENIED_MESSAGE}`,
                        row.responsible
                          ? h('span', {'data-af-ts-responsible': 'true'}, ` · Ответственный: ${row.responsible}`)
                          : null,
                      ])
                    : h('div', {'data-af-ts-row-summary': row.rowId}, [
                        h('strong', `${row.employeeLabel} · ${row.contractLabel}`),
                        ` · ${row.departmentLabel} · ${row.period}`,
                        ` · Исходно: ${formatMilliDaysRu(bal.initialMilli)}`,
                        ` · Отклонение: ${formatMilliDaysRu(bal.deviationMilli)}`,
                        bal.basisLinked
                          ? h(
                              'span',
                              {'data-af-ts-linked-basis': row.rowId},
                              ` · Основание: ${row.basisOrderId} · Вытеснено: ${formatMilliDaysRu(bal.displacedMilli)} · Остаётся: ${formatMilliDaysRu(bal.remainingMilli)}`,
                            )
                          : h(
                              'span',
                              {'data-af-ts-missing-basis': row.rowId},
                              ' · Основание отсутствует · Автоначисление: 0',
                            ),
                        h(
                          'span',
                          {'data-af-ts-auto-accrual': row.rowId},
                          ` · Автоматических начислений: ${row.autoAccrualCount}`,
                        ),
                      ]),
                  h(
                    'button',
                    {
                      ref: el => setRowButton(row.rowId, el),
                      type: 'button',
                      'data-af-ts-open-row': row.rowId,
                      onClick: () => props.onOpenRow(row.rowId),
                    },
                    'Открыть отклонение',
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
                'data-af-ts-load-more': 'true',
                disabled: props.status === 'loading_more',
                onClick: () => props.onLoadMore(),
              },
              props.status === 'loading_more' ? 'Загрузка...' : 'Показать ещё',
            ),
          );
        }
      }

      if (props.panelMode === 'detail' && props.selectedRow) {
        const row = props.selectedRow;
        const bal = computeTimesheetBalance(row);
        const basisDenied = row.basisAllowed === false;
        children.push(
          h(
            'aside',
            {
              role: 'region',
              'aria-label': `Отклонение ${row.rowId}`,
              'data-af-ts-detail': row.rowId,
            },
            [
              h('h3', `Отклонение ${row.rowId}`),
              basisDenied
                ? h('div', {role: 'alert', 'data-af-ts-detail-basis-denied': 'true'}, [
                    h('p', HR_TIMESHEETS_BASIS_DENIED_MESSAGE),
                    row.responsible || props.responsible
                      ? h('p', `Ответственный: ${row.responsible || props.responsible}`)
                      : null,
                  ])
                : h('div', {'data-af-ts-detail-body': 'true'}, [
                    h('p', `Сотрудник: ${row.employeeLabel} (${row.contractLabel})`),
                    h('p', `Подразделение: ${row.departmentLabel}`),
                    h('p', `Месяц: ${row.period}`),
                    h('p', {'data-af-ts-detail-initial': bal.initialMilli}, `Исходно: ${formatMilliDaysRu(bal.initialMilli)}`),
                    h('p', {'data-af-ts-detail-deviation': bal.deviationMilli}, `Отклонение: ${formatMilliDaysRu(bal.deviationMilli)}`),
                    bal.basisLinked
                      ? h('div', {'data-af-ts-detail-linked': row.basisOrderId ?? ''}, [
                          h('p', `Основание: ${row.basisOrderId}`),
                          h('p', {'data-af-ts-detail-displaced': bal.displacedMilli}, `Вытеснено: ${formatMilliDaysRu(bal.displacedMilli)}`),
                          h('p', {'data-af-ts-detail-remaining': bal.remainingMilli}, `Остаётся: ${formatMilliDaysRu(bal.remainingMilli)}`),
                        ])
                      : h('p', {'data-af-ts-detail-missing': 'true'}, 'Основание отсутствует. Автоматического начисления нет.'),
                    h('p', `Автоматических начислений: ${row.autoAccrualCount}`),
                    h(
                      'button',
                      {
                        type: 'button',
                        'data-af-ts-clarify-btn': 'true',
                        disabled: clarifyLocked || !canRunCheck(),
                        onClick: () => props.onRequestClarification(row.rowId),
                      },
                      bal.basisLinked ? 'Повторить уведомление' : 'Запросить уточнение',
                    ),
                  ]),
              props.clarify.error && props.clarify.rowId === row.rowId
                ? h('div', {role: 'alert', 'data-af-ts-clarify-error': 'true'}, [
                    h('p', props.clarify.error),
                    clarifyRef ? h('p', `Код обращения: ${clarifyRef}`) : null,
                  ])
                : null,
              props.clarify.status === 'notified' || props.clarify.status === 'linked'
                ? h('p', {role: 'status', 'data-af-ts-clarify-receipt': props.clarify.receiptRef || 'ok'}, [
                    props.clarify.duplicateOfExisting
                      ? 'Повтор уведомления учтён без дублирования эффектов.'
                      : 'Уведомление об уточнении зафиксировано.',
                    props.clarify.receiptRef ? ` Квитанция: ${props.clarify.receiptRef}` : '',
                  ])
                : null,
              h(
                'button',
                {
                  ref: detailCloseEl,
                  type: 'button',
                  'data-af-ts-detail-close': 'true',
                  onClick: () => props.onCloseDetail(),
                },
                'Вернуться к списку',
              ),
            ],
          ),
        );
      }

      return h(
        'section',
        {
          class: 'hr-timesheets-panel',
          'data-ui-element-id': 'timesheets',
          'data-af-screen-id': HR_TIMESHEETS_SCREEN_ID,
        },
        children,
      );
    };
  },
});
