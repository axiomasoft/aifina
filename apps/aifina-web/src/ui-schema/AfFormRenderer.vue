<script lang="ts">
import type {UiNodeBase,UiSchemaV2} from '../transport/apiClient';
import type {GridRow,Filters,FormTransport} from '../grid/gridTransport';
import type {Column} from '../grid/gridEditing';
import type {FormErrorItem,LookupOption,LookupProvider,LookupRequest} from './formLookupController';
export type {FormErrorItem,LookupOption,LookupProvider,LookupRequest};
type Node=UiNodeBase & {
  readOnly?:boolean; readonlyIf?:string; required?:boolean; options?:{label:string;value:string}[];
  actions?:{actionId:string;label:string;command:string}[];
  dependsOn?:string; disclosureLevel?:'L1'|'L2';
};
export type Binding={
  value?:unknown; text?:string; intent?:string; rows?:GridRow[]; currency?:string;
  filters?:Filters; gridSessionId?:string; epoch?:number; pinnedFooterRows?:Record<string,unknown>[];
  documentId?:string; instanceId?:string; schemaId?:string; revision?:string|number;
  rowId?:string; maxPasteRows?:number; rangeRowKeys?:readonly string[];
  serverSort?:boolean; editorIdentity?:string;
  lookup?:LookupProvider; transport?:FormTransport;
};
</script>

<script setup lang="ts">
import {computed,inject,nextTick,onBeforeUnmount,provide,ref,watch} from 'vue';
import {parseMoneyDto,validateUiSchemaCatalog} from '../transport/apiClient';
import {formatMoneyMinor} from '../money/wireMoney';
import {apiTransport} from '../grid/gridTransport';
import {MoneyInput} from './AfFormRenderer';
import {operationId,registryKey,UiDirectiveRegistry,type Directive} from './UiDirectiveRegistry';
import {formContextKey,FormInteractionController} from './formLookupController';
import AxDataGrid from '../grid/AxDataGrid.vue';
import AfIframeSandboxHost from '../webview/AfIframeSandboxHost.vue';

const MAX_HEADER_FIELDS=8;
const props=defineProps<{
  schema:UiSchemaV2; formSession:string; node?:Node; bindings?:Record<string,Binding>|undefined;
  rowHeightPx?:number|undefined; lookup?:LookupProvider|undefined; errors?:readonly FormErrorItem[]|undefined;
  documentId?:string|undefined; instanceId?:string|undefined; revision?:string|number|undefined;
  rowId?:string|undefined; required?:boolean|undefined;
  maxPasteRows?:number|undefined; rangeRowKeys?:readonly string[]|undefined;
  transport?:FormTransport|undefined;
}>();
const emit=defineEmits<{action:[command:string,id:string];change:[field:string,value:string|boolean]}>();
const registry=props.node?inject(registryKey)!:new UiDirectiveRegistry(props.formSession);
const formCtrl=props.node
  ? inject(formContextKey,null)
  : new FormInteractionController(
      ()=>props.lookup,
      (field,value)=>emit('change',field,value),
    );
