import {useState} from 'react';
import {ordered} from '../grid/gridTransport';
import {parseMoneyDto} from '../transport/apiClient';

const tool = 'aifina_edo_post_primary_doc';
type Handoff = {requestState:string; arguments:Record<string, unknown>; proposal:{targetId:string;preview:{before:unknown;after:unknown}}; journal:unknown};
export function AfHitlApprovalDrawer() {
  const [handoff,setHandoff]=useState<Handoff>();
  const [account,setAccount]=useState('');
  const [proof,setProof]=useState('');
  const [message,setMessage]=useState('');
  const [busy,setBusy]=useState(false);
  const [review,setReview]=useState<{action:string;challenge:string}>();
  function open(raw:string) {
    setHandoff(undefined); setReview(undefined); setProof('');
    try {
      const value=JSON.parse(raw) as Handoff;
      parseMoneyDto(value.proposal.preview.before); parseMoneyDto(value.proposal.preview.after);
      if(typeof value.requestState!=='string' || typeof value.arguments.cost_account!=='string') throw Error('A prepared result is required.');
      setHandoff(value); setAccount(value.arguments.cost_account); setMessage('');
    } catch(e) {setMessage(String(e));}
  }
  async function send(action:string) {
    if(!handoff)return;
    setBusy(true);
    try {
      const confirmation={requestState:handoff.requestState,action,...(action==='edit_and_commit'?{costAccount:account}:{}),...(review?.action===action && proof?{proofToken:proof}:{})};
      const token=sessionStorage.getItem('aifina.bearer');
      const response=await fetch('/mcp/v1',{method:'POST',credentials:'same-origin',headers:{'Content-Type':'application/json','MCP-Protocol-Version':'2026-07-28','MCP-Method':'tools/call','MCP-Name':tool,...(token?{Authorization:'Bearer '+token}:{})},body:JSON.stringify(ordered({jsonrpc:'2.0',id:crypto.randomUUID(),method:'tools/call',params:{name:tool,arguments:handoff.arguments,_meta:{confirmation}}}))});
      const data=await response.json() as {detail?:string;hint?:string;result?:{resultType:string;challenge:string; journal?:unknown}};
      if(!response.ok || !data.result) throw Error(data.hint??data.detail??'Confirmation failed.');
      if(data.result.resultType==='completed'){setMessage(action==='reject'?'Rejected':'Committed');setHandoff(undefined);setReview(undefined);setProof('');}
      else {setReview({action,challenge:data.result.challenge});setHandoff({...handoff,journal:data.result.journal});setMessage('');}
    } catch(e) {setMessage(String(e));} finally {setBusy(false);}
  }
  const amount=(raw:unknown)=>{const m=parseMoneyDto(raw);return m.minor+' '+m.currency;};
  return <section aria-label="Review proposed change"><label>Prepared result<textarea onChange={e=>open(e.target.value)}/></label>
    {handoff && <fieldset disabled={busy}><legend>{handoff.proposal.targetId}</legend>
      <p>Current amount, minor units {amount(handoff.proposal.preview.before)}</p><p>Proposed amount, minor units {amount(handoff.proposal.preview.after)}</p>
      <pre>{JSON.stringify(handoff.journal,null,2)}</pre><label>Expense account<input value={account} onChange={e=>{setAccount(e.target.value);setReview(undefined);setProof('');}}/></label>
      {review && <><p>Step-up challenge <code>{review.challenge}</code></p><label>Verified proof token<input type="password" value={proof} onChange={e=>setProof(e.target.value)}/></label></>}
      {(['approve','edit_and_commit','reject'] as const).map(action=><button key={action} onClick={()=>void send(action)}>{action==='edit_and_commit'?'Approve edited account':action==='reject'?'Reject':'Approve'}</button>)}
    </fieldset>}<p role="status">{message}</p></section>;
}
