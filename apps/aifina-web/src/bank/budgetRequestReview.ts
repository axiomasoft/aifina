import { ref, shallowRef, type Ref, type ShallowRef } from 'vue';
import { type CurrencyCode, type MoneyDto } from '../transport/apiClient';
import { formatCashMoney } from '../cockpit/cashDaySnapshot';

export type LimitPolicy = 'SIGNAL' | 'BLOCKING_ESCALATE';

export type RequestReviewState =
  | 'WITHIN_LIMIT'
  | 'SIGNALLED'
  | 'ESCALATED_CFO'
  | 'REJECTED_WITH_REASON'
  | 'BEC_HOLD'
  | 'RE_REVIEW_APPROVED'
  | 'CANCELLED_FOR_REPLACEMENT';

export type HoldReason = 'NONE' | 'BUDGET_LIMIT_EXCEEDED' | 'BEC_ACCOUNT_QUARANTINED';

export interface BudgetLineSnapshot {
  readonly limitId: string;
  readonly revisionNo: number;
  readonly currency: CurrencyCode;
  readonly limit: MoneyDto;
  readonly reserved: MoneyDto;
  readonly consumed: MoneyDto;
  readonly policy: LimitPolicy;
}

export interface LimitPreviewResult {
  readonly currency: CurrencyCode;
  readonly availableBefore: MoneyDto;
  readonly overrun: MoneyDto;
  readonly projectedReserved: MoneyDto;
  readonly wouldExceed: boolean;
  readonly consequence: string;
}

export interface PaymentRequestReviewItem {
  readonly requestId: string;
  readonly orgId: string;
  readonly attemptKey: string;
  readonly intentDigest: string;
  readonly initiatorId: string;
  readonly payeeId: string;
  readonly payeeName: string;
  readonly payeeAccount: string;
  readonly payeeVerified: boolean;
  readonly becQuarantineHold: boolean;
  readonly amount: MoneyDto;
  readonly limitId: string;
  readonly budgetRevisionNo: number;
  readonly policy: LimitPolicy;
  readonly state: RequestReviewState;
  readonly holdReason: HoldReason;
  readonly overrun: MoneyDto;
  readonly nextApproverRole: string | null;
  readonly approverContact: string;
  readonly decisionReason: string | null;
  readonly warningCode: string | null;
  readonly localOrderId: string | null;
  readonly transmittedToBank: boolean;
  readonly debitedMinor: string;
  readonly approvalId: string | null;
  readonly invalidatedApprovalId: string | null;
  readonly replacedByRequestId: string | null;
  readonly linkedPreviousRequestId: string | null;
  readonly revision: number;
  readonly policyEpoch: number;
}

export interface ReviewHistoryEntry {
  readonly attemptKey: string;
  readonly requestId: string;
  readonly action: 'initial_check' | 'approve' | 'reject' | 're_review' | 'cancel_replace';
  readonly state: RequestReviewState;
  readonly holdReason: HoldReason;
  readonly actorId: string;
  readonly actorRole: string;
  readonly budgetRevisionNo: number;
  readonly reason: string | null;
  readonly policyEpoch: number;
}

export interface ReplacementComparison {
  readonly sourceRequestId: string;
  readonly newRequestId: string;
  readonly oldAmount: MoneyDto;
  readonly newAmount: MoneyDto;
  readonly oldPayeeAccount: string;
  readonly newPayeeAccount: string;
  readonly invalidatedApprovalId: string;
  readonly releasedAmount: MoneyDto;
  readonly requiresNewApproval: boolean;
  readonly becHeld: boolean;
}

export interface ReviewScope {
  readonly orgId: string;
  readonly actorId: string;
  readonly roleId: string;
  readonly canRead: boolean;
  readonly canApprove: boolean;
  readonly policyEpoch: number;
}

export interface ReviewProblem {
  readonly status: number;
  readonly code: string;
  readonly message: string;
  readonly retryable: boolean;
  readonly supportRef?: string;
}

