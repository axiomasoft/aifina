import { parseWireJson } from '../money/wireMoney';
import { bff } from '../transport/bffClient';
import { canonicalBody } from '../transport/canonicalBody';
import { isJsonContentType, readRequestId } from '../transport/http';
import {
  parseBucketMap,
  parseWireMoney,
  type BulkDecisionTransportError,
  type BulkDecisionTransportPort,
  type BulkQueueHandoffResult,
  type DriftedCandidate,
  type ReviewComparisonReport,
  type SelectionAcceptRecord,
  type SelectionItemDecision,
  type SelectionReviewSnapshot,
  type SelectionRowOutcome,
  type SnapshotCandidate,
  type SnapshotExclusion,
} from './bulkDecision';

export const SELECTION_REVIEWS_PATH = '/api/v1/bank/statements/selection-reviews';
export const SELECTION_ACCEPTS_PATH = '/api/v1/bank/statements/selection-accepts';
export const POSTING_QUEUES_PATH = '/api/v1/bank/statements/posting-queues';
export const BULK_API_VERSION = '2026-10-01';

export interface HttpBulkDecisionTransportOptions {
  readonly baseUrl?: string;
  readonly clientVersion?: string;
  readonly fetchImpl?: typeof globalThis.fetch;
}

function asRecord(value: unknown): Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

function readString(obj: Record<string, unknown>, ...keys: readonly string[]): string {
  for (const key of keys) {
    const val = obj[key];
    if (typeof val === 'string') return val;
  }
  return '';
}

function readOptionalInt(obj: Record<string, unknown>, ...keys: readonly string[]): number | null {
  for (const key of keys) {
    const val = obj[key];
    if (typeof val === 'number' && Number.isFinite(val)) return Math.trunc(val);
    if (typeof val === 'string' && /^-?\d+$/.test(val.trim())) {
      const parsed = Number.parseInt(val.trim(), 10);
      if (Number.isFinite(parsed)) return parsed;
    }
  }
  return null;
}

function readInt(obj: Record<string, unknown>, ...keys: readonly string[]): number {
  return readOptionalInt(obj, ...keys) ?? 0;
}

function readNullableInt(obj: Record<string, unknown>, key: string): number | null {
  const val = obj[key];
  if (val === null || val === undefined) return null;
  if (typeof val === 'number' && Number.isFinite(val)) return Math.trunc(val);
  if (typeof val === 'string' && /^-?\d+$/.test(val.trim())) return Number.parseInt(val.trim(), 10);
  return null;
}

function unwrapData(raw: unknown): Record<string, unknown> {
  const rec = asRecord(raw);
  return 'data' in rec && typeof rec['data'] === 'object' && rec['data'] !== null
    ? asRecord(rec['data'])
    : rec;
}

function mapProblem(status: number, raw: unknown, requestId: string): BulkDecisionTransportError {
  const rec = asRecord(raw);
  const code =
    readString(rec, 'code') ||
    (status === 403
      ? 'aifina.auth.permission_revoked'
      : status === 404
        ? 'aifina.resource.not_found'
        : status === 409
          ? 'aifina.idempotency.payload_mismatch'
          : 'aifina.http.error');
  const message = readString(rec, 'detail', 'title', 'message') || `HTTP ${status}`;
  return {
    status,
    code,
    message,
    ...(requestId ? { requestId } : {}),
    retryable: status === 0 || status === 408 || status === 429 || status >= 500,
  };
}

function parseCandidate(raw: unknown): SnapshotCandidate {
  const rec = asRecord(raw);
  return {
    txId: readString(rec, 'txId'),
    bookingDate: readString(rec, 'bookingDate'),
    rowVersion: readInt(rec, 'rowVersion') || 1,
    suggestionKey: readString(rec, 'suggestionKey'),
    proposedArticle: readString(rec, 'proposedArticle'),
    amount: parseWireMoney(rec['amountMinor'], rec['currency']),
    isCredit: Boolean(rec['isCredit']),
    econFpSha256: readString(rec, 'econFpSha256'),
  };
}

