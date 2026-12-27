import { ref, shallowRef, type Ref, type ShallowRef } from 'vue';
import { type CurrencyCode, type MoneyDto } from '../transport/apiClient';
import { formatCashMoney } from '../cockpit/cashDaySnapshot';
import { evaluateLimitPreview, type LimitPolicy } from './budgetRequestReview';

export interface FactBasisEntry {
  readonly basisId: string;
  readonly label: string;
  readonly amount: MoneyDto;
  readonly confirmedAt: string;
}

export interface BudgetPlanRevision {
  readonly orgId: string;
  readonly revisionId: string;
  readonly versionNo: number;
  readonly period: string;
  readonly articleId: string;
  readonly articleTitle: string;
  readonly currency: CurrencyCode;
  readonly planAmount: MoneyDto;
  readonly confirmedFact: MoneyDto;
  readonly reservedAmount: MoneyDto;
  readonly requestPolicy: LimitPolicy;
  readonly executionPolicy: LimitPolicy;
  readonly authorId: string;
  readonly basisSummary: string;
  readonly validFrom: string;
  readonly validTo: string;
  readonly publishedAt: string;
  readonly attemptKey: string;
  readonly factBasis: readonly FactBasisEntry[];
}

export interface PlanFactMetrics {
  readonly currency: CurrencyCode;
  readonly plan: MoneyDto;
  readonly fact: MoneyDto;
  readonly reserved: MoneyDto;
  /** Exact `fact - plan` in minor units (negative means underspend). */
  readonly varianceFactMinusPlan: MoneyDto;
  readonly availableForLimit: MoneyDto;
}

export interface CompatibilityDecision {
  readonly mode: 'new_client_new_core' | 'old_client_new_core' | 'incompatible_client_core';
  readonly readAllowed: boolean;
  readonly writeAllowed: boolean;
  readonly actionPrompt: string | null;
}

export interface PlanFactScope {
  readonly orgId: string;
  readonly actorId: string;
  readonly roleId: string;
  readonly canRead: boolean;
  readonly canPublish: boolean;
  readonly policyEpoch: number;
  readonly allowedPeriods: readonly string[];
  readonly clientVersion: string;
}

export interface PublishPlanInput {
  readonly attemptKey: string;
  readonly period: string;
  readonly limitId?: string | undefined;
  readonly directionId?: string | undefined;
  readonly articleId: string;
  readonly articleTitle: string;
  readonly expectedVersionNo: number;
  readonly planAmount: MoneyDto;
  readonly requestPolicy: LimitPolicy;
  readonly executionPolicy: LimitPolicy;
  readonly basisSummary: string;
  readonly validFrom: string;
  readonly validTo: string;
}

export interface PlanFactProblem {
  readonly status: number;
  readonly code: string;
  readonly message: string;
  readonly retryable: boolean;
  readonly supportRef?: string;
}

export interface PlanFactPendingOutcome {
  readonly attemptKey: string;
  readonly period: string;
  readonly articleId: string;
  readonly orgId: string;
  readonly policyEpoch: number;
  readonly startedAtMs: number;
  readonly supportRef: string;
  readonly message: string;
}

export interface PlanFactRouteState {
  readonly period: string;
  readonly articleId: string;
  readonly revisionId: string;
  readonly attemptKey: string;
}

export interface BudgetPlanFactTransportPort {
  loadRevisions(scope: PlanFactScope, period?: string): Promise<{
    revisions: readonly BudgetPlanRevision[];
    publishedPeriods: readonly string[];
  }>;
  publishRevision(
    scope: PlanFactScope,
    input: PublishPlanInput,
  ): Promise<BudgetPlanRevision>;
  lookupByAttemptKey(
    scope: PlanFactScope,
    attemptKey: string,
  ): Promise<BudgetPlanRevision | null>;
}

export type PlanFactPhase =
  | 'idle'
  | 'loading'
  | 'empty'
  | 'ready'
  | 'publishing'
  | 'unknown_outcome'
  | 'conflict'
  | 'denied'
  | 'incompatible'
  | 'vanished'
  | 'error';

