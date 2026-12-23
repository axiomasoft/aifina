<script setup lang="ts">
import {onBeforeUnmount, onMounted, ref, shallowRef} from 'vue';
import {useRoute, useRouter} from 'vue-router';
import {bff} from '../transport/bffClient';
import {HttpProblem} from '../transport/http';
import Shell from '../Shell.vue';
import {
  clearReturnTarget,
  probeActiveSession,
  resolveTargetForInstance,
  sanitizeReturnTarget,
  saveReturnTarget,
  type EntryState,
  type InstanceOption,
  type SessionProbeResult,
} from '../transport/session';

const props = withDefaults(defineProps<{
  instances?: InstanceOption[];
  initialTarget?: string;
  loginUrl?: string;
  registerUrl?: string;
  probe?: (signal?: AbortSignal) => Promise<SessionProbeResult>;
}>(), {
  loginUrl: '',
  registerUrl: '',
});

const emit = defineEmits<{
  signIn: [targetPath: string];
  selectInstance: [instance: InstanceOption, targetPath: string];
  cancelSelection: [];
}>();

const route = useRoute();
const router = useRouter();
const state = ref<EntryState>('checking');
const errorCode = ref('');
const requestId = ref('');
const notice = ref('');
const selected = shallowRef<InstanceOption | null>(null);
const pendingTarget = ref('/');
let abortController: AbortController | undefined;

function currentTarget(): string {
  return sanitizeReturnTarget(props.initialTarget ?? route.fullPath);
}

async function runCheck() {
  abortController?.abort();
  const controller = new AbortController();
  abortController = controller;
  state.value = 'checking';
  errorCode.value = '';
  requestId.value = '';
  notice.value = '';
  pendingTarget.value = currentTarget();

  if (props.instances !== undefined) {
    if (props.instances.length === 0) {
      state.value = 'empty';
      return;
    }
    state.value = 'select';
    return;
  }

  const probe = props.probe ?? probeActiveSession;
  const result = await probe(controller.signal);
  if (controller.signal.aborted) return;

  requestId.value = result.requestId;
  errorCode.value = result.code;

  if (result.status === 'authenticated') {
    clearReturnTarget();
    state.value = 'ready';
    return;
  }
  if (result.status === 'empty') {
    state.value = 'empty';
    return;
  }
  if (result.status === 'unauthenticated') {
    saveReturnTarget(pendingTarget.value);
    state.value = 'login';
    return;
  }
  state.value = 'error';
}

function startSignIn() {
  saveReturnTarget(pendingTarget.value);
  emit('signIn', pendingTarget.value);
  if (props.loginUrl) {
    window.location.assign(props.loginUrl);
  }
}

async function chooseInstance(instance: InstanceOption) {
  notice.value = '';
  const check = resolveTargetForInstance(pendingTarget.value, instance);
  if (!check.ok) {
    selected.value = instance;
    notice.value = check.reason;
    return;
  }
  selected.value = instance;
  if (instance.empty) {
    clearReturnTarget();
    state.value = 'empty';
    emit('selectInstance', instance, instance.homePath ?? '/');
    return;
  }
  clearReturnTarget();
  emit('selectInstance', instance, check.path);
  channel?.postMessage({type:'scope-changed', orgId: instance.orgId});
  if (route.fullPath !== check.path) {
    await router.replace(check.path);
  }
  state.value = 'ready';
}

async function openInstanceHome() {
  const instance = selected.value;
  if (!instance) return;
  const home = sanitizeReturnTarget(instance.homePath ?? '/');
  notice.value = '';
  clearReturnTarget();
  if (instance.empty) {
    state.value = 'empty';
    emit('selectInstance', instance, home);
    return;
  }
  emit('selectInstance', instance, home);
  channel?.postMessage({type:'scope-changed', orgId: instance.orgId});
  await router.replace(home);
  state.value = 'ready';
}

function cancelChoice() {
  selected.value = null;
  notice.value = '';
  emit('cancelSelection');
  if (props.instances && props.instances.length > 0) {
    state.value = 'select';
    return;
  }
  state.value = 'login';
}

function handleSessionReady() {
  if (state.value !== 'ready') {
    void runCheck();
  }
}

let channel: BroadcastChannel | undefined;
function onExpired() {
  if (state.value !== 'checking') endSession();
}

function endSession() {
  abortController?.abort();
  bff.clear();
  selected.value = null;
  pendingTarget.value = '/';
  clearReturnTarget();
  errorCode.value = requestId.value = notice.value = '';
  state.value = 'login';
}

async function logout() {
  if (!window.confirm('Выйти из AiFina? Несохранённые изменения будут потеряны.')) return;
  window.dispatchEvent(new Event('aifina:seat-release-requested'));
  const pending = bff.logout();
  window.dispatchEvent(new Event('aifina:session-expired'));
  channel?.postMessage('logout');
  state.value = 'checking';
  try {
    await pending;
    state.value = 'login';
  } catch (error) {
    state.value = 'login';
    if (!(error instanceof HttpProblem && error.status === 401)) {
      notice.value = 'Не удалось подтвердить выход на сервере. Проверьте сеанс и повторите выход.';
      errorCode.value = error instanceof HttpProblem ? error.code : 'aifina.transport.network_error';
    }
  }
}

