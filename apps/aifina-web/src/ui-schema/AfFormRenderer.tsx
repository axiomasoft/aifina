/// <reference types="vite/client" />
import {AfWebViewSlot} from '../webview/AfWebViewSlot';
import {useLayoutEffect, useRef, useState} from 'react';
import {parseMoneyDto, validateUiSchemaCatalog, type UiNodeBase, type UiSchemaV2} from '../transport/apiClient';
import {AfDataGrid} from '../grid/AfDataGrid';
import {type Filters, type FormTransport} from '../grid/gridTransport';

function MoneyInput({node, currency, rowId, transport, nextId}: {
  node:UiNodeBase; currency:string; rowId:string; transport:FormTransport; nextId:()=>string;
}) {
  const [draft,setDraft]=useState('');
  const [error,setError]=useState('');
  const confirmed=useRef('');
  const latest=useRef('');
  const composing=useRef(false);
  const input=useRef<HTMLInputElement>(null);
  const caret=useRef<[number,number] | null>(null);
  useLayoutEffect(()=>{
    if(caret.current && input.current===document.activeElement)
      input.current?.setSelectionRange(...caret.current);
    caret.current=null;
  },[draft]);
  const submit=async () => {
    if(composing.current) return;
    const id=nextId(); latest.current=id;
    try {
      const ack=await transport.edit({rowId,field:node.bind?.slice(1) ?? node.id,
        value:{currency,minor:draft},clientOpId:id});
      if(latest.current!==id || ack.ackClientOpId!==id) return;
      const value=parseMoneyDto(ack.patch[0]?.value);
      if(input.current && value.minor!==input.current.value) caret.current=[input.current.selectionStart ?? 0,input.current.selectionEnd ?? 0];
      confirmed.current=value.minor; setDraft(value.minor); setError('');
    } catch(e) {if(latest.current===id) setError(String(e));}
  };
  return <label>{node.label} <input ref={input} value={draft} onChange={e=>{
    latest.current='';setDraft(e.target.value);
  }} onCompositionStart={()=>{composing.current=true;latest.current='';}}
    onCompositionEnd={()=>{composing.current=false;}} onKeyDown={e=>{
    if(composing.current || e.nativeEvent.isComposing)return;
    if(e.key==='Enter'){e.preventDefault();void submit();}
    if(e.key==='Escape'){latest.current='';setDraft(confirmed.current);setError('');}
  }} onBlur={()=>{if(draft!==confirmed.current)void submit();}}/>{error && <span role="alert">{error}</span>}</label>;
}

export function AfFormRenderer({schema,transport,initialFilters,route}:{
  route?:string; schema:UiSchemaV2; transport:FormTransport; initialFilters?:Filters|undefined;
}) {
  validateUiSchemaCatalog(schema);
  const [selection,setSelection]=useState({filters:initialFilters,epoch:0});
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
  }):React.ReactNode {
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
        event.preventDefault();const data=new FormData(event.currentTarget);
        const field=(k:string)=>String(data.get(k) ?? '');
        setSelection({epoch:selection.epoch+1,filters:{accountId:field('accountId'),currency:field('currency'),
          bookCode:field('bookCode'),period:{start:field('start'),end:field('end')}}});
      }}>
        {(['accountId','bookCode','currency','start','end'] as const).map(k=><label key={k}>{k}
          <input required name={k} type={k==='start'||k==='end'?'date':'text'}
            defaultValue={k==='start'||k==='end'?initialFilters?.period[k]:initialFilters?.[k]}/></label>)}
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
}
