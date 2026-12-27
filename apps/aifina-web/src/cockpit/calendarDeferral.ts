import { ref, shallowRef, type Ref, type ShallowRef } from 'vue';
import { parseMoneyDto, type CurrencyCode, type MoneyDto } from '../transport/apiClient';
import { formatCashDayRu, formatCashMoney } from './cashDaySnapshot';

export type DeferralStatus = 'PENDING_TREASURER' | 'APPROVED' | 'REJECTED';

export interface DeferralPermissions {
  readonly canViewDay: boolean;
  readonly canRequestDeferral: boolean;
  readonly canDecideDeferral: boolean;
  readonly basisAccessible: boolean;
  readonly policyEpoch: number;
}

export interface DeferralDateHistoryEntry {
  readonly revision: number;
  readonly effectiveDay: string;
  readonly reason: string;
  readonly actorId: string;
}

export interface DeferralRecord {
  readonly deferralId: string;
  readonly attemptKey: string;
  readonly intentDigest: string;
  readonly orgId: string;
  readonly obligationId: string;
  readonly originalDay: string;
  readonly requestedDay: string;
  readonly effectiveDay: string;
  readonly revision: number;
  readonly reason: string;
  readonly snapshotId: string;
  readonly requestedRemainder: MoneyDto;
  readonly requestedBy: string;
  readonly decidedBy: string | null;
  readonly decisionReason: string | null;
  readonly status: DeferralStatus;
  readonly policyEpoch: number;
  readonly dateHistory: readonly DeferralDateHistoryEntry[];
  readonly latestSnapshotId?: string;
  readonly currentRemainder?: MoneyDto;
  readonly linkConfirmed?: boolean;
}

export interface DeferralMovementItem {
  readonly id: string;
  readonly label: string;
  readonly day: string;
  readonly amount: MoneyDto;
  readonly isPaidPortionR?: boolean;
}

export interface DeferralSeriesDayPoint {
  readonly day: string;
  readonly opening: MoneyDto;
  readonly netOutflow: MoneyDto;
  readonly closing: MoneyDto;
}

export interface DeferralSeriesSummary {
  readonly snapshotId: string;
  readonly currency: CurrencyCode;
  readonly openingCash: MoneyDto;
  readonly futureOutflows: MoneyDto;
  readonly paidRPreserved: MoneyDto;
  readonly days: readonly DeferralSeriesDayPoint[];
  readonly firstNegativeDay: string | null;
  readonly firstNegativeClosing: MoneyDto | null;
  readonly minDay: string | null;
  readonly minClosing: MoneyDto | null;
  readonly linkConfirmed: boolean;
}

export interface DeferralScope {
  readonly orgId: string;
  readonly actorId: string;
  readonly roleId: string;
  readonly permissions: DeferralPermissions;
}

export interface DeferralDraft {
  readonly attemptKey: string;
  readonly obligationId: string;
  readonly sourceDay: string;
  readonly requestedDay: string;
  readonly reason: string;
  readonly snapshotId: string;
  readonly requestedRemainder: MoneyDto;
}

export interface DeferralPendingOutcome {
  readonly attemptKey: string;
  readonly obligationId: string;
  readonly sourceDay: string;
  readonly requestedDay: string;
  readonly snapshotId: string;
  readonly orgId: string;
  readonly policyEpoch: number;
  readonly startedAtMs: number;
  readonly supportRef: string;
  readonly message: string;
}

export interface DeferralAppealRecord {
  readonly appealKey: string;
  readonly orgId: string;
  readonly obligationId: string;
  readonly sourceDay: string;
  readonly reason: string;
  readonly actorId: string;
  readonly policyEpoch: number;
}

export interface DeferralDecisionPayload {
  readonly deferralId: string;
  readonly attemptKey?: string;
  readonly decidedBy: string;
  readonly approve: boolean;
  readonly decisionReason: string;
  readonly targetLimitId?: string;
  readonly currentSnapshotId?: string;
  readonly currentRemainder?: MoneyDto;
  readonly hasInFlightHandoff?: boolean;
  readonly rescheduleAllowed?: boolean;
  readonly executionLimitOk?: boolean;
  readonly monthLimitTransferVerified?: boolean;
}

