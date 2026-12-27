import type { CurrencyCode, MoneyDto } from '../transport/apiClient';
import { bff } from '../transport/bffClient';
import { HttpProblem, isJsonContentType, readRequestId } from '../transport/http';
import { parseWireJson } from '../money/wireMoney';

export interface MovementSourceRef {
  readonly sourceKind: 'FILE' | 'API_POLL';
  readonly sourceRefId: string;
  readonly sourceSha256: string;
  readonly lineIndex: number;
  readonly externalEntryId: string;
  readonly sbpTrxId?: string | null;
  readonly bookingDate: string;
  readonly isCredit: boolean;
  readonly amountMinor: string;
  readonly currency: CurrencyCode;
  readonly replay: boolean;
}

export interface CategoryRevision {
  readonly version: number;
  readonly category: string;
  readonly author: string;
  readonly confirmed: boolean;
}

export interface FxEquivalent {
  readonly rateDate: string;
  readonly rateSource: string;
  readonly rateMinorPerUnit: string;
  readonly roundingRule: 'HALF_EVEN';
  readonly targetCurrency: CurrencyCode;
  readonly equivalentMinor: string;
}

export interface HistoryMovementRow {
  readonly txId: string;
  readonly orgId: string;
  readonly accountId: string;
  readonly bookingDate: string;
  readonly amount: MoneyDto;
  readonly isCredit: boolean;
  readonly status: 'POSTED_SETTLED' | 'PENDING_REVIEW' | 'DUPLICATE' | 'REJECTED';
  readonly category: string;
  readonly matchTarget?: string | null;
  readonly pendingReason?: string | null;
  readonly documentLink?: string | null;
  readonly version: number;
  readonly lastAuthor: string;
  readonly periodClosed: boolean;
  readonly sources: readonly MovementSourceRef[];
  readonly categoryHistory: readonly CategoryRevision[];
  readonly fx?: FxEquivalent | null;
}

export interface ScopeSignature {
  readonly orgId: string;
  readonly roleId: string;
  readonly policyEpoch: number;
}

export interface HistoryConflictState {
  readonly txId: string;
  readonly bankAmountImmutable: MoneyDto;
  readonly serverVersion: number;
  readonly serverAuthor: string;
  readonly serverCategory: string;
  readonly serverMatchTarget: string;
  readonly proposalCategory: string;
  readonly proposalMatchTarget: string;
  readonly proposalAttemptedAmount?: MoneyDto | null;
  readonly periodClosed: boolean;
}

export interface BankHistoryRouteState {
  readonly accountId: string;
  readonly day: string;
  readonly intentKey: string;
  readonly cursor: string;
  readonly filter: string;
  readonly focusTxId: string;
}

export interface BankHistoryPage {
  readonly items: readonly HistoryMovementRow[];
  readonly nextCursor: string | null;
  readonly complete: boolean;
  readonly scope: ScopeSignature;
  readonly totalsByCurrency: Readonly<Record<string, MoneyDto>>;
  readonly counts: {
    readonly added: number;
    readonly duplicate: number;
    readonly pending: number;
    readonly rejected: number;
  };
  readonly coverageOpen: boolean;
}

const SAFE_TOKEN_RE = /^[A-Za-z0-9._:-]{1,128}$/;
const SAFE_DAY_RE = /^\d{4}-\d{2}-\d{2}$/;
const FORBIDDEN_HISTORY_URL_PARAMS = new Set([
  'amount',
  'minor',
  'inn',
  'bik',
  'account20',
  'purpose',
  'token',
  'fileBase64',
]);

/**
 * Exact integer half-to-even (banker's rounding) FX conversion using BigInt.
 * Example (Z116): amountMinor="125" (USD cents), rateMinorPerUnit="9050" (RUB kop per USD),
 * unitScale="100" -> 125 * 9050 = 1131250; / 100 = 11312 remainder 50 (exact half, 11312 is even) -> "11312".
 */
