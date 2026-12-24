import {parseWireJson} from '../money/wireMoney';
import {canonicalBody} from '../transport/canonicalBody';
import {bff} from '../transport/bffClient';
import {HttpProblem, isJsonContentType, readRequestId} from '../transport/http';
import {validateUiSchemaCatalog, type UiSchemaV2, type UiNodeBase} from '../transport/apiClient';
import {createSeatLeaseApi, seatGrantHeader, type SeatLeaseApi, type SeatLeaseGrant} from '../transport/seatLease';
import type {ApprovalAttempt, ApprovalStatusCheckResult} from './approvalAttempts';
import {
  buildForecastQueryString,
  parseForecastSnapshot,
  type ForecastSnapshot,
  type ForecastSnapshotQuery,
} from '../cockpit/cashDaySnapshot';
import type {
  LogisticsVarianceAlert,
  LogisticsVarianceQuery,
} from '../analytics/logisticsVariance';

export type Destination = {role:string; title:string; screenKey:string; navSections?:string[]; rowHeightPx?:number};
export type Navigation = {active:Destination|null; destinations:Destination[]; orgId?:string; orgTitle?:string; period?:string; freshness?:string; selectedDay?:string};
export type Resource = {scopeKind:string; warehouseId:string; itemVariantId:string};
export type DraftLine = {id:string; amount:unknown; description?:string; lineNo?:number; issueReason?:string};
export type Draft = {id:string; orgId:string; cmdId:string; revision:number; idempotencyKey:string;
  date:string; number:string; docKind?:string; needsAttention?:boolean; attentionReason?:string;
  attentionLineIndex?:number; attentionLineId?:string; ocrBoxes:{field:string; label:string; lineId?:string}[];
  lines:DraftLine[]; rsbu_preview?:Record<string,unknown>[]; mgmt_preview?:Record<string,unknown>[]; resources:Record<string,Resource>};