export interface DeferralProblem {
  readonly status: number;
  readonly code: string;
  readonly message: string;
  readonly retryable: boolean;
  readonly supportRef?: string;
}

export interface DeferralTransportPort {
  submitRequest(
    scope: DeferralScope,
    draft: DeferralDraft,
  ): Promise<DeferralRecord>;
  submitDecision(
    scope: DeferralScope,
    payload: DeferralDecisionPayload,
  ): Promise<DeferralRecord>;
  lookupByAttemptKey(
    scope: DeferralScope,
    attemptKey: string,
  ): Promise<DeferralRecord | null>;
  loadSeries(
    scope: DeferralScope,
  ): Promise<DeferralSeriesSummary>;
  submitAccessAppeal?(
    scope: DeferralScope,
    appeal: DeferralAppealRecord,
  ): Promise<DeferralAppealRecord>;
}

export interface DeferralRouteState {
  readonly day: string;
  readonly snapshotId: string;
  readonly deferralAttemptKey: string;
  readonly deferralId: string;
  readonly obligationId: string;
}

export type DeferralViewPhase =
  | 'idle'
  | 'drafting'
  | 'submitting'
  | 'unknown_outcome'
  | 'pending_treasurer'
  | 'decided'
  | 'denied'
  | 'stale_snapshot'
  | 'error'
  | 'vanished';

export const DEFERRAL_FORBIDDEN_URL_PARAMS = new Set([
  'minor',
  'amount',
  'amountMinor',
  'remainder',
  'remainderMinor',
  'opening',
  'openingMinor',
  'closing',
  'closingMinor',
  'minimum',
  'minimumMinor',
  'deficit',
  'deficitMinor',
]);

const SAFE_DAY_RE = /^\d{4}-\d{2}-\d{2}$/;
const SAFE_KEY_RE = /^[A-Za-z0-9._:-]{1,96}$/;

function isDeferralProblem(err: unknown): err is DeferralProblem {
  return (
    typeof err === 'object' &&
    err !== null &&
    'status' in err &&
    'code' in err &&
    'message' in err
  );
}

function asSameCurrency(money: MoneyDto, expected: CurrencyCode, label: string): bigint {
  if (money.currency !== expected) {
    throw new TypeError(`aifina.treasury.currency_mismatch:${label}:${money.currency}!=${expected}`);
  }
  return BigInt(money.minor);
}

function moneyOf(minor: bigint, currency: CurrencyCode): MoneyDto {
  return { minor: minor.toString() as MoneyDto['minor'], currency };
}

export function computeDeferralSeriesSummary(input: {
  snapshotId: string;
  currency: CurrencyCode;
  openingCash: MoneyDto;
  paidRPreserved: MoneyDto;
  movements: readonly DeferralMovementItem[];
  linkConfirmed?: boolean;
}): DeferralSeriesSummary {
  const cur = input.currency;
  const openingMinor = asSameCurrency(input.openingCash, cur, 'openingCash');
  asSameCurrency(input.paidRPreserved, cur, 'paidRPreserved');

  const byDay = new Map<string, bigint>();
  let totalOutflow = 0n;
  for (const m of input.movements) {
    if (m.isPaidPortionR) continue;
    const amt = asSameCurrency(m.amount, cur, `movement:${m.id}`);
    if (amt > 0n) {
      totalOutflow += amt;
    }
    byDay.set(m.day, (byDay.get(m.day) ?? 0n) + amt);
  }

  const sortedDays = Array.from(byDay.keys()).sort();
  let running = openingMinor;
  let firstNegativeDay: string | null = null;
  let firstNegativeMinor: bigint | null = null;
  let minDay: string | null = null;
  let minMinor: bigint | null = null;
  const days: DeferralSeriesDayPoint[] = [];

  for (const day of sortedDays) {
    const outflow = byDay.get(day) ?? 0n;
    const closing = running - outflow;
    days.push({
      day,
      opening: moneyOf(running, cur),
      netOutflow: moneyOf(outflow, cur),
      closing: moneyOf(closing, cur),
    });
    if (firstNegativeDay === null && closing < 0n) {
      firstNegativeDay = day;
      firstNegativeMinor = closing;
    }
    if (minDay === null || minMinor === null || closing < minMinor) {
      minDay = day;
      minMinor = closing;
    }
    running = closing;
  }

  return {
    snapshotId: input.snapshotId,
    currency: cur,
    openingCash: moneyOf(openingMinor, cur),
    futureOutflows: moneyOf(totalOutflow, cur),
    paidRPreserved: input.paidRPreserved,
    days,
    firstNegativeDay,
    firstNegativeClosing: firstNegativeMinor === null ? null : moneyOf(firstNegativeMinor, cur),
    minDay,
    minClosing: minMinor === null ? null : moneyOf(minMinor, cur),
    linkConfirmed: input.linkConfirmed ?? true,
  };
}

