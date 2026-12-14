// @vitest-environment happy-dom
import {act} from 'react';
import {createRoot} from 'react-dom/client';
import {expect,it} from 'vitest';
import fixture from '../../../../crates/aifina-studio/tests/fixtures/dual_persona.json';
import shortfall from '../../../../crates/aifina-studio/tests/fixtures/owner_shortfall.json';
import {App} from '../App';
import {PersonaProblem,type Ack,type Draft,type PersonaTransport,type Screen} from '../shell/personaTransport';

it('renders Rust signals and posts the focused draft only on a matching receipt',async()=>{
  Object.assign(globalThis,{IS_REACT_ACT_ENVIRONMENT:true});
  const owner={role:'owner',screenKey:'studio.owner_cockpit',title:'Owner Cockpit'};
  const chief={role:'chief_accountant',screenKey:'studio.chief_workbench',title:'Chief Accountant Workbench'};
  const drafts=Array.from({length:3},(_,i):Draft=>({id:'doc-'+i,orgId:'org',cmdId:'cmd'+i,
    idempotencyKey:'post-'+i,revision:1,date:'2026-04-15',number:'Paper '+i,
    ocrBoxes:[{field:'doc_number',label:'OCR number'}],resources:{},
    lines:[{id:'line',amount:{minor:'9007199254740993',currency:'RUB'}}]}));
  const pending:((ack:Ack)=>void)[]=[];
  const posts:string[]=[];
  let cockpit = fixture.owner as unknown as Screen;
  const api:PersonaTransport={shell:async()=>({active:owner,destinations:[owner,chief]}),activate:async()=>{},
    screen:async(key,after)=>key===owner.screenKey?{screen:cockpit}:
      {screen:fixture.chiefAccountant as unknown as Screen,drafts:after?.startsWith('=')?structuredClone(drafts.filter(d=>d.id>=after.slice(1))):after?[]:structuredClone(drafts)},
    search:async()=>[{id:'doc-1',label:'Paper 1'}],
    post:d=>{posts.push(d.id);return new Promise(resolve=>pending.push(resolve));}};
  const host=document.createElement('div');document.body.append(host);const root=createRoot(host);
  const click=async(label:string)=>act(async()=>{Array.from(host.querySelectorAll('button')).find(b=>b.textContent===label)!.click();});
  const key=async(k:string,ctrl=false)=>act(async()=>{document.activeElement!.dispatchEvent(new KeyboardEvent('keydown',{key:k,ctrlKey:ctrl,bubbles:true}));});
  try{
    await act(async()=>root.render(<App personaApi={api}/>));
    expect(host.querySelectorAll('article')).toHaveLength(5);
    const cards = Array.from(host.querySelectorAll('article'));
    expect(cards.map(card => [
      card.querySelector('h3')?.textContent,
      card.querySelector('strong')?.textContent,
      card.querySelector('p')?.textContent,
      card.dataset.intent,
    ])).toEqual([
      ['Free Cash', '11\u00a0500,00 RUB', 'Comparison 9\u00a0990,00 RUB', 'neutral'],
      ['ENP reserve', '800,00 RUB', 'Comparison 700,00 RUB', 'neutral'],
      ['Net profit MTD', '250,00 RUB', 'Comparison 240,00 RUB', 'neutral'],
      ['Forecast minimum', '11\u00a0500,00 RUB', 'Comparison 9\u00a0800,00 RUB', 'neutral'],
      ['Overdue receivables', '0,00 RUB', 'Comparison 10,00 RUB', 'neutral'],
    ]);
    expect(cards[1]?.textContent).toContain('5 / 25 / 28');
    expect(host.textContent).not.toContain('Send draft for signature');
    await click(chief.title);await key('k',true);
    expect(host.querySelector('[aria-label="Search drafts"]')).toBeTruthy();
    await key('Escape');await click('OCR number');expect(document.activeElement?.id).toBe('axf-doc_number');
    await key('g');await key('b');expect(host.querySelector('output')?.textContent).toBe('');
    await key('F4');expect(host.querySelector('fieldset')).toBeTruthy();expect(host.querySelector('dialog')).toBeNull();
    expect(host.textContent?.replaceAll('\u00a0',' ')).toContain('90 071 992 547 409,93 RUB');
    await key('Enter',true);expect(posts).toEqual(['doc-0']);expect(host.textContent).toContain('doc-0 PENDING_SERVER_ACK');
    expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Paper 1');
    const receipt={cmdReceiptId:'cmd_01J00000000000000000000001',journalEntryId:'jrn_01J00000000000000000000001'};
    await act(async()=>pending[0]!({...receipt,aggregateId:'unrelated'}));
    expect(host.textContent).not.toContain('POSTED');
    await key('Enter',true);await act(async()=>pending[1]!({...receipt,aggregateId:'doc-1'}));
    expect(host.textContent).toContain('doc-1 POSTED '+receipt.journalEntryId);
    cockpit = {...cockpit, bindings: {...cockpit.bindings, ...shortfall}};
    await click(owner.title);
    expect(Array.from(host.querySelectorAll('article'), card => [
      card.querySelector('strong')?.textContent, card.dataset.intent,
    ])).toEqual([
      ['−0,16 RUB', 'danger'], ['0,36 RUB', 'danger'], ['0,00 RUB', 'neutral'],
      ['−0,16 RUB', 'danger'], ['0,00 RUB', 'neutral'],
    ]);
    await click(chief.title);
    expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Paper 2');
  }finally{await act(async()=>root.unmount());host.remove();}
});