export interface ReviewPendingOutcome {
  readonly attemptKey: string;
  readonly requestId: string;
  readonly orgId: string;
  readonly policyEpoch: number;
  readonly startedAtMs: number;
  readonly supportRef: string;
  readonly message: string;
}

export interface ReviewRouteState {
  readonly requestId: string;
  readonly attemptKey: string;
  readonly limitId: string;
}

export interface BudgetReviewTransportPort {
  listQueue(scope: ReviewScope): Promise<{
    queue: readonly PaymentRequestReviewItem[];
    history: readonly ReviewHistoryEntry[];
    budget: BudgetLineSnapshot;
    replacements: readonly ReplacementComparison[];
  }>;
  approveRequest(
    scope: ReviewScope,
    input: {
      requestId: string;
      attemptKey: string;
      intentDigest: string;
      expectedBudgetRevisionNo: number;
      amount: MoneyDto;
      payeeAccount: string;
      reason?: string;
    },
  ): Promise<{
    item: PaymentRequestReviewItem;
    budget: BudgetLineSnapshot;
    historyEntry: ReviewHistoryEntry;
  }>;
  reReviewRequest?(
    scope: ReviewScope,
    input: {
      requestId: string;
      attemptKey: string;
      intentDigest: string;
      expectedBudgetRevisionNo: number;
      amount: MoneyDto;
      payeeAccount: string;
      reason?: string;
    },
  ): Promise<{
    item: PaymentRequestReviewItem;
    budget: BudgetLineSnapshot;
    historyEntry: ReviewHistoryEntry;
  }>;
  rejectRequest(
    scope: ReviewScope,
    input: {
      requestId: string;
      attemptKey: string;
      reason: string;
    },
  ): Promise<{
    item: PaymentRequestReviewItem;
    budget: BudgetLineSnapshot;
    historyEntry: ReviewHistoryEntry;
  }>;
  recoverByAttemptKey(
    scope: ReviewScope,
    attemptKey: string,
  ): Promise<{
    item: PaymentRequestReviewItem | null;
    budget: BudgetLineSnapshot;
    history: readonly ReviewHistoryEntry[];
  }>;
  replaceRequest(
    scope: ReviewScope,
    input: {
      sourceRequestId: string;
      attemptKey: string;
      newAmount: MoneyDto;
      newPayeeAccount: string;
      newPayeeId: string;
      payeeVerified: boolean;
      reason: string;
    },
  ): Promise<{
    replacement: PaymentRequestReviewItem;
    comparison: ReplacementComparison;
    budget: BudgetLineSnapshot;
    historyEntry: ReviewHistoryEntry;
  }>;
}

export type ReviewPhase =
  | 'idle'
  | 'loading'
  | 'ready'
  | 'submitting'
  | 'unknown_outcome'
  | 'denied'
  | 'conflict'
  | 'vanished'
  | 'error';

const FORBIDDEN_REVIEW_URL_PARAMS = new Set([
  'minor',
  'amount',
  'amountMinor',
  'limitMinor',
  'reservedMinor',
  'overrunMinor',
  'payeeAccount',
]);

const SAFE_TOKEN_RE = /^[A-Za-z0-9._:-]{1,96}$/;

function isReviewProblem(err: unknown): err is ReviewProblem {
  return (
    typeof err === 'object' &&
    err !== null &&
    'status' in err &&
    'code' in err &&
    'message' in err
  );
}

/**
 * Pure BigInt preview matching `crates/aifina-treasury/src/bdds_guard.rs::available_and_overrun`.
 */
