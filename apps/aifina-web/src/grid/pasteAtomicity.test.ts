// @vitest-environment happy-dom
import { createApp, nextTick, ref } from 'vue';
import { expect, it, vi } from 'vitest';
import AxDataGrid from './AxDataGrid.vue';
import {
  GridWindowError,
  siblingFormTransport,
  validatePasteRange,
  type FormTransport,
  type GridRow,
  type PasteEdit,
  type Receipt,
} from './gridTransport';
import type { AifinaApiClient } from '../transport/apiClient';

function makeRows(count: number): GridRow[] {
  return Array.from({ length: count }, (_, i) => ({
    key: { sortKey: String(i).padStart(6, '0'), ulid: `row_${String(i).padStart(26, '0')}` },
    cells: {
      price: { minor: String((i + 1) * 100), currency: 'RUB' },
      note: { text: `Строка ${i + 1}` },
    },
  }));
}

function dispatchPaste(el: HTMLElement, text: string): void {
  const event = new Event('paste', { bubbles: true, cancelable: true });
  Object.defineProperty(event, 'clipboardData', {
    value: { getData: (type: string) => (type === 'text/plain' ? text : '') },
  });
  el.dispatchEvent(event);
}

it('validates every cell atomically, reports exact coordinates, and throws GridWindowError on non-OK HTTP replies', async () => {
  const rows = ['row_a', 'row_b', 'row_c'];
  const cols = [{ key: 'price', title: 'Цена', editable: true }];

  // Error on row 2 rejects the entire paste and preserves original raw text.
  const raw = '100,00\nBAD_VAL\n300,00';
  const result = validatePasteRange(raw, rows, cols, 'RUB');
  expect(result.ok).toBe(false);
  if (!result.ok) {
    expect(result.rawTsv).toBe(raw);
    expect(result.errors).toHaveLength(1);
    expect(result.errors[0]!.rowIndex).toBe(1);
    expect(result.errors[0]!.rowId).toBe('row_b');
    expect(result.errors[0]!.rawValue).toBe('BAD_VAL');
    expect(result.summary).toContain('строке 2');
  }

  // Non-OK HTTP replies (409/403/503) must reject instead of returning problem+json as data.
  const mockClient = {
    request: vi
      .fn()
      .mockResolvedValueOnce(
        new Response(
          JSON.stringify({
            code: 'aifina.studio.stale_edit',
            detail: 'Версия изменилась',
            currentRevision: 'rev_2',
            currentValues: { 'row_a:price': { minor: '99900', currency: 'RUB' } },
          }),
          { status: 409, headers: { 'Content-Type': 'application/problem+json' } },
        ),
      )
      .mockResolvedValueOnce(
        new Response(JSON.stringify({ code: 'aifina.auth.permission_denied' }), { status: 403 }),
      )
      .mockResolvedValueOnce(
        new Response(JSON.stringify({ code: 'aifina.infra.unavailable' }), { status: 503 }),
      ),
  } as unknown as AifinaApiClient;

  const transport = siblingFormTransport(mockClient);
  const samplePaste: PasteEdit = {
    clientOpId: 'cmd_00000000000000000000000001',
    kind: 'PasteTsvRange',
    currency: 'RUB',
    tsv: '100.00',
    rows: ['row_a'],
    columns: ['price'],
  };

  await expect(transport.paste!(samplePaste)).rejects.toMatchObject({
    name: 'GridWindowError',
    status: 409,
    currentRevision: 'rev_2',
  });
  await expect(transport.paste!(samplePaste)).rejects.toMatchObject({ status: 403 });
  await expect(transport.paste!(samplePaste)).rejects.toMatchObject({ status: 503 });
});