function parseExclusion(raw: unknown): SnapshotExclusion {
  const rec = asRecord(raw);
  return {
    txId: readString(rec, 'txId'),
    bookingDate: readString(rec, 'bookingDate'),
    rowVersion: readInt(rec, 'rowVersion') || 1,
    reason: readString(rec, 'reason'),
    amount: parseWireMoney(rec['amountMinor'], rec['currency']),
    isCredit: Boolean(rec['isCredit']),
  };
}

function parseDrifted(raw: unknown): DriftedCandidate {
  const rec = asRecord(raw);
  return {
    txId: readString(rec, 'txId'),
    reason: readString(rec, 'reason'),
    snapshotRowVersion: readInt(rec, 'snapshotRowVersion'),
    currentRowVersion: readNullableInt(rec, 'currentRowVersion'),
    snapshotArticle: readString(rec, 'snapshotArticle'),
    currentArticle: typeof rec['currentArticle'] === 'string' ? rec['currentArticle'] : null,
    snapshotSuggestionKey: readString(rec, 'snapshotSuggestionKey'),
    currentSuggestionKey:
      typeof rec['currentSuggestionKey'] === 'string' ? rec['currentSuggestionKey'] : null,
    amount: parseWireMoney(rec['amountMinor'], rec['currency']),
    isCredit: Boolean(rec['isCredit']),
  };
}

function parseOutcome(raw: unknown): SelectionRowOutcome {
  switch (raw) {
    case 'accepted':
    case 'stale':
    case 'rejected_permission_revoked':
    case 'not_started':
      return raw;
    default:
      return 'not_started';
  }
}

function parseItemDecision(raw: unknown): SelectionItemDecision {
  const rec = asRecord(raw);
  return {
    itemResultKey: readString(rec, 'itemResultKey'),
    txId: readString(rec, 'txId'),
    outcome: parseOutcome(rec['outcome']),
    reason: typeof rec['reason'] === 'string' && rec['reason'] ? rec['reason'] : null,
    snapshotRowVersion: readInt(rec, 'snapshotRowVersion'),
    currentRowVersion: readNullableInt(rec, 'currentRowVersion'),
    snapshotArticle: readString(rec, 'snapshotArticle'),
    currentArticle: typeof rec['currentArticle'] === 'string' ? rec['currentArticle'] : null,
    suggestionKey: readString(rec, 'suggestionKey'),
    amount: parseWireMoney(rec['amountMinor'], rec['currency']),
    isCredit: Boolean(rec['isCredit']),
  };
}

function parseReviewSnapshot(raw: unknown): SelectionReviewSnapshot {
  const rec = unwrapData(raw);
  const period = asRecord(rec['period']);
  return {
    reviewId: readString(rec, 'reviewId'),
    intentKey: readString(rec, 'intentKey'),
    intentDigest: readString(rec, 'intentDigest'),
    snapshotDigest: readString(rec, 'snapshotDigest'),
    orgId: readString(rec, 'orgId'),
    connectionId: readString(rec, 'connectionId'),
    accountId: readString(rec, 'accountId'),
    periodStart: readString(period, 'start', 'from'),
    periodEnd: readString(period, 'end', 'to'),
    criterion: readString(rec, 'criterion'),
    actorId: readString(rec, 'actorId'),
    roleId: readString(rec, 'roleId'),
    policyEpoch: readInt(rec, 'policyEpoch'),
    createdAtMs: readInt(rec, 'createdAtMs'),
    candidates: Array.isArray(rec['candidates']) ? rec['candidates'].map(parseCandidate) : [],
    exclusions: Array.isArray(rec['exclusions']) ? rec['exclusions'].map(parseExclusion) : [],
    candidatesByCurrency: parseBucketMap(rec['candidatesByCurrency']),
    exclusionsByCurrency: parseBucketMap(rec['exclusionsByCurrency']),
    totalByCurrency: parseBucketMap(rec['totalByCurrency']),
    replayed: Boolean(rec['replayed']),
  };
}

