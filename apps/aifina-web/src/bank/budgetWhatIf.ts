import { ref, shallowRef, type Ref, type ShallowRef } from 'vue';
import { parseWireJson } from '../money/wireMoney';
import { parseMoneyDto, type CurrencyCode, type MoneyDto } from '../transport/apiClient';
import { formatCashMoney } from '../cockpit/cashDaySnapshot';
import { formatSignedMoneyRu, type BudgetPlanRevision } from './budgetPlanFact';

export const BDDS_WHAT_IF_PATH_PREFIX = '/api/v1/treasury/bdds-limits/';

export interface WhatIfScope {
  readonly orgId: string;
  readonly roleId: string;
  readonly canRead: boolean;
  readonly policyEpoch: number;
  readonly clientVersion: string;
}

export interface WhatIfRequest {
  readonly limitId: string;
  readonly periodMonth: string;
  readonly revisionNo: number;
  readonly deltaMinor: string;
}

export interface WhatIfResult {
  readonly schemaVersion: number;
  readonly mode: 'read_only_what_if';
  readonly operation: string;
  readonly mutated: false;
  readonly effectsCount: 0;
  readonly limitId: string;
  readonly periodMonth: string;
  readonly baseRevisionId: string;
  readonly baseRevisionNo: number;
  readonly activeRevisionId: string | null;
  readonly activeRevisionNo: number | null;
  readonly currency: CurrencyCode;
  readonly basePlan: MoneyDto;
  readonly delta: MoneyDto;
  readonly variantPlan: MoneyDto;
  readonly diffFromBase: MoneyDto;
}

export interface WhatIfProblem {
  readonly status: number;
  readonly code: string;
  readonly message: string;
  readonly baseLost: boolean;
}

export interface BudgetWhatIfTransportPort {
  calculate(scope: WhatIfScope, input: WhatIfRequest): Promise<WhatIfResult>;
}

const STRICT_I64_MINOR_RE = /^-?\d+$/;

export function isValidMinorIntegerString(raw: string): boolean {
  const s = raw.trim();
  if (!s || !STRICT_I64_MINOR_RE.test(s)) return false;
  try {
    const n = BigInt(s);
    return n >= -9223372036854775808n && n <= 9223372036854775807n;
  } catch {
    return false;
  }
}

