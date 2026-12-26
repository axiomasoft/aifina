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
  canonicalFilters,
  cellValuesEqual,
  clearSharedEditorStore,
  extractErrorMeta,
  filtersEqual,
  getSharedEditorStore,
  GridEditorStore,
  GridWindows,
  isAccessDeniedError,
  isSnapshotExpiredError,
  LEGACY_MAX_PASTE_ROWS,
  parseQty,
  replaceTsvCell,
  rowRevisionOf,
  sameGridScope,
  sortGridRows,
  validatePasteRange,
  type ConflictChoice,
  type Edit,
  type Filters,
  type FormTransport,
  type GridRow,
  type LocateRowResult,
  type PasteCellError,
  type PasteEdit,
  type PendingGridOp,
  type Receipt,
  type RefEdit,
  type RevisionConflict,
  type RowAbsenceReason,
  type SavedEditorState,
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
  rangeRowKeys?:readonly string[]|undefined;
  sortField?:string|undefined;
  sortDir?:'asc'|'desc'|undefined;
  serverSort?:boolean|undefined;
  editorIdentity?:string|undefined;
  editorStore?:GridEditorStore|undefined;
}>();
const emit=defineEmits<{
  'restore-filters':[filters:Filters];
  'sort-change':[field:string,dir:'asc'|'desc'];
  'refresh-snapshot':[epoch:number];
}>();
const vElement=inject(registryKey,null)?.bind ?? {};
const scope=effectScope(true);
const error=ref(''), page=shallowRef<WindowPage>(), index=ref(0);
const viewport=shallowRef<HTMLElement>(), height=ref(props.rowHeightPx===28?28:44);
const errorPanelEl=shallowRef<HTMLElement>(), conflictPanelEl=shallowRef<HTMLElement>();
const pivot=ref(false),collapsed=ref(new Set<string>());
const denied=ref(false);
const localEpochOffset=ref(0);
const filterOverride=shallowRef<Filters|null>(null);
const effectiveFilters=computed<Filters|undefined>(()=>filterOverride.value ?? props.filters);
const sortableField=computed(()=>props.sortField ?? props.columns.find(c=>c.editable && c.fieldKind!=='ref')?.key ?? props.columns[0]?.key ?? '');
const sortDirection=ref<'asc'|'desc'>(props.sortDir ?? 'asc');
const sortApplied=ref(Boolean(props.sortDir));
const baselineFilters=shallowRef<Filters|null>(props.filters ? canonicalFilters(props.filters) : null);
const activeScopeKey=computed(()=>{
  const f=effectiveFilters.value;
  return [props.documentId??'',props.instanceId??'',props.gridSessionId??'',f?.accountId??'',f?.bookCode??'',f?.currency??''].join('::');
});
const localStore=new GridEditorStore();
const sharedStoreIdentity=computed(()=>{
  if(props.editorIdentity) return props.editorIdentity;
  if(props.gridSessionId) return props.gridSessionId;
  if(props.documentId && props.instanceId) return `${props.documentId}::${props.instanceId}`;
  const f=effectiveFilters.value;
  if(f) return `grid-scope::${props.schemaId??'default'}::${f.accountId}::${f.bookCode}::${f.currency}`;
  return '';
});
const store=computed<GridEditorStore>(()=>{
  if(props.editorStore) return props.editorStore;
  return sharedStoreIdentity.value ? getSharedEditorStore(sharedStoreIdentity.value) : localStore;
});
const knownMultiWindow=ref(false);
const isMultiWindow=computed(()=>Boolean(page.value?.cursor) || index.value>0 || knownMultiWindow.value);
const isMultiWindowSortUnavailable=computed(()=>isMultiWindow.value && !props.serverSort);
const rows=computed<GridRow[]>(()=>{
  if(denied.value)return [];
  const base=!page.value || !pivot.value
    ? (page.value?.rows ?? props.rows ?? [])
    : outline(page.value.rows,collapsed.value).map(row=>'label' in row
      ? {key:{ulid:row.label,sortKey:row.label},cells:{heading:row.label,depth:row.depth}}
      : row);
  // Real WindowRequest has deny_unknown_fields and no sort order parameters:
  // only sort locally when the entire dataset fits in one window and serverSort is false.
  if(sortApplied.value && sortableField.value && !pivot.value && !isMultiWindow.value && !props.serverSort) {
    return sortGridRows(base,sortableField.value,sortDirection.value);
  }
  return base;
});
function toggle(label:string) {
  if(!collapsed.value.delete(label))collapsed.value.add(label);
}
const currency=computed(()=>props.currency ?? effectiveFilters.value?.currency);
const localRevision=ref<string|null>(null);
const currentRevision=computed(()=>localRevision.value ?? String(page.value?.pinnedWatermark ?? props.revision ?? props.epoch ?? '0'));
watch(()=>props.revision,()=>{ localRevision.value=null; });
watch(()=>page.value?.pinnedWatermark,(next,prev)=>{ if(next!==prev) localRevision.value=null; });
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
const pasteStaging=shallowRef<Record<string,string>>({});
const patches=shallowRef<Record<string,unknown>>({});
const patchRevisions=new Map<string,string>();
const serverTotal=shallowRef<unknown>(undefined);
let serverTotalRevision:string|null=null;
const pasteRawText=ref('');
const pasteErrors=shallowRef<PasteCellError[]>([]);
const pasteErrorFixes=ref<Record<string,string>>({});
const pasteTargetRange=shallowRef<{row:number; col:number; rows:readonly string[]}|null>(null);
const lastPasteCommand=shallowRef<{clientOpId:string; command:Omit<PasteEdit,'clientOpId'>; normalizedCells:Record<string,string>; expectedRevision:string; rawTsv:string}|null>(null);
const revisionConflicts=ref<Record<string,RevisionConflict>>({});
const conflictList=computed(()=>Object.values(revisionConflicts.value));
const canRetryPaste=computed(()=>Boolean(lastPasteCommand.value && conflictList.value.length===0 && !denied.value));
const inFlightEdits=new Map<string,{seq:number; draft:string; clientOpId:string}>();
const committedEdits=new Map<string,string>();
const committedMeta=new Map<string,{rowId:string; field:string; value:string; rawValue:unknown; revision:string}>();
const pendingOps=shallowRef<Record<string,PendingGridOp>>({});
const recalcInFlight=new Set<string>();
const savedEditor=shallowRef<SavedEditorState|null>(null);
let lastAcceptedTotalSeq=0;
let lastAcceptedServerSeq=0;
let accessEpoch=0;
let pasteGen=0;
let skipNextIndexWatch=false;
let reconcilingPending=false;
const rowStatus=shallowRef<{
  reason:RowAbsenceReason;
  rowId:string;
  field:string;
  draft:string;
  message:string;
  baseRevision:string;
  currentRevision?:string|undefined;
  resumeFromWindow?:number|undefined;
  scannedWindows?:number|undefined;
}|null>(null);
const cellErrorAnnouncement=ref('');
const activeLookup=shallowRef<{
  rowId:string; field:string; colTitle:string; query:string; loading:boolean; error:string;
  options:readonly LookupOption[]; triggerEl:HTMLElement|null; version:number;
}|null>(null);
const lookupSearchEl=shallowRef<HTMLInputElement|null>(null);
let lookupAbort:AbortController|null=null;
let lookupVersion=0;
let activeWindows:GridWindows|null=null;
let loadGen=0;
let lastObservedFilters:Filters|null=props.filters ? canonicalFilters(props.filters) : null;
let lastScopeKey=activeScopeKey.value;
const isFilteredFromBaseline=computed(()=>Boolean(
  effectiveFilters.value && baselineFilters.value && !filtersEqual(effectiveFilters.value,baselineFilters.value),
));

function persistEditorState() {
  if(denied.value) return;
  store.value.save({
    scopeKey:activeScopeKey.value,
    savedEditor:savedEditor.value,
    drafts:drafts.value,
    baselineFilters:baselineFilters.value,
    pendingOps:pendingOps.value,
    revisionConflicts:revisionConflicts.value,
    rawPasteText:pasteRawText.value,
  });
}

function hydrateEditorState(scopeKey:string) {
  const snap=store.value.get(scopeKey);
  if(!snap) return;
  if(snap.baselineFilters && !baselineFilters.value) baselineFilters.value=snap.baselineFilters;
  if(Object.keys(snap.drafts).length) drafts.value={...snap.drafts};
  if(snap.savedEditor) savedEditor.value=snap.savedEditor;
  if(Object.keys(snap.pendingOps).length) pendingOps.value={...snap.pendingOps};
  if(Object.keys(snap.revisionConflicts).length) revisionConflicts.value={...snap.revisionConflicts};
  if(snap.rawPasteText) pasteRawText.value=snap.rawPasteText;
}

