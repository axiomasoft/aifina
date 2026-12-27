<script setup lang="ts">
import {computed, nextTick, onBeforeUnmount, ref, shallowRef, watch} from 'vue';
import {clampTimeoutMs, isExpiredAt} from './accessGuard';
import {HttpProblem} from '../transport/http';
import {request} from './personaTransport';

type InstanceRoleEntry = {
  id: string;
  key: string;
  kind: string;
  title: string;
  persona: string;
  abilityCount: number;
};

type InstanceAssignmentEntry = {
  id: string;
  userId: string;
  roleId: string;
  validFromSecs: number;
  validToSecs: number | null;
  active: boolean;
  scopeKind: string;
};

type RolesResponse = {
  scopeKind: string;
  orgId: string | null;
  permissionsVersion: string;
  roleCount: number;
  assignmentCount: number;
  financialData: boolean;
  roles: InstanceRoleEntry[];
  assignments: InstanceAssignmentEntry[];
};

const props = withDefaults(defineProps<{
  installationId?: string | undefined;
  role?: string | undefined;
  validToSecs?: number | null | undefined;
  permissionsVersion?: string | undefined;
  clock?: (() => number) | undefined;
  serverOffsetMs?: number | null | undefined;
}>(), {
  installationId: '',
  role: undefined,
  validToSecs: null,
  permissionsVersion: undefined,
  clock: undefined,
  serverOffsetMs: null,
});

const emit = defineEmits<{
  accessRevoked: [reason: string, requestId?: string];
  openHelp: [];
}>();

const busy = ref(false);
const revoked = ref(false);
const loaded = ref(false);
const scopeDenied = ref('');
const roles = shallowRef<InstanceRoleEntry[]>([]);
const assignments = shallowRef<InstanceAssignmentEntry[]>([]);
const responsePerms = ref('');
const error = ref('');
const errorKind = ref<'none' | 'forbidden' | 'generic'>('none');
const supportRequestId = ref('');
const checkBtnEl = ref<HTMLButtonElement | null>(null);
const helpBtnEl = ref<HTMLButtonElement | null>(null);

const rootAbort = new AbortController();
let activeAbort: AbortController | null = null;
let reqSeq = 0;
let expiryTimer: ReturnType<typeof setTimeout> | null = null;

function effectiveNowSecs(): number {
  const nowMs = props.clock ? props.clock() : Date.now();
  return Math.floor((nowMs + (props.serverOffsetMs ?? 0)) / 1000);
}

function isAssignmentExpired(): boolean {
  return isExpiredAt(props.validToSecs ?? null, effectiveNowSecs());
}

function formatEpoch(secs: number | null | undefined): string {
  if (secs === null || secs === undefined) return '';
  return new Date(secs * 1000).toISOString().replace('.000Z', 'Z');
}

const accessUntilLabel = computed(() => formatEpoch(props.validToSecs));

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

function clearRestrictedData() {
  roles.value = [];
  assignments.value = [];
  responsePerms.value = '';
  loaded.value = false;
}

function clearFeedback() {
  error.value = '';
  errorKind.value = 'none';
  supportRequestId.value = '';
  scopeDenied.value = '';
}

