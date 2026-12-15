<script setup lang="ts">
import {computed,nextTick,onBeforeUnmount,ref,shallowReactive,watch} from 'vue';
import {parsePrefixedUlid} from '../transport/apiClient';
import {HttpProblem} from '../transport/http';
import {cancel_ai_run,cloudHelp,rpc} from './transport';
import {callAgentFunction,catalog,chatId as id,decodeEvent,edge,record,string,type AiChatEvent,type Call,type Json} from './catalog';

const props=defineProps<{
  visible:boolean;screen:string;epoch:number;draftId:string;org:string;
  deliver:(kind:string,target:string,id:string)=>Promise<boolean>;
}>();
type Thread={surfaceId:string;messages:AiChatEvent[];run:AbortController|null;input:string;state:string};
const threads=shallowReactive<Thread[]>([]);
const selected=ref(0);
const current=computed(()=>threads[selected.value]!);
const log=ref<HTMLElement>();
let org=props.org,persona:unknown;
function create(){
  threads.push(shallowReactive({surfaceId:id('thr'),messages:[],run:null,input:'',state:'open'}));
  selected.value=threads.length-1;
}
create();
function cancel(t:Thread) {
  t.run?.abort();
  t.run=null;
}
function seal(){
  proof.value='';
  for(const t of threads){
    t.state='sealed_persona_switch';
    cancel(t);
    t.input='';
    t.messages=[];
  }
}
defineExpose({seal});
onBeforeUnmount(seal);
const proof=ref('');
window.addEventListener('aifina:session-expired',seal);
onBeforeUnmount(()=>window.removeEventListener('aifina:session-expired',seal));
watch([selected,()=>props.visible],()=>{proof.value='';});
function add(t:Thread,item:AiChatEvent){
  t.messages=[...t.messages,item];
  void nextTick(()=>{if(log.value && current.value===t)log.value.scrollTop=log.value.scrollHeight;});
}
async function run(label:string,work:(t:Thread,signal:AbortSignal)=>Promise<void>){
  const t=current.value;
  if(t.run||t.state!=='open'||!props.visible)return;
  proof.value='';
  const controller=new AbortController();
  t.run=controller;
  add(t,{kind:'user',text:label});
  try {await work(t,controller.signal);}
  catch(e){
    if(!controller.signal.aborted)add(t,{kind:'error',text:e instanceof HttpProblem && e.status===403?
      'Действие запрещено · '+(e.code||'Проверьте подтверждение'): 'Запрос не выполнен. Проверьте данные.'});
  }finally{if(t.run===controller)t.run=null;}
}
function foreground(t:Thread,epoch:number){
  return t===current.value && props.visible && !document.hidden && props.epoch===epoch;
}
function tool(name:string,target:string,label:string){
  return run(label,async(t,signal)=>{
    const call:Call={surfaceId:t.surfaceId,functionCallId:id('tcl')};
    const epoch=props.epoch;
    const args=callAgentFunction(name,target,epoch);
    const stop=()=>{void cancel_ai_run(call.functionCallId).catch(()=>undefined);};
    signal.addEventListener('abort',stop,{once:true});
    const result=await rpc(call.functionCallId,'tools/call',{name:name.replace('.','__'),arguments:args,_meta:{catalog,...call}})
      .finally(()=>signal.removeEventListener('abort',stop));
    signal.throwIfAborted();
    const meta=record(result._meta);
    if((meta.surfaceId!==undefined && meta.surfaceId!==call.surfaceId)||
       (meta.functionCallId!==undefined && meta.functionCallId!==call.functionCallId)||
       (meta.catalog!==undefined && meta.catalog!==catalog))throw TypeError('correlation');
    const decode=(event:Json)=>decodeEvent({catalog,...call,...event},call);
    if(name==='doc.propose_commit'){
      const card=decode({...record(meta.hitl),kind:'hitl_card'});
      if(card.draft?.docId!==target)throw TypeError('draft');
      add(t,card);
    }else{
      const d=record(meta.uiDirective),payload=record(d.payload);
      const scope=parsePrefixedUlid(d.expectedOrgId);
      if(!scope.startsWith('org_')||(org && scope!==org)||!Number.isSafeInteger(d.expectedPersonaEpoch)||
        (persona!==undefined && d.expectedPersonaEpoch!==persona))throw TypeError('rejected_persona_mismatch');
      if(d.kind!==name||d.version!=='1'||d.applyIfBackground!==false||d.expectedScreenEpoch!==epoch)
        throw TypeError('directive');
      org=scope;persona=d.expectedPersonaEpoch;
      if(name==='ui.render_inline_table'){
        if(target.startsWith('doc_')&&payload.docId!==target)throw TypeError('document');
        add(t,decode({kind:'ui_directive',component:'inline_table',payload}));
      }else{
        edge('ui_directive','action');
        if(payload.target!==target)throw TypeError('target');
        if(!foreground(t,epoch)){
          add(t,{kind:'stale_pending',text:'Экран изменился. Повторите переход.'});
          return;
        }
        if(!await props.deliver(name,target,id('uid')))throw TypeError('target');
      }
    }
    signal.throwIfAborted();
    if(Array.isArray(meta.events))for(const event of meta.events as unknown[]){
      const value=record(event);
      if(!['text_delta','tool_status','usage_update','error','done','elicitation_card'].includes(string(value.kind)))
        throw TypeError('event');
      add(t,decodeEvent(value,call));
    }
  });
}
function search(){
  const q=current.value.input.trim();
  current.value.input='';
  void tool('ui.render_inline_table',q,q||'Черновики');
}
function help(){
  return run('Справка по учёту',async(t,signal)=>{
    const text=await cloudHelp(signal);
    signal.throwIfAborted();
    add(t,{kind:'help',text});
  });
}
// Private UI capability. The factor and server token never enter chat state or agent arguments.
function approve(event:MouseEvent,card:AiChatEvent){
  if(!event.isTrusted||!card.draft||card.receipt||!proof.value||current.value.messages.at(-1)!==card)return;
  const proofToken=proof.value,draft=card.draft,epoch=props.epoch;
  proof.value='';
  const t=current.value;
  if(t.run||t.state!=='open'||!foreground(t,epoch))return;
  const controller=new AbortController();
  t.run=controller;
  void (async()=>{
    const issued=await rpc(id('tcl'),'app/approve',{draft,proofToken});
    const approval_token=string(record(issued._meta).approval_token);
    if(controller.signal.aborted||!foreground(t,epoch))return;
    // Cancellation stops reads only. A submitted commit must be reconciled by its receipt.
    t.state='committing';
    const committed=await rpc(id('tcl'),'tools/call',{name:'app__commit_approved',arguments:{draft,approval_token}});
    if(controller.signal.aborted)return;
    card.receipt=string(record(committed.structuredContent).receiptId);
    add(t,{kind:'done',text:'Проведено · '+card.receipt});
  })().catch(()=>{
    if(!controller.signal.aborted)add(t,{kind:'error',text:'Проверьте статус документа и запросите новую карточку.'});
  }).finally(()=>{if(t.run===controller){t.run=null;t.state='open';}});
}
</script>

