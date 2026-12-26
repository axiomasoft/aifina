import { ref, shallowRef, type Ref, type ShallowRef } from 'vue';
import { parseMoneyDto, type CurrencyCode, type MinorUnitsStr, type MoneyDto } from '../transport/apiClient';
import { bff } from '../transport/bffClient';
import { canonicalBody } from '../transport/canonicalBody';
import { HttpProblem, isJsonContentType, readRequestId } from '../transport/http';
import { parseWireJson } from '../money/wireMoney';
import { formatCashMoney } from '../cockpit/cashDaySnapshot';

export const HOLDING_CONSOLIDATED_PATH = '/api/v1/reports/holding/consolidated';
export const HOLDING_CLIENT_VERSION = '1.0';

export type HoldingEmptyKind = 'not_empty' | 'confirmed_empty' | 'forbidden';

export type HoldingIncompleteReason =
  | 'unknown_currency'
  | 'elimination_broken'
  | 'elimination_disputed'
  | 'elimination_unconfirmed'
  | 'incomplete_read'
  | 'permission_revoked'
  | 'scope_changed'
  | 'out_of_perimeter'
  | 'grand_total_closed';

export interface HoldingScopeState {
  readonly period: string;
  readonly snapshotId: string | null;
  readonly asOfDate?: string | null;
  readonly snapshotDate?: string | null;
  readonly cursor: string | null;
  readonly cursorValid: boolean;
  readonly complete: boolean;
  readonly restrictedScope: boolean;
  readonly emptyKind: HoldingEmptyKind;
  readonly reason: HoldingIncompleteReason | null;
  readonly directionIds?: readonly string[];
}

export interface HoldingExclusion {
  readonly orgId: string;
  readonly reason: string;
  readonly basis: string;
}

export interface HoldingCurrencyTotal {
  readonly complete: boolean;
  readonly preElimTotal: MoneyDto | null;
  readonly elimTotal: MoneyDto | null;
  readonly consolidatedTotal: MoneyDto | null;
  readonly rollupCubeMatched: boolean;
  readonly incompleteReason: HoldingIncompleteReason | null;
}

export interface HoldingLineBookmark {
  readonly lineId: string;
  readonly snapshotId?: string;
  readonly policyEpoch?: number;
  readonly position: number;
  readonly pageNumber: number;
}

export interface HoldingPairSummary {
  readonly pairId: string;
  readonly memberA: string;
  readonly memberB: string;
  readonly currency: CurrencyCode;
  readonly adjustment: MoneyDto;
  readonly status: string;
  readonly sourceBookmarks: readonly HoldingLineBookmark[];
}

export interface HoldingDetailRow {
  readonly lineId: string;
  readonly orgId?: string;
  readonly orgTitle?: string;
  readonly account?: string;
  readonly occurredOn?: string;
  readonly book?: string;
  readonly directionId?: string;
  readonly amount?: MoneyDto;
  readonly mgmtNetMinor?: string;
  readonly elimNetMinor?: string;
  readonly currency?: CurrencyCode;
  readonly level?: string;
  readonly position?: number;
  readonly linkedPairIds?: readonly string[];
}

/** Wire envelope matching `crates/aifina-api/src/routes/holding_consolidated.rs` (`read_group_result`). */
export interface HoldingConsolidatedEnvelope {
  readonly contractVersion: '1';
  readonly envelopeKind: 'read_group_result';
  readonly viewKey: 'holding.consolidated';
  readonly postingPeriod: string;
  readonly grouping: 'ROLLUP' | 'CUBE';
  readonly asOfDate?: string | null;
  readonly snapshotDate?: string | null;
  readonly policyEpoch: number | null;
  readonly attemptKey: string;
  readonly lastConfirmedVersion: string | null;
  readonly scope: HoldingScopeState;
  // eslint-disable-next-line no-restricted-syntax -- integer row counter from wire contract, not money
  readonly ignoredSubtotalCount: number;
  readonly deduplicatedPairCount: number;
  readonly explainedExclusions: readonly HoldingExclusion[];
  readonly includedCompanies?: readonly { readonly orgId: string; readonly title: string }[];
  readonly currencies: Readonly<Record<string, HoldingCurrencyTotal>>;
  readonly pairs?: Readonly<Record<string, HoldingPairSummary>>;
  readonly rows: readonly HoldingDetailRow[];
  readonly mgmtTotal: MoneyDto | null;
  readonly elimTotal: MoneyDto | null;
  readonly consolidatedTotal: MoneyDto | null;
  readonly reconciliationDigest: string | null;
  readonly hint?: string | undefined;
  readonly supportedServerEntry?: string | undefined;
}

export interface HoldingQueryInput {
  readonly postingPeriod: string;
  readonly grouping: 'ROLLUP' | 'CUBE';
  readonly pageSize: number;
  readonly directionId?: string | undefined;
  readonly directionIds?: readonly string[] | undefined;
  readonly cursor?: string | undefined;
  readonly snapshotId?: string | undefined;
  readonly attemptKey: string;
  readonly lastConfirmedVersion?: string | undefined;
}

