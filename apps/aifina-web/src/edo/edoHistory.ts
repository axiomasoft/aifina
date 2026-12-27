import { ref, shallowRef, type Ref, type ShallowRef } from 'vue';

export type EdoArtifactKind = 'scan' | 'edo_original' | 'printed_view';

export type EdoHistoryViewStatus =
  | 'idle'
  | 'loading'
  | 'empty'
  | 'ready'
  | 'pending_queue_check'
  | 'gateway_unavailable'
  | 'conflict'
  | 'forbidden'
  | 'error';

/** Monotonic lifecycle rank mirroring `crates/aifina-store-sqlite/src/engines/edo_history.rs::state_rank`. */
export function edoOperatorStateRank(state: string): number | null {
  switch (state) {
    case 'IN_RECEIVED_RAW':
    case 'QUEUED':
      return 0;
    case 'OPERATOR_ACCEPTED':
    case 'DELIVERED':
    case 'DELIVERY_CONFIRMED':
    case 'OUT_DELIVERED':
      return 1;
    case 'QUARANTINED_BY_OPERATOR':
    case 'IN_HOLD_MCHD_2007':
    case 'DISCREPANCY':
    case 'CLARIFY_REQUESTED':
    case 'US2999':
      return 2;
    case 'FINAL_REJECTED':
    case 'REJECTED':
    case 'ANNULLED':
    case 'CANCELLED':
      return 3;
    default:
      return null;
  }
}

/** Late replays never downgrade terminal or discrepancy states (`edo_history.rs::resolve_next_state`). */
export function resolveNextMonotonicEdoState(previous: string, incoming: string): string {
  if (!previous || previous === incoming) return incoming;
  const prevRank = edoOperatorStateRank(previous);
  const incRank = edoOperatorStateRank(incoming);
  if (prevRank === null || incRank === null) return previous;
  return incRank > prevRank ? incoming : previous;
}

export function edoStateLabelRu(state: string): string {
  switch (state) {
    case 'IN_RECEIVED_RAW':
      return 'Получен от оператора';
    case 'QUEUED':
    case 'PENDING':
      return 'В очереди отправки';
    case 'DONE':
      return 'Передано в транспорт (ожидает квитанцию)';
    case 'OPERATOR_ACCEPTED':
      return 'Принят оператором';
    case 'DELIVERED':
    case 'DELIVERY_CONFIRMED':
    case 'OUT_DELIVERED':
      return 'Доставка подтверждена';
    case 'DISCREPANCY':
    case 'CLARIFY_REQUESTED':
    case 'US2999':
      return 'Расхождение / уточнение';
    case 'QUARANTINED_BY_OPERATOR':
    case 'IN_HOLD_MCHD_2007':
      return 'Удержание (МЧД)';
    case 'FINAL_REJECTED':
    case 'REJECTED':
      return 'Окончательный отказ';
    case 'ANNULLED':
    case 'CANCELLED':
      return 'Аннулирован';
    default:
      return state || '—';
  }
}

export interface EdoTitleRecord {
  readonly envelopeId: string;
  readonly entityId: string;
  readonly participant: string;
  readonly custodyRefs: readonly string[];
  readonly state: string;
  readonly occurredAt: string | null;
}

export interface EdoEventHistoryPoint {
  readonly state: string;
  readonly occurredAt: string;
}

export interface EdoReceiptRecord {
  readonly envelopeId: string;
  readonly operatorCode: string;
  readonly boxId: string;
  readonly documentId: string | null;
  readonly participant: string;
  readonly messageId: string;
  readonly entityId: string;
  readonly state: string;
  readonly kind: string;
  readonly rank: number | null;
  readonly custodyRefs: readonly string[];
  readonly occurredAt: string | null;
  readonly eventHistory: readonly EdoEventHistoryPoint[];
}

export interface EdoDeliveryRecord {
  readonly deliveryKey: string;
  readonly jobId: string;
  readonly state: string;
  readonly documentId: string | null;
  readonly envelopeId: string | null;
  readonly operatorCode: string;
  readonly boxId: string;
  readonly lastExchangeAt: string | null;
  readonly reason: string | null;
  readonly deliveryConfirmed: boolean;
}

