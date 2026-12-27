import { parseWireJson } from '../money/wireMoney';
import { parseMoneyDto, parsePrefixedUlid, type CurrencyCode, type MoneyDto, type PrefixedUlid } from '../transport/apiClient';
import { bff } from '../transport/bffClient';
import { canonicalBody } from '../transport/canonicalBody';
import { HttpProblem, isJsonContentType, readRequestId } from '../transport/http';
import type { LimitPolicy } from './budgetRequestReview';
import type {
  BudgetPlanFactTransportPort,
  BudgetPlanRevision,
  PlanFactProblem,
  PlanFactScope,
  PublishPlanInput,
} from './budgetPlanFact';

export const BDDS_LIMITS_PATH = '/api/v1/treasury/bdds-limits';
export const BDDS_PUBLISH_PATH = '/api/v1/treasury/bdds-limits/publish';
export const ACTION_RESULT_PATH_PREFIX = '/api/v1/actions/';
export const PLAN_FACT_API_VERSION = '2026-10-01';

const CROCKFORD_B32 = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';

/**
 * Derives a deterministic, wire-valid `PrefixedUlid` (`<prefix>_<26 Crockford Base32>`)
 * from a domain-separated SHA-256 digest so retries of the same `attemptKey` emit identical IDs.
 */
export async function deriveDeterministicPrefixedUlid(
  prefix: 'brv' | 'bop',
  seed: string,
): Promise<PrefixedUlid> {
  const bytes = new Uint8Array(
    await crypto.subtle.digest('SHA-256', new TextEncoder().encode(`${prefix}:${seed}`)),
  );
  let value = 0n;
  for (let i = 0; i < 16; i += 1) {
    value = (value << 8n) | BigInt(bytes[i]!);
  }
  const chars: string[] = new Array(26);
  for (let i = 25; i >= 0; i -= 1) {
    chars[i] = CROCKFORD_B32[Number(value & 31n)]!;
    value >>= 5n;
  }
  return parsePrefixedUlid(`${prefix}_${chars.join('')}`);
}

function requireValidUlid(raw: string, fieldName: string): PrefixedUlid {
  try {
    return parsePrefixedUlid(raw.trim());
  } catch {
    throw {
      status: 422,
      code: 'aifina.validation.invalid_payload',
      message: `Поле ${fieldName} должно быть корректным PrefixedUlid.`,
      retryable: false,
    } satisfies PlanFactProblem;
  }
}

function unwrapEnvelope(raw: unknown): unknown {
  if (typeof raw === 'object' && raw !== null && 'data' in raw) {
    return (raw as Record<string, unknown>)['data'];
  }
  return raw;
}

function parseProblem(status: number, body: unknown, fallbackCode: string): PlanFactProblem {
  if (typeof body === 'object' && body !== null) {
    const rec = body as Record<string, unknown>;
    const code =
      typeof rec['code'] === 'string' && rec['code'].trim()
        ? rec['code'].trim()
        : fallbackCode;
    const message =
      (typeof rec['detail'] === 'string' && rec['detail'].trim()) ||
      (typeof rec['message'] === 'string' && rec['message'].trim()) ||
      (typeof rec['title'] === 'string' && rec['title'].trim()) ||
      `HTTP ${status}`;
    const supportRef =
      typeof rec['supportRef'] === 'string'
        ? rec['supportRef']
        : typeof rec['requestId'] === 'string'
          ? rec['requestId']
          : typeof rec['correlationId'] === 'string'
            ? rec['correlationId']
            : undefined;
    return {
      status,
      code,
      message,
      retryable: status === 0 || status === 408 || status === 429 || status >= 500,
      ...(supportRef ? { supportRef } : {}),
    };
  }
  return {
    status,
    code: fallbackCode,
    message: `HTTP ${status}`,
    retryable: status === 0 || status === 408 || status === 429 || status >= 500,
  };
}