export function parseDeferralRecord(raw: unknown): DeferralRecord {
  if (typeof raw !== 'object' || raw === null) {
    throw new TypeError('aifina.treasury.invalid_deferral_record');
  }
  const r = raw as Record<string, unknown>;
  const rawStatus = String(r['status'] ?? '');
  const status: DeferralStatus =
    rawStatus === 'APPROVED' || rawStatus === 'REJECTED' ? rawStatus : 'PENDING_TREASURER';
  const rawHistory = Array.isArray(r['dateHistory']) ? r['dateHistory'] : [];
  const dateHistory: DeferralDateHistoryEntry[] = rawHistory
    .filter((item): item is Record<string, unknown> => typeof item === 'object' && item !== null)
    .map(item => ({
      revision: typeof item['revision'] === 'number' ? item['revision'] : 1,
      effectiveDay: String(item['effectiveDay'] ?? ''),
      reason: String(item['reason'] ?? ''),
      actorId: String(item['actorId'] ?? ''),
    }));
  return {
    deferralId: String(r['deferralId'] ?? ''),
    attemptKey: String(r['attemptKey'] ?? ''),
    intentDigest: String(r['intentDigest'] ?? ''),
    orgId: String(r['orgId'] ?? ''),
    obligationId: String(r['obligationId'] ?? ''),
    originalDay: String(r['originalDay'] ?? ''),
    requestedDay: String(r['requestedDay'] ?? ''),
    effectiveDay: String(r['effectiveDay'] ?? ''),
    revision: typeof r['revision'] === 'number' ? r['revision'] : 1,
    reason: String(r['reason'] ?? ''),
    snapshotId: String(r['snapshotId'] ?? ''),
    requestedRemainder: parseMoneyDto(r['requestedRemainder']),
    requestedBy: String(r['requestedBy'] ?? ''),
    decidedBy: typeof r['decidedBy'] === 'string' && r['decidedBy'] ? r['decidedBy'] : null,
    decisionReason:
      typeof r['decisionReason'] === 'string' && r['decisionReason'] ? r['decisionReason'] : null,
    status,
    policyEpoch: typeof r['policyEpoch'] === 'number' ? r['policyEpoch'] : 0,
    dateHistory,
    ...(typeof r['latestSnapshotId'] === 'string' && r['latestSnapshotId']
      ? { latestSnapshotId: r['latestSnapshotId'] }
      : {}),
    ...(r['currentRemainder'] && typeof r['currentRemainder'] === 'object'
      ? { currentRemainder: parseMoneyDto(r['currentRemainder']) }
      : {}),
    ...(typeof r['linkConfirmed'] === 'boolean' ? { linkConfirmed: r['linkConfirmed'] } : {}),
  };
}

