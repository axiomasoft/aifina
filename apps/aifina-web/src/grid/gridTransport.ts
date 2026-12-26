import {canonicalBody} from '../transport/canonicalBody';
import {parseWireJson} from "../money/wireMoney";
import { AifinaApiClient, parseMoneyDto } from '../transport/apiClient';
import {bff} from '../transport/bffClient';
import {decimal, type Column} from './gridEditing';
import type {
  F1InvoiceFormPreviewRequest,
  F1InvoiceGridWindowRequest,
} from '../transport/f1HostGateway';

export type Filters = {accountId: string; bookCode: string; currency: string; period: {start: string; end: string}};
export type Cursor = {sortKey: string; ulid: string};
type Cells = Record<string, unknown>;
export type GridRow = {key: Cursor; cells: Cells};
export type WindowPage = {gridSessionId?: string; rows: GridRow[]; pinnedFooterRows: Cells[]; queryEpoch: number; pinnedWatermark: string; cursor: Cursor | null};
export type WindowInput = {pinnedWatermark:string|null; cursor: Cursor | null; filters: Filters; limit: number; queryEpoch: number};
export type Edit = {
  clientOpId: string;
  value: {currency:string; minor:string};
  field: string;
  rowId: string;
  documentId?: string;
  instanceId?: string;
  schemaId?: string;
  expectedRevision?: string | number;
  pinnedWatermark?: string;
};
export type RefEdit = {
  clientOpId: string;
  value: {ref:string; label:string};
  field: string;
  rowId: string;
  documentId?: string;
  instanceId?: string;
  schemaId?: string;
  expectedRevision?: string | number;
  pinnedWatermark?: string;
};
export type PasteEdit = {
  clientOpId: string;
  kind: 'PasteTsvRange';
  currency: string;
  tsv: string;
  rows: string[];
  columns: string[];
  documentId?: string;
  instanceId?: string;
  schemaId?: string;
  expectedRevision?: string | number;
  capability?: 'legacy' | 'extended';
};
export type RangeKeysRequest = {
  kind: 'ResolveRangeKeys';
  documentId: string;
  instanceId: string;
  schemaId?: string;
  currency?: string;
  count: number;
  startOffset?: number;
  allocate?: boolean;
};
export type RangeKeysResponse = {
  documentId: string;
  instanceId: string;
  schemaId: string;
  revision: number;
  rowKeys: string[];
};
export type AttemptOutcomeRequest = {
  kind: 'QueryAttemptOutcome';
  documentId: string;
  instanceId: string;
  clientOpId: string;
};
export type AttemptOutcomeResponse =
  | { status: 'unknown'; ackClientOpId: string; documentId?: string }
  | ({ status: 'applied' } & Receipt);
export type Receipt = {
  ackClientOpId: string;
  patch: {path?: string; value: unknown}[];
  total?: unknown;
  sequence?: number;
  revision?: string | number;
  currentRevision?: string | number;
  appliedRows?: number;
  replayed?: boolean;
};

export type PasteCellError = {
  rowIndex: number;
  colIndex: number;
  rowId: string;
  column: string;
  rawValue: string;
  reason: string;
};

export type PasteValidationResult =
  | {
      ok: true;
      command: Omit<PasteEdit, 'clientOpId'>;
      normalizedCells: Record<string, string>;
      rawTsv: string;
      rows: string[];
      columns: string[];
      currency: string;
    }
  | {
      ok: false;
      rawTsv: string;
      errors: PasteCellError[];
      summary: string;
    };

export type ConflictChoice = 'pending' | 'keep_entered' | 'accept_current';

export type RevisionConflict = {
  key: string;
  rowId: string;
  field: string;
  enteredValue: string;
  currentValue: string;
  expectedRevision: string;
  currentRevision: string;
  choice: ConflictChoice;
  reason: string;
  deleted?: boolean;
};

export type RowAbsenceReason =
  | 'hidden_by_filter'
  | 'deleted'
  | 'snapshot_expired'
  | 'search_exhausted'
  | 'version_changed'
  | 'access_denied';

export type SavedEditorState = {
  rowId: string;
  field: string;
  draft: string;
  baseRevision: string;
  clientOpId?: string | undefined;
  baselineFilters?: Filters | undefined;
  sortDir?: 'asc' | 'desc' | undefined;
};

export type PendingGridOp = {
  key: string;
  rowId: string;
  field: string;
  draft: string;
  clientOpId: string;
  expectedRevision: string;
};

export type GridEditorSnapshot = {
  scopeKey: string;
  savedEditor: SavedEditorState | null;
  drafts: Record<string, string>;
  baselineFilters: Filters | null;
  pendingOps: Record<string, PendingGridOp>;
  revisionConflicts: Record<string, RevisionConflict>;
  rawPasteText: string;
};

