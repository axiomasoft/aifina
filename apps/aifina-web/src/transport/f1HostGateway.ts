import {
  F1_CONTRACT_VERSION,
  F1_MAX_PAGE_LIMIT,
  F1_UI_SCHEMA_VERSION,
  SIBLING_INVOICE_ALLOWED_FIELDS,
  SIBLING_INVOICE_READ_ACTIONS,
  assertNoF1ForbiddenPayload,
  parseMoneyDto,
  validateSiblingInvoiceScreenV2,
  type MoneyDto,
  type SiblingInvoiceScreenV2,
} from './apiClient';
import { canonicalBody } from './canonicalBody';
import { fetchWithTimeout, isJsonContentType } from './http';
import { parseWireJson } from '../money/wireMoney';

export const F1_DEFAULT_SEAM_BASE = '/api/v1/seams/sibling';

const UUIDV7_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
const INVOICE_ID_RE = /^[A-Za-z0-9_-]{1,128}$/;
const ISO_DATE_RE = /^\d{4}-\d{2}-\d{2}$/;

export const F1_ALLOWED_GRID_FILTER_KEYS: ReadonlySet<string> = new Set([
  'status',
  'number',
  'dateFrom',
  'dateTo',
  'currency',
]);

export const F1_ALLOWED_GRID_SORT_FIELDS: ReadonlySet<string> = new Set([
  'date',
  'number',
  'totalGross',
  'paid',
  'balance',
  'status',
]);

export type F1GridFilterKey = 'status' | 'number' | 'dateFrom' | 'dateTo' | 'currency';
export type F1GridSortField = 'date' | 'number' | 'totalGross' | 'paid' | 'balance' | 'status';

export interface F1InvoiceRow {
  readonly invoiceId: string;
  readonly number: string;
  readonly date: string;
  readonly status: string;
  readonly totalGross: MoneyDto;
  readonly paid: MoneyDto;
  readonly balance: MoneyDto;
  readonly currency: string;
  readonly revision: string;
  readonly version: string;
}

export interface F1DealInvoicesPage {
  readonly dealUuid: string;
  readonly orgId: string;
  readonly role: string;
  readonly snapshot: string;
  readonly version: string;
  readonly invoices: readonly F1InvoiceRow[];
  readonly nextCursor: string | null;
}

export interface F1InvoiceDetail {
  readonly dealUuid: string;
  readonly orgId: string;
  readonly role: string;
  readonly snapshot: string;
  readonly invoiceId: string;
  readonly number: string;
  readonly date: string;
  readonly status: string;
  readonly totalGross: MoneyDto;
  readonly paid: MoneyDto;
  readonly balance: MoneyDto;
  readonly currency: string;
  readonly revision: string;
  readonly version: string;
  readonly allowedActions: readonly string[];
}

export interface F1InvoiceGridWindowRequest {
  readonly dealUuid: string;
  readonly version?: 'v1';
  readonly snapshot?: string;
  readonly filter?: Partial<Record<F1GridFilterKey, string | null>>;
  readonly sort?: { readonly field: F1GridSortField; readonly dir: 'asc' | 'desc' };
  readonly cursor?: string;
  readonly limit?: number;
}

export interface F1InvoiceGridWindowPage {
  readonly dealUuid: string;
  readonly orgId: string;
  readonly role: string;
  readonly snapshot: string;
  readonly version: string;
  readonly rows: readonly F1InvoiceRow[];
  readonly nextCursor: string | null;
}

export interface F1InvoiceFormPreviewRequest {
  readonly dealUuid: string;
  readonly invoiceId: string;
  readonly version?: 'v1';
  readonly snapshot?: string;
  readonly revision?: string;
  readonly fields?: readonly string[];
}

export interface F1InvoiceFormPreview {
  readonly dealUuid: string;
  readonly orgId: string;
  readonly role: string;
  readonly snapshot: string;
  readonly invoiceId: string;
  readonly revision: string;
  readonly version: string;
  readonly number?: string;
  readonly date?: string;
  readonly status?: string;
  readonly totalGross?: MoneyDto;
  readonly paid?: MoneyDto;
  readonly balance?: MoneyDto;
  readonly currency?: string;
  readonly allowedActions?: readonly string[];
}

