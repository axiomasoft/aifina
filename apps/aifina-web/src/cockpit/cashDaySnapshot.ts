import { formatMoneyDto, parseMoneyDto, type CurrencyCode, type MoneyDto } from '../transport/apiClient';
import { parseCashReconciliationBasis, type CashReconciliationBasis } from './bankExplanation';
import { parseServerDayComposition, type ServerDayComposition } from './ownerSignalTargets';

export {
  extractOwnerSignalDetails,
  parseServerDayComposition,
  type OwnerSignalActionTarget,
  type OwnerSignalDatedAmount,
  type OwnerSignalDetails,
  type ServerDayComposition,
} from './ownerSignalTargets';

export type CashDayKind = 'first_gap' | 'minimum' | 'day';

export interface CashDayRouteState {
  readonly asOfDay: string;
  readonly day: string;
  readonly snapshotId: string;
  readonly horizonDays: 30 | 90 | null;
  readonly currency: CurrencyCode | '';
  readonly dayKind: CashDayKind | '';
  readonly period: string;
}

export interface ForecastSnapshotQuery {
  readonly asOfDay: string;
  readonly horizonDays: 30 | 90;
  readonly currency: CurrencyCode;
  readonly snapshotId?: string;
}

export interface ForecastQuantiles {
  readonly p10: MoneyDto;
  readonly p50: MoneyDto;
  readonly p90: MoneyDto;
}

export interface ForecastDayPoint {
  readonly day: string;
  readonly p10: MoneyDto;
  readonly p50: MoneyDto;
  readonly p90: MoneyDto;
}

export interface ForecastTraceEntry {
  readonly day: string;
  readonly sourceId: string | null;
  readonly sourceVersion?: string | null;
  readonly basisKind?: 'applied_request' | 'one_off_service' | 'planned' | string | null;
  readonly accessDenied?: boolean;
  readonly reason: string;
  readonly contribution: ForecastQuantiles;
}

export interface ForecastSnapshot {
  readonly id: string;
  readonly orgId: string | null;
  readonly permissionsVersion: string | null;
  readonly policyEpoch: number | null;
  readonly freshness: string | null;
  readonly asOfDay: string;
  readonly horizonDays: 30 | 90;
  readonly currency: CurrencyCode;
  readonly freeCashB0: MoneyDto;
  readonly ensUpcomingReserve: MoneyDto;
  readonly minBalance: ForecastQuantiles;
  readonly firstGapDays: readonly [string | null, string | null, string | null];
  readonly minimumDay?: string | null;
  readonly serverDayComposition?: ServerDayComposition | null;
  readonly reconciliationBasis?: CashReconciliationBasis | null;
  readonly dailySeries: readonly ForecastDayPoint[];
  readonly narrativeSummaryRu: string;
  readonly drilldownTrace: readonly ForecastTraceEntry[];
  readonly legacyBare: boolean;
}

export interface CashDayFacts {
  readonly day: string;
  readonly opening: MoneyDto;
  readonly closing: MoneyDto;
  readonly netFlow: MoneyDto;
  readonly flows: readonly ForecastTraceEntry[];
}

export interface CashDayExpectation {
  readonly snapshotId?: string;
  readonly orgId?: string;
  readonly currency?: string;
  readonly asOfDay?: string;
  readonly horizonDays?: 30 | 90 | null;
  readonly permissionsVersion?: string;
  readonly policyEpoch?: number | null;
  readonly day?: string;
}

export type CashDayVerification =
  | {
      readonly status: 'ok';
      readonly snapshot: ForecastSnapshot;
      readonly day: string;
      readonly facts: CashDayFacts | null;
      readonly firstGapDay: string | null;
      readonly minimumDay: string | null;
      readonly minimumAmount: MoneyDto;
      readonly firstGapAmount: MoneyDto | null;
    }
  | {
      readonly status: 'snapshot_changed';
      readonly expectedId: string;
      readonly actualId: string;
      readonly latest: ForecastSnapshot;
    }
  | {
      readonly status: 'org_mismatch';
      readonly message: string;
    }
  | {
      readonly status: 'permissions_changed';
      readonly expectedVersion: string;
      readonly actualVersion: string;
      readonly message: string;
    }
  | {
      readonly status: 'currency_mismatch';
      readonly message: string;
    }
  | {
      readonly status: 'context_mismatch';
      readonly message: string;
    }
  | {
      readonly status: 'day_missing';
      readonly snapshot: ForecastSnapshot;
      readonly day: string;
      readonly firstGapDay: string | null;
      readonly minimumDay: string | null;
      readonly message: string;
    };

