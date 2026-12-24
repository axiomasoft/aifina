<script setup lang="ts">
import {computed,effectScope,inject,nextTick,onBeforeUnmount,onWatcherCleanup,ref,shallowRef,watch} from 'vue';
import {cellSelectionFeature,cellSpanningFeature,useTable} from '@tanstack/vue-table';
import {observeElementOffset,useVirtualizer} from '@tanstack/vue-virtual';
import {bff} from '../transport/bffClient';
import {canonicalBody} from '../transport/canonicalBody';
import {request} from '../shell/personaTransport';
import {formatMoneyMinor} from '../money/wireMoney';
import {parseMoneyDto} from '../transport/apiClient';
import {operationId,registryKey} from '../ui-schema/UiDirectiveRegistry';
import type {LookupOption,LookupProvider} from '../ui-schema/formLookupController';
import {
  apiTransport,
  buildRevisionConflicts,
  extractErrorMeta,
  GridWindows,
  LEGACY_MAX_PASTE_ROWS,
  validatePasteRange,
  type ConflictChoice,
  type Edit,
  type Filters,
  type FormTransport,
  type GridRow,
  type PasteCellError,
  type PasteEdit,
  type Receipt,
  type RevisionConflict,
  type WindowPage,
} from './gridTransport';
import {decimal,EditFence,type Column,type Delta} from './gridEditing';
import {outline} from './AfDataGrid';
import {useVirtualScaler} from './useVirtualScaler';

const props=defineProps<{
  columns:readonly Column[]; rows?:GridRow[]|undefined; filters?:Filters|undefined; epoch?:number|undefined;
  currency?:string|undefined; rowHeightPx?:number; gridSessionId?:string|undefined;
  pinnedFooterRows?:Record<string,unknown>[]|undefined;
  transport?:FormTransport|undefined;
  revision?:string|number|undefined;
  documentId?:string|undefined;
  instanceId?:string|undefined;
  schemaId?:string|undefined;
  lookup?:LookupProvider|undefined;
  maxPasteRows?:number|undefined;
}>();
const vElement=inject(registryKey,null)?.bind ?? {};
const scope=effectScope(true);
const error=ref(''), page=shallowRef<WindowPage>(), index=ref(0);
const viewport=shallowRef<HTMLElement>(), height=ref(props.rowHeightPx===28?28:44);
const errorPanelEl=shallowRef<HTMLElement>(), conflictPanelEl=shallowRef<HTMLElement>();
const pivot=ref(false),collapsed=ref(new Set<string>());
const denied=ref(false);
const rows=computed<GridRow[]>(()=>{
  if(denied.value)return [];
  if(!page.value || !pivot.value)return page.value?.rows ?? props.rows ?? [];
  return outline(page.value.rows,collapsed.value).map(row=>'label' in row
    ? {key:{ulid:row.label,sortKey:row.label},cells:{heading:row.label,depth:row.depth}}
    : row);
});
function toggle(label:string) {
  if(!collapsed.value.delete(label))collapsed.value.add(label);
}
const currency=computed(()=>props.currency ?? props.filters?.currency);
const currentRevision=computed(()=>String(props.revision ?? page.value?.pinnedWatermark ?? props.epoch ?? '0'));
const scaler=computed(()=>useVirtualScaler(rows.value.length,height.value,560));
const physical=ref(0);
const virtual=useVirtualizer<HTMLElement,HTMLElement>(computed(()=>({
  count:rows.value.length, estimateSize:()=>height.value, getScrollElement:()=>viewport.value ?? null,
  initialRect:{width:720,height:560},overscan:4,
  observeElementOffset:(instance,callback)=>observeElementOffset(instance,(offset,scrolling)=>{
    physical.value=offset;
    callback(scaler.value.logical(offset),scrolling);
  }),
})));
const items=computed(()=>virtual.value.getVirtualItems());
const visible=computed(()=>items.value.map(item=>rows.value[item.index]!));
const features={cellSelectionFeature,cellSpanningFeature};
const table=useTable<typeof features,GridRow>({features,data:visible,
  columns:props.columns.map(c=>({id:c.key,accessorFn:row=>row.cells[c.key]})),
  getRowId:row=>row.key.ulid});