const FORBIDDEN_PLAN_URL_PARAMS = new Set([
  'minor',
  'amount',
  'amountMinor',
  'planMinor',
  'factMinor',
  'reservedMinor',
  'varianceMinor',
]);

const SAFE_TOKEN_RE = /^[A-Za-z0-9._:-]{1,96}$/;
const SAFE_PERIOD_RE = /^\d{4}-\d{2}$/;

function isPlanFactProblem(err: unknown): err is PlanFactProblem {
  return (
    typeof err === 'object' &&
    err !== null &&
    'status' in err &&
    'code' in err &&
    'message' in err
  );
}

/**
 * Mirrors `crates/aifina-api/src/routes/action_results.rs::evaluate_compatibility` (B46b/Z155).
 */
export function evaluateClientCompatibility(clientVersion: string): CompatibilityDecision {
  switch (clientVersion.trim()) {
    case '1':
    case '1.0':
      return {
        mode: 'new_client_new_core',
        readAllowed: true,
        writeAllowed: true,
        actionPrompt: null,
      };
    case '0.9':
      return {
        mode: 'old_client_new_core',
        readAllowed: true,
        writeAllowed: false,
        actionPrompt: 'Чтение прежнего результата разрешено; для новых записей обновите клиент до v1.',
      };
    default:
      return {
        mode: 'incompatible_client_core',
        readAllowed: false,
        writeAllowed: false,
        actionPrompt: 'Версия клиента не поддерживается. Откройте поддерживаемый вход контракта v1.',
      };
  }
}

/**
 * Computes exact BigInt `fact - plan` variance and available limit headroom.
 */
export function computePlanFactMetrics(rev: BudgetPlanRevision): PlanFactMetrics {
  const c = rev.currency;
  if (rev.planAmount.currency !== c || rev.confirmedFact.currency !== c || rev.reservedAmount.currency !== c) {
    throw new TypeError(`aifina.treasury.budget_currency_mismatch:${rev.revisionId}`);
  }
  const plan = BigInt(rev.planAmount.minor);
  const fact = BigInt(rev.confirmedFact.minor);
  const reserved = BigInt(rev.reservedAmount.minor);
  const variance = fact - plan;
  const used = fact + reserved;
  const available = plan > used ? plan - used : 0n;
  return {
    currency: c,
    plan: rev.planAmount,
    fact: rev.confirmedFact,
    reserved: rev.reservedAmount,
    varianceFactMinusPlan: { minor: variance.toString() as MoneyDto['minor'], currency: c },
    availableForLimit: { minor: available.toString() as MoneyDto['minor'], currency: c },
  };
}

export function previewRequestAgainstRevision(
  rev: BudgetPlanRevision,
  requestAmount: MoneyDto,
) {
  return evaluateLimitPreview(
    {
      limitId: rev.articleId,
      revisionNo: rev.versionNo,
      currency: rev.currency,
      limit: rev.planAmount,
      reserved: rev.reservedAmount,
      consumed: rev.confirmedFact,
      policy: rev.requestPolicy,
    },
    requestAmount,
  );
}

export function formatSignedMoneyRu(money: MoneyDto): string {
  const v = BigInt(money.minor);
  const formatted = formatCashMoney({ minor: (v < 0n ? -v : v).toString() as MoneyDto['minor'], currency: money.currency });
  if (v < 0n) return `−${formatted}`;
  if (v > 0n) return `+${formatted}`;
  return formatted;
}

export function readPlanFactRoute(
  search = typeof window !== 'undefined' ? window.location.search : '',
): PlanFactRouteState {
  const params = new URLSearchParams(search);
  const rawPeriod = (params.get('period') ?? '').trim();
  const safe = (key: string): string => {
    const val = (params.get(key) ?? '').trim();
    return SAFE_TOKEN_RE.test(val) ? val : '';
  };
  return {
    period: SAFE_PERIOD_RE.test(rawPeriod) ? rawPeriod : '',
    articleId: safe('articleId'),
    revisionId: safe('revisionId'),
    attemptKey: safe('attemptKey'),
  };
}

