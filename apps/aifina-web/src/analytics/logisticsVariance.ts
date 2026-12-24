import { formatMoneyDto, parseMoneyDto, type CurrencyCode, type MoneyDto } from '../transport/apiClient';

export interface LogisticsSourceRow {
  readonly id: string;
  readonly counterparty: string;
  readonly day: string;
  readonly amount: MoneyDto;
}

export interface LogisticsPeriodSnapshot {
  readonly id: string;
  readonly label: string;
  readonly startDay: string;
  readonly endDay: string;
  readonly expense: MoneyDto;
  readonly revenue: MoneyDto | null;
  readonly rows: readonly LogisticsSourceRow[];
}

export interface LogisticsVarianceAlert {
  readonly id: string;
  readonly orgId: string | null;
  readonly basisRef: string;
  readonly categoryKey: string;
  readonly currency: CurrencyCode;
  readonly title: string;
  readonly basePeriod: LogisticsPeriodSnapshot;
  readonly currentPeriod: LogisticsPeriodSnapshot;
}

export interface LogisticsVarianceQuery {
  readonly alertId?: string;
  readonly baseStart: string;
  readonly baseEnd: string;
  readonly currentStart: string;
  readonly currentEnd: string;
  readonly currency: CurrencyCode;
}

export interface LogisticsRouteState {
  readonly alertId: string;
  readonly baseStart: string;
  readonly baseEnd: string;
  readonly currentStart: string;
  readonly currentEnd: string;
  readonly currency: CurrencyCode | '';
}

export interface ShareEvaluation {
  readonly known: boolean;
  readonly basisPoints: bigint | null;
  readonly display: string;
  readonly reason: string | null;
}

export interface PeriodReconciliation {
  readonly matches: boolean;
  readonly rowsSum: MoneyDto;
  readonly difference: MoneyDto;
}

export type LogisticsComparisonResult =
  | {
      readonly comparable: false;
      readonly reasonCode:
        | 'invalid_period'
        | 'inverted_period'
        | 'unequal_duration'
        | 'currency_mismatch'
        | 'org_mismatch';
      readonly message: string;
      readonly baseDays: number | null;
      readonly currentDays: number | null;
    }
  | {
      readonly comparable: true;
      readonly currency: CurrencyCode;
      readonly durationDays: number;
      readonly basePeriod: LogisticsPeriodSnapshot;
      readonly currentPeriod: LogisticsPeriodSnapshot;
      readonly expenseDelta: MoneyDto;
      readonly baseShare: ShareEvaluation;
      readonly currentShare: ShareEvaluation;
      readonly shareChanged: boolean | null;
      readonly baseReconciliation: PeriodReconciliation;
      readonly currentReconciliation: PeriodReconciliation;
      readonly causalClaimAllowed: false;
      readonly disclaimer: string;
    };

const SAFE_DAY_RE = /^\d{4}-\d{2}-\d{2}$/;
const SAFE_ID_RE = /^[A-Za-z0-9._:-]{1,96}$/;
const SAFE_CURRENCY_RE = /^[A-Z]{3}$/;

const FORBIDDEN_AMOUNT_PARAMS = new Set([
  'minor',
  'amount',
  'amountMinor',
  'expense',
  'expenseMinor',
  'revenue',
  'revenueMinor',
  'delta',
  'deltaMinor',
  'share',
  'ratio',
  'sum',
  'total',
]);

function parseIsoDayUtcMs(iso: string): number | null {
  if (!SAFE_DAY_RE.test(iso)) return null;
  const parts = iso.split('-');
  const y = Number(parts[0]);
  const m = Number(parts[1]);
  const d = Number(parts[2]);
  if (!Number.isInteger(y) || !Number.isInteger(m) || !Number.isInteger(d)) return null;
  const ms = Date.UTC(y, m - 1, d);
  const check = new Date(ms);
  if (
    check.getUTCFullYear() !== y ||
    check.getUTCMonth() !== m - 1 ||
    check.getUTCDate() !== d
  ) {
    return null;
  }
  return ms;
}

export function inclusivePeriodDays(startDay: string, endDay: string): number | null {
  const startMs = parseIsoDayUtcMs(startDay);
  const endMs = parseIsoDayUtcMs(endDay);
  if (startMs === null || endMs === null || endMs < startMs) return null;
  return Math.round((endMs - startMs) / 86_400_000) + 1;
}

