import { parseMoneyDto, type CurrencyCode, type MoneyDto } from '../transport/apiClient';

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

export interface BankAccountOption {
  readonly connectionId: string;
  readonly provider: string;
  readonly accountId: string;
  readonly account20: string;
  readonly currency: CurrencyCode;
}

export interface BankLineError {
  readonly lineIndex: number;
  readonly reasonCode: string;
  readonly detail: string;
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
  readonly availableAction?: string | null;
  readonly purpose?: string | null;
  readonly bookingDate?: string | null;
  readonly amount?: MoneyDto | null;
  readonly isCredit?: boolean | null;
  readonly rawEntry?: Readonly<Record<string, unknown>> | null;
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
  readonly connectionId?: string | null;
  readonly sourceSha256?: string | null;
  readonly batchVersion?: number | null;
  readonly stageStatus?: string | null;
  readonly mode?: string | null;
  readonly isPartialSource?: boolean;
  readonly lineErrors?: readonly BankLineError[];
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
  readonly unselectedNewCount?: number;
  readonly addedIds: readonly string[];
  readonly duplicateIds: readonly string[];
  readonly documentLinks: Readonly<Record<string, string>>;
  readonly unknownAccounts: readonly string[];
  readonly totalsByCurrency?: Readonly<Record<string, CurrencyTotals>>;
  readonly coverageOpen: boolean;
  readonly replayed: boolean;
}

export interface UnprocessedLineItem {
  readonly lineIndex: number;
  readonly disposition: EntryDisposition;
  readonly reasonCode: string;
  readonly availableAction: string;
}

export interface UnprocessedReportView {
  readonly intentKey: string;
  readonly accountId?: string | null;
  readonly previewVersion: number;
  readonly lastConfirmedVersion?: number;
  readonly matchingCount?: number;
  readonly hasMore?: boolean;
  readonly nextCursor?: string | null;
  readonly items: readonly UnprocessedLineItem[];
  readonly coverageOpen: boolean;
}

export interface BankImportCapabilities {
  readonly coreVersion?: string;
  readonly channel?: string;
  readonly contractVersion: string;
  readonly announcedVersions: readonly string[];
  readonly lastConfirmedVersion?: string | null;
  readonly bankWorkerAvailable: boolean;
  readonly fallbackToLegacy: boolean;
}

function asRecord(raw: unknown): Record<string, unknown> | null {
  return raw !== null && typeof raw === 'object' && !Array.isArray(raw)
    ? (raw as Record<string, unknown>)
    : null;
}

/** Unwraps `{ data: T }` envelope when present; returns `null` for `{ data: null }`. */
export function unwrapEnvelope(raw: unknown): unknown {
  const rec = asRecord(raw);
  if (rec && Object.prototype.hasOwnProperty.call(rec, 'data')) {
    return rec['data'];
  }
  return raw;
}

function parseCurrencyMoneyOrMinor(
  val: unknown,
  currency: CurrencyCode,
): MoneyDto {
  if (val !== null && typeof val === 'object') {
    return parseMoneyDto(val);
  }
  if (typeof val === 'string' && /^-?\d+$/.test(val)) {
    return { minor: val as MoneyDto['minor'], currency };
  }
  return { minor: '0' as MoneyDto['minor'], currency };
}

/**
 * Supports both live shapes:
 * 1. `CurrencyTotals` (`stage-file` / `by-intent`) with `WireMoney` fields (`newInflow`, ...).
 * 2. `SourceCurrencyTotals` (`accept` / `receipt`) with decimal string `*Minor` fields (`newInflowMinor`, ...).
 */
export function parseCurrencyTotals(
  raw: unknown,
  fallbackCurrency = 'RUB',
): CurrencyTotals {
  const rec = asRecord(raw) ?? {};
  const curr = (
    typeof rec['currency'] === 'string' && rec['currency']
      ? rec['currency']
      : fallbackCurrency
  ) as CurrencyCode;
  return {
    newInflow: parseCurrencyMoneyOrMinor(
      rec['newInflow'] ?? rec['newInflowMinor'],
      curr,
    ),
    newOutflow: parseCurrencyMoneyOrMinor(
      rec['newOutflow'] ?? rec['newOutflowMinor'],
      curr,
    ),
    duplicateInflow: parseCurrencyMoneyOrMinor(
      rec['duplicateInflow'] ?? rec['duplicateInflowMinor'],
      curr,
    ),
    duplicateOutflow: parseCurrencyMoneyOrMinor(
      rec['duplicateOutflow'] ?? rec['duplicateOutflowMinor'],
      curr,
    ),
  };
}

