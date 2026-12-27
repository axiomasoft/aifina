<script setup lang="ts">
import {computed, nextTick, onBeforeUnmount, ref, shallowRef, watch} from 'vue';
import {clampTimeoutMs, isExpiredAt} from './accessGuard';
import {HttpProblem} from '../transport/http';

export type OrgProfileSnapshot = {
  orgId: string;
  name: string;
  version: number;
  inn?: string;
  kpp?: string;
  directions?: readonly string[];
};

export type OrgProfileLoader = (
  orgId: string,
  signal: AbortSignal,
) => Promise<OrgProfileSnapshot>;

const props = withDefaults(defineProps<{
  orgId?: string | undefined;
  orgTitle?: string | undefined;
  role?: string | undefined;
  validToSecs?: number | null | undefined;
  permissionsVersion?: string | undefined;
  clock?: (() => number) | undefined;
  serverOffsetMs?: number | null | undefined;
  loader?: OrgProfileLoader | undefined;
}>(), {
  orgId: '',
  orgTitle: '',
  role: undefined,
  validToSecs: null,
  permissionsVersion: undefined,
  clock: undefined,
  serverOffsetMs: null,
  loader: undefined,
});

const emit = defineEmits<{
  accessRevoked: [reason: string, requestId?: string];
  openHelp: [];
}>();

const busy = ref(false);
const revoked = ref(false);
const loaded = ref(false);
const profile = shallowRef<OrgProfileSnapshot | undefined>();
const draftBase = shallowRef<{ name: string; version: number } | undefined>();
const proposedName = ref('');
const comparing = ref(false);
const latestVersion = ref<number | null>(null);
const error = ref('');
const errorKind = ref<'none' | 'forbidden' | 'generic'>('none');
const supportRequestId = ref('');
const nameInputEl = ref<HTMLInputElement | null>(null);
const helpBtnEl = ref<HTMLButtonElement | null>(null);

const rootAbort = new AbortController();
let activeAbort: AbortController | null = null;
let reqSeq = 0;
let expiryTimer: ReturnType<typeof setTimeout> | null = null;

const sourceConfirmed = computed(() => typeof props.loader === 'function');
const isStale = computed(() =>
  Boolean(comparing.value && draftBase.value && latestVersion.value !== null && latestVersion.value > draftBase.value.version),
);
const accessUntilLabel = computed(() => {
  const t = props.validToSecs;
  if (t === null || t === undefined) return '';
  return new Date(t * 1000).toISOString().replace('.000Z', 'Z');
});

function effectiveNowSecs(): number {
  const nowMs = props.clock ? props.clock() : Date.now();
  return Math.floor((nowMs + (props.serverOffsetMs ?? 0)) / 1000);
}

function isAssignmentExpired(): boolean {
  return isExpiredAt(props.validToSecs ?? null, effectiveNowSecs());
}

function clearExpiryTimer() {
  if (expiryTimer !== null) {
    clearTimeout(expiryTimer);
    expiryTimer = null;
  }
}

function abortActive() {
  reqSeq += 1;
  activeAbort?.abort();
  activeAbort = null;
}

function nextSignal(): { seq: number; signal: AbortSignal } {
  abortActive();
  const ctrl = new AbortController();
  activeAbort = ctrl;
  if (rootAbort.signal.aborted) ctrl.abort();
  else rootAbort.signal.addEventListener('abort', () => ctrl.abort(), {once: true});
  return {seq: reqSeq, signal: ctrl.signal};
}

function clearDraftComparison() {
  draftBase.value = undefined;
  proposedName.value = '';
  comparing.value = false;
  latestVersion.value = null;
}

function clearAllData() {
  profile.value = undefined;
  loaded.value = false;
  clearDraftComparison();
}

function clearFeedback() {
  error.value = '';
  errorKind.value = 'none';
  supportRequestId.value = '';
}

function expireAccess(msg = 'Доступ к реквизитам компании отозван или истёк. Данные скрыты.', reqId = '') {
  abortActive();
  busy.value = false;
  revoked.value = true;
  clearAllData();
  errorKind.value = 'forbidden';
  error.value = msg;
  supportRequestId.value = reqId;
  emit('accessRevoked', msg, reqId || undefined);
  void nextTick(() => (helpBtnEl.value ?? nameInputEl.value)?.focus());
}

function armExpiryTimer(validToSecs: number | null | undefined) {
  clearExpiryTimer();
  if (validToSecs === null || validToSecs === undefined) return;
  const nowMs = (props.clock ? props.clock() : Date.now()) + (props.serverOffsetMs ?? 0);
  const delayMs = validToSecs * 1000 - nowMs;
  if (delayMs <= 0) {
    expireAccess();
    return;
  }
  expiryTimer = setTimeout(() => {
    expiryTimer = null;
    if (effectiveNowSecs() >= validToSecs) {
      expireAccess();
      return;
    }
    armExpiryTimer(validToSecs);
  }, clampTimeoutMs(delayMs));
}

function isAbortError(err: unknown): boolean {
  return err instanceof DOMException && err.name === 'AbortError'
    || (err instanceof Error && err.name === 'AbortError');
}

