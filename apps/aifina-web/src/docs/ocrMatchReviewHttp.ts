import { parseWireJson } from '../money/wireMoney';
import { bff } from '../transport/bffClient';
import { canonicalBody } from '../transport/canonicalBody';
import { isJsonContentType, readRequestId } from '../transport/http';
import { parseMoneyDto, type CurrencyCode } from '../transport/apiClient';
import type {
  OcrArtifactRef,
  OcrDocumentEvent,
  OcrDraftRecord,
  OcrFieldOverlay,
  OcrMatchTransportPort,
  OcrPairComparison,
  OcrTransportError,
} from './ocrMatchReview';

export const OCR_INTAKE_PATH = '/api/v1/docs/ocr/intake';
export const OCR_DRAFTS_PATH = '/api/v1/docs/ocr/drafts';
export const OCR_ATTEMPTS_PATH = '/api/v1/docs/ocr/attempts';
export const OCR_PAIRS_RESOLVE_PATH = '/api/v1/docs/ocr/pairs/resolve';
export const OCR_PAIRS_RESOLUTION_PATH = '/api/v1/docs/ocr/pairs/resolution';
export const PRIMARY_DOCS_PATH = '/api/v1/docs/primary';
export const OCR_API_VERSION = '2026-10-01';

export interface HttpOcrMatchTransportOptions {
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

function mapProblem(status: number, raw: unknown, requestId: string): OcrTransportError {
  const rec = asRecord(raw);
  const code = readString(rec, 'code') || (status === 403 ? 'aifina.auth.permission_revoked' : status === 404 ? 'aifina.resource.not_found' : status === 409 ? 'aifina.ocr.revision_conflict' : 'aifina.http.error');
  const message = readString(rec, 'detail', 'title', 'message') || `HTTP ${status}`;
  const currentVersion = readString(rec, 'currentVersion', 'lastConfirmedRevision');
  const currentFieldValueMinor = readString(rec, 'currentFieldValueMinor');
  return {
    status,
    code,
    message,
    ...(currentVersion ? { currentVersion } : {}),
    ...(currentFieldValueMinor ? { currentFieldValueMinor } : {}),
    ...(requestId ? { requestId } : {}),
    retryable: status === 0 || status === 408 || status === 429 || status >= 500,
  };
}

function parseFieldOverlays(raw: unknown, fallbackBlob: string): Readonly<Record<string, OcrFieldOverlay>> {
  const src = asRecord(raw);
  const out: Record<string, OcrFieldOverlay> = {};
  for (const [k, val] of Object.entries(src)) {
    const rec = asRecord(val);
    out[k] = {
      fieldName: readString(rec, 'fieldName') || k,
      page: readInt(rec, 'page') || 1,
      sourceBlobRef: readString(rec, 'sourceBlobRef') || fallbackBlob,
      proposedValue: readString(rec, 'proposedValue'),
      confirmedValue: readString(rec, 'confirmedValue'),
      currency: (readString(rec, 'currency') || 'RUB') as CurrencyCode,
      authorId: readString(rec, 'authorId'),
      confirmedRevision: readInt(rec, 'confirmedRevision'),
      confirmedAtSecs: readInt(rec, 'confirmedAt', 'confirmedAtSecs'),
    };
  }
  return out;
}

function parseArtifacts(raw: unknown, blobRef: string, filename: string): readonly OcrArtifactRef[] {
  if (Array.isArray(raw) && raw.length > 0) {
    return raw.map((item, idx) => {
      const rec = asRecord(item);
      const kindRaw = readString(rec, 'kind');
      const kind =
        kindRaw === 'edo_original' || kindRaw === 'printed_view' ? kindRaw : 'scan';
      return {
        artifactId: readString(rec, 'artifactId') || `art-${idx + 1}`,
        kind,
        sourceBlobRef: readString(rec, 'sourceBlobRef') || blobRef,
        filename: readString(rec, 'filename') || filename,
        previewLabel: readString(rec, 'previewLabel') || kind,
        viewable: rec['viewable'] !== false,
      };
    });
  }
  if (!blobRef) return [];
  return [
    {
      artifactId: 'scan-1',
      kind: 'scan',
      sourceBlobRef: blobRef,
      filename: filename || 'source',
      previewLabel: 'Скан',
      viewable: true,
    },
  ];
}

function parseEvents(raw: unknown): readonly OcrDocumentEvent[] {
  if (!Array.isArray(raw)) return [];
  return raw.map((item, idx) => {
    const rec = asRecord(item);
    return {
      eventId: readString(rec, 'eventId', 'auditId') || `ev-${idx + 1}`,
      eventKind: readString(rec, 'eventKind', 'action') || 'ocr_event',
      source: readString(rec, 'source').toLowerCase() === 'edo' ? 'edo' : 'scan',
      recordedAtSecs: readInt(rec, 'recordedAtSecs', 'recordedAt'),
      idempotentReplay: Boolean(rec['idempotentReplay'] ?? rec['replayed']),
    };
  });
}

function parsePair(raw: unknown): OcrPairComparison | null {
  if (!raw || typeof raw !== 'object') return null;
  const rec = asRecord(raw);
  const existingDocId = readString(rec, 'existingDocId', 'existingDocumentId');
  const candidateDocId = readString(rec, 'candidateDocId', 'candidateDocumentId');
  if (!existingDocId || !candidateDocId) return null;
  const existingTotalRec = asRecord(rec['existingTotal']);
  const candidateTotalRec = asRecord(rec['candidateTotal']);
  const dedupRaw = readString(rec, 'dedupAction');
  const dedupAction: OcrPairComparison['dedupAction'] =
    dedupRaw === 'attach_edo_original_to_existing_record' || dedupRaw === 'distinct'
      ? dedupRaw
      : 'possible_duplicate_hard_block';
  return {
    pairId: readString(rec, 'pairId', 'pairKey') || `${existingDocId}:${candidateDocId}`,
    existingDocId,
    existingRevision: readInt(rec, 'existingRevision'),
    existingSource: readString(rec, 'existingSource').toLowerCase() === 'edo' ? 'edo' : 'scan',
    existingTotal: parseMoneyDto({
      minor: readString(existingTotalRec, 'minor') || '0',
      currency: readString(existingTotalRec, 'currency') || 'RUB',
    }),
    existingNumber: readString(rec, 'existingNumber'),
    candidateDocId,
    candidateRevision: readInt(rec, 'candidateRevision'),
    candidateSource: readString(rec, 'candidateSource').toLowerCase() === 'edo' ? 'edo' : 'scan',
    candidateTotal: parseMoneyDto({
      minor: readString(candidateTotalRec, 'minor') || '0',
      currency: readString(candidateTotalRec, 'currency') || 'RUB',
    }),
    candidateNumber: readString(rec, 'candidateNumber'),
    dedupAction,
    blockReason: readString(rec, 'blockReason') || null,
    lineCount: readInt(rec, 'lineCount') || 1,
    resolvedBasisDocId: readString(rec, 'resolvedBasisDocId', 'chosenDocId') || null,
    resolvedReason: readString(rec, 'resolvedReason', 'justification') || null,
    resolvedBy: readString(rec, 'resolvedBy', 'actorId') || null,
    resolvedAtSecs: readInt(rec, 'resolvedAtSecs', 'resolvedAt') || null,
    groupCount: readInt(rec, 'groupCount') || 1,
  };
}

function parseDraftSnapshot(raw: unknown, fallbackOrgId: string, fallbackDraftId = ''): OcrDraftRecord {
  const rec = unwrapData(raw);
  const draftId = readString(rec, 'draftId', 'documentId', 'docId', 'id') || fallbackDraftId;
  const sourceBlobRef = readString(rec, 'sourceBlobRef', 'blobRef');
  const filename = readString(rec, 'filename', 'fileName') || draftId || 'source';
  const revision = readInt(rec, 'revision');
  const lastConfirmedRevision = readInt(rec, 'lastConfirmedRevision');
  const verifiedFields = parseFieldOverlays(rec['verifiedFields'], sourceBlobRef);
  return {
    orgId: readString(rec, 'orgId') || fallbackOrgId,
    draftId,
    sourceBlobRef,
    contentDigestSha256: readString(rec, 'contentDigestSha256', 'factsHash'),
    filename,
    sourceKind: readString(rec, 'sourceKind') === 'photo' ? 'photo' : 'pdf',
    revision,
    lastConfirmedRevision,
    factsHash: readString(rec, 'factsHash'),
    posted: Boolean(rec['posted']),
    postingGroupCount: readInt(rec, 'postingGroupCount'),
    ocrHistoryCount: readInt(rec, 'ocrHistoryLen', 'ocrHistoryCount'),
    latestOcrProposedMinor: readString(rec, 'latestOcrProposedMinor') || '0',
    verifiedFields,
    artifacts: parseArtifacts(rec['artifacts'], sourceBlobRef, filename),
    events: parseEvents(rec['events']),
    pendingPair: parsePair(rec['pendingPair']),
    lastConfirmedVersion:
      readString(rec, 'lastConfirmedVersion') || `r${lastConfirmedRevision || revision}`,
    thumbnailUrl: readString(rec, 'thumbnailUrl') || null,
    permissionVersion: readString(rec, 'permissionVersion'),
    manualDocPath: readString(rec, 'manualDocPath') || (draftId ? `/docs/primary/${draftId}` : ''),
  };
}

/** Live HTTP adapter implementing `OcrMatchTransportPort` over `aifina-api` primary_docs routes. */
export function httpOcrMatchTransport(
  opts: HttpOcrMatchTransportOptions = {},
): OcrMatchTransportPort {
  const baseUrl = (opts.baseUrl ?? '').replace(/\/+$/, '');
  const clientVersion = opts.clientVersion ?? '1.0';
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
      'AiFina-Version': OCR_API_VERSION,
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
    async intakeFile(req, signal) {
      const res = await requestJson('POST', OCR_INTAKE_PATH, {
        body: {
          blobRef: req.sourceBlobRef,
        },
        idempotencyKey: req.attemptKey,
        signal,
      });
      return parseDraftSnapshot(res, req.orgId);
    },

    async loadDraft(input, signal) {
      const res = await requestJson(
        'GET',
        `${OCR_DRAFTS_PATH}/${encodeURIComponent(input.draftId)}/verified`,
        { signal },
      );
      return parseDraftSnapshot(res, input.orgId, input.draftId);
    },

    async saveField(req, signal) {
      const current = await requestJson(
        'GET',
        `${OCR_DRAFTS_PATH}/${encodeURIComponent(req.draftId)}/verified`,
        { signal },
      );
      const snap = parseDraftSnapshot(current, req.orgId, req.draftId);
      const overlay = snap.verifiedFields[req.fieldName];
      const res = await requestJson(
        'POST',
        `${OCR_DRAFTS_PATH}/${encodeURIComponent(req.draftId)}/confirm-field`,
        {
          body: {
            draftId: req.draftId,
            expectedRevision: req.expectedRevision,
            fieldName: req.fieldName,
            page: overlay?.page ?? 1,
            proposedValue: overlay?.proposedValue ?? snap.latestOcrProposedMinor,
            confirmedValue: req.confirmedValueMinor,
          },
          idempotencyKey: req.attemptKey,
          signal,
        },
      );
      return parseDraftSnapshot(res, req.orgId, req.draftId);
    },

    async reconcileAttempt(input, signal) {
      const attemptRaw = await requestJson(
        'GET',
        `${OCR_ATTEMPTS_PATH}/${encodeURIComponent(input.attemptKey)}?clientContractVersion=${encodeURIComponent(clientVersion)}`,
        { signal },
      );
      const attempt = unwrapData(attemptRaw);
      const draftId = readString(attempt, 'draftId', 'documentId') || input.draftId || '';
      if (!draftId) {
        return parseDraftSnapshot(attemptRaw, input.orgId);
      }
      const verifiedRaw = await requestJson(
        'GET',
        `${OCR_DRAFTS_PATH}/${encodeURIComponent(draftId)}/verified`,
        { signal },
      );
      return parseDraftSnapshot(verifiedRaw, input.orgId, draftId);
    },

    async resolvePair(req, signal) {
      await requestJson('POST', OCR_PAIRS_RESOLVE_PATH, {
        body: {
          attemptKey: req.attemptKey,
          existingDocumentId: req.existingDocId,
          expectedExistingRevision: req.expectedExistingRevision,
          existingSource: 'SCAN',
          candidateDocumentId: req.candidateDocId,
          expectedCandidateRevision: req.expectedCandidateRevision,
          candidateSource: 'EDO',
          chosenDocumentId: req.chosenDocId,
          justification: req.rationale,
        },
        idempotencyKey: req.attemptKey,
        signal,
      });
      const verifiedRaw = await requestJson(
        'GET',
        `${OCR_DRAFTS_PATH}/${encodeURIComponent(req.existingDocId)}/verified`,
        { signal },
      );
      const pairRaw = await requestJson(
        'GET',
        `${OCR_PAIRS_RESOLUTION_PATH}?existingDocumentId=${encodeURIComponent(req.existingDocId)}&candidateDocumentId=${encodeURIComponent(req.candidateDocId)}`,
        { signal },
      );
      const draft = parseDraftSnapshot(verifiedRaw, req.orgId, req.existingDocId);
      const resolvedPair = parsePair(unwrapData(pairRaw));
      return resolvedPair ? { ...draft, pendingPair: resolvedPair } : draft;
    },

    async postDocument(req, signal) {
      await requestJson('POST', `${PRIMARY_DOCS_PATH}/${encodeURIComponent(req.draftId)}/post`, {
        body: {
          docId: req.draftId,
          expectedDraftRevision: req.expectedRevision,
          resources: {},
        },
        idempotencyKey: req.attemptKey,
        signal,
      });
      const verifiedRaw = await requestJson(
        'GET',
        `${OCR_DRAFTS_PATH}/${encodeURIComponent(req.draftId)}/verified`,
        { signal },
      );
      const draft = parseDraftSnapshot(verifiedRaw, req.orgId, req.draftId);
      return { ...draft, posted: true, postingGroupCount: Math.max(1, draft.postingGroupCount) };
    },
  };
}