export interface F1InvoicePdfRequest {
  readonly dealUuid: string;
  readonly invoiceId: string;
  readonly revision?: string;
  readonly snapshot?: string;
}

export interface F1InvoicePdfResponse {
  readonly dealUuid: string;
  readonly invoiceId: string;
  readonly contentType: 'application/pdf';
  readonly bytes: Uint8Array;
  readonly sha256Hex: string | null;
  readonly revision: string | null;
  readonly snapshot: string | null;
}

/**
 * Typed read-only F1 host gateway operations for C17/C18/C20b.
 * Browser code calls only host operations; no `getSiblingToken` and no `dispatchCommand`.
 */
export interface F1HostGateway {
  getInvoiceScreen(
    input: { readonly version: 'aifina.ui/v2' },
    signal?: AbortSignal,
  ): Promise<SiblingInvoiceScreenV2>;
  listInvoices(
    input: {
      readonly dealUuid: string;
      readonly version: 'v1';
      readonly cursor?: string;
      readonly limit?: number;
    },
    signal?: AbortSignal,
  ): Promise<F1DealInvoicesPage>;
  getInvoice(
    input: {
      readonly dealUuid: string;
      readonly invoiceId: string;
      readonly version: 'v1';
      readonly revision?: string;
      readonly snapshot?: string;
    },
    signal?: AbortSignal,
  ): Promise<F1InvoiceDetail>;
  gridWindow(
    input: F1InvoiceGridWindowRequest,
    signal?: AbortSignal,
  ): Promise<F1InvoiceGridWindowPage>;
  formPreview(
    input: F1InvoiceFormPreviewRequest,
    signal?: AbortSignal,
  ): Promise<F1InvoiceFormPreview>;
  getInvoicePdf?(
    input: F1InvoicePdfRequest,
    signal?: AbortSignal,
  ): Promise<F1InvoicePdfResponse>;
}

export class F1HostGatewayError extends Error {
  constructor(
    message: string,
    readonly status: number,
    readonly code: string,
  ) {
    super(message);
    this.name = 'F1HostGatewayError';
  }
}

export interface F1HostGatewayOptions {
  readonly basePath?: string;
  readonly apiVersion?: string;
  readonly csrfToken?: () => string | null | undefined;
}

function normalizeLocalBasePath(raw?: string): string {
  const base = (raw ?? F1_DEFAULT_SEAM_BASE).replace(/\/+$/, '');
  if (!/^\/(?!\/)/.test(base) || /[\\?#\s]/.test(base)) {
    throw new F1HostGatewayError('Expected a local host gateway path', 400, 'aifina.f1.invalid_base_path');
  }
  return base;
}

function requireDealUuidV7(dealUuid: string): string {
  if (!UUIDV7_RE.test(dealUuid)) {
    throw new F1HostGatewayError('Invalid deal UUIDv7', 422, 'aifina.f1.invalid_deal_uuid');
  }
  return dealUuid;
}

function requireInvoiceId(invoiceId: string): string {
  if (!INVOICE_ID_RE.test(invoiceId)) {
    throw new F1HostGatewayError('Invalid invoice identifier', 422, 'aifina.f1.invalid_invoice_id');
  }
  return invoiceId;
}

function requireLimit(limit?: number): number | undefined {
  if (limit === undefined) return undefined;
  if (!Number.isInteger(limit) || limit < 1 || limit > F1_MAX_PAGE_LIMIT) {
    throw new F1HostGatewayError('limit must be between 1 and 50', 422, 'aifina.f1.invalid_limit');
  }
  return limit;
}

function requireNonEmptyStr(rec: Record<string, unknown>, key: string): string {
  const val = rec[key];
  if (typeof val !== 'string' || !val) {
    throw new F1HostGatewayError(`Missing or invalid field: ${key}`, 502, 'aifina.f1.invalid_response');
  }
  return val;
}

function unwrapEnvelope(raw: unknown): {
  data: Record<string, unknown>;
  nextCursor: string | null;
} {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) {
    throw new F1HostGatewayError('Response must be a JSON object', 502, 'aifina.f1.invalid_response');
  }
  assertNoF1ForbiddenPayload(raw);
  const rec = raw as Record<string, unknown>;
  const data =
    typeof rec['data'] === 'object' && rec['data'] !== null && !Array.isArray(rec['data'])
      ? (rec['data'] as Record<string, unknown>)
      : rec;
  const meta =
    typeof rec['meta'] === 'object' && rec['meta'] !== null && !Array.isArray(rec['meta'])
      ? (rec['meta'] as Record<string, unknown>)
      : undefined;
  const rawCursor = meta && 'nextCursor' in meta ? meta['nextCursor'] : rec['nextCursor'];
  const nextCursor = typeof rawCursor === 'string' && rawCursor.length > 0 ? rawCursor : null;
  if (rawCursor !== undefined && rawCursor !== null && typeof rawCursor !== 'string') {
    throw new F1HostGatewayError('Invalid nextCursor type', 502, 'aifina.f1.invalid_response');
  }
  return { data, nextCursor };
}

