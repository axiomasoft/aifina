import { parseMoneyDto, type CurrencyCode, type MoneyDto } from '../transport/apiClient';

export interface CashContinuityGap {
  readonly day: string;
  readonly previousClosing: MoneyDto;
  readonly currentOpening: MoneyDto;
}

export interface CashReconciliationBasis {
  readonly currency: CurrencyCode;
  readonly version: number;
  readonly snapshotId: string;
  readonly bankOpening: MoneyDto;
  readonly bankInflows: MoneyDto;
  readonly bankOutflows: MoneyDto;
  readonly bankClosing: MoneyDto;
  readonly bookClosing: MoneyDto;
  readonly restrictions: MoneyDto;
  readonly remainingRent: MoneyDto;
  readonly futureOutflows: MoneyDto;
  readonly lastConfirmedVersion?: string;
  readonly continuityGap?: CashContinuityGap | null;
  readonly missingBalancePairDate?: string | null;
  readonly authDenied?: boolean;
  readonly supportRef?: string;
}

export interface CashReconciliationSummary {
  readonly movementVariance: MoneyDto;
  readonly bookVariance: MoneyDto;
  readonly hasMovementVariance: boolean;
  readonly hasBookVariance: boolean;
  readonly hasContinuityGap: boolean;
  readonly hasMissingPair: boolean;
  readonly needsReconciliation: boolean;
  readonly forecastConfident: boolean;
}

export type CashBasisAccessState =
  | { readonly kind: 'idle' }
  | { readonly kind: 'loading'; readonly sourceId: string }
  | {
      readonly kind: 'allowed';
      readonly sourceId: string;
      readonly version: string;
      readonly title: string;
      readonly amount: MoneyDto;
      readonly note?: string;
    }
  | {
      readonly kind: 'denied';
      readonly sourceId: string;
      readonly lastConfirmedVersion?: string;
      readonly message: string;
      readonly supportRef?: string;
    }
  | {
      readonly kind: 'snapshot_changed';
      readonly expectedSnapshotId: string;
      readonly actualSnapshotId: string;
      readonly targetDay: string;
    };

function assertSameCurrency(money: MoneyDto, expected: CurrencyCode, label: string): MoneyDto {
  if (money.currency !== expected) {
    throw new TypeError(`aifina.treasury.currency_mismatch:${label}:${money.currency}!=${expected}`);
  }
  return money;
}

/**
 * Lossless BigInt bank reconciliation math matching `aifina-treasury/src/reconciler.rs`:
 * - movementVariance = bankOpening + bankInflows - bankOutflows - bankClosing
 * - bookVariance     = bankClosing - bookClosing
 * Never uses JS floating-point arithmetic.
 */
export function computeBankReconciliation(
  basis: CashReconciliationBasis,
): CashReconciliationSummary {
  const c = basis.currency;
  const opening = BigInt(assertSameCurrency(basis.bankOpening, c, 'bankOpening').minor);
  const inflows = BigInt(assertSameCurrency(basis.bankInflows, c, 'bankInflows').minor);
  const outflows = BigInt(assertSameCurrency(basis.bankOutflows, c, 'bankOutflows').minor);
  const closing = BigInt(assertSameCurrency(basis.bankClosing, c, 'bankClosing').minor);
  const book = BigInt(assertSameCurrency(basis.bookClosing, c, 'bookClosing').minor);
  assertSameCurrency(basis.restrictions, c, 'restrictions');
  assertSameCurrency(basis.remainingRent, c, 'remainingRent');
  assertSameCurrency(basis.futureOutflows, c, 'futureOutflows');
  if (basis.continuityGap) {
    assertSameCurrency(basis.continuityGap.previousClosing, c, 'continuityGap.previousClosing');
    assertSameCurrency(basis.continuityGap.currentOpening, c, 'continuityGap.currentOpening');
  }

  const movementMinor = opening + inflows - outflows - closing;
  const bookMinor = closing - book;
  const hasMovementVariance = movementMinor !== 0n;
  const hasBookVariance = bookMinor !== 0n;
  const hasContinuityGap = Boolean(basis.continuityGap);
  const hasMissingPair = Boolean(basis.missingBalancePairDate);
  const needsReconciliation =
    hasMovementVariance || hasBookVariance || hasContinuityGap || hasMissingPair;

  return {
    movementVariance: { minor: movementMinor.toString() as MoneyDto['minor'], currency: c },
    bookVariance: { minor: bookMinor.toString() as MoneyDto['minor'], currency: c },
    hasMovementVariance,
    hasBookVariance,
    hasContinuityGap,
    hasMissingPair,
    needsReconciliation,
    forecastConfident: !needsReconciliation && !basis.authDenied,
  };
}

