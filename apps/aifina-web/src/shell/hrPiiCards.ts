import {defineComponent, h, nextTick, ref, watch, type PropType} from 'vue';
import {safeOpaqueRef} from './accessGuard';

export const HR_PII_CARDS_SCREEN_ID = 'aifina.hr_payroll.pii_cards';
export const HR_OPEN_EMPLOYEE_ACTION_ID = 'open_employee';

export const HR_PII_CARDS_FORBIDDEN_MESSAGE =
  'Доступ к персональным полям сотрудников закрыт или отозван (требуется hr.employee.read и pii.subject.read).';
export const HR_PII_CARDS_REVEAL_DENIED_MESSAGE =
  'Раскрытие поля по цели запрещено или отозвано. Показана только разрешённая маска без прежних значений.';
export const HR_PII_CARDS_AUDIT_UNAVAILABLE_MESSAGE =
  'Журнал обязательного аудита чтения недоступен; раскрытие поля закрыто (fail-closed).';
export const HR_PII_CARDS_REVOKED_MESSAGE =
  'Права доступа изменились (p8). Раскрытые значения, история, подсказки поиска и предпросмотр очищены.';
export const HR_PII_CARDS_ROUTE_REVOKED_MESSAGE =
  'Назначение «Сотрудники» отключено для текущей роли. Выполнен возврат на разрешённый раздел без прежних полей.';
export const HR_PII_CARDS_SCOPE_MISMATCH_MESSAGE =
  'Ответ другой организации отклонён. Текущие карточки сотрудников не изменены.';
export const HR_PII_CARDS_EMPTY_MESSAGE =
  'По текущему фильтру карточки сотрудников не найдены.';
export const HR_PII_CARDS_EMPTY_ACTION_LABEL = 'Изменить фильтр';
export const HR_PII_CARDS_INCOMPLETE_NOTE =
  'Показана неполная выборка (последняя страница ещё не получена). Поиск не подтверждён как полный.';
export const HR_PII_CARDS_READONLY_NOTE =
  'Режим просмотра: список и карточки маскируются. Раскрытие одного поля выполняется отдельно по цели с записью в журнал аудита (private, no-store).';

const SAFE_ID_RE = /^[A-Za-z0-9._:-]{1,80}$/;
const SAFE_SECTION_RE = /^[a-z0-9_]{1,48}$/;

export type HrPiiCardsStatus =
  | 'idle'
  | 'loading'
  | 'loading_more'
  | 'ready'
  | 'empty'
  | 'forbidden'
  | 'error';

export type HrPiiFocusTarget = 'heading' | 'filter' | 'detail_close' | 'empty_action';

export interface HrEmployeeMaskedItem {
  readonly employeeId: string;
  readonly orgId: string;
  readonly maskedLabel: string;
  readonly departmentLabel: string;
  readonly maskedIdentifier: string;
}

export interface HrEmployeeListResponse {
  readonly orgId: string;
  readonly canReadEmployee: boolean;
  readonly canReadPii: boolean;
  readonly complete: boolean;
  readonly permissionsVersion: string;
  readonly filterApplied: string;
  readonly nextCursor: string | null;
  readonly items: readonly HrEmployeeMaskedItem[];
}

export interface HrEmployeeCardDetail {
  readonly employeeId: string;
  readonly orgId: string;
  readonly canReadEmployee: boolean;
  readonly canReadPii: boolean;
  readonly permissionsVersion: string;
  readonly maskedName: string;
  readonly maskedIdentifier: string;
  readonly revealAllowed: boolean;
  readonly revealedFieldLabel: string;
  readonly revealedFieldValue: string;
  readonly historyEntries: readonly string[];
  readonly searchHints: readonly string[];
  readonly previewText: string;
}

export interface HrPiiApiError {
  readonly status: number;
  readonly code: string;
  readonly detail: string;
  readonly supportRef: string;
  readonly retryable: boolean;
}

export type HrPiiResult<T> =
  | {readonly ok: true; readonly data: T}
  | {readonly ok: false; readonly error: HrPiiApiError};

