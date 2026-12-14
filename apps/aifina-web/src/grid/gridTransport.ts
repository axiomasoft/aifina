import { AifinaApiClient, parseMoneyDto } from '../transport/apiClient';
import { fetchWithTimeout } from '../transport/http';

export type Filters = {accountId: string; bookCode: string; currency: string; period: {start: string; end: string}};
export type Cursor = {sortKey: string; ulid: string};
type Cells = Record<string, unknown>;
export type GridRow = {key: Cursor; cells: Cells};
export type WindowPage = {rows: GridRow[]; pinnedFooterRows: Cells[]; queryEpoch: number; pinnedWatermark: string; cursor: Cursor | null};
export type WindowInput = {pinnedWatermark:string|null; cursor: Cursor | null; filters: Filters; limit: number; queryEpoch: number};
export type Edit = {clientOpId: string; value:{currency:string; minor:string}; field: string; rowId: string};
export type Receipt = {ackClientOpId: string; patch: {value: unknown}[]};
/** Only locally authored messages may be displayed by the grid. */
export class GridWindowError extends Error {}

export interface FormTransport {
  window(input: WindowInput, signal?: AbortSignal): Promise<WindowPage>;
  edit(input: Edit): Promise<Receipt>;
}

// These request DTOs contain only strings, bounded integers, objects and null.
export function ordered(value: unknown): unknown {
  if (value === null || typeof value !== 'object') return value;
  if (Array.isArray(value)) return value.map(ordered);
  return Object.fromEntries(Object.entries(value).sort(([a],[b]) => a < b ? -1 : a > b ? 1 : 0)
    .map(([k,v]) => [k,ordered(v)]));
}

async function post<T>(path: string, input: WindowInput | Edit, signal?: AbortSignal): Promise<T> {
  const token = sessionStorage.getItem('aifina.bearer');
  const res = await fetchWithTimeout(path, {method: 'POST', ...(signal ? {signal} : {}), credentials: 'same-origin',
    headers: {'Content-Type':'application/json', ...(token ? {Authorization:'Bearer '+token} : {})},
    body: JSON.stringify(ordered(input))});
  return res.json() as Promise<T>;
}
export const apiTransport: FormTransport = {
  window: (input, signal) => post('/api/v1/analytics/grid-window', input, signal),
  edit: input => post('/api/v1/ui/form-preview', input),
};
export function siblingFormTransport(client: AifinaApiClient): FormTransport {
  const send = async <T>(path: string, input: WindowInput | Edit, signal?: AbortSignal): Promise<T> => {
    const response = await client.request(path, { method: 'POST', ...(signal ? {signal} : {}),
      headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(ordered(input)) });
    return response.json() as Promise<T>;
  };
  return {
    window: (input, signal) => send('/api/v1/analytics/grid-window', input, signal),
    edit: input => send('/api/v1/ui/form-preview', input),
  };
}
export function cellText(value: unknown): string {
  if (value == null) return '';
  if (typeof value === 'object' && 'text' in value && typeof value.text === 'string') return value.text;
  const amount = parseMoneyDto(value);
  return amount.minor+' '+amount.currency;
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