export function createHttpBudgetWhatIfTransport(opts: {
  baseUrl?: string;
  limitId: () => string;
  fetchFn?: typeof globalThis.fetch;
}): BudgetWhatIfTransportPort {
  const fetchImpl = opts.fetchFn ?? globalThis.fetch.bind(globalThis);
  const base = (opts.baseUrl ?? '').replace(/\/+$/, '');

  return {
    async calculate(scope: WhatIfScope, input: WhatIfRequest): Promise<WhatIfResult> {
      const limitId = input.limitId || opts.limitId();
      if (!limitId) {
        throw {
          status: 422,
          code: 'aifina.budget.base_revision_missing',
          message: 'Не выбран базовый план для расчёта варианта.',
          baseLost: true,
        } satisfies WhatIfProblem;
      }
      const deltaMinor = input.deltaMinor.trim();
      if (!isValidMinorIntegerString(deltaMinor)) {
        throw {
          status: 422,
          code: 'aifina.validation.invalid_payload',
          message: 'Изменение расхода должно быть целым числом в минорных единицах (копейках).',
          baseLost: false,
        } satisfies WhatIfProblem;
      }
      const qs = new URLSearchParams({
        schemaVersion: '1',
        periodMonth: input.periodMonth,
        revisionNo: String(input.revisionNo),
        deltaMinor,
      });
      const url = `${base}${BDDS_WHAT_IF_PATH_PREFIX}${encodeURIComponent(limitId)}/what-if?${qs.toString()}`;
      let resp: Response;
      try {
        resp = await fetchImpl(url, {
          method: 'GET',
          headers: {
            Accept: 'application/json',
            'X-Aifina-Org-Id': scope.orgId,
            'X-Aifina-Client-Version': scope.clientVersion,
            'AiFina-Version': '2026-10-01',
          },
        });
      } catch (err) {
        throw {
          status: 0,
          code: 'aifina.transport.network_error',
          message: err instanceof Error ? err.message : 'Ответ расчёта варианта оборвался.',
          baseLost: false,
        } satisfies WhatIfProblem;
      }
      const text = await resp.text();
      let parsed: unknown = null;
      if (text) {
        try {
          parsed = parseWireJson(text);
        } catch {
          parsed = null;
        }
      }
      if (!resp.ok) {
        const rec = (typeof parsed === 'object' && parsed !== null ? parsed : {}) as Record<string, unknown>;
        const code = typeof rec['code'] === 'string' && rec['code'].trim()
          ? rec['code'].trim()
          : 'aifina.what_if.failed';
        const message =
          (typeof rec['detail'] === 'string' && rec['detail'].trim()) ||
          (typeof rec['message'] === 'string' && rec['message'].trim()) ||
          `HTTP ${resp.status}`;
        const baseLost =
          resp.status === 404 || code === 'aifina.budget.base_revision_missing';
        throw {
          status: resp.status,
          code,
          message,
          baseLost,
        } satisfies WhatIfProblem;
      }
      const rawData =
        typeof parsed === 'object' && parsed !== null && 'data' in parsed
          ? (parsed as Record<string, unknown>)['data']
          : parsed;
      const d = (typeof rawData === 'object' && rawData !== null ? rawData : {}) as Record<string, unknown>;
      if (d['mutated'] !== false || Number(d['effectsCount']) !== 0) {
        throw {
          status: 500,
          code: 'aifina.what_if.unexpected_mutation',
          message: 'Сервер вернул небезопасный ответ расчёта варианта.',
          baseLost: false,
        } satisfies WhatIfProblem;
      }
      const basePlan = parseMoneyDto(d['basePlan']);
      const delta = parseMoneyDto(d['delta']);
      const variantPlan = parseMoneyDto(d['variantPlan']);
      const diffFromBase = parseMoneyDto(d['diffFromBase']);
      return {
        schemaVersion: Number(d['schemaVersion'] ?? 1),
        mode: 'read_only_what_if',
        operation: String(d['operation'] ?? 'aifina.cfo.what_if/make_scenario'),
        mutated: false,
        effectsCount: 0,
        limitId: String(d['limitId'] ?? limitId),
        periodMonth: String(d['periodMonth'] ?? input.periodMonth),
        baseRevisionId: String(d['baseRevisionId'] ?? ''),
        baseRevisionNo: Number(d['baseRevisionNo'] ?? input.revisionNo),
        activeRevisionId: typeof d['activeRevisionId'] === 'string' ? d['activeRevisionId'] : null,
        activeRevisionNo:
          typeof d['activeRevisionNo'] === 'number' && Number.isFinite(d['activeRevisionNo'])
            ? d['activeRevisionNo']
            : null,
        currency: basePlan.currency,
        basePlan,
        delta,
        variantPlan,
        diffFromBase,
      };
    },
  };
}

export type WhatIfPhase = 'idle' | 'loading' | 'ready' | 'error' | 'base_lost' | 'forbidden';

export interface BudgetWhatIfController {
  readonly phase: Ref<WhatIfPhase>;
  readonly deltaInput: Ref<string>;
  readonly result: ShallowRef<WhatIfResult | null>;
  readonly errorMessage: Ref<string>;
  readonly errorCode: Ref<string>;
  readonly pinnedRevision: ShallowRef<BudgetPlanRevision | null>;
  setScope(next: WhatIfScope): void;
  selectBaseRevision(rev: BudgetPlanRevision | null): void;
  resetComparison(reason?: string): void;
  calculate(limitId: string, overrideBase?: BudgetPlanRevision | null): Promise<WhatIfResult | null>;
  formatMoney(m: MoneyDto): string;
  formatDiff(m: MoneyDto): string;
}

