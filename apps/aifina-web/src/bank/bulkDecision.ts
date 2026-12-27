import { ref, shallowRef, type Ref, type ShallowRef } from 'vue';
import { formatMoneyDto, parseMoneyDto, type CurrencyCode, type MoneyDto } from '../transport/apiClient';

/** Exact per-currency counts and minor-unit totals matching `selection_review.rs::CurrencyBucketTotals`. */
export interface CurrencyBucketTotals {
  readonly currency: CurrencyCode;
  readonly count: number;
  readonly outflowMinor: string;
  readonly inflowMinor: string;
}

/** Caller-supplied proposal matching `selection_review.rs::RowProposalInput`. */
export interface BulkRowProposal {
  readonly txId: string;
  readonly rowVersion: number;
  readonly proposedArticle?: string | undefined;
  readonly suggestionKey?: string | undefined;
  readonly ambiguous?: boolean | undefined;
  readonly exclusionReason?: string | undefined;
  readonly currencyCode?: string | undefined;
}

/** Unambiguous candidate captured in snapshot (`selection_review.rs::SnapshotCandidate`). */
export interface SnapshotCandidate {
  readonly txId: string;
  readonly bookingDate: string;
  readonly rowVersion: number;
  readonly suggestionKey: string;
  readonly proposedArticle: string;
  readonly amount: MoneyDto;
  readonly isCredit: boolean;
  readonly econFpSha256: string;
}

/** Excluded row with explicit reason (`selection_review.rs::SnapshotExclusion`). */
export interface SnapshotExclusion {
  readonly txId: string;
  readonly bookingDate: string;
  readonly rowVersion: number;
  readonly reason: string;
  readonly amount: MoneyDto;
  readonly isCredit: boolean;
}

/** Immutable snapshot matching `selection_review.rs::SelectionReviewSnapshot`. */
export interface SelectionReviewSnapshot {
  readonly reviewId: string;
  readonly intentKey: string;
  readonly intentDigest: string;
  readonly snapshotDigest: string;
  readonly orgId: string;
  readonly connectionId: string;
  readonly accountId: string;
  readonly periodStart: string;
  readonly periodEnd: string;
  readonly criterion: string;
  readonly actorId: string;
  readonly roleId: string;
  readonly policyEpoch: number;
  readonly createdAtMs: number;
  readonly candidates: readonly SnapshotCandidate[];
  readonly exclusions: readonly SnapshotExclusion[];
  readonly candidatesByCurrency: Readonly<Record<string, CurrencyBucketTotals>>;
  readonly exclusionsByCurrency: Readonly<Record<string, CurrencyBucketTotals>>;
  readonly totalByCurrency: Readonly<Record<string, CurrencyBucketTotals>>;
  readonly replayed: boolean;
}

/** Candidate drifted since snapshot (`selection_review.rs::DriftedCandidate`). */
export interface DriftedCandidate {
  readonly txId: string;
  readonly reason: string;
  readonly snapshotRowVersion: number;
  readonly currentRowVersion: number | null;
  readonly snapshotArticle: string;
  readonly currentArticle: string | null;
  readonly snapshotSuggestionKey: string;
  readonly currentSuggestionKey: string | null;
  readonly amount: MoneyDto;
  readonly isCredit: boolean;
}

/** Drift comparison report (`selection_review.rs::ReviewComparisonReport`). */
export interface ReviewComparisonReport {
  readonly reviewId: string;
  readonly snapshotDigest: string;
  readonly snapshotDigestMatches: boolean;
  readonly orderChangedOnly: boolean;
  readonly autoExpanded: boolean;
  readonly unchanged: readonly SnapshotCandidate[];
  readonly drifted: readonly DriftedCandidate[];
  readonly originalExclusions: readonly SnapshotExclusion[];
  readonly newUnreviewedTxIds: readonly string[];
  readonly unchangedByCurrency: Readonly<Record<string, CurrencyBucketTotals>>;
  readonly driftedByCurrency: Readonly<Record<string, CurrencyBucketTotals>>;
  readonly exclusionsByCurrency: Readonly<Record<string, CurrencyBucketTotals>>;
}

export type SelectionRowOutcome =
  | 'accepted'
  | 'stale'
  | 'rejected_permission_revoked'
  | 'not_started';

export interface SelectionItemDecision {
  readonly itemResultKey: string;
  readonly txId: string;
  readonly outcome: SelectionRowOutcome;
  readonly reason: string | null;
  readonly snapshotRowVersion: number;
  readonly currentRowVersion: number | null;
  readonly snapshotArticle: string;
  readonly currentArticle: string | null;
  readonly suggestionKey: string;
  readonly amount: MoneyDto;
  readonly isCredit: boolean;
}

