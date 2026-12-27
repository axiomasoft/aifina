import { bff } from '../transport/bffClient';
import { canonicalBody } from '../transport/canonicalBody';
import { HttpProblem, isJsonContentType, readRequestId } from '../transport/http';
import { type CurrencyCode, type MoneyDto } from '../transport/apiClient';
import { parseWireJson } from '../money/wireMoney';
import {
  INTERACTIVE_IMPORT_VERSION,
  parseAcceptanceReceipt,
  parseBankCapabilities,
  parseBankConnections,
  parseImportAttempt,
  parseUnprocessedReport,
  unwrapEnvelope,
  type AcceptanceReceiptView,
  type AttemptLineSummary,
  type BankAccountOption,
  type BankImportCapabilities,
  type BankPeriod,
  type CoverageStatus,
  type CurrencyTotals,
  type ImportAttemptView,
  type UnprocessedReportView,
} from './bankStatementImportParsers';

export {
  INTERACTIVE_IMPORT_VERSION,
  parseAcceptanceReceipt,
  parseBankCapabilities,
  parseBankConnections,
  parseCurrencyTotals,
  parseImportAttempt,
  parseUnprocessedReport,
  unwrapEnvelope,
  type AcceptanceReceiptView,
  type AccountAttemptResult,
  type AttemptLineSummary,
  type AttemptSourceKind,
  type AttemptState,
  type BankAccountOption,
  type BankImportCapabilities,
  type BankLineError,
  type BankPeriod,
  type CoverageStatus,
  type CurrencyTotals,
  type EntryDisposition,
  type ImportAttemptView,
  type UnprocessedLineItem,
  type UnprocessedReportView,
} from './bankStatementImportParsers';

export interface StageFilePayload {
  readonly connectionId: string;
  readonly format: 'CLIENT_BANK' | 'CAMT';
  readonly period: BankPeriod;
  readonly fileBase64: string;
  readonly intentKey: string;
  readonly contractVersion?: string;
}

export interface SyncRequestPayload {
  readonly connectionId: string;
  readonly account20: string;
  readonly period: BankPeriod;
  readonly intentKey: string;
  readonly contractVersion?: string;
}

export interface AcceptSelectionPayload {
  readonly intentKey: string;
  readonly connectionId: string;
  readonly accountId: string;
  readonly period: BankPeriod;
  readonly sourceSha256: string;
  readonly expectedPreviewVersion: number;
  readonly isPartialSource: boolean;
  readonly entries: readonly Readonly<Record<string, unknown>>[];
  readonly selectedIndices: readonly number[];
  readonly lineReasons: Readonly<Record<string, string>>;
  readonly unknownAccounts: readonly string[];
  readonly requestedCoverage: CoverageStatus;
  readonly acceptedAtMs?: number;
  readonly acceptEnabled?: boolean;
  readonly contractVersion?: string;
}

export interface BankImportRouteState {
  readonly section: string;
  readonly accountId: string;
  readonly intentKey: string;
  readonly view: 'accounts' | 'preview' | 'receipt' | 'unprocessed' | '';
}

export interface BankImportSessionStore {
  activeRole: string;
  activeAccountId: string;
  activeIntentKey: string;
  pendingUnknownOutcome: boolean;
  pendingErrorCode: string;
  pendingSupportRef: string;
  lastConfirmedVersion: string;
  selectedIndices: number[];
}

const SAFE_TOKEN_RE = /^[A-Za-z0-9._:-]{1,128}$/;

/** Sensitive or raw payload parameters strictly stripped from browser URLs. */
const FORBIDDEN_BANK_URL_PARAMS = new Set([
  'file',
  'fileBase64',
  'payload',
  'account20',
  'inn',
  'bik',
  'kpp',
  'purpose',
  'amount',
  'minor',
  'sum',
  'balance',
  'token',
]);

export function createBankImportSessionStore(
  initialRole = 'bank_treasury_operator',
): BankImportSessionStore {
  return {
    activeRole: initialRole,
    activeAccountId: '',
    activeIntentKey: '',
    pendingUnknownOutcome: false,
    pendingErrorCode: '',
    pendingSupportRef: '',
    lastConfirmedVersion: '',
    selectedIndices: [],
  };
}

function safeToken(raw: string | null): string {
  const trimmed = (raw ?? '').trim();
  return SAFE_TOKEN_RE.test(trimmed) ? trimmed : '';
}

export function readBankImportRoute(
  search = typeof window !== 'undefined' ? window.location.search : '',
): BankImportRouteState {
  const params = new URLSearchParams(search);
  const rawView = (params.get('bankView') ?? '').trim();
  const view: BankImportRouteState['view'] =
    rawView === 'accounts' ||
    rawView === 'preview' ||
    rawView === 'receipt' ||
    rawView === 'unprocessed'
      ? rawView
      : '';
  return {
    section: safeToken(params.get('section')),
    accountId: safeToken(params.get('accountId')),
    intentKey: safeToken(params.get('intentKey')),
    view,
  };
}

