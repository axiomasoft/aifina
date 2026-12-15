// @vitest-environment happy-dom
import {expect,it,vi} from 'vitest';
import {callAgentFunction,decodeEvent,edge} from './catalog';
import {rpc} from './transport';

const call={surfaceId:'thr_00000000000000000000000001',functionCallId:'tcl_00000000000000000000000002'};
const base={...call,catalog:'aifina.chat.widgets.v1'};
const table={...base,kind:'ui_directive',component:'inline_table'};
const id='doc_00000000000000000000000003';
const payload={rows:[{id,label:'A',amount:{minor:'1001',currency:'USD'}}],
  total:{minor:'9007199254740993',currency:'RUB'},narrative:'Всего {{metric_ref:total}}'};
it('binds exact server metrics and renders changing usage without numeric coercion',()=>{
  expect(decodeEvent({...table,payload},call)).toEqual({kind:'ui_directive',
    rows:[{label:'A',id,value:'10,01 USD'}],text:'Всего 90\u00a0071\u00a0992\u00a0547\u00a0409,93 RUB'});
  const usage={...base,kind:'usage_update',tokens:'8888888888888888'};
  expect(decodeEvent({...usage,mode:'ai_subscription'},call).text).toBe('ai_subscription · 8888888888888888 токенов');
  expect(decodeEvent({...usage,mode:'ai_metered',cap:{minor:'5000',currency:'RUB'}},call).text)
    .toBe('ai_metered · 8888888888888888 токенов · Лимит 50,00 RUB');
});
it('rejects unknown catalogs, crossed calls, injected children, raw money and unbound metrics',()=>{
  for(const event of [{...table,payload,catalog:'v2'},{...table,payload,surfaceId:'other'},
    {...table,payload,functionCallId:'stale'},{...table,payload,component:'iframe'},
    {...table,payload,children:[{kind:'hitl_card'}]},{...table,payload,function:'app.commit_approved'},
    {...table,payload:{...payload,total:{minor:12,currency:'USD'}}},
    {...table,payload:{...payload,narrative:'{{metric_ref:net}}'}},
    {...table,payload:{...payload,rows:[{id,amount:'1'}]}},{...base,kind:'script'}])
    expect(()=>decodeEvent(event,call)).toThrow();
  expect(()=>edge('inline_table','hitl_card')).toThrow('component');
  for(const name of ['app/approve','app__commit_approved','app.commit_approved','bank.payment.sign_send','unknown'])
    expect(()=>callAgentFunction(name,id,0)).toThrow('function');
});
it('checks the RPC envelope and surfaces HTTP permission denial',async()=>{
  const send=vi.fn<typeof fetch>().mockResolvedValueOnce(Response.json({jsonrpc:'2.0',id:'other',result:{}}))
    .mockResolvedValueOnce(Response.json({status:403,code:'aifina.auth.ai_execution_forbidden'},
      {status:403,headers:{'Content-Type':'application/problem+json'}}));
  vi.stubGlobal('fetch',send);
  try{
    await expect(rpc('one','tools/call',{})).rejects.toThrow('correlation');
    await expect(rpc('two','tools/call',{})).rejects.toMatchObject({status:403,code:'aifina.auth.ai_execution_forbidden'});
    expect(send.mock.calls[0]?.[1]?.keepalive).toBe(true);
  }finally{vi.unstubAllGlobals();}
});
