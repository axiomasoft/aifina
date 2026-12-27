import { isJsonContentType, readRequestId } from '../transport/http';
import {
  TAX_EXPORT_VIEW_KEY,
  TAX_HISTORY_PATH,
  TAX_MSG_ARCHIVE_DENIED,
  TAX_MSG_BINDING_MISMATCH,
  TAX_MSG_FORBIDDEN,
  TAX_MSG_HISTORY_SIDE_EFFECT,
  TAX_MSG_INVALID_RESPONSE,
  TAX_MSG_NO_SIGNER,
  TAX_MSG_ORG_MISMATCH,
  TAX_MSG_SUBMIT_DISABLED,
  TAX_MSG_UNKNOWN_OUTCOME,
  TAX_OUTBOX_PAGE_VIEW_KEY,
  TAX_OUTBOX_VIEW_KEY,
  TAX_PREPARE_VIEW_KEY,
  TaxFilingProblem,
  isSha256Hex,
  isTaxId,
  parseOptionalMoney,
  type TaxOutboxPageResult,
  type TaxOutboxRow,
  type TaxReceiptDiscrepancy,
  type TaxReceiptHistoryItem,
  type TaxReceiptHistoryResult,
  type TaxReceiptStageEvent,
  type TaxReturnArchiveSummary,
  type TaxReturnControlIssue,
  type TaxReturnExportArtifact,
  type TaxReturnFilingPort,
  type TaxReturnPrepareContext,
  type TaxReturnReceiptLookup,
  type TaxReturnScope,
  type TaxReturnSignerPort,
  type TaxReturnSnapshotItem,
  type TaxReturnStatus,
  type TaxReturnSubmitResult,
} from './taxReturnTypes';

const DEFAULT_TIMEOUT_MS = 10_000;

export const BROWSER_UNAVAILABLE_TAX_SIGNER: TaxReturnSignerPort = {
  available: false,
  providerLabel: 'Штатное средство подписи не подключено',
  async listCertificates() {
    throw new TaxFilingProblem({
      message: TAX_MSG_NO_SIGNER,
      status: 503,
      code: 'aifina.crypto.provider_unavailable',
      retryable: false,
    });
  },
  async signDigest() {
    throw new TaxFilingProblem({
      message: TAX_MSG_NO_SIGNER,
      status: 503,
      code: 'aifina.crypto.provider_unavailable',
      retryable: false,
    });
  },
};

function str(rec: Record<string, unknown>, ...keys: readonly string[]): string {
  for (const key of keys) {
    const val = rec[key];
    if (typeof val === 'string' && val.trim()) return val.trim();
  }
  return '';
}

function asRecord(val: unknown): Record<string, unknown> | null {
  return typeof val === 'object' && val !== null && !Array.isArray(val)
    ? (val as Record<string, unknown>)
    : null;
}

function unwrapEnvelope(raw: unknown): { data: unknown; meta: Record<string, unknown> | null } {
  const rec = asRecord(raw);
  if (!rec) return { data: raw, meta: null };
  if ('data' in rec) {
    return { data: rec['data'], meta: asRecord(rec['meta']) };
  }
  return { data: raw, meta: null };
}

function parseStatus(raw: string): TaxReturnStatus {
  const upper = raw.trim().toUpperCase();
  if (upper === 'FILED_LOCKED' || upper === 'ACCEPTED' || upper === 'SENT' || upper === 'RECEIPTED' || upper === 'SUBMITTED') {
    return 'FILED_LOCKED';
  }
  if (upper === 'REJECTED') return 'REJECTED';
  if (upper === 'READY_FOR_SIGN') return 'READY_FOR_SIGN';
  return 'DRAFT';
}