export function evaluateLimitPreview(
  budget: BudgetLineSnapshot,
  amount: MoneyDto,
): LimitPreviewResult {
  if (amount.currency !== budget.currency) {
    throw new TypeError(
      `aifina.treasury.budget_currency_mismatch:${amount.currency}!=${budget.currency}`,
    );
  }
  const amt = BigInt(amount.minor);
  if (amt <= 0n) {
    throw new TypeError('aifina.validation.invalid_payload:positive_amount_required');
  }
  const limit = BigInt(budget.limit.minor);
  const reserved = BigInt(budget.reserved.minor);
  const consumed = BigInt(budget.consumed.minor);
  const used = reserved + consumed;
  const available = limit > used ? limit - used : 0n;
  const projected = used + amt;
  const overrun = projected > limit ? projected - limit : 0n;
  const wouldExceed = overrun > 0n;
  const projectedReserved = wouldExceed && budget.policy === 'BLOCKING_ESCALATE' ? reserved : reserved + amt;

  const consequence = !wouldExceed
    ? 'В пределах лимита: резерв увеличится, локальный черновик создаётся без передачи в банк.'
    : budget.policy === 'SIGNAL'
      ? `Превышение ${formatCashMoney({ minor: overrun.toString() as MoneyDto['minor'], currency: budget.currency })} (Signal): резерв увеличится с предупреждением, передачи и списания нет.`
      : `Превышение ${formatCashMoney({ minor: overrun.toString() as MoneyDto['minor'], currency: budget.currency })} (BlockingEscalate): резерв не меняется, требуется решение финдиректора.`;

  return {
    currency: budget.currency,
    availableBefore: { minor: available.toString() as MoneyDto['minor'], currency: budget.currency },
    overrun: { minor: overrun.toString() as MoneyDto['minor'], currency: budget.currency },
    projectedReserved: { minor: projectedReserved.toString() as MoneyDto['minor'], currency: budget.currency },
    wouldExceed,
    consequence,
  };
}

export function formatReviewStateRu(state: RequestReviewState): string {
  switch (state) {
    case 'WITHIN_LIMIT':
      return 'В пределах лимита';
    case 'SIGNALLED':
      return 'Одобрено с сигналом превышения';
    case 'ESCALATED_CFO':
      return 'Ожидает решения финдиректора';
    case 'REJECTED_WITH_REASON':
      return 'Отклонено с причиной';
    case 'BEC_HOLD':
      return 'Удержание реквизитов (BEC)';
    case 'RE_REVIEW_APPROVED':
      return 'Согласовано после пересмотра';
    case 'CANCELLED_FOR_REPLACEMENT':
      return 'Отменено для замены';
  }
}

export function readReviewRoute(
  search = typeof window !== 'undefined' ? window.location.search : '',
): ReviewRouteState {
  const params = new URLSearchParams(search);
  const safe = (key: string): string => {
    const val = (params.get(key) ?? '').trim();
    return SAFE_TOKEN_RE.test(val) ? val : '';
  };
  return {
    requestId: safe('requestId'),
    attemptKey: safe('attemptKey'),
    limitId: safe('limitId'),
  };
}