/** Durable acceptance record (`selection_accept.rs::SelectionAcceptRecord`). */
export interface SelectionAcceptRecord {
  readonly orgId: string;
  readonly connectionId: string;
  readonly reviewId: string;
  readonly snapshotDigest: string;
  readonly intentKey: string;
  readonly intentDigest: string;
  readonly actorId: string;
  readonly roleId: string;
  readonly policyEpoch: number;
  readonly lastConfirmedVersion: number;
  readonly decidedAtMs: number;
  readonly stoppedReason: string | null;
  readonly items: readonly SelectionItemDecision[];
  readonly acceptedCount: number;
  readonly staleCount: number;
  readonly notStartedCount: number;
  readonly acceptedByCurrency: Readonly<Record<string, CurrencyBucketTotals>>;
  readonly staleByCurrency: Readonly<Record<string, CurrencyBucketTotals>>;
  readonly notStartedByCurrency: Readonly<Record<string, CurrencyBucketTotals>>;
  readonly originalExclusions: readonly SnapshotExclusion[];
  readonly exclusionsByCurrency: Readonly<Record<string, CurrencyBucketTotals>>;
  readonly replayed: boolean;
}

export interface BulkDecisionScope {
  readonly orgId: string;
  readonly actorId: string;
  readonly roleId: string;
  readonly permissionVersion: string;
  readonly sessionExpired: boolean;
  readonly canRead: boolean;
  readonly canAccept: boolean;
  readonly canEnqueue: boolean;
}

export interface BulkDecisionTransportError {
  readonly status: number;
  readonly code: string;
  readonly message: string;
  readonly retryable?: boolean | undefined;
  readonly requestId?: string | undefined;
}

/** Pending/unknown_outcome record kept outside destroyed Vue panels. */
export interface BulkPendingAttempt {
  readonly kind: 'review' | 'accept' | 'enqueue';
  readonly intentKey: string;
  readonly orgId: string;
  readonly reviewId: string;
  readonly snapshotDigest: string;
  readonly selectedTxIds: readonly string[];
  readonly focusReturnKey: string;
  readonly state: 'pending' | 'unknown_outcome';
  readonly recordedAtMs: number;
}

export interface BulkQueueHandoffResult {
  readonly intentKey: string;
  readonly linkedCount: number;
  readonly exceptionCount: number;
  readonly postingEnabled: boolean;
}

export interface BulkDecisionTransportPort {
  createReview(
    input: {
      readonly orgId: string;
      readonly connectionId: string;
      readonly accountId: string;
      readonly periodStart: string;
      readonly periodEnd: string;
      readonly criterion: string;
      readonly intentKey: string;
      readonly proposals: readonly BulkRowProposal[];
      readonly createdAtMs: number;
    },
    signal?: AbortSignal,
  ): Promise<SelectionReviewSnapshot>;
  compareReview(
    input: {
      readonly orgId: string;
      readonly reviewId: string;
      readonly currentProposals: readonly BulkRowProposal[];
    },
    signal?: AbortSignal,
  ): Promise<ReviewComparisonReport>;
  acceptSelection(
    input: {
      readonly orgId: string;
      readonly reviewId: string;
      readonly expectedSnapshotDigest: string;
      readonly intentKey: string;
      readonly selectedTxIds?: readonly string[] | undefined;
      readonly currentProposals: readonly BulkRowProposal[];
      readonly batchEnabled?: boolean | undefined;
      readonly decidedAtMs: number;
    },
    signal?: AbortSignal,
  ): Promise<SelectionAcceptRecord>;
  readAcceptStatus(
    input: { readonly orgId: string; readonly intentKey: string },
    signal?: AbortSignal,
  ): Promise<SelectionAcceptRecord>;
  enqueueToPostingQueue?(
    input: {
      readonly orgId: string;
      readonly queueIntentKey: string;
      readonly acceptIntentKeys: readonly string[];
      readonly selectedTxIds: readonly string[];
      readonly queuedAtMs: number;
    },
    signal?: AbortSignal,
  ): Promise<BulkQueueHandoffResult>;
}

export type BulkDecisionViewStatus =
  | 'idle'
  | 'loading'
  | 'ready'
  | 'pending_recovery'
  | 'conflict'
  | 'forbidden'
  | 'unavailable'
  | 'error';

export interface SelectionTotalsView {
  readonly selectedCount: number;
  readonly excludedCount: number;
  readonly byCurrency: readonly CurrencyBucketTotals[];
}