export interface HoldingProblem {
  readonly status: number;
  readonly code: string;
  readonly message: string;
  readonly retryable: boolean;
  readonly hint?: string | undefined;
  readonly supportedServerEntry?: string | undefined;
}

export interface HoldingContextScope {
  readonly orgId: string;
  readonly actorId: string;
  readonly roleId: string;
  readonly policyEpoch: number;
  readonly allowedDirections: readonly string[];
  readonly canRead: boolean;
}

export interface HoldingTransportPort {
  readConsolidated(
    scope: HoldingContextScope,
    input: HoldingQueryInput,
  ): Promise<HoldingConsolidatedEnvelope>;
}

export interface HoldingRouteState {
  readonly period: string;
  readonly direction: string;
  readonly snapshotId: string;
  readonly lineId: string;
  readonly pairId: string;
  readonly pageSize: number;
}

export interface HoldingFocusTarget {
  readonly orgId: string;
  readonly lineId: string;
  readonly pairId: string;
  readonly period: string;
  readonly direction: string;
}

export type HoldingViewState =
  | { readonly kind: 'idle' }
  | { readonly kind: 'loading'; readonly attemptKey: string; readonly period: string }
  | { readonly kind: 'session_expired'; readonly message: string; readonly attemptKey: string }
  | { readonly kind: 'error'; readonly problem: HoldingProblem; readonly attemptKey: string }
  | { readonly kind: 'loaded'; readonly envelope: HoldingConsolidatedEnvelope };

const SAFE_PERIOD_RE = /^\d{4}-\d{2}$/;
const SAFE_REF_RE = /^[A-Za-z0-9._:-]{1,96}$/;
const DEFAULT_PAGE_SIZE = 100;
const ALLOWED_PAGE_SIZES = [25, 50, 100, 200] as const;

function sanitizeRef(raw: string | null | undefined): string {
  if (!raw) return '';
  const trimmed = raw.trim();
  return SAFE_REF_RE.test(trimmed) ? trimmed : '';
}

function normalizePageSize(raw: string | number | null | undefined): number {
  const n = typeof raw === 'number' ? raw : Number.parseInt(String(raw ?? ''), 10);
  return ALLOWED_PAGE_SIZES.includes(n as (typeof ALLOWED_PAGE_SIZES)[number]) ? n : DEFAULT_PAGE_SIZE;
}

export function readHoldingRoute(search: string): HoldingRouteState {
  let params: URLSearchParams;
  try {
    params = new URLSearchParams(search.startsWith('?') ? search.slice(1) : search);
  } catch {
    return { period: '', direction: '', snapshotId: '', lineId: '', pairId: '', pageSize: DEFAULT_PAGE_SIZE };
  }
  const rawPeriod = (params.get('holdingPeriod') ?? '').trim();
  return {
    period: SAFE_PERIOD_RE.test(rawPeriod) ? rawPeriod : '',
    direction: sanitizeRef(params.get('holdingDir')),
    snapshotId: sanitizeRef(params.get('holdingSnapshot')),
    lineId: sanitizeRef(params.get('holdingLine')),
    pairId: sanitizeRef(params.get('holdingPair')),
    pageSize: normalizePageSize(params.get('holdingPageSize')),
  };
}

export function writeHoldingRoute(baseSearch: string, state: Partial<HoldingRouteState>): string {
  let params: URLSearchParams;
  try {
    params = new URLSearchParams(baseSearch.startsWith('?') ? baseSearch.slice(1) : baseSearch);
  } catch {
    params = new URLSearchParams();
  }
  const apply = (key: string, val: string | undefined) => {
    const clean = val ? val.trim() : '';
    if (!clean) params.delete(key);
    else params.set(key, clean);
  };
  if (state.period !== undefined) {
    apply('holdingPeriod', SAFE_PERIOD_RE.test(state.period.trim()) ? state.period.trim() : '');
  }
  if (state.direction !== undefined) apply('holdingDir', sanitizeRef(state.direction));
  if (state.snapshotId !== undefined) apply('holdingSnapshot', sanitizeRef(state.snapshotId));
  if (state.lineId !== undefined) apply('holdingLine', sanitizeRef(state.lineId));
  if (state.pairId !== undefined) apply('holdingPair', sanitizeRef(state.pairId));
  if (state.pageSize !== undefined) {
    params.set('holdingPageSize', String(normalizePageSize(state.pageSize)));
  }
  const qs = params.toString();
  return qs ? `?${qs}` : '';
}

export function formatHoldingMoney(value: MoneyDto | null | undefined): string {
  if (!value) return '— (не подтверждено)';
  return formatCashMoney(value);
}

export function reasonLabelRu(reason: HoldingIncompleteReason | null): string {
  switch (reason) {
    case 'unknown_currency':
      return 'Неизвестная валюта строки — итог удержан (подстановка RUB запрещена)';
    case 'elimination_broken':
      return 'Нарушена пара исключения оборота';
    case 'elimination_disputed':
      return 'Спор по паре исключения оборота — итог удержан';
    case 'elimination_unconfirmed':
      return 'Неподтверждённая пара исключения оборота';
    case 'incomplete_read':
      return 'Незавершённое чтение или разрыв потока — запросите новый снимок';
    case 'permission_revoked':
      return 'Состав ограничен отзывом прав — полный итог скрыт';
    case 'scope_changed':
      return 'Область или снимок изменились — продолжение недействительно';
    case 'out_of_perimeter':
      return 'Строка вне периметра без объяснения исключения';
    case 'grand_total_closed':
      return 'Публикация общего итога отключена (откат маршрута)';
    case null:
      return '';
  }
}