/**
 * Accepts a reconciliation update only if its version is strictly newer than the currently
 * confirmed version (or same version if none yet). Stale out-of-order replies never overwrite
 * a newer correction.
 */
export function selectMonotonicReconciliationBasis(
  current: CashReconciliationBasis | null,
  incoming: CashReconciliationBasis,
): CashReconciliationBasis {
  if (!current) return incoming;
  if (incoming.version < current.version) return current;
  return incoming;
}

export function parseCashReconciliationBasis(raw: unknown): CashReconciliationBasis {
  if (typeof raw !== 'object' || raw === null) {
    throw new TypeError('aifina.treasury.invalid_reconciliation_basis');
  }
  const rec = raw as Record<string, unknown>;
  const currency = typeof rec['currency'] === 'string' ? (rec['currency'].trim().toUpperCase() as CurrencyCode) : ('' as CurrencyCode);
  if (!/^[A-Z]{3}$/.test(currency)) {
    throw new TypeError('aifina.core.invalid_iso4217_currency');
  }
  const version = typeof rec['version'] === 'number' && Number.isInteger(rec['version']) && rec['version'] >= 0
    ? rec['version']
    : 0;
  const snapshotId = typeof rec['snapshotId'] === 'string' ? rec['snapshotId'].trim() : '';
  const money = (key: string): MoneyDto =>
    assertSameCurrency(parseMoneyDto(rec[key]), currency, key);
  const rawGap = rec['continuityGap'];
  const continuityGap: CashContinuityGap | null =
    rawGap && typeof rawGap === 'object'
      ? {
          day: String((rawGap as Record<string, unknown>)['day'] ?? '').trim(),
          previousClosing: assertSameCurrency(
            parseMoneyDto((rawGap as Record<string, unknown>)['previousClosing']),
            currency,
            'continuityGap.previousClosing',
          ),
          currentOpening: assertSameCurrency(
            parseMoneyDto((rawGap as Record<string, unknown>)['currentOpening']),
            currency,
            'continuityGap.currentOpening',
          ),
        }
      : null;

  const lastConfirmedVersion =
    typeof rec['lastConfirmedVersion'] === 'string' && rec['lastConfirmedVersion'].trim()
      ? rec['lastConfirmedVersion'].trim()
      : undefined;
  const missingBalancePairDate =
    typeof rec['missingBalancePairDate'] === 'string' && rec['missingBalancePairDate'].trim()
      ? rec['missingBalancePairDate'].trim()
      : null;
  const supportRef =
    typeof rec['supportRef'] === 'string' && rec['supportRef'].trim()
      ? rec['supportRef'].trim()
      : undefined;

  return {
    currency,
    version,
    snapshotId,
    bankOpening: money('bankOpening'),
    bankInflows: money('bankInflows'),
    bankOutflows: money('bankOutflows'),
    bankClosing: money('bankClosing'),
    bookClosing: money('bookClosing'),
    restrictions: money('restrictions'),
    remainingRent: money('remainingRent'),
    futureOutflows: money('futureOutflows'),
    continuityGap,
    missingBalancePairDate,
    authDenied: rec['authDenied'] === true,
    ...(lastConfirmedVersion ? { lastConfirmedVersion } : {}),
    ...(supportRef ? { supportRef } : {}),
  };
}
