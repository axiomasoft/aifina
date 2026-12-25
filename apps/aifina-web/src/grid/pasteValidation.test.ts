// @vitest-environment happy-dom
import { createApp, nextTick } from 'vue';
import { expect, it, vi } from 'vitest';
import AxDataGrid from './AxDataGrid.vue';
import AfFormRenderer from '../ui-schema/AfFormRenderer.vue';
import type { AifinaApiClient, PrefixedUlid, UiSchemaV2 } from '../transport/apiClient';
import {
  EXTENDED_MAX_PASTE_ROWS,
  LEGACY_MAX_PASTE_ROWS,
  siblingFormTransport,
  validatePasteRange,
  type Edit,
  type GridRow,
  type PasteEdit,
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

it('O11/B-01..B-06: real HTTP contract via AfFormRenderer handles 422 PasteRejection, 1->2 transition, blur atomicity, inline row 147 fix, and 403 wipe', async () => {
  const height = vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(560);
  const host = document.createElement('div');
  document.body.append(host);
  const allRows = makeRows(200);
  const viewportRows = allRows.slice(0, 80); // Viewport stays capped at 80 rows.
  const sentPastes: PasteEdit[] = [];
  const sentEdits: Edit[] = [];
  let mode: 'ok_rev2' | 'reject422' | 'unavailable503' | 'deny403' = 'reject422';

  const badTsv = make200Tsv('12,x');
  const mockClient = {
    request: vi.fn(async (_path: string, init?: RequestInit) => {
      const parsed = JSON.parse(String(init?.body ?? '{}')) as Record<string, unknown>;
      if (parsed.kind === 'ResolveRangeKeys') {
        return new Response(
          JSON.stringify({
            documentId: parsed.documentId,
            instanceId: parsed.instanceId,
            schemaId: parsed.schemaId ?? 'docs.goods_receipt',
            revision: 1,
            rowKeys: allRows.map((r) => r.key.ulid),
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (parsed.kind === 'PasteTsvRange') {
        const p = parsed as unknown as PasteEdit;
        sentPastes.push(p);
        if (mode === 'deny403') {
          return new Response(
            JSON.stringify({
              code: 'aifina.auth.permission_denied',
              detail: 'Нет доступа к документу',
              revision: 1,
            }),
            { status: 403, headers: { 'Content-Type': 'application/problem+json' } },
          );
        }
        if (mode === 'unavailable503') {
          return new Response(
            JSON.stringify({ code: 'aifina.infra.unavailable', detail: 'Временная недоступность' }),
            { status: 503, headers: { 'Content-Type': 'application/problem+json' } },
          );
        }
        if (mode === 'reject422') {
          // Real serialized Rust PasteRejection containing unchanged `revision: 1`.
          return new Response(
            JSON.stringify({
              problem: {
                code: 'aifina.studio.invalid_quantity',
                detail: 'Некорректное количество в строке 147',
                status: 422,
              },
              rowIndex: 147,
              rowId: allRows[146]!.key.ulid,
              columnIndex: 1,
              column: 'qty',
              rawCell: '12,x',
              rawTsv: badTsv,
              appliedRows: 0,
              revision: 1,
              clientOpId: p.clientOpId,
            }),
            { status: 422, headers: { 'Content-Type': 'application/json' } },
          );
        }
        return new Response(
          JSON.stringify({
            ackClientOpId: p.clientOpId,
            revision: 2,
            sequence: 2,
            appliedRows: p.rows.length,
            total: { minor: '2000000', currency: 'RUB' },
            patch: p.rows.map((r) => ({ path: `/rows/${r}/price`, value: { minor: '10000', currency: 'RUB' } })),
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      sentEdits.push(parsed as unknown as Edit);
      return new Response(JSON.stringify({ ackClientOpId: parsed.clientOpId, patch: [] }), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      });
    }),
  } as unknown as AifinaApiClient;

  const transport = siblingFormTransport(mockClient);
  const schema: UiSchemaV2 = {
    schemaVersion: 'aifina.ui/v2',
    schemaId: 'docs.goods_receipt',
    revisionId: 'rev_01J00000000000000000000001' as PrefixedUlid,
    title: 'Поступление TSV',
    entityRef: 'docs.goods_receipt',
    brandOklch: ['0.55', '0.1', '240'],
    root: {
      id: 'page',
      component: 'AfPage',
      children: [
        {
          id: 'lines',
          component: 'AfDataGrid',
          columns: [
            { key: 'qty', title: 'Количество', editable: true, fieldKind: 'qty_scaled_11' } as { key: string; title: string },
            { key: 'price', title: 'Цена', editable: true, fieldKind: 'money' } as { key: string; title: string },
          ],
        },
      ],
    },
  };

  const app = createApp(AfFormRenderer, {
    schema,
    formSession: 'sess-tsv-1',
    documentId: 'doc_01J0000000000000000000000A',
    instanceId: 'tab-a',
    revision: 1,
    maxPasteRows: EXTENDED_MAX_PASTE_ROWS,
    transport,
    bindings: {
      lines: {
        rows: viewportRows,
        currency: 'RUB',
      },
    },
  });

  const flushPromises = async () => {
    for (let i = 0; i < 6; i++) await Promise.resolve();
    await nextTick();
  };

  try {
    app.mount(host);
    await nextTick();
    const firstInput = host.querySelector<HTMLInputElement>('input')!;

    // 1. B-01/B-06: Paste 200 rows into an 80-row viewport -> resolves 200 keys, rejects row 147 locally.
    dispatchPaste(firstInput, badTsv);
    await flushPromises();
    expect(sentPastes).toHaveLength(0);
    expect(host.querySelector('[data-af-conflict-panel]')).toBeNull();
    expect(host.querySelector('[data-af-paste-error-cell]')?.textContent).toContain('Строка 147');
    expect(host.querySelector('[data-af-paste-error-cell]')?.textContent).toContain('qty');
    expect(host.querySelector('[data-af-grid-error]')?.textContent).toContain('Применено 0');
    const rawArea = host.querySelector<HTMLTextAreaElement>('[data-af-paste-raw]')!;
    expect(rawArea.hasAttribute('readonly')).toBe(false);
    expect(rawArea.value).toBe(badTsv);

    // 2. B-06: Fix ONLY row 147 inside the preserved package via inline input (no regeneration).
    const fixInput = host.querySelector<HTMLInputElement>('[data-af-paste-fix-input]')!;
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(fixInput, '1');
    fixInput.dispatchEvent(new Event('input', { bubbles: true }));
    await nextTick();
    const updatedLines = host.querySelector<HTMLTextAreaElement>('[data-af-paste-raw]')!.value.split('\n');
    expect(updatedLines).toHaveLength(200);
    expect(updatedLines[146]).toBe('1\t100,00');
    const origLines = badTsv.split('\n');
    for (let i = 0; i < 200; i++) {
      if (i !== 146) expect(updatedLines[i]).toBe(origLines[i]);
    }

    // 3. B-02: Submit fixed 200 rows -> server returns HTTP 422 PasteRejection with revision=1.
    // Must open addressed error panel for row 147, NOT revision conflict!
    mode = 'reject422';
    host.querySelector<HTMLButtonElement>('[data-af-paste-apply-fix]')!.click();
    await flushPromises();
    expect(sentPastes).toHaveLength(1);
    expect(host.querySelector('[data-af-conflict-panel]')).toBeNull();
    expect(host.querySelector('[data-af-paste-error-cell]')?.textContent).toContain('Строка 147');
    expect(host.querySelector<HTMLTextAreaElement>('[data-af-paste-raw]')?.value).toBe(badTsv);

    // 4. B-03: Fix row 147 again -> HTTP 200 with revision transition 1 -> 2 commits cleanly (NO conflict!).
    const rejectedOpId = sentPastes[0]!.clientOpId;
    const fixInput2 = host.querySelector<HTMLInputElement>('[data-af-paste-fix-input]')!;
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(fixInput2, '1');
    fixInput2.dispatchEvent(new Event('input', { bubbles: true }));
    await nextTick();
    mode = 'ok_rev2';
    host.querySelector<HTMLButtonElement>('[data-af-paste-apply-fix]')!.click();
    await flushPromises();
    expect(sentPastes).toHaveLength(2);
    expect(sentPastes[1]!.clientOpId).not.toBe(rejectedOpId);
    expect(sentPastes[1]!.capability).toBe('extended');
    expect(sentPastes[1]!.expectedRevision).toBe('1');
    expect(host.querySelector('[data-af-conflict-panel]')).toBeNull();
    expect(host.querySelector('[data-af-paste-error-panel]')).toBeNull();
    expect(host.querySelector('[aria-label="Итого"]')?.textContent).toContain('20\u00a0000,00 RUB');

    // 5. B-04: Next paste uses updated revision "2"; on 503 + blur on qty cell,
    // ZERO single-cell money edits are emitted and retry preserves original expectedRevision ("2") and clientOpId.
    mode = 'unavailable503';
    dispatchPaste(host.querySelector<HTMLInputElement>('input')!, make200Tsv('1'));
    await flushPromises();
    expect(sentPastes).toHaveLength(3);
    expect(sentPastes[2]!.expectedRevision).toBe('2');
    const opOn503 = sentPastes[2]!.clientOpId;
    const qtyInput = host.querySelector<HTMLInputElement>('input')!;
    qtyInput.focus();
    qtyInput.dispatchEvent(new Event('blur'));
    await flushPromises();
    expect(sentEdits).toHaveLength(0);
    host.querySelector<HTMLButtonElement>('[data-af-paste-retry]')!.click();
    await flushPromises();
    expect(sentPastes).toHaveLength(4);
    expect(sentPastes[3]!.clientOpId).toBe(opOn503);
    expect(sentPastes[3]!.expectedRevision).toBe('2');

    // 6. B-05: HTTP 403 (even with revision field) wipes rows, paste panel, and raw TSV from DOM!
    mode = 'deny403';
    host.querySelector<HTMLButtonElement>('[data-af-paste-retry]')!.click();
    await flushPromises();
    expect(host.querySelectorAll('[role="row"] input')).toHaveLength(0);
    expect(host.querySelector('[data-af-paste-error-panel]')).toBeNull();
    expect(host.querySelector('[data-af-paste-raw]')).toBeNull();
    expect(host.querySelector('[data-af-conflict-panel]')).toBeNull();
    expect(host.querySelector('[data-af-grid-error]')?.textContent).toContain('Недостаточно прав');
  } finally {
    app.unmount();
    height.mockRestore();
    host.remove();
  }
});