export function closeGrandTotalEnvelope(
  env: HoldingConsolidatedEnvelope,
): HoldingConsolidatedEnvelope {
  const closedCurrencies: Record<string, HoldingCurrencyTotal> = {};
  for (const [code, rec] of Object.entries(env.currencies)) {
    closedCurrencies[code] = {
      ...rec,
      complete: false,
      preElimTotal: null,
      elimTotal: null,
      consolidatedTotal: null,
      incompleteReason: 'grand_total_closed',
    };
  }
  return {
    ...env,
    mgmtTotal: null,
    elimTotal: null,
    consolidatedTotal: null,
    reconciliationDigest: null,
    scope: {
      ...env.scope,
      complete: false,
      reason: 'grand_total_closed',
    },
    currencies: closedCurrencies,
  };
}

export function isDirectionAllowed(
  allowedDirections: readonly string[],
  dir: string,
): boolean {
  if (!dir) return true;
  return allowedDirections.includes('*') || allowedDirections.includes(dir);
}

export function directionsNarrowed(
  prev: readonly string[],
  next: readonly string[],
): boolean {
  if (next.includes('*')) return false;
  if (prev.includes('*')) return true;
  return prev.some((d) => !next.includes(d));
}

const VALID_EMPTY_KINDS: ReadonlySet<string> = new Set([
  'not_empty',
  'confirmed_empty',
  'forbidden',
]);

const VALID_REASONS: ReadonlySet<string> = new Set([
  'unknown_currency',
  'elimination_broken',
  'elimination_disputed',
  'elimination_unconfirmed',
  'incomplete_read',
  'permission_revoked',
  'scope_changed',
  'out_of_perimeter',
  'grand_total_closed',
]);

const ISO_DATE_RE = /^\d{4}-\d{2}-\d{2}$/;

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function readOptStr(obj: Record<string, unknown>, key: string): string | null {
  const v = obj[key];
  return typeof v === 'string' && v.trim() ? v.trim() : null;
}

function readOptDate(obj: Record<string, unknown>, keys: readonly string[]): string | null {
  for (const key of keys) {
    const v = readOptStr(obj, key);
    if (v && ISO_DATE_RE.test(v)) return v;
  }
  return null;
}

function readOptInt(obj: Record<string, unknown>, key: string): number | null {
  const v = obj[key];
  if (typeof v === 'number' && Number.isSafeInteger(v) && v >= 0) return v;
  return null;
}

function readOptMoney(raw: unknown): MoneyDto | null {
  if (raw === null || raw === undefined) return null;
  try {
    return parseMoneyDto(raw);
  } catch {
    return null;
  }
}

function parseReason(raw: unknown): HoldingIncompleteReason | null {
  return typeof raw === 'string' && VALID_REASONS.has(raw)
    ? (raw as HoldingIncompleteReason)
    : null;
}

function parseEmptyKind(raw: unknown, restricted: boolean): HoldingEmptyKind {
  if (typeof raw === 'string' && VALID_EMPTY_KINDS.has(raw)) {
    return raw as HoldingEmptyKind;
  }
  return restricted ? 'forbidden' : 'not_empty';
}

function parseStringList(raw: unknown): readonly string[] | undefined {
  if (!Array.isArray(raw)) return undefined;
  const out: string[] = [];
  for (const item of raw) {
    if (typeof item === 'string' && item.trim()) out.push(item.trim());
  }
  return out;
}

function parseIncludedCompanies(
  raw: unknown,
): readonly { readonly orgId: string; readonly title: string }[] | undefined {
  if (!Array.isArray(raw)) return undefined;
  const out: { orgId: string; title: string }[] = [];
  for (const item of raw) {
    if (typeof item === 'string' && item.trim()) {
      const id = item.trim();
      out.push({ orgId: id, title: id });
    } else if (isRecord(item)) {
      const orgId = readOptStr(item, 'orgId');
      if (orgId) {
        const title = readOptStr(item, 'title') ?? orgId;
        out.push({ orgId, title });
      }
    }
  }
  return out;
}

function parseExclusions(raw: unknown): readonly HoldingExclusion[] {
  if (!Array.isArray(raw)) return [];
  const out: HoldingExclusion[] = [];
  for (const item of raw) {
    if (!isRecord(item)) continue;
    const orgId = readOptStr(item, 'orgId');
    if (!orgId) continue;
    out.push({
      orgId,
      reason: readOptStr(item, 'reason') ?? 'excluded',
      basis: readOptStr(item, 'basis') ?? 'policy',
    });
  }
  return out;
}