/** Response projection matching `edo_history.rs::reconstruct`. */
export interface EdoHistorySnapshot {
  readonly documentId: string | null;
  readonly recipient: string | null;
  readonly effectiveState: string | null;
  readonly requiresReconciliation: boolean;
  readonly titles: readonly EdoTitleRecord[];
  readonly receipts: readonly EdoReceiptRecord[];
  readonly deliveries: readonly EdoDeliveryRecord[];
  readonly ledgerEffectsFromNotifications: number;
  readonly postingRequiresSeparateCommand: boolean;
  readonly lastExchangeAt: string | null;
  readonly scanRef?: string | undefined;
  readonly originalRef?: string | undefined;
  readonly printedViewRef?: string | undefined;
}

export interface EdoHistoryScope {
  readonly orgId: string;
  readonly actorId: string;
  readonly roleId: string;
  readonly permissionVersion: string;
  readonly sessionExpired: boolean;
  readonly canRead: boolean;
  readonly canReply: boolean;
  readonly sendEnabled: boolean;
}

export interface EdoHistoryTransportError {
  readonly status: number;
  readonly code: string;
  readonly message: string;
  readonly retryable?: boolean | undefined;
  readonly requestId?: string | undefined;
  readonly lastExchangeAt?: string | null | undefined;
}

/** Pending/unknown_outcome record kept outside destroyed Vue panels. */
export interface EdoPendingDeliveryAttempt {
  readonly kind: 'sync' | 'reply';
  readonly attemptKey: string;
  readonly deliveryKey: string;
  readonly orgId: string;
  readonly envelopeId: string;
  readonly focusReturnKey: string;
  readonly state: 'pending' | 'unknown_outcome';
  readonly recordedAtMs: number;
}

export interface EdoSyncResult {
  readonly jobId: string;
  readonly deliveryKey: string;
  readonly status: string;
}

export interface EdoReplyResult {
  readonly jobId: string;
  readonly deliveryKey: string;
  readonly status: string;
  readonly deliveryConfirmed: boolean;
  readonly envelopeId: string;
  readonly operatorCode: string;
  readonly recipient: string;
  readonly code: string;
}

export interface EdoHistoryTransportPort {
  readHistory(
    input: { readonly orgId: string; readonly documentId?: string | undefined },
    signal?: AbortSignal,
  ): Promise<EdoHistorySnapshot>;
  readDeliveries(
    input: { readonly orgId: string },
    signal?: AbortSignal,
  ): Promise<readonly EdoDeliveryRecord[]>;
  lookupDelivery(
    input: { readonly orgId: string; readonly deliveryKey: string },
    signal?: AbortSignal,
  ): Promise<EdoDeliveryRecord>;
  triggerSync(
    input: {
      readonly orgId: string;
      readonly attemptKey: string;
      readonly operatorCode: string;
      readonly boxId: string;
    },
    signal?: AbortSignal,
  ): Promise<EdoSyncResult>;
  sendUniversalMessage(
    input: {
      readonly orgId: string;
      readonly envelopeId: string;
      readonly attemptKey: string;
      readonly code: string;
      readonly reasonText?: string | undefined;
      readonly legacyReceipt?: readonly [string, string] | undefined;
      readonly humanActorProof?: string | undefined;
    },
    signal?: AbortSignal,
  ): Promise<EdoReplyResult>;
}

function asErr(err: unknown): EdoHistoryTransportError {
  if (typeof err === 'object' && err !== null && 'status' in err && 'code' in err && 'message' in err) {
    return err as EdoHistoryTransportError;
  }
  return {
    status: 500,
    code: 'aifina.edo.client_error',
    message: err instanceof Error ? err.message : 'Неожиданная ошибка ЭДО',
    retryable: false,
  };
}

function isUnknownOutcome(err: EdoHistoryTransportError): boolean {
  return err.status === 0 || err.status === 408 || err.status === 502 || err.status === 504;
}

export interface EdoHistoryRouteState {
  readonly section: string;
  readonly documentId: string;
  readonly deliveryKey: string;
  readonly focusKey: string;
}

function sanitizeRouteToken(raw: string | null | undefined): string {
  const s = (raw ?? '').trim();
  if (!s || s.length > 160) return '';
  return /^[A-Za-z0-9_.:-]+$/.test(s) ? s : '';
}

/** Reads direct-link parameters for EDO exchange history without throwing on malformed input. */
export function readEdoHistoryRoute(search?: string): EdoHistoryRouteState {
  const rawSearch = search ?? (typeof window !== 'undefined' ? window.location.search : '');
  const params = new URLSearchParams(rawSearch);
  return {
    section: sanitizeRouteToken(params.get('section')),
    documentId: sanitizeRouteToken(params.get('edoDoc')),
    deliveryKey: sanitizeRouteToken(params.get('edoDelivery')),
    focusKey: sanitizeRouteToken(params.get('edoFocus')),
  };
}

