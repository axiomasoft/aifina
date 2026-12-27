import { parseMoneyDto, type CurrencyCode, type MoneyDto } from '../transport/apiClient';
import type { Screen } from '../shell/personaTransport';

const SAFE_DAY_RE = /^\d{4}-\d{2}-\d{2}$/;
const SAFE_CURRENCY_RE = /^[A-Z]{3}$/;

export interface OwnerSignalDatedAmount {
  readonly day: string;
  readonly balance: MoneyDto;
}

export interface OwnerSignalActionTarget {
  readonly actionId: 'open_first_gap' | 'open_minimum' | string;
  readonly command: string;
  readonly label: string;
  readonly day: string;
  readonly snapshotId: string;
  readonly asOfDay: string;
  readonly horizonDays: 30 | 90;
  readonly currency: CurrencyCode;
  readonly scenario: string;
  readonly permissionsVersion: string | null;
  readonly isFirstGap: boolean;
}

export interface OwnerSignalDetails {
  readonly signalId: string;
  readonly snapshotId: string | null;
  readonly asOfDay: string | null;
  readonly currency: CurrencyCode | null;
  readonly horizonDays: 30 | 90 | null;
  readonly permissionsVersion: string | null;
  readonly state: string | null;
  readonly firstGap: OwnerSignalDatedAmount | null;
  readonly minimum: OwnerSignalDatedAmount | null;
  readonly firstGapTarget: OwnerSignalActionTarget | null;
  readonly minimumTarget: OwnerSignalActionTarget | null;
}

/** Server-computed day composition facts matching `aifina_treasury::adapters::sql::forecast::read_day_composition`. */
export interface ServerDayComposition {
  readonly snapshotId: string;
  readonly asOfDay: string;
  readonly horizonDays: 30 | 90;
  readonly currency: CurrencyCode;
  readonly day: string;
  readonly dayOpeningBalance: MoneyDto;
  readonly snapshotStartBalance: MoneyDto;
  readonly dayNetFlow: MoneyDto;
  readonly dayCloseP50: MoneyDto;
  readonly firstGapDay: string | null;
  readonly minimumDay: string | null;
  readonly policyEpoch: number | null;
  readonly rowCount: number;
  readonly offset: number;
  readonly limit: number;
  readonly hasMore: boolean;
  readonly complete: boolean;
}

function asRecord(raw: unknown): Record<string, unknown> | null {
  return typeof raw === 'object' && raw !== null && !Array.isArray(raw)
    ? (raw as Record<string, unknown>)
    : null;
}

function optStr(raw: unknown): string | null {
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  return trimmed ? trimmed : null;
}

function optCurrency(raw: unknown): CurrencyCode | null {
  const s = optStr(raw)?.toUpperCase() ?? '';
  return SAFE_CURRENCY_RE.test(s) ? (s as CurrencyCode) : null;
}

function optDay(raw: unknown): string | null {
  const s = optStr(raw) ?? '';
  return SAFE_DAY_RE.test(s) ? s : null;
}

function optHorizon(raw: unknown): 30 | 90 | null {
  return raw === 30 ? 30 : raw === 90 ? 90 : null;
}

function parseDatedAmount(raw: unknown, fallbackCurrency: CurrencyCode | null): OwnerSignalDatedAmount | null {
  const rec = asRecord(raw);
  if (!rec) return null;
  const day = optDay(rec['day']);
  if (!day || !rec['balance']) return null;
  try {
    const balance = parseMoneyDto(rec['balance']);
    if (fallbackCurrency && balance.currency !== fallbackCurrency) return null;
    return { day, balance };
  } catch {
    return null;
  }
}

function parseActionTarget(raw: unknown): OwnerSignalActionTarget | null {
  const rec = asRecord(raw);
  if (!rec) return null;
  const snapshotId = optStr(rec['snapshotId']);
  const day = optDay(rec['day']);
  const asOfDay = optDay(rec['asOfDay']);
  const horizonDays = optHorizon(rec['horizonDays']);
  const currency = optCurrency(rec['currency']);
  if (!snapshotId || !day || !asOfDay || !horizonDays || !currency) return null;
  return {
    actionId: optStr(rec['actionId']) ?? 'open_minimum',
    command: optStr(rec['command']) ?? 'cash.open_due',
    label: optStr(rec['label']) ?? day,
    day,
    snapshotId,
    asOfDay,
    horizonDays,
    currency,
    scenario: optStr(rec['scenario']) ?? 'p50',
    permissionsVersion: optStr(rec['permissionsVersion']),
    isFirstGap: rec['isFirstGap'] === true,
  };
}

