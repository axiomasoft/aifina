<script setup lang="ts">
import {computed, nextTick, onBeforeUnmount, onMounted, ref, shallowRef} from 'vue';
import {useRoute, useRouter} from 'vue-router';
import {bff, classifyBffFailure, type BffFailureKind} from '../transport/bffClient';
import {HttpProblem} from '../transport/http';
import type {PersonaTransport} from './personaTransport';
import Shell from '../Shell.vue';
import {
  LOCAL_HELP_LINES,
  LOCAL_HELP_MODE_NETWORK,
  LOCAL_HELP_TITLE,
  safeSupportRef,
} from './localHelp';
import {
  clearReturnTarget,
  extractTargetOrg,
  fetchPortalInstances,
  isDocumentDeepLink,
  probeActiveSession,
  resolveTargetForInstance,
  sanitizePortalUrl,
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
  instancesUrl?: string;
  loadInstances?: (signal?: AbortSignal) => Promise<InstanceOption[]>;
  confirmInstance?: (instance: InstanceOption, signal?: AbortSignal) => Promise<SessionProbeResult>;
  initialTarget?: string;
  loginUrl?: string;
  registerUrl?: string;
  personaApi?: PersonaTransport;
  probe?: (signal?: AbortSignal) => Promise<SessionProbeResult>;
}>(), {
  instancesUrl: '',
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
const confirmedActorId = ref('');
const orgConfirmedByServer = ref(false);
const mismatchedTargetOrg = ref('');
const writeWarning = shallowRef<WriteWarning | null>(null);
const retryWriteBusy = ref(false);
const pendingTarget = ref('/');
const loadedInstances = shallowRef<InstanceOption[] | null>(null);
const confirmingInstance = ref(false);
const helpOpen = ref(false);
const helpToggle = ref<HTMLButtonElement>();
const errorHelpToggle = ref<HTMLButtonElement>();
const safeRequestRef = computed(() => safeSupportRef(requestId.value));
const safeWriteRequestRef = computed(() => safeSupportRef(writeWarning.value?.requestId));
let abortController: AbortController | undefined;
let scopeEpoch = 0;
let needsWakeRecheck = false;
let scopeInvalidated = false;

function toggleHelp() {
  helpOpen.value = !helpOpen.value;
}

function closeHelp(restoreFocus = false) {
  helpOpen.value = false;
  if (restoreFocus) {
    void nextTick(() => (errorHelpToggle.value ?? helpToggle.value)?.focus());
  }
}

function onKeydown(event: KeyboardEvent) {
  if (event.code === 'Escape' && helpOpen.value && state.value !== 'ready') {
    event.preventDefault();
    closeHelp(true);
  }
}

function availableInstances(): InstanceOption[] | undefined {
  return props.instances ?? loadedInstances.value ?? undefined;
}

function safeLoginUrl(): string {
  return sanitizePortalUrl(props.loginUrl);
}

function safeRegisterUrl(): string {
  return sanitizePortalUrl(props.registerUrl);
}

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
  const epoch = ++scopeEpoch;
  needsWakeRecheck = false;
  scopeInvalidated = false;
  state.value = 'checking';
  errorCode.value = '';
  requestId.value = '';
  notice.value = '';
  mismatchedTargetOrg.value = '';
  writeWarning.value = null;
  pendingTarget.value = currentTarget();

  const isStale = () => controller.signal.aborted || epoch !== scopeEpoch;

  if (props.instances !== undefined) {
    if (props.instances.length === 0) {
      state.value = 'empty';
      return;
    }
    state.value = 'select';
    return;
  }

  if (props.loadInstances || props.instancesUrl) {
    try {
      const list = props.loadInstances
        ? await props.loadInstances(controller.signal)
        : await fetchPortalInstances(props.instancesUrl, controller.signal);
      if (isStale()) return;
      loadedInstances.value = list;
    } catch (error) {
      if (isStale()) return;
      if (error instanceof HttpProblem) {
        requestId.value = error.requestId;
        errorCode.value = error.code;
        if (error.status === 401) {
          saveReturnTarget(pendingTarget.value);
          state.value = 'login';
          return;
        }
        if (error.status === 403) {
          state.value = 'forbidden';
          return;
        }
      } else {
        errorCode.value = 'aifina.transport.network_error';
      }
      state.value = 'error';
      return;
    }
  }

  const probe = props.probe ?? probeActiveSession;
  let result: SessionProbeResult;
  try {
    result = await probe(controller.signal);
  } catch {
    if (isStale()) return;
    errorCode.value = 'aifina.transport.network_error';
    state.value = 'error';
    return;
  }
  if (isStale()) return;

  requestId.value = result.requestId;
  errorCode.value = result.code;

  if (result.status === 'authenticated') {
    const targetOrg = extractTargetOrg(pendingTarget.value);
    const serverOrg = result.orgId?.trim() ?? '';
    const serverActor = result.actorId?.trim() ?? '';
    if (serverOrg) {
      if (targetOrg && targetOrg !== serverOrg) {
        confirmedOrgId.value = serverOrg;
        confirmedActorId.value = serverActor;
        orgConfirmedByServer.value = true;
        bff.setExpectedScope({orgId: serverOrg, actorId: serverActor});
        mismatchedTargetOrg.value = targetOrg;
        notice.value = 'Ссылка относится к другой компании. Документ не открыт.';
        state.value = 'mismatch';
        return;
      }
      confirmedOrgId.value = serverOrg;
      confirmedActorId.value = serverActor;
      orgConfirmedByServer.value = true;
      bff.setExpectedScope({orgId: serverOrg, actorId: serverActor});
      clearOtherOrgDrafts(serverOrg);
    } else if (isDocumentDeepLink(pendingTarget.value) && !targetOrg) {
      confirmedOrgId.value = '';
      confirmedActorId.value = '';
      orgConfirmedByServer.value = false;
      bff.setExpectedScope(null);
      notice.value = 'Не удалось подтвердить компанию для документа. Выберите установку вручную.';
      state.value = loadedInstances.value && loadedInstances.value.length > 0 ? 'select' : 'mismatch';
      return;
    } else {
      confirmedOrgId.value = targetOrg ?? '';
      confirmedActorId.value = serverActor;
      orgConfirmedByServer.value = false;
      bff.setExpectedScope({orgId: targetOrg ?? '', actorId: serverActor});
      if (targetOrg) clearOtherOrgDrafts(targetOrg);
    }
    const restoredTarget = consumeExpiredReturnTarget(
      confirmedOrgId.value || undefined,
      confirmedActorId.value || undefined,
    );
    clearReturnTarget();
    if (restoredTarget && route.fullPath !== restoredTarget) {
      await router.replace(restoredTarget);
      if (isStale()) return;
    }
    applyWriteWarningFromResult(result);
    state.value = 'ready';
    return;
  }
  if (result.status === 'empty') {
    if (result.orgId) {
      confirmedOrgId.value = result.orgId;
      confirmedActorId.value = result.actorId?.trim() ?? '';
      orgConfirmedByServer.value = true;
      bff.setExpectedScope({orgId: result.orgId, actorId: confirmedActorId.value});
    } else {
      bff.setExpectedScope(null);
    }
    applyWriteWarningFromResult(result);
    state.value = 'empty';
    return;
  }
  if (result.status === 'forbidden') {
    confirmedOrgId.value = '';
    confirmedActorId.value = '';
    orgConfirmedByServer.value = false;
    bff.setExpectedScope(null);
    state.value = 'forbidden';
    return;
  }
  if (result.status === 'unauthenticated') {
    confirmedOrgId.value = '';
    confirmedActorId.value = '';
    orgConfirmedByServer.value = false;
    bff.setExpectedScope(null);
    saveReturnTarget(pendingTarget.value);
    const list = availableInstances();
    if (list && list.length > 0 && !safeLoginUrl()) {
      state.value = 'select';
      return;
    }
    state.value = 'login';
    return;
  }
  confirmedOrgId.value = '';
  confirmedActorId.value = '';
  orgConfirmedByServer.value = false;
  bff.setExpectedScope(null);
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
  const target = safeLoginUrl();
  if (target) {
    window.location.assign(target);
  }
}