function clearAllScopeData(wipeShared=false, clearStoreKey:string|null|undefined=activeScopeKey.value) {
  accessEpoch++;
  pasteGen++;
  activeWindows?.cancelPending();
  loadGen++;
  timers.forEach(t=>clearTimeout(t));
  timers.clear();
  lookupAbort?.abort();
  activeLookup.value=null;
  inFlightEdits.clear();
  committedEdits.clear();
  committedMeta.clear();
  recalcInFlight.clear();
  page.value=undefined;
  knownMultiWindow.value=false;
  drafts.value={};
  pasteStaging.value={};
  patches.value={};
  patchRevisions.clear();
  serverTotal.value=undefined;
  serverTotalRevision=null;
  lastAcceptedTotalSeq=0;
  lastAcceptedServerSeq=0;
  localRevision.value=null;
  pasteRawText.value='';
  pasteErrors.value=[];
  pasteErrorFixes.value={};
  pasteTargetRange.value=null;
  lastPasteCommand.value=null;
  revisionConflicts.value={};
  pendingOps.value={};
  savedEditor.value=null;
  rowStatus.value=null;
  cellErrorAnnouncement.value='';
  fence.focusAnchor=undefined;
  if(clearStoreKey) {
    store.value.clear(clearStoreKey);
  }
  if(wipeShared && sharedStoreIdentity.value) {
    clearSharedEditorStore(sharedStoreIdentity.value);
  }
}

function acceptServerTotal(localSeq:number, result:Receipt):boolean {
  const srvSeq=typeof result.sequence==='number' ? result.sequence : undefined;
  if(srvSeq!==undefined) {
    if(srvSeq<lastAcceptedServerSeq) return false;
    if(srvSeq===lastAcceptedServerSeq && localSeq<lastAcceptedTotalSeq) return false;
    lastAcceptedServerSeq=srvSeq;
    lastAcceptedTotalSeq=Math.max(lastAcceptedTotalSeq,localSeq);
  } else {
    if(localSeq<lastAcceptedTotalSeq) return false;
    lastAcceptedTotalSeq=localSeq;
  }
  if(result.total!==undefined) {
    serverTotal.value=result.total;
    serverTotalRevision=result.revision!==undefined ? String(result.revision) : currentRevision.value;
  }
  return true;
}

function filterFooterPatches(localSeq:number, result:Receipt, list:{path:string; value:unknown}[]) {
  const allowFooter=acceptServerTotal(localSeq,result);
  return allowFooter ? list : list.filter(p=>!p.path.startsWith('/pinnedFooterRows/'));
}

function denyAccess(message:string) {
  const prevStoreKey=lastScopeKey;
  denied.value=true;
  activeWindows?.revoke();
  clearAllScopeData(true, prevStoreKey);
  if(index.value!==0) {
    skipNextIndexWatch=true;
    index.value=0;
  }
  error.value=message;
}

function isRowWriteBlocked(rowId:string, field:string):boolean {
  if(denied.value) return true;
  const key=rowId+':'+field;
  if(revisionConflicts.value[key]) return true;
  const status=rowStatus.value;
  if(status && status.rowId===rowId && (!status.field || status.field===field)) {
    return true;
  }
  return false;
}

function isPatchValidForRow(patchRev:string|undefined, rowRev:string):boolean {
  if(patchRev===undefined || patchRev===rowRev) return true;
  if(/^\d+$/.test(patchRev) && /^\d+$/.test(rowRev)) {
    return BigInt(patchRev)>BigInt(rowRev);
  }
  return false;
}

function reconcilePatchesWithPage(nextPage:WindowPage) {
  if(serverTotalRevision!==null && !isPatchValidForRow(serverTotalRevision,nextPage.pinnedWatermark)) {
    serverTotal.value=undefined;
    serverTotalRevision=null;
    const nextPatches={...patches.value};
    let changed=false;
    for(const k of Object.keys(nextPatches)) {
      if(k.startsWith('/pinnedFooterRows')) {
        delete nextPatches[k];
        patchRevisions.delete(k);
        changed=true;
      }
    }
    if(changed) patches.value=nextPatches;
  }
  const rowsById=new Map(nextPage.rows.map(r=>[r.key.ulid,r]));
  const nextPatches={...patches.value};
  let changed=false;
  for(const k of Object.keys(nextPatches)) {
    if(k.startsWith('/')) continue;
    const patchRev=patchRevisions.get(k);
    if(patchRev===undefined) continue;
    const sep=k.indexOf(':');
    const rowId=sep>=0 ? k.slice(0,sep) : k;
    const hit=rowsById.get(rowId);
    if(!hit) continue;
    const hitRev=rowRevisionOf(hit,nextPage.pinnedWatermark);
    if(!isPatchValidForRow(patchRev,hitRev)) {
      delete nextPatches[k];
      patchRevisions.delete(k);
      changed=true;
    }
  }
  if(changed) patches.value=nextPatches;
}

async function reconcileCommittedMeta(windows:GridWindows, nextPage:WindowPage, signal:AbortSignal, gen:number) {
  if(!committedMeta.size || savedEditor.value) return;
  const rowsById=new Map(nextPage.rows.map(r=>[r.key.ulid,r]));
  for(const [key,meta] of Array.from(committedMeta.entries())) {
    if(signal.aborted || gen!==loadGen || denied.value) return;
    const hit=rowsById.get(meta.rowId);
    if(hit) {
      const hitRev=rowRevisionOf(hit,nextPage.pinnedWatermark);
      if(hitRev===meta.revision) continue;
      const serverVal=hit.cells[meta.field];
      const nextPatches={...patches.value};
      if(key in nextPatches) {
        delete nextPatches[key];
        patchRevisions.delete(key);
        patches.value=nextPatches;
      }
      if(cellValuesEqual(serverVal,meta.rawValue)) {
        committedMeta.set(key,{...meta,revision:hitRev});
        continue;
      }
      // Server version diverged from the previously confirmed local edit -> show comparison without auto-write!
      committedEdits.delete(key);
      committedMeta.delete(key);
      savedEditor.value={rowId:meta.rowId,field:meta.field,draft:meta.value,baseRevision:meta.revision};
      applyLocateOutcome({
        status:'found',
        windowIndex:index.value,
        rowIndex:nextPage.rows.indexOf(hit),
        row:hit,
        revision:hitRev,
        versionChanged:true,
        page:nextPage,
      },savedEditor.value);
      return;
    }
    // Not in window 0 -> check if moved or deleted on the server.
    const outcome=await windows.locateRowByKey(meta.rowId,{
      expectedRevision:meta.revision,
      signal,
      maxWindows:16,
    });
    if(signal.aborted || gen!==loadGen || denied.value) return;
    if(outcome.status==='found') {
      const nextPatches={...patches.value};
      if(key in nextPatches) {
        delete nextPatches[key];
        patchRevisions.delete(key);
        patches.value=nextPatches;
      }
      const serverVal=outcome.row.cells[meta.field];
      if(!outcome.versionChanged || cellValuesEqual(serverVal,meta.rawValue)) {
        committedMeta.set(key,{...meta,revision:outcome.revision});
        continue;
      }
      committedEdits.delete(key);
      committedMeta.delete(key);
      savedEditor.value={rowId:meta.rowId,field:meta.field,draft:meta.value,baseRevision:meta.revision};
      applyLocateOutcome(outcome,savedEditor.value);
      return;
    }
    if(outcome.status==='deleted' || outcome.status==='snapshot_expired' || outcome.status==='search_exhausted' || outcome.status==='access_denied') {
      const nextPatches={...patches.value};
      if(key in nextPatches) {
        delete nextPatches[key];
        patchRevisions.delete(key);
        patches.value=nextPatches;
      }
      committedEdits.delete(key);
      committedMeta.delete(key);
      savedEditor.value={rowId:meta.rowId,field:meta.field,draft:meta.value,baseRevision:meta.revision};
      applyLocateOutcome(outcome,savedEditor.value);
      return;
    }
  }
}

async function reconcilePendingOp(op:PendingGridOp):Promise<'applied'|'unknown'|'unavailable'> {
  if(!props.transport?.queryAttemptOutcome || !props.documentId || !props.instanceId || denied.value) {
    return 'unavailable';
  }
  const attemptScope=activeScopeKey.value;
  const attemptAccess=accessEpoch;
  reconcilingPending=true;
  try {
    const resp=await props.transport.queryAttemptOutcome({
      kind:'QueryAttemptOutcome',
      documentId:props.documentId,
      instanceId:props.instanceId,
      clientOpId:op.clientOpId,
    });
    if(activeScopeKey.value!==attemptScope || accessEpoch!==attemptAccess || denied.value) return 'unavailable';
    if(resp.status!=='applied' || resp.ackClientOpId!==op.clientOpId) {
      return 'unknown';
    }
    const ackRev=resp.revision!==undefined ? String(resp.revision) : op.expectedRevision;
    const rawPatchList=resp.patch.map(p=>({path:p.path ?? `/rows/${op.rowId}/${op.field}`,value:p.value}));
    const opSeq=fence.issue([op.key]);
    const patchList=filterFooterPatches(opSeq,resp,rawPatchList);
    const update={...patches.value};
    const local={...drafts.value};
    let appliedValue:unknown=undefined;
    for(const p of patchList) {
      const m=/^\/rows\/([^/]+)\/(?:cells\/)?([^/]+)$/.exec(p.path);
      const targetKey=m ? `${m[1]}:${m[2]}` : p.path;
      update[targetKey]=p.value;
      patchRevisions.set(targetKey,ackRev);
      if(targetKey===op.key) {
        appliedValue=p.value;
        if(local[targetKey]===op.draft) delete local[targetKey];
      }
    }
    patches.value=update;
    drafts.value=local;
    if(resp.revision!==undefined) localRevision.value=String(resp.revision);
    const nextPending={...pendingOps.value};
    if(nextPending[op.key]?.clientOpId===op.clientOpId) delete nextPending[op.key];
    pendingOps.value=nextPending;
    if(savedEditor.value?.rowId===op.rowId && savedEditor.value.field===op.field && savedEditor.value.clientOpId===op.clientOpId) {
      savedEditor.value=null;
    }
    committedEdits.set(op.key,op.draft);
    if(appliedValue!==undefined) {
      committedMeta.set(op.key,{rowId:op.rowId,field:op.field,value:op.draft,rawValue:appliedValue,revision:ackRev});
    }
    error.value='';
    cellErrorAnnouncement.value='';
    persistEditorState();
    return 'applied';
  } catch(e) {
    if(activeScopeKey.value!==attemptScope || accessEpoch!==attemptAccess) return 'unavailable';
    if(isAccessDeniedError(e)) {
      denyAccess('Недостаточно прав для проверки операции.');
      return 'unavailable';
    }
    return 'unknown';
  } finally {
    reconcilingPending=false;
  }
}