export function writeReviewRoute(
  next: Partial<ReviewRouteState>,
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  let changed = false;

  for (const key of FORBIDDEN_REVIEW_URL_PARAMS) {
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

  if ('requestId' in next) sync('requestId', next.requestId);
  if ('attemptKey' in next) sync('attemptKey', next.attemptKey);
  if ('limitId' in next) sync('limitId', next.limitId);

  if (changed) {
    const target = `${url.pathname}${url.search}${url.hash}`;
    const state = {
      ...(typeof window.history.state === 'object' && window.history.state !== null
        ? (window.history.state as Record<string, unknown>)
        : {}),
      afReviewAttemptKey: url.searchParams.get('attemptKey') ?? '',
    };
    if (mode === 'push') window.history.pushState(state, '', target);
    else window.history.replaceState(state, '', target);
  }
}

export interface BudgetRequestReviewController {
  readonly phase: Ref<ReviewPhase>;
  readonly queue: ShallowRef<readonly PaymentRequestReviewItem[]>;
  readonly history: ShallowRef<readonly ReviewHistoryEntry[]>;
  readonly replacements: ShallowRef<readonly ReplacementComparison[]>;
  readonly budget: ShallowRef<BudgetLineSnapshot | null>;
  readonly activeItem: ShallowRef<PaymentRequestReviewItem | null>;
  readonly activeComparison: ShallowRef<ReplacementComparison | null>;
  readonly pendingOutcome: ShallowRef<ReviewPendingOutcome | null>;
  readonly showHistoryFallback: Ref<boolean>;
  readonly errorMessage: Ref<string>;
  readonly supportRef: Ref<string>;
  readonly lastConfirmedVersion: Ref<string>;
  readonly lastRecoverySeconds: Ref<number | null>;
  readonly focusReturnKey: Ref<string>;
  setScope(scope: ReviewScope): void;
  load(): Promise<void>;
  selectRequest(requestId: string): void;
  openReplacement(sourceRequestId: string): ReplacementComparison | null;
  approve(input: {
    attemptKey: string;
    intentDigest: string;
    expectedBudgetRevisionNo: number;
    reason?: string;
  }): Promise<PaymentRequestReviewItem | null>;
  reject(input: { attemptKey: string; reason: string }): Promise<PaymentRequestReviewItem | null>;
  replace(input: {
    attemptKey: string;
    newAmount: MoneyDto;
    newPayeeAccount: string;
    newPayeeId: string;
    payeeVerified: boolean;
    reason: string;
  }): Promise<ReplacementComparison | null>;
  recoverByAttemptKey(attemptKey: string): Promise<PaymentRequestReviewItem | null>;
  restoreFromRoute(route: ReviewRouteState): Promise<string | null>;
}

/**
 * Headless controller kept outside mounted Vue panels so unknown outcomes,
 * attempt keys, and replacement comparisons survive resize/unmount/reload.
 */
export function createBudgetRequestReviewController(
  transport: BudgetReviewTransportPort,
  initialScope: ReviewScope,
  clock: () => number = () => Date.now(),
): BudgetRequestReviewController {
  let scope: ReviewScope = initialScope;
  let seq = 0;

  const phase = ref<ReviewPhase>('idle');
  const queue = shallowRef<readonly PaymentRequestReviewItem[]>([]);
  const history = shallowRef<readonly ReviewHistoryEntry[]>([]);
  const replacements = shallowRef<readonly ReplacementComparison[]>([]);
  const budget = shallowRef<BudgetLineSnapshot | null>(null);
  const activeItem = shallowRef<PaymentRequestReviewItem | null>(null);
  const activeComparison = shallowRef<ReplacementComparison | null>(null);
  const pendingOutcome = shallowRef<ReviewPendingOutcome | null>(null);
  const showHistoryFallback = ref(false);
  const errorMessage = ref('');
  const supportRef = ref('');
  const lastConfirmedVersion = ref('');
  const lastRecoverySeconds = ref<number | null>(null);
  const focusReturnKey = ref('');

  function isCurrent(reqSeq: number, orgId: string, epoch: number): boolean {
    return reqSeq === seq && scope.orgId === orgId && scope.policyEpoch === epoch;
  }

  function handleError(err: unknown, fallback: string): void {
    if (isReviewProblem(err)) {
      supportRef.value = err.supportRef ?? '';
      errorMessage.value = err.message || fallback;
      if (err.status === 401 || err.status === 403) {
        activeItem.value = null;
        queue.value = [];
        phase.value = 'denied';
        return;
      }
      if (err.status === 409) {
        phase.value = 'conflict';
        return;
      }
      phase.value = 'error';
      return;
    }
    errorMessage.value = err instanceof Error ? err.message : fallback;
    phase.value = 'error';
  }

  function setScope(nextScope: ReviewScope): void {
    const orgChanged = nextScope.orgId !== scope.orgId;
    seq += 1;
    scope = nextScope;

    if (orgChanged) {
      queue.value = [];
      history.value = [];
      replacements.value = [];
      budget.value = null;
      activeItem.value = null;
      activeComparison.value = null;
      pendingOutcome.value = null;
      focusReturnKey.value = '';
      lastConfirmedVersion.value = '';
      errorMessage.value = '';
      supportRef.value = '';
      showHistoryFallback.value = false;
      phase.value = nextScope.canRead ? 'idle' : 'denied';
      return;
    }

    if (!nextScope.canRead) {
      activeItem.value = null;
      queue.value = [];
      focusReturnKey.value = '';
      errorMessage.value = 'Доступ к заявкам и лимитам отозван.';
      phase.value = 'denied';
    }
  }

  async function load(): Promise<void> {
    if (!scope.canRead) {
      activeItem.value = null;
      queue.value = [];
      errorMessage.value = 'Нет права на чтение очереди согласований.';
      phase.value = 'denied';
      return;
    }
    const reqSeq = ++seq;
    const orgId = scope.orgId;
    const epoch = scope.policyEpoch;
    phase.value = 'loading';
    errorMessage.value = '';
    supportRef.value = '';
    try {
      const res = await transport.listQueue(scope);
      if (!isCurrent(reqSeq, orgId, epoch)) return;
      queue.value = res.queue;
      history.value = res.history;
      budget.value = res.budget;
      replacements.value = res.replacements;
      lastConfirmedVersion.value = `${res.budget.limitId}@rev${res.budget.revisionNo}`;
      showHistoryFallback.value = res.queue.length === 0;
      if (res.queue.length > 0 && !activeItem.value) {
        activeItem.value = res.queue[0] ?? null;
      }
      phase.value = pendingOutcome.value ? 'unknown_outcome' : 'ready';
    } catch (err) {
      if (!isCurrent(reqSeq, orgId, epoch)) return;
      handleError(err, 'Не удалось загрузить очередь согласований.');
    }
  }

  function selectRequest(requestId: string): void {
    const found = queue.value.find(item => item.requestId === requestId) ?? null;
    activeItem.value = found;
    activeComparison.value = found
      ? (replacements.value.find(
          r => r.sourceRequestId === found.requestId || r.newRequestId === found.requestId,
        ) ?? null)
      : null;
    if (found) {
      writeReviewRoute({ requestId: found.requestId, attemptKey: found.attemptKey, limitId: found.limitId });
    }
  }

  function openReplacement(sourceRequestId: string): ReplacementComparison | null {
    const cmp =
      replacements.value.find(
        r => r.sourceRequestId === sourceRequestId || r.newRequestId === sourceRequestId,
      ) ?? null;
    activeComparison.value = cmp;
    return cmp;
  }

  async function approve(input: {
    attemptKey: string;
    intentDigest: string;
    expectedBudgetRevisionNo: number;
    reason?: string;
  }): Promise<PaymentRequestReviewItem | null> {
    const item = activeItem.value;
    if (!item) {
      errorMessage.value = 'Заявка не выбрана.';
      return null;
    }
    if (!scope.canRead || !scope.canApprove) {
      errorMessage.value = 'Нет права на согласование заявки.';
      phase.value = 'denied';
      return null;
    }
    if (!scope.actorId) {
      errorMessage.value = 'Не определена учётная запись сотрудника для проверки запрета самоодобрения.';
      phase.value = 'denied';
      return null;
    }
    if (item.initiatorId === scope.actorId) {
      errorMessage.value = 'Самоодобрение автором заявки запрещено даже под второй ролью.';
      phase.value = 'denied';
      return null;
    }

    const reqSeq = ++seq;
    const orgId = scope.orgId;
    const epoch = scope.policyEpoch;
    const startedAtMs = clock();
    phase.value = 'submitting';
    errorMessage.value = '';
    supportRef.value = '';

    try {
      const useReReview =
        typeof transport.reReviewRequest === 'function' &&
        (item.state === 'ESCALATED_CFO' || item.budgetRevisionNo < input.expectedBudgetRevisionNo);
      const dispatch = useReReview && transport.reReviewRequest
        ? transport.reReviewRequest.bind(transport)
        : transport.approveRequest.bind(transport);
      const res = await dispatch(scope, {
        requestId: item.requestId,
        attemptKey: input.attemptKey,
        intentDigest: input.intentDigest,
        expectedBudgetRevisionNo: input.expectedBudgetRevisionNo,
        amount: item.amount,
        payeeAccount: item.payeeAccount,
        ...(input.reason ? { reason: input.reason } : {}),
      });
      if (!isCurrent(reqSeq, orgId, epoch)) return null;
      pendingOutcome.value = null;
      activeItem.value = res.item;
      budget.value = res.budget;
      queue.value = queue.value.map(q => (q.requestId === res.item.requestId ? res.item : q));
      history.value = [res.historyEntry, ...history.value];
      lastConfirmedVersion.value = `${res.budget.limitId}@rev${res.budget.revisionNo}`;
      focusReturnKey.value = input.attemptKey;
      phase.value = 'ready';
      writeReviewRoute({
        requestId: res.item.requestId,
        attemptKey: input.attemptKey,
        limitId: res.item.limitId,
      });
      return res.item;
    } catch (err) {
      if (!isCurrent(reqSeq, orgId, epoch)) return null;
      if (isReviewProblem(err) && (err.status === 0 || err.status === 502 || err.status === 503 || err.status === 504 || err.retryable)) {
        pendingOutcome.value = {
          attemptKey: input.attemptKey,
          requestId: item.requestId,
          orgId,
          policyEpoch: epoch,
          startedAtMs,
          supportRef: err.supportRef ?? '',
          message: 'Ответ потерян. Не повторяйте одобрение вручную — проверьте запись и локальное поручение по ключу.',
        };
        supportRef.value = err.supportRef ?? '';
        errorMessage.value = pendingOutcome.value.message;
        phase.value = 'unknown_outcome';
        return null;
      }
      handleError(err, 'Согласование отклонено.');
      return null;
    }
  }

  async function reject(input: {
    attemptKey: string;
    reason: string;
  }): Promise<PaymentRequestReviewItem | null> {
    const item = activeItem.value;
    if (!item) return null;
    if (!scope.canRead || !scope.canApprove) {
      errorMessage.value = 'Нет права на отклонение заявки.';
      phase.value = 'denied';
      return null;
    }
    if (!input.reason.trim()) {
      errorMessage.value = 'Укажите причину отказа.';
      return null;
    }

    const reqSeq = ++seq;
    const orgId = scope.orgId;
    const epoch = scope.policyEpoch;
    try {
      const res = await transport.rejectRequest(scope, {
        requestId: item.requestId,
        attemptKey: input.attemptKey,
        reason: input.reason.trim(),
      });
      if (!isCurrent(reqSeq, orgId, epoch)) return null;
      activeItem.value = res.item;
      budget.value = res.budget;
      queue.value = queue.value.map(q => (q.requestId === res.item.requestId ? res.item : q));
      history.value = [res.historyEntry, ...history.value];
      lastConfirmedVersion.value = `${res.budget.limitId}@rev${res.budget.revisionNo}`;
      focusReturnKey.value = input.attemptKey;
      phase.value = 'ready';
      return res.item;
    } catch (err) {
      if (!isCurrent(reqSeq, orgId, epoch)) return null;
      handleError(err, 'Не удалось отклонить заявку.');
      return null;
    }
  }

  async function replace(input: {
    attemptKey: string;
    newAmount: MoneyDto;
    newPayeeAccount: string;
    newPayeeId: string;
    payeeVerified: boolean;
    reason: string;
  }): Promise<ReplacementComparison | null> {
    const item = activeItem.value;
    if (!item) return null;
    if (!scope.canRead) {
      phase.value = 'denied';
      return null;
    }
    const reqSeq = ++seq;
    const orgId = scope.orgId;
    const epoch = scope.policyEpoch;
    try {
      const res = await transport.replaceRequest(scope, {
        sourceRequestId: item.requestId,
        ...input,
      });
      if (!isCurrent(reqSeq, orgId, epoch)) return null;
      activeItem.value = res.replacement;
      activeComparison.value = res.comparison;
      budget.value = res.budget;
      replacements.value = [res.comparison, ...replacements.value];
      history.value = [res.historyEntry, ...history.value];
      lastConfirmedVersion.value = `${res.budget.limitId}@rev${res.budget.revisionNo}`;
      focusReturnKey.value = input.attemptKey;
      phase.value = 'ready';
      return res.comparison;
    } catch (err) {
      if (!isCurrent(reqSeq, orgId, epoch)) return null;
      handleError(err, 'Замена заявки отклонена.');
      return null;
    }
  }

  async function recoverByAttemptKey(attemptKey: string): Promise<PaymentRequestReviewItem | null> {
    const key = attemptKey.trim();
    if (!key) return null;
    if (!scope.canRead) {
      activeItem.value = null;
      focusReturnKey.value = '';
      errorMessage.value = 'Нет права на чтение результата попытки.';
      phase.value = 'denied';
      return null;
    }
    const reqSeq = ++seq;
    const orgId = scope.orgId;
    const epoch = scope.policyEpoch;
    const startMs = pendingOutcome.value?.attemptKey === key ? pendingOutcome.value.startedAtMs : clock();
    errorMessage.value = '';
    supportRef.value = '';
    try {
      const res = await transport.recoverByAttemptKey(scope, key);
      if (!isCurrent(reqSeq, orgId, epoch)) return null;
      budget.value = res.budget;
      history.value = res.history;
      if (!res.item) {
        activeItem.value = null;
        focusReturnKey.value = '';
        errorMessage.value = `Запись по ключу ${key} не найдена в текущей организации. Автоподмена не выполняется.`;
        phase.value = 'vanished';
        return null;
      }
      if (res.item.orgId !== orgId) {
        activeItem.value = null;
        focusReturnKey.value = '';
        errorMessage.value = 'Ключ относится к другой организации.';
        phase.value = 'denied';
        return null;
      }
      lastRecoverySeconds.value = Number(Math.max(0, (clock() - startMs) / 1000).toFixed(6));
      pendingOutcome.value = null;
      activeItem.value = res.item;
      lastConfirmedVersion.value = `${res.budget.limitId}@rev${res.budget.revisionNo}`;
      focusReturnKey.value = key;
      phase.value = 'ready';
      return res.item;
    } catch (err) {
      if (!isCurrent(reqSeq, orgId, epoch)) return null;
      handleError(err, 'Не удалось восстановить запись по ключу попытки.');
      return null;
    }
  }

  async function restoreFromRoute(route: ReviewRouteState): Promise<string | null> {
    if (!route.attemptKey) return null;
    if (!scope.canRead) {
      focusReturnKey.value = '';
      activeItem.value = null;
      phase.value = 'denied';
      return null;
    }
    const found = await recoverByAttemptKey(route.attemptKey);
    return found ? route.attemptKey : null;
  }

  return {
    phase,
    queue,
    history,
    replacements,
    budget,
    activeItem,
    activeComparison,
    pendingOutcome,
    showHistoryFallback,
    errorMessage,
    supportRef,
    lastConfirmedVersion,
    lastRecoverySeconds,
    focusReturnKey,
    setScope,
    load,
    selectRequest,
    openReplacement,
    approve,
    reject,
    replace,
    recoverByAttemptKey,
    restoreFromRoute,
  };
}