export type LocateRowResult =
  | {
      status: 'found';
      windowIndex: number;
      rowIndex: number;
      row: GridRow;
      revision: string;
      versionChanged: boolean;
      page: WindowPage;
    }
  | { status: 'deleted'; revision: string; scannedWindows: number }
  | { status: 'snapshot_expired'; previousRevision: string | null; reason: string }
  | { status: 'search_exhausted'; revision: string; scannedWindows: number; nextCursor: Cursor }
  | { status: 'cancelled' }
  | { status: 'access_denied'; statusCode: number; message: string };

/** Build a canonical GridFilters payload containing only the 4 keys allowed by Rust deny_unknown_fields. */
export function canonicalFilters(filters: Filters): Filters {
  return {
    accountId: filters.accountId,
    bookCode: filters.bookCode,
    currency: filters.currency,
    period: { start: filters.period.start, end: filters.period.end },
  };
}

export function filtersEqual(a: Filters | null | undefined, b: Filters | null | undefined): boolean {
  if (!a || !b) return false;
  return (
    a.accountId === b.accountId &&
    a.bookCode === b.bookCode &&
    a.currency === b.currency &&
    a.period.start === b.period.start &&
    a.period.end === b.period.end
  );
}

export function sameGridScope(a: Filters | null | undefined, b: Filters | null | undefined): boolean {
  if (!a || !b) return false;
  return a.accountId === b.accountId && a.bookCode === b.bookCode && a.currency === b.currency;
}

export function rowRevisionOf(row: GridRow, fallbackRevision: string): string {
  const raw = row as unknown as Record<string, unknown>;
  if (typeof raw.revision === 'string' || typeof raw.revision === 'number') return String(raw.revision);
  if (typeof raw.rowVersion === 'string' || typeof raw.rowVersion === 'number') return String(raw.rowVersion);
  return fallbackRevision;
}

export function isAccessDeniedError(err: unknown): boolean {
  const status = extractErrorMeta(err).status;
  return status === 401 || status === 403;
}

export function isSnapshotExpiredError(err: unknown): boolean {
  const meta = extractErrorMeta(err);
  const text = `${meta.code} ${meta.message}`.toLowerCase();
  if (
    text.includes('snapshot changed') ||
    text.includes('snapshot mismatch') ||
    text.includes('snapshot expired') ||
    text.includes('stale epoch')
  ) {
    return true;
  }
  return meta.status === 410;
}

function isEmptyCellValue(value: unknown): boolean {
  if (value == null) return true;
  if (typeof value === 'string') return value.trim() === '';
  if (typeof value === 'object' && 'text' in value && typeof value.text === 'string') {
    return value.text.trim() === '';
  }
  return false;
}

function compareCellValues(a: unknown, b: unknown): number {
  if (typeof a === 'object' && a !== null && 'minor' in a && typeof b === 'object' && b !== null && 'minor' in b) {
    const am = BigInt(String((a as { minor: unknown }).minor));
    const bm = BigInt(String((b as { minor: unknown }).minor));
    return am < bm ? -1 : am > bm ? 1 : 0;
  }
  const as = typeof a === 'object' && a !== null && 'text' in a ? String((a as { text: unknown }).text) : String(a);
  const bs = typeof b === 'object' && b !== null && 'text' in b ? String((b as { text: unknown }).text) : String(b);
  return as < bs ? -1 : as > bs ? 1 : 0;
}

export function cellValuesEqual(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (a == null || b == null) return a == null && b == null;
  if (typeof a === 'object' && 'minor' in a && typeof b === 'object' && 'minor' in b) {
    const am = a as { minor: unknown; currency?: unknown };
    const bm = b as { minor: unknown; currency?: unknown };
    try {
      return BigInt(String(am.minor)) === BigInt(String(bm.minor)) && String(am.currency ?? '') === String(bm.currency ?? '');
    } catch {
      return String(am.minor) === String(bm.minor) && String(am.currency ?? '') === String(bm.currency ?? '');
    }
  }
  if (typeof a === 'object' && 'text' in a && typeof b === 'object' && 'text' in b) {
    return String((a as { text: unknown }).text) === String((b as { text: unknown }).text);
  }
  if (typeof a === 'object' && 'ref' in a && typeof b === 'object' && 'ref' in b) {
    return String((a as { ref: unknown }).ref) === String((b as { ref: unknown }).ref);
  }
  return false;
}

/** Sort rows per window spec: empty values always last, tie-break always by ULID ascending. */
export function sortGridRows(rows: readonly GridRow[], field: string, dir: 'asc' | 'desc'): GridRow[] {
  return [...rows].sort((a, b) => {
    const av = a.cells[field];
    const bv = b.cells[field];
    const aEmpty = isEmptyCellValue(av);
    const bEmpty = isEmptyCellValue(bv);
    if (aEmpty && bEmpty) return a.key.ulid < b.key.ulid ? -1 : a.key.ulid > b.key.ulid ? 1 : 0;
    if (aEmpty) return 1;
    if (bEmpty) return -1;
    const cmp = compareCellValues(av, bv);
    if (cmp !== 0) return dir === 'asc' ? cmp : -cmp;
    return a.key.ulid < b.key.ulid ? -1 : a.key.ulid > b.key.ulid ? 1 : 0;
  });
}