export interface CashDayDrilldownTarget {
  readonly signalId: string;
  readonly day: string;
  readonly dayKind: CashDayKind;
  readonly snapshotId: string;
  readonly asOfDay: string;
  readonly horizonDays: 30 | 90;
  readonly currency: CurrencyCode;
  readonly permissionsVersion?: string;
}

const SAFE_DAY_RE = /^\d{4}-\d{2}-\d{2}$/;
const SAFE_ID_RE = /^[A-Za-z0-9._:-]{1,96}$/;
const SAFE_CURRENCY_RE = /^[A-Z]{3}$/;
const SAFE_PERIOD_RE = /^[\p{L}\p{N}._:\s—–-]{1,64}$/u;

/** Forbidden URL query parameters: monetary amounts must never travel in addresses. */
const FORBIDDEN_AMOUNT_PARAMS = new Set([
  'minor',
  'amount',
  'amountMinor',
  'opening',
  'openingMinor',
  'minimum',
  'minimumMinor',
  'sum',
  'sumMinor',
  'balance',
  'balanceMinor',
  'flow',
  'flowMinor',
  'total',
  'totalMinor',
  'gap',
  'gapMinor',
  'deficit',
  'deficitMinor',
]);

const RU_MONTHS_GENITIVE: readonly string[] = [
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
];

export function formatCashDayRu(isoDay: string): string {
  if (!SAFE_DAY_RE.test(isoDay)) return isoDay;
  const parts = isoDay.split('-');
  const monthIdx = Number(parts[1]) - 1;
  const dayNum = Number(parts[2]);
  const monthName = RU_MONTHS_GENITIVE[monthIdx];
  if (!monthName || !Number.isInteger(dayNum) || dayNum < 1 || dayNum > 31) {
    return isoDay;
  }
  return `${dayNum} ${monthName}`;
}

export function isValidIsoDay(raw: string): boolean {
  return SAFE_DAY_RE.test(raw);
}

export function parseCashDayKind(raw: string | null | undefined): CashDayKind | '' {
  if (raw === 'first_gap' || raw === 'minimum' || raw === 'day') return raw;
  return '';
}

/**
 * Reads addressable cash-day state from URL query string.
 * Monetary amount parameters are intentionally ignored so amounts never drive state from URLs.
 */
export function readCashDayRoute(
  search = typeof window !== 'undefined' ? window.location.search : '',
): CashDayRouteState {
  const params = new URLSearchParams(search);
  const rawAsOf = (params.get('asOfDay') ?? '').trim();
  const rawDay = (params.get('day') ?? '').trim();
  const rawSnap = (params.get('snapshotId') ?? '').trim();
  const rawHorizon = (params.get('horizonDays') ?? '').trim();
  const rawCurrency = (params.get('currency') ?? '').trim().toUpperCase();
  const rawKind = (params.get('dayKind') ?? '').trim();
  const rawPeriod = (params.get('period') ?? '').trim();

  const horizonDays: 30 | 90 | null = rawHorizon === '30' ? 30 : rawHorizon === '90' ? 90 : null;
  return {
    asOfDay: SAFE_DAY_RE.test(rawAsOf) ? rawAsOf : '',
    day: SAFE_DAY_RE.test(rawDay) ? rawDay : '',
    snapshotId: SAFE_ID_RE.test(rawSnap) ? rawSnap : '',
    horizonDays,
    currency: SAFE_CURRENCY_RE.test(rawCurrency) ? (rawCurrency as CurrencyCode) : '',
    dayKind: parseCashDayKind(rawKind),
    period: SAFE_PERIOD_RE.test(rawPeriod) ? rawPeriod : '',
  };
}

/**
 * Writes addressable cash-day parameters to URL without storing any monetary amounts.
 * Actively removes forbidden amount query params if present.
 */
