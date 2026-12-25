import { ref, shallowRef, type Ref, type ShallowRef } from 'vue';
import type { CurrencyCode, MoneyDto } from '../transport/apiClient';
import { formatCashMoney } from '../cockpit/cashDaySnapshot';

export type HoldingEmptyKind = 'not_empty' | 'confirmed_empty' | 'forbidden';

export type HoldingIncompleteReason =
  | 'unknown_currency'
  | 'elimination_broken'
  | 'elimination_disputed'
  | 'elimination_unconfirmed'
  | 'incomplete_read'
  | 'permission_revoked'
  | 'scope_changed'
  | 'out_of_perimeter'
  | 'grand_total_closed';

export interface HoldingScopeState {
  readonly period: string;
  readonly snapshotId: string | null;
  readonly cursor: string | null;
  readonly cursorValid: boolean;
  readonly complete: boolean;
  readonly restrictedScope: boolean;
  readonly emptyKind: HoldingEmptyKind;
  readonly reason: HoldingIncompleteReason | null;
  readonly directionIds?: readonly string[];
}

export interface HoldingExclusion {
  readonly orgId: string;
  readonly reason: string;
  readonly basis: string;
}

export interface HoldingCurrencyTotal {
  readonly complete: boolean;
  readonly preElimTotal: MoneyDto | null;
  readonly elimTotal: MoneyDto | null;
  readonly consolidatedTotal: MoneyDto | null;
  readonly rollupCubeMatched: boolean;
  readonly incompleteReason: HoldingIncompleteReason | null;
}

export interface HoldingLineBookmark {
  readonly lineId: string;
  readonly snapshotId?: string;
  readonly policyEpoch?: number;
  readonly position: number;
  readonly pageNumber: number;
}

export interface HoldingPairSummary {
  readonly pairId: string;
  readonly memberA: string;
  readonly memberB: string;
  readonly currency: CurrencyCode;
  readonly adjustment: MoneyDto;
  readonly status: string;
  readonly sourceBookmarks: readonly HoldingLineBookmark[];
}

export interface HoldingDetailRow {
  readonly lineId: string;
  readonly orgId?: string;
  readonly orgTitle?: string;
  readonly account?: string;
  readonly occurredOn?: string;
  readonly book?: string;
  readonly directionId?: string;
  readonly amount?: MoneyDto;
  readonly mgmtNetMinor?: string;
  readonly elimNetMinor?: string;
  readonly currency?: CurrencyCode;
  readonly level?: string;
  readonly position?: number;
  readonly linkedPairIds?: readonly string[];
}

/** Wire envelope matching `crates/aifina-api/src/routes/holding_consolidated.rs` (`read_group_result`). */
export interface HoldingConsolidatedEnvelope {
  readonly contractVersion: '1';
  readonly envelopeKind: 'read_group_result';
  readonly viewKey: 'holding.consolidated';
  readonly postingPeriod: string;
  readonly grouping: 'ROLLUP' | 'CUBE';
  readonly policyEpoch: number | null;
  readonly attemptKey: string;
  readonly lastConfirmedVersion: string | null;
  readonly scope: HoldingScopeState;
  // eslint-disable-next-line no-restricted-syntax -- integer row counter from wire contract, not money
  readonly ignoredSubtotalCount: number;
  readonly deduplicatedPairCount: number;
  readonly explainedExclusions: readonly HoldingExclusion[];
  readonly includedCompanies?: readonly { readonly orgId: string; readonly title: string }[];
  readonly currencies: Readonly<Record<string, HoldingCurrencyTotal>>;
  readonly pairs?: Readonly<Record<string, HoldingPairSummary>>;
  readonly rows: readonly HoldingDetailRow[];
  readonly mgmtTotal: MoneyDto | null;
  readonly elimTotal: MoneyDto | null;
  readonly consolidatedTotal: MoneyDto | null;
  readonly reconciliationDigest: string | null;
  readonly hint?: string | undefined;
  readonly supportedServerEntry?: string | undefined;
}

