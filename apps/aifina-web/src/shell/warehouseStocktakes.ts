import {defineComponent, h, nextTick, ref, watch, type PropType} from 'vue';
import {safeOpaqueRef} from './accessGuard';

export const WAREHOUSE_STOCKTAKES_SCREEN_ID = 'aifina.warehouse_marketplace.stocktakes';
export const WAREHOUSE_STOCKTAKES_ACTION_ID = 'enter_count';
export const WAREHOUSE_STOCKTAKES_FORBIDDEN_MESSAGE =
  'Доступ к инвентаризации закрыт или отозван. Данные очищены.';
export const WAREHOUSE_STOCKTAKES_ROUTE_REVOKED_MESSAGE =
  'Назначение «Инвентаризация» отключено для текущей роли. Выполнен возврат на разрешённый раздел без прежних полей.';
export const WAREHOUSE_STOCKTAKES_EMPTY_MESSAGE =
  'Очередь пересчётов пуста.';
export const WAREHOUSE_STOCKTAKES_EMPTY_ACTION_LABEL = 'Выбрать склад и начать пересчёт';
export const WAREHOUSE_STOCKTAKES_INCOMPLETE_NOTE =
  'Показана неполная выборка пересчётов (последняя страница ещё не получена).';
export const WAREHOUSE_STOCKTAKES_UNKNOWN_NOTE =
  'Ответ потерян после отправки. Повторите чтение статуса или явно повторите команду с тем же ключом идемпотентности.';

export type StocktakeFocusTarget = 'heading' | 'warehouse_input' | 'detail_close' | 'empty_action';

export interface StocktakesRouteState {
  readonly section: string;
  readonly status: string;
  readonly warehouseId: string;
  readonly stocktakeId: string;
}

const STK_SAFE_ID_RE = /^[A-Za-z0-9._:-]{1,80}$/;
const STK_SAFE_SECTION_RE = /^[a-z0-9_]{1,48}$/;
const STK_STATUS_SET = new Set(['OPEN', 'RETURNED', 'CLOSED']);

function safeStkId(raw: string | null | undefined): string {
  const s = (raw ?? '').trim();
  return STK_SAFE_ID_RE.test(s) ? s : '';
}

export function readWarehouseStocktakesRoute(search?: string): StocktakesRouteState {
  const rawSearch = search ?? (typeof window !== 'undefined' ? window.location.search : '');
  try {
    const qs = new URLSearchParams(rawSearch);
    const sec = (qs.get('section') ?? '').trim();
    const st = (qs.get('status') ?? '').trim();
    return {
      section: STK_SAFE_SECTION_RE.test(sec) ? sec : '',
      status: STK_STATUS_SET.has(st) ? st : '',
      warehouseId: safeStkId(qs.get('warehouseId')),
      stocktakeId: safeStkId(qs.get('stocktakeId')),
    };
  } catch {
    return {section: '', status: '', warehouseId: '', stocktakeId: ''};
  }
}

export function writeWarehouseStocktakesRoute(
  patch: {section?: string; status?: string; warehouseId?: string; stocktakeId?: string},
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined' || !window.history) return;
  try {
    const url = new URL(window.location.href);
    if (patch.section !== undefined) {
      const s = patch.section.trim();
      if (STK_SAFE_SECTION_RE.test(s)) url.searchParams.set('section', s);
      else url.searchParams.delete('section');
    }
    if (patch.status !== undefined) {
      const st = patch.status.trim();
      if (STK_STATUS_SET.has(st)) url.searchParams.set('status', st);
      else url.searchParams.delete('status');
    }
    if (patch.warehouseId !== undefined) {
      const w = safeStkId(patch.warehouseId);
      if (w) url.searchParams.set('warehouseId', w);
      else url.searchParams.delete('warehouseId');
    }
    if (patch.stocktakeId !== undefined) {
      const id = safeStkId(patch.stocktakeId);
      if (id) url.searchParams.set('stocktakeId', id);
      else url.searchParams.delete('stocktakeId');
    }
    const next = `${url.pathname}${url.search}${url.hash}`;
    if (mode === 'push') window.history.pushState(window.history.state, '', next);
    else window.history.replaceState(window.history.state, '', next);
  } catch {
    // Ignore invalid URL environments.
  }
}