export function writeCashDayRoute(
  next: Partial<{
    asOfDay: string;
    day: string;
    snapshotId: string;
    horizonDays: 30 | 90 | null;
    currency: string;
    dayKind: CashDayKind | '';
    period: string;
  }>,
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

  const syncParam = (key: string, value: string | undefined) => {
    const prev = url.searchParams.get(key) ?? '';
    const clean = value ?? '';
    if (clean !== prev) {
      if (clean) url.searchParams.set(key, clean);
      else url.searchParams.delete(key);
      changed = true;
    }
  };

  if ('asOfDay' in next) {
    const val = next.asOfDay && SAFE_DAY_RE.test(next.asOfDay) ? next.asOfDay : '';
    syncParam('asOfDay', val);
  }
  if ('day' in next) {
    const val = next.day && SAFE_DAY_RE.test(next.day) ? next.day : '';
    syncParam('day', val);
  }
  if ('snapshotId' in next) {
    const val = next.snapshotId && SAFE_ID_RE.test(next.snapshotId) ? next.snapshotId : '';
    syncParam('snapshotId', val);
  }
  if ('horizonDays' in next) {
    const val = next.horizonDays === 30 || next.horizonDays === 90 ? String(next.horizonDays) : '';
    syncParam('horizonDays', val);
  }
  if ('currency' in next) {
    const upper = (next.currency ?? '').trim().toUpperCase();
    syncParam('currency', SAFE_CURRENCY_RE.test(upper) ? upper : '');
  }
  if ('dayKind' in next) {
    syncParam('dayKind', parseCashDayKind(next.dayKind));
  }
  if ('period' in next) {
    const p = (next.period ?? '').trim();
    syncParam('period', SAFE_PERIOD_RE.test(p) ? p : '');
  }

  if (changed) {
    const target = `${url.pathname}${url.search}${url.hash}`;
    const state = {
      ...(typeof window.history.state === 'object' && window.history.state !== null
        ? (window.history.state as Record<string, unknown>)
        : {}),
      afCashDay: url.searchParams.get('day') ?? '',
      afCashSnapshotId: url.searchParams.get('snapshotId') ?? '',
      afCashDayKind: url.searchParams.get('dayKind') ?? '',
    };
    if (mode === 'push') window.history.pushState(state, '', target);
    else window.history.replaceState(state, '', target);
  }
}

/**
 * Matches `crates/aifina-treasury/src/forecast/query.rs::CashGapForecastReadQuery`:
 * accepts `asOfDay`, `horizonDays`, `currency`, and optional pinned `snapshotId`.
 */
export function buildForecastQueryString(query: ForecastSnapshotQuery): string {
  const params = new URLSearchParams();
  params.set('asOfDay', query.asOfDay);
  params.set('horizonDays', String(query.horizonDays));
  params.set('currency', query.currency);
  const sid = query.snapshotId?.trim();
  if (sid) {
    params.set('snapshotId', sid);
  }
  return params.toString();
}

function assertCurrency(money: MoneyDto, expected: CurrencyCode, label: string): MoneyDto {
  if (money.currency !== expected) {
    throw new TypeError(`aifina.treasury.currency_mismatch:${label}:${money.currency}!=${expected}`);
  }
  return money;
}

function parseQuantiles(raw: unknown, currency: CurrencyCode, label: string): ForecastQuantiles {
  if (typeof raw !== 'object' || raw === null) {
    throw new TypeError(`aifina.treasury.invalid_quantiles:${label}`);
  }
  const rec = raw as Record<string, unknown>;
  return {
    p10: assertCurrency(parseMoneyDto(rec['p10']), currency, `${label}.p10`),
    p50: assertCurrency(parseMoneyDto(rec['p50']), currency, `${label}.p50`),
    p90: assertCurrency(parseMoneyDto(rec['p90']), currency, `${label}.p90`),
  };
}

function optionalSafeString(raw: unknown): string | null {
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  return trimmed ? trimmed : null;
}