function assertAllowedActions(raw: unknown): readonly string[] {
  if (!Array.isArray(raw) || !raw.every((a) => typeof a === 'string' && SIBLING_INVOICE_READ_ACTIONS.has(a))) {
    throw new F1HostGatewayError('Response contains forbidden action', 502, 'aifina.f1.forbidden_action');
  }
  return raw;
}

export function validateF1InvoiceRow(raw: unknown): F1InvoiceRow {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) {
    throw new F1HostGatewayError('Invoice row must be an object', 502, 'aifina.f1.invalid_row');
  }
  assertNoF1ForbiddenPayload(raw);
  const rec = raw as Record<string, unknown>;
  const invoiceId = requireNonEmptyStr(rec, 'invoiceId');
  const number = typeof rec['number'] === 'string' ? rec['number'] : '';
  const date = requireNonEmptyStr(rec, 'date');
  if (!ISO_DATE_RE.test(date)) {
    throw new F1HostGatewayError('Invalid invoice date format', 502, 'aifina.f1.invalid_row');
  }
  const status = requireNonEmptyStr(rec, 'status');
  const totalGross = parseMoneyDto(rec['totalGross']);
  const paid = parseMoneyDto(rec['paid']);
  const balance = parseMoneyDto(rec['balance']);
  const currency = requireNonEmptyStr(rec, 'currency');
  if (
    totalGross.currency !== currency ||
    paid.currency !== currency ||
    balance.currency !== currency
  ) {
    throw new F1HostGatewayError('Invoice row currency mismatch', 502, 'aifina.f1.currency_mismatch');
  }
  if (BigInt(totalGross.minor) - BigInt(paid.minor) !== BigInt(balance.minor)) {
    throw new F1HostGatewayError('Invoice balance mismatch', 502, 'aifina.f1.balance_mismatch');
  }
  const revision = requireNonEmptyStr(rec, 'revision');
  const version = requireNonEmptyStr(rec, 'version');
  if (version !== F1_CONTRACT_VERSION) {
    throw new F1HostGatewayError('Unsupported row contract version', 502, 'aifina.f1.unsupported_version');
  }
  return { invoiceId, number, date, status, totalGross, paid, balance, currency, revision, version };
}

function checkExpectedScope(
  data: Record<string, unknown>,
  expected: { dealUuid?: string; orgId?: string; role?: string; snapshot?: string; revision?: string },
): void {
  if (expected.dealUuid !== undefined && data['dealUuid'] !== expected.dealUuid) {
    throw new F1HostGatewayError('Deal scope mismatch', 409, 'aifina.f1.scope_mismatch');
  }
  if (expected.orgId !== undefined && data['orgId'] !== expected.orgId) {
    throw new F1HostGatewayError('Organization scope mismatch', 409, 'aifina.f1.scope_mismatch');
  }
  if (expected.role !== undefined && data['role'] !== expected.role) {
    throw new F1HostGatewayError('Role scope mismatch', 409, 'aifina.f1.scope_mismatch');
  }
  if (expected.snapshot !== undefined && expected.snapshot !== '' && data['snapshot'] !== expected.snapshot) {
    throw new F1HostGatewayError('Snapshot changed; reload required', 409, 'aifina.conflict.snapshot_stale');
  }
  if (expected.revision !== undefined && expected.revision !== '' && data['revision'] !== expected.revision) {
    throw new F1HostGatewayError('Revision changed; reload required', 409, 'aifina.conflict.snapshot_stale');
  }
}