function parseIssues(raw: unknown): TaxReturnControlIssue[] {
  if (!Array.isArray(raw)) return [];
  const out: TaxReturnControlIssue[] = [];
  for (const entry of raw) {
    const rec = asRecord(entry);
    if (!rec) continue;
    const msg = str(rec, 'message', 'detail');
    if (!msg) continue;
    out.push({
      code: str(rec, 'code') || 'ks_check',
      severity: str(rec, 'severity').toLowerCase() === 'warning' ? 'warning' : 'critical',
      message: msg,
      field: str(rec, 'field') || undefined,
    });
  }
  return out;
}

function parseMissingParts(raw: unknown): string[] {
  if (!Array.isArray(raw)) return [];
  return raw.filter((v): v is string => typeof v === 'string' && v.trim().length > 0);
}

function assertOrg(expectedOrg: string, payloadOrg: string, supportRef = ''): void {
  if (expectedOrg && payloadOrg && payloadOrg !== expectedOrg) {
    throw new TaxFilingProblem({
      message: TAX_MSG_ORG_MISMATCH,
      status: 403,
      code: 'aifina.authz.org_mismatch',
      supportRef,
    });
  }
}

async function readJsonResponse(
  res: Response,
  fallbackMessage: string,
): Promise<{ json: unknown; requestId: string }> {
  const requestId = readRequestId(res);
  if (!isJsonContentType(res.headers.get('content-type'))) {
    if (res.status === 401 || res.status === 403) {
      throw new TaxFilingProblem({
        message: TAX_MSG_FORBIDDEN,
        status: res.status,
        code: 'aifina.authz.access_denied',
        supportRef: requestId,
      });
    }
    throw new TaxFilingProblem({
      message: fallbackMessage,
      status: res.status || 502,
      code: 'aifina.transport.unexpected_content_type',
      retryable: res.status >= 500 || res.status === 0,
      supportRef: requestId,
    });
  }
  let json: unknown;
  try {
    json = await res.json();
  } catch {
    throw new TaxFilingProblem({
      message: TAX_MSG_INVALID_RESPONSE,
      status: res.status || 502,
      code: 'aifina.client.invalid_response',
      retryable: false,
      supportRef: requestId,
    });
  }
  if (!res.ok) {
    const rec = asRecord(json);
    const code = rec ? str(rec, 'code') : '';
    const detail = rec ? str(rec, 'detail', 'title') : '';
    const cp = rec ? asRecord(rec['controlProtocol']) : null;
    const issues = cp ? parseIssues(cp['issues'] ?? cp['violations']) : [];
    const missingParts = rec ? parseMissingParts(rec['missingParts']) : [];
    throw new TaxFilingProblem({
      message:
        res.status === 503 && code === 'aifina.tax.return_submit_disabled'
          ? TAX_MSG_SUBMIT_DISABLED
          : detail || fallbackMessage,
      status: res.status,
      code: code || (res.status === 403 ? 'aifina.authz.access_denied' : `http_${res.status}`),
      retryable: res.status === 408 || res.status === 429 || res.status >= 500,
      supportRef: requestId || (rec ? str(rec, 'correlationId') : ''),
      issues,
      missingParts,
    });
  }
  return { json, requestId };
}

function buildHeaders(scope: TaxReturnScope, extra: Record<string, string> = {}): Record<string, string> {
  return {
    Accept: 'application/json',
    'X-Aifina-Client-Version': scope.clientVersion || '1.0',
    ...(scope.orgId ? { 'X-Aifina-Org-Id': scope.orgId } : {}),
    ...extra,
  };
}

