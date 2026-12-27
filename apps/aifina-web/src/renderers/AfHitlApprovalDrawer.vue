<script lang="ts">
import type {WireMoney} from '../money/wireMoney';
export type Handoff={
  bucket:'review'|'correction'|'urgent'; requestState:string; arguments:{cost_account:string};
  proposal:{targetId:string;preview:{before:WireMoney;after:WireMoney}};
};
</script>
<script setup lang="ts">
import {computed,onBeforeUnmount,ref,watch} from 'vue';
import {formatMoneyMinor} from '../money/wireMoney';
import {bff} from '../transport/bffClient';
import {canonicalBody} from '../transport/canonicalBody';
import {HttpProblem,isJsonContentType,readRequestId} from '../transport/http';
import {
  approvalAttemptKey,
  approvalStatusLabel,
  describeApprovalHttpFailure,
  isApprovalLocked,
  sanitizeApprovalRef,
  type ApprovalAction,
  type ApprovalAttempt,
  type ApprovalStatusCheckResult,
} from '../shell/approvalAttempts';

const props=defineProps<{
  queue:Handoff[];
  orgId?:string;
  role?:string;
  initiatorLabel?:string;
  attempts?:Record<string,ApprovalAttempt>;
  draftAccounts?:Record<string,string>;
  doneStates?:ReadonlySet<string>;
  checkStatus?:((handoff:Handoff,attempt:ApprovalAttempt,signal?:AbortSignal)=>Promise<ApprovalStatusCheckResult>)|undefined;
  saveAttempt?:((attempt:ApprovalAttempt)=>void)|undefined;
  saveDraftAccount?:((requestState:string,account:string)=>void)|undefined;
  recordDone?:((requestState:string,outcome:'approved'|'rejected')=>void)|undefined;
}>();
const emit=defineEmits<{
  cancel:[];
}>();

const buckets={urgent:'Срочно',review:'На проверке',correction:'Исправления'};
const bucket=ref(props.queue[0]?.bucket??'review');
const localDone=ref(new Set<string>());
const localAttempts=ref<Record<string,ApprovalAttempt>>({});
const localAccounts=ref<Record<string,string>>({});

const doneSet=computed(()=>props.doneStates??localDone.value);
const attemptMap=computed(()=>props.attempts??localAttempts.value);
const accountMap=computed(()=>props.draftAccounts??localAccounts.value);

const item=computed(()=>props.queue.find(x=>x.bucket===bucket.value&&!doneSet.value.has(x.requestState)));
const activeKey=computed(()=>item.value?approvalAttemptKey(props.orgId??'',props.role??'',item.value.requestState):'');
const activeAttempt=computed(()=>activeKey.value?attemptMap.value[activeKey.value]:undefined);
const locked=computed(()=>isApprovalLocked(activeAttempt.value));
const isUncertain=computed(()=>activeAttempt.value?.status==='uncertain');
const isPending=computed(()=>activeAttempt.value?.status==='pending');
const isAuthDenied=computed(()=>activeAttempt.value?.status==='auth_denied');
const hasFailureReason=computed(()=>Boolean(activeAttempt.value?.reason));

const account=ref(''),proof=ref(''),challenge=ref(''),notice=ref(''),busy=ref(false),checking=ref(false);
const readController=new AbortController();
let unmounted=false;
let inflightKey='';
let inflightBase:ApprovalAttempt|null=null;
let pendingStepUpAction='';

function writeAttempt(next:ApprovalAttempt){
  if(props.saveAttempt){
    props.saveAttempt(next);
  } else {
    localAttempts.value={...localAttempts.value,[next.key]:next};
  }
}

function writeAccount(requestState:string,value:string){
  account.value=value;
  if(props.saveDraftAccount){
    props.saveDraftAccount(requestState,value);
  } else {
    localAccounts.value={...localAccounts.value,[requestState]:value};
  }
}

