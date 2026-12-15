<script setup lang="ts">
import {ref,shallowRef,onBeforeUnmount} from 'vue';
import {request} from '../shell/personaTransport';
import {canonicalBody} from '../transport/canonicalBody';
import {bff} from '../transport/bffClient';
import {formatMoneyMinor,type WireMoney} from '../money/wireMoney';

type Report={rows:{accountId:string;turnoverDr:WireMoney;turnoverCr:WireMoney}[];pinnedWatermark:string};
const bookCode=ref(''),currency=ref(''),start=ref(''),end=ref('');
const busy=ref(false),error=ref(''),report=shallowRef<Report>();
const controller=new AbortController();
onBeforeUnmount(()=>controller.abort());
let query:object;
async function run(format?:'pdf'|'xlsx') {
  if(busy.value)return;
  busy.value=true;
  error.value='';
  try {
    if(!format){
      report.value=undefined;
      const filters={bookCode:bookCode.value,currency:currency.value,period:{start:start.value,end:end.value}};
      const body={viewKey:'reports.osv',limit:80,filters};
      const {data}=await request<{data:Report}>('reports/query',body,undefined,controller.signal);
      query={...body,filters:{...filters,pinnedWatermark:data.pinnedWatermark}};
      report.value=data;
    } else {
      const response=await bff.request('/api/v1/reports/export/'+format,{method:'POST',
        signal:controller.signal,body:canonicalBody(query),
        headers:{'Content-Type':'application/json','Idempotency-Key':crypto.randomUUID()}});
      const blob=await response.blob();
      if(controller.signal.aborted)return;
      const link=document.createElement('a');
      link.href=URL.createObjectURL(blob);
      link.download='ОСВ.'+format;
      link.click();
      setTimeout(()=>URL.revokeObjectURL(link.href),1000);
    }
  } catch {error.value='Не удалось получить отчёт. Проверьте параметры и повторите.';}
  finally {busy.value=false;}
}
</script>
<template>
  <h2>Оборотно-сальдовая ведомость</h2>
  <form @submit.prevent="run()" @input="report=undefined">
    <fieldset :disabled="busy">
      <label>Книга<input v-model="bookCode" required></label>
      <label>Валюта<input v-model="currency" required pattern="[A-Z]{3}"></label>
      <label>С<input v-model="start" type="date" required></label>
      <label>По<input v-model="end" type="date" required></label>
      <button>Сформировать ОСВ</button>
    </fieldset>
  </form>
  <p v-if="error" role="alert">{{error}}</p>
  <template v-if="report">
    <table><thead><tr><th>Счёт</th><th>Оборот Дт</th><th>Оборот Кт</th></tr></thead>
      <tbody><tr v-for="(r,i) in report.rows" :key="i">
        <td>{{r.accountId}}</td><td>{{formatMoneyMinor(r.turnoverDr)}}</td><td>{{formatMoneyMinor(r.turnoverCr)}}</td>
      </tr></tbody>
    </table>
    <button :disabled="busy" @click="run('pdf')">PDF</button>
    <button :disabled="busy" @click="run('xlsx')">XLSX</button>
  </template>
</template>
<style scoped>
td,th {padding:8px 20px; text-align:right; font-variant-numeric:tabular-nums}
</style>