export type Screen = {document:{schemaJson:UiSchemaV2}; bindings:Record<string,{
  kind:string; value?:unknown; comparison?:unknown; intent?:string; text?:string; scheduledDays?:number[];
  sectionChords?:Record<string,string>
}>; forecast?:unknown; logisticsAlert?:unknown};
export type Page = {screen:Screen; orgId?:string; orgTitle?:string; period?:string; freshness?:string; selectedDay?:string;
  logisticsAlert?:unknown;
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
  | { readonly outcome:'posted'; readonly journalEntryId?:string|null; readonly cmdReceiptId?:string|null; readonly draft?:Draft }
  | { readonly outcome:'draft'; readonly revision?:number; readonly draft?:Draft }
  | { readonly outcome:'unknown'; readonly reason:string };
export type Item = {id:string; label:string};
export type SupplierMatchCandidate = {
  readonly partyId:string;
  readonly name:string;
  readonly kind?:string;
  readonly dedupFingerprint?:string|null;
  readonly matchReason?:string;
};
export type SupplierMatchInput = {
  readonly name:string;
  readonly dedupFingerprint?:string;
  readonly searchQuery?:string;
  readonly kind?:'org';
};
export type SupplierMatchResult = {
  readonly matches:SupplierMatchCandidate[];
  readonly duplicateFound:boolean;
  readonly legacyResponse?:boolean;
};
export type SupplierCreateInput = {
  readonly name:string;
  readonly dedupFingerprint?:string;
  readonly confirmCreate?:boolean;
  readonly checkDuplicates?:boolean;
  readonly kind?:'org';
  readonly idempotencyKey:string;
};
export type SupplierCreateResult = {
  readonly partyId:string;
  readonly name:string;
  readonly kind:string;
  readonly idempotencyReplayed?:boolean;
  readonly cmdReceiptId?:string|null;
};
export type DraftSaveInput = {
  readonly number: string;
  readonly date: string;
  readonly counterparty: string;
  readonly counterpartyId?: string;
  readonly sumText: string;
  readonly note: string;
  readonly docId?: string;
  readonly revision?: number;
};
export interface PersonaTransport {
  shell(signal?:AbortSignal):Promise<Navigation>;
  activate(role:string,signal?:AbortSignal):Promise<void>;
  screen(key:string,after?:string,signal?:AbortSignal):Promise<Page>;
  search(query:string):Promise<Item[]>;
  post(draft:Draft,seatGrant?:SeatLeaseGrant):Promise<Ack>;
  seats?:SeatLeaseApi;
  saveDraft?(draft:DraftSaveInput,idempotencyKey:string,signal?:AbortSignal):Promise<Ack>;
  reconcileDraft?(docId:string,idempotencyKey:string,signal?:AbortSignal):Promise<ReconcileResult>;
  reconcilePost?(docId:string,expectedRevision:number,idempotencyKey:string,signal?:AbortSignal):Promise<ReconcileResult>;
  checkApprovalStatus?(attempt:ApprovalAttempt,signal?:AbortSignal):Promise<ApprovalStatusCheckResult>;
  lookupJournal?(docId:string,signal?:AbortSignal):Promise<string|null>;
  loadForecastSnapshot?(query:ForecastSnapshotQuery,signal?:AbortSignal):Promise<ForecastSnapshot>;
  loadLogisticsBreakdown?(query:LogisticsVarianceQuery,signal?:AbortSignal):Promise<LogisticsVarianceAlert>;
  matchSuppliers?(input:SupplierMatchInput,signal?:AbortSignal):Promise<SupplierMatchResult>;
  createSupplier?(input:SupplierCreateInput,signal?:AbortSignal):Promise<SupplierCreateResult>;
}
export {HttpProblem as PersonaProblem} from '../transport/http';

async function requestWithResponse<T>(
  path:string,
  body?:object,
  key?:string,
  signal?:AbortSignal,
  seatGrant?:SeatLeaseGrant,
):Promise<{data:T; response:Response}>{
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
  return {data:parseWireJson(await response.text()) as T, response};
}

export async function request<T>(
  path:string,
  body?:object,
  key?:string,
  signal?:AbortSignal,
  seatGrant?:SeatLeaseGrant,
):Promise<T>{
  return (await requestWithResponse<T>(path,body,key,signal,seatGrant)).data;
}

function makePartyRequestKey(prefix:string):string {
  const raw = typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID().replaceAll('-', '')
    : `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 14)}`;
  return `${prefix}${raw}`.slice(0, 128);
}

function parsePartyMatchEnvelope(raw:unknown):SupplierMatchResult {
  if(!raw || typeof raw !== 'object') return {matches:[], duplicateFound:false, legacyResponse:true};
  const env = raw as Record<string,unknown>;
  const data = env['data'] && typeof env['data'] === 'object' ? env['data'] as Record<string,unknown> : env;
  if(!Array.isArray(data['matches'])){
    return {matches:[], duplicateFound:false, legacyResponse:true};
  }
  const matches:SupplierMatchCandidate[]=[];
  for(const item of data['matches']){
    if(!item || typeof item !== 'object') continue;
    const row = item as Record<string,unknown>;
    const partyId = typeof row['partyId'] === 'string' ? row['partyId'] : '';
    if(!partyId) continue;
    const name = typeof row['name'] === 'string' && row['name'] ? row['name'] : partyId;
    const candidate:SupplierMatchCandidate = {
      partyId,
      name,
      ...(typeof row['kind'] === 'string' ? {kind:row['kind']} : {}),
      ...(typeof row['dedupFingerprint'] === 'string' || row['dedupFingerprint'] === null
        ? {dedupFingerprint:row['dedupFingerprint'] as string|null}
        : {}),
      ...(typeof row['matchReason'] === 'string' ? {matchReason:row['matchReason']} : {}),
    };
    matches.push(candidate);
  }
  return {
    matches,
    duplicateFound:data['duplicateFound'] === true || matches.length > 0,
  };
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
  loadForecastSnapshot:async (query,signal)=>{
    const qs=buildForecastQueryString(query);
    const raw=await request<unknown>('treasury/forecast?'+qs,undefined,undefined,signal);
    return parseForecastSnapshot(raw);
  },
  matchSuppliers:async (input,signal)=>{
    const body:Record<string,unknown>={
      kind:input.kind??'org',
      name:input.name.trim(),
      matchOnly:true,
    };
    const fp=input.dedupFingerprint?.trim();
    if(fp)body['dedupFingerprint']=fp;
    const sq=input.searchQuery?.trim();
    if(sq)body['searchQuery']=sq;
    const raw=await request<unknown>('org/parties',body,makePartyRequestKey('idem_pm_'),signal);
    return parsePartyMatchEnvelope(raw);
  },
  createSupplier:async (input,signal)=>{
    const body:Record<string,unknown>={
      kind:input.kind??'org',
      name:input.name.trim(),
      checkDuplicates:input.checkDuplicates??true,
    };
    const fp=input.dedupFingerprint?.trim();
    if(fp)body['dedupFingerprint']=fp;
    if(input.confirmCreate===true)body['confirmCreate']=true;
    const {data,response}=await requestWithResponse<unknown>('org/parties',body,input.idempotencyKey,signal);
    if(!data || typeof data !== 'object'){
      throw HttpProblem.unexpectedContentType(response.status, readRequestId(response));
    }
    const env=data as Record<string,unknown>;
    const payload=env['data'] && typeof env['data'] === 'object' ? env['data'] as Record<string,unknown> : env;
    const meta=env['meta'] && typeof env['meta'] === 'object' ? env['meta'] as Record<string,unknown> : {};
    const partyId=typeof payload['partyId'] === 'string' ? payload['partyId'] : '';
    if(!partyId){
      throw HttpProblem.unexpectedContentType(response.status, readRequestId(response));
    }
    const replayed=response.headers.get('x-idempotency-replayed')==='true' || meta['idempotencyReplayed']===true;
    const cmdReceiptId=typeof meta['cmdReceiptId'] === 'string' ? meta['cmdReceiptId'] : null;
    return {
      partyId,
      name:typeof payload['name'] === 'string' && payload['name'] ? payload['name'] : input.name.trim(),
      kind:typeof payload['kind'] === 'string' && payload['kind'] ? payload['kind'] : (input.kind??'org'),
      idempotencyReplayed:replayed,
      cmdReceiptId,
    };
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
const SAFE_ROLE_RE = /^[a-z0-9_]{1,48}$/;

export function readRoleRoute(search = typeof window !== 'undefined' ? window.location.search : ''): string {
  const params = new URLSearchParams(search);
  const raw = (params.get('role') ?? '').trim();
  return SAFE_ROLE_RE.test(raw) ? raw : '';
}

export function writeRoleRoute(next: { role?: string }, mode: 'replace' | 'push' = 'replace'): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  if (!('role' in next)) return;
  const val = next.role && SAFE_ROLE_RE.test(next.role) ? next.role : '';
  const prev = url.searchParams.get('role') ?? '';
  if (val === prev) return;
  if (val) url.searchParams.set('role', val);
  else url.searchParams.delete('role');
  const target = `${url.pathname}${url.search}${url.hash}`;
  if (mode === 'push') {
    window.history.pushState({afRole: val}, '', target);
  } else {
    window.history.replaceState(window.history.state, '', target);
  }
}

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