function assertCurrency(money: MoneyDto, expected: CurrencyCode, label: string): MoneyDto {
  if (money.currency !== expected) {
    throw new TypeError(`aifina.analytics.currency_mismatch:${label}:${money.currency}!=${expected}`);
  }
  return money;
}

function optionalString(raw: unknown): string | null {
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  return trimmed ? trimmed : null;
}

function parseSourceRow(raw: unknown, currency: CurrencyCode, label: string): LogisticsSourceRow {
  if (typeof raw !== 'object' || raw === null) {
    throw new TypeError(`aifina.analytics.invalid_source_row:${label}`);
  }
  const rec = raw as Record<string, unknown>;
  const id = optionalString(rec['id']);
  const counterparty = optionalString(rec['counterparty']);
  const day = typeof rec['day'] === 'string' ? rec['day'].trim() : '';
  if (!id || !counterparty || parseIsoDayUtcMs(day) === null) {
    throw new TypeError(`aifina.analytics.invalid_source_row:${label}`);
  }
  return {
    id,
    counterparty,
    day,
    amount: assertCurrency(parseMoneyDto(rec['amount']), currency, `${label}.amount`),
  };
}

function parsePeriod(
  raw: unknown,
  currency: CurrencyCode,
  label: string,
): LogisticsPeriodSnapshot {
  if (typeof raw !== 'object' || raw === null) {
    throw new TypeError(`aifina.analytics.invalid_period:${label}`);
  }
  const rec = raw as Record<string, unknown>;
  const id = optionalString(rec['id']) ?? label;
  const startDay = typeof rec['startDay'] === 'string' ? rec['startDay'].trim() : '';
  const endDay = typeof rec['endDay'] === 'string' ? rec['endDay'].trim() : '';
  if (parseIsoDayUtcMs(startDay) === null || parseIsoDayUtcMs(endDay) === null) {
    throw new TypeError(`aifina.analytics.invalid_period_date:${label}`);
  }
  const periodLabel = optionalString(rec['label']) ?? `${startDay} — ${endDay}`;
  const expense = assertCurrency(parseMoneyDto(rec['expense']), currency, `${label}.expense`);
  let revenue: MoneyDto | null = null;
  if (rec['revenue'] !== undefined && rec['revenue'] !== null) {
    revenue = assertCurrency(parseMoneyDto(rec['revenue']), currency, `${label}.revenue`);
  }
  const rows: LogisticsSourceRow[] = [];
  if (Array.isArray(rec['rows'])) {
    for (let i = 0; i < rec['rows'].length; i++) {
      rows.push(parseSourceRow(rec['rows'][i], currency, `${label}.rows[${i}]`));
    }
  }
  return { id, label: periodLabel, startDay, endDay, expense, revenue, rows };
}

export function parseLogisticsAlert(raw: unknown): LogisticsVarianceAlert {
  if (typeof raw !== 'object' || raw === null) {
    throw new TypeError('aifina.analytics.invalid_logistics_alert');
  }
  const env = raw as Record<string, unknown>;
  const rec =
    env['data'] && typeof env['data'] === 'object' ? (env['data'] as Record<string, unknown>) : env;
  const id = optionalString(rec['id']) ?? 'logistics_alert';
  const rawCurrency = typeof rec['currency'] === 'string' ? rec['currency'].trim().toUpperCase() : '';
  if (!SAFE_CURRENCY_RE.test(rawCurrency)) {
    throw new TypeError('aifina.core.invalid_iso4217_currency');
  }
  const currency = rawCurrency as CurrencyCode;
  const basisRef = optionalString(rec['basisRef']) ?? '';
  const categoryKey = optionalString(rec['categoryKey']) ?? 'logistics';
  const title = optionalString(rec['title']) ?? 'Изменение расходов на логистику';
  const basePeriod = parsePeriod(rec['basePeriod'], currency, 'basePeriod');
  const currentPeriod = parsePeriod(rec['currentPeriod'], currency, 'currentPeriod');
  return {
    id,
    orgId: optionalString(rec['orgId']),
    basisRef,
    categoryKey,
    currency,
    title,
    basePeriod,
    currentPeriod,
  };
}

/**
 * Exact BigInt share calculation in basis points (1% = 100 bps) using integer half-away-from-zero
 * rounding. Never divides by zero or missing/non-positive revenue.
 */