if(!props.node) {
  provide(registryKey,registry);
  if(formCtrl) provide(formContextKey,formCtrl);
  watch(()=>props.schema,validateUiSchemaCatalog,{immediate:true});
  onBeforeUnmount(()=>{
    registry.dispose();
    formCtrl?.dispose();
  });
}
const rootEl=ref<HTMLElement|null>(null);
const refInputEl=ref<HTMLInputElement|null>(null);
const lookupSearchEl=ref<HTMLInputElement|null>(null);
const moreOpen=ref(false);
const vElement=registry.bind;
const n=computed<Node>(()=>props.node ?? props.schema.root);
const binding=computed<Binding>(()=>props.bindings?.[n.value.id] ?? {});
const tab=ref(0);
const filters=ref<Filters>();
const epoch=ref(0);
const account=computed(()=>props.schema.schemaId==='ledger.manual_memo');
const selectedCurrency=inject('accountCurrency',ref('EUR'));
if(!props.node && account.value)provide('accountCurrency',selectedCurrency);
function apply(event:Event) {
  const values=new FormData(event.target as HTMLFormElement);
  const read=(key:string)=>String(values.get(key)??'');
  filters.value={accountId:read('accountId'),bookCode:read('bookCode'),currency:read('currency'),
    period:{start:read('start'),end:read('end')}};
  selectedCurrency.value=read('currency');
  const key='aifina.grid.epoch';
  epoch.value=Number(sessionStorage.getItem(key)??'0')+1;
  sessionStorage.setItem(key,String(epoch.value));
}
function restoreFilters(next:Filters) {
  filters.value=next;
  selectedCurrency.value=next.currency;
  const key='aifina.grid.epoch';
  epoch.value=Number(sessionStorage.getItem(key)??'0')+1;
  sessionStorage.setItem(key,String(epoch.value));
  const form=rootEl.value?.querySelector('form');
  if(form) {
    const map:Record<string,string>={accountId:next.accountId,bookCode:next.bookCode,currency:next.currency,
      start:next.period.start,end:next.period.end};
    for(const [name,val] of Object.entries(map)) {
      const input=form.querySelector<HTMLInputElement>(`input[name="${name}"]`);
      if(input) input.value=val;
    }
  }
}
const gridProps=computed(()=>{
  const {
    rows,filters:remote,currency,epoch:version,pinnedFooterRows,gridSessionId,
    documentId,instanceId,schemaId,revision,maxPasteRows,rangeRowKeys,serverSort,editorIdentity,lookup,transport,
  }=binding.value;
  const resolvedDocId=documentId??props.documentId;
  const resolvedInstId=instanceId??props.instanceId;
  const resolvedEditorIdentity=editorIdentity
    ?? gridSessionId
    ?? (resolvedDocId && resolvedInstId ? `${resolvedDocId}::${resolvedInstId}` : `${props.formSession}::${n.value.id}`);
  return {
    rows,
    filters:filters.value??remote,
    currency,
    epoch:epoch.value||version,
    pinnedFooterRows,
    gridSessionId,
    documentId:resolvedDocId,
    instanceId:resolvedInstId,
    schemaId:schemaId??props.schema.schemaId,
    revision:revision??props.revision,
    maxPasteRows:maxPasteRows??props.maxPasteRows,
    rangeRowKeys:rangeRowKeys??props.rangeRowKeys,
    serverSort,
    editorIdentity:resolvedEditorIdentity,
    lookup:lookup??props.lookup,
    transport:transport??props.transport,
  };
});
const label=computed(()=>n.value.label ?? n.value.title ?? n.value.id);
const frozen=computed(()=>n.value.readOnly || n.value.readonlyIf==='true');
const text=computed(()=>{
  const local=formCtrl?.values.value[n.value.id];
  if(typeof local==='string') return local;
  const value=binding.value.value;
  if(value && typeof value==='object' && 'minor' in value) return formatMoneyMinor(parseMoneyDto(value));
  return typeof value==='string'?value:binding.value.text ?? '';
});
const boolState=computed<'true'|'false'|'unset'>(()=>{
  const local=formCtrl?.values.value[n.value.id];
  if(typeof local==='boolean') return local?'true':'false';
  if(binding.value.value===true) return 'true';
  if(binding.value.value===false) return 'false';
  return 'unset';
});
const isCheckbox=computed(()=>['bool','boolean'].includes(n.value.fieldKind??''));
const isEnum=computed(()=>n.value.fieldKind==='enum' || Boolean(n.value.options));
const isRef=computed(()=>n.value.fieldKind==='ref');
const inputType=computed(()=>{
  if(n.value.fieldKind==='date') return 'date';
  if(n.value.fieldKind==='datetime') return 'datetime-local';
  return 'text';
});
const inputMode=computed(()=>{
  const kind=n.value.fieldKind;
  if(kind==='money' || kind==='qty_scaled_11' || kind==='qty_micro') return 'decimal';
  return 'text';
});
const fieldError=computed(()=>props.errors?.find(e=>e.fieldId===n.value.id));
const fieldErrorId=computed(()=>`af-err-${n.value.id}`);
const resetNotice=computed(()=>formCtrl?.resetNotices.value[n.value.id]);
const basisValue=computed(()=>formCtrl?.basisValueOf(n.value.dependsOn) ?? '');
const isLookupOpen=computed(()=>formCtrl?.activeLookup.value?.fieldId===n.value.id);
const activeLookup=computed(()=>isLookupOpen.value ? formCtrl?.activeLookup.value ?? null : null);
const columns=computed<readonly Column[]>(()=>Array.isArray(n.value.columns)?n.value.columns:[]);

