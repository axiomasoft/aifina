/// <reference types="vite/client" />
import {AfWebViewSlot} from '../webview/AfWebViewSlot';
import {defineComponent, shallowRef, watch} from 'vue';
import {state} from '../state';
import {parseMoneyDto, validateUiSchemaCatalog, type UiNodeBase, type UiSchemaV2} from '../transport/apiClient';
import {AfDataGrid} from '../grid/AfDataGrid';
import {type Filters, type FormTransport} from '../grid/gridTransport';

const MoneyInput = defineComponent((props: {
  node:UiNodeBase; currency:string; rowId:string; transport:FormTransport; nextId:()=>string;
}) => {
  const [draftRef,setDraft]=state('');
  const [errorRef,setError]=state('');
  const confirmed=shallowRef('');
  const latest=shallowRef('');
  const composing=shallowRef(false);
  const input=shallowRef<HTMLInputElement|null>(null);
  const caret=shallowRef<[number,number] | null>(null);
  watch(()=>draftRef.value,()=>{
    if(caret.value && input.value===document.activeElement)
      input.value?.setSelectionRange(...caret.value);
    caret.value=null;
  },{flush:"post"});
  return () => {
    const draft = draftRef.value;
    const error = errorRef.value;
  const {node,currency,rowId,transport,nextId}=props;
  const submit=async () => {
    if(composing.value) return;
    const id=nextId(); latest.value=id;
    try {
      const ack=await transport.edit({rowId,field:node.bind?.slice(1) ?? node.id,
        value:{currency,minor:draft},clientOpId:id});
      if(latest.value!==id || ack.ackClientOpId!==id) return;
      const value=parseMoneyDto(ack.patch[0]?.value);
      if(input.value && value.minor!==input.value.value) caret.value=[input.value.selectionStart ?? 0,input.value.selectionEnd ?? 0];
      confirmed.value=value.minor; setDraft(value.minor); setError('');
    } catch(e) {if(latest.value===id) setError(String(e));}
  };
  return <label>{node.label} <input ref={input} value={draft} onInput={e=>{
    latest.value='';setDraft((e.target as HTMLInputElement).value);
  }} onCompositionstart={()=>{composing.value=true;latest.value='';}}
    onCompositionend={()=>{composing.value=false;}} onKeydown={e=>{
    if(composing.value || e.isComposing)return;
    if(e.key==='Enter'){e.preventDefault();void submit();}
    if(e.key==='Escape'){latest.value='';setDraft(confirmed.value);setError('');}
  }} onBlur={()=>{if(draft!==confirmed.value)void submit();}}/>{error && <span role="alert">{error}</span>}</label>;
  };
}, {props:['node','currency','rowId','transport','nextId']});

export const AfFormRenderer = defineComponent((props:{
  route?:string; schema:UiSchemaV2; transport:FormTransport; initialFilters?:Filters|undefined;
}) => {
  const [selectionRef,setSelection]=state({filters:props.initialFilters,epoch:0});
  return () => {
  const {schema,transport,initialFilters,route}=props;
  validateUiSchemaCatalog(schema);
  const selection=selectionRef.value;
  function nextId() {
    // The HTTP preview fence survives unmounting and reopening the card.
    const key='aifina.preview.sequence';
    const seq=BigInt(sessionStorage.getItem(key) ?? '0')+1n;
    sessionStorage.setItem(key,String(seq));
    return 'cmd_'+String(seq).padStart(26,'0');
  }
  function render(node:UiNodeBase & {
    readonly readOnly?:boolean;
    readonly proCodeHookRef?:{readonly hookId:string};
  }):import('vue').VNode {
    if(node.component==='AfWebViewSlot') return <AfWebViewSlot key={JSON.stringify([schema.revisionId,node.id,node.extensionId,node.resourceUri])}
      node={node} proxyOrigin={import.meta.env.VITE_STUDIO_SANDBOX_ORIGIN}/>;
    if(node.component==='AfField' && node.readOnly===true)
      return <div key={node.id} data-af-component={node.component} role="textbox"
        aria-label={node.label ?? node.id} aria-readonly="true">{node.label ?? node.id}</div>;
    if(node.component==='AfField' && node.fieldKind==='money') return <MoneyInput key={node.id} node={node}
      currency={selection.filters?.currency ?? 'EUR'} rowId={schema.revisionId.replace(/^.*?_/, 'row_')}
      transport={transport} nextId={nextId}/>;
    if(node.component==='AfDataGrid') return <section key={node.id}>
      <form onSubmit={event=>{
        event.preventDefault();const data=new FormData(event.currentTarget as HTMLFormElement);
        const field=(k:string)=>String(data.get(k) ?? '');
        setSelection({epoch:selection.epoch+1,filters:{accountId:field('accountId'),currency:field('currency'),
          bookCode:field('bookCode'),period:{start:field('start'),end:field('end')}}});
      }}>
        {(['accountId','bookCode','currency','start','end'] as const).map(k=><label key={k}>{k}
          <input required name={k} type={k==='start'||k==='end'?'date':'text'}
            value={k==='start'||k==='end'?initialFilters?.period[k]:initialFilters?.[k]}/></label>)}
        <button>Apply filters</button>
      </form>
      {selection.filters && node.queryRef==='reports.card' && <AfDataGrid key={selection.epoch} columns={node.columns ?? []}
        epoch={selection.epoch} filters={selection.filters} transport={transport}/>}
    </section>;
    return <div key={node.id} data-af-component={node.component}>{node.label}{node.title}
      {typeof node.proCodeHookRef?.hookId==='string' && <span>{node.proCodeHookRef.hookId}</span>}
      {node.children?.map(render)}</div>;
  }
  const form=<>{schema.title && <h1>{schema.title}</h1>}{render(schema.root)}</>;
  return route ? <main data-route={route}>{form}</main> : form;
  };
}, {props:['schema','transport','initialFilters','route']});
