import {defineComponent, h, nextTick, ref, watch, type PropType} from 'vue';
import {safeOpaqueRef} from './accessGuard';

export const HR_PAYROLL_RUNS_SCREEN_ID = 'aifina.hr_payroll.payroll_runs';
export const HR_PREVIEW_PAYROLL_ACTION_ID = 'preview_payroll';

export const HR_PAYROLL_RUNS_UNCONFIGURED_MESSAGE =
  'Источник расчётов зарплаты не подключён (граница поставки: HTTP-маршрут payroll_runs / preview_payroll отсутствует в aifina-api; GET /api/v1/ui/screens/hr_payroll возвращает sectionEndpoints только с pii_cards и open_employee). Действие «Проверить начисления» закрыто без подстановки владельца или тестовых данных.';
export const HR_PAYROLL_RUNS_FORBIDDEN_MESSAGE =
  'Доступ к расчёту зарплаты закрыт или отозван (требуется payroll.summary.read; отдельно payroll.sensitive.read и payroll.run.calculate).';
export const HR_PAYROLL_RUNS_SENSITIVE_MASKED_MESSAGE =
  'Чувствительные суммы закрыты без права payroll.sensitive.read.';
export const HR_PAYROLL_RUNS_BASIS_DENIED_MESSAGE =
  'Доступ к основанию расхождения (приказ) запрещён. Поля закрытого основания скрыты.';
export const HR_PAYROLL_RUNS_REVOKED_MESSAGE =
  'Права доступа изменились. Прежние поля расчёта закрыты; выполните повторный вход или проверку допуска.';
export const HR_PAYROLL_RUNS_ROUTE_REVOKED_MESSAGE =
  'Назначение «Расчёт зарплаты» отключено для текущей роли. Выполнен возврат на разрешённый раздел без прежних полей.';
export const HR_PAYROLL_RUNS_EMPTY_SELECT_LABEL = 'Выбрать расчётный период';
export const HR_PAYROLL_RUNS_EMPTY_NO_ACCESS_MESSAGE =
  'Нет доступных расчётов. Шаг «Выбрать расчётный период» закрыт без права payroll.summary.read.';
export const HR_PAYROLL_RUNS_INCOMPLETE_NOTE =
  'Показана неполная выборка (последняя страница ещё не загружена). Вывод об отсутствии расхождений запрещён.';
export const HR_PAYROLL_RUNS_READONLY_NOTE =
  'Кадры и расчёт: расчёты и расхождения с прошлым периодом. Отрицательная разница ждёт решения. Нет автоматического удержания, повторного начисления и подписи.';
export const HR_PAYROLL_RUNS_MISSING_TARGET_MESSAGE =
  'Запрошенная строка расчёта не найдена в текущем периоде. Соседняя строка не подставляется.';
export const HR_PAYROLL_RUNS_UNKNOWN_OUTCOME_MESSAGE =
  'Ответ предварительного расчёта потерян. Повторная отправка заблокирована до повторного чтения по ключу попытки.';

const INT_STR_RE = /^(?:0|-?[1-9][0-9]{0,24})$/;
const SAFE_ID_RE = /^[A-Za-z0-9._:-]{1,80}$/;
const SAFE_SECTION_RE = /^[a-z0-9_]{1,48}$/;
const SAFE_PERIOD_RE = /^\d{4}-\d{2}$/;

export type HrPayrollRunsStatus =
  | 'idle'
  | 'unconfigured'
  | 'loading'
  | 'loading_more'
  | 'ok'
  | 'empty'
  | 'forbidden'
  | 'error';

export type HrPayrollPanelMode = 'none' | 'detail';

export type HrPayrollPreviewStatus =
  | 'idle'
  | 'submitting'
  | 'unknown_outcome'
  | 'reconciling'
  | 'ready'
  | 'basis_denied'
  | 'forbidden'
  | 'error';

