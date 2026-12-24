// @vitest-environment happy-dom
import { createApp, h, nextTick, ref } from 'vue';
import { expect, it, vi } from 'vitest';
import AxDataGrid from './AxDataGrid.vue';
import AfFormRenderer from '../ui-schema/AfFormRenderer.vue';
import { parsePrefixedUlid } from '../transport/apiClient';
import {
  clearSharedEditorStore,
  GridEditorStore,
  GridWindowError,
  GridWindows,
  sortGridRows,
  type Edit,
  type Filters,
  type FormTransport,
  type GridRow,
  type Receipt,
  type WindowInput,
  type WindowPage,
} from './gridTransport';

function setInputValue(el: HTMLInputElement, value: string): void {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(el, value);
  el.dispatchEvent(new Event('input', { bubbles: true }));
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (err: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

async function flushMicrotasks(turns = 6): Promise<void> {
  for (let i = 0; i < turns; i++) {
    await Promise.resolve();
  }
  await nextTick();
}

const docAFilters: Filters = {
  accountId: 'acc_01J0000000000000000000000A',
  bookCode: 'MGMT',
  currency: 'RUB',
  period: { start: '2026-03-01', end: '2026-03-31' },
};

const docBFilters: Filters = {
  accountId: 'acc_01J0000000000000000000000B',
  bookCode: 'MGMT',
  currency: 'RUB',
  period: { start: '2026-03-01', end: '2026-03-31' },
};

const cols = [
  { key: 'amount', title: 'Сумма', editable: true, required: true, fieldKind: 'money' as const },
  { key: 'label', title: 'Описание' },
];

const rowA1 = 'row_01J000000000000000000000A1';
const rowA2 = 'row_01J000000000000000000000A2';
const rowB1 = 'row_01J000000000000000000000B1';
const rowB2 = 'row_01J000000000000000000000B2';

function makeRow(ulid: string, sortSeq: string, watermark: string, minor: string, label: string): GridRow {
  return {
    key: { sortKey: `${watermark}/${sortSeq}`, ulid },
    cells: { amount: { minor, currency: 'RUB' }, label: { text: label } },
  };
}

function makeWindowPage(
  queryEpoch: number,
  watermark: string,
  rows: GridRow[],
  cursor: WindowPage['cursor'] = null,
): WindowPage {
  return { queryEpoch, pinnedWatermark: watermark, rows, pinnedFooterRows: [], cursor };
}

it('sends strictly Rust-compatible WindowRequest/GridFilters keys and sorts BigInt amounts with empties last', async () => {
  const captured: Record<string, unknown>[] = [];
  // Include an extra runtime property resembling orgId; GridWindows must strip it before sending.
  const dirtyFilters = { ...docAFilters, orgId: 'org_01JLEAK' } as unknown as Filters;

  const transport: FormTransport = {
    window: async (q: WindowInput) => {
      captured.push(q as unknown as Record<string, unknown>);
      return makeWindowPage(q.queryEpoch, '7', [
        makeRow(rowA1, '00000001', '7', '10000', 'Первая'),
        makeRow(rowA2, '00000002', '7', '24000', 'Вторая'),
      ]);
    },
    edit: async () => {
      throw new Error('unexpected edit');
    },
  };

  const gw = new GridWindows(transport, dirtyFilters, 3);
  await gw.page(0);

  expect(captured).toHaveLength(1);
  expect(Object.keys(captured[0]!).sort()).toEqual([
    'cursor',
    'filters',
    'limit',
    'pinnedWatermark',
    'queryEpoch',
  ]);
  const wireFilters = captured[0]!.filters as Record<string, unknown>;
  expect(Object.keys(wireFilters).sort()).toEqual(['accountId', 'bookCode', 'currency', 'period']);
  expect(wireFilters).not.toHaveProperty('orgId');

  // Sort contract: BigInt precision beyond 2^53, empty values always last, tie-break by ULID ascending.
  const unsorted: GridRow[] = [
    { key: { sortKey: '1', ulid: 'row_04' }, cells: { amount: null } },
    { key: { sortKey: '2', ulid: 'row_02' }, cells: { amount: { minor: '9007199254740993', currency: 'RUB' } } },
    { key: { sortKey: '3', ulid: 'row_01' }, cells: { amount: { minor: '9007199254740993', currency: 'RUB' } } },
    { key: { sortKey: '4', ulid: 'row_03' }, cells: { amount: { minor: '9007199254740992', currency: 'RUB' } } },
  ];
  expect(sortGridRows(unsorted, 'amount', 'asc').map((r) => r.key.ulid)).toEqual([
    'row_03',
    'row_01',
    'row_02',
    'row_04',
  ]);
  expect(sortGridRows(unsorted, 'amount', 'desc').map((r) => r.key.ulid)).toEqual([
    'row_01',
    'row_02',
    'row_03',
    'row_04',
  ]);
});

it('discards stale prefetch, enforces LRU<=3, and separates search_exhausted from true deleted', async () => {
  const totalWindows = 19;
  const targetRowId = 'row_01J00000000000000000000018';
  const delayedPrefetch = deferred<WindowPage>();
  let mode: 'normal' | 'snapshot422' | 'deny403' = 'normal';

  const makePageRows = (w: number): GridRow[] =>
    Array.from({ length: 80 }, (_, idx) => {
      const id =
        w === 18 && idx === 5
          ? targetRowId
          : `row_${String(w * 80 + idx).padStart(26, '0')}`;
      return makeRow(id, String(w * 80 + idx).padStart(8, '0'), '7', '100', `w${w}-${idx}`);
    });

  const transport: FormTransport = {
    window: async (q) => {
      if (mode === 'snapshot422') {
        throw new GridWindowError('snapshot changed', {
          status: 422,
          code: 'aifina.studio.invalid_session',
        });
      }
      if (mode === 'deny403') {
        throw new GridWindowError('permission denied', { status: 403 });
      }
      const startW = q.cursor ? Number(q.cursor.sortKey.split('/')[1]) / 80 : 0;
      const w = Math.floor(startW);
      if (w === 1 && q.queryEpoch === 99) return delayedPrefetch.promise;
      const nextCursor =
        w + 1 < totalWindows
          ? { sortKey: `7/${String((w + 1) * 80).padStart(8, '0')}`, ulid: `cur_${w}` }
          : null;
      return makeWindowPage(q.queryEpoch, '7', makePageRows(w), nextCursor);
    },
    edit: async () => {
      throw new Error('unused');
    },
  };

  // Prefetch cancellation test: late prefetch after cancelPending must not cache or corrupt pin.
  const pf = new GridWindows(transport, docAFilters, 99);
  await pf.page(0);
  const pfPromise = pf.prefetch(1);
  pf.cancelPending();
  delayedPrefetch.resolve(makeWindowPage(99, '999', [makeRow('stale', '1', '999', '1', 'STALE')]));
  expect(await pfPromise).toBeNull();
  expect(pf.snapshotWatermark).toBe('7');
  expect(pf.residentWindows).toBe(1);

  // Locate past 16-window budget -> search_exhausted (NOT deleted!), then resume finds targetRowId!
  const gw = new GridWindows(transport, docAFilters, 1);
  await gw.page(0);
  const firstPass = await gw.locateRowByKey(targetRowId, { expectedRevision: '7', maxWindows: 16 });
  expect(firstPass.status).toBe('search_exhausted');
  if (firstPass.status === 'search_exhausted') {
    expect(firstPass.scannedWindows).toBe(16);
    const resumed = await gw.locateRowByKey(targetRowId, {
      expectedRevision: '7',
      resumeFromWindow: firstPass.scannedWindows,
      maxWindows: 16,
    });
    expect(resumed.status).toBe('found');
    if (resumed.status === 'found') {
      expect(resumed.windowIndex).toBe(18);
      expect(resumed.rowIndex).toBe(5);
    }
  }
  expect(gw.residentWindows).toBeLessThanOrEqual(3);

  // Missing row at end of dataset -> truly deleted.
  const missing = await gw.locateRowByKey('row_DOES_NOT_EXIST', { maxWindows: 25 });
  expect(missing.status).toBe('deleted');

  // Typed 422 snapshot changed and 403 errors map accurately.
  const gw422 = new GridWindows(transport, docAFilters, 2);
  mode = 'snapshot422';
  expect((await gw422.locateRowByKey(targetRowId)).status).toBe('snapshot_expired');
  mode = 'deny403';
  expect((await gw422.locateRowByKey(targetRowId)).status).toBe('access_denied');
});

it('O14: preserves draft across sort reorder, shows version conflict without auto-write, handles deletion without touching neighbor, and reads two documents independently', async () => {
  const height = vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(560);
  const hostA = document.createElement('div');
  const hostB = document.createElement('div');
  document.body.append(hostA, hostB);

  const editCallsA: Edit[] = [];
  const editCallsB: Edit[] = [];
  let revA = '7';
  let rowsA: GridRow[] = [
    makeRow(rowA1, '00000001', '7', '10000', 'Сосед A1'),
    makeRow(rowA2, '00000002', '7', '24000', 'Цель A2'),
  ];
  const rowsB: GridRow[] = [
    makeRow(rowB1, '00000001', '3', '700', 'Документ B1'),
    makeRow(rowB2, '00000002', '3', '800', 'Документ B2'),
  ];

  const transportA: FormTransport = {
    window: async (q) => makeWindowPage(q.queryEpoch, revA, rowsA),
    edit: async (e) => {
      editCallsA.push(e);
      return { ackClientOpId: e.clientOpId, patch: [] };
    },
  };
  const transportB: FormTransport = {
    window: async (q) => makeWindowPage(q.queryEpoch, '3', rowsB),
    edit: async (e) => {
      editCallsB.push(e);
      return { ackClientOpId: e.clientOpId, patch: [] };
    },
  };

  const epochA = ref(1);
  const appA = createApp(() =>
    h(AxDataGrid, {
      columns: cols,
      filters: docAFilters,
      epoch: epochA.value,
      currency: 'RUB',
      documentId: 'doc_A',
      instanceId: 'tab_A',
      transport: transportA,
    }),
  );
  const appB = createApp(() =>
    h(AxDataGrid, {
      columns: cols,
      filters: docBFilters,
      epoch: 1,
      currency: 'RUB',
      documentId: 'doc_B',
      instanceId: 'tab_B',
      transport: transportB,
    }),
  );

  try {
    appA.mount(hostA);
    appB.mount(hostB);
    await flushMicrotasks();

    // Begin editing rowA2 (240,00 -> 240,50) WITHOUT submitting yet.
    const a2Input = hostA.querySelector<HTMLInputElement>(`[data-ui-element-id="${rowA2}:amount"] input`)!;
    a2Input.focus();
    setInputValue(a2Input, '240,50');
    await nextTick();

    // Toggle sort direction (asc -> desc): rowA2 moves from index 1 to index 0, draft stays bound to rowA2!
    hostA.querySelector<HTMLButtonElement>('[data-af-grid-sort-toggle]')!.click();
    await flushMicrotasks();
    const movedA2 = hostA.querySelector<HTMLInputElement>(`[data-ui-element-id="${rowA2}:amount"] input`)!;
    expect(movedA2.value).toBe('240,50');
    expect(hostA.querySelector<HTMLInputElement>(`[data-ui-element-id="${rowA1}:amount"] input`)!.value).toBe('100,00');

    // Device 2 updates rowA2 amount to 260,00 RUB at revision 8.
    revA = '8';
    rowsA = [
      makeRow(rowA1, '00000001', '8', '10000', 'Сосед A1'),
      makeRow(rowA2, '00000002', '8', '26000', 'Цель A2'),
    ];
    epochA.value++;
    await flushMicrotasks();

    // Both versions visible, NO automatic write.
    expect(editCallsA).toHaveLength(0);
    expect(hostA.querySelector('[data-af-conflict-panel]')).toBeTruthy();
    expect(hostA.querySelector('[data-af-conflict-entered]')?.textContent).toBe('240,50');
    expect(hostA.querySelector('[data-af-conflict-current]')?.textContent).toContain('260,00 RUB');
    expect(hostA.querySelector('[data-af-conflict-recalc]')).toBeTruthy();

    // Device 2 deletes rowA2 at revision 9 -> comparison shown, NO recalc button, neighbor rowA1 untouched!
    revA = '9';
    rowsA = [makeRow(rowA1, '00000001', '9', '10000', 'Сосед A1')];
    epochA.value++;
    await flushMicrotasks();

    expect(editCallsA).toHaveLength(0);
    expect(hostA.querySelector('[data-af-row-status-panel]')?.getAttribute('data-reason')).toBe('deleted');
    expect(hostA.querySelector('[data-af-conflict-current]')?.textContent).toBe('удалена');
    expect(hostA.querySelector('[data-af-conflict-recalc]')).toBeNull();
    expect(hostA.querySelector<HTMLInputElement>(`[data-ui-element-id="${rowA1}:amount"] input`)!.value).toBe('100,00');

    // Document B stayed completely isolated with its own row keys and amounts.
    expect(editCallsB).toHaveLength(0);
    expect(hostB.querySelector<HTMLInputElement>(`[data-ui-element-id="${rowB1}:amount"] input`)!.value).toBe('7,00');
    expect(hostB.querySelector<HTMLInputElement>(`[data-ui-element-id="${rowB2}:amount"] input`)!.value).toBe('8,00');
    expect(hostB.textContent).not.toContain('240,50');
  } finally {
    appA.unmount();
    appB.unmount();
    clearSharedEditorStore('doc_A::tab_A');
    clearSharedEditorStore('doc_B::tab_B');
    height.mockRestore();
    hostA.remove();
    hostB.remove();
  }
});

it('O18: ignores stale group reply, shows hidden_by_filter, recovers from real 422 snapshot drift, guards double-click & late ack on recalc', async () => {
  const height = vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(560);
  const host = document.createElement('div');
  document.body.append(host);

  const staleReply = deferred<WindowPage>();
  const slowRecalcReply = deferred<Receipt>();
  const editCalls: Edit[] = [];
  const filtersRef = ref<Filters>({ ...docAFilters });
  const epochRef = ref(1);
  let windowMode: 'initial' | 'stale_then_filtered' | 'expire422' | 'rev8' = 'initial';

  const transport: FormTransport = {
    window: async (q) => {
      if (windowMode === 'expire422') {
        windowMode = 'rev8';
        throw new GridWindowError('snapshot changed', {
          status: 422,
          code: 'aifina.studio.invalid_session',
        });
      }
      if (windowMode === 'stale_then_filtered') {
        if (q.filters.period.end === '2026-03-31' && q.queryEpoch === 1) {
          return staleReply.promise;
        }
        return makeWindowPage(q.queryEpoch, '7', [
          makeRow(rowA1, '00000001', '7', '10000', 'Видимая A1'),
        ]);
      }
      if (windowMode === 'rev8') {
        return makeWindowPage(q.queryEpoch, '8', [
          makeRow(rowA1, '00000001', '8', '10000', 'Видимая A1'),
          makeRow(rowA2, '00000002', '8', '26000', 'Обновлённая A2'),
        ]);
      }
      return makeWindowPage(q.queryEpoch, '7', [
        makeRow(rowA1, '00000001', '7', '10000', 'Видимая A1'),
        makeRow(rowA2, '00000002', '7', '24000', 'Исходная A2'),
      ]);
    },
    edit: async (e) => {
      editCalls.push(e);
      if (editCalls.length === 1) return slowRecalcReply.promise;
      return {
        ackClientOpId: e.clientOpId,
        patch: [{ path: `/rows/${e.rowId}/${e.field}`, value: e.value }],
      };
    },
  };

  const app = createApp(() =>
    h(AxDataGrid, {
      columns: cols,
      filters: filtersRef.value,
      epoch: epochRef.value,
      currency: 'RUB',
      documentId: 'doc_O18',
      instanceId: 'tab_O18',
      transport,
    }),
  );

  try {
    app.mount(host);
    await flushMicrotasks();

    const a2Input = host.querySelector<HTMLInputElement>(`[data-ui-element-id="${rowA2}:amount"] input`)!;
    a2Input.focus();
    setInputValue(a2Input, '240,50');
    await nextTick();

    // Narrow period filter so rowA2 is hidden; resolve stale group reply AFTER filter changed.
    windowMode = 'stale_then_filtered';
    filtersRef.value = {
      ...docAFilters,
      period: { start: '2026-03-01', end: '2026-03-10' },
    };
    await flushMicrotasks();
    staleReply.resolve(
      makeWindowPage(1, '7', [makeRow('stale_row', '99', '7', '99900', 'STALE_GROUP')]),
    );
    await flushMicrotasks();

    // Late reply from old group must NOT replace current display.
    expect(host.textContent).not.toContain('STALE_GROUP');
    expect(host.querySelector('[data-af-row-status-panel]')?.getAttribute('data-reason')).toBe('hidden_by_filter');
    expect(host.querySelector('[data-af-status-draft]')?.textContent).toBe('240,50');

    // Click "Снять фильтр" -> restores original rows and draft 240,50!
    windowMode = 'initial';
    host.querySelector<HTMLButtonElement>('[data-af-clear-filter]')!.click();
    await flushMicrotasks();
    expect(host.querySelector('[data-af-row-status-panel]')).toBeNull();
    expect(host.querySelector<HTMLInputElement>(`[data-ui-element-id="${rowA2}:amount"] input`)!.value).toBe('240,50');

    // Real Rust 422 snapshot changed -> snapshot_expired with draft preserved.
    windowMode = 'expire422';
    epochRef.value++;
    await flushMicrotasks();
    expect(host.querySelector('[data-af-row-status-panel]')?.getAttribute('data-reason')).toBe('snapshot_expired');
    expect(host.querySelector('[data-af-status-draft]')?.textContent).toBe('240,50');

    // Click "Обновить снимок" -> re-reads on new epoch (rev 8), shows comparison without auto-writing!
    host.querySelector<HTMLButtonElement>('[data-af-refresh-snapshot]')!.click();
    await flushMicrotasks();
    expect(editCalls).toHaveLength(0);
    expect(host.querySelector('[data-af-conflict-panel]')).toBeTruthy();
    expect(host.querySelector('[data-af-conflict-entered]')?.textContent).toBe('240,50');
    expect(host.querySelector('[data-af-conflict-current]')?.textContent).toContain('260,00 RUB');

    // Double-clicking "Пересчитать с вводом" emits EXACTLY 1 request with expectedRevision='8'.
    const recalcBtn = host.querySelector<HTMLButtonElement>('[data-af-conflict-recalc]')!;
    recalcBtn.click();
    recalcBtn.click();
    await nextTick();
    expect(editCalls).toHaveLength(1);
    expect(editCalls[0]!.expectedRevision).toBe('8');
    expect(editCalls[0]!.pinnedWatermark).toBe('8');

    // User types newer input BEFORE late ack arrives -> late ack MUST NOT wipe newer draft!
    const refreshedInput = host.querySelector<HTMLInputElement>(`[data-ui-element-id="${rowA2}:amount"] input`)!;
    setInputValue(refreshedInput, '245,00');
    await nextTick();
    slowRecalcReply.resolve({
      ackClientOpId: editCalls[0]!.clientOpId,
      patch: [{ path: `/rows/${rowA2}/amount`, value: { minor: '24050', currency: 'RUB' } }],
    });
    await flushMicrotasks();
    expect(host.querySelector<HTMLInputElement>(`[data-ui-element-id="${rowA2}:amount"] input`)!.value).toBe('245,00');
  } finally {
    app.unmount();
    clearSharedEditorStore('doc_O18::tab_O18');
    height.mockRestore();
    host.remove();
  }
});

it('survives remount with same clientOpId on 503, wipes all data on 403, isolates scope switches, and restores baseline in AfFormRenderer', async () => {
  const height = vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(560);
  const store = new GridEditorStore();
  const editCalls: Edit[] = [];
  let editMode: 'fail503' | 'ok' | 'deny403' = 'fail503';
  const revRef = ref('8');
  const filtersRef = ref<Filters>({ ...docAFilters });

  const transport: FormTransport = {
    window: async (q) => {
      if (q.filters.accountId === docBFilters.accountId) {
        return makeWindowPage(q.queryEpoch, '3', [makeRow(rowB1, '00000001', '3', '700', 'B1')]);
      }
      return makeWindowPage(q.queryEpoch, revRef.value, [
        makeRow(rowA2, '00000002', revRef.value, revRef.value === '8' ? '26000' : '24000', 'A2'),
      ]);
    },
    edit: async (e) => {
      editCalls.push(e);
      if (editMode === 'fail503') throw new GridWindowError('unavailable', { status: 503 });
      if (editMode === 'deny403') throw new GridWindowError('denied', { status: 403 });
      return {
        ackClientOpId: e.clientOpId,
        patch: [{ path: `/rows/${e.rowId}/${e.field}`, value: e.value }],
      };
    },
  };

  // 1. Mount, edit, trigger 503 -> pending clientOpId saved in external editorStore.
  const host1 = document.createElement('div');
  document.body.append(host1);
  const app1 = createApp(() =>
    h(AxDataGrid, {
      columns: cols,
      filters: filtersRef.value,
      epoch: 1,
      currency: 'RUB',
      documentId: 'doc_R',
      instanceId: 'tab_R',
      editorStore: store,
      transport,
    }),
  );
  app1.mount(host1);
  await flushMicrotasks();

  const input1 = host1.querySelector<HTMLInputElement>(`[data-ui-element-id="${rowA2}:amount"] input`)!;
  input1.focus();
  setInputValue(input1, '240,50');
  input1.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', bubbles: true }));
  await flushMicrotasks();
  expect(editCalls).toHaveLength(1);
  const firstOpId = editCalls[0]!.clientOpId;
  app1.unmount();
  host1.remove();

  // 2. Remount (return check) -> draft and same clientOpId survive!
  const host2 = document.createElement('div');
  document.body.append(host2);
  editMode = 'ok';
  const app2 = createApp(() =>
    h(AxDataGrid, {
      columns: cols,
      filters: filtersRef.value,
      epoch: 1,
      currency: 'RUB',
      documentId: 'doc_R',
      instanceId: 'tab_R',
      editorStore: store,
      transport,
    }),
  );
  app2.mount(host2);
  await flushMicrotasks();

  const input2 = host2.querySelector<HTMLInputElement>(`[data-ui-element-id="${rowA2}:amount"] input`)!;
  expect(input2.value).toBe('240,50');
  input2.focus();
  input2.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', bubbles: true }));
  await flushMicrotasks();
  expect(editCalls).toHaveLength(2);
  expect(editCalls[1]!.clientOpId).toBe(firstOpId);
  expect(host2.querySelector<HTMLInputElement>(`[data-ui-element-id="${rowA2}:amount"] input`)!.value).toBe('240,50');

  // 3. 403 wipes rows, drafts, conflicts, and blocks actions.
  editMode = 'deny403';
  const input2After = host2.querySelector<HTMLInputElement>(`[data-ui-element-id="${rowA2}:amount"] input`)!;
  setInputValue(input2After, '999,00');
  input2After.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', bubbles: true }));
  await flushMicrotasks();
  expect(host2.querySelectorAll('[role="row"] input')).toHaveLength(0);
  expect(host2.querySelector('[data-af-grid-error]')?.textContent).toContain('Недостаточно прав');
  expect(host2.querySelector<HTMLButtonElement>('[data-af-grid-sort-toggle]')?.disabled).toBe(true);

  // 4. Switching account scope isolates cleanly (no leaked 999,00 or A2 data).
  filtersRef.value = { ...docBFilters };
  await flushMicrotasks();
  expect(host2.querySelector<HTMLInputElement>(`[data-ui-element-id="${rowB1}:amount"] input`)!.value).toBe('7,00');
  expect(host2.textContent).not.toContain('999,00');
  app2.unmount();
  host2.remove();

  // 5. AfFormRenderer without initial filters keeps AxDataGrid mounted across Apply filters
  // and restores the first applied period in BOTH the grid and form inputs when clearing the filter.
  const hostForm = document.createElement('div');
  document.body.append(hostForm);
  const schema = {
    schemaVersion: 'aifina.ui/v2' as const,
    schemaId: 'ledger.manual_memo',
    revisionId: parsePrefixedUlid('cst_01J9Z8K4M2N6P8Q0R2S4T6V8W0'),
    entityRef: 'ledger.manual_memo',
    title: 'Карточка счёта',
    brandOklch: ['0.62', '0.14', '245'] as [string, string, string],
    root: {
      id: 'page',
      component: 'AfPage' as const,
      title: 'Карточка счёта',
      children: [
        {
          id: 'card',
          component: 'AfDataGrid' as const,
          label: 'Движения',
          queryRef: 'reports.card',
          columns: cols,
        },
      ],
    },
  };
  const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async (_url, init) => {
    const reqBody = JSON.parse(String(init?.body ?? '{}')) as WindowInput;
    const isNarrow = reqBody.filters.period.end === '2026-03-10';
    const respRows = isNarrow
      ? [makeRow(rowA1, '00000001', '7', '10000', 'Видимая A1')]
      : [
          makeRow(rowA1, '00000001', '7', '10000', 'Видимая A1'),
          makeRow(rowA2, '00000002', '7', '24000', 'Цель A2'),
        ];
    return new Response(JSON.stringify(makeWindowPage(reqBody.queryEpoch, '7', respRows)), {
      status: 200,
      headers: { 'Content-Type': 'application/json' },
    });
  });
  const appForm = createApp(() => h(AfFormRenderer, { schema, formSession: 'fs_1', bindings: {} }));
  try {
    appForm.mount(hostForm);
    await nextTick();
    const form = hostForm.querySelector('form')!;
    const setField = (name: string, val: string) => {
      form.querySelector<HTMLInputElement>(`input[name="${name}"]`)!.value = val;
    };
    setField('accountId', docAFilters.accountId);
    setField('bookCode', docAFilters.bookCode);
    setField('currency', docAFilters.currency);
    setField('start', '2026-03-01');
    setField('end', '2026-03-31');
    form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
    await flushMicrotasks();
    const gridElFirst = hostForm.querySelector('[role="grid"]');
    expect(gridElFirst).toBeTruthy();

    // Begin editing rowA2 through real AfFormRenderer + AxDataGrid mount.
    const formA2 = hostForm.querySelector<HTMLInputElement>(`[data-ui-element-id="${rowA2}:amount"] input`)!;
    formA2.focus();
    setInputValue(formA2, '240,50');
    await nextTick();

    // Narrow period via Apply filters -> same grid instance survives, shows hidden_by_filter.
    setField('end', '2026-03-10');
    form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
    await vi.waitFor(() => {
      expect(hostForm.querySelector('[data-af-row-status-panel]')?.getAttribute('data-reason')).toBe('hidden_by_filter');
    });
    expect(hostForm.querySelector('[role="grid"]')).toBe(gridElFirst);
    expect(hostForm.querySelector('[data-af-status-draft]')?.textContent).toBe('240,50');

    // Click "Снять фильтр" -> restores original period in BOTH grid and form <input name="end">.
    hostForm.querySelector<HTMLButtonElement>('[data-af-clear-filter]')!.click();
    await vi.waitFor(() => {
      expect(hostForm.querySelector('[data-af-row-status-panel]')).toBeNull();
      expect(hostForm.querySelector<HTMLInputElement>(`[data-ui-element-id="${rowA2}:amount"] input`)?.value).toBe('240,50');
    });
    expect(form.querySelector<HTMLInputElement>('input[name="end"]')!.value).toBe('2026-03-31');
  } finally {
    appForm.unmount();
    fetchSpy.mockRestore();
    hostForm.remove();
    height.mockRestore();
  }
});