async function reconcileAllPendingOps() {
  for(const op of Object.values(pendingOps.value)) {
    await reconcilePendingOp(op);
  }
}

function recordSavedEditor(rowId:string, field:string, draft:string, clientOpId?:string) {
  const existingRow=rows.value.find(r=>r.key.ulid===rowId);
  const baseRev=savedEditor.value?.rowId===rowId && savedEditor.value.field===field
    ? savedEditor.value.baseRevision
    : (existingRow ? rowRevisionOf(existingRow,currentRevision.value) : currentRevision.value);
  savedEditor.value={
    rowId,
    field,
    draft,
    baseRevision:baseRev,
    ...(clientOpId ? {clientOpId} : (savedEditor.value?.rowId===rowId && savedEditor.value.clientOpId ? {clientOpId:savedEditor.value.clientOpId} : {})),
    ...(baselineFilters.value ? {baselineFilters:canonicalFilters(baselineFilters.value)} : {}),
    sortDir:sortDirection.value,
  };
  persistEditorState();
}

function applyLocateOutcome(outcome:LocateRowResult, editor:SavedEditorState) {
  const key=editor.rowId+':'+editor.field;
  if(outcome.status==='cancelled') return;
  if(outcome.status==='access_denied') {
    denyAccess('Недостаточно прав для просмотра строк.');
    return;
  }
  if(outcome.status==='snapshot_expired') {
    clearTimeout(timers.get(key));
    timers.delete(key);
    fence.issue([key]);
    rowStatus.value={
      reason:'snapshot_expired',
      rowId:editor.rowId,
      field:editor.field,
      draft:editor.draft,
      baseRevision:editor.baseRevision,
      message:'Снимок данных устарел. Ввод сохранён — обновите снимок и перечитайте строку.',
    };
    error.value=rowStatus.value.message;
    persistEditorState();
    return;
  }
  if(outcome.status==='search_exhausted') {
    clearTimeout(timers.get(key));
    timers.delete(key);
    fence.issue([key]);
    rowStatus.value={
      reason:'search_exhausted',
      rowId:editor.rowId,
      field:editor.field,
      draft:editor.draft,
      baseRevision:editor.baseRevision,
      currentRevision:outcome.revision,
      resumeFromWindow:outcome.scannedWindows,
      scannedWindows:outcome.scannedWindows,
      message:`Строка ${editor.rowId} не найдена в первых ${outcome.scannedWindows} окнах. Обход не завершён — продолжите поиск.`,
    };
    error.value=rowStatus.value.message;
    persistEditorState();
    return;
  }
  if(outcome.status==='deleted') {
    clearTimeout(timers.get(key));
    timers.delete(key);
    fence.issue([key]);
    if(isFilteredFromBaseline.value) {
      rowStatus.value={
        reason:'hidden_by_filter',
        rowId:editor.rowId,
        field:editor.field,
        draft:editor.draft,
        baseRevision:editor.baseRevision,
        currentRevision:outcome.revision,
        message:`Строка ${editor.rowId} скрыта текущим фильтром. Ввод сохранён.`,
      };
      error.value=rowStatus.value.message;
    } else {
      rowStatus.value={
        reason:'deleted',
        rowId:editor.rowId,
        field:editor.field,
        draft:editor.draft,
        baseRevision:editor.baseRevision,
        currentRevision:outcome.revision,
        message:`Строка ${editor.rowId} удалена на другом устройстве. Сравните значения — автоматическая запись в соседнюю строку заблокирована.`,
      };
      revisionConflicts.value={
        ...revisionConflicts.value,
        [key]:{
          key,
          rowId:editor.rowId,
          field:editor.field,
          enteredValue:editor.draft,
          currentValue:'удалена',
          expectedRevision:editor.baseRevision,
          currentRevision:outcome.revision,
          choice:'pending',
          reason:`Строка удалена (ревизия ${editor.baseRevision} → ${outcome.revision}).`,
          deleted:true,
        },
      };
      error.value=rowStatus.value.message;
    }
    persistEditorState();
    return;
  }
  // Found!
  reconcilePatchesWithPage(outcome.page);
  page.value=outcome.page;
  if(outcome.page.cursor || outcome.windowIndex>0) knownMultiWindow.value=true;
  if(index.value!==outcome.windowIndex) {
    skipNextIndexWatch=true;
    index.value=outcome.windowIndex;
  }
  const serverCell=outcome.row.cells[editor.field];
  const serverText=serverCell===undefined ? '' : display(serverCell,false);
  if(outcome.versionChanged) {
    clearTimeout(timers.get(key));
    timers.delete(key);
    fence.issue([key]);
    rowStatus.value={
      reason:'version_changed',
      rowId:editor.rowId,
      field:editor.field,
      draft:editor.draft,
      baseRevision:editor.baseRevision,
      currentRevision:outcome.revision,
      message:`Версия строки ${editor.rowId} изменилась (${editor.baseRevision} → ${outcome.revision}). Требуется новый расчёт.`,
    };
    const prev=revisionConflicts.value[key];
    revisionConflicts.value={
      ...revisionConflicts.value,
      [key]:{
        key,
        rowId:editor.rowId,
        field:editor.field,
        enteredValue:drafts.value[key] ?? editor.draft,
        currentValue:serverText,
        expectedRevision:editor.baseRevision,
        currentRevision:outcome.revision,
        choice:prev?.choice ?? 'pending',
        reason:`Ревизия изменилась (${editor.baseRevision} → ${outcome.revision}). Выберите версию значения.`,
      },
    };
    error.value=rowStatus.value.message;
  } else {
    rowStatus.value=null;
    error.value='';
    const nextConflicts={...revisionConflicts.value};
    delete nextConflicts[key];
    revisionConflicts.value=nextConflicts;
    if(drafts.value[key]===undefined && editor.draft) {
      drafts.value={...drafts.value,[key]:editor.draft};
    }
    void nextTick(()=>{
      const rIdx=rows.value.findIndex(r=>r.key.ulid===editor.rowId);
      const cIdx=props.columns.findIndex(c=>c.key===editor.field);
      if(rIdx>=0 && cIdx>=0) void focusCell(rIdx,cIdx);
    });
  }
  persistEditorState();
}

function clearFilterAndRestore() {
  if(denied.value || !baselineFilters.value) return;
  const target=canonicalFilters(baselineFilters.value);
  filterOverride.value=target;
  activeWindows?.cancelPending();
  loadGen++;
  localEpochOffset.value++;
  index.value=0;
  rowStatus.value=null;
  error.value='';
  emit('restore-filters',target);
}

function refreshSnapshot() {
  if(denied.value) return;
  activeWindows?.cancelPending();
  loadGen++;
  localEpochOffset.value++;
  index.value=0;
  error.value='';
  emit('refresh-snapshot',(props.epoch??0)+localEpochOffset.value);
}

async function continueRowSearch() {
  if(denied.value || !activeWindows || !savedEditor.value || rowStatus.value?.reason!=='search_exhausted') return;
  const editor=savedEditor.value;
  const resume=rowStatus.value.resumeFromWindow ?? 0;
  const gen=++loadGen;
  const outcome=await activeWindows.locateRowByKey(editor.rowId,{
    expectedRevision:editor.baseRevision,
    resumeFromWindow:resume,
    maxWindows:16,
  });
  if(gen!==loadGen) return;
  if(outcome.status==='search_exhausted') {
    applyLocateOutcome({...outcome,scannedWindows:resume+outcome.scannedWindows},editor);
    return;
  }
  applyLocateOutcome(outcome,editor);
}

function toggleSortDirection() {
  if(denied.value || !sortableField.value || isMultiWindowSortUnavailable.value) return;
  const nextDir:('asc'|'desc')=sortDirection.value==='asc'?'desc':'asc';
  sortDirection.value=nextDir;
  sortApplied.value=true;
  if(savedEditor.value) {
    savedEditor.value={...savedEditor.value,sortDir:nextDir};
    persistEditorState();
  }
  emit('sort-change',sortableField.value,nextDir);
  if(effectiveFilters.value) {
    activeWindows?.cancelPending();
    loadGen++;
    localEpochOffset.value++;
    if(index.value!==0) {
      skipNextIndexWatch=true;
      index.value=0;
    }
  } else if(savedEditor.value) {
    const editor=savedEditor.value;
    void nextTick(()=>{
      const rIdx=rows.value.findIndex(r=>r.key.ulid===editor.rowId);
      const cIdx=props.columns.findIndex(c=>c.key===editor.field);
      if(rIdx>=0 && cIdx>=0) void focusCell(rIdx,cIdx);
    });
  }
}