export interface HoldingQueryInput {
  readonly postingPeriod: string;
  readonly grouping: 'ROLLUP' | 'CUBE';
  readonly pageSize: number;
  readonly directionId?: string | undefined;
  readonly cursor?: string | undefined;
  readonly snapshotId?: string | undefined;
  readonly attemptKey: string;
  readonly lastConfirmedVersion?: string | undefined;
}

export interface HoldingProblem {
  readonly status: number;
  readonly code: string;
  readonly message: string;
  readonly retryable: boolean;
  readonly hint?: string | undefined;
  readonly supportedServerEntry?: string | undefined;
}

export interface HoldingContextScope {
  readonly orgId: string;
  readonly actorId: string;
  readonly roleId: string;
  readonly policyEpoch: number;
  readonly allowedDirections: readonly string[];
  readonly canRead: boolean;
}

export interface HoldingTransportPort {
  readConsolidated(
    scope: HoldingContextScope,
    input: HoldingQueryInput,
  ): Promise<HoldingConsolidatedEnvelope>;
}

export interface HoldingRouteState {
  readonly period: string;
  readonly direction: string;
  readonly snapshotId: string;
  readonly lineId: string;
  readonly pairId: string;
  readonly pageSize: number;
}

export interface HoldingFocusTarget {
  readonly orgId: string;
  readonly lineId: string;
  readonly pairId: string;
  readonly period: string;
  readonly direction: string;
}

export type HoldingViewState =
  | { readonly kind: 'idle' }
  | { readonly kind: 'loading'; readonly attemptKey: string; readonly period: string }
  | { readonly kind: 'session_expired'; readonly message: string; readonly attemptKey: string }
  | { readonly kind: 'error'; readonly problem: HoldingProblem; readonly attemptKey: string }
  | { readonly kind: 'loaded'; readonly envelope: HoldingConsolidatedEnvelope };

const SAFE_PERIOD_RE = /^\d{4}-\d{2}$/;
const SAFE_REF_RE = /^[A-Za-z0-9._:-]{1,96}$/;
const DEFAULT_PAGE_SIZE = 100;
const ALLOWED_PAGE_SIZES = [25, 50, 100, 200] as const;

function sanitizeRef(raw: string | null | undefined): string {
  if (!raw) return '';
  const trimmed = raw.trim();
  return SAFE_REF_RE.test(trimmed) ? trimmed : '';
}

function normalizePageSize(raw: string | number | null | undefined): number {
  const n = typeof raw === 'number' ? raw : Number.parseInt(String(raw ?? ''), 10);
  return ALLOWED_PAGE_SIZES.includes(n as (typeof ALLOWED_PAGE_SIZES)[number]) ? n : DEFAULT_PAGE_SIZE;
}

export function readHoldingRoute(search: string): HoldingRouteState {
  let params: URLSearchParams;
  try {
    params = new URLSearchParams(search.startsWith('?') ? search.slice(1) : search);
  } catch {
    return { period: '', direction: '', snapshotId: '', lineId: '', pairId: '', pageSize: DEFAULT_PAGE_SIZE };
  }
  const rawPeriod = (params.get('holdingPeriod') ?? '').trim();
  return {
    period: SAFE_PERIOD_RE.test(rawPeriod) ? rawPeriod : '',
    direction: sanitizeRef(params.get('holdingDir')),
    snapshotId: sanitizeRef(params.get('holdingSnapshot')),
    lineId: sanitizeRef(params.get('holdingLine')),
    pairId: sanitizeRef(params.get('holdingPair')),
    pageSize: normalizePageSize(params.get('holdingPageSize')),
  };
}