export function formatBulkMoney(amount: MoneyDto): string {
  return formatMoneyDto(amount);
}

/** Exact BigInt sum of currently selected candidates by currency (zero float/number math). */
export function computeSelectedTotals(
  candidates: readonly SnapshotCandidate[],
  selectedIds: ReadonlySet<string>,
  exclusionsCount: number,
): SelectionTotalsView {
  const map = new Map<CurrencyCode, { count: number; outflow: bigint; inflow: bigint }>();
  let selectedCount = 0;
  for (const c of candidates) {
    if (!selectedIds.has(c.txId)) continue;
    selectedCount += 1;
    const cur = map.get(c.amount.currency) ?? { count: 0, outflow: 0n, inflow: 0n };
    cur.count += 1;
    const minor = BigInt(c.amount.minor);
    if (c.isCredit) cur.inflow += minor;
    else cur.outflow += minor;
    map.set(c.amount.currency, cur);
  }
  const byCurrency: CurrencyBucketTotals[] = Array.from(map.entries())
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([currency, acc]) => ({
      currency,
      count: acc.count,
      outflowMinor: acc.outflow.toString(),
      inflowMinor: acc.inflow.toString(),
    }));
  return { selectedCount, excludedCount: exclusionsCount, byCurrency };
}

function asErr(err: unknown): BulkDecisionTransportError {
  if (typeof err === 'object' && err !== null && 'status' in err && 'code' in err && 'message' in err) {
    return err as BulkDecisionTransportError;
  }
  return {
    status: 500,
    code: 'aifina.bulk.client_error',
    message: err instanceof Error ? err.message : 'Неожиданная ошибка',
    retryable: false,
  };
}

function isUnknownOutcome(err: BulkDecisionTransportError): boolean {
  return err.status === 0 || err.status === 408 || err.status === 502 || err.status === 503 || err.status === 504;
}

export interface BulkDecisionControllerOptions {
  readonly transport: BulkDecisionTransportPort;
  readonly initialScope: BulkDecisionScope;
  readonly clockMs?: () => number;
}

export interface BulkDecisionRouteState {
  readonly section: string;
  readonly reviewIntentKey: string;
  readonly acceptIntentKey: string;
  readonly focusKey: string;
}

const BULK_SAFE_TOKEN_RE = /^[A-Za-z0-9._:-]{1,96}$/;

function sanitizeBulkToken(raw: string | null | undefined): string {
  const trimmed = (raw ?? '').trim();
  return BULK_SAFE_TOKEN_RE.test(trimmed) ? trimmed : '';
}

/** Reads direct-link query parameters for B56b safely (no PII/amounts in URL). */
export function readBulkDecisionRoute(search?: string): BulkDecisionRouteState {
  const rawSearch = search ?? (typeof window !== 'undefined' ? window.location.search : '');
  const params = new URLSearchParams(rawSearch);
  return {
    section: sanitizeBulkToken(params.get('section')),
    reviewIntentKey: sanitizeBulkToken(params.get('bulkReviewKey')),
    acceptIntentKey: sanitizeBulkToken(params.get('bulkAcceptKey')),
    focusKey: sanitizeBulkToken(params.get('bulkFocus')),
  };
}

/** Writes direct-link query parameters while preserving unrelated params. */
export function writeBulkDecisionRoute(
  next: Partial<BulkDecisionRouteState>,
  mode: 'replace' | 'push' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  const map: readonly [keyof BulkDecisionRouteState, string][] = [
    ['section', 'section'],
    ['reviewIntentKey', 'bulkReviewKey'],
    ['acceptIntentKey', 'bulkAcceptKey'],
    ['focusKey', 'bulkFocus'],
  ];
  let changed = false;
  for (const [k, param] of map) {
    if (!(k in next)) continue;
    const clean = sanitizeBulkToken(next[k]);
    const prev = url.searchParams.get(param) ?? '';
    if (clean !== prev) {
      if (clean) url.searchParams.set(param, clean);
      else url.searchParams.delete(param);
      changed = true;
    }
  }
  if (!changed) return;
  const target = `${url.pathname}${url.search}${url.hash}`;
  if (mode === 'push') window.history.pushState({ afBulkKey: next.acceptIntentKey ?? '' }, '', target);
  else window.history.replaceState(window.history.state, '', target);
}

