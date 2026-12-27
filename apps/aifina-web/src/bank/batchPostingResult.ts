import { ref, shallowRef, type Ref, type ShallowRef } from 'vue';
import {
  formatMoneyDto,
  parseMoneyDto,
  type CurrencyCode,
  type MoneyDto,
} from '../transport/apiClient';

/** Row outcome union matching `aifina_docs::storage::posting_batch::BatchRowOutcome`. */
export type BatchRowOutcome =
  | {
      readonly kind: 'posted';
      readonly postingGroupId: string;
      readonly journalEntryId: string;
      readonly sealedEntryCount: number;
      readonly postedRevision: number;
    }
  | {
      readonly kind: 'period_closed';
      readonly period: string;
      readonly code: string;
      readonly detail: string;
    }
  | {
      readonly kind: 'version_drift';
      readonly expectedRevision: number;
      readonly actualRevision: number | null;
    }
  | {
      readonly kind: 'stopped_revoked';
      readonly code: string;
    }
  | {
      readonly kind: 'open';
      readonly reason: string | null;
    }
  | {
      readonly kind: 'failed';
      readonly code: string;
      readonly detail: string;
    };

/** One row aligned with `crates/aifina-store-sqlite/src/engines/bank/statement/posting_batch.rs`. */
export interface PostingBatchRowView {
  readonly txId: string;
  readonly draftId: string;
  readonly expectedRevision: number;
  readonly accountCode: string;
  readonly attemptKey: string;
  readonly postingDate: string;
  readonly amount: MoneyDto;
  readonly isCredit: boolean;
  readonly outcome: BatchRowOutcome;
}

/** Excluded exception item from statement review (3 exceptions in Z144/Z145). */
export interface BatchExceptionItem {
  readonly txId: string;
  readonly reason: string;
  readonly amount: MoneyDto;
}

/** Durable batch posting snapshot matching `PostingBatchRecord`. */
export interface PostingBatchSnapshot {
  readonly orgId: string;
  readonly version: number;
  readonly intentKey: string;
  readonly queueIntentKey: string;
  readonly priorBatchIntentKey: string | null;
  readonly confirmedDigest: string;
  readonly lastConfirmedVersion: string;
  readonly permissionVersion: string;
  readonly postingEnabled: boolean;
  readonly paymentCommandsIssued: number;
  readonly queueDraftCount: number;
  readonly exceptionItems: readonly BatchExceptionItem[];
  readonly rows: readonly PostingBatchRowView[];
  readonly lastRefusalReason: string | null;
}

/** Summary counters computed directly from durable rows (never double-counting). */
export interface PostingBatchCounters {
  readonly rowCount: number;
  readonly postedCount: number;
  readonly openCount: number;
  readonly periodClosedCount: number;
  readonly versionDriftCount: number;
  readonly stoppedRevokedCount: number;
  readonly failedCount: number;
  readonly unacceptedCount: number;
  readonly exceptionCount: number;
}

/** Filter applied in «Ожидают подтверждения» and post-disconnect recovery. */
export type BatchRowFilter = 'all' | 'posted' | 'open' | 'refused' | 'unaccepted';

/** View lifecycle status for the B57b batch posting outcome panel. */
export type BatchPostingViewStatus =
  | 'idle'
  | 'loading'
  | 'ready'
  | 'posting'
  | 'pending_recovery'
  | 'conflict'
  | 'forbidden'
  | 'unavailable'
  | 'not_found'
  | 'error';

/** Authenticated session scope passed into the controller. */
export interface BatchPostingScope {
  readonly orgId: string;
  readonly actorId: string;
  readonly roleId: string;
  readonly permissionVersion: string;
  readonly sessionExpired: boolean;
  readonly canRead: boolean;
  readonly canPost: boolean;
}

/** Structured transport error envelope from `aifina-api` / store. */
export interface BatchPostingTransportError {
  readonly status: number;
  readonly code: string;
  readonly message: string;
  readonly retryable?: boolean;
  readonly requestId?: string;
}

