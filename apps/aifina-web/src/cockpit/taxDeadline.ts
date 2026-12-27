import {
  formatMoneyDto,
  parseMoneyDto,
  type CurrencyCode,
  type MinorUnitsStr,
  type MoneyDto,
} from '../transport/apiClient';

export interface TaxDeadlineObligation {
  readonly id: string;
  readonly orgId: string | null;
  readonly label: string;
  readonly dueDay: string | null;
  readonly obligation: MoneyDto;
  readonly reserve: MoneyDto;
  readonly forecastTotal?: MoneyDto | null;
  readonly calendarConfirmed: boolean;
  readonly scheduledDays: readonly number[];
  readonly basisId: string | null;
  readonly basisLabel: string | null;
  readonly basisPageCount?: number | null;
  readonly permissionsVersion?: string | null;
  readonly policyEpoch?: number | null;
  readonly taxIncludedInForecast: true;
  readonly deductedOnce: true;
  readonly chiefCalcKey?: string | null;
}

export interface TaxDeadlineBasisPage {
  readonly deadlineId: string;
  readonly orgId: string | null;
  readonly page: number;
  readonly pageCount: number;
  readonly items: readonly TaxDeadlineBasisItem[];
  readonly hasMore: boolean;
  readonly nextCursor: string | null;
  readonly basisVersion: string | null;
}

export interface TaxDeadlineBasisItem {
  readonly id: string;
  readonly label: string;
  readonly date: string;
  readonly amount: MoneyDto;
  readonly kind?: string;
}

export interface TaxDeadlineQuery {
  readonly orgId?: string;
  readonly deadlineId?: string;
  readonly asOfDay?: string;
  readonly permissionsVersion?: string;
}

export interface TaxDeadlineBasisQuery {
  readonly orgId?: string;
  readonly deadlineId: string;
  readonly basisId: string;
  readonly cursor?: string | null;
  readonly page?: number;
}

export type TaxCoverageEvaluation =
  | {
      readonly status: 'calendar_unconfirmed';
      readonly promiseAllowed: false;
      readonly difference: null;
      readonly display: string;
      readonly detail: string;
    }
  | {
      readonly status: 'currency_mismatch';
      readonly promiseAllowed: false;
      readonly difference: null;
      readonly display: string;
      readonly detail: string;
    }
  | {
      readonly status: 'covered';
      readonly promiseAllowed: true;
      readonly difference: MoneyDto;
      readonly display: string;
      readonly detail: string;
    }
  | {
      readonly status: 'shortfall';
      readonly promiseAllowed: false;
      readonly difference: MoneyDto;
      readonly display: string;
      readonly detail: string;
    };

export type TaxDeadlineBasisState =
  | { readonly kind: 'idle' }
  | { readonly kind: 'loading'; readonly deadlineId: string; readonly basisId: string; readonly loadedCount: number }
  | {
      readonly kind: 'denied';
      readonly deadlineId: string;
      readonly basisId: string;
      readonly message: string;
      readonly supportRef?: string;
      readonly lastConfirmedVersion?: string;
    }
  | {
      readonly kind: 'error';
      readonly deadlineId: string;
      readonly basisId: string;
      readonly message: string;
      readonly supportRef?: string;
      readonly retryable: boolean;
    }
  | {
      readonly kind: 'ready';
      readonly deadlineId: string;
      readonly basisId: string;
      readonly items: readonly TaxDeadlineBasisItem[];
      readonly page: number;
      readonly pageCount: number;
      readonly hasMore: boolean;
      readonly nextCursor: string | null;
      readonly basisVersion: string | null;
      readonly loadingMore: boolean;
    };

export type TaxDeadlinePanelState =
  | { readonly kind: 'idle' }
  | { readonly kind: 'loading' }
  | { readonly kind: 'empty'; readonly message: string }
  | {
      readonly kind: 'error';
      readonly message: string;
      readonly supportRef?: string;
      readonly retryable: boolean;
    }
  | {
      readonly kind: 'ready';
      readonly deadline: TaxDeadlineObligation;
      readonly coverage: TaxCoverageEvaluation;
      readonly fromLegacyFallback: boolean;
    };