export type HrPayrollRunRow = {
  readonly rowId: string;
  readonly orgId: string;
  readonly postingPeriod: string;
  readonly sourcePeriod: string;
  readonly runVersion: string;
  readonly employeeId: string;
  readonly employeeLabel: string;
  readonly contractId: string;
  readonly contractLabel: string;
  /** Previous period accrual in minor units (kopeks, decimal string). */
  readonly previousAmountMinor: string;
  /** Recomputed accrual in minor units (kopeks, decimal string). */
  readonly newAmountMinor: string;
  /** Difference in minor units (kopeks, decimal string; e.g. '-100000'). */
  readonly deltaAmountMinor: string;
  /** Previous worked days in thousandths of a day (e.g. '20000'). */
  readonly previousDaysMilli: string;
  /** New worked days in thousandths of a day (e.g. '19000'). */
  readonly newDaysMilli: string;
  readonly basisOrderId: string | null;
  readonly basisAllowed?: boolean;
  readonly sensitiveAllowed?: boolean;
  readonly awaitingDecision?: boolean;
  readonly autoWithholdCount: string;
  readonly repeatAccrualCount: string;
  readonly signatureCount: string;
  readonly currency?: string;
  readonly responsible?: string;
};

export type HrPayrollRunsListRequest = {
  readonly orgId: string;
  readonly period: string;
  readonly cursor?: string;
  readonly limit?: number;
};

export type HrPayrollRunsListResponse = {
  readonly orgId: string;
  readonly period: string;
  readonly canReadSummary: boolean;
  readonly canReadSensitive: boolean;
  readonly canCalculate: boolean;
  readonly complete: boolean;
  readonly items: readonly HrPayrollRunRow[];
  readonly permissionsVersion?: string;
  readonly snapshotLabel?: string;
  readonly nextCursor?: string | null;
  readonly responsible?: string;
};

export type HrPayrollPreviewRequest = {
  readonly orgId: string;
  readonly period: string;
  readonly rowId: string;
  readonly runVersion: string;
  readonly attemptKey: string;
};

export type HrPayrollPreviewResult = {
  readonly orgId: string;
  readonly rowId: string;
  readonly attemptKey: string;
  readonly receiptRef?: string;
  readonly runVersion?: string;
  readonly basisOrderId: string | null;
  readonly basisAllowed?: boolean;
  readonly sensitiveAllowed?: boolean;
  readonly previousAmountMinor?: string;
  readonly newAmountMinor?: string;
  readonly deltaAmountMinor?: string;
  readonly previousDaysMilli?: string;
  readonly newDaysMilli?: string;
  readonly awaitingDecision?: boolean;
  readonly autoWithholdCount: string;
  readonly repeatAccrualCount: string;
  readonly signatureCount: string;
  readonly duplicateOfExisting?: boolean;
  readonly updatedRow?: HrPayrollRunRow;
  readonly permissionsVersion?: string;
  readonly responsible?: string;
};

export type HrPayrollPreviewRereadRequest = {
  readonly orgId: string;
  readonly attemptKey: string;
  readonly rowId?: string;
};

export type HrPayrollPreviewState = {
  readonly rowId: string;
  readonly runVersion: string;
  readonly attemptKey: string;
  readonly status: HrPayrollPreviewStatus;
  readonly receiptRef: string;
  readonly error: string;
  readonly supportRef: string;
  readonly responsible: string;
  readonly duplicateOfExisting: boolean;
  readonly result: HrPayrollPreviewResult | null;
};

