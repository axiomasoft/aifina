<script setup lang="ts">
import {computed, nextTick, onBeforeUnmount, ref, shallowRef, watch} from 'vue';
import {request} from '../shell/personaTransport';
import {clampTimeoutMs, isExpiredAt} from '../shell/accessGuard';
import {canonicalBody} from '../transport/canonicalBody';
import {bff} from '../transport/bffClient';
import {HttpProblem, isJsonContentType} from '../transport/http';
import {formatMoneyMinor, type WireMoney} from '../money/wireMoney';

export type OsvSide = 'debit' | 'credit';
export type OsvRow = {
  accountId: string;
  sortKey?: string;
  offBalance?: boolean;
  openingDr?: WireMoney;
  openingCr?: WireMoney;
  turnoverDr: WireMoney;
  turnoverCr: WireMoney;
  closingDr?: WireMoney;
  closingCr?: WireMoney;
  debitToken?: string;
  creditToken?: string;
  warning?: string;
};
export type OsvTotals = {
  openingDr: WireMoney;
  openingCr: WireMoney;
  turnoverDr: WireMoney;
  turnoverCr: WireMoney;
  closingDr: WireMoney;
  closingCr: WireMoney;
};
type OsvReport = {
  rows: OsvRow[];
  pinnedWatermark: string;
  pageVersion?: string;
  bookCode?: string;
  currency?: string;
  period?: { start: string; end: string };
  totalRows?: string | bigint;
  totals?: OsvTotals;
  offBalanceTotals?: OsvTotals;
};
type OsvMeta = Omit<OsvReport, 'rows' | 'totalRows'> & {
  rowCount?: string;
};
type QueryEnvelope<T> = {
  data: T;
  meta?: { nextCursor?: string | null; requestId?: string };
};
type DrilldownLine = {
  lineId?: string;
  entryId: string;
  documentId: string;
  accountId: string;
  occurredOn?: string;
  side: string;
  amount: WireMoney;
};
type SavedOsvAnchor = {
  bookCode: string;
  currency: string;
  start: string;
  end: string;
  accountId: string;
  side: OsvSide;
  sortKey?: string;
  pageIndex: number;
  pinnedWatermark: string;
};

const PAGE_LIMIT = 80;
const MAX_ALL_PAGES = 25;
const props = withDefaults(defineProps<{
  pageVersion?: 'v1' | 'v2';
  initialBookCode?: string;
  initialCurrency?: string;
  initialStart?: string;
  initialEnd?: string;
  orgId?: string | undefined;
  role?: string | undefined;
  validToSecs?: number | null | undefined;
  permissionsVersion?: string | undefined;
  clock?: (() => number) | undefined;
  serverOffsetMs?: number | null | undefined;
}>(), {
  pageVersion: 'v2',
  initialBookCode: '',
  initialCurrency: '',
  initialStart: '',
  initialEnd: '',
  orgId: undefined,
  role: undefined,
  validToSecs: null,
  permissionsVersion: undefined,
  clock: undefined,
  serverOffsetMs: null,
});

const emit = defineEmits<{
  openDocument: [documentId: string, context: { accountId: string; entryId: string; bookCode: string; side: OsvSide }];
  accessRevoked: [reason: string, requestId?: string];
  openHelp: [];
}>();

const bookCode = ref(props.initialBookCode);
const currency = ref(props.initialCurrency);
const start = ref(props.initialStart);
const end = ref(props.initialEnd);

const busy = ref(false);
const error = ref('');
const errorKind = ref<'none' | 'forbidden' | 'legacy_limit' | 'snapshot_changed' | 'generic'>('none');
const supportRequestId = ref('');
const notice = ref('');

const reportMeta = shallowRef<OsvMeta | undefined>();
const rows = shallowRef<OsvRow[]>([]);
const nextCursor = ref<string | null>(null);
const loadedPages = ref(0);
const seenKeys = new Set<string>();

