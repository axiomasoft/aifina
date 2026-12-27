import { parseWireJson } from '../money/wireMoney';
import { bff } from '../transport/bffClient';
import { canonicalBody } from '../transport/canonicalBody';
import { isJsonContentType, readRequestId } from '../transport/http';
import { parseMoneyDto } from '../transport/apiClient';
import type {
  SeparateDeliveryStatus,
  UkepReceiptRecord,
  UkepSigningContext,
  UkepTransportError,
  UkepTransportPort,
} from './ukepSigning';

export const UKEP_ENVELOPES_PATH = '/api/v1/edo/envelopes';
export const UKEP_SIGNATURES_PATH = '/api/v1/edo/signatures';
export const UKEP_MANDATES_PATH = '/api/v1/edo/mchd';
export const ACTION_RESULTS_PATH = '/api/v1/actions';
export const UKEP_API_VERSION = '2026-10-01';

export interface HttpUkepTransportOptions {
  readonly baseUrl?: string;
  readonly clientVersion?: string;
  readonly fetchImpl?: typeof globalThis.fetch;
  readonly signingDeviceKey?: string;
  readonly humanActorProof?: string;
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

function parseDeliveryStatus(raw: string): SeparateDeliveryStatus {
  switch (raw) {
    case 'queued':
    case 'accepted_by_operator':
    case 'rejected':
      return raw;
    default:
      return 'not_requested';
  }
}

function mapProblem(status: number, raw: unknown, requestId: string): UkepTransportError {
  const rec = asRecord(raw);
  const code =
    readString(rec, 'code') ||
    (status === 426
      ? 'aifina.contract.incompatible_version'
      : status === 403
        ? 'aifina.auth.permission_revoked'
        : status === 503
          ? 'aifina.edo.prepare_disabled'
          : 'aifina.http.error');
  const message = readString(rec, 'detail', 'title', 'message') || `HTTP ${status}`;
  const draftPath = readString(rec, 'draftPath');
  const currentVersion = readString(rec, 'currentVersion');
  return {
    status,
    code,
    message,
    ...(rec['restrictedNoSigner'] === true ? { restrictedNoSigner: true } : {}),
    ...(draftPath ? { draftPath } : {}),
    ...(currentVersion ? { currentVersion } : {}),
    ...(requestId ? { requestId } : {}),
    retryable: status === 0 || status === 408 || status === 429 || status >= 500,
  };
}

function parseSigningContext(
  raw: unknown,
  fallbackOrgId: string,
  fallbackEnvelopeId: string,
): UkepSigningContext {
  const rec = unwrapData(raw);
  const amountRec = asRecord(rec['amount']);
  const envelopeId = readString(rec, 'envelopeId', 'id') || fallbackEnvelopeId;
  return {
    orgId: readString(rec, 'orgId') || fallbackOrgId,
    orgTitle: readString(rec, 'orgTitle'),
    actorId: readString(rec, 'actorId'),
    signerLabel: readString(rec, 'signerLabel'),
    envelopeId,
    documentTitle: readString(rec, 'documentTitle', 'title') || envelopeId,
    documentRevision: readString(rec, 'documentRevision', 'revision') || 'r1',
    recipient: readString(rec, 'recipient'),
    amount: parseMoneyDto({
      minor: readString(amountRec, 'minor') || '0',
      currency: readString(amountRec, 'currency') || 'RUB',
    }),
    mandateId: readString(rec, 'mandateId'),
    mandateVersion: readString(rec, 'mandateVersion'),
    permissionVersion: readString(rec, 'permissionVersion'),
    lastConfirmedVersion: readString(rec, 'lastConfirmedVersion'),
    expiresAtSecs: readInt(rec, 'expiresAtSecs', 'exp') || null,
    draftPath: readString(rec, 'draftPath') || `/edo/envelopes/${envelopeId}`,
    signedOriginalRef: readString(rec, 'signedOriginalRef', 'originalBlobRef') || null,
    printedViewRef: readString(rec, 'printedViewRef') || null,
    deliveryStatus: parseDeliveryStatus(readString(rec, 'deliveryStatus')),
    prepareDisabled: Boolean(rec['prepareDisabled']),
  };
}

function parseReceipt(
  raw: unknown,
  fallbackOrgId: string,
  fallbackEnvelopeId: string,
  fallbackAttemptKey: string,
): UkepReceiptRecord {
  const rec = unwrapData(raw);
  const items = Array.isArray(rec['items']) ? rec['items'] : Array.isArray(raw) ? raw : null;
  const first = items && items.length > 0 ? asRecord(items[0]) : rec;
  const receiptId = readString(first, 'receiptId', 'signatureId', 'cmdReceiptId', 'id') || null;
  const verified = first['verified'] === true || (Boolean(receiptId) && first['outcome'] !== 'PENDING');
  return {
    orgId: readString(first, 'orgId') || fallbackOrgId,
    envelopeId: readString(first, 'envelopeId') || fallbackEnvelopeId,
    attemptKey: readString(first, 'attemptKey') || fallbackAttemptKey,
    receiptId,
    signatureId: readString(first, 'signatureId') || receiptId,
    signatureStatus: readString(first, 'signatureStatus') || (verified ? 'verified' : 'pending_receipt'),
    certThumbprint: readString(first, 'certThumbprint', 'thumbprint'),
    mandateId: readString(first, 'mandateId') || null,
    payloadStreebog256: readString(first, 'payloadStreebog256') || null,
    verified,
    effects: readInt(first, 'effects', 'effectCount') || (verified ? 1 : 0),
    deliveryStatus: parseDeliveryStatus(readString(first, 'deliveryStatus')),
    signedOriginalRef: readString(first, 'signedOriginalRef', 'signedOriginalBlobRef') || null,
    printedViewRef: readString(first, 'printedViewRef') || null,
    idempotencyReplayed: Boolean(first['idempotencyReplayed'] ?? first['replayed']),
    permissionVersion: readString(first, 'permissionVersion'),
  };
}

/** Live HTTP adapter implementing `UkepTransportPort` over `routes/ukep.rs` and `routes/action_results.rs`. */
export function httpUkepTransport(opts: HttpUkepTransportOptions = {}): UkepTransportPort {
  const baseUrl = (opts.baseUrl ?? '').replace(/\/+$/, '');
  const defaultClientVersion = opts.clientVersion ?? '1.0';
  const doFetch = opts.fetchImpl ?? ((url: string, init?: RequestInit) => bff.request(url, init));

  const requestJson = async (
    method: 'GET' | 'POST',
    path: string,
    options: {
      readonly body?: Record<string, unknown>;
      readonly clientVersion?: string;
      readonly idempotencyKey?: string;
      readonly extraHeaders?: Readonly<Record<string, string>>;
      readonly signal?: AbortSignal | undefined;
    } = {},
  ): Promise<unknown> => {
    const headers: Record<string, string> = {
      Accept: 'application/json',
      'AiFina-Version': UKEP_API_VERSION,
      'X-Aifina-Client-Version': options.clientVersion ?? defaultClientVersion,
      ...(opts.signingDeviceKey ? { 'X-Signing-Device': opts.signingDeviceKey } : {}),
      ...(opts.humanActorProof ? { 'X-Human-Actor-Proof': opts.humanActorProof } : {}),
      ...(options.extraHeaders ?? {}),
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
    async loadContext(input, signal) {
      const [sigRaw, mandateRaw] = await Promise.all([
        requestJson(
          'GET',
          `${UKEP_SIGNATURES_PATH}?envelopeId=${encodeURIComponent(input.envelopeId)}`,
          { signal },
        ),
        requestJson('GET', UKEP_MANDATES_PATH, { signal }).catch(() => ({})),
      ]);
      const base = parseSigningContext(sigRaw, input.orgId, input.envelopeId);
      const mandateData = unwrapData(mandateRaw);
      const mandates = Array.isArray(mandateData['items']) ? mandateData['items'] : [];
      const firstMandate = mandates.length > 0 ? asRecord(mandates[0]) : {};
      return {
        ...base,
        mandateId: base.mandateId || readString(firstMandate, 'mandateId', 'id'),
        mandateVersion: base.mandateVersion || readString(firstMandate, 'version', 'status'),
      };
    },

    async prepareSign(input, signal) {
      const raw = await requestJson(
        'POST',
        `${UKEP_ENVELOPES_PATH}/${encodeURIComponent(input.envelopeId)}/prepare-sign`,
        {
          body: {
            envelopeId: input.envelopeId,
            certThumbprint: input.certThumbprint,
            expectedRevision: input.documentRevision,
            mandateVersion: input.mandateVersion,
          },
          clientVersion: input.clientVersion,
          idempotencyKey: `${input.attemptKey}-prepare`,
          signal,
        },
      );
      const rec = unwrapData(raw);
      return {
        signingIntentJws: readString(rec, 'signingIntent', 'signingIntentJws'),
        expiresAtSecs: readInt(rec, 'expiresAtSecs', 'exp'),
        context: parseSigningContext(rec, input.orgId, input.envelopeId),
      };
    },

    async submitSignature(input, signal) {
      const raw = await requestJson(
        'POST',
        `${UKEP_ENVELOPES_PATH}/${encodeURIComponent(input.envelopeId)}/submit-signature`,
        {
          body: {
            envelopeId: input.envelopeId,
            cmsBytes: input.cmsBytes,
            certThumbprint: input.certThumbprint,
          },
          clientVersion: input.clientVersion,
          idempotencyKey: input.attemptKey,
          extraHeaders: {
            'X-Signing-Intent': input.signingIntentJws,
          },
          signal,
        },
      );
      return parseReceipt(raw, input.orgId, input.envelopeId, input.attemptKey);
    },

    async readReceipt(input, signal) {
      try {
        const actionRaw = await requestJson(
          'GET',
          `${ACTION_RESULTS_PATH}/${encodeURIComponent(input.attemptKey)}/result`,
          {
            clientVersion: input.clientVersion,
            signal,
          },
        );
        return parseReceipt(actionRaw, input.orgId, input.envelopeId, input.attemptKey);
      } catch (err) {
        const prob = err as Partial<UkepTransportError>;
        if (prob.status !== 404 || !input.envelopeId) {
          throw err;
        }
        const sigRaw = await requestJson(
          'GET',
          `${UKEP_SIGNATURES_PATH}?envelopeId=${encodeURIComponent(input.envelopeId)}`,
          {
            clientVersion: input.clientVersion,
            signal,
          },
        );
        return parseReceipt(sigRaw, input.orgId, input.envelopeId, input.attemptKey);
      }
    },
  };
}