/** Externalizable editor state store surviving virtual row unmounts, filter changes, and remounts. */
export class GridEditorStore {
  private readonly scopes = new Map<string, GridEditorSnapshot>();

  get(scopeKey: string): GridEditorSnapshot | null {
    return this.scopes.get(scopeKey) ?? null;
  }

  save(snapshot: GridEditorSnapshot): void {
    this.scopes.set(snapshot.scopeKey, {
      scopeKey: snapshot.scopeKey,
      savedEditor: snapshot.savedEditor
        ? {
            ...snapshot.savedEditor,
            ...(snapshot.savedEditor.baselineFilters
              ? { baselineFilters: canonicalFilters(snapshot.savedEditor.baselineFilters) }
              : {}),
          }
        : null,
      drafts: { ...snapshot.drafts },
      baselineFilters: snapshot.baselineFilters ? canonicalFilters(snapshot.baselineFilters) : null,
      pendingOps: { ...snapshot.pendingOps },
      revisionConflicts: { ...snapshot.revisionConflicts },
      rawPasteText: snapshot.rawPasteText,
    });
  }

  clear(scopeKey: string): void {
    this.scopes.delete(scopeKey);
  }
}

const sharedEditorStores = new Map<string, GridEditorStore>();

export function getSharedEditorStore(identityKey: string): GridEditorStore {
  let store = sharedEditorStores.get(identityKey);
  if (!store) {
    store = new GridEditorStore();
    sharedEditorStores.set(identityKey, store);
  }
  return store;
}

export function clearSharedEditorStore(identityKey: string): void {
  sharedEditorStores.delete(identityKey);
}

/** Only locally authored messages may be displayed by the grid. */
export class GridWindowError extends Error {
  readonly status: number;
  readonly code: string;
  readonly currentRevision: string | undefined;
  readonly revision: string | undefined;
  readonly currentValues: Record<string, unknown> | undefined;
  readonly rowIndex: number | undefined;
  readonly rowId: string | undefined;
  readonly column: string | undefined;
  readonly rawCell: string | undefined;
  readonly rawTsv: string | undefined;
  readonly appliedRows: number | undefined;

  constructor(
    message: string,
    options?: {
      status?: number;
      code?: string;
      currentRevision?: string | undefined;
      revision?: string | undefined;
      currentValues?: Record<string, unknown> | undefined;
      rowIndex?: number | undefined;
      rowId?: string | undefined;
      column?: string | undefined;
      rawCell?: string | undefined;
      rawTsv?: string | undefined;
      appliedRows?: number | undefined;
    },
  ) {
    super(message);
    this.name = 'GridWindowError';
    this.status = options?.status ?? 0;
    this.code = options?.code ?? '';
    this.currentRevision = options?.currentRevision;
    this.revision = options?.revision;
    this.currentValues = options?.currentValues;
    this.rowIndex = options?.rowIndex;
    this.rowId = options?.rowId;
    this.column = options?.column;
    this.rawCell = options?.rawCell;
    this.rawTsv = options?.rawTsv;
    this.appliedRows = options?.appliedRows;
  }
}

export interface FormTransport {
  window(input: WindowInput, signal?: AbortSignal): Promise<WindowPage>;
  edit(input: Edit): Promise<Receipt>;
  editRef?(input: RefEdit): Promise<Receipt>;
  paste?(input: PasteEdit): Promise<Receipt>;
  rangeKeys?(input: RangeKeysRequest): Promise<RangeKeysResponse>;
  queryAttemptOutcome?(input: AttemptOutcomeRequest): Promise<AttemptOutcomeResponse>;
}