export interface HrPiiCardsRouteState {
  readonly section: string;
  readonly employeeId: string;
  readonly filter: string;
}

function asRecord(v: unknown): Record<string, unknown> | null {
  return v !== null && typeof v === 'object' && !Array.isArray(v)
    ? (v as Record<string, unknown>)
    : null;
}

function asStr(v: unknown): string | null {
  return typeof v === 'string' ? v : null;
}

function asNonEmptyStr(v: unknown): string | null {
  return typeof v === 'string' && v.length > 0 ? v : null;
}

function asStrArray(v: unknown): string[] | null {
  if (!Array.isArray(v)) return null;
  const out: string[] = [];
  for (const item of v) {
    if (typeof item !== 'string') return null;
    out.push(item);
  }
  return out;
}

function safeId(raw: string | null | undefined): string {
  const s = (raw ?? '').trim();
  return SAFE_ID_RE.test(s) ? s : '';
}

function safeSection(raw: string | null | undefined): string {
  const s = (raw ?? '').trim();
  return SAFE_SECTION_RE.test(s) ? s : '';
}

function safeFilter(raw: string | null | undefined): string {
  return (raw ?? '').trim().slice(0, 80);
}

/** Never stores revealPurpose or any revealed PII value in the URL. */
export function readHrPiiCardsRoute(search?: string): HrPiiCardsRouteState {
  const rawSearch = search ?? (typeof window !== 'undefined' ? window.location.search : '');
  try {
    const qs = new URLSearchParams(rawSearch);
    return {
      section: safeSection(qs.get('section')),
      employeeId: safeId(qs.get('employeeId')),
      filter: safeFilter(qs.get('filter')),
    };
  } catch {
    return {section: '', employeeId: '', filter: ''};
  }
}

export function writeHrPiiCardsRoute(
  patch: {section?: string; employeeId?: string; filter?: string},
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined' || !window.history) return;
  try {
    const url = new URL(window.location.href);
    if (patch.section !== undefined) {
      const s = safeSection(patch.section);
      if (s) url.searchParams.set('section', s);
      else url.searchParams.delete('section');
    }
    if (patch.employeeId !== undefined) {
      const id = safeId(patch.employeeId);
      if (id) url.searchParams.set('employeeId', id);
      else url.searchParams.delete('employeeId');
    }
    if (patch.filter !== undefined) {
      const f = safeFilter(patch.filter);
      if (f) url.searchParams.set('filter', f);
      else url.searchParams.delete('filter');
    }
    // Always strip any stray reveal query param from browser history.
    url.searchParams.delete('revealPurpose');
    const next = `${url.pathname}${url.search}${url.hash}`;
    if (mode === 'push') window.history.pushState(window.history.state, '', next);
    else window.history.replaceState(window.history.state, '', next);
  } catch {
    // Ignore invalid URL environments.
  }
}

export function buildHrEmployeesListUrl(params: {
  filter?: string | undefined;
  cursor?: string | undefined;
  limit?: number | undefined;
} = {}): string {
  const qs = new URLSearchParams();
  if (params.filter && params.filter.trim()) qs.set('filter', params.filter.trim().slice(0, 80));
  if (params.cursor && params.cursor.trim()) qs.set('cursor', params.cursor.trim());
  if (typeof params.limit === 'number' && Number.isFinite(params.limit)) {
    qs.set('limit', String(Math.max(1, Math.min(100, Math.trunc(params.limit)))));
  }
  const encoded = qs.toString();
  return '/api/v1/hr/employees' + (encoded ? `?${encoded}` : '');
}

export function buildHrEmployeeOpenUrl(employeeId: string, revealPurpose?: string): string {
  const base = `/api/v1/hr/employees/${encodeURIComponent(employeeId)}`;
  const purpose = (revealPurpose ?? '').trim();
  if (!purpose) return base;
  const qs = new URLSearchParams({revealPurpose: purpose});
  return `${base}?${qs.toString()}`;
}

