// @vitest-environment happy-dom
import {act} from 'react';
import {expect, it, vi} from 'vitest';
import {DealInvoices} from './dealInvoices';
import {mount} from '../federation/FederatedAccountingSlot';
import {parsePrefixedUlid, type UiSchemaV2} from '../transport/apiClient';

it('refreshes sibling credentials and delivers confirmed invoice, settlement and accounting form data', async () => {
  Object.assign(globalThis,{IS_REACT_ACT_ENVIRONMENT:true});
  const deal = '01963a80-7c10-7000-8000-0000000000da';
  const id = 'doc_00000000000000000000000001';
  const money = {minor:'9007199254740993',currency:'RUB'};
  const zero = {...money,minor:'0'};
  const tokens:string[] = [];
  const oldDeal = deal.slice(0,-1) + 'b';
  let releaseOld!: (page: Response) => void;
  let status = '', count = 0;
  const token = async () => 'launch-' + ++count;
  const fetch = vi.fn(async (path:string, init:RequestInit) => {
    tokens.push(new Headers(init.headers).get('X-Sibling-Token') ?? '');
    if (path.includes(oldDeal)) return new Promise<Response>(resolve => { releaseOld = resolve; });
    if (path.endsWith('grid-window')) return Response.json({rows:[],pinnedFooterRows:[],queryEpoch:1,pinnedWatermark:'1',cursor:null});
    if (path.endsWith('form-preview')) {
      const op = JSON.parse(String(init.body)) as {clientOpId:string};
      return Response.json({ackClientOpId:op.clientOpId,patch:[{value:money}]});
    }
    if (init.method === 'POST') {
      expect(new Headers(init.headers).get('Idempotency-Key')).toBeTruthy();
      status='DRAFT';
      return Response.json({data:{invoiceId:id},meta:{cmdReceiptId:'cmd_00000000000000000000000001'}},{status:201});
    }
    return Response.json({data:{orgId:'org',dealUuid:deal,invoices:status ? [{invoiceId:id,number:'42',
      kind:'UPD_503',status,totalGross:money,vat:zero,paid:status==='PAID'?money:zero,vaulterRef:null}] : []},
      meta:{nextCursor:null}});
  });
  vi.stubGlobal('fetch', fetch);
  const el=document.createElement('aifina-deal-invoices') as DealInvoices;
  const slot=document.createElement('section');
  let cleanup: (() => void) | undefined;
  try {
    expect(el).toBeInstanceOf(DealInvoices);
    el.dealUuid=deal; el.currencyCode='RUB'; el.dealAmountMinor=9007199254740993n;
    el.getSiblingToken=token; el.confirmInvoice=async()=>({directionId:'dir',document:{header:{id}}});
    const created=vi.fn(), settled=vi.fn();
    const host=document.createElement('section');
    host.addEventListener('aifina:invoice-created',created); host.addEventListener('aifina:payment-settled',settled);
    document.body.append(slot); slot.append(host); host.append(el);
    await vi.waitFor(()=>expect(el.shadowRoot?.textContent).toContain('Счетов пока нет'));
    expect(fetch.mock.calls[0]?.[0]).toBe('/api/v1/seams/sibling/deals/' + deal + '/invoices');
    el.setAttribute('seam-base-path', '/custom/seam/');
    await vi.waitFor(()=>expect(fetch.mock.calls.at(-1)?.[0]).toBe('/custom/seam/deals/' + deal + '/invoices'));
    await vi.waitFor(()=>expect(el.shadowRoot!.querySelector('button')!.disabled).toBe(false));
    el.shadowRoot!.querySelector('button')!.click();
    await vi.waitFor(()=>expect(el.shadowRoot?.textContent).toContain('DRAFT'));
    expect(created).not.toHaveBeenCalled();
    status='POSTED'; await el.refresh();
    const event=created.mock.calls[0]?.[0] as CustomEvent<{totalGrossMinor:bigint}>;
    expect(event.detail.totalGrossMinor).toBe(9007199254740993n); expect(event.composed && event.bubbles).toBe(true);
    status='PAID'; await el.refresh(); await el.refresh();
    expect(settled).toHaveBeenCalledTimes(1);
    expect(settled.mock.calls[0]?.[0].detail.paidMinor).toBe(el.dealAmountMinor);
    el.dealUuid=oldDeal;
    await vi.waitFor(()=>expect(releaseOld).toBeTypeOf('function'));
    el.dealUuid=deal;
    await vi.waitFor(()=>expect(el.shadowRoot?.textContent).toContain('PAID'));
    releaseOld(Response.json({data:{orgId:'old',dealUuid:oldDeal,invoices:[]},meta:{nextCursor:null}}));
    await new Promise(resolve=>setTimeout(resolve,0));
    expect(el.shadowRoot?.textContent).toContain('PAID');
    const schema:UiSchemaV2={schemaVersion:'aifina.ui/v2',schemaId:'invoice',revisionId:parsePrefixedUlid(id),
      title:'Accounting',entityRef:'invoice',brandOklch:['a','b','c'],root:{id:'screen',component:'AfPage',
        title:'Server invoice form',children:[{id:'form',component:'AfForm',children:[{id:'gross',component:'AfField',fieldKind:'money'}]},
        {id:'ledger',component:'AfDataGrid',queryRef:'reports.card'}]}};
    const route='/app/accounting/invoices/42';
    await act(async()=>{cleanup=mount(slot,{schema,route,getSiblingToken:token});});
    expect(slot.querySelector('[data-route]')?.getAttribute('data-route')).toBe(route);
    expect(slot.textContent).toContain(schema.root.title);
    await act(async()=>{slot.querySelector('input')!.dispatchEvent(new KeyboardEvent('keydown',{key:'Enter',bubbles:true}));});
    expect(fetch.mock.calls.at(-1)?.[0]).toContain('/form-preview');
    const filters=slot.querySelector('form')!;
    await act(async()=>filters.dispatchEvent(new Event('submit',{bubbles:true,cancelable:true})));
    expect(fetch.mock.calls.at(-1)?.[0]).toContain('/grid-window');
    expect(tokens).toEqual(tokens.map((_,i)=>'launch-'+(i+1)));
  } finally {await act(async()=>cleanup?.()); slot.remove(); vi.unstubAllGlobals();}
});