function problemFromResponse(status: number, rawText: string): GridWindowError {
  let code = '';
  let detail = '';
  let currentRevision: string | undefined;
  let revision: string | undefined;
  let currentValues: Record<string, unknown> | undefined;
  let rowIndex: number | undefined;
  let rowId: string | undefined;
  let column: string | undefined;
  let rawCell: string | undefined;
  let rawTsv: string | undefined;
  let appliedRows: number | undefined;
  try {
    const parsed = parseWireJson(rawText) as Record<string, unknown>;
    const problem = (parsed.problem && typeof parsed.problem === 'object' ? parsed.problem : parsed) as Record<string, unknown>;
    if (typeof problem.code === 'string') code = problem.code;
    if (typeof problem.detail === 'string') detail = problem.detail;
    if (typeof parsed.revision === 'string' || typeof parsed.revision === 'number') {
      revision = String(parsed.revision);
    }
    if (typeof parsed.currentRevision === 'string' || typeof parsed.currentRevision === 'number') {
      currentRevision = String(parsed.currentRevision);
    } else if (status === 409 && revision !== undefined) {
      // Only treat `revision` as a conflicting server revision on HTTP 409 —
      // on HTTP 422 PasteRejection, `revision` is the UNCHANGED base revision.
      currentRevision = revision;
    }
    if (parsed.currentValues && typeof parsed.currentValues === 'object' && !Array.isArray(parsed.currentValues)) {
      currentValues = parsed.currentValues as Record<string, unknown>;
    }
    if (typeof parsed.rowIndex === 'number') rowIndex = parsed.rowIndex;
    if (typeof parsed.rowId === 'string') rowId = parsed.rowId;
    if (typeof parsed.column === 'string') column = parsed.column;
    if (typeof parsed.rawCell === 'string') rawCell = parsed.rawCell;
    if (typeof parsed.rawTsv === 'string') rawTsv = parsed.rawTsv;
    if (typeof parsed.appliedRows === 'number') appliedRows = parsed.appliedRows;
  } catch {
    // Keep generic message when body is not valid wire JSON.
  }
  const message =
    status === 409
      ? detail || 'Версия строки изменилась. Выберите значение.'
      : status === 403 || status === 401
        ? detail || 'Недостаточно прав для операции.'
        : status === 503
          ? 'Сервис временно недоступен. Правка сохранена — повторите попытку.'
          : detail || `Ошибка запроса (HTTP ${status}).`;
  return new GridWindowError(message, {
    status,
    code,
    currentRevision,
    revision,
    currentValues,
    rowIndex,
    rowId,
    column,
    rawCell,
    rawTsv,
    appliedRows,
  });
}

async function post<T>(path: string, input: WindowInput | Edit | RefEdit | PasteEdit | RangeKeysRequest | AttemptOutcomeRequest, signal?: AbortSignal): Promise<T> {
  const res = await bff.request(path, {method: 'POST', ...(signal ? {signal} : {}), credentials: 'same-origin',
    headers: {'Content-Type':'application/json'},
    body: canonicalBody(input)});
  const text = await res.text();
  if (!res.ok) throw problemFromResponse(res.status, text);
  return parseWireJson(text) as T;
}
export const apiTransport: FormTransport = {
  window: (input, signal) => post('/api/v1/analytics/grid-window', input, signal),
  edit: input => post('/api/v1/ui/form-preview', input),
  editRef: input => post('/api/v1/ui/form-preview', input),
  paste: input => post('/api/v1/ui/form-preview', input),
  rangeKeys: input => post('/api/v1/ui/form-preview', input),
  queryAttemptOutcome: input => post('/api/v1/ui/form-preview', input),
};
export function siblingFormTransport(client: AifinaApiClient): FormTransport {
  const send = async <T>(path: string, input: WindowInput | Edit | RefEdit | PasteEdit | RangeKeysRequest | AttemptOutcomeRequest, signal?: AbortSignal): Promise<T> => {
    const response = await client.request(path, { method: 'POST', ...(signal ? {signal} : {}),
      headers: { 'Content-Type': 'application/json' }, body: canonicalBody(input) });
    const text = await response.text();
    if (!response.ok) throw problemFromResponse(response.status, text);
    return parseWireJson(text) as T;
  };
  return {
    window: (input, signal) => send('/api/v1/analytics/grid-window', input, signal),
    edit: input => send('/api/v1/ui/form-preview', input),
    editRef: input => send('/api/v1/ui/form-preview', input),
    paste: input => send('/api/v1/ui/form-preview', input),
    rangeKeys: input => send('/api/v1/ui/form-preview', input),
    queryAttemptOutcome: input => send('/api/v1/ui/form-preview', input),
  };
}

export {
  createHostF1Gateway,
  reconcileF1ReadContext,
  validateF1DealInvoicesPage,
  validateF1FormPreview,
  validateF1GridWindowPage,
  validateF1InvoiceDetail,
  validateF1InvoiceRow,
  F1HostGatewayError,
  type F1DealInvoicesPage,
  type F1HostGateway,
  type F1HostGatewayOptions,
  type F1InvoiceDetail,
  type F1InvoiceFormPreview,
  type F1InvoiceFormPreviewRequest,
  type F1InvoiceGridWindowPage,
  type F1InvoiceGridWindowRequest,
  type F1InvoiceRow,
} from '../transport/f1HostGateway';