<template>
  <section class="assistant" aria-label="AI Chat">
    <div class="top"><strong>AI Chat</strong><button @click="create">+ Новый чат</button></div>
    <nav aria-label="Чаты">
      <button v-for="(t,i) in threads" :key="t.surfaceId" :aria-pressed="selected===i" @click="selected=i">Чат {{i+1}}</button>
    </nav>
    <div ref="log" role="log">
      <p v-if="!current.messages.length">Найдите черновик по номеру или откройте справку. Справка получает только название темы.</p>
      <article v-for="(m,i) in current.messages" :key="i" :class="m.kind">
        <table v-if="m.rows?.length"><tbody>
          <tr v-for="r in m.rows" :key="r.id"><td>
            <button :disabled="!!current.run" @click="tool('ui.render_inline_table',r.id,'Сумма документа')">{{r.label}}</button>
          </td><td>{{r.value}}</td></tr>
        </tbody></table>
        <span v-else-if="m.rows">Черновиков нет</span>
        <p>{{m.text}}</p>
        <button v-if="m.kind==='help'||m.kind==='stale_pending'" @click="tool('ui.navigate',screen,'Перейти к разделу')">Перейти к разделу</button>
        <button v-if="m.rows" @click="tool('ui.open_report','studio.journal','Открыть отчёт')">Открыть отчёт</button>
        <template v-if="m.draft && i===current.messages.length-1">
          <small>Платёж в банк не отправляется. Подтвердите проведение документа.</small>
          <p>{{m.challenge}}</p>
          <input v-model="proof" aria-label="HumanActorProof" placeholder="Подтверждение второго фактора" autocomplete="off" type="password">
          <button :disabled="!proof||!!current.run" @click="approve($event,m)">Подтвердить проведение</button>
        </template>
      </article>
    </div>
    <p v-if="current.state==='committing'" role="status">Ожидаем квитанцию…</p>
    <button v-else-if="current.run" @click="cancel(current)">Отменить запрос</button>
    <fieldset v-else-if="current.state==='open'">
      <button @click="help">Справка</button>
      <template v-if="draftId">
        <button @click="tool('ui.render_inline_table',draftId,'Сумма документа')">Сумма документа</button>
        <button @click="tool('ui.highlight_control','doc.primary.post','Где провести вручную?')">Показать кнопку</button>
        <button @click="tool('doc.propose_commit',draftId,'Проверить документ')">Проверить документ</button>
      </template>
      <form @submit.prevent="search">
        <input v-model="current.input" aria-label="Номер документа" placeholder="Номер документа">
        <button>Найти</button>
      </form>
    </fieldset>
  </section>
</template>
<style scoped>
.assistant {display:flex;flex-direction:column;gap:.6rem;max-height:70vh;font-size:.9rem}
.top, form {display:flex;align-items:center;justify-content:space-between}
input {min-width:0;max-width:95%;flex:1}
nav {white-space:nowrap;overflow-x:auto;flex:none}
button {border-color:color-mix(in srgb,currentColor 20%,transparent);margin:.12rem;padding:.36rem .55rem}
[role=log] {overflow:auto;min-height:6rem;overflow-wrap:anywhere}
article {background:var(--af-canvas);border-radius:.7rem;padding:.65rem;margin-bottom:.5rem;white-space:pre-line}
.user {width:fit-content;margin-left:auto;background:var(--af-brand-accent);color:var(--af-color-on-accent,white)}
table {width:100%;font-variant-numeric:tabular-nums}
td:last-child {text-align:right}
</style>
