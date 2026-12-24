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
import {
  apiTransport,
  buildRevisionConflicts,
  extractErrorMeta,
  GridWindows,
  validatePasteRange,
  type ConflictChoice,
  type Filters,
  type FormTransport,
  type GridRow,
  type PasteCellError,
  type PasteEdit,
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
// Keep drafts, patches, paste errors, and conflict choices outside destroyed virtual rows.
const drafts=shallowRef<Record<string,string>>({});
const patches=shallowRef<Record<string,unknown>>({});
const pasteRawText=ref('');
const pasteErrors=shallowRef<PasteCellError[]>([]);
const lastPasteCommand=shallowRef<{command:Omit<PasteEdit,'clientOpId'>; normalizedCells:Record<string,string>; expectedRevision:string; rawTsv:string}|null>(null);
const revisionConflicts=ref<Record<string,RevisionConflict>>({});
const conflictList=computed(()=>Object.values(revisionConflicts.value));
const canRetryPaste=computed(()=>Boolean(lastPasteCommand.value && conflictList.value.length===0 && !denied.value));
const footer=computed(()=>{
  if(denied.value)return [];
  const replacement=patches.value['/pinnedFooterRows'];
  if(Array.isArray(replacement))return replacement as Record<string,unknown>[];
  return page.value?.pinnedFooterRows ?? props.pinnedFooterRows ?? [];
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
async function sendPaste(seq:number, payload:{command:Omit<PasteEdit,'clientOpId'>; normalizedCells:Record<string,string>; expectedRevision:string; rawTsv:string}) {
  const clientOpId=operationId();
  const body:PasteEdit={...payload.command,clientOpId};
  const keys=Object.keys(payload.normalizedCells);
  lastPasteCommand.value=payload;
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
  await sendPaste(fence.issue(keys),{...payload,expectedRevision:currentRevision.value});
}
async function send(seq:number,body:object) {
  const clientOpId=operationId();
  try {
    const result=await request<Delta>('ui/form-preview',{...body,clientOpId},undefined,edits.signal);
    if(result.ackClientOpId!==clientOpId) throw Error();
    const update={...patches.value}, local={...drafts.value};
    fence.accept(seq,result.patch,(key,value)=>{
      update[key]=value;
      delete local[key];
    });
    patches.value=update;
    drafts.value=local;
  } catch {
    if(!edits.signal.aborted && [...fence.pendingFieldSeq.values()].includes(seq))
      error.value='Правка не подтверждена. Проверьте ввод.';
  }
}
function input(rowId:string,field:string,event:Event) {
  const key=rowId+':'+field;
  const value=(event.target as HTMLInputElement).value;
  drafts.value={...drafts.value,[key]:value};
  clearTimeout(timers.get(key));
  const seq=fence.issue([key]);
  if((event as InputEvent).isComposing) { timers.delete(key); return; }
  timers.set(key,setTimeout(()=>flush(rowId,field,seq),50));
}
function flush(rowId:string,field:string,seq?:number) {
  const key=rowId+':'+field;
  if(!timers.has(key) || !currency.value)return;
  clearTimeout(timers.get(key));
  timers.delete(key);
  try {
    const value=decimal(drafts.value[key]!,currency.value);
    error.value='';
    void send(seq??fence.pendingFieldSeq.get(key)!,{rowId,field,value});
  } catch {error.value='Проверьте сумму';}
}
function paste(e:ClipboardEvent,row:number,col:number) {
  if(!currency.value || !e.clipboardData)return;
  const raw=e.clipboardData.getData('text/plain');
  const result=validatePasteRange(
    raw,
    rows.value.slice(row,row+80).map(r=>r.key.ulid),
    props.columns.slice(col),
    currency.value,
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
  void sendPaste(fence.issue(keys),{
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
  if(e.code==='Enter' && e.target instanceof HTMLInputElement) {
    e.preventDefault();
    e.target.closest<HTMLElement>('[role=gridcell]')?.focus();
    return;
  }
  if(!(e.target instanceof HTMLElement) || e.target instanceof HTMLInputElement ||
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
    <p v-if="error" role="alert" data-af-grid-error>{{error}}</p>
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
              <input v-else-if="col.editable && currency" :aria-label="col.title" inputmode="decimal"
                :value="cell(row.original,col)" @input="input(row.id,col.key,$event)"
                @focus="fence.focusAnchor={rowId:row.id,field:col.key}"
                @blur="fence.focusAnchor=undefined;flush(row.id,col.key)"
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
</style>
