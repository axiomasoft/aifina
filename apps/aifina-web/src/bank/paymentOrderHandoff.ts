import { type CurrencyCode, type MoneyDto, parseMoneyDto, formatMoneyDto } from '../transport/apiClient';
import { bff } from '../transport/bffClient';
import { canonicalBody } from '../transport/canonicalBody';
import { HttpProblem, isJsonContentType, readRequestId } from '../transport/http';
import { parseWireJson } from '../money/wireMoney';

export type ExecutionLimitPolicy = 'SIGNAL' | 'BLOCKING_ESCALATE';

export type HandoffOutcome =
  | 'RESERVED_FOR_HANDOFF'
  | 'QUEUED'
  | 'UNKNOWN_OUTCOME'
  | 'ESCALATED_BLOCKING'
  | 'CANCELLED_BEFORE_HANDOFF'
  | 'TERMINAL_REJECTED'
  | 'PARTIALLY_SETTLED'
  | 'SETTLED';

export type BankResponseKind =
  | 'NO_RESULT'
  | 'DRAFT_ACCEPTED'
  | 'TERMINAL_REJECTED'
  | 'MANUAL_RECONCILE_REQUIRED';

export type PaymentOrderTab = 'order' | 'history' | 'debits';

export interface BankResponseEventView {
  readonly eventId: string;
  readonly jobId: string;
  readonly externalRef: string | null;
  readonly attemptKey: string;
  readonly orderId: string;
  readonly orderVersion: number;
  readonly kind: BankResponseKind;
  readonly reason: string | null;
  readonly observedAtMs: number;
  readonly staleIgnored?: boolean;
  readonly replayed?: boolean;
}

export interface DraftHandoffView {
  readonly attemptKey: string;
  readonly intentDigest: string;
  readonly orderId: string;
  readonly orderVersion: number;
  readonly policyEpoch: number;
  readonly actorId: string;
  readonly outcome: HandoffOutcome;
  readonly statusKind: BankResponseKind;
  readonly jobId: string | null;
  readonly externalRef: string | null;
  readonly payment: string;
  readonly paid: MoneyDto;
  readonly paidMinor: string;
  readonly currency: CurrencyCode;
  readonly reconcileRequired: boolean;
  readonly manualReconcileRequired: boolean;
  readonly reserveOwnerNotified: boolean;
  readonly canCancel: boolean;
  readonly canRetryPush: boolean;
  readonly reason: string | null;
  readonly replacesOrderId: string | null;
  readonly supersededBy: string | null;
  readonly eventLog: readonly BankResponseEventView[];
}

export interface MatchedDebitView {
  readonly statementRowId: string;
  readonly amount: MoneyDto;
  readonly status: string;
  readonly confirmed: boolean;
}

export interface OrderBudgetBalancesView {
  readonly requestLimit: MoneyDto;
  readonly requestReserved: MoneyDto;
  readonly executionLimit: MoneyDto;
  readonly executionReserved: MoneyDto;
  readonly executed: MoneyDto;
  readonly executionPolicy: ExecutionLimitPolicy;
  readonly orderAmount: MoneyDto;
  readonly overrun: MoneyDto;
  readonly paid: MoneyDto;
  readonly openAmount: MoneyDto;
  readonly matchedDebits: readonly MatchedDebitView[];
}

export interface PaymentOrderSummary {
  readonly orderId: string;
  readonly number: string;
  readonly orgId: string;
  readonly payeeName: string;
  readonly payeeAccount20: string;
  readonly orderVersion: number;
  readonly policyEpoch: number;
  readonly amount: MoneyDto;
  readonly status: string;
  readonly approved: boolean;
  readonly payeeVerified: boolean;
  readonly handoff: DraftHandoffView | null;
  readonly budgetBalances: OrderBudgetBalancesView | null;
}

export interface PushUnsignedRequest {
  readonly orderId: string;
  readonly humanProofToken: string;
  readonly orderVersion: number;
  readonly idempotencyKey: string;
}

export interface PushUnsignedResponse {
  readonly aggregateId: string;
  readonly jobId: string;
  readonly status: string;
  readonly payment: string;
}

export type BankStatusPollPayload =
  | {
      readonly status: 'NO_RESULT';
      readonly eventId: string;
      readonly observedAtMs: number;
    }
  | {
      readonly status: 'DRAFT_ACCEPTED';
      readonly eventId: string;
      readonly externalRef: string;
      readonly observedAtMs: number;
    }
  | {
      readonly status: 'TERMINAL_REJECTED';
      readonly eventId: string;
      readonly externalRef: string | null;
      readonly reason: string;
      readonly observedAtMs: number;
    }
  | {
      readonly status: 'UNAVAILABLE';
      readonly reason: string;
    };

export interface ReconcileStatusRequest {
  readonly orderId: string;
  readonly jobId: string;
  readonly attemptKey: string;
  readonly orderVersion: number;
  readonly idempotencyKey: string;
  readonly poll: BankStatusPollPayload;
}

export interface ReconcileStatusResponse {
  readonly kind: BankResponseKind;
  readonly jobId: string;
  readonly externalRef: string | null;
  readonly attemptKey: string;
  readonly orderVersion: number;
  readonly reconcileRequired: boolean;
  readonly manualReconcileRequired: boolean;
  readonly replayedEvent: boolean;
  readonly ignoredStaleEvent: boolean;
  readonly reserveReleasedOnce: boolean;
  readonly reserveOwnerNotified: boolean;
  readonly payment: string;
  readonly paid: MoneyDto;
  readonly reason: string | null;
  readonly eventLog: readonly BankResponseEventView[];
}

export interface HandoffRequestOptions {
  readonly orgId?: string;
  readonly signal?: AbortSignal;
}

export interface PaymentOrderHandoffClient {
  listOrders(opts?: HandoffRequestOptions): Promise<readonly PaymentOrderSummary[]>;
  getOrder(orderId: string, opts?: HandoffRequestOptions): Promise<PaymentOrderSummary>;
  pushUnsigned(
    req: PushUnsignedRequest,
    opts?: HandoffRequestOptions,
  ): Promise<PushUnsignedResponse>;
  reconcileStatus(
    req: ReconcileStatusRequest,
    opts?: HandoffRequestOptions,
  ): Promise<ReconcileStatusResponse>;
  cancelBeforeHandoff?(
    orderId: string,
    attemptKey: string,
    reason: string,
    opts?: HandoffRequestOptions,
  ): Promise<PaymentOrderSummary>;
}

export interface HandoffRouteState {
  readonly section: string;
  readonly orderId: string;
  readonly attemptKey: string;
  readonly tab: PaymentOrderTab;
}

