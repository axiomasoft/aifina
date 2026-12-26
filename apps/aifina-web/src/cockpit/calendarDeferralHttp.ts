import { parseWireJson } from '../money/wireMoney';
import { parseMoneyDto, type CurrencyCode, type MoneyDto } from '../transport/apiClient';
import { bff } from '../transport/bffClient';
import { canonicalBody } from '../transport/canonicalBody';
import { HttpProblem, isJsonContentType, readRequestId } from '../transport/http';
import {
  computeDeferralSeriesSummary,
  parseDeferralRecord,
  type DeferralMovementItem,
  type DeferralDecisionPayload,
  type DeferralDraft,
  type DeferralProblem,
  type DeferralRecord,
  type DeferralScope,
  type DeferralSeriesSummary,
  type DeferralTransportPort,
} from './calendarDeferral';

export const DEFERRALS_PATH = '/api/v1/treasury/deferrals';
export const DEFERRAL_DECIDE_PATH = '/api/v1/treasury/deferrals/decide';
export const DEFERRAL_LOOKUP_PATH_PREFIX = '/api/v1/treasury/deferrals/';
export const ACTION_RESULT_PATH_PREFIX = '/api/v1/actions/';
export const FORECAST_PATH = '/api/v1/treasury/forecast';
export const DEFERRAL_API_VERSION = '2026-10-01';
export const DEFERRAL_CLIENT_VERSION = '1.0';

function unwrapEnvelope(raw: unknown): unknown {
  if (typeof raw === 'object' && raw !== null && 'data' in raw) {
    return (raw as Record<string, unknown>)['data'];
  }
  return raw;
}

function parseProblem(status: number, body: unknown, fallbackCode: string): DeferralProblem {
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

function toProblem(err: unknown): DeferralProblem {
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
    message: err instanceof Error ? err.message : 'Сбой сети при обращении к казначейству.',
    retryable: true,
  };
}