const formPartition=computed(()=>{
  const children=(n.value.children ?? []) as Node[];
  if(n.value.component!=='AfForm') {
    return {primary:children, overflow:[] as Node[]};
  }
  const primary:Node[]=[];
  const overflow:Node[]=[];
  let fieldCount=0;
  for(const child of children) {
    if(child.component==='AfField') {
      if(child.disclosureLevel==='L2' || fieldCount>=MAX_HEADER_FIELDS) {
        overflow.push(child);
      } else {
        fieldCount++;
        primary.push(child);
      }
    } else {
      primary.push(child);
    }
  }
  return {primary, overflow};
});

function collectDescendantIds(node:Node):string[] {
  const ids:string[]=[node.id];
  for(const child of (node.children ?? []) as Node[]) {
    ids.push(...collectDescendantIds(child));
  }
  return ids;
}

const cleanupFns:Array<()=>void>=[];
watch(
  ()=>[n.value.id, n.value.bind, label.value, n.value.dependsOn, n.value.component] as const,
  ([id, bind, lbl, dependsOn, comp], prev)=>{
    if(!formCtrl) return;
    if(prev && prev[0]!==id) formCtrl.unregisterField(prev[0], prev[3]);
    if(comp==='AfField') {
      formCtrl.registerField(id, bind ?? id, lbl, dependsOn);
      const rawVal=binding.value.value;
      if(typeof rawVal==='string' || typeof rawVal==='boolean') {
        formCtrl.seedValue(id, rawVal);
      }
    }
  },
  {immediate:true},
);
watch(rootEl,el=>{
  if(formCtrl && n.value.component==='AfField') {
    formCtrl.registerElement(n.value.id, el);
  }
});
watch(
  ()=>[n.value.id, n.value.component, formPartition.value.overflow.length] as const,
  ()=>{
    while(cleanupFns.length) cleanupFns.pop()?.();
    if(!formCtrl) return;
    if(n.value.component==='AfTabs') {
      const children=(n.value.children ?? []) as Node[];
      children.forEach((child, index)=>{
        for(const id of collectDescendantIds(child)) {
          cleanupFns.push(formCtrl.registerRevealer(id,()=>{ tab.value=index; }));
        }
      });
    } else if(n.value.component==='AfForm' && formPartition.value.overflow.length>0) {
      for(const child of formPartition.value.overflow) {
        for(const id of collectDescendantIds(child)) {
          cleanupFns.push(formCtrl.registerRevealer(id,()=>{ moreOpen.value=true; }));
        }
      }
    }
  },
  {immediate:true},
);
onBeforeUnmount(()=>{
  while(cleanupFns.length) cleanupFns.pop()?.();
  if(formCtrl && n.value.component==='AfField') {
    formCtrl.unregisterField(n.value.id, n.value.dependsOn);
  }
});

function change(event:Event) {
  const target=event.target as HTMLInputElement;
  const val=target.type==='checkbox'?target.checked:target.value;
  if(formCtrl) {
    formCtrl.setFieldValue(n.value.id, n.value.bind ?? n.value.id, val);
  } else {
    emit('change',n.value.bind ?? n.value.id,val);
  }
}