/**
 * Persists only safe navigation identifiers in the URL. Actively removes files,
 * 20-digit account numbers, tax IDs, and monetary amounts from query parameters.
 */
export function writeBankImportRoute(
  next: Partial<BankImportRouteState>,
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  let changed = false;

  for (const key of FORBIDDEN_BANK_URL_PARAMS) {
    if (url.searchParams.has(key)) {
      url.searchParams.delete(key);
      changed = true;
    }
  }

  const sync = (param: string, raw: string | undefined) => {
    const clean = raw && SAFE_TOKEN_RE.test(raw) ? raw : '';
    const prev = url.searchParams.get(param) ?? '';
    if (clean !== prev) {
      if (clean) url.searchParams.set(param, clean);
      else url.searchParams.delete(param);
      changed = true;
    }
  };

  if ('section' in next) sync('section', next.section);
  if ('accountId' in next) sync('accountId', next.accountId);
  if ('intentKey' in next) sync('intentKey', next.intentKey);
  if ('view' in next) sync('bankView', next.view);

  if (changed) {
    const target = `${url.pathname}${url.search}${url.hash}`;
    const state = {
      ...(typeof window.history.state === 'object' && window.history.state !== null
        ? (window.history.state as Record<string, unknown>)
        : {}),
      afBankAccountId: url.searchParams.get('accountId') ?? '',
      afBankIntentKey: url.searchParams.get('intentKey') ?? '',
      afBankView: url.searchParams.get('bankView') ?? '',
    };
    if (mode === 'push') window.history.pushState(state, '', target);
    else window.history.replaceState(state, '', target);
  }
}

export function countDispositions(items: readonly AttemptLineSummary[]): {
  added: number;
  duplicate: number;
  pending: number;
  rejected: number;
} {
  let added = 0;
  let duplicate = 0;
  let pending = 0;
  let rejected = 0;
  for (const item of items) {
    if (item.disposition === 'NEW') added++;
    else if (item.disposition === 'DUPLICATE') duplicate++;
    else if (item.disposition === 'PENDING_REVIEW') pending++;
    else if (item.disposition === 'REJECTED') rejected++;
  }
  return { added, duplicate, pending, rejected };
}

export function sumCurrencyTotalsMinor(totals: CurrencyTotals, currency: CurrencyCode): {
  newNet: MoneyDto;
  duplicateNet: MoneyDto;
} {
  const newNetMinor = BigInt(totals.newInflow.minor) - BigInt(totals.newOutflow.minor);
  const dupNetMinor = BigInt(totals.duplicateInflow.minor) - BigInt(totals.duplicateOutflow.minor);
  return {
    newNet: { minor: newNetMinor.toString() as MoneyDto['minor'], currency },
    duplicateNet: { minor: dupNetMinor.toString() as MoneyDto['minor'], currency },
  };
}

/** Builds an exact `AcceptSelectionRequest` payload matching `accept.rs` from a preview. */
export function buildAcceptSelectionPayload(
  attempt: ImportAttemptView,
  selectedIndices: readonly number[],
  opts: {
    accountId?: string;
    connectionId?: string;
    acceptedAtMs?: number;
  } = {},
): AcceptSelectionPayload {
  const known = attempt.accounts.filter(a => !a.unknownAccount);
  const target =
    (opts.accountId ? known.find(a => a.accountId === opts.accountId) : undefined) ?? known[0];
  if (!target || !target.accountId) {
    throw HttpProblem.unexpectedContentType(422, 'missing-target-account');
  }
  const connectionId = (opts.connectionId ?? attempt.connectionId ?? '').trim();
  const sourceSha256 = (attempt.sourceSha256 ?? '').trim();
  const sortedLines = [...target.items].sort((a, b) => a.lineIndex - b.lineIndex);
  const entries = sortedLines
    .map(l => l.rawEntry)
    .filter((e): e is Readonly<Record<string, unknown>> => e !== null && e !== undefined);
  const lineReasons: Record<string, string> = {};
  for (const line of sortedLines) {
    if (line.rawEntry && line.reasonCode) {
      lineReasons[String(line.lineIndex)] =
        line.disposition === 'REJECTED' && !line.reasonCode.startsWith('REJECTED:')
          ? `REJECTED:${line.reasonCode}`
          : line.reasonCode;
    }
  }
  const unknownAccounts = attempt.accounts
    .filter(a => a.unknownAccount && a.account20)
    .map(a => a.account20);

  return {
    intentKey: attempt.intentKey,
    connectionId,
    accountId: target.accountId,
    period: attempt.period,
    sourceSha256,
    expectedPreviewVersion: attempt.previewVersion,
    isPartialSource: attempt.isPartialSource === true || target.coverage === 'PARTIAL',
    entries,
    selectedIndices: [...selectedIndices],
    lineReasons,
    unknownAccounts,
    requestedCoverage: target.coverage,
    acceptedAtMs: opts.acceptedAtMs ?? Date.now(),
    acceptEnabled: true,
    contractVersion: INTERACTIVE_IMPORT_VERSION,
  };
}