/** Exact integer shortage in microunits when variance is negative (never float/number). */
export function formatStocktakeShortageMicro(varianceQtyMicro: string | null): string | null {
  if (!varianceQtyMicro || !/^-?\d+$/.test(varianceQtyMicro)) return null;
  const v = BigInt(varianceQtyMicro);
  if (v >= 0n) return null;
  return (-v).toString();
}

export type StocktakeStatus = 'OPEN' | 'RETURNED' | 'CLOSED';
export type StocktakePanelStatus = 'idle' | 'loading' | 'ready' | 'empty' | 'forbidden' | 'error';

export interface StocktakeCommission {
  readonly members: readonly string[];
  readonly accountId: string;
  readonly method: string;
}

export interface StocktakeRecord {
  readonly stocktakeId: string;
  readonly orgId: string;
  readonly status: StocktakeStatus;
  readonly revision: number;
  readonly previousStocktakeId: string | null;
  readonly supersededByStocktakeId: string | null;
  readonly returnReason: string | null;
  readonly returnedBy: string | null;
  readonly previousReturnReason: string | null;
  readonly itemId: string;
  readonly itemVariantId: string;
  readonly warehouseId: string;
  readonly custody: string;
  readonly commission: StocktakeCommission;
  readonly quorum: number;
  readonly attestedMembers: readonly string[];
  readonly attestedActors: readonly string[];
  readonly quorumMet: boolean;
  readonly recorder: string | null;
  readonly recorderMembershipId: string | null;
  readonly approverMembershipId: string | null;
  readonly approverUserId: string | null;
  readonly postingEntryId: string | null;
  readonly snapshotSeq: string;
  readonly bookQtyMicro: string;
  readonly rawQtyMicro: string | null;
  readonly adjustedQtyMicro: string | null;
  readonly varianceQtyMicro: string | null;
}

export interface StocktakeListResponse {
  readonly orgId: string;
  readonly permissionsVersion: string;
  readonly items: readonly StocktakeRecord[];
  readonly complete: boolean;
  readonly nextCursor: string | null;
}

export interface StocktakePendingAction {
  readonly action: 'record' | 'return' | 'approve' | 'open_v2';
  readonly stocktakeId: string;
  readonly idempotencyKey: string;
  readonly payload: Readonly<Record<string, unknown>>;
}

export interface StocktakeApiError {
  readonly status: number;
  readonly code: string;
  readonly detail: string;
  readonly supportRef: string;
  readonly unknownOutcome: boolean;
}

const DEC_INT_RE = /^-?\d+$/;

function asRecord(v: unknown): Record<string, unknown> | null {
  return v !== null && typeof v === 'object' && !Array.isArray(v)
    ? (v as Record<string, unknown>)
    : null;
}

function asNonEmptyStr(v: unknown): string | null {
  return typeof v === 'string' && v.length > 0 ? v : null;
}

function asOptStr(v: unknown): string | null {
  if (v === null || v === undefined) return null;
  return typeof v === 'string' ? v : null;
}

function asDecStr(v: unknown): string | null {
  return typeof v === 'string' && DEC_INT_RE.test(v) ? v : null;
}