export interface HandoffScope {
  readonly orgId: string;
  readonly role: string;
  readonly policyEpoch: number;
  readonly isAssistantActor: boolean;
  readonly allowDraftHandoff: boolean;
}

export interface ExecutionPreviewResult {
  readonly currency: CurrencyCode;
  readonly projectedExecution: MoneyDto;
  readonly overrun: MoneyDto;
  readonly wouldExceed: boolean;
  readonly nextExecutionReserved: MoneyDto;
  readonly requestReservedUnchanged: MoneyDto;
  readonly executedUnchanged: MoneyDto;
}

export interface PaymentOrderHandoffState {
  orgId: string;
  role: string;
  policyEpoch: number;
  activeOrderId: string;
  activeAttemptKey: string;
  lastConfirmedVersion: string;
  activeTab: PaymentOrderTab;
  pendingUnknownOutcome: boolean;
  pendingReason: string;
  pendingErrorCode: string;
  pendingSupportRef: string;
  returnFocusOrderId: string;
  returnFocusAttemptKey: string;
  draftNote: string;
  orders: readonly PaymentOrderSummary[];
  selectedOrder: PaymentOrderSummary | null;
  objectMissing: boolean;
  authDenied: boolean;
  accessRequested: boolean;
  serviceUnavailable: boolean;
  busy: boolean;
  errorCode: string;
  errorMessage: string;
  statusNotice: string;
  lastRecoverySeconds: number | null;
}

export const HANDOFF_ROLLBACK_NOTICE =
  'Передача черновиков в банк временно закрыта (режим возврата). Доступны проверка поручения, история передачи и обращение в банк.';
export const HANDOFF_ASSISTANT_NOTICE =
  'Помощнику передача поручений в банк недоступна. Требуется отдельное решение человека.';
export const HANDOFF_UNKNOWN_NOTICE =
  'Результат передачи неизвестен (обрыв ответа очереди). Отмена и повторная передача закрыты до сверки с банком.';
export const HANDOFF_MANUAL_RECONCILE_NOTICE =
  'Источник статуса банка временно недоступен. Требуется ручная сверка; резерв исполнения удержан, повторная передача закрыта.';
export const HANDOFF_MISSING_ORDER_NOTICE =
  'Запрошенное поручение не найдено в текущей организации. Автоподмена другим объектом запрещена.';
export const HANDOFF_FOREIGN_KEY_NOTICE =
  'Ключ попытки относится к другой организации или не разрешён в текущей области. Переход отклонён.';
export const HANDOFF_AUTH_DENIED_NOTICE =
  'Доступ к передаче поручения запрещён или сессия истекла (403).';

const SAFE_TOKEN_RE = /^[A-Za-z0-9._:-]{1,96}$/;
const FORBIDDEN_URL_PARAMS = new Set([
  'minor',
  'amount',
  'amountMinor',
  'payeeAccount',
  'payeeAccount20',
  'humanProofToken',
  'token',
]);

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null;
}

function asStr(v: unknown, fallback = ''): string {
  return typeof v === 'string' ? v : fallback;
}

function asOptStr(v: unknown): string | null {
  return typeof v === 'string' && v.trim() ? v : null;
}

function asInt(v: unknown, fallback = 0): number {
  if (typeof v === 'number' && Number.isFinite(v)) return Math.trunc(v);
  if (typeof v === 'string' && /^-?\d+$/.test(v.trim())) {
    const n = Number(v.trim());
    if (Number.isFinite(n)) return Math.trunc(n);
  }
  return fallback;
}

function unwrapData(raw: unknown): Record<string, unknown> {
  if (isRecord(raw) && isRecord(raw['data'])) {
    return raw['data'];
  }
  if (isRecord(raw)) return raw;
  throw new TypeError('aifina.bank.invalid_payment_order_payload');
}

function normalizeOutcome(raw: unknown): HandoffOutcome {
  const s = asStr(raw).toUpperCase();
  switch (s) {
    case 'RESERVED_FOR_HANDOFF':
    case 'QUEUED':
    case 'UNKNOWN_OUTCOME':
    case 'ESCALATED_BLOCKING':
    case 'CANCELLED_BEFORE_HANDOFF':
    case 'TERMINAL_REJECTED':
    case 'PARTIALLY_SETTLED':
    case 'SETTLED':
      return s;
    default:
      return 'UNKNOWN_OUTCOME';
  }
}

function normalizeStatusKind(raw: unknown): BankResponseKind {
  const s = asStr(raw).toUpperCase();
  switch (s) {
    case 'NO_RESULT':
    case 'DRAFT_ACCEPTED':
    case 'TERMINAL_REJECTED':
    case 'MANUAL_RECONCILE_REQUIRED':
      return s;
    default:
      return 'NO_RESULT';
  }
}

function normalizePolicy(raw: unknown): ExecutionLimitPolicy {
  const s = asStr(raw).toUpperCase();
  if (s === 'BLOCKING_ESCALATE' || s === 'BLOCKINGESCALATE') {
    return 'BLOCKING_ESCALATE';
  }
  return 'SIGNAL';
}

export function parseBankResponseEvent(raw: unknown): BankResponseEventView {
  if (!isRecord(raw)) {
    throw new TypeError('aifina.bank.invalid_event_log_entry');
  }
  return {
    eventId: asStr(raw['eventId']),
    jobId: asStr(raw['jobId']),
    externalRef: asOptStr(raw['externalRef']),
    attemptKey: asStr(raw['attemptKey']),
    orderId: asStr(raw['orderId']),
    orderVersion: asInt(raw['orderVersion'], 1),
    kind: normalizeStatusKind(raw['kind']),
    reason: asOptStr(raw['reason']),
    observedAtMs: asInt(raw['observedAtMs'], 0),
    ...(raw['staleIgnored'] === true ? { staleIgnored: true } : {}),
    ...(raw['replayed'] === true ? { replayed: true } : {}),
  };
}