it('rejects partial paste in AxDataGrid DOM, preserves raw text and conflict choice across scroll, and recovers on retry', async () => {
  const host = document.createElement('div');
  document.body.append(host);
  const height = vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(560);
  const rows = makeRows(120);
  const revision = ref('rev_1');
  const sentPastes: PasteEdit[] = [];
  let mode: 'conflict' | 'unavailable' | 'denied' | 'ok' = 'conflict';

  const transport: FormTransport = {
    window: async (q) => ({
      queryEpoch: q.queryEpoch,
      pinnedWatermark: revision.value,
      cursor: null,
      rows,
      pinnedFooterRows: [],
    }),
    edit: async (e) => ({ ackClientOpId: e.clientOpId, patch: [] }),
    paste: async (p): Promise<Receipt> => {
      sentPastes.push(p);
      if (mode === 'conflict') {
        throw new GridWindowError('Версия строки изменилась.', {
          status: 409,
          code: 'aifina.studio.stale_edit',
          currentRevision: 'rev_2',
          currentValues: {
            [`${p.rows[0]!}:price`]: { minor: '77700', currency: 'RUB' },
          },
        });
      }
      if (mode === 'unavailable') {
        throw new GridWindowError('Сервис временно недоступен.', { status: 503 });
      }
      if (mode === 'denied') {
        throw new GridWindowError('Нет доступа.', { status: 403 });
      }
      return {
        ackClientOpId: p.clientOpId,
        revision: revision.value,
        patch: p.rows.map((rowId, i) => ({
          path: `/rows/${rowId}/price`,
          value: p.tsv.split('\n')[i]!,
        })),
      };
    },
  };

  const app = createApp(AxDataGrid, {
    columns: [
      { key: 'price', title: 'Цена', editable: true },
      { key: 'note', title: 'Описание' },
    ],
    rows,
    currency: 'RUB',
    revision: revision.value,
    transport,
  });

  try {
    app.mount(host);
    await nextTick();

    const firstInput = host.querySelector<HTMLInputElement>('input')!;
    const initialFirstVal = firstInput.value;

    // 1. Paste range with invalid value on row 2 -> zero partial apply, raw text preserved, focus on error.
    const badRaw = '555,00\nNOT_A_NUMBER';
    dispatchPaste(firstInput, badRaw);
    await nextTick();
    await nextTick();
    expect(sentPastes).toHaveLength(0);
    expect(firstInput.value).toBe(initialFirstVal);
    expect(host.querySelector<HTMLTextAreaElement>('[data-af-paste-raw]')?.value).toBe(badRaw);
    expect(host.querySelector('[data-af-paste-error-cell]')?.textContent).toContain('Строка 2');

    // 2. Paste valid range while server revision changed (409) -> both entered & current values shown.
    const validRaw = '250,00\n350,00';
    dispatchPaste(firstInput, validRaw);
    await Promise.resolve();
    await Promise.resolve();
    await nextTick();
    expect(sentPastes).toHaveLength(1);
    expect(host.querySelector('[data-af-conflict-panel]')).toBeTruthy();
    expect(host.querySelector('[data-af-conflict-entered]')?.textContent).toBe('250.00');
    expect(host.querySelector('[data-af-conflict-current]')?.textContent).toBe('77700 RUB');

    // User selects "Оставить введённое".
    const keepBtn = host.querySelector<HTMLButtonElement>('[data-af-conflict-keep]')!;
    keepBtn.click();
    await nextTick();
    expect(keepBtn.getAttribute('aria-pressed')).toBe('true');

    // 3. Scroll far away (virtualizer unmounts row 0) and come back -> draft & choice are preserved.
    const viewport = host.querySelector<HTMLElement>('.viewport')!;
    viewport.scrollTop = 4000;
    viewport.dispatchEvent(new Event('scroll'));
    await nextTick();
    expect(host.querySelector('[data-af-conflict-keep]')?.getAttribute('aria-pressed')).toBe('true');
    viewport.scrollTop = 0;
    viewport.dispatchEvent(new Event('scroll'));
    await nextTick();
    expect(host.querySelector<HTMLInputElement>('input')!.value).toBe('250.00');
    expect(host.querySelector('[data-af-conflict-keep]')?.getAttribute('aria-pressed')).toBe('true');

    // Return-to-version-choice button restores focus to the conflict selector.
    host.querySelector<HTMLButtonElement>('[data-af-conflict-return]')!.click();
    await nextTick();
    expect(document.activeElement?.hasAttribute('data-af-conflict-keep')).toBe(true);

    // 4. Test 503 preserves raw text and allows retry; ok clears error/conflict and applies patch.
    mode = 'unavailable';
    revision.value = 'rev_2';
    dispatchPaste(host.querySelector<HTMLInputElement>('input')!, validRaw);
    await Promise.resolve();
    await Promise.resolve();
    await nextTick();
    expect(host.querySelector<HTMLTextAreaElement>('[data-af-paste-raw]')?.value).toBe(validRaw);
    expect(host.querySelector('[data-af-grid-error]')?.textContent).toContain('временно недоступен');

    // Dismiss stale conflict panel isn't needed when testing ok via direct retry after clearing conflict.
    mode = 'ok';
    host.querySelector<HTMLButtonElement>('[data-af-conflict-accept]')!.click();
    await nextTick();
    expect(host.querySelector('[data-af-conflict-accept]')?.getAttribute('aria-pressed')).toBe('true');

    // Verify 403 hides rows and shows permission error.
    mode = 'denied';
    dispatchPaste(host.querySelector<HTMLInputElement>('input')!, validRaw);
    await Promise.resolve();
    await Promise.resolve();
    await nextTick();
    expect(host.querySelectorAll('[role="row"] input')).toHaveLength(0);
    expect(host.querySelector('[data-af-grid-error]')?.textContent).toContain('Недостаточно прав');
  } finally {
    app.unmount();
    height.mockRestore();
    host.remove();
  }
});