function asOptDecStr(v: unknown): string | null {
  if (v === null || v === undefined) return null;
  return asDecStr(v);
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

export function buildStocktakesListUrl(params: {
  status?: string | undefined;
  warehouseId?: string | undefined;
  cursor?: string | undefined;
  limit?: number | undefined;
} = {}): string {
  const qs = new URLSearchParams();
  if (params.status) qs.set('status', params.status);
  if (params.warehouseId) qs.set('warehouseId', params.warehouseId);
  if (params.cursor) qs.set('cursor', params.cursor);
  if (typeof params.limit === 'number') qs.set('limit', String(params.limit));
  const encoded = qs.toString();
  return '/api/v1/inventory/stocktakes' + (encoded ? `?${encoded}` : '');
}

export function buildStocktakeGetUrl(stocktakeId: string): string {
  return `/api/v1/inventory/stocktakes/${encodeURIComponent(stocktakeId)}`;
}

export function buildStocktakeOpenUrl(): string {
  return '/api/v1/inventory/stocktakes';
}

export function buildStocktakeRecordUrl(stocktakeId: string): string {
  return `/api/v1/inventory/stocktakes/${encodeURIComponent(stocktakeId)}/record`;
}

export function buildStocktakeReturnUrl(stocktakeId: string): string {
  return `/api/v1/inventory/stocktakes/${encodeURIComponent(stocktakeId)}/return`;
}

export function buildStocktakeApproveUrl(stocktakeId: string): string {
  return `/api/v1/inventory/stocktakes/${encodeURIComponent(stocktakeId)}/approve`;
}

export function parseStocktakeRecord(raw: unknown, expectedOrgId?: string): StocktakeRecord | null {
  const r = asRecord(raw);
  if (!r) return null;
  const stocktakeId = asNonEmptyStr(r.stocktakeId);
  const orgId = asNonEmptyStr(r.orgId);
  if (!stocktakeId || !orgId) return null;
  if (expectedOrgId && orgId !== expectedOrgId) return null;
  const st = r.status;
  if (st !== 'OPEN' && st !== 'RETURNED' && st !== 'CLOSED') return null;
  const revision = r.revision;
  if (typeof revision !== 'number' || !Number.isInteger(revision) || revision < 1) return null;
  const commissionRaw = asRecord(r.commission);
  const members = commissionRaw ? asStrArray(commissionRaw.members) : null;
  const accountId = commissionRaw ? asNonEmptyStr(commissionRaw.accountId) : null;
  const method = commissionRaw ? asNonEmptyStr(commissionRaw.method) : null;
  if (!members || !accountId || !method) return null;
  const attestedMembers = asStrArray(r.attestedMembers);
  const attestedActors = asStrArray(r.attestedActors);
  const quorum = r.quorum;
  if (
    !attestedMembers ||
    !attestedActors ||
    typeof quorum !== 'number' ||
    !Number.isInteger(quorum) ||
    quorum < 1 ||
    typeof r.quorumMet !== 'boolean'
  ) {
    return null;
  }
  const itemId = asNonEmptyStr(r.itemId);
  const itemVariantId = asNonEmptyStr(r.itemVariantId);
  const warehouseId = asNonEmptyStr(r.warehouseId);
  const custody = asNonEmptyStr(r.custody);
  const snapshotSeq = asDecStr(r.snapshotSeq);
  const bookQtyMicro = asDecStr(r.bookQtyMicro);
  if (!itemId || !itemVariantId || !warehouseId || !custody || !snapshotSeq || !bookQtyMicro) {
    return null;
  }
  const rawQtyMicro = asOptDecStr(r.rawQtyMicro);
  const adjustedQtyMicro = asOptDecStr(r.adjustedQtyMicro);
  const varianceQtyMicro = asOptDecStr(r.varianceQtyMicro);
  if (
    (r.rawQtyMicro !== null && r.rawQtyMicro !== undefined && rawQtyMicro === null) ||
    (r.adjustedQtyMicro !== null && r.adjustedQtyMicro !== undefined && adjustedQtyMicro === null) ||
    (r.varianceQtyMicro !== null && r.varianceQtyMicro !== undefined && varianceQtyMicro === null)
  ) {
    return null;
  }
  return {
    stocktakeId,
    orgId,
    status: st,
    revision,
    previousStocktakeId: asOptStr(r.previousStocktakeId),
    supersededByStocktakeId: asOptStr(r.supersededByStocktakeId),
    returnReason: asOptStr(r.returnReason),
    returnedBy: asOptStr(r.returnedBy),
    previousReturnReason: asOptStr(r.previousReturnReason),
    itemId,
    itemVariantId,
    warehouseId,
    custody,
    commission: {members, accountId, method},
    quorum,
    attestedMembers,
    attestedActors,
    quorumMet: r.quorumMet,
    recorder: asOptStr(r.recorder),
    recorderMembershipId: asOptStr(r.recorderMembershipId),
    approverMembershipId: asOptStr(r.approverMembershipId),
    approverUserId: asOptStr(r.approverUserId),
    postingEntryId: asOptStr(r.postingEntryId),
    snapshotSeq,
    bookQtyMicro,
    rawQtyMicro,
    adjustedQtyMicro,
    varianceQtyMicro,
  };
}

export function parseStocktakeList(
  raw: unknown,
  expectedOrgId?: string,
): StocktakeListResponse | null {
  const r = asRecord(raw);
  if (!r) return null;
  const orgId = asNonEmptyStr(r.orgId);
  const permissionsVersion = asOptStr(r.permissionsVersion) ?? '';
  if (!orgId) return null;
  if (expectedOrgId && orgId !== expectedOrgId) return null;
  if (!Array.isArray(r.items) || typeof r.complete !== 'boolean') return null;
  const items: StocktakeRecord[] = [];
  for (const rawItem of r.items) {
    const parsed = parseStocktakeRecord(rawItem, orgId);
    if (!parsed) return null;
    items.push(parsed);
  }
  return {
    orgId,
    permissionsVersion,
    items,
    complete: r.complete,
    nextCursor: asOptStr(r.nextCursor),
  };
}

async function parseErrorResponse(res: Response): Promise<StocktakeApiError> {
  try {
    const body = asRecord(await res.json());
    const code = asNonEmptyStr(body?.code) ?? `http_${res.status}`;
    const rawDetail = asNonEmptyStr(body?.detail);
    const detail =
      (res.status === 401 || res.status === 403) && code !== 'aifina.auth.sod_conflict'
        ? WAREHOUSE_STOCKTAKES_FORBIDDEN_MESSAGE
        : (rawDetail ?? `HTTP ${res.status}`);
    const corr = asNonEmptyStr(body?.correlationId) ?? '';
    return {
      status: res.status,
      code,
      detail,
      supportRef: safeOpaqueRef(corr),
      unknownOutcome: res.status >= 500 || res.status === 408,
    };
  } catch {
    return {
      status: res.status,
      code: `http_${res.status}`,
      detail:
        res.status === 401 || res.status === 403
          ? WAREHOUSE_STOCKTAKES_FORBIDDEN_MESSAGE
          : `HTTP ${res.status}`,
      supportRef: '',
      unknownOutcome: res.status >= 500 || res.status === 408,
    };
  }
}

export type StocktakeResult<T> =
  | {readonly ok: true; readonly data: T; readonly idempotencyReplayed: boolean}
  | {readonly ok: false; readonly error: StocktakeApiError};

export interface StocktakeHttpClient {
  list(params?: {
    status?: string | undefined;
    warehouseId?: string | undefined;
    cursor?: string | undefined;
    limit?: number | undefined;
    expectedOrgId?: string | undefined;
  }): Promise<StocktakeResult<StocktakeListResponse>>;
  get(stocktakeId: string, expectedOrgId?: string): Promise<StocktakeResult<StocktakeRecord>>;
  open(
    payload: Readonly<Record<string, unknown>>,
    idempotencyKey: string,
  ): Promise<StocktakeResult<{aggregateId: string}>>;
  record(
    stocktakeId: string,
    rawQtyMicro: string,
    idempotencyKey: string,
  ): Promise<StocktakeResult<{aggregateId: string}>>;
  returnSheet(
    stocktakeId: string,
    reason: string,
    idempotencyKey: string,
  ): Promise<StocktakeResult<{aggregateId: string}>>;
  approve(
    stocktakeId: string,
    idempotencyKey: string,
  ): Promise<StocktakeResult<{aggregateId: string}>>;
}

export function createStocktakeHttpClient(
  fetchImpl: typeof fetch = (...args) => fetch(...args),
): StocktakeHttpClient {
  const sendPost = async (
    url: string,
    body: Readonly<Record<string, unknown>>,
    idempotencyKey: string,
  ): Promise<StocktakeResult<{aggregateId: string}>> => {
    try {
      const res = await fetchImpl(url, {
        method: 'POST',
        headers: {
          'content-type': 'application/json',
          'idempotency-key': idempotencyKey,
        },
        body: JSON.stringify(body),
      });
      if (!res.ok) {
        return {ok: false, error: await parseErrorResponse(res)};
      }
      const json = asRecord(await res.json());
      const data = asRecord(json?.data) ?? json;
      const aggregateId = asNonEmptyStr(data?.aggregateId);
      if (!aggregateId) {
        return {
          ok: false,
          error: {
            status: 502,
            code: 'aifina.client.invalid_receipt',
            detail: 'Missing aggregateId in receipt',
            supportRef: '',
            unknownOutcome: true,
          },
        };
      }
      const meta = asRecord(json?.meta);
      return {
        ok: true,
        data: {aggregateId},
        idempotencyReplayed: meta?.idempotencyReplayed === true,
      };
    } catch {
      return {
        ok: false,
        error: {
          status: 0,
          code: 'network_unknown_outcome',
          detail: WAREHOUSE_STOCKTAKES_UNKNOWN_NOTE,
          supportRef: '',
          unknownOutcome: true,
        },
      };
    }
  };

  return {
    async list(params = {}) {
      try {
        const res = await fetchImpl(buildStocktakesListUrl(params), {method: 'GET'});
        if (!res.ok) {
          return {ok: false, error: await parseErrorResponse(res)};
        }
        const parsed = parseStocktakeList(await res.json(), params.expectedOrgId);
        if (!parsed) {
          return {
            ok: false,
            error: {
              status: 403,
              code: 'aifina.client.scope_mismatch',
              detail: WAREHOUSE_STOCKTAKES_FORBIDDEN_MESSAGE,
              supportRef: '',
              unknownOutcome: false,
            },
          };
        }
        return {ok: true, data: parsed, idempotencyReplayed: false};
      } catch {
        return {
          ok: false,
          error: {
            status: 0,
            code: 'network_error',
            detail: 'Не удалось загрузить очередь пересчётов.',
            supportRef: '',
            unknownOutcome: false,
          },
        };
      }
    },
    async get(stocktakeId, expectedOrgId) {
      try {
        const res = await fetchImpl(buildStocktakeGetUrl(stocktakeId), {method: 'GET'});
        if (!res.ok) {
          return {ok: false, error: await parseErrorResponse(res)};
        }
        const parsed = parseStocktakeRecord(await res.json(), expectedOrgId);
        if (!parsed) {
          return {
            ok: false,
            error: {
              status: 403,
              code: 'aifina.client.scope_mismatch',
              detail: WAREHOUSE_STOCKTAKES_FORBIDDEN_MESSAGE,
              supportRef: '',
              unknownOutcome: false,
            },
          };
        }
        return {ok: true, data: parsed, idempotencyReplayed: false};
      } catch {
        return {
          ok: false,
          error: {
            status: 0,
            code: 'network_error',
            detail: 'Не удалось загрузить карточку пересчёта.',
            supportRef: '',
            unknownOutcome: false,
          },
        };
      }
    },
    open: (payload, key) => sendPost(buildStocktakeOpenUrl(), payload, key),
    record: (id, rawQtyMicro, key) =>
      sendPost(buildStocktakeRecordUrl(id), {stocktakeId: id, rawQtyMicro}, key),
    returnSheet: (id, reason, key) =>
      sendPost(buildStocktakeReturnUrl(id), {stocktakeId: id, reason}, key),
    approve: (id, key) => sendPost(buildStocktakeApproveUrl(id), {stocktakeId: id}, key),
  };
}

export const WarehouseStocktakesPanel = defineComponent({
  name: 'WarehouseStocktakesPanel',
  props: {
    status: {type: String as PropType<StocktakePanelStatus>, required: true},
    statusFilter: {type: String, default: ''},
    warehouseFilter: {type: String, default: ''},
    items: {type: Array as PropType<readonly StocktakeRecord[]>, required: true},
    selected: {type: Object as PropType<StocktakeRecord | null>, default: null},
    complete: {type: Boolean, required: true},
    nextCursor: {type: String as PropType<string | null>, default: null},
    canRecord: {type: Boolean, required: true},
    canApprove: {type: Boolean, required: true},
    pendingAction: {type: Object as PropType<StocktakePendingAction | null>, default: null},
    error: {type: String, required: true},
    supportRef: {type: String, required: true},
    notice: {type: String, required: true},
    focusTarget: {type: String as PropType<StocktakeFocusTarget | ''>, default: ''},
    onSelectStatusFilter: {type: Function as PropType<(status: string) => void>, required: true},
    onSelectWarehouseFilter: {type: Function as PropType<(warehouseId: string) => void>, default: undefined},
    onStartCountFromEmpty: {type: Function as PropType<(warehouseId: string) => void>, default: undefined},
    onSelectSheet: {type: Function as PropType<(stocktakeId: string) => void>, required: true},
    onCloseSheet: {type: Function as PropType<() => void>, default: undefined},
    onRecordCount: {
      type: Function as PropType<(stocktakeId: string, rawQtyMicro: string) => void>,
      required: true,
    },
    onOpenRevision: {type: Function as PropType<(previousStocktakeId: string) => void>, required: true},
    onReturnSheet: {
      type: Function as PropType<(stocktakeId: string, reason: string) => void>,
      required: true,
    },
    onApproveSheet: {type: Function as PropType<(stocktakeId: string) => void>, required: true},
    onCheckPending: {type: Function as PropType<() => void>, required: true},
    onRetryPending: {type: Function as PropType<() => void>, required: true},
    onClearPending: {type: Function as PropType<() => void>, required: true},
    onLoadMore: {type: Function as PropType<() => void>, required: true},
    onReload: {type: Function as PropType<() => void>, required: true},
  },
  setup(props) {
    const rawQtyInput = ref('2000000');
    const returnReasonInput = ref('');
    const warehouseInput = ref(props.warehouseFilter);
    const headingEl = ref<HTMLElement | null>(null);
    const warehouseEl = ref<HTMLInputElement | null>(null);
    const detailCloseEl = ref<HTMLButtonElement | null>(null);
    const emptyActionEl = ref<HTMLButtonElement | null>(null);

    watch(
      () => props.warehouseFilter,
      next => {
        warehouseInput.value = next;
      },
    );

    watch(
      () => props.focusTarget,
      async target => {
        if (!target) return;
        await nextTick();
        if (target === 'heading') headingEl.value?.focus();
        else if (target === 'warehouse_input') warehouseEl.value?.focus();
        else if (target === 'detail_close') detailCloseEl.value?.focus();
        else if (target === 'empty_action') emptyActionEl.value?.focus();
      },
      {immediate: true},
    );

    return () => {
      const errRef = safeOpaqueRef(props.supportRef);
      const children = [
        h('header', {'data-af-stk-head': 'true'}, [
          h(
            'h2',
            {ref: headingEl, tabindex: -1, 'data-af-stk-heading': 'true'},
            'Инвентаризация',
          ),
          h('div', {'data-af-stk-filters': 'true'}, [
            h('input', {
              ref: warehouseEl,
              type: 'text',
              'data-af-stk-warehouse-input': 'true',
              placeholder: 'ID склада (whs_...)',
              value: warehouseInput.value,
              onInput: (e: Event) => {
                warehouseInput.value = (e.target as HTMLInputElement).value;
              },
              onKeydown: (e: KeyboardEvent) => {
                if (e.key === 'Enter') {
                  props.onSelectWarehouseFilter?.(warehouseInput.value.trim());
                }
              },
            }),
            props.onSelectWarehouseFilter
              ? h(
                  'button',
                  {
                    type: 'button',
                    'data-af-stk-warehouse-apply': 'true',
                    onClick: () => props.onSelectWarehouseFilter?.(warehouseInput.value.trim()),
                  },
                  'Фильтр склада',
                )
              : null,
            ...(['', 'OPEN', 'RETURNED', 'CLOSED'] as const).map(st =>
              h(
                'button',
                {
                  type: 'button',
                  'data-af-stk-filter': st || 'ALL',
                  'aria-pressed': props.statusFilter === st ? 'true' : 'false',
                  onClick: () => props.onSelectStatusFilter(st),
                },
                st === '' ? 'Все' : st,
              ),
            ),
            h(
              'button',
              {type: 'button', 'data-af-stk-reload': 'true', onClick: props.onReload},
              'Обновить',
            ),
          ]),
        ]),
      ];

      if (props.pendingAction) {
        children.push(
          h('div', {'data-af-stk-unknown': 'true', role: 'alert'}, [
            h('p', {}, WAREHOUSE_STOCKTAKES_UNKNOWN_NOTE),
            h('span', {'data-af-stk-pending-key': 'true'}, props.pendingAction.idempotencyKey),
            h(
              'button',
              {type: 'button', 'data-af-stk-check-pending': 'true', onClick: props.onCheckPending},
              'Проверить статус',
            ),
            h(
              'button',
              {type: 'button', 'data-af-stk-retry-pending': 'true', onClick: props.onRetryPending},
              'Повторить с тем же ключом',
            ),
            h(
              'button',
              {type: 'button', 'data-af-stk-clear-pending': 'true', onClick: props.onClearPending},
              'Снять повтор',
            ),
          ]),
        );
      }

      if (props.notice) {
        children.push(h('p', {'data-af-stk-notice': 'true'}, props.notice));
      }

      if (props.status === 'forbidden') {
        children.push(
          h('div', {'data-af-stk-forbidden': 'true', role: 'alert'}, [
            h('p', {}, props.error || WAREHOUSE_STOCKTAKES_FORBIDDEN_MESSAGE),
            ...(errRef ? [h('span', {'data-af-stk-support-ref': 'true'}, errRef)] : []),
          ]),
        );
        return h('section', {'data-af-screen': WAREHOUSE_STOCKTAKES_SCREEN_ID}, children);
      }

      if (props.status === 'error') {
        children.push(
          h('div', {'data-af-stk-error': 'true', role: 'alert'}, [
            h('p', {}, props.error),
            ...(errRef ? [h('span', {'data-af-stk-support-ref': 'true'}, errRef)] : []),
          ]),
        );
      }

      if (props.items.length > 0 && !props.complete) {
        children.push(
          h('p', {'data-af-stk-incomplete': 'true', role: 'status'}, WAREHOUSE_STOCKTAKES_INCOMPLETE_NOTE),
        );
      }

      if (props.items.length === 0 && props.status !== 'loading') {
        children.push(
          h('div', {'data-af-stk-empty': 'true'}, [
            h('p', {}, WAREHOUSE_STOCKTAKES_EMPTY_MESSAGE),
            h(
              'button',
              {
                ref: emptyActionEl,
                type: 'button',
                'data-af-stk-empty-start': 'true',
                onClick: () => {
                  const wh = warehouseInput.value.trim();
                  if (props.onStartCountFromEmpty) props.onStartCountFromEmpty(wh);
                  else props.onSelectWarehouseFilter?.(wh);
                  warehouseEl.value?.focus();
                },
              },
              WAREHOUSE_STOCKTAKES_EMPTY_ACTION_LABEL,
            ),
          ]),
        );
      } else if (props.items.length > 0) {
        children.push(
          h('table', {'data-af-stk-table': 'true'}, [
            h('thead', {}, [
              h('tr', {}, [
                h('th', {}, 'Лист'),
                h('th', {}, 'Версия'),
                h('th', {}, 'Статус'),
                h('th', {}, 'Учёт'),
                h('th', {}, 'Факт'),
                h('th', {}, 'Расхождение'),
                h('th', {}, 'Кворум'),
                h('th', {}, 'Причина'),
              ]),
            ]),
            h(
              'tbody',
              {},
              props.items.map(item =>
                h(
                  'tr',
                  {
                    key: item.stocktakeId,
                    'data-af-stk-row': item.stocktakeId,
                    'data-af-stk-row-status': item.status,
                    onClick: () => props.onSelectSheet(item.stocktakeId),
                  },
                  [
                    h('td', {}, item.stocktakeId),
                    h('td', {}, `V${item.revision}`),
                    h('td', {}, item.status),
                    h('td', {}, item.bookQtyMicro),
                    h('td', {}, item.rawQtyMicro ?? '—'),
                    h('td', {}, item.varianceQtyMicro ?? '—'),
                    h('td', {}, `${item.attestedMembers.length}/${item.quorum}`),
                    h('td', {}, item.returnReason ?? item.previousReturnReason ?? '—'),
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
            {type: 'button', 'data-af-stk-load-more': 'true', onClick: props.onLoadMore},
            'Загрузить ещё',
          ),
        );
      }

      if (props.selected) {
        const s = props.selected;
        const actions = [];
        if (s.previousStocktakeId) {
          actions.push(
            h(
              'button',
              {
                type: 'button',
                'data-af-stk-open-prev': s.previousStocktakeId,
                onClick: () => s.previousStocktakeId && props.onSelectSheet(s.previousStocktakeId),
              },
              `Открыть V${Math.max(1, s.revision - 1)}`,
            ),
          );
        }
        if (s.supersededByStocktakeId) {
          actions.push(
            h(
              'button',
              {
                type: 'button',
                'data-af-stk-open-next': s.supersededByStocktakeId,
                onClick: () => s.supersededByStocktakeId && props.onSelectSheet(s.supersededByStocktakeId),
              },
              `Открыть V${s.revision + 1}`,
            ),
          );
        }
        if (props.canRecord && s.status === 'OPEN') {
          actions.push(
            h('input', {
              'data-af-stk-raw-input': 'true',
              value: rawQtyInput.value,
              onInput: (e: Event) => {
                rawQtyInput.value = (e.target as HTMLInputElement).value;
              },
            }),
            h(
              'button',
              {
                type: 'button',
                'data-af-stk-record': 'true',
                'data-af-action': WAREHOUSE_STOCKTAKES_ACTION_ID,
                onClick: () => props.onRecordCount(s.stocktakeId, rawQtyInput.value.trim()),
              },
              'Внести факт',
            ),
          );
        }
        if (props.canRecord && s.status === 'RETURNED' && !s.supersededByStocktakeId) {
          actions.push(
            h(
              'button',
              {
                type: 'button',
                'data-af-stk-open-v2': 'true',
                onClick: () => props.onOpenRevision(s.stocktakeId),
              },
              'Создать исправленную версию',
            ),
          );
        }
        if (props.canApprove && s.status === 'OPEN') {
          actions.push(
            h('input', {
              'data-af-stk-reason-input': 'true',
              placeholder: 'Причина возврата',
              value: returnReasonInput.value,
              onInput: (e: Event) => {
                returnReasonInput.value = (e.target as HTMLInputElement).value;
              },
            }),
            h(
              'button',
              {
                type: 'button',
                'data-af-stk-return': 'true',
                onClick: () => props.onReturnSheet(s.stocktakeId, returnReasonInput.value.trim()),
              },
              'Вернуть с причиной',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-stk-approve': 'true',
                onClick: () => props.onApproveSheet(s.stocktakeId),
              },
              'Утвердить списание',
            ),
          );
        }

        const shortageMicro = formatStocktakeShortageMicro(s.varianceQtyMicro);
        children.push(
          h('article', {'data-af-stk-detail': s.stocktakeId}, [
            h('header', {'data-af-stk-detail-head': 'true'}, [
              h('h3', {}, `Пересчёт ${s.stocktakeId} (V${s.revision}, ${s.status})`),
              props.onCloseSheet
                ? h(
                    'button',
                    {
                      ref: detailCloseEl,
                      type: 'button',
                      'data-af-stk-detail-close': 'true',
                      onClick: props.onCloseSheet,
                    },
                    'Закрыть карточку',
                  )
                : null,
            ]),
            h('dl', {'data-af-stk-fields': 'true'}, [
              h('dt', {}, 'Склад'), h('dd', {'data-af-stk-warehouse': 'true'}, s.warehouseId),
              h('dt', {}, 'Позиция'), h('dd', {}, `${s.itemId} / ${s.itemVariantId} (${s.custody})`),
              h('dt', {}, 'Учёт (микроед.)'), h('dd', {'data-af-stk-book': 'true'}, s.bookQtyMicro),
              h('dt', {}, 'Факт (микроед.)'), h('dd', {'data-af-stk-raw': 'true'}, s.rawQtyMicro ?? '—'),
              h('dt', {}, 'Отклонение (микроед.)'), h('dd', {'data-af-stk-variance': 'true'}, s.varianceQtyMicro ?? '—'),
              shortageMicro ? h('dt', {}, 'Недостача (микроед.)') : null,
              shortageMicro ? h('dd', {'data-af-stk-shortage': 'true'}, shortageMicro) : null,
              h('dt', {}, 'Ожидаемое решение'), h('dd', {'data-af-stk-decision-status': 'true'}, s.status === 'CLOSED' ? 'Списание утверждено' : s.status === 'RETURNED' ? 'Возвращён на доработку (0 списаний)' : 'Ожидает решения главбуха (0 списаний)'),
              h('dt', {}, 'Метод оценки'), h('dd', {'data-af-stk-method': 'true'}, s.commission.method),
              h('dt', {}, 'Счёт списания'), h('dd', {'data-af-stk-account': 'true'}, s.commission.accountId),
              h('dt', {}, 'Комиссия'), h('dd', {'data-af-stk-members': 'true'}, s.commission.members.join(', ')),
              h('dt', {}, 'Автор первого замера'), h('dd', {'data-af-stk-recorder': 'true'}, s.recorder ?? '—'),
              h('dt', {}, 'Утвердил'), h('dd', {'data-af-stk-approver': 'true'}, s.approverUserId ?? '—'),
              h('dt', {}, 'Проводка'), h('dd', {'data-af-stk-posting': 'true'}, s.postingEntryId ?? '—'),
              h('dt', {}, 'Причина возврата'), h('dd', {'data-af-stk-return-reason': 'true'}, s.returnReason ?? s.previousReturnReason ?? '—'),
            ]),
            h('div', {'data-af-stk-actions': 'true'}, actions),
          ]),
        );
      }

      return h('section', {'data-af-screen': WAREHOUSE_STOCKTAKES_SCREEN_ID}, children);
    };
  },
});