const displayed=computed(()=>table.getRowsInDisplayOrder());
const shift=computed(()=>physical.value-scaler.value.logical(physical.value));
const fence=new EditFence();
// Keep drafts, patches, paste errors, lookup state, and conflict choices outside destroyed virtual rows.
const drafts=shallowRef<Record<string,string>>({});
const patches=shallowRef<Record<string,unknown>>({});
const serverTotal=shallowRef<unknown>(undefined);
const pasteRawText=ref('');
const pasteErrors=shallowRef<PasteCellError[]>([]);
const lastPasteCommand=shallowRef<{clientOpId:string; command:Omit<PasteEdit,'clientOpId'>; normalizedCells:Record<string,string>; expectedRevision:string; rawTsv:string}|null>(null);
const revisionConflicts=ref<Record<string,RevisionConflict>>({});
const conflictList=computed(()=>Object.values(revisionConflicts.value));
const canRetryPaste=computed(()=>Boolean(lastPasteCommand.value && conflictList.value.length===0 && !denied.value));
const inFlightEdits=new Map<string,{seq:number; draft:string; clientOpId:string}>();
const committedEdits=new Map<string,string>();
const cellErrorAnnouncement=ref('');
const activeLookup=shallowRef<{
  rowId:string; field:string; colTitle:string; query:string; loading:boolean; error:string;
  options:readonly LookupOption[]; triggerEl:HTMLElement|null; version:number;
}|null>(null);
const lookupSearchEl=shallowRef<HTMLInputElement|null>(null);
let lookupAbort:AbortController|null=null;
let lookupVersion=0;
const footer=computed(()=>{
  if(denied.value)return [];
  const replacement=patches.value['/pinnedFooterRows'];
  if(Array.isArray(replacement))return replacement as Record<string,unknown>[];
  const base=page.value?.pinnedFooterRows ?? props.pinnedFooterRows ?? [];
  if(serverTotal.value!==undefined) {
    const moneyCol=props.columns.find(c=>c.editable && c.fieldKind!=='ref')?.key ?? props.columns[props.columns.length-1]?.key;
    if(moneyCol) return [{...(base[0] ?? {}),[moneyCol]:serverTotal.value}];
  }
  return base;
});
const edits=new AbortController();
const timers=new Map<string,ReturnType<typeof setTimeout>>();
let closed=false;