/** Read-only F1 delegated invoice transport targeting the closed sibling seams (zero edit/command methods). */
export function siblingF1InvoiceTransport(client: AifinaApiClient): {
  gridWindow(input: F1InvoiceGridWindowRequest, signal?: AbortSignal): Promise<Record<string, unknown>>;
  formPreview(input: F1InvoiceFormPreviewRequest, signal?: AbortSignal): Promise<Record<string, unknown>>;
} {
  const sendRead = async (
    path: '/api/v1/seams/sibling/invoice/grid-window' | '/api/v1/seams/sibling/invoice/form-preview',
    body: F1InvoiceGridWindowRequest | F1InvoiceFormPreviewRequest,
    signal?: AbortSignal,
  ): Promise<Record<string, unknown>> => {
    const response = await client.request(path, {
      method: 'POST',
      ...(signal ? { signal } : {}),
      headers: { 'Content-Type': 'application/json', Accept: 'application/json' },
      body: canonicalBody(body),
    });
    const text = await response.text();
    if (!response.ok) throw problemFromResponse(response.status, text);
    return parseWireJson(text) as Record<string, unknown>;
  };
  return {
    gridWindow: (input, signal) => {
      if (
        input.limit !== undefined &&
        (!Number.isInteger(input.limit) || input.limit < 1 || input.limit > 50)
      ) {
        return Promise.reject(new GridWindowError('limit must be between 1 and 50', { status: 422 }));
      }
      return sendRead('/api/v1/seams/sibling/invoice/grid-window', input, signal);
    },
    formPreview: (input, signal) =>
      sendRead('/api/v1/seams/sibling/invoice/form-preview', input, signal),
  };
}
export function cellText(value: unknown): string {
  if (value == null) return '';
  if (typeof value === 'object' && 'text' in value && typeof value.text === 'string') return value.text;
  const amount = parseMoneyDto(value);
  return amount.minor+' '+amount.currency;
}

export const LEGACY_MAX_PASTE_ROWS = 80;
export const EXTENDED_MAX_PASTE_ROWS = 1000;

export function parseQty(text: string, scale: 6 | 11 = 11): string {
  const cleaned = text.trim();
  if (!cleaned) throw Error('Пустое количество');
  if (cleaned.length > 64) throw Error('Слишком длинное количество');
  const match = /^([+\-\u2212]?)(\d{1,3}(?:[ \u00a0\u2009\u202f]\d{3})+|\d+)(?:[,.](\d+))?$/.exec(cleaned);
  if (!match || (match[3]?.length ?? 0) > scale) throw Error('Некорректное количество');
  const whole = match[2]!.replace(/\s/g, '');
  const frac = match[3] ?? '';
  const sign = match[1] === '-' || match[1] === '\u2212' ? '-' : '';
  return sign + (frac ? `${whole}.${frac}` : whole);
}

/**
 * Replace a single cell `(rowIndex, colIndex)` inside a preserved TSV payload
 * without modifying any other row or column.
 */
export function replaceTsvCell(raw: string, rowIndex: number, colIndex: number, nextValue: string): string {
  const eol = raw.includes('\r\n') ? '\r\n' : '\n';
  const hasTrailingNewline = raw.endsWith('\n');
  const bom = raw.startsWith('\uFEFF') ? '\uFEFF' : '';
  const body = (bom ? raw.slice(1) : raw).replace(/\r\n?/g, '\n');
  const trimmedBody = hasTrailingNewline ? body.slice(0, -1) : body;
  const lines = trimmedBody.split('\n');
  const targetLine = lines[rowIndex];
  if (targetLine === undefined) return raw;
  const cells = targetLine.split('\t');
  if (colIndex < 0 || colIndex >= cells.length) return raw;
  cells[colIndex] = nextValue;
  lines[rowIndex] = cells.join('\t');
  return bom + lines.join(eol) + (hasTrailingNewline ? eol : '');
}

/**
 * Validates every cell in a pasted TSV rectangle before any edit is emitted or applied.
 * Preserves the original raw text and reports exact row/column coordinates for all bad cells.
 */
