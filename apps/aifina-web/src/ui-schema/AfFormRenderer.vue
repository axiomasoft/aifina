<script lang="ts">
import type {UiNodeBase,UiSchemaV2} from '../transport/apiClient';
import type {GridRow,Filters} from '../grid/gridTransport';
import type {Column} from '../grid/gridEditing';
type Node=UiNodeBase & {
  readOnly?:boolean; readonlyIf?:string; options?:{label:string;value:string}[];
  actions?:{actionId:string;label:string;command:string}[];
};
export type Binding={
  value?:unknown; text?:string; intent?:string; rows?:GridRow[]; currency?:string;
  filters?:Filters; gridSessionId?:string; epoch?:number; pinnedFooterRows?:Record<string,unknown>[];
};
</script>

<script setup lang="ts">
import {computed,inject,provide,onBeforeUnmount,ref,watch} from 'vue';
import {parseMoneyDto,validateUiSchemaCatalog} from '../transport/apiClient';
import {formatMoneyMinor} from '../money/wireMoney';
import {apiTransport} from '../grid/gridTransport';
import {MoneyInput} from './AfFormRenderer';
import {operationId,registryKey,UiDirectiveRegistry,type Directive} from './UiDirectiveRegistry';
import AxDataGrid from '../grid/AxDataGrid.vue';
import AfIframeSandboxHost from '../webview/AfIframeSandboxHost.vue';

const props=defineProps<{
  schema:UiSchemaV2; formSession:string; node?:Node; bindings?:Record<string,Binding>|undefined;
  rowHeightPx?:number|undefined;
}>();
const emit=defineEmits<{action:[command:string,id:string];change:[field:string,value:string|boolean]}>();
const registry=props.node?inject(registryKey)!:new UiDirectiveRegistry(props.formSession);
if(!props.node) {
  provide(registryKey,registry);
  watch(()=>props.schema,validateUiSchemaCatalog,{immediate:true});
  onBeforeUnmount(()=>registry.dispose());
}
defineExpose({deliver:(d:Directive)=>registry.deliver(d),cancel:(id:string)=>registry.cancel(id)});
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
const gridProps=computed(()=>{
  const {rows,filters:remote,currency,epoch:version,pinnedFooterRows,gridSessionId}=binding.value;
  return {rows,filters:filters.value??remote,currency,epoch:epoch.value||version,pinnedFooterRows,gridSessionId};
});
const label=computed(()=>n.value.label ?? n.value.title ?? n.value.id);
const frozen=computed(()=>n.value.readOnly || n.value.readonlyIf==='true');
const text=computed(()=>{
  const value=binding.value.value;
  if(value && typeof value==='object' && 'minor' in value) return formatMoneyMinor(parseMoneyDto(value));
  return typeof value==='string'?value:binding.value.text ?? '';
});
const columns=computed<readonly Column[]>(()=>Array.isArray(n.value.columns)?n.value.columns:[]);
function change(event:Event) {
  const target=event.target as HTMLInputElement;
  emit('change',n.value.bind ?? n.value.id,target.type==='checkbox'?target.checked:target.value);
}
</script>

<template>
  <div v-element="n.id" :data-ui-element-id="n.id" :data-af-component="n.component" tabindex="-1">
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
      :currency="selectedCurrency" :row-id="schema.revisionId.replace(/^.*?_/, 'row_')" :transport="apiTransport" :next-id="operationId"/>
    <label v-else-if="n.component==='AfField'">{{label}}
      <output v-if="frozen">{{text}}</output>
      <select v-else-if="n.options" :value="text" @change="change">
        <option v-for="o in n.options" :key="o.value" :value="o.value">{{o.label}}</option>
      </select>
      <input v-else-if="['bool','boolean'].includes(n.fieldKind??'')" type="checkbox" :checked="binding.value===true" @change="change">
      <textarea v-else-if="n.fieldKind==='multiline'" :value="text" @input="change"/>
      <input v-else :type="n.fieldKind==='date'?'date':n.fieldKind==='datetime'?'datetime-local':'text'"
        :inputmode="n.fieldKind==='money'?'decimal':'text'" :value="text" @input="change">
    </label>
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
      <AxDataGrid v-if="columns.length && (!account || gridProps.filters)" :key="gridProps.gridSessionId??gridProps.epoch??n.id"
        :columns="columns" :row-height-px="rowHeightPx??44" v-bind="gridProps"/>
    </section>
    <component :is="n.component==='AfForm'?'fieldset':'div'" v-if="n.children?.length">
      <legend v-if="n.component==='AfForm'">{{n.title}}</legend>
      <AfFormRenderer v-for="(child,i) in n.children" v-show="n.component!=='AfTabs'||tab===i"
        :key="child.id" :schema="schema" :node="child" :form-session="formSession" :bindings="bindings"
        :row-height-px="rowHeightPx" @action="(cmd,id)=>emit('action',cmd,id)" @change="(field,v)=>emit('change',field,v)"/>
    </component>
  </div>
</template>

<style scoped>
[data-af-component=AfCard] {background:var(--af-brand-surface); border-radius:12px; padding:16px}
fieldset {display:flex; flex-wrap:wrap; gap:12px}
[aria-selected=true], strong {color:var(--af-brand-accent)}
</style>