function parseComparisonReport(raw: unknown): ReviewComparisonReport {
  const rec = unwrapData(raw);
  return {
    reviewId: readString(rec, 'reviewId'),
    snapshotDigest: readString(rec, 'snapshotDigest'),
    snapshotDigestMatches: Boolean(rec['snapshotDigestMatches']),
    orderChangedOnly: Boolean(rec['orderChangedOnly']),
    autoExpanded: Boolean(rec['autoExpanded']),
    unchanged: Array.isArray(rec['unchanged']) ? rec['unchanged'].map(parseCandidate) : [],
    drifted: Array.isArray(rec['drifted']) ? rec['drifted'].map(parseDrifted) : [],
    originalExclusions: Array.isArray(rec['originalExclusions'])
      ? rec['originalExclusions'].map(parseExclusion)
      : [],
    newUnreviewedTxIds: Array.isArray(rec['newUnreviewedTxIds'])
      ? rec['newUnreviewedTxIds'].filter((x): x is string => typeof x === 'string')
      : [],
    unchangedByCurrency: parseBucketMap(rec['unchangedByCurrency']),
    driftedByCurrency: parseBucketMap(rec['driftedByCurrency']),
    exclusionsByCurrency: parseBucketMap(rec['exclusionsByCurrency']),
  };
}

function parseAcceptRecord(raw: unknown): SelectionAcceptRecord {
  const rec = unwrapData(raw);
  return {
    orgId: readString(rec, 'orgId'),
    connectionId: readString(rec, 'connectionId'),
    reviewId: readString(rec, 'reviewId'),
    snapshotDigest: readString(rec, 'snapshotDigest'),
    intentKey: readString(rec, 'intentKey'),
    intentDigest: readString(rec, 'intentDigest'),
    actorId: readString(rec, 'actorId'),
    roleId: readString(rec, 'roleId'),
    policyEpoch: readInt(rec, 'policyEpoch'),
    lastConfirmedVersion: readInt(rec, 'lastConfirmedVersion'),
    decidedAtMs: readInt(rec, 'decidedAtMs'),
    stoppedReason:
      typeof rec['stoppedReason'] === 'string' && rec['stoppedReason']
        ? rec['stoppedReason']
        : null,
    items: Array.isArray(rec['items']) ? rec['items'].map(parseItemDecision) : [],
    acceptedCount: readInt(rec, 'acceptedCount'),
    staleCount: readInt(rec, 'staleCount'),
    notStartedCount: readInt(rec, 'notStartedCount'),
    acceptedByCurrency: parseBucketMap(rec['acceptedByCurrency']),
    staleByCurrency: parseBucketMap(rec['staleByCurrency']),
    notStartedByCurrency: parseBucketMap(rec['notStartedByCurrency']),
    originalExclusions: Array.isArray(rec['originalExclusions'])
      ? rec['originalExclusions'].map(parseExclusion)
      : [],
    exclusionsByCurrency: parseBucketMap(rec['exclusionsByCurrency']),
    replayed: Boolean(rec['replayed']),
  };
}

function parseQueueHandoff(raw: unknown, fallbackKey: string): BulkQueueHandoffResult {
  const rec = unwrapData(raw);
  const items = Array.isArray(rec['items']) ? rec['items'] : [];
  const openExclusions = Array.isArray(rec['openExclusions']) ? rec['openExclusions'] : null;
  const exceptions = Array.isArray(rec['exceptions']) ? rec['exceptions'] : [];
  const parsedLinked = readOptionalInt(rec, 'linkedCount');
  const exceptionCount =
    openExclusions !== null
      ? openExclusions.length
      : (readOptionalInt(rec, 'exceptionCount') ?? exceptions.length);
  return {
    intentKey: readString(rec, 'intentKey') || fallbackKey,
    linkedCount: parsedLinked !== null ? parsedLinked : items.length,
    exceptionCount,
    postingEnabled: rec['postingEnabled'] !== false,
  };
}

/**
 * Live HTTP adapter matching `crates/aifina-api/src/routes/bank_statements.rs`:
 * - `POST /api/v1/bank/statements/selection-reviews`
 * - `POST /api/v1/bank/statements/selection-reviews/{reviewId}/compare`
 * - `POST /api/v1/bank/statements/selection-accepts`
 * - `GET  /api/v1/bank/statements/selection-accepts/{intentKey}`
 * - `POST /api/v1/bank/statements/posting-queues`
 */
