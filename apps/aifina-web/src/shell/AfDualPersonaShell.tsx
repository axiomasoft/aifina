import {useEffect,useRef,useState} from 'react';
import {AfOwnerCockpitView} from '../cockpit/AfOwnerCockpitView';
import {DetailSplitDocWorkbench} from '../workbench/DetailSplitDocWorkbench';
import {type Destination,type Page,type PersonaTransport} from './personaTransport';

export function AfDualPersonaShell({api}:{api:PersonaTransport}){
  const [available,setAvailable]=useState<Destination[]>([]),[active,setActive]=useState('');
  const [pages,setPages]=useState<Record<string,Page>>({}),[error,setError]=useState('');
  const [busy,setBusy]=useState(true);
  const lastDraft=useRef('');
  const switching=useRef(false);
  useEffect(()=>{
    let live=true;
    void (async()=>{
      const nav=await api.shell();if(!live)return;
      setAvailable(nav.destinations);
      if(nav.active){
        setActive(nav.active.role);
        const page=await api.screen(nav.active.screenKey);
        if(live)setPages({[nav.active.role]:page});
      }
    })().catch(e=>{if(live)setError(String(e));}).finally(()=>{if(live)setBusy(false);});
    return ()=>{live=false;};
  },[api]);
  async function select(d:Destination){
    if(switching.current||busy)return;
    switching.current=true;setBusy(true);setError('');setActive('');
    try{
      await api.activate(d.role);
      const page=await api.screen(d.screenKey,d.role==='chief_accountant'&&lastDraft.current?'='+lastDraft.current:'');
      setPages(p=>({...p,[d.role]:page}));setActive(d.role);
    }catch(e){setError(String(e));}finally{switching.current=false;setBusy(false);}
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
  return <section><nav aria-label="Workspace">{available.map(d=><button key={d.role}
    disabled={busy} aria-pressed={active===d.role} onClick={()=>void select(d)}>{d.title}</button>)}</nav>
    {error&&<p role="alert">{error}</p>}
    {active==='owner'&&pages.owner&&<AfOwnerCockpitView screen={pages.owner.screen}/>}
    {pages.chief_accountant&&<DetailSplitDocWorkbench page={pages.chief_accountant} api={api} bookmark={id=>{lastDraft.current=id;}} active={active==='chief_accountant'}/>}
  </section>;
}