const SAFE_ID_RE = /^[A-Za-z0-9._:-]{1,96}$/;
const SAFE_DAY_RE = /^\d{4}-\d{2}-\d{2}$/;
const MONTHS_RU = [
  '',
  'января',
  'февраля',
  'марта',
  'апреля',
  'мая',
  'июня',
  'июля',
  'августа',
  'сентября',
  'октября',
  'ноября',
  'декабря',
] as const;

/** Format ISO business date (`YYYY-MM-DD`) in Russian (`26 декабря`). */
export function formatTaxDayRu(isoDay: string): string {
  if (!SAFE_DAY_RE.test(isoDay)) return isoDay;
  const parts = isoDay.split('-');
  const month = Number(parts[1]);
  const day = Number(parts[2]);
  const label = MONTHS_RU[month];
  if (!label || !Number.isInteger(day) || day < 1 || day > 31) return isoDay;
  return `${day} ${label}`;
}

/**
 * Exact BigInt tax reserve coverage check (Z187).
 * Never promises coverage when the company calendar is unconfirmed or currencies differ.
 */
export function evaluateTaxReserveCoverage(
  obligation: MoneyDto,
  reserve: MoneyDto,
  calendarConfirmed: boolean,
): TaxCoverageEvaluation {
  if (obligation.currency !== reserve.currency) {
    return {
      status: 'currency_mismatch',
      promiseAllowed: false,
      difference: null,
      display: 'Покрытие не подтверждается',
      detail: `Валюта обязательства (${obligation.currency}) не совпадает с валютой резерва (${reserve.currency}).`,
    };
  }
  if (!calendarConfirmed) {
    return {
      status: 'calendar_unconfirmed',
      promiseAllowed: false,
      difference: null,
      display: 'Срок не подтверждён',
      detail:
        'Календарь компании не подтверждён — обещание покрытия не выдаётся. Проверьте настройку календаря с бухгалтером.',
    };
  }
  const obMinor = BigInt(obligation.minor);
  const resMinor = BigInt(reserve.minor);
  const diffMinor = resMinor - obMinor;
  if (diffMinor >= 0n) {
    const difference: MoneyDto = {
      minor: diffMinor.toString() as MinorUnitsStr,
      currency: obligation.currency,
    };
    return {
      status: 'covered',
      promiseAllowed: true,
      difference,
      display: 'Покрыто',
      detail:
        diffMinor === 0n
          ? `Резерв ${formatMoneyDto(reserve)} полностью покрывает обязательство ${formatMoneyDto(obligation)}.`
          : `Резерв ${formatMoneyDto(reserve)} покрывает обязательство ${formatMoneyDto(obligation)} с запасом ${formatMoneyDto(difference)}.`,
    };
  }
  const shortageMinor = -diffMinor;
  const difference: MoneyDto = {
    minor: shortageMinor.toString() as MinorUnitsStr,
    currency: obligation.currency,
  };
  return {
    status: 'shortfall',
    promiseAllowed: false,
    difference,
    display: `Недостаёт ${formatMoneyDto(difference)}`,
    detail: `Для обязательства ${formatMoneyDto(obligation)} при резерве ${formatMoneyDto(reserve)} недостаёт ${formatMoneyDto(difference)}.`,
  };
}

/** Reject homonymous chief-accountant tax calculation keys inside owner views. */
export function isChiefTaxCalculationKey(key: string | null | undefined): boolean {
  if (!key) return false;
  const normalized = key.trim().toLowerCase();
  return (
    normalized === 'tax.calculation.run' ||
    normalized === 'tax.declaration.sign_submit' ||
    normalized === 'tax.ens_notification.prepare' ||
    normalized.includes('chief_accountant') ||
    normalized.includes('tax_calculation')
  );
}