export function parseHrEmployeeListResponse(
  raw: unknown,
  expectedOrgId?: string,
): HrEmployeeListResponse | null {
  const r = asRecord(raw);
  if (!r) return null;
  const orgId = asNonEmptyStr(r.orgId);
  if (!orgId) return null;
  if (expectedOrgId && orgId !== expectedOrgId) return null;
  if (typeof r.canReadEmployee !== 'boolean' || typeof r.canReadPii !== 'boolean') return null;
  if (typeof r.complete !== 'boolean') return null;
  if (!Array.isArray(r.items)) return null;
  const items: HrEmployeeMaskedItem[] = [];
  for (const entry of r.items) {
    const row = asRecord(entry);
    if (!row) return null;
    const employeeId = asNonEmptyStr(row.employeeId);
    const rowOrgId = asNonEmptyStr(row.orgId);
    const maskedLabel = asStr(row.maskedLabel);
    const departmentLabel = asStr(row.departmentLabel);
    const maskedIdentifier = asStr(row.maskedIdentifier);
    if (!employeeId || !rowOrgId || maskedLabel === null || departmentLabel === null || maskedIdentifier === null) {
      return null;
    }
    if (rowOrgId !== orgId) return null;
    items.push({employeeId, orgId: rowOrgId, maskedLabel, departmentLabel, maskedIdentifier});
  }
  return {
    orgId,
    canReadEmployee: r.canReadEmployee,
    canReadPii: r.canReadPii,
    complete: r.complete,
    permissionsVersion: asStr(r.permissionsVersion) ?? '',
    filterApplied: asStr(r.filterApplied) ?? '',
    nextCursor: r.nextCursor === null || r.nextCursor === undefined ? null : asStr(r.nextCursor),
    items,
  };
}

export function parseHrEmployeeCardDetail(
  raw: unknown,
  expectedOrgId?: string,
): HrEmployeeCardDetail | null {
  const r = asRecord(raw);
  if (!r) return null;
  const employeeId = asNonEmptyStr(r.employeeId);
  const orgId = asNonEmptyStr(r.orgId);
  if (!employeeId || !orgId) return null;
  if (expectedOrgId && orgId !== expectedOrgId) return null;
  if (typeof r.canReadEmployee !== 'boolean' || typeof r.canReadPii !== 'boolean') return null;
  if (typeof r.revealAllowed !== 'boolean') return null;
  const maskedName = asStr(r.maskedName);
  const maskedIdentifier = asStr(r.maskedIdentifier);
  const revealedFieldLabel = asStr(r.revealedFieldLabel) ?? '';
  const revealedFieldValue = asStr(r.revealedFieldValue) ?? '';
  const historyEntries = asStrArray(r.historyEntries) ?? [];
  const searchHints = asStrArray(r.searchHints) ?? [];
  const previewText = asStr(r.previewText) ?? '';
  if (maskedName === null || maskedIdentifier === null) return null;
  // Defense-in-depth: never expose reveal payloads when revealAllowed is false.
  const safeReveal = r.revealAllowed;
  return {
    employeeId,
    orgId,
    canReadEmployee: r.canReadEmployee,
    canReadPii: r.canReadPii,
    permissionsVersion: asStr(r.permissionsVersion) ?? '',
    maskedName,
    maskedIdentifier,
    revealAllowed: safeReveal,
    revealedFieldLabel: safeReveal ? revealedFieldLabel : '',
    revealedFieldValue: safeReveal ? revealedFieldValue : '',
    historyEntries: safeReveal ? historyEntries : [],
    searchHints: safeReveal ? searchHints : [],
    previewText: safeReveal ? previewText : '',
  };
}

export function mergeHrEmployeeItems(
  prev: readonly HrEmployeeMaskedItem[],
  incoming: readonly HrEmployeeMaskedItem[],
  append: boolean,
): HrEmployeeMaskedItem[] {
  const map = new Map<string, HrEmployeeMaskedItem>();
  if (append) {
    for (const item of prev) map.set(item.employeeId, item);
  }
  for (const item of incoming) map.set(item.employeeId, item);
  return Array.from(map.values());
}