function parseBookmarks(raw: unknown): readonly HoldingLineBookmark[] {
  if (!Array.isArray(raw)) return [];
  const out: HoldingLineBookmark[] = [];
  for (const item of raw) {
    if (!isRecord(item)) continue;
    const lineId = readOptStr(item, 'lineId');
    if (!lineId) continue;
    const snapshotId = readOptStr(item, 'snapshotId');
    const policyEpoch = readOptInt(item, 'policyEpoch');
    out.push({
      lineId,
      ...(snapshotId ? { snapshotId } : {}),
      ...(policyEpoch !== null ? { policyEpoch } : {}),
      position: readOptInt(item, 'position') ?? 0,
      pageNumber: readOptInt(item, 'pageNumber') ?? 1,
    });
  }
  return out;
}

function parsePairs(raw: unknown): Readonly<Record<string, HoldingPairSummary>> | undefined {
  if (!isRecord(raw)) return undefined;
  const out: Record<string, HoldingPairSummary> = {};
  for (const [key, val] of Object.entries(raw)) {
    if (!isRecord(val)) continue;
    const adjustment = readOptMoney(val['adjustment']);
    if (!adjustment) continue;
    const pairId = readOptStr(val, 'pairId') ?? key;
    const currencyRaw = readOptStr(val, 'currency') ?? adjustment.currency;
    out[pairId] = {
      pairId,
      memberA: readOptStr(val, 'memberA') ?? '',
      memberB: readOptStr(val, 'memberB') ?? '',
      currency: currencyRaw as CurrencyCode,
      adjustment,
      status: readOptStr(val, 'status') ?? 'unknown',
      sourceBookmarks: parseBookmarks(val['sourceBookmarks']),
    };
  }
  return out;
}

function parseDetailRow(raw: unknown): HoldingDetailRow | null {
  if (!isRecord(raw)) return null;
  const lineId = readOptStr(raw, 'lineId');
  if (!lineId) return null;
  const orgId = readOptStr(raw, 'orgId');
  const orgTitle = readOptStr(raw, 'orgTitle');
  const account = readOptStr(raw, 'account');
  const occurredOn = readOptStr(raw, 'occurredOn');
  const book = readOptStr(raw, 'book');
  const directionId = readOptStr(raw, 'directionId');
  const amount = readOptMoney(raw['amount']);
  const mgmtNetMinor = readOptStr(raw, 'mgmtNetMinor');
  const elimNetMinor = readOptStr(raw, 'elimNetMinor');
  const currency = readOptStr(raw, 'currency');
  const level = readOptStr(raw, 'level');
  const position = readOptInt(raw, 'position');
  const linkedPairIds = parseStringList(raw['linkedPairIds']);
  return {
    lineId,
    ...(orgId ? { orgId } : {}),
    ...(orgTitle ? { orgTitle } : {}),
    ...(account ? { account } : {}),
    ...(occurredOn ? { occurredOn } : {}),
    ...(book ? { book } : {}),
    ...(directionId ? { directionId } : {}),
    ...(amount ? { amount } : {}),
    ...(mgmtNetMinor ? { mgmtNetMinor: mgmtNetMinor as MinorUnitsStr } : {}),
    ...(elimNetMinor ? { elimNetMinor: elimNetMinor as MinorUnitsStr } : {}),
    ...(currency ? { currency: currency as CurrencyCode } : {}),
    ...(level ? { level } : {}),
    ...(position !== null ? { position } : {}),
    ...(linkedPairIds ? { linkedPairIds } : {}),
  };
}

function protocolError(code: string, message: string): HoldingProblem {
  return {
    status: 502,
    code,
    message,
    retryable: false,
  };
}

