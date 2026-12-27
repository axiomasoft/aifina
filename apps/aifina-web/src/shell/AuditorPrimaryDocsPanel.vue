<script setup lang="ts">
import {computed, nextTick, onBeforeUnmount, ref, shallowRef, watch} from 'vue';
import {clampTimeoutMs, isExpiredAt} from './accessGuard';
import {formatMoneyMinor, type WireMoney} from '../money/wireMoney';
import {HttpProblem} from '../transport/http';
import {request} from './personaTransport';

type AllowedLine = {
  id: string;
  lineNo: number;
  description: string;
  amount?: WireMoney;
};

type AllowedDocument = {
  id: string;
  number: string;
  docKind: string;
  version: string;
  status: string;
  economicDate: string;
  gross?: WireMoney;
  lines: AllowedLine[];
  hasClosedAttachment: boolean;
};

type HistoryEntry = {
  docId: string;
  version: string;
  label: string;
};

const props = withDefaults(defineProps<{
  orgId?: string | undefined;
  role?: string | undefined;
  initialDocId?: string | undefined;
  validToSecs?: number | null | undefined;
  permissionsVersion?: string | undefined;
  clock?: (() => number) | undefined;
  serverOffsetMs?: number | null | undefined;
}>(), {
  orgId: undefined,
  role: undefined,
  initialDocId: '',
  validToSecs: null,
  permissionsVersion: undefined,
  clock: undefined,
  serverOffsetMs: null,
});

const emit = defineEmits<{
  accessRevoked: [reason: string, requestId?: string];
  returnToOsv: [];
  openHelp: [];
}>();

const docIdInput = ref('');
const busy = ref(false);
const revoked = ref(false);
const error = ref('');
const errorKind = ref<'none' | 'forbidden' | 'not_found' | 'attachment_denied' | 'generic'>('none');
const supportRequestId = ref('');
const notice = ref('');
const currentDoc = shallowRef<AllowedDocument | undefined>();
const historyCopies = shallowRef<HistoryEntry[]>([]);
const docIdInputEl = ref<HTMLInputElement | null>(null);
const helpBtnEl = ref<HTMLButtonElement | null>(null);

const rootAbort = new AbortController();
let activeReqAbort: AbortController | null = null;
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
  activeReqAbort?.abort();
  activeReqAbort = null;
}

function nextSignal(): { seq: number; signal: AbortSignal } {
  abortActive();
  const ctrl = new AbortController();
  activeReqAbort = ctrl;
  if (rootAbort.signal.aborted) ctrl.abort();
  else rootAbort.signal.addEventListener('abort', () => ctrl.abort(), {once: true});
  return {seq: reqSeq, signal: ctrl.signal};
}

function clearRestrictedData() {
  currentDoc.value = undefined;
  historyCopies.value = [];
  notice.value = '';
}

function clearFeedback() {
  error.value = '';
  errorKind.value = 'none';
  supportRequestId.value = '';
  notice.value = '';
}