scope.run(()=>{
  const source=computed(()=>props.filters && new GridWindows(props.transport ?? apiTransport,props.filters,props.epoch??0));
  watch([source,index],async ([windows,i])=>{
    if(!windows)return;
    const controller=new AbortController();
    onWatcherCleanup(()=>controller.abort());
    page.value=undefined;
    error.value='';
    denied.value=false;
    try {
      const result=await windows.page(i,controller.signal);
      if(!controller.signal.aborted) {
        page.value=result;
        if(viewport.value) viewport.value.scrollTop=0;
      }
    } catch(e) {
      if(controller.signal.aborted)return;
      const meta=extractErrorMeta(e);
      if(meta.status===401 || meta.status===403) {
        denied.value=true;
        page.value=undefined;
        error.value='Недостаточно прав для просмотра строк.';
      } else {
        error.value='Не удалось загрузить строки';
      }
    }
  },{immediate:true});
});
function close(event?:PageTransitionEvent) {
  if(event?.persisted)return;
  const id=props.gridSessionId ?? page.value?.gridSessionId;
  if(!id || closed) return;
  closed=true;
  // bff.request adds the in-memory X-Axioma-CSRF header and calls fetch with keepalive.
  void bff.request('/api/v1/analytics/grid-session/close',{method:'POST',keepalive:true,
    headers:{'Content-Type':'application/json','Idempotency-Key':crypto.randomUUID()},
    body:canonicalBody({gridSessionId:id})}).catch(()=>{ /* Best effort on page exit. */ });
}
window.addEventListener('pagehide',close);
onBeforeUnmount(()=>{
  window.removeEventListener('pagehide',close);
  timers.forEach(t=>clearTimeout(t));
  lookupAbort?.abort();
  edits.abort();
  scope.stop();
  close();
});
async function density() {
  const el=viewport.value;
  if(!el)return;
  const top=Math.floor(scaler.value.logical(el.scrollTop)/height.value);
  height.value=height.value===44?28:44;
  virtual.value.measure();
  await nextTick();
  el.scrollTop=scaler.value.physical(top);
}
function display(value:unknown,editable=false) {
  if(value==null) return '';
  if(typeof value==='string') return value;
  if(typeof value==='object' && 'text' in value && typeof value.text==='string') return value.text;
  const formatted=formatMoneyMinor(parseMoneyDto(value));
  return editable?formatted.slice(0,-4).replace('−','-').replaceAll('\u00a0',''):formatted;
}
function cell(row:GridRow,col:Column) {
  const key=row.key.ulid+':'+col.key;
  return drafts.value[key] ?? display(patches.value[key] ?? row.cells[col.key],col.editable);
}
function focusErrorElement(rowId?:string, field?:string) {
  void nextTick(()=>{
    if(rowId && field) {
      const idx=rows.value.findIndex(r=>r.key.ulid===rowId);
      const col=props.columns.findIndex(c=>c.key===field);
      if(idx>=0 && col>=0) {
        void focusCell(idx,col);
        return;
      }
    }
    if(conflictPanelEl.value) {
      conflictPanelEl.value.querySelector<HTMLElement>('button,input,textarea')?.focus();
      return;
    }
    if(errorPanelEl.value) {
      errorPanelEl.value.querySelector<HTMLElement>('button,textarea')?.focus();
    }
  });
}
function applyConflictChoice(key:string, choice:ConflictChoice) {
  const existing=revisionConflicts.value[key];
  if(!existing)return;
  const updated:RevisionConflict={...existing,choice};
  revisionConflicts.value={...revisionConflicts.value,[key]:updated};
  if(choice==='accept_current') {
    const nextDrafts={...drafts.value};
    delete nextDrafts[key];
    drafts.value=nextDrafts;
    if(existing.currentValue) {
      patches.value={...patches.value,[key]:existing.currentValue};
    }
  } else if(choice==='keep_entered') {
    drafts.value={...drafts.value,[key]:existing.enteredValue};
  }
}
function returnToConflictVersion() {
  void nextTick(()=>{
    conflictPanelEl.value?.querySelector<HTMLElement>('[data-af-conflict-keep], [data-af-conflict-accept], button')?.focus();
  });
}
function clearPasteError() {
  pasteErrors.value=[];
  pasteRawText.value='';
  lastPasteCommand.value=null;
  error.value='';
}
async function sendPaste(seq:number, payload:{clientOpId?:string; command:Omit<PasteEdit,'clientOpId'>; normalizedCells:Record<string,string>; expectedRevision:string; rawTsv:string}) {
  const clientOpId=payload.clientOpId ?? operationId();
  const body:PasteEdit={
    ...payload.command,
    clientOpId,
    ...(props.documentId ? {documentId:props.documentId} : {}),
    ...(props.instanceId ? {instanceId:props.instanceId} : {}),
    ...(props.schemaId ? {schemaId:props.schemaId} : {}),
    expectedRevision:payload.expectedRevision,
  };
  const keys=Object.keys(payload.normalizedCells);
  lastPasteCommand.value={...payload,clientOpId};
  try {
    const result=props.transport?.paste
      ? await props.transport.paste(body)
      : await request<Delta>('ui/form-preview',body,undefined,edits.signal);
    if(result.ackClientOpId!==clientOpId) throw Error('ack_mismatch');
    const serverRev=
      'currentRevision' in result && result.currentRevision!==undefined
        ? String(result.currentRevision)
        : 'revision' in result && result.revision!==undefined
          ? String(result.revision)
          : undefined;
    if(serverRev!==undefined && serverRev!==payload.expectedRevision) {
      const serverValues:Record<string,unknown>={};
      for(const p of result.patch) {
        if('path' in p && typeof p.path==='string') {
          const m=/^\/rows\/([^/]+)\/(?:cells\/)?([^/]+)$/.exec(p.path);
          if(m) serverValues[`${m[1]}:${m[2]}`]=p.value;
        }
      }
      const list=buildRevisionConflicts(payload.normalizedCells,serverValues,payload.expectedRevision,serverRev,revisionConflicts.value);
      const map:Record<string,RevisionConflict>={...revisionConflicts.value};
      for(const c of list) map[c.key]=c;
      revisionConflicts.value=map;
      error.value=`Конфликт версии строки (${payload.expectedRevision} → ${serverRev}). Выберите значение.`;
      focusErrorElement();
      return;
    }
    const update={...patches.value}, local={...drafts.value};
    if(result.total!==undefined) serverTotal.value=result.total;
    const patchList=result.patch.map((p,i)=>({
      path:'path' in p && typeof p.path==='string' ? p.path : (keys[i] ?? ''),
      value:p.value,
    }));
    fence.accept(seq,patchList,(key,value)=>{
      update[key]=value;
      delete local[key];
    });
    patches.value=update;
    drafts.value=local;
    const nextConflicts={...revisionConflicts.value};
    for(const k of keys) delete nextConflicts[k];
    revisionConflicts.value=nextConflicts;
    pasteErrors.value=[];
    pasteRawText.value='';
    lastPasteCommand.value=null;
    error.value='';
  } catch(e) {
    if(edits.signal.aborted)return;
    const meta=extractErrorMeta(e);
    if(meta.status===409 || meta.currentRevision!==undefined) {
      const serverRev=meta.currentRevision ?? 'updated';
      const list=buildRevisionConflicts(payload.normalizedCells,meta.currentValues,payload.expectedRevision,serverRev,revisionConflicts.value);
      const map:Record<string,RevisionConflict>={...revisionConflicts.value};
      for(const c of list) map[c.key]=c;
      revisionConflicts.value=map;
      error.value=meta.message || `Конфликт версии строки (${payload.expectedRevision} → ${serverRev}). Выберите значение.`;
      focusErrorElement();
      return;
    }
    if(meta.status===401 || meta.status===403) {
      denied.value=true;
      page.value=undefined;
      error.value='Недостаточно прав для изменения строк.';
      focusErrorElement();
      return;
    }
    if(meta.status===422 && e instanceof Error && 'rowIndex' in e && typeof (e as {rowIndex?:unknown}).rowIndex==='number') {
      const rej=e as {rowIndex:number; rowId?:string; column?:string; rawCell?:string; rawTsv?:string};
      const rowId=rej.rowId ?? payload.command.rows[rej.rowIndex-1] ?? '';
      const column=rej.column ?? payload.command.columns[0] ?? '';
      pasteRawText.value=rej.rawTsv ?? payload.rawTsv;
      pasteErrors.value=[{
        rowIndex:Math.max(0,rej.rowIndex-1),
        colIndex:Math.max(0,payload.command.columns.indexOf(column)),
        rowId,
        column,
        rawValue:rej.rawCell ?? '',
        reason:meta.message || 'Ошибка проверки вставки',
      }];
      lastPasteCommand.value=null;
      error.value=meta.message || `Вставка отменена: строка ${rej.rowIndex}, колонка ${column}. Применено 0 строк.`;
      focusErrorElement(rowId,column);
      return;
    }
    // Preserve raw pasted text and drafts on 503/network failure so retry never loses work.
    pasteRawText.value=payload.rawTsv;
    error.value=meta.status===503
      ? 'Сервис временно недоступен. Вставка сохранена — повторите попытку.'
      : 'Правка не подтверждена. Исходный текст вставки сохранён.';
    focusErrorElement();
  }
}
async function retryPaste() {
  const payload=lastPasteCommand.value;
  if(!payload)return;
  const keys=Object.keys(payload.normalizedCells);
  // Reuse the same clientOpId for idempotent retry after 503/unknown outcome.
  await sendPaste(fence.issue(keys),{...payload,clientOpId:payload.clientOpId,expectedRevision:currentRevision.value});
}
async function send(seq:number, key:string, rawDraft:string, body:Omit<Edit,'clientOpId'>) {
  const clientOpId=operationId();
  const payload:Edit={
    ...body,
    clientOpId,
    ...(props.documentId ? {documentId:props.documentId} : {}),
    ...(props.instanceId ? {instanceId:props.instanceId} : {}),
    ...(props.schemaId ? {schemaId:props.schemaId} : {}),
  };
  inFlightEdits.set(key,{seq,draft:rawDraft,clientOpId});
  try {
    const result:Receipt=props.transport?.edit
      ? await props.transport.edit(payload)
      : await request<Delta>('ui/form-preview',payload,undefined,edits.signal);
    if(inFlightEdits.get(key)?.clientOpId===clientOpId) inFlightEdits.delete(key);
    if(result.ackClientOpId!==clientOpId) return;
    if((fence.pendingFieldSeq.get(key)??0)>seq) return;
    if(result.total!==undefined) serverTotal.value=result.total;
    const update={...patches.value}, local={...drafts.value};
    const patchList=result.patch.map(p=>({path:p.path ?? `/rows/${body.rowId}/${body.field}`,value:p.value}));
    fence.accept(seq,patchList,(k,value)=>{
      update[k]=value;
      delete local[k];
    });
    patches.value=update;
    drafts.value=local;
    committedEdits.set(key,rawDraft);
    cellErrorAnnouncement.value='';
    error.value='';
  } catch(e) {
    if(inFlightEdits.get(key)?.clientOpId===clientOpId) inFlightEdits.delete(key);
    if(edits.signal.aborted)return;
    const pendingSeq=fence.pendingFieldSeq.get(key);
    if(pendingSeq!==undefined && pendingSeq!==seq)return;
    const meta=extractErrorMeta(e);
    if(meta.status===401 || meta.status===403) {
      denied.value=true;
      page.value=undefined;
      error.value='Недостаточно прав для изменения строк.';
      return;
    }
    if(meta.status===409 || meta.currentRevision!==undefined) {
      const serverRev=meta.currentRevision ?? 'updated';
      const list=buildRevisionConflicts({[key]:rawDraft},meta.currentValues,currentRevision.value,serverRev,revisionConflicts.value);
      const map:Record<string,RevisionConflict>={...revisionConflicts.value};
      for(const c of list) map[c.key]=c;
      revisionConflicts.value=map;
      error.value=meta.message || `Конфликт версии строки (${currentRevision.value} → ${serverRev}). Выберите значение.`;
      return;
    }
    const colTitle=props.columns.find(c=>c.key===body.field)?.title ?? body.field;
    const msg=`Строка ${body.rowId}, поле ${colTitle}: правка не подтверждена. Проверьте ввод и повторите.`;
    cellErrorAnnouncement.value=msg;
    error.value=msg;
  }
}
function input(rowId:string,field:string,event:Event) {
  const key=rowId+':'+field;
  const value=(event.target as HTMLInputElement).value;
  drafts.value={...drafts.value,[key]:value};
  committedEdits.delete(key);
  clearTimeout(timers.get(key));
  const seq=fence.issue([key]);
  if((event as InputEvent).isComposing) { timers.delete(key); return; }
  const col=props.columns.find(c=>c.key===field);
  if(col?.fieldKind==='ref') { timers.delete(key); return; }
  timers.set(key,setTimeout(()=>flush(rowId,field,seq,'debounce'),50));
}
function flush(rowId:string,field:string,seq?:number,reason:'enter'|'blur'|'debounce'='blur') {
  const key=rowId+':'+field;
  const hadTimer=timers.has(key);
  if(hadTimer) { clearTimeout(timers.get(key)); timers.delete(key); }
  const col=props.columns.find(c=>c.key===field);
  if(col?.fieldKind==='ref') return;
  if(!(key in drafts.value)) return;
  const rawDraft=drafts.value[key]!;
  if(reason==='debounce' && !hadTimer) return;
  // Coalesce Enter + blur for the exact same unacknowledged or already committed draft into one op.
  const inflight=inFlightEdits.get(key);
  if(reason!=='debounce' && inflight && inflight.draft===rawDraft) return;
  if(reason!=='debounce' && committedEdits.get(key)===rawDraft) return;
  if(!rawDraft.trim()) {
    if(col?.required) {
      const msg=`Строка ${rowId}, поле ${col.title}: обязательное поле не заполнено.`;
      cellErrorAnnouncement.value=msg;
      error.value=msg;
      focusErrorElement(rowId,field);
    }
    return;
  }
  if(!currency.value) {
    const msg=`Строка ${rowId}, поле ${col?.title ?? field}: не указана валюта документа.`;
    cellErrorAnnouncement.value=msg;
    error.value=msg;
    return;
  }
  try {
    const value=decimal(rawDraft,currency.value);
    cellErrorAnnouncement.value='';
    error.value='';
    const opSeq=seq ?? fence.pendingFieldSeq.get(key) ?? fence.issue([key]);
    void send(opSeq,key,rawDraft,{rowId,field,value});
  } catch(e) {
    const reasonText=e instanceof Error ? e.message : 'Некорректная сумма';
    const msg=`Строка ${rowId}, поле ${col?.title ?? field}: ${reasonText}.`;
    cellErrorAnnouncement.value=msg;
    error.value=msg;
  }
}
async function runGridLookup(query:string) {
  const cur=activeLookup.value;
  if(!cur || !props.lookup) return;
  lookupAbort?.abort();
  const controller=new AbortController();
  lookupAbort=controller;
  const ver=++lookupVersion;
  activeLookup.value={...cur,query,loading:true,error:'',version:ver};
  try {
    const options=await props.lookup({fieldId:cur.field,basisValue:cur.rowId,query,version:ver,signal:controller.signal});
    if(controller.signal.aborted || lookupVersion!==ver || !activeLookup.value) return;
    activeLookup.value={...activeLookup.value,loading:false,options,error:''};
  } catch {
    if(controller.signal.aborted || lookupVersion!==ver || !activeLookup.value) return;
    activeLookup.value={...activeLookup.value,loading:false,options:[],error:'Не удалось загрузить список выбора. Повторите попытку.'};
  }
}
function openGridLookup(rowId:string, col:Column, triggerEl:HTMLElement|null) {
  if(!props.lookup) return;
  const key=rowId+':'+col.key;
  const query=drafts.value[key] ?? '';
  activeLookup.value={rowId,field:col.key,colTitle:col.title,query,loading:false,error:'',options:[],triggerEl,version:lookupVersion};
  void nextTick(()=>lookupSearchEl.value?.focus());
  void runGridLookup(query);
}
function closeGridLookup() {
  const trigger=activeLookup.value?.triggerEl ?? null;
  lookupAbort?.abort();
  lookupVersion++;
  activeLookup.value=null;
  void nextTick(()=>trigger?.focus());
}
function pickGridLookupOption(option:LookupOption) {
  const cur=activeLookup.value;
  if(!cur) return;
  const key=cur.rowId+':'+cur.field;
  drafts.value={...drafts.value,[key]:option.label};
  patches.value={...patches.value,[key]:option.label};
  closeGridLookup();
}
function paste(e:ClipboardEvent,row:number,col:number) {
  if(!currency.value || !e.clipboardData)return;
  const raw=e.clipboardData.getData('text/plain');
  const maxRows=props.maxPasteRows ?? LEGACY_MAX_PASTE_ROWS;
  const result=validatePasteRange(
    raw,
    rows.value.slice(row,row+maxRows).map(r=>r.key.ulid),
    props.columns.slice(col),
    currency.value,
    maxRows,
  );
  if(!result.ok) {
    // Reject the entire paste atomically: apply zero cells, keep raw text, focus the error.
    pasteRawText.value=result.rawTsv;
    pasteErrors.value=result.errors;
    lastPasteCommand.value=null;
    error.value=result.summary;
    const first=result.errors[0];
    focusErrorElement(first?.rowId,first?.column);
    return;
  }
  const keys=Object.keys(result.normalizedCells);
  for(const key of keys) { clearTimeout(timers.get(key)); timers.delete(key); }
  // Store entered drafts outside virtualized row DOM so scroll/remount never drops them.
  drafts.value={...drafts.value,...result.normalizedCells};
  pasteErrors.value=[];
  pasteRawText.value=result.rawTsv;
  error.value='';
  fence.focusAnchor=undefined;
  // Fresh paste attempt always receives a new clientOpId (retries go through retryPaste).
  void sendPaste(fence.issue(keys),{
    clientOpId:operationId(),
    command:result.command,
    normalizedCells:result.normalizedCells,
    expectedRevision:currentRevision.value,
    rawTsv:result.rawTsv,
  });
}
async function focusCell(row:number,col:number) {
  const view=viewport.value;
  if(!view || !rows.value.length)return;
  row=Math.max(0,Math.min(row,rows.value.length-1));
  col=Math.max(0,Math.min(col,props.columns.length-1));
  const top=scaler.value.logical(view.scrollTop);
  const target=row*height.value;
  if(target<top || target+height.value>top+view.clientHeight) {
    const offset=scaler.value.physical(row);
    if(view.scrollTop!==offset) {
      view.scrollTop=offset;
      await new Promise<void>(resolve=>requestAnimationFrame(()=>resolve()));
    }
  }
  await nextTick();
  view.querySelectorAll<HTMLElement>('[aria-rowindex="'+(row+2)+'"] [role=gridcell]')[col]?.focus({preventScroll:true});
}
function keys(e:KeyboardEvent) {
  if(e.isComposing)return;
  if(e.altKey && e.code==='KeyD'){e.preventDefault();void density();return;}
  if(e.key==='Escape' && activeLookup.value) {
    e.preventDefault();
    e.stopPropagation();
    closeGridLookup();
    return;
  }
  if(e.target instanceof HTMLInputElement) {
    const cell=e.target.closest<HTMLElement>('[role=gridcell]');
    const elId=cell?.getAttribute('data-ui-element-id') ?? '';
    const sep=elId.indexOf(':');
    const rowId=sep>=0 ? elId.slice(0,sep) : '';
    const field=sep>=0 ? elId.slice(sep+1) : '';
    if(e.key==='F4' && props.lookup && rowId && field) {
      const col=props.columns.find(c=>c.key===field);
      if(col) { e.preventDefault(); openGridLookup(rowId,col,e.target); }
      return;
    }
    if(e.code==='Enter') {
      e.preventDefault();
      if(rowId && field) flush(rowId,field,undefined,'enter');
      cell?.focus();
      return;
    }
    if(e.key==='Escape' && rowId && field) {
      e.preventDefault();
      const key=rowId+':'+field;
      clearTimeout(timers.get(key));
      timers.delete(key);
      if(inFlightEdits.has(key)) {
        cellErrorAnnouncement.value=`Строка ${rowId}, поле ${field}: запрос уже отправлен — проверьте исход операции.`;
        error.value=cellErrorAnnouncement.value;
      } else {
        const nextDrafts={...drafts.value};
        delete nextDrafts[key];
        drafts.value=nextDrafts;
        cellErrorAnnouncement.value='';
        error.value='';
      }
      cell?.focus();
      return;
    }
    return;
  }
  if(!(e.target instanceof HTMLElement) ||
     !e.target.matches('[role=gridcell],[role=grid]'))return;
  const cell=e.target.closest<HTMLElement>('[role=gridcell]');
  const row=Number(cell?.parentElement?.getAttribute('aria-rowindex')??2)-2;
  const col=cell ? Array.from(cell.parentElement!.children).indexOf(cell) : 0;
  switch(e.code) {
    case 'ArrowDown': void focusCell(row+1,col);break;
    case 'ArrowUp': void focusCell(row-1,col);break;
    case 'ArrowLeft': void focusCell(row,col-1);break;
    case 'ArrowRight': void focusCell(row,col+1);break;
    case 'Home': void focusCell(e.ctrlKey?0:row,0);break;
    case 'End': void focusCell(e.ctrlKey?rows.value.length-1:row,props.columns.length-1);break;
    case 'PageDown': if(page.value?.cursor)index.value++;else void focusCell(row+Math.floor(560/height.value),col);break;
    case 'PageUp': if(index.value)index.value--;else void focusCell(row-Math.floor(560/height.value),col);break;
    case 'Enter': case 'F2': cell?.querySelector('input')?.focus();break;
    case 'F4': {
      const targetCol=props.columns[col];
      const targetRow=rows.value[row];
      if(props.lookup && targetCol && targetRow) {
        openGridLookup(targetRow.key.ulid,targetCol,cell);
      }
      break;
    }
    case 'KeyC':
      if(!(e.ctrlKey||e.metaKey)||!cell)return;
      void navigator.clipboard.writeText(cell.querySelector('input')?.value??cell.innerText);
      break;
    default:return;
  }
  e.preventDefault();
}
</script>