async function loadProfile(preserveComparison = false) {
  if (!props.loader) return;
  if (isAssignmentExpired()) {
    expireAccess();
    return;
  }
  const targetOrg = props.orgId ?? '';
  const {seq, signal} = nextSignal();
  busy.value = true;
  revoked.value = false;
  clearFeedback();
  try {
    const snap = await props.loader(targetOrg, signal);
    if (seq !== reqSeq || signal.aborted) return;
    if (isAssignmentExpired()) {
      expireAccess();
      return;
    }
    if (targetOrg && snap.orgId && snap.orgId !== targetOrg) {
      expireAccess('Получен профиль другой компании. Отображение остановлено.');
      return;
    }
    profile.value = snap;
    loaded.value = true;
    latestVersion.value = snap.version;
    if (!preserveComparison) {
      clearDraftComparison();
    }
  } catch (err) {
    if (seq !== reqSeq || signal.aborted || isAbortError(err)) return;
    if (err instanceof HttpProblem && (err.status === 401 || err.status === 403)) {
      expireAccess('Доступ к реквизитам компании отозван. Закрытые данные скрыты.', err.requestId);
      return;
    }
    errorKind.value = 'generic';
    error.value = 'Не удалось загрузить реквизиты компании.';
    if (err instanceof HttpProblem) supportRequestId.value = err.requestId;
  } finally {
    if (seq === reqSeq) busy.value = false;
  }
}

function prepareCompare() {
  if (!sourceConfirmed.value || !profile.value) return;
  draftBase.value = {name: profile.value.name, version: profile.value.version};
  latestVersion.value = profile.value.version;
  comparing.value = true;
}

async function cancelAndReload() {
  clearDraftComparison();
  await loadProfile(false);
  await nextTick(() => nameInputEl.value?.focus());
}

function focusName() {
  nameInputEl.value?.focus();
}

watch(() => [props.orgId, props.role, props.permissionsVersion], () => {
  abortActive();
  busy.value = false;
  revoked.value = false;
  clearAllData();
  clearFeedback();
  if (props.loader && !isAssignmentExpired()) {
    void loadProfile(false);
  }
}, {immediate: true});

watch(() => props.validToSecs, (next) => {
  if (next !== null && next !== undefined && !isExpiredAt(next, effectiveNowSecs())) {
    revoked.value = false;
  }
  armExpiryTimer(next);
}, {immediate: true});

onBeforeUnmount(() => {
  clearExpiryTimer();
  abortActive();
  rootAbort.abort();
});
</script>

<template>
  <section data-af-org-settings>
    <h2>Компания — реквизиты и настройки</h2>
    <p v-if="accessUntilLabel" data-af-org-settings-access-meta>Доступ до: {{accessUntilLabel}}</p>
    <p v-if="!sourceConfirmed" role="status" data-af-org-settings-missing-route>
      REST-маршрут чтения/обновления профиля организации не подтверждён (в `admin_access.rs` доступны только `/api/v1/roles` и `/api/v1/audit`). Подготовка сохранения оставлена закрытой.
    </p>
    <div v-if="error" role="alert" :data-af-org-settings-error="errorKind">
      <p>{{error}}<template v-if="supportRequestId"> · Код обращения: {{supportRequestId}}</template></p>
      <button ref="helpBtnEl" type="button" data-af-org-settings-help @click="emit('openHelp')">Помощь</button>
    </div>

    <div v-if="!revoked && loaded && (!profile || !profile.name)" role="status" data-af-org-settings-empty>
      <p>Реквизиты компании не заполнены.</p>
      <button type="button" data-af-org-settings-fill :disabled="!sourceConfirmed" @click="focusName">
        Заполнить реквизиты
      </button>
    </div>

    <template v-if="!revoked && profile">
      <p data-af-org-settings-current>
        Текущее название: <strong>{{profile.name}}</strong> · Версия: v{{profile.version}}
      </p>
      <form @submit.prevent="prepareCompare">
        <fieldset :disabled="busy || !sourceConfirmed">
          <label>
            Предлагаемое название
            <input ref="nameInputEl" v-model="proposedName" data-af-org-settings-name-input required>
          </label>
          <button type="submit" data-af-org-settings-prepare>Изменить реквизиты</button>
          <button type="button" data-af-org-settings-refresh @click="loadProfile(comparing)">Обновить версию</button>
        </fieldset>
      </form>

      <section v-if="comparing && draftBase" data-af-org-settings-compare>
        <h3>Сравнение до сохранения (без записи)</h3>
        <p data-af-org-settings-old>Исходное имя (v{{draftBase.version}}): {{draftBase.name}}</p>
        <p data-af-org-settings-new>Предложенное имя: {{proposedName}}</p>
        <p v-if="isStale" role="alert" data-af-org-settings-stale>
          Данные устарели: сохранена версия v{{latestVersion}} ({{profile.name}}). Сохранение не выполнено.
        </p>
        <button type="button" data-af-org-settings-cancel :disabled="busy" @click="cancelAndReload">
          Отменить и перечитать
        </button>
      </section>
    </template>
  </section>
</template>