export function computeShareOfRevenue(
  expense: MoneyDto,
  revenue: MoneyDto | null,
): ShareEvaluation {
  if (revenue === null) {
    return {
      known: false,
      basisPoints: null,
      display: 'неизвестна',
      reason: 'Нет данных о выручке — доля не вычисляется.',
    };
  }
  if (expense.currency !== revenue.currency) {
    return {
      known: false,
      basisPoints: null,
      display: 'неизвестна',
      reason: 'Валюта расходов и выручки не совпадает — доля не вычисляется.',
    };
  }
  const denom = BigInt(revenue.minor);
  if (denom <= 0n) {
    return {
      known: false,
      basisPoints: null,
      display: 'неизвестна',
      reason:
        denom === 0n
          ? 'Выручка равна нулю — деление на ноль запрещено.'
          : 'Отрицательная выручка — доля не вычисляется.',
    };
  }
  const numer = BigInt(expense.minor) * 10_000n;
  const negative = numer < 0n;
  const absNumer = negative ? -numer : numer;
  const half = denom / 2n;
  const absBps = (absNumer + half) / denom;
  const signedBps = negative ? -absBps : absBps;
  const whole = absBps / 100n;
  const frac = absBps % 100n;
  const sign = negative && absBps > 0n ? '−' : '';
  const display =
    frac === 0n
      ? `${sign}${whole.toString()}%`
      : `${sign}${whole.toString()},${frac.toString().padStart(2, '0')}%`;
  return {
    known: true,
    basisPoints: signedBps,
    display,
    reason: null,
  };
}

export function reconcilePeriodRows(period: LogisticsPeriodSnapshot): PeriodReconciliation {
  let sum = 0n;
  for (const row of period.rows) {
    assertCurrency(row.amount, period.expense.currency, `reconcile:${period.id}:${row.id}`);
    sum += BigInt(row.amount.minor);
  }
  const target = BigInt(period.expense.minor);
  const diff = target - sum;
  return {
    matches: diff === 0n,
    rowsSum: { minor: sum.toString() as MoneyDto['minor'], currency: period.expense.currency },
    difference: { minor: diff.toString() as MoneyDto['minor'], currency: period.expense.currency },
  };
}

export function evaluateLogisticsComparison(
  alert: LogisticsVarianceAlert,
  expectedOrgId?: string,
): LogisticsComparisonResult {
  if (expectedOrgId && alert.orgId && alert.orgId !== expectedOrgId) {
    return {
      comparable: false,
      reasonCode: 'org_mismatch',
      message: 'Сведения относятся к другой организации. Сравнение остановлено.',
      baseDays: null,
      currentDays: null,
    };
  }
  const { basePeriod, currentPeriod } = alert;
  const baseDays = inclusivePeriodDays(basePeriod.startDay, basePeriod.endDay);
  const currentDays = inclusivePeriodDays(currentPeriod.startDay, currentPeriod.endDay);
  if (baseDays === null || currentDays === null) {
    return {
      comparable: false,
      reasonCode: 'invalid_period',
      message: 'Некорректные границы периода. Выберите корректные даты начала и окончания.',
      baseDays,
      currentDays,
    };
  }
  if (currentPeriod.startDay < basePeriod.startDay) {
    return {
      comparable: false,
      reasonCode: 'inverted_period',
      message:
        'Текущий период начинается раньше базового. Объяснение причины отключено — выберите сопоставимые периоды.',
      baseDays,
      currentDays,
    };
  }
  if (baseDays !== currentDays) {
    return {
      comparable: false,
      reasonCode: 'unequal_duration',
      message: `Периоды несопоставимы по длительности (${baseDays} дн. vs ${currentDays} дн.). Разница не объясняется причиной — выберите равные периоды.`,
      baseDays,
      currentDays,
    };
  }
  if (basePeriod.expense.currency !== currentPeriod.expense.currency) {
    return {
      comparable: false,
      reasonCode: 'currency_mismatch',
      message: 'Валюты сравниваемых периодов различаются. Сравнение остановлено.',
      baseDays,
      currentDays,
    };
  }

  const deltaMinor = BigInt(currentPeriod.expense.minor) - BigInt(basePeriod.expense.minor);
  const expenseDelta: MoneyDto = {
    minor: deltaMinor.toString() as MoneyDto['minor'],
    currency: alert.currency,
  };
  const baseShare = computeShareOfRevenue(basePeriod.expense, basePeriod.revenue);
  const currentShare = computeShareOfRevenue(currentPeriod.expense, currentPeriod.revenue);
  const shareChanged =
    baseShare.known && currentShare.known && baseShare.basisPoints !== null && currentShare.basisPoints !== null
      ? baseShare.basisPoints !== currentShare.basisPoints
      : null;

  return {
    comparable: true,
    currency: alert.currency,
    durationDays: baseDays,
    basePeriod,
    currentPeriod,
    expenseDelta,
    baseShare,
    currentShare,
    shareChanged,
    baseReconciliation: reconcilePeriodRows(basePeriod),
    currentReconciliation: reconcilePeriodRows(currentPeriod),
    causalClaimAllowed: false,
    disclaimer:
      'Совпадение трендов не доказывает причину. Сумма и доля в выручке рассчитаны отдельно без ИИ — сверьте исходные строки.',
  };
}