/** Strips revealed values, history, search hints, and preview while preserving only masked fields. */
export function stripRevealedFields(card: HrEmployeeCardDetail): HrEmployeeCardDetail {
  return {
    employeeId: card.employeeId,
    orgId: card.orgId,
    canReadEmployee: card.canReadEmployee,
    canReadPii: card.canReadPii,
    permissionsVersion: card.permissionsVersion,
    maskedName: card.maskedName,
    maskedIdentifier: card.maskedIdentifier,
    revealAllowed: false,
    revealedFieldLabel: '',
    revealedFieldValue: '',
    historyEntries: [],
    searchHints: [],
    previewText: '',
  };
}

async function parseErrorResponse(res: Response): Promise<HrPiiApiError> {
  try {
    const body = asRecord(await res.json());
    const code = asNonEmptyStr(body?.code) ?? `http_${res.status}`;
    const corr = asNonEmptyStr(body?.correlationId) ?? '';
    const detail =
      res.status === 403
        ? HR_PII_CARDS_FORBIDDEN_MESSAGE
        : res.status === 503 && code === 'aifina.authz.audit_read_obligation_failed'
          ? HR_PII_CARDS_AUDIT_UNAVAILABLE_MESSAGE
          : `Ошибка чтения карточек (код ${code}).`;
    return {
      status: res.status,
      code,
      detail,
      supportRef: safeOpaqueRef(corr),
      retryable: body?.retryable === true,
    };
  } catch {
    return {
      status: res.status,
      code: `http_${res.status}`,
      detail: res.status === 403 ? HR_PII_CARDS_FORBIDDEN_MESSAGE : `Ошибка HTTP ${res.status}.`,
      supportRef: '',
      retryable: res.status >= 500,
    };
  }
}

export interface HrPiiHttpClient {
  list(params?: {
    filter?: string | undefined;
    cursor?: string | undefined;
    limit?: number | undefined;
    expectedOrgId?: string | undefined;
    signal?: AbortSignal | undefined;
  }): Promise<HrPiiResult<HrEmployeeListResponse>>;
  open(params: {
    employeeId: string;
    revealPurpose?: string | undefined;
    expectedOrgId?: string | undefined;
    signal?: AbortSignal | undefined;
  }): Promise<HrPiiResult<HrEmployeeCardDetail>>;
}

export function createHrPiiHttpClient(
  fetchImpl: typeof fetch = (...args) => fetch(...args),
): HrPiiHttpClient {
  return {
    async list(params = {}) {
      try {
        const res = await fetchImpl(buildHrEmployeesListUrl(params), {
          method: 'GET',
          cache: 'no-store',
          credentials: 'same-origin',
          ...(params.signal ? {signal: params.signal} : {}),
        });
        if (!res.ok) return {ok: false, error: await parseErrorResponse(res)};
        const parsed = parseHrEmployeeListResponse(await res.json(), params.expectedOrgId);
        if (!parsed) {
          return {
            ok: false,
            error: {
              status: 403,
              code: 'aifina.client.scope_mismatch',
              detail: HR_PII_CARDS_SCOPE_MISMATCH_MESSAGE,
              supportRef: '',
              retryable: false,
            },
          };
        }
        return {ok: true, data: parsed};
      } catch (err) {
        if ((err as {name?: string})?.name === 'AbortError') {
          return {
            ok: false,
            error: {status: 0, code: 'aborted', detail: '', supportRef: '', retryable: false},
          };
        }
        return {
          ok: false,
          error: {
            status: 0,
            code: 'network_error',
            detail: 'Не удалось загрузить список сотрудников.',
            supportRef: '',
            retryable: true,
          },
        };
      }
    },
    async open(params) {
      try {
        const res = await fetchImpl(buildHrEmployeeOpenUrl(params.employeeId, params.revealPurpose), {
          method: 'GET',
          cache: 'no-store',
          credentials: 'same-origin',
          ...(params.signal ? {signal: params.signal} : {}),
        });
        if (!res.ok) return {ok: false, error: await parseErrorResponse(res)};
        const parsed = parseHrEmployeeCardDetail(await res.json(), params.expectedOrgId);
        if (!parsed) {
          return {
            ok: false,
            error: {
              status: 403,
              code: 'aifina.client.scope_mismatch',
              detail: HR_PII_CARDS_SCOPE_MISMATCH_MESSAGE,
              supportRef: '',
              retryable: false,
            },
          };
        }
        return {ok: true, data: parsed};
      } catch (err) {
        if ((err as {name?: string})?.name === 'AbortError') {
          return {
            ok: false,
            error: {status: 0, code: 'aborted', detail: '', supportRef: '', retryable: false},
          };
        }
        return {
          ok: false,
          error: {
            status: 0,
            code: 'network_error',
            detail: 'Не удалось открыть карточку сотрудника.',
            supportRef: '',
            retryable: true,
          },
        };
      }
    },
  };
}