const viewMode = ref<'osv' | 'drilldown' | 'document'>('osv');
const savedAnchor = shallowRef<SavedOsvAnchor | undefined>();
const highlightedAccountId = ref('');
const drilldownLines = shallowRef<DrilldownLine[]>([]);
const activeDocument = shallowRef<{ documentId: string; entryId: string; occurredOn?: string; amount?: WireMoney } | undefined>();
const returnFocusBtn = ref<HTMLButtonElement | null>(null);
const startInputEl = ref<HTMLInputElement | null>(null);
const helpBtnEl = ref<HTMLButtonElement | null>(null);
const revoked = ref(false);

const controller = new AbortController();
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

function abortActiveRequest() {
  reqSeq += 1;
  activeReqAbort?.abort();
  activeReqAbort = null;
}

function nextRequestSignal(): { seq: number; signal: AbortSignal } {
  abortActiveRequest();
  const reqCtrl = new AbortController();
  activeReqAbort = reqCtrl;
  const onParentAbort = () => reqCtrl.abort();
  if (controller.signal.aborted) reqCtrl.abort();
  else controller.signal.addEventListener('abort', onParentAbort, {once: true});
  return {seq: reqSeq, signal: reqCtrl.signal};
}

function clearRestrictedData(clearAnchor = true) {
  reportMeta.value = undefined;
  rows.value = [];
  nextCursor.value = null;
  loadedPages.value = 0;
  seenKeys.clear();
  drilldownLines.value = [];
  activeDocument.value = undefined;
  highlightedAccountId.value = '';
  if (clearAnchor) savedAnchor.value = undefined;
  notice.value = '';
  viewMode.value = 'osv';
}