export function writeHoldingRoute(baseSearch: string, state: Partial<HoldingRouteState>): string {
  let params: URLSearchParams;
  try {
    params = new URLSearchParams(baseSearch.startsWith('?') ? baseSearch.slice(1) : baseSearch);
  } catch {
    params = new URLSearchParams();
  }
  const apply = (key: string, val: string | undefined) => {
    const clean = val ? val.trim() : '';
    if (!clean) params.delete(key);
    else params.set(key, clean);
  };
  if (state.period !== undefined) {
    apply('holdingPeriod', SAFE_PERIOD_RE.test(state.period.trim()) ? state.period.trim() : '');
  }
  if (state.direction !== undefined) apply('holdingDir', sanitizeRef(state.direction));
  if (state.snapshotId !== undefined) apply('holdingSnapshot', sanitizeRef(state.snapshotId));
  if (state.lineId !== undefined) apply('holdingLine', sanitizeRef(state.lineId));
  if (state.pairId !== undefined) apply('holdingPair', sanitizeRef(state.pairId));
  if (state.pageSize !== undefined) {
    params.set('holdingPageSize', String(normalizePageSize(state.pageSize)));
  }
  const qs = params.toString();
  return qs ? `?${qs}` : '';
}

export function formatHoldingMoney(value: MoneyDto | null | undefined): string {
  if (!value) return '— (не подтверждено)';
  return formatCashMoney(value);
}

export function reasonLabelRu(reason: HoldingIncompleteReason | null): string {
  switch (reason) {
    case 'unknown_currency':
      return 'Неизвестная валюта строки — итог удержан (подстановка RUB запрещена)';
    case 'elimination_broken':
      return 'Нарушена пара исключения оборота';
    case 'elimination_disputed':
      return 'Спор по паре исключения оборота — итог удержан';
    case 'elimination_unconfirmed':
      return 'Неподтверждённая пара исключения оборота';
    case 'incomplete_read':
      return 'Незавершённое чтение или разрыв потока — запросите новый снимок';
    case 'permission_revoked':
      return 'Состав ограничен отзывом прав — полный итог скрыт';
    case 'scope_changed':
      return 'Область или снимок изменились — продолжение недействительно';
    case 'out_of_perimeter':
      return 'Строка вне периметра без объяснения исключения';
    case 'grand_total_closed':
      return 'Публикация общего итога отключена (откат маршрута)';
    case null:
      return '';
  }
}

export function closeGrandTotalEnvelope(
  env: HoldingConsolidatedEnvelope,
): HoldingConsolidatedEnvelope {
  const closedCurrencies: Record<string, HoldingCurrencyTotal> = {};
  for (const [code, rec] of Object.entries(env.currencies)) {
    closedCurrencies[code] = {
      ...rec,
      complete: false,
      consolidatedTotal: null,
      incompleteReason: 'grand_total_closed',
    };
  }
  return {
    ...env,
    mgmtTotal: null,
    elimTotal: null,
    consolidatedTotal: null,
    reconciliationDigest: null,
    scope: {
      ...env.scope,
      complete: false,
      reason: 'grand_total_closed',
    },
    currencies: closedCurrencies,
  };
}

export interface HoldingConsolidationController {
  readonly viewState: ShallowRef<HoldingViewState>;
  readonly period: Ref<string>;
  readonly direction: Ref<string>;
  readonly pageSize: Ref<number>;
  readonly activePairId: Ref<string>;
  readonly activeLineId: Ref<string>;
  readonly lastConfirmedVersion: Ref<string | null>;
  readonly lastAttemptKey: Ref<string>;
  readonly pendingFocus: ShallowRef<HoldingFocusTarget | null>;
  openComposition(opts?: { cursor?: string | undefined; snapshotId?: string | undefined; attemptKey?: string | undefined }): Promise<void>;
  refreshNewSnapshot(): Promise<void>;
  openPair(pairId: string): void;
  returnToLine(lineId: string): void;
  applyRollback(): void;
  setScope(next: HoldingContextScope): void;
  handleSessionExpired(message?: string): void;
  restoreFromRoute(route: HoldingRouteState): void;
  snapshotRoute(): HoldingRouteState;
}

function isHoldingProblem(err: unknown): err is HoldingProblem {
  return (
    typeof err === 'object' &&
    err !== null &&
    'status' in err &&
    'code' in err &&
    'message' in err
  );
}

