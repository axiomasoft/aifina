// @vitest-environment happy-dom
import { createApp, nextTick, ref } from 'vue';
import { expect, it, vi } from 'vitest';
import AfFormRenderer, { type FormErrorItem, type LookupOption, type LookupRequest } from './AfFormRenderer.vue';
import { parsePrefixedUlid, type UiSchemaV2 } from '../transport/apiClient';

type Deferred<T> = {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (reason: unknown) => void;
};

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function setInputValue(el: HTMLInputElement | HTMLSelectElement, value: string, event = 'input'): void {
  const proto = el instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
  Object.getOwnPropertyDescriptor(proto, 'value')!.set!.call(el, value);
  el.dispatchEvent(new Event(event, { bubbles: true }));
}

function buildZ11Schema(): UiSchemaV2 {
  const revisionId = parsePrefixedUlid('cst_00000000000000000000000011');
  return {
    schemaId: 'bank.statement.entry',
    schemaVersion: 'aifina.ui/v2',
    entityRef: 'doc',
    revisionId,
    title: 'Ввод выписки',
    brandOklch: ['0', '0', '0'],
    root: {
      component: 'AfPage',
      id: 'page',
      children: [
        {
          component: 'AfForm',
          id: 'header',
          title: 'Шапка',
          children: [
            { component: 'AfField', id: 'f_text', label: 'Комментарий', fieldKind: 'text', bind: '/comment' },
            { component: 'AfField', id: 'f_money', label: 'Сумма', fieldKind: 'money', bind: '/amount' },
            { component: 'AfField', id: 'f_date', label: 'Дата', fieldKind: 'date', bind: '/date' },
            { component: 'AfField', id: 'f_qty11', label: 'Количество', fieldKind: 'qty_scaled_11', bind: '/qty' },
            { component: 'AfField', id: 'f_qty_micro', label: 'Остаток', fieldKind: 'qty_micro', bind: '/stock' },
            { component: 'AfField', id: 'f_bool', label: 'Срочно', fieldKind: 'bool', bind: '/urgent' },
            {
              component: 'AfField',
              id: 'f_basis',
              label: 'Основание',
              fieldKind: 'enum',
              bind: '/basis',
              options: [
                { label: 'Договор А', value: 'basis_a' },
                { label: 'Договор Б', value: 'basis_b' },
              ],
            } as UiSchemaV2['root']['children'] extends readonly (infer C)[] | undefined ? C : never,
            {
              component: 'AfField',
              id: 'f_ref',
              label: 'Счёт расчётов',
              fieldKind: 'ref',
              bind: '/account',
              dependsOn: 'f_basis',
            } as UiSchemaV2['root']['children'] extends readonly (infer C)[] | undefined ? C : never,
            {
              component: 'AfField',
              id: 'f_ninth',
              label: 'Девятое поле',
              fieldKind: 'text',
              bind: '/extra',
            },
          ],
        },
        {
          component: 'AfTabs',
          id: 'tabs',
          children: [
            {
              component: 'AfSection',
              id: 'tab_main',
              title: 'Строки',
              children: [
                {
                  component: 'AfDataGrid',
                  id: 'grid',
                  columns: [{ key: 'price', title: 'Цена' }],
                },
              ],
            },
            {
              component: 'AfSection',
              id: 'tab_extra',
              title: 'Реквизиты',
              children: [
                { component: 'AfField', id: 'f_tab_note', label: 'Примечание вкладки', fieldKind: 'text' },
              ],
            },
          ],
        },
      ],
    },
  };
}