export function validateF1DealInvoicesPage(
  raw: unknown,
  expected: { dealUuid: string; orgId?: string; role?: string; snapshot?: string },
): F1DealInvoicesPage {
  const { data, nextCursor } = unwrapEnvelope(raw);
  const dealUuid = requireNonEmptyStr(data, 'dealUuid');
  const orgId = requireNonEmptyStr(data, 'orgId');
  const role = requireNonEmptyStr(data, 'role');
  const snapshot = requireNonEmptyStr(data, 'snapshot');
  const version = requireNonEmptyStr(data, 'version');
  if (version !== F1_CONTRACT_VERSION) {
    throw new F1HostGatewayError('Unsupported register version', 502, 'aifina.f1.unsupported_version');
  }
  checkExpectedScope(data, expected);
  const rawList = data['invoices'];
  if (!Array.isArray(rawList) || rawList.length > F1_MAX_PAGE_LIMIT) {
    throw new F1HostGatewayError('Invalid invoice page size', 502, 'aifina.f1.invalid_response');
  }
  const invoices = rawList.map(validateF1InvoiceRow);
  return { dealUuid, orgId, role, snapshot, version, invoices, nextCursor };
}

export function validateF1InvoiceDetail(
  raw: unknown,
  expected: { dealUuid: string; invoiceId: string; orgId?: string; role?: string; snapshot?: string; revision?: string },
): F1InvoiceDetail {
  const { data } = unwrapEnvelope(raw);
  const row = validateF1InvoiceRow(data);
  const dealUuid = requireNonEmptyStr(data, 'dealUuid');
  const orgId = requireNonEmptyStr(data, 'orgId');
  const role = requireNonEmptyStr(data, 'role');
  const snapshot = requireNonEmptyStr(data, 'snapshot');
  checkExpectedScope(data, expected);
  if (row.invoiceId !== expected.invoiceId) {
    throw new F1HostGatewayError('Invoice identifier mismatch', 409, 'aifina.f1.scope_mismatch');
  }
  const allowedActions = assertAllowedActions(data['allowedActions']);
  return { dealUuid, orgId, role, snapshot, ...row, allowedActions };
}

export function validateF1GridWindowPage(
  raw: unknown,
  expected: { dealUuid: string; orgId?: string; role?: string; snapshot?: string },
): F1InvoiceGridWindowPage {
  const { data, nextCursor } = unwrapEnvelope(raw);
  const dealUuid = requireNonEmptyStr(data, 'dealUuid');
  const orgId = requireNonEmptyStr(data, 'orgId');
  const role = requireNonEmptyStr(data, 'role');
  const snapshot = requireNonEmptyStr(data, 'snapshot');
  const version = requireNonEmptyStr(data, 'version');
  if (version !== F1_CONTRACT_VERSION) {
    throw new F1HostGatewayError('Unsupported grid window version', 502, 'aifina.f1.unsupported_version');
  }
  checkExpectedScope(data, expected);
  const rawRows = data['rows'];
  if (!Array.isArray(rawRows) || rawRows.length > F1_MAX_PAGE_LIMIT) {
    throw new F1HostGatewayError('Invalid grid window size', 502, 'aifina.f1.invalid_response');
  }
  const rows = rawRows.map(validateF1InvoiceRow);
  return { dealUuid, orgId, role, snapshot, version, rows, nextCursor };
}