function parseTotalsMap(raw: unknown): Record<string, CurrencyTotals> {
  const rec = asRecord(raw);
  if (!rec) return {};
  const out: Record<string, CurrencyTotals> = {};
  for (const [curr, val] of Object.entries(rec)) {
    out[curr] = parseCurrencyTotals(val, curr);
  }
  return out;
}

export function parseBankCapabilities(raw: unknown): BankImportCapabilities {
  const rec = asRecord(unwrapEnvelope(raw)) ?? {};
  const announced = Array.isArray(rec['announcedVersions'])
    ? rec['announcedVersions'].map(v => String(v))
    : [];
  return {
    ...(typeof rec['coreVersion'] === 'string' ? { coreVersion: rec['coreVersion'] } : {}),
    ...(typeof rec['channel'] === 'string' ? { channel: rec['channel'] } : {}),
    contractVersion: String(rec['contractVersion'] ?? INTERACTIVE_IMPORT_VERSION),
    announcedVersions: announced,
    lastConfirmedVersion:
      typeof rec['lastConfirmedVersion'] === 'string'
        ? rec['lastConfirmedVersion']
        : null,
    bankWorkerAvailable: rec['bankWorkerAvailable'] === true,
    fallbackToLegacy: rec['fallbackToLegacy'] === true,
  };
}

export function parseBankConnections(raw: unknown): BankAccountOption[] {
  const unwrapped = unwrapEnvelope(raw);
  const list = Array.isArray(unwrapped)
    ? unwrapped
    : Array.isArray(asRecord(unwrapped)?.['connections'])
      ? ((asRecord(unwrapped)?.['connections'] as unknown[]) ?? [])
      : [];
  const out: BankAccountOption[] = [];
  for (const item of list) {
    const rec = asRecord(item);
    if (!rec) continue;
    const connectionId = typeof rec['id'] === 'string'
      ? rec['id']
      : typeof rec['connectionId'] === 'string'
        ? rec['connectionId']
        : '';
    if (!connectionId) continue;
    out.push({
      connectionId,
      provider: typeof rec['provider'] === 'string' ? rec['provider'] : 'bank',
      accountId: typeof rec['accountId'] === 'string' ? rec['accountId'] : '',
      account20: typeof rec['account20'] === 'string' ? rec['account20'] : '',
      currency: (typeof rec['currency'] === 'string' && rec['currency']
        ? rec['currency']
        : 'RUB') as CurrencyCode,
    });
  }
  return out;
}

function parseLineErrors(raw: unknown): BankLineError[] {
  if (!Array.isArray(raw)) return [];
  const out: BankLineError[] = [];
  for (const item of raw) {
    const rec = asRecord(item);
    if (!rec) continue;
    out.push({
      lineIndex: typeof rec['lineIndex'] === 'number' ? rec['lineIndex'] : 0,
      reasonCode: typeof rec['reasonCode'] === 'string'
        ? rec['reasonCode']
        : typeof rec['code'] === 'string'
          ? rec['code']
          : 'PARSE_ERROR',
      detail: typeof rec['detail'] === 'string'
        ? rec['detail']
        : typeof rec['message'] === 'string'
          ? rec['message']
          : '',
    });
  }
  return out;
}

function extractRawBatches(container: Record<string, unknown>): Record<string, unknown>[] {
  if (Array.isArray(container['rawBatches'])) {
    return container['rawBatches'].map(asRecord).filter((r): r is Record<string, unknown> => r !== null);
  }
  const single = asRecord(container['rawBatch']);
  return single ? [single] : [];
}