async function confirmAndEnter(instance: InstanceOption, destinationPath: string) {
  abortController?.abort();
  const controller = new AbortController();
  abortController = controller;
  const epoch = ++scopeEpoch;
  needsWakeRecheck = false;
  scopeInvalidated = false;
  confirmingInstance.value = true;
  errorCode.value = '';
  requestId.value = '';
  notice.value = '';
  state.value = 'checking';

  const isStale = () => controller.signal.aborted || epoch !== scopeEpoch;

  let result: SessionProbeResult;
  try {
    result = props.confirmInstance
      ? await props.confirmInstance(instance, controller.signal)
      : await (props.probe ?? probeActiveSession)(controller.signal);
  } catch {
    if (isStale()) return;
    confirmingInstance.value = false;
    errorCode.value = 'aifina.transport.network_error';
    notice.value = 'Не удалось подтвердить выбранную установку. Предыдущая компания не открыта.';
    state.value = 'select';
    return;
  }
  confirmingInstance.value = false;
  if (isStale()) return;

  requestId.value = result.requestId;
  errorCode.value = result.code;

  if (result.status === 'unauthenticated') {
    selected.value = null;
    confirmedOrgId.value = '';
    confirmedActorId.value = '';
    bff.setExpectedScope(null);
    saveReturnTarget(destinationPath);
    state.value = 'login';
    return;
  }
  if (result.status === 'forbidden') {
    selected.value = null;
    confirmedOrgId.value = '';
    confirmedActorId.value = '';
    orgConfirmedByServer.value = false;
    bff.setExpectedScope(null);
    state.value = 'forbidden';
    return;
  }
  if (result.status === 'error') {
    selected.value = null;
    notice.value = 'Ошибка подтверждения установки на сервере. Повторите выбор.';
    state.value = 'select';
    return;
  }
  const serverOrg = result.orgId?.trim() ?? '';
  const serverActor = result.actorId?.trim() ?? '';
  if (result.status === 'empty' || instance.empty) {
    if (serverOrg && serverOrg !== instance.orgId) {
      selected.value = null;
      notice.value = 'Поставщик вернул другую компанию. Переход отменён.';
      state.value = 'select';
      return;
    }
    selected.value = instance;
    confirmedOrgId.value = instance.orgId;
    confirmedActorId.value = serverActor;
    orgConfirmedByServer.value = true;
    bff.setExpectedScope({orgId: instance.orgId, actorId: serverActor});
    clearOtherOrgDrafts(instance.orgId);
    clearReturnTarget();
    applyWriteWarningFromResult(result);
    emit('selectInstance', instance, sanitizeReturnTarget(instance.homePath ?? '/'));
    state.value = 'empty';
    return;
  }
  if (!serverOrg || serverOrg !== instance.orgId) {
    selected.value = null;
    confirmedOrgId.value = '';
    confirmedActorId.value = '';
    orgConfirmedByServer.value = false;
    bff.setExpectedScope(null);
    notice.value = 'Поставщик не подтвердил выбранную компанию. Документ не открыт.';
    state.value = 'select';
    return;
  }
  selected.value = instance;
  confirmedOrgId.value = serverOrg;
  confirmedActorId.value = serverActor;
  orgConfirmedByServer.value = true;
  bff.setExpectedScope({orgId: serverOrg, actorId: serverActor});
  clearOtherOrgDrafts(serverOrg);
  clearReturnTarget();
  applyWriteWarningFromResult(result);
  emit('selectInstance', instance, destinationPath);
  channel?.postMessage({type: 'scope-changed', orgId: serverOrg});
  if (route.fullPath !== destinationPath) {
    await router.replace(destinationPath);
    if (isStale()) return;
  }
  state.value = 'ready';
}

