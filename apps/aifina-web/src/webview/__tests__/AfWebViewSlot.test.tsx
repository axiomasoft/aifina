// @vitest-environment happy-dom
import {act} from 'react';
import {createRoot} from 'react-dom/client';
import {expect,it,vi} from 'vitest';
import {AfWebViewSlot} from '../AfWebViewSlot';

it('binds RPC to the opaque source window and nonce and rejects nested scope',async()=>{
  Object.assign(globalThis,{IS_REACT_ACT_ENVIRONMENT:true});
  const host=document.createElement('div');document.body.append(host);
  const root=createRoot(host);
  try {
    await act(async()=>root.render(<AfWebViewSlot proxyOrigin="https://sandbox.example" node={{
      id:'widget',component:'AfWebViewSlot',extensionId:'ext_01J00000000000000000000051',resourceUri:'ui://widget/main'}}/>));
    const frame=host.querySelector('iframe')!;
    expect(frame.getAttribute('sandbox')).toBe('allow-scripts');
    const guest=window;
    Object.defineProperty(frame,'contentWindow',{value:guest});
    const reply=vi.spyOn(guest,'postMessage').mockImplementation(()=>{});
    const nonce=new URL(frame.src).hash.slice(1);
    const send=(origin:string,win:Window|null,token:string,params:unknown)=>window.dispatchEvent(new MessageEvent('message',
      {origin,source:win,data:{nonce:token,jsonrpc:'2.0',id:'1',method:'ui/initialize',params}}));
    send('https://sandbox.example',guest,nonce,{});send('null',null,nonce,{});send('null',guest,'wrong',{});
    expect(reply).not.toHaveBeenCalled();
    send('null',guest,nonce,{nested:{orgId:'spoof'}});
    expect(reply).toHaveBeenLastCalledWith(expect.objectContaining({error:expect.objectContaining({code:-32602})}),'*');
    send('null',guest,nonce,{});
    expect(reply).toHaveBeenLastCalledWith(expect.objectContaining({result:{protocolVersion:'2026-01-26'}}),'*');
  } finally {await act(async()=>root.unmount());host.remove();}
});
