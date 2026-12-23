import {parseWireJson} from '../money/wireMoney';
import {canonicalBody} from '../transport/canonicalBody';
import {bff} from '../transport/bffClient';
import {HttpProblem, isJsonContentType, readRequestId} from '../transport/http';
import {validateUiSchemaCatalog, type UiSchemaV2, type UiNodeBase} from '../transport/apiClient';
import {createSeatLeaseApi, seatGrantHeader, type SeatLeaseApi, type SeatLeaseGrant} from '../transport/seatLease';

export type Destination = {role:string; title:string; screenKey:string; navSections?:string[]; rowHeightPx?:number};
export type Navigation = {active:Destination|null; destinations:Destination[]; orgId?:string; orgTitle?:string; period?:string; freshness?:string; selectedDay?:string};
export type Resource = {scopeKind:string; warehouseId:string; itemVariantId:string};
export type DraftLine = {id:string; amount:unknown; description?:string; lineNo?:number; issueReason?:string};
export type Draft = {id:string; orgId:string; cmdId:string; revision:number; idempotencyKey:string;
  date:string; number:string; docKind?:string; needsAttention?:boolean; attentionReason?:string;
  attentionLineIndex?:number; attentionLineId?:string; ocrBoxes:{field:string; label:string}[];
  lines:DraftLine[]; rsbu_preview?:Record<string,unknown>[]; mgmt_preview?:Record<string,unknown>[]; resources:Record<string,Resource>};
export type Screen = {document:{schemaJson:UiSchemaV2}; bindings:Record<string,{
  kind:string; value?:unknown; comparison?:unknown; intent?:string; text?:string; scheduledDays?:number[];
  sectionChords?:Record<string,string>
}>};
export type Page = {screen:Screen; orgId?:string; orgTitle?:string; period?:string; freshness?:string; selectedDay?:string;
  drafts?:Draft[]; queueCount?:number; attentionCount?:number; queueEmptyConfirmed?:boolean;
  queueComplete?:boolean; asOf?:string; turnoverZero?:boolean; canCreateDraft?:boolean;
  dimensions?:{warehouse:string;variant:string}[]};
export type Ack = {
  aggregateId:string;
  cmdReceiptId:string;
  journalEntryId?:string|null;
  orgId?:string;
  revision?:number;
};
export type ReconcileResult =
  | { readonly outcome:'posted'; readonly journalEntryId?:string|null; readonly cmdReceiptId?:string|null }
  | { readonly outcome:'draft'; readonly revision?:number; readonly draft?:Draft }
  | { readonly outcome:'unknown'; readonly reason:string };
export type Item = {id:string; label:string};
export interface PersonaTransport {
  shell(signal?:AbortSignal):Promise<Navigation>;
  activate(role:string,signal?:AbortSignal):Promise<void>;
  screen(key:string,after?:string,signal?:AbortSignal):Promise<Page>;
  search(query:string):Promise<Item[]>;
  post(draft:Draft,seatGrant?:SeatLeaseGrant):Promise<Ack>;
  seats?:SeatLeaseApi;
  reconcilePost?(docId:string,expectedRevision:number,idempotencyKey:string,signal?:AbortSignal):Promise<ReconcileResult>;
  lookupJournal?(docId:string,signal?:AbortSignal):Promise<string|null>;
}
export {HttpProblem as PersonaProblem} from '../transport/http';

