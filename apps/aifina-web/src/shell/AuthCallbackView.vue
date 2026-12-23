<script setup lang="ts">
import {onMounted, ref} from 'vue';
import {useRoute, useRouter} from 'vue-router';
import {
  completeAuthCallback,
  extractCallbackParams,
  probeActiveSession,
  readReturnTarget,
  sanitizeReturnTarget,
  type SessionProbeResult,
} from '../transport/session';

const props = defineProps<{
  exchange?: (token: string) => Promise<void>;
  probe?: () => Promise<SessionProbeResult>;
}>();

const route = useRoute();
const router = useRouter();
const status = ref<'processing' | 'consumed' | 'failed'>('processing');
const errorCode = ref('');
const requestId = ref('');
const message = ref('Завершаем вход и проверяем доступ к документу…');
const targetPath = ref('/');

async function returnToEntry() {
  await router.replace('/');
}

onMounted(async () => {
  const saved = readReturnTarget();
  const {token, target} = extractCallbackParams(route.query, saved);
  targetPath.value = sanitizeReturnTarget(target);

  // Scrub one-time callback parameters from browser history before awaiting exchange.
  if (Object.keys(route.query).length > 0 || route.hash) {
    await router.replace({path: '/auth/callback'});
  }

  const outcome = await completeAuthCallback({
    token,
    target: targetPath.value,
    ...(props.exchange ? {exchange: props.exchange} : {}),
  });

  if (outcome.status === 'completed') {
    await router.replace(outcome.target);
    return;
  }

  if (outcome.status === 'already_consumed' || outcome.status === 'missing') {
    const probe = props.probe ?? (() => probeActiveSession());
    const session = await probe();
    if (session.status === 'authenticated') {
      await router.replace(outcome.target);
      return;
    }
    status.value = 'consumed';
    message.value = outcome.status === 'already_consumed'
      ? 'Эта ссылка возврата уже была обработана. Повторный обмен не выполняется.'
      : 'Параметр одноразового входа отсутствует или уже удалён из адреса.';
    return;
  }

  status.value = 'failed';
  errorCode.value = outcome.code;
  requestId.value = outcome.requestId;
  message.value = 'Не удалось завершить вход из кабинета.';
});
</script>

<template>
  <section class="callback-gate" aria-label="Завершение входа">
    <h1>AiFina</h1>
    <p v-if="status === 'processing'" role="status">{{message}}</p>

    <template v-else-if="status === 'consumed'">
      <p role="status">{{message}}</p>
      <button type="button" @click="returnToEntry">Перейти к выбору установки и входу</button>
    </template>

    <template v-else>
      <p role="alert">
        {{message}}
        <template v-if="errorCode"> Код: {{errorCode}}</template>
        <template v-if="requestId"> · Код обращения: {{requestId}}</template>
      </p>
      <button type="button" @click="returnToEntry">Вернуться ко входу</button>
    </template>
  </section>
</template>

<style scoped>
.callback-gate { max-width: 36rem; margin: 4rem auto; padding: 1.5rem; }
</style>