/** Writes direct-link parameters without dropping unrelated query parameters. */
export function writeEdoHistoryRoute(
  next: Partial<EdoHistoryRouteState>,
  mode: 'replace' | 'push' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  const map: readonly [keyof EdoHistoryRouteState, string][] = [
    ['section', 'section'],
    ['documentId', 'edoDoc'],
    ['deliveryKey', 'edoDelivery'],
    ['focusKey', 'edoFocus'],
  ];
  let changed = false;
  for (const [k, param] of map) {
    if (!(k in next)) continue;
    const clean = sanitizeRouteToken(next[k]);
    const prev = url.searchParams.get(param) ?? '';
    if (clean !== prev) {
      if (clean) url.searchParams.set(param, clean);
      else url.searchParams.delete(param);
      changed = true;
    }
  }
  if (!changed) return;
  const target = `${url.pathname}${url.search}${url.hash}`;
  if (mode === 'push') window.history.pushState({ afEdoDoc: next.documentId ?? '' }, '', target);
  else window.history.replaceState(window.history.state, '', target);
}

export interface EdoHistoryControllerOptions {
  readonly transport: EdoHistoryTransportPort;
  readonly initialScope: EdoHistoryScope;
  readonly clockMs?: () => number;
}

export interface EdoHistoryController {
  readonly scope: Ref<EdoHistoryScope>;
  readonly status: Ref<EdoHistoryViewStatus>;
  readonly snapshot: ShallowRef<EdoHistorySnapshot | null>;
  readonly deliveries: ShallowRef<readonly EdoDeliveryRecord[]>;
  readonly selectedDelivery: ShallowRef<EdoDeliveryRecord | null>;
  readonly lastSyncAt: Ref<string | null>;
  readonly activeArtifact: Ref<{ readonly kind: EdoArtifactKind; readonly ref: string } | null>;
  readonly pendingAttempt: ShallowRef<EdoPendingDeliveryAttempt | null>;
  readonly errorCode: Ref<string>;
  readonly errorMessage: Ref<string>;
  readonly supportRef: Ref<string>;
  readonly noticeMessage: Ref<string>;
  readonly focusReturnKey: Ref<string>;
  readonly sendDisabledRollback: Ref<boolean>;
  switchScope(next: EdoHistoryScope): void;
  loadHistory(documentId?: string): Promise<EdoHistorySnapshot | null>;
  checkQueue(deliveryKey?: string): Promise<readonly EdoDeliveryRecord[]>;
  triggerSync(input: {
    readonly attemptKey: string;
    readonly operatorCode: string;
    readonly boxId: string;
  }): Promise<EdoSyncResult | null>;
  sendReply(input: {
    readonly envelopeId: string;
    readonly attemptKey: string;
    readonly code: string;
    readonly reasonText?: string | undefined;
    readonly legacyReceipt?: readonly [string, string] | undefined;
    readonly humanActorProof?: string | undefined;
  }): Promise<EdoReplyResult | null>;
  openArtifact(kind: EdoArtifactKind, refUri: string): void;
  restoreFromRoute(search?: string): Promise<boolean>;
  restoreSession(next: EdoHistoryScope, search?: string): Promise<boolean>;
  dispose(): void;
}

/**
 * State controller for B64b («Электронные документы → Сопоставить» & exchange history).
 * Guarantees:
 * - Separate actions for scan, EDO original, and printed representation.
 * - Gateway outage (503) surfaces reason + `lastExchangeAt` and keeps mailbox check available.
 * - Unknown delivery outcome after enqueue blocks blind resend and directs user to queue check.
 * - Role revocation or org switch immediately clears details while preserving same-org recovery key.
 * - Operator notifications never mutate ledger entries (`ledgerEffectsFromNotifications === 0`).
 */