export function formatVarianceMoney(money: MoneyDto): string {
  const formatted = formatMoneyDto(money);
  return BigInt(money.minor) > 0n ? `+${formatted}` : formatted;
}

export function readLogisticsRoute(
  search = typeof window !== 'undefined' ? window.location.search : '',
): LogisticsRouteState {
  const params = new URLSearchParams(search);
  const rawAlert = (params.get('alertId') ?? '').trim();
  const rawBaseStart = (params.get('baseStart') ?? '').trim();
  const rawBaseEnd = (params.get('baseEnd') ?? '').trim();
  const rawCurrStart = (params.get('currStart') ?? '').trim();
  const rawCurrEnd = (params.get('currEnd') ?? '').trim();
  const rawCurrency = (params.get('currency') ?? '').trim().toUpperCase();
  return {
    alertId: SAFE_ID_RE.test(rawAlert) ? rawAlert : '',
    baseStart: SAFE_DAY_RE.test(rawBaseStart) ? rawBaseStart : '',
    baseEnd: SAFE_DAY_RE.test(rawBaseEnd) ? rawBaseEnd : '',
    currentStart: SAFE_DAY_RE.test(rawCurrStart) ? rawCurrStart : '',
    currentEnd: SAFE_DAY_RE.test(rawCurrEnd) ? rawCurrEnd : '',
    currency: SAFE_CURRENCY_RE.test(rawCurrency) ? (rawCurrency as CurrencyCode) : '',
  };
}

export function writeLogisticsRoute(
  next: Partial<LogisticsRouteState>,
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  let changed = false;

  for (const forbidden of FORBIDDEN_AMOUNT_PARAMS) {
    if (url.searchParams.has(forbidden)) {
      url.searchParams.delete(forbidden);
      changed = true;
    }
  }

  const sync = (key: string, value: string | undefined) => {
    const prev = url.searchParams.get(key) ?? '';
    const clean = value ?? '';
    if (clean !== prev) {
      if (clean) url.searchParams.set(key, clean);
      else url.searchParams.delete(key);
      changed = true;
    }
  };

  if ('alertId' in next) sync('alertId', next.alertId && SAFE_ID_RE.test(next.alertId) ? next.alertId : '');
  if ('baseStart' in next) sync('baseStart', next.baseStart && SAFE_DAY_RE.test(next.baseStart) ? next.baseStart : '');
  if ('baseEnd' in next) sync('baseEnd', next.baseEnd && SAFE_DAY_RE.test(next.baseEnd) ? next.baseEnd : '');
  if ('currentStart' in next) {
    sync('currStart', next.currentStart && SAFE_DAY_RE.test(next.currentStart) ? next.currentStart : '');
  }
  if ('currentEnd' in next) {
    sync('currEnd', next.currentEnd && SAFE_DAY_RE.test(next.currentEnd) ? next.currentEnd : '');
  }
  if ('currency' in next) {
    const upper = (next.currency ?? '').trim().toUpperCase();
    sync('currency', SAFE_CURRENCY_RE.test(upper) ? upper : '');
  }

  if (changed) {
    const target = `${url.pathname}${url.search}${url.hash}`;
    if (mode === 'push') {
      window.history.pushState({ afLogisticsAlert: url.searchParams.get('alertId') ?? '' }, '', target);
    } else {
      window.history.replaceState(window.history.state, '', target);
    }
  }
}