it('cancels the old workspace and ignores late activation after transport replacement',async()=>{
  Object.assign(globalThis,{IS_REACT_ACT_ENVIRONMENT:true});
  const owner={role:'owner',screenKey:'studio.owner_cockpit',title:'Previous owner'};
  const chief={role:'chief_accountant',screenKey:'studio.chief_workbench',title:'Previous accountant'};
  const calls:string[]=[];
  let release=()=>{};
  const activation=new Promise<void>(resolve=>{release=resolve;});
  let previous:AbortSignal|undefined,current:AbortSignal|undefined;
  const api:PersonaTransport={
    shell:async()=>({active:owner,destinations:[owner,chief]}),
    activate:(_,signal)=>{previous=signal;return activation;},
    screen:async key=>{calls.push(key);return {screen:fixture.owner as unknown as Screen};},
    search:async()=>[],post:async()=>{throw new Error('unexpected post');},
  };
  const replacement:PersonaTransport={
    ...api,
    shell:async signal=>{current=signal;return {active:null,destinations:[{...owner,title:'New owner'}]};},
    activate:async()=>{throw new Error('private transport detail');},
  };
  const host=document.createElement('div');document.body.append(host);
  const root=createRoot(host);
  const click=async(title:string)=>act(async()=>{
    Array.from(host.querySelectorAll('button')).find(b=>b.textContent===title)!.click();
  });
  try{
    await act(async()=>root.render(<App personaApi={api}/>));
    await click(chief.title);
    expect(previous?.aborted).toBe(false);
    await act(async()=>root.render(<App personaApi={replacement}/>));
    expect(previous?.aborted).toBe(true);
    await act(async()=>release());
    expect(calls).toEqual([owner.screenKey]);
    expect(host.querySelector('article')).toBeNull();
    expect(host.textContent).not.toContain('Previous');
    await click('New owner');
    expect(host.querySelector('[role=alert]')?.textContent).toBe('Unable to open workspace');
  }finally{await act(async()=>root.unmount());host.remove();}
  expect(current?.aborted).toBe(true);
});

it('displays the problem code only and falls back to status for malformed errors',async()=>{
  for(const [code,expected] of [
    ['aifina.studio.invalid_session','aifina.studio.invalid_session'],
    ['not a public code','HTTP 422'],
  ]){
    const response=new Response(JSON.stringify({code,detail:'private transport detail'}),{status:422});
    expect((await PersonaProblem.from(response)).message).toBe(expected);
  }
  expect((await PersonaProblem.from(new Response('offline',{status:503}))).message).toBe('HTTP 503');
});