function parseExportArtifact(
  raw: unknown,
  expectedOrg: string,
  expectedReturnId: string,
  expectedSha: string,
  supportRef: string,
): TaxReturnExportArtifact {
  const { data } = unwrapEnvelope(raw);
  const rec = asRecord(data);
  if (!rec) {
    throw new TaxFilingProblem({
      message: TAX_MSG_INVALID_RESPONSE,
      status: 502,
      code: 'aifina.client.invalid_response',
      supportRef,
    });
  }
  assertOrg(expectedOrg, str(rec, 'orgId'), supportRef);
  const aggregateId = str(rec, 'aggregateId');
  const contentSha256 = str(rec, 'contentSha256');
  const formKnd = str(rec, 'formKnd');
  const formVersion = str(rec, 'formVersion');
  const xmlB64 = str(rec, 'xmlB64');
  const pdfB64 = str(rec, 'pdfB64');
  if (!aggregateId || !isSha256Hex(contentSha256) || !formKnd || !xmlB64) {
    throw new TaxFilingProblem({
      message: TAX_MSG_INVALID_RESPONSE,
      status: 502,
      code: 'aifina.client.invalid_response',
      supportRef,
    });
  }
  if (aggregateId !== expectedReturnId || (expectedSha && contentSha256 !== expectedSha)) {
    throw new TaxFilingProblem({
      message: TAX_MSG_BINDING_MISMATCH,
      status: 409,
      code: 'aifina.tax.return_binding_mismatch',
      supportRef,
    });
  }
  return {
    aggregateId,
    status: parseStatus(str(rec, 'status')),
    contentSha256,
    formKnd,
    formVersion,
    xmlB64,
    pdfB64,
    historical: rec['historical'] === true,
    signingAllowed: rec['signingAllowed'] === true,
    archiveAccess: rec['archiveAccess'] === true,
    digestToSign: str(rec, 'digestToSign'),
    authorityCode: str(rec, 'authorityCode'),
  };
}

function optInt(rec: Record<string, unknown>, key: string): number | null {
  const val = rec[key];
  return typeof val === 'number' && Number.isInteger(val) ? val : null;
}

function parseHistoryEvent(raw: unknown): TaxReceiptStageEvent | null {
  const rec = asRecord(raw);
  if (!rec) return null;
  return {
    id: str(rec, 'id'),
    messageId: str(rec, 'messageId'),
    stage: str(rec, 'stage'),
    evidenceStatus: str(rec, 'evidenceStatus'),
    schemaVersion: optInt(rec, 'schemaVersion'),
    evidenceSha256: str(rec, 'evidenceSha256'),
    evidenceRef: str(rec, 'evidenceRef'),
    sourceKind: str(rec, 'sourceKind'),
    reasonCode: str(rec, 'reasonCode'),
    occurredAtMs: optInt(rec, 'occurredAtMs'),
    recordedAtMs: optInt(rec, 'recordedAtMs'),
  };
}

function parseHistoryDiscrepancy(raw: unknown): TaxReceiptDiscrepancy | null {
  const rec = asRecord(raw);
  if (!rec) return null;
  return {
    id: str(rec, 'id'),
    discrepancyKind: str(rec, 'discrepancyKind'),
    originalAttemptKey: str(rec, 'originalAttemptKey'),
    existingTerminalStage: str(rec, 'existingTerminalStage'),
    incomingStage: str(rec, 'incomingStage'),
    messageId: str(rec, 'messageId'),
    detail: str(rec, 'detail'),
    recordedAtMs: optInt(rec, 'recordedAtMs'),
  };
}

function parseHistoryItem(raw: unknown, expectedOrg: string, supportRef: string): TaxReceiptHistoryItem | null {
  const rec = asRecord(raw);
  if (!rec) return null;
  assertOrg(expectedOrg, str(rec, 'orgId'), supportRef);
  const rawEvents = Array.isArray(rec['events']) ? rec['events'] : [];
  const rawDisc = Array.isArray(rec['discrepancies']) ? rec['discrepancies'] : [];
  const events: TaxReceiptStageEvent[] = [];
  for (const ev of rawEvents) {
    const parsed = parseHistoryEvent(ev);
    if (parsed) events.push(parsed);
  }
  const discrepancies: TaxReceiptDiscrepancy[] = [];
  for (const disc of rawDisc) {
    const parsed = parseHistoryDiscrepancy(disc);
    if (parsed) discrepancies.push(parsed);
  }
  const term = str(rec, 'confirmedTerminalStage');
  return {
    attemptKey: str(rec, 'attemptKey'),
    submissionId: str(rec, 'submissionId'),
    returnId: str(rec, 'returnId'),
    fnsAuthorityCode: str(rec, 'fnsAuthorityCode'),
    formKnd: str(rec, 'formKnd'),
    artifactSha256: str(rec, 'artifactSha256'),
    docflowId: str(rec, 'docflowId'),
    operatorName: str(rec, 'operatorName'),
    operatorDocflowId: str(rec, 'operatorDocflowId'),
    rawState: str(rec, 'rawState'),
    confirmedTerminalStage: term || null,
    evidenceStatus: str(rec, 'evidenceStatus'),
    needsReconciliation: rec['needsReconciliation'] === true,
    outboxStatus: str(rec, 'outboxStatus'),
    updatedAtMs: optInt(rec, 'updatedAtMs'),
    confirmedEventCount: optInt(rec, 'confirmedEventCount') ?? 0,
    legacyEventCount: optInt(rec, 'legacyEventCount') ?? 0,
    discrepancyCount: optInt(rec, 'discrepancyCount') ?? discrepancies.length,
    events,
    discrepancies,
  };
}