function completeItem(requestState:string,outcome:'approved'|'rejected'){
  if(props.recordDone){
    props.recordDone(requestState,outcome);
  } else {
    const next=new Set(localDone.value);
    next.add(requestState);
    localDone.value=next;
  }
}

onBeforeUnmount(()=>{
  unmounted=true;
  readController.abort();
  if(inflightKey && inflightBase){
    // Never abort-and-unlock a dispatched confirmation: re-opening the panel must keep status-check locked.
    writeAttempt({
      ...inflightBase,
      status:'uncertain',
      reason:'Панель закрыта до получения ответа. Сверьте статус без повторной отправки.',
    });
  }
});

watch(item,x=>{
  if(x){
    const saved=accountMap.value[x.requestState];
    account.value=saved!==undefined?saved:x.arguments.cost_account;
  } else {
    account.value='';
  }
  proof.value='';
  challenge.value='';
  pendingStepUpAction='';
},{immediate:true});

function onAccountInput(e:Event){
  const val=(e.target as HTMLInputElement).value;
  if(item.value)writeAccount(item.value.requestState,val);
  proof.value='';
  challenge.value='';
  pendingStepUpAction='';
}

function dismissNotice(){
  notice.value='';
}

async function confirm(action:ApprovalAction){
  const x=item.value;
  if(!x || busy.value || isApprovalLocked(activeAttempt.value))return;
  const key=approvalAttemptKey(props.orgId??'',props.role??'',x.requestState);
  const currentAccount=account.value;
  const baseAttempt:ApprovalAttempt={
    key,
    orgId:props.orgId??'',
    role:props.role??'',
    requestState:x.requestState,
    targetId:x.proposal.targetId,
    action,
    costAccount:currentAccount,
    status:'pending',
    reason:'',
    supportRef:'',
    receiptRef:'',
  };
  busy.value=true;
  notice.value='';
  const confirmation={action,requestState:x.requestState,
    ...(action==='edit_and_commit'?{costAccount:currentAccount}:{}),
    ...(action===pendingStepUpAction && proof.value?{proofToken:proof.value}:{})};
  proof.value='';
  challenge.value='';
  pendingStepUpAction='';
  inflightKey=key;
  inflightBase=baseAttempt;
  writeAttempt(baseAttempt);
  const name='aifina_edo_post_primary_doc';
  try {
    const response=await bff.request('/mcp/v1',{method:'POST',
      headers:{'MCP-Protocol-Version':'2026-07-28','MCP-Method':'tools/call','MCP-Name':name,'Content-Type':'application/json'},
      body:canonicalBody({id:crypto.randomUUID(),jsonrpc:'2.0',method:'tools/call',
        params:{name,arguments:x.arguments,_meta:{confirmation}}})});
    if(!response.ok){
      const supportRef=sanitizeApprovalRef(readRequestId(response));
      const mapped=describeApprovalHttpFailure(response.status);
      writeAttempt({...baseAttempt,status:mapped.status,reason:mapped.reason,supportRef});
      if(!unmounted)notice.value=mapped.reason;
      return;
    }
    if(!isJsonContentType(response.headers.get('content-type'))){
      const supportRef=sanitizeApprovalRef(readRequestId(response));
      const reason='Получен некорректный ответ вместо JSON. Сверьте статус без повторной отправки.';
      writeAttempt({...baseAttempt,status:'uncertain',reason,supportRef});
      if(!unmounted)notice.value=reason;
      return;
    }
    const payload=await response.json() as {result?:{resultType?:unknown;challenge?:unknown;receiptId?:unknown;planId?:unknown}};
    const result=payload?.result;
    if(result?.resultType==='completed'){
      // Live MCP HITL handler returns `planId` on commit; keep `receiptId` fallback for older callers.
      const receiptRef=sanitizeApprovalRef(result.receiptId??result.planId);
      writeAttempt({...baseAttempt,status:'committed',reason:'',receiptRef});
      completeItem(x.requestState,action==='reject'?'rejected':'approved');
      if(!unmounted)notice.value=action==='reject'?'Отклонено':'Подтверждено';
    } else if(result?.resultType==='input_required' && typeof result.challenge==='string' && result.challenge){
      if(!unmounted){
        challenge.value=result.challenge;
        pendingStepUpAction=action;
      }
      // Step-up requested before commit: clear pending lock so user can submit proof.
      writeAttempt({...baseAttempt,status:'rejected',reason:'Требуется дополнительное подтверждение.'});
    } else {
      const reason='Получен неполный ответ на подтверждение. Сверьте статус без повторной отправки.';
      writeAttempt({...baseAttempt,status:'uncertain',reason});
      if(!unmounted)notice.value=reason;
    }
  } catch(e){
    const status=e instanceof HttpProblem?e.status:0;
    const code=e instanceof HttpProblem?e.code:'';
    const supportRef=e instanceof HttpProblem?sanitizeApprovalRef(e.requestId):'';
    const mapped=describeApprovalHttpFailure(status,code);
    writeAttempt({...baseAttempt,status:mapped.status,reason:mapped.reason,supportRef});
    if(!unmounted)notice.value=mapped.reason;
  } finally {
    if(inflightKey===key){
      inflightKey='';
      inflightBase=null;
    }
    if(!unmounted)busy.value=false;
  }
}

