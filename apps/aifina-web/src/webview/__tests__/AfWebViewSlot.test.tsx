// @vitest-environment happy-dom
import {act} from 'react';
import {createRoot} from 'react-dom/client';
import {expect,it,vi} from 'vitest';
import {AfFormRenderer} from '../../ui-schema/AfFormRenderer';
import type {PrefixedUlid,UiSchemaV2} from '../../transport/apiClient';

it('binds RPC and focus to the mounted opaque document and revokes on reload',async()=>{
  Object.assign(globalThis,{IS_REACT_ACT_ENVIRONMENT:true});
  const host=document.createElement('div');document.body.append(host);
  const root=createRoot(host);
  const proxy='https://sandbox.example';
  async function mount(origin:string|undefined,resourceUri='ui://widget/main'){
    vi.stubEnv('VITE_STUDIO_SANDBOX_ORIGIN',origin);
    const schema:UiSchemaV2={schemaVersion:'aifina.ui/v2',schemaId:'docs.preview',entityRef:'docs.preview',
      revisionId:'cst_01J00000000000000000000052' as PrefixedUlid,title:'Preview',brandOklch:['0.62','0.14','245'],
      root:{id:'page',component:'AfPage',children:[{id:'widget',component:'AfWebViewSlot',
        extensionId:'ext_01J00000000000000000000051',resourceUri,minHeightPx:120}]}};
    await act(async()=>root.render(<><button>Previous</button>
      <AfFormRenderer schema={schema} transport={{window:vi.fn(),edit:vi.fn()}}/><button>Next</button></>));
  }
  try {
    await mount(undefined);
    expect(host.textContent).toContain('Extension unavailable');
    vi.stubGlobal('location',new URL('https://app.example'));
    await mount('https://app.example');
    expect(host.querySelector('iframe')).toBeNull();
    for(const bad of ['ui://../main','ui://widget/./main','ui:///main','https://widget/main']){
      await mount(proxy,bad);
      expect(host.querySelector('iframe')).toBeNull();
    }
    await mount(proxy);
    const frame=host.querySelector('iframe')!;
    expect(frame.getAttribute('sandbox')).toBe('allow-scripts');
    const guest=window;
    Object.defineProperty(frame,'contentWindow',{value:guest});
    const reply=vi.spyOn(guest,'postMessage').mockImplementation(()=>{});
    const nonce=new URL(frame.src).hash.slice(1);
    function send(data:Record<string,unknown>={},origin='null',source:Window|null=guest){
      window.dispatchEvent(new MessageEvent('message',{origin,source,
        data:{nonce,jsonrpc:'2.0',id:'1',method:'ui/initialize',...data}}));
    }
    send();
    expect(reply).toHaveBeenCalledWith({jsonrpc:'2.0',id:'1',result:{protocolVersion:'2026-01-26'}},'*');
    reply.mockClear();
    send({},proxy);send({},'null',null);send({nonce:'wrong'});send({jsonrpc:'1.0'});
    expect(reply).not.toHaveBeenCalled();
    for(const key of ['orgId','tenant_id','tenantId','org_id']){
      send({params:{nested:[{[key]:'spoof'}]}});
      expect(reply).toHaveBeenLastCalledWith({id:'1',jsonrpc:'2.0',error:{code:-32602,message:'Scope is host-owned'}},'*');
    }
    send({method:'unknown'});
    expect(reply).toHaveBeenLastCalledWith({id:'1',jsonrpc:'2.0',error:{code:-32601,message:'Method unavailable'}},'*');
    reply.mockClear();
    for(const [direction,index] of [['forward',1],['backward',0]] as const){
      frame.focus();
      const exit={method:'aifina/notifications/focus-exit',params:{direction}};
      send(exit);send(exit);
      expect(document.activeElement).toBe(host.querySelectorAll('button')[index]);
    }
    const remove=vi.spyOn(window,'removeEventListener');
    await mount(proxy,'axioma-ext://widget/other');
    expect(remove).toHaveBeenCalledWith('message',expect.any(Function));
    const next=host.querySelector('iframe')!;
    expect(next).not.toBe(frame);
    expect(new URL(next.src).hash).not.toBe('#'+nonce);
    Object.defineProperty(next,'contentWindow',{value:guest});
    send();
    expect(reply).not.toHaveBeenCalled();
    await act(async()=>{next.dispatchEvent(new Event('load'));next.dispatchEvent(new Event('load'));});
    expect(host.querySelector('iframe')).toBeNull();
    send({nonce:new URL(next.src).hash.slice(1)});
    expect(reply).not.toHaveBeenCalled();
  } finally {
    await act(async()=>root.unmount());host.remove();vi.restoreAllMocks();vi.unstubAllEnvs();vi.unstubAllGlobals();
  }
});
