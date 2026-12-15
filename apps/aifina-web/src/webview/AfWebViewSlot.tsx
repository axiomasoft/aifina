import {defineComponent, shallowRef, onUnmounted} from 'vue';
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

function exitFocus(frame:HTMLIFrameElement,backwards:boolean) {
  if(document.activeElement!==frame) return;
  const stops=Array.from(document.querySelectorAll<HTMLElement>(
    'a[href],button,input,select,textarea,iframe,[tabindex],[contenteditable="true"]'
  )).filter(el=>el.tabIndex>=0 && !el.matches(':disabled,input[type=hidden]') &&
    !el.closest('[hidden],[inert]'));
  const step=backwards ? -1 : 1;
  for(let i=stops.indexOf(frame)+step; i>=0 && i<stops.length; i+=step) {
    stops[i]?.focus();
    if(document.activeElement!==frame) break;
  }
}

// The proxy serves signed extension resources with a restrictive CSP. Sandboxed
// documents have an opaque origin, so also bind each request to its WindowProxy and nonce.
export function AfWebViewSlot({node,proxyOrigin}: {node:UiNodeBase;proxyOrigin?:string|undefined}) {
  return <MountedSlot key={JSON.stringify([node.id,node.extensionId,node.resourceUri,proxyOrigin])}
    node={node} proxyOrigin={proxyOrigin}/>;
}

const MountedSlot = defineComponent(({node,proxyOrigin}:{node:UiNodeBase;proxyOrigin?:string|undefined}) => {
  const loaded=shallowRef(false);
  const revoked=shallowRef(false);
  const frame=shallowRef<HTMLIFrameElement|null>(null);
  const nonce=crypto.randomUUID();
  const resource=node.resourceUri ?? '';
  const extension=node.extensionId ?? '';
  const proxy=URL.canParse(proxyOrigin ?? '') ? new URL(proxyOrigin!) : null;
  const valid=proxy?.protocol==='https:' && proxy.origin===proxyOrigin && proxy.origin!==location.origin &&
    /^ext_[0-7][0-9A-HJKMNP-TV-Z]{25}$/.test(extension) &&
    /^(ui|axioma-ext|aifina-ext):\/\/[a-z0-9._/-]+$/.test(resource) && resource.split('/').slice(2).every(s=>s && s!=='.' && s!=='..');
  if (valid) {
    let initialized=false;
    function receive(event:MessageEvent<unknown>) {
      const guest=frame.value?.contentWindow;
      if (!guest || event.source!==guest || event.origin!=='null' || !object(event.data)) return;
      const msg=event.data;
      if(msg.nonce!==nonce || msg.jsonrpc!=='2.0') return;
      const reply=(value:Record<string,unknown>)=>{
        if(typeof msg.id==='string' || Number.isSafeInteger(msg.id)) guest.postMessage({jsonrpc:'2.0',id:msg.id,...value},'*');
      };
      if(hasScope(msg)){reply({error:{code:-32602,message:'Scope is host-owned'}});return;}
      if(msg.method==='ui/initialize' && !initialized && (typeof msg.id==='string' || Number.isSafeInteger(msg.id))){initialized=true;reply({result:{protocolVersion:'2026-01-26'}});return;}
      if(initialized && msg.method==='aifina/notifications/focus-exit' && object(msg.params)){
        if(frame.value && (msg.params.direction==='forward' || msg.params.direction==='backward'))
          exitFocus(frame.value,msg.params.direction==='backward');
        return;
      }
      reply({error:{code:-32601,message:'Method unavailable'}});
    }
    window.addEventListener('message',receive);
    onUnmounted(()=>window.removeEventListener('message',receive));
  }
  if(!valid || !proxy) return () => <span role="status">Extension unavailable</span>;
  const src=new URL('/extensions/'+extension,proxy.origin);
  src.searchParams.set('resource',resource);
  src.hash=nonce;
  return () => revoked.value ? null : <iframe tabindex={0} onLoad={()=>{if(loaded.value) revoked.value=true; loaded.value=true;}} ref={frame} title={node.label ?? extension} src={src.href}
    sandbox="allow-scripts" referrerpolicy="no-referrer" height={Math.min(2400,Math.max(120,node.minHeightPx ?? 120))}
    />;
}, {props:['node','proxyOrigin']});
