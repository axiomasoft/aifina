<script setup lang="ts">
import {computed, nextTick, onBeforeUnmount, ref, shallowRef, watch} from 'vue';
import {clampTimeoutMs, isExpiredAt} from './accessGuard';
import {formatMoneyMinor, type WireMoney} from '../money/wireMoney';
import {HttpProblem} from '../transport/http';
import {request} from './personaTransport';

export type TaxRegisterKind = 'sales' | 'purchase' | 'kudir';

export type TaxRegisterRow = {
  rowId: string;
  period: string;
  version: string;
  description: string;
  amount?: WireMoney;
  sourceDocId?: string;
  sourceLabel?: string;
  sourceAllowed: boolean;
};

const props = withDefaults(defineProps<{
  orgId?: string | undefined;
  role?: string | undefined;
  initialPeriod?: string | undefined;
  validToSecs?: number | null | undefined;
  permissionsVersion?: string | undefined;
  clock?: (() => number) | undefined;
  serverOffsetMs?: number | null | undefined;
}>(), {
  orgId: undefined,
  role: undefined,
  initialPeriod: '2026-12',
  validToSecs: null,
  permissionsVersion: undefined,
  clock: undefined,
  serverOffsetMs: null,
});

const emit = defineEmits<{
  openDocument: [docId: string];
  accessRevoked: [reason: string, requestId?: string];
  openHelp: [];
}>();

const registerKind = ref<TaxRegisterKind>('sales');
const period = ref(props.initialPeriod ?? '2026-12');
const busy = ref(false);
const revoked = ref(false);
const loaded = ref(false);
const rows = shallowRef<TaxRegisterRow[]>([]);
const focusedRowId = ref('');
const error = ref('');
const errorKind = ref<'none' | 'forbidden' | 'generic'>('none');
const supportRequestId = ref('');
const notice = ref('');
const periodInputEl = ref<HTMLInputElement | null>(null);
const helpBtnEl = ref<HTMLButtonElement | null>(null);
const rowBtnRefs = new Map<string, HTMLButtonElement>();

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
  rows.value = [];
  loaded.value = false;
  focusedRowId.value = '';
  notice.value = '';
  rowBtnRefs.clear();
}

function clearFeedback() {
  error.value = '';
  errorKind.value = 'none';
  supportRequestId.value = '';
  notice.value = '';
}