export function extractTaxDeadlineFromBinding(
  binding: {
    readonly kind?: string;
    readonly value?: unknown;
    readonly scheduledDays?: readonly number[];
    readonly permissionsVersion?: string;
    readonly basisDocId?: string;
  } | null | undefined,
  orgId: string | null,
): TaxDeadlineObligation | null {
  if (!binding || binding.kind !== 'AxfSignalData') return null;
  let reserve: MoneyDto;
  try {
    reserve = parseMoneyDto(binding.value);
  } catch {
    return null;
  }
  const scheduledDays = Array.isArray(binding.scheduledDays)
    ? binding.scheduledDays.filter(n => Number.isInteger(n) && n >= 1 && n <= 31)
    : [];
  // Legacy `scheduledDays: [5, 25, 28]` are unconfirmed reference dates — never claim coverage.
  return {
    id: 'tax_reserve_nearest',
    orgId,
    label: 'Ближайшее налоговое обязательство (ЕНС)',
    dueDay: null,
    obligation: reserve,
    reserve,
    forecastTotal: null,
    calendarConfirmed: false,
    scheduledDays,
    basisId: binding.basisDocId && !isChiefTaxCalculationKey(binding.basisDocId) ? binding.basisDocId : null,
    basisLabel: binding.basisDocId ? 'Основание резерва (только чтение)' : null,
    permissionsVersion: binding.permissionsVersion ?? null,
    taxIncludedInForecast: true,
    deductedOnce: true,
  };
}

export function parseTaxDeadlineResponse(raw: unknown): TaxDeadlineObligation {
  if (!raw || typeof raw !== 'object') {
    throw new TypeError('aifina.tax.invalid_deadline_payload');
  }
  const env = raw as Record<string, unknown>;
  const rec =
    env['data'] && typeof env['data'] === 'object' ? (env['data'] as Record<string, unknown>) : env;
  const id = typeof rec['id'] === 'string' && SAFE_ID_RE.test(rec['id'].trim()) ? rec['id'].trim() : 'tax_deadline';
  const orgId = typeof rec['orgId'] === 'string' && rec['orgId'].trim() ? rec['orgId'].trim() : null;
  const label =
    typeof rec['label'] === 'string' && rec['label'].trim()
      ? rec['label'].trim()
      : 'Ближайшее налоговое обязательство';
  const dueRaw = typeof rec['dueDay'] === 'string' ? rec['dueDay'].trim() : '';
  const dueDay = dueRaw && SAFE_DAY_RE.test(dueRaw) ? dueRaw : null;
  const obligation = parseMoneyDto(rec['obligation']);
  const reserve = parseMoneyDto(rec['reserve']);
  let forecastTotal: MoneyDto | null = null;
  if (rec['forecastTotal'] !== undefined && rec['forecastTotal'] !== null) {
    forecastTotal = parseMoneyDto(rec['forecastTotal']);
  }
  const calendarConfirmed = rec['calendarConfirmed'] === true && dueDay !== null;
  const scheduledDays = Array.isArray(rec['scheduledDays'])
    ? rec['scheduledDays'].filter((v): v is number => typeof v === 'number' && Number.isInteger(v) && v >= 1 && v <= 31)
    : [];
  const rawBasisId = typeof rec['basisId'] === 'string' && rec['basisId'].trim() ? rec['basisId'].trim() : null;
  const basisId = rawBasisId && !isChiefTaxCalculationKey(rawBasisId) ? rawBasisId : null;
  const basisLabel =
    typeof rec['basisLabel'] === 'string' && rec['basisLabel'].trim() ? rec['basisLabel'].trim() : null;
  const basisPageCount =
    typeof rec['basisPageCount'] === 'number' && Number.isInteger(rec['basisPageCount']) && rec['basisPageCount'] >= 0
      ? rec['basisPageCount']
      : null;
  const permissionsVersion =
    typeof rec['permissionsVersion'] === 'string' && rec['permissionsVersion'].trim()
      ? rec['permissionsVersion'].trim()
      : null;
  const policyEpoch =
    typeof rec['policyEpoch'] === 'number' && Number.isInteger(rec['policyEpoch'])
      ? rec['policyEpoch']
      : null;
  const chiefCalcKey =
    typeof rec['chiefCalcKey'] === 'string' && rec['chiefCalcKey'].trim() ? rec['chiefCalcKey'].trim() : null;

  return {
    id,
    orgId,
    label,
    dueDay,
    obligation,
    reserve,
    forecastTotal,
    calendarConfirmed,
    scheduledDays,
    basisId,
    basisLabel,
    basisPageCount,
    permissionsVersion,
    policyEpoch,
    taxIncludedInForecast: true,
    deductedOnce: true,
    chiefCalcKey,
  };
}

