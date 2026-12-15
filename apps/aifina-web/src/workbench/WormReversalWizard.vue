<script setup lang="ts">
import {ref,onBeforeUnmount} from 'vue';
import {request} from '../shell/personaTransport';
const props=defineProps<{entryId:string}>();
const emit=defineEmits<{close:[];reversed:[]}>();
const reason=ref(''),date=ref(''),busy=ref(false),review=ref(false),error=ref('');
const controller=new AbortController();
onBeforeUnmount(()=>controller.abort());
let key=crypto.randomUUID();
async function submit() {
  if(!review.value){review.value=true;key=crypto.randomUUID();return;}
  if(busy.value)return;
  busy.value=true;
  try {
    await request('ledger/entries/'+encodeURIComponent(props.entryId)+'/red-storno',
      {occurredOn:date.value,reason:reason.value},key,controller.signal);
    emit('reversed');
  } catch {error.value='Сторно не подтверждено. Проверьте период и повторите.';}
  finally {busy.value=false;}
}
</script>

<template>
  <form @submit.prevent="submit">
    <h2>Исправить документ</h2>
    <p>Было · запись {{entryId}}</p>
    <fieldset :disabled="busy">
      <label>Дата исправления<input v-model="date" type="date" required :readonly="review"></label>
      <label>Причина<input v-model.trim="reason" required :readonly="review"></label>
      <p v-if="review">Станет · отдельная сторнирующая запись от {{date}}. Оригинал сохранится.</p>
      <p v-if="error" role="alert">{{error}}</p>
      <button :disabled="!reason">{{review?'Подтвердить сторно':'Проверить'}}</button>
      <button type="button" @click="emit('close')">Отмена</button>
    </fieldset>
  </form>
</template>