export function readDeferralRoute(
  search = typeof window !== 'undefined' ? window.location.search : '',
): DeferralRouteState {
  const params = new URLSearchParams(search);
  const safe = (key: string): string => {
    const val = (params.get(key) ?? '').trim();
    return SAFE_KEY_RE.test(val) ? val : '';
  };
  const rawDay = (params.get('day') ?? '').trim();
  return {
    day: SAFE_DAY_RE.test(rawDay) ? rawDay : '',
    snapshotId: safe('snapshotId'),
    deferralAttemptKey: safe('deferralAttemptKey'),
    deferralId: safe('deferralId'),
    obligationId: safe('obligationId'),
  };
}

export function writeDeferralRoute(
  next: Partial<DeferralRouteState>,
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  let changed = false;

  for (const forbidden of DEFERRAL_FORBIDDEN_URL_PARAMS) {
    if (url.searchParams.has(forbidden)) {
      url.searchParams.delete(forbidden);
      changed = true;
    }
  }

  const sync = (key: string, val: string | undefined, re: RegExp = SAFE_KEY_RE) => {
    const clean = val && re.test(val.trim()) ? val.trim() : '';
    const prev = url.searchParams.get(key) ?? '';
    if (clean !== prev) {
      if (clean) url.searchParams.set(key, clean);
      else url.searchParams.delete(key);
      changed = true;
    }
  };

  if ('day' in next) sync('day', next.day, SAFE_DAY_RE);
  if ('snapshotId' in next) sync('snapshotId', next.snapshotId);
  if ('deferralAttemptKey' in next) sync('deferralAttemptKey', next.deferralAttemptKey);
  if ('deferralId' in next) sync('deferralId', next.deferralId);
  if ('obligationId' in next) sync('obligationId', next.obligationId);

  if (changed) {
    const target = `${url.pathname}${url.search}${url.hash}`;
    const state = {
      ...(typeof window.history.state === 'object' && window.history.state !== null
        ? (window.history.state as Record<string, unknown>)
        : {}),
      afDeferralAttemptKey: url.searchParams.get('deferralAttemptKey') ?? '',
    };
    if (mode === 'push') window.history.pushState(state, '', target);
    else window.history.replaceState(state, '', target);
  }
}

export function formatDeferralStatusRu(status: DeferralStatus): string {
  switch (status) {
    case 'APPROVED':
      return 'Перенос согласован';
    case 'REJECTED':
      return 'Перенос отклонён';
    default:
      return 'Ожидает решения казначея';
  }
}

export function formatSeriesComparisonRu(summary: DeferralSeriesSummary): string {
  const firstNeg =
    summary.firstNegativeDay && summary.firstNegativeClosing
      ? `${formatCashDayRu(summary.firstNegativeDay)} (${formatCashMoney(summary.firstNegativeClosing)})`
      : 'нет';
  const minTxt =
    summary.minDay && summary.minClosing
      ? `${formatCashDayRu(summary.minDay)} (${formatCashMoney(summary.minClosing)})`
      : 'нет';
  return `Первый разрыв: ${firstNeg} · Минимум: ${minTxt}`;
}

export interface CalendarDeferralController {
  readonly phase: Ref<DeferralViewPhase>;
  readonly draft: ShallowRef<DeferralDraft | null>;
  readonly activeRecord: ShallowRef<DeferralRecord | null>;
  readonly pendingOutcome: ShallowRef<DeferralPendingOutcome | null>;
  readonly baselineSeries: ShallowRef<DeferralSeriesSummary | null>;
  readonly currentSeries: ShallowRef<DeferralSeriesSummary | null>;
  readonly history: ShallowRef<readonly DeferralRecord[]>;
  readonly appeals: ShallowRef<readonly DeferralAppealRecord[]>;
  readonly errorMessage: Ref<string>;
  readonly supportRef: Ref<string>;
  readonly lastConfirmedVersion: Ref<string>;
  readonly lastRecoverySeconds: Ref<number | null>;
  readonly focusReturnKey: Ref<string>;
  readonly basisWarning: Ref<string>;
  setScope(scope: DeferralScope, opts?: { preservePendingSameOrg?: boolean }): void;
  setBaselineSeries(series: DeferralSeriesSummary): void;
  startDraft(draft: DeferralDraft): void;
  updateDraftFields(patch: Partial<Pick<DeferralDraft, 'requestedDay' | 'reason'>>): void;
  submitRequest(): Promise<DeferralRecord | null>;
  submitAppeal(reason: string): Promise<DeferralAppealRecord | null>;
  decide(payload: Omit<DeferralDecisionPayload, 'deferralId' | 'decidedBy'>): Promise<DeferralRecord | null>;
  recoverByAttemptKey(attemptKey: string): Promise<DeferralRecord | null>;
  refreshSeries(): Promise<DeferralSeriesSummary | null>;
  restoreFromRoute(route: DeferralRouteState): Promise<string | null>;
  clearFocusReturn(): void;
}