export function createEdoHistoryController(opts: EdoHistoryControllerOptions): EdoHistoryController {
  const clockMs = opts.clockMs ?? (() => Date.now());
  const scope = ref<EdoHistoryScope>(opts.initialScope);
  const status = ref<EdoHistoryViewStatus>('idle');
  const snapshot = shallowRef<EdoHistorySnapshot | null>(null);
  const deliveries = shallowRef<readonly EdoDeliveryRecord[]>([]);
  const selectedDelivery = shallowRef<EdoDeliveryRecord | null>(null);
  const lastSyncAt = ref<string | null>(null);
  const activeArtifact = ref<{ readonly kind: EdoArtifactKind; readonly ref: string } | null>(null);
  const pendingAttempt = shallowRef<EdoPendingDeliveryAttempt | null>(null);
  const errorCode = ref('');
  const errorMessage = ref('');
  const supportRef = ref('');
  const noticeMessage = ref('');
  const focusReturnKey = ref('');
  const sendDisabledRollback = ref(!opts.initialScope.sendEnabled);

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
    deliveries.value = [];
    selectedDelivery.value = null;
    activeArtifact.value = null;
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

  function handleError(err: EdoHistoryTransportError, fallback: string): void {
    errorCode.value = err.code;
    errorMessage.value = err.message || fallback;
    supportRef.value = err.requestId ?? '';
    if (err.lastExchangeAt) {
      lastSyncAt.value = err.lastExchangeAt;
    }
    if (err.status === 403) {
      scrubData();
      status.value = 'forbidden';
    } else if (err.status === 503) {
      status.value = 'gateway_unavailable';
      noticeMessage.value = `Шлюз ЭДО недоступен. Последний обмен: ${lastSyncAt.value ?? 'нет данных'}. Проверка очереди остаётся доступной.`;
    } else if (err.status === 409) {
      status.value = 'conflict';
    } else if (isUnknownOutcome(err)) {
      status.value = 'pending_queue_check';
      noticeMessage.value = 'Результат постановки неизвестен. Повторная отправка заблокирована; проверьте очередь.';
    } else {
      status.value = 'error';
    }
  }

  function switchScope(next: EdoHistoryScope): void {
    const prev = scope.value;
    const orgChanged = prev.orgId !== next.orgId;
    const authChanged =
      prev.roleId !== next.roleId ||
      prev.permissionVersion !== next.permissionVersion ||
      prev.canRead !== next.canRead ||
      prev.canReply !== next.canReply ||
      next.sessionExpired;
    scope.value = next;
    sendDisabledRollback.value = !next.sendEnabled;

    if (orgChanged || authChanged) {
      scopeEpoch += 1;
      cancelActive();
      if (orgChanged) {
        pendingAttempt.value = null;
        focusReturnKey.value = '';
        lastSyncAt.value = null;
        scrubData();
        clearError();
        noticeMessage.value = '';
        status.value = next.canRead && !next.sessionExpired ? 'idle' : 'forbidden';
      } else if (next.sessionExpired || !next.canRead) {
        scrubData();
        noticeMessage.value = next.sessionExpired
          ? 'Сессия истекла. Детали обмена скрыты; после входа можно вернуться по ключу попытки.'
          : 'Доступ к истории обмена отозван. Детали скрыты.';
        status.value = 'forbidden';
      }
    }
  }

  async function loadHistory(documentId?: string): Promise<EdoHistorySnapshot | null> {
    if (!scope.value.canRead || scope.value.sessionExpired) {
      scrubData();
      status.value = 'forbidden';
      errorCode.value = 'aifina.authz.access_denied';
      errorMessage.value = 'Нет доступа к истории обмена ЭДО.';
      return null;
    }
    clearError();
    noticeMessage.value = '';
    const req = beginRequest();
    status.value = 'loading';
    try {
      const snap = await opts.transport.readHistory(
        { orgId: scope.value.orgId, ...(documentId ? { documentId } : {}) },
        req.signal,
      );
      if (!isCurrent(req.seq, req.epoch)) return null;
      // Enforce monotonic progression when merging receipts onto an existing snapshot.
      const prevEffective = snapshot.value?.effectiveState ?? '';
      const nextEffective =
        snap.effectiveState && prevEffective && snapshot.value?.documentId === snap.documentId && !snap.requiresReconciliation
          ? resolveNextMonotonicEdoState(prevEffective, snap.effectiveState)
          : snap.effectiveState;
      const merged: EdoHistorySnapshot = {
        ...snap,
        effectiveState: nextEffective,
      };
      snapshot.value = merged;
      deliveries.value = merged.deliveries;
      if (merged.lastExchangeAt) {
        lastSyncAt.value = merged.lastExchangeAt;
      }
      if (merged.titles.length === 0 && merged.receipts.length === 0 && merged.deliveries.length === 0) {
        status.value = 'empty';
        noticeMessage.value = 'Ящик пуст. Проверьте подключение оператора и синхронизацию.';
      } else {
        status.value = 'ready';
      }
      return merged;
    } catch (err) {
      if (!isCurrent(req.seq, req.epoch)) return null;
      handleError(asErr(err), 'Не удалось загрузить историю обмена ЭДО.');
      return null;
    }
  }

  async function checkQueue(deliveryKey?: string): Promise<readonly EdoDeliveryRecord[]> {
    if (!scope.value.canRead || scope.value.sessionExpired) {
      status.value = 'forbidden';
      return [];
    }
    clearError();
    const req = beginRequest();
    status.value = 'loading';
    try {
      if (deliveryKey) {
        const single = await opts.transport.lookupDelivery(
          { orgId: scope.value.orgId, deliveryKey },
          req.signal,
        );
        if (!isCurrent(req.seq, req.epoch)) return [];
        selectedDelivery.value = single;
        if (single.lastExchangeAt) lastSyncAt.value = single.lastExchangeAt;
        const list = deliveries.value.some((d) => d.deliveryKey === single.deliveryKey)
          ? deliveries.value.map((d) => (d.deliveryKey === single.deliveryKey ? single : d))
          : [single, ...deliveries.value];
        deliveries.value = list;
        if (pendingAttempt.value?.deliveryKey === deliveryKey || pendingAttempt.value?.attemptKey === deliveryKey) {
          pendingAttempt.value = null;
        }
        noticeMessage.value = `Задание ${single.deliveryKey}: ${edoStateLabelRu(single.state)}.`;
        status.value = 'ready';
        return list;
      }
      const list = await opts.transport.readDeliveries({ orgId: scope.value.orgId }, req.signal);
      if (!isCurrent(req.seq, req.epoch)) return [];
      deliveries.value = list;
      status.value = list.length === 0 && !snapshot.value?.receipts.length ? 'empty' : 'ready';
      return list;
    } catch (err) {
      if (!isCurrent(req.seq, req.epoch)) return [];
      handleError(asErr(err), 'Не удалось проверить очередь доставки ЭДО.');
      return [];
    }
  }

  async function triggerSync(input: {
    readonly attemptKey: string;
    readonly operatorCode: string;
    readonly boxId: string;
  }): Promise<EdoSyncResult | null> {
    if (!scope.value.canRead || scope.value.sessionExpired) {
      status.value = 'forbidden';
      return null;
    }
    clearError();
    focusReturnKey.value = input.attemptKey;
    pendingAttempt.value = {
      kind: 'sync',
      attemptKey: input.attemptKey,
      deliveryKey: input.attemptKey,
      orgId: scope.value.orgId,
      envelopeId: '',
      focusReturnKey: input.attemptKey,
      state: 'pending',
      recordedAtMs: clockMs(),
    };
    const req = beginRequest();
    status.value = 'loading';
    try {
      const res = await opts.transport.triggerSync({ orgId: scope.value.orgId, ...input }, req.signal);
      if (!isCurrent(req.seq, req.epoch)) return null;
      pendingAttempt.value = null;
      noticeMessage.value = `Синхронизация ящика поставлена в очередь (${res.deliveryKey}).`;
      status.value = 'ready';
      return res;
    } catch (err) {
      if (!isCurrent(req.seq, req.epoch)) return null;
      const e = asErr(err);
      if (isUnknownOutcome(e) && pendingAttempt.value) {
        pendingAttempt.value = { ...pendingAttempt.value, state: 'unknown_outcome' };
      } else if (e.status === 503 || e.status === 409) {
        pendingAttempt.value = null;
      }
      handleError(e, 'Не удалось запустить синхронизацию ящика.');
      return null;
    }
  }

  async function sendReply(input: {
    readonly envelopeId: string;
    readonly attemptKey: string;
    readonly code: string;
    readonly reasonText?: string | undefined;
    readonly legacyReceipt?: readonly [string, string] | undefined;
    readonly humanActorProof?: string | undefined;
  }): Promise<EdoReplyResult | null> {
    if (!scope.value.canReply || scope.value.sessionExpired) {
      status.value = 'forbidden';
      errorCode.value = 'aifina.auth.ai_execution_forbidden';
      errorMessage.value = 'Ответ требует права и подтверждённого человека.';
      return null;
    }
    if (!scope.value.sendEnabled || sendDisabledRollback.value) {
      status.value = 'gateway_unavailable';
      errorCode.value = 'aifina.edo.send_disabled';
      errorMessage.value = 'Отправка временно отключена. Проверка обмена по ящику остаётся доступной.';
      return null;
    }
    if (pendingAttempt.value?.state === 'unknown_outcome' && pendingAttempt.value.envelopeId === input.envelopeId) {
      status.value = 'pending_queue_check';
      errorCode.value = 'aifina.edo.delivery_outcome_unknown';
      errorMessage.value = 'Предыдущая постановка имеет неизвестный исход. Сначала проверьте очередь.';
      return null;
    }
    clearError();
    focusReturnKey.value = input.envelopeId;
    pendingAttempt.value = {
      kind: 'reply',
      attemptKey: input.attemptKey,
      deliveryKey: input.attemptKey,
      orgId: scope.value.orgId,
      envelopeId: input.envelopeId,
      focusReturnKey: input.envelopeId,
      state: 'pending',
      recordedAtMs: clockMs(),
    };
    const req = beginRequest();
    status.value = 'loading';
    try {
      const res = await opts.transport.sendUniversalMessage({ orgId: scope.value.orgId, ...input }, req.signal);
      if (!isCurrent(req.seq, req.epoch)) return null;
      pendingAttempt.value = null;
      noticeMessage.value = `Ответ поставлен в очередь (${res.deliveryKey}). Доставка не подтверждена до квитанции оператора.`;
      status.value = 'ready';
      return res;
    } catch (err) {
      if (!isCurrent(req.seq, req.epoch)) return null;
      const e = asErr(err);
      if (isUnknownOutcome(e) && pendingAttempt.value) {
        pendingAttempt.value = { ...pendingAttempt.value, state: 'unknown_outcome' };
      } else if (e.status === 503 || e.status === 409) {
        pendingAttempt.value = null;
      }
      handleError(e, 'Не удалось поставить ответ в очередь отправки.');
      return null;
    }
  }

  function openArtifact(kind: EdoArtifactKind, refUri: string): void {
    if (!scope.value.canRead || scope.value.sessionExpired) {
      status.value = 'forbidden';
      return;
    }
    activeArtifact.value = { kind, ref: refUri };
  }

  async function restoreFromRoute(search?: string): Promise<boolean> {
    if (!scope.value.canRead || scope.value.sessionExpired) {
      scrubData();
      status.value = 'forbidden';
      return false;
    }
    const route = readEdoHistoryRoute(search);
    if (!route.documentId && !route.deliveryKey && !route.focusKey) {
      return false;
    }
    const desiredFocus = route.focusKey || route.deliveryKey;
    if (route.documentId) {
      await loadHistory(route.documentId);
    } else if (route.deliveryKey) {
      await loadHistory();
    }
    if (route.deliveryKey && status.value !== 'forbidden') {
      await checkQueue(route.deliveryKey);
    }
    if (desiredFocus && status.value !== 'forbidden') {
      focusReturnKey.value = desiredFocus;
    }
    return status.value === 'ready' || status.value === 'empty';
  }

  async function restoreSession(next: EdoHistoryScope, search?: string): Promise<boolean> {
    if (next.orgId !== scope.value.orgId) {
      switchScope(next);
      return false;
    }
    if (!next.canRead || next.sessionExpired) {
      switchScope(next);
      return false;
    }
    const route = readEdoHistoryRoute(search);
    const savedKey = pendingAttempt.value?.deliveryKey || route.deliveryKey;
    const savedFocus =
      pendingAttempt.value?.focusReturnKey || focusReturnKey.value || route.focusKey || savedKey;
    scope.value = { ...next, sessionExpired: false };
    sendDisabledRollback.value = !next.sendEnabled;
    if (route.documentId) {
      await loadHistory(route.documentId);
    } else {
      await loadHistory();
    }
    if (savedKey && status.value !== 'forbidden') {
      await checkQueue(savedKey);
    }
    if (savedFocus && status.value !== 'forbidden') {
      focusReturnKey.value = savedFocus;
    }
    return status.value === 'ready' || status.value === 'empty';
  }

  function dispose(): void {
    cancelActive();
  }

  return {
    scope,
    status,
    snapshot,
    deliveries,
    selectedDelivery,
    lastSyncAt,
    activeArtifact,
    pendingAttempt,
    errorCode,
    errorMessage,
    supportRef,
    noticeMessage,
    focusReturnKey,
    sendDisabledRollback,
    switchScope,
    loadHistory,
    checkQueue,
    triggerSync,
    sendReply,
    openArtifact,
    restoreFromRoute,
    restoreSession,
    dispose,
  };
}