export function convertMinorHalfEven(
  amountMinor: string,
  rateMinorPerUnit: string,
  unitScale = '100',
): string {
  const amt = BigInt(amountMinor);
  const rate = BigInt(rateMinorPerUnit);
  const scale = BigInt(unitScale);
  if (scale <= 0n) {
    throw new RangeError('unitScale must be positive');
  }
  const negative = (amt < 0n) !== (rate < 0n);
  const absProd = (amt < 0n ? -amt : amt) * (rate < 0n ? -rate : rate);
  const q = absProd / scale;
  const r = absProd % scale;
  const twiceR = r * 2n;
  let rounded = q;
  if (twiceR > scale || (twiceR === scale && q % 2n === 1n)) {
    rounded = q + 1n;
  }
  return (negative && rounded !== 0n ? -rounded : rounded).toString();
}

export function isScopeMatching(expected: ScopeSignature, actual: ScopeSignature): boolean {
  return (
    expected.orgId === actual.orgId &&
    expected.roleId === actual.roleId &&
    expected.policyEpoch === actual.policyEpoch
  );
}

/**
 * Computes field-level conflict diff while guaranteeing bank amount remains immutable.
 */
export function buildConflictDiff(conflict: HistoryConflictState): Array<{
  readonly field: string;
  readonly confirmed: string;
  readonly proposed: string;
  readonly immutable: boolean;
}> {
  const rows: Array<{
    readonly field: string;
    readonly confirmed: string;
    readonly proposed: string;
    readonly immutable: boolean;
  }> = [];
  if (conflict.serverCategory !== conflict.proposalCategory) {
    rows.push({
      field: 'category',
      confirmed: conflict.serverCategory,
      proposed: conflict.proposalCategory,
      immutable: false,
    });
  }
  if (conflict.serverMatchTarget !== conflict.proposalMatchTarget) {
    rows.push({
      field: 'matchTarget',
      confirmed: conflict.serverMatchTarget,
      proposed: conflict.proposalMatchTarget,
      immutable: false,
    });
  }
  if (
    conflict.proposalAttemptedAmount &&
    conflict.proposalAttemptedAmount.minor !== conflict.bankAmountImmutable.minor
  ) {
    rows.push({
      field: 'bankAmount',
      confirmed: `${conflict.bankAmountImmutable.minor} ${conflict.bankAmountImmutable.currency}`,
      proposed: `${conflict.proposalAttemptedAmount.minor} ${conflict.proposalAttemptedAmount.currency}`,
      immutable: true,
    });
  }
  return rows;
}

export function readBankHistoryRoute(
  search = typeof window !== 'undefined' ? window.location.search : '',
): BankHistoryRouteState {
  const params = new URLSearchParams(search);
  const safe = (key: string): string => {
    const raw = (params.get(key) ?? '').trim();
    return SAFE_TOKEN_RE.test(raw) ? raw : '';
  };
  const rawDay = (params.get('day') ?? '').trim();
  const rawFilter = (params.get('filter') ?? '').trim();
  return {
    accountId: safe('accountId'),
    day: SAFE_DAY_RE.test(rawDay) ? rawDay : '',
    intentKey: safe('intentKey'),
    cursor: safe('cursor'),
    filter: rawFilter.length <= 120 ? rawFilter : rawFilter.slice(0, 120),
    focusTxId: safe('focusTxId'),
  };
}

export function writeBankHistoryRoute(
  next: Partial<BankHistoryRouteState>,
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  let changed = false;

  for (const key of FORBIDDEN_HISTORY_URL_PARAMS) {
    if (url.searchParams.has(key)) {
      url.searchParams.delete(key);
      changed = true;
    }
  }

  const sync = (param: string, raw: string | undefined, re: RegExp | null = SAFE_TOKEN_RE) => {
    const trimmed = (raw ?? '').trim();
    const clean = !trimmed ? '' : re === null ? trimmed.slice(0, 120) : re.test(trimmed) ? trimmed : '';
    const prev = url.searchParams.get(param) ?? '';
    if (clean !== prev) {
      if (clean) url.searchParams.set(param, clean);
      else url.searchParams.delete(param);
      changed = true;
    }
  };

  if ('accountId' in next) sync('accountId', next.accountId);
  if ('day' in next) sync('day', next.day, SAFE_DAY_RE);
  if ('intentKey' in next) sync('intentKey', next.intentKey);
  if ('cursor' in next) sync('cursor', next.cursor);
  if ('filter' in next) sync('filter', next.filter, null);
  if ('focusTxId' in next) sync('focusTxId', next.focusTxId);

  if (changed) {
    const target = `${url.pathname}${url.search}${url.hash}`;
    const state = {
      ...(typeof window.history.state === 'object' && window.history.state !== null
        ? (window.history.state as Record<string, unknown>)
        : {}),
      afBankHistoryFocus: url.searchParams.get('focusTxId') ?? '',
    };
    if (mode === 'push') window.history.pushState(state, '', target);
    else window.history.replaceState(state, '', target);
  }
}

