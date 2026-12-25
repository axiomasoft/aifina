<script setup lang="ts">
import {onBeforeUnmount, onMounted, ref, shallowRef} from 'vue';
import {useRoute, useRouter} from 'vue-router';
import {bff, classifyBffFailure, type BffFailureKind} from '../transport/bffClient';
import {HttpProblem} from '../transport/http';
import type {PersonaTransport} from './personaTransport';
import Shell from '../Shell.vue';
import {
  clearReturnTarget,
  extractTargetOrg,
  probeActiveSession,
  resolveTargetForInstance,
  sanitizeReturnTarget,
  saveReturnTarget,
  type EntryState,
  type InstanceOption,
  type SessionProbeResult,
} from '../transport/session';
import {
  clearAllDraftSnapshots,
  clearOtherOrgDrafts,
  consumeExpiredReturnTarget,
  markSessionExpiredContext,
} from '../transport/sessionDraftRecovery';

const props = withDefaults(defineProps<{
  instances?: InstanceOption[];
  initialTarget?: string;
  loginUrl?: string;
  registerUrl?: string;
  personaApi?: PersonaTransport;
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

interface WriteWarning {
  readonly kind: BffFailureKind;
  readonly code: string;
  readonly requestId: string;
  readonly message: string;
}

function describeWriteFailure(kind: BffFailureKind, code: string): string {
  if (kind === 'origin_misconfigured') {
    return 'Ошибка настроек адреса (Origin/размещения). Чтение доступно, запись заблокирована. Верните согласованную конфигурацию и повторите подготовку записи.';
  }
  if (kind === 'csrf_rejected') {
    return 'Не удалось подтвердить CSRF-защиту записи (неподтверждённый отказ проверки источника или токена). Чтение доступно, запись заблокирована.';
  }
  if (kind === 'permission_denied') {
    return 'Недостаточно прав для подготовки записи. Чтение доступно.';
  }
  if (kind === 'unavailable') {
    return 'Служба сеансов временно недоступна для подготовки записи. Чтение доступно.';
  }
  if (kind === 'protocol_error') {
    return 'Получен некорректный ответ при подготовке записи. Чтение доступно.';
  }
  return `Не удалось подготовить запись (${code || kind}). Чтение доступно.`;
}

const route = useRoute();
const router = useRouter();
const state = ref<EntryState | 'mismatch'>('checking');
const errorCode = ref('');
const requestId = ref('');
const notice = ref('');
const selected = shallowRef<InstanceOption | null>(null);
const confirmedOrgId = ref('');
const orgConfirmedByServer = ref(false);
const mismatchedTargetOrg = ref('');
const writeWarning = shallowRef<WriteWarning | null>(null);
const retryWriteBusy = ref(false);
const pendingTarget = ref('/');
let abortController: AbortController | undefined;

function currentTarget(): string {
  return sanitizeReturnTarget(props.initialTarget ?? route.fullPath);
}

function applyWriteWarningFromResult(result: SessionProbeResult) {
  if (!result.writeFailureKind || result.writeFailureKind === 'aborted') {
    writeWarning.value = null;
    return;
  }
  const code = result.writeErrorCode ?? '';
  writeWarning.value = {
    kind: result.writeFailureKind,
    code,
    requestId: result.writeRequestId ?? '',
    message: describeWriteFailure(result.writeFailureKind, code),
  };
}

async function runCheck() {
  abortController?.abort();
  const controller = new AbortController();
  abortController = controller;
  state.value = 'checking';
  errorCode.value = '';
  requestId.value = '';
  notice.value = '';
  mismatchedTargetOrg.value = '';
  writeWarning.value = null;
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
    const targetOrg = extractTargetOrg(pendingTarget.value);
    const serverOrg = result.orgId?.trim() ?? '';
    if (serverOrg) {
      if (targetOrg && targetOrg !== serverOrg) {
        confirmedOrgId.value = serverOrg;
        orgConfirmedByServer.value = true;
        mismatchedTargetOrg.value = targetOrg;
        notice.value = 'Ссылка относится к другой компании. Документ не открыт.';
        state.value = 'mismatch';
        return;
      }
      confirmedOrgId.value = serverOrg;
      orgConfirmedByServer.value = true;
      clearOtherOrgDrafts(serverOrg);
    } else {
      confirmedOrgId.value = targetOrg ?? '';
      orgConfirmedByServer.value = false;
      if (targetOrg) clearOtherOrgDrafts(targetOrg);
    }
    const restoredTarget = consumeExpiredReturnTarget(confirmedOrgId.value || undefined);
    clearReturnTarget();
    if (restoredTarget && route.fullPath !== restoredTarget) {
      await router.replace(restoredTarget);
    }
    applyWriteWarningFromResult(result);
    state.value = 'ready';
    return;
  }
  if (result.status === 'empty') {
    if (result.orgId) {
      confirmedOrgId.value = result.orgId;
      orgConfirmedByServer.value = true;
    }
    applyWriteWarningFromResult(result);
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

async function retryWriteRestore() {
  if (retryWriteBusy.value) return;
  retryWriteBusy.value = true;
  try {
    await bff.restore();
    writeWarning.value = null;
  } catch (error) {
    const kind = classifyBffFailure(error);
    if (kind === 'reauth_required') {
      return;
    }
    const code = error instanceof HttpProblem ? error.code : '';
    const reqId = error instanceof HttpProblem ? error.requestId : '';
    writeWarning.value = {
      kind,
      code,
      requestId: reqId,
      message: describeWriteFailure(kind, code),
    };
  } finally {
    retryWriteBusy.value = false;
  }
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
  confirmedOrgId.value = instance.orgId;
  orgConfirmedByServer.value = true;
  clearOtherOrgDrafts(instance.orgId);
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

async function openConfirmedHome() {
  notice.value = '';
  mismatchedTargetOrg.value = '';
  clearReturnTarget();
  clearOtherOrgDrafts(confirmedOrgId.value || undefined);
  await router.replace('/');
  pendingTarget.value = '/';
  state.value = 'ready';
}

async function openInstanceHome() {
  const instance = selected.value;
  if (!instance) return;
  const home = sanitizeReturnTarget(instance.homePath ?? '/');
  notice.value = '';
  clearReturnTarget();
  confirmedOrgId.value = instance.orgId;
  orgConfirmedByServer.value = true;
  clearOtherOrgDrafts(instance.orgId);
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
function onExpired(event: Event) {
  if (state.value === 'checking') return;
  const detail = (event as CustomEvent<{reason?: string}>).detail;
  if (detail?.reason === 'expired') {
    const activeOrg = selected.value?.orgId ?? confirmedOrgId.value;
    const savedPath = sanitizeReturnTarget(route.fullPath);
    markSessionExpiredContext(activeOrg, savedPath);
    saveReturnTarget(savedPath);
    abortController?.abort();
    bff.clear();
    writeWarning.value = null;
    errorCode.value = requestId.value = notice.value = '';
    pendingTarget.value = savedPath;
    state.value = 'login';
    return;
  }
  endSession();
}

function endSession() {
  abortController?.abort();
  bff.clear();
  clearAllDraftSnapshots();
  selected.value = null;
  confirmedOrgId.value = '';
  orgConfirmedByServer.value = false;
  mismatchedTargetOrg.value = '';
  writeWarning.value = null;
  pendingTarget.value = '/';
  clearReturnTarget();
  errorCode.value = requestId.value = notice.value = '';
  state.value = 'login';
}

async function logout() {
  if (!window.confirm('Выйти из AiFina? Несохранённые изменения будут потеряны.')) return;
  window.dispatchEvent(new Event('aifina:seat-release-requested'));
  const pending = bff.logout();
  clearAllDraftSnapshots();
  window.dispatchEvent(new CustomEvent('aifina:session-expired', {detail: {reason: 'logout'}}));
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
  confirmedOrgId.value = '';
  orgConfirmedByServer.value = false;
  mismatchedTargetOrg.value = '';
  writeWarning.value = null;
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
        window.dispatchEvent(new CustomEvent('aifina:session-expired', {detail: {reason: 'logout'}}));
        return;
      }
      if (event.data && typeof event.data === 'object' && 'type' in event.data && event.data.type === 'scope-changed') {
        const nextOrgId = 'orgId' in event.data && typeof event.data.orgId === 'string' ? event.data.orgId : '';
        const activeOrg = selected.value?.orgId ?? confirmedOrgId.value;
        if (!activeOrg || nextOrgId !== activeOrg) {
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
  <div v-if="state === 'ready' && writeWarning" role="alert" :data-af-write-blocked="writeWarning.kind" class="write-warning">
    <p>
      {{writeWarning.message}}
      <template v-if="writeWarning.code"> ({{writeWarning.code}})</template>
      <template v-if="writeWarning.requestId"> · Код обращения: {{writeWarning.requestId}}</template>
    </p>
    <button type="button" data-af-retry-write-restore :disabled="retryWriteBusy" @click="retryWriteRestore">
      Повторить подготовку записи
    </button>
  </div>
  <Shell v-if="state === 'ready'" :key="(selected?.orgId ?? confirmedOrgId) || 'default'"
    :org-id="selected?.orgId ?? (confirmedOrgId || undefined)"
    :org-title="selected?.title ?? (orgConfirmedByServer && confirmedOrgId ? confirmedOrgId : undefined)"
    :persona-api="personaApi"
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

    <template v-else-if="state === 'mismatch'">
      <h1>Компания не совпадает</h1>
      <p role="alert" data-af-org-mismatch="1">
        {{notice || 'Ссылка относится к другой компании. Документ не открыт.'}}
        <template v-if="mismatchedTargetOrg && confirmedOrgId">
          (запрошена {{mismatchedTargetOrg}}, подтверждена {{confirmedOrgId}})
        </template>
      </p>
      <div class="entry-actions">
        <button type="button" data-af-open-confirmed-home @click="openConfirmedHome">
          Открыть главную подтверждённой компании
        </button>
        <button type="button" @click="returnToCompanies">Вернуться к списку компаний</button>
      </div>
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
.write-warning { padding: 0.75rem 1rem; margin: 0.5rem 0; border: 1px solid currentColor; }
</style>