/** Pending/unknown_outcome record kept outside destroyed Vue panels. */
export interface BatchPendingAttempt {
  readonly intentKey: string;
  readonly orgId: string;
  readonly confirmedDigest: string;
  readonly lastConfirmedVersion: string;
  readonly focusReturnKey: string;
  readonly state: 'pending' | 'unknown_outcome';
  readonly recordedAtMs: number;
}

/** Backend transport port for reading history, queueing drafts, and executing separate batch post. */
export interface BatchPostingTransportPort {
  readBatchStatus(
    input: { readonly orgId: string; readonly intentKey: string },
    signal?: AbortSignal,
  ): Promise<PostingBatchSnapshot>;
  enqueueDrafts(
    input: {
      readonly orgId: string;
      readonly queueIntentKey: string;
      readonly expectedDigest: string;
      readonly acceptedTxIds: readonly string[];
      readonly acceptIntentKeys?: readonly string[] | undefined;
      readonly expectedDraftIds?: Readonly<Record<string, string>> | undefined;
      readonly queueEnabled?: boolean | undefined;
      readonly queuedAtMs?: number | undefined;
    },
    signal?: AbortSignal,
  ): Promise<PostingBatchSnapshot>;
  postConfirmedBatch(
    input: {
      readonly orgId: string;
      readonly intentKey: string;
      readonly queueIntentKey: string;
      readonly priorBatchIntentKey: string | null;
      readonly confirmedDigest: string;
      readonly items: readonly {
        readonly txId: string;
        readonly draftId: string;
        readonly expectedRevision: number;
        readonly accountCode: string;
        readonly attemptKey: string;
      }[];
      readonly postingEnabled: boolean;
    },
    signal?: AbortSignal,
  ): Promise<PostingBatchSnapshot>;
}

/** Direct-link query parameters for reload & focus restoration. */
export interface BatchPostingRouteState {
  readonly section: string;
  readonly intentKey: string;
  readonly filter: BatchRowFilter;
  readonly groupId: string;
  readonly focusKey: string;
}

const SAFE_TOKEN_RE = /^[A-Za-z0-9._:-]{1,96}$/;
const ALLOWED_FILTERS: readonly BatchRowFilter[] = [
  'all',
  'posted',
  'open',
  'refused',
  'unaccepted',
];

function sanitizeToken(raw: string | null | undefined): string {
  const trimmed = (raw ?? '').trim();
  return SAFE_TOKEN_RE.test(trimmed) ? trimmed : '';
}

function asTransportError(err: unknown): BatchPostingTransportError {
  if (err && typeof err === 'object') {
    const rec = err as Partial<BatchPostingTransportError>;
    if (typeof rec.status === 'number' && typeof rec.code === 'string' && typeof rec.message === 'string') {
      return {
        status: rec.status,
        code: rec.code,
        message: rec.message,
        ...(typeof rec.retryable === 'boolean' ? { retryable: rec.retryable } : {}),
        ...(typeof rec.requestId === 'string' ? { requestId: rec.requestId } : {}),
      };
    }
  }
  if (err instanceof Error) {
    return {
      status: 0,
      code: 'aifina.network.disconnected',
      message: err.message || 'Ответ потерян. Запросите журнал и восстановите остаток.',
      retryable: true,
    };
  }
  return {
    status: 0,
    code: 'aifina.network.disconnected',
    message: 'Ответ потерян.',
    retryable: true,
  };
}

/** Deterministic list digest preventing consent carry-over to a different or tampered list. */
export function computeClientListDigest(
  orgId: string,
  queueIntentKey: string,
  rows: readonly {
    readonly txId: string;
    readonly draftId: string;
    readonly expectedRevision: number;
    readonly accountCode: string;
  }[],
): string {
  const canonical = rows
    .map((r) => `${r.txId}:${r.draftId}:${r.expectedRevision}:${r.accountCode}`)
    .sort()
    .join('|');
  return `${orgId}|${queueIntentKey}|${canonical}`;
}

