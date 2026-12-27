/// <reference types="vite/client" />
import {AfWebViewSlot} from '../webview/AfWebViewSlot';
import {defineComponent, shallowRef, watch} from 'vue';
import {operationId} from './UiDirectiveRegistry';
import {state} from '../state';
import {parseMoneyDto, validateUiSchemaCatalog, type UiNodeBase, type UiSchemaV2} from '../transport/apiClient';
import {AfDataGrid} from '../grid/AfDataGrid';
import {type Filters, type FormTransport} from '../grid/gridTransport';

export const MoneyInput = defineComponent((props: {
  node:UiNodeBase; currency:string; rowId:string; transport:FormTransport; nextId:()=>string;
  required?:boolean; documentId?:string|undefined; instanceId?:string|undefined; schemaId?:string|undefined;
}) => {
  const [draftRef,setDraft]=state('');
  const [errorRef,setError]=state('');
  const [noticeRef,setNotice]=state('');
  const confirmed=shallowRef('');
  const latest=shallowRef('');
  const inFlight=shallowRef<{id:string; draft:string}|null>(null);
  const composing=shallowRef(false);
  const input=shallowRef<HTMLInputElement|null>(null);
  const caret=shallowRef<[number,number] | null>(null);
  watch(()=>draftRef.value,()=>{
    if(caret.value && input.value===document.activeElement)
      input.value?.setSelectionRange(...caret.value);
    caret.value=null;
  },{flush:"post"});
  const findFieldPatch=(ack:{patch:readonly {path?:string; value:unknown}[]}, rowId:string, field:string)=>{
    const exact=ack.patch.find(p=>p.path===`/rows/${rowId}/${field}` || p.path===`/rows/${rowId}/cells/${field}`);
    if(exact) return exact.value;
    if(ack.patch.every(p=>p.path===undefined)) return ack.patch[0]?.value;
    return undefined;
  };
  return () => {
    const draft = draftRef.value;
    const error = errorRef.value;
    const notice = noticeRef.value;
    const {node,currency,rowId,transport,nextId,required,documentId,instanceId,schemaId}=props;
    const field=node.bind?.slice(1) ?? node.id;
    const errId=`af-money-err-${node.id}`;
    const hintId=`af-money-hint-${node.id}`;
    const submit=async (trigger:'enter'|'blur') => {
      if(composing.value) return;
      const currentDraft=draftRef.value;
      const trimmed=currentDraft.trim();
      if(!trimmed) {
        if(required) {
          setError(`${node.label ?? field}: обязательное поле не заполнено. Введите значение в минимальных единицах.`);
        }
        return;
      }
      if(currentDraft===confirmed.value) return;
      // Coalesce Enter + blur for the exact same unacknowledged draft into one request.
      if(inFlight.value && inFlight.value.draft===trimmed && trigger==='blur') return;
      if(inFlight.value && inFlight.value.draft===trimmed && latest.value===inFlight.value.id) return;
      if(!/^(?:0|-?[1-9][0-9]{0,18})$/.test(trimmed)) {
        setError(`${node.label ?? field}: ожидается целое число минимальных единиц (100 = 1 ${currency}).`);
        return;
      }
      const id=nextId();
      latest.value=id;
      inFlight.value={id, draft:trimmed};
      setNotice('');
      try {
        const ack=await transport.edit({
          rowId,
          field,
          value:{currency,minor:trimmed},
          clientOpId:id,
          ...(documentId ? {documentId} : {}),
          ...(instanceId ? {instanceId} : {}),
          ...(schemaId ? {schemaId} : {}),
        });
        if(inFlight.value?.id===id) inFlight.value=null;
        if(latest.value!==id || ack.ackClientOpId!==id) return;
        const rawPatch=findFieldPatch(ack,rowId,field);
        if(rawPatch===undefined) {
          setError(`${node.label ?? field}: ответ не содержит подтверждённого значения для ${rowId}.${field}. Проверьте операцию.`);
          return;
        }
        const value=parseMoneyDto(rawPatch);
        if(input.value && value.minor!==input.value.value)
          caret.value=[input.value.selectionStart ?? 0,input.value.selectionEnd ?? 0];
        confirmed.value=value.minor; setDraft(value.minor); setError('');
      } catch(e) {
        if(inFlight.value?.id===id) inFlight.value=null;
        if(latest.value===id) setError(e instanceof Error ? e.message : String(e));
      }
    };
    return <label>{node.label}{' '}
      <input ref={input} value={draft} aria-invalid={error ? 'true' : undefined}
        aria-describedby={`${hintId}${error ? ` ${errId}` : ''}`}
        onInput={e=>{
          latest.value='';
          if(errorRef.value) setError('');
          setDraft((e.target as HTMLInputElement).value);
        }}
        onCompositionstart={()=>{composing.value=true;latest.value='';}}
        onCompositionend={()=>{composing.value=false;}}
        onKeydown={e=>{
          if(composing.value || e.isComposing)return;
          if(e.key==='Enter'){e.preventDefault();void submit('enter');}
          if(e.key==='Escape'){
            e.preventDefault();
            if(inFlight.value) {
              setNotice(`Запрос ${inFlight.value.id} уже отправлен — проверьте исход операции.`);
            }
            latest.value='';setDraft(confirmed.value);setError('');
          }
        }}
        onBlur={()=>{if(draftRef.value!==confirmed.value)void submit('blur');}}/>
      <small id={hintId} data-af-minor-hint="true">мин. ед. ({currency})</small>
      {notice && <span role="status" data-af-money-notice="true">{notice}</span>}
      {error && <span id={errId} role="alert">{error}</span>}
    </label>;
  };
}, {props:['node','currency','rowId','transport','nextId','required','documentId','instanceId','schemaId']});

