import {registryKey} from '../ui-schema/UiDirectiveRegistry';
import {inject,onBeforeUnmount,withDirectives,defineComponent, shallowRef, watch, watchEffect} from 'vue';
import {state} from '../state';
import {nodes,PersonaProblem,type Draft,type Item,type Page,type PersonaTransport} from '../shell/personaTransport';
import {formatMoneyDto,parseMoneyDto} from '../transport/apiClient';
import {
  createSeatLeaseManager,
  formatSeatExpiry,
  isSeatError,
  type SeatLeaseGrant,
  type SeatSnapshot,
} from '../transport/seatLease';

function isAbort(e:unknown):boolean {
  return (e instanceof DOMException && e.name==='AbortError')
    || (e instanceof Error && e.name==='AbortError');
}

function isAccessOrSchemaError(e:unknown):boolean {
  if (e instanceof PersonaProblem && (e.status===403 || e.code==='aifina.auth.org_mismatch')) return true;
  if (e instanceof Error && e.message==='UNSUPPORTED_UI_SCHEMA_VERSION') return true;
  return false;
}

function isSeatBlockedStatus(status:SeatSnapshot['status']):boolean {
  return status==='exhausted' || status==='contested' || status==='revoked' || status==='error';
}

function seatMessage(snap:SeatSnapshot):string {
  const expiry = snap.earliestExpirySecs ? ` Освобождение ожидается около ${formatSeatExpiry(snap.earliestExpirySecs)}.` : '';
  const code = snap.errorCode ? ` (${snap.errorCode})` : '';
  if (snap.status==='exhausted') {
    return `Все рабочие места заняты${code}.${expiry} Чтение и поиск остаются доступны; заблокировано только проведение, требующее места.`;
  }
  if (snap.status==='contested') {
    return `Слишком частые попытки перехвата места${code}. Повторите позже. Чтение остаётся доступным.`;
  }
  if (snap.status==='revoked') {
    return `Аренда рабочего места отозвана или истекла${code}. Отправка остановлена, локальный черновик сохранён.`;
  }
  if (snap.status==='error') {
    return `Не удалось подтвердить аренду рабочего места${code}. Отправка остановлена, локальный черновик сохранён.`;
  }
  return '';
}

function mergeDraftResources(server:Draft, local:Draft|undefined):Draft {
  if (!local || local.id!==server.id || local.orgId!==server.orgId) return server;
  const lineIds = new Set(server.lines.map(l=>l.id));
  const preserved:Draft['resources'] = {...server.resources};
  for (const [lineId, res] of Object.entries(local.resources)) {
    if (lineIds.has(lineId)) preserved[lineId] = res;
  }
  return {...server, resources: preserved};
}

