import {canonicalBody} from './canonicalBody';
import type {WireMoney} from '../money/wireMoney';
import { fetchWithTimeout } from './http';

export type MinorUnitsStr = string & { readonly __brand: 'MinorUnitsI64' };
export type CurrencyCode = string & { readonly __brand: 'Iso4217Currency' };
export type PrefixedUlid = string & { readonly __brand: 'PrefixedUlid' };

export type MoneyDto = WireMoney & Readonly<{
  minor: MinorUnitsStr;
  currency: CurrencyCode;
}>;

const CANONICAL_I64_RE = /^(?:0|-?[1-9][0-9]{0,18})$/;
const ISO_4217_RE = /^[A-Z]{3}$/;
const PREFIXED_ULID_RE = /^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$/;
const I64_MIN = -(1n << 63n);
const I64_MAX = (1n << 63n) - 1n;

export function parseMoneyDto(raw: unknown): MoneyDto {
  if (typeof raw !== 'object' || raw === null) {
    throw new TypeError('aifina.core.invalid_money_object');
  }
  const rec = raw as Record<string, unknown>;
  if (typeof rec['minor'] !== 'string' || !CANONICAL_I64_RE.test(rec['minor'])) {
    throw new TypeError('aifina.core.money_minor_must_be_canonical_string');
  }
  const val = BigInt(rec['minor']);
  if (val < I64_MIN || val > I64_MAX) {
    throw new RangeError('aifina.core.money_i64_out_of_range');
  }
  if (typeof rec['currency'] !== 'string' || !ISO_4217_RE.test(rec['currency'])) {
    throw new TypeError('aifina.core.invalid_iso4217_currency');
  }
  return {
    minor: rec['minor'] as MinorUnitsStr,
    currency: rec['currency'] as CurrencyCode,
  };
}

export function parsePrefixedUlid(raw: unknown): PrefixedUlid {
  if (typeof raw !== 'string' || !PREFIXED_ULID_RE.test(raw)) {
    throw new TypeError('aifina.core.invalid_prefixed_ulid');
  }
  return raw as PrefixedUlid;
}

const ISO_4217_ZERO_DECIMALS: ReadonlySet<string> = new Set([
  'BIF',
  'CLP',
  'DJF',
  'GNF',
  'ISK',
  'JPY',
  'KMF',
  'KRW',
  'PYG',
  'RWF',
  'UGX',
  'UYI',
  'VND',
  'VUV',
  'XAF',
  'XOF',
  'XPF',
]);

const ISO_4217_THREE_DECIMALS: ReadonlySet<string> = new Set([
  'BHD',
  'IQD',
  'JOD',
  'KWD',
  'LYD',
  'OMR',
  'TND',
]);

const ISO_4217_FOUR_DECIMALS: ReadonlySet<string> = new Set(['CLF', 'UYW']);

/** Returns the exact ISO 4217 minor-unit exponent (`0`, `2`, `3`, or `4`) for a currency code. */
export function iso4217MinorDigits(currency: CurrencyCode): 0 | 2 | 3 | 4 {
  if (ISO_4217_ZERO_DECIMALS.has(currency)) return 0;
  if (ISO_4217_THREE_DECIMALS.has(currency)) return 3;
  if (ISO_4217_FOUR_DECIMALS.has(currency)) return 4;
  return 2;
}

/** Exact ISO 4217 formatting via BigInt — preserves values > 2^53 (`9007199254740993`) losslessly
 *  and honors exact per-currency minor-unit exponents (`0` for JPY/KRW, `2` for RUB/USD, `3` for KWD, `4` for CLF). */
export function formatMoneyDto(
  m: MoneyDto,
  thousandsSep = '\u00A0',
  decSep = ',',
): string {
  const n = BigInt(m.minor);
  const neg = n < 0n;
  const rawDigits = (neg ? -n : n).toString();
  const scale = iso4217MinorDigits(m.currency);
  if (scale === 0) {
    const whole = rawDigits.replace(/\B(?=(\d{3})+(?!\d))/g, thousandsSep);
    return `${neg ? '−' : ''}${whole} ${m.currency}`;
  }
  const digits = rawDigits.padStart(scale + 1, '0');
  const frac = digits.slice(-scale);
  const whole = digits.slice(0, -scale).replace(/\B(?=(\d{3})+(?!\d))/g, thousandsSep);
  return `${neg ? '−' : ''}${whole}${decSep}${frac} ${m.currency}`;
}

