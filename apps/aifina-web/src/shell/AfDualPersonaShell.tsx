import {defineComponent, shallowRef, watch, onUnmounted} from 'vue';
import {state} from '../state';
import {AfOwnerCockpitView} from '../cockpit/AfOwnerCockpitView';
import {DetailSplitDocWorkbench} from '../workbench/DetailSplitDocWorkbench';
import {PersonaProblem,type Destination,type Page,type PersonaTransport} from './personaTransport';

export const AfDualPersonaShell = defineComponent((props:{api:PersonaTransport;orgId?:string}) => {
  const [availableRef,setAvailable]=state<Destination[]>([]),[activeRef,setActive]=state('');
  const [pagesRef,setPages]=state<Record<string,Page>>({}),[errorRef,setError]=state('');
  const [busyRef,setBusy]=state(true);
  const lastDraft=shallowRef('');
  const switching=shallowRef(false);
  const [sessionRef,setSession]=state<{api:PersonaTransport;orgId:string;signal:AbortSignal}|undefined>(undefined);
  const message=(e:unknown)=>e instanceof PersonaProblem?e.message
    :(e instanceof Error && e.message==='UNSUPPORTED_UI_SCHEMA_VERSION'?'Неподдерживаемая версия схемы экрана':'Unable to open workspace');
  const orgMatches=(expected:string,page:Page)=>
    !expected || ((!page.orgId || page.orgId===expected) && (!page.drafts || page.drafts.every(d=>!d.orgId || d.orgId===expected)));
  watch(() => [props.api,props.orgId??''] as const, ([api,orgId],_,cleanup) => {
    const controller=new AbortController();
    const {signal}=controller;
    setSession({api,orgId,signal});
    setPages({});setAvailable([]);setError('');setActive('');setBusy(true);
    lastDraft.value='';switching.value=false;
    void (async()=>{
      const nav=await api.shell(signal);
      if(signal.aborted)return;
      if(orgId && nav.orgId && nav.orgId!==orgId){
        setError('Контекст компании не совпадает с выбранной областью.');
        return;
      }
      setAvailable(nav.destinations);
      if(nav.active){
        const page=await api.screen(nav.active.screenKey,'',signal);
        if(signal.aborted)return;
        if(!orgMatches(orgId,page)){
          setError('Контекст компании не совпадает с выбранной областью.');
          return;
        }
        setPages({[nav.active.role]:page});
        setActive(nav.active.role);
      }
    })().catch((e:unknown)=>{
      if(!signal.aborted)setError(message(e));
    }).finally(()=>{if(!signal.aborted)setBusy(false);});
    cleanup(()=>controller.abort());
  },{immediate:true});
  async function select(d:Destination){
    const api=props.api,orgId=props.orgId??'',session=sessionRef.value,busy=busyRef.value;
    if(session?.api!==api||session.orgId!==orgId||session.signal.aborted||switching.value||busy)return;
    const {signal}=session;
    switching.value=true;setBusy(true);setError('');setActive('');setPages({});
    try{
      await api.activate(d.role,signal);
      if(signal.aborted)return;
      const after=d.role==='chief_accountant'&&lastDraft.value?'='+lastDraft.value:'';
      const page=await api.screen(d.screenKey,after,signal);
      if(signal.aborted)return;
      if(!orgMatches(orgId,page)){
        setError('Контекст компании не совпадает с выбранной областью.');
        return;
      }
      setPages({[d.role]:page});setActive(d.role);
    }catch(e){
      if(!signal.aborted)setError(message(e));
    }finally{
      if(!signal.aborted){switching.value=false;setBusy(false);}
    }
  }
  {
    const key=(e:globalThis.KeyboardEvent)=>{
      if(e.altKey&&e.key.toLowerCase()==='p'&&!e.repeat){
        const next=availableRef.value.find(d=>d.role!==activeRef.value);
        if(next){e.preventDefault();void select(next);}
      }
    };
    window.addEventListener('keydown',key);onUnmounted(()=>window.removeEventListener('keydown',key));
  }
  return () => {
    const session = sessionRef.value;
    const active = activeRef.value;
    const available = availableRef.value;
    const pages = pagesRef.value;
    const error = errorRef.value;
    const busy = busyRef.value;
  const api=props.api,orgId=props.orgId??'';
  // Never bind the previous workspace or its draft to a replacement transport or company.
  if(session?.api!==api||session.orgId!==orgId)return null;
  return <section data-af-org-id={orgId}><nav aria-label="Workspace">{available.map(d=><button key={d.role}
    disabled={busy} aria-pressed={active===d.role} onClick={()=>void select(d)}>{d.title}</button>)}</nav>
    {error&&<p role="alert">{error}</p>}
    {active==='owner'&&pages.owner&&<AfOwnerCockpitView screen={pages.owner.screen}/>}
    {pages.chief_accountant&&<DetailSplitDocWorkbench page={pages.chief_accountant} api={api} orgId={orgId} bookmark={id=>{lastDraft.value=id;}} active={active==='chief_accountant'}/>}
  </section>;
  };
}, {props:['api','orgId']});