/** Computes exact per-outcome row counts without mutating state. */
export function computeBatchCounters(snap: PostingBatchSnapshot | null): PostingBatchCounters {
  if (!snap) {
    return {
      rowCount: 0,
      postedCount: 0,
      openCount: 0,
      periodClosedCount: 0,
      versionDriftCount: 0,
      stoppedRevokedCount: 0,
      failedCount: 0,
      unacceptedCount: 0,
      exceptionCount: 0,
    };
  }
  let postedCount = 0;
  let openCount = 0;
  let periodClosedCount = 0;
  let versionDriftCount = 0;
  let stoppedRevokedCount = 0;
  let failedCount = 0;
  for (const r of snap.rows) {
    switch (r.outcome.kind) {
      case 'posted':
        postedCount++;
        break;
      case 'open':
        openCount++;
        break;
      case 'period_closed':
        periodClosedCount++;
        break;
      case 'version_drift':
        versionDriftCount++;
        break;
      case 'stopped_revoked':
        stoppedRevokedCount++;
        break;
      case 'failed':
        failedCount++;
        break;
    }
  }
  return {
    rowCount: snap.rows.length,
    postedCount,
    openCount,
    periodClosedCount,
    versionDriftCount,
    stoppedRevokedCount,
    failedCount,
    unacceptedCount: snap.rows.length - postedCount,
    exceptionCount: snap.exceptionItems.length,
  };
}

/** Formats money DTO using the shared strict parser/formatter. */
export function formatBatchMoney(amount: MoneyDto): string {
  const dto = parseMoneyDto({
    minor: String(amount.minor).trim(),
    currency: amount.currency as CurrencyCode,
  });
  return formatMoneyDto(dto);
}

/** Reads direct-link query parameters safely without throwing on malformed input. */
export function readBatchPostingRoute(search?: string): BatchPostingRouteState {
  const rawSearch = search ?? (typeof window !== 'undefined' ? window.location.search : '');
  const params = new URLSearchParams(rawSearch);
  const rawFilter = sanitizeToken(params.get('batchFilter')) as BatchRowFilter;
  return {
    section: sanitizeToken(params.get('section')),
    intentKey: sanitizeToken(params.get('batchKey')),
    filter: ALLOWED_FILTERS.includes(rawFilter) ? rawFilter : 'all',
    groupId: sanitizeToken(params.get('groupId')),
    focusKey: sanitizeToken(params.get('focusKey')),
  };
}

/** Writes direct-link query parameters while preserving unrelated params. */
export function writeBatchPostingRoute(
  next: Partial<BatchPostingRouteState>,
  mode: 'replace' | 'push' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  const map: readonly [keyof BatchPostingRouteState, string][] = [
    ['section', 'section'],
    ['intentKey', 'batchKey'],
    ['filter', 'batchFilter'],
    ['groupId', 'groupId'],
    ['focusKey', 'focusKey'],
  ];
  let changed = false;
  for (const [k, param] of map) {
    if (!(k in next)) continue;
    const raw = next[k];
    const clean = k === 'filter' && raw === 'all' ? '' : sanitizeToken(raw);
    const prev = url.searchParams.get(param) ?? '';
    if (clean !== prev) {
      if (clean) url.searchParams.set(param, clean);
      else url.searchParams.delete(param);
      changed = true;
    }
  }
  if (!changed) return;
  const target = `${url.pathname}${url.search}${url.hash}`;
  if (mode === 'push') window.history.pushState({ afBatchKey: next.intentKey ?? '' }, '', target);
  else window.history.replaceState(window.history.state, '', target);
}