export function parseDraftHandoffView(raw: unknown): DraftHandoffView {
  if (!isRecord(raw)) {
    throw new TypeError('aifina.bank.invalid_handoff_view');
  }
  const paid = parseMoneyDto(raw['paid']);
  const logRaw = Array.isArray(raw['eventLog']) ? raw['eventLog'] : [];
  return {
    attemptKey: asStr(raw['attemptKey']),
    intentDigest: asStr(raw['intentDigest']),
    orderId: asStr(raw['orderId']),
    orderVersion: asInt(raw['orderVersion'], 1),
    policyEpoch: asInt(raw['policyEpoch'], 1),
    actorId: asStr(raw['actorId']),
    outcome: normalizeOutcome(raw['outcome']),
    statusKind: normalizeStatusKind(raw['statusKind']),
    jobId: asOptStr(raw['jobId']),
    externalRef: asOptStr(raw['externalRef']),
    payment: asStr(raw['payment'], 'unconfirmed'),
    paid,
    paidMinor: asStr(raw['paidMinor'], paid.minor),
    currency: (asStr(raw['currency'], paid.currency) as CurrencyCode),
    reconcileRequired: raw['reconcileRequired'] === true,
    manualReconcileRequired: raw['manualReconcileRequired'] === true,
    reserveOwnerNotified: raw['reserveOwnerNotified'] === true,
    canCancel: raw['canCancel'] === true,
    canRetryPush: raw['canRetryPush'] === true,
    reason: asOptStr(raw['reason']),
    replacesOrderId: asOptStr(raw['replacesOrderId']),
    supersededBy: asOptStr(raw['supersededBy']),
    eventLog: logRaw.map(parseBankResponseEvent),
  };
}

export function parseBudgetBalancesView(raw: unknown): OrderBudgetBalancesView {
  if (!isRecord(raw)) {
    throw new TypeError('aifina.bank.invalid_budget_balances');
  }
  const debitsRaw = Array.isArray(raw['matchedDebits']) ? raw['matchedDebits'] : [];
  return {
    requestLimit: parseMoneyDto(raw['requestLimit']),
    requestReserved: parseMoneyDto(raw['requestReserved']),
    executionLimit: parseMoneyDto(raw['executionLimit']),
    executionReserved: parseMoneyDto(raw['executionReserved']),
    executed: parseMoneyDto(raw['executed']),
    executionPolicy: normalizePolicy(raw['executionPolicy']),
    orderAmount: parseMoneyDto(raw['orderAmount']),
    overrun: parseMoneyDto(raw['overrun']),
    paid: parseMoneyDto(raw['paid']),
    openAmount: parseMoneyDto(raw['openAmount']),
    matchedDebits: debitsRaw.map(entry => {
      if (!isRecord(entry)) throw new TypeError('aifina.bank.invalid_matched_debit');
      return {
        statementRowId: asStr(entry['statementRowId']),
        amount: parseMoneyDto(entry['amount']),
        status: asStr(entry['status'], 'UNKNOWN'),
        confirmed: entry['confirmed'] === true,
      };
    }),
  };
}

export function parsePaymentOrderResponse(raw: unknown, fallbackOrderId = ''): PaymentOrderSummary {
  const data = unwrapData(raw);
  const form = isRecord(data['form']) ? data['form'] : {};
  const amountRaw = form['amount'] ?? data['amount'];
  const amount = amountRaw ? parseMoneyDto(amountRaw) : parseMoneyDto({ minor: '0', currency: 'RUB' });
  const handoff = data['handoff'] ? parseDraftHandoffView(data['handoff']) : null;
  const budgetBalances = data['budgetBalances']
    ? parseBudgetBalancesView(data['budgetBalances'])
    : null;
  const orderId = asStr(form['orderId'] ?? data['orderId'], fallbackOrderId);
  return {
    orderId,
    number: asStr(form['number'] ?? form['documentNumber'] ?? data['number'], orderId),
    orgId: asStr(data['orgId'] ?? form['orgId']),
    payeeName: asStr(form['payeeName'] ?? data['payeeName'], 'Получатель'),
    payeeAccount20: asStr(form['payeeAccount20'] ?? data['payeeAccount20']),
    orderVersion: asInt(data['orderVersion'] ?? form['orderVersion'], handoff?.orderVersion ?? 1),
    policyEpoch: asInt(data['policyEpoch'], handoff?.policyEpoch ?? 1),
    amount,
    status: asStr(data['status'], 'DRAFT'),
    approved: data['approved'] !== false,
    payeeVerified: data['payeeVerified'] !== false,
    handoff,
    budgetBalances,
  };
}

export function parseReconcileStatusResponse(raw: unknown): ReconcileStatusResponse {
  const data = unwrapData(raw);
  const logRaw = Array.isArray(data['eventLog']) ? data['eventLog'] : [];
  return {
    kind: normalizeStatusKind(data['kind']),
    jobId: asStr(data['jobId']),
    externalRef: asOptStr(data['externalRef']),
    attemptKey: asStr(data['attemptKey']),
    orderVersion: asInt(data['orderVersion'], 1),
    reconcileRequired: data['reconcileRequired'] === true,
    manualReconcileRequired: data['manualReconcileRequired'] === true,
    replayedEvent: data['replayedEvent'] === true,
    ignoredStaleEvent: data['ignoredStaleEvent'] === true,
    reserveReleasedOnce: data['reserveReleasedOnce'] === true,
    reserveOwnerNotified: data['reserveOwnerNotified'] === true,
    payment: asStr(data['payment'], 'unconfirmed'),
    paid: parseMoneyDto(data['paid']),
    reason: asOptStr(data['reason']),
    eventLog: logRaw.map(parseBankResponseEvent),
  };
}

/**
 * Pure BigInt preview matching `aifina-treasury::budget_limits::BudgetLimitPool` (Z134).
 * Zero `number` arithmetic on money.
 */
export function evaluateExecutionLimitPreview(
  balances: OrderBudgetBalancesView,
  orderAmount: MoneyDto,
): ExecutionPreviewResult {
  if (orderAmount.currency !== balances.executionLimit.currency) {
    throw new TypeError(
      `aifina.treasury.budget_currency_mismatch:${orderAmount.currency}!=${balances.executionLimit.currency}`,
    );
  }
  const currency = balances.executionLimit.currency;
  const execLimit = BigInt(balances.executionLimit.minor);
  const execReserved = BigInt(balances.executionReserved.minor);
  const executed = BigInt(balances.executed.minor);
  const amt = BigInt(orderAmount.minor);
  const projected = executed + execReserved + amt;
  const overrun = projected > execLimit ? projected - execLimit : 0n;
  const wouldExceed = overrun > 0n;
  const nextExecReserved =
    wouldExceed && balances.executionPolicy === 'BLOCKING_ESCALATE'
      ? execReserved
      : execReserved + amt;
  return {
    currency,
    projectedExecution: { minor: projected.toString() as MoneyDto['minor'], currency },
    overrun: { minor: overrun.toString() as MoneyDto['minor'], currency },
    wouldExceed,
    nextExecutionReserved: { minor: nextExecReserved.toString() as MoneyDto['minor'], currency },
    requestReservedUnchanged: balances.requestReserved,
    executedUnchanged: balances.executed,
  };
}