export function normalizeKeyboardSearch(raw: string): string {
  return raw.trim();
}

export interface UnprocessedStatementItem {
  readonly position: number;
  readonly reason: string;
  readonly actionHint: string;
}

export interface BankHistoryLoader {
  loadPage(
    params: {
      accountId: string;
      day: string;
      cursor: string;
      filter: string;
      intentKey: string;
    },
    scope: ScopeSignature,
    signal?: AbortSignal,
  ): Promise<{
    page: BankHistoryPage;
    unprocessed: readonly UnprocessedStatementItem[];
  }>;
  readUnprocessed?(
    intentKey: string,
    scope: ScopeSignature,
    signal?: AbortSignal,
  ): Promise<readonly UnprocessedStatementItem[]>;
  saveCategoryProposal?(
    txId: string,
    proposedAccountCode: string,
    idempotencyKey: string,
    signal?: AbortSignal,
  ): Promise<{
    aggregateId: string;
    revision: number;
    status: string;
    replayed: boolean;
    differences: ReadonlyArray<{ field: string; existing: unknown; proposed: unknown }>;
  }>;
}

function isRecordObj(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null;
}

function readWireMoney(raw: unknown): MoneyDto | null {
  if (!isRecordObj(raw)) return null;
  const minor = typeof raw['minor'] === 'string' ? raw['minor'].trim() : '';
  const currency = typeof raw['currency'] === 'string' ? raw['currency'].trim() : '';
  if (!minor || !/^-?\d+$/.test(minor) || !currency) return null;
  return {
    minor: minor as MoneyDto['minor'],
    currency: currency as CurrencyCode,
  };
}

function mapTransactionWireToHistoryRow(
  entry: Record<string, unknown>,
  orgId: string,
): HistoryMovementRow | null {
  const txId = typeof entry['id'] === 'string' ? entry['id'].trim() : '';
  const accountId = typeof entry['accountId'] === 'string' ? entry['accountId'].trim() : '';
  const rawEntry = isRecordObj(entry['entry']) ? entry['entry'] : null;
  if (!txId || !accountId || !rawEntry) return null;
  const amount = readWireMoney(rawEntry['amount']);
  if (!amount) return null;
  const bookingDate = typeof rawEntry['bookingDate'] === 'string' ? rawEntry['bookingDate'] : '';
  const statusRaw = typeof rawEntry['status'] === 'string' ? rawEntry['status'] : 'PENDING_REVIEW';
  const status: HistoryMovementRow['status'] =
    statusRaw === 'POSTED_SETTLED'
      ? 'POSTED_SETTLED'
      : statusRaw === 'DUPLICATE'
        ? 'DUPLICATE'
        : statusRaw === 'REJECTED'
          ? 'REJECTED'
          : 'PENDING_REVIEW';
  const draftLink = isRecordObj(entry['draftLink']) ? entry['draftLink'] : null;
  const draftRevision =
    draftLink && (typeof draftLink['revision'] === 'number' || typeof draftLink['revision'] === 'string')
      ? Math.max(1, Number(draftLink['revision']) || 1)
      : 1;
  const category =
    draftLink && typeof draftLink['accountCode'] === 'string' && draftLink['accountCode'].trim()
      ? draftLink['accountCode'].trim()
      : '—';
  const externalEntryId =
    typeof rawEntry['externalEntryId'] === 'string' ? rawEntry['externalEntryId'] : '';
  const sbpTrxId =
    typeof rawEntry['sbpTrxId'] === 'string' && rawEntry['sbpTrxId'].trim()
      ? rawEntry['sbpTrxId'].trim()
      : null;
  const journalEntryId =
    typeof entry['journalEntryId'] === 'string' && entry['journalEntryId'].trim()
      ? entry['journalEntryId'].trim()
      : null;
  const draftId =
    draftLink && typeof draftLink['draftId'] === 'string' && draftLink['draftId'].trim()
      ? draftLink['draftId'].trim()
      : null;
  return {
    txId,
    orgId,
    accountId,
    bookingDate,
    amount,
    isCredit: rawEntry['isCredit'] === true,
    status,
    category,
    documentLink: draftId ? `/documents/drafts/${encodeURIComponent(draftId)}?sourceTx=${encodeURIComponent(txId)}` : journalEntryId,
    version: draftRevision,
    lastAuthor: draftLink ? 'core' : 'bank_import',
    periodClosed: entry['periodClosed'] === true,
    sources: [
      {
        sourceKind: 'API_POLL',
        sourceRefId: txId,
        sourceSha256: typeof rawEntry['econFpSha256'] === 'string' ? rawEntry['econFpSha256'] : '',
        lineIndex: typeof rawEntry['occurrenceSeq'] === 'number' ? rawEntry['occurrenceSeq'] : 0,
        externalEntryId,
        sbpTrxId,
        bookingDate,
        isCredit: rawEntry['isCredit'] === true,
        amountMinor: amount.minor,
        currency: amount.currency,
        replay: false,
      },
    ],
    categoryHistory: draftLink
      ? [
          {
            version: draftRevision,
            category,
            author: 'core',
            confirmed: true,
          },
        ]
      : [],
  };
}