export interface BankStatementRequestOptions {
  readonly signal?: AbortSignal;
  readonly orgId?: string;
}

export interface BankStatementImportClient {
  capabilities(opts?: BankStatementRequestOptions): Promise<BankImportCapabilities>;
  listConnections?(opts?: BankStatementRequestOptions): Promise<readonly BankAccountOption[]>;
  stageFile(
    payload: StageFilePayload,
    idempotencyKey: string,
    opts?: BankStatementRequestOptions,
  ): Promise<ImportAttemptView>;
  requestSync(
    payload: SyncRequestPayload,
    idempotencyKey: string,
    opts?: BankStatementRequestOptions,
  ): Promise<{ status: 'QUEUED'; intentKey: string }>;
  acceptSelection(
    payload: AcceptSelectionPayload,
    idempotencyKey: string,
    opts?: BankStatementRequestOptions,
  ): Promise<AcceptanceReceiptView>;
  lookupByIntent(
    intentKey: string,
    opts?: BankStatementRequestOptions,
  ): Promise<ImportAttemptView | null>;
  readReceipt(
    intentKey: string,
    opts?: BankStatementRequestOptions,
  ): Promise<AcceptanceReceiptView | null>;
  readUnprocessed(
    intentKey: string,
    opts?: BankStatementRequestOptions,
  ): Promise<UnprocessedReportView>;
}

async function v2Request<T>(
  path: string,
  opts: {
    method?: 'GET' | 'POST';
    body?: object;
    idempotencyKey?: string;
    signal?: AbortSignal;
    orgId?: string;
  } = {},
): Promise<T> {
  const headers: Record<string, string> = { 'AiFina-Version': '2026-10-01' };
  if (opts.idempotencyKey) headers['Idempotency-Key'] = opts.idempotencyKey;
  if (opts.orgId) headers['X-Aifina-Org-Id'] = opts.orgId;
  const init: RequestInit = {
    method: opts.method ?? 'GET',
    headers,
    credentials: 'same-origin',
  };
  if (opts.signal) init.signal = opts.signal;
  if (opts.body) {
    headers['Content-Type'] = 'application/json';
    init.body = canonicalBody(opts.body);
  }
  const response = await bff.request(path, init);
  if (!isJsonContentType(response.headers.get('content-type'))) {
    throw HttpProblem.unexpectedContentType(response.status, readRequestId(response));
  }
  return parseWireJson(await response.text()) as T;
}

/**
 * Live HTTP adapter matching `crates/aifina-api/src/routes/bank_statements/attempts.rs`.
 * Always sends `contractVersion: "2"`, never duplicates path IDs in request bodies,
 * unwraps `{ data: ... }` API envelopes, and never falls back to `/api/v1/bank/statements/import-file`.
 */
