import {parseMoneyDto,parsePrefixedUlid} from '../transport/apiClient';
import {formatMoneyMinor} from '../money/wireMoney';

// Chat calls can overlap in two tabs of the same session. Keep their ULIDs independent
// of the form-preview edit sequence, including when a drawer mounts in the background.
let last=0n;
export function chatId(prefix:'thr'|'tcl'|'uid'){
  const time=BigInt(Date.now())<<80n;
  if(time>last){
    const entropy=crypto.getRandomValues(new Uint8Array(10));
    last=time|entropy.reduce((n,byte)=>(n<<8n)|BigInt(byte),0n);
  }else last++;
  let value=last,encoded='';
  for(let i=0;i<26;i++){
    encoded='0123456789ABCDEFGHJKMNPQRSTVWXYZ'.charAt(Number(value&31n))+encoded;
    value>>=5n;
  }
  return prefix+'_'+encoded;
}

export type Json = Record<string,unknown>;
export type Call = {surfaceId:string; functionCallId:string};
export const catalog = 'aifina.chat.widgets.v1';
export const allowedChildren = {
  surface:['text_delta','tool_status','ui_directive','hitl_card','elicitation_card','usage_update','done','error'],
  ui_directive:['inline_table','action'],
};
const allowedParents = new Map<string,string>(Object.entries(allowedChildren)
  .flatMap(([parent,kinds])=>kinds.map(k=>[k,parent] as const)));

export function record(raw:unknown):Json {
  if(!raw || typeof raw!=='object' || Array.isArray(raw))throw TypeError('object');
  return raw as Json;
}
export function string(raw:unknown) {
  if(typeof raw!=='string'||!raw.trim())throw TypeError('string');
  return raw;
}
function money(value:unknown){
  if(Object.keys(record(value)).length!==2)throw TypeError('WireMoney');
  return formatMoneyMinor(parseMoneyDto(value));
}
export function docId(raw:unknown){
  const id=parsePrefixedUlid(raw);
  if(!id.startsWith('doc_'))throw TypeError('docId');
  return id;
}
export function edge(parent:string,child:string){
  if(allowedParents.get(child)!==parent)throw TypeError('component');
}
// No command, approval or payment capability is expressible through this catalog.
export function callAgentFunction(name:string,target:string,epoch:number) {
  const screenEpoch=String(epoch);
  switch(name){
    case 'ui.navigate':
    case 'ui.highlight_control':
    case 'ui.open_report':return {target,screenEpoch};
    case 'ui.render_inline_table':return target.startsWith('doc_')?
      {viewKey:'doc.header',filters:{docId:docId(target)},screenEpoch,narrative:'Итого {{metric_ref:total}}'}:
      {viewKey:'docs.workbench.search',filters:{id:target},screenEpoch};
    case 'doc.propose_commit':return {docId:docId(target)};
    default:throw TypeError('function');
  }
}
type Row={label:string;value:string;id:string};
export type AiChatEvent={kind:string;text:string;rows?:Row[];draft?:Json;challenge?:string;receipt?:string};
export function decodeEvent(raw:Json,call:Call):AiChatEvent {
  if(raw.catalog!==catalog || raw.surfaceId!==call.surfaceId || raw.functionCallId!==call.functionCallId)
    throw TypeError('correlation');
  const kind=string(raw.kind);
  edge('surface',kind);
  if(['children','function','functionCall','callAgentFunction','action'].some(key=>key in raw)||
    (kind!=='ui_directive' && 'component' in raw))throw TypeError('unexpected child');
  if(kind==='hitl_card'){
    const draft=record(raw.draft);
    if(raw.source!=='ServerResolved'||draft.status!=='DRAFT'||raw.afterStatus!=='POSTED'||
       !Number.isSafeInteger(draft.draftRevision))throw TypeError('draft');
    return {kind,draft,challenge:string(raw.challenge),
      text:docId(draft.docId)+' · '+money(draft.total)+' · Черновик → Проведён'};
  }
  if(kind==='ui_directive'){
    edge(kind,string(raw.component));
    if(raw.component!=='inline_table')throw TypeError('table');
    const data=record(raw.payload);
    const rows:Row[]=[];
    if(data.rows!==undefined){
      if(!Array.isArray(data.rows)||data.rows.length>15)throw TypeError('rows');
      for(const row of data.rows as unknown[]){
        const r=record(row);
        rows.push({label:string(r.label??r.id),id:docId(r.id),value:r.amount===undefined?'':money(r.amount)});
      }
    }else rows.push({label:string(data.status),id:docId(data.docId),value:money(data.total)});
    const total=data.total==null?'':money(data.total);
    const narrative=data.narrative??(total?'Итого {{metric_ref:total}}':'');
    if(typeof narrative!=='string'||/[{}\p{N}]/u.test(narrative.replaceAll('{{metric_ref:total}}',''))||
       (!total&&narrative.includes('{{')))throw TypeError('metric_ref');
    return {kind,rows,text:narrative.replaceAll('{{metric_ref:total}}',total)};
  }
  if(kind==='usage_update'){
    const tokens=string(raw.tokens);
    if(!/^\d+$/.test(tokens))throw TypeError('usage');
    return {kind,text:string(raw.mode)+' · '+tokens+' токенов'+(raw.cap!=null?' · Лимит '+money(raw.cap):'')};
  }
  return {kind,text:kind==='done'?'Готово':string(raw.text)};
}