const PREVIEW_SCOPE_KEYS = new Set(['dealUuid', 'orgId', 'role', 'snapshot', 'invoiceId', 'revision', 'version']);

export function validateF1FormPreview(
  raw: unknown,
  expected: { dealUuid: string; invoiceId: string; orgId?: string; role?: string; snapshot?: string; revision?: string },
): F1InvoiceFormPreview {
  const { data } = unwrapEnvelope(raw);
  for (const key of Object.keys(data)) {
    if (!PREVIEW_SCOPE_KEYS.has(key) && !SIBLING_INVOICE_ALLOWED_FIELDS.has(key)) {
      throw new F1HostGatewayError(`Forbidden preview field: ${key}`, 502, 'aifina.f1.forbidden_field');
    }
  }
  const dealUuid = requireNonEmptyStr(data, 'dealUuid');
  const orgId = requireNonEmptyStr(data, 'orgId');
  const role = requireNonEmptyStr(data, 'role');
  const snapshot = requireNonEmptyStr(data, 'snapshot');
  const invoiceId = requireNonEmptyStr(data, 'invoiceId');
  const revision = requireNonEmptyStr(data, 'revision');
  const version = requireNonEmptyStr(data, 'version');
  if (version !== F1_CONTRACT_VERSION) {
    throw new F1HostGatewayError('Unsupported preview version', 502, 'aifina.f1.unsupported_version');
  }
  checkExpectedScope(data, expected);
  if (invoiceId !== expected.invoiceId) {
    throw new F1HostGatewayError('Preview invoice mismatch', 409, 'aifina.f1.scope_mismatch');
  }
  const totalGross = data['totalGross'] !== undefined ? parseMoneyDto(data['totalGross']) : undefined;
  const paid = data['paid'] !== undefined ? parseMoneyDto(data['paid']) : undefined;
  const balance = data['balance'] !== undefined ? parseMoneyDto(data['balance']) : undefined;
  const currency = typeof data['currency'] === 'string' ? data['currency'] : undefined;
  if (currency !== undefined) {
    for (const m of [totalGross, paid, balance]) {
      if (m && m.currency !== currency) {
        throw new F1HostGatewayError('Preview currency mismatch', 502, 'aifina.f1.currency_mismatch');
      }
    }
  }
  if (totalGross && paid && balance) {
    if (
      totalGross.currency !== paid.currency ||
      totalGross.currency !== balance.currency
    ) {
      throw new F1HostGatewayError('Preview currency mismatch', 502, 'aifina.f1.currency_mismatch');
    }
    if (BigInt(totalGross.minor) - BigInt(paid.minor) !== BigInt(balance.minor)) {
      throw new F1HostGatewayError('Invoice balance mismatch', 502, 'aifina.f1.balance_mismatch');
    }
  }
  const allowedActions =
    data['allowedActions'] !== undefined ? assertAllowedActions(data['allowedActions']) : undefined;
  const date = typeof data['date'] === 'string' ? data['date'] : undefined;
  if (date !== undefined && !ISO_DATE_RE.test(date)) {
    throw new F1HostGatewayError('Invalid preview date format', 502, 'aifina.f1.invalid_response');
  }
  return {
    dealUuid,
    orgId,
    role,
    snapshot,
    invoiceId,
    revision,
    version,
    ...(typeof data['number'] === 'string' ? { number: data['number'] } : {}),
    ...(date !== undefined ? { date } : {}),
    ...(typeof data['status'] === 'string' ? { status: data['status'] } : {}),
    ...(totalGross !== undefined ? { totalGross } : {}),
    ...(paid !== undefined ? { paid } : {}),
    ...(balance !== undefined ? { balance } : {}),
    ...(currency !== undefined ? { currency } : {}),
    ...(allowedActions !== undefined ? { allowedActions } : {}),
  };
}

/**
 * Reconciles schema, grid window, and form preview against one shared scope/version/snapshot.
 * Prevents mixing stale cursors, foreign fields, or mismatched org/role/deal views.
 */