it('fences late lookup responses, resets missing dependent choice on basis change, and restores focus on cancel', async () => {
  const host = document.createElement('div');
  document.body.append(host);
  const height = vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(560);
  const changes: Array<[string, string | boolean]> = [];
  const calls: Array<{ req: LookupRequest; d: Deferred<readonly LookupOption[]> }> = [];

  const lookup = (req: LookupRequest) => {
    const d = deferred<readonly LookupOption[]>();
    calls.push({ req, d });
    return d.promise;
  };

  const app = createApp(AfFormRenderer, {
    schema: buildZ11Schema(),
    formSession: 'z11-session',
    lookup,
    bindings: {
      f_basis: { value: 'basis_a' },
      f_text: { value: 'Сохраняемый текст' },
      grid: { rows: [{ key: { sortKey: '1', ulid: 'row_01J' }, cells: { price: '100' } }] },
    },
    onChange: (field: string, value: string | boolean) => changes.push([field, value]),
  });

  try {
    app.mount(host);
    await nextTick();

    // All 8 fieldKind controls are rendered and reachable via keyboard.
    const kinds = [...host.querySelectorAll('[data-field-kind]')].map((el) => el.getAttribute('data-field-kind'));
    expect(kinds).toEqual([
      'text',
      'money',
      'date',
      'qty_scaled_11',
      'qty_micro',
      'bool',
      'enum',
      'ref',
      'text',
      'text',
    ]);
    // Unset bool distinguishes missing value.
    const checkbox = host.querySelector<HTMLInputElement>('[data-field-kind="bool"]')!;
    expect(checkbox.getAttribute('aria-checked')).toBe('mixed');
    expect(checkbox.getAttribute('data-unset')).toBe('true');

    // 9th header field is inside the collapsed disclosure.
    const details = host.querySelector<HTMLDetailsElement>('details[data-af-form-more]')!;
    expect(details.open).toBe(false);
    expect(details.querySelector('[data-af-field-id="f_ninth"]')).toBeTruthy();

    // Open ref lookup via F4 and verify focus moves to the searchbox.
    const refInput = host.querySelector<HTMLInputElement>('[data-field-kind="ref"]')!;
    refInput.focus();
    refInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'F4', bubbles: true, cancelable: true }));
    await nextTick();
    expect(calls.length).toBe(1);
    expect(calls[0]!.req.basisValue).toBe('basis_a');
    const search = host.querySelector<HTMLInputElement>('[data-af-lookup-search="f_ref"]')!;
    expect(document.activeElement).toBe(search);

    // Issue search #1 then search #2; search #2 resolves first, search #1 resolves late.
    setInputValue(search, 'старый');
    await nextTick();
    expect(calls.length).toBe(2);
    const firstReq = calls[1]!;

    setInputValue(search, 'новый');
    await nextTick();
    expect(calls.length).toBe(3);
    const secondReq = calls[2]!;
    expect(firstReq.req.signal.aborted).toBe(true);
    expect(secondReq.req.version).toBeGreaterThan(firstReq.req.version);

    secondReq.d.resolve([{ value: 'acc_new', label: 'Счёт Новый', basis: 'basis_a' }]);
    await Promise.resolve();
    await nextTick();
    expect(host.querySelector('[data-af-lookup-option="acc_new"]')).toBeTruthy();

    // Even ignoring AbortSignal, late response #1 must NOT overwrite options from #2.
    firstReq.d.resolve([{ value: 'acc_stale', label: 'Счёт Старый', basis: 'basis_a' }]);
    await Promise.resolve();
    await nextTick();
    expect(host.querySelector('[data-af-lookup-option="acc_stale"]')).toBeNull();
    expect(host.querySelector('[data-af-lookup-option="acc_new"]')).toBeTruthy();

    // Pick valid option and verify focus returns to the ref input.
    host.querySelector<HTMLButtonElement>('[data-af-lookup-option="acc_new"]')!.click();
    await nextTick();
    expect(refInput.value).toBe('acc_new');
    expect(document.activeElement).toBe(refInput);

    // Open via the button, trigger provider failure, retry, and cancel (preserving acc_new).
    host.querySelector<HTMLButtonElement>('[data-af-ref-open="f_ref"]')!.click();
    await nextTick();
    const openCall = calls.at(-1)!;
    openCall.d.reject(new Error('HTTP 503'));
    await Promise.resolve();
    await nextTick();
    expect(host.querySelector('[data-af-lookup-error]')?.textContent).toContain('Не удалось выполнить поиск');

    host.querySelector<HTMLButtonElement>('[data-af-lookup-retry]')!.click();
    await nextTick();
    calls.at(-1)!.d.resolve([{ value: 'acc_other', label: 'Другой', basis: 'basis_a' }]);
    await Promise.resolve();
    await nextTick();
    expect(host.querySelector('[data-af-lookup-option="acc_other"]')).toBeTruthy();

    // Cancel must NOT overwrite acc_new and must return focus to ref input.
    host.querySelector<HTMLButtonElement>('[data-af-lookup-cancel="f_ref"]')!.click();
    await nextTick();
    expect(host.querySelector('[data-af-lookup-dialog="f_ref"]')).toBeNull();
    expect(refInput.value).toBe('acc_new');
    expect(document.activeElement).toBe(refInput);

    // Change basis from basis_a to basis_b where acc_new does NOT exist -> reset dependent field with explanation, preserve comment!
    const basisSelect = host.querySelector<HTMLSelectElement>('[data-field-kind="enum"]')!;
    setInputValue(basisSelect, 'basis_b', 'change');
    await nextTick();
    const checkCall = calls.at(-1)!;
    expect(checkCall.req.basisValue).toBe('basis_b');
    checkCall.d.resolve([{ value: 'acc_b_only', label: 'Счёт Б', basis: 'basis_b' }]);
    await Promise.resolve();
    await nextTick();

    expect(refInput.value).toBe('');
    expect(host.querySelector('[data-af-reset-notice="f_ref"]')?.textContent).toContain('acc_new');
    expect(host.querySelector<HTMLInputElement>('[data-field-kind="text"]')!.value).toBe('Сохраняемый текст');
    expect(changes.some(([f, v]) => f === '/account' && v === '')).toBe(true);
  } finally {
    app.unmount();
    height.mockRestore();
    host.remove();
  }
});

