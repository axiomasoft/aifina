import {bff} from '../transport/bffClient';
import {canonicalBody} from '../transport/canonicalBody';
import {fetchWithTimeout} from '../transport/http';
import {parseWireJson} from '../money/wireMoney';
import {request} from '../shell/personaTransport';
import {record,string,type Json} from './catalog';

export const cancel_ai_run=(id:string)=>request('ai/runs/'+encodeURIComponent(id)+'/cancel',{});

export async function rpc(id:string,method:string,params:Json){
  const reply=await bff.request('/api/v1/ai/mcp',{method:'POST',
    headers:{'Content-Type':'application/json','MCP-Protocol-Version':'2026-07-28',
      'MCP-Method':method,'MCP-Name':string(params.name??'-')},
    body:canonicalBody({id,jsonrpc:'2.0',method,params})});
  return result(await reply.text(),id);
}
function result(body:string,id:string){
  const response=record(parseWireJson(body));
  if(response.jsonrpc!=='2.0'||response.id!==id)throw TypeError('correlation');
  return record(response.result);
}

// Separate, public Knowledge MCP gateway. Only a fixed vocabulary topic crosses this boundary.
export async function cloudHelp(signal:AbortSignal){
  const day=new Date().toISOString().slice(0,10);
  const body=canonicalBody({jsonrpc:'2.0',id:'search',method:'tools/call',
    params:{name:'knowledge.search',arguments:{query:'учёт',as_of:day,known_at:day}}});
  const origin=import.meta.env.VITE_KNOWLEDGE_ORIGIN as string|undefined;
  const url=origin?new URL('/mcp/v1',origin):null;
  if(url&&(url.protocol!=='https:'||url.origin===location.origin))throw TypeError('knowledge origin');
  const response=await fetchWithTimeout(url?.href??'/knowledge/mcp/v1',{method:'POST',signal,body,
    headers:{'Content-Type':'application/json'},referrerPolicy:'no-referrer',credentials:'omit',redirect:'error'});
  const {content}=result(await response.text(),'search');
  if(!Array.isArray(content))throw TypeError('knowledge');
  return (content as unknown[]).map(item=>string(record(item).text)).join('\n')||'По этой теме ничего не найдено';
}