export function reconcileF1ReadContext(input: {
  readonly screen: SiblingInvoiceScreenV2;
  readonly window?: F1InvoiceGridWindowPage;
  readonly preview?: F1InvoiceFormPreview;
}): void {
  const { screen, window: win, preview } = input;
  if (screen.schema !== F1_UI_SCHEMA_VERSION || screen.catalogVersion !== F1_UI_SCHEMA_VERSION) {
    throw new F1HostGatewayError('Unsupported screen schema version', 502, 'aifina.f1.unsupported_version');
  }
  if (win && (win.orgId !== screen.orgId || win.role !== screen.role || win.version !== screen.version)) {
    throw new F1HostGatewayError('Grid window scope differs from screen schema', 409, 'aifina.f1.scope_mismatch');
  }
  if (preview) {
    if (preview.orgId !== screen.orgId || preview.role !== screen.role || preview.version !== screen.version) {
      throw new F1HostGatewayError('Preview scope differs from screen schema', 409, 'aifina.f1.scope_mismatch');
    }
    if (win && (preview.dealUuid !== win.dealUuid || preview.snapshot !== win.snapshot)) {
      throw new F1HostGatewayError('Preview snapshot differs from grid window', 409, 'aifina.conflict.snapshot_stale');
    }
    const allowed = new Set(screen.fields);
    for (const key of ['number', 'date', 'status', 'totalGross', 'paid', 'balance', 'currency', 'allowedActions'] as const) {
      if (preview[key] !== undefined && !allowed.has(key)) {
        throw new F1HostGatewayError(`Preview field '${key}' is not permitted by screen schema`, 502, 'aifina.f1.forbidden_field');
      }
    }
  }
}

function validateGridRequest(input: F1InvoiceGridWindowRequest): Record<string, unknown> {
  const dealUuid = requireDealUuidV7(input.dealUuid);
  const limit = requireLimit(input.limit);
  const body: Record<string, unknown> = { dealUuid };
  if (input.snapshot !== undefined) body['snapshot'] = input.snapshot;
  if (input.cursor !== undefined) body['cursor'] = input.cursor;
  if (limit !== undefined) body['limit'] = limit;
  if (input.filter !== undefined) {
    const cleanFilter: Record<string, string | null> = {};
    for (const [k, v] of Object.entries(input.filter)) {
      if (!F1_ALLOWED_GRID_FILTER_KEYS.has(k)) {
        throw new F1HostGatewayError(`Filter key '${k}' is not allowed`, 422, 'aifina.f1.invalid_filter');
      }
      if (v !== undefined) cleanFilter[k] = v;
    }
    body['filter'] = cleanFilter;
  }
  if (input.sort !== undefined) {
    if (
      !F1_ALLOWED_GRID_SORT_FIELDS.has(input.sort.field) ||
      (input.sort.dir !== 'asc' && input.sort.dir !== 'desc')
    ) {
      throw new F1HostGatewayError('Invalid grid sort specification', 422, 'aifina.f1.invalid_sort');
    }
    body['sort'] = { field: input.sort.field, dir: input.sort.dir };
  }
  assertNoF1ForbiddenPayload(body);
  return body;
}

function validatePreviewRequest(input: F1InvoiceFormPreviewRequest): Record<string, unknown> {
  const dealUuid = requireDealUuidV7(input.dealUuid);
  const invoiceId = requireInvoiceId(input.invoiceId);
  const body: Record<string, unknown> = { dealUuid, invoiceId };
  if (input.snapshot !== undefined) body['snapshot'] = input.snapshot;
  if (input.revision !== undefined) body['revision'] = input.revision;
  if (input.fields !== undefined) {
    for (const f of input.fields) {
      if (!SIBLING_INVOICE_ALLOWED_FIELDS.has(f)) {
        throw new F1HostGatewayError(`Preview field '${f}' is not allowed`, 422, 'aifina.f1.forbidden_field');
      }
    }
    body['fields'] = [...input.fields];
  }
  assertNoF1ForbiddenPayload(body);
  return body;
}

/**
 * Host-session-only F1 gateway client (`credentials: 'same-origin'`, zero `X-Sibling-Token`,
 * zero `getSiblingToken`, zero `dispatchCommand`, closed route allowlist).
 */