/**
 * Sums strictly CONFIRMED debits via BigInt; unconfirmed movements never reduce `openAmount` (Z138).
 */
export function computeConfirmedDebitTotals(
  orderAmount: MoneyDto,
  debits: readonly MatchedDebitView[],
): { paid: MoneyDto; open: MoneyDto; confirmedCount: number; unconfirmedCount: number } {
  const currency = orderAmount.currency;
  let paidBig = 0n;
  let confirmedCount = 0;
  let unconfirmedCount = 0;
  for (const d of debits) {
    if (d.amount.currency !== currency) {
      throw new TypeError(`aifina.treasury.budget_currency_mismatch:${d.amount.currency}!=${currency}`);
    }
    if (d.confirmed && d.status === 'POSTED_SETTLED') {
      paidBig += BigInt(d.amount.minor);
      confirmedCount += 1;
    } else {
      unconfirmedCount += 1;
    }
  }
  const totalBig = BigInt(orderAmount.minor);
  const openBig = totalBig > paidBig ? totalBig - paidBig : 0n;
  return {
    paid: { minor: paidBig.toString() as MoneyDto['minor'], currency },
    open: { minor: openBig.toString() as MoneyDto['minor'], currency },
    confirmedCount,
    unconfirmedCount,
  };
}

export function formatOrderMoney(m: MoneyDto): string {
  return formatMoneyDto(m);
}

export function formatOutcomeLabelRu(outcome: HandoffOutcome): string {
  switch (outcome) {
    case 'RESERVED_FOR_HANDOFF':
      return 'Зарезервировано к передаче';
    case 'QUEUED':
      return 'В очереди банка';
    case 'UNKNOWN_OUTCOME':
      return 'Неизвестный результат';
    case 'ESCALATED_BLOCKING':
      return 'Остановлено лимитом исполнения';
    case 'CANCELLED_BEFORE_HANDOFF':
      return 'Отменено до передачи';
    case 'TERMINAL_REJECTED':
      return 'Окончательный отказ банка';
    case 'PARTIALLY_SETTLED':
      return 'Частично оплачено';
    case 'SETTLED':
      return 'Оплачено';
  }
}

export function formatStatusKindRu(kind: BankResponseKind): string {
  switch (kind) {
    case 'NO_RESULT':
      return 'Нет ответа банка';
    case 'DRAFT_ACCEPTED':
      return 'Черновик принят банком (не оплата)';
    case 'TERMINAL_REJECTED':
      return 'Окончательный отказ банка';
    case 'MANUAL_RECONCILE_REQUIRED':
      return 'Требуется ручная сверка';
  }
}

export function readPaymentOrderHandoffRoute(
  search = typeof window !== 'undefined' ? window.location.search : '',
): HandoffRouteState {
  const params = new URLSearchParams(search);
  const safe = (key: string): string => {
    const val = (params.get(key) ?? '').trim();
    return SAFE_TOKEN_RE.test(val) ? val : '';
  };
  const rawTab = safe('tab');
  const tab: PaymentOrderTab =
    rawTab === 'history' || rawTab === 'debits' ? rawTab : 'order';
  return {
    section: safe('section'),
    orderId: safe('orderId'),
    attemptKey: safe('attemptKey'),
    tab,
  };
}

export function writePaymentOrderHandoffRoute(
  next: Partial<HandoffRouteState>,
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  let changed = false;

  for (const key of FORBIDDEN_URL_PARAMS) {
    if (url.searchParams.has(key)) {
      url.searchParams.delete(key);
      changed = true;
    }
  }

  const sync = (key: string, val: string | undefined) => {
    const clean = val && SAFE_TOKEN_RE.test(val.trim()) ? val.trim() : '';
    const prev = url.searchParams.get(key) ?? '';
    if (clean !== prev) {
      if (clean) url.searchParams.set(key, clean);
      else url.searchParams.delete(key);
      changed = true;
    }
  };

  if ('section' in next) sync('section', next.section);
  if ('orderId' in next) sync('orderId', next.orderId);
  if ('attemptKey' in next) sync('attemptKey', next.attemptKey);
  if ('tab' in next) sync('tab', next.tab === 'order' ? '' : next.tab);

  if (changed) {
    const target = `${url.pathname}${url.search}${url.hash}`;
    const state = {
      ...(typeof window.history.state === 'object' && window.history.state !== null
        ? (window.history.state as Record<string, unknown>)
        : {}),
      afHandoffOrderId: url.searchParams.get('orderId') ?? '',
      afHandoffAttemptKey: url.searchParams.get('attemptKey') ?? '',
      afHandoffTab: url.searchParams.get('tab') ?? 'order',
    };
    if (mode === 'push') window.history.pushState(state, '', target);
    else window.history.replaceState(state, '', target);
  }
}

export function isHandoffAuthError(err: unknown): boolean {
  if (err instanceof HttpProblem) {
    return err.status === 401 || err.status === 403 || err.code.startsWith('aifina.auth.');
  }
  return false;
}

export function isHandoffUncertainError(err: unknown): boolean {
  if (err instanceof DOMException && err.name === 'AbortError') return true;
  if (err instanceof TypeError) return true;
  if (err instanceof HttpProblem) {
    if (err.code === 'aifina.bank.queue_response_dropped') return true;
    if (err.code === 'aifina.treasury.handoff_outcome_unknown') return true;
    return (
      err.status === 0 ||
      err.status === 408 ||
      err.status === 502 ||
      err.status === 503 ||
      err.status === 504
    );
  }
  return false;
}

function buildHeaders(
  opts: HandoffRequestOptions | undefined,
  extra?: Record<string, string>,
): Record<string, string> {
  const headers: Record<string, string> = {
    'AiFina-Version': '2026-10-01',
    ...(extra ?? {}),
  };
  if (opts?.orgId) headers['X-Org-Id'] = opts.orgId;
  return headers;
}

/**
 * Live HTTP adapter matching:
 * - `GET /api/v1/bank/payment-orders/{orderId}` (`crates/aifina-api/src/routes/bank_payment_orders.rs`)
 * - `POST /api/v1/bank/payment-orders/{orderId}/push-unsigned` (`crates/aifina-api/src/router/payments.rs`)
 * - `POST /api/v1/bank/payment-orders/{orderId}/reconcile-status` (`crates/aifina-api/src/routes/bank_payment_orders.rs`)
 * - `GET /api/v1/treasury/bdds-limits` (probe for access/availability when no custom ordersLoader is provided)
 */