function parseAttemptRecord(
  rec: Record<string, unknown>,
  meta: {
    connectionId?: string;
    sourceSha256?: string;
    batchVersion?: number | null;
    stageStatus?: string | null;
    mode?: string | null;
    rawBatches?: Record<string, unknown>[];
    lineErrors?: BankLineError[];
    fallbackIntentKey?: string;
    parentStatus?: string;
  } = {},
): ImportAttemptView | null {
  const periodRec = asRecord(rec['period']) ?? {};
  const rawAccounts = Array.isArray(rec['accounts']) ? rec['accounts'] : [];
  const rawBatches = meta.rawBatches ?? extractRawBatches(rec);
  const lineErrors = meta.lineErrors ?? parseLineErrors(rec['lineErrors']);

  const accounts: AccountAttemptResult[] = rawAccounts
    .map(asRecord)
    .filter((a): a is Record<string, unknown> => a !== null)
    .map(acc => {
      const account20 = String(acc['account20'] ?? '');
      const matchingEntries: Record<string, unknown>[] = [];
      for (const batch of rawBatches) {
        if (!account20 || String(batch['account20'] ?? '') === account20) {
          if (Array.isArray(batch['entries'])) {
            for (const entry of batch['entries']) {
              const entryRec = asRecord(entry);
              if (entryRec) matchingEntries.push(entryRec);
            }
          }
        }
      }
      const itemsRaw = Array.isArray(acc['items']) ? acc['items'] : [];
      const items: AttemptLineSummary[] = itemsRaw
        .map(asRecord)
        .filter((it): it is Record<string, unknown> => it !== null)
        .map(it => {
          const lineIndex = typeof it['lineIndex'] === 'number' ? it['lineIndex'] : 0;
          const rawEntry = matchingEntries[lineIndex] ?? null;
          const amountRaw = it['amount'] ?? rawEntry?.['amount'] ?? null;
          const rawAmount = amountRaw !== null && typeof amountRaw === 'object'
            ? parseMoneyDto(amountRaw)
            : null;
          const bookingDate = typeof it['bookingDate'] === 'string'
            ? it['bookingDate']
            : typeof rawEntry?.['bookingDate'] === 'string'
              ? rawEntry['bookingDate']
              : null;
          const purpose = typeof it['purpose'] === 'string'
            ? it['purpose']
            : typeof rawEntry?.['purpose'] === 'string'
              ? rawEntry['purpose']
              : null;
          const isCredit = typeof it['isCredit'] === 'boolean'
            ? it['isCredit']
            : typeof rawEntry?.['isCredit'] === 'boolean'
              ? rawEntry['isCredit']
              : null;
          return {
            lineIndex,
            disposition: String(it['disposition'] ?? 'PENDING_REVIEW') as EntryDisposition,
            selected: it['selected'] === true,
            reasonCode: typeof it['reasonCode'] === 'string' ? it['reasonCode'] : null,
            statementTxId: typeof it['statementTxId'] === 'string' ? it['statementTxId'] : null,
            availableAction: typeof it['availableAction'] === 'string'
              ? it['availableAction']
              : typeof it['remediationAction'] === 'string'
                ? it['remediationAction']
                : null,
            purpose,
            bookingDate,
            amount: rawAmount,
            isCredit,
            rawEntry,
          };
        });
      return {
        accountId: typeof acc['accountId'] === 'string' ? acc['accountId'] : null,
        account20,
        unknownAccount: acc['unknownAccount'] === true,
        coverage: String(acc['coverage'] ?? 'MISSING_EVIDENCE') as CoverageStatus,
        totalsByCurrency: parseTotalsMap(acc['totalsByCurrency']),
        items,
        receiptId: typeof acc['receiptId'] === 'string' ? acc['receiptId'] : null,
        openingBalance: acc['openingBalance'] ? parseMoneyDto(acc['openingBalance']) : null,
        closingBalance: acc['closingBalance'] ? parseMoneyDto(acc['closingBalance']) : null,
        previousDate: typeof acc['previousDate'] === 'string' ? acc['previousDate'] : null,
      };
    });

  const connectionId =
    (typeof rec['connectionId'] === 'string' && rec['connectionId']) ||
    meta.connectionId ||
    null;
  const sourceSha256 =
    (typeof rec['sourceSha256'] === 'string' && rec['sourceSha256']) ||
    meta.sourceSha256 ||
    null;
  const rawState =
    typeof rec['state'] === 'string' && rec['state'].trim()
      ? rec['state'].trim()
      : typeof rec['status'] === 'string' && rec['status'].trim()
        ? rec['status'].trim()
        : (meta.parentStatus ?? '').trim();
  if (!rawState) return null;
  const state: AttemptState =
    rawState === 'DONE' && meta.stageStatus === 'PARSED_AWAITING_REVIEW'
      ? 'PARSED'
      : (rawState as AttemptState);

  return {
    contractVersion: String(rec['contractVersion'] ?? INTERACTIVE_IMPORT_VERSION),
    attemptId: String(rec['attemptId'] ?? rec['aggregateId'] ?? ''),
    intentKey: String(rec['intentKey'] ?? meta.fallbackIntentKey ?? ''),
    previewVersion: typeof rec['previewVersion'] === 'number' ? rec['previewVersion'] : 0,
    state,
    sourceKind: String(rec['sourceKind'] ?? (meta.mode === 'REVIEW_ONLY' ? 'API_POLL' : 'FILE')) as AttemptSourceKind,
    period: {
      start: String(periodRec['start'] ?? ''),
      end: String(periodRec['end'] ?? ''),
    },
    accounts,
    legacyFallbackUsed: rec['legacyFallbackUsed'] === true,
    connectionId,
    sourceSha256,
    batchVersion: meta.batchVersion ?? (typeof rec['batchVersion'] === 'number' ? rec['batchVersion'] : null),
    stageStatus: meta.stageStatus ?? (typeof rec['stageStatus'] === 'string' ? rec['stageStatus'] : null),
    mode: meta.mode ?? (typeof rec['mode'] === 'string' ? rec['mode'] : null),
    isPartialSource: rec['isPartialSource'] === true,
    lineErrors,
    lastConfirmedVersion:
      typeof rec['lastConfirmedVersion'] === 'number' ? rec['lastConfirmedVersion'] : null,
    supportRef: typeof rec['supportRef'] === 'string' ? rec['supportRef'] : null,
  };
}

