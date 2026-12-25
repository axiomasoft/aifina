import { bff } from '../transport/bffClient';
import { canonicalBody } from '../transport/canonicalBody';
import { HttpProblem, isJsonContentType, readRequestId } from '../transport/http';
import { parseMoneyDto, type CurrencyCode, type MoneyDto } from '../transport/apiClient';
import { parseWireJson } from '../money/wireMoney';

export const INTERACTIVE_IMPORT_VERSION = '2' as const;

export type AttemptState =
  | 'QUEUED'
  | 'PARSED'
  | 'REVIEWED'
  | 'ACCEPTED'
  | 'CANCELLED'
  | 'REJECTED';

export type AttemptSourceKind = 'FILE' | 'API_POLL';

export type EntryDisposition = 'NEW' | 'DUPLICATE' | 'PENDING_REVIEW' | 'REJECTED';

export type CoverageStatus =
  | 'ZERO_LENGTH'
  | 'CONFIRMED_EMPTY_DAY'
  | 'MISSING_EVIDENCE'
  | 'PARTIAL'
  | 'COMPLETE';

export interface BankPeriod {
  readonly start: string;
  readonly end: string;
}

export interface CurrencyTotals {
  readonly newInflow: MoneyDto;
  readonly newOutflow: MoneyDto;
  readonly duplicateInflow: MoneyDto;
  readonly duplicateOutflow: MoneyDto;
}

export interface AttemptLineSummary {
  readonly lineIndex: number;
  readonly disposition: EntryDisposition;
  readonly selected: boolean;
  readonly reasonCode?: string | null;
  readonly statementTxId?: string | null;
  readonly remediationAction?: string | null;
}

export interface AccountAttemptResult {
  readonly accountId?: string | null;
  readonly account20: string;
  readonly unknownAccount: boolean;
  readonly coverage: CoverageStatus;
  readonly totalsByCurrency: Readonly<Record<string, CurrencyTotals>>;
  readonly items: readonly AttemptLineSummary[];
  readonly receiptId?: string | null;
  readonly openingBalance?: MoneyDto | null;
  readonly closingBalance?: MoneyDto | null;
  readonly previousDate?: string | null;
}

export interface ImportAttemptView {
  readonly contractVersion: string;
  readonly attemptId: string;
  readonly intentKey: string;
  readonly previewVersion: number;
  readonly state: AttemptState;
  readonly sourceKind: AttemptSourceKind;
  readonly period: BankPeriod;
  readonly accounts: readonly AccountAttemptResult[];
  readonly legacyFallbackUsed: boolean;
  readonly lastConfirmedVersion?: number | null;
  readonly supportRef?: string | null;
}

export interface AcceptanceReceiptView {
  readonly contractVersion: string;
  readonly receiptId: string;
  readonly importId?: string | null;
  readonly intentKey: string;
  readonly accountId: string;
  readonly previewVersion: number;
  readonly lastConfirmedVersion: number;
  readonly addedCount: number;
  readonly duplicateCount: number;
  readonly pendingCount: number;
  readonly rejectedCount: number;
  readonly addedIds: readonly string[];
  readonly duplicateIds: readonly string[];
  readonly documentLinks: Readonly<Record<string, string>>;
  readonly unknownAccounts: readonly string[];
  readonly coverageOpen: boolean;
  readonly replayed: boolean;
}

export interface UnprocessedLineItem {
  readonly lineIndex: number;
  readonly disposition: EntryDisposition;
  readonly reasonCode: string;
  readonly remediationAction: string;
}

export interface UnprocessedReportView {
  readonly intentKey: string;
  readonly accountId?: string | null;
  readonly previewVersion: number;
  readonly items: readonly UnprocessedLineItem[];
  readonly coverageOpen: boolean;
}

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
  readonly selectedIndices: readonly number[];
  readonly requestedCoverage: CoverageStatus;
  readonly contractVersion?: string;
}