export function createBudgetWhatIfController(
  transport: BudgetWhatIfTransportPort,
  initialScope: WhatIfScope,
): BudgetWhatIfController {
  let scope: WhatIfScope = { ...initialScope };
  let gen = 0;

  const phase = ref<WhatIfPhase>('idle');
  const deltaInput = ref<string>('2000000');
  const result = shallowRef<WhatIfResult | null>(null);
  const errorMessage = ref<string>('');
  const errorCode = ref<string>('');
  const pinnedRevision = shallowRef<BudgetPlanRevision | null>(null);

  function clearState(nextPhase: WhatIfPhase, msg = '', code = '') {
    result.value = null;
    errorMessage.value = msg;
    errorCode.value = code;
    phase.value = nextPhase;
  }

  function setScope(next: WhatIfScope) {
    const orgChanged = next.orgId !== scope.orgId;
    const epochChanged = next.policyEpoch !== scope.policyEpoch;
    const lostAccess = !next.canRead;
    scope = { ...next };
    if (orgChanged || epochChanged || lostAccess) {
      gen += 1;
      pinnedRevision.value = null;
      if (lostAccess) {
        clearState('forbidden', 'Доступ к сценариям отозван или не подтверждён.', 'aifina.authz.forbidden');
      } else {
        clearState('idle');
      }
    }
  }

  function selectBaseRevision(rev: BudgetPlanRevision | null) {
    if (rev && rev.orgId !== scope.orgId) return;
    pinnedRevision.value = rev;
    if (!rev) {
      clearState('idle');
    } else if (phase.value === 'base_lost' || phase.value === 'error') {
      clearState('idle');
    }
  }

  function resetComparison(reason?: string) {
    gen += 1;
    pinnedRevision.value = null;
    clearState(reason ? 'base_lost' : 'idle', reason ?? '', reason ? 'aifina.budget.base_revision_missing' : '');
  }

  async function calculate(
    limitId: string,
    overrideBase?: BudgetPlanRevision | null,
  ): Promise<WhatIfResult | null> {
    if (!scope.canRead) {
      clearState('forbidden', 'Нет права report.mgmt.read для расчёта варианта.', 'aifina.authz.forbidden');
      return null;
    }
    const base = overrideBase !== undefined ? overrideBase : pinnedRevision.value;
    if (!base) {
      clearState('base_lost', 'Базовая версия не выбрана. Выберите базовый план заново.', 'aifina.budget.base_revision_missing');
      return null;
    }
    if (base.orgId !== scope.orgId) {
      gen += 1;
      pinnedRevision.value = null;
      clearState('forbidden', 'Базовая версия принадлежит другой организации.', 'aifina.authz.org_mismatch');
      return null;
    }
    const deltaMinor = deltaInput.value.trim();
    if (!isValidMinorIntegerString(deltaMinor)) {
      clearState(
        'error',
        'Изменение расхода должно быть целым числом в копейках.',
        'aifina.validation.invalid_payload',
      );
      return null;
    }
    pinnedRevision.value = base;
    const reqGen = ++gen;
    const reqOrg = scope.orgId;
    const reqEpoch = scope.policyEpoch;
    errorMessage.value = '';
    errorCode.value = '';
    phase.value = 'loading';
    try {
      const res = await transport.calculate(scope, {
        limitId: limitId || base.articleId,
        periodMonth: base.period,
        revisionNo: base.versionNo,
        deltaMinor,
      });
      if (reqGen !== gen || scope.orgId !== reqOrg || scope.policyEpoch !== reqEpoch || !scope.canRead) {
        return null;
      }
      result.value = res;
      phase.value = 'ready';
      return res;
    } catch (err) {
      if (reqGen !== gen || scope.orgId !== reqOrg || scope.policyEpoch !== reqEpoch || !scope.canRead) {
        return null;
      }
      const p = err as Partial<WhatIfProblem>;
      const status = typeof p.status === 'number' ? p.status : 0;
      const code = typeof p.code === 'string' ? p.code : 'aifina.what_if.failed';
      const msg = typeof p.message === 'string' ? p.message : 'Не удалось рассчитать вариант.';
      if (status === 403 || status === 401) {
        pinnedRevision.value = null;
        clearState('forbidden', msg, code);
      } else if (p.baseLost || status === 404) {
        pinnedRevision.value = null;
        clearState('base_lost', msg, code);
      } else {
        clearState('error', msg, code);
      }
      return null;
    }
  }

  return {
    phase,
    deltaInput,
    result,
    errorMessage,
    errorCode,
    pinnedRevision,
    setScope,
    selectBaseRevision,
    resetComparison,
    calculate,
    formatMoney: formatCashMoney,
    formatDiff: formatSignedMoneyRu,
  };
}