export const HrPiiCardsPanel = defineComponent({
  name: 'HrPiiCardsPanel',
  props: {
    status: {type: String as PropType<HrPiiCardsStatus>, required: true},
    filter: {type: String, default: ''},
    items: {type: Array as PropType<readonly HrEmployeeMaskedItem[]>, required: true},
    selected: {type: Object as PropType<HrEmployeeCardDetail | null>, default: null},
    complete: {type: Boolean, required: true},
    nextCursor: {type: String as PropType<string | null>, default: null},
    permissionsVersion: {type: String, default: ''},
    canReadEmployee: {type: Boolean, required: true},
    canReadPii: {type: Boolean, required: true},
    canRevealSensitive: {type: Boolean, required: true},
    error: {type: String, required: true},
    errorCode: {type: String, default: ''},
    supportRef: {type: String, required: true},
    notice: {type: String, required: true},
    focusTarget: {type: String as PropType<HrPiiFocusTarget | ''>, default: ''},
    onApplyFilter: {type: Function as PropType<(filter: string) => void>, required: true},
    onOpenEmployee: {type: Function as PropType<(employeeId: string) => void>, required: true},
    onRevealField: {
      type: Function as PropType<(employeeId: string, purpose: string) => void>,
      required: true,
    },
    onCloseEmployee: {type: Function as PropType<() => void>, required: true},
    onLoadMore: {type: Function as PropType<() => void>, required: true},
    onReload: {type: Function as PropType<() => void>, required: true},
    onFocusFilter: {type: Function as PropType<() => void>, required: true},
    onOpenHelp: {type: Function as PropType<() => void>, default: undefined},
  },
  setup(props) {
    const filterInput = ref(props.filter);
    const purposeInput = ref('payroll_verification');
    const headingEl = ref<HTMLElement | null>(null);
    const filterEl = ref<HTMLInputElement | null>(null);
    const detailCloseEl = ref<HTMLButtonElement | null>(null);
    const emptyActionEl = ref<HTMLButtonElement | null>(null);

    watch(
      () => props.filter,
      next => {
        filterInput.value = next;
      },
    );

    watch(
      () => props.focusTarget,
      async target => {
        if (!target) return;
        await nextTick();
        if (target === 'heading') headingEl.value?.focus();
        else if (target === 'filter') filterEl.value?.focus();
        else if (target === 'detail_close') detailCloseEl.value?.focus();
        else if (target === 'empty_action') emptyActionEl.value?.focus();
      },
      {immediate: true},
    );

    // Never keep user-entered purpose or revealed traces when card closes or access is revoked.
    watch(
      () => props.status,
      st => {
        if (st === 'forbidden') purposeInput.value = '';
      },
    );

    return () => {
      const errRef = safeOpaqueRef(props.supportRef);
      const children = [
        h('header', {'data-af-hr-pii-head': 'true'}, [
          h(
            'h2',
            {ref: headingEl, tabindex: -1, 'data-af-hr-pii-heading': 'true'},
            'Сотрудники',
          ),
          props.permissionsVersion
            ? h('span', {'data-af-hr-pii-perm-version': 'true'}, props.permissionsVersion)
            : null,
          h('div', {'data-af-hr-pii-controls': 'true'}, [
            h('input', {
              ref: filterEl,
              type: 'text',
              'data-af-hr-pii-filter-input': 'true',
              placeholder: 'Фильтр по ID или подразделению',
              value: filterInput.value,
              onInput: (e: Event) => {
                filterInput.value = (e.target as HTMLInputElement).value;
              },
              onKeydown: (e: KeyboardEvent) => {
                if (e.key === 'Enter') props.onApplyFilter(filterInput.value.trim());
              },
            }),
            h(
              'button',
              {
                type: 'button',
                'data-af-hr-pii-filter-apply': 'true',
                onClick: () => props.onApplyFilter(filterInput.value.trim()),
              },
              'Применить фильтр',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-hr-pii-reload': 'true',
                onClick: props.onReload,
              },
              'Обновить',
            ),
            props.onOpenHelp
              ? h(
                  'button',
                  {
                    type: 'button',
                    'data-af-hr-pii-help': 'true',
                    onClick: props.onOpenHelp,
                  },
                  'Справка',
                )
              : null,
          ]),
        ]),
        h('p', {'data-af-hr-pii-readonly-note': 'true'}, HR_PII_CARDS_READONLY_NOTE),
      ];

      if (props.notice) {
        children.push(h('p', {'data-af-hr-pii-notice': 'true', role: 'status'}, props.notice));
      }

      if (props.status === 'forbidden') {
        children.push(
          h('div', {'data-af-hr-pii-forbidden': 'true', role: 'alert'}, [
            h('p', {}, props.error || HR_PII_CARDS_FORBIDDEN_MESSAGE),
            props.errorCode
              ? h('span', {'data-af-hr-pii-error-code': 'true'}, props.errorCode)
              : null,
            errRef ? h('span', {'data-af-hr-pii-support-ref': 'true'}, errRef) : null,
          ]),
        );
        return h('section', {'data-af-screen': HR_PII_CARDS_SCREEN_ID}, children);
      }

      if (props.status === 'error' && props.error) {
        children.push(
          h('div', {'data-af-hr-pii-error': 'true', role: 'alert'}, [
            h('p', {}, props.error),
            props.errorCode
              ? h('span', {'data-af-hr-pii-error-code': 'true'}, props.errorCode)
              : null,
            errRef ? h('span', {'data-af-hr-pii-support-ref': 'true'}, errRef) : null,
          ]),
        );
      }

      if (props.status === 'loading') {
        children.push(h('p', {'data-af-hr-pii-loading': 'true'}, 'Загрузка карточек…'));
      }

      if (props.items.length > 0 && !props.complete) {
        children.push(
          h('p', {'data-af-hr-pii-incomplete': 'true', role: 'status'}, HR_PII_CARDS_INCOMPLETE_NOTE),
        );
      }

      if (props.items.length === 0 && props.status !== 'loading' && props.status !== 'idle') {
        children.push(
          h('div', {'data-af-hr-pii-empty': 'true'}, [
            h('p', {}, HR_PII_CARDS_EMPTY_MESSAGE),
            h(
              'button',
              {
                ref: emptyActionEl,
                type: 'button',
                'data-af-hr-pii-empty-filter': 'true',
                onClick: () => {
                  props.onFocusFilter();
                  filterEl.value?.focus();
                },
              },
              HR_PII_CARDS_EMPTY_ACTION_LABEL,
            ),
          ]),
        );
      } else if (props.items.length > 0) {
        children.push(
          h('table', {'data-af-hr-pii-table': 'true'}, [
            h('thead', {}, [
              h('tr', {}, [
                h('th', {}, 'Сотрудник'),
                h('th', {}, 'Подразделение'),
                h('th', {}, 'Маска'),
                h('th', {}, 'Действие'),
              ]),
            ]),
            h(
              'tbody',
              {},
              props.items.map(item =>
                h(
                  'tr',
                  {
                    key: item.employeeId,
                    'data-af-hr-pii-row': item.employeeId,
                  },
                  [
                    h('td', {}, item.maskedLabel),
                    h('td', {}, item.departmentLabel),
                    h('td', {'data-af-hr-pii-row-mask': item.employeeId}, item.maskedIdentifier),
                    h('td', {}, [
                      h(
                        'button',
                        {
                          type: 'button',
                          'data-af-hr-pii-open': item.employeeId,
                          onClick: () => props.onOpenEmployee(item.employeeId),
                        },
                        'Открыть карточку',
                      ),
                    ]),
                  ],
                ),
              ),
            ),
          ]),
        );
      }

      if (props.nextCursor) {
        children.push(
          h(
            'button',
            {
              type: 'button',
              'data-af-hr-pii-load-more': 'true',
              disabled: props.status === 'loading_more',
              onClick: props.onLoadMore,
            },
            props.status === 'loading_more' ? 'Загрузка…' : 'Загрузить ещё',
          ),
        );
      }

      if (props.selected) {
        const s = props.selected;
        children.push(
          h('article', {'data-af-hr-pii-detail': s.employeeId}, [
            h('header', {'data-af-hr-pii-detail-head': 'true'}, [
              h('h3', {}, s.maskedName),
              h(
                'button',
                {
                  ref: detailCloseEl,
                  type: 'button',
                  'data-af-hr-pii-detail-close': 'true',
                  onClick: props.onCloseEmployee,
                },
                'Закрыть карточку',
              ),
            ]),
            h('dl', {'data-af-hr-pii-fields': 'true'}, [
              h('dt', {}, 'ID'),
              h('dd', {'data-af-hr-pii-detail-id': 'true'}, s.employeeId),
              h('dt', {}, 'Маска идентификатора'),
              h('dd', {'data-af-hr-pii-detail-mask': 'true'}, s.maskedIdentifier),
              h('dt', {}, 'Статус раскрытия'),
              h(
                'dd',
                {'data-af-hr-pii-reveal-status': 'true'},
                s.revealAllowed ? 'Раскрыто одно поле по цели' : 'Скрыто (только маска)',
              ),
            ]),
            props.canRevealSensitive
              ? h('div', {'data-af-hr-pii-reveal-controls': 'true'}, [
                  h('input', {
                    type: 'text',
                    'data-af-hr-pii-purpose-input': 'true',
                    placeholder: 'Цель раскрытия (например, payroll_verification)',
                    value: purposeInput.value,
                    onInput: (e: Event) => {
                      purposeInput.value = (e.target as HTMLInputElement).value;
                    },
                  }),
                  h(
                    'button',
                    {
                      type: 'button',
                      'data-af-hr-pii-reveal-btn': 'true',
                      onClick: () => {
                        const purpose = purposeInput.value.trim();
                        if (purpose) props.onRevealField(s.employeeId, purpose);
                      },
                    },
                    'Раскрыть поле по цели',
                  ),
                ])
              : null,
            s.revealAllowed
              ? h('div', {'data-af-hr-pii-revealed': 'true'}, [
                  h('strong', {'data-af-hr-pii-revealed-label': 'true'}, s.revealedFieldLabel),
                  h('span', {'data-af-hr-pii-revealed-value': 'true'}, s.revealedFieldValue),
                ])
              : null,
            s.revealAllowed && s.historyEntries.length > 0
              ? h(
                  'ul',
                  {'data-af-hr-pii-history': 'true'},
                  s.historyEntries.map((entry, idx) => h('li', {key: idx}, entry)),
                )
              : null,
            s.revealAllowed && s.searchHints.length > 0
              ? h(
                  'ul',
                  {'data-af-hr-pii-hints': 'true'},
                  s.searchHints.map((hint, idx) => h('li', {key: idx}, hint)),
                )
              : null,
            s.revealAllowed && s.previewText
              ? h('p', {'data-af-hr-pii-preview': 'true'}, s.previewText)
              : null,
          ]),
        );
      }

      return h('section', {'data-af-screen': HR_PII_CARDS_SCREEN_ID}, children);
    };
  },
});