function openLookup() {
  if(!formCtrl || frozen.value) return;
  const trigger=refInputEl.value ?? rootEl.value?.querySelector<HTMLElement>('input,button') ?? null;
  formCtrl.openLookup(n.value.id, basisValue.value, text.value, trigger);
  void nextTick(()=>lookupSearchEl.value?.focus());
}

function onRefKeydown(event:KeyboardEvent) {
  if(event.isComposing) return;
  if(event.key==='F4') {
    event.preventDefault();
    openLookup();
  } else if(event.key==='Escape' && isLookupOpen.value) {
    event.preventDefault();
    cancelLookup();
  }
}

function onLookupSearchInput(event:Event) {
  if(!formCtrl) return;
  const q=(event.target as HTMLInputElement).value;
  void formCtrl.runSearch(n.value.id, basisValue.value, q);
}

function retryLookup() {
  if(!formCtrl || !activeLookup.value) return;
  void formCtrl.runSearch(n.value.id, basisValue.value, activeLookup.value.query);
}

function pickOption(option:LookupOption) {
  if(!formCtrl) return;
  const trigger=formCtrl.selectLookupOption(n.value.id, option);
  void nextTick(()=>(trigger ?? refInputEl.value)?.focus());
}

function cancelLookup() {
  if(!formCtrl) return;
  const trigger=formCtrl.cancelLookup(n.value.id);
  void nextTick(()=>(trigger ?? refInputEl.value)?.focus());
}

async function jumpToError(item:FormErrorItem) {
  formCtrl?.reveal(item.fieldId);
  await nextTick();
  const scope=rootEl.value ?? document;
  if(item.rowId) {
    const cell=scope.querySelector<HTMLElement>(`[data-ui-element-id="${CSS.escape(`${item.rowId}:${item.fieldId}`)}"]`);
    if(cell) {
      const inner=cell.querySelector<HTMLElement>('input,select,textarea,button') ?? cell;
      inner.focus();
      return;
    }
  }
  const registered=formCtrl?.getElement(item.fieldId)
    ?? scope.querySelector<HTMLElement>(`[data-af-field-id="${CSS.escape(item.fieldId)}"], [data-ui-element-id="${CSS.escape(item.fieldId)}"]`);
  if(registered) {
    const control=registered.querySelector<HTMLElement>('input,select,textarea,button') ?? registered;
    control.focus();
  }
}

function onMoreToggle(event:Event) {
  moreOpen.value=(event.target as HTMLDetailsElement).open;
}

defineExpose({
  deliver:(d:Directive)=>registry.deliver(d),
  cancel:(id:string)=>registry.cancel(id),
  jumpToError,
});
</script>