/** Strict wire parser aligned with `crates/aifina-api/src/routes/holding_consolidated.rs` (`read_group_result`). */
export function parseHoldingConsolidatedEnvelope(
  raw: unknown,
  fallbackPeriod: string,
  fallbackAttemptKey: string,
): HoldingConsolidatedEnvelope {
  if (!isRecord(raw) || raw['envelopeKind'] !== 'read_group_result') {
    throw protocolError(
      'aifina.holding.invalid_envelope',
      'Ответ сервера не соответствует контракту read_group_result.',
    );
  }
  const rawScope = raw['scope'];
  const rawCurrencies = raw['currencies'];
  if (!isRecord(rawScope) || !isRecord(rawCurrencies)) {
    throw protocolError(
      'aifina.holding.invalid_envelope',
      'В ответе консолидации отсутствуют обязательные разделы scope или currencies.',
    );
  }

  const restrictedScope = rawScope['restrictedScope'] === true;
  const reason = parseReason(rawScope['reason']);
  const complete = rawScope['complete'] === true && !restrictedScope && reason === null;
  const emptyKind = parseEmptyKind(rawScope['emptyKind'], restrictedScope);
  const directionIds = parseStringList(rawScope['directionIds']);
  const asOfDate = readOptDate(rawScope, ['asOfDate', 'snapshotDate'])
    ?? readOptDate(raw, ['asOfDate', 'snapshotDate']);
  const snapshotDate = readOptDate(rawScope, ['snapshotDate', 'asOfDate'])
    ?? readOptDate(raw, ['snapshotDate', 'asOfDate']);

  const currencies: Record<string, HoldingCurrencyTotal> = {};
  for (const [code, rec] of Object.entries(rawCurrencies)) {
    if (!isRecord(rec)) continue;
    const recReason = parseReason(rec['incompleteReason']);
    const recComplete = complete && rec['complete'] === true && recReason === null;
    currencies[code] = {
      complete: recComplete,
      preElimTotal: recComplete ? readOptMoney(rec['preElimTotal']) : null,
      elimTotal: recComplete ? readOptMoney(rec['elimTotal']) : null,
      consolidatedTotal: recComplete ? readOptMoney(rec['consolidatedTotal']) : null,
      rollupCubeMatched: recComplete && rec['rollupCubeMatched'] === true,
      incompleteReason: recComplete ? null : (recReason ?? reason ?? 'incomplete_read'),
    };
  }

  const rows: HoldingDetailRow[] = [];
  if (Array.isArray(raw['rows'])) {
    for (const item of raw['rows']) {
      const parsed = parseDetailRow(item);
      if (parsed) rows.push(parsed);
    }
  }

  const includedCompanies = parseIncludedCompanies(raw['includedCompanies']);
  const pairs = restrictedScope ? undefined : parsePairs(raw['pairs']);
  const hint = readOptStr(raw, 'hint') ?? undefined;
  const supportedServerEntry = readOptStr(raw, 'supportedServerEntry') ?? undefined;
  const rawGrouping = readOptStr(raw, 'grouping');
  const grouping: 'ROLLUP' | 'CUBE' = rawGrouping === 'CUBE' ? 'CUBE' : 'ROLLUP';
  const rawPeriod = readOptStr(raw, 'postingPeriod')
    ?? readOptStr(rawScope, 'period')
    ?? fallbackPeriod;

  return {
    contractVersion: '1',
    envelopeKind: 'read_group_result',
    viewKey: 'holding.consolidated',
    postingPeriod: rawPeriod,
    grouping,
    ...(asOfDate ? { asOfDate } : {}),
    ...(snapshotDate ? { snapshotDate } : {}),
    policyEpoch: readOptInt(raw, 'policyEpoch'),
    attemptKey: readOptStr(raw, 'attemptKey') ?? fallbackAttemptKey,
    lastConfirmedVersion: readOptStr(raw, 'lastConfirmedVersion'),
    scope: {
      period: readOptStr(rawScope, 'period') ?? rawPeriod,
      snapshotId: readOptStr(rawScope, 'snapshotId'),
      ...(asOfDate ? { asOfDate } : {}),
      ...(snapshotDate ? { snapshotDate } : {}),
      cursor: readOptStr(rawScope, 'cursor'),
      cursorValid: rawScope['cursorValid'] !== false,
      complete,
      restrictedScope,
      emptyKind,
      reason: complete ? null : (reason ?? (restrictedScope ? 'permission_revoked' : 'incomplete_read')),
      ...(directionIds ? { directionIds } : {}),
    },
    ignoredSubtotalCount: readOptInt(raw, 'ignoredSubtotalCount') ?? 0,
    deduplicatedPairCount: readOptInt(raw, 'deduplicatedPairCount') ?? 0,
    explainedExclusions: parseExclusions(raw['explainedExclusions']),
    ...(includedCompanies ? { includedCompanies } : {}),
    currencies,
    ...(pairs ? { pairs } : {}),
    rows,
    mgmtTotal: complete ? readOptMoney(raw['mgmtTotal']) : null,
    elimTotal: complete ? readOptMoney(raw['elimTotal']) : null,
    consolidatedTotal: complete ? readOptMoney(raw['consolidatedTotal']) : null,
    reconciliationDigest: complete ? readOptStr(raw, 'reconciliationDigest') : null,
    ...(hint ? { hint } : {}),
    ...(supportedServerEntry ? { supportedServerEntry } : {}),
  };
}

function defaultErrorMessageForStatus(status: number, code: string): string {
  if (status === 401) return 'Сессия истекла. Войдите снова для просмотра состава.';
  if (status === 403) return 'Нет полномочий на просмотр состава группы компаний.';
  if (status === 409) return 'Права или снимок изменились. Запросите новый снимок.';
  if (status === 426) return 'Клиент не поддерживает контракт полноты v1. Обновите клиент.';
  if (status === 501) return 'Профиль не предоставляет периметр консолидации.';
  if (status === 503) return 'Сервис консолидации временно недоступен.';
  return code || `Ошибка чтения состава группы (HTTP ${status}).`;
}

function parseHoldingProblemBody(status: number, raw: unknown): HoldingProblem {
  if (isRecord(raw)) {
    const code = readOptStr(raw, 'code') ?? `HTTP_${status}`;
    const message = readOptStr(raw, 'detail')
      ?? readOptStr(raw, 'title')
      ?? defaultErrorMessageForStatus(status, code);
    const hint = readOptStr(raw, 'hint') ?? undefined;
    const supportedServerEntry = readOptStr(raw, 'supportedServerEntry') ?? undefined;
    const retryable = raw['retryable'] === true || status === 503 || status === 409 || status === 429;
    return {
      status,
      code,
      message,
      retryable,
      ...(hint ? { hint } : {}),
      ...(supportedServerEntry ? { supportedServerEntry } : {}),
    };
  }
  return {
    status,
    code: `HTTP_${status}`,
    message: defaultErrorMessageForStatus(status, ''),
    retryable: status === 503 || status === 429,
  };
}