export function validatePasteRange(
  raw: string,
  available: readonly string[],
  fields: readonly Column[],
  currency: string,
  maxRows: number = LEGACY_MAX_PASTE_ROWS,
): PasteValidationResult {
  if (new TextEncoder().encode(raw).length > 1_048_576) {
    return {
      ok: false,
      rawTsv: raw,
      errors: [],
      summary: 'Слишком большой диапазон (превышен лимит 1 МБ). Вставка не применена.',
    };
  }
  const lines = raw.replace(/^\uFEFF/, '').replace(/\r\n?/g, '\n').replace(/\n$/, '').split('\n');
  const cells = lines.map((line) => line.split('\t'));
  const width = cells[0]?.length ?? 0;
  if (!lines.length || !width || lines.length > maxRows || width > 128 || cells.some((row) => row.length !== width)) {
    return {
      ok: false,
      rawTsv: raw,
      errors: [],
      summary: `Ожидается прямоугольник до ${maxRows} × 128 (получено ${lines.length} × ${width}). Вставка не применена.`,
    };
  }
  if (lines.length > available.length || width > fields.length || fields.slice(0, width).some((c) => !c.editable)) {
    return {
      ok: false,
      rawTsv: raw,
      errors: [],
      summary: 'Диапазон выходит за редактируемую область. Вставка не применена.',
    };
  }

  const errors: PasteCellError[] = [];
  const normalizedRows: string[] = [];
  const normalizedCells: Record<string, string> = {};
  const targetRows = available.slice(0, lines.length);
  const targetCols = fields.slice(0, width).map((c) => c.key);

  for (let r = 0; r < cells.length; r++) {
    const row = cells[r]!;
    const normRow: string[] = [];
    for (let c = 0; c < row.length; c++) {
      const col = fields[c]!;
      const rawCell = row[c]!;
      const cleaned = rawCell.trim().replace(/^"([^"]*)"$/, '$1');
      try {
        let norm: string;
        if (col.fieldKind === 'qty_scaled_11' || col.fieldKind === 'qty_micro') {
          norm = parseQty(cleaned, col.fieldKind === 'qty_micro' ? 6 : 11);
        } else {
          decimal(cleaned, currency);
          norm = cleaned.replace(/\s/g, '').replace(',', '.');
        }
        normRow.push(norm);
        normalizedCells[`${targetRows[r]!}:${targetCols[c]!}`] = norm;
      } catch (err) {
        errors.push({
          rowIndex: r,
          colIndex: c,
          rowId: targetRows[r]!,
          column: targetCols[c]!,
          rawValue: rawCell,
          reason: err instanceof Error ? err.message : 'Некорректное значение',
        });
      }
    }
    normalizedRows.push(normRow.join('\t'));
  }

  if (errors.length > 0) {
    const first = errors[0]!;
    const firstColTitle = fields[first.colIndex]?.title ?? first.column;
    return {
      ok: false,
      rawTsv: raw,
      errors,
      summary: `Вставка отменена целиком: ошибка в строке ${first.rowIndex + 1}, колонка ${firstColTitle} (${first.column}): «${first.rawValue}». Применено 0 строк.`,
    };
  }

  return {
    ok: true,
    rawTsv: raw,
    rows: targetRows,
    columns: targetCols,
    currency,
    normalizedCells,
    command: {
      kind: 'PasteTsvRange',
      currency,
      tsv: normalizedRows.join('\n'),
      rows: targetRows,
      columns: targetCols,
    },
  };
}

/** Build per-cell revision conflict entries preserving entered values and server current values. */
export function buildRevisionConflicts(
  enteredCells: Readonly<Record<string, string>>,
  currentValues: Readonly<Record<string, unknown>> | undefined,
  expectedRevision: string,
  currentRevision: string,
  existingChoices?: Readonly<Record<string, RevisionConflict>>,
): RevisionConflict[] {
  const conflicts: RevisionConflict[] = [];
  for (const [key, enteredValue] of Object.entries(enteredCells)) {
    const sep = key.indexOf(':');
    const rowId = sep >= 0 ? key.slice(0, sep) : key;
    const field = sep >= 0 ? key.slice(sep + 1) : '';
    const serverRaw = currentValues?.[key];
    let currentValue = '';
    if (serverRaw != null) {
      try {
        currentValue = cellText(serverRaw);
      } catch {
        currentValue = String(serverRaw);
      }
    }
    const prevChoice = existingChoices?.[key]?.choice ?? 'pending';
    conflicts.push({
      key,
      rowId,
      field,
      enteredValue,
      currentValue,
      expectedRevision,
      currentRevision,
      choice: prevChoice,
      reason: `Ревизия изменилась (${expectedRevision} → ${currentRevision}). Выберите версию значения.`,
    });
  }
  return conflicts;
}

export function extractErrorMeta(err: unknown): {
  status: number;
  code: string;
  currentRevision: string | undefined;
  currentValues: Record<string, unknown> | undefined;
  message: string;
} {
  if (err instanceof GridWindowError) {
    return {
      status: err.status,
      code: err.code,
      currentRevision: err.currentRevision,
      currentValues: err.currentValues,
      message: err.message,
    };
  }
  if (typeof err === 'object' && err !== null) {
    const rec = err as Record<string, unknown>;
    const status = typeof rec.status === 'number' ? rec.status : 0;
    const code = typeof rec.code === 'string' ? rec.code : '';
    const currentRevision =
      typeof rec.currentRevision === 'string' || typeof rec.currentRevision === 'number'
        ? String(rec.currentRevision)
        : undefined;
    const currentValues =
      rec.currentValues && typeof rec.currentValues === 'object' && !Array.isArray(rec.currentValues)
        ? (rec.currentValues as Record<string, unknown>)
        : undefined;
    const message = typeof rec.message === 'string' ? rec.message : '';
    return { status, code, currentRevision, currentValues, message };
  }
  return { status: 0, code: '', currentRevision: undefined, currentValues: undefined, message: '' };
}