/**
 * Sums amounts strictly per currency using BigInt minor units (zero floating-point math).
 */
export function sumHistoryTotalsByCurrency(
  rows: readonly HistoryMovementRow[],
): Record<string, MoneyDto> {
  const acc = new Map<CurrencyCode, bigint>();
  for (const row of rows) {
    const prev = acc.get(row.amount.currency) ?? 0n;
    acc.set(row.amount.currency, prev + BigInt(row.amount.minor));
  }
  const result: Record<string, MoneyDto> = {};
  for (const [currency, total] of acc.entries()) {
    result[currency] = {
      minor: total.toString() as MoneyDto['minor'],
      currency,
    };
  }
  return result;
}

/**
 * Live HTTP adapter matching `crates/aifina-api`:
 * - `GET /api/v1/bank/transactions` (`routes/bank_statements.rs` & `statement/mod.rs`)
 * - `GET /api/v2/bank/statements/attempts/{intentKey}/unprocessed?contractVersion=2.0`
 * - `POST /api/v1/bank/transactions/{txId}/categorize` (body `{ proposedAccountCode }`, no duplicate `txId`)
 */
export const httpBankHistoryClient: BankHistoryLoader = {
  async loadPage(params, scope, signal) {
    const init: RequestInit = {
      method: 'GET',
      headers: { 'AiFina-Version': '2026-10-01' },
      credentials: 'same-origin',
    };
    if (signal) init.signal = signal;
    const response = await bff.request('/api/v1/bank/transactions', init);
    if (!isJsonContentType(response.headers.get('content-type'))) {
      throw HttpProblem.unexpectedContentType(response.status, readRequestId(response));
    }
    const parsed = parseWireJson(await response.text());
    const data = isRecordObj(parsed) && Array.isArray(parsed['data']) ? parsed['data'] : null;
    if (!data) {
      throw new Error('Malformed bank transactions response');
    }
    const allRows: HistoryMovementRow[] = [];
    for (const raw of data) {
      if (!isRecordObj(raw)) continue;
      const mapped = mapTransactionWireToHistoryRow(raw, scope.orgId);
      if (!mapped) continue;
      if (params.accountId && mapped.accountId !== params.accountId) continue;
      if (params.day && mapped.bookingDate !== params.day) continue;
      if (
        params.filter &&
        !mapped.category.toLowerCase().includes(params.filter.toLowerCase()) &&
        !mapped.txId.toLowerCase().includes(params.filter.toLowerCase())
      ) {
        continue;
      }
      allRows.push(mapped);
    }
    let added = 0;
    let duplicate = 0;
    let pending = 0;
    let rejected = 0;
    for (const row of allRows) {
      if (row.status === 'POSTED_SETTLED') added++;
      else if (row.status === 'DUPLICATE') duplicate++;
      else if (row.status === 'PENDING_REVIEW') pending++;
      else rejected++;
    }
    const unprocessed = params.intentKey
      ? await httpBankHistoryClient.readUnprocessed?.(params.intentKey, scope, signal) ?? []
      : [];
    return {
      page: {
        items: allRows,
        nextCursor: null,
        complete: true,
        scope,
        totalsByCurrency: sumHistoryTotalsByCurrency(allRows),
        counts: { added, duplicate, pending, rejected },
        coverageOpen: pending > 0,
      },
      unprocessed,
    };
  },

  async readUnprocessed(intentKey, _scope, signal) {
    const clean = intentKey.trim();
    if (!clean) return [];
    const init: RequestInit = {
      method: 'GET',
      headers: { 'AiFina-Version': '2026-10-01' },
      credentials: 'same-origin',
    };
    if (signal) init.signal = signal;
    const response = await bff.request(
      `/api/v2/bank/statements/attempts/${encodeURIComponent(clean)}/unprocessed?contractVersion=2.0`,
      init,
    );
    if (response.status === 404) return [];
    if (!isJsonContentType(response.headers.get('content-type'))) {
      throw HttpProblem.unexpectedContentType(response.status, readRequestId(response));
    }
    const parsed = parseWireJson(await response.text());
    const env = isRecordObj(parsed) && 'data' in parsed ? parsed['data'] : parsed;
    const list =
      Array.isArray(env)
        ? env
        : isRecordObj(env) && Array.isArray(env['items'])
          ? env['items']
          : isRecordObj(env) && Array.isArray(env['unprocessed'])
            ? env['unprocessed']
            : [];
    const result: UnprocessedStatementItem[] = [];
    for (let i = 0; i < list.length; i++) {
      const item = list[i];
      if (!isRecordObj(item)) continue;
      result.push({
        position: typeof item['position'] === 'number' ? item['position'] : i,
        reason: typeof item['reason'] === 'string' ? item['reason'] : 'pending_review',
        actionHint: typeof item['actionHint'] === 'string' ? item['actionHint'] : 'inspect',
      });
    }
    return result;
  },

  async saveCategoryProposal(txId, proposedAccountCode, idempotencyKey, signal) {
    const init: RequestInit = {
      method: 'POST',
      headers: {
        'AiFina-Version': '2026-10-01',
        'Content-Type': 'application/json',
        'Idempotency-Key': idempotencyKey,
      },
      body: JSON.stringify({ proposedAccountCode: proposedAccountCode.trim() }),
      credentials: 'same-origin',
    };
    if (signal) init.signal = signal;
    const response = await bff.request(
      `/api/v1/bank/transactions/${encodeURIComponent(txId)}/categorize`,
      init,
    );
    if (!isJsonContentType(response.headers.get('content-type'))) {
      throw HttpProblem.unexpectedContentType(response.status, readRequestId(response));
    }
    const parsed = parseWireJson(await response.text());
    const env = isRecordObj(parsed) && isRecordObj(parsed['data']) ? parsed['data'] : parsed;
    if (!isRecordObj(env)) throw new Error('Malformed categorize proposal response');
    const diffsRaw = Array.isArray(env['differences']) ? env['differences'] : [];
    const differences: Array<{ field: string; existing: unknown; proposed: unknown }> = [];
    for (const d of diffsRaw) {
      if (isRecordObj(d) && typeof d['field'] === 'string') {
        differences.push({
          field: d['field'],
          existing: d['existing'],
          proposed: d['proposed'],
        });
      }
    }
    return {
      aggregateId: typeof env['aggregateId'] === 'string' ? env['aggregateId'] : '',
      revision: typeof env['revision'] === 'number' ? env['revision'] : Number(env['revision']) || 1,
      status: typeof env['status'] === 'string' ? env['status'] : 'DRAFT',
      replayed: env['replayed'] === true,
      differences,
    };
  },
};