function toHoldingProblem(err: unknown): HoldingProblem {
  if (err instanceof HttpProblem) {
    const defaultHint =
      err.status === 409
        ? 'Запросите новый снимок под действующими правами.'
        : err.status === 426
          ? 'Обновите клиент до контракта v1 (supportsCompleteness: true).'
          : undefined;
    const supportedServerEntry =
      err.status === 501 ? `POST ${HOLDING_CONSOLIDATED_PATH}` : undefined;
    return {
      status: err.status,
      code: err.code || `HTTP_${err.status}`,
      message: defaultErrorMessageForStatus(err.status, err.code),
      retryable: err.retryable || err.status === 503 || err.status === 409,
      ...(defaultHint ? { hint: defaultHint } : {}),
      ...(supportedServerEntry ? { supportedServerEntry } : {}),
    };
  }
  if (isHoldingProblem(err)) return err;
  return {
    status: 503,
    code: 'aifina.transport.unavailable',
    message: 'Сбой чтения состава группы. Повторите с новым снимком.',
    retryable: true,
  };
}

/** Real HTTP adapter targeting `POST /api/v1/reports/holding/consolidated` (B52a / B46b / W07-01). */
export function createHttpHoldingTransport(baseUrl = ''): HoldingTransportPort {
  const endpoint = baseUrl
    ? `${baseUrl.replace(/\/+$/, '')}${HOLDING_CONSOLIDATED_PATH}`
    : HOLDING_CONSOLIDATED_PATH;

  return {
    async readConsolidated(
      scope: HoldingContextScope,
      input: HoldingQueryInput,
    ): Promise<HoldingConsolidatedEnvelope> {
      const normalizedDirections = input.directionIds
        ? [...input.directionIds.filter((d) => d.trim().length > 0)]
        : input.directionId
          ? [input.directionId]
          : [];
      const bodyPayload: Record<string, unknown> = {
        postingPeriod: input.postingPeriod,
        grouping: input.grouping,
        pageSize: normalizePageSize(input.pageSize),
        attemptKey: input.attemptKey,
        clientVersion: HOLDING_CLIENT_VERSION,
        supportsCompleteness: true,
        supportsMultiCurrency: true,
        ...(input.directionId ? { directionId: input.directionId } : {}),
        ...(normalizedDirections.length > 0 ? { directionIds: normalizedDirections } : {}),
        ...(input.cursor ? { cursor: input.cursor } : {}),
        ...(input.snapshotId ? { snapshotId: input.snapshotId } : {}),
        ...(input.lastConfirmedVersion ? { lastConfirmedVersion: input.lastConfirmedVersion } : {}),
      };

      const headers: Record<string, string> = {
        'Content-Type': 'application/json',
        'X-Aifina-Client-Version': HOLDING_CLIENT_VERSION,
        'Idempotency-Key': input.attemptKey,
        ...(scope.orgId ? { 'X-Aifina-Org-Id': scope.orgId } : {}),
        ...(scope.policyEpoch > 0 ? { 'X-Aifina-Policy-Epoch': String(scope.policyEpoch) } : {}),
      };

      const init: RequestInit = {
        method: 'POST',
        headers,
        body: canonicalBody(bodyPayload),
        credentials: 'same-origin',
      };

      let response: Response;
      try {
        response = await bff.request(endpoint, init);
      } catch (err: unknown) {
        if (err instanceof HttpProblem && err.status > 0) {
          throw toHoldingProblem(err);
        }
        // Fallback: preserve RFC 9457 hint/supportedServerEntry when caller provides fetch directly.
        throw toHoldingProblem(err);
      }

      if (!response.ok) {
        const errBody: unknown = await response.text().then((t) => (t ? parseWireJson(t) : null)).catch(() => null);
        throw parseHoldingProblemBody(response.status, errBody);
      }

      if (!isJsonContentType(response.headers.get('content-type'))) {
        throw toHoldingProblem(HttpProblem.unexpectedContentType(response.status, readRequestId(response)));
      }

      const raw = parseWireJson(await response.text());
      return parseHoldingConsolidatedEnvelope(raw, input.postingPeriod, input.attemptKey);
    },
  };
}

export const httpHoldingTransport: HoldingTransportPort = createHttpHoldingTransport();

export function writeBrowserHoldingRoute(
  state: Partial<HoldingRouteState>,
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const nextSearch = writeHoldingRoute(window.location.search, state);
  const nextUrl = `${window.location.pathname}${nextSearch}${window.location.hash}`;
  if (mode === 'push') {
    window.history.pushState(window.history.state, '', nextUrl);
  } else {
    window.history.replaceState(window.history.state, '', nextUrl);
  }
}