export interface BankImportCapabilities {
  readonly contractVersion: string;
  readonly announcedVersions: readonly string[];
  readonly lastConfirmedVersion?: string | null;
  readonly bankWorkerAvailable: boolean;
  readonly fallbackToLegacy: boolean;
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

export function createBankImportSessionStore(initialRole = 'bank_treasury_operator'): BankImportSessionStore {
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

export function readBankImportRoute(
  search = typeof window !== 'undefined' ? window.location.search : '',
): BankImportRouteState {
  const params = new URLSearchParams(search);
  const rawSection = (params.get('section') ?? '').trim();
  const rawAccount = (params.get('accountId') ?? '').trim();
  const rawIntent = (params.get('intentKey') ?? '').trim();
  const rawView = (params.get('bankView') ?? '').trim();
  const view: BankImportRouteState['view'] =
    rawView === 'accounts' || rawView === 'preview' || rawView === 'receipt' || rawView === 'unprocessed'
      ? rawView
      : '';
  return {
    section: SAFE_TOKEN_RE.test(rawSection) ? rawSection : '',
    accountId: SAFE_TOKEN_RE.test(rawAccount) ? rawAccount : '',
    intentKey: SAFE_TOKEN_RE.test(rawIntent) ? rawIntent : '',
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

function parseCurrencyTotals(raw: unknown): CurrencyTotals {
  const rec = (raw && typeof raw === 'object' ? raw : {}) as Record<string, unknown>;
  return {
    newInflow: parseMoneyDto(rec['newInflow']),
    newOutflow: parseMoneyDto(rec['newOutflow']),
    duplicateInflow: parseMoneyDto(rec['duplicateInflow']),
    duplicateOutflow: parseMoneyDto(rec['duplicateOutflow']),
  };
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

export function parseImportAttempt(raw: unknown): ImportAttemptView {
  const env = (raw && typeof raw === 'object' ? raw : {}) as Record<string, unknown>;
  const rec = env['data'] && typeof env['data'] === 'object' ? (env['data'] as Record<string, unknown>) : env;
  const periodRec = (rec['period'] && typeof rec['period'] === 'object' ? rec['period'] : {}) as Record<string, unknown>;
  const rawAccounts = Array.isArray(rec['accounts']) ? rec['accounts'] : [];
  const accounts: AccountAttemptResult[] = rawAccounts
    .filter((item): item is Record<string, unknown> => Boolean(item) && typeof item === 'object')
    .map(acc => {
      const totalsRaw = (acc['totalsByCurrency'] && typeof acc['totalsByCurrency'] === 'object'
        ? acc['totalsByCurrency']
        : {}) as Record<string, unknown>;
      const totalsByCurrency: Record<string, CurrencyTotals> = {};
      for (const [curr, val] of Object.entries(totalsRaw)) {
        totalsByCurrency[curr] = parseCurrencyTotals(val);
      }
      const itemsRaw = Array.isArray(acc['items']) ? acc['items'] : [];
      const items: AttemptLineSummary[] = itemsRaw
        .filter((it): it is Record<string, unknown> => Boolean(it) && typeof it === 'object')
        .map(it => ({
          lineIndex: typeof it['lineIndex'] === 'number' ? it['lineIndex'] : 0,
          disposition: (String(it['disposition'] ?? 'PENDING_REVIEW') as EntryDisposition),
          selected: it['selected'] === true,
          reasonCode: typeof it['reasonCode'] === 'string' ? it['reasonCode'] : null,
          statementTxId: typeof it['statementTxId'] === 'string' ? it['statementTxId'] : null,
          remediationAction: typeof it['remediationAction'] === 'string' ? it['remediationAction'] : null,
        }));
      return {
        accountId: typeof acc['accountId'] === 'string' ? acc['accountId'] : null,
        account20: String(acc['account20'] ?? ''),
        unknownAccount: acc['unknownAccount'] === true,
        coverage: String(acc['coverage'] ?? 'MISSING_EVIDENCE') as CoverageStatus,
        totalsByCurrency,
        items,
        receiptId: typeof acc['receiptId'] === 'string' ? acc['receiptId'] : null,
        openingBalance: acc['openingBalance'] ? parseMoneyDto(acc['openingBalance']) : null,
        closingBalance: acc['closingBalance'] ? parseMoneyDto(acc['closingBalance']) : null,
        previousDate: typeof acc['previousDate'] === 'string' ? acc['previousDate'] : null,
      };
    });

  return {
    contractVersion: String(rec['contractVersion'] ?? INTERACTIVE_IMPORT_VERSION),
    attemptId: String(rec['attemptId'] ?? ''),
    intentKey: String(rec['intentKey'] ?? ''),
    previewVersion: typeof rec['previewVersion'] === 'number' ? rec['previewVersion'] : 0,
    state: String(rec['state'] ?? 'QUEUED') as AttemptState,
    sourceKind: String(rec['sourceKind'] ?? 'FILE') as AttemptSourceKind,
    period: {
      start: String(periodRec['start'] ?? ''),
      end: String(periodRec['end'] ?? ''),
    },
    accounts,
    legacyFallbackUsed: rec['legacyFallbackUsed'] === true,
    lastConfirmedVersion:
      typeof rec['lastConfirmedVersion'] === 'number' ? rec['lastConfirmedVersion'] : null,
    supportRef: typeof rec['supportRef'] === 'string' ? rec['supportRef'] : null,
  };
}

export interface BankStatementImportClient {
  capabilities(signal?: AbortSignal): Promise<BankImportCapabilities>;
  stageFile(payload: StageFilePayload, idempotencyKey: string, signal?: AbortSignal): Promise<ImportAttemptView>;
  requestSync(payload: SyncRequestPayload, idempotencyKey: string, signal?: AbortSignal): Promise<{ status: 'QUEUED'; intentKey: string }>;
  acceptSelection(payload: AcceptSelectionPayload, idempotencyKey: string, signal?: AbortSignal): Promise<AcceptanceReceiptView>;
  lookupByIntent(intentKey: string, signal?: AbortSignal): Promise<ImportAttemptView>;
  readReceipt(intentKey: string, signal?: AbortSignal): Promise<AcceptanceReceiptView>;
  readUnprocessed(intentKey: string, signal?: AbortSignal): Promise<UnprocessedReportView>;
}

async function v2Request<T>(
  path: string,
  opts: { method?: 'GET' | 'POST'; body?: object; idempotencyKey?: string; signal?: AbortSignal } = {},
): Promise<T> {
  const headers: Record<string, string> = { 'AiFina-Version': '2026-10-01' };
  if (opts.idempotencyKey) headers['Idempotency-Key'] = opts.idempotencyKey;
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
 * Always sends `contractVersion: "2"` and never falls back to `/api/v1/bank/statements/import-file`.
 */
export const httpBankStatementImportClient: BankStatementImportClient = {
  async capabilities(signal) {
    return v2Request<BankImportCapabilities>('/api/v2/bank/statements/capabilities', {
      ...(signal ? { signal } : {}),
    });
  },
  async stageFile(payload, idempotencyKey, signal) {
    const raw = await v2Request<unknown>('/api/v2/bank/statements/attempts/stage-file', {
      method: 'POST',
      body: {
        ...payload,
        contractVersion: payload.contractVersion ?? INTERACTIVE_IMPORT_VERSION,
      },
      idempotencyKey,
      ...(signal ? { signal } : {}),
    });
    return parseImportAttempt(raw);
  },
  async requestSync(payload, idempotencyKey, signal) {
    const raw = await v2Request<{ status?: string; intentKey?: string }>(
      `/api/v2/bank/connections/${encodeURIComponent(payload.connectionId)}/statements/attempts/sync`,
      {
        method: 'POST',
        body: {
          account20: payload.account20,
          period: payload.period,
          intentKey: payload.intentKey,
          contractVersion: payload.contractVersion ?? INTERACTIVE_IMPORT_VERSION,
        },
        idempotencyKey,
        ...(signal ? { signal } : {}),
      },
    );
    return {
      status: 'QUEUED',
      intentKey: raw.intentKey ?? payload.intentKey,
    };
  },
  async acceptSelection(payload, idempotencyKey, signal) {
    return v2Request<AcceptanceReceiptView>(
      `/api/v2/bank/statements/attempts/${encodeURIComponent(payload.intentKey)}/accept`,
      {
        method: 'POST',
        body: {
          ...payload,
          contractVersion: payload.contractVersion ?? INTERACTIVE_IMPORT_VERSION,
        },
        idempotencyKey,
        ...(signal ? { signal } : {}),
      },
    );
  },
  async lookupByIntent(intentKey, signal) {
    const raw = await v2Request<unknown>(
      `/api/v2/bank/statements/attempts/by-intent/${encodeURIComponent(intentKey)}?contractVersion=${INTERACTIVE_IMPORT_VERSION}`,
      { ...(signal ? { signal } : {}) },
    );
    return parseImportAttempt(raw);
  },
  async readReceipt(intentKey, signal) {
    return v2Request<AcceptanceReceiptView>(
      `/api/v2/bank/statements/attempts/${encodeURIComponent(intentKey)}/receipt?contractVersion=${INTERACTIVE_IMPORT_VERSION}`,
      { ...(signal ? { signal } : {}) },
    );
  },
  async readUnprocessed(intentKey, signal) {
    return v2Request<UnprocessedReportView>(
      `/api/v2/bank/statements/attempts/${encodeURIComponent(intentKey)}/unprocessed?contractVersion=${INTERACTIVE_IMPORT_VERSION}`,
      { ...(signal ? { signal } : {}) },
    );
  },
};