export function httpBulkDecisionTransport(
  opts: HttpBulkDecisionTransportOptions = {},
): BulkDecisionTransportPort {
  const baseUrl = (opts.baseUrl ?? '').replace(/\/+$/, '');
  const clientVersion = opts.clientVersion ?? '1.0';
  const rawFetch = opts.fetchImpl ?? ((url: RequestInfo | URL, init?: RequestInit) => bff.request(String(url), init));

  async function requestJson(
    path: string,
    init: RequestInit,
    orgId: string,
    idempotencyKey?: string,
  ): Promise<unknown> {
    const headers: Record<string, string> = {
      Accept: 'application/json',
      'X-Aifina-Org-Id': orgId,
      'X-Aifina-Client-Version': clientVersion,
      'X-Aifina-Api-Version': BULK_API_VERSION,
      ...(init.headers as Record<string, string> | undefined),
    };
    if (init.body !== undefined) headers['Content-Type'] = 'application/json';
    if (idempotencyKey) headers['Idempotency-Key'] = idempotencyKey;

    let res: Response;
    try {
      res = await rawFetch(`${baseUrl}${path}`, { ...init, headers });
    } catch (err) {
      throw {
        status: 0,
        code: 'aifina.network.unavailable',
        message: err instanceof Error ? err.message : 'Сетевой сбой при обращении к банку',
        retryable: true,
      } satisfies BulkDecisionTransportError;
    }

    const requestId = readRequestId(res);
    const text = await res.text();
    let parsed: unknown = null;
    if (text && isJsonContentType(res.headers.get('content-type'))) {
      try {
        parsed = parseWireJson(text);
      } catch {
        parsed = null;
      }
    }
    if (!res.ok) {
      throw mapProblem(res.status, parsed, requestId);
    }
    return parsed;
  }

  return {
    async createReview(input, signal) {
      const body = {
        connectionId: input.connectionId,
        accountId: input.accountId,
        period: { start: input.periodStart, end: input.periodEnd },
        criterion: input.criterion,
        intentKey: input.intentKey,
        proposals: input.proposals,
        createdAtMs: input.createdAtMs,
      };
      const raw = await requestJson(
        SELECTION_REVIEWS_PATH,
        { method: 'POST', body: canonicalBody(body), ...(signal ? { signal } : {}) },
        input.orgId,
        input.intentKey,
      );
      return parseReviewSnapshot(raw);
    },

    async compareReview(input, signal) {
      const path = `${SELECTION_REVIEWS_PATH}/${encodeURIComponent(input.reviewId)}/compare`;
      const raw = await requestJson(
        path,
        {
          method: 'POST',
          body: canonicalBody({ currentProposals: input.currentProposals }),
          ...(signal ? { signal } : {}),
        },
        input.orgId,
      );
      return parseComparisonReport(raw);
    },

    async acceptSelection(input, signal) {
      const body = {
        reviewId: input.reviewId,
        expectedSnapshotDigest: input.expectedSnapshotDigest,
        intentKey: input.intentKey,
        ...(input.selectedTxIds ? { selectedTxIds: input.selectedTxIds } : {}),
        currentProposals: input.currentProposals,
        ...(input.batchEnabled !== undefined ? { batchEnabled: input.batchEnabled } : {}),
        decidedAtMs: input.decidedAtMs,
      };
      const raw = await requestJson(
        SELECTION_ACCEPTS_PATH,
        { method: 'POST', body: canonicalBody(body), ...(signal ? { signal } : {}) },
        input.orgId,
        input.intentKey,
      );
      return parseAcceptRecord(raw);
    },

    async readAcceptStatus(input, signal) {
      const path = `${SELECTION_ACCEPTS_PATH}/${encodeURIComponent(input.intentKey)}`;
      const raw = await requestJson(
        path,
        { method: 'GET', ...(signal ? { signal } : {}) },
        input.orgId,
      );
      return parseAcceptRecord(raw);
    },

    async enqueueToPostingQueue(input, signal) {
      const body = {
        intentKey: input.queueIntentKey,
        acceptIntentKeys: input.acceptIntentKeys,
        selectedTxIds: input.selectedTxIds,
        queuedAtMs: input.queuedAtMs,
      };
      const raw = await requestJson(
        POSTING_QUEUES_PATH,
        { method: 'POST', body: canonicalBody(body), ...(signal ? { signal } : {}) },
        input.orgId,
        input.queueIntentKey,
      );
      return parseQueueHandoff(raw, input.queueIntentKey);
    },
  };
}