function toProblem(err: unknown): PlanFactProblem {
  if (err instanceof HttpProblem) {
    return {
      status: err.status,
      code: err.code || 'aifina.transport.error',
      message: err.message,
      retryable: err.retryable,
      ...(err.requestId ? { supportRef: err.requestId } : {}),
    };
  }
  return {
    status: 0,
    code: 'aifina.transport.network_error',
    message: err instanceof Error ? err.message : 'Сбой сети при обращении к бюджету денег.',
    retryable: true,
  };
}

function buildHeaders(scope: PlanFactScope, attemptKey?: string): Record<string, string> {
  return {
    'X-Aifina-Client-Version': scope.clientVersion,
    'AiFina-Version': PLAN_FACT_API_VERSION,
    ...(scope.orgId ? { 'X-Aifina-Org-Id': scope.orgId } : {}),
    ...(scope.policyEpoch > 0 ? { 'X-Aifina-Policy-Epoch': String(scope.policyEpoch) } : {}),
    ...(attemptKey ? { 'Idempotency-Key': attemptKey } : {}),
  };
}

function joinUrl(baseUrl: string, path: string): string {
  return baseUrl ? `${baseUrl.replace(/\/+$/, '')}${path}` : path;
}

async function readJsonResponse(res: Response, fallbackCode: string): Promise<unknown> {
  if (!res.ok) {
    const body = await res
      .text()
      .then((t) => (t ? parseWireJson(t) : null))
      .catch(() => null);
    throw parseProblem(res.status, body, fallbackCode);
  }
  if (!isJsonContentType(res.headers.get('content-type'))) {
    throw toProblem(HttpProblem.unexpectedContentType(res.status, readRequestId(res)));
  }
  return unwrapEnvelope(parseWireJson(await res.text()));
}

function zeroMoney(currency: CurrencyCode): MoneyDto {
  return { minor: '0' as MoneyDto['minor'], currency };
}

function asPolicy(raw: unknown): LimitPolicy {
  return raw === 'BLOCKING_ESCALATE' ? 'BLOCKING_ESCALATE' : 'SIGNAL';
}

function parseRevision(
  raw: unknown,
  fallbackOrgId: string,
  fallbackLimitId: string,
  fallbackCurrency: CurrencyCode,
  counters?: { executed?: MoneyDto | undefined; reserved?: MoneyDto | undefined },
): BudgetPlanRevision {
  if (typeof raw !== 'object' || raw === null) {
    throw new TypeError('aifina.treasury.invalid_budget_revision');
  }
  const r = raw as Record<string, unknown>;
  const planAmount = parseMoneyDto(r['planLimit'] ?? r['planAmount']);
  const currency = (planAmount.currency || fallbackCurrency) as CurrencyCode;
  const confirmedFact = r['confirmedFact']
    ? parseMoneyDto(r['confirmedFact'])
    : counters?.executed ?? zeroMoney(currency);
  const reservedAmount = r['reservedAmount']
    ? parseMoneyDto(r['reservedAmount'])
    : counters?.reserved ?? zeroMoney(currency);
  const rawBasis = Array.isArray(r['factBasis']) ? r['factBasis'] : [];
  const factBasis = rawBasis
    .filter((b): b is Record<string, unknown> => typeof b === 'object' && b !== null)
    .map((b, idx) => ({
      basisId: String(b['basisId'] ?? `basis_${idx}`),
      label: String(b['label'] ?? 'Подтверждённый расход'),
      amount: parseMoneyDto(b['amount']),
      confirmedAt: String(b['confirmedAt'] ?? ''),
    }));
  const orgId = typeof r['orgId'] === 'string' && r['orgId'].trim()
    ? r['orgId'].trim()
    : fallbackOrgId;

  return {
    orgId,
    revisionId: String(r['revisionId'] ?? r['id'] ?? ''),
    versionNo:
      typeof r['revisionNo'] === 'number'
        ? r['revisionNo']
        : typeof r['versionNo'] === 'number'
          ? r['versionNo']
          : 1,
    period: String(r['periodMonth'] ?? r['period'] ?? ''),
    articleId: String(r['articleId'] ?? r['limitId'] ?? fallbackLimitId),
    articleTitle: String(r['articleTitle'] ?? r['articleId'] ?? fallbackLimitId),
    currency,
    planAmount,
    confirmedFact,
    reservedAmount,
    requestPolicy: asPolicy(r['policy'] ?? r['requestPolicy']),
    executionPolicy: asPolicy(r['executionPolicy'] ?? r['policy'] ?? r['requestPolicy']),
    authorId: String(r['authorPrincipalId'] ?? r['authorId'] ?? ''),
    basisSummary: String(r['basisRef'] ?? r['basisSummary'] ?? ''),
    validFrom: String(r['periodStartDay'] ?? r['validFrom'] ?? ''),
    validTo: String(r['periodEndDay'] ?? r['validTo'] ?? ''),
    publishedAt: String(r['publishedAt'] ?? r['publishedAtMs'] ?? ''),
    attemptKey: String(r['attemptKey'] ?? ''),
    factBasis,
  };
}

