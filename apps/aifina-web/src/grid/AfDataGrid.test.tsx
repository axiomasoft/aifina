// @vitest-environment happy-dom
import {act} from 'react';
import {createRoot} from 'react-dom/client';
import {afterEach, beforeEach, expect, it, vi} from 'vitest';
import {App} from '../App';
import {AfDataGrid} from './AfDataGrid';
import {GridWindowError, GridWindows, type Edit, type Filters, type FormTransport, type Receipt,
  type WindowInput, type WindowPage} from './gridTransport';

const filters: Filters = {accountId: 'acc_01J00000000000000000000051', currency: 'EUR', bookCode: 'MGMT',
  period: {start: '2026-03-01', end: '2026-03-31'}};
const columns = [{key: 'date', title: 'Date'}, {key: 'debit', title: 'Debit'}];
const total = '9007199254740993';
const money = (minor: string) => ({minor, currency: 'EUR'});
const key = (n: number) => ({sortKey: '7/' + String(n).padStart(8, '0'), ulid: 'jln_' + String(n).padStart(26, '0')});
function page(queryEpoch: number, start = 0, count = 80, size = 160): WindowPage {
  return {queryEpoch, pinnedWatermark: '7', pinnedFooterRows: [{debit: money(total)}],
    cursor: start + count < size ? key(start + count - 1) : null,
    rows: Array.from({length: count}, (_, i) => ({key: key(start + i),
      cells: {date: {text: i < 2 ? '2026-03-01' : '2026-03-02'}, debit: money(i < 2 ? '17' : '25')}}))};
}
function transport(window: FormTransport['window'], edit: FormTransport['edit'] = async () => {
  throw Error('Unexpected edit');
}): FormTransport { return {window, edit}; }

it.each([100_000, 150_000, 1_000_000])('walks %i rows and replays 200 seeded seeks via exclusive cursors', async size => {
  let first = true;
  const source = new GridWindows(transport(async request => {
    const start = request.cursor ? Number(request.cursor.sortKey.slice(2)) + 1 : 0;
    if (request.limit !== 80 || request.pinnedWatermark !== (first ? null : '7') || 'offset' in request)
      throw Error('Unexpected window request');
    first = false;
    return page(request.queryEpoch, start, 80, size);
  }), filters, 1);
  let windows = 0, rows = 0;
  async function seek(target: number) {
    const result = await source.page(Math.floor(target / 80));
    windows = Math.max(windows, source.residentWindows);
    rows = Math.max(rows, source.residentRows);
    return result.rows[target % 80]!.key.ulid;
  }
  for (let i = 0; i < size; i += 80) {
    if (await seek(i) !== key(i).ulid) throw Error('Missing boundary at ' + i);
  }
  expect(source.lastWindow).toBe(size / 80 - 1);
  let seed = 0x519b;
  for (let i = 0; i < 200; i++) {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    const target = [0, 50000, size - 1, 79, 80][i] ?? seed % size;
    expect(await seek(target)).toBe(key(target).ulid);
  }
  expect([windows, rows]).toEqual([3, 240]);
});

it('refuses oversized windows and snapshot drift before caching', async () => {
  const source = new GridWindows(transport(async q => q.cursor
    ? {...page(1, 80), pinnedWatermark: '8'} : page(1)), filters, 1);
  await source.page(0);
  await expect(source.page(1)).rejects.toThrow('snapshot');
  expect(source.residentRows).toBe(80);
  const large = new GridWindows(transport(async () => page(1, 0, 81)), filters, 1);
  await expect(large.page(0)).rejects.toThrow('Oversized');
  expect(large.residentWindows).toBe(0);
});

function pending<T>() {
  let resolve!: (value: T) => void;
  let reject!: (e: Error) => void;
  const promise = new Promise<T>((yes, no) => {resolve = yes; reject = no;});
  return {promise, resolve, reject};
}

const host = document.createElement('div');
let root: ReturnType<typeof createRoot>;
beforeEach(() => {
  Object.assign(globalThis, {IS_REACT_ACT_ENVIRONMENT: true});
  // happy-dom has no layout. Give the real virtualizer the viewport's measured height.
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(256);
  document.body.append(host);
  root = createRoot(host);
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.restoreAllMocks();
});

const button = (text: string) => Array.from(host.querySelectorAll('button')).find(b => b.textContent === text)!;
const click = (text: string) => act(async () => {button(text).click();});
const selected = () => host.querySelector<HTMLElement>('[aria-selected=true]')!;
async function press(element: Element, key: string, extra: KeyboardEventInit = {}) {
  await act(async () => {
    element.dispatchEvent(new KeyboardEvent('keydown', {key, bubbles: true, cancelable: true, ...extra}));
  });
}