export const httpBankStatementImportClient: BankStatementImportClient = {
  async capabilities(opts = {}) {
    const raw = await v2Request<unknown>('/api/v2/bank/statements/capabilities', {
      ...(opts.signal ? { signal: opts.signal } : {}),
      ...(opts.orgId ? { orgId: opts.orgId } : {}),
    });
    return parseBankCapabilities(raw);
  },
  async listConnections(opts = {}) {
    const raw = await v2Request<unknown>('/api/v1/bank/connections', {
      ...(opts.signal ? { signal: opts.signal } : {}),
      ...(opts.orgId ? { orgId: opts.orgId } : {}),
    });
    return parseBankConnections(raw);
  },
  async stageFile(payload, idempotencyKey, opts = {}) {
    const raw = await v2Request<unknown>('/api/v2/bank/statements/attempts/stage-file', {
      method: 'POST',
      body: {
        connectionId: payload.connectionId,
        format: payload.format,
        period: payload.period,
        fileBase64: payload.fileBase64,
        intentKey: payload.intentKey,
        contractVersion: payload.contractVersion ?? INTERACTIVE_IMPORT_VERSION,
      },
      idempotencyKey,
      ...(opts.signal ? { signal: opts.signal } : {}),
      ...(opts.orgId ? { orgId: opts.orgId } : {}),
    });
    const parsed = parseImportAttempt(raw, payload.intentKey);
    if (!parsed) {
      throw HttpProblem.unexpectedContentType(502, 'empty-stage-attempt');
    }
    const needsHydration =
      !parsed.sourceSha256 ||
      !parsed.connectionId ||
      parsed.accounts.some(
        a => !a.unknownAccount && a.items.some(l => l.disposition === 'NEW' && !l.rawEntry),
      );
    if (needsHydration) {
      try {
        const hydrated = await this.lookupByIntent(payload.intentKey, opts);
        if (hydrated) return hydrated;
      } catch {
        // Fall back to parsed stage response when lookup hydration is unavailable.
      }
      return {
        ...parsed,
        connectionId: parsed.connectionId ?? payload.connectionId,
      };
    }
    return parsed;
  },
  async requestSync(payload, idempotencyKey, opts = {}) {
    // Do NOT include `connectionId` in body: `attempts.rs` binds it from path and rejects duplicates with 422.
    const raw = await v2Request<unknown>(
      `/api/v2/bank/connections/${encodeURIComponent(payload.connectionId)}/statements/attempts/sync`,
      {
        method: 'POST',
        body: {
          account20: payload.account20,
          period: payload.period,
          contractVersion: payload.contractVersion ?? INTERACTIVE_IMPORT_VERSION,
        },
        idempotencyKey,
        ...(opts.signal ? { signal: opts.signal } : {}),
        ...(opts.orgId ? { orgId: opts.orgId } : {}),
      },
    );
    const unwrapped = unwrapEnvelope(raw);
    const status =
      unwrapped && typeof unwrapped === 'object' && (unwrapped as Record<string, unknown>)['status'] === 'QUEUED'
        ? 'QUEUED'
        : 'QUEUED';
    return {
      status,
      intentKey: payload.intentKey,
    };
  },
  async acceptSelection(payload, idempotencyKey, opts = {}) {
    // Do NOT include `intentKey` in body: `attempts.rs` rejects duplicate path+body IDs with HTTP 422.
    const body: Record<string, unknown> = {
      connectionId: payload.connectionId,
      accountId: payload.accountId,
      period: payload.period,
      sourceSha256: payload.sourceSha256,
      expectedPreviewVersion: payload.expectedPreviewVersion,
      isPartialSource: payload.isPartialSource,
      entries: payload.entries,
      selectedIndices: payload.selectedIndices,
      lineReasons: payload.lineReasons,
      unknownAccounts: payload.unknownAccounts,
      requestedCoverage: payload.requestedCoverage,
      acceptedAtMs: payload.acceptedAtMs ?? Date.now(),
      acceptEnabled: payload.acceptEnabled ?? true,
      contractVersion: payload.contractVersion ?? INTERACTIVE_IMPORT_VERSION,
    };
    const raw = await v2Request<unknown>(
      `/api/v2/bank/statements/attempts/${encodeURIComponent(payload.intentKey)}/accept`,
      {
        method: 'POST',
        body,
        idempotencyKey,
        ...(opts.signal ? { signal: opts.signal } : {}),
        ...(opts.orgId ? { orgId: opts.orgId } : {}),
      },
    );
    const receipt = parseAcceptanceReceipt(raw);
    if (!receipt) {
      throw HttpProblem.unexpectedContentType(502, 'empty-accept-receipt');
    }
    return receipt;
  },
  async lookupByIntent(intentKey, opts = {}) {
    const raw = await v2Request<unknown>(
      `/api/v2/bank/statements/attempts/by-intent/${encodeURIComponent(intentKey)}?contractVersion=${INTERACTIVE_IMPORT_VERSION}`,
      {
        ...(opts.signal ? { signal: opts.signal } : {}),
        ...(opts.orgId ? { orgId: opts.orgId } : {}),
      },
    );
    return parseImportAttempt(raw, intentKey);
  },
  async readReceipt(intentKey, opts = {}) {
    const raw = await v2Request<unknown>(
      `/api/v2/bank/statements/attempts/${encodeURIComponent(intentKey)}/receipt?contractVersion=${INTERACTIVE_IMPORT_VERSION}`,
      {
        ...(opts.signal ? { signal: opts.signal } : {}),
        ...(opts.orgId ? { orgId: opts.orgId } : {}),
      },
    );
    return parseAcceptanceReceipt(raw);
  },
  async readUnprocessed(intentKey, opts = {}) {
    const raw = await v2Request<unknown>(
      `/api/v2/bank/statements/attempts/${encodeURIComponent(intentKey)}/unprocessed?contractVersion=${INTERACTIVE_IMPORT_VERSION}`,
      {
        ...(opts.signal ? { signal: opts.signal } : {}),
        ...(opts.orgId ? { orgId: opts.orgId } : {}),
      },
    );
    return parseUnprocessedReport(raw, intentKey);
  },
};