/** Options to instantiate the B57b confirmed batch posting controller. */
export interface BatchPostingControllerOptions {
  readonly transport: BatchPostingTransportPort;
  readonly initialScope: BatchPostingScope;
  readonly rollbackMode?: boolean;
  readonly clockMs?: () => number;
}

/** Stateful controller surviving panel unmounts & resizes for pending batch keys. */
export interface BatchPostingController {
  readonly status: Ref<BatchPostingViewStatus>;
  readonly scope: ShallowRef<BatchPostingScope>;
  readonly snapshot: ShallowRef<PostingBatchSnapshot | null>;
  readonly filter: Ref<BatchRowFilter>;
  readonly consentDigest: Ref<string>;
  readonly activeGroupId: Ref<string>;
  readonly activeRefusalTxId: Ref<string>;
  readonly pendingAttempt: ShallowRef<BatchPendingAttempt | null>;
  readonly focusTargetKey: Ref<string>;
  readonly errorCode: Ref<string>;
  readonly errorMessage: Ref<string>;
  readonly noticeMessage: Ref<string>;
  readonly supportRef: Ref<string>;
  readonly rollbackMode: Ref<boolean>;
  readonly recoveryDurationSecs: Ref<string>;
  readonly postCallCount: Ref<number>;
  openBatchHistory(intentKey: string): Promise<boolean>;
  grantExplicitConsentForCurrentList(): boolean;
  enqueueAcceptedDrafts(queueIntentKey: string, acceptedTxIds: readonly string[]): Promise<boolean>;
  executeConfirmedPost(
    intentKey: string,
    opts?: {
      readonly expectedDigest?: string;
      readonly overrideItems?: readonly PostingBatchRowView[];
      readonly priorBatchIntentKey?: string | null;
    },
  ): Promise<boolean>;
  setFilter(next: BatchRowFilter): void;
  jumpToPostingGroup(groupId: string): void;
  jumpToPeriodRefusal(txId: string): void;
  switchScope(nextScope: BatchPostingScope): void;
  expireSession(): void;
  restoreSession(nextScope: BatchPostingScope): Promise<boolean>;
  restoreFromRoute(search?: string): Promise<boolean>;
  scrubForRevocation(message?: string, permissionVersion?: string): void;
  dispose(): void;
}