<template>
  <section @keydown="keys">
    <button type="button" :aria-pressed="height===28" @click="density">Плотность · {{height}} px</button>
    <button v-if="filters && columns.some(c=>c.key==='date') && !columns.some(c=>c.editable)"
      :aria-pressed="pivot" @click="pivot=!pivot">Date pivot</button>
    <p v-if="error" role="alert" data-af-grid-error :data-af-cell-error="cellErrorAnnouncement ? 'true' : undefined">{{error}}</p>
    <section v-if="pasteErrors.length || pasteRawText" ref="errorPanelEl" role="alert" aria-label="Ошибка вставки"
      data-af-paste-error-panel class="af-paste-panel">
      <ul v-if="pasteErrors.length" data-af-paste-errors>
        <li v-for="err in pasteErrors" :key="`${err.rowId}:${err.column}`" :data-af-paste-error-cell="`${err.rowId}:${err.column}`">
          Строка {{err.rowIndex + 1}}, колонка {{err.column}}: «{{err.rawValue}}» — {{err.reason}}
          <button type="button" :data-af-paste-jump="`${err.rowId}:${err.column}`" @click="focusErrorElement(err.rowId,err.column)">
            Перейти к ячейке
          </button>
        </li>
      </ul>
      <label v-if="pasteRawText">Исходный текст вставки
        <textarea readonly data-af-paste-raw :value="pasteRawText"/>
      </label>
      <div class="af-paste-actions">
        <button v-if="canRetryPaste" type="button" data-af-paste-retry @click="retryPaste">Повторить вставку</button>
        <button v-if="conflictList.length" type="button" data-af-conflict-return @click="returnToConflictVersion">
          Вернуться к выбору версии
        </button>
        <button type="button" data-af-paste-dismiss @click="clearPasteError">Скрыть</button>
      </div>
    </section>
    <section v-if="conflictList.length" ref="conflictPanelEl" role="alert" aria-label="Конфликт версии строки"
      data-af-conflict-panel class="af-paste-panel">
      <article v-for="item in conflictList" :key="item.key" :data-af-conflict-item="item.key" :data-choice="item.choice">
        <p>{{item.rowId}} · {{item.field}}: {{item.reason}}</p>
        <p>Введено: <strong data-af-conflict-entered>{{item.enteredValue}}</strong> · Текущее: <strong data-af-conflict-current>{{item.currentValue || '—'}}</strong></p>
        <div class="af-paste-actions">
          <button type="button" data-af-conflict-keep :aria-pressed="item.choice==='keep_entered'"
            @click="applyConflictChoice(item.key,'keep_entered')">Оставить введённое</button>
          <button type="button" data-af-conflict-accept :aria-pressed="item.choice==='accept_current'"
            @click="applyConflictChoice(item.key,'accept_current')">Принять текущее</button>
        </div>
      </article>
    </section>
    <section v-if="activeLookup" role="dialog" :aria-label="`Выбор: ${activeLookup.colTitle}`"
      data-af-grid-lookup-dialog class="af-paste-panel" @keydown.esc.stop.prevent="closeGridLookup">
      <label>Поиск: {{activeLookup.colTitle}}
        <input ref="lookupSearchEl" type="search" data-af-grid-lookup-search :value="activeLookup.query"
          @input="runGridLookup(($event.target as HTMLInputElement).value)">
      </label>
      <p v-if="activeLookup.loading" role="status">Загрузка…</p>
      <div v-else-if="activeLookup.error" role="alert">
        <span>{{activeLookup.error}}</span>
        <button type="button" data-af-grid-lookup-retry @click="runGridLookup(activeLookup.query)">Повторить</button>
      </div>
      <ul v-else-if="activeLookup.options.length" role="listbox" :aria-label="`Варианты: ${activeLookup.colTitle}`">
        <li v-for="opt in activeLookup.options" :key="opt.value" role="presentation">
          <button type="button" role="option" :data-af-grid-lookup-option="opt.value"
            @click="pickGridLookupOption(opt)">{{opt.label}}</button>
        </li>
      </ul>
      <p v-else role="status">Ничего не найдено</p>
      <button type="button" data-af-grid-lookup-cancel @click="closeGridLookup">Отмена</button>
    </section>
    <div role="grid" :aria-rowcount="rows.length+1" tabindex="0">
      <div role="row"><strong v-for="c in columns" :key="c.key" role="columnheader">{{c.title}}</strong></div>
      <div ref="viewport" class="viewport">
        <div :style="{height:scaler.pixels+'px',position:'relative',overflow:'clip'}">
          <div v-for="(row,i) in displayed" :key="row.id" role="row" :aria-rowindex="items[i]!.index+2"
            v-memo="[row.original,items[i]!.start,shift,height,drafts,patches,columns]"
            :style="{position:'absolute',top:(items[i]!.start+shift)+'px',height:height+'px'}">
            <div v-for="(col,j) in columns" :key="col.key" role="gridcell" tabindex="-1"
              v-element="row.id+':'+col.key" :data-ui-element-id="row.id+':'+col.key">
              <button v-if="j===0 && row.original.cells.heading===row.id"
                :aria-expanded="!collapsed.has(row.id)" :style="{marginInlineStart:String(row.original.cells.depth)+'em',padding:0}"
                @click="toggle(row.id)">{{row.id}}</button>
              <span v-else-if="col.editable && col.fieldKind==='ref'" class="af-ref-cell">
                <input :aria-label="col.title" role="combobox" :aria-expanded="activeLookup?.rowId===row.id && activeLookup?.field===col.key"
                  :value="cell(row.original,col)" @input="input(row.id,col.key,$event)"
                  @focus="fence.focusAnchor={rowId:row.id,field:col.key}"
                  @blur="fence.focusAnchor=undefined">
                <button v-if="props.lookup" type="button" :data-af-grid-ref-open="row.id+':'+col.key"
                  @click="openGridLookup(row.id,col,$event.currentTarget as HTMLElement)">Выбрать</button>
              </span>
              <input v-else-if="col.editable && currency" :aria-label="col.title" inputmode="decimal"
                :value="cell(row.original,col)" @input="input(row.id,col.key,$event)"
                @focus="fence.focusAnchor={rowId:row.id,field:col.key}"
                @blur="fence.focusAnchor=undefined;flush(row.id,col.key,undefined,'blur')"
                @paste.prevent="paste($event,items[i]!.index,j)">
              <template v-else>{{cell(row.original,col)}}</template>
            </div>
          </div>
        </div>
      </div>
      <div v-for="(line,i) in footer" :key="i" role="row" aria-label="Итого">
        <strong v-for="c in columns" :key="c.key" role="gridcell">
          {{display(patches['/pinnedFooterRows/'+i+'/'+c.key] ?? line[c.key])}}
        </strong>
      </div>
    </div>
    <template v-if="filters">
      <button :disabled="!index" @click="index--">Назад</button>
      <button :disabled="!page?.cursor" @click="index++">Далее</button>
    </template>
  </section>
</template>

<style scoped>
.viewport {height:560px; overflow:auto; overflow-anchor:none}
[role=row] {display:flex; width:100%; align-items:center; border-bottom:1px solid color-mix(in srgb,currentColor 16%,transparent); font-variant-numeric:tabular-nums}
[role=row]>* {flex:1; min-width:0; padding-inline:8px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap}
input {height:24px; width:100%; padding:0 6px; margin:0}
.af-paste-panel {border:1px solid currentColor; border-radius:6px; padding:8px 12px; margin:6px 0}
.af-paste-panel textarea {width:100%; min-height:48px; box-sizing:border-box}
.af-paste-actions {display:flex; flex-wrap:wrap; gap:6px; margin-top:6px}
.af-ref-cell {display:inline-flex; gap:4px; align-items:center; width:100%}
.af-ref-cell input {flex:1; min-width:0}
</style>