export function parseForecastSnapshot(raw: unknown): ForecastSnapshot {
  if (typeof raw !== 'object' || raw === null) {
    throw new TypeError('aifina.treasury.invalid_forecast_snapshot');
  }
  const env = raw as Record<string, unknown>;
  const rec = env['data'] && typeof env['data'] === 'object' ? (env['data'] as Record<string, unknown>) : env;
  const meta = env['meta'] && typeof env['meta'] === 'object' ? (env['meta'] as Record<string, unknown>) : null;

  const rawCurrency = typeof rec['currency'] === 'string' ? rec['currency'].trim().toUpperCase() : '';
  if (!SAFE_CURRENCY_RE.test(rawCurrency)) {
    throw new TypeError('aifina.core.invalid_iso4217_currency');
  }
  const currency = rawCurrency as CurrencyCode;

  const rawAsOf = typeof rec['asOfDay'] === 'string' ? rec['asOfDay'].trim() : '';
  if (!SAFE_DAY_RE.test(rawAsOf)) {
    throw new TypeError('aifina.treasury.invalid_as_of_day');
  }

  const rawHorizon = rec['horizonDays'];
  const horizonDays: 30 | 90 = rawHorizon === 90 ? 90 : 30;
  if (rawHorizon !== undefined && rawHorizon !== 30 && rawHorizon !== 90) {
    throw new TypeError('aifina.treasury.invalid_horizon_days');
  }

  const rawId = optionalSafeString(rec['id']);
  const legacyBare = rawId === null;
  const id = rawId ?? '';

  const freeCashB0 = assertCurrency(parseMoneyDto(rec['freeCashB0']), currency, 'freeCashB0');
  const ensUpcomingReserve = assertCurrency(
    parseMoneyDto(rec['ensUpcomingReserve']),
    currency,
    'ensUpcomingReserve',
  );
  const minBalance = parseQuantiles(rec['minBalance'], currency, 'minBalance');

  const rawFirstGaps = Array.isArray(rec['firstGapDays']) ? rec['firstGapDays'] : [];
  const gapAt = (idx: number): string | null => {
    const val = rawFirstGaps[idx];
    return typeof val === 'string' && SAFE_DAY_RE.test(val) ? val : null;
  };
  const firstGapDays: readonly [string | null, string | null, string | null] = [
    gapAt(0),
    gapAt(1),
    gapAt(2),
  ];

  const dailySeries: ForecastDayPoint[] = [];
  if (Array.isArray(rec['dailySeries'])) {
    for (let i = 0; i < rec['dailySeries'].length; i++) {
      const item = rec['dailySeries'][i];
      if (typeof item !== 'object' || item === null) continue;
      const row = item as Record<string, unknown>;
      const day = typeof row['day'] === 'string' ? row['day'].trim() : '';
      if (!SAFE_DAY_RE.test(day)) {
        throw new TypeError(`aifina.treasury.invalid_series_day:${i}`);
      }
      dailySeries.push({
        day,
        p10: assertCurrency(parseMoneyDto(row['p10']), currency, `dailySeries[${i}].p10`),
        p50: assertCurrency(parseMoneyDto(row['p50']), currency, `dailySeries[${i}].p50`),
        p90: assertCurrency(parseMoneyDto(row['p90']), currency, `dailySeries[${i}].p90`),
      });
    }
  }

  const drilldownTrace: ForecastTraceEntry[] = [];
  if (Array.isArray(rec['drilldownTrace'])) {
    for (let i = 0; i < rec['drilldownTrace'].length; i++) {
      const item = rec['drilldownTrace'][i];
      if (typeof item !== 'object' || item === null) continue;
      const row = item as Record<string, unknown>;
      const day = typeof row['day'] === 'string' ? row['day'].trim() : '';
      if (!SAFE_DAY_RE.test(day)) {
        throw new TypeError(`aifina.treasury.invalid_trace_day:${i}`);
      }
      const sourceVersion = optionalSafeString(row['sourceVersion']);
      const basisKind = optionalSafeString(row['basisKind']);
      drilldownTrace.push({
        day,
        sourceId: optionalSafeString(row['sourceId']),
        ...(sourceVersion ? { sourceVersion } : {}),
        ...(basisKind ? { basisKind } : {}),
        ...(row['accessDenied'] === true ? { accessDenied: true } : {}),
        reason: typeof row['reason'] === 'string' ? row['reason'] : 'unknown',
        contribution: parseQuantiles(row['contribution'], currency, `drilldownTrace[${i}].contribution`),
      });
    }
  }

  const rawMetaEpoch = meta ? meta['policyEpoch'] : undefined;
  const policyEpoch =
    typeof rawMetaEpoch === 'number' && Number.isInteger(rawMetaEpoch) && rawMetaEpoch >= 0
      ? rawMetaEpoch
      : typeof rec['policyEpoch'] === 'number' && Number.isInteger(rec['policyEpoch']) && rec['policyEpoch'] >= 0
        ? rec['policyEpoch']
        : null;
  const metaEpoch =
    rawMetaEpoch !== undefined && rawMetaEpoch !== null
      ? `epoch:${String(rawMetaEpoch)}`
      : null;
  const minimumDay = optionalSafeString(rec['minimumDay']);
  const serverDayComposition = parseServerDayComposition(rec['dayComposition']);
  const rawReconciliationBasis = rec['reconciliationBasis'];
  const reconciliationBasis =
    rawReconciliationBasis !== undefined && rawReconciliationBasis !== null
      ? parseCashReconciliationBasis(rawReconciliationBasis)
      : null;
  if (reconciliationBasis && reconciliationBasis.currency !== currency) {
    throw new TypeError(
      `aifina.treasury.currency_mismatch:reconciliationBasis:${reconciliationBasis.currency}!=${currency}`,
    );
  }

  return {
    id,
    orgId: optionalSafeString(rec['orgId']),
    permissionsVersion: optionalSafeString(rec['permissionsVersion']) ?? metaEpoch,
    policyEpoch,
    freshness: optionalSafeString(rec['freshness']),
    asOfDay: rawAsOf,
    horizonDays,
    currency,
    freeCashB0,
    ensUpcomingReserve,
    minBalance,
    firstGapDays,
    ...(minimumDay && SAFE_DAY_RE.test(minimumDay) ? { minimumDay } : {}),
    ...(serverDayComposition ? { serverDayComposition } : {}),
    ...(reconciliationBasis ? { reconciliationBasis } : {}),
    dailySeries,
    narrativeSummaryRu: typeof rec['narrativeSummaryRu'] === 'string' ? rec['narrativeSummaryRu'] : '',
    drilldownTrace,
    legacyBare,
  };
}