export interface HttpBudgetPlanFactTransportOptions {
  baseUrl?: string;
  limitId?: () => string;
  directionId?: () => string;
  fetchFn?: typeof fetch;
}

/** Real HTTP adapter targeting `aifina-api` budget publish/history/plan-fact + B46b action recovery. */
export function createHttpBudgetPlanFactTransport(
  opts: HttpBudgetPlanFactTransportOptions = {},
): BudgetPlanFactTransportPort {
  const baseUrl = opts.baseUrl ?? '';
  const doFetch = async (url: string, init: RequestInit): Promise<Response> => {
    try {
      return opts.fetchFn ? await opts.fetchFn(url, init) : await bff.request(url, init);
    } catch (err) {
      throw toProblem(err);
    }
  };

  async function resolveLimitId(scope: PlanFactScope, explicit?: string): Promise<string | null> {
    if (explicit && explicit.trim()) return explicit.trim();
    const fromOpt = opts.limitId?.()?.trim();
    if (fromOpt) return fromOpt;
    const res = await doFetch(joinUrl(baseUrl, BDDS_LIMITS_PATH), {
      method: 'GET',
      headers: buildHeaders(scope),
      credentials: 'same-origin',
    });
    const list = await readJsonResponse(res, 'aifina.treasury.bdds_limits_failed');
    if (Array.isArray(list) && list.length > 0 && typeof list[0] === 'object' && list[0] !== null) {
      const first = (list[0] as Record<string, unknown>)['id'];
      if (typeof first === 'string' && first.trim()) return first.trim();
    }
    return null;
  }

  return {
    async loadRevisions(scope: PlanFactScope, period?: string) {
      const limitId = await resolveLimitId(scope);
      if (!limitId) {
        return { revisions: [], publishedPeriods: [] };
      }
      const qs = new URLSearchParams({ schemaVersion: '1' });
      if (period) qs.set('periodMonth', period);
      const res = await doFetch(
        joinUrl(
          baseUrl,
          `${BDDS_LIMITS_PATH}/${encodeURIComponent(limitId)}/history?${qs.toString()}`,
        ),
        {
          method: 'GET',
          headers: buildHeaders(scope),
          credentials: 'same-origin',
        },
      );
      const data = await readJsonResponse(res, 'aifina.treasury.budget_history_failed');
      if (typeof data !== 'object' || data === null) {
        return { revisions: [], publishedPeriods: [] };
      }
      const rec = data as Record<string, unknown>;
      const currency = (typeof rec['currency'] === 'string' ? rec['currency'] : 'RUB') as CurrencyCode;
      const countersRaw =
        typeof rec['counters'] === 'object' && rec['counters'] !== null
          ? (rec['counters'] as Record<string, unknown>)
          : undefined;
      const counters = countersRaw
        ? {
            executed: countersRaw['executed']
              ? parseMoneyDto(countersRaw['executed'])
              : undefined,
            reserved: countersRaw['requestReserved']
              ? parseMoneyDto(countersRaw['requestReserved'])
              : undefined,
          }
        : undefined;
      const rawRevs = Array.isArray(rec['revisions']) ? rec['revisions'] : [];
      const respOrg =
        typeof rec['orgId'] === 'string' && rec['orgId'].trim()
          ? rec['orgId'].trim()
          : scope.orgId;
      const revisions = rawRevs.map((item) =>
        parseRevision(item, respOrg, limitId, currency, counters),
      );
      const publishedPeriods = Array.from(new Set(revisions.map((r) => r.period))).sort();
      return { revisions, publishedPeriods };
    },

    async publishRevision(scope: PlanFactScope, input: PublishPlanInput): Promise<BudgetPlanRevision> {
      const limitId = requireValidUlid(
        input.limitId?.trim() || opts.limitId?.()?.trim() || input.articleId,
        'id',
      );
      const directionId = requireValidUlid(
        input.directionId?.trim() || opts.directionId?.()?.trim() || input.articleId,
        'directionId',
      );
      const articleId = requireValidUlid(input.articleId, 'articleId');
      const seed = `${scope.orgId}:${input.attemptKey.trim()}`;
      const [revisionId, operationId] = await Promise.all([
        deriveDeterministicPrefixedUlid('brv', seed),
        deriveDeterministicPrefixedUlid('bop', seed),
      ]);
      const payload = {
        id: limitId,
        revisionId,
        operationId,
        directionId,
        articleId,
        periodMonth: input.period,
        periodStartDay: input.validFrom,
        periodEndDay: input.validTo,
        limit: input.planAmount,
        policy: input.requestPolicy,
        executionLimit: input.planAmount,
        executionPolicy: input.executionPolicy,
        basisRef: input.basisSummary,
        expectedRevisionNo: input.expectedVersionNo > 0 ? input.expectedVersionNo : null,
        attemptKey: input.attemptKey,
        schemaVersion: 1,
      };
      const res = await doFetch(joinUrl(baseUrl, BDDS_PUBLISH_PATH), {
        method: 'POST',
        headers: {
          'Content-Type': 'application/json',
          ...buildHeaders(scope, input.attemptKey),
        },
        body: canonicalBody(payload),
        credentials: 'same-origin',
      });
      const data = await readJsonResponse(res, 'aifina.treasury.budget_publish_failed');
      return parseRevision(data, scope.orgId, limitId, input.planAmount.currency);
    },

    async lookupByAttemptKey(
      scope: PlanFactScope,
      attemptKey: string,
    ): Promise<BudgetPlanRevision | null> {
      const safeKey = encodeURIComponent(attemptKey.trim());
      const res = await doFetch(joinUrl(baseUrl, `${ACTION_RESULT_PATH_PREFIX}${safeKey}/result`), {
        method: 'GET',
        headers: buildHeaders(scope),
        credentials: 'same-origin',
      });
      if (res.status === 404) return null;
      const data = await readJsonResponse(res, 'aifina.treasury.budget_lookup_failed');
      if (typeof data !== 'object' || data === null) return null;
      const rec = data as Record<string, unknown>;
      const resultOrg =
        typeof rec['orgId'] === 'string' && rec['orgId'].trim()
          ? rec['orgId'].trim()
          : '';
      const resultObj =
        typeof rec['result'] === 'object' && rec['result'] !== null
          ? (rec['result'] as Record<string, unknown>)
          : rec;
      const rawPlan = resultObj['planLimit'] ?? resultObj['planAmount'];
      if (rawPlan) {
        return parseRevision(
          {
            ...resultObj,
            ...(resultOrg && !resultObj['orgId'] ? { orgId: resultOrg } : {}),
            attemptKey: resultObj['attemptKey'] ?? attemptKey,
          },
          resultOrg,
          String(resultObj['limitId'] ?? resultObj['articleId'] ?? ''),
          'RUB' as CurrencyCode,
        );
      }
      // Fallback: reload history for configured limitId and match attemptKey.
      if (resultOrg && resultOrg !== scope.orgId) {
        throw parseProblem(
          403,
          { code: 'aifina.auth.permission_denied', detail: 'Публикация относится к другой организации.' },
          'aifina.treasury.budget_lookup_failed',
        );
      }
      const loaded = await this.loadRevisions(scope);
      return loaded.revisions.find((r) => r.attemptKey === attemptKey) ?? null;
    },
  };
}

export const httpBudgetPlanFactTransport: BudgetPlanFactTransportPort =
  createHttpBudgetPlanFactTransport();
