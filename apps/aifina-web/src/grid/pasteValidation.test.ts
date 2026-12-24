// @vitest-environment happy-dom
import { createApp, nextTick } from 'vue';
import { expect, it, vi } from 'vitest';
import AxDataGrid from './AxDataGrid.vue';
import {
  EXTENDED_MAX_PASTE_ROWS,
  GridWindowError,
  LEGACY_MAX_PASTE_ROWS,
  validatePasteRange,
  type FormTransport,
  type GridRow,
  type PasteEdit,
  type Receipt,
} from './gridTransport';

function makeRows(count: number, prefix = 'A'): GridRow[] {
  return Array.from({ length: count }, (_, i) => ({
    key: { sortKey: String(i).padStart(6, '0'), ulid: `row_01J000000000000000${prefix}${String(i + 1).padStart(5, '0')}` },
    cells: {
      qty: '0',
      price: { minor: '0', currency: 'RUB' },
    },
  }));
}

function make200Tsv(badRow147?: string): string {
  return Array.from({ length: 200 }, (_, i) => {
    const qty = i === 146 && badRow147 !== undefined ? badRow147 : '1';
    return `${qty}\t100,00`;
  }).join('\n');
}

function dispatchPaste(el: HTMLElement, text: string): void {
  const event = new Event('paste', { bubbles: true, cancelable: true });
  Object.defineProperty(event, 'clipboardData', {
    value: { getData: (type: string) => (type === 'text/plain' ? text : '') },
  });
  el.dispatchEvent(event);
}

it('O11: legacy capability stops 200 rows by size; extended capability rejects row 147 qty="12,x" atomically', () => {
  const rows = makeRows(200).map((r) => r.key.ulid);
  const cols = [
    { key: 'qty', title: 'Количество', editable: true, fieldKind: 'qty_scaled_11' as const },
    { key: 'price', title: 'Цена', editable: true, fieldKind: 'money' as const },
  ];
  const badTsv = make200Tsv('12,x');

  // Legacy ceiling (80 rows) stops before parsing or splitting into 80+80+40 chunks.
  const legacyRes = validatePasteRange(badTsv, rows, cols, 'RUB', LEGACY_MAX_PASTE_ROWS);
  expect(legacyRes.ok).toBe(false);
  if (!legacyRes.ok) {
    expect(legacyRes.summary).toContain('80');
    expect(legacyRes.rawTsv).toBe(badTsv);
  }

  // Extended ceiling rejects the entire 200-row paste due to row 147 qty="12,x".
  const extRes = validatePasteRange(badTsv, rows, cols, 'RUB', EXTENDED_MAX_PASTE_ROWS);
  expect(extRes.ok).toBe(false);
  if (!extRes.ok) {
    expect(extRes.rawTsv).toBe(badTsv);
    expect(extRes.errors).toHaveLength(1);
    expect(extRes.errors[0]!.rowIndex).toBe(146);
    expect(extRes.errors[0]!.column).toBe('qty');
    expect(extRes.errors[0]!.rawValue).toBe('12,x');
    expect(extRes.summary).toContain('строке 147');
    expect(extRes.summary).toContain('Количество');
    expect(extRes.summary).toContain('Применено 0');
  }
});

