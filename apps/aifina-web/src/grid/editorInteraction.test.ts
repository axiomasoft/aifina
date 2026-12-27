// @vitest-environment happy-dom
import { createApp, h, nextTick } from 'vue';
import { expect, it, vi } from 'vitest';
import AxDataGrid from './AxDataGrid.vue';
import AfFormRenderer from '../ui-schema/AfFormRenderer.vue';
import { decimal } from './gridEditing';
import { GridWindowError, type Edit, type FormTransport, type GridRow, type Receipt, type RefEdit } from './gridTransport';
import { MoneyInput } from '../ui-schema/AfFormRenderer';
import type { LookupOption } from '../ui-schema/formLookupController';
import type { PrefixedUlid, UiSchemaV2 } from '../transport/apiClient';

function setInputValue(el: HTMLInputElement, value: string): void {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(el, value);
  el.dispatchEvent(new Event('input', { bubbles: true }));
}

it('O2: parses RUB values including Unicode minus, currency suffix, zero, and rejects empty/extra decimals', () => {
  expect(decimal('100 RUB', 'RUB')).toEqual({ minor: '10000', currency: 'RUB' });
  expect(decimal('100,00', 'RUB')).toEqual({ minor: '10000', currency: 'RUB' });
  expect(decimal('\u22121,25', 'RUB')).toEqual({ minor: '-125', currency: 'RUB' });
  expect(decimal('0', 'RUB')).toEqual({ minor: '0', currency: 'RUB' });
  expect(() => decimal('', 'RUB')).toThrow();
  expect(() => decimal('1,005', 'RUB')).toThrow();
  expect(() => decimal('100 EUR', 'RUB')).toThrow();
});

it('O2/O8: MoneyInput coalesces Enter+blur into one request, reads target path when total is first, and ignores stale acks', async () => {
  const host = document.createElement('div');
  document.body.append(host);
  const sent: Edit[] = [];
  let seq = 0;
  let resolveFirst!: (r: Receipt) => void;
  let mode: 'ok' | 'fail503' | 'stale' = 'ok';

  const transport: FormTransport = {
    window: async () => { throw new Error('unused'); },
    edit: async (e): Promise<Receipt> => {
      sent.push(e);
      if (mode === 'fail503') {
        throw new GridWindowError('Сервис временно недоступен.', { status: 503 });
      }
      if (mode === 'stale') {
        return new Promise((resolve) => { resolveFirst = resolve; });
      }
      // Return total BEFORE the target row patch (O8).
      return {
        ackClientOpId: e.clientOpId,
        patch: [
          { path: '/pinnedFooterRows/0/amount', value: { minor: '34050', currency: 'RUB' } },
          { path: `/rows/${e.rowId}/${e.field}`, value: { minor: e.value.minor, currency: e.value.currency } },
        ],
      };
    },
  };

  const app = createApp(() =>
    h(MoneyInput, {
      node: { component: 'AfField', id: 'amount', label: 'Сумма (мин. ед.)', bind: '/amount' },
      currency: 'RUB',
      rowId: 'row_01J000000000000000000000A2',
      transport,
      nextId: () => `cmd_${String(++seq).padStart(26, '0')}`,
      required: true,
    }),
  );

  try {
    app.mount(host);
    await nextTick();
    const input = host.querySelector<HTMLInputElement>('input')!;
    expect(host.querySelector('[data-af-minor-hint]')?.textContent).toContain('мин. ед.');

    // Required empty input rejects locally without sending.
    input.focus();
    setInputValue(input, '');
    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    await nextTick();
    expect(sent).toHaveLength(0);
    expect(host.querySelector('[role="alert"]')?.textContent).toContain('обязательное');

    // Extra decimal digit (1,005) on minor-unit service field rejects locally and preserves draft.
    setInputValue(input, '1,005');
    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    await nextTick();
    expect(sent).toHaveLength(0);
    expect(input.value).toBe('1,005');
    expect(host.querySelector('[role="alert"]')?.textContent).toContain('целое число');

    // Valid service field value: 100 minor = 1 RUB, Enter + blur emits EXACTLY ONE request.
    setInputValue(input, '100');
    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    input.dispatchEvent(new Event('blur'));
    await Promise.resolve();
    await Promise.resolve();
    await nextTick();
    expect(sent).toHaveLength(1);
    expect(sent[0]!.value).toEqual({ minor: '100', currency: 'RUB' });
    // Field read /rows/a2/amount ("100"), NOT /pinnedFooterRows/0/amount ("34050").
    expect(input.value).toBe('100');

    // Server 503 preserves unsaved draft and shows verification alert.
    mode = 'fail503';
    setInputValue(input, '250');
    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    await Promise.resolve();
    await Promise.resolve();
    await nextTick();
    expect(input.value).toBe('250');
    expect(host.querySelector('[role="alert"]')?.textContent).toContain('временно недоступен');

    // Escape during an in-flight op displays pending-check notice instead of silently dropping it.
    mode = 'stale';
    setInputValue(input, '300');
    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    await nextTick();
    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    await nextTick();
    expect(host.querySelector('[data-af-money-notice]')?.textContent).toContain('уже отправлен');
    // Late reply for the cancelled/superseded draft must be ignored.
    resolveFirst({
      ackClientOpId: sent[sent.length - 1]!.clientOpId,
      patch: [{ path: '/rows/row_01J000000000000000000000A2/amount', value: { minor: '999', currency: 'RUB' } }],
    });
    await Promise.resolve();
    await nextTick();
    expect(input.value).not.toBe('999');
  } finally {
    app.unmount();
    host.remove();
  }
});