export function parseTaxDeadlineBasisPage(raw: unknown): TaxDeadlineBasisPage {
  if (!raw || typeof raw !== 'object') {
    throw new TypeError('aifina.tax.invalid_basis_payload');
  }
  const env = raw as Record<string, unknown>;
  const rec =
    env['data'] && typeof env['data'] === 'object' ? (env['data'] as Record<string, unknown>) : env;
  const deadlineId = typeof rec['deadlineId'] === 'string' ? rec['deadlineId'].trim() : '';
  const orgId = typeof rec['orgId'] === 'string' && rec['orgId'].trim() ? rec['orgId'].trim() : null;
  const page = typeof rec['page'] === 'number' && Number.isInteger(rec['page']) && rec['page'] >= 1 ? rec['page'] : 1;
  const pageCount =
    typeof rec['pageCount'] === 'number' && Number.isInteger(rec['pageCount']) && rec['pageCount'] >= page
      ? rec['pageCount']
      : (typeof rec['totalPages'] === 'number' && Number.isInteger(rec['totalPages']) && rec['totalPages'] >= page
        ? rec['totalPages']
        : page);
  const rawItems = Array.isArray(rec['items']) ? rec['items'] : [];
  const items: TaxDeadlineBasisItem[] = rawItems.map((entry, idx) => {
    if (!entry || typeof entry !== 'object') {
      throw new TypeError(`aifina.tax.invalid_basis_item:${idx}`);
    }
    const r = entry as Record<string, unknown>;
    const itemId = typeof r['id'] === 'string' && r['id'].trim() ? r['id'].trim() : `item_${idx}`;
    const itemLabel = typeof r['label'] === 'string' && r['label'].trim() ? r['label'].trim() : itemId;
    const itemDate = typeof r['date'] === 'string' ? r['date'].trim() : '';
    const amount = parseMoneyDto(r['amount']);
    const kind = typeof r['kind'] === 'string' && r['kind'].trim() ? r['kind'].trim() : undefined;
    return {
      id: itemId,
      label: itemLabel,
      date: itemDate,
      amount,
      ...(kind ? { kind } : {}),
    };
  });
  const nextCursor =
    typeof rec['nextCursor'] === 'string' && rec['nextCursor'].trim() ? rec['nextCursor'].trim() : null;
  const hasMore = rec['hasMore'] === true || nextCursor !== null;
  const basisVersion =
    typeof rec['basisVersion'] === 'string' && rec['basisVersion'].trim() ? rec['basisVersion'].trim() : null;
  return {
    deadlineId,
    orgId,
    page,
    pageCount,
    items,
    hasMore,
    nextCursor,
    basisVersion,
  };
}

export function readTaxDeadlineRoute(
  search = typeof window !== 'undefined' ? window.location.search : '',
): { readonly deadlineId: string; readonly basisId: string } {
  const params = new URLSearchParams(search);
  const d = (params.get('deadline') ?? '').trim();
  const b = (params.get('basis') ?? '').trim();
  return {
    deadlineId: SAFE_ID_RE.test(d) ? d : '',
    basisId: SAFE_ID_RE.test(b) && !isChiefTaxCalculationKey(b) ? b : '',
  };
}

export function writeTaxDeadlineRoute(
  next: { readonly deadlineId?: string; readonly basisId?: string },
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  let changed = false;
  // Never store monetary figures in query string.
  for (const forbidden of ['obligation', 'reserve', 'amount', 'minor', 'deficit', 'shortfall', 'forecast']) {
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
  if ('deadlineId' in next) {
    sync('deadline', next.deadlineId && SAFE_ID_RE.test(next.deadlineId) ? next.deadlineId : '');
  }
  if ('basisId' in next) {
    sync(
      'basis',
      next.basisId && SAFE_ID_RE.test(next.basisId) && !isChiefTaxCalculationKey(next.basisId)
        ? next.basisId
        : '',
    );
  }
  if (changed) {
    const target = `${url.pathname}${url.search}${url.hash}`;
    if (mode === 'push') {
      window.history.pushState({ afTaxDeadline: url.searchParams.get('deadline') ?? '' }, '', target);
    } else {
      window.history.replaceState(window.history.state, '', target);
    }
  }
}

export function formatTaxMoney(money: MoneyDto): string {
  return formatMoneyDto(money);
}

export function isValidTaxCurrency(value: unknown): value is CurrencyCode {
  return typeof value === 'string' && /^[A-Z]{3}$/.test(value);
}
