// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {describe, expect, it, vi} from 'vitest';
import SdkDynamicForm, {type DynamicFormSchema} from '../SdkDynamicForm.vue';

describe('SdkDynamicForm', () => {
  it('renders tabular section, reference lookup, extra slot field, and RFC 9457 field error', async () => {
    const schema: DynamicFormSchema = {
      schemaId: 'ext.claim.form',
      entityRef: 'ext.claim',
      title: 'Goods Claim',
      root: {
        id: 'page',
        component: 'AfPage',
        children: [
          {
            id: 'vendor',
            component: 'AfField',
            bind: '/vendor',
            fieldKind: 'reference',
            label: 'Vendor',
            required: true,
            referenceCatalog: 'ext.vendor',
          },
          {
            id: 'lines',
            component: 'AfTabularPart',
            bind: '/lines',
            title: 'Lines',
            columns: [{key: 'sku', title: 'SKU'}],
          },
        ],
      },
    };
    const lookupFn = vi.fn(async () => [{id: 'cat_1', code: 'V1', title: 'Acme'}]);
    const el = document.createElement('div');
    document.body.appendChild(el);
    const app = createApp(SdkDynamicForm, {
      objectKey: 'ext.claim',
      schema,
      initialFields: {vendor: '', delivery_zone: 'NORTH'},
      initialLines: [{sku: 'SKU-1'}],
      fieldErrors: [{field: 'vendor', message: 'Vendor is required'}],
      lookupFn,
      extraSlotNodes: [{id: 'ext_zone', bind: '/delivery_zone', label: 'Delivery Zone'}],
    });
    app.mount(el);
    await nextTick();

    expect(el.textContent).toContain('Goods Claim');
    expect(el.querySelector('[data-slot="doc.common.extra_attributes"]')?.textContent).toContain('Delivery Zone');
    expect(el.querySelector('[role="alert"]')?.textContent).toContain('Vendor is required');

    const lookupInput = el.querySelector<HTMLInputElement>('[data-lookup-catalog="ext.vendor"]');
    expect(lookupInput).not.toBeNull();
    lookupInput!.value = 'ac';
    lookupInput!.dispatchEvent(new Event('input'));
    await nextTick();
    await nextTick();
    expect(lookupFn).toHaveBeenCalledWith('ext.vendor', 'ac');

    const addBtn = el.querySelector<HTMLButtonElement>('[data-action="add-row"]');
    addBtn!.click();
    await nextTick();
    expect(el.querySelectorAll('tbody tr').length).toBe(2);

    app.unmount();
    el.remove();
  });
});