export function writePlanFactRoute(
  next: Partial<PlanFactRouteState>,
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  let changed = false;
  for (const key of FORBIDDEN_PLAN_URL_PARAMS) {
    if (url.searchParams.has(key)) {
      url.searchParams.delete(key);
      changed = true;
    }
  }
  const sync = (key: string, val: string | undefined, re: RegExp = SAFE_TOKEN_RE) => {
    const clean = val && re.test(val.trim()) ? val.trim() : '';
    const prev = url.searchParams.get(key) ?? '';
    if (clean !== prev) {
      if (clean) url.searchParams.set(key, clean);
      else url.searchParams.delete(key);
      changed = true;
    }
  };
  if ('period' in next) sync('period', next.period, SAFE_PERIOD_RE);
  if ('articleId' in next) sync('articleId', next.articleId);
  if ('revisionId' in next) sync('revisionId', next.revisionId);
  if ('attemptKey' in next) sync('attemptKey', next.attemptKey);

  if (changed) {
    const target = `${url.pathname}${url.search}${url.hash}`;
    const state = {
      ...(typeof window.history.state === 'object' && window.history.state !== null
        ? (window.history.state as Record<string, unknown>)
        : {}),
      afPlanFactAttemptKey: url.searchParams.get('attemptKey') ?? '',
    };
    if (mode === 'push') window.history.pushState(state, '', target);
    else window.history.replaceState(state, '', target);
  }
}

export interface BudgetPlanFactController {
  readonly phase: Ref<PlanFactPhase>;
  readonly compatibility: ShallowRef<CompatibilityDecision>;
  readonly revisions: ShallowRef<readonly BudgetPlanRevision[]>;
  readonly publishedPeriods: ShallowRef<readonly string[]>;
  readonly activePeriod: Ref<string>;
  readonly activeRevision: ShallowRef<BudgetPlanRevision | null>;
  readonly pendingOutcome: ShallowRef<PlanFactPendingOutcome | null>;
  readonly errorMessage: Ref<string>;
  readonly supportRef: Ref<string>;
  readonly lastConfirmedVersion: Ref<string>;
  readonly lastRecoverySeconds: Ref<number | null>;
  readonly focusReturnKey: Ref<string>;
  readonly offerRepublishForPeriod: Ref<boolean>;
  setScope(scope: PlanFactScope): void;
  load(period?: string): Promise<void>;
  selectPeriod(period: string): void;
  selectRevision(revisionId: string): void;
  publish(input: PublishPlanInput): Promise<BudgetPlanRevision | null>;
  recoverByAttemptKey(attemptKey: string): Promise<BudgetPlanRevision | null>;
  restoreFromRoute(route: PlanFactRouteState): Promise<string | null>;
}

/**
 * Headless controller kept outside mounted Vue panels so draft/pending publications,
 * version history, and compatibility prompts survive resize, reload, and org switches.
 */