function dismissDeletedOrStatus(key?:string) {
  const targetKey=key ?? (rowStatus.value ? `${rowStatus.value.rowId}:${rowStatus.value.field}` : '');
  if(targetKey) {
    const nextDrafts={...drafts.value};
    delete nextDrafts[targetKey];
    drafts.value=nextDrafts;
    const nextConflicts={...revisionConflicts.value};
    delete nextConflicts[targetKey];
    revisionConflicts.value=nextConflicts;
    const nextPending={...pendingOps.value};
    delete nextPending[targetKey];
    pendingOps.value=nextPending;
    if(savedEditor.value && `${savedEditor.value.rowId}:${savedEditor.value.field}`===targetKey) {
      savedEditor.value=null;
    }
  }
  rowStatus.value=null;
  error.value='';
  persistEditorState();
}

hydrateEditorState(activeScopeKey.value);
if(Object.keys(pendingOps.value).length && props.transport?.queryAttemptOutcome && props.documentId && props.instanceId) {
  void reconcileAllPendingOps();
}

watch(()=>props.filters,(next)=>{
  if(!next) return;
  const canon=canonicalFilters(next);
  // Clear override when parent pushes a new filter object distinct from last observed parent prop.
  const filterChanged=lastObservedFilters && !filtersEqual(canon,lastObservedFilters);
  if(filterChanged) {
    filterOverride.value=null;
  }
  lastObservedFilters=canon;
  if(!baselineFilters.value) {
    baselineFilters.value=canon;
    persistEditorState();
  } else if(!sameGridScope(canon,baselineFilters.value)) {
    // Different account/book/currency -> hard scope isolation without wiping the new scope's stored state.
    clearAllScopeData(false, null);
    denied.value=false;
    error.value='';
    baselineFilters.value=canon;
    lastScopeKey=activeScopeKey.value;
    localEpochOffset.value++;
    if(index.value!==0) {
      skipNextIndexWatch=true;
      index.value=0;
    }
    hydrateEditorState(activeScopeKey.value);
  } else if(filterChanged) {
    // Period filter changed inside the same scope -> always restart from window 0.
    activeWindows?.cancelPending();
    if(index.value!==0) {
      skipNextIndexWatch=true;
      index.value=0;
    }
  }
},{deep:true});

watch(activeScopeKey,(nextKey)=>{
  if(nextKey===lastScopeKey) return;
  lastScopeKey=nextKey;
  clearAllScopeData(false, null);
  denied.value=false;
  error.value='';
  baselineFilters.value=effectiveFilters.value ? canonicalFilters(effectiveFilters.value) : null;
  hydrateEditorState(nextKey);
});
const footer=computed(()=>{
  if(denied.value)return [];
  const activeWatermark=page.value?.pinnedWatermark;
  const footerStale=serverTotalRevision!==null && activeWatermark!==undefined && !isPatchValidForRow(serverTotalRevision,activeWatermark);
  const replacement=!footerStale ? patches.value['/pinnedFooterRows'] : undefined;
  if(Array.isArray(replacement))return replacement as Record<string,unknown>[];
  const base=page.value?.pinnedFooterRows ?? props.pinnedFooterRows ?? [];
  if(serverTotal.value!==undefined && !footerStale) {
    const moneyCol=props.columns.find(c=>c.editable && c.fieldKind!=='ref')?.key ?? props.columns[props.columns.length-1]?.key;
    if(moneyCol) return [{...(base[0] ?? {}),[moneyCol]:serverTotal.value}];
  }
  return base;
});
const edits=new AbortController();
const timers=new Map<string,ReturnType<typeof setTimeout>>();
let closed=false;