it('O11: AxDataGrid rejects row 147 in 200-row TSV, commits fixed 200 rows with a new key, and replays same key on 503', async () => {
  const height = vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(560);
  const host = document.createElement('div');
  document.body.append(host);
  const rows = makeRows(200);
  const sent: PasteEdit[] = [];
  let mode: 'ok' | 'unavailable503' | 'reject422' = 'ok';

  const transport: FormTransport = {
    window: async () => { throw new Error('unused'); },
    edit: async (e) => ({ ackClientOpId: e.clientOpId, patch: [] }),
    paste: async (p): Promise<Receipt> => {
      sent.push(p);
      if (mode === 'unavailable503') {
        throw new GridWindowError('Сервис временно недоступен.', { status: 503 });
      }
      if (mode === 'reject422') {
        throw new GridWindowError('Некорректное количество в строке 147', {
          status: 422,
          code: 'aifina.studio.invalid_quantity',
          rowIndex: 147,
          rowId: rows[146]!.key.ulid,
          column: 'qty',
          rawCell: '12,x',
          rawTsv: make200Tsv('12,x'),
        });
      }
      return {
        ackClientOpId: p.clientOpId,
        ...(p.expectedRevision !== undefined ? { revision: p.expectedRevision } : {}),
        total: { minor: '2000000', currency: 'RUB' },
        patch: p.rows.map((r) => ({ path: `/rows/${r}/price`, value: { minor: '10000', currency: 'RUB' } })),
      };
    },
  };

  const app = createApp(AxDataGrid, {
    columns: [
      { key: 'qty', title: 'Количество', editable: true, fieldKind: 'qty_scaled_11' as const },
      { key: 'price', title: 'Цена', editable: true, fieldKind: 'money' as const },
    ],
    rows,
    currency: 'RUB',
    revision: 'rev_1',
    documentId: 'doc_01J0000000000000000000000A',
    instanceId: 'tab-a',
    maxPasteRows: EXTENDED_MAX_PASTE_ROWS,
    transport,
  });

  try {
    app.mount(host);
    await nextTick();
    const firstInput = host.querySelector<HTMLInputElement>('input')!;

    // 1. Paste 200 rows with row 147 qty="12,x" -> 0 commands sent, raw TSV kept, error announces row 147.
    const badTsv = make200Tsv('12,x');
    dispatchPaste(firstInput, badTsv);
    await nextTick();
    await nextTick();
    expect(sent).toHaveLength(0);
    expect(host.querySelector<HTMLTextAreaElement>('[data-af-paste-raw]')?.value).toBe(badTsv);
    expect(host.querySelector('[data-af-paste-error-cell]')?.textContent).toContain('Строка 147');
    expect(host.querySelector('[data-af-paste-error-cell]')?.textContent).toContain('qty');
    expect(host.querySelector('[data-af-grid-error]')?.textContent).toContain('Применено 0');

    // 2. Fix row 147 to "1" and paste -> ONE atomic 200-row command, total 20000,00 RUB.
    const goodTsv = make200Tsv('1');
    dispatchPaste(firstInput, goodTsv);
    await Promise.resolve();
    await Promise.resolve();
    await nextTick();
    expect(sent).toHaveLength(1);
    expect(sent[0]!.rows).toHaveLength(200);
    expect(sent[0]!.columns).toEqual(['qty', 'price']);
    expect(host.querySelector('[aria-label="Итого"]')?.textContent).toContain('20\u00a0000,00 RUB');
    expect(host.querySelector('[data-af-paste-error-panel]')).toBeNull();

    const firstGoodOpId = sent[0]!.clientOpId;

    // 3. Server 422 PasteRejection for row 147 preserves raw TSV and reports row 147.
    mode = 'reject422';
    dispatchPaste(firstInput, goodTsv);
    await Promise.resolve();
    await Promise.resolve();
    await nextTick();
    expect(sent).toHaveLength(2);
    expect(sent[1]!.clientOpId).not.toBe(firstGoodOpId);
    expect(host.querySelector('[data-af-paste-error-cell]')?.textContent).toContain('Строка 147');
    expect(host.querySelector<HTMLTextAreaElement>('[data-af-paste-raw]')?.value).toBe(badTsv);

    // 4. Server 503 preserves command; clicking retry reuses the exact SAME clientOpId (idempotent replay).
    mode = 'unavailable503';
    dispatchPaste(firstInput, goodTsv);
    await Promise.resolve();
    await Promise.resolve();
    await nextTick();
    const failedOpId = sent[2]!.clientOpId;
    expect(failedOpId).not.toBe(sent[1]!.clientOpId);
    mode = 'ok';
    host.querySelector<HTMLButtonElement>('[data-af-paste-retry]')!.click();
    await Promise.resolve();
    await Promise.resolve();
    await nextTick();
    expect(sent).toHaveLength(4);
    expect(sent[3]!.clientOpId).toBe(failedOpId);
    expect(host.querySelector('[data-af-paste-error-panel]')).toBeNull();
  } finally {
    app.unmount();
    height.mockRestore();
    host.remove();
  }
});