export function createHttpPaymentOrderHandoffClient(
  baseUrl = '',
  ordersLoader?: (opts?: HandoffRequestOptions) => Promise<readonly PaymentOrderSummary[]>,
): PaymentOrderHandoffClient {
  const url = (path: string) => `${baseUrl.replace(/\/$/, '')}${path}`;

  return {
    async listOrders(opts) {
      if (ordersLoader) return ordersLoader(opts);
      const init: RequestInit = {
        method: 'GET',
        headers: buildHeaders(opts),
        credentials: 'same-origin',
      };
      if (opts?.signal) init.signal = opts.signal;
      const response = await bff.request(url('/api/v1/treasury/bdds-limits'), init);
      if (!isJsonContentType(response.headers.get('content-type'))) {
        throw HttpProblem.unexpectedContentType(response.status, readRequestId(response));
      }
      await response.text();
      return [];
    },

    async getOrder(orderId, opts) {
      const init: RequestInit = {
        method: 'GET',
        headers: buildHeaders(opts),
        credentials: 'same-origin',
      };
      if (opts?.signal) init.signal = opts.signal;
      const response = await bff.request(
        url(`/api/v1/bank/payment-orders/${encodeURIComponent(orderId)}`),
        init,
      );
      if (!isJsonContentType(response.headers.get('content-type'))) {
        throw HttpProblem.unexpectedContentType(response.status, readRequestId(response));
      }
      return parsePaymentOrderResponse(parseWireJson(await response.text()), orderId);
    },

    async pushUnsigned(req, opts) {
      const init: RequestInit = {
        method: 'POST',
        headers: buildHeaders(opts, {
          'Content-Type': 'application/json',
          'Idempotency-Key': req.idempotencyKey,
        }),
        body: canonicalBody({
          humanProofToken: req.humanProofToken,
          orderVersion: req.orderVersion,
        }),
        credentials: 'same-origin',
      };
      if (opts?.signal) init.signal = opts.signal;
      const response = await bff.request(
        url(`/api/v1/bank/payment-orders/${encodeURIComponent(req.orderId)}/push-unsigned`),
        init,
      );
      if (!isJsonContentType(response.headers.get('content-type'))) {
        throw HttpProblem.unexpectedContentType(response.status, readRequestId(response));
      }
      const data = unwrapData(parseWireJson(await response.text()));
      return {
        aggregateId: asStr(data['aggregateId'], req.orderId),
        jobId: asStr(data['jobId'], req.orderId),
        status: asStr(data['status'], 'QUEUED'),
        payment: asStr(data['payment'], 'unconfirmed'),
      };
    },

    async reconcileStatus(req, opts) {
      const init: RequestInit = {
        method: 'POST',
        headers: buildHeaders(opts, {
          'Content-Type': 'application/json',
          'Idempotency-Key': req.idempotencyKey,
        }),
        body: canonicalBody({
          jobId: req.jobId,
          attemptKey: req.attemptKey,
          orderVersion: req.orderVersion,
          poll: req.poll,
        }),
        credentials: 'same-origin',
      };
      if (opts?.signal) init.signal = opts.signal;
      const response = await bff.request(
        url(`/api/v1/bank/payment-orders/${encodeURIComponent(req.orderId)}/reconcile-status`),
        init,
      );
      if (!isJsonContentType(response.headers.get('content-type'))) {
        throw HttpProblem.unexpectedContentType(response.status, readRequestId(response));
      }
      return parseReconcileStatusResponse(parseWireJson(await response.text()));
    },
  };
}

export const httpPaymentOrderHandoffClient: PaymentOrderHandoffClient =
  createHttpPaymentOrderHandoffClient();

export interface PaymentOrderHandoffControllerOptions {
  readonly getClient: () => PaymentOrderHandoffClient;
  readonly nowMs?: () => number;
  readonly onChange?: (state: PaymentOrderHandoffState) => void;
}

export function createInitialHandoffState(
  orgId = '',
  role = '',
  policyEpoch = 0,
): PaymentOrderHandoffState {
  return {
    orgId,
    role,
    policyEpoch,
    activeOrderId: '',
    activeAttemptKey: '',
    lastConfirmedVersion: '',
    activeTab: 'order',
    pendingUnknownOutcome: false,
    pendingReason: '',
    pendingErrorCode: '',
    pendingSupportRef: '',
    returnFocusOrderId: '',
    returnFocusAttemptKey: '',
    draftNote: '',
    orders: [],
    selectedOrder: null,
    objectMissing: false,
    authDenied: false,
    accessRequested: false,
    serviceUnavailable: false,
    busy: false,
    errorCode: '',
    errorMessage: '',
    statusNotice: '',
    lastRecoverySeconds: null,
  };
}

/**
 * Stateful headless controller kept OUTSIDE mounted Vue panels so
 * `pendingUnknownOutcome`, `activeAttemptKey`, `draftNote`, and
 * `returnFocusAttemptKey` survive panel close, layout resize, and unmount.
 */