/** Lossless BigInt sum of minor units for a single currency (consistency check / legacy fallback). */
export function sumMoneyMinor(items: readonly MoneyDto[], currency: CurrencyCode): MoneyDto {
  let total = 0n;
  for (const item of items) {
    assertCurrency(item, currency, 'sumMoneyMinor');
    total += BigInt(item.minor);
  }
  return {
    minor: total.toString() as MoneyDto['minor'],
    currency,
  };
}

/** First negative p50 day strictly after `asOfDay` (prefers Rust `firstGapDays[1]` / `serverDayComposition`). */
export function resolveFirstGapDay(snapshot: ForecastSnapshot): string | null {
  if (snapshot.serverDayComposition?.firstGapDay) return snapshot.serverDayComposition.firstGapDay;
  if (snapshot.firstGapDays[1]) return snapshot.firstGapDays[1];
  for (const point of snapshot.dailySeries) {
    if (point.day > snapshot.asOfDay && BigInt(point.p50.minor) < 0n) {
      return point.day;
    }
  }
  return null;
}

/** Minimum p50 day (prefers Rust `minimumDay` / `serverDayComposition.minimumDay`; scans series only for legacy payloads). */
export function resolveMinimumDay(snapshot: ForecastSnapshot): string | null {
  if (snapshot.serverDayComposition?.minimumDay) return snapshot.serverDayComposition.minimumDay;
  if (snapshot.minimumDay) return snapshot.minimumDay;
  let best: ForecastDayPoint | null = null;
  for (const point of snapshot.dailySeries) {
    if (
      !best ||
      BigInt(point.p50.minor) < BigInt(best.p50.minor) ||
      (BigInt(point.p50.minor) === BigInt(best.p50.minor) && point.day < best.day)
    ) {
      best = point;
    }
  }
  return best?.day ?? null;
}

export function extractDayFacts(snapshot: ForecastSnapshot, targetDay: string): CashDayFacts | null {
  if (!targetDay) return null;
  const flows = snapshot.drilldownTrace.filter(entry => entry.day === targetDay);
  const srv = snapshot.serverDayComposition;
  if (srv && srv.day === targetDay && srv.snapshotId === snapshot.id && srv.currency === snapshot.currency) {
    return {
      day: targetDay,
      opening: srv.dayOpeningBalance,
      closing: srv.dayCloseP50,
      netFlow: srv.dayNetFlow,
      flows,
    };
  }
  const idx = snapshot.dailySeries.findIndex(p => p.day === targetDay);
  if (idx < 0) return null;
  const point = snapshot.dailySeries[idx]!;
  const netFlow = sumMoneyMinor(
    flows.map(f => f.contribution.p50),
    snapshot.currency,
  );
  const opening = idx > 0 ? snapshot.dailySeries[idx - 1]!.p50 : snapshot.freeCashB0;
  return {
    day: targetDay,
    opening,
    closing: point.p50,
    netFlow,
    flows,
  };
}

/**
 * Verifies that a loaded forecast snapshot matches the expected org, permissions, currency,
 * calculation date, horizon, snapshot id, and selected day. Never auto-substitutes a missing day
 * or silently mixes versions.
 */