function buildScopeHeaders(scope: DeferralScope, attemptKey?: string): Record<string, string> {
  return {
    'X-Aifina-Client-Version': DEFERRAL_CLIENT_VERSION,
    'AiFina-Version': DEFERRAL_API_VERSION,
    ...(scope.orgId ? { 'X-Aifina-Org-Id': scope.orgId } : {}),
    ...(scope.permissions.policyEpoch > 0
      ? { 'X-Aifina-Policy-Epoch': String(scope.permissions.policyEpoch) }
      : {}),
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

function parseForecastSeries(raw: unknown, defaultCurrency: CurrencyCode): DeferralSeriesSummary {
  if (typeof raw !== 'object' || raw === null) {
    throw new TypeError('aifina.treasury.invalid_forecast_series');
  }
  const r = raw as Record<string, unknown>;
  const currency = (typeof r['currency'] === 'string' && r['currency'].trim()
    ? r['currency'].trim()
    : defaultCurrency) as CurrencyCode;
  const snapshotId = String(r['snapshotId'] ?? r['id'] ?? 'snap_unknown');
  const openingCash: MoneyDto = r['openingCash']
    ? parseMoneyDto(r['openingCash'])
    : { minor: '0' as MoneyDto['minor'], currency };
  const paidRPreserved: MoneyDto = r['paidRPreserved']
    ? parseMoneyDto(r['paidRPreserved'])
    : { minor: '0' as MoneyDto['minor'], currency };
  const rawMovements = Array.isArray(r['movements'])
    ? r['movements']
    : Array.isArray(r['trace'])
      ? r['trace']
      : [];
  const movements: DeferralMovementItem[] = rawMovements
    .filter((item): item is Record<string, unknown> => typeof item === 'object' && item !== null)
    .map((item, idx) => ({
      id: String(item['id'] ?? item['obligationId'] ?? `mov_${idx}`),
      label: String(item['label'] ?? item['title'] ?? item['id'] ?? 'Платёж'),
      day: String(item['day'] ?? item['plannedDay'] ?? r['asOfDay'] ?? ''),
      amount: parseMoneyDto(item['amount'] ?? item['outstanding']),
      ...(item['isPaidPortionR'] === true ? { isPaidPortionR: true } : {}),
    }));
  return computeDeferralSeriesSummary({
    snapshotId,
    currency,
    openingCash,
    paidRPreserved,
    movements,
    linkConfirmed: r['linkConfirmed'] !== false,
  });
}

export interface HttpDeferralTransportOptions {
  baseUrl?: string;
  asOfDay?: () => string;
  horizonDays?: number;
  currency?: CurrencyCode;
  fetchFn?: typeof fetch;
}

/** Real HTTP adapter targeting `aifina-api` deferral routes + B46b `/api/v1/actions/{attemptKey}/result`. */
export function createHttpDeferralTransport(
  opts: HttpDeferralTransportOptions = {},
): DeferralTransportPort {
  const baseUrl = opts.baseUrl ?? '';
  const currency = (opts.currency ?? 'RUB') as CurrencyCode;
  const horizonDays = opts.horizonDays ?? 30;
  const doFetch = async (url: string, init: RequestInit): Promise<Response> => {
    try {
      return opts.fetchFn ? await opts.fetchFn(url, init) : await bff.request(url, init);
    } catch (err) {
      throw toProblem(err);
    }
  };

  return {
    async submitRequest(scope: DeferralScope, draft: DeferralDraft): Promise<DeferralRecord> {
      const payload = {
        attemptKey: draft.attemptKey,
        obligationId: draft.obligationId,
        sourceDay: draft.sourceDay,
        requestedDay: draft.requestedDay,
        reason: draft.reason,
        snapshotId: draft.snapshotId,
        requestedRemainder: draft.requestedRemainder,
      };
      const res = await doFetch(joinUrl(baseUrl, DEFERRALS_PATH), {
        method: 'POST',
        headers: {
          'Content-Type': 'application/json',
          ...buildScopeHeaders(scope, draft.attemptKey),
        },
        body: canonicalBody(payload),
        credentials: 'same-origin',
      });
      const data = await readJsonResponse(res, 'aifina.treasury.deferral_request_failed');
      return parseDeferralRecord(data);
    },

    async submitDecision(
      scope: DeferralScope,
      payload: DeferralDecisionPayload,
    ): Promise<DeferralRecord> {
      // Server resolves live remainder, handoffs, and limits authoritatively under lock (B45b).
      const bodyPayload: Record<string, unknown> = {
        attemptKey: payload.attemptKey ?? payload.deferralId,
        approve: payload.approve,
        decisionReason: payload.decisionReason,
        ...(payload.targetLimitId ? { targetLimitId: payload.targetLimitId } : {}),
      };
      const res = await doFetch(joinUrl(baseUrl, DEFERRAL_DECIDE_PATH), {
        method: 'POST',
        headers: {
          'Content-Type': 'application/json',
          ...buildScopeHeaders(scope, String(bodyPayload['attemptKey'])),
        },
        body: canonicalBody(bodyPayload),
        credentials: 'same-origin',
      });
      const data = await readJsonResponse(res, 'aifina.treasury.deferral_decision_failed');
      return parseDeferralRecord(data);
    },

    async lookupByAttemptKey(
      scope: DeferralScope,
      attemptKey: string,
    ): Promise<DeferralRecord | null> {
      const safeKey = encodeURIComponent(attemptKey.trim());
      const res = await doFetch(joinUrl(baseUrl, `${DEFERRAL_LOOKUP_PATH_PREFIX}${safeKey}`), {
        method: 'GET',
        headers: buildScopeHeaders(scope),
        credentials: 'same-origin',
      });
      if (res.status === 404) {
        return null;
      }
      const data = await readJsonResponse(res, 'aifina.treasury.deferral_lookup_failed');
      if (data === null || data === undefined) {
        // Fallback probe of B46b `/api/v1/actions/{attemptKey}/result` for in-flight recovery.
        const actionRes = await doFetch(
          joinUrl(baseUrl, `${ACTION_RESULT_PATH_PREFIX}${safeKey}/result`),
          {
            method: 'GET',
            headers: buildScopeHeaders(scope),
            credentials: 'same-origin',
          },
        );
        if (actionRes.status === 404) return null;
        const actionData = await readJsonResponse(
          actionRes,
          'aifina.treasury.deferral_action_result_failed',
        );
        if (
          typeof actionData === 'object' &&
          actionData !== null &&
          'result' in actionData &&
          typeof (actionData as Record<string, unknown>)['result'] === 'object' &&
          (actionData as Record<string, unknown>)['result'] !== null
        ) {
          return parseDeferralRecord((actionData as Record<string, unknown>)['result']);
        }
        return null;
      }
      return parseDeferralRecord(data);
    },

    async loadSeries(scope: DeferralScope): Promise<DeferralSeriesSummary> {
      const asOfDay = opts.asOfDay?.() || new Date().toISOString().slice(0, 10);
      const qs = new URLSearchParams({
        asOfDay,
        horizonDays: String(horizonDays),
        currency,
      });
      const res = await doFetch(joinUrl(baseUrl, `${FORECAST_PATH}?${qs.toString()}`), {
        method: 'GET',
        headers: buildScopeHeaders(scope),
        credentials: 'same-origin',
      });
      const data = await readJsonResponse(res, 'aifina.treasury.forecast_load_failed');
      return parseForecastSeries(data, currency);
    },
  };
}

export const httpDeferralTransport: DeferralTransportPort = createHttpDeferralTransport();