scope.run(()=>{
  const source=computed(()=>{
    const f=effectiveFilters.value;
    if(!f) return null;
    if(!baselineFilters.value) baselineFilters.value=canonicalFilters(f);
    return new GridWindows(props.transport ?? apiTransport,f,(props.epoch??0)+localEpochOffset.value);
  });
  watch([source,index],async ([windows,i])=>{
    if(!windows)return;
    const isNewSource=activeWindows!==windows;
    if(skipNextIndexWatch && !isNewSource) {
      skipNextIndexWatch=false;
      return;
    }
    skipNextIndexWatch=false;
    // Never clear 401/403 denial or serve cached windows via PageUp/PageDown/index navigation.
    if(denied.value && !isNewSource) return;
    if(isNewSource) {
      activeWindows?.cancelPending();
      activeWindows=windows;
    }
    const targetIndex=isNewSource ? 0 : i;
    if(isNewSource && index.value!==0) {
      skipNextIndexWatch=true;
      index.value=0;
    }
    const controller=new AbortController();
    const gen=++loadGen;
    const expectedEpoch=windows.currentEpoch;
    onWatcherCleanup(()=>controller.abort());
    page.value=undefined;
    error.value='';
    denied.value=false;
    try {
      const result=await windows.page(targetIndex,controller.signal);
      if(controller.signal.aborted || gen!==loadGen || windows.currentEpoch!==expectedEpoch || denied.value)return;
      reconcilePatchesWithPage(result);
      page.value=result;
      if(result.cursor || targetIndex>0 || windows.lastWindow>0) knownMultiWindow.value=true;
      if(viewport.value) viewport.value.scrollTop=0;
      const editor=savedEditor.value;
      if(editor && isNewSource) {
        const hitIdx=result.rows.findIndex(r=>r.key.ulid===editor.rowId);
        if(hitIdx>=0) {
          const hitRow=result.rows[hitIdx]!;
          const hitRev=rowRevisionOf(hitRow,result.pinnedWatermark);
          applyLocateOutcome({
            status:'found',
            windowIndex:targetIndex,
            rowIndex:hitIdx,
            row:hitRow,
            revision:hitRev,
            versionChanged:hitRev!==editor.baseRevision,
            page:result,
          },editor);
        } else {
          const outcome=await windows.locateRowByKey(editor.rowId,{
            expectedRevision:editor.baseRevision,
            signal:controller.signal,
            maxWindows:16,
          });
          if(controller.signal.aborted || gen!==loadGen || denied.value) return;
          applyLocateOutcome(outcome,editor);
        }
      } else if(isNewSource && committedMeta.size) {
        await reconcileCommittedMeta(windows,result,controller.signal,gen);
      } else if(!editor && rowStatus.value?.reason==='snapshot_expired') {
        rowStatus.value=null;
      }
    } catch(e) {
      if(controller.signal.aborted || gen!==loadGen)return;
      if(isAccessDeniedError(e)) {
        denyAccess('Недостаточно прав для просмотра строк.');
      } else if(isSnapshotExpiredError(e)) {
        const editor=savedEditor.value;
        if(editor) {
          const key=editor.rowId+':'+editor.field;
          clearTimeout(timers.get(key));
          timers.delete(key);
          fence.issue([key]);
        }
        rowStatus.value={
          reason:'snapshot_expired',
          rowId:editor?.rowId ?? '',
          field:editor?.field ?? '',
          draft:editor?.draft ?? '',
          baseRevision:editor?.baseRevision ?? currentRevision.value,
          message:'Снимок данных устарел. Ввод сохранён — обновите снимок и перечитайте строку.',
        };
        error.value=rowStatus.value.message;
        persistEditorState();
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
  activeWindows?.cancelPending();
  edits.abort();
  scope.stop();
  close();
});
async function density() {
  if(denied.value) return;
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
  if(typeof value==='object' && 'ref' in value && 'label' in value && typeof (value as {label?:unknown}).label==='string') {
    return (value as {label:string}).label;
  }
  const formatted=formatMoneyMinor(parseMoneyDto(value));
  return editable?formatted.slice(0,-4).replace('−','-').replaceAll('\u00a0',''):formatted;
}
function cell(row:GridRow,col:Column) {
  const key=row.key.ulid+':'+col.key;
  const staged=pasteStaging.value[key];
  if(drafts.value[key]!==undefined) return drafts.value[key]!;
  if(staged!==undefined) return staged;
  const rowRev=rowRevisionOf(row,currentRevision.value);
  const patchRev=patchRevisions.get(key);
  const usePatch=key in patches.value && isPatchValidForRow(patchRev,rowRev);
  const val=usePatch ? patches.value[key] : row.cells[col.key];
  if(val && typeof val==='object' && 'ref' in val && 'label' in val && typeof (val as {label?:unknown}).label==='string') {
    return (val as {label:string}).label;
  }
  return display(val,col.editable);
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
  if(existing.deleted && choice!=='accept_current') {
    // Deleted rows cannot keep an entered value as an auto-writable cell against a neighbor.
    return;
  }
  const updated:RevisionConflict={...existing,choice};
  revisionConflicts.value={...revisionConflicts.value,[key]:updated};
  if(choice==='accept_current') {
    const nextDrafts={...drafts.value};
    delete nextDrafts[key];
    drafts.value=nextDrafts;
    const nextPending={...pendingOps.value};
    delete nextPending[key];
    pendingOps.value=nextPending;
    if(existing.deleted) {
      dismissDeletedOrStatus(key);
      return;
    }
    if(existing.currentValue) {
      patches.value={...patches.value,[key]:existing.currentValue};
    }
    if(savedEditor.value && `${savedEditor.value.rowId}:${savedEditor.value.field}`===key) {
      savedEditor.value=null;
    }
    if(rowStatus.value?.reason==='version_changed' && `${rowStatus.value.rowId}:${rowStatus.value.field}`===key) {
      rowStatus.value=null;
    }
    error.value='';
  } else if(choice==='keep_entered') {
    drafts.value={...drafts.value,[key]:existing.enteredValue};
  }
  persistEditorState();
}

async function recalculateConflict(key:string) {
  if(denied.value || recalcInFlight.has(key)) return;
  const existing=revisionConflicts.value[key];
  if(!existing || existing.deleted) return;
  if(!currency.value) {
    error.value=`Строка ${existing.rowId}, поле ${existing.field}: не указана валюта документа.`;
    return;
  }
  let value:{minor:string; currency:string};
  try {
    value=decimal(existing.enteredValue,currency.value);
  } catch(e) {
    error.value=e instanceof Error ? e.message : 'Некорректная сумма';
    return;
  }
  const existingPending=pendingOps.value[key];
  const clientOpId=
    existingPending && existingPending.draft===existing.enteredValue && existingPending.expectedRevision===existing.currentRevision
      ? existingPending.clientOpId
      : operationId();
  const attemptScope=activeScopeKey.value;
  const attemptAccess=accessEpoch;
  const attemptGen=loadGen;
  const attemptDraft=existing.enteredValue;
  const attemptRev=existing.currentRevision;
  const opSeq=fence.issue([key]);
  recalcInFlight.add(key);
  pendingOps.value={
    ...pendingOps.value,
    [key]:{
      key,
      rowId:existing.rowId,
      field:existing.field,
      draft:attemptDraft,
      clientOpId,
      expectedRevision:attemptRev,
    },
  };
  persistEditorState();
  const payload:Edit={
    clientOpId,
    rowId:existing.rowId,
    field:existing.field,
    value,
    expectedRevision:attemptRev,
    pinnedWatermark:attemptRev,
    ...(props.documentId ? {documentId:props.documentId} : {}),
    ...(props.instanceId ? {instanceId:props.instanceId} : {}),
    ...(props.schemaId ? {schemaId:props.schemaId} : {}),
  };
  try {
    const result:Receipt=props.transport?.edit
      ? await props.transport.edit(payload)
      : await request<Delta>('ui/form-preview',payload,undefined,edits.signal);
    if(edits.signal.aborted || activeScopeKey.value!==attemptScope || accessEpoch!==attemptAccess || denied.value) return;
    if(result.ackClientOpId!==clientOpId) return;
    // Clear stale focus anchor so the recalculated patch visibly updates the cell.
    if(fence.focusAnchor?.rowId===existing.rowId && fence.focusAnchor.field===existing.field) {
      fence.focusAnchor=undefined;
    }
    const isCurrentDraft=drafts.value[key]===attemptDraft || drafts.value[key]===undefined;
    const isCurrentConflict=revisionConflicts.value[key]?.currentRevision===attemptRev;
    const update={...patches.value};
    const local={...drafts.value};
    const rawPatchList=result.patch.map(p=>({path:p.path ?? `/rows/${existing.rowId}/${existing.field}`,value:p.value}));
    const patchList=filterFooterPatches(opSeq,result,rawPatchList);
    if(result.revision!==undefined) localRevision.value=String(result.revision);
    if(isCurrentDraft && attemptGen===loadGen) {
      const ackRev=result.revision!==undefined ? String(result.revision) : attemptRev;
      let appliedRaw:unknown=value;
      fence.accept(opSeq,patchList,(k,v)=>{
        update[k]=v;
        patchRevisions.set(k,ackRev);
        if(k===key) appliedRaw=v;
        delete local[k];
      });
      patches.value=update;
      drafts.value=local;
      committedMeta.set(key,{rowId:existing.rowId,field:existing.field,value:attemptDraft,rawValue:appliedRaw,revision:ackRev});
    } else {
      const ackRev=result.revision!==undefined ? String(result.revision) : attemptRev;
      // Only apply non-conflicting server fields; never wipe a newer user draft.
      for(const p of patchList) {
        const m=/^\/rows\/([^/]+)\/(?:cells\/)?([^/]+)$/.exec(p.path);
        const targetKey=m ? `${m[1]}:${m[2]}` : p.path;
        if(targetKey!==key) {
          update[targetKey]=p.value;
          patchRevisions.set(targetKey,ackRev);
        }
      }
      patches.value=update;
    }
    const nextPending={...pendingOps.value};
    if(nextPending[key]?.clientOpId===clientOpId) delete nextPending[key];
    pendingOps.value=nextPending;
    if(isCurrentConflict && isCurrentDraft) {
      const nextConflicts={...revisionConflicts.value};
      delete nextConflicts[key];
      revisionConflicts.value=nextConflicts;
      if(savedEditor.value?.rowId===existing.rowId && savedEditor.value.field===existing.field && savedEditor.value.draft===attemptDraft) {
        savedEditor.value=null;
      }
      if(rowStatus.value?.rowId===existing.rowId && rowStatus.value.field===existing.field && rowStatus.value.reason==='version_changed') {
        rowStatus.value=null;
      }
      committedEdits.set(key,attemptDraft);
      error.value='';
    }
    persistEditorState();
  } catch(e) {
    if(edits.signal.aborted || activeScopeKey.value!==attemptScope || accessEpoch!==attemptAccess) return;
    if(isAccessDeniedError(e)) {
      denyAccess('Недостаточно прав для изменения строк.');
      return;
    }
    const meta=extractErrorMeta(e);
    if(meta.status===409 || meta.code==='aifina.studio.revision_conflict' || meta.code==='aifina.studio.stale_edit') {
      const serverRev=meta.currentRevision ?? 'updated';
      const list=buildRevisionConflicts({[key]:attemptDraft},meta.currentValues,attemptRev,serverRev,revisionConflicts.value);
      const map:Record<string,RevisionConflict>={...revisionConflicts.value};
      for(const c of list) map[c.key]=c;
      revisionConflicts.value=map;
      const nextPending={...pendingOps.value};
      delete nextPending[key];
      pendingOps.value=nextPending;
      error.value=meta.message || `Конфликт версии строки (${attemptRev} → ${serverRev}). Выберите значение.`;
      persistEditorState();
      return;
    }
    // Keep clientOpId in pendingOps for idempotent retry after 503/unknown outcome.
    error.value=meta.status===503
      ? 'Сервис временно недоступен. Правка сохранена — повторите пересчёт.'
      : 'Пересчёт не подтверждён. Ввод и ключ операции сохранены для повтора.';
    persistEditorState();
  } finally {
    recalcInFlight.delete(key);
  }
}
function returnToConflictVersion() {
  void nextTick(()=>{
    const panel=conflictPanelEl.value;
    if(!panel)return;
    const target=panel.querySelector<HTMLElement>('[data-af-conflict-keep]')
      ?? panel.querySelector<HTMLElement>('[data-af-conflict-accept]')
      ?? panel.querySelector<HTMLElement>('button');
    target?.focus();
  });
}
function clearPasteError() {
  pasteErrors.value=[];
  pasteErrorFixes.value={};
  pasteTargetRange.value=null;
  pasteRawText.value='';
  pasteStaging.value={};
  lastPasteCommand.value=null;
  error.value='';
}
function updatePasteErrorFix(errKey:string, value:string) {
  pasteErrorFixes.value={...pasteErrorFixes.value,[errKey]:value};
  const err=pasteErrors.value.find(e=>`${e.rowId}:${e.column}`===errKey);
  if(err && pasteRawText.value) {
    pasteRawText.value=replaceTsvCell(pasteRawText.value,err.rowIndex,err.colIndex,value);
  }
}
async function applyPasteCorrection() {
  if(denied.value || !currency.value) return;
  let correctedRaw=pasteRawText.value;
  for(const err of pasteErrors.value) {
    const k=`${err.rowId}:${err.column}`;
    if(k in pasteErrorFixes.value) {
      correctedRaw=replaceTsvCell(correctedRaw,err.rowIndex,err.colIndex,pasteErrorFixes.value[k]!);
    }
  }
  const target=pasteTargetRange.value;
  const maxRows=props.maxPasteRows ?? LEGACY_MAX_PASTE_ROWS;
  const available=target ? target.rows : (props.rangeRowKeys ?? rows.value.slice(0,maxRows).map(r=>r.key.ulid));
  const cols=props.columns.slice(target?.col ?? 0);
  const result=validatePasteRange(correctedRaw,available,cols,currency.value,maxRows);
  if(!result.ok) {
    pasteRawText.value=result.rawTsv;
    pasteErrors.value=result.errors;
    const nextFixes:Record<string,string>={};
    for(const e of result.errors) nextFixes[`${e.rowId}:${e.column}`]=e.rawValue;
    pasteErrorFixes.value=nextFixes;
    lastPasteCommand.value=null;
    error.value=result.summary;
    const first=result.errors[0];
    focusErrorElement(first?.rowId,first?.column);
    return;
  }
  const keys=Object.keys(result.normalizedCells);
  for(const key of keys) { clearTimeout(timers.get(key)); timers.delete(key); }
  pasteStaging.value={...pasteStaging.value,...result.normalizedCells};
  pasteErrors.value=[];
  pasteErrorFixes.value={};
  pasteRawText.value=result.rawTsv;
  error.value='';
  fence.focusAnchor=undefined;
  // Fresh corrected paste always receives a NEW clientOpId.
  await sendPaste(fence.issue(keys),{
    clientOpId:operationId(),
    command:result.command,
    normalizedCells:result.normalizedCells,
    expectedRevision:currentRevision.value,
    rawTsv:result.rawTsv,
  });
}
async function sendPaste(seq:number, payload:{clientOpId?:string; command:Omit<PasteEdit,'clientOpId'>; normalizedCells:Record<string,string>; expectedRevision:string; rawTsv:string}) {
  if(denied.value) return;
  const clientOpId=payload.clientOpId ?? operationId();
  const attemptScope=activeScopeKey.value;
  const attemptAccess=accessEpoch;
  const attemptPasteGen=pasteGen;
  const body:PasteEdit={
    ...payload.command,
    clientOpId,
    ...(props.documentId ? {documentId:props.documentId} : {}),
    ...(props.instanceId ? {instanceId:props.instanceId} : {}),
    ...(props.schemaId ? {schemaId:props.schemaId} : {}),
    ...(props.maxPasteRows!==undefined && props.maxPasteRows>LEGACY_MAX_PASTE_ROWS ? {capability:'extended' as const} : {}),
    expectedRevision:payload.expectedRevision,
  };
  const keys=Object.keys(payload.normalizedCells);
  lastPasteCommand.value={...payload,clientOpId};
  try {
    const result=props.transport?.paste
      ? await props.transport.paste(body)
      : await request<Delta>('ui/form-preview',body,undefined,edits.signal);
    if(edits.signal.aborted || activeScopeKey.value!==attemptScope || accessEpoch!==attemptAccess || pasteGen!==attemptPasteGen || denied.value) return;
    if(result.ackClientOpId!==clientOpId) throw Error('ack_mismatch');
    // HTTP 200 with matching clientOpId commits the transition (e.g. revision 1 -> 2).
    // Never treat a successful revision increment as a conflict.
    const ackRev='revision' in result && result.revision!==undefined
      ? String(result.revision)
      : ('currentRevision' in result && result.currentRevision!==undefined ? String(result.currentRevision) : payload.expectedRevision);
    if('revision' in result && result.revision!==undefined) {
      localRevision.value=String(result.revision);
    } else if('currentRevision' in result && result.currentRevision!==undefined) {
      localRevision.value=String(result.currentRevision);
    }
    const update={...patches.value}, local={...drafts.value}, staged={...pasteStaging.value};
    const rawPatchList=result.patch.map((p,i)=>({
      path:'path' in p && typeof p.path==='string' ? p.path : (keys[i] ?? ''),
      value:p.value,
    }));
    const patchList=filterFooterPatches(seq,result,rawPatchList);
    fence.accept(seq,patchList,(key,value)=>{
      update[key]=value;
      patchRevisions.set(key,ackRev);
      delete local[key];
      delete staged[key];
    });
    for(const k of keys) delete staged[k];
    patches.value=update;
    drafts.value=local;
    pasteStaging.value=staged;
    const nextConflicts={...revisionConflicts.value};
    for(const k of keys) delete nextConflicts[k];
    revisionConflicts.value=nextConflicts;
    pasteErrors.value=[];
    pasteErrorFixes.value={};
    pasteTargetRange.value=null;
    pasteRawText.value='';
    lastPasteCommand.value=null;
    error.value='';
  } catch(e) {
    if(edits.signal.aborted || activeScopeKey.value!==attemptScope || accessEpoch!==attemptAccess || pasteGen!==attemptPasteGen) return;
    // Priority 1: access denial (401/403) wipes all data & raw TSV before any other branch.
    if(isAccessDeniedError(e)) {
      denyAccess('Недостаточно прав для изменения строк.');
      focusErrorElement();
      return;
    }
    const meta=extractErrorMeta(e);
    // Priority 2: HTTP 422 addressed PasteRejection preserves raw TSV and reports row/col without opening conflict.
    if(meta.status===422 && e instanceof Error && 'rowIndex' in e && typeof (e as {rowIndex?:unknown}).rowIndex==='number') {
      const rej=e as {rowIndex:number; rowId?:string; column?:string; rawCell?:string; rawTsv?:string};
      const rowIdx0=Math.max(0,rej.rowIndex-1);
      const rowId=rej.rowId ?? payload.command.rows[rowIdx0] ?? '';
      const column=rej.column ?? payload.command.columns[0] ?? '';
      const colIdx0=Math.max(0,payload.command.columns.indexOf(column));
      pasteRawText.value=rej.rawTsv ?? payload.rawTsv;
      pasteErrors.value=[{
        rowIndex:rowIdx0,
        colIndex:colIdx0,
        rowId,
        column,
        rawValue:rej.rawCell ?? '',
        reason:meta.message || 'Ошибка проверки вставки',
      }];
      pasteErrorFixes.value={[`${rowId}:${column}`]:rej.rawCell ?? ''};
      pasteTargetRange.value={row:0,col:0,rows:payload.command.rows};
      lastPasteCommand.value=null;
      error.value=meta.message || `Вставка отменена: строка ${rej.rowIndex}, колонка ${column}. Применено 0 строк.`;
      focusErrorElement(rowId,column);
      return;
    }
    // Priority 3: HTTP 409 revision / idempotency / stale conflict.
    if(meta.status===409 || meta.code==='aifina.studio.revision_conflict' || meta.code==='aifina.studio.idempotency_conflict' || meta.code==='aifina.studio.stale_edit') {
      const serverRev=meta.currentRevision ?? 'updated';
      const list=buildRevisionConflicts(payload.normalizedCells,meta.currentValues,payload.expectedRevision,serverRev,revisionConflicts.value);
      const map:Record<string,RevisionConflict>={...revisionConflicts.value};
      for(const c of list) map[c.key]=c;
      revisionConflicts.value=map;
      error.value=meta.message || `Конфликт версии строки (${payload.expectedRevision} → ${serverRev}). Выберите значение.`;
      focusErrorElement();
      return;
    }
    // Priority 4: 503 / network failure — keep original expectedRevision, clientOpId, and rawTsv unchanged.
    pasteRawText.value=payload.rawTsv;
    error.value=meta.status===503
      ? 'Сервис временно недоступен. Вставка сохранена — повторите попытку.'
      : 'Правка не подтверждена. Исходный текст вставки сохранён.';
    focusErrorElement();
  }
}
async function retryPaste() {
  const payload=lastPasteCommand.value;
  if(!payload || denied.value)return;
  const keys=Object.keys(payload.normalizedCells);
  // Keep clientOpId AND original expectedRevision unchanged so server idempotency fingerprint matches.
  await sendPaste(fence.issue(keys),{...payload,clientOpId:payload.clientOpId,expectedRevision:payload.expectedRevision});
}
async function send(seq:number, key:string, rawDraft:string, body:Omit<Edit,'clientOpId'>) {
  if(denied.value || isRowWriteBlocked(body.rowId,body.field) || reconcilingPending) return;
  const existingPending=pendingOps.value[key];
  const samePending=existingPending && existingPending.draft===rawDraft && existingPending.expectedRevision===currentRevision.value;
  if(samePending && props.transport?.queryAttemptOutcome && props.documentId && props.instanceId) {
    const status=await reconcilePendingOp(existingPending);
    if(status==='applied' || status==='unavailable' || denied.value || isRowWriteBlocked(body.rowId,body.field)) return;
  }
  const clientOpId=samePending ? existingPending.clientOpId : operationId();
  const attemptScope=activeScopeKey.value;
  const attemptAccess=accessEpoch;
  const attemptRev=currentRevision.value;
  const payload:Edit={
    ...body,
    clientOpId,
    ...(props.documentId ? {documentId:props.documentId} : {}),
    ...(props.instanceId ? {instanceId:props.instanceId} : {}),
    ...(props.schemaId ? {schemaId:props.schemaId} : {}),
  };
  inFlightEdits.set(key,{seq,draft:rawDraft,clientOpId});
  pendingOps.value={
    ...pendingOps.value,
    [key]:{key,rowId:body.rowId,field:body.field,draft:rawDraft,clientOpId,expectedRevision:attemptRev},
  };
  recordSavedEditor(body.rowId,body.field,rawDraft,clientOpId);
  try {
    const result:Receipt=props.transport?.edit
      ? await props.transport.edit(payload)
      : await request<Delta>('ui/form-preview',payload,undefined,edits.signal);
    if(inFlightEdits.get(key)?.clientOpId===clientOpId) inFlightEdits.delete(key);
    if(edits.signal.aborted || activeScopeKey.value!==attemptScope || accessEpoch!==attemptAccess || denied.value) return;
    if(result.ackClientOpId!==clientOpId) return;
    const nextPending={...pendingOps.value};
    if(nextPending[key]?.clientOpId===clientOpId) delete nextPending[key];
    pendingOps.value=nextPending;
    const isSupersededOnCell=(fence.pendingFieldSeq.get(key)??0)>seq;
    // Always fence document-level total & footer patches by sequence, even when the reply is for a different cell.
    const rawPatchList=result.patch.map(p=>({path:p.path ?? `/rows/${body.rowId}/${body.field}`,value:p.value}));
    const patchList=filterFooterPatches(seq,result,rawPatchList);
    const ackRev=result.revision!==undefined ? String(result.revision) : attemptRev;
    if(result.revision!==undefined) {
      const srvSeq=typeof result.sequence==='number' ? result.sequence : undefined;
      if(srvSeq===undefined || srvSeq>=lastAcceptedServerSeq) {
        localRevision.value=String(result.revision);
      }
    }
    if(isSupersededOnCell) {
      persistEditorState();
      return;
    }
    const update={...patches.value}, local={...drafts.value};
    let appliedRaw:unknown=body.value;
    fence.accept(seq,patchList,(k,value)=>{
      update[k]=value;
      patchRevisions.set(k,ackRev);
      if(k===key) appliedRaw=value;
      if(local[k]===rawDraft) delete local[k];
    });
    patches.value=update;
    drafts.value=local;
    if(savedEditor.value?.rowId===body.rowId && savedEditor.value.field===body.field && savedEditor.value.draft===rawDraft) {
      savedEditor.value=null;
    }
    committedEdits.set(key,rawDraft);
    committedMeta.set(key,{rowId:body.rowId,field:body.field,value:rawDraft,rawValue:appliedRaw,revision:ackRev});
    cellErrorAnnouncement.value='';
    error.value='';
    persistEditorState();
  } catch(e) {
    if(inFlightEdits.get(key)?.clientOpId===clientOpId) inFlightEdits.delete(key);
    if(edits.signal.aborted || activeScopeKey.value!==attemptScope || accessEpoch!==attemptAccess)return;
    const pendingSeq=fence.pendingFieldSeq.get(key);
    if(pendingSeq!==undefined && pendingSeq!==seq)return;
    if(isAccessDeniedError(e)) {
      denyAccess('Недостаточно прав для изменения строк.');
      return;
    }
    const meta=extractErrorMeta(e);
    if(meta.status===409 || meta.code==='aifina.studio.revision_conflict' || meta.code==='aifina.studio.stale_edit') {
      const serverRev=meta.currentRevision ?? 'updated';
      const list=buildRevisionConflicts({[key]:rawDraft},meta.currentValues,currentRevision.value,serverRev,revisionConflicts.value);
      const map:Record<string,RevisionConflict>={...revisionConflicts.value};
      for(const c of list) map[c.key]=c;
      revisionConflicts.value=map;
      const nextPending={...pendingOps.value};
      if(nextPending[key]?.clientOpId===clientOpId) delete nextPending[key];
      pendingOps.value=nextPending;
      error.value=meta.message || `Конфликт версии строки (${currentRevision.value} → ${serverRev}). Выберите значение.`;
      persistEditorState();
      return;
    }
    const colTitle=props.columns.find(c=>c.key===body.field)?.title ?? body.field;
    const msg=`Строка ${body.rowId}, поле ${colTitle}: правка не подтверждена. Проверьте ввод и повторите.`;
    cellErrorAnnouncement.value=msg;
    error.value=msg;
    persistEditorState();
  }
}
function input(rowId:string,field:string,event:Event) {
  const key=rowId+':'+field;
  const value=(event.target as HTMLInputElement).value;
  drafts.value={...drafts.value,[key]:value};
  committedEdits.delete(key);
  recordSavedEditor(rowId,field,value);
  clearTimeout(timers.get(key));
  timers.delete(key);
  // Typing only updates local draft and bumps the fence sequence; it never emits intermediate ops.
  fence.issue([key]);
}
function flush(rowId:string,field:string,seq?:number,reason:'enter'|'blur'|'debounce'='blur') {
  const key=rowId+':'+field;
  const hadTimer=timers.has(key);
  if(hadTimer) { clearTimeout(timers.get(key)); timers.delete(key); }
  // Never auto-submit while denied, conflicted, deleted, snapshot-expired, or hidden by filter.
  if(isRowWriteBlocked(rowId,field)) return;
  const col=props.columns.find(c=>c.key===field);
  if(col?.fieldKind==='ref') return;
  // Never flush staged paste cells as single-cell edits.
  if(!(key in drafts.value)) return;
  const rawDraft=drafts.value[key]!;
  if(reason==='debounce') return;
  // Coalesce Enter + blur for the exact same unacknowledged or already committed draft into one op.
  const inflight=inFlightEdits.get(key);
  if(inflight && inflight.draft===rawDraft) return;
  if(committedEdits.get(key)===rawDraft) return;
  if(!rawDraft.trim()) {
    if(col?.required) {
      const msg=`Строка ${rowId}, поле ${col.title}: обязательное поле не заполнено.`;
      cellErrorAnnouncement.value=msg;
      error.value=msg;
      focusErrorElement(rowId,field);
    }
    return;
  }
  if(col?.fieldKind==='qty_scaled_11' || col?.fieldKind==='qty_micro') {
    try {
      parseQty(rawDraft,col.fieldKind==='qty_micro'?6:11);
      cellErrorAnnouncement.value='';
      error.value='';
    } catch(e) {
      const reasonText=e instanceof Error ? e.message : 'Некорректное количество';
      const msg=`Строка ${rowId}, поле ${col.title}: ${reasonText}.`;
      cellErrorAnnouncement.value=msg;
      error.value=msg;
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
async function sendRefEdit(seq:number, key:string, option:LookupOption, rowId:string, field:string) {
  if(denied.value) return;
  const clientOpId=operationId();
  const attemptScope=activeScopeKey.value;
  const attemptAccess=accessEpoch;
  const payload:RefEdit={
    clientOpId,
    rowId,
    field,
    value:{ref:option.value,label:option.label},
    ...(props.documentId ? {documentId:props.documentId} : {}),
    ...(props.instanceId ? {instanceId:props.instanceId} : {}),
    ...(props.schemaId ? {schemaId:props.schemaId} : {}),
  };
  try {
    const result:Receipt=props.transport?.editRef
      ? await props.transport.editRef(payload)
      : await request<Delta>('ui/form-preview',payload,undefined,edits.signal);
    if(edits.signal.aborted || activeScopeKey.value!==attemptScope || accessEpoch!==attemptAccess || denied.value) return;
    if(result.ackClientOpId!==clientOpId) return;
    const rawPatchList=result.patch.map(p=>({path:p.path ?? `/rows/${rowId}/${field}`,value:p.value}));
    const patchList=filterFooterPatches(seq,result,rawPatchList);
    const update={...patches.value}, local={...drafts.value};
    fence.accept(seq,patchList,(k,value)=>{
      update[k]=value;
      if(local[k]===option.label) delete local[k];
    });
    patches.value=update;
    drafts.value=local;
    error.value='';
    persistEditorState();
  } catch(e) {
    if(edits.signal.aborted || activeScopeKey.value!==attemptScope || accessEpoch!==attemptAccess) return;
    if(isAccessDeniedError(e)) {
      denyAccess('Недостаточно прав для изменения строк.');
      return;
    }
    const colTitle=props.columns.find(c=>c.key===field)?.title ?? field;
    const msg=`Строка ${rowId}, поле ${colTitle}: выбор не подтверждён. Повторите попытку.`;
    cellErrorAnnouncement.value=msg;
    error.value=msg;
    persistEditorState();
  }
}
function pickGridLookupOption(option:LookupOption) {
  const cur=activeLookup.value;
  if(!cur || denied.value) return;
  const key=cur.rowId+':'+cur.field;
  const seq=fence.issue([key]);
  drafts.value={...drafts.value,[key]:option.label};
  patches.value={...patches.value,[key]:{ref:option.value,label:option.label}};
  closeGridLookup();
  // Persist the stable reference ID to the owner via the addressed ref edit contract.
  if(props.transport?.editRef || props.documentId) {
    void sendRefEdit(seq,key,option,cur.rowId,cur.field);
  }
}
function onLookupDialogKeydown(event:KeyboardEvent) {
  if(event.key==='Escape') {
    event.preventDefault();
    event.stopPropagation();
    closeGridLookup();
    return;
  }
  const dialog=event.currentTarget as HTMLElement;
  const options=Array.from(dialog.querySelectorAll<HTMLButtonElement>('[role="option"]'));
  if(!options.length) return;
  const idx=options.indexOf(document.activeElement as HTMLButtonElement);
  if(event.key==='ArrowDown') {
    event.preventDefault();
    options[(idx+1)%options.length]?.focus();
  } else if(event.key==='ArrowUp') {
    event.preventDefault();
    options[(idx<=0?options.length-1:idx-1)]?.focus();
  }
}
async function paste(e:ClipboardEvent,row:number,col:number) {
  if(!currency.value || !e.clipboardData || denied.value)return;
  const raw=e.clipboardData.getData('text/plain');
  const maxRows=props.maxPasteRows ?? LEGACY_MAX_PASTE_ROWS;
  const lineCount=raw.replace(/^\uFEFF/,'').replace(/\r\n?/g,'\n').replace(/\n$/,'').split('\n').length;
  const attemptScope=activeScopeKey.value;
  const attemptAccess=accessEpoch;
  const attemptPasteGen=pasteGen;
  let available:readonly string[];
  if(props.rangeRowKeys && props.rangeRowKeys.length>=row+lineCount) {
    available=props.rangeRowKeys.slice(row,row+maxRows);
  } else if(props.transport?.rangeKeys && props.documentId && props.instanceId && lineCount>rows.value.length-row && lineCount<=maxRows) {
    try {
      const resolved=await props.transport.rangeKeys({
        kind:'ResolveRangeKeys',
        documentId:props.documentId,
        instanceId:props.instanceId,
        ...(props.schemaId ? {schemaId:props.schemaId} : {}),
        currency:currency.value,
        startOffset:row,
        count:lineCount,
        allocate:true,
      });
      if(denied.value || activeScopeKey.value!==attemptScope || accessEpoch!==attemptAccess || pasteGen!==attemptPasteGen) return;
      available=resolved.rowKeys;
    } catch(err) {
      if(activeScopeKey.value!==attemptScope || accessEpoch!==attemptAccess || pasteGen!==attemptPasteGen) return;
      if(isAccessDeniedError(err)) {
        denyAccess('Недостаточно прав для изменения строк.');
        return;
      }
      available=rows.value.slice(row,row+maxRows).map(r=>r.key.ulid);
    }
  } else {
    available=rows.value.slice(row,row+maxRows).map(r=>r.key.ulid);
  }
  pasteTargetRange.value={row,col,rows:available};
  const result=validatePasteRange(
    raw,
    available,
    props.columns.slice(col),
    currency.value,
    maxRows,
  );
  if(!result.ok) {
    // Reject the entire paste atomically: apply zero cells, keep raw text, focus the error.
    pasteRawText.value=result.rawTsv;
    pasteErrors.value=result.errors;
    const nextFixes:Record<string,string>={};
    for(const item of result.errors) nextFixes[`${item.rowId}:${item.column}`]=item.rawValue;
    pasteErrorFixes.value=nextFixes;
    lastPasteCommand.value=null;
    error.value=result.summary;
    const first=result.errors[0];
    focusErrorElement(first?.rowId,first?.column);
    return;
  }
  const keys=Object.keys(result.normalizedCells);
  for(const key of keys) { clearTimeout(timers.get(key)); timers.delete(key); }
  // Keep pasted preview values in dedicated pasteStaging (NOT single-cell drafts)
  // so blurring a cell after 503 never emits single money edits for quantity columns.
  pasteStaging.value={...pasteStaging.value,...result.normalizedCells};
  pasteErrors.value=[];
  pasteErrorFixes.value={};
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
        const nextPending={...pendingOps.value};
        delete nextPending[key];
        pendingOps.value=nextPending;
        if(savedEditor.value && savedEditor.value.rowId===rowId && savedEditor.value.field===field) {
          savedEditor.value=null;
        }
        if(rowStatus.value && rowStatus.value.rowId===rowId && rowStatus.value.field===field && rowStatus.value.reason!=='deleted' && rowStatus.value.reason!=='version_changed') {
          rowStatus.value=null;
        }
        fence.issue([key]);
        cellErrorAnnouncement.value='';
        error.value='';
        persistEditorState();
      }
      cell?.focus();
      return;
    }
    return;
  }
  if(denied.value) {
    if(['ArrowDown','ArrowUp','ArrowLeft','ArrowRight','Home','End','PageDown','PageUp','Enter','F2','F4'].includes(e.code)) {
      e.preventDefault();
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
    <button type="button" :disabled="denied" :aria-pressed="height===28" @click="density">Плотность · {{height}} px</button>
    <button v-if="sortableField" type="button" data-af-grid-sort-toggle
      :disabled="denied || isMultiWindowSortUnavailable"
      :aria-disabled="(denied || isMultiWindowSortUnavailable) ? 'true' : undefined"
      :aria-pressed="sortDirection==='desc'" @click="toggleSortDirection">
      Сортировка · {{sortDirection==='asc'?'↑':'↓'}}
    </button>
    <span v-if="isMultiWindowSortUnavailable && !denied" role="status" data-af-sort-unavailable>
      Сортировка по всем окнам недоступна в текущем контракте WindowRequest
    </span>
    <button v-if="Object.keys(pendingOps).length && props.transport?.queryAttemptOutcome && props.documentId && props.instanceId && !denied"
      type="button" data-af-reconcile-pending @click="reconcileAllPendingOps">
      Сверить исход операции
    </button>
    <button v-if="filters && columns.some(c=>c.key==='date') && !columns.some(c=>c.editable)"
      :disabled="denied" :aria-pressed="pivot" @click="pivot=!pivot">Date pivot</button>
    <p v-if="error" role="alert" data-af-grid-error :data-af-cell-error="cellErrorAnnouncement ? 'true' : undefined">{{error}}</p>
    <section v-if="rowStatus && !denied" role="status" aria-label="Состояние редактируемой строки"
      data-af-row-status-panel :data-reason="rowStatus.reason" class="af-paste-panel">
      <p>{{rowStatus.message}}</p>
      <p v-if="rowStatus.rowId">
        Ключ: <strong data-af-status-row-id>{{rowStatus.rowId}}</strong>
        <template v-if="rowStatus.draft"> · Введено: <strong data-af-status-draft>{{rowStatus.draft}}</strong></template>
        <template v-if="rowStatus.currentRevision"> · Версия: <strong>{{rowStatus.baseRevision}} → {{rowStatus.currentRevision}}</strong></template>
      </p>
      <div class="af-paste-actions">
        <button v-if="rowStatus.reason==='hidden_by_filter' || (rowStatus.reason==='search_exhausted' && isFilteredFromBaseline)"
          type="button" data-af-clear-filter @click="clearFilterAndRestore">Снять фильтр</button>
        <button v-if="rowStatus.reason==='search_exhausted'"
          type="button" data-af-continue-search @click="continueRowSearch">Продолжить поиск</button>
        <button v-if="rowStatus.reason==='snapshot_expired'"
          type="button" data-af-refresh-snapshot @click="refreshSnapshot">Обновить снимок</button>
        <button v-if="rowStatus.reason==='deleted' || rowStatus.reason==='version_changed'"
          type="button" data-af-dismiss-deleted @click="dismissDeletedOrStatus()">Отменить правку</button>
      </div>
    </section>
    <section v-if="!denied && (pasteErrors.length || pasteRawText)" ref="errorPanelEl" role="alert" aria-label="Ошибка вставки"
      data-af-paste-error-panel class="af-paste-panel">
      <ul v-if="pasteErrors.length" data-af-paste-errors>
        <li v-for="err in pasteErrors" :key="`${err.rowId}:${err.column}`" :data-af-paste-error-cell="`${err.rowId}:${err.column}`">
          Строка {{err.rowIndex + 1}}, колонка {{err.column}}: «{{err.rawValue}}» — {{err.reason}}
          <input type="text" :aria-label="`Исправить строку ${err.rowIndex + 1}, ${err.column}`"
            :data-af-paste-fix-input="`${err.rowId}:${err.column}`"
            :value="pasteErrorFixes[`${err.rowId}:${err.column}`] ?? err.rawValue"
            @input="updatePasteErrorFix(`${err.rowId}:${err.column}`,($event.target as HTMLInputElement).value)">
          <button type="button" :data-af-paste-jump="`${err.rowId}:${err.column}`" @click="focusErrorElement(err.rowId,err.column)">
            Перейти к ячейке
          </button>
        </li>
      </ul>
      <label v-if="pasteRawText">Исходный текст вставки
        <textarea data-af-paste-raw :value="pasteRawText"
          @input="pasteRawText=($event.target as HTMLTextAreaElement).value"/>
      </label>
      <div class="af-paste-actions">
        <button v-if="pasteRawText && pasteErrors.length" type="button" data-af-paste-apply-fix @click="applyPasteCorrection">
          Применить исправленную вставку
        </button>
        <button v-if="canRetryPaste" type="button" data-af-paste-retry @click="retryPaste">Повторить вставку</button>
        <button v-if="conflictList.length" type="button" data-af-conflict-return @click="returnToConflictVersion">
          Вернуться к выбору версии
        </button>
        <button type="button" data-af-paste-dismiss @click="clearPasteError">Скрыть</button>
      </div>
    </section>
    <section v-if="conflictList.length && !denied" ref="conflictPanelEl" role="alert" aria-label="Конфликт версии строки"
      data-af-conflict-panel class="af-paste-panel">
      <article v-for="item in conflictList" :key="item.key" :data-af-conflict-item="item.key" :data-choice="item.choice">
        <p>{{item.rowId}} · {{item.field}}: {{item.reason}}</p>
        <p>Введено: <strong data-af-conflict-entered>{{item.enteredValue}}</strong> · Текущее: <strong data-af-conflict-current>{{item.currentValue || '—'}}</strong></p>
        <div class="af-paste-actions">
          <button v-if="!item.deleted" type="button" data-af-conflict-recalc
            @click="recalculateConflict(item.key)">Пересчитать с вводом</button>
          <button v-if="!item.deleted" type="button" data-af-conflict-keep :aria-pressed="item.choice==='keep_entered'"
            @click="applyConflictChoice(item.key,'keep_entered')">Оставить введённое</button>
          <button type="button" data-af-conflict-accept :aria-pressed="item.choice==='accept_current'"
            @click="applyConflictChoice(item.key,'accept_current')">{{item.deleted?'Отменить правку':'Принять текущее'}}</button>
        </div>
      </article>
    </section>
    <section v-if="activeLookup && !denied" role="dialog" :aria-label="`Выбор: ${activeLookup.colTitle}`"
      data-af-grid-lookup-dialog class="af-paste-panel" @keydown="onLookupDialogKeydown">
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
            v-memo="[row.original,items[i]!.start,shift,height,drafts,pasteStaging,patches,columns]"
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
      <button :disabled="denied || !index" @click="index--">Назад</button>
      <button :disabled="denied || !page?.cursor" @click="index++">Далее</button>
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