export function createHoldingConsolidationController(
  transport: HoldingTransportPort,
  initialScope: HoldingContextScope,
  initialPeriod = '2026-03',
): HoldingConsolidationController {
  const currentScope = shallowRef<HoldingContextScope>(initialScope);
  const viewState = shallowRef<HoldingViewState>({ kind: 'idle' });
  const period = ref<string>(initialPeriod);
  const direction = ref<string>('');
  const pageSize = ref<number>(DEFAULT_PAGE_SIZE);
  const activePairId = ref<string>('');
  const activeLineId = ref<string>('');
  const lastConfirmedVersion = ref<string | null>(null);
  const lastAttemptKey = ref<string>('');
  /** Kept outside panel component so resize/close/session-expiry preserves focus-return safely. */
  const pendingFocus = shallowRef<HoldingFocusTarget | null>(null);
  let seq = 0;
  let activeGeneration = 0;

  const nextAttemptKey = (): string => {
    seq += 1;
    return `grp_${currentScope.value.orgId}_${period.value}_${seq}`;
  };

  const clearDisclosure = (keepFocus: boolean) => {
    activePairId.value = '';
    if (!keepFocus) {
      activeLineId.value = '';
      pendingFocus.value = null;
    }
  };

  const openComposition = async (opts?: {
    cursor?: string | undefined;
    snapshotId?: string | undefined;
    attemptKey?: string | undefined;
  }): Promise<void> => {
    const scope = currentScope.value;
    const gen = ++activeGeneration;
    const attemptKey = opts?.attemptKey ?? nextAttemptKey();
    lastAttemptKey.value = attemptKey;

    if (!scope.canRead) {
      clearDisclosure(false);
      viewState.value = {
        kind: 'error',
        attemptKey,
        problem: {
          status: 403,
          code: 'aifina.auth.permission_denied',
          message: 'Нет полномочий на просмотр состава группы компаний.',
          retryable: false,
        },
      };
      return;
    }
    if (direction.value && !scope.allowedDirections.includes('*') && !scope.allowedDirections.includes(direction.value)) {
      clearDisclosure(false);
      viewState.value = {
        kind: 'error',
        attemptKey,
        problem: {
          status: 403,
          code: 'aifina.auth.direction_denied',
          message: 'Выбранное направление недоступно для вашей роли.',
          retryable: false,
        },
      };
      return;
    }

    viewState.value = { kind: 'loading', attemptKey, period: period.value };
    try {
      const env = await transport.readConsolidated(scope, {
        postingPeriod: period.value,
        grouping: 'ROLLUP',
        pageSize: pageSize.value,
        directionId: direction.value || undefined,
        cursor: opts?.cursor,
        snapshotId: opts?.snapshotId,
        attemptKey,
        lastConfirmedVersion: lastConfirmedVersion.value ?? undefined,
      });
      if (gen !== activeGeneration || scope.orgId !== currentScope.value.orgId) {
        return;
      }
      if (env.policyEpoch !== null && env.policyEpoch !== currentScope.value.policyEpoch) {
        clearDisclosure(false);
        viewState.value = {
          kind: 'error',
          attemptKey,
          problem: {
            status: 409,
            code: 'ERR_CURSOR_EPOCH_CHANGED',
            message: 'Права изменились во время чтения. Прежний состав закрыт — запросите новый снимок.',
            retryable: true,
            hint: 'Запросите новый снимок под действующими правами.',
          },
        };
        return;
      }
      if (env.scope.complete && env.reconciliationDigest) {
        lastConfirmedVersion.value = env.reconciliationDigest;
      }
      viewState.value = { kind: 'loaded', envelope: env };
    } catch (err: unknown) {
      if (gen !== activeGeneration) return;
      const problem: HoldingProblem = isHoldingProblem(err)
        ? err
        : {
            status: 503,
            code: 'aifina.transport.unavailable',
            message: 'Сбой чтения состава группы. Повторите с новым снимком.',
            retryable: true,
          };
      if (problem.status === 401) {
        handleSessionExpired(problem.message);
        return;
      }
      if (problem.status === 403 || problem.status === 409) {
        clearDisclosure(false);
      }
      viewState.value = { kind: 'error', attemptKey, problem };
    }
  };

  const refreshNewSnapshot = async (): Promise<void> => {
    clearDisclosure(false);
    await openComposition();
  };

  const openPair = (pairId: string): void => {
    if (viewState.value.kind !== 'loaded') return;
    const pair = viewState.value.envelope.pairs?.[pairId];
    if (!pair) return;
    activePairId.value = pairId;
    const firstBookmark = pair.sourceBookmarks[0];
    if (firstBookmark) {
      pendingFocus.value = {
        orgId: currentScope.value.orgId,
        lineId: firstBookmark.lineId,
        pairId,
        period: period.value,
        direction: direction.value,
      };
    }
  };

  const returnToLine = (lineId: string): void => {
    activePairId.value = '';
    activeLineId.value = lineId;
    pendingFocus.value = {
      orgId: currentScope.value.orgId,
      lineId,
      pairId: '',
      period: period.value,
      direction: direction.value,
    };
  };

  const applyRollback = (): void => {
    if (viewState.value.kind !== 'loaded') return;
    viewState.value = {
      kind: 'loaded',
      envelope: closeGrandTotalEnvelope(viewState.value.envelope),
    };
  };

  const handleSessionExpired = (message = 'Сессия истекла. Войдите снова для просмотра состава.'): void => {
    activeGeneration += 1;
    if (activeLineId.value) {
      pendingFocus.value = {
        orgId: currentScope.value.orgId,
        lineId: activeLineId.value,
        pairId: activePairId.value,
        period: period.value,
        direction: direction.value,
      };
    }
    activePairId.value = '';
    viewState.value = {
      kind: 'session_expired',
      message,
      attemptKey: lastAttemptKey.value,
    };
  };

  const setScope = (next: HoldingContextScope): void => {
    const prev = currentScope.value;
    currentScope.value = next;
    const orgChanged = prev.orgId !== next.orgId;
    const epochChanged = prev.policyEpoch !== next.policyEpoch;
    const rightsNarrowed = !next.canRead || epochChanged || prev.roleId !== next.roleId;

    if (orgChanged) {
      // Never auto-substitute or leak focus bookmarks across organizations.
      activeGeneration += 1;
      clearDisclosure(false);
      lastConfirmedVersion.value = null;
      viewState.value = { kind: 'idle' };
      return;
    }
    if (rightsNarrowed) {
      activeGeneration += 1;
      clearDisclosure(false);
      if (!next.canRead) {
        viewState.value = {
          kind: 'error',
          attemptKey: lastAttemptKey.value,
          problem: {
            status: 403,
            code: 'aifina.auth.permission_revoked',
            message: 'Доступ к составу группы отозван. Старое раскрытие закрыто.',
            retryable: false,
          },
        };
      } else {
        viewState.value = { kind: 'idle' };
      }
      return;
    }
    if (pendingFocus.value && pendingFocus.value.orgId === next.orgId) {
      activeLineId.value = pendingFocus.value.lineId;
    }
  };

  const restoreFromRoute = (route: HoldingRouteState): void => {
    if (route.period) period.value = route.period;
    direction.value = route.direction;
    pageSize.value = route.pageSize;
    activePairId.value = route.pairId;
    activeLineId.value = route.lineId;
    if (route.lineId) {
      pendingFocus.value = {
        orgId: currentScope.value.orgId,
        lineId: route.lineId,
        pairId: route.pairId,
        period: period.value,
        direction: direction.value,
      };
    }
  };

  const snapshotRoute = (): HoldingRouteState => ({
    period: period.value,
    direction: direction.value,
    snapshotId: viewState.value.kind === 'loaded' ? (viewState.value.envelope.scope.snapshotId ?? '') : '',
    lineId: activeLineId.value,
    pairId: activePairId.value,
    pageSize: pageSize.value,
  });

  return {
    viewState,
    period,
    direction,
    pageSize,
    activePairId,
    activeLineId,
    lastConfirmedVersion,
    lastAttemptKey,
    pendingFocus,
    openComposition,
    refreshNewSnapshot,
    openPair,
    returnToLine,
    applyRollback,
    setScope,
    handleSessionExpired,
    restoreFromRoute,
    snapshotRoute,
  };
}