async function chooseInstance(instance: InstanceOption) {
  notice.value = '';
  const check = resolveTargetForInstance(pendingTarget.value, instance);
  if (!check.ok) {
    selected.value = instance;
    notice.value = check.reason;
    return;
  }
  await confirmAndEnter(instance, check.path);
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
  await confirmAndEnter(instance, home);
}

function cancelChoice() {
  abortController?.abort();
  confirmingInstance.value = false;
  selected.value = null;
  notice.value = '';
  emit('cancelSelection');
  const list = availableInstances();
  if (list && list.length > 0) {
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

function invalidateAndCloseScope(reason?: string) {
  abortController?.abort();
  scopeEpoch++;
  scopeInvalidated = true;
  confirmingInstance.value = false;
  bff.clear();
  selected.value = null;
  confirmedOrgId.value = '';
  confirmedActorId.value = '';
  orgConfirmedByServer.value = false;
  mismatchedTargetOrg.value = '';
  writeWarning.value = null;
  if (reason) {
    notice.value = reason;
  }
  if (state.value === 'ready' || state.value === 'checking') {
    state.value = 'checking';
  }
}

let channel: BroadcastChannel | undefined;
function onExpired(event: Event) {
  const detail = (event as CustomEvent<{reason?: string}>).detail;
  if (detail?.reason === 'logout') {
    endSession(true);
    return;
  }
  if (detail?.reason === 'expired') {
    if (state.value === 'checking') return;
    const activeOrg = selected.value?.orgId ?? confirmedOrgId.value;
    const activeActor = confirmedActorId.value;
    const savedPath = sanitizeReturnTarget(route.fullPath);
    markSessionExpiredContext(activeOrg, savedPath, activeActor);
    saveReturnTarget(savedPath);
    abortController?.abort();
    scopeEpoch++;
    bff.clear();
    writeWarning.value = null;
    errorCode.value = requestId.value = notice.value = '';
    pendingTarget.value = savedPath;
    state.value = 'login';
    return;
  }
  endSession(false);
}

function endSession(preserveAuthorState = false) {
  abortController?.abort();
  scopeEpoch++;
  confirmingInstance.value = false;
  needsWakeRecheck = false;
  scopeInvalidated = false;
  bff.clear();
  if (!preserveAuthorState) {
    clearAllDraftSnapshots();
  }
  selected.value = null;
  confirmedOrgId.value = '';
  confirmedActorId.value = '';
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
  // Keep author-scoped unsaved input & opaque sent-operation refs separated for F8;
  // immediately clear all visible UI and active session credentials.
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
    endSession(true);
    void runCheck();
  }
}

function onVisibilityChange() {
  if (typeof document === 'undefined') return;
  if (document.visibilityState === 'hidden') {
    if (state.value === 'ready' || state.value === 'checking' || abortController) {
      needsWakeRecheck = true;
      abortController?.abort();
      scopeEpoch++;
    }
    return;
  }
  if (document.visibilityState === 'visible' && (needsWakeRecheck || scopeInvalidated)) {
    invalidateAndCloseScope();
    void runCheck();
  }
}

function onPopState() {
  if (scopeInvalidated || needsWakeRecheck) {
    invalidateAndCloseScope();
    void runCheck();
  }
}

function onOffline() {
  if (state.value === 'checking') {
    abortController?.abort();
    scopeEpoch++;
    confirmingInstance.value = false;
    errorCode.value = 'aifina.transport.network_error';
    state.value = 'error';
  }
}

function returnToCompanies() {
  abortController?.abort();
  scopeEpoch++;
  confirmingInstance.value = false;
  needsWakeRecheck = false;
  scopeInvalidated = false;
  selected.value = null;
  confirmedOrgId.value = '';
  confirmedActorId.value = '';
  orgConfirmedByServer.value = false;
  bff.setExpectedScope(null);
  mismatchedTargetOrg.value = '';
  writeWarning.value = null;
  notice.value = '';
  errorCode.value = '';
  requestId.value = '';
  const list = availableInstances();
  if (list && list.length > 0) {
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
        endSession(true);
        window.dispatchEvent(new CustomEvent('aifina:session-expired', {detail: {reason: 'logout'}}));
        return;
      }
      if (event.data && typeof event.data === 'object' && 'type' in event.data && event.data.type === 'scope-changed') {
        const nextOrgId = 'orgId' in event.data && typeof event.data.orgId === 'string' ? event.data.orgId : '';
        const activeOrg = selected.value?.orgId ?? confirmedOrgId.value;
        // Close on any cross-tab scope shift, including A -> B -> A while sleeping (F7).
        if (!activeOrg || nextOrgId !== activeOrg || needsWakeRecheck || scopeInvalidated) {
          invalidateAndCloseScope('Компания изменена в другой вкладке. Вернитесь к списку компаний для повторного выбора.');
          window.dispatchEvent(new CustomEvent('aifina:scope-changed', {detail: {orgId: nextOrgId}}));
          if (typeof document === 'undefined' || document.visibilityState !== 'hidden') {
            if ((availableInstances()?.length ?? 0) > 0) {
              state.value = 'select';
            } else {
              void runCheck();
            }
          }
        }
      }
    };
  }
  window.addEventListener('pageshow', onReturn);
  window.addEventListener('popstate', onPopState);
  window.addEventListener('offline', onOffline);
  window.addEventListener('aifina:session-expired', onExpired);
  window.addEventListener('aifina:session-ready', handleSessionReady);
  window.addEventListener('keydown', onKeydown);
  if (typeof document !== 'undefined') {
    document.addEventListener('visibilitychange', onVisibilityChange);
  }
  void runCheck();
});