function expireAccess(msg = 'Доступ к налоговым регистрам отозван или истёк. Строки скрыты.', reqId = '') {
  abortActive();
  busy.value = false;
  revoked.value = true;
  clearRestrictedData();
  errorKind.value = 'forbidden';
  error.value = msg;
  supportRequestId.value = reqId;
  emit('accessRevoked', msg, reqId || undefined);
  void nextTick(() => (helpBtnEl.value ?? periodInputEl.value)?.focus());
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

function readWireMoney(raw: unknown): WireMoney | undefined {
  if (!raw || typeof raw !== 'object') return undefined;
  const rec = raw as Record<string, unknown>;
  if (typeof rec['minor'] === 'string' && typeof rec['currency'] === 'string') {
    return {minor: rec['minor'], currency: rec['currency']};
  }
  return undefined;
}

function projectRows(raw: unknown, fallbackPeriod: string): TaxRegisterRow[] {
  if (!raw || typeof raw !== 'object') return [];
  const root = raw as Record<string, unknown>;
  const data = root['data'] && typeof root['data'] === 'object' ? root['data'] as Record<string, unknown> : root;
  const list = Array.isArray(data['rows']) ? data['rows'] : [];
  const out: TaxRegisterRow[] = [];
  list.forEach((item, idx) => {
    if (!item || typeof item !== 'object') return;
    const rec = item as Record<string, unknown>;
    const sourceAccessible = rec['sourceAccessible'] !== false && rec['sourceRestricted'] !== true;
    const rawDocId = typeof rec['sourceDocId'] === 'string' ? rec['sourceDocId'].trim() : '';
    const sourceAllowed = sourceAccessible && rawDocId.length > 0;
    // Explicit allow-list: never expose closed source identifiers or restricted fields.
    const amount = readWireMoney(rec['amount']);
    out.push({
      rowId: typeof rec['rowId'] === 'string'
        ? rec['rowId']
        : (typeof rec['id'] === 'string' ? rec['id'] : `row_${idx + 1}`),
      period: typeof rec['period'] === 'string' ? rec['period'] : fallbackPeriod,
      version: typeof rec['version'] === 'string'
        ? rec['version']
        : (typeof rec['revision'] === 'number' || typeof rec['revision'] === 'string' ? `v${rec['revision']}` : 'v1'),
      description: sourceAccessible && typeof rec['description'] === 'string'
        ? rec['description']
        : (sourceAccessible ? '' : 'Источник ограничен границами задания'),
      ...(amount ? {amount} : {}),
      ...(sourceAllowed ? {sourceDocId: rawDocId} : {}),
      ...(sourceAllowed && typeof rec['sourceLabel'] === 'string' ? {sourceLabel: rec['sourceLabel']} : {}),
      sourceAllowed,
    });
  });
  return out;
}

function isAbortError(err: unknown): boolean {
  return err instanceof DOMException && err.name === 'AbortError'
    || (err instanceof Error && err.name === 'AbortError');
}

function buildPath(): string {
  const qp = new URLSearchParams({period: period.value.trim()});
  if (registerKind.value === 'kudir') {
    return `tax/usn/kudir?${qp.toString()}`;
  }
  qp.set('kind', registerKind.value);
  return `tax/vat/books?${qp.toString()}`;
}

async function openRegister(restoreRowId = '') {
  if (isAssignmentExpired()) {
    expireAccess();
    return;
  }
  if (revoked.value) {
    clearRestrictedData();
    errorKind.value = 'forbidden';
    error.value = 'Доступ к налоговым регистрам отозван. Повторный просмотр недоступен до нового допуска.';
    return;
  }
  const reqPeriod = period.value.trim();
  const {seq, signal} = nextSignal();
  busy.value = true;
  clearRestrictedData();
  clearFeedback();
  try {
    const raw = await request<unknown>(buildPath(), undefined, undefined, signal);
    if (seq !== reqSeq || signal.aborted) return;
    if (isAssignmentExpired()) {
      expireAccess();
      return;
    }
    rows.value = projectRows(raw, reqPeriod);
    loaded.value = true;
    if (restoreRowId && rows.value.some(r => r.rowId === restoreRowId)) {
      focusedRowId.value = restoreRowId;
      await nextTick();
      rowBtnRefs.get(restoreRowId)?.focus();
    }
  } catch (err) {
    if (seq !== reqSeq || signal.aborted || isAbortError(err)) return;
    if (err instanceof HttpProblem && (err.status === 401 || err.status === 403)) {
      expireAccess('Доступ к налоговому регистру отозван или не входит в границы задания. Строки скрыты.', err.requestId);
      return;
    }
    errorKind.value = 'generic';
    error.value = 'Не удалось загрузить налоговый регистр. Повторите проверку.';
    if (err instanceof HttpProblem) supportRequestId.value = err.requestId;
  } finally {
    if (seq === reqSeq) busy.value = false;
  }
}

function handleFilterChange() {
  abortActive();
  busy.value = false;
  clearRestrictedData();
  clearFeedback();
}

function focusPeriod() {
  periodInputEl.value?.focus();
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
  <section data-af-auditor-tax-registers>
    <h2>Налоговые регистры (только чтение)</h2>
    <p v-if="accessUntilLabel" data-af-tax-reg-access-meta>Доступ до: {{accessUntilLabel}}</p>
    <form @submit.prevent="openRegister()" @input="handleFilterChange" @change="handleFilterChange">
      <fieldset>
        <label>
          Регистр
          <select v-model="registerKind" data-af-tax-reg-kind>
            <option value="sales">Книга продаж</option>
            <option value="purchase">Книга покупок</option>
            <option value="kudir">КУДиР</option>
          </select>
        </label>
        <label>
          Период
          <input ref="periodInputEl" v-model="period" required pattern="\d{4}-\d{2}" data-af-tax-reg-period placeholder="2026-12">
        </label>
        <button type="submit" data-af-tax-reg-open :disabled="busy">Открыть регистр</button>
      </fieldset>
    </form>

    <div v-if="error" role="alert" :data-af-tax-reg-error="errorKind">
      <p>{{error}}<template v-if="supportRequestId"> · Код обращения: {{supportRequestId}}</template></p>
      <button ref="helpBtnEl" type="button" data-af-tax-reg-help @click="emit('openHelp')">Помощь</button>
    </div>
    <p v-if="notice" role="status" data-af-tax-reg-notice>{{notice}}</p>

    <div v-if="!revoked && loaded && rows.length === 0" role="status" data-af-tax-reg-empty>
      <p>За выбранный период строки отсутствуют.</p>
      <button type="button" data-af-tax-reg-change-period @click="focusPeriod">Сменить период</button>
    </div>

    <table v-if="!revoked && rows.length" data-af-tax-reg-table>
      <thead>
        <tr>
          <th>Строка</th>
          <th>Период</th>
          <th>Версия</th>
          <th>Описание</th>
          <th>Сумма</th>
          <th>Основание</th>
        </tr>
      </thead>
      <tbody>
        <tr
          v-for="row in rows"
          :key="`${row.period}:${row.rowId}:${row.version}`"
          :data-af-tax-reg-row="row.rowId"
          :data-af-tax-reg-highlighted="focusedRowId === row.rowId ? 'true' : undefined"
        >
          <td>{{row.rowId}}</td>
          <td>{{row.period}}</td>
          <td>{{row.version}}</td>
          <td>{{row.description}}</td>
          <td>{{row.amount ? formatMoneyMinor(row.amount) : ''}}</td>
          <td>
            <button
              v-if="row.sourceAllowed && row.sourceDocId"
              :ref="el => { if (el) rowBtnRefs.set(row.rowId, el as HTMLButtonElement); else rowBtnRefs.delete(row.rowId); }"
              type="button"
              :data-af-tax-reg-source="row.rowId"
              @click="emit('openDocument', row.sourceDocId)"
            >
              {{row.sourceLabel || `Основание ${row.sourceDocId}`}}
            </button>
            <span v-else data-af-tax-reg-source-closed>Источник закрыт</span>
          </td>
        </tr>
      </tbody>
    </table>
  </section>
</template>
