import { parseWireJson } from '../money/wireMoney';
import { bff } from '../transport/bffClient';
import { canonicalBody } from '../transport/canonicalBody';
import { isJsonContentType, readRequestId } from '../transport/http';
import { parseMoneyDto, type CurrencyCode, type MoneyDto } from '../transport/apiClient';
import type {
  SeparateDeliveryStatus,
  UkepIntentBinding,
  UkepReceiptRecord,
  UkepSignChallenge,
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
  readonly origin?: string;
  readonly clockSecs?: () => number;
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

function hasKey(obj: Record<string, unknown>, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(obj, key);
}

function readEnvelopeData(raw: unknown): unknown {
  const rec = asRecord(raw);
  return 'data' in rec ? rec['data'] : raw;
}

function readMeta(raw: unknown): Record<string, unknown> {
  const rec = asRecord(raw);
  return asRecord(rec['meta']);
}

function parseJsonString(raw: string): unknown {
  if (!raw.trim()) return null;
  try {
    return parseWireJson(raw);
  } catch {
    return null;
  }
}

function extractFirstCustodyRef(raw: unknown): string | null {
  const list = Array.isArray(raw)
    ? raw
    : typeof raw === 'string'
      ? parseJsonString(raw)
      : null;
  if (!Array.isArray(list) || list.length === 0) return null;
  const first: unknown = list[0];
  if (typeof first === 'string' && first.trim()) return first.trim();
  const obj = asRecord(first);
  const ref = readString(obj, 'ref', 'blobRef', 'uri', 'id');
  return ref || null;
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
  const instanceMeta = asRecord(
    typeof rec['instance'] === 'string' ? parseJsonString(rec['instance']) : rec['instance'],
  );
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
  const draftPath = readString(rec, 'draftPath') || readString(instanceMeta, 'draftPath');
  const currentVersion = readString(rec, 'currentVersion');
  const restrictedNoSigner =
    rec['restrictedNoSigner'] === true || instanceMeta['restrictedNoSigner'] === true;
  return {
    status,
    code,
    message,
    ...(restrictedNoSigner ? { restrictedNoSigner: true } : {}),
    ...(draftPath ? { draftPath } : {}),
    ...(currentVersion ? { currentVersion } : {}),
    ...(requestId ? { requestId } : {}),
    retryable: status === 0 || status === 408 || status === 429 || status >= 500,
  };
}

function parseChallenge(raw: unknown): UkepSignChallenge | undefined {
  const rec = asRecord(raw);
  const challengeId = readString(rec, 'challengeId');
  const jwsCompact = readString(rec, 'jwsCompact');
  const issuedAtEpochSeconds = readInt(rec, 'issuedAtEpochSeconds');
  const ttlSeconds = readInt(rec, 'ttlSeconds');
  if (!challengeId || !jwsCompact || issuedAtEpochSeconds <= 0) {
    return undefined;
  }
  return {
    challengeId,
    jwsCompact,
    issuedAtEpochSeconds,
    ttlSeconds: ttlSeconds > 0 ? ttlSeconds : 60,
  };
}

function buildValidBinding(input: {
  readonly documentRevision?: string | undefined;
  readonly recipient?: string | undefined;
  readonly title?: string | undefined;
  readonly mandateVersion?: string | undefined;
  readonly amount?: MoneyDto | undefined;
}): UkepIntentBinding | undefined {
  const documentRevision = (input.documentRevision ?? '').trim();
  const recipient = (input.recipient ?? '').trim();
  const title = (input.title ?? '').trim();
  const mandateVersion = (input.mandateVersion ?? '').trim();
  if (!documentRevision || !recipient || !title || !mandateVersion || !input.amount) {
    return undefined;
  }
  const minor = String(input.amount.minor).trim();
  const currency = String(input.amount.currency).trim();
  if (!/^\d+$/.test(minor) || !/^[A-Z]{3}$/.test(currency)) {
    return undefined;
  }
  return {
    documentRevision,
    recipient,
    title,
    mandateVersion,
    amount: parseMoneyDto({
      minor,
      currency: currency as CurrencyCode,
    }),
  };
}

function decodeCmsByteArray(cmsBytes: string, explicit?: readonly number[]): number[] {
  if (explicit) {
    return Array.from(explicit);
  }
  const trimmed = cmsBytes.trim();
  if (!trimmed) return [];
  const normalized = trimmed.replace(/-/g, '+').replace(/_/g, '/');
  const padded = normalized.padEnd(normalized.length + ((4 - (normalized.length % 4)) % 4), '=');
  if (/^[A-Za-z0-9+/]+={0,2}$/.test(padded)) {
    try {
      const binary = globalThis.atob(padded);
      const out = new Array<number>(binary.length);
      for (let i = 0; i < binary.length; i++) {
        out[i] = binary.charCodeAt(i);
      }
      return out;
    } catch {
      // fall through to UTF-8 encoding
    }
  }
  return Array.from(new TextEncoder().encode(trimmed));
}

function parseSigningContext(
  raw: unknown,
  fallbackOrgId: string,
  fallbackEnvelopeId: string,
): UkepSigningContext {
  const data = asRecord(readEnvelopeData(raw));
  const sc = asRecord(data['signingContext']);
  const src = Object.keys(sc).length > 0 ? sc : data;
  const bindingRec = asRecord(src['binding']);
  const amountRec = asRecord(
    Object.keys(asRecord(src['amount'])).length > 0 ? src['amount'] : bindingRec['amount'],
  );
  const envelopeId = readString(src, 'envelopeId', 'aggregateId', 'id') || fallbackEnvelopeId;
  const challenge = parseChallenge(data['challenge']);
  const expiresFromChallenge = challenge
    ? challenge.issuedAtEpochSeconds + challenge.ttlSeconds
    : 0;
  const rawMinor = readString(amountRec, 'minor');
  const rawCurrency = readString(amountRec, 'currency') || 'RUB';
  return {
    orgId: readString(src, 'orgId') || fallbackOrgId,
    orgTitle: readString(src, 'orgTitle'),
    actorId: readString(src, 'actorId'),
    signerLabel: readString(src, 'signerLabel', 'principalInn'),
    envelopeId,
    documentTitle:
      readString(src, 'documentTitle', 'title') || readString(bindingRec, 'title') || envelopeId,
    documentRevision:
      readString(src, 'documentRevision', 'revision') ||
      readString(bindingRec, 'documentRevision') ||
      'r1',
    recipient:
      readString(src, 'recipient', 'counterparty_participant_id') ||
      readString(bindingRec, 'recipient'),
    amount: parseMoneyDto({
      minor: rawMinor || '0',
      currency: (/^[A-Z]{3}$/.test(rawCurrency) ? rawCurrency : 'RUB') as CurrencyCode,
    }),
    mandateId: readString(src, 'mandateId', 'mchd_id'),
    mandateVersion:
      readString(src, 'mandateVersion', 'mandateGuid') ||
      readString(bindingRec, 'mandateVersion') ||
      readString(src, 'mandateId', 'mchd_id'),
    permissionVersion: readString(src, 'permissionVersion'),
    lastConfirmedVersion: readString(src, 'lastConfirmedVersion'),
    expiresAtSecs: expiresFromChallenge || readInt(src, 'expiresAtSecs', 'exp') || null,
    draftPath: readString(src, 'draftPath') || `/edo/envelopes/${envelopeId}`,
    signedOriginalRef:
      readString(src, 'signedOriginalRef', 'originalBlobRef') ||
      extractFirstCustodyRef(src['custodyRefs']) ||
      null,
    printedViewRef: readString(src, 'printedViewRef') || null,
    deliveryStatus: parseDeliveryStatus(readString(src, 'deliveryStatus')),
    prepareDisabled: Boolean(src['prepareDisabled']),
  };
}

function emptyUnverifiedReceipt(
  orgId: string,
  envelopeId: string,
  attemptKey: string,
): UkepReceiptRecord {
  return {
    orgId,
    envelopeId,
    attemptKey,
    receiptId: null,
    signatureId: null,
    signatureStatus: 'none',
    certThumbprint: '',
    mandateId: null,
    payloadStreebog256: null,
    signedOriginalRef: null,
    printedViewRef: null,
    deliveryStatus: 'not_requested',
    verified: false,
    effects: 0,
    idempotencyReplayed: false,
    permissionVersion: '',
  };
}

function isVerifiedCadesLevel(level: string): boolean {
  return level === 'CADES_X_LONG_TYPE1' || level === 'CADES_EA';
}

function parseSignatureRow(
  row: Record<string, unknown>,
  fallbackOrgId: string,
  fallbackEnvelopeId: string,
  fallbackAttemptKey: string,
): UkepReceiptRecord {
  const inspection = asRecord(
    typeof row['inspection_jcs'] === 'string'
      ? parseJsonString(row['inspection_jcs'])
      : row['inspection_jcs'],
  );
  const receiptId = readString(row, 'id', 'signature_id', 'signatureId', 'receiptId') || null;
  const cadesLevel = readString(row, 'cades_level', 'signatureStatus', 'status');
  const verified = Boolean(receiptId) && isVerifiedCadesLevel(cadesLevel);
  return {
    orgId: readString(row, 'orgId', 'org_id') || fallbackOrgId,
    envelopeId: readString(row, 'envelope_id', 'envelopeId') || fallbackEnvelopeId,
    attemptKey: readString(row, 'attemptKey') || fallbackAttemptKey,
    receiptId,
    signatureId: receiptId,
    signatureStatus: cadesLevel || (verified ? 'verified' : 'pending_receipt'),
    certThumbprint:
      readString(row, 'certThumbprint', 'thumbprint') ||
      readString(inspection, 'certThumbprint'),
    mandateId: readString(row, 'mchd_id', 'mandateId') || null,
    payloadStreebog256: readString(row, 'payload_streebog256', 'payloadStreebog256') || null,
    signedOriginalRef:
      extractFirstCustodyRef(row['signed_original_refs_jcs']) ||
      readString(inspection, 'signedOriginalRef') ||
      readString(row, 'signedOriginalRef') ||
      null,
    printedViewRef: readString(row, 'printedViewRef') || null,
    // `local_cades_enhance_queue.queue_state` is TSA enhancement state, not operator delivery.
    deliveryStatus: parseDeliveryStatus(readString(row, 'deliveryStatus')),
    verified,
    effects: verified ? 1 : 0,
    idempotencyReplayed: Boolean(row['idempotencyReplayed'] ?? row['replayed']),
    permissionVersion: readString(row, 'permissionVersion'),
  };
}

function parseReceipt(
  raw: unknown,
  fallbackOrgId: string,
  fallbackEnvelopeId: string,
  fallbackAttemptKey: string,
): UkepReceiptRecord {
  const payload = readEnvelopeData(raw);
  const meta = readMeta(raw);

  // Live `GET /api/v1/edo/signatures?envelopeId=...` returns `{ data: [ ...snake_case ] }`.
  if (Array.isArray(payload)) {
    if (payload.length === 0) {
      return emptyUnverifiedReceipt(fallbackOrgId, fallbackEnvelopeId, fallbackAttemptKey);
    }
    const matching = fallbackEnvelopeId
      ? payload
          .map((item) => asRecord(item))
          .find((item) => readString(item, 'envelope_id', 'envelopeId') === fallbackEnvelopeId)
      : asRecord(payload[0]);
    if (!matching) {
      return emptyUnverifiedReceipt(fallbackOrgId, fallbackEnvelopeId, fallbackAttemptKey);
    }
    return parseSignatureRow(matching, fallbackOrgId, fallbackEnvelopeId, fallbackAttemptKey);
  }

  const rec = asRecord(payload);
  const items = Array.isArray(rec['items']) ? rec['items'] : null;
  if (items) {
    if (items.length === 0) {
      return emptyUnverifiedReceipt(fallbackOrgId, fallbackEnvelopeId, fallbackAttemptKey);
    }
    const first = asRecord(items[0]);
    return parseSignatureRow(first, fallbackOrgId, fallbackEnvelopeId, fallbackAttemptKey);
  }

  // Live `GET /api/v1/actions/{attemptKey}/result` (top-level JCS) and
  // `POST /api/v1/edo/envelopes/{envId}/submit-signature` (`{ data, meta }`).
  const receiptId =
    readString(rec, 'receiptId', 'signatureId', 'cmdReceiptId', 'id') ||
    readString(meta, 'cmdReceiptId') ||
    null;
  const sigStatus = readString(rec, 'signatureStatus', 'status', 'cades_level');
  const resultToken = readString(rec, 'result');
  const explicitEffects = hasKey(rec, 'effects')
    ? readInt(rec, 'effects')
    : hasKey(rec, 'effectCount')
      ? readInt(rec, 'effectCount')
      : null;

  let verified = false;
  if (resultToken) {
    verified = resultToken === 'accepted' && Boolean(receiptId) && (explicitEffects ?? 0) > 0;
  } else if (sigStatus && sigStatus.startsWith('CADES_')) {
    verified = Boolean(receiptId) && isVerifiedCadesLevel(sigStatus);
  } else if (rec['verified'] === true) {
    verified = Boolean(receiptId);
  } else {
    verified = Boolean(receiptId) && rec['outcome'] !== 'PENDING' && (explicitEffects ?? 1) > 0;
  }

  const effects =
    explicitEffects !== null ? explicitEffects : verified ? 1 : 0;
  const permVersion =
    readString(rec, 'permissionVersion') ||
    (hasKey(rec, 'policyEpoch')
      ? String(readInt(rec, 'policyEpoch'))
      : hasKey(meta, 'policyEpoch')
        ? String(readInt(meta, 'policyEpoch'))
        : '');

  return {
    orgId: readString(rec, 'orgId', 'org_id') || fallbackOrgId,
    envelopeId:
      readString(rec, 'envelopeId', 'envelope_id', 'objectId', 'aggregateId') || fallbackEnvelopeId,
    attemptKey: readString(rec, 'attemptKey') || fallbackAttemptKey,
    receiptId,
    signatureId: readString(rec, 'signatureId', 'id') || receiptId,
    signatureStatus: sigStatus || (verified ? 'verified' : 'pending_receipt'),
    certThumbprint: readString(rec, 'certThumbprint', 'thumbprint'),
    mandateId: readString(rec, 'mandateId', 'mchd_id') || null,
    payloadStreebog256: readString(rec, 'payloadStreebog256', 'payload_streebog256') || null,
    signedOriginalRef:
      readString(rec, 'signedOriginalRef', 'signedOriginalBlobRef') ||
      extractFirstCustodyRef(rec['signed_original_refs_jcs']) ||
      null,
    printedViewRef: readString(rec, 'printedViewRef') || null,
    deliveryStatus: parseDeliveryStatus(readString(rec, 'deliveryStatus')),
    verified,
    effects,
    idempotencyReplayed: Boolean(
      rec['idempotencyReplayed'] ?? rec['replayed'] ?? meta['idempotencyReplayed'],
    ),
    permissionVersion: permVersion,
  };
}

/** Live HTTP adapter implementing `UkepTransportPort` over `routes/ukep.rs`, `routes/edo.rs`, and `routes/action_results.rs`. */
export function httpUkepTransport(opts: HttpUkepTransportOptions = {}): UkepTransportPort {
  const baseUrl = (opts.baseUrl ?? '').replace(/\/+$/, '');
  const defaultClientVersion = opts.clientVersion ?? '1.0';
  const clockSecs = opts.clockSecs ?? (() => Math.floor(Date.now() / 1000));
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
      ...(opts.origin ? { Origin: opts.origin } : {}),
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
      const [envelopesRaw, sigRaw, mandateRaw] = await Promise.all([
        requestJson('GET', UKEP_ENVELOPES_PATH, { signal }),
        requestJson(
          'GET',
          `${UKEP_SIGNATURES_PATH}?envelopeId=${encodeURIComponent(input.envelopeId)}`,
          { signal },
        ),
        requestJson('GET', UKEP_MANDATES_PATH, { signal }).catch(() => ({ data: [] })),
      ]);

      const envData = readEnvelopeData(envelopesRaw);
      const envList = Array.isArray(envData) ? envData.map((e) => asRecord(e)) : [];
      const matchedEnv = envList.find((e) => readString(e, 'id', 'envelopeId') === input.envelopeId);
      if (!matchedEnv) {
        throw {
          status: 404,
          code: 'aifina.edo.not_found',
          message: 'envelope absent',
          retryable: false,
        } satisfies UkepTransportError;
      }

      const sigData = readEnvelopeData(sigRaw);
      const sigList = Array.isArray(sigData) ? sigData.map((s) => asRecord(s)) : [];
      const matchedSig = sigList.find(
        (s) => readString(s, 'envelope_id', 'envelopeId') === input.envelopeId,
      );

      const mandateData = readEnvelopeData(mandateRaw);
      const mandates = Array.isArray(mandateData)
        ? mandateData.map((m) => asRecord(m))
        : Array.isArray(asRecord(mandateData)['items'])
          ? (asRecord(mandateData)['items'] as unknown[]).map((m) => asRecord(m))
          : [];
      const sigMchdId = matchedSig ? readString(matchedSig, 'mchd_id', 'mandateId') : '';
      const chosenMandate =
        (sigMchdId
          ? mandates.find((m) => readString(m, 'id', 'mandateId') === sigMchdId)
          : undefined) ?? mandates[0] ?? {};

      const custodyRef =
        extractFirstCustodyRef(matchedEnv['custodyRefs']) ??
        (matchedSig ? extractFirstCustodyRef(matchedSig['signed_original_refs_jcs']) : null);
      const envId = readString(matchedEnv, 'id', 'envelopeId') || input.envelopeId;
      const docId = readString(matchedEnv, 'document_id', 'documentId');
      const entityId = readString(matchedEnv, 'entity_id', 'entityId');
      const edoState = readString(matchedEnv, 'edo_state', 'edoState');

      return {
        orgId: readString(matchedEnv, 'org_id', 'orgId') || input.orgId,
        orgTitle: '',
        actorId: matchedSig ? readString(matchedSig, 'actor_id', 'actorId') : '',
        signerLabel: '',
        envelopeId: envId,
        documentTitle: docId || entityId || envId,
        documentRevision: entityId || edoState || 'r1',
        recipient: readString(matchedEnv, 'counterparty_participant_id', 'recipient'),
        amount: parseMoneyDto({ minor: '0', currency: 'RUB' as CurrencyCode }),
        mandateId: sigMchdId || readString(chosenMandate, 'id', 'mandateId'),
        mandateVersion:
          readString(chosenMandate, 'mchd_guid', 'version', 'status') ||
          sigMchdId ||
          readString(chosenMandate, 'id', 'mandateId'),
        permissionVersion: '',
        lastConfirmedVersion: matchedSig ? readString(matchedSig, 'id') : '',
        expiresAtSecs: null,
        draftPath: `/edo/envelopes/${envId}`,
        signedOriginalRef: custodyRef,
        printedViewRef: null,
        deliveryStatus: 'not_requested',
        prepareDisabled: false,
      };
    },

    async prepareSign(input, signal) {
      const binding = buildValidBinding({
        documentRevision: input.documentRevision,
        recipient: input.recipient,
        title: input.title,
        mandateVersion: input.mandateVersion,
        amount: input.amount,
      });
      // Strictly match `engines/ukep/runtime.rs::Request` (`camelCase`, `deny_unknown_fields`).
      const body: Record<string, unknown> = {
        envelopeId: input.envelopeId,
        ...(input.certThumbprint ? { certThumbprint: input.certThumbprint } : {}),
        ...(binding ? { binding } : {}),
      };
      const raw = await requestJson(
        'POST',
        `${UKEP_ENVELOPES_PATH}/${encodeURIComponent(input.envelopeId)}/prepare-sign`,
        {
          body,
          clientVersion: input.clientVersion,
          idempotencyKey: `${input.attemptKey}-prepare`,
          signal,
        },
      );
      const data = asRecord(readEnvelopeData(raw));
      const challenge = parseChallenge(data['challenge']);
      const expiresAtSecs = challenge
        ? challenge.issuedAtEpochSeconds + challenge.ttlSeconds
        : readInt(data, 'expiresAtSecs', 'exp');
      const payloadB64 = readString(data, 'payloadB64');
      return {
        signingIntentJws: readString(data, 'signingIntent', 'signingIntentJws'),
        expiresAtSecs,
        ...(challenge ? { challenge } : {}),
        ...(payloadB64 ? { payloadB64 } : {}),
        ...(binding ? { binding } : {}),
        context: parseSigningContext(raw, input.orgId, input.envelopeId),
      };
    },

    async submitSignature(input, signal) {
      if (!input.challenge) {
        throw {
          status: 422,
          code: 'aifina.edo.invalid_payload',
          message: 'challenge from prepare-sign is required for submit-signature',
          retryable: false,
        } satisfies UkepTransportError;
      }
      if (!input.signingApproval) {
        throw {
          status: 403,
          code: 'aifina.authz.access_denied',
          message: 'X-Signing-Approval header from enrolled signing device is required',
          retryable: false,
        } satisfies UkepTransportError;
      }
      const cmsByteArray = decodeCmsByteArray(input.cmsBytes, input.cmsByteArray);
      const signedAtEpochSeconds = input.signedAtEpochSeconds ?? clockSecs();
      // Strictly match `engines/ukep/runtime.rs::Request` (`camelCase`, `deny_unknown_fields`)
      // and `routes/ukep/device.rs` (`signature` keys whitelist).
      const body: Record<string, unknown> = {
        envelopeId: input.envelopeId,
        challenge: {
          challengeId: input.challenge.challengeId,
          jwsCompact: input.challenge.jwsCompact,
          issuedAtEpochSeconds: input.challenge.issuedAtEpochSeconds,
          ttlSeconds: input.challenge.ttlSeconds,
        },
        signature: {
          cmsBytes: cmsByteArray,
          certThumbprintStribog: input.certThumbprint,
          signedAtEpochSeconds,
        },
        ...(input.certThumbprint ? { certThumbprint: input.certThumbprint } : {}),
        ...(input.binding ? { binding: input.binding } : {}),
      };
      const raw = await requestJson(
        'POST',
        `${UKEP_ENVELOPES_PATH}/${encodeURIComponent(input.envelopeId)}/submit-signature`,
        {
          body,
          clientVersion: input.clientVersion,
          idempotencyKey: input.attemptKey,
          extraHeaders: {
            'X-Signing-Intent': input.signingIntentJws,
            'X-Signing-Approval': input.signingApproval,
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