export function verifyCashDaySnapshot(
  snapshot: ForecastSnapshot,
  expected: CashDayExpectation = {},
): CashDayVerification {
  if (expected.orgId && snapshot.orgId && snapshot.orgId !== expected.orgId) {
    return {
      status: 'org_mismatch',
      message: 'Снимок относится к другой организации. Раскрытие остановлено.',
    };
  }
  if (expected.permissionsVersion) {
    if (!snapshot.permissionsVersion) {
      return {
        status: 'permissions_changed',
        expectedVersion: expected.permissionsVersion,
        actualVersion: 'unproven',
        message: `Версия прав не подтверждена сервером (ожидалась ${expected.permissionsVersion}). Раскрытие остановлено.`,
      };
    }
    if (snapshot.permissionsVersion !== expected.permissionsVersion) {
      return {
        status: 'permissions_changed',
        expectedVersion: expected.permissionsVersion,
        actualVersion: snapshot.permissionsVersion,
        message: `Версия прав изменилась (${expected.permissionsVersion} → ${snapshot.permissionsVersion}). Требуется полное обновление.`,
      };
    }
  }
  if (
    expected.policyEpoch !== undefined &&
    expected.policyEpoch !== null &&
    (snapshot.policyEpoch === null || snapshot.policyEpoch !== expected.policyEpoch)
  ) {
    return {
      status: 'permissions_changed',
      expectedVersion: `epoch:${expected.policyEpoch}`,
      actualVersion: snapshot.policyEpoch === null ? 'unproven' : `epoch:${snapshot.policyEpoch}`,
      message: `Эпоха прав изменилась или не подтверждена (${expected.policyEpoch} → ${snapshot.policyEpoch ?? 'не указана'}). Требуется полное обновление.`,
    };
  }
  if (expected.currency && snapshot.currency !== expected.currency) {
    return {
      status: 'currency_mismatch',
      message: `Валюта снимка не совпадает с ожидаемой (${snapshot.currency} ≠ ${expected.currency}).`,
    };
  }
  if (expected.asOfDay && snapshot.asOfDay !== expected.asOfDay) {
    return {
      status: 'context_mismatch',
      message: `Дата расчёта снимка не совпадает (${snapshot.asOfDay} ≠ ${expected.asOfDay}).`,
    };
  }
  if (expected.horizonDays && snapshot.horizonDays !== expected.horizonDays) {
    return {
      status: 'context_mismatch',
      message: `Горизонт снимка не совпадает (${snapshot.horizonDays} ≠ ${expected.horizonDays}).`,
    };
  }
  if (expected.snapshotId && snapshot.id !== expected.snapshotId) {
    return {
      status: 'snapshot_changed',
      expectedId: expected.snapshotId,
      actualId: snapshot.id || 'unknown',
      latest: snapshot,
    };
  }

  const firstGapDay = resolveFirstGapDay(snapshot);
  const minimumDay = resolveMinimumDay(snapshot);

  if (expected.day) {
    const facts = extractDayFacts(snapshot, expected.day);
    if (!facts) {
      return {
        status: 'day_missing',
        snapshot,
        day: expected.day,
        firstGapDay,
        minimumDay,
        message: `Выбранный день ${formatCashDayRu(expected.day)} отсутствует в снимке ${snapshot.id || 'без версии'}. Дата не подменяется автоматически.`,
      };
    }
    const srv = snapshot.serverDayComposition;
    if (srv && srv.day === expected.day && BigInt(facts.opening.minor) + BigInt(facts.netFlow.minor) !== BigInt(facts.closing.minor)) {
      return {
        status: 'context_mismatch',
        message: `Нарушена сходимость состава дня ${formatCashDayRu(expected.day)} (открытие + движение ≠ закрытие). Раскрытие остановлено.`,
      };
    }
    const firstGapPoint = firstGapDay
      ? snapshot.dailySeries.find(p => p.day === firstGapDay) ?? null
      : null;
    const minimumPoint = minimumDay
      ? snapshot.dailySeries.find(p => p.day === minimumDay) ?? null
      : null;
    return {
      status: 'ok',
      snapshot,
      day: expected.day,
      facts,
      firstGapDay,
      minimumDay,
      minimumAmount: minimumPoint?.p50 ?? snapshot.minBalance.p50,
      firstGapAmount: firstGapPoint?.p50 ?? null,
    };
  }

  const defaultDay = minimumDay ?? firstGapDay ?? '';
  const firstGapPoint = firstGapDay
    ? snapshot.dailySeries.find(p => p.day === firstGapDay) ?? null
    : null;
  const minimumPoint = minimumDay
    ? snapshot.dailySeries.find(p => p.day === minimumDay) ?? null
    : null;
  return {
    status: 'ok',
    snapshot,
    day: defaultDay,
    facts: defaultDay ? extractDayFacts(snapshot, defaultDay) : null,
    firstGapDay,
    minimumDay,
    minimumAmount: minimumPoint?.p50 ?? snapshot.minBalance.p50,
    firstGapAmount: firstGapPoint?.p50 ?? null,
  };
}

