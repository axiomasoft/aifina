<script setup lang="ts">
import {onMounted, ref} from 'vue';
import {useRoute, useRouter} from 'vue-router';
import {
  completeAuthCallback,
  extractCallbackParams,
  extractTargetOrg,
  isDocumentDeepLink,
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
const status = ref<'processing' | 'consumed' | 'forbidden' | 'mismatch' | 'empty' | 'failed'>('processing');
const errorCode = ref('');
const requestId = ref('');
const message = ref('Завершаем вход и проверяем доступ к документу…');
const targetPath = ref('/');

async function returnToEntry() {
  await router.replace('/');
}

async function verifyAndNavigate(target: string, fallbackState: 'consumed' | 'failed') {
  const probe = props.probe ?? (() => probeActiveSession());
  const session = await probe();
  requestId.value = session.requestId;
  errorCode.value = session.code;

  if (session.status === 'authenticated') {
    const targetOrg = extractTargetOrg(target);
    const serverOrg = session.orgId?.trim() ?? '';
    if (targetOrg && serverOrg && targetOrg !== serverOrg) {
      status.value = 'mismatch';
      message.value = 'Ссылка относится к другой компании. Выберите подходящую установку.';
      return;
    }
    if (isDocumentDeepLink(target) && !targetOrg && !serverOrg) {
      status.value = 'mismatch';
      message.value = 'Не удалось подтвердить компанию для запрошенного документа. Выберите установку вручную.';
      return;
    }
    await router.replace(target);
    return;
  }

  if (session.status === 'forbidden') {
    status.value = 'forbidden';
    message.value = 'Недостаточно прав для открытия запрошенной цели. Выберите доступную установку.';
    return;
  }

  if (session.status === 'empty') {
    status.value = 'empty';
    message.value = 'У этой учётной записи пока нет доступных установок или разделов.';
    return;
  }

  if (session.status === 'error') {
    status.value = 'failed';
    message.value = 'Ошибка подключения к службе при проверке цели.';
    return;
  }

  status.value = fallbackState;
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
    await verifyAndNavigate(outcome.target, 'failed');
    if (status.value === 'failed' && !errorCode.value) {
      message.value = 'Сеанс не подтверждён после входа. Повторите вход через выбор установки.';
    }
    return;
  }

  if (outcome.status === 'already_consumed' || outcome.status === 'missing') {
    const defaultMsg = outcome.status === 'already_consumed'
      ? 'Эта ссылка возврата уже была обработана. Повторный обмен не выполняется.'
      : 'Параметр одноразового входа отсутствует или уже удалён из адреса.';
    message.value = defaultMsg;
    await verifyAndNavigate(outcome.target, 'consumed');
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

    <template v-else-if="status === 'empty'">
      <p role="status">{{message}}</p>
      <p v-if="errorCode" class="entry-code">Код: {{errorCode}}</p>
      <button type="button" @click="returnToEntry">К выбору установки и входу</button>
    </template>

    <template v-else-if="status === 'forbidden'">
      <p role="alert" data-af-callback-forbidden="1">
        {{message}}
        <template v-if="errorCode"> Код: {{errorCode}}</template>
        <template v-if="requestId"> · Код обращения: {{requestId}}</template>
      </p>
      <button type="button" @click="returnToEntry">Вернуться к выбору установки</button>
    </template>

    <template v-else-if="status === 'mismatch'">
      <p role="alert" data-af-callback-mismatch="1">{{message}}</p>
      <button type="button" @click="returnToEntry">Вернуться к выбору установки</button>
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
.entry-code { opacity: 0.8; font-size: 0.9rem; }
</style>