async function runStatusCheck(){
  const x=item.value;
  const attempt=activeAttempt.value;
  if(!x || !attempt || checking.value || attempt.status!=='uncertain')return;
  checking.value=true;
  notice.value='';
  try {
    let outcome:ApprovalStatusCheckResult;
    if(props.checkStatus){
      outcome=await props.checkStatus(x,attempt,readController.signal);
    } else {
      const res=await bff.request('/api/v1/docs/primary/'+encodeURIComponent(x.proposal.targetId),{
        method:'GET',
        credentials:'same-origin',
        signal:readController.signal,
      });
      if(res.status===401 || res.status===403){
        outcome={
          outcome:'auth_denied',
          reason:`Недостаточно прав для проверки статуса (HTTP ${res.status}).`,
          supportRef:sanitizeApprovalRef(readRequestId(res)),
        };
      } else if(!res.ok){
        outcome={
          outcome:'unknown',
          reason:`Не удалось проверить статус (HTTP ${res.status}). Новая отправка остаётся отключённой.`,
        };
      } else if(!isJsonContentType(res.headers.get('content-type'))){
        outcome={
          outcome:'unknown',
          reason:'Ответ проверки статуса имеет неверный формат. Новая отправка остаётся отключённой.',
        };
      } else {
        const data=await res.json() as {status?:unknown;state?:unknown;receiptId?:unknown;journalEntryId?:unknown};
        const st=typeof data.status==='string'?data.status:(typeof data.state==='string'?data.state:'');
        const receiptRef=sanitizeApprovalRef(data.receiptId??data.journalEntryId);
        if(st==='posted'||st==='committed'||st==='approved'||st==='completed'){
          outcome={outcome:'completed',result:'approved',...(receiptRef?{receiptRef}:{})};
        } else if(st==='rejected'){
          outcome={outcome:'completed',result:'rejected',...(receiptRef?{receiptRef}:{})};
        } else if(st==='draft'){
          outcome={outcome:'not_applied',reason:'Подтверждено: операция не применена, документ остался в черновиках.'};
        } else {
          outcome={outcome:'unknown',reason:'Статус операции ещё уточняется. Повторная отправка отключена.'};
        }
      }
    }
    if(unmounted)return;
    if(outcome.outcome==='completed'){
      const resKind=outcome.result??'approved';
      writeAttempt({
        ...attempt,
        status:'committed',
        reason:'',
        receiptRef:sanitizeApprovalRef(outcome.receiptRef)||attempt.receiptRef,
      });
      completeItem(x.requestState,resKind);
      notice.value=resKind==='rejected'?'Отклонено по результатам проверки статуса.':'Подтверждено по результатам проверки статуса.';
    } else if(outcome.outcome==='not_applied'){
      writeAttempt({...attempt,status:'rejected',reason:outcome.reason});
      notice.value=outcome.reason;
    } else if(outcome.outcome==='auth_denied'){
      writeAttempt({
        ...attempt,
        status:'auth_denied',
        reason:outcome.reason,
        supportRef:sanitizeApprovalRef(outcome.supportRef)||attempt.supportRef,
      });
      notice.value=outcome.reason;
    } else {
      writeAttempt({...attempt,status:'uncertain',reason:outcome.reason});
      notice.value=outcome.reason;
    }
  } catch(e){
    if(unmounted)return;
    const status=e instanceof HttpProblem?e.status:0;
    const supportRef=e instanceof HttpProblem?sanitizeApprovalRef(e.requestId):attempt.supportRef;
    if(status===401||status===403){
      const mapped=describeApprovalHttpFailure(status,e instanceof HttpProblem?e.code:'');
      writeAttempt({...attempt,status:'auth_denied',reason:mapped.reason,supportRef});
      notice.value=mapped.reason;
    } else {
      const reason=status>0
        ? `Проверка статуса не удалась (HTTP ${status}). Новая отправка остаётся отключённой.`
        : 'Не удалось связаться с сервером для проверки статуса. Новая отправка остаётся отключённой.';
      writeAttempt({...attempt,status:'uncertain',reason,supportRef});
      notice.value=reason;
    }
  } finally {
    if(!unmounted)checking.value=false;
  }
}
</script>
<template>
  <fieldset :disabled="busy" data-af-approval-drawer>
    <legend>Согласования</legend>
    <button v-for="(label,id) in buckets" :key="id" type="button" :aria-pressed="bucket===id" @click="bucket=id">{{label}}</button>
    <template v-if="item">
      <h3 data-af-approval-target>{{item.proposal.targetId}}</h3>
      <p v-if="props.initiatorLabel" data-af-approval-initiator>Инициатор: {{props.initiatorLabel}}</p>
      <div data-af-approval-compare>
        <p>Было · {{formatMoneyMinor(item.proposal.preview.before)}}</p>
        <p>Станет · {{formatMoneyMinor(item.proposal.preview.after)}}</p>
      </div>
      <label>Счёт затрат<input data-af-approval-account :value="account" :disabled="locked" @input="onAccountInput"></label>
      <label v-if="challenge">Подтвердите запрос {{challenge}}<input v-model="proof" type="password"></label>
      <p v-if="activeAttempt" role="status" data-af-approval-status :data-af-approval-state="activeAttempt.status">
        Статус: {{approvalStatusLabel(activeAttempt.status)}}
        <template v-if="activeAttempt.receiptRef"> · {{activeAttempt.receiptRef}}</template>
        <template v-if="activeAttempt.supportRef"> · Код обращения: {{activeAttempt.supportRef}}</template>
      </p>
      <p v-if="hasFailureReason" role="alert" data-af-approval-reason>{{activeAttempt?.reason}}</p>
      <div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:6px">
        <button type="button" data-af-approval-confirm :disabled="locked" @click="confirm(account===item.arguments.cost_account?'approve':'edit_and_commit')">Подтвердить</button>
        <button type="button" data-af-approval-reject :disabled="locked" @click="confirm('reject')">Отклонить</button>
        <button v-if="isUncertain" type="button" data-af-approval-check-status :disabled="checking" @click="runStatusCheck">Проверить статус</button>
        <button type="button" data-af-approval-cancel :disabled="isPending" @click="emit('cancel')">Отмена</button>
      </div>
    </template>
    <p v-else>Здесь пока нет заявок</p>
    <div style="display:flex;flex-wrap:wrap;gap:6px;align-items:center;margin-top:6px">
      <output data-af-approval-output>{{notice}}</output>
      <button v-if="notice" type="button" data-af-approval-dismiss-notice @click="dismissNotice">Скрыть уведомление</button>
    </div>
  </fieldset>
</template>