export const DetailSplitDocWorkbench = defineComponent((props:{
  page:Page;
  api:PersonaTransport;
  active:boolean;
  bookmark:(id:string)=>void;
  orgId?:string|undefined;
  initialFilter?:string|undefined;
  onFilterChange?:((filter:string)=>void)|undefined;
}) => {
  const registry=inject(registryKey,null);
  const [queueRef,setQueue]=state<Draft[]>(props.page.drafts??[]);
  const [statusesRef,setStatuses]=state<Record<string,string>>({});
  const [paletteRef,setPalette]=state(false),[itemsRef,setItems]=state<Item[]>([]);
  const [filterRef,setFilter]=state(props.initialFilter??'');
  const [lookupRef,setLookup]=state(false),[errorRef,setError]=state('');
  const [sectionRef,setSection]=state('');
  const [seatRef,setSeat]=state<SeatSnapshot>({
    status:'idle',expiresAtSecs:null,heartbeatAfterSec:null,occupiedCount:0,earliestExpirySecs:null,errorCode:'',requestId:'',
  });
  const [seatBusyRef,setSeatBusy]=state(false);
  const [seatConfirmRef,setSeatConfirm]=state(false);
  const [seatNoticeRef,setSeatNotice]=state('');
  const chord=shallowRef(false),searchEpoch=shallowRef(0),queueEpoch=shallowRef(0);
  const sent=shallowRef(new Set<string>()),host=shallowRef<HTMLElement|null>(null);
  let disposed=false;
  let seatManager = props.api.seats
    ? createSeatLeaseManager({api:props.api.seats, onChange:s=>{if(!disposed)setSeat(s);}})
    : null;
  function releaseSeat(){
    void seatManager?.release();
    if(!disposed){setSeatConfirm(false);setSeatNotice('');}
  }
  const onReleaseEvent = () => releaseSeat();
  window.addEventListener('aifina:seat-release-requested', onReleaseEvent);
  window.addEventListener('pagehide', onReleaseEvent);
  onBeforeUnmount(() => {
    disposed=true;
    window.removeEventListener('aifina:seat-release-requested', onReleaseEvent);
    window.removeEventListener('pagehide', onReleaseEvent);
    releaseSeat();
  });
  watch(() => props.api.seats, nextSeats => {
    void seatManager?.release();
    seatManager = nextSeats
      ? createSeatLeaseManager({api:nextSeats, onChange:s=>{if(!disposed)setSeat(s);}})
      : null;
    setSeatConfirm(false);
    setSeatNotice('');
    if(!seatManager){
      setSeat({status:'idle',expiresAtSecs:null,heartbeatAfterSec:null,occupiedCount:0,earliestExpirySecs:null,errorCode:'',requestId:''});
    }
  });
  watch(() => props.initialFilter, next => {
    if (next !== undefined && next !== filterRef.value) setFilter(next);
  });
  watch(() => props.orgId, () => {
    ++queueEpoch.value;
    ++searchEpoch.value;
    sent.value = new Set();
    releaseSeat();
    setQueue([]);setItems([]);setStatuses({});setError('');setFilter('');setPalette(false);setLookup(false);chord.value=false;
  });
  watch(() => props.page, page => {
    ++queueEpoch.value;
    setQueue(existing=>(page.drafts??[]).filter(d=>!sent.value.has(d.id)&&(!props.orgId||!d.orgId||d.orgId===props.orgId)).map(d=>{
      const saved=existing.find(old=>old.id===d.id && old.orgId===d.orgId && old.revision===d.revision);
      return saved?{...d,resources:saved.resources}:d;
    }));
    setPalette(false);setLookup(false);chord.value=false;
  });
  watchEffect(()=>{if(props.active && queueRef.value[0])props.bookmark(queueRef.value[0].id);});
  watchEffect(()=>{if(props.active)host.value?.focus();},{flush:"post"});
  return () => {
    const queue = queueRef.value;
    const statuses = statusesRef.value;
    const palette = paletteRef.value;
    const items = itemsRef.value;
    const filter = filterRef.value;
    const lookup = lookupRef.value;
    const error = errorRef.value;
    const section = sectionRef.value;
    const seat = seatRef.value;
    const seatBusy = seatBusyRef.value;
    const seatNeedsConfirm = seatConfirmRef.value;
    const seatNotice = seatNoticeRef.value;
    const seatBlocked = Boolean(seatManager) && isSeatBlockedStatus(seat.status);
  const {page,api,active}=props;
  const current=queue[0],schema=page.screen.document.schemaJson;
  const all=nodes(schema.root);
  const canPost=all.some(n=>n.id==='posting_toolbar');
  async function search(term:string){
    setFilter(term);
    props.onFilterChange?.(term);
    const epoch=++searchEpoch.value;
    try{const result=await api.search(term);if(epoch===searchEpoch.value)setItems(result);}
    catch(e){
      if(isAbort(e)||epoch!==searchEpoch.value)return;
      if(isAccessOrSchemaError(e)){setItems([]);setQueue([]);}
      setError(String(e));
    }
  }
  async function fetchPage(after:string,replace:boolean){
    const epoch=++queueEpoch.value;
    try{
      const data=await api.screen(schema.schemaId,after);
      if(epoch!==queueEpoch.value)return;
      const incoming=data.drafts??[];
      if(props.orgId && incoming.some(d=>d.orgId && d.orgId!==props.orgId)){
        setQueue([]);setItems([]);
        setError('Контекст компании не совпадает с выбранной областью. Документ не открыт.');
        return;
      }
      setQueue(old=>{
        const drafts=replace?[]:old;
        const seen=new Set(drafts.map(d=>d.id));
        return [...drafts,...incoming.filter(d=>!seen.has(d.id)&&!sent.value.has(d.id))].slice(0,3);
      });
    }catch(e){
      if(isAbort(e)||epoch!==queueEpoch.value)return;
      if(isAccessOrSchemaError(e)){setQueue([]);setItems([]);}
      setError(String(e));
    }
  }
  function dispatchPost(draft:Draft, grant:SeatLeaseGrant|undefined){
    if(disposed||sent.value.has(draft.id))return;
    sent.value.add(draft.id);
    setSeatConfirm(false);
    setSeatNotice('');
    setStatuses(s=>({...s,[draft.id]:'PENDING_SERVER_ACK'}));
    setQueue(q=>q.filter(d=>d.id!==draft.id));
    setLookup(false);host.value?.focus();
    const tail = queueRef.value.at(-1);
    if(tail)void fetchPage(tail.id,false);
    const requestPromise = grant ? api.post(draft, grant) : api.post(draft);
    void requestPromise.then(ack=>{
      if(ack.aggregateId===draft.id && /^cmd_[0-7][0-9A-HJKMNP-TV-Z]{25}$/.test(ack.cmdReceiptId))
        setStatuses(s=>({...s,[draft.id]:['POSTED',ack.journalEntryId].filter(Boolean).join(' ')}));
    }).catch(e=>{
      sent.value.delete(draft.id);
      if(seatManager && isSeatError(e)){
        void seatManager.handleWriteProblem(e);
        setSeatConfirm(true);
      } else {
        setError(String(e));
      }
      setStatuses(s=>({...s,[draft.id]:'Posting failed'}));
      setQueue(q=>[draft,...q.filter(d=>d.id!==draft.id)].slice(0,3));
    });
  }
  async function recoverSeatAndDraft(){
    const manager = seatManager;
    if(!manager || seatBusyRef.value)return;
    const targetDraft = current;
    const org = props.orgId;
    setSeatBusy(true);
    setError('');
    setSeatNotice('');
    try{
      await manager.acquire();
      if(disposed || props.orgId!==org)return;
      const nav = await api.shell();
      if(disposed || props.orgId!==org)return;
      const allowed = nav.destinations.some(d=>d.role==='chief_accountant' || d.screenKey===schema.schemaId);
      if(!allowed){
        releaseSeat();
        setQueue([]);
        setError('Право проведения отозвано. Доступ к документу ограничен.');
        return;
      }
      if(!targetDraft){
        setSeatNotice('Рабочее место получено.');
        return;
      }
      const refreshed = await api.screen(schema.schemaId, '='+targetDraft.id);
      if(disposed || props.orgId!==org)return;
      const serverDoc = (refreshed.drafts??[]).find(d=>d.id===targetDraft.id);
      if(!serverDoc){
        setSeatNotice(`Документ ${targetDraft.id} больше не в очереди черновиков. Сверьте исход перед повтором.`);
        setSeatConfirm(false);
        return;
      }
      if(org && serverDoc.orgId && serverDoc.orgId!==org){
        releaseSeat();
        setQueue([]);
        setError('Контекст компании не совпадает с выбранной областью. Документ не открыт.');
        return;
      }
      const merged = mergeDraftResources(serverDoc, targetDraft);
      setQueue(q=>[merged, ...q.filter(d=>d.id!==merged.id)].slice(0,3));
      setSeatConfirm(true);
      if(serverDoc.revision !== targetDraft.revision){
        setSeatNotice(`Редакция документа изменилась на сервере (была r${targetDraft.revision}, стала r${serverDoc.revision}). Черновик обновлён с сохранением ваших правок; требуется новое подтверждение проведения.`);
      } else {
        setSeatNotice(`Место получено, права и редакция r${serverDoc.revision} сверены. Локальный черновик восстановлен; подтвердите проведение заново.`);
      }
    }catch(e){
      if(isAbort(e)||disposed)return;
      if(isAccessOrSchemaError(e)){
        releaseSeat();
        setQueue([]);
        setItems([]);
        setError(String(e));
      } else if(!isSeatError(e)){
        setError(String(e));
      }
    }finally{
      if(!disposed)setSeatBusy(false);
    }
  }
  function post(explicitConfirm = false){
    if(!current||!canPost||sent.value.has(current.id)||seatBusyRef.value)return;
    if(!seatManager){
      dispatchPost(current, undefined);
      return;
    }
    if(isSeatBlockedStatus(seatRef.value.status))return;
    if(seatConfirmRef.value && !explicitConfirm)return;
    const draft = current;
    const org = props.orgId;
    setSeatBusy(true);
    setError('');
    void seatManager.ensureForWrite().then(grant=>{
      if(disposed || props.orgId!==org)return;
      const live = queueRef.value.find(d=>d.id===draft.id && d.revision===draft.revision);
      if(!live)return;
      dispatchPost(live, grant);
    }).catch(e=>{
      if(isAbort(e)||disposed)return;
      if(isSeatError(e)){
        setSeatConfirm(true);
      } else {
        setError(String(e));
      }
    }).finally(()=>{
      if(!disposed)setSeatBusy(false);
    });
  }
  function keys(e:KeyboardEvent){
    if(e.isComposing)return;
    if(e.ctrlKey&&e.key.toLowerCase()==='k'){e.preventDefault();setPalette(true);void search(filterRef.value);return;}
    if(e.key==='Escape'){setPalette(false);setLookup(false);host.value?.focus();return;}
    if(palette)return;
    if(e.ctrlKey&&e.key==='Enter'){e.preventDefault();if(!e.repeat)post(false);return;}
    if(e.key==='F4'){e.preventDefault();setLookup(true);return;}
    if(e.target instanceof HTMLInputElement || e.target instanceof HTMLSelectElement){chord.value=false;return;}
    if(e.key==='F2'){e.preventDefault();host.value?.querySelector<HTMLInputElement>('[data-field]')?.focus();return;}
    const key=e.key.toUpperCase();
    if(chord.value)setSection(page.screen.bindings.page_root?.sectionChords?.['G '+key]??'');
    chord.value=key==='G';
  }
  if(!active)return null;
  const seatBannerText = seatMessage(seat);
  const postLabel = seatNeedsConfirm ? 'Подтвердить проведение' : 'Post document';
  const postButton=<button disabled={seatBlocked||seatBusy} onClick={()=>post(true)}>{postLabel}</button>;
  return <section ref={host} tabindex={0} onKeydown={keys} aria-label={schema.title}>
    <h2>{schema.title}</h2><button onClick={()=>{setPalette(true);void search(filter);}}>Command palette</button>
    {seatManager&&seat.status==='active'&&seat.expiresAtSecs&&<p role="status" data-af-seat-status="active">Место активно до {formatSeatExpiry(seat.expiresAtSecs)}</p>}
    {seatBannerText&&<div role="alert" data-af-seat-status={seat.status}>
      <p>{seatBannerText}</p>
      <button type="button" disabled={seatBusy} onClick={()=>void recoverSeatAndDraft()}>Проверить место и обновить черновик</button>
    </div>}
    {seatNotice&&<p role="status" data-af-seat-notice="1">{seatNotice}</p>}
    {palette&&<aside aria-label="Command palette"><input autofocus aria-label="Search drafts" value={filter} onInput={e=>void search((e.target as HTMLInputElement).value)}/>
      {items.map(i=><button key={i.id} onClick={()=>{setPalette(false);props.bookmark(i.id);void fetchPage('='+i.id,true);}}>{i.label}</button>)}
      <button onClick={()=>setPalette(false)}>Close</button></aside>}
    {error&&<p role="alert">{error}</p>}
    {current&&<div key={current.id} style={{display:'grid',gridTemplateColumns:'1fr 2fr',gap:'1rem'}}>
      <aside><h3>Source document</h3>{current.ocrBoxes.map((b,i)=>
        <button key={i} onClick={()=>document.getElementById('axf-'+b.field)?.focus()}>{b.label}</button>)}</aside>
      <section><p>{current.id}</p>
        {all.filter(n=>n.id==='doc_date'||n.id==='doc_number').map(n=><label key={n.id}>{n.label}
          <input data-field id={'axf-'+n.id} readonly value={n.id==='doc_date'?current.date:current.number}/></label>)}
        {current.lines.map(l=><p key={l.id}>{l.id} {formatMoneyDto(parseMoneyDto(l.amount))}</p>)}
        {lookup&&<fieldset><legend>Line dimensions</legend>{current.lines.map(l=>
          <label key={l.id}>{l.id}<select aria-label={'Stock dimension '+l.id}
            value={current.resources[l.id]?.warehouseId+'/'+current.resources[l.id]?.itemVariantId}
            onChange={e=>{
              const option=page.dimensions?.find(r=>r.warehouse+'/'+r.variant===(e.target as HTMLInputElement).value);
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
        {canPost&&(registry?withDirectives(postButton,[[registry.bind,'doc.primary.post']]):postButton)}
      </section></div>}
    <output>{section}</output>{Object.entries(statuses).map(([id,status])=><p role="status" key={id}>{id} {status}</p>)}
  </section>;
  };
}, {props:['page','api','active','bookmark','orgId','initialFilter','onFilterChange']});