/** Parses both direct `ImportAttemptView` (`stage-file`) and `by-intent` wrappers (`FILE_STAGE` / `API_POLL`). Returns `null` when absent/empty instead of fabricating `QUEUED`. */
export function parseImportAttempt(raw: unknown, fallbackIntentKey = ''): ImportAttemptView | null {
  const unwrapped = unwrapEnvelope(raw);
  if (unwrapped === null || unwrapped === undefined) return null;
  const rec = asRecord(unwrapped);
  if (!rec) return null;
  const innerAttempt = asRecord(rec['attempt']);
  const target = innerAttempt ?? rec;
  const hasId =
    (typeof target['attemptId'] === 'string' && target['attemptId'].trim().length > 0) ||
    (typeof target['aggregateId'] === 'string' && target['aggregateId'].trim().length > 0) ||
    (typeof rec['aggregateId'] === 'string' && rec['aggregateId'].trim().length > 0);
  const rawStateVal = target['state'] ?? target['status'] ?? rec['status'];
  const hasState = typeof rawStateVal === 'string' && rawStateVal.trim().length > 0;
  if (!hasId && !hasState) return null;
  const parentStatus =
    typeof rec['status'] === 'string' && rec['status'].trim().length > 0
      ? rec['status'].trim()
      : undefined;
  const meta = {
    ...(typeof rec['connectionId'] === 'string' ? { connectionId: rec['connectionId'] } : {}),
    ...(typeof rec['sourceSha256'] === 'string'
      ? { sourceSha256: rec['sourceSha256'] }
      : typeof rec['batchSha256'] === 'string'
        ? { sourceSha256: rec['batchSha256'] }
        : {}),
    batchVersion: typeof rec['batchVersion'] === 'number' ? rec['batchVersion'] : null,
    stageStatus: typeof rec['stageStatus'] === 'string' ? rec['stageStatus'] : null,
    mode: typeof rec['mode'] === 'string' ? rec['mode'] : null,
    rawBatches: extractRawBatches(rec),
    lineErrors: parseLineErrors(rec['lineErrors']),
    fallbackIntentKey: typeof rec['intentKey'] === 'string' ? rec['intentKey'] : fallbackIntentKey,
    ...(parentStatus ? { parentStatus } : {}),
  };
  if (innerAttempt) {
    return parseAttemptRecord(innerAttempt, meta);
  }
  return parseAttemptRecord(rec, meta);
}