it('preserves dependent value on basis-check network failure and jumps from error summary to collapsed fields, tabs, and grid rows', async () => {
  const host = document.createElement('div');
  document.body.append(host);
  const height = vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(560);
  const pending: Deferred<readonly LookupOption[]>[] = [];
  const lookup = () => {
    const d = deferred<readonly LookupOption[]>();
    pending.push(d);
    return d.promise;
  };
  const errors = ref<readonly FormErrorItem[]>([
    { fieldId: 'f_ninth', message: 'Заполните девятое поле' },
    { fieldId: 'f_tab_note', message: 'Ошибка во вкладке Реквизиты' },
    { fieldId: 'price', rowId: 'row_01J', message: 'Некорректная цена в строке' },
  ]);

  const app = createApp(AfFormRenderer, {
    schema: buildZ11Schema(),
    formSession: 'z11-errors',
    lookup,
    errors: errors.value,
    bindings: {
      f_basis: { value: 'basis_a' },
      f_ref: { value: 'acc_keep' },
      grid: { rows: [{ key: { sortKey: '1', ulid: 'row_01J' }, cells: { price: '100' } }] },
    },
  });

  try {
    app.mount(host);
    await nextTick();

    // Basis check network failure must preserve acc_keep and explain.
    const basisSelect = host.querySelector<HTMLSelectElement>('[data-field-kind="enum"]')!;
    setInputValue(basisSelect, 'basis_b', 'change');
    await nextTick();
    pending[0]!.reject(new Error('503'));
    await Promise.resolve();
    await Promise.resolve();
    await nextTick();
    expect(host.querySelector<HTMLInputElement>('[data-field-kind="ref"]')!.value).toBe('acc_keep');
    expect(host.querySelector('[data-af-reset-notice="f_ref"]')?.textContent).toContain('Значение сохранено');

    // Escape key inside lookup dialog cancels and restores focus to ref input.
    const refInput = host.querySelector<HTMLInputElement>('[data-field-kind="ref"]')!;
    refInput.focus();
    refInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'F4', bubbles: true, cancelable: true }));
    await nextTick();
    const search = host.querySelector<HTMLInputElement>('[data-af-lookup-search="f_ref"]')!;
    expect(document.activeElement).toBe(search);
    search.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    await nextTick();
    expect(host.querySelector('[data-af-lookup-dialog="f_ref"]')).toBeNull();
    expect(refInput.value).toBe('acc_keep');
    expect(document.activeElement).toBe(refInput);

    // Late response carrying old basis tag is rejected even if provider returned it for new basis.
    refInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'F4', bubbles: true, cancelable: true }));
    await nextTick();
    pending.at(-1)!.resolve([{ value: 'acc_wrong_basis', label: 'Чужое основание', basis: 'basis_a' }]);
    await Promise.resolve();
    await nextTick();
    expect(host.querySelector('[data-af-lookup-option="acc_wrong_basis"]')).toBeNull();
    expect(host.querySelector('[data-af-lookup-empty]')).toBeTruthy();
    host.querySelector<HTMLButtonElement>('[data-af-lookup-cancel="f_ref"]')!.click();
    await nextTick();

    // Error summary jump expands 9th header field disclosure and focuses input.
    const details = host.querySelector<HTMLDetailsElement>('details[data-af-form-more]')!;
    expect(details.open).toBe(false);
    host.querySelector<HTMLButtonElement>('[data-af-error-jump="f_ninth"]')!.click();
    await nextTick();
    await nextTick();
    expect(details.open).toBe(true);
    const ninthInput = host.querySelector<HTMLInputElement>('[data-af-field-id="f_ninth"] input')!;
    expect(ninthInput.getAttribute('aria-invalid')).toBe('true');
    expect(document.activeElement).toBe(ninthInput);

    // Error summary jump switches AfTabs to the tab containing the errored field and focuses it.
    host.querySelector<HTMLButtonElement>('[data-af-error-jump="f_tab_note"]')!.click();
    await nextTick();
    await nextTick();
    const tabs = host.querySelectorAll<HTMLButtonElement>('[role="tab"]');
    expect(tabs[1]!.getAttribute('aria-selected')).toBe('true');
    expect(document.activeElement).toBe(host.querySelector('[data-af-field-id="f_tab_note"] input'));

    // Error summary jump targets the exact grid row cell.
    host.querySelector<HTMLButtonElement>('[data-af-error-jump="row_01J:price"]')!.click();
    await nextTick();
    await nextTick();
    expect(document.activeElement?.getAttribute('data-ui-element-id')).toBe('row_01J:price');
  } finally {
    app.unmount();
    height.mockRestore();
    host.remove();
  }
});