export interface BulkDecisionController {
  readonly scope: Ref<BulkDecisionScope>;
  readonly status: Ref<BulkDecisionViewStatus>;
  readonly snapshot: ShallowRef<SelectionReviewSnapshot | null>;
  readonly comparison: ShallowRef<ReviewComparisonReport | null>;
  readonly acceptRecord: ShallowRef<SelectionAcceptRecord | null>;
  readonly queueHandoff: ShallowRef<BulkQueueHandoffResult | null>;
  readonly selectedTxIds: ShallowRef<ReadonlySet<string>>;
  readonly currentProposals: ShallowRef<readonly BulkRowProposal[]>;
  readonly pendingAttempt: ShallowRef<BulkPendingAttempt | null>;
  readonly errorCode: Ref<string>;
  readonly errorMessage: Ref<string>;
  readonly supportRef: Ref<string>;
  readonly noticeMessage: Ref<string>;
  readonly focusReturnKey: Ref<string>;
  readonly requiresFreshConfirm: Ref<boolean>;
  readonly rollbackMode: Ref<boolean>;
  switchScope(next: BulkDecisionScope): void;
  setProposals(proposals: readonly BulkRowProposal[]): void;
  toggleCandidate(txId: string): void;
  selectOnlyUnchanged(): void;
  setFocusReturnKey(key: string): void;
  createSnapshot(input: {
    readonly connectionId: string;
    readonly accountId: string;
    readonly periodStart: string;
    readonly periodEnd: string;
    readonly criterion: string;
    readonly intentKey: string;
    readonly proposals: readonly BulkRowProposal[];
  }): Promise<SelectionReviewSnapshot | null>;
  compareCurrent(proposals?: readonly BulkRowProposal[]): Promise<ReviewComparisonReport | null>;
  acceptSelected(input: {
    readonly intentKey: string;
    readonly batchEnabled?: boolean | undefined;
    readonly focusKey?: string | undefined;
  }): Promise<SelectionAcceptRecord | null>;
  recoverAcceptance(intentKey: string): Promise<SelectionAcceptRecord | null>;
  enqueueAccepted(input: {
    readonly queueIntentKey: string;
    readonly acceptIntentKeys?: readonly string[] | undefined;
    readonly selectedTxIds?: readonly string[] | undefined;
  }): Promise<BulkQueueHandoffResult | null>;
  restoreFromRoute(search?: string): Promise<boolean>;
  returnToIndividualRows(): void;
  dispose(): void;
}

/**
 * State controller for B56b («Выписки → Сверить операции → Предложения»).
 * Guarantees:
 * - Zero float/number math for money.
 * - Never auto-accepts drifted or newly appearing rows (`auto_expanded=false`).
 * - Revoking role / switching org hides foreign composition immediately while keeping
 *   same-org `pendingAttempt` alive for recovery after re-authentication.
 * - Confirming proposals never creates journal entries or payment transfers.
 */