export function formatCashMoney(money: MoneyDto): string {
  return formatMoneyDto(money);
}

/**
 * Matches `crates/aifina-treasury/src/adapters/sql/forecast/day_composition.rs::DayCompositionQuery`:
 * `#[serde(rename_all = "camelCase", deny_unknown_fields)]`.
 */
export interface DayCompositionQuery {
  readonly asOfDay: string;
  readonly horizonDays: 30 | 90;
  readonly currency: CurrencyCode;
  readonly day: string;
  readonly snapshotId?: string;
  readonly expectedOrgId?: string;
  readonly expectedPolicyEpoch?: number;
  readonly expectedScope?: string;
  readonly expectedPurpose?: string;
  readonly expectedScenario?: string;
  readonly offset?: number;
  readonly limit?: number;
}

export interface DayCompositionPage {
  readonly snapshotId: string;
  readonly orgId: string | null;
  readonly permissionsVersion: string | null;
  readonly policyEpoch: number | null;
  readonly scope: string | null;
  readonly purpose: string | null;
  readonly scenario: string | null;
  readonly asOfDay: string;
  readonly horizonDays: 30 | 90;
  readonly currency: CurrencyCode;
  readonly day: string;
  readonly dayOpeningBalance: MoneyDto;
  readonly dayCloseP50: MoneyDto;
  readonly dayNetFlow: MoneyDto;
  readonly pageNetFlow: MoneyDto;
  readonly rowCount: number;
  readonly offset: number;
  readonly endOffset: number;
  readonly limit: number;
  readonly hasMore: boolean;
  readonly complete: boolean;
  readonly items: readonly ForecastTraceEntry[];
}

export function buildDayCompositionQueryString(query: DayCompositionQuery): string {
  const params = new URLSearchParams();
  params.set('asOfDay', query.asOfDay);
  params.set('horizonDays', String(query.horizonDays));
  params.set('currency', query.currency);
  params.set('day', query.day);
  const sid = query.snapshotId?.trim();
  if (sid) params.set('snapshotId', sid);
  const expOrg = query.expectedOrgId?.trim();
  if (expOrg) params.set('expectedOrgId', expOrg);
  if (query.expectedPolicyEpoch !== undefined && Number.isInteger(query.expectedPolicyEpoch) && query.expectedPolicyEpoch >= 0) {
    params.set('expectedPolicyEpoch', String(query.expectedPolicyEpoch));
  }
  const expScope = query.expectedScope?.trim();
  if (expScope) params.set('expectedScope', expScope);
  const expPurpose = query.expectedPurpose?.trim();
  if (expPurpose) params.set('expectedPurpose', expPurpose);
  const expScenario = query.expectedScenario?.trim();
  if (expScenario) params.set('expectedScenario', expScenario);
  if (query.offset !== undefined && Number.isInteger(query.offset) && query.offset >= 0) {
    params.set('offset', String(query.offset));
  }
  if (query.limit !== undefined && Number.isInteger(query.limit) && query.limit >= 1 && query.limit <= 500) {
    params.set('limit', String(query.limit));
  }
  return params.toString();
}

