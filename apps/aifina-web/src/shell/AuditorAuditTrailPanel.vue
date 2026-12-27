<script setup lang="ts">
import {computed, nextTick, onBeforeUnmount, ref, shallowRef, watch} from 'vue';
import {clampTimeoutMs, isExpiredAt} from './accessGuard';
import {formatMoneyMinor, type WireMoney} from '../money/wireMoney';
import {HttpProblem} from '../transport/http';

export type AuditFieldChange = {
  fieldKey: string;
  label: string;
  allowed: boolean;
  before?: string | WireMoney;
  after?: string | WireMoney;
};

export type AuditVersionDiffResult = {
  objectId: string;
  fromVersion: string;
  toVersion: string;
  participant?: string;
  changes: AuditFieldChange[];
};

export type AuditTrailLoader = (
  params: { objectId: string; fromVersion: string; toVersion: string; filter: string },
  signal: AbortSignal,
) => Promise<AuditVersionDiffResult>;

type SafeDiffRow = {
  fieldKey: string;
  label: string;
  beforeText: string;
  afterText: string;
  deltaText: string;
};

const props = withDefaults(defineProps<{
  orgId?: string | undefined;
  role?: string | undefined;
  validToSecs?: number | null | undefined;
  permissionsVersion?: string | undefined;
  clock?: (() => number) | undefined;
  serverOffsetMs?: number | null | undefined;
  loader?: AuditTrailLoader | undefined;
}>(), {
  orgId: undefined,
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

const objectId = ref('');
const fromVersion = ref('v1');
const toVersion = ref('v2');
const filter = ref('');
const busy = ref(false);
const revoked = ref(false);
const loaded = ref(false);
const diffRows = shallowRef<SafeDiffRow[]>([]);
const participant = ref('');
const comparedVersions = ref('');
const error = ref('');
const errorKind = ref<'none' | 'forbidden' | 'generic'>('none');
const supportRequestId = ref('');
const filterInputEl = ref<HTMLInputElement | null>(null);
const helpBtnEl = ref<HTMLButtonElement | null>(null);

const rootAbort = new AbortController();
let activeAbort: AbortController | null = null;
let reqSeq = 0;
let expiryTimer: ReturnType<typeof setTimeout> | null = null;

const sourceConfirmed = computed(() => typeof props.loader === 'function');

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

function clearRestrictedData() {
  diffRows.value = [];
  participant.value = '';
  comparedVersions.value = '';
  loaded.value = false;
}

function clearFeedback() {
  error.value = '';
  errorKind.value = 'none';
  supportRequestId.value = '';
}

function expireAccess(msg = 'Срок действия доступа истёк. Сравнение, участники и выгрузка скрыты.', reqId = '') {
  abortActive();
  busy.value = false;
  revoked.value = true;
  clearRestrictedData();
  errorKind.value = 'forbidden';
  error.value = msg;
  supportRequestId.value = reqId;
  emit('accessRevoked', msg, reqId || undefined);
  void nextTick(() => (helpBtnEl.value ?? filterInputEl.value)?.focus());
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

function isWireMoney(raw: unknown): raw is WireMoney {
  if (!raw || typeof raw !== 'object') return false;
  const rec = raw as Record<string, unknown>;
  return typeof rec['minor'] === 'string'
    && /^-?\d+$/.test(rec['minor'])
    && typeof rec['currency'] === 'string'
    && /^[A-Z]{3}$/.test(rec['currency']);
}

function projectDiff(result: AuditVersionDiffResult): SafeDiffRow[] {
  const out: SafeDiffRow[] = [];
  for (const ch of result.changes) {
    // Strictly omit disallowed/personal fields and their prior values on both sides.
    if (ch.allowed !== true) continue;
    let beforeText = '';
    let afterText = '';
    let deltaText = '';
    if (isWireMoney(ch.before) && isWireMoney(ch.after) && ch.before.currency === ch.after.currency) {
      beforeText = formatMoneyMinor(ch.before);
      afterText = formatMoneyMinor(ch.after);
      const diffMinor = BigInt(ch.after.minor) - BigInt(ch.before.minor);
      const formatted = formatMoneyMinor({minor: diffMinor.toString(), currency: ch.before.currency});
      deltaText = `${formatted} (${diffMinor.toString()} коп.)`;
    } else {
      beforeText = isWireMoney(ch.before) ? formatMoneyMinor(ch.before) : (typeof ch.before === 'string' ? ch.before : '');
      afterText = isWireMoney(ch.after) ? formatMoneyMinor(ch.after) : (typeof ch.after === 'string' ? ch.after : '');
    }
    out.push({
      fieldKey: ch.fieldKey,
      label: ch.label,
      beforeText,
      afterText,
      deltaText,
    });
  }
  return out;
}

function isAbortError(err: unknown): boolean {
  return err instanceof DOMException && err.name === 'AbortError'
    || (err instanceof Error && err.name === 'AbortError');
}

async function compareVersions() {
  if (!props.loader) return;
  if (isAssignmentExpired()) {
    expireAccess();
    return;
  }
  const {seq, signal} = nextSignal();
  busy.value = true;
  revoked.value = false;
  clearRestrictedData();
  clearFeedback();
  try {
    const res = await props.loader(
      {
        objectId: objectId.value.trim(),
        fromVersion: fromVersion.value.trim(),
        toVersion: toVersion.value.trim(),
        filter: filter.value.trim(),
      },
      signal,
    );
    if (seq !== reqSeq || signal.aborted) return;
    if (isAssignmentExpired()) {
      expireAccess();
      return;
    }
    diffRows.value = projectDiff(res);
    participant.value = typeof res.participant === 'string' ? res.participant : '';
    comparedVersions.value = `${res.fromVersion} → ${res.toVersion}`;
    loaded.value = true;
  } catch (err) {
    if (seq !== reqSeq || signal.aborted || isAbortError(err)) return;
    if (err instanceof HttpProblem && (err.status === 401 || err.status === 403)) {
      expireAccess('Доступ к истории изменений отозван. Сравнение и участники скрыты.', err.requestId);
      return;
    }
    errorKind.value = 'generic';
    error.value = 'Не удалось сравнить версии. Уточните фильтр и повторите.';
    if (err instanceof HttpProblem) supportRequestId.value = err.requestId;
  } finally {
    if (seq === reqSeq) busy.value = false;
  }
}

function handleFilterInput() {
  abortActive();
  busy.value = false;
  clearRestrictedData();
  clearFeedback();
}

function focusFilter() {
  filterInputEl.value?.focus();
}

const accessUntilLabel = computed(() => {
  const t = props.validToSecs;
  if (t === null || t === undefined) return '';
  return new Date(t * 1000).toISOString().replace('.000Z', 'Z');
});

watch(() => [props.orgId, props.role, props.permissionsVersion], () => {
  abortActive();
  busy.value = false;
  revoked.value = false;
  clearRestrictedData();
  clearFeedback();
});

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
  <section data-af-auditor-audit-trail>
    <h2>История изменений (только чтение)</h2>
    <p v-if="accessUntilLabel" data-af-audit-access-meta>Доступ до: {{accessUntilLabel}}</p>
    <p v-if="!sourceConfirmed" role="status" data-af-audit-missing-route>
      Маршрут сравнения версий для роли внешнего аудитора не подтверждён (административный `/api/v1/audit` требует `authz.role.read`). Действие оставлено закрытым.
    </p>
    <form @submit.prevent="compareVersions" @input="handleFilterInput">
      <fieldset :disabled="busy || !sourceConfirmed">
        <label>
          Объект
          <input v-model="objectId" data-af-audit-object placeholder="doc_...">
        </label>
        <label>
          Версия 1
          <input v-model="fromVersion" data-af-audit-from>
        </label>
        <label>
          Версия 2
          <input v-model="toVersion" data-af-audit-to>
        </label>
        <label>
          Фильтр
          <input ref="filterInputEl" v-model="filter" data-af-audit-filter>
        </label>
        <button type="submit" data-af-audit-compare :disabled="busy || !sourceConfirmed">Сравнить версии</button>
      </fieldset>
    </form>

    <div v-if="error" role="alert" :data-af-audit-error="errorKind">
      <p>{{error}}<template v-if="supportRequestId"> · Код обращения: {{supportRequestId}}</template></p>
      <button ref="helpBtnEl" type="button" data-af-audit-help @click="emit('openHelp')">Помощь</button>
    </div>

    <div v-if="!revoked && loaded && diffRows.length === 0" role="status" data-af-audit-empty>
      <p>Разрешённых изменений по заданному фильтру не найдено.</p>
      <button type="button" data-af-audit-refine-filter @click="focusFilter">Уточнить фильтр</button>
    </div>

    <section v-if="!revoked && diffRows.length" data-af-audit-diff>
      <p data-af-audit-diff-meta>
        Версии: {{comparedVersions}}
        <template v-if="participant"> · Участник: {{participant}}</template>
      </p>
      <table>
        <thead>
          <tr>
            <th>Поле</th>
            <th>Было</th>
            <th>Стало</th>
            <th>Разница</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="row in diffRows" :key="row.fieldKey" :data-af-audit-field="row.fieldKey">
            <td>{{row.label}}</td>
            <td>{{row.beforeText}}</td>
            <td>{{row.afterText}}</td>
            <td>{{row.deltaText}}</td>
          </tr>
        </tbody>
      </table>
    </section>
  </section>
</template>
