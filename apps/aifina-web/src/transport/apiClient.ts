// Thin React 19 / TypeScript transport client for AiFina 2.0 (`crates/aifina-api`).
// STRICT: tsc --strict, noUncheckedIndexedAccess, exactOptionalPropertyTypes, 0 `any`, 0 `number` for money.

export type MinorUnitsStr = string & { readonly __brand: 'MinorUnitsI64' };
export type CurrencyCode = string & { readonly __brand: 'Iso4217Currency' };
export type PrefixedUlid = string & { readonly __brand: 'PrefixedUlid' };

export type MoneyDto = Readonly<{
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

/** Exact ISO 4217 formatting via BigInt — preserves values > 2^53 (`9007199254740993`) losslessly. */
export function formatMoneyDto(
  m: MoneyDto,
  thousandsSep = '\u00A0',
  decSep = ',',
): string {
  const n = BigInt(m.minor);
  const neg = n < 0n;
  const digits = (neg ? -n : n).toString().padStart(3, '0');
  const frac = digits.slice(-2);
  const whole = digits.slice(0, -2).replace(/\B(?=(\d{3})+(?!\d))/g, thousandsSep);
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
  readonly id: string;
  readonly component: AfComponentKind;
  readonly title?: string;
  readonly label?: string;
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

export function validateUiSchemaCatalog(schema: UiSchemaV2): void {
  if (schema.schemaVersion !== 'aifina.ui/v2') {
    throw new Error('UNSUPPORTED_UI_SCHEMA_VERSION');
  }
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
  ) {}

  async fetchUiSchemaV2(schemaId: string, signal?: AbortSignal): Promise<UiSchemaV2> {
    const res = await fetch(
      `${this.baseUrl}/api/v1/ui/screens/${encodeURIComponent(schemaId)}`,
      {
        method: 'GET',
        headers: {
          Accept: 'application/json',
          'AiFina-Version': this.apiVersion,
        },
        credentials: 'include',
        ...(signal !== undefined ? { signal } : {}),
      },
    );
    if (!res.ok) {
      throw new Error(`HTTP_${res.status}`);
    }
    const schema = (await res.json()) as UiSchemaV2;
    validateUiSchemaCatalog(schema);
    return schema;
  }

  async dispatchCommand<TResp>(
    path: string,
    body: Readonly<Record<string, unknown>>,
    idempotencyKey: string,
    signal?: AbortSignal,
  ): Promise<TResp> {
    const res = await fetch(`${this.baseUrl}${path}`, {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        Accept: 'application/json',
        'AiFina-Version': this.apiVersion,
        'Idempotency-Key': idempotencyKey,
      },
      credentials: 'include',
      body: JSON.stringify(body),
      ...(signal !== undefined ? { signal } : {}),
    });
    if (!res.ok) {
      throw new Error(`HTTP_${res.status}`);
    }
    return (await res.json()) as TResp;
  }
}
