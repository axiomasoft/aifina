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
import {apiTransport,GridWindows,type Filters,type GridRow,type WindowPage} from './gridTransport';
import {decimal,EditFence,pasteTsvRange,type Column,type Delta} from './gridEditing';
import {outline} from './AfDataGrid';
import {useVirtualScaler} from './useVirtualScaler';

const props=defineProps<{
  columns:readonly Column[]; rows?:GridRow[]|undefined; filters?:Filters|undefined; epoch?:number|undefined;
  currency?:string|undefined; rowHeightPx?:number; gridSessionId?:string|undefined;
  pinnedFooterRows?:Record<string,unknown>[]|undefined;
}>();
const vElement=inject(registryKey,null)?.bind ?? {};
const scope=effectScope(true);
const error=ref(''), page=shallowRef<WindowPage>(), index=ref(0);
const viewport=shallowRef<HTMLElement>(), height=ref(props.rowHeightPx===28?28:44);
const pivot=ref(false),collapsed=ref(new Set<string>());
const rows=computed<GridRow[]>(()=>{
  if(!page.value || !pivot.value)return page.value?.rows ?? props.rows ?? [];
  return outline(page.value.rows,collapsed.value).map(row=>'label' in row
    ? {key:{ulid:row.label,sortKey:row.label},cells:{heading:row.label,depth:row.depth}}
    : row);
});
function toggle(label:string) {
  if(!collapsed.value.delete(label))collapsed.value.add(label);
}
const currency=computed(()=>props.currency ?? props.filters?.currency);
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
const drafts=shallowRef<Record<string,string>>({});
const patches=shallowRef<Record<string,unknown>>({});
const footer=computed(()=>{
  const replacement=patches.value['/pinnedFooterRows'];
  if(Array.isArray(replacement))return replacement as Record<string,unknown>[];
  return page.value?.pinnedFooterRows ?? props.pinnedFooterRows ?? [];
});
const edits=new AbortController();
const timers=new Map<string,ReturnType<typeof setTimeout>>();
let closed=false;

scope.run(()=>{
  const source=computed(()=>props.filters && new GridWindows(apiTransport,props.filters,props.epoch??0));
  watch([source,index],async ([windows,i])=>{
    if(!windows)return;
    const controller=new AbortController();
    onWatcherCleanup(()=>controller.abort());
    page.value=undefined;
    error.value='';
    try {
      const result=await windows.page(i,controller.signal);
      if(!controller.signal.aborted) {
        page.value=result;
        if(viewport.value) viewport.value.scrollTop=0;
      }
    } catch { if(!controller.signal.aborted) error.value='Не удалось загрузить строки'; }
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
  try {
    const command=pasteTsvRange(e.clipboardData.getData('text/plain'),
      rows.value.slice(row,row+80).map(r=>r.key.ulid),props.columns.slice(col),currency.value);
    const keys=command.rows.flatMap(id=>command.columns.map(c=>id+':'+c));
    for(const key of keys) { clearTimeout(timers.get(key)); timers.delete(key); }
    error.value='';
    fence.focusAnchor=undefined;
    void send(fence.issue(keys),command);
  } catch {error.value='Проверьте диапазон и формат сумм';}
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
    <p v-if="error" role="alert">{{error}}</p>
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
</style>