export function parseDayCompositionPage(raw: unknown): DayCompositionPage {
  if (typeof raw !== 'object' || raw === null) {
    throw new TypeError('aifina.treasury.invalid_day_composition');
  }
  const env = raw as Record<string, unknown>;
  const rec = env['data'] && typeof env['data'] === 'object' ? (env['data'] as Record<string, unknown>) : env;
  const meta = env['meta'] && typeof env['meta'] === 'object' ? (env['meta'] as Record<string, unknown>) : null;

  const rawCurrency = typeof rec['currency'] === 'string' ? rec['currency'].trim().toUpperCase() : '';
  if (!SAFE_CURRENCY_RE.test(rawCurrency)) {
    throw new TypeError('aifina.core.invalid_iso4217_currency');
  }
  const currency = rawCurrency as CurrencyCode;

  const asOfDay = typeof rec['asOfDay'] === 'string' ? rec['asOfDay'].trim() : '';
  const day = typeof rec['day'] === 'string' ? rec['day'].trim() : '';
  if (!SAFE_DAY_RE.test(asOfDay) || !SAFE_DAY_RE.test(day)) {
    throw new TypeError('aifina.treasury.invalid_day_composition_date');
  }
  const rawHorizon = rec['horizonDays'];
  if (rawHorizon !== 30 && rawHorizon !== 90) {
    throw new TypeError('aifina.treasury.invalid_horizon_days');
  }
  const snapshotId = optionalSafeString(rec['snapshotId']);
  if (!snapshotId) {
    throw new TypeError('aifina.treasury.missing_snapshot_id');
  }

  const dayClose = rec['dayClose'] && typeof rec['dayClose'] === 'object'
    ? (rec['dayClose'] as Record<string, unknown>)
    : null;
  const dayOpeningBalance = assertCurrency(parseMoneyDto(rec['dayOpeningBalance']), currency, 'dayOpeningBalance');
  const dayCloseP50 = assertCurrency(parseMoneyDto(dayClose ? dayClose['p50'] : rec['dayCloseP50']), currency, 'dayClose.p50');
  const dayNetFlow = assertCurrency(parseMoneyDto(rec['dayNetFlow']), currency, 'dayNetFlow');
  const pageNetFlow = assertCurrency(parseMoneyDto(rec['pageNetFlow']), currency, 'pageNetFlow');

  const rawItems = Array.isArray(rec['items']) ? rec['items'] : [];
  const items: ForecastTraceEntry[] = [];
  for (let i = 0; i < rawItems.length; i++) {
    const item = rawItems[i];
    if (typeof item !== 'object' || item === null) continue;
    const row = item as Record<string, unknown>;
    const rowDay = typeof row['day'] === 'string' ? row['day'].trim() : day;
    if (!SAFE_DAY_RE.test(rowDay)) {
      throw new TypeError(`aifina.treasury.invalid_trace_day:${i}`);
    }
    const sourceVersion = optionalSafeString(row['sourceVersion']);
    const basisKind = optionalSafeString(row['basisKind']);
    items.push({
      day: rowDay,
      sourceId: optionalSafeString(row['sourceId']),
      ...(sourceVersion ? { sourceVersion } : {}),
      ...(basisKind ? { basisKind } : {}),
      ...(row['accessDenied'] === true ? { accessDenied: true } : {}),
      reason: typeof row['reason'] === 'string' ? row['reason'] : 'unknown',
      contribution: parseQuantiles(row['contribution'], currency, `items[${i}].contribution`),
    });
  }

  const rawMetaEpoch = meta ? meta['policyEpoch'] : undefined;
  const policyEpoch =
    typeof rec['policyEpoch'] === 'number' && Number.isInteger(rec['policyEpoch']) && rec['policyEpoch'] >= 0
      ? rec['policyEpoch']
      : typeof rawMetaEpoch === 'number' && Number.isInteger(rawMetaEpoch) && rawMetaEpoch >= 0
        ? rawMetaEpoch
        : null;
  const intField = (k: string, fallback = 0): number => {
    const v = rec[k];
    return typeof v === 'number' && Number.isInteger(v) && v >= 0 ? v : fallback;
  };
  const rowCount = intField('totalCount', items.length);
  const offset = intField('offset', 0);
  const endOffset = intField('endOffset', offset + items.length);
  const limit = Math.max(1, intField('limit', items.length || 50));
  const hasMore = rec['hasMore'] === true;

  return {
    snapshotId,
    orgId: optionalSafeString(rec['orgId']),
    permissionsVersion: optionalSafeString(rec['permissionsVersion']) ?? (policyEpoch !== null ? `p${policyEpoch}` : null),
    policyEpoch,
    scope: optionalSafeString(rec['scope']),
    purpose: optionalSafeString(rec['purpose']),
    scenario: optionalSafeString(rec['scenario']),
    asOfDay,
    horizonDays: rawHorizon,
    currency,
    day,
    dayOpeningBalance,
    dayCloseP50,
    dayNetFlow,
    pageNetFlow,
    rowCount,
    offset,
    endOffset,
    limit,
    hasMore,
    complete: rec['complete'] === true && !hasMore,
    items,
  };
}
