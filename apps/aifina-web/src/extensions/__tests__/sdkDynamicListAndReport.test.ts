// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {describe, expect, it} from 'vitest';
import SdkDynamicList from '../SdkDynamicList.vue';
import SdkDynamicReport from '../SdkDynamicReport.vue';

describe('SdkDynamicList and SdkDynamicReport', () => {
  it('supports tree collapse, sorting, cursor loadMore, and search filtering in SdkDynamicList', async () => {
    const sorts: [string, 'asc' | 'desc'][] = [];
    const cursors: string[] = [];
    const searches: string[] = [];
    const el = document.createElement('div');
    document.body.appendChild(el);
    const app = createApp(SdkDynamicList, {
      objectKey: 'ext.vendor_group',
      title: 'Vendor Groups',
      treeMode: true,
      sortField: 'code',
      sortDir: 'asc',
      nextCursor: 'cur_page_2',
      columns: [{key: 'region', title: 'Region'}],
      rows: [
        {id: 'g1', code: 'G-1', title: 'Root Group', parentId: null, fields: {region: 'EU'}},
        {id: 'g2', code: 'G-2', title: 'Child Vendor', parentId: 'g1', fields: {region: 'EU'}},
      ],
      onSort: (field: string, dir: 'asc' | 'desc') => sorts.push([field, dir]),
      onLoadMore: (cursor: string) => cursors.push(cursor),
      onSearch: (q: string) => searches.push(q),
    });
    app.mount(el);
    await nextTick();
    expect(el.querySelectorAll('tbody tr').length).toBe(2);

    el.querySelector<HTMLButtonElement>('[data-role="tree-toggle"]')!.click();
    await nextTick();
    expect(el.querySelectorAll('tbody tr').length).toBe(1);

    el.querySelector<HTMLButtonElement>('[data-sort-col="code"]')!.click();
    expect(sorts).toEqual([['code', 'desc']]);

    el.querySelector<HTMLButtonElement>('[data-role="load-more"]')!.click();
    expect(cursors).toEqual(['cur_page_2']);

    const searchInput = el.querySelector<HTMLInputElement>('[data-role="list-search"]')!;
    searchInput.value = 'Root';
    searchInput.dispatchEvent(new Event('input', {bubbles: true}));
    await nextTick();
    expect(searches).toEqual(['Root']);

    app.unmount();
    el.remove();
  });

  it('emits drilldown URI and export formats in SdkDynamicReport', async () => {
    const clicks: string[] = [];
    const exports: string[] = [];
    const el = document.createElement('div');
    document.body.appendChild(el);
    const app = createApp(SdkDynamicReport, {
      reportKey: 'ext.claim_summary',
      title: 'Claim Summary',
      columns: ['vendor', 'amount'],
      rows: [{cells: {vendor: 'Acme', amount: '500.00'}, drilldownUri: 'aifina://doc/ext.claim/1'}],
      totals: {vendor: 'Total', amount: '500.00'},
      onDrilldown: (uri: string) => clicks.push(uri),
      onExportFormat: (fmt: 'xlsx' | 'pdf_a2u') => exports.push(fmt),
    });
    app.mount(el);
    await nextTick();
    el.querySelector<HTMLAnchorElement>('[data-drilldown]')!.click();
    el.querySelector<HTMLButtonElement>('[data-export="xlsx"]')!.click();
    el.querySelector<HTMLButtonElement>('[data-export="pdf_a2u"]')!.click();
    expect(clicks).toEqual(['aifina://doc/ext.claim/1']);
    expect(exports).toEqual(['xlsx', 'pdf_a2u']);
    app.unmount();
    el.remove();
  });
});
