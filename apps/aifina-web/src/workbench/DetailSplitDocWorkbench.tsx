import {useEffect,useRef,useState,type KeyboardEvent} from 'react';
import {nodes,type Draft,type Item,type Page,type PersonaTransport} from '../shell/personaTransport';
import {formatMoneyDto,parseMoneyDto} from '../transport/apiClient';

export function DetailSplitDocWorkbench({page,api,active,bookmark}:{page:Page;api:PersonaTransport;active:boolean;bookmark:(id:string)=>void}){
  const [queue,setQueue]=useState<Draft[]>(page.drafts??[]);
  const [statuses,setStatuses]=useState<Record<string,string>>({});
  const [palette,setPalette]=useState(false),[items,setItems]=useState<Item[]>([]);
  const [lookup,setLookup]=useState(false),[error,setError]=useState('');
  const [section,setSection]=useState('');
  const chord=useRef(false),searchEpoch=useRef(0),queueEpoch=useRef(0);
  const sent=useRef(new Set<string>()),host=useRef<HTMLElement>(null);
  const current=queue[0],schema=page.screen.document.schemaJson;
  const all=nodes(schema.root);
  const canPost=all.some(n=>n.id==='posting_toolbar');
  useEffect(()=>{
    ++queueEpoch.current;
    setQueue(existing=>(page.drafts??[]).filter(d=>!sent.current.has(d.id)).map(d=>{
      const saved=existing.find(old=>old.id===d.id && old.orgId===d.orgId && old.revision===d.revision);
      return saved?{...d,resources:saved.resources}:d;
    }));
    setPalette(false);setLookup(false);chord.current=false;
  },[page]);
  useEffect(()=>{if(active&&current)bookmark(current.id);},[active,current,bookmark]);
  useEffect(()=>{if(active)host.current?.focus();},[active]);
  async function search(term:string){
    const epoch=++searchEpoch.current;
    try{const result=await api.search(term);if(epoch===searchEpoch.current)setItems(result);}
    catch(e){if(epoch===searchEpoch.current)setError(String(e));}
  }
  async function fetchPage(after:string,replace:boolean){
    const epoch=++queueEpoch.current;
    try{
      const data=await api.screen(schema.schemaId,after);
      if(epoch===queueEpoch.current)setQueue(old=>{
        const drafts=replace?[]:old;
        const seen=new Set(drafts.map(d=>d.id));
        return [...drafts,...(data.drafts??[]).filter(d=>!seen.has(d.id)&&!sent.current.has(d.id))].slice(0,3);
      });
    }catch(e){if(epoch===queueEpoch.current)setError(String(e));}
  }
  function post(){
    if(!current||!canPost||sent.current.has(current.id))return;
    sent.current.add(current.id);
    setStatuses(s=>({...s,[current.id]:'PENDING_SERVER_ACK'}));
    setQueue(q=>q.filter(d=>d.id!==current.id));
    setLookup(false);host.current?.focus();
    void fetchPage(queue.at(-1)!.id,false);
    void api.post(current).then(ack=>{
      if(ack.aggregateId===current.id && /^cmd_[0-7][0-9A-HJKMNP-TV-Z]{25}$/.test(ack.cmdReceiptId))
        setStatuses(s=>({...s,[current.id]:['POSTED',ack.journalEntryId].filter(Boolean).join(' ')}));
    }).catch(e=>{
      sent.current.delete(current.id);setError(String(e));
      setStatuses(s=>({...s,[current.id]:'Posting failed'}));
      setQueue(q=>[current,...q.filter(d=>d.id!==current.id)].slice(0,3));
    });
  }
  function keys(e:KeyboardEvent){
    if(e.nativeEvent.isComposing)return;
    if(e.ctrlKey&&e.key.toLowerCase()==='k'){e.preventDefault();setPalette(true);void search('');return;}
    if(e.key==='Escape'){setPalette(false);setLookup(false);host.current?.focus();return;}
    if(palette)return;
    if(e.ctrlKey&&e.key==='Enter'){e.preventDefault();if(!e.repeat)post();return;}
    if(e.key==='F4'){e.preventDefault();setLookup(true);return;}
    if(e.target instanceof HTMLInputElement || e.target instanceof HTMLSelectElement){chord.current=false;return;}
    if(e.key==='F2'){e.preventDefault();host.current?.querySelector<HTMLInputElement>('[data-field]')?.focus();return;}
    const key=e.key.toUpperCase();
    if(chord.current)setSection(page.screen.bindings.page_root?.sectionChords?.['G '+key]??'');
    chord.current=key==='G';
  }
  if(!active)return null;
  return <section ref={host} tabIndex={0} onKeyDown={keys} aria-label={schema.title}>
    <h2>{schema.title}</h2><button onClick={()=>{setPalette(true);void search('');}}>Command palette</button>
    {palette&&<aside aria-label="Command palette"><input autoFocus aria-label="Search drafts" onChange={e=>void search(e.target.value)}/>
      {items.map(i=><button key={i.id} onClick={()=>{setPalette(false);void fetchPage('='+i.id,true);}}>{i.label}</button>)}
      <button onClick={()=>setPalette(false)}>Close</button></aside>}
    {error&&<p role="alert">{error}</p>}
    {current&&<div key={current.id} style={{display:'grid',gridTemplateColumns:'1fr 2fr',gap:'1rem'}}>
      <aside><h3>Source document</h3>{current.ocrBoxes.map((b,i)=>
        <button key={i} onClick={()=>document.getElementById('axf-'+b.field)?.focus()}>{b.label}</button>)}</aside>
      <section><p>{current.id}</p>
        {all.filter(n=>n.id==='doc_date'||n.id==='doc_number').map(n=><label key={n.id}>{n.label}
          <input data-field id={'axf-'+n.id} readOnly value={n.id==='doc_date'?current.date:current.number}/></label>)}
        {current.lines.map(l=><p key={l.id}>{l.id} {formatMoneyDto(parseMoneyDto(l.amount))}</p>)}
        {lookup&&<fieldset><legend>Line dimensions</legend>{current.lines.map(l=>
          <label key={l.id}>{l.id}<select aria-label={'Stock dimension '+l.id}
            value={current.resources[l.id]?.warehouseId+'/'+current.resources[l.id]?.itemVariantId}
            onChange={e=>{
              const option=page.dimensions?.find(r=>r.warehouse+'/'+r.variant===e.target.value);
              if(!option)return;
              const resource={scopeKind:'STOCK_SKU',warehouseId:option.warehouse,itemVariantId:option.variant};
              setQueue(q=>q.map(d=>d.id===current.id?{...d,resources:{...d.resources,[l.id]:resource}}:d));
            }}><option value="">Select dimension</option>{page.dimensions?.map(r=>
              <option key={r.warehouse+'/'+r.variant} value={r.warehouse+'/'+r.variant}>{r.warehouse} / {r.variant}</option>)}</select></label>)}</fieldset>}
        {all.filter(n=>n.id.endsWith('_preview')).map(n=><table aria-label={n.id} key={n.id}><thead>
          <tr>{n.columns?.map(c=><th key={c.key}>{c.title}</th>)}</tr></thead><tbody>
            {(current[n.id as 'rsbu_preview'|'mgmt_preview']??[]).map((row,i)=><tr key={i}>
              {n.columns?.map(c=><td key={c.key}>{c.key==='amount'?formatMoneyDto(parseMoneyDto(row[c.key])):String(row[c.key])}</td>)}
            </tr>)}</tbody></table>)}
        {canPost&&<button onClick={post}>Post document</button>}
      </section></div>}
    <output>{section}</output>{Object.entries(statuses).map(([id,status])=><p role="status" key={id}>{id} {status}</p>)}
  </section>;
}
