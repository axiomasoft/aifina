import {useEffect,useRef,useState} from 'react';
import {AfOwnerCockpitView} from '../cockpit/AfOwnerCockpitView';
import {DetailSplitDocWorkbench} from '../workbench/DetailSplitDocWorkbench';
import {PersonaProblem,type Destination,type Page,type PersonaTransport} from './personaTransport';

export function AfDualPersonaShell({api}:{api:PersonaTransport}){
  const [available,setAvailable]=useState<Destination[]>([]),[active,setActive]=useState('');
  const [pages,setPages]=useState<Record<string,Page>>({}),[error,setError]=useState('');
  const [busy,setBusy]=useState(true);
  const lastDraft=useRef('');
  const switching=useRef(false);
  const [session,setSession]=useState<{api:PersonaTransport;signal:AbortSignal}>();
  const message=(e:unknown)=>e instanceof PersonaProblem?e.message:'Unable to open workspace';
  useEffect(()=>{
    const controller=new AbortController();
    const {signal}=controller;
    setSession({api,signal});
    setPages({});setAvailable([]);setError('');setActive('');setBusy(true);
    lastDraft.current='';switching.current=false;
    void (async()=>{
      const nav=await api.shell(signal);
      if(signal.aborted)return;
      setAvailable(nav.destinations);
      if(nav.active){
        const page=await api.screen(nav.active.screenKey,'',signal);
        if(signal.aborted)return;
        setPages({[nav.active.role]:page});
        setActive(nav.active.role);
      }
    })().catch((e:unknown)=>{
      if(!signal.aborted)setError(message(e));
    }).finally(()=>{if(!signal.aborted)setBusy(false);});
    return ()=>controller.abort();
  },[api]);
  async function select(d:Destination){
    if(session?.api!==api||session.signal.aborted||switching.current||busy)return;
    const {signal}=session;
    switching.current=true;setBusy(true);setError('');setActive('');
    try{
      await api.activate(d.role,signal);
      if(signal.aborted)return;
      const after=d.role==='chief_accountant'&&lastDraft.current?'='+lastDraft.current:'';
      const page=await api.screen(d.screenKey,after,signal);
      if(signal.aborted)return;
      setPages(p=>({...p,[d.role]:page}));setActive(d.role);
    }catch(e){
      if(!signal.aborted)setError(message(e));
    }finally{
      if(!signal.aborted){switching.current=false;setBusy(false);}
    }
  }
  useEffect(()=>{
    const key=(e:globalThis.KeyboardEvent)=>{
      if(e.altKey&&e.key.toLowerCase()==='p'&&!e.repeat){
        const next=available.find(d=>d.role!==active);
        if(next){e.preventDefault();void select(next);}
      }
    };
    window.addEventListener('keydown',key);return ()=>window.removeEventListener('keydown',key);
  });
  // Never bind the previous workspace or its draft to a replacement transport.
  if(session?.api!==api)return null;
  return <section><nav aria-label="Workspace">{available.map(d=><button key={d.role}
    disabled={busy} aria-pressed={active===d.role} onClick={()=>void select(d)}>{d.title}</button>)}</nav>
    {error&&<p role="alert">{error}</p>}
    {active==='owner'&&pages.owner&&<AfOwnerCockpitView screen={pages.owner.screen}/>}
    {pages.chief_accountant&&<DetailSplitDocWorkbench page={pages.chief_accountant} api={api} bookmark={id=>{lastDraft.current=id;}} active={active==='chief_accountant'}/>}
  </section>;
}