export interface HoldingConsolidationController {
  readonly viewState: ShallowRef<HoldingViewState>;
  readonly period: Ref<string>;
  readonly direction: Ref<string>;
  readonly pageSize: Ref<number>;
  readonly activePairId: Ref<string>;
  readonly activeLineId: Ref<string>;
  readonly lastConfirmedVersion: Ref<string | null>;
  readonly lastAttemptKey: Ref<string>;
  readonly pendingFocus: ShallowRef<HoldingFocusTarget | null>;
  openComposition(opts?: { cursor?: string | undefined; snapshotId?: string | undefined; attemptKey?: string | undefined }): Promise<void>;
  refreshNewSnapshot(): Promise<void>;
  openPair(pairId: string): void;
  returnToLine(lineId: string): void;
  applyRollback(): void;
  setScope(next: HoldingContextScope): void;
  handleSessionExpired(message?: string): void;
  restoreFromRoute(route: HoldingRouteState): void;
  snapshotRoute(): HoldingRouteState;
}

function isHoldingProblem(err: unknown): err is HoldingProblem {
  return (
    typeof err === 'object' &&
    err !== null &&
    !(err instanceof HttpProblem) &&
    !(err instanceof Error) &&
    'status' in err &&
    'code' in err &&
    'message' in err
  );
}