export function createEmptyPayrollPreviewState(): HrPayrollPreviewState {
  return {
    rowId: '',
    runVersion: '',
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

export function isValidPayrollPeriod(raw: string): boolean {
  return SAFE_PERIOD_RE.test(raw.trim());
}

export function formatKopeksRu(raw: string | undefined | null): string {
  const trimmed = (raw ?? '').trim();
  if (!INT_STR_RE.test(trimmed)) return '—';
  const val = BigInt(trimmed);
  if (val < 0n) return `−${(-val).toString()} коп.`;
  return `${val.toString()} коп.`;
}

export function formatPayrollMilliDaysRu(raw: string | undefined | null): string {
  const trimmed = (raw ?? '').trim();
  if (!INT_STR_RE.test(trimmed)) return '—';
  return `${BigInt(trimmed).toString()} тыс. дн.`;
}

export function computePayrollDelta(row: HrPayrollRunRow): {
  readonly previousMinor: string;
  readonly newMinor: string;
  readonly deltaMinor: string;
  readonly isNegative: boolean;
  readonly awaitingDecision: boolean;
} {
  const prev = INT_STR_RE.test(row.previousAmountMinor.trim())
    ? BigInt(row.previousAmountMinor.trim())
    : 0n;
  const next = INT_STR_RE.test(row.newAmountMinor.trim())
    ? BigInt(row.newAmountMinor.trim())
    : 0n;
  const delta = INT_STR_RE.test(row.deltaAmountMinor.trim())
    ? BigInt(row.deltaAmountMinor.trim())
    : next - prev;
  const isNegative = delta < 0n;
  return {
    previousMinor: prev.toString(),
    newMinor: next.toString(),
    deltaMinor: delta.toString(),
    isNegative,
    awaitingDecision: row.awaitingDecision ?? isNegative,
  };
}

export function mergePayrollRunRows(
  existing: readonly HrPayrollRunRow[],
  incoming: readonly HrPayrollRunRow[],
): HrPayrollRunRow[] {
  const byId = new Map<string, HrPayrollRunRow>();
  for (const item of existing) byId.set(item.rowId, item);
  for (const item of incoming) byId.set(item.rowId, item);
  return [...byId.values()];
}

export function makePayrollPreviewAttemptKey(): string {
  const raw =
    typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
      ? crypto.randomUUID().replaceAll('-', '')
      : `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 14)}`;
  return `hr_pr_${raw}`.slice(0, 80);
}

export function readHrPayrollRunsRoute(
  search = typeof window !== 'undefined' ? window.location.search : '',
): {
  readonly section: string;
  readonly period: string;
  readonly rowId: string;
} {
  const params = new URLSearchParams(search);
  const rawSection = (params.get('section') ?? '').trim();
  const rawPeriod = (params.get('prPeriod') ?? '').trim();
  const rawRow = (params.get('prRow') ?? '').trim();
  return {
    section: SAFE_SECTION_RE.test(rawSection) ? rawSection : '',
    period: SAFE_PERIOD_RE.test(rawPeriod) ? rawPeriod : '',
    rowId: SAFE_ID_RE.test(rawRow) ? rawRow : '',
  };
}

export function writeHrPayrollRunsRoute(
  next: {
    readonly section?: string;
    readonly period?: string;
    readonly rowId?: string;
  },
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  let changed = false;
  const pairs: readonly [keyof typeof next, string, RegExp][] = [
    ['section', 'section', SAFE_SECTION_RE],
    ['period', 'prPeriod', SAFE_PERIOD_RE],
    ['rowId', 'prRow', SAFE_ID_RE],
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
        afPrSection: next.section ?? '',
        afPrPeriod: next.period ?? '',
        afPrRow: next.rowId ?? '',
      },
      '',
      target,
    );
  } else {
    window.history.replaceState(window.history.state, '', target);
  }
}