export async function request<T>(
  path:string,
  body?:object,
  key?:string,
  signal?:AbortSignal,
  seatGrant?:SeatLeaseGrant,
):Promise<T>{
  const headers:Record<string,string>={'AiFina-Version':'2026-10-01'};
  if(key) headers['Idempotency-Key']=key;
  if(seatGrant) headers['X-Seat-Grant']=seatGrantHeader(seatGrant);
  const init:RequestInit={headers,credentials:'same-origin'};
  if(signal)init.signal=signal;
  if(body){headers['Content-Type']='application/json';init.method='POST';init.body=canonicalBody(body);}
  const response=await bff.request('/api/v1/'+path,init);
  if(!isJsonContentType(response.headers.get('content-type'))){
    throw HttpProblem.unexpectedContentType(response.status, readRequestId(response));
  }
  return parseWireJson(await response.text()) as T;
}
export const personaTransport:PersonaTransport={
  shell:signal=>request('ui/shell',undefined,undefined,signal),
  activate:async(role,signal)=>{await request('personas/activate',{targetPersona:role},crypto.randomUUID(),signal);},
  screen:async(key,after='',signal)=>{
    const page=await request<Page>('ui/screens/'+encodeURIComponent(key)+'?after='+encodeURIComponent(after),undefined,undefined,signal);
    validateUiSchemaCatalog(page.screen.document.schemaJson);
    return page;
  },
  search:async query=>(await request<{items:Item[]}>('ui/command-palette/search',{query})).items,
  post:async (d,seatGrant)=>{
    const receipt=await request<{data:{aggregateId:string;orgId?:string;revision?:number};meta:{cmdReceiptId:string}}>(
      'docs/primary/'+encodeURIComponent(d.id)+'/post',
      {expectedDraftRevision:d.revision,resources:d.resources},
      d.idempotencyKey,
      undefined,
      seatGrant,
    );
    const ack:Ack={
      aggregateId:receipt.data.aggregateId,
      cmdReceiptId:receipt.meta.cmdReceiptId,
      ...(receipt.data.orgId!==undefined?{orgId:receipt.data.orgId}:{}),
      ...(receipt.data.revision!==undefined?{revision:receipt.data.revision}:{}),
    };
    if(ack.aggregateId===d.id && ack.cmdReceiptId){
      const linked=await request<{journalEntryId:string|null}>('ui/screens/studio.journal?after='+encodeURIComponent(d.id)).catch(()=>null);
      if(linked)ack.journalEntryId=linked.journalEntryId;
    }
    return ack;
  },
  lookupJournal:async (docId,signal)=>{
    const linked=await request<{journalEntryId:string|null}>('ui/screens/studio.journal?after='+encodeURIComponent(docId),undefined,undefined,signal);
    return linked.journalEntryId ?? null;
  },
  reconcilePost:async (docId,_expectedRevision,_idempotencyKey,signal)=>{
    try{
      const linked=await request<{journalEntryId:string|null}>('ui/screens/studio.journal?after='+encodeURIComponent(docId),undefined,undefined,signal).catch(e=>{
        if(e instanceof HttpProblem && (e.status===401 || e.status===403))throw e;
        return null;
      });
      if(linked?.journalEntryId){
        return {outcome:'posted',journalEntryId:linked.journalEntryId};
      }
      const page=await request<Page>('ui/screens/studio.chief_workbench?after='+encodeURIComponent('='+docId),undefined,undefined,signal);
      validateUiSchemaCatalog(page.screen.document.schemaJson);
      const draft=(page.drafts??[]).find(d=>d.id===docId);
      if(draft){
        return {outcome:'draft',revision:draft.revision,draft};
      }
      // Document left DRAFT queue but journal entry is not visible yet: never assume safe to retry.
      const doc=await request<unknown>('docs/primary/'+encodeURIComponent(docId),undefined,undefined,signal).catch(()=>null);
      return {
        outcome:'unknown',
        reason:doc
          ?'Документ отсутствует в очереди черновиков, но проводка ещё не подтверждена. Повторите проверку.'
          :'Исход операции пока не подтверждён сервером. Повторите проверку.',
      };
    }catch(e){
      if(e instanceof HttpProblem && (e.status===401 || e.status===403)){
        throw e;
      }
      return {outcome:'unknown',reason:'Не удалось связаться с сервером для проверки исхода.'};
    }
  },
  seats:createSeatLeaseApi(),
};
export function nodes(node:UiNodeBase):UiNodeBase[]{
  return [node,...(node.children??[]).flatMap(nodes)];
}

const SAFE_DOC_ID_RE = /^[A-Za-z0-9_-]{1,80}$/;

export function readQueueRoute(search = window.location.search, pathname = window.location.pathname): { docId: string; filter: string } {
  const params = new URLSearchParams(search);
  const queryDoc = params.get('doc')?.trim() ?? '';
  const pathMatch = /^\/docs\/primary\/([^/]+)/.exec(pathname);
  const rawDoc = queryDoc || (pathMatch?.[1] ? decodeURIComponent(pathMatch[1]) : '');
  const docId = SAFE_DOC_ID_RE.test(rawDoc) ? rawDoc : '';
  const rawFilter = (params.get('filter') ?? '').trim();
  const filter = rawFilter.length <= 160 ? rawFilter : rawFilter.slice(0, 160);
  return { docId, filter };
}

export function writeQueueRoute(next: { docId?: string; filter?: string }, mode: 'replace' | 'push' = 'replace'): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  let changed = false;
  if ('docId' in next) {
    const val = next.docId && SAFE_DOC_ID_RE.test(next.docId) ? next.docId : '';
    const prev = url.searchParams.get('doc') ?? '';
    if (val !== prev) {
      if (val) url.searchParams.set('doc', val);
      else url.searchParams.delete('doc');
      changed = true;
    }
  }
  if ('filter' in next) {
    const val = (next.filter ?? '').trim().slice(0, 160);
    const prev = url.searchParams.get('filter') ?? '';
    if (val !== prev) {
      if (val) url.searchParams.set('filter', val);
      else url.searchParams.delete('filter');
      changed = true;
    }
  }
  if (changed) {
    const target = `${url.pathname}${url.search}${url.hash}`;
    if (mode === 'push') {
      window.history.pushState({afQueueDoc: next.docId ?? '', afQueueFilter: next.filter ?? ''}, '', target);
    } else {
      window.history.replaceState(window.history.state, '', target);
    }
  }
}