<template>
  <div ref="rootEl" v-element="n.id" :data-ui-element-id="n.id" :data-af-component="n.component"
    :data-af-field-id="n.component==='AfField'?n.id:undefined" tabindex="-1">
    <nav v-if="!props.node && errors?.length" role="alert" aria-label="Сводка ошибок" data-af-error-summary>
      <strong>Сводка ошибок ({{errors.length}})</strong>
      <ul>
        <li v-for="(err, idx) in errors" :key="`${err.fieldId}:${err.rowId??''}:${idx}`">
          <button type="button" :data-af-error-jump="err.rowId?`${err.rowId}:${err.fieldId}`:err.fieldId"
            @click="jumpToError(err)">{{err.message}}</button>
        </li>
      </ul>
    </nav>
    <h1 v-if="n.component==='AfPage'">{{schema.title}}</h1>
    <h2 v-else-if="n.component==='AfSection'">{{label}}</h2>
    <h3 v-else-if="n.component==='AfCard'">{{label}}</h3>
    <div v-else-if="n.component==='AfTabs'" role="tablist">
      <button v-for="(child,i) in n.children" :key="child.id" role="tab" :aria-selected="tab===i"
        @click="tab=i">{{child.title ?? child.label ?? child.id}}</button>
    </div>
    <div v-else-if="n.component==='AfToolbar'" role="toolbar" :aria-label="label">
      <button v-for="a in n.actions" :key="a.actionId" @click="emit('action',a.command,a.actionId)">{{a.label}}</button>
    </div>
    <MoneyInput v-else-if="account && n.component==='AfField' && !frozen && n.fieldKind==='money'" :node="n"
      :currency="selectedCurrency" :row-id="binding.rowId ?? props.rowId ?? schema.revisionId.replace(/^.*?_/, 'row_')"
      :required="Boolean(n.required ?? props.required)" :document-id="binding.documentId ?? props.documentId"
      :instance-id="binding.instanceId ?? props.instanceId" :schema-id="binding.schemaId ?? schema.schemaId"
      :transport="binding.transport ?? props.transport ?? apiTransport" :next-id="operationId"/>
    <template v-else-if="n.component==='AfField'">
      <label>{{label}}
        <output v-if="frozen" :data-field-kind="n.fieldKind">{{text}}</output>
        <select v-else-if="isEnum" :value="text" :data-field-kind="n.fieldKind ?? 'enum'"
          :aria-invalid="fieldError?'true':undefined" :aria-describedby="fieldError?fieldErrorId:undefined"
          @change="change">
          <option v-for="o in n.options" :key="o.value" :value="o.value">{{o.label}}</option>
        </select>
        <input v-else-if="isCheckbox" type="checkbox" :data-field-kind="n.fieldKind ?? 'bool'"
          :data-unset="boolState==='unset'?'true':undefined"
          :checked="boolState==='true'" :aria-checked="boolState==='unset'?'mixed':boolState"
          :aria-invalid="fieldError?'true':undefined" :aria-describedby="fieldError?fieldErrorId:undefined"
          @change="change">
        <textarea v-else-if="n.fieldKind==='multiline'" :value="text" :data-field-kind="n.fieldKind"
          :aria-invalid="fieldError?'true':undefined" :aria-describedby="fieldError?fieldErrorId:undefined"
          @input="change"/>
        <span v-else-if="isRef" class="af-ref-control">
          <input ref="refInputEl" type="text" role="combobox" :aria-expanded="isLookupOpen"
            :aria-controls="`af-lookup-${n.id}`" data-field-kind="ref"
            :aria-invalid="fieldError?'true':undefined" :aria-describedby="fieldError?fieldErrorId:undefined"
            :value="text" @input="change" @keydown="onRefKeydown">
          <button type="button" :data-af-ref-open="n.id" @click="openLookup">Выбрать</button>
        </span>
        <input v-else :type="inputType" :inputmode="inputMode" :data-field-kind="n.fieldKind ?? 'text'"
          :aria-invalid="fieldError?'true':undefined" :aria-describedby="fieldError?fieldErrorId:undefined"
          :value="text" @input="change">
      </label>
      <div v-if="isLookupOpen && activeLookup" :id="`af-lookup-${n.id}`" role="dialog"
        :aria-label="`Выбор: ${label}`" :data-af-lookup-dialog="n.id" @keydown.esc.stop.prevent="cancelLookup">
        <input ref="lookupSearchEl" type="search" :aria-label="`Поиск: ${label}`"
          :data-af-lookup-search="n.id" :value="activeLookup.query" @input="onLookupSearchInput">
        <p v-if="activeLookup.loading" role="status" data-af-lookup-loading>Загрузка…</p>
        <div v-else-if="activeLookup.error" role="alert" data-af-lookup-error>
          <span>{{activeLookup.error}}</span>
          <button type="button" data-af-lookup-retry @click="retryLookup">Повторить</button>
        </div>
        <ul v-else-if="activeLookup.options.length" role="listbox" :aria-label="`Варианты: ${label}`">
          <li v-for="opt in activeLookup.options" :key="opt.value" role="presentation">
            <button type="button" role="option" :data-af-lookup-option="opt.value"
              @click="pickOption(opt)">{{opt.label}}</button>
          </li>
        </ul>
        <p v-else role="status" data-af-lookup-empty>Ничего не найдено</p>
        <button type="button" :data-af-lookup-cancel="n.id" @click="cancelLookup">Отмена</button>
      </div>
      <p v-if="resetNotice" role="status" :data-af-reset-notice="n.id">{{resetNotice.reason}}</p>
      <p v-if="fieldError" :id="fieldErrorId" role="alert" :data-af-field-error="n.id">{{fieldError.message}}</p>
    </template>
    <label v-else-if="n.component==='AfFilterBar'">{{label}}
      <input type="search" :value="text" @input="change">
    </label>
    <article v-else-if="n.component==='AfKpi'" :data-intent="binding.intent"><h3>{{label}}</h3><strong>{{text}}</strong></article>
    <AfIframeSandboxHost v-else-if="n.component==='AfWebViewSlot'" :node="n"/>
    <section v-else-if="n.component==='AfDataGrid'||n.component==='AfReportSkd'">
      <button v-if="n.component==='AfReportSkd'" @click="emit('action',n.queryRef??n.id,n.id)">{{label}}</button>
      <form v-if="account && n.queryRef==='reports.card'" @submit.prevent="apply">
        <label v-for="name in ['accountId','bookCode','currency','start','end']" :key="name">{{name}}
          <input required :name="name" :type="name==='start'||name==='end'?'date':'text'">
        </label>
        <button>Apply filters</button>
      </form>
      <AxDataGrid v-if="columns.length && (!account || gridProps.filters)" :key="gridProps.gridSessionId??n.id"
        :columns="columns" :row-height-px="rowHeightPx??44" v-bind="gridProps" @restore-filters="restoreFilters"/>
    </section>
    <component :is="n.component==='AfForm'?'fieldset':'div'" v-if="n.children?.length">
      <legend v-if="n.component==='AfForm'">{{n.title}}</legend>
      <AfFormRenderer v-for="(child,i) in formPartition.primary" v-show="n.component!=='AfTabs'||tab===i"
        :key="child.id" :schema="schema" :node="child" :form-session="formSession" :bindings="bindings"
        :row-height-px="rowHeightPx" :errors="errors" :lookup="lookup"
        :document-id="documentId" :instance-id="instanceId" :revision="revision"
        :row-id="rowId" :required="required" :max-paste-rows="maxPasteRows"
        :range-row-keys="rangeRowKeys" :transport="transport"
        @action="(cmd,id)=>emit('action',cmd,id)" @change="(field,v)=>emit('change',field,v)"/>
      <details v-if="formPartition.overflow.length" :open="moreOpen" data-af-form-more @toggle="onMoreToggle">
        <summary>Дополнительные поля ({{formPartition.overflow.length}})</summary>
        <AfFormRenderer v-for="child in formPartition.overflow"
          :key="child.id" :schema="schema" :node="child" :form-session="formSession" :bindings="bindings"
          :row-height-px="rowHeightPx" :errors="errors" :lookup="lookup"
          :document-id="documentId" :instance-id="instanceId" :revision="revision"
          :row-id="rowId" :required="required" :max-paste-rows="maxPasteRows"
          :range-row-keys="rangeRowKeys" :transport="transport"
          @action="(cmd,id)=>emit('action',cmd,id)" @change="(field,v)=>emit('change',field,v)"/>
      </details>
    </component>
  </div>
</template>

<style scoped>
[data-af-component=AfCard] {background:var(--af-brand-surface); border-radius:12px; padding:16px}
fieldset {display:flex; flex-wrap:wrap; gap:12px}
.af-ref-control {display:inline-flex; gap:4px; align-items:center}
[aria-selected=true], strong {color:var(--af-brand-accent)}
[data-af-error-summary] {border:1px solid currentColor; border-radius:6px; padding:8px 12px; margin-bottom:8px}
[data-af-reset-notice],[data-af-field-error] {margin:4px 0 0; font-size:.9rem}
</style>