export const AfFormRenderer = defineComponent((props:{
  route?:string; schema:UiSchemaV2; transport:FormTransport; initialFilters?:Filters|undefined;
  documentId?:string|undefined; instanceId?:string|undefined; rowId?:string|undefined; required?:boolean|undefined;
  readOnly?:boolean|undefined;
}) => {
  const [selectionRef,setSelection]=state({filters:props.initialFilters,epoch:0});
  return () => {
  const {schema,transport,initialFilters,route,documentId,instanceId,rowId,required,readOnly}=props;
  validateUiSchemaCatalog(schema);
  const selection=selectionRef.value;
  function render(node:UiNodeBase & {
    readonly readOnly?:boolean;
    readonly required?:boolean;
    readonly proCodeHookRef?:{readonly hookId:string};
  }):import('vue').VNode {
    if(node.component==='AfWebViewSlot') return <AfWebViewSlot key={JSON.stringify([schema.revisionId,node.id,node.extensionId,node.resourceUri])}
      node={node} proxyOrigin={import.meta.env.VITE_STUDIO_SANDBOX_ORIGIN}/>;
    if(node.component==='AfField' && (node.readOnly===true || readOnly===true))
      return <div key={node.id} data-af-component={node.component} role="textbox"
        aria-label={node.label ?? node.id} aria-readonly="true">{node.label ?? node.id}</div>;
    if(node.component==='AfField' && node.fieldKind==='money') return <MoneyInput key={node.id} node={node}
      currency={selection.filters?.currency ?? 'EUR'} rowId={rowId ?? schema.revisionId.replace(/^.*?_/, 'row_')}
      required={Boolean(node.required ?? required)}
      documentId={documentId} instanceId={instanceId} schemaId={schema.schemaId}
      transport={transport} nextId={operationId}/>;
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
      {selection.filters && (node.queryRef==='reports.card' || (readOnly===true && node.queryRef==='sibling.invoice.grid_window')) && <AfDataGrid key={selection.epoch} columns={node.columns ?? []}
        epoch={selection.epoch} filters={selection.filters} transport={transport}/>}
    </section>;
    return <div key={node.id} data-af-component={node.component}>{node.label}{node.title}
      {typeof node.proCodeHookRef?.hookId==='string' && <span>{node.proCodeHookRef.hookId}</span>}
      {node.children?.map(render)}</div>;
  }
  const form=<>{schema.title && <h1>{schema.title}</h1>}{render(schema.root)}</>;
  return route ? <main data-route={route}>{form}</main> : form;
  };
}, {props:['schema','transport','initialFilters','route','documentId','instanceId','rowId','required','readOnly']});