export function createHostF1Gateway(options: F1HostGatewayOptions = {}): F1HostGateway {
  const basePath = normalizeLocalBasePath(options.basePath);
  const apiVersion = options.apiVersion ?? '2026-10-01';

  const sendJson = async (
    method: 'GET' | 'POST',
    path: string,
    body?: Record<string, unknown>,
    signal?: AbortSignal,
  ): Promise<unknown> => {
    const headers = new Headers({ Accept: 'application/json', 'AiFina-Version': apiVersion });
    const init: RequestInit = {
      method,
      headers,
      credentials: 'same-origin',
      ...(signal ? { signal } : {}),
    };
    if (method === 'POST') {
      headers.set('Content-Type', 'application/json');
      const csrf = options.csrfToken?.();
      if (csrf) headers.set('X-CSRF-Token', csrf);
      init.body = canonicalBody(body ?? {});
    }
    const response = await fetchWithTimeout(path, init);
    if (!isJsonContentType(response.headers.get('content-type'))) {
      throw new F1HostGatewayError(
        'Unexpected response content type',
        502,
        'aifina.transport.unexpected_content_type',
      );
    }
    const text = await response.text();
    signal?.throwIfAborted();
    return parseWireJson(text);
  };

  return {
    async getInvoiceScreen(input, signal) {
      if (input.version !== F1_UI_SCHEMA_VERSION) {
        throw new F1HostGatewayError(
          `Unsupported UI schema version '${input.version}'`,
          422,
          'aifina.studio.unsupported_schema_version',
        );
      }
      const raw = await sendJson(
        'GET',
        `${basePath}/screens/invoice?version=${encodeURIComponent(input.version)}`,
        undefined,
        signal,
      );
      return validateSiblingInvoiceScreenV2(raw);
    },

    async listInvoices(input, signal) {
      const dealUuid = requireDealUuidV7(input.dealUuid);
      if (input.version !== F1_CONTRACT_VERSION) {
        throw new F1HostGatewayError('Unsupported register version', 422, 'aifina.f1.unsupported_version');
      }
      const limit = requireLimit(input.limit);
      const params = new URLSearchParams();
      if (input.cursor !== undefined && input.cursor.length > 0) params.set('cursor', input.cursor);
      if (limit !== undefined) params.set('limit', String(limit));
      const qs = params.toString();
      const raw = await sendJson(
        'GET',
        `${basePath}/deals/${dealUuid}/invoices${qs ? `?${qs}` : ''}`,
        undefined,
        signal,
      );
      return validateF1DealInvoicesPage(raw, { dealUuid });
    },

    async getInvoice(input, signal) {
      const dealUuid = requireDealUuidV7(input.dealUuid);
      const invoiceId = requireInvoiceId(input.invoiceId);
      if (input.version !== F1_CONTRACT_VERSION) {
        throw new F1HostGatewayError('Unsupported invoice version', 422, 'aifina.f1.unsupported_version');
      }
      const params = new URLSearchParams();
      if (input.revision !== undefined && input.revision.length > 0) params.set('revision', input.revision);
      if (input.snapshot !== undefined && input.snapshot.length > 0) params.set('snapshot', input.snapshot);
      const qs = params.toString();
      const raw = await sendJson(
        'GET',
        `${basePath}/deals/${dealUuid}/invoices/${invoiceId}${qs ? `?${qs}` : ''}`,
        undefined,
        signal,
      );
      return validateF1InvoiceDetail(raw, {
        dealUuid,
        invoiceId,
        ...(input.revision !== undefined ? { revision: input.revision } : {}),
        ...(input.snapshot !== undefined ? { snapshot: input.snapshot } : {}),
      });
    },

    async gridWindow(input, signal) {
      if (input.version !== undefined && input.version !== F1_CONTRACT_VERSION) {
        throw new F1HostGatewayError('Unsupported grid window version', 422, 'aifina.f1.unsupported_version');
      }
      const body = validateGridRequest(input);
      const raw = await sendJson('POST', `${basePath}/invoice/grid-window`, body, signal);
      return validateF1GridWindowPage(raw, {
        dealUuid: input.dealUuid,
        ...(input.snapshot !== undefined ? { snapshot: input.snapshot } : {}),
      });
    },

    async formPreview(input, signal) {
      if (input.version !== undefined && input.version !== F1_CONTRACT_VERSION) {
        throw new F1HostGatewayError('Unsupported form preview version', 422, 'aifina.f1.unsupported_version');
      }
      const body = validatePreviewRequest(input);
      const raw = await sendJson('POST', `${basePath}/invoice/form-preview`, body, signal);
      return validateF1FormPreview(raw, {
        dealUuid: input.dealUuid,
        invoiceId: input.invoiceId,
        ...(input.snapshot !== undefined ? { snapshot: input.snapshot } : {}),
        ...(input.revision !== undefined ? { revision: input.revision } : {}),
      });
    },

    async getInvoicePdf(input, signal) {
      const dealUuid = requireDealUuidV7(input.dealUuid);
      const invoiceId = requireInvoiceId(input.invoiceId);
      const params = new URLSearchParams();
      if (input.revision !== undefined && input.revision.length > 0) params.set('revision', input.revision);
      if (input.snapshot !== undefined && input.snapshot.length > 0) params.set('snapshot', input.snapshot);
      const qs = params.toString();
      const response = await fetchWithTimeout(
        `${basePath}/deals/${dealUuid}/invoices/${invoiceId}/pdf${qs ? `?${qs}` : ''}`,
        {
          method: 'GET',
          headers: new Headers({ Accept: 'application/pdf', 'AiFina-Version': apiVersion }),
          credentials: 'same-origin',
          ...(signal ? { signal } : {}),
        },
      );
      const rawCt = response.headers.get('content-type') ?? '';
      const mediaType = rawCt.split(';', 1)[0]?.trim().toLowerCase() ?? '';
      if (mediaType !== 'application/pdf') {
        throw new F1HostGatewayError(
          'Unexpected PDF content type',
          502,
          'aifina.transport.unexpected_content_type',
        );
      }
      const buf = new Uint8Array(await response.arrayBuffer());
      signal?.throwIfAborted();
      const head = new TextDecoder('ascii', { fatal: false }).decode(buf.subarray(0, 10));
      const tail = new TextDecoder('ascii', { fatal: false }).decode(
        buf.subarray(Math.max(0, buf.byteLength - 2048)),
      );
      if (!/^%PDF-[12]\.\d/.test(head) || !tail.includes('%%EOF')) {
        throw new F1HostGatewayError(
          'Invalid PDF document format',
          502,
          'aifina.sibling.pdf_invalid_format',
        );
      }
      const sample = new TextDecoder('ascii', { fatal: false }).decode(
        buf.subarray(0, Math.min(buf.byteLength, 4096)),
      );
      if (/vault:\/\//i.test(sample)) {
        throw new F1HostGatewayError(
          'Forbidden storage link in PDF response',
          503,
          'aifina.sibling.pdf_unavailable',
        );
      }
      const shaHeader = response.headers.get('x-artifact-sha256');
      const sha256Hex = shaHeader && /^[0-9a-f]{64}$/.test(shaHeader) ? shaHeader : null;
      const revision = response.headers.get('x-aifina-document-revision');
      const snapshot = response.headers.get('x-aifina-snapshot');
      if (input.revision !== undefined && revision !== null && revision !== input.revision) {
        throw new F1HostGatewayError(
          'Document revision changed',
          409,
          'aifina.conflict.snapshot_stale',
        );
      }
      if (input.snapshot !== undefined && snapshot !== null && snapshot !== input.snapshot) {
        throw new F1HostGatewayError(
          'Deal snapshot changed',
          409,
          'aifina.conflict.snapshot_stale',
        );
      }
      return {
        dealUuid,
        invoiceId,
        contentType: 'application/pdf',
        bytes: buf,
        sha256Hex,
        revision,
        snapshot,
      };
    },
  };
}