export type AfComponentKind =
  | 'AfPage'
  | 'AfSection'
  | 'AfTabs'
  | 'AfCard'
  | 'AfForm'
  | 'AfField'
  | 'AfDataGrid'
  | 'AfToolbar'
  | 'AfFilterBar'
  | 'AfReportSkd'
  | 'AfKpi'
  | 'AfWebViewSlot';

export const CATALOG_ALLOWED_CHILDREN: Readonly<
  Record<AfComponentKind, ReadonlySet<AfComponentKind>>
> = {
  AfPage: new Set<AfComponentKind>([
    'AfToolbar',
    'AfFilterBar',
    'AfSection',
    'AfTabs',
    'AfCard',
    'AfForm',
    'AfDataGrid',
    'AfReportSkd',
    'AfKpi',
    'AfWebViewSlot',
  ]),
  AfSection: new Set<AfComponentKind>([
    'AfToolbar',
    'AfFilterBar',
    'AfCard',
    'AfForm',
    'AfDataGrid',
    'AfReportSkd',
    'AfKpi',
    'AfField',
    'AfWebViewSlot',
  ]),
  AfTabs: new Set<AfComponentKind>([
    'AfSection',
    'AfCard',
    'AfForm',
    'AfDataGrid',
    'AfReportSkd',
    'AfWebViewSlot',
  ]),
  AfCard: new Set<AfComponentKind>(['AfForm', 'AfField', 'AfKpi', 'AfToolbar']),
  AfForm: new Set<AfComponentKind>(['AfField', 'AfDataGrid']),
  AfField: new Set<AfComponentKind>(),
  AfDataGrid: new Set<AfComponentKind>(),
  AfToolbar: new Set<AfComponentKind>(),
  AfFilterBar: new Set<AfComponentKind>(),
  AfReportSkd: new Set<AfComponentKind>(),
  AfKpi: new Set<AfComponentKind>(),
  AfWebViewSlot: new Set<AfComponentKind>(),
};

export interface UiNodeBase {
  readonly extensionId?: string;
  readonly resourceUri?: string;
  readonly minHeightPx?: number;
  readonly id: string;
  readonly component: AfComponentKind;
  readonly title?: string;
  readonly label?: string;
  readonly queryRef?: string;
  readonly columns?: readonly {key:string; title:string}[];
  readonly bind?:string;
  readonly fieldKind?:string;
  readonly children?: readonly UiNodeBase[];
}

export interface UiSchemaV2 {
  readonly schemaVersion: 'aifina.ui/v2';
  readonly schemaId: string;
  readonly revisionId: PrefixedUlid;
  readonly title: string;
  readonly entityRef: string;
  readonly brandOklch: readonly [string, string, string];
  readonly root: UiNodeBase & { readonly component: 'AfPage' };
}

export const F1_CONTRACT_VERSION = 'v1' as const;
export const F1_UI_SCHEMA_VERSION = 'aifina.ui/v2' as const;
export const F1_MAX_PAGE_LIMIT = 50;

export const SIBLING_INVOICE_ALLOWED_FIELDS: ReadonlySet<string> = new Set([
  'invoiceId',
  'number',
  'date',
  'status',
  'totalGross',
  'paid',
  'balance',
  'currency',
  'version',
  'revision',
  'snapshot',
  'allowedActions',
]);

export const SIBLING_INVOICE_READ_ACTIONS: ReadonlySet<string> = new Set([
  'view',
  'open',
  'pdf',
]);

export const F1_FORBIDDEN_KEYS: ReadonlySet<string> = new Set([
  'command',
  'commands',
  'edit',
  'mutation',
  'mutations',
  'patch',
  'changes',
  'draft',
  'draftid',
  'formsessionid',
  'sessionid',
  'manualmemo',
  'ledger.manual_memo',
  'operations',
  'op',
  'action',
]);

export interface SiblingInvoiceScreenV2 {
  readonly schema: 'aifina.ui/v2';
  readonly catalogVersion: 'aifina.ui/v2';
  readonly version: string;
  readonly orgId: string;
  readonly role: string;
  readonly revision: string;
  readonly fields: readonly string[];
  readonly allowedActions: readonly string[];
}