export function createPaymentOrderHandoffController(
  opts: PaymentOrderHandoffControllerOptions,
) {
  const nowMs = opts.nowMs ?? (() => Date.now());
  const state: PaymentOrderHandoffState = createInitialHandoffState();
  let reqSeq = 0;
  let disconnectStartedAtMs: number | null = null;
  let activeAbort: AbortController | null = null;

  function emit(): void {
    opts.onChange?.({ ...state });
  }

  function clearErrors(): void {
    state.errorCode = '';
    state.errorMessage = '';
    state.serviceUnavailable = false;
    state.objectMissing = false;
    state.statusNotice = '';
  }

  function isSameContext(seq: number, orgId: string, role: string, epoch: number): boolean {
    return (
      seq === reqSeq &&
      state.orgId === orgId &&
      state.role === role &&
      state.policyEpoch === epoch
    );
  }

  function makeReqOpts(signal?: AbortSignal): HandoffRequestOptions {
    return {
      ...(state.orgId ? { orgId: state.orgId } : {}),
      ...(signal ? { signal } : {}),
    };
  }

  function bindContext(orgId: string, role: string, policyEpoch = 0): boolean {
    const orgChanged = Boolean(state.orgId && orgId !== state.orgId);
    const roleChanged = Boolean(state.role && role !== state.role);
    const epochChanged =
      state.policyEpoch > 0 && policyEpoch > 0 && state.policyEpoch !== policyEpoch;
    if (orgChanged || roleChanged || epochChanged) {
      reset(true);
      state.orgId = orgId;
      state.role = role;
      state.policyEpoch = policyEpoch;
      emit();
      return true;
    }
    state.orgId = orgId;
    state.role = role;
    if (policyEpoch > 0) state.policyEpoch = policyEpoch;
    return false;
  }

  function reset(clearOrgState = false): void {
    reqSeq += 1;
    activeAbort?.abort();
    activeAbort = null;
    state.busy = false;
    clearErrors();
    state.authDenied = false;
    state.accessRequested = false;
    if (clearOrgState) {
      state.activeOrderId = '';
      state.activeAttemptKey = '';
      state.lastConfirmedVersion = '';
      state.activeTab = 'order';
      state.pendingUnknownOutcome = false;
      state.pendingReason = '';
      state.pendingErrorCode = '';
      state.pendingSupportRef = '';
      state.returnFocusOrderId = '';
      state.returnFocusAttemptKey = '';
      state.draftNote = '';
      state.orders = [];
      state.selectedOrder = null;
      state.lastRecoverySeconds = null;
      disconnectStartedAtMs = null;
    }
    emit();
  }

  function applyOrderSnapshot(order: PaymentOrderSummary): void {
    if (state.orgId && order.orgId && order.orgId !== state.orgId) {
      state.selectedOrder = null;
      state.orders = [];
      state.authDenied = true;
      state.errorCode = 'aifina.auth.foreign_org';
      state.errorMessage = HANDOFF_FOREIGN_KEY_NOTICE;
      state.returnFocusAttemptKey = '';
      return;
    }
    state.selectedOrder = order;
    state.activeOrderId = order.orderId;
    state.orders = state.orders.some(o => o.orderId === order.orderId)
      ? state.orders.map(o => (o.orderId === order.orderId ? order : o))
      : [...state.orders, order];
    state.lastConfirmedVersion = `${order.orderId}@v${order.orderVersion}`;
    if (order.handoff) {
      if (order.handoff.attemptKey) {
        state.activeAttemptKey = order.handoff.attemptKey;
      }
      const locked =
        order.handoff.outcome === 'UNKNOWN_OUTCOME' ||
        order.handoff.manualReconcileRequired;
      state.pendingUnknownOutcome = locked;
      if (locked) {
        state.pendingReason = order.handoff.reason ?? HANDOFF_UNKNOWN_NOTICE;
      } else {
        state.pendingReason = '';
        state.pendingErrorCode = '';
        state.pendingSupportRef = '';
        if (disconnectStartedAtMs !== null) {
          state.lastRecoverySeconds = Number(
            Math.max(0, (nowMs() - disconnectStartedAtMs) / 1000).toFixed(6),
          );
          disconnectStartedAtMs = null;
        }
      }
    }
  }

  function handleReadFailure(err: unknown): void {
    if (isHandoffAuthError(err)) {
      state.authDenied = true;
      state.selectedOrder = null;
      state.orders = [];
      state.errorCode = err instanceof HttpProblem ? err.code || `HTTP_${err.status}` : 'HTTP_403';
      state.errorMessage = HANDOFF_AUTH_DENIED_NOTICE;
      state.pendingSupportRef = err instanceof HttpProblem ? err.requestId : '';
      return;
    }
    if (err instanceof HttpProblem && err.status === 404) {
      state.objectMissing = true;
      state.selectedOrder = null;
      state.errorCode = err.code || 'aifina.bank.payment_order_missing';
      state.errorMessage = HANDOFF_MISSING_ORDER_NOTICE;
      return;
    }
    if (err instanceof HttpProblem && (err.status === 503 || err.status === 502 || err.status === 504)) {
      state.serviceUnavailable = true;
      state.errorCode = err.code || `HTTP_${err.status}`;
      state.errorMessage = err.message || 'Сервис временно недоступен. Попробуйте повторить чтение.';
      state.pendingSupportRef = err.requestId;
      return;
    }
    state.errorCode = err instanceof HttpProblem ? err.code || `HTTP_${err.status}` : 'NETWORK_ERROR';
    state.errorMessage = err instanceof Error ? err.message : 'Не удалось загрузить поручение.';
  }

  async function openSection(
    sectionName: string,
    route?: Partial<HandoffRouteState>,
    pushRoute = false,
  ): Promise<void> {
    activeAbort?.abort();
    const abort = new AbortController();
    activeAbort = abort;
    const seq = ++reqSeq;
    const orgId = state.orgId;
    const role = state.role;
    const epoch = state.policyEpoch;

    state.busy = true;
    state.authDenied = false;
    state.accessRequested = false;
    clearErrors();
    if (route?.tab) state.activeTab = route.tab;

    const targetOrderId = route?.orderId || state.activeOrderId;
    const targetAttemptKey = route?.attemptKey || state.activeAttemptKey;

    writePaymentOrderHandoffRoute(
      {
        section: sectionName,
        ...(targetOrderId ? { orderId: targetOrderId } : {}),
        ...(targetAttemptKey ? { attemptKey: targetAttemptKey } : {}),
        tab: state.activeTab,
      },
      pushRoute ? 'push' : 'replace',
    );
    emit();

    try {
      const client = opts.getClient();
      const list = await client.listOrders(makeReqOpts(abort.signal));
      if (!isSameContext(seq, orgId, role, epoch)) return;
      const scopedList = orgId
        ? list.filter(o => !o.orgId || o.orgId === orgId)
        : list;
      state.orders = scopedList;

      if (targetOrderId) {
        const existsInList = scopedList.some(o => o.orderId === targetOrderId);
        if (scopedList.length > 0 && !existsInList) {
          // Never auto-substitute another order when the requested target disappeared.
          state.selectedOrder = null;
          state.objectMissing = true;
          state.returnFocusAttemptKey = '';
          state.errorCode = 'aifina.bank.payment_order_missing';
          state.errorMessage = HANDOFF_MISSING_ORDER_NOTICE;
          return;
        }
        try {
          const order = await client.getOrder(targetOrderId, makeReqOpts(abort.signal));
          if (!isSameContext(seq, orgId, role, epoch)) return;
          if (order.orgId && orgId && order.orgId !== orgId) {
            state.selectedOrder = null;
            state.orders = [];
            state.authDenied = true;
            state.errorCode = 'aifina.auth.foreign_org';
            state.errorMessage = HANDOFF_FOREIGN_KEY_NOTICE;
            state.returnFocusAttemptKey = '';
            return;
          }
          if (
            targetAttemptKey &&
            order.handoff?.attemptKey &&
            order.handoff.attemptKey !== targetAttemptKey
          ) {
            state.statusNotice = `Ключ попытки ${targetAttemptKey} не совпадает с активной попыткой ${order.handoff.attemptKey}.`;
          } else if (targetAttemptKey) {
            state.returnFocusAttemptKey = targetAttemptKey;
            state.activeAttemptKey = targetAttemptKey;
          }
          applyOrderSnapshot(order);
        } catch (err) {
          if (!isSameContext(seq, orgId, role, epoch)) return;
          handleReadFailure(err);
        }
      } else if (scopedList.length === 1 && scopedList[0] && !state.selectedOrder) {
        applyOrderSnapshot(scopedList[0]);
      } else if (state.selectedOrder && !scopedList.some(o => o.orderId === state.selectedOrder?.orderId)) {
        // Previously selected object vanished from list — never auto-substitute.
        if (scopedList.length > 0) {
          state.selectedOrder = null;
          state.objectMissing = true;
          state.errorCode = 'aifina.bank.payment_order_missing';
          state.errorMessage = HANDOFF_MISSING_ORDER_NOTICE;
        }
      }
    } catch (err) {
      if (!isSameContext(seq, orgId, role, epoch)) return;
      handleReadFailure(err);
    } finally {
      if (seq === reqSeq) state.busy = false;
      emit();
    }
  }

  async function selectOrder(orderId: string, pushRoute = true): Promise<void> {
    const cleanId = orderId.trim();
    if (!cleanId) return;
    activeAbort?.abort();
    const abort = new AbortController();
    activeAbort = abort;
    const seq = ++reqSeq;
    const orgId = state.orgId;
    const role = state.role;
    const epoch = state.policyEpoch;
    state.busy = true;
    state.returnFocusOrderId = cleanId;
    clearErrors();
    emit();

    try {
      const order = await opts.getClient().getOrder(cleanId, makeReqOpts(abort.signal));
      if (!isSameContext(seq, orgId, role, epoch)) return;
      applyOrderSnapshot(order);
      writePaymentOrderHandoffRoute(
        {
          orderId: order.orderId,
          ...(order.handoff?.attemptKey ? { attemptKey: order.handoff.attemptKey } : {}),
          tab: state.activeTab,
        },
        pushRoute ? 'push' : 'replace',
      );
    } catch (err) {
      if (!isSameContext(seq, orgId, role, epoch)) return;
      handleReadFailure(err);
    } finally {
      if (seq === reqSeq) state.busy = false;
      emit();
    }
  }

  function setTab(tab: PaymentOrderTab, pushRoute = false): void {
    state.activeTab = tab;
    writePaymentOrderHandoffRoute(
      {
        ...(state.activeOrderId ? { orderId: state.activeOrderId } : {}),
        ...(state.activeAttemptKey ? { attemptKey: state.activeAttemptKey } : {}),
        tab,
      },
      pushRoute ? 'push' : 'replace',
    );
    emit();
  }

  function setDraftNote(note: string): void {
    state.draftNote = note;
    emit();
  }

  function clearSelectionForNarrowBack(): string {
    const focusId = state.returnFocusOrderId || state.activeOrderId;
    state.selectedOrder = null;
    state.objectMissing = false;
    state.returnFocusOrderId = focusId;
    emit();
    return focusId;
  }

  function requestAccess(): void {
    state.accessRequested = true;
    emit();
  }

  function canPushDraft(scope: { isAssistantActor: boolean; allowDraftHandoff: boolean }): boolean {
    if (scope.isAssistantActor || !scope.allowDraftHandoff) return false;
    if (state.authDenied || state.objectMissing || state.busy) return false;
    if (state.pendingUnknownOutcome) return false;
    const order = state.selectedOrder;
    if (!order || !order.approved || !order.payeeVerified) return false;
    const outcome = order.handoff?.outcome;
    if (
      outcome === 'UNKNOWN_OUTCOME' ||
      outcome === 'QUEUED' ||
      outcome === 'ESCALATED_BLOCKING' ||
      outcome === 'SETTLED' ||
      outcome === 'PARTIALLY_SETTLED'
    ) {
      return false;
    }
    return true;
  }

  function canCancelHandoff(): boolean {
    if (state.authDenied || state.busy || state.pendingUnknownOutcome) return false;
    const order = state.selectedOrder;
    if (!order?.handoff) return false;
    if (
      order.handoff.outcome === 'UNKNOWN_OUTCOME' ||
      order.handoff.outcome === 'QUEUED' ||
      order.handoff.manualReconcileRequired
    ) {
      return false;
    }
    return order.handoff.canCancel;
  }

  async function pushDraft(input: {
    attemptKey: string;
    humanProofToken: string;
    isAssistantActor: boolean;
    allowDraftHandoff: boolean;
  }): Promise<boolean> {
    if (input.isAssistantActor) {
      state.errorCode = 'aifina.auth.ai_execution_forbidden';
      state.errorMessage = HANDOFF_ASSISTANT_NOTICE;
      emit();
      return false;
    }
    if (!input.allowDraftHandoff) {
      state.errorCode = 'aifina.bank.handoff_disabled';
      state.errorMessage = HANDOFF_ROLLBACK_NOTICE;
      emit();
      return false;
    }
    if (state.pendingUnknownOutcome) {
      state.errorCode = 'aifina.treasury.handoff_outcome_unknown';
      state.errorMessage = HANDOFF_UNKNOWN_NOTICE;
      emit();
      return false;
    }
    const order = state.selectedOrder;
    if (!order) {
      state.errorCode = 'aifina.bank.payment_order_missing';
      state.errorMessage = HANDOFF_MISSING_ORDER_NOTICE;
      emit();
      return false;
    }
    const seq = ++reqSeq;
    const orgId = state.orgId;
    const role = state.role;
    const epoch = state.policyEpoch;
    const attemptKey = input.attemptKey.trim();
    state.busy = true;
    state.activeAttemptKey = attemptKey;
    clearErrors();
    emit();

    try {
      const ack = await opts.getClient().pushUnsigned(
        {
          orderId: order.orderId,
          humanProofToken: input.humanProofToken,
          orderVersion: order.orderVersion,
          idempotencyKey: attemptKey,
        },
        makeReqOpts(),
      );
      if (!isSameContext(seq, orgId, role, epoch)) return false;
      state.statusNotice = `Поставлено задание ${ack.jobId} (оплата не подтверждена).`;
      writePaymentOrderHandoffRoute(
        { orderId: order.orderId, attemptKey, tab: 'history' },
        'push',
      );
      const refreshed = await opts.getClient().getOrder(order.orderId, makeReqOpts());
      if (!isSameContext(seq, orgId, role, epoch)) return false;
      applyOrderSnapshot(refreshed);
      return true;
    } catch (err) {
      if (!isSameContext(seq, orgId, role, epoch)) return false;
      if (isHandoffAuthError(err)) {
        state.authDenied = true;
        state.selectedOrder = null;
        state.orders = [];
        state.errorCode = err instanceof HttpProblem ? err.code || `HTTP_${err.status}` : 'HTTP_403';
        state.errorMessage = HANDOFF_AUTH_DENIED_NOTICE;
        return false;
      }
      if (isHandoffUncertainError(err)) {
        disconnectStartedAtMs = nowMs();
        state.pendingUnknownOutcome = true;
        state.pendingErrorCode =
          err instanceof HttpProblem ? err.code || `HTTP_${err.status}` : 'NETWORK_ERROR';
        state.pendingSupportRef = err instanceof HttpProblem ? err.requestId : '';
        state.pendingReason = HANDOFF_UNKNOWN_NOTICE;
        state.errorCode = state.pendingErrorCode;
        state.errorMessage = HANDOFF_UNKNOWN_NOTICE;
        state.serviceUnavailable = err instanceof HttpProblem && err.status === 503;
        writePaymentOrderHandoffRoute(
          { orderId: order.orderId, attemptKey, tab: 'history' },
          'replace',
        );
        return false;
      }
      state.errorCode = err instanceof HttpProblem ? err.code || `HTTP_${err.status}` : 'HANDOFF_ERROR';
      state.errorMessage = err instanceof Error ? err.message : 'Передача поручения отклонена.';
      return false;
    } finally {
      if (seq === reqSeq) state.busy = false;
      emit();
    }
  }

  async function reconcileStatus(input: {
    poll: BankStatusPollPayload;
    idempotencyKey?: string;
  }): Promise<ReconcileStatusResponse | null> {
    const order = state.selectedOrder;
    const jobId = order?.handoff?.jobId || order?.orderId || '';
    const attemptKey = order?.handoff?.attemptKey || state.activeAttemptKey;
    if (!order || !jobId || !attemptKey) {
      state.errorCode = 'aifina.treasury.handoff_not_found';
      state.errorMessage = 'Нет активной попытки для сверки статуса.';
      emit();
      return null;
    }
    const seq = ++reqSeq;
    const orgId = state.orgId;
    const role = state.role;
    const epoch = state.policyEpoch;
    const startedMs = disconnectStartedAtMs ?? nowMs();
    state.busy = true;
    clearErrors();
    emit();

    try {
      const res = await opts.getClient().reconcileStatus(
        {
          orderId: order.orderId,
          jobId,
          attemptKey,
          orderVersion: order.orderVersion,
          idempotencyKey: input.idempotencyKey ?? `rec-${attemptKey}-${Date.now()}`,
          poll: input.poll,
        },
        makeReqOpts(),
      );
      if (!isSameContext(seq, orgId, role, epoch)) return null;

      if (res.ignoredStaleEvent) {
        state.statusNotice = 'Устаревшее или чужое событие банка проигнорировано; состояние не изменено.';
      } else if (res.manualReconcileRequired) {
        state.pendingUnknownOutcome = true;
        state.pendingReason = res.reason ?? HANDOFF_MANUAL_RECONCILE_NOTICE;
        state.statusNotice = HANDOFF_MANUAL_RECONCILE_NOTICE;
      } else if (res.kind === 'TERMINAL_REJECTED') {
        state.pendingUnknownOutcome = false;
        state.pendingReason = '';
        state.pendingErrorCode = '';
        state.lastRecoverySeconds = Number(
          Math.max(0, (nowMs() - startedMs) / 1000).toFixed(6),
        );
        disconnectStartedAtMs = null;
        state.statusNotice = res.reserveReleasedOnce
          ? `Окончательный отказ банка (${res.reason ?? 'без кода'}). Резерв исполнения освобождён однократно; владелец резерва уведомлён.`
          : `Окончательный отказ банка (${res.reason ?? 'без кода'}). Повторное событие без новых эффектов.`;
      } else if (res.kind === 'DRAFT_ACCEPTED') {
        state.pendingUnknownOutcome = false;
        state.pendingReason = '';
        state.lastRecoverySeconds = Number(
          Math.max(0, (nowMs() - startedMs) / 1000).toFixed(6),
        );
        disconnectStartedAtMs = null;
        state.statusNotice = 'Черновик принят банком. Оплата не подтверждена (оплачено: 0,00 RUB до дебета).';
      }

      const refreshed = await opts.getClient().getOrder(order.orderId, makeReqOpts());
      if (!isSameContext(seq, orgId, role, epoch)) return null;
      applyOrderSnapshot(refreshed);
      return res;
    } catch (err) {
      if (!isSameContext(seq, orgId, role, epoch)) return null;
      handleReadFailure(err);
      return null;
    } finally {
      if (seq === reqSeq) state.busy = false;
      emit();
    }
  }

  async function cancelAttempt(reason: string): Promise<boolean> {
    if (!canCancelHandoff()) {
      state.errorCode = 'aifina.treasury.handoff_outcome_unknown';
      state.errorMessage = HANDOFF_UNKNOWN_NOTICE;
      emit();
      return false;
    }
    const order = state.selectedOrder;
    const cancelFn = opts.getClient().cancelBeforeHandoff;
    if (!order || !order.handoff || !cancelFn) {
      state.errorCode = 'aifina.treasury.handoff_cancel_unavailable';
      state.errorMessage = 'Отмена недоступна после постановки в очередь банка.';
      emit();
      return false;
    }
    const seq = ++reqSeq;
    const orgId = state.orgId;
    const role = state.role;
    const epoch = state.policyEpoch;
    state.busy = true;
    clearErrors();
    emit();
    try {
      const updated = await cancelFn(order.orderId, order.handoff.attemptKey, reason, makeReqOpts());
      if (!isSameContext(seq, orgId, role, epoch)) return false;
      applyOrderSnapshot(updated);
      return true;
    } catch (err) {
      if (!isSameContext(seq, orgId, role, epoch)) return false;
      handleReadFailure(err);
      return false;
    } finally {
      if (seq === reqSeq) state.busy = false;
      emit();
    }
  }

  return {
    state,
    bindContext,
    reset,
    openSection,
    selectOrder,
    setTab,
    setDraftNote,
    clearSelectionForNarrowBack,
    requestAccess,
    canPushDraft,
    canCancelHandoff,
    pushDraft,
    reconcileStatus,
    cancelAttempt,
  };
}

export type PaymentOrderHandoffController = ReturnType<
  typeof createPaymentOrderHandoffController
>;