/**
 * Headless state controller kept outside mounted Vue panels so draft, attemptKey,
 * and pending/unknown_outcome survive resize, drawer close, and layout re-mounts.
 */
export function createCalendarDeferralController(
  transport: DeferralTransportPort,
  initialScope: DeferralScope,
  clock: () => number = () => Date.now(),
): CalendarDeferralController {
  let scope: DeferralScope = initialScope;
  let requestSeq = 0;

  const phase = ref<DeferralViewPhase>('idle');
  const draft = shallowRef<DeferralDraft | null>(null);
  const activeRecord = shallowRef<DeferralRecord | null>(null);
  const pendingOutcome = shallowRef<DeferralPendingOutcome | null>(null);
  const baselineSeries = shallowRef<DeferralSeriesSummary | null>(null);
  const currentSeries = shallowRef<DeferralSeriesSummary | null>(null);
  const history = shallowRef<readonly DeferralRecord[]>([]);
  const appeals = shallowRef<readonly DeferralAppealRecord[]>([]);
  const errorMessage = ref('');
  const supportRef = ref('');
  const lastConfirmedVersion = ref('');
  const lastRecoverySeconds = ref<number | null>(null);
  const focusReturnKey = ref('');
  const basisWarning = ref('');

  function isCurrentScope(seq: number, orgId: string, epoch: number): boolean {
    return (
      seq === requestSeq &&
      scope.orgId === orgId &&
      scope.permissions.policyEpoch === epoch
    );
  }

  function recordHistoryItem(rec: DeferralRecord): void {
    const rest = history.value.filter(item => item.deferralId !== rec.deferralId);
    history.value = [rec, ...rest];
    lastConfirmedVersion.value = `${rec.snapshotId}#r${rec.revision}`;
  }

  function failClosed(err: unknown, fallbackMessage: string): void {
    if (isDeferralProblem(err)) {
      supportRef.value = err.supportRef ?? '';
      errorMessage.value = err.message || fallbackMessage;
      if (err.status === 401 || err.status === 403) {
        activeRecord.value = null;
        currentSeries.value = null;
        phase.value = 'denied';
        return;
      }
      if (err.status === 409 && err.code.includes('snapshot_version_changed')) {
        phase.value = 'stale_snapshot';
        return;
      }
      if (err.status === 409 && err.code.includes('remainder_changed')) {
        phase.value = 'stale_snapshot';
        return;
      }
      phase.value = 'error';
      return;
    }
    errorMessage.value = err instanceof Error ? err.message : fallbackMessage;
    phase.value = 'error';
  }

  function setScope(nextScope: DeferralScope, opts?: { preservePendingSameOrg?: boolean }): void {
    const orgChanged = nextScope.orgId !== scope.orgId;
    const epochChanged = nextScope.permissions.policyEpoch !== scope.permissions.policyEpoch;
    requestSeq += 1;
    scope = nextScope;

    if (orgChanged) {
      // Never leak old organization data, pending keys, or focus targets across orgs.
      draft.value = null;
      activeRecord.value = null;
      pendingOutcome.value = null;
      baselineSeries.value = null;
      currentSeries.value = null;
      history.value = [];
      appeals.value = [];
      focusReturnKey.value = '';
      lastConfirmedVersion.value = '';
      basisWarning.value = '';
      errorMessage.value = '';
      supportRef.value = '';
      phase.value = nextScope.permissions.canViewDay && nextScope.permissions.basisAccessible
        ? 'idle'
        : 'denied';
      return;
    }

    if (!nextScope.permissions.canViewDay || !nextScope.permissions.basisAccessible) {
      activeRecord.value = null;
      currentSeries.value = null;
      focusReturnKey.value = '';
      errorMessage.value = 'Доступ к основанию или дню отозван. Детали предыдущей области скрыты.';
      phase.value = 'denied';
      return;
    }

    if (epochChanged && !(opts?.preservePendingSameOrg ?? true)) {
      pendingOutcome.value = null;
    }
    if (phase.value === 'denied' && nextScope.permissions.basisAccessible) {
      errorMessage.value = '';
      phase.value = pendingOutcome.value ? 'unknown_outcome' : 'idle';
    }
  }

  function setBaselineSeries(series: DeferralSeriesSummary): void {
    baselineSeries.value = series;
    if (!currentSeries.value) {
      currentSeries.value = series;
    }
    lastConfirmedVersion.value = series.snapshotId;
    basisWarning.value = series.linkConfirmed
      ? ''
      : 'Связь с основанием не подтверждена: показан датированный расчёт без обещания переноса.';
  }

  function startDraft(nextDraft: DeferralDraft): void {
    errorMessage.value = '';
    supportRef.value = '';
    draft.value = nextDraft;
    phase.value = 'drafting';
    writeDeferralRoute({
      day: nextDraft.sourceDay,
      snapshotId: nextDraft.snapshotId,
      deferralAttemptKey: nextDraft.attemptKey,
      obligationId: nextDraft.obligationId,
    });
  }

  function updateDraftFields(patch: Partial<Pick<DeferralDraft, 'requestedDay' | 'reason'>>): void {
    if (!draft.value) return;
    draft.value = {
      ...draft.value,
      ...(patch.requestedDay !== undefined ? { requestedDay: patch.requestedDay } : {}),
      ...(patch.reason !== undefined ? { reason: patch.reason } : {}),
    };
  }

  async function submitRequest(): Promise<DeferralRecord | null> {
    const current = draft.value;
    if (!current) {
      errorMessage.value = 'Черновик переноса не выбран.';
      return null;
    }
    if (!scope.permissions.canViewDay || !scope.permissions.basisAccessible) {
      errorMessage.value = 'Доступ к основанию ограничен. Запрос не отправлен.';
      phase.value = 'denied';
      return null;
    }
    if (!scope.permissions.canRequestDeferral) {
      errorMessage.value = 'Нет права на запрос переноса. Можно оставить разрешённое обращение.';
      phase.value = 'denied';
      return null;
    }
    if (!current.reason.trim()) {
      errorMessage.value = 'Укажите причину переноса срока.';
      return null;
    }
    if (current.requestedDay <= current.sourceDay) {
      errorMessage.value = 'Новая дата должна быть позже исходной даты платежа.';
      return null;
    }

    const seq = ++requestSeq;
    const orgId = scope.orgId;
    const epoch = scope.permissions.policyEpoch;
    const startedAtMs = clock();
    phase.value = 'submitting';
    errorMessage.value = '';
    supportRef.value = '';

    try {
      const rec = await transport.submitRequest(scope, current);
      if (!isCurrentScope(seq, orgId, epoch)) return null;
      if (rec.orgId !== orgId) {
        activeRecord.value = null;
        errorMessage.value = 'Ответ относится к другой организации и отклонён.';
        phase.value = 'denied';
        return null;
      }
      pendingOutcome.value = null;
      activeRecord.value = rec;
      recordHistoryItem(rec);
      focusReturnKey.value = rec.attemptKey;
      phase.value = rec.status === 'PENDING_TREASURER' ? 'pending_treasurer' : 'decided';
      writeDeferralRoute({
        day: rec.originalDay,
        snapshotId: rec.snapshotId,
        deferralAttemptKey: rec.attemptKey,
        deferralId: rec.deferralId,
        obligationId: rec.obligationId,
      });
      return rec;
    } catch (err) {
      if (!isCurrentScope(seq, orgId, epoch)) return null;
      if (isDeferralProblem(err) && (err.status === 0 || err.status === 502 || err.status === 503 || err.status === 504 || err.retryable)) {
        pendingOutcome.value = {
          attemptKey: current.attemptKey,
          obligationId: current.obligationId,
          sourceDay: current.sourceDay,
          requestedDay: current.requestedDay,
          snapshotId: current.snapshotId,
          orgId,
          policyEpoch: epoch,
          startedAtMs,
          supportRef: err.supportRef ?? '',
          message: 'Связь прервалась. Не отправляйте новый запрос — проверьте результат по ключу попытки.',
        };
        supportRef.value = err.supportRef ?? '';
        errorMessage.value = pendingOutcome.value.message;
        phase.value = 'unknown_outcome';
        return null;
      }
      failClosed(err, 'Не удалось зарегистрировать запрос на перенос.');
      return null;
    }
  }

  async function submitAppeal(reason: string): Promise<DeferralAppealRecord | null> {
    const current = draft.value;
    if (!current || !scope.permissions.canViewDay || !scope.permissions.basisAccessible) {
      errorMessage.value = 'Обращение недоступно без права просмотра дня и основания.';
      phase.value = 'denied';
      return null;
    }
    const cleanReason = reason.trim();
    if (!cleanReason) {
      errorMessage.value = 'Укажите причину обращения.';
      return null;
    }
    const payload: DeferralAppealRecord = {
      appealKey: `apl_${current.attemptKey}`,
      orgId: scope.orgId,
      obligationId: current.obligationId,
      sourceDay: current.sourceDay,
      reason: cleanReason,
      actorId: scope.actorId,
      policyEpoch: scope.permissions.policyEpoch,
    };
    const saved = transport.submitAccessAppeal
      ? await transport.submitAccessAppeal(scope, payload)
      : payload;
    appeals.value = [saved, ...appeals.value.filter(a => a.appealKey !== saved.appealKey)];
    errorMessage.value = '';
    return saved;
  }

  async function decide(
    payload: Omit<DeferralDecisionPayload, 'deferralId' | 'decidedBy'>,
  ): Promise<DeferralRecord | null> {
    const rec = activeRecord.value;
    if (!rec) {
      errorMessage.value = 'Запрос на перенос не открыт.';
      return null;
    }
    if (!scope.permissions.basisAccessible || !scope.permissions.canDecideDeferral) {
      errorMessage.value = 'Недостаточно прав казначея для принятия решения.';
      phase.value = 'denied';
      return null;
    }
    if (!payload.decisionReason.trim()) {
      errorMessage.value = 'Укажите причину решения казначея.';
      return null;
    }

    const seq = ++requestSeq;
    const orgId = scope.orgId;
    const epoch = scope.permissions.policyEpoch;
    errorMessage.value = '';
    supportRef.value = '';
    try {
      const updated = await transport.submitDecision(scope, {
        ...payload,
        deferralId: rec.deferralId,
        attemptKey: payload.attemptKey ?? rec.attemptKey,
        decidedBy: scope.actorId,
      });
      if (!isCurrentScope(seq, orgId, epoch)) return null;
      if (updated.orgId !== orgId) {
        activeRecord.value = null;
        phase.value = 'denied';
        return null;
      }
      activeRecord.value = updated;
      recordHistoryItem(updated);
      phase.value = 'decided';
      return updated;
    } catch (err) {
      if (!isCurrentScope(seq, orgId, epoch)) return null;
      failClosed(err, 'Решение казначея отклонено.');
      return null;
    }
  }

  async function recoverByAttemptKey(attemptKey: string): Promise<DeferralRecord | null> {
    const key = attemptKey.trim();
    if (!key) return null;
    if (!scope.permissions.canViewDay || !scope.permissions.basisAccessible) {
      activeRecord.value = null;
      errorMessage.value = 'Доступ к основанию ограничен. История попытки скрыта.';
      phase.value = 'denied';
      return null;
    }

    const seq = ++requestSeq;
    const orgId = scope.orgId;
    const epoch = scope.permissions.policyEpoch;
    const startMs = pendingOutcome.value?.attemptKey === key ? pendingOutcome.value.startedAtMs : clock();
    errorMessage.value = '';
    supportRef.value = '';

    try {
      const found = await transport.lookupByAttemptKey(scope, key);
      if (!isCurrentScope(seq, orgId, epoch)) return null;
      if (!found) {
        // Never auto-substitute another record when the requested key vanished.
        activeRecord.value = null;
        focusReturnKey.value = '';
        errorMessage.value = `Запрос по ключу ${key} не найден в текущей компании. Автоподмена не выполняется.`;
        phase.value = 'vanished';
        return null;
      }
      if (found.orgId !== orgId) {
        activeRecord.value = null;
        focusReturnKey.value = '';
        errorMessage.value = 'Ключ попытки относится к другой организации.';
        phase.value = 'denied';
        return null;
      }
      const elapsedSec = Math.max(0, (clock() - startMs) / 1000);
      lastRecoverySeconds.value = Number(elapsedSec.toFixed(6));
      pendingOutcome.value = null;
      activeRecord.value = found;
      recordHistoryItem(found);
      focusReturnKey.value = found.attemptKey;
      phase.value = found.status === 'PENDING_TREASURER' ? 'pending_treasurer' : 'decided';
      return found;
    } catch (err) {
      if (!isCurrentScope(seq, orgId, epoch)) return null;
      failClosed(err, 'Не удалось восстановить запрос по ключу попытки.');
      return null;
    }
  }

  async function refreshSeries(): Promise<DeferralSeriesSummary | null> {
    if (!scope.permissions.canViewDay || !scope.permissions.basisAccessible) {
      currentSeries.value = null;
      errorMessage.value = 'Доступ к ряду платежей ограничен.';
      phase.value = 'denied';
      return null;
    }
    const seq = ++requestSeq;
    const orgId = scope.orgId;
    const epoch = scope.permissions.policyEpoch;
    try {
      const loaded = await transport.loadSeries(scope);
      if (!isCurrentScope(seq, orgId, epoch)) return null;
      currentSeries.value = loaded;
      lastConfirmedVersion.value = loaded.snapshotId;
      basisWarning.value = loaded.linkConfirmed
        ? ''
        : 'Связь с основанием не подтверждена: показан датированный расчёт без обещания переноса.';
      return loaded;
    } catch (err) {
      if (!isCurrentScope(seq, orgId, epoch)) return null;
      failClosed(err, 'Не удалось обновить ряд платежей.');
      return null;
    }
  }

  async function restoreFromRoute(route: DeferralRouteState): Promise<string | null> {
    if (!route.deferralAttemptKey) return null;
    if (!scope.permissions.canViewDay || !scope.permissions.basisAccessible) {
      focusReturnKey.value = '';
      activeRecord.value = null;
      phase.value = 'denied';
      errorMessage.value = 'Сессия или права не позволяют открыть запрос по прямой ссылке.';
      return null;
    }
    const found = await recoverByAttemptKey(route.deferralAttemptKey);
    if (!found) return null;
    focusReturnKey.value = found.attemptKey;
    return found.attemptKey;
  }

  function clearFocusReturn(): void {
    focusReturnKey.value = '';
  }

  return {
    phase,
    draft,
    activeRecord,
    pendingOutcome,
    baselineSeries,
    currentSeries,
    history,
    appeals,
    errorMessage,
    supportRef,
    lastConfirmedVersion,
    lastRecoverySeconds,
    focusReturnKey,
    basisWarning,
    setScope,
    setBaselineSeries,
    startDraft,
    updateDraftFields,
    submitRequest,
    submitAppeal,
    decide,
    recoverByAttemptKey,
    refreshSeries,
    restoreFromRoute,
    clearFocusReturn,
  };
}
