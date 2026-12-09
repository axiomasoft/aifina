// @vitest-environment happy-dom
import {act} from 'react';
import {createRoot} from 'react-dom/client';
import {expect, it} from 'vitest';
import {App} from '../../App';
import {type Filters,type FormTransport,type WindowPage} from '../../grid/gridTransport';

it('mounts the account card, fences filter replies and keeps focus through a draft acknowledgement',async ()=>{
  Object.assign(globalThis,{IS_REACT_ACT_ENVIRONMENT:true});
  const host=document.createElement('div'); document.body.append(host);
  const root=createRoot(host);
  const filters:Filters={accountId:'acc_01J00000000000000000000051',currency:'EUR',bookCode:'MGMT',period:{start:'2026-03-01',end:'2026-03-31'}};
  const page=(epoch:number,total:string):WindowPage=>({queryEpoch:epoch,pinnedWatermark:'81',cursor:null,
    rows:[{key:{sortKey:'1',ulid:'jln_01J00000000000000000000051'},cells:{debit:{minor:'17',currency:'EUR'}}}],
    pinnedFooterRows:[{debit:{minor:total,currency:'EUR'}}]});
  let finish!: (page:WindowPage)=>void;
  const old=new Promise<WindowPage>(resolve=>{finish=resolve;});
  let applied='';
  const transport:FormTransport={window:async q=>q.queryEpoch===0?old:page(q.queryEpoch,'9007199254740993'),
    edit:async e=>{applied=e.value.minor;return {ackClientOpId:e.clientOpId,patch:[{value:{minor:e.value.minor,currency:e.value.currency}}]};}};
  try {
    await act(async()=>root.render(<App transport={transport} initialFilters={filters}/>));
    await act(async()=>{host.querySelector('form')!.dispatchEvent(new Event('submit',{bubbles:true,cancelable:true}));});
    await act(async()=>finish(page(0,'99')));
    expect(host.querySelector('[aria-label="Account totals"]')?.textContent).toBe('9007199254740993 EUR');
    const amount=host.querySelector('input')!; amount.focus();
    await act(async()=>{
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value')!.set!.call(amount,'47');
      amount.dispatchEvent(new Event('input',{bubbles:true}));
    });
    amount.setSelectionRange(1,1);
    await act(async()=>{amount.dispatchEvent(new KeyboardEvent('keydown',{key:'Enter',bubbles:true}));});
    expect(applied).toBe('47'); expect(document.activeElement).toBe(amount); expect(amount.selectionStart).toBe(1);
  } finally {await act(async()=>root.unmount());host.remove();}
});
