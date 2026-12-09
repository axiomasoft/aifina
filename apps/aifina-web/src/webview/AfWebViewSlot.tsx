import {useEffect, useRef, useState} from 'react';
import type {UiNodeBase} from '../transport/apiClient';

function object(v:unknown): v is Record<string,unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}
function hasScope(value:unknown):boolean {
  const pending=[value], seen=new Set<object>();
  while(pending.length){
    const item=pending.pop();
    if(typeof item!=='object' || item===null || seen.has(item)) continue;
    seen.add(item);
    for(const [key,child] of Object.entries(item)){
      if(['org_id','orgId','tenant_id','tenantId'].includes(key)) return true;
      pending.push(child);
    }
  }
  return false;
}

// The proxy serves signed extension resources with a restrictive CSP. Sandboxed
// documents have an opaque origin, so also bind each request to its WindowProxy and nonce.
export function AfWebViewSlot({node,proxyOrigin}: {node:UiNodeBase;proxyOrigin?:string|undefined}) {
  const frame=useRef<HTMLIFrameElement>(null);
  const [nonce]=useState(()=>crypto.randomUUID());
  const resource=node.resourceUri ?? '';
  const extension=node.extensionId ?? '';
  const proxy=URL.canParse(proxyOrigin ?? '') ? new URL(proxyOrigin!) : null;
  const valid=proxy?.protocol==='https:' && proxy.origin!==location.origin &&
    /^ext_[0-7][0-9A-HJKMNP-TV-Z]{25}$/.test(extension) &&
    /^(ui|aifina-ext):\/\/[a-z0-9._/-]+$/.test(resource) && !resource.split('/').includes('..');
  useEffect(()=>{
    if (!valid) return;
    function receive(event:MessageEvent<unknown>) {
      const guest=frame.current?.contentWindow;
      if (!guest || event.source!==guest || event.origin!=='null' || !object(event.data)) return;
      const msg=event.data;
      if(msg.nonce!==nonce || msg.jsonrpc!=='2.0') return;
      const reply=(value:Record<string,unknown>)=>{
        if(typeof msg.id==='string' || Number.isSafeInteger(msg.id)) guest.postMessage({jsonrpc:'2.0',id:msg.id,...value},'*');
      };
      if(hasScope(msg)){reply({error:{code:-32602,message:'Scope is host-owned'}});return;}
      if(msg.method==='ui/initialize'){reply({result:{protocolVersion:'2026-01-26'}});return;}
      if(msg.method==='aifina/notifications/focus-exit' && object(msg.params)){
        if(msg.params.direction==='forward' || msg.params.direction==='backward') frame.current?.parentElement?.focus();
        return;
      }
      reply({error:{code:-32601,message:'Method unavailable'}});
    }
    window.addEventListener('message',receive);
    return ()=>window.removeEventListener('message',receive);
  },[nonce,valid]);
  if(!valid || !proxy) return <span role="status">Extension unavailable</span>;
  const src=new URL('/extensions/'+extension,proxy.origin);
  src.searchParams.set('resource',resource);
  src.hash=nonce;
  return <div tabIndex={-1}><iframe ref={frame} title={node.label ?? extension} src={src.href}
    sandbox="allow-scripts" referrerPolicy="no-referrer" height={Math.min(2400,Math.max(120,node.minHeightPx ?? 120))}
    {...{csp:"default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'none'"}}/></div>;
}