/** Creates the B57b controller — re-opening history is strictly read-only and never posts. */
export function createBatchPostingController(
  opts: BatchPostingControllerOptions,
): BatchPostingController {
  const clockMs = opts.clockMs ?? (() => Date.now());
  const status = ref<BatchPostingViewStatus>('idle');
  const scope = shallowRef<BatchPostingScope>(opts.initialScope);
  const snapshot = shallowRef<PostingBatchSnapshot | null>(null);
  const filter = ref<BatchRowFilter>('all');
  const consentDigest = ref('');
  const activeGroupId = ref('');
  const activeRefusalTxId = ref('');
  const pendingAttempt = shallowRef<BatchPendingAttempt | null>(null);
  const focusTargetKey = ref('');
  const errorCode = ref('');
  const errorMessage = ref('');
  const noticeMessage = ref('');
  const supportRef = ref('');
  const rollbackMode = ref(Boolean(opts.rollbackMode));
  const recoveryDurationSecs = ref('');
  const postCallCount = ref(0);

  let requestSeq = 0;
  let activeAbort: AbortController | null = null;
  let disposed = false;

  const isCurrent = (seq: number, expectedOrg: string, expectedPerm: string): boolean =>
    !disposed &&
    seq === requestSeq &&
    scope.value.orgId === expectedOrg &&
    scope.value.permissionVersion === expectedPerm;

  const nextAbort = (): AbortController => {
    activeAbort?.abort();
    const ctrl = new AbortController();
    activeAbort = ctrl;
    return ctrl;
  };

  const scrubForRevocation = (
    message = 'Доступ к составу пакета отозван. Принятые строки сохранены, чужой состав скрыт.',
    permissionVersion?: string,
  ): void => {
    activeAbort?.abort();
    activeAbort = null;
    requestSeq++;
    snapshot.value = null;
    consentDigest.value = '';
    activeGroupId.value = '';
    activeRefusalTxId.value = '';
    pendingAttempt.value = null;
    noticeMessage.value = '';
    if (permissionVersion) {
      scope.value = { ...scope.value, permissionVersion, canRead: false, canPost: false };
    }
    status.value = 'forbidden';
    errorCode.value = 'aifina.auth.permission_revoked';
    errorMessage.value = message;
    writeBatchPostingRoute({ intentKey: '', groupId: '', focusKey: '' }, 'replace');
  };

  const applySnapshot = (snap: PostingBatchSnapshot): boolean => {
    if (snap.orgId !== scope.value.orgId) {
      scrubForRevocation('Обнаружено несоответствие организации. Состав скрыт.');
      return false;
    }
    if (
      scope.value.permissionVersion &&
      snap.permissionVersion &&
      snap.permissionVersion !== scope.value.permissionVersion
    ) {
      scrubForRevocation('Версия прав изменилась. Повторите вход для просмотра журнала.', snap.permissionVersion);
      return false;
    }
    // If the confirmed list digest drifted, invalidate any previous consent immediately!
    if (consentDigest.value && consentDigest.value !== snap.confirmedDigest) {
      consentDigest.value = '';
    }
    snapshot.value = snap;
    status.value = 'ready';
    errorCode.value = '';
    errorMessage.value = '';
    supportRef.value = '';
    writeBatchPostingRoute(
      {
        section: 'approvals',
        intentKey: snap.intentKey,
        filter: filter.value,
      },
      'replace',
    );
    return true;
  };

  const openBatchHistory: BatchPostingController['openBatchHistory'] = async (intentKey) => {
    if (scope.value.sessionExpired) {
      expireSession();
      return false;
    }
    if (!scope.value.canRead) {
      scrubForRevocation('Нет права на просмотр журнала проведения.');
      return false;
    }
    const cleanKey = sanitizeToken(intentKey);
    if (!cleanKey) {
      status.value = 'not_found';
      errorMessage.value = 'Некорректный ключ пакета.';
      return false;
    }
    const startedMs = clockMs();
    const seq = ++requestSeq;
    const expectedOrg = scope.value.orgId;
    const expectedPerm = scope.value.permissionVersion;
    const ctrl = nextAbort();
    status.value = 'loading';
    errorMessage.value = '';
    try {
      // Strictly read-only — reopening history NEVER triggers posting!
      const snap = await opts.transport.readBatchStatus(
        { orgId: expectedOrg, intentKey: cleanKey },
        ctrl.signal,
      );
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      const ok = applySnapshot(snap);
      if (ok) {
        recoveryDurationSecs.value = ((clockMs() - startedMs) / 1000).toFixed(4);
        pendingAttempt.value = null;
        const counts = computeBatchCounters(snap);
        noticeMessage.value = `Журнал прочитан без проведения: принято ${counts.postedCount}, остаток ${counts.unacceptedCount}.`;
      }
      return ok;
    } catch (err) {
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      const prob = asTransportError(err);
      supportRef.value = prob.requestId ?? '';
      if (prob.status === 401) {
        expireSession();
        return false;
      }
      if (prob.status === 403 || prob.code.startsWith('aifina.auth.')) {
        scrubForRevocation(prob.message);
        return false;
      }
      if (prob.status === 404) {
        snapshot.value = null;
        status.value = 'not_found';
        errorCode.value = prob.code;
        errorMessage.value = 'Пакет проведения не найден. Подстановка другого списка запрещена.';
        return false;
      }
      status.value = prob.status === 503 ? 'unavailable' : 'error';
      errorCode.value = prob.code;
      errorMessage.value = prob.message;
      return false;
    }
  };

  const grantExplicitConsentForCurrentList = (): boolean => {
    const snap = snapshot.value;
    if (!snap) return false;
    consentDigest.value = snap.confirmedDigest;
    noticeMessage.value = `Подтверждение привязано к точному составу (${snap.confirmedDigest}).`;
    return true;
  };

  const enqueueAcceptedDrafts: BatchPostingController['enqueueAcceptedDrafts'] = async (
    queueIntentKey,
    acceptedTxIds,
  ) => {
    if (scope.value.sessionExpired) {
      expireSession();
      return false;
    }
    if (!scope.value.canRead) {
      scrubForRevocation('Нет доступа к очереди проведения.');
      return false;
    }
    const snap = snapshot.value;
    const expectedDigest = consentDigest.value || snap?.confirmedDigest || '';
    const seq = ++requestSeq;
    const expectedOrg = scope.value.orgId;
    const expectedPerm = scope.value.permissionVersion;
    const ctrl = nextAbort();
    status.value = 'loading';
    try {
      const updated = await opts.transport.enqueueDrafts(
        {
          orgId: expectedOrg,
          queueIntentKey,
          expectedDigest,
          acceptedTxIds,
        },
        ctrl.signal,
      );
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      const ok = applySnapshot(updated);
      if (ok) {
        noticeMessage.value = `В очередь передано черновиков: ${updated.queueDraftCount}. Передача не проводит документы.`;
      }
      return ok;
    } catch (err) {
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      const prob = asTransportError(err);
      if (prob.status === 0 || prob.retryable) {
        pendingAttempt.value = {
          intentKey: queueIntentKey,
          orgId: expectedOrg,
          confirmedDigest: expectedDigest,
          lastConfirmedVersion: snap?.lastConfirmedVersion ?? '',
          focusReturnKey: 'queue:enqueue',
          state: 'unknown_outcome',
          recordedAtMs: clockMs(),
        };
        status.value = 'pending_recovery';
        errorCode.value = prob.code;
        errorMessage.value = 'Обрыв при передаче в очередь. Повторите для создания недостающих черновиков.';
        return false;
      }
      if (prob.status === 403) {
        scrubForRevocation(prob.message);
        return false;
      }
      status.value = prob.status === 503 ? 'unavailable' : 'error';
      errorCode.value = prob.code;
      errorMessage.value = prob.message;
      return false;
    }
  };

  const executeConfirmedPost: BatchPostingController['executeConfirmedPost'] = async (
    intentKey,
    execOpts,
  ) => {
    if (scope.value.sessionExpired) {
      expireSession();
      return false;
    }
    if (!scope.value.canPost) {
      scrubForRevocation('Недостаточно прав doc.primary.post для проведения списка.');
      return false;
    }
    const snap = snapshot.value;
    if (!snap) return false;
    if (rollbackMode.value || !snap.postingEnabled) {
      status.value = 'unavailable';
      errorCode.value = 'aifina.bank.posting_batch_disabled';
      errorMessage.value =
        'Массовая команда отключена (режим отката). Ссылки на уже принятые группы сохранены.';
      return false;
    }
    const items = execOpts?.overrideItems ?? snap.rows;
    const suppliedDigest = execOpts?.expectedDigest ?? consentDigest.value;
    if (!suppliedDigest) {
      status.value = 'conflict';
      errorCode.value = 'aifina.bank.consent_required';
      errorMessage.value = 'Требуется явное подтверждение именно текущего состава списка.';
      return false;
    }
    // Reject carrying consent over to a different list or tampered document key.
    if (suppliedDigest !== snap.confirmedDigest || execOpts?.overrideItems) {
      const actualDigest = computeClientListDigest(
        scope.value.orgId,
        snap.queueIntentKey,
        items,
      );
      if (suppliedDigest !== snap.confirmedDigest || actualDigest !== computeClientListDigest(scope.value.orgId, snap.queueIntentKey, snap.rows)) {
        status.value = 'conflict';
        errorCode.value = 'aifina.bank.digest_mismatch';
        errorMessage.value =
          'Перенос согласия на другой список или подмена ключа документа запрещены.';
        return false;
      }
    }

    const seq = ++requestSeq;
    const expectedOrg = scope.value.orgId;
    const expectedPerm = scope.value.permissionVersion;
    const ctrl = nextAbort();
    pendingAttempt.value = {
      intentKey,
      orgId: expectedOrg,
      confirmedDigest: suppliedDigest,
      lastConfirmedVersion: snap.lastConfirmedVersion,
      focusReturnKey: `batch:${intentKey}`,
      state: 'pending',
      recordedAtMs: clockMs(),
    };
    writeBatchPostingRoute({ intentKey, focusKey: `batch:${intentKey}` }, 'replace');
    status.value = 'posting';
    errorMessage.value = '';
    postCallCount.value += 1;
    try {
      const updated = await opts.transport.postConfirmedBatch(
        {
          orgId: expectedOrg,
          intentKey,
          queueIntentKey: snap.queueIntentKey,
          priorBatchIntentKey: execOpts?.priorBatchIntentKey ?? null,
          confirmedDigest: suppliedDigest,
          items: items.map((r) => ({
            txId: r.txId,
            draftId: r.draftId,
            expectedRevision: r.expectedRevision,
            accountCode: r.accountCode,
            attemptKey: r.attemptKey,
          })),
          postingEnabled: true,
        },
        ctrl.signal,
      );
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      pendingAttempt.value = null;
      const ok = applySnapshot(updated);
      if (ok) {
        const c = computeBatchCounters(updated);
        noticeMessage.value = `Принято групп: ${c.postedCount}, отказов: ${c.periodClosedCount + c.versionDriftCount + c.failedCount}, остаток: ${c.openCount}.`;
      }
      return ok;
    } catch (err) {
      if (!isCurrent(seq, expectedOrg, expectedPerm)) return false;
      const prob = asTransportError(err);
      supportRef.value = prob.requestId ?? '';
      if (prob.status === 401) {
        expireSession();
        return false;
      }
      if (prob.status === 403 || prob.code.startsWith('aifina.auth.')) {
        pendingAttempt.value = null;
        scrubForRevocation(prob.message);
        return false;
      }
      if (prob.status === 409 || prob.code.includes('digest')) {
        pendingAttempt.value = null;
        status.value = 'conflict';
        errorCode.value = prob.code;
        errorMessage.value = `${prob.message} (попытка: ${intentKey}, версия: ${snap.lastConfirmedVersion})`;
        return false;
      }
      if (prob.status === 0 || prob.retryable) {
        pendingAttempt.value = {
          intentKey,
          orgId: expectedOrg,
          confirmedDigest: suppliedDigest,
          lastConfirmedVersion: snap.lastConfirmedVersion,
          focusReturnKey: `batch:${intentKey}`,
          state: 'unknown_outcome',
          recordedAtMs: clockMs(),
        };
        status.value = 'pending_recovery';
        errorCode.value = prob.code;
        errorMessage.value =
          'Ответ потерян. Запросите журнал для восстановления уже принятых строк и остатка.';
        return false;
      }
      pendingAttempt.value = null;
      status.value = prob.status === 503 ? 'unavailable' : 'error';
      errorCode.value = prob.code;
      errorMessage.value = prob.message;
      return false;
    }
  };

  const setFilter = (next: BatchRowFilter): void => {
    filter.value = next;
    writeBatchPostingRoute({ filter: next }, 'replace');
  };

  const jumpToPostingGroup = (groupId: string): void => {
    activeGroupId.value = groupId;
    activeRefusalTxId.value = '';
    focusTargetKey.value = `group:${groupId}`;
    writeBatchPostingRoute({ groupId, focusKey: `group:${groupId}` }, 'push');
  };

  const jumpToPeriodRefusal = (txId: string): void => {
    activeRefusalTxId.value = txId;
    focusTargetKey.value = `refusal:${txId}`;
    writeBatchPostingRoute({ focusKey: `refusal:${txId}` }, 'push');
  };

  const switchScope = (nextScope: BatchPostingScope): void => {
    const orgChanged = nextScope.orgId !== scope.value.orgId;
    const roleChanged = nextScope.roleId !== scope.value.roleId;
    const permChanged = nextScope.permissionVersion !== scope.value.permissionVersion;
    activeAbort?.abort();
    activeAbort = null;
    requestSeq++;
    scope.value = nextScope;
    if (orgChanged || roleChanged || permChanged || !nextScope.canRead) {
      snapshot.value = null;
      consentDigest.value = '';
      activeGroupId.value = '';
      activeRefusalTxId.value = '';
      pendingAttempt.value = null;
      focusTargetKey.value = '';
      noticeMessage.value = '';
      status.value = nextScope.canRead ? 'idle' : 'forbidden';
      errorMessage.value = nextScope.canRead
        ? permChanged
          ? 'Версия прав изменилась. Откройте журнал заново.'
          : ''
        : 'Доступ к составу компании отсутствует.';
      writeBatchPostingRoute({ intentKey: '', groupId: '', focusKey: '' }, 'replace');
    }
  };

  const expireSession = (): void => {
    const returnKey = pendingAttempt.value?.focusReturnKey || focusTargetKey.value;
    activeAbort?.abort();
    activeAbort = null;
    requestSeq++;
    scope.value = { ...scope.value, sessionExpired: true };
    snapshot.value = null;
    focusTargetKey.value = returnKey;
    status.value = 'forbidden';
    errorCode.value = 'aifina.auth.session_expired';
    errorMessage.value = 'Сессия истекла. Войдите в разрешённой компании для возврата фокуса по ключу.';
  };

  const restoreSession: BatchPostingController['restoreSession'] = async (nextScope) => {
    if (nextScope.orgId !== scope.value.orgId) {
      switchScope(nextScope);
      return false;
    }
    if (!nextScope.canRead) {
      scrubForRevocation('Права отозваны после повторного входа.', nextScope.permissionVersion);
      return false;
    }
    scope.value = { ...nextScope, sessionExpired: false };
    const savedKey = pendingAttempt.value?.intentKey ?? readBatchPostingRoute().intentKey;
    const savedFocus = pendingAttempt.value?.focusReturnKey || focusTargetKey.value;
    if (savedKey) {
      const ok = await openBatchHistory(savedKey);
      if (savedFocus) focusTargetKey.value = savedFocus;
      return ok;
    }
    status.value = 'idle';
    return true;
  };

  const restoreFromRoute = async (search?: string): Promise<boolean> => {
    const route = readBatchPostingRoute(search);
    filter.value = route.filter;
    if (route.groupId) activeGroupId.value = route.groupId;
    if (route.intentKey) {
      const ok = await openBatchHistory(route.intentKey);
      if (ok && route.focusKey) focusTargetKey.value = route.focusKey;
      return ok;
    }
    return false;
  };

  const dispose = (): void => {
    disposed = true;
    activeAbort?.abort();
    activeAbort = null;
  };

  return {
    status,
    scope,
    snapshot,
    filter,
    consentDigest,
    activeGroupId,
    activeRefusalTxId,
    pendingAttempt,
    focusTargetKey,
    errorCode,
    errorMessage,
    noticeMessage,
    supportRef,
    rollbackMode,
    recoveryDurationSecs,
    postCallCount,
    openBatchHistory,
    grantExplicitConsentForCurrentList,
    enqueueAcceptedDrafts,
    executeConfirmedPost,
    setFilter,
    jumpToPostingGroup,
    jumpToPeriodRefusal,
    switchScope,
    expireSession,
    restoreSession,
    restoreFromRoute,
    scrubForRevocation,
    dispose,
  };
}
