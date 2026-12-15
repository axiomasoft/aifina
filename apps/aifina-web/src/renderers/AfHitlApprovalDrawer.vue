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

const props=defineProps<{queue:Handoff[]}>();
const buckets={urgent:'Срочно',review:'На проверке',correction:'Исправления'};
const bucket=ref(props.queue[0]?.bucket??'review'),done=ref(new Set<string>());
const item=computed(()=>props.queue.find(x=>x.bucket===bucket.value&&!done.value.has(x.requestState)));
const account=ref(''),proof=ref(''),challenge=ref(''),notice=ref(''),busy=ref(false);
const controller=new AbortController();
onBeforeUnmount(()=>controller.abort());
let pending='';
watch(item,x=>{account.value=x?.arguments.cost_account??'';reset();},{immediate:true});
function reset() {proof.value='';challenge.value='';pending='';}
async function confirm(action:string) {
  const x=item.value;
  if(!x || busy.value)return;
  busy.value=true;
  notice.value='';
  const confirmation={action,requestState:x.requestState,
    ...(action==='edit_and_commit'?{costAccount:account.value}:{}),
    ...(action===pending && proof.value?{proofToken:proof.value}:{})};
  reset();
  const name='aifina_edo_post_primary_doc';
  try {
    const response=await bff.request('/mcp/v1',{method:'POST',signal:controller.signal,
      headers:{'MCP-Protocol-Version':'2026-07-28','MCP-Method':'tools/call','MCP-Name':name,'Content-Type':'application/json'},
      body:canonicalBody({id:crypto.randomUUID(),jsonrpc:'2.0',method:'tools/call',
        params:{name,arguments:x.arguments,_meta:{confirmation}}})});
    const {result}=await response.json() as {result:{resultType:string;challenge?:string}};
    if(result.resultType==='completed'){
      done.value.add(x.requestState);
      notice.value=action==='reject'?'Отклонено':'Подтверждено';
    } else if(result.resultType==='input_required' && typeof result.challenge==='string'){
      challenge.value=result.challenge;
      pending=action;
    } else throw Error();
  } catch {notice.value='Не удалось подтвердить решение. Повторите попытку.';}
  finally {busy.value=false;}
}
</script>
<template>
  <fieldset :disabled="busy">
    <legend>Согласования</legend>
    <button v-for="(label,id) in buckets" :key="id" :aria-pressed="bucket===id" @click="bucket=id">{{label}}</button>
    <template v-if="item">
      <h3>{{item.proposal.targetId}}</h3>
      <p>Было · {{formatMoneyMinor(item.proposal.preview.before)}}</p>
      <p>Станет · {{formatMoneyMinor(item.proposal.preview.after)}}</p>
      <label>Счёт затрат<input v-model="account" @input="reset"></label>
      <label v-if="challenge">Подтвердите запрос {{challenge}}<input v-model="proof" type="password"></label>
      <button @click="confirm(account===item.arguments.cost_account?'approve':'edit_and_commit')">Подтвердить</button>
      <button @click="confirm('reject')">Отклонить</button>
    </template>
    <p v-else>Здесь пока нет заявок</p>
    <output>{{notice}}</output>
  </fieldset>
</template>
