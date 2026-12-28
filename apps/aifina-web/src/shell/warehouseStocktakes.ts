import {defineComponent, h, ref, type PropType} from 'vue';
import {safeOpaqueRef} from './accessGuard';

export const WAREHOUSE_STOCKTAKES_SCREEN_ID = 'aifina.warehouse_marketplace.stocktakes';
export const WAREHOUSE_STOCKTAKES_FORBIDDEN_MESSAGE =
  'Доступ к инвентаризации закрыт или отозван. Данные очищены.';
export const WAREHOUSE_STOCKTAKES_EMPTY_MESSAGE =
  'Очередь пересчётов пуста.';
export const WAREHOUSE_STOCKTAKES_UNKNOWN_NOTE =
  'Ответ потерян после отправки. Повторите чтение статуса или явно повторите команду с тем же ключом идемпотентности.';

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
    const detail = asNonEmptyStr(body?.detail) ?? `HTTP ${res.status}`;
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
      detail: `HTTP ${res.status}`,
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
    onSelectStatusFilter: {type: Function as PropType<(status: string) => void>, required: true},
    onSelectSheet: {type: Function as PropType<(stocktakeId: string) => void>, required: true},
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

    return () => {
      const errRef = safeOpaqueRef(props.supportRef);
      const children = [
        h('header', {'data-af-stk-head': 'true'}, [
          h('h2', {'data-af-stk-heading': 'true'}, 'Инвентаризация'),
          h('div', {'data-af-stk-filters': 'true'}, [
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

      if (props.items.length === 0 && props.status !== 'loading') {
        children.push(
          h('div', {'data-af-stk-empty': 'true'}, [
            h('p', {}, WAREHOUSE_STOCKTAKES_EMPTY_MESSAGE),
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
                onClick: () => props.onRecordCount(s.stocktakeId, rawQtyInput.value.trim()),
              },
              'Подтвердить факт',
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

        children.push(
          h('article', {'data-af-stk-detail': s.stocktakeId}, [
            h('h3', {}, `Пересчёт ${s.stocktakeId} (V${s.revision}, ${s.status})`),
            h('dl', {'data-af-stk-fields': 'true'}, [
              h('dt', {}, 'Склад'), h('dd', {'data-af-stk-warehouse': 'true'}, s.warehouseId),
              h('dt', {}, 'Позиция'), h('dd', {}, `${s.itemId} / ${s.itemVariantId} (${s.custody})`),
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