onBeforeUnmount(() => {
  abortController?.abort();
  channel?.close();
  window.removeEventListener('pageshow', onReturn);
  window.removeEventListener('popstate', onPopState);
  window.removeEventListener('offline', onOffline);
  window.removeEventListener('aifina:session-expired', onExpired);
  window.removeEventListener('aifina:session-ready', handleSessionReady);
  window.removeEventListener('keydown', onKeydown);
  if (typeof document !== 'undefined') {
    document.removeEventListener('visibilitychange', onVisibilityChange);
  }
});
</script>

<template>
  <button v-if="state === 'ready'" type="button" @click="logout">Выйти</button>
  <div v-if="state === 'ready' && writeWarning" role="alert" :data-af-write-blocked="writeWarning.kind" class="write-warning">
    <p>
      {{writeWarning.message}}
      <template v-if="writeWarning.code"> ({{writeWarning.code}})</template>
      <template v-if="safeWriteRequestRef"> · <span data-af-support-ref>Код обращения: {{safeWriteRequestRef}}</span></template>
    </p>
    <button type="button" data-af-retry-write-restore :disabled="retryWriteBusy" @click="retryWriteRestore">
      Повторить подготовку записи
    </button>
  </div>
  <Shell v-if="state === 'ready'" :key="((selected?.orgId ?? confirmedOrgId) || 'default') + ':' + confirmedActorId"
    :org-id="selected?.orgId ?? (confirmedOrgId || undefined)"
    :actor-id="confirmedActorId || undefined"
    :org-title="selected?.title ?? (orgConfirmedByServer && confirmedOrgId ? confirmedOrgId : undefined)"
    :persona-api="personaApi"
    :show-company-switch="Boolean((availableInstances()?.length ?? 0) > 1)"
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
      <button v-if="safeLoginUrl()" type="button" @click="startSignIn">Войти через кабинет</button>
      <button v-else type="button" @click="runCheck">Проверить сеанс снова</button>
      <button v-if="(availableInstances()?.length ?? 0) > 0" type="button" @click="returnToCompanies">
        Выбрать установку
      </button>
      <a v-if="safeRegisterUrl()" :href="safeRegisterUrl()">Нет аккаунта? Зарегистрироваться</a>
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
        <li v-for="inst in (availableInstances() ?? [])" :key="inst.id">
          <span>{{inst.title}}</span>
          <button type="button" :disabled="confirmingInstance" @click="chooseInstance(inst)">Открыть</button>
        </li>
      </ul>
      <div class="entry-actions">
        <button v-if="selected && notice" type="button" :disabled="confirmingInstance" @click="openInstanceHome">
          Открыть главную выбранной установки
        </button>
        <button type="button" @click="cancelChoice">Отмена</button>
      </div>
    </template>

    <template v-else-if="state === 'forbidden'">
      <h1>Недостаточно прав доступа</h1>
      <p role="alert" data-af-forbidden="1">
        Доступ к выбранной компании или разделу запрещён. {{errorCode || 'aifina.auth.permission_denied'}}
        <template v-if="safeRequestRef"> · <span data-af-support-ref>Код обращения: {{safeRequestRef}}</span></template>
      </p>
      <p>Не передавайте в обращение содержимое документов, текст переписки и реквизиты.</p>
      <div class="entry-actions">
        <button v-if="(availableInstances()?.length ?? 0) > 0" type="button" @click="returnToCompanies">
          К списку установок
        </button>
        <button type="button" @click="runCheck">Проверить снова</button>
        <button ref="errorHelpToggle" type="button" data-af-error-help-btn :aria-expanded="helpOpen" @click="toggleHelp">
          Локальная помощь
        </button>
        <button v-if="safeLoginUrl()" type="button" @click="startSignIn">Войти под другой учётной записью</button>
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
        <button v-if="(availableInstances()?.length ?? 0) > 0" type="button" @click="cancelChoice">
          К списку установок
        </button>
        <a v-if="safeRegisterUrl()" :href="safeRegisterUrl()">Создать компанию или зарегистрироваться</a>
      </div>
    </template>

    <template v-else>
      <h1>Ошибка подключения к службе</h1>
      <p role="alert">
        Не удалось проверить сеанс. {{errorCode || 'aifina.transport.network_error'}}
        <template v-if="safeRequestRef"> · <span data-af-support-ref>Код обращения: {{safeRequestRef}}</span></template>
      </p>
      <p data-af-error-mode>Режим · Сеть. Локальная база в браузере недоступна; разрешённый снимок отсутствует — повторите после восстановления связи.</p>
      <p>Не передавайте в обращение содержимое документов, текст переписки и реквизиты.</p>
      <div class="entry-actions">
        <button type="button" @click="runCheck">Повторить</button>
        <button ref="errorHelpToggle" type="button" data-af-error-help-btn :aria-expanded="helpOpen" @click="toggleHelp">
          Локальная помощь
        </button>
      </div>
    </template>

    <div v-if="state !== 'error' && state !== 'forbidden'" class="entry-actions">
      <button ref="helpToggle" type="button" data-af-help-toggle :aria-expanded="helpOpen" @click="toggleHelp">
        Локальная помощь
      </button>
    </div>

    <section v-if="helpOpen" class="entry-help" data-af-local-help role="region" aria-label="Локальная помощь">
      <div class="entry-help-head">
        <h2>{{LOCAL_HELP_TITLE}}</h2>
        <button type="button" data-af-help-close @click="closeHelp(true)">Закрыть помощь</button>
      </div>
      <p data-af-help-mode>{{LOCAL_HELP_MODE_NETWORK}}</p>
      <p v-if="safeRequestRef" data-af-help-support-ref>Код обращения: {{safeRequestRef}}</p>
      <ul data-af-help-list>
        <li v-for="(line, idx) in LOCAL_HELP_LINES" :key="idx">{{line}}</li>
      </ul>
    </section>
  </section>
</template>

<style scoped>
.entry-gate { max-width: 36rem; margin: 4rem auto; padding: 1.5rem; }
.entry-code { opacity: 0.8; font-size: 0.9rem; }
.instance-list { list-style: none; padding: 0; margin: 1rem 0; }
.instance-list li { display: flex; justify-content: space-between; align-items: center; gap: 1rem; padding: 0.5rem 0; }
.entry-actions { display: flex; flex-wrap: wrap; gap: 0.5rem; margin-top: 1rem; }
.entry-help { margin-top: 1rem; padding: 1rem; border: 1px solid currentColor; }
.entry-help-head { display: flex; justify-content: space-between; align-items: center; gap: 0.5rem; }
.write-warning { padding: 0.75rem 1rem; margin: 0.5rem 0; border: 1px solid currentColor; }
</style>