function expireAccess(msg = 'Срок действия доступа истёк. Закрытые данные скрыты.', reqId = '') {
  abortActiveRequest();
  busy.value = false;
  revoked.value = true;
  clearRestrictedData(true);
  setError('forbidden', msg, reqId);
  emit('accessRevoked', msg, reqId || undefined);
  void nextTick(() => (helpBtnEl.value ?? startInputEl.value)?.focus());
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

const accessUntilLabel = computed(() => {
  const t = props.validToSecs;
  if (t === null || t === undefined) return '';
  return new Date(t * 1000).toISOString().replace('.000Z', 'Z');
});

watch(() => [props.orgId, props.role, props.permissionsVersion], () => {
  abortActiveRequest();
  busy.value = false;
  revoked.value = false;
  clearRestrictedData(true);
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
  abortActiveRequest();
  controller.abort();
});

const hasReport = computed(() => !revoked.value && reportMeta.value !== undefined);
const canLoadMore = computed(() => !revoked.value && nextCursor.value !== null);
const isEmptyComplete = computed(() => hasReport.value && viewMode.value === 'osv' && rows.value.length === 0 && !canLoadMore.value);

function focusPeriodStart() {
  startInputEl.value?.focus();
}

function isAbortError(err: unknown): boolean {
  return err instanceof DOMException && err.name === 'AbortError'
    || (err instanceof Error && err.name === 'AbortError');
}

function setError(kind: typeof errorKind.value, msg: string, reqId = '') {
  errorKind.value = kind;
  error.value = msg;
  supportRequestId.value = reqId;
}

function clearFeedback() {
  errorKind.value = 'none';
  error.value = '';
  supportRequestId.value = '';
  notice.value = '';
}

function handleQueryError(err: unknown) {
  if (isAbortError(err)) return;
  if (err instanceof HttpProblem) {
    if (err.status === 403 || err.status === 401) {
      revoked.value = true;
      clearRestrictedData(true);
      const msg = 'Доступ к отчёту или детализации отозван. Закрытые данные скрыты.';
      setError('forbidden', msg, err.requestId);
      emit('accessRevoked', msg, err.requestId || undefined);
      void nextTick(() => (helpBtnEl.value ?? startInputEl.value)?.focus());
      return;
    }
    if (err.status === 422 && props.pageVersion === 'v1') {
      setError(
        'legacy_limit',
        'Превышен лимит старой версии отчёта (80 строк). Переключитесь на постраничный режим v2.',
        err.requestId,
      );
      return;
    }
    setError('generic', 'Не удалось получить отчёт. Проверьте параметры и повторите.', err.requestId);
    void nextTick(() => (helpBtnEl.value ?? startInputEl.value)?.focus());
    return;
  }
  setError('generic', 'Не удалось получить отчёт. Проверьте параметры и повторите.');
  void nextTick(() => (helpBtnEl.value ?? startInputEl.value)?.focus());
}

function baseFilters() {
  return {
    bookCode: bookCode.value,
    currency: currency.value,
    period: {start: start.value, end: end.value},
    pageVersion: props.pageVersion,
  };
}

function rowKey(row: OsvRow): string {
  return row.sortKey && row.sortKey.length > 0 ? row.sortKey : row.accountId;
}

function readRowCount(raw: unknown): string | undefined {
  if (typeof raw === 'bigint' && raw >= 0n) return raw.toString();
  if (typeof raw === 'number' && Number.isSafeInteger(raw) && raw >= 0) return String(raw);
  if (typeof raw === 'string' && /^[0-9]+$/.test(raw)) return raw;
  return undefined;
}

function appendPage(page: OsvReport, cursorOut: string | null, reset: boolean): boolean {
  const pageCount = readRowCount((page as Record<string, unknown>)['totalRows']);
  if (reset) {
    seenKeys.clear();
    rows.value = [];
    loadedPages.value = 0;
    reportMeta.value = {
      pinnedWatermark: page.pinnedWatermark,
      ...(page.pageVersion ? {pageVersion: page.pageVersion} : {}),
      ...(page.bookCode ? {bookCode: page.bookCode} : {}),
      ...(page.currency ? {currency: page.currency} : {}),
      ...(page.period ? {period: page.period} : {}),
      ...(pageCount !== undefined ? {rowCount: pageCount} : {}),
      ...(page.totals ? {totals: page.totals} : {}),
      ...(page.offBalanceTotals ? {offBalanceTotals: page.offBalanceTotals} : {}),
    };
  } else if (reportMeta.value) {
    if (page.pinnedWatermark !== reportMeta.value.pinnedWatermark) {
      setError(
        'snapshot_changed',
        'Снимок отчёта изменился между страницами. Сформируйте ОСВ заново.',
      );
      return false;
    }
    if (
      (page.bookCode && reportMeta.value.bookCode && page.bookCode !== reportMeta.value.bookCode)
      || (page.currency && reportMeta.value.currency && page.currency !== reportMeta.value.currency)
      || (pageCount !== undefined && reportMeta.value.rowCount !== undefined && pageCount !== reportMeta.value.rowCount)
    ) {
      setError(
        'snapshot_changed',
        'Состав или валюта отчёта изменились между страницами. Сформируйте ОСВ заново.',
      );
      return false;
    }
  }

  const next = [...rows.value];
  for (const r of page.rows) {
    const key = rowKey(r);
    if (seenKeys.has(key)) continue;
    seenKeys.add(key);
    next.push(r);
  }
  rows.value = next;
  loadedPages.value += 1;
  nextCursor.value = cursorOut;
  return true;
}

async function fetchOsvPage(cursor?: string | null, signal?: AbortSignal): Promise<QueryEnvelope<OsvReport>> {
  const body: Record<string, unknown> = {
    viewKey: 'reports.osv',
    limit: PAGE_LIMIT,
    filters: baseFilters(),
  };
  if (cursor) body['cursor'] = cursor;
  return request<QueryEnvelope<OsvReport>>('reports/query', body, undefined, signal ?? controller.signal);
}

async function run(format?: 'pdf' | 'xlsx') {
  if (isAssignmentExpired()) {
    expireAccess();
    return;
  }
  if (format && (busy.value || !reportMeta.value)) return;
  const {seq, signal} = nextRequestSignal();
  busy.value = true;
  if (!format) {
    revoked.value = false;
    clearRestrictedData(true);
  }
  clearFeedback();
  try {
    if (!format) {
      const env = await fetchOsvPage(null, signal);
      if (seq !== reqSeq || signal.aborted) return;
      if (isAssignmentExpired()) {
        expireAccess();
        return;
      }
      appendPage(env.data, env.meta?.nextCursor ?? null, true);
    } else {
      if (!reportMeta.value) return;
      const exportBody = {
        viewKey: 'reports.osv',
        limit: PAGE_LIMIT,
        filters: {
          ...baseFilters(),
          pinnedWatermark: reportMeta.value.pinnedWatermark,
        },
      };
      const response = await bff.request('/api/v1/reports/export/' + format, {
        method: 'POST',
        signal,
        body: canonicalBody(exportBody),
        headers: {'Content-Type': 'application/json', 'Idempotency-Key': crypto.randomUUID()},
      });
      if (seq !== reqSeq || signal.aborted) return;
      if (isAssignmentExpired()) {
        expireAccess();
        return;
      }
      if (isJsonContentType(response.headers.get('content-type'))) {
        throw HttpProblem.unexpectedContentType(response.status);
      }
      const blob = await response.blob();
      if (seq !== reqSeq || signal.aborted) return;
      if (isAssignmentExpired()) {
        expireAccess();
        return;
      }
      const link = document.createElement('a');
      link.href = URL.createObjectURL(blob);
      link.download = 'ОСВ.' + format;
      link.click();
      setTimeout(() => URL.revokeObjectURL(link.href), 1000);
    }
  } catch (err) {
    if (seq !== reqSeq || signal.aborted) return;
    handleQueryError(err);
  } finally {
    if (seq === reqSeq) busy.value = false;
  }
}

async function loadNextPage() {
  if (isAssignmentExpired()) {
    expireAccess();
    return;
  }
  if (busy.value || !nextCursor.value) return;
  const {seq, signal} = nextRequestSignal();
  busy.value = true;
  clearFeedback();
  try {
    const env = await fetchOsvPage(nextCursor.value, signal);
    if (seq !== reqSeq || signal.aborted) return;
    if (isAssignmentExpired()) {
      expireAccess();
      return;
    }
    appendPage(env.data, env.meta?.nextCursor ?? null, false);
  } catch (err) {
    if (seq !== reqSeq || signal.aborted) return;
    handleQueryError(err);
  } finally {
    if (seq === reqSeq) busy.value = false;
  }
}

async function loadAllPages(maxPages = MAX_ALL_PAGES): Promise<boolean> {
  if (isAssignmentExpired()) {
    expireAccess();
    return false;
  }
  if (busy.value) return false;
  const {seq, signal} = nextRequestSignal();
  busy.value = true;
  clearFeedback();
  try {
    let steps = 0;
    while (nextCursor.value && steps < maxPages) {
      const env = await fetchOsvPage(nextCursor.value, signal);
      if (seq !== reqSeq || signal.aborted) return false;
      if (isAssignmentExpired()) {
        expireAccess();
        return false;
      }
      if (!appendPage(env.data, env.meta?.nextCursor ?? null, false)) return false;
      steps += 1;
    }
    if (nextCursor.value) {
      notice.value = `Достигнут предел автозагрузки (${maxPages} страниц). Продолжите кнопкой «Загрузить следующую страницу».`;
    }
    return true;
  } catch (err) {
    if (seq !== reqSeq || signal.aborted) return false;
    handleQueryError(err);
    return false;
  } finally {
    if (seq === reqSeq) busy.value = false;
  }
}

async function openDrilldown(row: OsvRow, side: OsvSide) {
  if (isAssignmentExpired()) {
    expireAccess();
    return;
  }
  if (busy.value || !reportMeta.value) return;
  const {seq, signal} = nextRequestSignal();
  busy.value = true;
  clearFeedback();
  const anchor: SavedOsvAnchor = {
    bookCode: reportMeta.value.bookCode ?? bookCode.value,
    currency: reportMeta.value.currency ?? currency.value,
    start: reportMeta.value.period?.start ?? start.value,
    end: reportMeta.value.period?.end ?? end.value,
    accountId: row.accountId,
    side,
    ...(row.sortKey ? {sortKey: row.sortKey} : {}),
    pageIndex: loadedPages.value,
    pinnedWatermark: reportMeta.value.pinnedWatermark,
  };
  savedAnchor.value = anchor;
  highlightedAccountId.value = row.accountId;

  const token = side === 'debit' ? row.debitToken : row.creditToken;
  // Strictly match Filters (deny_unknown_fields on backend: no extra `side` field).
  const filters: Record<string, unknown> = {
    bookCode: anchor.bookCode,
    currency: anchor.currency,
    period: {start: anchor.start, end: anchor.end},
    accountId: anchor.accountId,
    pinnedWatermark: anchor.pinnedWatermark,
  };
  if (token) filters['token'] = token;

  try {
    const env = await request<QueryEnvelope<{ rows: DrilldownLine[] }>>(
      'reports/query',
      {
        viewKey: token ? 'reports.drilldown' : 'reports.card',
        limit: PAGE_LIMIT,
        filters,
      },
      undefined,
      signal,
    );
    if (seq !== reqSeq || signal.aborted) return;
    if (isAssignmentExpired()) {
      expireAccess();
      return;
    }
    drilldownLines.value = env.data.rows ?? [];
    activeDocument.value = undefined;
    viewMode.value = 'drilldown';
  } catch (err) {
    if (seq !== reqSeq || signal.aborted) return;
    handleQueryError(err);
  } finally {
    if (seq === reqSeq) busy.value = false;
  }
}

function parsePrimaryDocHeader(raw: unknown, expectedDocId: string): {
  documentId: string;
  occurredOn?: string;
  amount?: WireMoney;
} | null {
  if (!raw || typeof raw !== 'object') return null;
  const root = raw as Record<string, unknown>;
  const data = root['data'] && typeof root['data'] === 'object' ? root['data'] as Record<string, unknown> : root;
  const header = data['header'] && typeof data['header'] === 'object' ? data['header'] as Record<string, unknown> : data;
  const docId = typeof header['id'] === 'string' && header['id'] ? header['id'] : '';
  if (!docId || docId !== expectedDocId) return null;
  const occurredOn = typeof header['economic_date'] === 'string'
    ? header['economic_date']
    : (typeof header['date'] === 'string' ? header['date'] : undefined);
  const totals = header['totals'] && typeof header['totals'] === 'object' ? header['totals'] as Record<string, unknown> : null;
  const rawGross = totals?.['gross'];
  const amount = rawGross && typeof rawGross === 'object'
    && typeof (rawGross as Record<string, unknown>)['minor'] === 'string'
    && typeof (rawGross as Record<string, unknown>)['currency'] === 'string'
    ? rawGross as WireMoney
    : undefined;
  return {
    documentId: docId,
    ...(occurredOn ? {occurredOn} : {}),
    ...(amount ? {amount} : {}),
  };
}

async function openDocument(line: DrilldownLine) {
  if (isAssignmentExpired()) {
    expireAccess();
    return;
  }
  if (busy.value) return;
  const anchor = savedAnchor.value;
  const {seq, signal} = nextRequestSignal();
  busy.value = true;
  clearFeedback();
  try {
    const raw = await request<unknown>(
      'docs/primary/' + encodeURIComponent(line.documentId),
      undefined,
      undefined,
      signal,
    );
    if (seq !== reqSeq || signal.aborted) return;
    if (isAssignmentExpired()) {
      expireAccess();
      return;
    }
    const parsed = parsePrimaryDocHeader(raw, line.documentId);
    if (!parsed) {
      setError('generic', 'Сервер вернул неожиданный ответ документа. Повторите попытку.');
      return;
    }
    activeDocument.value = {
      documentId: parsed.documentId,
      entryId: line.entryId,
      ...(parsed.occurredOn ? {occurredOn: parsed.occurredOn} : (line.occurredOn ? {occurredOn: line.occurredOn} : {})),
      amount: parsed.amount ?? line.amount,
    };
    viewMode.value = 'document';
    if (anchor) {
      emit('openDocument', parsed.documentId, {
        accountId: anchor.accountId,
        entryId: line.entryId,
        bookCode: anchor.bookCode,
        side: anchor.side,
      });
    }
  } catch (err) {
    if (seq !== reqSeq || signal.aborted) return;
    handleQueryError(err);
  } finally {
    if (seq === reqSeq) busy.value = false;
  }
}

async function returnToOsv() {
  if (isAssignmentExpired()) {
    expireAccess();
    return;
  }
  const anchor = savedAnchor.value;
  if (!anchor) {
    viewMode.value = 'osv';
    return;
  }
  if (busy.value) return;
  const {seq, signal} = nextRequestSignal();
  busy.value = true;
  clearFeedback();

  // Restore saved criteria before re-verifying snapshot and access.
  bookCode.value = anchor.bookCode;
  currency.value = anchor.currency;
  start.value = anchor.start;
  end.value = anchor.end;

  try {
    const first = await fetchOsvPage(null, signal);
    if (seq !== reqSeq || signal.aborted) return;
    if (isAssignmentExpired()) {
      expireAccess();
      return;
    }
    const snapshotChanged = first.data.pinnedWatermark !== anchor.pinnedWatermark;
    if (!appendPage(first.data, first.meta?.nextCursor ?? null, true)) {
      return;
    }

    // Re-locate the saved account key across subsequent pages on the verified snapshot.
    let found = rows.value.some(r => r.accountId === anchor.accountId);
    let steps = 1;
    while (!found && nextCursor.value && steps < MAX_ALL_PAGES) {
      const nextEnv = await fetchOsvPage(nextCursor.value, signal);
      if (seq !== reqSeq || signal.aborted) return;
      if (isAssignmentExpired()) {
        expireAccess();
        return;
      }
      if (!appendPage(nextEnv.data, nextEnv.meta?.nextCursor ?? null, false)) {
        return;
      }
      found = rows.value.some(r => r.accountId === anchor.accountId);
      steps += 1;
    }

    viewMode.value = 'osv';
    drilldownLines.value = [];
    activeDocument.value = undefined;

    if (found) {
      highlightedAccountId.value = anchor.accountId;
      notice.value = snapshotChanged
        ? `Снимок отчёта обновлён (${first.data.pinnedWatermark}): найден счёт ${anchor.accountId}.`
        : `Восстановлена позиция ${anchor.accountId} (${anchor.side === 'debit' ? 'Дт' : 'Кт'}) в книге ${anchor.bookCode}.`;
      await nextTick();
      const targetBtn = returnFocusBtn.value;
      targetBtn?.focus();
    } else {
      highlightedAccountId.value = '';
      notice.value = `Счёт ${anchor.accountId} отсутствует в новом снимке отчёта (${first.data.pinnedWatermark}). Подстановка другой строки запрещена.`;
      await nextTick();
      startInputEl.value?.focus();
    }
  } catch (err) {
    if (seq !== reqSeq || signal.aborted) return;
    handleQueryError(err);
  } finally {
    if (seq === reqSeq) busy.value = false;
  }
}

function handleFormInput() {
  abortActiveRequest();
  busy.value = false;
  clearRestrictedData(true);
  clearFeedback();
}
</script>

<template>
  <section data-af-trial-balance>
    <h2>Оборотно-сальдовая ведомость</h2>
    <p v-if="props.role === 'external_auditor' || accessUntilLabel" data-af-osv-access-meta>
      <template v-if="props.role === 'external_auditor'">Режим внешнего аудитора (только чтение)</template>
      <template v-if="props.role === 'external_auditor' && accessUntilLabel"> · </template>
      <template v-if="accessUntilLabel">Доступ до: {{accessUntilLabel}}</template>
    </p>
    <form @submit.prevent="run()" @input="handleFormInput">
      <fieldset :disabled="busy && !canLoadMore && !hasReport">
        <label>Книга<input v-model="bookCode" required data-af-osv-book></label>
        <label>Валюта<input v-model="currency" required pattern="[A-Z]{3}" data-af-osv-currency></label>
        <label>С<input ref="startInputEl" v-model="start" type="date" required data-af-osv-start></label>
        <label>По<input v-model="end" type="date" required data-af-osv-end></label>
        <button type="submit" data-af-osv-submit>Сформировать ОСВ</button>
      </fieldset>
    </form>

    <div v-if="error" role="alert" :data-af-osv-error="errorKind">
      <p>
        {{error}}<template v-if="supportRequestId"> · Код обращения: {{supportRequestId}}</template>
      </p>
      <button ref="helpBtnEl" type="button" data-af-osv-help @click="emit('openHelp')">Помощь</button>
    </div>
    <p v-if="notice" role="status" data-af-osv-notice>{{notice}}</p>

    <div v-if="isEmptyComplete" role="status" data-af-osv-empty>
      <p>Нет данных за выбранный период.</p>
      <button type="button" data-af-osv-choose-period @click="focusPeriodStart">Выбрать доступный период</button>
    </div>

    <template v-else-if="hasReport && viewMode === 'osv'">
      <p data-af-osv-meta>
        Книга: {{reportMeta?.bookCode ?? bookCode}} ·
        Валюта: {{reportMeta?.currency ?? currency}} ·
        Снимок: {{reportMeta?.pinnedWatermark}} ·
        Загружено строк: {{rows.length}}<template v-if="reportMeta?.rowCount !== undefined"> из {{reportMeta.rowCount}}</template>
        <template v-if="reportMeta?.pageVersion"> · {{reportMeta.pageVersion}}</template>
      </p>
      <table data-af-osv-table>
        <thead>
          <tr>
            <th>Счёт</th>
            <th v-if="rows.some(r => r.openingDr || r.openingCr)">Нач. сальдо Дт</th>
            <th v-if="rows.some(r => r.openingDr || r.openingCr)">Нач. сальдо Кт</th>
            <th>Оборот Дт</th>
            <th>Оборот Кт</th>
            <th v-if="rows.some(r => r.closingDr || r.closingCr)">Кон. сальдо Дт</th>
            <th v-if="rows.some(r => r.closingDr || r.closingCr)">Кон. сальдо Кт</th>
          </tr>
        </thead>
        <tbody>
          <tr
            v-for="r in rows"
            :key="rowKey(r)"
            :data-af-osv-row="r.accountId"
            :data-af-osv-highlighted="highlightedAccountId === r.accountId ? 'true' : undefined"
          >
            <td>{{r.accountId}}</td>
            <td v-if="rows.some(x => x.openingDr || x.openingCr)">
              {{r.openingDr ? formatMoneyMinor(r.openingDr) : ''}}
            </td>
            <td v-if="rows.some(x => x.openingDr || x.openingCr)">
              {{r.openingCr ? formatMoneyMinor(r.openingCr) : ''}}
            </td>
            <td>
              <button
                :ref="el => { if (highlightedAccountId === r.accountId && savedAnchor?.side === 'debit') returnFocusBtn = el as HTMLButtonElement | null; }"
                type="button"
                :data-af-osv-drill="`${r.accountId}:debit`"
                :disabled="busy"
                @click="openDrilldown(r, 'debit')"
              >
                {{formatMoneyMinor(r.turnoverDr)}}
              </button>
            </td>
            <td>
              <button
                :ref="el => { if (highlightedAccountId === r.accountId && savedAnchor?.side === 'credit') returnFocusBtn = el as HTMLButtonElement | null; }"
                type="button"
                :data-af-osv-drill="`${r.accountId}:credit`"
                :disabled="busy"
                @click="openDrilldown(r, 'credit')"
              >
                {{formatMoneyMinor(r.turnoverCr)}}
              </button>
            </td>
            <td v-if="rows.some(x => x.closingDr || x.closingCr)">
              {{r.closingDr ? formatMoneyMinor(r.closingDr) : ''}}
            </td>
            <td v-if="rows.some(x => x.closingDr || x.closingCr)">
              {{r.closingCr ? formatMoneyMinor(r.closingCr) : ''}}
            </td>
          </tr>
        </tbody>
        <tfoot v-if="reportMeta?.totals" data-af-osv-totals>
          <tr>
            <th>Итого</th>
            <th v-if="rows.some(x => x.openingDr || x.openingCr)">{{formatMoneyMinor(reportMeta.totals.openingDr)}}</th>
            <th v-if="rows.some(x => x.openingDr || x.openingCr)">{{formatMoneyMinor(reportMeta.totals.openingCr)}}</th>
            <th>{{formatMoneyMinor(reportMeta.totals.turnoverDr)}}</th>
            <th>{{formatMoneyMinor(reportMeta.totals.turnoverCr)}}</th>
            <th v-if="rows.some(x => x.closingDr || x.closingCr)">{{formatMoneyMinor(reportMeta.totals.closingDr)}}</th>
            <th v-if="rows.some(x => x.closingDr || x.closingCr)">{{formatMoneyMinor(reportMeta.totals.closingCr)}}</th>
          </tr>
        </tfoot>
      </table>
      <div class="af-osv-actions">
        <button v-if="canLoadMore" type="button" data-af-osv-next :disabled="busy" @click="loadNextPage">
          Загрузить следующую страницу
        </button>
        <button v-if="canLoadMore" type="button" data-af-osv-load-all :disabled="busy" @click="loadAllPages()">
          Загрузить все страницы
        </button>
        <button type="button" data-af-osv-export="pdf" :disabled="busy" @click="run('pdf')">PDF</button>
        <button type="button" data-af-osv-export="xlsx" :disabled="busy" @click="run('xlsx')">XLSX</button>
      </div>
    </template>

    <section v-else-if="viewMode === 'drilldown'" data-af-osv-drilldown>
      <h3>
        Проводки по счёту {{savedAnchor?.accountId}}
        ({{savedAnchor?.side === 'debit' ? 'Дт' : 'Кт'}}, книга {{savedAnchor?.bookCode}})
      </h3>
      <button type="button" data-af-osv-return :disabled="busy" @click="returnToOsv">
        Назад к ОСВ
      </button>
      <p v-if="!drilldownLines.length">Движения не найдены.</p>
      <ul v-else>
        <li v-for="(line, idx) in drilldownLines" :key="line.lineId ?? `${line.entryId}-${idx}`">
          <span>{{line.entryId}} · {{line.occurredOn ?? ''}} · {{formatMoneyMinor(line.amount)}}</span>
          <button
            type="button"
            :data-af-osv-open-doc="line.documentId"
            @click="openDocument(line)"
          >
            Открыть документ {{line.documentId}}
          </button>
        </li>
      </ul>
    </section>

    <section v-else-if="viewMode === 'document' && activeDocument" data-af-osv-document>
      <h3>Документ {{activeDocument.documentId}}</h3>
      <p>Проводка: {{activeDocument.entryId}} · Счёт: {{savedAnchor?.accountId}} · Книга: {{savedAnchor?.bookCode}}</p>
      <p v-if="activeDocument.amount">Сумма: {{formatMoneyMinor(activeDocument.amount)}}</p>
      <button type="button" data-af-osv-return :disabled="busy" @click="returnToOsv">
        Назад к ОСВ
      </button>
    </section>
  </section>
</template>
<style scoped>
td,th {padding:8px 20px; text-align:right; font-variant-numeric:tabular-nums}
tr[data-af-osv-highlighted="true"] {outline:2px solid currentColor}
.af-osv-actions {display:flex; flex-wrap:wrap; gap:8px; margin-top:8px}
</style>