/**
 * Extracts typed drilldown metadata emitted by Rust `owner_cockpit_schema.rs::AxfSignalDetails`
 * (flattened on `screen.bindings['forecast_minimum']`). Never parses narrative text and never
 * synthesizes an actionable target when `snapshotId` is absent or `state === 'unavailable'`.
 */
export function extractOwnerSignalDetails(
  screen: Screen | undefined,
  signalId = 'forecast_minimum',
): OwnerSignalDetails | null {
  if (!screen) return null;
  const raw = screen.bindings[signalId];
  const rec = asRecord(raw);
  if (!rec || rec['kind'] !== 'AxfSignalData') return null;

  const state = optStr(rec['state']);
  const snapshotId = optStr(rec['snapshotId']);
  const asOfDay = optDay(rec['asOfDay']);
  const currency = optCurrency(rec['currency']);
  const horizonDays = optHorizon(rec['horizonDays']);
  const permissionsVersion = optStr(rec['permissionsVersion']);

  const firstGap = parseDatedAmount(rec['firstGap'], currency);
  const minimum = parseDatedAmount(rec['minimum'], currency);
  const targetsRec = asRecord(rec['actionTargets']);
  const canDrill = state !== 'unavailable' && snapshotId !== null;

  const parsedFirst = canDrill && targetsRec ? parseActionTarget(targetsRec['firstGap']) : null;
  const parsedMin = canDrill && targetsRec ? parseActionTarget(targetsRec['minimum']) : null;

  const hasAnyMeta = Boolean(
    snapshotId || asOfDay || currency || horizonDays || state || firstGap || minimum || parsedFirst || parsedMin,
  );
  if (!hasAnyMeta) return null;

  return {
    signalId,
    snapshotId,
    asOfDay,
    currency,
    horizonDays,
    permissionsVersion,
    state,
    firstGap,
    minimum,
    firstGapTarget: parsedFirst && parsedFirst.snapshotId === snapshotId ? parsedFirst : null,
    minimumTarget: parsedMin && parsedMin.snapshotId === snapshotId ? parsedMin : null,
  };
}

/** Parses optional server-computed day composition envelope from Rust `read_day_composition`. */
export function parseServerDayComposition(raw: unknown): ServerDayComposition | null {
  const rec = asRecord(raw);
  if (!rec) return null;
  const snapshotId = optStr(rec['snapshotId']);
  const asOfDay = optDay(rec['asOfDay']);
  const day = optDay(rec['day']);
  const horizonDays = optHorizon(rec['horizonDays']);
  const currency = optCurrency(rec['currency']);
  if (!snapshotId || !asOfDay || !day || !horizonDays || !currency) return null;
  if (!rec['dayOpeningBalance'] || !rec['dayNetFlow'] || !rec['dayClose']) return null;
  const closeRec = asRecord(rec['dayClose']);
  if (!closeRec || !closeRec['p50']) return null;
  try {
    const dayOpeningBalance = parseMoneyDto(rec['dayOpeningBalance']);
    const startRaw = rec['snapshotStartBalance'] ?? rec['openingBalance'];
    const snapshotStartBalance = startRaw ? parseMoneyDto(startRaw) : dayOpeningBalance;
    const dayNetFlow = parseMoneyDto(rec['dayNetFlow']);
    const dayCloseP50 = parseMoneyDto(closeRec['p50']);
    if (
      dayOpeningBalance.currency !== currency ||
      snapshotStartBalance.currency !== currency ||
      dayNetFlow.currency !== currency ||
      dayCloseP50.currency !== currency
    ) {
      throw new TypeError(`aifina.treasury.currency_mismatch:dayComposition`);
    }
    const rawEpoch = rec['policyEpoch'];
    const policyEpoch = typeof rawEpoch === 'number' && Number.isInteger(rawEpoch) && rawEpoch >= 0
      ? rawEpoch
      : null;
    const rawTotal = rec['totalCount'];
    const rawOffset = rec['offset'];
    const rawLimit = rec['limit'];
    return {
      snapshotId,
      asOfDay,
      horizonDays,
      currency,
      day,
      dayOpeningBalance,
      snapshotStartBalance,
      dayNetFlow,
      dayCloseP50,
      firstGapDay: optDay(rec['firstGapDay']),
      minimumDay: optDay(rec['minimumDay']),
      policyEpoch,
      rowCount: typeof rawTotal === 'number' && Number.isInteger(rawTotal) ? rawTotal : 0,
      offset: typeof rawOffset === 'number' && Number.isInteger(rawOffset) ? rawOffset : 0,
      limit: typeof rawLimit === 'number' && Number.isInteger(rawLimit) ? rawLimit : 50,
      hasMore: rec['hasMore'] === true,
      complete: rec['complete'] === true,
    };
  } catch (e) {
    if (e instanceof TypeError && e.message.includes('currency_mismatch')) throw e;
    return null;
  }
}