export function assertNoF1ForbiddenPayload(value: unknown): void {
  if (Array.isArray(value)) {
    for (const item of value) assertNoF1ForbiddenPayload(item);
    return;
  }
  if (typeof value !== 'object' || value === null) return;
  for (const [k, v] of Object.entries(value)) {
    if (F1_FORBIDDEN_KEYS.has(k.toLowerCase())) {
      throw new Error(`FORBIDDEN_F1_KEY:${k}`);
    }
    if (k === 'schemaId' && v === 'ledger.manual_memo') {
      throw new Error('FORBIDDEN_F1_MANUAL_MEMO');
    }
    assertNoF1ForbiddenPayload(v);
  }
}

const UUIDV7_TARGET_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
const INVOICE_TARGET_ID_RE = /^[A-Za-z0-9_-]{1,128}$/;

export interface F1InvoiceOpenTarget {
  readonly kind: 'invoice';
  readonly dealUuid: string;
  readonly invoiceId: string;
  readonly orgId: string;
  readonly role: string;
  readonly snapshot: string;
  readonly revision: string;
  readonly version: 'v1';
}

export function createF1InvoiceOpenTarget(
  input: Omit<F1InvoiceOpenTarget, 'kind'>,
): F1InvoiceOpenTarget {
  assertNoF1ForbiddenPayload(input);
  if (!UUIDV7_TARGET_RE.test(input.dealUuid)) {
    throw new Error('INVALID_F1_DEAL_TARGET');
  }
  if (!INVOICE_TARGET_ID_RE.test(input.invoiceId)) {
    throw new Error('INVALID_F1_INVOICE_TARGET');
  }
  if (!input.orgId || !input.role || !input.snapshot || !input.revision) {
    throw new Error('MISSING_F1_TARGET_SCOPE');
  }
  if (input.version !== F1_CONTRACT_VERSION) {
    throw new Error('UNSUPPORTED_F1_TARGET_VERSION');
  }
  return Object.freeze({
    kind: 'invoice',
    dealUuid: input.dealUuid,
    invoiceId: input.invoiceId,
    orgId: input.orgId,
    role: input.role,
    snapshot: input.snapshot,
    revision: input.revision,
    version: F1_CONTRACT_VERSION,
  });
}

const SIBLING_INVOICE_SCREEN_KEYS: ReadonlySet<string> = new Set([
  'schema',
  'catalogVersion',
  'version',
  'orgId',
  'role',
  'revision',
  'fields',
  'allowedActions',
]);

export function validateSiblingInvoiceScreenV2(raw: unknown): SiblingInvoiceScreenV2 {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) {
    throw new Error('UNSUPPORTED_UI_SCHEMA_VERSION');
  }
  assertNoF1ForbiddenPayload(raw);
  const rec = raw as Record<string, unknown>;
  for (const key of Object.keys(rec)) {
    if (!SIBLING_INVOICE_SCREEN_KEYS.has(key)) {
      throw new Error(`FORBIDDEN_INVOICE_SCREEN_KEY:${key}`);
    }
  }
  if (rec['schema'] !== F1_UI_SCHEMA_VERSION || rec['catalogVersion'] !== F1_UI_SCHEMA_VERSION) {
    throw new Error('UNSUPPORTED_UI_SCHEMA_VERSION');
  }
  if (rec['version'] !== F1_CONTRACT_VERSION) {
    throw new Error('UNSUPPORTED_UI_SCHEMA_VERSION');
  }
  for (const key of ['orgId', 'role', 'revision'] as const) {
    if (typeof rec[key] !== 'string' || !rec[key]) {
      throw new Error(`MISSING_SCREEN_FIELD:${key}`);
    }
  }
  const fields = rec['fields'];
  const actions = rec['allowedActions'];
  if (!Array.isArray(fields) || !fields.every((f) => typeof f === 'string' && SIBLING_INVOICE_ALLOWED_FIELDS.has(f))) {
    throw new Error('FORBIDDEN_INVOICE_FIELD');
  }
  if (!Array.isArray(actions) || !actions.every((a) => typeof a === 'string' && SIBLING_INVOICE_READ_ACTIONS.has(a))) {
    throw new Error('FORBIDDEN_WRITE_ACTION');
  }
  return rec as unknown as SiblingInvoiceScreenV2;
}