/**
 * Live HTTP adapter over real `crates/aifina-api` endpoints (`J28b`, `J29b`, `J29d`, `J30b`).
 * Zero local mock/simulation fallback.
 */
export function createHttpTaxReturnFilingPort(opts: {
  baseUrl?: string;
  fetchImpl?: typeof fetch;
  timeoutMs?: number;
} = {}): TaxReturnFilingPort {
  const base = (opts.baseUrl ?? '').replace(/\/+$/, '');
  const timeoutMs = opts.timeoutMs ?? DEFAULT_TIMEOUT_MS;
  const doFetch = opts.fetchImpl ?? fetch;
  const exportAttempts = new Map<string, { orgId: string; returnId: string; expectedSha: string }>();

  const request = (url: string, init: RequestInit): Promise<Response> => {
    const deadline = AbortSignal.timeout(timeoutMs);
    const signal = init.signal ? AbortSignal.any([init.signal, deadline]) : deadline;
    return doFetch(`${base}${url}`, { ...init, signal });
  };

  const fetchExport = async (
    scope: TaxReturnScope,
    returnId: string,
    expectedSha: string,
    signal?: AbortSignal,
  ): Promise<TaxReturnExportArtifact> => {
    const filters: Record<string, string> = { returnId };
    if (expectedSha) filters['expectedContentSha256'] = expectedSha;
    const url = `/api/v1/metadata/views/${TAX_EXPORT_VIEW_KEY}?filters=${encodeURIComponent(JSON.stringify(filters))}`;
    const res = await request(url, { method: 'GET', headers: buildHeaders(scope), ...(signal ? { signal } : {}) });
    const { json, requestId } = await readJsonResponse(res, 'Не удалось выгрузить декларацию.');
    return parseExportArtifact(json, scope.orgId, returnId, expectedSha, requestId);
  };

  return {
    async listOutbox(scope, signal) {
      const url = `/api/v1/metadata/views/${TAX_OUTBOX_VIEW_KEY}?filters=${encodeURIComponent('{}')}`;
      const res = await request(url, { method: 'GET', headers: buildHeaders(scope), ...(signal ? { signal } : {}) });
      const { json, requestId } = await readJsonResponse(res, 'Не удалось загрузить список деклараций.');
      const { data } = unwrapEnvelope(json);
      const dataRec = asRecord(data);
      if (dataRec) assertOrg(scope.orgId, str(dataRec, 'orgId'), requestId);
      if (!Array.isArray(data)) {
        throw new TaxFilingProblem({
          message: TAX_MSG_INVALID_RESPONSE,
          status: 502,
          code: 'aifina.client.invalid_response',
          supportRef: requestId,
        });
      }
      const items: TaxReturnSnapshotItem[] = [];
      for (const entry of data) {
        const rec = asRecord(entry);
        if (!rec) continue;
        const rowOrg = str(rec, 'orgId');
        assertOrg(scope.orgId, rowOrg, requestId);
        const returnId = str(rec, 'snapshot_id', 'snapshotId', 'returnId');
        if (!returnId) continue;
        const rawSha = str(rec, 'artifact_sha256', 'artifactSha256', 'contentSha256');
        const state = str(rec, 'state', 'status');
        const docflowId = str(rec, 'operator_docflow_id', 'operatorDocflowId');
        const operatorName = str(rec, 'operator_name', 'operatorName');
        const currency = str(rec, 'currency') || 'RUB';
        items.push({
          returnId,
          label: str(rec, 'label') || returnId,
          orgId: rowOrg || scope.orgId,
          formKnd: str(rec, 'formKnd'),
          formVersion: str(rec, 'formVersion'),
          reportingPeriod: str(rec, 'reportingPeriod'),
          monthSlice: str(rec, 'monthSlice') || state,
          ruleRevision: str(rec, 'ruleRevision') || operatorName,
          status: parseStatus(state),
          contentSha256: isSha256Hex(rawSha) ? rawSha : '',
          baseAmount: parseOptionalMoney(rec['baseAmount'] ?? rec['baseMinor'], currency),
          taxAmount: parseOptionalMoney(rec['taxAmount'] ?? rec['taxMinor'], currency),
          deltaAmount: parseOptionalMoney(rec['deltaAmount'] ?? rec['deltaMinor'], currency),
          receiptId: docflowId || str(rec, 'id'),
          operatorName,
          operatorDocflowId: docflowId,
          state,
          registers: [],
        });
      }
      return items;
    },

    async exportReturn({ scope, returnId, expectedContentSha256, attemptKey }, signal) {
      exportAttempts.set(attemptKey, {
        orgId: scope.orgId,
        returnId,
        expectedSha: expectedContentSha256,
      });
      return fetchExport(scope, returnId, expectedContentSha256, signal);
    },

    async reconcileExport({ scope, attemptKey }, signal) {
      const target = exportAttempts.get(attemptKey);
      if (!target || (scope.orgId && target.orgId && target.orgId !== scope.orgId)) return null;
      return fetchExport(scope, target.returnId, target.expectedSha, signal);
    },

    async inspectArchive({ scope, documentId }, signal): Promise<TaxReturnArchiveSummary> {
      const docId = documentId.trim();
      if (!docId) {
        throw new TaxFilingProblem({
          message: TAX_MSG_ARCHIVE_DENIED,
          status: 403,
          code: 'aifina.authz.access_denied',
        });
      }
      const res = await request(`/api/v1/docs/archive/${encodeURIComponent(docId)}/manifest`, {
        method: 'GET',
        headers: buildHeaders(scope),
        ...(signal ? { signal } : {}),
      });
      const { json, requestId } = await readJsonResponse(res, TAX_MSG_ARCHIVE_DENIED);
      const { data } = unwrapEnvelope(json);
      const rec = asRecord(data);
      if (!rec) {
        throw new TaxFilingProblem({
          message: TAX_MSG_INVALID_RESPONSE,
          status: 502,
          code: 'aifina.client.invalid_response',
          supportRef: requestId,
        });
      }
      assertOrg(scope.orgId, str(rec, 'orgId'), requestId);
      const originals = rec['originals'];
      const rawCount = rec['originalCount'];
      const originalCount =
        typeof rawCount === 'number' && Number.isInteger(rawCount) && rawCount >= 0
          ? rawCount
          : Array.isArray(originals)
            ? originals.length
            : 0;
      const currency = str(rec, 'currency') || 'RUB';
      return {
        archiveId: str(rec, 'manifestId', 'id') || docId,
        originalCount,
        totalAmount: parseOptionalMoney(rec['totalAmount'] ?? rec['totalMinor'], currency),
      };
    },

    async prepareForSigning({ scope, returnId, expectedContentSha256, authorityCode }, signal): Promise<TaxReturnPrepareContext> {
      const filters: Record<string, string> = { returnId };
      if (expectedContentSha256) filters['expectedContentSha256'] = expectedContentSha256;
      if (authorityCode) filters['authorityCode'] = authorityCode;
      const url = `/api/v1/metadata/views/${TAX_PREPARE_VIEW_KEY}?filters=${encodeURIComponent(JSON.stringify(filters))}`;
      const res = await request(url, { method: 'GET', headers: buildHeaders(scope), ...(signal ? { signal } : {}) });
      const { json, requestId } = await readJsonResponse(res, 'Не удалось подготовить декларацию к подписи.');
      const { data } = unwrapEnvelope(json);
      const rec = asRecord(data);
      if (!rec) {
        throw new TaxFilingProblem({
          message: TAX_MSG_INVALID_RESPONSE,
          status: 502,
          code: 'aifina.client.invalid_response',
          supportRef: requestId,
        });
      }
      assertOrg(scope.orgId, str(rec, 'orgId'), requestId);
      const aggregateId = str(rec, 'aggregateId');
      const contentSha256 = str(rec, 'contentSha256');
      const digestToSign = str(rec, 'digestToSign');
      const xmlB64 = str(rec, 'xmlB64');
      if (!aggregateId || !isSha256Hex(contentSha256) || !isSha256Hex(digestToSign) || !xmlB64) {
        throw new TaxFilingProblem({
          message: TAX_MSG_INVALID_RESPONSE,
          status: 502,
          code: 'aifina.client.invalid_response',
          supportRef: requestId,
        });
      }
      if (aggregateId !== returnId || (expectedContentSha256 && contentSha256 !== expectedContentSha256)) {
        throw new TaxFilingProblem({
          message: TAX_MSG_BINDING_MISMATCH,
          status: 409,
          code: 'aifina.tax.return_binding_mismatch',
          supportRef: requestId,
        });
      }
      return {
        aggregateId,
        status: parseStatus(str(rec, 'status')),
        contentSha256,
        formKnd: str(rec, 'formKnd'),
        formVersion: str(rec, 'formVersion'),
        xmlB64,
        digestToSign,
        authorityCode: str(rec, 'authorityCode') || authorityCode || '',
        amount: parseOptionalMoney(rec['taxAmount'] ?? rec['amount'], str(rec, 'currency') || 'RUB'),
        periodLabel: str(rec, 'periodLabel', 'reportingPeriod'),
        mandate: null,
        confirmationExpiresAtMs: null,
      };
    },

    async submitSignedReturn(
      { scope, returnId, submissionId, attemptKey, authorityCode, signatureB64, humanProofToken, mchd },
      signal,
    ): Promise<TaxReturnSubmitResult> {
      if (!isTaxId(returnId) || !isTaxId(submissionId)) {
        throw new TaxFilingProblem({
          message: 'Идентификаторы returnId и submissionId должны быть валидными TaxId (tax_ + 26 символов Crockford Base32).',
          status: 422,
          code: 'aifina.validation.invalid_payload',
        });
      }
      const payload: Record<string, unknown> = {
        returnId,
        submissionId,
        authorityCode,
        signatureB64,
      };
      if (mchd) {
        payload['mchd'] = {
          formatVersion: mchd.formatVersion,
          mchdGuid: mchd.mchdGuid,
          xmlB64: mchd.xmlB64,
          signatureB64: mchd.signatureB64,
        };
      }
      const res = await request(`/api/v1/tax/returns/${encodeURIComponent(returnId)}/submit`, {
        method: 'POST',
        headers: buildHeaders(scope, {
          'Content-Type': 'application/json',
          'Idempotency-Key': attemptKey,
          'X-Human-Actor-Proof': humanProofToken,
        }),
        body: JSON.stringify(payload),
        ...(signal ? { signal } : {}),
      });
      const { json, requestId } = await readJsonResponse(res, TAX_MSG_UNKNOWN_OUTCOME);
      const { data, meta } = unwrapEnvelope(json);
      const rec = asRecord(data);
      if (!rec) {
        throw new TaxFilingProblem({
          message: TAX_MSG_INVALID_RESPONSE,
          status: 502,
          code: 'aifina.client.invalid_response',
          supportRef: requestId,
        });
      }
      const aggId = str(rec, 'aggregateId') || submissionId;
      const retId = str(rec, 'returnId') || returnId;
      if (retId !== returnId) {
        throw new TaxFilingProblem({
          message: TAX_MSG_BINDING_MISMATCH,
          status: 409,
          code: 'aifina.tax.return_binding_mismatch',
          supportRef: requestId,
        });
      }
      return {
        aggregateId: aggId,
        attemptKey: str(rec, 'attemptKey') || attemptKey,
        returnId: retId,
        artifactSha256: str(rec, 'artifactSha256'),
        status: 'QUEUED',
        deliveryConfirmed: false,
        operatorVerified: false,
        cmdReceiptId: (meta ? str(meta, 'cmdReceiptId', 'cmd_receipt_id') : '') || requestId,
        idempotencyReplayed: meta?.['idempotencyReplayed'] === true || meta?.['idempotency_replayed'] === true,
      };
    },

    async lookupReceiptByKey({ scope, attemptKey }, signal): Promise<TaxReturnReceiptLookup> {
      const res = await request(`/api/v1/actions/${encodeURIComponent(attemptKey)}/result`, {
        method: 'GET',
        headers: buildHeaders(scope),
        ...(signal ? { signal } : {}),
      });
      if (res.status === 404) {
        return {
          result: 'not_found',
          attemptKey,
          submissionId: '',
          returnId: '',
          deliveryConfirmed: false,
          operatorVerified: false,
          retryAllowed: false,
          cancelAllowed: false,
          receiptId: '',
          effects: 0,
          code: 'aifina.action.not_found',
        };
      }
      const { json, requestId } = await readJsonResponse(res, 'Не удалось проверить квитанцию по ключу Q2.');
      const { data } = unwrapEnvelope(json);
      const rec = asRecord(data);
      if (!rec) {
        throw new TaxFilingProblem({
          message: TAX_MSG_INVALID_RESPONSE,
          status: 502,
          code: 'aifina.client.invalid_response',
          supportRef: requestId,
        });
      }
      assertOrg(scope.orgId, str(rec, 'orgId'), requestId);
      const rawResult = str(rec, 'result');
      const result: TaxReturnReceiptLookup['result'] =
        rawResult === 'queued' || rawResult === 'accepted' || rawResult === 'rejected_no_effect'
          ? rawResult
          : 'unknown_outcome';
      const rawEffects = rec['effects'];
      return {
        result,
        attemptKey: str(rec, 'attemptKey') || attemptKey,
        submissionId: str(rec, 'submissionId', 'objectId'),
        returnId: str(rec, 'returnId'),
        deliveryConfirmed: rec['deliveryConfirmed'] === true,
        operatorVerified: rec['operatorVerified'] === true,
        retryAllowed: rec['retryAllowed'] === true,
        cancelAllowed: rec['cancelAllowed'] === true,
        receiptId: str(rec, 'receiptId'),
        effects: typeof rawEffects === 'number' && Number.isInteger(rawEffects) ? rawEffects : 0,
        code: str(rec, 'code'),
      };
    },

    async lookupHistory({ scope, attemptKey, submissionId, returnId }, signal): Promise<TaxReceiptHistoryResult> {
      const params = new URLSearchParams();
      if (attemptKey?.trim()) params.set('attemptKey', attemptKey.trim());
      if (submissionId?.trim()) params.set('submissionId', submissionId.trim());
      if (returnId?.trim()) params.set('returnId', returnId.trim());
      const qs = params.toString();
      const res = await request(`${TAX_HISTORY_PATH}${qs ? `?${qs}` : ''}`, {
        method: 'GET',
        headers: buildHeaders(scope),
        ...(signal ? { signal } : {}),
      });
      if (res.status === 404) {
        return {
          items: [],
          checkedAtMs: null,
          outboundTriggered: false,
          signingRequired: false,
        };
      }
      const { json, requestId } = await readJsonResponse(res, 'Не удалось загрузить историю квитанций.');
      const { data } = unwrapEnvelope(json);
      const rec = asRecord(data);
      if (!rec) {
        throw new TaxFilingProblem({
          message: TAX_MSG_INVALID_RESPONSE,
          status: 502,
          code: 'aifina.client.invalid_response',
          supportRef: requestId,
        });
      }
      assertOrg(scope.orgId, str(rec, 'orgId'), requestId);
      const outboundTriggered = rec['outboundTriggered'] === true;
      const signingRequired = rec['signingRequired'] === true;
      if (outboundTriggered || signingRequired) {
        throw new TaxFilingProblem({
          message: TAX_MSG_HISTORY_SIDE_EFFECT,
          status: 502,
          code: 'aifina.tks.read_side_effect',
          supportRef: requestId,
        });
      }
      const rawItems = rec['items'];
      if (!Array.isArray(rawItems)) {
        throw new TaxFilingProblem({
          message: TAX_MSG_INVALID_RESPONSE,
          status: 502,
          code: 'aifina.client.invalid_response',
          supportRef: requestId,
        });
      }
      const items: TaxReceiptHistoryItem[] = [];
      for (const entry of rawItems) {
        const parsed = parseHistoryItem(entry, scope.orgId, requestId);
        if (parsed) items.push(parsed);
      }
      return {
        items,
        checkedAtMs: optInt(rec, 'checkedAtMs'),
        outboundTriggered: false,
        signingRequired: false,
      };
    },

    async loadOutboxPage({ scope, afterId, limit = 100 }, signal): Promise<TaxOutboxPageResult> {
      const filters: Record<string, string | number> = { limit };
      if (afterId?.trim()) filters['afterId'] = afterId.trim();
      const url = `/api/v1/metadata/views/${TAX_OUTBOX_PAGE_VIEW_KEY}?filters=${encodeURIComponent(JSON.stringify(filters))}`;
      const res = await request(url, {
        method: 'GET',
        headers: buildHeaders(scope),
        ...(signal ? { signal } : {}),
      });
      const { json, requestId } = await readJsonResponse(res, 'Не удалось загрузить страницу исходящих отправок.');
      const { data } = unwrapEnvelope(json);
      const rec = asRecord(data);
      if (!rec) {
        throw new TaxFilingProblem({
          message: TAX_MSG_INVALID_RESPONSE,
          status: 502,
          code: 'aifina.client.invalid_response',
          supportRef: requestId,
        });
      }
      assertOrg(scope.orgId, str(rec, 'orgId'), requestId);
      const rawItems = rec['items'];
      if (!Array.isArray(rawItems)) {
        throw new TaxFilingProblem({
          message: TAX_MSG_INVALID_RESPONSE,
          status: 502,
          code: 'aifina.client.invalid_response',
          supportRef: requestId,
        });
      }
      const items: TaxOutboxRow[] = [];
      for (const entry of rawItems) {
        const row = asRecord(entry);
        if (!row) continue;
        assertOrg(scope.orgId, str(row, 'orgId'), requestId);
        const id = str(row, 'id');
        if (!id) continue;
        items.push({
          id,
          snapshotId: str(row, 'snapshot_id', 'snapshotId'),
          artifactSha256: str(row, 'artifact_sha256', 'artifactSha256'),
          state: str(row, 'state'),
          operatorName: str(row, 'operator_name', 'operatorName'),
          operatorDocflowId: str(row, 'operator_docflow_id', 'operatorDocflowId'),
        });
      }
      const rawCursor = rec['nextCursor'];
      const nextCursor = typeof rawCursor === 'string' && rawCursor.trim() ? rawCursor.trim() : null;
      return {
        items,
        nextCursor,
        hasMore: rec['hasMore'] === true,
        complete: rec['complete'] === true,
        requestedLimit: optInt(rec, 'requestedLimit') ?? limit,
      };
    },
  };
}
