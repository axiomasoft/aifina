import { parseWireJson } from '../money/wireMoney';
import { bff } from '../transport/bffClient';
import { canonicalBody } from '../transport/canonicalBody';
import { isJsonContentType, readRequestId } from '../transport/http';
import { parseMoneyDto, type CurrencyCode } from '../transport/apiClient';
import type {
  BatchPostingTransportError,
  BatchPostingTransportPort,
  BatchRowOutcome,
  PostingBatchRowView,
  PostingBatchSnapshot,
} from './batchPostingResult';

export const POSTING_QUEUES_PATH = '/api/v1/bank/statements/posting-queues';
export const POSTING_BATCHES_PATH = '/api/v1/bank/statements/posting-batches';
export const BATCH_API_VERSION = '2026-10-01';

export interface HttpBatchPostingTransportOptions {
  readonly baseUrl?: string;
  readonly clientVersion?: string;
  readonly fetchImpl?: typeof globalThis.fetch;
  readonly clockMs?: () => number;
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

function readInt(obj: Record<string, unknown>, ...keys: readonly string[]): number {
  for (const key of keys) {
    const val = obj[key];
    if (typeof val === 'number' && Number.isFinite(val)) return Math.trunc(val);
    if (typeof val === 'string' && /^-?\d+$/.test(val.trim())) {
      const parsed = Number.parseInt(val.trim(), 10);
      if (Number.isFinite(parsed)) return parsed;
    }
  }
  return 0;
}

function unwrapData(raw: unknown): Record<string, unknown> {
  const rec = asRecord(raw);
  if ('data' in rec && typeof rec['data'] === 'object' && rec['data'] !== null) {
    return asRecord(rec['data']);
  }
  return rec;
}

function mapProblem(status: number, raw: unknown, requestId: string): BatchPostingTransportError {
  const rec = asRecord(raw);
  const code =
    readString(rec, 'code') ||
    (status === 403
      ? 'aifina.auth.permission_revoked'
      : status === 404
        ? 'aifina.resource.not_found'
        : status === 409
          ? 'aifina.bank.digest_mismatch'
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

/** Parses `aifina_docs::storage::posting_batch::BatchRowOutcome` (`kind` tag + `snake_case` fields). */
function parseRowOutcome(raw: unknown): BatchRowOutcome {
  const rec = asRecord(raw);
  const status = readString(rec, 'kind', 'status');
  switch (status) {
    case 'posted':
    case 'POSTED':
      return {
        kind: 'posted',
        postingGroupId: readString(rec, 'posting_group_id', 'postingGroupId', 'groupId'),
        journalEntryId: readString(rec, 'journal_entry_id', 'journalEntryId', 'entryId'),
        sealedEntryCount: readInt(rec, 'sealed_entry_count', 'sealedEntryCount') || 1,
        postedRevision: readInt(rec, 'posted_revision', 'postedRevision') || 1,
      };
    case 'period_closed':
    case 'PERIOD_CLOSED':
      return {
        kind: 'period_closed',
        period: readString(rec, 'period'),
        code: readString(rec, 'code') || 'aifina.ledger.period_closed',
        detail: readString(rec, 'detail', 'reason'),
      };
    case 'version_drift':
    case 'VERSION_DRIFT': {
      const actual = rec['actual_revision'] ?? rec['actualRevision'];
      return {
        kind: 'version_drift',
        expectedRevision: readInt(rec, 'expected_revision', 'expectedRevision'),
        actualRevision: typeof actual === 'number' && Number.isFinite(actual) ? Math.trunc(actual) : null,
      };
    }
    case 'stopped_revoked':
    case 'STOPPED_REVOKED':
      return {
        kind: 'stopped_revoked',
        code: readString(rec, 'code') || 'aifina.auth.permission_revoked',
      };
    case 'failed':
    case 'FAILED':
      return {
        kind: 'failed',
        code: readString(rec, 'code') || 'aifina.bank.posting_failed',
        detail: readString(rec, 'detail', 'reason'),
      };
    default: {
      const reason = readString(rec, 'reason', 'detail');
      return { kind: 'open', reason: reason || null };
    }
  }
}

function parseRows(raw: unknown): readonly PostingBatchRowView[] {
  if (!Array.isArray(raw)) return [];
  return raw.map((item) => {
    const rec = asRecord(item);
    return {
      txId: readString(rec, 'txId'),
      draftId: readString(rec, 'draftId'),
      expectedRevision: readInt(rec, 'expectedRevision'),
      accountCode: readString(rec, 'accountCode'),
      attemptKey: readString(rec, 'attemptKey'),
      postingDate: readString(rec, 'postingDate'),
      amount: parseMoneyDto({
        minor: readString(rec, 'amountMinor') || readString(asRecord(rec['amount']), 'minor') || '0',
        currency: (readString(rec, 'currency') || readString(asRecord(rec['amount']), 'currency') || 'RUB') as CurrencyCode,
      }),
      isCredit: Boolean(rec['isCredit']),
      outcome: parseRowOutcome(rec['outcome']),
    };
  });
}

function parseQueueItems(raw: unknown): readonly PostingBatchRowView[] {
  if (!Array.isArray(raw)) return [];
  return raw.map((item) => {
    const rec = asRecord(item);
    const reason = readString(rec, 'reason');
    return {
      txId: readString(rec, 'txId'),
      draftId: readString(rec, 'draftId'),
      expectedRevision: readInt(rec, 'documentRevision', 'expectedRevision'),
      accountCode: readString(rec, 'draftAccountCode', 'accountCode'),
      attemptKey: readString(rec, 'itemLinkKey', 'attemptKey'),
      postingDate: readString(rec, 'postingDate'),
      amount: parseMoneyDto({
        minor: readString(rec, 'amountMinor') || readString(asRecord(rec['amount']), 'minor') || '0',
        currency: (readString(rec, 'currency') || readString(asRecord(rec['amount']), 'currency') || 'RUB') as CurrencyCode,
      }),
      isCredit: Boolean(rec['isCredit']),
      // Queue handoff never posts documents; linked items stay open until separate batch post.
      outcome: { kind: 'open', reason: reason || null },
    };
  });
}

function parseExceptions(raw: unknown): PostingBatchSnapshot['exceptionItems'] {
  if (!Array.isArray(raw)) return [];
  return raw.map((item) => {
    const ex = asRecord(item);
    const amt = asRecord(ex['amount']);
    return {
      txId: readString(ex, 'txId'),
      reason: readString(ex, 'reason'),
      amount: parseMoneyDto({
        minor: readString(ex, 'amountMinor') || readString(amt, 'minor') || '0',
        currency: (readString(ex, 'currency') || readString(amt, 'currency') || 'RUB') as CurrencyCode,
      }),
    };
  });
}

function parseSnapshot(raw: unknown, fallbackOrgId: string, fallbackIntentKey = ''): PostingBatchSnapshot {
  const rec = unwrapData(raw);
  const isQueueRecord =
    rec['recordKind'] === 'STATEMENT_POSTING_QUEUE' ||
    (!Array.isArray(rec['rows']) && Array.isArray(rec['items']));

  if (isQueueRecord) {
    const rows = parseQueueItems(rec['items']);
    const linkedCount = readInt(rec, 'linkedCount') || rows.filter((r) => Boolean(r.draftId)).length;
    const intentKey = readString(rec, 'intentKey') || fallbackIntentKey;
    return {
      orgId: readString(rec, 'orgId') || fallbackOrgId,
      version: readInt(rec, 'version') || 1,
      intentKey,
      queueIntentKey: intentKey,
      priorBatchIntentKey: null,
      confirmedDigest: readString(rec, 'intentDigest', 'confirmedDigest'),
      permissionVersion:
        readString(rec, 'permissionVersion') ||
        (rec['policyEpoch'] !== undefined ? String(readInt(rec, 'policyEpoch')) : ''),
      lastConfirmedVersion:
        readString(rec, 'lastConfirmedVersion') || String(readInt(rec, 'lastConfirmedVersion')),
      postingEnabled: rec['postingEnabled'] !== false,
      paymentCommandsIssued: readInt(rec, 'paymentOrdersCreated', 'paymentCommandsIssued'),
      queueDraftCount: linkedCount,
      exceptionItems: parseExceptions(rec['openExclusions'] ?? rec['exceptionItems']),
      lastRefusalReason: readString(rec, 'stoppedReason', 'lastRefusalReason') || null,
      rows,
    };
  }

  const rows = parseRows(rec['rows']);
  const lastRefusalRow = rows.find(
    (r) =>
      r.outcome.kind === 'period_closed' ||
      r.outcome.kind === 'version_drift' ||
      r.outcome.kind === 'stopped_revoked' ||
      r.outcome.kind === 'failed',
  );
  const derivedRefusal =
    lastRefusalRow?.outcome.kind === 'period_closed'
      ? `${lastRefusalRow.outcome.period}: ${lastRefusalRow.outcome.detail}`
      : lastRefusalRow?.outcome.kind === 'failed'
        ? lastRefusalRow.outcome.detail
        : lastRefusalRow?.outcome.kind === 'stopped_revoked'
          ? lastRefusalRow.outcome.code
          : null;
  return {
    orgId: readString(rec, 'orgId') || fallbackOrgId,
    version: readInt(rec, 'version') || 1,
    intentKey: readString(rec, 'intentKey') || fallbackIntentKey,
    queueIntentKey: readString(rec, 'queueIntentKey'),
    priorBatchIntentKey: readString(rec, 'priorBatchIntentKey') || null,
    confirmedDigest: readString(rec, 'confirmedDigest'),
    permissionVersion:
      readString(rec, 'permissionVersion') ||
      (rec['policyEpoch'] !== undefined ? String(readInt(rec, 'policyEpoch')) : ''),
    lastConfirmedVersion:
      readString(rec, 'lastConfirmedVersion') || String(readInt(rec, 'lastConfirmedVersion')),
    postingEnabled: rec['postingEnabled'] !== false,
    paymentCommandsIssued: readInt(rec, 'paymentOrdersCreated', 'paymentCommandsIssued'),
    queueDraftCount: readInt(rec, 'queueDraftCount') || rows.length,
    exceptionItems: parseExceptions(rec['exceptionItems']),
    lastRefusalReason: readString(rec, 'lastRefusalReason', 'stoppedReason') || derivedRefusal,
    rows,
  };
}

/** Live HTTP adapter implementing `BatchPostingTransportPort` over `routes/bank_statements.rs`. */
export function httpBatchPostingTransport(
  opts: HttpBatchPostingTransportOptions = {},
): BatchPostingTransportPort {
  const baseUrl = (opts.baseUrl ?? '').replace(/\/+$/, '');
  const clientVersion = opts.clientVersion ?? '1.0';
  const clockMs = opts.clockMs ?? (() => Date.now());
  const doFetch = opts.fetchImpl ?? ((url: string, init?: RequestInit) => bff.request(url, init));

  const requestJson = async (
    method: 'GET' | 'POST',
    path: string,
    options: {
      readonly body?: Record<string, unknown>;
      readonly idempotencyKey?: string;
      readonly signal?: AbortSignal | undefined;
    } = {},
  ): Promise<unknown> => {
    const headers: Record<string, string> = {
      Accept: 'application/json',
      'AiFina-Version': BATCH_API_VERSION,
      'X-Aifina-Client-Version': clientVersion,
    };
    if (options.idempotencyKey) headers['Idempotency-Key'] = options.idempotencyKey;
    const init: RequestInit = { method, headers, credentials: 'same-origin' };
    if (options.body) {
      headers['Content-Type'] = 'application/json';
      init.body = canonicalBody(options.body);
    }
    if (options.signal) init.signal = options.signal;
    const res = await doFetch(`${baseUrl}${path}`, init);
    const reqId = readRequestId(res) ?? '';
    const text = await res.text();
    const parsed: unknown =
      text && isJsonContentType(res.headers.get('content-type'))
        ? parseWireJson(text)
        : text
          ? { detail: text }
          : {};
    if (!res.ok) {
      throw mapProblem(res.status, parsed, reqId);
    }
    return parsed;
  };

  return {
    async readBatchStatus(input, signal) {
      const res = await requestJson(
        'GET',
        `${POSTING_BATCHES_PATH}/${encodeURIComponent(input.intentKey)}`,
        { signal },
      );
      return parseSnapshot(res, input.orgId, input.intentKey);
    },

    async enqueueDrafts(input, signal) {
      if (input.acceptIntentKeys && input.acceptIntentKeys.length > 0) {
        // Strictly match `posting_queue.rs::EnqueuePostingQueueRequest` (`camelCase`, `deny_unknown_fields`).
        const body: Record<string, unknown> = {
          intentKey: input.queueIntentKey,
          acceptIntentKeys: input.acceptIntentKeys,
          queuedAtMs: input.queuedAtMs ?? clockMs(),
          ...(input.acceptedTxIds.length > 0 ? { selectedTxIds: input.acceptedTxIds } : {}),
          ...(input.expectedDraftIds ? { expectedDraftIds: input.expectedDraftIds } : {}),
          ...(input.queueEnabled !== undefined ? { queueEnabled: input.queueEnabled } : {}),
        };
        const res = await requestJson('POST', POSTING_QUEUES_PATH, {
          body,
          idempotencyKey: input.queueIntentKey,
          signal,
        });
        return parseSnapshot(res, input.orgId, input.queueIntentKey);
      }
      // Read existing durable queue record via `statement::POSTING_QUEUE_STATUS` without posting documents.
      const res = await requestJson(
        'GET',
        `${POSTING_QUEUES_PATH}/${encodeURIComponent(input.queueIntentKey)}`,
        { signal },
      );
      return parseSnapshot(res, input.orgId, input.queueIntentKey);
    },

    async postConfirmedBatch(input, signal) {
      const res = await requestJson('POST', POSTING_BATCHES_PATH, {
        body: {
          intentKey: input.intentKey,
          queueIntentKey: input.queueIntentKey,
          priorBatchIntentKey: input.priorBatchIntentKey,
          confirmedItems: input.items,
          confirmedDigest: input.confirmedDigest,
          postingEnabled: input.postingEnabled,
          postedAtMs: clockMs(),
        },
        idempotencyKey: input.intentKey,
        signal,
      });
      return parseSnapshot(res, input.orgId, input.intentKey);
    },
  };
}