function onReturn(event: PageTransitionEvent) {
  if (event.persisted) {
    endSession();
    void runCheck();
  }
}

function returnToCompanies() {
  abortController?.abort();
  selected.value = null;
  notice.value = '';
  errorCode.value = '';
  requestId.value = '';
  if (props.instances && props.instances.length > 0) {
    state.value = 'select';
    return;
  }
  void runCheck();
}

onMounted(() => {
  if (typeof BroadcastChannel !== 'undefined') {
    channel = new BroadcastChannel('aifina:session');
    channel.onmessage = (event: MessageEvent<unknown>) => {
      if (event.data === 'logout') {
        endSession();
        window.dispatchEvent(new Event('aifina:session-expired'));
        return;
      }
      if (event.data && typeof event.data === 'object' && 'type' in event.data && event.data.type === 'scope-changed') {
        const nextOrgId = 'orgId' in event.data && typeof event.data.orgId === 'string' ? event.data.orgId : '';
        if (!selected.value?.orgId || nextOrgId !== selected.value.orgId) {
          window.dispatchEvent(new CustomEvent('aifina:scope-changed', {detail: {orgId: nextOrgId}}));
        }
      }
    };
  }
  window.addEventListener('pageshow', onReturn);
  window.addEventListener('aifina:session-expired', onExpired);
  window.addEventListener('aifina:session-ready', handleSessionReady);
  void runCheck();
});

onBeforeUnmount(() => {
  abortController?.abort();
  channel?.close();
  window.removeEventListener('pageshow', onReturn);
  window.removeEventListener('aifina:session-expired', onExpired);
  window.removeEventListener('aifina:session-ready', handleSessionReady);
});
</script>

<template>
  <button v-if="state === 'ready'" type="button" @click="logout">Выйти</button>
  <Shell v-if="state === 'ready'" :key="selected?.orgId ?? 'default'"
    :org-id="selected?.orgId" :org-title="selected?.title"
    :show-company-switch="Boolean(instances && instances.length > 1)"
    @return-to-companies="returnToCompanies" />
  <section v-else class="entry-gate" aria-label="Вход и выбор установки">
    <template v-if="state === 'checking'">
      <h1>AiFina</h1>
      <p role="status">Проверяем сеанс и доступные установки…</p>
    </template>

    <template v-else-if="state === 'login'">
      <h1>Вход в AiFina</h1>
      <p v-if="notice" role="alert">{{notice}}</p>
      <p>Для открытия рабочей области требуется действующий сеанс.</p>
      <p v-if="errorCode" class="entry-code">Код: {{errorCode}}</p>
      <button v-if="loginUrl" type="button" @click="startSignIn">Войти через кабинет</button>
      <button v-else type="button" @click="runCheck">Проверить сеанс снова</button>
      <a v-if="registerUrl" :href="registerUrl">Нет аккаунта? Зарегистрироваться</a>
    </template>

    <template v-else-if="state === 'select'">
      <h1>Выберите установку</h1>
      <p v-if="notice" role="alert">{{notice}}</p>
      <ul class="instance-list">
        <li v-for="inst in (instances ?? [])" :key="inst.id">
          <span>{{inst.title}}</span>
          <button type="button" @click="chooseInstance(inst)">Открыть</button>
        </li>
      </ul>
      <div class="entry-actions">
        <button v-if="selected && notice" type="button" @click="openInstanceHome">
          Открыть главную выбранной установки
        </button>
        <button type="button" @click="cancelChoice">Отмена</button>
      </div>
    </template>

    <template v-else-if="state === 'empty'">
      <h1>Доступных установок или разделов пока нет</h1>
      <p role="status">
        У этой учётной записи ещё нет назначенной компании или прав доступа. Это не ошибка подключения.
      </p>
      <p v-if="errorCode" class="entry-code">Код: {{errorCode}}</p>
      <div class="entry-actions">
        <button type="button" @click="runCheck">Проверить снова</button>
        <button v-if="instances && instances.length > 0" type="button" @click="cancelChoice">
          К списку установок
        </button>
        <a v-if="registerUrl" :href="registerUrl">Создать компанию или зарегистрироваться</a>
      </div>
    </template>

    <template v-else>
      <h1>Ошибка подключения к службе</h1>
      <p role="alert">
        Не удалось проверить сеанс. {{errorCode || 'aifina.transport.network_error'}}
        <template v-if="requestId"> · Код обращения: {{requestId}}</template>
      </p>
      <button type="button" @click="runCheck">Повторить</button>
    </template>
  </section>
</template>

<style scoped>
.entry-gate { max-width: 36rem; margin: 4rem auto; padding: 1.5rem; }
.entry-code { opacity: 0.8; font-size: 0.9rem; }
.instance-list { list-style: none; padding: 0; margin: 1rem 0; }
.instance-list li { display: flex; justify-content: space-between; align-items: center; gap: 1rem; padding: 0.5rem 0; }
.entry-actions { display: flex; flex-wrap: wrap; gap: 0.5rem; margin-top: 1rem; }
</style>