it('O8/O13: AxDataGrid deduplicates Enter+blur, isolates two documents, handles total-first ack, and runs F2/F4/Esc lookup without mouse', async () => {
  const height = vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(560);
  const hostA = document.createElement('div');
  const hostB = document.createElement('div');
  document.body.append(hostA, hostB);

  const sentA: Edit[] = [];
  const sentARefs: RefEdit[] = [];
  const sentB: Edit[] = [];
  let resolveA1!: (r: Receipt) => void;
  let editMode: 'ok' | 'deny403' | 'conflict409' = 'ok';

  const docA = 'doc_01J0000000000000000000000A';
  const docB = 'doc_01J0000000000000000000000B';
  const rowsA: GridRow[] = [
    { key: { sortKey: '1', ulid: 'row_01J000000000000000000000A1' }, cells: { amount: { minor: '10000', currency: 'RUB' }, warehouse: 'Основной' } },
    { key: { sortKey: '2', ulid: 'row_01J000000000000000000000A2' }, cells: { amount: { minor: '24000', currency: 'RUB' }, warehouse: '' } },
  ];
  const rowsB: GridRow[] = [
    { key: { sortKey: '1', ulid: 'row_01J000000000000000000000B1' }, cells: { amount: { minor: '700', currency: 'RUB' }, warehouse: 'Юг' } },
    { key: { sortKey: '2', ulid: 'row_01J000000000000000000000B2' }, cells: { amount: { minor: '800', currency: 'RUB' }, warehouse: '' } },
  ];

  const transportA: FormTransport = {
    window: async () => { throw new Error('unused'); },
    editRef: async (e): Promise<Receipt> => {
      sentARefs.push(e);
      return {
        ackClientOpId: e.clientOpId,
        patch: [{ path: `/rows/${e.rowId}/${e.field}`, value: e.value }],
      };
    },
    edit: async (e): Promise<Receipt> => {
      sentA.push(e);
      if (editMode === 'deny403') {
        throw new GridWindowError('Нет доступа.', { status: 403 });
      }
      if (editMode === 'conflict409') {
        throw new GridWindowError('Конфликт версии.', {
          status: 409,
          currentRevision: 'rev_2',
          currentValues: { [`${e.rowId}:${e.field}`]: { minor: '50000', currency: 'RUB' } },
        });
      }
      if (e.rowId.endsWith('A1')) {
        return new Promise((resolve) => { resolveA1 = resolve; });
      }
      // Return total first, then a2.amount.
      return {
        ackClientOpId: e.clientOpId,
        patch: [
          { path: '/pinnedFooterRows/0/amount', value: { minor: '34050', currency: 'RUB' } },
          { path: `/rows/${e.rowId}/${e.field}`, value: { minor: e.value.minor, currency: e.value.currency } },
        ],
      };
    },
  };
  const transportB: FormTransport = {
    window: async () => { throw new Error('unused'); },
    edit: async (e): Promise<Receipt> => {
      sentB.push(e);
      return {
        ackClientOpId: e.clientOpId,
        total: { minor: '1600', currency: 'RUB' },
        patch: [{ path: `/rows/${e.rowId}/${e.field}`, value: { minor: e.value.minor, currency: e.value.currency } }],
      };
    },
  };

  const lookupOptions: LookupOption[] = [
    { value: 'wh_1', label: 'Краснодар склад' },
    { value: 'wh_2', label: 'Казань склад' },
  ];
  const lookup = vi.fn(async ({ query }: { query: string }) =>
    lookupOptions.filter((o) => o.label.toLowerCase().includes(query.toLowerCase())),
  );

  const columns = [
    { key: 'amount', title: 'Сумма', editable: true, required: true, fieldKind: 'money' as const },
    { key: 'warehouse', title: 'Склад', editable: true, fieldKind: 'ref' as const },
  ];

  const appA = createApp(AxDataGrid, {
    columns,
    rows: rowsA,
    currency: 'RUB',
    pinnedFooterRows: [{ amount: { minor: '34000', currency: 'RUB' } }],
    transport: transportA,
    documentId: docA,
    instanceId: 'tab-a',
    schemaId: 'docs.goods_receipt',
    revision: 'rev_1',
    lookup,
  });
  const appB = createApp(AxDataGrid, {
    columns,
    rows: rowsB,
    currency: 'RUB',
    pinnedFooterRows: [{ amount: { minor: '1500', currency: 'RUB' } }],
    transport: transportB,
    documentId: docB,
    instanceId: 'tab-b',
    schemaId: 'docs.goods_receipt',
    revision: 'rev_1',
    lookup,
  });

  try {
    appA.mount(hostA);
    appB.mount(hostB);
    await nextTick();

    // O8: edit a2 from 240,00 to 240,50, press Enter (which blurs) -> ONE op sent.
    const a1Input = hostA.querySelector<HTMLInputElement>('[data-ui-element-id="row_01J000000000000000000000A1:amount"] input')!;
    const a2Cell = hostA.querySelector<HTMLElement>('[data-ui-element-id="row_01J000000000000000000000A2:amount"]')!;
    const a2Input = a2Cell.querySelector<HTMLInputElement>('input')!;

    // Issue a slow edit on a1 first.
    a1Input.focus();
    setInputValue(a1Input, '100,00');
    a1Input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', bubbles: true }));
    await nextTick();
    expect(sentA).toHaveLength(1);

    // Move to a2, fix 240 to 240,50, press Enter + blur.
    a2Input.focus();
    setInputValue(a2Input, '240,50');
    a2Input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', bubbles: true }));
    a2Input.dispatchEvent(new Event('blur'));
    await Promise.resolve();
    await Promise.resolve();
    await nextTick();

    expect(sentA).toHaveLength(2);
    expect(sentA[1]!.documentId).toBe(docA);
    expect(sentA[1]!.rowId).toBe('row_01J000000000000000000000A2');
    expect(sentA[1]!.value).toEqual({ minor: '24050', currency: 'RUB' });
    expect(a2Input.value).toBe('240,50');
    expect(hostA.querySelector('[aria-label="Итого"]')?.textContent).toContain('340,50 RUB');

    // Late ack for a1 WITH an older total must NOT overwrite 340,50 RUB or move cursor away from a2.
    a2Cell.focus();
    resolveA1({
      ackClientOpId: sentA[0]!.clientOpId,
      sequence: 1,
      total: { minor: '34000', currency: 'RUB' },
      patch: [
        { path: '/pinnedFooterRows/0/amount', value: { minor: '34000', currency: 'RUB' } },
        { path: '/rows/row_01J000000000000000000000A1/amount', value: { minor: '10000', currency: 'RUB' } },
      ],
    });
    await Promise.resolve();
    await nextTick();
    expect(document.activeElement).toBe(a2Cell);
    expect(hostA.querySelector('[aria-label="Итого"]')?.textContent).toContain('340,50 RUB');
    expect(a2Input.value).toBe('240,50');

    // Document B edits b2 independently and receives top-level backend `total`.
    const b2Input = hostB.querySelector<HTMLInputElement>('[data-ui-element-id="row_01J000000000000000000000B2:amount"] input')!;
    b2Input.focus();
    setInputValue(b2Input, '9,00');
    b2Input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', bubbles: true }));
    await Promise.resolve();
    await Promise.resolve();
    await nextTick();
    expect(sentB).toHaveLength(1);
    expect(sentB[0]!.documentId).toBe(docB);
    expect(hostB.querySelector('[aria-label="Итого"]')?.textContent).toContain('16,00 RUB');

    // O13: F2 -> type 'К' -> F4 -> Esc -> click button "Выбрать" -> select option without mouse.
    const whCell = hostA.querySelector<HTMLElement>('[data-ui-element-id="row_01J000000000000000000000A2:warehouse"]')!;
    const whInput = whCell.querySelector<HTMLInputElement>('input')!;
    whCell.focus();
    whCell.dispatchEvent(new KeyboardEvent('keydown', { key: 'F2', code: 'F2', bubbles: true }));
    expect(document.activeElement).toBe(whInput);

    setInputValue(whInput, 'К');
    whInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'F4', code: 'F4', bubbles: true }));
    await Promise.resolve();
    await nextTick();
    const dialog = hostA.querySelector<HTMLElement>('[data-af-grid-lookup-dialog]')!;
    expect(dialog).toBeTruthy();

    // Esc closes dialog and returns focus to input.
    dialog.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', code: 'Escape', bubbles: true }));
    await nextTick();
    expect(hostA.querySelector('[data-af-grid-lookup-dialog]')).toBeNull();
    expect(document.activeElement).toBe(whInput);

    // Open lookup via accessible button and pick option — must send addressed ref edit with stable key.
    hostA.querySelector<HTMLButtonElement>('[data-af-grid-ref-open="row_01J000000000000000000000A2:warehouse"]')!.click();
    await Promise.resolve();
    await nextTick();
    hostA.querySelector<HTMLButtonElement>('[data-af-grid-lookup-option="wh_1"]')!.click();
    await Promise.resolve();
    await Promise.resolve();
    await nextTick();
    expect(whInput.value).toBe('Краснодар склад');
    const refEdit = sentARefs.find((e) => e.field === 'warehouse');
    expect(refEdit).toBeTruthy();
    expect(refEdit!.documentId).toBe(docA);
    expect(refEdit!.value).toEqual({ ref: 'wh_1', label: 'Краснодар склад' });

    // Validation error announces row and field.
    a2Input.focus();
    setInputValue(a2Input, '1,005');
    a2Input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', bubbles: true }));
    await nextTick();
    const errText = hostA.querySelector('[data-af-grid-error]')?.textContent ?? '';
    expect(errText).toContain('row_01J000000000000000000000A2');
    expect(errText).toContain('Сумма');

    // Negative: 409 opens revision conflict panel.
    editMode = 'conflict409';
    setInputValue(a2Input, '260,00');
    a2Input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', bubbles: true }));
    await Promise.resolve();
    await Promise.resolve();
    await nextTick();
    expect(hostA.querySelector('[data-af-conflict-panel]')).toBeTruthy();

    // Negative: 403 on a non-conflicted row hides all rows and clears the active conflict panel.
    editMode = 'deny403';
    const a1DenyInput = hostA.querySelector<HTMLInputElement>('[data-ui-element-id="row_01J000000000000000000000A1:amount"] input')!;
    setInputValue(a1DenyInput, '270,00');
    a1DenyInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', bubbles: true }));
    await Promise.resolve();
    await Promise.resolve();
    await nextTick();
    expect(hostA.querySelectorAll('[role="row"] input')).toHaveLength(0);
    expect(hostA.querySelector('[data-af-conflict-panel]')).toBeNull();
    expect(hostA.querySelector('[data-af-grid-error]')?.textContent).toContain('Недостаточно прав');
  } finally {
    appA.unmount();
    appB.unmount();
    height.mockRestore();
    hostA.remove();
    hostB.remove();
  }
});