export function createBulkDecisionController(opts: BulkDecisionControllerOptions): BulkDecisionController {
  const clockMs = opts.clockMs ?? (() => Date.now());
  const scope = ref<BulkDecisionScope>(opts.initialScope);
  const status = ref<BulkDecisionViewStatus>('idle');
  const snapshot = shallowRef<SelectionReviewSnapshot | null>(null);
  const comparison = shallowRef<ReviewComparisonReport | null>(null);
  const acceptRecord = shallowRef<SelectionAcceptRecord | null>(null);
  const queueHandoff = shallowRef<BulkQueueHandoffResult | null>(null);
  const selectedTxIds = shallowRef<ReadonlySet<string>>(new Set());
  const currentProposals = shallowRef<readonly BulkRowProposal[]>([]);
  const pendingAttempt = shallowRef<BulkPendingAttempt | null>(null);
  const errorCode = ref('');
  const errorMessage = ref('');
  const supportRef = ref('');
  const noticeMessage = ref('');
  const focusReturnKey = ref('');
  const requiresFreshConfirm = ref(false);
  const rollbackMode = ref(false);

  let reqSeq = 0;
  let activeAbort: AbortController | null = null;
  let scopeEpoch = 0;

  function clearError(): void {
    errorCode.value = '';
    errorMessage.value = '';
    supportRef.value = '';
  }

  function scrubData(): void {
    snapshot.value = null;
    comparison.value = null;
    acceptRecord.value = null;
    queueHandoff.value = null;
    selectedTxIds.value = new Set();
    requiresFreshConfirm.value = false;
  }

  function cancelActive(): void {
    if (activeAbort) {
      activeAbort.abort();
      activeAbort = null;
    }
  }

  function beginRequest(): { seq: number; epoch: number; signal: AbortSignal } {
    cancelActive();
    reqSeq += 1;
    activeAbort = new AbortController();
    return { seq: reqSeq, epoch: scopeEpoch, signal: activeAbort.signal };
  }

  function isCurrent(seq: number, epoch: number): boolean {
    return seq === reqSeq && epoch === scopeEpoch;
  }

  function handleTransportError(err: BulkDecisionTransportError, fallbackMsg: string): void {
    errorCode.value = err.code;
    errorMessage.value = err.message || fallbackMsg;
    supportRef.value = err.requestId ?? '';
    if (err.status === 403) {
      scrubData();
      status.value = 'forbidden';
    } else if (err.status === 409) {
      status.value = 'conflict';
      if (err.code === 'aifina.bank.batch_accept_disabled') {
        rollbackMode.value = true;
      }
    } else if (isUnknownOutcome(err)) {
      status.value = 'pending_recovery';
    } else {
      status.value = 'error';
    }
  }

  function switchScope(next: BulkDecisionScope): void {
    const prev = scope.value;
    const orgChanged = prev.orgId !== next.orgId;
    const roleChanged = prev.roleId !== next.roleId;
    const permChanged = prev.permissionVersion !== next.permissionVersion;
    const sessionLost = next.sessionExpired || !next.canRead;
    scope.value = next;

    if (orgChanged || roleChanged || permChanged || sessionLost) {
      scopeEpoch += 1;
      cancelActive();
      if (orgChanged) {
        pendingAttempt.value = null;
        focusReturnKey.value = '';
        currentProposals.value = [];
        scrubData();
        clearError();
        noticeMessage.value = '';
        writeBulkDecisionRoute({ reviewIntentKey: '', acceptIntentKey: '', focusKey: '' }, 'replace');
        status.value = next.canRead && !next.sessionExpired ? 'idle' : 'forbidden';
      } else if (sessionLost) {
        // Keep pendingAttempt for same org so focus/recovery returns cleanly after re-auth.
        scrubData();
        noticeMessage.value = next.sessionExpired
          ? 'Сессия истекла. Состав скрыт; после входа можно вернуться к незавершённой попытке.'
          : 'Доступ к массовым решениям отозван. Чужие и закрытые данные скрыты.';
        status.value = 'forbidden';
      } else if (roleChanged || permChanged) {
        // Clear selection on authority change; require fresh review.
        selectedTxIds.value = new Set();
        requiresFreshConfirm.value = true;
        if (!next.canAccept && status.value === 'ready') {
          noticeMessage.value = 'Права на подтверждение изменены. Просмотр доступен только для чтения.';
        }
      }
    }
  }

  function setProposals(proposals: readonly BulkRowProposal[]): void {
    currentProposals.value = proposals;
  }

  function toggleCandidate(txId: string): void {
    if (!snapshot.value) return;
    if (!snapshot.value.candidates.some((c) => c.txId === txId)) return;
    const next = new Set(selectedTxIds.value);
    if (next.has(txId)) next.delete(txId);
    else next.add(txId);
    selectedTxIds.value = next;
  }

  function selectOnlyUnchanged(): void {
    const cmp = comparison.value;
    if (!cmp) return;
    selectedTxIds.value = new Set(cmp.unchanged.map((c) => c.txId));
    requiresFreshConfirm.value = false;
    noticeMessage.value = `Выбраны только неизменные строки: ${cmp.unchanged.length}. Изменённые (${cmp.drifted.length}) требуют отдельного просмотра.`;
  }

  function setFocusReturnKey(key: string): void {
    focusReturnKey.value = key;
  }

  async function createSnapshot(input: {
    readonly connectionId: string;
    readonly accountId: string;
    readonly periodStart: string;
    readonly periodEnd: string;
    readonly criterion: string;
    readonly intentKey: string;
    readonly proposals: readonly BulkRowProposal[];
  }): Promise<SelectionReviewSnapshot | null> {
    if (!scope.value.canAccept || scope.value.sessionExpired) {
      status.value = 'forbidden';
      errorCode.value = 'aifina.auth.forbidden';
      errorMessage.value = 'Нет права на создание снимка предложений.';
      return null;
    }
    clearError();
    noticeMessage.value = '';
    currentProposals.value = input.proposals;
    const req = beginRequest();
    status.value = 'loading';
    try {
      const snap = await opts.transport.createReview(
        {
          orgId: scope.value.orgId,
          ...input,
          createdAtMs: clockMs(),
        },
        req.signal,
      );
      if (!isCurrent(req.seq, req.epoch)) return null;
      if (snap.orgId !== scope.value.orgId) {
        scrubData();
        status.value = 'forbidden';
        errorCode.value = 'aifina.auth.org_mismatch';
        errorMessage.value = 'Полученный снимок принадлежит другой организации.';
        return null;
      }
      snapshot.value = snap;
      comparison.value = null;
      acceptRecord.value = null;
      selectedTxIds.value = new Set(snap.candidates.map((c) => c.txId));
      requiresFreshConfirm.value = false;
      pendingAttempt.value = null;
      writeBulkDecisionRoute({ reviewIntentKey: snap.intentKey }, 'replace');
      status.value = 'ready';
      return snap;
    } catch (err) {
      if (!isCurrent(req.seq, req.epoch)) return null;
      const e = asErr(err);
      handleTransportError(e, 'Не удалось построить снимок предложений.');
      return null;
    }
  }

  async function compareCurrent(proposals?: readonly BulkRowProposal[]): Promise<ReviewComparisonReport | null> {
    const snap = snapshot.value;
    if (!snap) return null;
    if (!scope.value.canRead || scope.value.sessionExpired) {
      status.value = 'forbidden';
      return null;
    }
    const nextProposals = proposals ?? currentProposals.value;
    currentProposals.value = nextProposals;
    clearError();
    const req = beginRequest();
    status.value = 'loading';
    try {
      const report = await opts.transport.compareReview(
        {
          orgId: scope.value.orgId,
          reviewId: snap.reviewId,
          currentProposals: nextProposals,
        },
        req.signal,
      );
      if (!isCurrent(req.seq, req.epoch)) return null;
      comparison.value = report;
      if (report.drifted.length > 0 || !report.snapshotDigestMatches) {
        requiresFreshConfirm.value = true;
        // Drop drifted items from automatic selection; require explicit re-confirmation.
        const driftedSet = new Set(report.drifted.map((d) => d.txId));
        selectedTxIds.value = new Set(
          Array.from(selectedTxIds.value).filter((id) => !driftedSet.has(id)),
        );
        noticeMessage.value = `Обнаружено расхождение: ${report.drifted.length}. Старое подтверждение запрещено; явно выберите неизменные строки заново.`;
      } else if (report.orderChangedOnly) {
        noticeMessage.value = 'Изменился только порядок строк; состав кандидатов не изменён.';
      }
      status.value = 'ready';
      return report;
    } catch (err) {
      if (!isCurrent(req.seq, req.epoch)) return null;
      handleTransportError(asErr(err), 'Не удалось сравнить снимок с текущими данными.');
      return null;
    }
  }

  async function acceptSelected(input: {
    readonly intentKey: string;
    readonly batchEnabled?: boolean | undefined;
    readonly focusKey?: string | undefined;
  }): Promise<SelectionAcceptRecord | null> {
    const snap = snapshot.value;
    if (!snap) return null;
    if (!scope.value.canAccept || scope.value.sessionExpired) {
      status.value = 'forbidden';
      errorCode.value = 'aifina.auth.permission_revoked';
      errorMessage.value = 'Подтверждение запрещено: недостаточно прав или сессия истекла.';
      return null;
    }
    if (requiresFreshConfirm.value) {
      status.value = 'conflict';
      errorCode.value = 'aifina.bank.stale_confirmation_blocked';
      errorMessage.value = 'Старое подтверждение запрещено после изменения строк. Сначала выберите неизменные заново.';
      return null;
    }
    const chosen = Array.from(selectedTxIds.value).filter((id) =>
      snap.candidates.some((c) => c.txId === id),
    );
    if (chosen.length === 0) {
      status.value = 'conflict';
      errorCode.value = 'aifina.bank.empty_selection';
      errorMessage.value = 'Не выбрана ни одна строка для подтверждения.';
      return null;
    }
    const focusKey = input.focusKey || focusReturnKey.value || chosen[0] || '';
    focusReturnKey.value = focusKey;
    pendingAttempt.value = {
      kind: 'accept',
      intentKey: input.intentKey,
      orgId: scope.value.orgId,
      reviewId: snap.reviewId,
      snapshotDigest: snap.snapshotDigest,
      selectedTxIds: chosen,
      focusReturnKey: focusKey,
      state: 'pending',
      recordedAtMs: clockMs(),
    };
    writeBulkDecisionRoute(
      {
        reviewIntentKey: snap.intentKey,
        acceptIntentKey: input.intentKey,
        focusKey,
      },
      'replace',
    );
    clearError();
    noticeMessage.value = '';
    const req = beginRequest();
    status.value = 'loading';
    try {
      const rec = await opts.transport.acceptSelection(
        {
          orgId: scope.value.orgId,
          reviewId: snap.reviewId,
          expectedSnapshotDigest: snap.snapshotDigest,
          intentKey: input.intentKey,
          selectedTxIds: chosen,
          currentProposals: currentProposals.value,
          ...(input.batchEnabled !== undefined ? { batchEnabled: input.batchEnabled } : {}),
          decidedAtMs: clockMs(),
        },
        req.signal,
      );
      if (!isCurrent(req.seq, req.epoch)) return null;
      if (rec.orgId !== scope.value.orgId) {
        scrubData();
        status.value = 'forbidden';
        errorCode.value = 'aifina.auth.org_mismatch';
        errorMessage.value = 'Ответ принадлежит другой организации и был скрыт.';
        return null;
      }
      acceptRecord.value = rec;
      pendingAttempt.value = null;
      writeBulkDecisionRoute(
        {
          reviewIntentKey: snap.intentKey,
          acceptIntentKey: rec.intentKey,
          focusKey,
        },
        'replace',
      );
      if (rec.stoppedReason) {
        noticeMessage.value = `Принятие остановлено (${rec.stoppedReason}). Принятые строки сохранены: ${rec.acceptedCount}; не начато: ${rec.notStartedCount}.`;
      } else {
        noticeMessage.value = `Принято: ${rec.acceptedCount}; на повторный просмотр: ${rec.staleCount}. Черновики, проводки и переводы не создавались.`;
      }
      status.value = 'ready';
      return rec;
    } catch (err) {
      if (!isCurrent(req.seq, req.epoch)) return null;
      const e = asErr(err);
      if (isUnknownOutcome(e) && pendingAttempt.value) {
        pendingAttempt.value = { ...pendingAttempt.value, state: 'unknown_outcome' };
      } else if (e.status === 409) {
        pendingAttempt.value = null;
      }
      handleTransportError(e, 'Не удалось подтвердить выбранные предложения.');
      return null;
    }
  }

  async function recoverAcceptance(intentKey: string): Promise<SelectionAcceptRecord | null> {
    if (!scope.value.canRead || scope.value.sessionExpired) {
      status.value = 'forbidden';
      errorCode.value = 'aifina.auth.forbidden';
      errorMessage.value = 'Нет доступа для восстановления решения из истории.';
      return null;
    }
    clearError();
    const req = beginRequest();
    status.value = 'loading';
    try {
      const rec = await opts.transport.readAcceptStatus(
        { orgId: scope.value.orgId, intentKey },
        req.signal,
      );
      if (!isCurrent(req.seq, req.epoch)) return null;
      if (rec.orgId !== scope.value.orgId) {
        scrubData();
        status.value = 'forbidden';
        errorCode.value = 'aifina.auth.org_mismatch';
        errorMessage.value = 'История принадлежит другой организации и скрыта.';
        return null;
      }
      acceptRecord.value = rec;
      pendingAttempt.value = null;
      writeBulkDecisionRoute(
        {
          acceptIntentKey: rec.intentKey,
          ...(focusReturnKey.value ? { focusKey: focusReturnKey.value } : {}),
        },
        'replace',
      );
      noticeMessage.value = `Восстановлено решение ${rec.intentKey}: принято ${rec.acceptedCount}, ждут просмотра ${rec.staleCount}, не начато ${rec.notStartedCount}.`;
      status.value = 'ready';
      return rec;
    } catch (err) {
      if (!isCurrent(req.seq, req.epoch)) return null;
      handleTransportError(asErr(err), 'Не удалось прочитать статус массового решения.');
      return null;
    }
  }

  async function enqueueAccepted(input: {
    readonly queueIntentKey: string;
    readonly acceptIntentKeys?: readonly string[] | undefined;
    readonly selectedTxIds?: readonly string[] | undefined;
  }): Promise<BulkQueueHandoffResult | null> {
    if (!opts.transport.enqueueToPostingQueue) {
      errorCode.value = 'aifina.bank.queue_transport_missing';
      errorMessage.value = 'Передача в очередь проведения не подключена.';
      status.value = 'unavailable';
      return null;
    }
    if (!scope.value.canEnqueue || scope.value.sessionExpired) {
      status.value = 'forbidden';
      errorCode.value = 'aifina.auth.forbidden';
      errorMessage.value = 'Передача в очередь требует отдельного права.';
      return null;
    }
    const rec = acceptRecord.value;
    const keys = input.acceptIntentKeys ?? (rec ? [rec.intentKey] : []);
    const txIds =
      input.selectedTxIds ??
      (rec ? rec.items.filter((i) => i.outcome === 'accepted').map((i) => i.txId) : []);
    if (keys.length === 0 || txIds.length === 0) {
      status.value = 'conflict';
      errorCode.value = 'aifina.bank.nothing_to_enqueue';
      errorMessage.value = 'Нет принятых строк для передачи в очередь.';
      return null;
    }
    pendingAttempt.value = {
      kind: 'enqueue',
      intentKey: input.queueIntentKey,
      orgId: scope.value.orgId,
      reviewId: rec?.reviewId ?? '',
      snapshotDigest: rec?.snapshotDigest ?? '',
      selectedTxIds: txIds,
      focusReturnKey: focusReturnKey.value,
      state: 'pending',
      recordedAtMs: clockMs(),
    };
    clearError();
    const req = beginRequest();
    status.value = 'loading';
    try {
      const handoff = await opts.transport.enqueueToPostingQueue(
        {
          orgId: scope.value.orgId,
          queueIntentKey: input.queueIntentKey,
          acceptIntentKeys: keys,
          selectedTxIds: txIds,
          queuedAtMs: clockMs(),
        },
        req.signal,
      );
      if (!isCurrent(req.seq, req.epoch)) return null;
      queueHandoff.value = handoff;
      pendingAttempt.value = null;
      noticeMessage.value = `Передано в очередь: ${handoff.linkedCount} черновиков, исключения открыты: ${handoff.exceptionCount}. Документы не проведены.`;
      status.value = 'ready';
      return handoff;
    } catch (err) {
      if (!isCurrent(req.seq, req.epoch)) return null;
      const e = asErr(err);
      if (isUnknownOutcome(e) && pendingAttempt.value) {
        pendingAttempt.value = { ...pendingAttempt.value, state: 'unknown_outcome' };
      }
      handleTransportError(e, 'Не удалось передать принятые строки в очередь.');
      return null;
    }
  }

  async function restoreFromRoute(search?: string): Promise<boolean> {
    const route = readBulkDecisionRoute(search);
    if (route.focusKey) {
      focusReturnKey.value = route.focusKey;
    }
    const targetKey =
      route.acceptIntentKey ||
      (pendingAttempt.value?.orgId === scope.value.orgId && pendingAttempt.value?.kind === 'accept'
        ? pendingAttempt.value.intentKey
        : '');
    if (!targetKey) return false;
    const rec = await recoverAcceptance(targetKey);
    if (rec && route.focusKey) {
      focusReturnKey.value = route.focusKey;
    }
    return rec !== null;
  }

  function returnToIndividualRows(): void {
    rollbackMode.value = true;
    requiresFreshConfirm.value = false;
    noticeMessage.value = 'Возврат к отдельным строкам с сохранением уже принятых решений.';
  }

  function dispose(): void {
    cancelActive();
  }

  return {
    scope,
    status,
    snapshot,
    comparison,
    acceptRecord,
    queueHandoff,
    selectedTxIds,
    currentProposals,
    pendingAttempt,
    errorCode,
    errorMessage,
    supportRef,
    noticeMessage,
    focusReturnKey,
    requiresFreshConfirm,
    rollbackMode,
    switchScope,
    setProposals,
    toggleCandidate,
    selectOnlyUnchanged,
    setFocusReturnKey,
    createSnapshot,
    compareCurrent,
    acceptSelected,
    recoverAcceptance,
    enqueueAccepted,
    restoreFromRoute,
    returnToIndividualRows,
    dispose,
  };
}

export function parseBucketMap(raw: unknown): Record<string, CurrencyBucketTotals> {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) return {};
  const out: Record<string, CurrencyBucketTotals> = {};
  for (const [key, val] of Object.entries(raw as Record<string, unknown>)) {
    if (typeof val !== 'object' || val === null || Array.isArray(val)) continue;
    const rec = val as Record<string, unknown>;
    const currency = (typeof rec['currency'] === 'string' && rec['currency'] ? rec['currency'] : key) as CurrencyCode;
    out[key] = {
      currency,
      count: typeof rec['count'] === 'number' && Number.isFinite(rec['count']) ? Math.trunc(rec['count']) : 0,
      outflowMinor: typeof rec['outflowMinor'] === 'string' ? rec['outflowMinor'] : '0',
      inflowMinor: typeof rec['inflowMinor'] === 'string' ? rec['inflowMinor'] : '0',
    };
  }
  return out;
}

export function parseWireMoney(minor: unknown, currency: unknown): MoneyDto {
  const m = typeof minor === 'string' ? minor : '0';
  const c = (typeof currency === 'string' && currency ? currency : 'RUB') as CurrencyCode;
  return parseMoneyDto({ minor: m, currency: c });
}