export function createHoldingConsolidationController(
  transport: HoldingTransportPort,
  initialScope: HoldingContextScope,
  initialPeriod = '2026-03',
): HoldingConsolidationController {
  const currentScope = shallowRef<HoldingContextScope>(initialScope);
  const viewState = shallowRef<HoldingViewState>({ kind: 'idle' });
  const period = ref<string>(initialPeriod);
  const direction = ref<string>('');
  const pageSize = ref<number>(DEFAULT_PAGE_SIZE);
  const activePairId = ref<string>('');
  const activeLineId = ref<string>('');
  const lastConfirmedVersion = ref<string | null>(null);
  const lastAttemptKey = ref<string>('');
  /** Kept outside panel component so resize/close/session-expiry preserves focus-return safely. */
  const pendingFocus = shallowRef<HoldingFocusTarget | null>(null);
  let seq = 0;
  let activeGeneration = 0;

  const nextAttemptKey = (): string => {
    seq += 1;
    return `grp_${currentScope.value.orgId}_${period.value}_${seq}`;
  };

  const clearDisclosure = (keepFocus: boolean) => {
    activePairId.value = '';
    if (!keepFocus) {
      activeLineId.value = '';
      pendingFocus.value = null;
    }
  };

  const openComposition = async (opts?: {
    cursor?: string | undefined;
    snapshotId?: string | undefined;
    attemptKey?: string | undefined;
  }): Promise<void> => {
    const scope = currentScope.value;
    const gen = ++activeGeneration;
    const attemptKey = opts?.attemptKey ?? nextAttemptKey();
    lastAttemptKey.value = attemptKey;

    if (!scope.canRead) {
      clearDisclosure(false);
      viewState.value = {
        kind: 'error',
        attemptKey,
        problem: {
          status: 403,
          code: 'aifina.auth.permission_denied',
          message: 'Нет полномочий на просмотр состава группы компаний.',
          retryable: false,
        },
      };
      return;
    }
    if (direction.value && !scope.allowedDirections.includes('*') && !scope.allowedDirections.includes(direction.value)) {
      clearDisclosure(false);
      viewState.value = {
        kind: 'error',
        attemptKey,
        problem: {
          status: 403,
          code: 'aifina.auth.direction_denied',
          message: 'Выбранное направление недоступно для вашей роли.',
          retryable: false,
        },
      };
      return;
    }

    viewState.value = { kind: 'loading', attemptKey, period: period.value };
    try {
      const normalizedDirection = direction.value || undefined;
      const env = await transport.readConsolidated(scope, {
        postingPeriod: period.value,
        grouping: 'ROLLUP',
        pageSize: pageSize.value,
        directionId: normalizedDirection,
        ...(normalizedDirection ? { directionIds: [normalizedDirection] } : {}),
        cursor: opts?.cursor,
        snapshotId: opts?.snapshotId,
        attemptKey,
        lastConfirmedVersion: lastConfirmedVersion.value ?? undefined,
      });
      if (gen !== activeGeneration || scope.orgId !== currentScope.value.orgId) {
        return;
      }
      if (env.policyEpoch !== null && env.policyEpoch !== currentScope.value.policyEpoch) {
        clearDisclosure(false);
        viewState.value = {
          kind: 'error',
          attemptKey,
          problem: {
            status: 409,
            code: 'ERR_CURSOR_EPOCH_CHANGED',
            message: 'Права изменились во время чтения. Прежний состав закрыт — запросите новый снимок.',
            retryable: true,
            hint: 'Запросите новый снимок под действующими правами.',
          },
        };
        return;
      }
      if (env.scope.complete && env.reconciliationDigest) {
        lastConfirmedVersion.value = env.reconciliationDigest;
      }
      viewState.value = { kind: 'loaded', envelope: env };
    } catch (err: unknown) {
      if (gen !== activeGeneration) return;
      const problem: HoldingProblem = toHoldingProblem(err);
      if (problem.status === 401) {
        handleSessionExpired(problem.message);
        return;
      }
      if (problem.status === 403 || problem.status === 409) {
        clearDisclosure(false);
      }
      viewState.value = { kind: 'error', attemptKey, problem };
    }
  };

  const refreshNewSnapshot = async (): Promise<void> => {
    clearDisclosure(false);
    await openComposition();
  };

  const openPair = (pairId: string): void => {
    if (viewState.value.kind !== 'loaded') return;
    const pair = viewState.value.envelope.pairs?.[pairId];
    if (!pair) return;
    activePairId.value = pairId;
    const firstBookmark = pair.sourceBookmarks[0];
    if (firstBookmark) {
      pendingFocus.value = {
        orgId: currentScope.value.orgId,
        lineId: firstBookmark.lineId,
        pairId,
        period: period.value,
        direction: direction.value,
      };
    }
  };

  const returnToLine = (lineId: string): void => {
    activePairId.value = '';
    activeLineId.value = lineId;
    pendingFocus.value = {
      orgId: currentScope.value.orgId,
      lineId,
      pairId: '',
      period: period.value,
      direction: direction.value,
    };
  };

  const applyRollback = (): void => {
    if (viewState.value.kind !== 'loaded') return;
    viewState.value = {
      kind: 'loaded',
      envelope: closeGrandTotalEnvelope(viewState.value.envelope),
    };
  };

  const handleSessionExpired = (message = 'Сессия истекла. Войдите снова для просмотра состава.'): void => {
    activeGeneration += 1;
    if (activeLineId.value) {
      pendingFocus.value = {
        orgId: currentScope.value.orgId,
        lineId: activeLineId.value,
        pairId: activePairId.value,
        period: period.value,
        direction: direction.value,
      };
    }
    activePairId.value = '';
    viewState.value = {
      kind: 'session_expired',
      message,
      attemptKey: lastAttemptKey.value,
    };
  };

  const setScope = (next: HoldingContextScope): void => {
    const prev = currentScope.value;
    currentScope.value = next;
    const orgChanged = prev.orgId !== next.orgId;
    const epochChanged = prev.policyEpoch !== next.policyEpoch;
    const dirNarrowed = directionsNarrowed(prev.allowedDirections, next.allowedDirections);
    const activeDirRevoked =
      Boolean(direction.value) && !isDirectionAllowed(next.allowedDirections, direction.value);
    const rightsNarrowed =
      !next.canRead
      || epochChanged
      || prev.roleId !== next.roleId
      || dirNarrowed
      || activeDirRevoked;

    if (orgChanged) {
      // Never auto-substitute or leak focus bookmarks across organizations.
      activeGeneration += 1;
      direction.value = '';
      clearDisclosure(false);
      lastConfirmedVersion.value = null;
      viewState.value = { kind: 'idle' };
      return;
    }
    if (rightsNarrowed) {
      activeGeneration += 1;
      if (activeDirRevoked) {
        direction.value = '';
      }
      clearDisclosure(false);
      if (!next.canRead) {
        viewState.value = {
          kind: 'error',
          attemptKey: lastAttemptKey.value,
          problem: {
            status: 403,
            code: 'aifina.auth.permission_revoked',
            message: 'Доступ к составу группы отозван. Старое раскрытие закрыто.',
            retryable: false,
          },
        };
      } else {
        viewState.value = { kind: 'idle' };
      }
      return;
    }
    if (pendingFocus.value) {
      if (
        pendingFocus.value.orgId === next.orgId
        && isDirectionAllowed(next.allowedDirections, pendingFocus.value.direction)
      ) {
        activeLineId.value = pendingFocus.value.lineId;
      } else {
        pendingFocus.value = null;
        activeLineId.value = '';
      }
    }
  };

  const restoreFromRoute = (route: HoldingRouteState): void => {
    if (route.period) period.value = route.period;
    direction.value = route.direction;
    pageSize.value = route.pageSize;
    if (route.direction && !isDirectionAllowed(currentScope.value.allowedDirections, route.direction)) {
      activePairId.value = '';
      activeLineId.value = '';
      pendingFocus.value = null;
      return;
    }
    activePairId.value = route.pairId;
    activeLineId.value = route.lineId;
    if (route.lineId) {
      pendingFocus.value = {
        orgId: currentScope.value.orgId,
        lineId: route.lineId,
        pairId: route.pairId,
        period: period.value,
        direction: direction.value,
      };
    }
  };

  const snapshotRoute = (): HoldingRouteState => ({
    period: period.value,
    direction: direction.value,
    snapshotId: viewState.value.kind === 'loaded' ? (viewState.value.envelope.scope.snapshotId ?? '') : '',
    lineId: activeLineId.value,
    pairId: activePairId.value,
    pageSize: pageSize.value,
  });

  return {
    viewState,
    period,
    direction,
    pageSize,
    activePairId,
    activeLineId,
    lastConfirmedVersion,
    lastAttemptKey,
    pendingFocus,
    openComposition,
    refreshNewSnapshot,
    openPair,
    returnToLine,
    applyRollback,
    setScope,
    handleSessionExpired,
    restoreFromRoute,
    snapshotRoute,
  };
}
