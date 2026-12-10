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
export interface FormTransport {
  window(input: WindowInput): Promise<WindowPage>;
  edit(input: Edit): Promise<Receipt>;
}

// These request DTOs contain only strings, bounded integers, objects and null.
export function ordered(value: unknown): unknown {
  if (value === null || typeof value !== 'object') return value;
  if (Array.isArray(value)) return value.map(ordered);
  return Object.fromEntries(Object.entries(value).sort(([a],[b]) => a < b ? -1 : a > b ? 1 : 0)
    .map(([k,v]) => [k,ordered(v)]));
}

async function post<T>(path: string, input: WindowInput | Edit): Promise<T> {
  const token = sessionStorage.getItem('aifina.bearer');
  const res = await fetchWithTimeout(path, {method: 'POST', credentials: 'same-origin',
    headers: {'Content-Type':'application/json', ...(token ? {Authorization:'Bearer '+token} : {})},
    body: JSON.stringify(ordered(input))});
  if (!res.ok) throw new Error('HTTP '+res.status);
  return res.json() as Promise<T>;
}
export const apiTransport: FormTransport = {
  window: input => post('/api/v1/analytics/grid-window', input),
  edit: input => post('/api/v1/ui/form-preview', input),
};
export function siblingFormTransport(client: AifinaApiClient): FormTransport {
  const send = async <T>(path: string, input: WindowInput | Edit): Promise<T> => {
    const response = await client.request(path, { method: 'POST',
      headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(ordered(input)) });
    return response.json() as Promise<T>;
  };
  return {
    window: input => send('/api/v1/analytics/grid-window', input),
    edit: input => send('/api/v1/ui/form-preview', input),
  };
}
export function cellText(value: unknown): string {
  if (value == null) return '';
  if (typeof value === 'object' && 'text' in value && typeof value.text === 'string') return value.text;
  const amount = parseMoneyDto(value);
  return amount.minor+' '+amount.currency;
}