// Keep exclusive keys for random access to visited windows, never an offset or a row list.
export class GridWindows {
  private readonly pages = new Map<number, WindowPage>();
  private readonly anchors: (Cursor | null)[] = [null];
  private readonly wireFilters: Filters;
  private pin: string | null = null;
  private request = 0;
  private cancelGen = 0;
  private displayedIndex: number | null = null;
  private activeAbort: AbortController | null = null;
  private prefetchAbort: AbortController | null = null;
  private revoked = false;

  constructor(private transport: FormTransport, filters: Filters, private epoch: number) {
    this.wireFilters = canonicalFilters(filters);
  }

  get lastWindow() { return this.anchors.length - 1; }
  get residentWindows() { return this.pages.size; }
  get residentRows() {
    return [...this.pages.values()].reduce((total, page) => total + page.rows.length, 0);
  }
  get snapshotWatermark(): string | null { return this.pin; }
  get currentEpoch(): number { return this.epoch; }
  get currentFilters(): Filters { return canonicalFilters(this.wireFilters); }
  get isRevoked(): boolean { return this.revoked; }

  anchorAt(index: number): Cursor | null | undefined {
    return this.anchors[index];
  }

  cancelPending(): void {
    this.cancelGen++;
    this.activeAbort?.abort();
    this.activeAbort = null;
    this.prefetchAbort?.abort();
    this.prefetchAbort = null;
  }

  /** Clear all cached pages, cursors, and snapshot pin after 401/403 so navigation cannot re-expose stale rows. */
  revoke(): void {
    this.revoked = true;
    this.cancelPending();
    this.pages.clear();
    this.anchors.length = 0;
    this.anchors.push(null);
    this.pin = null;
    this.displayedIndex = null;
  }

  private evictOverflow(): void {
    while (this.pages.size > 3) {
      let victim: number | undefined;
      for (const k of this.pages.keys()) {
        if (k !== this.displayedIndex) {
          victim = k;
          break;
        }
      }
      if (victim === undefined) victim = this.pages.keys().next().value;
      if (victim === undefined) break;
      this.pages.delete(victim);
    }
  }

  private validatePage(page: WindowPage): void {
    if (page.queryEpoch !== this.epoch || (this.pin !== null && this.pin !== page.pinnedWatermark)) {
      throw new GridWindowError('Window snapshot changed', {
        status: 422,
        code: 'aifina.studio.invalid_session',
      });
    }
    if (page.rows.length > 80) throw new GridWindowError('Oversized window');
  }

  async page(index: number, signal?: AbortSignal) {
    if (this.revoked) {
      throw new GridWindowError('Недостаточно прав для просмотра строк.', { status: 403 });
    }
    signal?.throwIfAborted();
    const issued = ++this.request;
    const gen = this.cancelGen;
    const cached = this.pages.get(index);
    if (cached) {
      this.pages.delete(index);
      this.pages.set(index, cached);
      this.displayedIndex = index;
      return cached;
    }
    const cursor = this.anchors[index];
    if (cursor === undefined) throw new GridWindowError('Unknown cursor');
    const localAbort = signal ? null : new AbortController();
    if (localAbort) this.activeAbort = localAbort;
    const wireSignal = signal ?? localAbort!.signal;
    try {
      const page = await this.transport.window({
        cursor, filters: this.wireFilters, limit: 80, queryEpoch: this.epoch, pinnedWatermark: this.pin,
      }, wireSignal);
      signal?.throwIfAborted();
      if (this.revoked) {
        throw new GridWindowError('Недостаточно прав для просмотра строк.', { status: 403 });
      }
      this.validatePage(page);
      // Cancelled or superseded replies must not pin, advance anchors, or evict the displayed window.
      if (gen !== this.cancelGen || issued !== this.request) return page;
      this.pin = page.pinnedWatermark;
      if (page.cursor) this.anchors[index + 1] = page.cursor;
      this.displayedIndex = index;
      this.pages.set(index, page);
      this.evictOverflow();
      return page;
    } finally {
      if (localAbort && this.activeAbort === localAbort) this.activeAbort = null;
    }
  }

  /** Background prefetch never alters active position, never throws on stale/error replies, and never evicts the displayed window. */
  async prefetch(index: number, signal?: AbortSignal): Promise<WindowPage | null> {
    if (this.revoked || signal?.aborted) return null;
    const cached = this.pages.get(index);
    if (cached) return cached;
    const cursor = this.anchors[index];
    if (cursor === undefined) return null;
    const gen = this.cancelGen;
    const localAbort = new AbortController();
    this.prefetchAbort?.abort();
    this.prefetchAbort = localAbort;
    const onExternalAbort = () => localAbort.abort(signal?.reason);
    signal?.addEventListener('abort', onExternalAbort, { once: true });
    try {
      const page = await this.transport.window({
        cursor, filters: this.wireFilters, limit: 80, queryEpoch: this.epoch, pinnedWatermark: this.pin,
      }, localAbort.signal);
      if (this.revoked || signal?.aborted || localAbort.signal.aborted || gen !== this.cancelGen) return null;
      this.validatePage(page);
      if (this.revoked || gen !== this.cancelGen) return null;
      if (this.pin === null) this.pin = page.pinnedWatermark;
      if (page.cursor && this.anchors[index + 1] === undefined) this.anchors[index + 1] = page.cursor;
      this.pages.set(index, page);
      this.evictOverflow();
      return page;
    } catch {
      return null;
    } finally {
      signal?.removeEventListener('abort', onExternalAbort);
      if (this.prefetchAbort === localAbort) this.prefetchAbort = null;
    }
  }

