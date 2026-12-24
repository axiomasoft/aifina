import {canonicalBody} from '../transport/canonicalBody';
import {parseWireJson} from "../money/wireMoney";
import { AifinaApiClient, parseMoneyDto } from '../transport/apiClient';
import {bff} from '../transport/bffClient';
import {decimal, type Column} from './gridEditing';

export type Filters = {accountId: string; bookCode: string; currency: string; period: {start: string; end: string}};
export type Cursor = {sortKey: string; ulid: string};
type Cells = Record<string, unknown>;
export type GridRow = {key: Cursor; cells: Cells};
export type WindowPage = {gridSessionId?: string; rows: GridRow[]; pinnedFooterRows: Cells[]; queryEpoch: number; pinnedWatermark: string; cursor: Cursor | null};
export type WindowInput = {pinnedWatermark:string|null; cursor: Cursor | null; filters: Filters; limit: number; queryEpoch: number};
export type Edit = {
  clientOpId: string;
  value:{currency:string; minor:string};
  field: string;
  rowId: string;
  documentId?: string;
  instanceId?: string;
  schemaId?: string;
  expectedRevision?: string | number;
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
};
export type Receipt = {
  ackClientOpId: string;
  patch: {path?: string; value: unknown}[];
  total?: unknown;
  sequence?: number;
  revision?: string | number;
  currentRevision?: string | number;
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
};

/** Only locally authored messages may be displayed by the grid. */
export class GridWindowError extends Error {
  readonly status: number;
  readonly code: string;
  readonly currentRevision: string | undefined;
  readonly currentValues: Record<string, unknown> | undefined;
  readonly rowIndex: number | undefined;
  readonly rowId: string | undefined;
  readonly column: string | undefined;
  readonly rawCell: string | undefined;
  readonly rawTsv: string | undefined;

  constructor(
    message: string,
    options?: {
      status?: number;
      code?: string;
      currentRevision?: string | undefined;
      currentValues?: Record<string, unknown> | undefined;
      rowIndex?: number | undefined;
      rowId?: string | undefined;
      column?: string | undefined;
      rawCell?: string | undefined;
      rawTsv?: string | undefined;
    },
  ) {
    super(message);
    this.name = 'GridWindowError';
    this.status = options?.status ?? 0;
    this.code = options?.code ?? '';
    this.currentRevision = options?.currentRevision;
    this.currentValues = options?.currentValues;
    this.rowIndex = options?.rowIndex;
    this.rowId = options?.rowId;
    this.column = options?.column;
    this.rawCell = options?.rawCell;
    this.rawTsv = options?.rawTsv;
  }
}

export interface FormTransport {
  window(input: WindowInput, signal?: AbortSignal): Promise<WindowPage>;
  edit(input: Edit): Promise<Receipt>;
  paste?(input: PasteEdit): Promise<Receipt>;
}

function problemFromResponse(status: number, rawText: string): GridWindowError {
  let code = '';
  let detail = '';
  let currentRevision: string | undefined;
  let currentValues: Record<string, unknown> | undefined;
  let rowIndex: number | undefined;
  let rowId: string | undefined;
  let column: string | undefined;
  let rawCell: string | undefined;
  let rawTsv: string | undefined;
  try {
    const parsed = parseWireJson(rawText) as Record<string, unknown>;
    const problem = (parsed.problem && typeof parsed.problem === 'object' ? parsed.problem : parsed) as Record<string, unknown>;
    if (typeof problem.code === 'string') code = problem.code;
    if (typeof problem.detail === 'string') detail = problem.detail;
    if (typeof parsed.currentRevision === 'string' || typeof parsed.currentRevision === 'number') {
      currentRevision = String(parsed.currentRevision);
    } else if (typeof parsed.revision === 'string' || typeof parsed.revision === 'number') {
      currentRevision = String(parsed.revision);
    }
    if (parsed.currentValues && typeof parsed.currentValues === 'object' && !Array.isArray(parsed.currentValues)) {
      currentValues = parsed.currentValues as Record<string, unknown>;
    }
    if (typeof parsed.rowIndex === 'number') rowIndex = parsed.rowIndex;
    if (typeof parsed.rowId === 'string') rowId = parsed.rowId;
    if (typeof parsed.column === 'string') column = parsed.column;
    if (typeof parsed.rawCell === 'string') rawCell = parsed.rawCell;
    if (typeof parsed.rawTsv === 'string') rawTsv = parsed.rawTsv;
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
  return new GridWindowError(message, { status, code, currentRevision, currentValues, rowIndex, rowId, column, rawCell, rawTsv });
}

async function post<T>(path: string, input: WindowInput | Edit | PasteEdit, signal?: AbortSignal): Promise<T> {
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
  paste: input => post('/api/v1/ui/form-preview', input),
};
export function siblingFormTransport(client: AifinaApiClient): FormTransport {
  const send = async <T>(path: string, input: WindowInput | Edit | PasteEdit, signal?: AbortSignal): Promise<T> => {
    const response = await client.request(path, { method: 'POST', ...(signal ? {signal} : {}),
      headers: { 'Content-Type': 'application/json' }, body: canonicalBody(input) });
    const text = await response.text();
    if (!response.ok) throw problemFromResponse(response.status, text);
    return parseWireJson(text) as T;
  };
  return {
    window: (input, signal) => send('/api/v1/analytics/grid-window', input, signal),
    edit: input => send('/api/v1/ui/form-preview', input),
    paste: input => send('/api/v1/ui/form-preview', input),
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
  private pin: string | null = null;
  private request = 0;
  constructor(private transport: FormTransport, private filters: Filters, private epoch: number) {}

  get lastWindow() { return this.anchors.length - 1; }
  get residentWindows() { return this.pages.size; }
  get residentRows() {
    return [...this.pages.values()].reduce((total, page) => total + page.rows.length, 0);
  }

  async page(index: number, signal?: AbortSignal) {
    signal?.throwIfAborted();
    const issued = ++this.request;
    const cached = this.pages.get(index);
    if (cached) {
      this.pages.delete(index);
      this.pages.set(index, cached);
      return cached;
    }
    const cursor = this.anchors[index];
    if (cursor === undefined) throw new GridWindowError('Unknown cursor');
    const page = await this.transport.window({
      cursor, filters: this.filters, limit: 80, queryEpoch: this.epoch, pinnedWatermark: this.pin,
    }, signal);
    signal?.throwIfAborted();
    if (page.queryEpoch !== this.epoch || (this.pin !== null && this.pin !== page.pinnedWatermark))
      throw new GridWindowError('Window snapshot changed');
    if (page.rows.length > 80) throw new GridWindowError('Oversized window');
    // Late seeks must not evict the displayed window from the LRU.
    if (issued !== this.request) return page;
    this.pin = page.pinnedWatermark;
    if (page.cursor) this.anchors[index + 1] = page.cursor;
    this.pages.set(index, page);
    if (this.pages.size > 3) this.pages.delete(this.pages.keys().next().value!);
    return page;
  }
}