export function validateF1UiSchemaV2(schema: UiSchemaV2): void {
  validateUiSchemaCatalog(schema);
  if (schema.schemaId === 'ledger.manual_memo' || schema.entityRef === 'ledger.manual_memo') {
    throw new Error('FORBIDDEN_F1_MANUAL_MEMO');
  }
  assertNoF1ForbiddenPayload(schema);
}

export function validateUiSchemaCatalog(schema: UiSchemaV2): void {
  if (schema.schemaVersion !== 'aifina.ui/v2') {
    throw new Error('UNSUPPORTED_UI_SCHEMA_VERSION');
  }
  if (schema.root.component !== "AfPage") throw new Error("UNALLOWED_PARENT");
  const seen = new Set<string>();
  const walk = (node: UiNodeBase, containerDepth: number): void => {
    if (seen.has(node.id)) {
      throw new Error(`DUPLICATE_NODE_ID:${node.id}`);
    }
    seen.add(node.id);
    const allowed = CATALOG_ALLOWED_CHILDREN[node.component];
    for (const child of node.children ?? []) {
      if (!allowed.has(child.component)) {
        throw new Error(`UNALLOWED_CHILD:${node.component}->${child.component}`);
      }
      const isContainer =
        child.component === 'AfSection' ||
        child.component === 'AfTabs' ||
        child.component === 'AfCard';
      const nextDepth = isContainer ? containerDepth + 1 : containerDepth;
      if (nextDepth > 2) {
        throw new Error(`AXF_MAX_CONTAINER_DEPTH_EXCEEDED:${child.id}`);
      }
      walk(child, nextDepth);
    }
  };
  walk(schema.root, 0);
}

export class AifinaApiClient {
  constructor(
    private readonly baseUrl: string,
    private readonly apiVersion = '2026-10-01',
    private readonly getSiblingToken?: () => Promise<string>,
  ) {}

  async request(path: string, init: RequestInit = {}): Promise<Response> {
    const headers = new Headers(init.headers);
    headers.set('AiFina-Version', this.apiVersion);
    if (this.getSiblingToken) headers.set('X-Sibling-Token', await this.getSiblingToken());
    const res = await fetchWithTimeout(this.baseUrl + path, { ...init, headers,
      credentials: this.getSiblingToken ? 'omit' : 'include' });
    return res;
  }

  async fetchUiSchemaV2(schemaId: string, signal?: AbortSignal): Promise<UiSchemaV2> {
    const res = await this.request(`/api/v1/ui/screens/${encodeURIComponent(schemaId)}`, {
      headers: { Accept: 'application/json' }, ...(signal ? { signal } : {}),
    });
    if (!res.ok) {
      throw new Error(`UI_SCHEMA_FETCH_FAILED:${res.status}`);
    }
    const schema = (await res.json()) as UiSchemaV2;
    validateUiSchemaCatalog(schema);
    return schema;
  }

  async fetchSiblingInvoiceScreenV2(signal?: AbortSignal): Promise<SiblingInvoiceScreenV2> {
    const res = await this.request(
      `/api/v1/seams/sibling/screens/invoice?version=${encodeURIComponent('aifina.ui/v2')}`,
      { headers: { Accept: 'application/json' }, ...(signal ? { signal } : {}) },
    );
    if (!res.ok) {
      throw new Error(`SIBLING_INVOICE_SCHEMA_FAILED:${res.status}`);
    }
    const raw = (await res.json()) as unknown;
    return validateSiblingInvoiceScreenV2(raw);
  }

  async dispatchCommand<TResp>(
    path: string, body: Readonly<Record<string, unknown>>, idempotencyKey: string, signal?: AbortSignal,
  ): Promise<TResp> {
    const res = await this.request(path, { method: 'POST',
      headers: { 'Content-Type': 'application/json', Accept: 'application/json', 'Idempotency-Key': idempotencyKey },
      body: canonicalBody(body), ...(signal ? { signal } : {}),
    });
    return res.json() as Promise<TResp>;
  }
}