  /**
   * Walk exclusive cursor windows starting at `resumeFromWindow` to find `rowId`.
   * Distinguishes end-of-dataset (`deleted`) from budget exhaustion (`search_exhausted`)
   * so a live row past `maxWindows` is never falsely reported as deleted.
   */
  async locateRowByKey(
    rowId: string,
    options?: {
      expectedRevision?: string | undefined;
      maxWindows?: number | undefined;
      resumeFromWindow?: number | undefined;
      signal?: AbortSignal | undefined;
    },
  ): Promise<LocateRowResult> {
    const signal = options?.signal;
    if (this.revoked) return { status: 'access_denied', statusCode: 403, message: 'Недостаточно прав для просмотра строк.' };
    const maxWindows = Math.max(1, options?.maxWindows ?? 16);
    const startWindow = Math.max(0, options?.resumeFromWindow ?? 0);
    const gen = this.cancelGen;
    let scanned = 0;
    let lastRevision = this.pin ?? '';
    let lastCursor: Cursor | null = null;
    const prevDisplayed = this.displayedIndex;

    for (let offset = 0; offset < maxWindows; offset++) {
      if (this.revoked) return { status: 'access_denied', statusCode: 403, message: 'Недостаточно прав для просмотра строк.' };
      if (signal?.aborted || gen !== this.cancelGen) return { status: 'cancelled' };
      const windowIndex = startWindow + offset;
      const cursor = this.anchors[windowIndex];
      if (cursor === undefined) {
        return lastCursor
          ? { status: 'search_exhausted', revision: lastRevision, scannedWindows: scanned, nextCursor: lastCursor }
          : { status: 'deleted', revision: lastRevision, scannedWindows: scanned };
      }
      let page: WindowPage;
      const cached = this.pages.get(windowIndex);
      if (cached) {
        page = cached;
      } else {
        try {
          page = await this.transport.window({
            cursor, filters: this.wireFilters, limit: 80, queryEpoch: this.epoch, pinnedWatermark: this.pin,
          }, signal);
        } catch (err) {
          if (signal?.aborted || gen !== this.cancelGen) return { status: 'cancelled' };
          if (isAccessDeniedError(err)) {
            const meta = extractErrorMeta(err);
            return { status: 'access_denied', statusCode: meta.status, message: meta.message };
          }
          if (isSnapshotExpiredError(err)) {
            return {
              status: 'snapshot_expired',
              previousRevision: this.pin,
              reason: extractErrorMeta(err).message || 'Снимок данных изменился.',
            };
          }
          throw err;
        }
        if (signal?.aborted || gen !== this.cancelGen) return { status: 'cancelled' };
        try {
          this.validatePage(page);
        } catch (err) {
          if (isSnapshotExpiredError(err)) {
            return {
              status: 'snapshot_expired',
              previousRevision: this.pin,
              reason: extractErrorMeta(err).message || 'Снимок данных изменился.',
            };
          }
          throw err;
        }
        this.pin = page.pinnedWatermark;
        if (page.cursor) this.anchors[windowIndex + 1] = page.cursor;
        this.pages.set(windowIndex, page);
        this.evictOverflow();
      }
      scanned++;
      lastRevision = page.pinnedWatermark;
      lastCursor = page.cursor;
      const rowIndex = page.rows.findIndex((r) => r.key.ulid === rowId);
      if (rowIndex >= 0) {
        const row = page.rows[rowIndex]!;
        const revision = rowRevisionOf(row, page.pinnedWatermark);
        this.displayedIndex = windowIndex;
        return {
          status: 'found',
          windowIndex,
          rowIndex,
          row,
          revision,
          versionChanged: options?.expectedRevision !== undefined && revision !== options.expectedRevision,
          page,
        };
      }
      if (!page.cursor) {
        this.displayedIndex = prevDisplayed;
        return { status: 'deleted', revision: lastRevision, scannedWindows: scanned };
      }
    }

    this.displayedIndex = prevDisplayed;
    return lastCursor
      ? { status: 'search_exhausted', revision: lastRevision, scannedWindows: scanned, nextCursor: lastCursor }
      : { status: 'deleted', revision: lastRevision, scannedWindows: scanned };
  }
}