export const HrPayrollRunsPanel = defineComponent({
  name: 'HrPayrollRunsPanel',
  props: {
    status: {type: String as PropType<HrPayrollRunsStatus>, required: true},
    period: {type: String, required: true},
    items: {
      type: Array as PropType<readonly HrPayrollRunRow[]>,
      required: true,
    },
    selectedRow: {
      type: Object as PropType<HrPayrollRunRow | null>,
      default: null,
    },
    panelMode: {type: String as PropType<HrPayrollPanelMode>, required: true},
    preview: {type: Object as PropType<HrPayrollPreviewState>, required: true},
    canReadSummary: {type: Boolean, required: true},
    canReadSensitive: {type: Boolean, required: true},
    canCalculate: {type: Boolean, required: true},
    canOpenHrOrders: {type: Boolean, required: true},
    canOpenTimesheets: {type: Boolean, default: false},
    responsible: {type: String, required: true},
    complete: {type: Boolean, required: true},
    nextCursor: {type: String as PropType<string | null>, default: null},
    snapshotLabel: {type: String, required: true},
    error: {type: String, required: true},
    supportRef: {type: String, required: true},
    notice: {type: String, required: true},
    focusTarget: {type: String, required: true},
    onSelectPeriod: {
      type: Function as PropType<(period: string) => void>,
      required: true,
    },
    onPreviewPayroll: {type: Function as PropType<() => void>, required: true},
    onOpenRow: {type: Function as PropType<(rowId: string) => void>, required: true},
    onCloseDetail: {type: Function as PropType<() => void>, required: true},
    onRunRowPreview: {
      type: Function as PropType<(rowId: string) => void>,
      required: true,
    },
    onRereadPending: {type: Function as PropType<() => void>, required: true},
    onOpenBasisOrder: {
      type: Function as PropType<(orderId: string, period: string) => void>,
      required: true,
    },
    onSelectEmptyStep: {type: Function as PropType<() => void>, required: true},
    onLoadMore: {type: Function as PropType<() => void>, required: true},
    onReload: {type: Function as PropType<() => void>, required: true},
    onOpenHrOrders: {type: Function as PropType<() => void>, required: true},
    onOpenTimesheets: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
    onOpenHelp: {type: Function as PropType<() => void>, required: true},
  },
  setup(props) {
    const headingEl = ref<HTMLElement | null>(null);
    const previewBtnEl = ref<HTMLButtonElement | null>(null);
    const detailCloseEl = ref<HTMLButtonElement | null>(null);
    const periodInputEl = ref<HTMLInputElement | null>(null);
    const rowButtons = new Map<string, HTMLButtonElement>();

    watch(
      () => props.focusTarget,
      target => {
        if (!target) return;
        void nextTick(() => {
          if (target === 'heading') headingEl.value?.focus();
          else if (target === 'preview_payroll') previewBtnEl.value?.focus();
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

    const canLoadSummary = () =>
      props.status !== 'unconfigured' &&
      props.status !== 'forbidden' &&
      props.canReadSummary;

    return () => {
      const errRef = safeOpaqueRef(props.supportRef);
      const previewRef = safeOpaqueRef(props.preview.supportRef);
      const previewLocked =
        props.preview.status === 'submitting' ||
        props.preview.status === 'unknown_outcome' ||
        props.preview.status === 'reconciling';

      const children = [
        h('header', {class: 'hr-payroll-runs-head'}, [
          h(
            'h2',
            {ref: headingEl, 'data-af-hr-payroll-runs-heading': 'true', tabindex: '-1'},
            'Расчёт зарплаты',
          ),
          h(
            'p',
            {'data-af-hr-payroll-runs-period': 'true'},
            `Период: ${props.period || '2026-04'}`,
          ),
          h('div', {class: 'hr-payroll-runs-actions'}, [
            h(
              'button',
              {
                ref: previewBtnEl,
                type: 'button',
                'data-af-pr-preview-btn': 'true',
                'data-af-action-id': HR_PREVIEW_PAYROLL_ACTION_ID,
                disabled: !canLoadSummary() || !props.canCalculate,
                onClick: () => props.onPreviewPayroll(),
              },
              'Проверить начисления',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-pr-reload': 'true',
                disabled:
                  props.status === 'loading' ||
                  props.status === 'loading_more' ||
                  props.status === 'unconfigured',
                onClick: () => props.onReload(),
              },
              'Обновить',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-pr-help': 'true',
                onClick: () => props.onOpenHelp(),
              },
              'Помощь',
            ),
          ]),
        ]),
        h('p', {'data-af-pr-readonly-note': 'true'}, HR_PAYROLL_RUNS_READONLY_NOTE),
        h('div', {'data-af-pr-admissions': 'true'}, [
          h(
            'span',
            {'data-af-pr-perm-summary': props.canReadSummary ? 'true' : 'false'},
            `payroll.summary.read: ${props.canReadSummary ? 'разрешено' : 'закрыто'}`,
          ),
          h(
            'span',
            {'data-af-pr-perm-sensitive': props.canReadSensitive ? 'true' : 'false'},
            `payroll.sensitive.read: ${props.canReadSensitive ? 'разрешено' : 'закрыто'}`,
          ),
          h(
            'span',
            {'data-af-pr-perm-calc': props.canCalculate ? 'true' : 'false'},
            `payroll.run.calculate: ${props.canCalculate ? 'разрешено' : 'закрыто'}`,
          ),
          props.snapshotLabel
            ? h('span', {'data-af-pr-snapshot': 'true'}, `Срез: ${props.snapshotLabel}`)
            : null,
        ]),
        h('div', {'data-af-pr-nav-links': 'true'}, [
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
        ]),
      ];

      if (props.status === 'unconfigured') {
        children.push(
          h(
            'div',
            {role: 'status', 'data-af-pr-unconfigured': 'true'},
            HR_PAYROLL_RUNS_UNCONFIGURED_MESSAGE,
          ),
        );
      }

      if (props.notice) {
        children.push(h('p', {role: 'status', 'data-af-pr-notice': 'true'}, props.notice));
      }

      if (
        props.preview.status === 'unknown_outcome' ||
        props.preview.status === 'reconciling'
      ) {
        children.push(
          h('div', {role: 'alert', 'data-af-pr-pending-recovery': 'true'}, [
            h('p', HR_PAYROLL_RUNS_UNKNOWN_OUTCOME_MESSAGE),
            props.preview.attemptKey
              ? h(
                  'p',
                  {'data-af-pr-attempt-key': props.preview.attemptKey},
                  `Ключ попытки: ${props.preview.attemptKey}`,
                )
              : null,
            h(
              'button',
              {
                type: 'button',
                'data-af-pr-reread-pending': 'true',
                disabled: props.preview.status === 'reconciling',
                onClick: () => props.onRereadPending(),
              },
              props.preview.status === 'reconciling'
                ? 'Проверка...'
                : 'Повторить чтение расчёта',
            ),
          ]),
        );
      }

      if (props.status === 'forbidden') {
        children.push(
          h('div', {role: 'alert', 'data-af-pr-forbidden': 'true'}, [
            h('p', props.error || HR_PAYROLL_RUNS_FORBIDDEN_MESSAGE),
            props.responsible
              ? h(
                  'p',
                  {'data-af-pr-responsible': 'true'},
                  `Ответственный: ${props.responsible}`,
                )
              : null,
            errRef ? h('p', {'data-af-pr-support-ref': errRef}, `Код обращения: ${errRef}`) : null,
          ]),
        );
      } else if (props.status === 'error') {
        children.push(
          h('div', {role: 'alert', 'data-af-pr-error': 'true'}, [
            h('p', props.error || 'Не удалось загрузить расчёты зарплаты. Повторите чтение.'),
            errRef ? h('p', {'data-af-pr-support-ref': errRef}, `Код обращения: ${errRef}`) : null,
          ]),
        );
      }

      if (props.status !== 'unconfigured' && props.status !== 'forbidden') {
        children.push(
          h('div', {'data-af-pr-filter-bar': 'true'}, [
            h('label', {for: 'af-pr-period-input'}, 'Расчётный период: '),
            h('input', {
              ref: periodInputEl,
              id: 'af-pr-period-input',
              type: 'text',
              'data-af-pr-period-input': 'true',
              value: props.period,
              onChange: (ev: Event) => {
                const nextPeriod = (ev.target as HTMLInputElement).value.trim();
                if (isValidPayrollPeriod(nextPeriod)) {
                  props.onSelectPeriod(nextPeriod);
                }
              },
            }),
          ]),
        );

        if (!props.complete && props.status !== 'loading') {
          children.push(
            h('p', {role: 'status', 'data-af-pr-incomplete': 'true'}, HR_PAYROLL_RUNS_INCOMPLETE_NOTE),
          );
        }

        if (props.status === 'loading') {
          children.push(h('p', {role: 'status', 'data-af-pr-loading': 'true'}, 'Загрузка расчётов...'));
        } else if (props.items.length === 0) {
          if (props.complete && props.status === 'empty') {
            children.push(
              h('div', {'data-af-pr-empty': 'true'}, [
                h(
                  'p',
                  props.canReadSummary
                    ? 'За выбранный расчётный период начислений и расхождений не найдено.'
                    : HR_PAYROLL_RUNS_EMPTY_NO_ACCESS_MESSAGE,
                ),
                props.canReadSummary
                  ? h(
                      'button',
                      {
                        type: 'button',
                        'data-af-pr-empty-step': 'true',
                        onClick: () => props.onSelectEmptyStep(),
                      },
                      HR_PAYROLL_RUNS_EMPTY_SELECT_LABEL,
                    )
                  : null,
              ]),
            );
          }
        } else {
          children.push(
            h(
              'ul',
              {'data-af-pr-list': 'true'},
              props.items.map(row => {
                const delta = computePayrollDelta(row);
                const allowSensitive = props.canReadSensitive && row.sensitiveAllowed !== false;
                const basisDenied = row.basisAllowed === false;
                return h('li', {key: row.rowId, 'data-af-pr-row': row.rowId}, [
                  h('div', {'data-af-pr-row-summary': row.rowId}, [
                    h(
                      'strong',
                      `${row.employeeLabel} · ${row.contractLabel} · ${row.runVersion}`,
                    ),
                    ` · Период отражения: ${row.postingPeriod} (за ${row.sourcePeriod})`,
                    allowSensitive
                      ? h('span', {'data-af-pr-amounts': row.rowId}, [
                          ` · Было: ${formatKopeksRu(delta.previousMinor)} → Стало: ${formatKopeksRu(delta.newMinor)}`,
                          ` · Разница: ${formatKopeksRu(delta.deltaMinor)}`,
                        ])
                      : h(
                          'span',
                          {'data-af-pr-sensitive-masked': row.rowId},
                          ` · ${HR_PAYROLL_RUNS_SENSITIVE_MASKED_MESSAGE}`,
                        ),
                    ` · Дни: ${formatPayrollMilliDaysRu(row.previousDaysMilli)} → ${formatPayrollMilliDaysRu(row.newDaysMilli)}`,
                    delta.awaitingDecision
                      ? h(
                          'span',
                          {'data-af-pr-awaiting-decision': row.rowId},
                          ' · Отрицательная разница ждёт решения',
                        )
                      : null,
                    basisDenied
                      ? h(
                          'span',
                          {'data-af-pr-row-basis-denied': row.rowId},
                          ` · ${HR_PAYROLL_RUNS_BASIS_DENIED_MESSAGE}`,
                        )
                      : row.basisOrderId
                        ? h('span', {'data-af-pr-basis-id': row.rowId}, ` · Основание: ${row.basisOrderId}`)
                        : null,
                    h(
                      'span',
                      {'data-af-pr-effects': row.rowId},
                      ` · Автоудержание: ${row.autoWithholdCount} · Повторное начисление: ${row.repeatAccrualCount} · Подписи: ${row.signatureCount}`,
                    ),
                  ]),
                  h(
                    'button',
                    {
                      ref: el => setRowButton(row.rowId, el),
                      type: 'button',
                      'data-af-pr-open-row': row.rowId,
                      onClick: () => props.onOpenRow(row.rowId),
                    },
                    'Открыть расшифровку',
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
                'data-af-pr-load-more': 'true',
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
        const delta = computePayrollDelta(row);
        const allowSensitive = props.canReadSensitive && row.sensitiveAllowed !== false;
        const basisDenied = row.basisAllowed === false;
        children.push(
          h(
            'aside',
            {
              role: 'region',
              'aria-label': `Расчёт ${row.rowId}`,
              'data-af-pr-detail': row.rowId,
            },
            [
              h('h3', `Расчёт ${row.rowId} (${row.runVersion})`),
              h('p', `Сотрудник: ${row.employeeLabel} (${row.contractLabel})`),
              h('p', `Отражение: ${row.postingPeriod} · Основание за период: ${row.sourcePeriod}`),
              allowSensitive
                ? h('div', {'data-af-pr-detail-amounts': row.rowId}, [
                    h('p', {'data-af-pr-detail-prev': delta.previousMinor}, `Прежняя сумма: ${formatKopeksRu(delta.previousMinor)}`),
                    h('p', {'data-af-pr-detail-new': delta.newMinor}, `Новая сумма: ${formatKopeksRu(delta.newMinor)}`),
                    h('p', {'data-af-pr-detail-delta': delta.deltaMinor}, `Разница: ${formatKopeksRu(delta.deltaMinor)}`),
                  ])
                : h('p', {role: 'alert', 'data-af-pr-detail-sensitive-masked': 'true'}, HR_PAYROLL_RUNS_SENSITIVE_MASKED_MESSAGE),
              h('p', {'data-af-pr-detail-prev-days': row.previousDaysMilli}, `Прежние дни: ${formatPayrollMilliDaysRu(row.previousDaysMilli)}`),
              h('p', {'data-af-pr-detail-new-days': row.newDaysMilli}, `Новые дни: ${formatPayrollMilliDaysRu(row.newDaysMilli)}`),
              delta.awaitingDecision
                ? h(
                    'p',
                    {'data-af-pr-detail-decision': 'true'},
                    'Отрицательная разница ждёт решения. Автоматического удержания, повторного начисления и подписи нет.',
                  )
                : null,
              h(
                'p',
                {'data-af-pr-detail-effects': 'true'},
                `Автоудержание: ${row.autoWithholdCount} · Повторное начисление: ${row.repeatAccrualCount} · Подписи: ${row.signatureCount}`,
              ),
              basisDenied
                ? h('div', {role: 'alert', 'data-af-pr-detail-basis-denied': 'true'}, [
                    h('p', HR_PAYROLL_RUNS_BASIS_DENIED_MESSAGE),
                    row.responsible || props.responsible
                      ? h('p', `Ответственный: ${row.responsible || props.responsible}`)
                      : null,
                  ])
                : row.basisOrderId
                  ? h('div', {'data-af-pr-detail-basis': row.basisOrderId}, [
                      h('p', `Основание расхождения: ${row.basisOrderId}`),
                      props.canOpenHrOrders
                        ? h(
                            'button',
                            {
                              type: 'button',
                              'data-af-pr-open-basis': row.basisOrderId,
                              onClick: () =>
                                props.onOpenBasisOrder(row.basisOrderId!, row.postingPeriod),
                            },
                            `Перейти к основанию ${row.basisOrderId}`,
                          )
                        : h(
                            'p',
                            {role: 'status', 'data-af-pr-basis-nav-disabled': 'true'},
                            'Переход к разделу «Кадровые документы» закрыт для текущей роли.',
                          ),
                    ])
                  : h('p', {'data-af-pr-detail-no-basis': 'true'}, 'Основание отсутствует.'),
              h(
                'button',
                {
                  type: 'button',
                  'data-af-pr-row-preview-btn': 'true',
                  disabled: previewLocked || !canLoadSummary() || !props.canCalculate,
                  onClick: () => props.onRunRowPreview(row.rowId),
                },
                'Выполнить предварительный расчёт',
              ),
              props.preview.error && props.preview.rowId === row.rowId
                ? h('div', {role: 'alert', 'data-af-pr-preview-error': 'true'}, [
                    h('p', props.preview.error),
                    previewRef ? h('p', `Код обращения: ${previewRef}`) : null,
                  ])
                : null,
              props.preview.status === 'ready' && props.preview.rowId === row.rowId
                ? h('p', {role: 'status', 'data-af-pr-preview-receipt': props.preview.receiptRef || 'ok'}, [
                    props.preview.duplicateOfExisting
                      ? 'Повтор чтения учтён без дублирования начисления.'
                      : 'Предварительный расчёт обновлён.',
                    props.preview.receiptRef ? ` Квитанция: ${props.preview.receiptRef}` : '',
                  ])
                : null,
              h(
                'button',
                {
                  ref: detailCloseEl,
                  type: 'button',
                  'data-af-pr-detail-close': 'true',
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
          class: 'hr-payroll-runs-panel',
          'data-ui-element-id': 'payroll_runs',
          'data-af-screen-id': HR_PAYROLL_RUNS_SCREEN_ID,
        },
        children,
      );
    };
  },
});
