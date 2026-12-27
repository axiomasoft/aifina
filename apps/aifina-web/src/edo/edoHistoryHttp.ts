import { parseWireJson } from '../money/wireMoney';
import { bff } from '../transport/bffClient';
import { canonicalBody } from '../transport/canonicalBody';
import { isJsonContentType, readRequestId } from '../transport/http';
import type {
  EdoDeliveryRecord,
  EdoEventHistoryPoint,
  EdoHistorySnapshot,
  EdoHistoryTransportError,
  EdoHistoryTransportPort,
  EdoReceiptRecord,
  EdoReplyResult,
  EdoSyncResult,
  EdoTitleRecord,
} from './edoHistory';

export const EDO_HISTORY_PATH = '/api/v1/edo/history';
export const EDO_DELIVERIES_PATH = '/api/v1/edo/deliveries';
export const EDO_SYNC_PATH = '/api/v1/edo/sync/trigger';
export const EDO_ENVELOPES_PATH = '/api/v1/edo/envelopes';
export const EDO_HISTORY_API_VERSION = '2026-10-01';

export interface HttpEdoHistoryTransportOptions {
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

function readNullableString(obj: Record<string, unknown>, ...keys: readonly string[]): string | null {
  const s = readString(obj, ...keys);
  return s || null;
}

function readHintLastExchange(hint: string): string | null {
  const m = /lastExchangeAt=([^;\s]+)/.exec(hint);
  if (!m || !m[1] || m[1] === 'never') return null;
  return m[1];
}

function unwrapData(raw: unknown): unknown {
  const rec = asRecord(raw);
  return 'data' in rec ? rec['data'] : raw;
}

function mapProblem(status: number, raw: unknown, requestId: string): EdoHistoryTransportError {
  const rec = asRecord(raw);
  const hint = readString(rec, 'hint', 'instance');
  const lastExchangeAt = readNullableString(rec, 'lastExchangeAt') ?? readHintLastExchange(hint);
  const code =
    readString(rec, 'code') ||
    (status === 403
      ? 'aifina.authz.access_denied'
      : status === 503
        ? 'aifina.edo.unavailable'
        : status === 409
          ? 'aifina.edo.duplicate_delivery'
          : 'aifina.http.error');
  const message = readString(rec, 'detail', 'title', 'message') || `HTTP ${status}`;
  return {
    status,
    code,
    message,
    ...(requestId ? { requestId } : {}),
    ...(lastExchangeAt ? { lastExchangeAt } : {}),
    retryable: status === 0 || status === 408 || status === 429 || status >= 500,
  };
}

function parseTitle(raw: unknown): EdoTitleRecord {
  const rec = asRecord(raw);
  return {
    envelopeId: readString(rec, 'envelopeId'),
    entityId: readString(rec, 'entityId'),
    participant: readString(rec, 'participant'),
    custodyRefs: Array.isArray(rec['custodyRefs'])
      ? rec['custodyRefs'].filter((x): x is string => typeof x === 'string')
      : [],
    state: readString(rec, 'state'),
    occurredAt: readNullableString(rec, 'occurredAt'),
  };
}

function parseEventHistory(raw: unknown): EdoEventHistoryPoint[] {
  if (!Array.isArray(raw)) return [];
  return raw.map((item) => {
    const rec = asRecord(item);
    return {
      state: readString(rec, 'state'),
      occurredAt: readString(rec, 'occurredAt'),
    };
  });
}

function parseReceipt(raw: unknown): EdoReceiptRecord {
  const rec = asRecord(raw);
  const rawRank = rec['rank'];
  return {
    envelopeId: readString(rec, 'envelopeId'),
    operatorCode: readString(rec, 'operatorCode'),
    boxId: readString(rec, 'boxId'),
    documentId: readNullableString(rec, 'documentId'),
    participant: readString(rec, 'participant'),
    messageId: readString(rec, 'messageId'),
    entityId: readString(rec, 'entityId'),
    state: readString(rec, 'state'),
    kind: readString(rec, 'kind') || 'unknown',
    rank: typeof rawRank === 'number' && Number.isFinite(rawRank) ? Math.trunc(rawRank) : null,
    custodyRefs: Array.isArray(rec['custodyRefs'])
      ? rec['custodyRefs'].filter((x): x is string => typeof x === 'string')
      : [],
    occurredAt: readNullableString(rec, 'occurredAt'),
    eventHistory: parseEventHistory(rec['eventHistory']),
  };
}

function parseDelivery(raw: unknown): EdoDeliveryRecord {
  const rec = asRecord(raw);
  return {
    deliveryKey: readString(rec, 'deliveryKey', 'delivery_key'),
    jobId: readString(rec, 'jobId', 'id'),
    state: readString(rec, 'state', 'status'),
    documentId: readNullableString(rec, 'documentId', 'document_id'),
    envelopeId: readNullableString(rec, 'envelopeId', 'envelope_id'),
    operatorCode: readString(rec, 'operatorCode', 'operator_code'),
    boxId: readString(rec, 'boxId', 'box_id'),
    lastExchangeAt: readNullableString(rec, 'lastExchangeAt'),
    reason: readNullableString(rec, 'reason', 'reasonText'),
    deliveryConfirmed: Boolean(rec['deliveryConfirmed']),
  };
}

function deriveOriginalRef(
  rec: Record<string, unknown>,
  titles: readonly EdoTitleRecord[],
  receipts: readonly EdoReceiptRecord[],
): string | undefined {
  const explicit = readString(rec, 'originalRef');
  if (explicit) return explicit;
  const rawTitle = titles.find((t) => t.state === 'IN_RECEIVED_RAW' && t.custodyRefs.length > 0);
  if (rawTitle?.custodyRefs[0]) return rawTitle.custodyRefs[0];
  const rawReceipt = receipts.find((r) => r.state === 'IN_RECEIVED_RAW' && r.custodyRefs.length > 0);
  if (rawReceipt?.custodyRefs[0]) return rawReceipt.custodyRefs[0];
  const anyTitle = titles.find((t) => t.custodyRefs.length > 0);
  if (anyTitle?.custodyRefs[0]) return anyTitle.custodyRefs[0];
  const anyReceipt = receipts.find((r) => r.custodyRefs.length > 0);
  return anyReceipt?.custodyRefs[0] || undefined;
}

function derivePrintedViewRef(
  rec: Record<string, unknown>,
  documentId: string | null,
  hasRows: boolean,
): string | undefined {
  const explicit = readString(rec, 'printedViewRef');
  if (explicit) return explicit;
  if (documentId && hasRows) {
    return `/api/v1/docs/primary/${encodeURIComponent(documentId)}/render-pdf`;
  }
  return undefined;
}

function parseHistorySnapshot(raw: unknown): EdoHistorySnapshot {
  const rec = asRecord(unwrapData(raw));
  const documentId = readNullableString(rec, 'documentId');
  const titles = Array.isArray(rec['titles']) ? rec['titles'].map(parseTitle) : [];
  const receipts = Array.isArray(rec['receipts']) ? rec['receipts'].map(parseReceipt) : [];
  const deliveries = Array.isArray(rec['deliveries']) ? rec['deliveries'].map(parseDelivery) : [];
  const lastFromDeliveries = deliveries.find((d) => d.lastExchangeAt)?.lastExchangeAt ?? null;
  const originalRef = deriveOriginalRef(rec, titles, receipts);
  const scanRef = readString(rec, 'scanRef') || undefined;
  const printedViewRef = derivePrintedViewRef(rec, documentId, titles.length > 0 || receipts.length > 0);
  return {
    documentId,
    recipient: readNullableString(rec, 'recipient'),
    effectiveState: readNullableString(rec, 'effectiveState'),
    requiresReconciliation: Boolean(rec['requiresReconciliation']),
    titles,
    receipts,
    deliveries,
    ledgerEffectsFromNotifications:
      typeof rec['ledgerEffectsFromNotifications'] === 'number'
        ? Math.trunc(rec['ledgerEffectsFromNotifications'])
        : 0,
    postingRequiresSeparateCommand: rec['postingRequiresSeparateCommand'] !== false,
    lastExchangeAt: readNullableString(rec, 'lastExchangeAt') ?? lastFromDeliveries,
    ...(scanRef ? { scanRef } : {}),
    ...(originalRef ? { originalRef } : {}),
    ...(printedViewRef ? { printedViewRef } : {}),
  };
}

/**
 * Live HTTP adapter matching `crates/aifina-api/src/routes/edo.rs`:
 * - `GET  /api/v1/edo/history`
 * - `GET  /api/v1/edo/deliveries`
 * - `GET  /api/v1/edo/deliveries/{deliveryKey}`
 * - `POST /api/v1/edo/sync/trigger`
 * - `POST /api/v1/edo/envelopes/{envId}/universal-message`
 */
export function httpEdoHistoryTransport(
  opts: HttpEdoHistoryTransportOptions = {},
): EdoHistoryTransportPort {
  const baseUrl = (opts.baseUrl ?? '').replace(/\/+$/, '');
  const clientVersion = opts.clientVersion ?? '1.0';
  const rawFetch = opts.fetchImpl ?? ((url: RequestInfo | URL, init?: RequestInit) => bff.request(String(url), init));

  async function requestJson(
    path: string,
    init: RequestInit,
    orgId: string,
    extraHeaders?: Record<string, string>,
  ): Promise<unknown> {
    const headers: Record<string, string> = {
      Accept: 'application/json',
      'X-Aifina-Org-Id': orgId,
      'X-Aifina-Client-Version': clientVersion,
      'X-Aifina-Api-Version': EDO_HISTORY_API_VERSION,
      ...extraHeaders,
    };
    if (init.body !== undefined) headers['Content-Type'] = 'application/json';

    let res: Response;
    try {
      res = await rawFetch(`${baseUrl}${path}`, { ...init, headers });
    } catch (err) {
      throw {
        status: 0,
        code: 'aifina.network.unavailable',
        message: err instanceof Error ? err.message : 'Сетевой сбой при обращении к шлюзу ЭДО',
        retryable: true,
      } satisfies EdoHistoryTransportError;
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
    async readHistory(input, signal) {
      const qs = input.documentId ? `?documentId=${encodeURIComponent(input.documentId)}` : '';
      const raw = await requestJson(
        `${EDO_HISTORY_PATH}${qs}`,
        { method: 'GET', ...(signal ? { signal } : {}) },
        input.orgId,
      );
      return parseHistorySnapshot(raw);
    },

    async readDeliveries(input, signal) {
      const raw = await requestJson(
        EDO_DELIVERIES_PATH,
        { method: 'GET', ...(signal ? { signal } : {}) },
        input.orgId,
      );
      const data = unwrapData(raw);
      return Array.isArray(data) ? data.map(parseDelivery) : [];
    },

    async lookupDelivery(input, signal) {
      const path = `${EDO_DELIVERIES_PATH}/${encodeURIComponent(input.deliveryKey)}`;
      const raw = await requestJson(
        path,
        { method: 'GET', ...(signal ? { signal } : {}) },
        input.orgId,
      );
      return parseDelivery(unwrapData(raw));
    },

    async triggerSync(input, signal) {
      // Strictly exclude reply fields (`code`, `reasonText`, `legacyReceipt`, `envelopeId`) per edo.rs:144.
      const body = { operatorCode: input.operatorCode, boxId: input.boxId };
      const raw = await requestJson(
        EDO_SYNC_PATH,
        { method: 'POST', body: canonicalBody(body), ...(signal ? { signal } : {}) },
        input.orgId,
        { 'Idempotency-Key': input.attemptKey },
      );
      const rec = asRecord(unwrapData(raw));
      return {
        jobId: readString(rec, 'jobId', 'aggregateId'),
        deliveryKey: readString(rec, 'deliveryKey') || input.attemptKey,
        status: readString(rec, 'status') || 'QUEUED',
      };
    },

    async sendUniversalMessage(input, signal) {
      const path = `${EDO_ENVELOPES_PATH}/${encodeURIComponent(input.envelopeId)}/universal-message`;
      const body: Record<string, unknown> = {
        code: input.code,
        ...(input.reasonText ? { reasonText: input.reasonText } : {}),
        ...(input.legacyReceipt ? { legacyReceipt: input.legacyReceipt } : {}),
      };
      const extraHeaders: Record<string, string> = { 'Idempotency-Key': input.attemptKey };
      if (input.humanActorProof) {
        extraHeaders['X-Human-Actor-Proof'] = input.humanActorProof;
      }
      const raw = await requestJson(
        path,
        { method: 'POST', body: canonicalBody(body), ...(signal ? { signal } : {}) },
        input.orgId,
        extraHeaders,
      );
      const rec = asRecord(unwrapData(raw));
      return {
        jobId: readString(rec, 'jobId', 'aggregateId'),
        deliveryKey: readString(rec, 'deliveryKey') || input.attemptKey,
        status: readString(rec, 'status') || 'QUEUED',
        deliveryConfirmed: Boolean(rec['deliveryConfirmed']),
        envelopeId: readString(rec, 'envelopeId') || input.envelopeId,
        operatorCode: readString(rec, 'operatorCode'),
        recipient: readString(rec, 'recipient'),
        code: readString(rec, 'code') || input.code,
      };
    },
  };
}