it('A-01/A-02/A-03/A-04: slow typing via AfFormRenderer parent emits one op, forwards context/lookup, and fences stale total', async () => {
  const height = vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(560);
  const host = document.createElement('div');
  document.body.append(host);
  const sent: Edit[] = [];
  const sentRefs: RefEdit[] = [];
  let resolveA1!: (r: Receipt) => void;

  const docA = 'doc_01J0000000000000000000000A';
  const a1 = 'row_01J000000000000000000000A1';
  const a2 = 'row_01J000000000000000000000A2';
  const rows: GridRow[] = [
    { key: { sortKey: '1', ulid: a1 }, cells: { amount: { minor: '10000', currency: 'RUB' }, warehouse: '' } },
    { key: { sortKey: '2', ulid: a2 }, cells: { amount: { minor: '24000', currency: 'RUB' }, warehouse: '' } },
  ];

  const transport: FormTransport = {
    window: async () => { throw new Error('unused'); },
    editRef: async (e): Promise<Receipt> => {
      sentRefs.push(e);
      return {
        ackClientOpId: e.clientOpId,
        sequence: 3,
        patch: [{ path: `/rows/${e.rowId}/${e.field}`, value: e.value }],
      };
    },
    edit: async (e): Promise<Receipt> => {
      sent.push(e);
      if (e.rowId === a1) {
        return new Promise((resolve) => { resolveA1 = resolve; });
      }
      return {
        ackClientOpId: e.clientOpId,
        sequence: 2,
        total: { minor: '34050', currency: 'RUB' },
        patch: [{ path: `/rows/${e.rowId}/${e.field}`, value: e.value }],
      };
    },
  };

  const schema: UiSchemaV2 = {
    schemaVersion: 'aifina.ui/v2',
    schemaId: 'docs.goods_receipt',
    revisionId: 'rev_01J00000000000000000000001' as PrefixedUlid,
    title: 'Поступление',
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
            { key: 'amount', title: 'Сумма', editable: true, required: true, fieldKind: 'money' } as { key: string; title: string },
            { key: 'warehouse', title: 'Склад', editable: true, fieldKind: 'ref' } as { key: string; title: string },
          ],
        },
      ],
    },
  };

  const lookup = vi.fn(async () => [{ value: 'wh_9', label: 'Новосибирск' }]);
  const app = createApp(AfFormRenderer, {
    schema,
    formSession: 'sess-parent-a',
    documentId: docA,
    instanceId: 'tab-parent-a',
    revision: 1,
    lookup,
    transport,
    bindings: {
      lines: {
        rows,
        currency: 'RUB',
        pinnedFooterRows: [{ amount: { minor: '34000', currency: 'RUB' } }],
      },
    },
  });

  try {
    app.mount(host);
    await nextTick();

    const a1Input = host.querySelector<HTMLInputElement>(`[data-ui-element-id="${a1}:amount"] input`)!;
    const a2Input = host.querySelector<HTMLInputElement>(`[data-ui-element-id="${a2}:amount"] input`)!;

    // Issue slow a1 first so we can verify out-of-order total fencing via parent form.
    a1Input.focus();
    setInputValue(a1Input, '100,00');
    a1Input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', bubbles: true }));
    await nextTick();
    expect(sent).toHaveLength(1);
    expect(sent[0]!.documentId).toBe(docA);
    expect(sent[0]!.instanceId).toBe('tab-parent-a');

    // Slow typing on a2 at 85ms intervals must NOT send intermediate ops (200 / 2400).
    a2Input.focus();
    setInputValue(a2Input, '2');
    await new Promise((r) => setTimeout(r, 85));
    setInputValue(a2Input, '24');
    await new Promise((r) => setTimeout(r, 85));
    setInputValue(a2Input, '240,50');
    await new Promise((r) => setTimeout(r, 85));
    expect(sent).toHaveLength(1);

    // Commit a2 with Enter + blur -> single op 24050, sequence 2, total 340,50.
    a2Input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', bubbles: true }));
    a2Input.dispatchEvent(new Event('blur'));
    await Promise.resolve();
    await Promise.resolve();
    await nextTick();
    expect(sent).toHaveLength(2);
    expect(sent[1]!.value).toEqual({ minor: '24050', currency: 'RUB' });
    expect(sent[1]!.documentId).toBe(docA);
    expect(sent[1]!.schemaId).toBe('docs.goods_receipt');
    expect(host.querySelector('[aria-label="Итого"]')?.textContent).toContain('340,50 RUB');

    // Late a1 response with sequence=1 and stale total=34000 must NOT roll back total.
    resolveA1({
      ackClientOpId: sent[0]!.clientOpId,
      sequence: 1,
      total: { minor: '34000', currency: 'RUB' },
      patch: [{ path: `/rows/${a1}/amount`, value: { minor: '10000', currency: 'RUB' } }],
    });
    await Promise.resolve();
    await nextTick();
    expect(host.querySelector('[aria-label="Итого"]')?.textContent).toContain('340,50 RUB');

    // Lookup forwarded through AfFormRenderer parent works and commits stable ref ID.
    host.querySelector<HTMLButtonElement>(`[data-af-grid-ref-open="${a2}:warehouse"]`)!.click();
    await Promise.resolve();
    await nextTick();
    host.querySelector<HTMLButtonElement>('[data-af-grid-lookup-option="wh_9"]')!.click();
    await Promise.resolve();
    await Promise.resolve();
    await nextTick();
    expect(sentRefs).toHaveLength(1);
    expect(sentRefs[0]!.value).toEqual({ ref: 'wh_9', label: 'Новосибирск' });
  } finally {
    app.unmount();
    height.mockRestore();
    host.remove();
  }
});