export function createBudgetPlanFactController(
  transport: BudgetPlanFactTransportPort,
  initialScope: PlanFactScope,
  clock: () => number = () => Date.now(),
): BudgetPlanFactController {
  let scope: PlanFactScope = initialScope;
  let seq = 0;

  const phase = ref<PlanFactPhase>('idle');
  const compatibility = shallowRef<CompatibilityDecision>(
    evaluateClientCompatibility(initialScope.clientVersion),
  );
  const revisions = shallowRef<readonly BudgetPlanRevision[]>([]);
  const publishedPeriods = shallowRef<readonly string[]>([]);
  const activePeriod = ref(initialScope.allowedPeriods[0] ?? '');
  const activeRevision = shallowRef<BudgetPlanRevision | null>(null);
  const pendingOutcome = shallowRef<PlanFactPendingOutcome | null>(null);
  const errorMessage = ref('');
  const supportRef = ref('');
  const lastConfirmedVersion = ref('');
  const lastRecoverySeconds = ref<number | null>(null);
  const focusReturnKey = ref('');
  const offerRepublishForPeriod = ref(false);

  function isCurrent(reqSeq: number, orgId: string, epoch: number): boolean {
    return reqSeq === seq && scope.orgId === orgId && scope.policyEpoch === epoch;
  }

  function applyCompatibility(): CompatibilityDecision {
    const decision = evaluateClientCompatibility(scope.clientVersion);
    compatibility.value = decision;
    return decision;
  }

  function clearReport(): void {
    revisions.value = [];
    publishedPeriods.value = [];
    activeRevision.value = null;
    focusReturnKey.value = '';
    offerRepublishForPeriod.value = false;
  }

  function fail(err: unknown, fallback: string): void {
    if (isPlanFactProblem(err)) {
      supportRef.value = err.supportRef ?? '';
      errorMessage.value = err.message || fallback;
      if (err.status === 401 || err.status === 403) {
        clearReport();
        phase.value = 'denied';
        return;
      }
      if (err.status === 409) {
        phase.value = 'conflict';
        return;
      }
      if (err.status === 426) {
        phase.value = 'incompatible';
        return;
      }
      phase.value = 'error';
      return;
    }
    errorMessage.value = err instanceof Error ? err.message : fallback;
    phase.value = 'error';
  }

  function setScope(nextScope: PlanFactScope): void {
    const orgChanged = nextScope.orgId !== scope.orgId;
    seq += 1;
    scope = nextScope;
    const compat = applyCompatibility();

    if (!compat.readAllowed) {
      clearReport();
      errorMessage.value = compat.actionPrompt ?? 'Версия клиента не поддерживается.';
      phase.value = 'incompatible';
      return;
    }

    if (orgChanged) {
      clearReport();
      pendingOutcome.value = null;
      lastConfirmedVersion.value = '';
      errorMessage.value = '';
      supportRef.value = '';
      activePeriod.value = nextScope.allowedPeriods[0] ?? '';
      phase.value = nextScope.canRead ? 'idle' : 'denied';
      return;
    }

    if (!nextScope.canRead) {
      clearReport();
      errorMessage.value = 'Доступ к план-факту отозван.';
      phase.value = 'denied';
      return;
    }

    if (!nextScope.allowedPeriods.includes(activePeriod.value)) {
      activePeriod.value = nextScope.allowedPeriods[0] ?? '';
    }
  }

  async function load(period?: string): Promise<void> {
    const compat = applyCompatibility();
    if (!compat.readAllowed) {
      clearReport();
      errorMessage.value = compat.actionPrompt ?? 'Несовместимая версия клиента.';
      phase.value = 'incompatible';
      return;
    }
    if (!scope.canRead) {
      clearReport();
      errorMessage.value = 'Нет права на чтение план-факта.';
      phase.value = 'denied';
      return;
    }

    const reqSeq = ++seq;
    const orgId = scope.orgId;
    const epoch = scope.policyEpoch;
    const requestedPeriod =
      period && scope.allowedPeriods.includes(period)
        ? period
        : activePeriod.value || scope.allowedPeriods[0] || '';
    phase.value = 'loading';
    errorMessage.value = '';
    supportRef.value = '';

    try {
      const res = await transport.loadRevisions(scope, requestedPeriod || undefined);
      if (!isCurrent(reqSeq, orgId, epoch)) return;
      revisions.value = res.revisions;
      publishedPeriods.value = res.publishedPeriods;

      if (res.revisions.length === 0) {
        activeRevision.value = null;
        // Empty database must allow the first publication for authorized v1 users.
        offerRepublishForPeriod.value = true;
        phase.value = 'empty';
        return;
      }

      if (res.revisions.some(r => r.orgId !== orgId)) {
        clearReport();
        errorMessage.value = 'Ответ содержит данные другой организации и отклонён.';
        phase.value = 'denied';
        return;
      }

      const matching = requestedPeriod
        ? res.revisions.find(r => r.period === requestedPeriod)
        : res.revisions[0];
      const chosen = matching ?? res.revisions[0] ?? null;
      activeRevision.value = chosen;
      if (chosen) {
        activePeriod.value = chosen.period;
        lastConfirmedVersion.value = `${chosen.period}@v${chosen.versionNo}`;
        // Already published period must not re-prompt new publication on return.
        offerRepublishForPeriod.value = false;
        writePlanFactRoute({
          period: chosen.period,
          articleId: chosen.articleId,
          revisionId: chosen.revisionId,
          attemptKey: chosen.attemptKey,
        });
      }
      phase.value = pendingOutcome.value ? 'unknown_outcome' : 'ready';
    } catch (err) {
      if (!isCurrent(reqSeq, orgId, epoch)) return;
      fail(err, 'Не удалось загрузить план-факт и историю версий.');
    }
  }

  function selectPeriod(period: string): void {
    if (!scope.allowedPeriods.includes(period)) {
      errorMessage.value = `Период ${period} вне разрешённой области.`;
      return;
    }
    activePeriod.value = period;
    const found = revisions.value.find(r => r.period === period) ?? null;
    activeRevision.value = found;
    offerRepublishForPeriod.value = found === null;
    if (found) {
      lastConfirmedVersion.value = `${found.period}@v${found.versionNo}`;
      writePlanFactRoute({
        period: found.period,
        articleId: found.articleId,
        revisionId: found.revisionId,
        attemptKey: found.attemptKey,
      });
    }
  }

  function selectRevision(revisionId: string): void {
    const found = revisions.value.find(r => r.revisionId === revisionId) ?? null;
    if (!found) return;
    activeRevision.value = found;
    activePeriod.value = found.period;
    offerRepublishForPeriod.value = false;
    lastConfirmedVersion.value = `${found.period}@v${found.versionNo}`;
    writePlanFactRoute({
      period: found.period,
      articleId: found.articleId,
      revisionId: found.revisionId,
      attemptKey: found.attemptKey,
    });
  }

  async function publish(input: PublishPlanInput): Promise<BudgetPlanRevision | null> {
    const compat = applyCompatibility();
    if (!compat.writeAllowed) {
      errorMessage.value = compat.actionPrompt ?? 'Запись запрещена для этой версии клиента.';
      phase.value = compat.readAllowed ? 'ready' : 'incompatible';
      return null;
    }
    if (!scope.canRead || !scope.canPublish) {
      errorMessage.value = 'Нет права на публикацию версии бюджета.';
      phase.value = 'denied';
      return null;
    }

    const reqSeq = ++seq;
    const orgId = scope.orgId;
    const epoch = scope.policyEpoch;
    const startedAtMs = clock();
    phase.value = 'publishing';
    errorMessage.value = '';
    supportRef.value = '';

    try {
      const saved = await transport.publishRevision(scope, input);
      if (!isCurrent(reqSeq, orgId, epoch)) return null;
      if (saved.orgId !== orgId) {
        clearReport();
        errorMessage.value = 'Ответ публикации относится к другой организации и отклонён.';
        phase.value = 'denied';
        return null;
      }
      pendingOutcome.value = null;
      const rest = revisions.value.filter(r => r.revisionId !== saved.revisionId);
      revisions.value = [saved, ...rest];
      if (!publishedPeriods.value.includes(saved.period)) {
        publishedPeriods.value = [...publishedPeriods.value, saved.period].sort();
      }
      activeRevision.value = saved;
      activePeriod.value = saved.period;
      lastConfirmedVersion.value = `${saved.period}@v${saved.versionNo}`;
      focusReturnKey.value = saved.attemptKey;
      offerRepublishForPeriod.value = false;
      phase.value = 'ready';
      writePlanFactRoute({
        period: saved.period,
        articleId: saved.articleId,
        revisionId: saved.revisionId,
        attemptKey: saved.attemptKey,
      });
      return saved;
    } catch (err) {
      if (!isCurrent(reqSeq, orgId, epoch)) return null;
      if (isPlanFactProblem(err) && (err.status === 0 || err.status === 502 || err.status === 503 || err.status === 504 || err.retryable)) {
        pendingOutcome.value = {
          attemptKey: input.attemptKey,
          period: input.period,
          articleId: input.articleId,
          orgId,
          policyEpoch: epoch,
          startedAtMs,
          supportRef: err.supportRef ?? '',
          message: 'Публикация прервалась. Не создавайте новую редакцию — найдите попытку по ключу.',
        };
        supportRef.value = err.supportRef ?? '';
        errorMessage.value = pendingOutcome.value.message;
        phase.value = 'unknown_outcome';
        return null;
      }
      fail(err, 'Публикация версии отклонена.');
      return null;
    }
  }

  async function recoverByAttemptKey(attemptKey: string): Promise<BudgetPlanRevision | null> {
    const key = attemptKey.trim();
    if (!key) return null;
    const compat = applyCompatibility();
    if (!compat.readAllowed) {
      clearReport();
      errorMessage.value = compat.actionPrompt ?? 'Версия клиента не поддерживается.';
      phase.value = 'incompatible';
      return null;
    }
    if (!scope.canRead) {
      clearReport();
      errorMessage.value = 'Нет права на чтение публикации по ключу.';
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
      const found = await transport.lookupByAttemptKey(scope, key);
      if (!isCurrent(reqSeq, orgId, epoch)) return null;
      if (!found) {
        activeRevision.value = null;
        focusReturnKey.value = '';
        errorMessage.value = `Публикация по ключу ${key} не найдена в текущей организации.`;
        phase.value = 'vanished';
        return null;
      }
      if (!found.orgId || found.orgId !== orgId) {
        // Fail closed: never display or focus a recovered revision from another org.
        activeRevision.value = null;
        focusReturnKey.value = '';
        errorMessage.value = 'Публикация по ключу относится к другой организации и отклонена.';
        phase.value = 'denied';
        return null;
      }
      lastRecoverySeconds.value = Number(Math.max(0, (clock() - startMs) / 1000).toFixed(6));
      pendingOutcome.value = null;
      const rest = revisions.value.filter(r => r.revisionId !== found.revisionId);
      revisions.value = [found, ...rest];
      if (!publishedPeriods.value.includes(found.period)) {
        publishedPeriods.value = [...publishedPeriods.value, found.period].sort();
      }
      activeRevision.value = found;
      activePeriod.value = found.period;
      lastConfirmedVersion.value = `${found.period}@v${found.versionNo}`;
      focusReturnKey.value = key;
      offerRepublishForPeriod.value = false;
      phase.value = 'ready';
      return found;
    } catch (err) {
      if (!isCurrent(reqSeq, orgId, epoch)) return null;
      fail(err, 'Не удалось найти публикацию по ключу.');
      return null;
    }
  }

  async function restoreFromRoute(route: PlanFactRouteState): Promise<string | null> {
    if (!route.attemptKey) return null;
    const compat = applyCompatibility();
    if (!compat.readAllowed || !scope.canRead) {
      focusReturnKey.value = '';
      return null;
    }
    const found = await recoverByAttemptKey(route.attemptKey);
    return found ? route.attemptKey : null;
  }

  return {
    phase,
    compatibility,
    revisions,
    publishedPeriods,
    activePeriod,
    activeRevision,
    pendingOutcome,
    errorMessage,
    supportRef,
    lastConfirmedVersion,
    lastRecoverySeconds,
    focusReturnKey,
    offerRepublishForPeriod,
    setScope,
    load,
    selectPeriod,
    selectRevision,
    publish,
    recoverByAttemptKey,
    restoreFromRoute,
  };
}