function expireAccess(msg = 'Срок назначения оператора установки истёк. Выберите установку заново без подмены роли.', reqId = '') {
  abortActive();
  busy.value = false;
  revoked.value = true;
  clearRestrictedData();
  errorKind.value = 'forbidden';
  error.value = msg;
  supportRequestId.value = reqId;
  emit('accessRevoked', msg, reqId || undefined);
  void nextTick(() => (helpBtnEl.value ?? checkBtnEl.value)?.focus());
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

function detectForeignLink(): string {
  if (typeof window === 'undefined') return '';
  const qp = new URLSearchParams(window.location.search);
  const scope = (qp.get('scope') ?? '').trim();
  const orgId = (qp.get('orgId') ?? '').trim();
  const section = (qp.get('section') ?? '').trim();
  if (scope === 'org' || orgId) {
    return 'Ссылка относится к компании и недоступна в области установки. Сотрудники компании не открыты.';
  }
  if (section === 'trial_balance') {
    return 'Раздел ОСВ недоступен без отдельного членства в компании.';
  }
  return '';
}

function isAbortError(err: unknown): boolean {
  return err instanceof DOMException && err.name === 'AbortError'
    || (err instanceof Error && err.name === 'AbortError');
}

async function checkAssignment() {
  if (isAssignmentExpired()) {
    expireAccess();
    return;
  }
  const {seq, signal} = nextSignal();
  busy.value = true;
  revoked.value = false;
  clearRestrictedData();
  const foreignWarning = detectForeignLink();
  error.value = '';
  errorKind.value = 'none';
  supportRequestId.value = '';
  scopeDenied.value = foreignWarning;

  try {
    const raw = await request<RolesResponse>('roles?scope=instance', undefined, undefined, signal);
    if (seq !== reqSeq || signal.aborted) return;
    if (isAssignmentExpired()) {
      expireAccess();
      return;
    }
    // Fail closed if server ever leaks an org-scoped payload into instance_admin.
    if (raw.scopeKind !== 'instance' || raw.orgId !== null) {
      expireAccess('Получен ответ чужой области (не установка). Отображение остановлено.');
      return;
    }
    const instAssignments = (Array.isArray(raw.assignments) ? raw.assignments : [])
      .filter(a => a.scopeKind === 'instance');
    roles.value = Array.isArray(raw.roles) ? raw.roles : [];
    assignments.value = instAssignments;
    responsePerms.value = typeof raw.permissionsVersion === 'string' ? raw.permissionsVersion : '';
    loaded.value = true;
  } catch (err) {
    if (seq !== reqSeq || signal.aborted || isAbortError(err)) return;
    if (err instanceof HttpProblem && (err.status === 401 || err.status === 403)) {
      expireAccess('Доступ к назначениям установки отозван или истёк.', err.requestId);
      return;
    }
    errorKind.value = 'generic';
    error.value = 'Не удалось проверить назначение оператора установки.';
    if (err instanceof HttpProblem) supportRequestId.value = err.requestId;
  } finally {
    if (seq === reqSeq) busy.value = false;
  }
}

watch(() => [props.installationId, props.role, props.permissionsVersion], () => {
  abortActive();
  busy.value = false;
  revoked.value = false;
  clearRestrictedData();
  clearFeedback();
  scopeDenied.value = detectForeignLink();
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
  <section data-af-instance-roles>
    <h2>Администраторы установки</h2>
    <p data-af-inst-roles-boundary>
      Граница: установка <strong>{{props.installationId || 'не указана'}}</strong> (scope: instance)
      <template v-if="accessUntilLabel"> · Срок назначения: {{accessUntilLabel}}</template>
    </p>

    <div v-if="scopeDenied" role="alert" data-af-inst-roles-scope-denied>
      {{scopeDenied}}
    </div>

    <div v-if="error" role="alert" :data-af-inst-roles-error="errorKind">
      <p>{{error}}<template v-if="supportRequestId"> · Код обращения: {{supportRequestId}}</template></p>
      <button ref="helpBtnEl" type="button" data-af-inst-roles-help @click="emit('openHelp')">Помощь</button>
    </div>

    <button
      ref="checkBtnEl"
      type="button"
      data-af-inst-roles-check
      :disabled="busy"
      @click="checkAssignment"
    >
      Проверить назначение
    </button>

    <div v-if="!revoked && loaded && assignments.length === 0" role="status" data-af-inst-roles-empty>
      <p>Назначения операторов установки отсутствуют.</p>
      <button type="button" data-af-inst-roles-check-owner @click="checkBtnEl?.focus()">
        Проверить владельца установки
      </button>
    </div>

    <table v-if="!revoked && assignments.length" data-af-inst-roles-table>
      <thead>
        <tr>
          <th>Пользователь</th>
          <th>Роль</th>
          <th>Область</th>
          <th>Действует до</th>
          <th>Статус</th>
        </tr>
      </thead>
      <tbody>
        <tr v-for="a in assignments" :key="a.id" :data-af-inst-assignment="a.id">
          <td>{{a.userId}}</td>
          <td>{{a.roleId}}</td>
          <td>{{a.scopeKind}}</td>
          <td>{{formatEpoch(a.validToSecs) || 'бессрочно'}}</td>
          <td>{{a.active ? 'активно' : 'неактивно'}}</td>
        </tr>
      </tbody>
    </table>
  </section>
</template>