function expireAccess(msg = 'Срок действия доступа истёк. Название, предпросмотр и копия в истории скрыты.', reqId = '') {
  abortActive();
  busy.value = false;
  revoked.value = true;
  clearRestrictedData();
  errorKind.value = 'forbidden';
  error.value = msg;
  supportRequestId.value = reqId;
  emit('accessRevoked', msg, reqId || undefined);
  void nextTick(() => (helpBtnEl.value ?? docIdInputEl.value)?.focus());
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

function projectAllowedDocument(raw: unknown, expectedId: string): AllowedDocument | null {
  if (!raw || typeof raw !== 'object') return null;
  const root = raw as Record<string, unknown>;
  const data = root['data'] && typeof root['data'] === 'object' ? root['data'] as Record<string, unknown> : root;
  const header = data['header'] && typeof data['header'] === 'object' ? data['header'] as Record<string, unknown> : data;
  const id = typeof header['id'] === 'string' ? header['id'] : '';
  if (!id || id !== expectedId) return null;
  const totals = header['totals'] && typeof header['totals'] === 'object' ? header['totals'] as Record<string, unknown> : null;
  const rawLines = Array.isArray(data['lines']) ? data['lines'] : [];
  const lines: AllowedLine[] = [];
  rawLines.forEach((entry, idx) => {
    if (!entry || typeof entry !== 'object') return;
    const line = entry as Record<string, unknown>;
    // Explicit allow-list: never project salary/payroll/PII fields.
    const lineAmount = readWireMoney(line['amount']);
    lines.push({
      id: typeof line['id'] === 'string' ? line['id'] : `line_${idx + 1}`,
      lineNo: typeof line['line_no'] === 'number'
        ? line['line_no']
        : (typeof line['lineNo'] === 'number' ? line['lineNo'] : idx + 1),
      description: typeof line['description'] === 'string' ? line['description'] : '',
      ...(lineAmount ? {amount: lineAmount} : {}),
    });
  });
  const rawAttachments = data['attachments'];
  const hasClosedAttachment = Array.isArray(rawAttachments) && rawAttachments.length > 0
    || Boolean(data['hasClosedAttachment'] || header['hasClosedAttachment']);
  const gross = readWireMoney(totals?.['gross']);
  return {
    id,
    number: typeof header['number'] === 'string' ? header['number'] : id,
    docKind: typeof header['doc_kind'] === 'string'
      ? header['doc_kind']
      : (typeof header['docKind'] === 'string' ? header['docKind'] : ''),
    version: typeof header['version'] === 'string'
      ? header['version']
      : (typeof header['revision'] === 'number' || typeof header['revision'] === 'string' ? `v${header['revision']}` : 'v1'),
    status: typeof header['status'] === 'string' ? header['status'] : '',
    economicDate: typeof header['economic_date'] === 'string'
      ? header['economic_date']
      : (typeof header['date'] === 'string' ? header['date'] : ''),
    ...(gross ? {gross} : {}),
    lines,
    hasClosedAttachment,
  };
}

function isAbortError(err: unknown): boolean {
  return err instanceof DOMException && err.name === 'AbortError'
    || (err instanceof Error && err.name === 'AbortError');
}

function syncDocUrl(docId: string) {
  if (typeof window === 'undefined') return;
  const u = new URL(window.location.href);
  u.searchParams.set('section', 'primary_docs');
  if (docId) u.searchParams.set('docId', docId);
  else u.searchParams.delete('docId');
  const nextUrl = `${u.pathname}${u.search}${u.hash}`;
  const curUrl = `${window.location.pathname}${window.location.search}${window.location.hash}`;
  if (nextUrl !== curUrl) window.history.replaceState(window.history.state, '', nextUrl);
}

async function inspectDocument(overrideId?: string) {
  if (isAssignmentExpired()) {
    expireAccess();
    return;
  }
  const targetId = (overrideId ?? docIdInput.value).trim();
  if (!targetId) {
    clearRestrictedData();
    clearFeedback();
    notice.value = 'Укажите идентификатор документа в границах задания.';
    return;
  }
  docIdInput.value = targetId;
  const {seq, signal} = nextSignal();
  busy.value = true;
  revoked.value = false;
  clearRestrictedData();
  clearFeedback();
  syncDocUrl(targetId);

  try {
    const raw = await request<unknown>(
      'docs/primary/' + encodeURIComponent(targetId),
      undefined,
      undefined,
      signal,
    );
    if (seq !== reqSeq || signal.aborted) return;
    if (isAssignmentExpired()) {
      expireAccess();
      return;
    }
    const parsed = projectAllowedDocument(raw, targetId);
    if (!parsed) {
      errorKind.value = 'generic';
      error.value = 'Сервер вернул неожиданный ответ документа. Повторите проверку.';
      return;
    }
    currentDoc.value = parsed;
    historyCopies.value = [{
      docId: parsed.id,
      version: parsed.version,
      label: `${parsed.number} (${parsed.version})`,
    }];
  } catch (err) {
    if (seq !== reqSeq || signal.aborted || isAbortError(err)) return;
    if (err instanceof HttpProblem && (err.status === 401 || err.status === 403)) {
      expireAccess('Доступ к документу отозван или не входит в границы задания. Закрытые данные скрыты.', err.requestId);
      return;
    }
    if (err instanceof HttpProblem && err.status === 404) {
      errorKind.value = 'not_found';
      error.value = 'Документ не найден в границах задания.';
      supportRequestId.value = err.requestId;
      return;
    }
    errorKind.value = 'generic';
    error.value = 'Не удалось открыть основание. Повторите проверку.';
    if (err instanceof HttpProblem) supportRequestId.value = err.requestId;
  } finally {
    if (seq === reqSeq) busy.value = false;
  }
}

async function requestClosedAttachment() {
  const doc = currentDoc.value;
  if (!doc) return;
  if (isAssignmentExpired()) {
    expireAccess();
    return;
  }
  const {seq, signal} = nextSignal();
  busy.value = true;
  error.value = '';
  errorKind.value = 'none';
  try {
    await request<unknown>(
      'docs/primary/' + encodeURIComponent(doc.id) + '/attachments/restricted',
      undefined,
      undefined,
      signal,
    );
    if (seq !== reqSeq || signal.aborted) return;
    if (isAssignmentExpired()) {
      expireAccess();
      return;
    }
    errorKind.value = 'attachment_denied';
    error.value = 'Вложение закрыто для роли внешнего аудитора и не отображается.';
  } catch (err) {
    if (seq !== reqSeq || signal.aborted || isAbortError(err)) return;
    if (err instanceof HttpProblem && (err.status === 401 || err.status === 403)) {
      errorKind.value = 'attachment_denied';
      error.value = 'Вложение недоступно: доступ ограничен границами задания.';
      supportRequestId.value = err.requestId;
      return;
    }
    errorKind.value = 'attachment_denied';
    error.value = 'Вложение недоступно для роли внешнего аудитора.';
  } finally {
    if (seq === reqSeq) busy.value = false;
  }
}

function handleInput() {
  abortActive();
  busy.value = false;
  clearRestrictedData();
  clearFeedback();
}

function focusBoundaries() {
  docIdInputEl.value?.focus();
}

const accessUntilLabel = computed(() => {
  const t = props.validToSecs;
  if (t === null || t === undefined) return '';
  return new Date(t * 1000).toISOString().replace('.000Z', 'Z');
});

watch(() => [props.orgId, props.role, props.permissionsVersion], () => {
  // Always clear cached document & history copy on org/role/permission change (e.g. p7->p8 or p8->p9).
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

watch(() => props.initialDocId, (next) => {
  if (next && next !== docIdInput.value) {
    docIdInput.value = next;
    void inspectDocument(next);
  }
}, {immediate: true});
</script>

<template>
  <section data-af-auditor-docs>
    <h2>Документы задания (только чтение)</h2>
    <p v-if="accessUntilLabel" data-af-auditor-docs-access-meta>Доступ до: {{accessUntilLabel}}</p>
    <form @submit.prevent="inspectDocument()" @input="handleInput">
      <fieldset :disabled="busy">
        <label>
          Документ
          <input ref="docIdInputEl" v-model="docIdInput" data-af-auditor-doc-input placeholder="doc_...">
        </label>
        <button type="submit" data-af-auditor-doc-inspect>Просмотреть основание</button>
        <button type="button" data-af-auditor-doc-back @click="emit('returnToOsv')">Вернуться к обороту</button>
      </fieldset>
    </form>

    <div v-if="error" role="alert" :data-af-auditor-doc-error="errorKind">
      <p>{{error}}<template v-if="supportRequestId"> · Код обращения: {{supportRequestId}}</template></p>
      <button ref="helpBtnEl" type="button" data-af-auditor-doc-help @click="emit('openHelp')">Помощь</button>
    </div>
    <p v-if="notice" role="status" data-af-auditor-doc-notice>{{notice}}</p>

    <div v-if="!revoked && !currentDoc && !error" role="status" data-af-auditor-doc-empty>
      <p>Разрешённые документы не выбраны.</p>
      <button type="button" data-af-auditor-doc-check-scope @click="focusBoundaries">Проверить границы задания</button>
    </div>

    <article v-if="!revoked && currentDoc" data-af-auditor-doc-preview>
      <h3 data-af-auditor-doc-title>{{currentDoc.number}}</h3>
      <p data-af-auditor-doc-meta>
        Версия: {{currentDoc.version}}
        <template v-if="currentDoc.economicDate"> · Дата: {{currentDoc.economicDate}}</template>
        <template v-if="currentDoc.status"> · Статус: {{currentDoc.status}}</template>
        <template v-if="currentDoc.gross"> · Сумма: {{formatMoneyMinor(currentDoc.gross)}}</template>
      </p>
      <ul v-if="currentDoc.lines.length" data-af-auditor-doc-lines>
        <li v-for="line in currentDoc.lines" :key="line.id">
          <span>{{line.lineNo}}. {{line.description}}</span>
          <span v-if="line.amount"> · {{formatMoneyMinor(line.amount)}}</span>
        </li>
      </ul>
      <div v-if="currentDoc.hasClosedAttachment" data-af-auditor-doc-attachment>
        <p>Вложение ограничено границами задания.</p>
        <button type="button" data-af-auditor-doc-attachment-btn :disabled="busy" @click="requestClosedAttachment">
          Запросить вложение
        </button>
      </div>
    </article>

    <section v-if="!revoked && historyCopies.length" data-af-auditor-doc-history>
      <h4>Недавно проверенные</h4>
      <ul>
        <li v-for="item in historyCopies" :key="`${item.docId}:${item.version}`">
          <button type="button" :data-af-auditor-doc-history-item="item.docId" @click="inspectDocument(item.docId)">
            {{item.label}}
          </button>
        </li>
      </ul>
    </section>
  </section>
</template>
