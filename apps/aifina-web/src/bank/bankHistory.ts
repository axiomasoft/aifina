import type { CurrencyCode, MoneyDto } from '../transport/apiClient';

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