export function parseAcceptanceReceipt(raw: unknown): AcceptanceReceiptView | null {
  const unwrapped = unwrapEnvelope(raw);
  if (unwrapped === null || unwrapped === undefined) return null;
  const root = asRecord(unwrapped);
  if (!root) return null;
  const rec = asRecord(root['receipt']) ?? root;
  const report = asRecord(rec['report']) ?? {};
  const addedIds = Array.isArray(rec['addedIds']) ? rec['addedIds'].map(String) : [];
  const duplicateIds = Array.isArray(rec['duplicateIds']) ? rec['duplicateIds'].map(String) : [];
  const docLinksRaw = asRecord(rec['documentLinks']) ?? {};
  const documentLinks: Record<string, string> = {};
  for (const [k, v] of Object.entries(docLinksRaw)) {
    if (typeof v === 'string') documentLinks[k] = v;
  }
  const unknownAccounts = Array.isArray(rec['unknownAccounts'])
    ? rec['unknownAccounts'].map(String)
    : [];

  return {
    contractVersion: String(rec['contractVersion'] ?? INTERACTIVE_IMPORT_VERSION),
    receiptId: String(rec['receiptId'] ?? ''),
    importId: typeof rec['importId'] === 'string' ? rec['importId'] : null,
    intentKey: String(rec['intentKey'] ?? ''),
    accountId: String(rec['accountId'] ?? ''),
    previewVersion: typeof rec['previewVersion'] === 'number' ? rec['previewVersion'] : 1,
    lastConfirmedVersion:
      typeof rec['lastConfirmedVersion'] === 'number' ? rec['lastConfirmedVersion'] : 0,
    addedCount: typeof report['addedCount'] === 'number'
      ? report['addedCount']
      : typeof rec['addedCount'] === 'number'
        ? rec['addedCount']
        : addedIds.length,
    duplicateCount: typeof report['duplicateCount'] === 'number'
      ? report['duplicateCount']
      : typeof rec['duplicateCount'] === 'number'
        ? rec['duplicateCount']
        : duplicateIds.length,
    pendingCount: typeof report['pendingReviewCount'] === 'number'
      ? report['pendingReviewCount']
      : typeof rec['pendingReviewCount'] === 'number'
        ? rec['pendingReviewCount']
        : typeof rec['pendingCount'] === 'number'
          ? rec['pendingCount']
          : 0,
    rejectedCount: typeof report['rejectedCount'] === 'number'
      ? report['rejectedCount']
      : typeof rec['rejectedCount'] === 'number'
        ? rec['rejectedCount']
        : 0,
    unselectedNewCount: typeof report['unselectedNewCount'] === 'number'
      ? report['unselectedNewCount']
      : 0,
    addedIds,
    duplicateIds,
    documentLinks,
    unknownAccounts,
    totalsByCurrency: parseTotalsMap(rec['totalsByCurrency']),
    coverageOpen: report['disputedDaysOpen'] === true || rec['coverageOpen'] === true,
    replayed: rec['replayed'] === true,
  };
}

export function parseUnprocessedReport(raw: unknown, fallbackIntentKey = ''): UnprocessedReportView {
  const unwrapped = unwrapEnvelope(raw);
  const rec = asRecord(unwrapped) ?? {};
  const rawItems = Array.isArray(rec['items']) ? rec['items'] : [];
  const items: UnprocessedLineItem[] = rawItems
    .map(asRecord)
    .filter((it): it is Record<string, unknown> => it !== null)
    .map(it => ({
      lineIndex: typeof it['lineIndex'] === 'number' ? it['lineIndex'] : 0,
      disposition: String(it['disposition'] ?? 'PENDING_REVIEW') as EntryDisposition,
      reasonCode: String(it['reasonCode'] ?? ''),
      availableAction: String(
        it['availableAction'] ?? it['remediationAction'] ?? 'review_line',
      ),
    }));
  return {
    intentKey: typeof rec['intentKey'] === 'string' ? rec['intentKey'] : fallbackIntentKey,
    accountId: typeof rec['accountId'] === 'string' ? rec['accountId'] : null,
    previewVersion: typeof rec['version'] === 'number'
      ? rec['version']
      : typeof rec['previewVersion'] === 'number'
        ? rec['previewVersion']
        : 0,
    lastConfirmedVersion:
      typeof rec['lastConfirmedVersion'] === 'number' ? rec['lastConfirmedVersion'] : 0,
    matchingCount: typeof rec['totalMatching'] === 'number' ? rec['totalMatching'] : items.length,
    hasMore: rec['hasMore'] === true,
    nextCursor: typeof rec['nextCursor'] === 'string' ? rec['nextCursor'] : null,
    items,
    coverageOpen: rec['coverageOpen'] === true || items.length > 0,
  };
}