it('keeps selection, virtual rows and pinned server totals through density, pivot and keyboard navigation', async () => {
  const requests: WindowInput[] = [];
  const api = transport(async q => {requests.push(q); return page(q.queryEpoch, q.cursor ? 80 : 0);});
  await act(async () => root.render(<AfDataGrid transport={api} columns={columns} epoch={1} filters={filters}/>));
  const grid = host.querySelector<HTMLElement>('[role=grid]')!;
  grid.focus();
  expect(selected().parentElement!.style.height).toBe('44px');
  expect(host.querySelectorAll('[aria-rowindex]').length).toBeLessThan(20);
  await press(grid, 'ArrowRight', {isComposing: true});
  expect(selected().textContent).toBe('2026-03-01');
  await press(grid, 'ArrowRight');
  expect(selected().textContent).toBe('17 EUR');
  await click('Compact');
  expect(selected().textContent).toBe('17 EUR');
  expect(selected().parentElement!.style.height).toBe('28px');
  await press(grid, 'Tab');
  expect(selected().parentElement!.getAttribute('aria-rowindex')).toBe('3');
  await press(grid, 'Enter');
  expect(selected().textContent).toBe('2026-03-02');
  await press(grid, 'End');
  expect(selected().textContent).toBe('25 EUR');
  await press(grid, 'Home', {ctrlKey: true});
  expect(selected().textContent).toBe('2026-03-01');
  await click('Date pivot');
  for (const label of ['2026-03-01', '2026-03', '2026']) {
    await click('▾ ' + label);
    expect(host.textContent).not.toContain('17 EUR');
    expect(host.querySelector('[aria-label="Account totals"]')?.textContent).toBe(total + ' EUR');
  }
  for (const label of ['2026', '2026-03', '2026-03-01']) await click('▸ ' + label);
  expect(host.textContent).toContain('17 EUR');
  await press(grid, 'PageDown');
  expect(button('Next').disabled).toBe(true);
  await press(grid, 'PageUp');
  expect(requests.map(q => q.cursor)).toEqual([null, key(79)]);
  expect(button('Previous').disabled).toBe(true);
});

it('keeps transport diagnostics out of grid alerts', async () => {
  const api = transport(async () => { throw new Error('private diagnostic'); });
  await act(async () => root.render(
    <AfDataGrid transport={api} columns={columns} filters={filters} epoch={1}/>));
  expect(host.querySelector('[role=alert]')?.textContent).toContain('Unable to load grid');
  expect(host.textContent).not.toContain('private diagnostic');
});

it('ignores a late failure after a newer failure and retries only the current epoch', async () => {
  const old = pending<WindowPage>(), latest = pending<WindowPage>();
  const calls: number[] = [];
  const api = transport(q => {
    calls.push(q.queryEpoch);
    return calls.length === 1 ? old.promise : calls.length === 2 ? latest.promise : Promise.resolve(page(2));
  });
  const render = (epoch: number) => act(async () => root.render(
    <AfDataGrid transport={api} columns={columns} filters={filters} epoch={epoch}/>));
  await render(1);
  await render(2);
  await act(async () => latest.reject(new GridWindowError('current failure')));
  await act(async () => old.reject(new GridWindowError('obsolete failure')));
  expect(host.querySelector('[role=alert]')?.textContent).toContain('current failure');
  await click('Retry');
  expect(host.querySelector('[role=alert]')).toBeNull();
  expect(host.textContent).toContain(total + ' EUR');
  expect(calls).toEqual([1, 2, 2]);
});

it('suppresses IME submit and preserves the live selection across reversed acknowledgements and errors', async () => {
  const edits: Edit[] = [];
  const replies = [pending<Receipt>(), pending<Receipt>(), pending<Receipt>()];
  const api = transport(async q => page(q.queryEpoch), e => replies[edits.push(e) - 1]!.promise);
  await act(async () => root.render(<App transport={api} initialFilters={filters}/>));
  const input = host.querySelector('input')!;
  input.focus();
  const type = (text: string) => act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, text);
    input.dispatchEvent(new Event('input', {bubbles: true}));
  });
  await type('1');
  await press(input, 'Enter', {isComposing: true});
  expect(edits).toHaveLength(0);
  for (const text of ['17', '91', '1234']) {
    await type(text);
    await press(input, 'Enter');
  }
  input.setSelectionRange(1, 3);
  const reply = (i: number, minor: string) => replies[i]!.resolve({
    ackClientOpId: edits[i]!.clientOpId, patch: [{value: money(minor)}]});
  await act(async () => reply(2, '12345'));
  await act(async () => reply(1, '91'));
  await act(async () => replies[0]!.reject(Error('obsolete')));
  expect(edits.map(e => e.value.minor)).toEqual(['17', '91', '1234']);
  expect(input.value).toBe('12345');
  expect(document.activeElement).toBe(input);
  expect([input.selectionStart, input.selectionEnd]).toEqual([1, 3]);
  expect(host.querySelector('[role=alert]')).toBeNull();
});

it('does not pin or cache a cancelled grid reply even if the transport resolves', async () => {
  const request = pending<WindowPage>();
  const controller = new AbortController();
  const windows = new GridWindows(transport(async (_, signal) => {
    expect(signal).toBe(controller.signal);
    return request.promise;
  }), filters, 1);
  const result = windows.page(0, controller.signal);
  controller.abort();
  request.resolve(page(1, 0));
  await expect(result).rejects.toMatchObject({name: 'AbortError'});
  expect(windows.residentRows).toBe(0);
  expect(windows.lastWindow).toBe(0);
});
