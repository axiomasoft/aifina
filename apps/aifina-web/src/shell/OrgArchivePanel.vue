<script setup lang="ts">
import {computed, nextTick, onBeforeUnmount, ref, shallowRef, watch} from 'vue';
import {isExpiredAt} from './accessGuard';
import {
  OrgArchiveHttpError,
  formatMinorRub,
  httpOrgArchiveTransport,
  makeArchiveIdempotencyKey,
  readSavedArchiveTask,
  writeSavedArchiveTask,
  type ArchiveExportHistory,
  type ArchiveExportSummary,
  type ArchiveLastConfirmedOp,
  type OrgArchiveTransport,
} from './orgArchiveTypes';

const props = withDefaults(defineProps<{
  orgId?: string | undefined;
  orgTitle?: string | undefined;
  role?: string | undefined;
  actorId?: string | undefined;
  validToSecs?: number | null | undefined;
  permissionsVersion?: string | undefined;
  clock?: (() => number) | undefined;
  serverOffsetMs?: number | null | undefined;
  serviceTerminated?: boolean | undefined;
  supportChannel?: string | undefined;
  transport?: OrgArchiveTransport | undefined;
}>(), {
  orgId: '',
  orgTitle: '',
  role: '',
  actorId: '',
  validToSecs: null,
  permissionsVersion: '',
  clock: undefined,
  serverOffsetMs: null,
  serviceTerminated: false,
  supportChannel: '',
  transport: undefined,
});

const emit = defineEmits<{
  openOsvReport: [];
  openHelp: [];
}>();

const menuOpen = ref(false);
const busy = ref(false);
const task = shallowRef<ArchiveExportSummary | null>(null);
const history = shallowRef<ArchiveExportHistory | null>(null);
const downloadedParts = ref<Record<number, {readonly sizeBytes: number; readonly verified: boolean}>>({});
const errorText = ref('');
const errorCode = ref('');
const lastConfirmedOp = shallowRef<ArchiveLastConfirmedOp | null>(null);
const postTerminationAuthRef = ref('');
const snapshotPositionInput = ref('40');
const idempotencyKey = ref('');
const reverifyBtnEl = ref<HTMLButtonElement | null>(null);
const triggerBtnEl = ref<HTMLButtonElement | null>(null);

const rootAbort = new AbortController();
let activeAbort: AbortController | null = null;
let reqSeq = 0;

const clockTick = ref(0);
const activeTransport = computed<OrgArchiveTransport>(() => props.transport ?? httpOrgArchiveTransport);
const hasTransport = computed(() => Boolean(activeTransport.value));
const canOwnerAct = computed(() => props.role === 'owner' || props.role === 'builtin.owner' || props.role === 'org_owner');
const nowSecs = computed(() => {
  void clockTick.value;
  const ms = props.clock ? props.clock() : Date.now();
  return Math.floor((ms + (props.serverOffsetMs ?? 0)) / 1000);
});
const isExpired = computed(() => {
  if (task.value && nowSecs.value > task.value.expiresAtUtc) return true;
  return isExpiredAt(props.validToSecs ?? null, nowSecs.value);
});
const downloadsAllowed = computed(() =>
  Boolean(
    task.value
    && !task.value.closed
    && task.value.grantActive
    && !isExpired.value
    && !errorCode.value,
  ),
);
const taskStatusLabel = computed(() => {
  if (!task.value) return 'Не запрошена';
  if (task.value.closed) return 'Закрыта владельцем';
  if (isExpired.value) return 'Срок истёк';
  if (!task.value.grantActive) return 'Допуск отозван';
  if (task.value.completeness === 'incomplete') return 'Неполный комплект';
  return 'Готова к получению';
});
const fileCheckLabel = computed(() => {
  if (!task.value) return 'Нет данных';
  const count = Object.keys(downloadedParts.value).length;
  if (count === 0) return 'Ожидает загрузки частей';
  if (count < task.value.partCount) return `Получено частей: ${count} из ${task.value.partCount}`;
  return `Проверено (${task.value.bundleVersion})`;
});
const expiryLabel = computed(() => {
  if (!task.value) return '—';
  return new Date(task.value.expiresAtUtc * 1000).toISOString().replace('.000Z', 'Z');
});
const createdLabel = computed(() => {
  const ts = task.value?.createdAtUtc;
  if (!ts) return `позиция ${task.value?.snapshotPosition ?? '—'}`;
  return `${new Date(ts * 1000).toISOString().replace('.000Z', 'Z')} (поз. ${task.value?.snapshotPosition ?? '—'})`;
});
const totalMoneyLabel = computed(() => {
  if (!task.value?.controlTotalMinor) return '';
  return formatMinorRub(task.value.controlTotalMinor, task.value.currency ?? 'RUB');
});

function abortActive() {
  reqSeq += 1;
  activeAbort?.abort();
  activeAbort = null;
}

function nextSignal(): {seq: number; signal: AbortSignal} {
  abortActive();
  const ctrl = new AbortController();
  activeAbort = ctrl;
  if (rootAbort.signal.aborted) ctrl.abort();
  else rootAbort.signal.addEventListener('abort', () => ctrl.abort(), {once: true});
  return {seq: reqSeq, signal: ctrl.signal};
}

function resetVisibleData(keepDraft: boolean) {
  task.value = null;
  history.value = null;
  downloadedParts.value = {};
  errorText.value = '';
  errorCode.value = '';
  lastConfirmedOp.value = null;
  if (!keepDraft) {
    postTerminationAuthRef.value = '';
    idempotencyKey.value = '';
  }
}

function persistPointer() {
  if (!props.orgId) return;
  writeSavedArchiveTask(props.orgId, {
    exportId: task.value?.exportId ?? '',
    idempotencyKey: idempotencyKey.value,
    postTerminationAuthRef: postTerminationAuthRef.value.trim(),
  });
}

function applyFailure(err: unknown) {
  // Never keep partial unverified downloads visible after an access or service failure.
  downloadedParts.value = {};
  if (err instanceof OrgArchiveHttpError) {
    errorCode.value = err.problem.code;
    errorText.value = err.problem.detail;
    if (err.problem.code === 'aifina.archive.org_mismatch') {
      lastConfirmedOp.value = null;
    } else if (err.problem.lastConfirmedOp) {
      lastConfirmedOp.value = err.problem.lastConfirmedOp;
    }
    if (
      err.problem.status === 401
      || err.problem.status === 403
      || err.problem.code === 'aifina.archive.org_mismatch'
    ) {
      task.value = null;
      history.value = null;
    }
  } else {
    errorCode.value = 'aifina.archive.unavailable';
    errorText.value = 'Служба выгрузки архива временно недоступна.';
  }
  void nextTick(() => (reverifyBtnEl.value ?? triggerBtnEl.value)?.focus());
}

async function restoreSavedTask() {
  clockTick.value += 1;
  if (!props.orgId) return;
  const saved = readSavedArchiveTask(props.orgId);
  if (!saved) return;
  if (saved.postTerminationAuthRef && !postTerminationAuthRef.value) {
    postTerminationAuthRef.value = saved.postTerminationAuthRef;
  }
  if (saved.idempotencyKey && !idempotencyKey.value) {
    idempotencyKey.value = saved.idempotencyKey;
  }
  if (!saved.exportId) return;
  const {seq, signal} = nextSignal();
  busy.value = true;
  errorText.value = '';
  errorCode.value = '';
  try {
    const res = await activeTransport.value.getStatus(props.orgId, saved.exportId, signal);
    if (seq !== reqSeq || signal.aborted) return;
    if (res.orgId !== props.orgId) {
      applyFailure(new OrgArchiveHttpError({
        status: 403,
        code: 'aifina.archive.org_mismatch',
        detail: 'Ответ принадлежит другой организации. Отображение остановлено.',
      }));
      return;
    }
    task.value = res;
    lastConfirmedOp.value = res.lastConfirmedOp;
  } catch (err) {
    if (seq !== reqSeq || signal.aborted) return;
    applyFailure(err);
  } finally {
    if (seq === reqSeq) busy.value = false;
  }
}

async function openArchiveMenu() {
  clockTick.value += 1;
  menuOpen.value = true;
  await restoreSavedTask();
}

function closeArchiveMenu() {
  menuOpen.value = false;
  // Draft (`postTerminationAuthRef` and saved task pointer) is intentionally kept for this org.
  void nextTick(() => triggerBtnEl.value?.focus());
}

async function requestArchive() {
  clockTick.value += 1;
  if (!props.orgId) return;
  const pos = Number.parseInt(snapshotPositionInput.value, 10);
  if (!Number.isFinite(pos) || pos < 0) {
    errorCode.value = 'aifina.validation.invalid_payload';
    errorText.value = 'Укажите корректную позицию снимка.';
    return;
  }
  if (!idempotencyKey.value) {
    idempotencyKey.value = makeArchiveIdempotencyKey(`org-archive-${props.orgId}-${pos}`);
  }
  const {seq, signal} = nextSignal();
  busy.value = true;
  errorText.value = '';
  errorCode.value = '';
  try {
    const res = await activeTransport.value.createExport(
      props.orgId,
      {
        idempotencyKey: idempotencyKey.value,
        snapshotPosition: pos,
        postTerminationAuthRef: postTerminationAuthRef.value.trim() || undefined,
      },
      signal,
    );
    if (seq !== reqSeq || signal.aborted) return;
    if (res.orgId !== props.orgId) {
      applyFailure(new OrgArchiveHttpError({
        status: 403,
        code: 'aifina.archive.org_mismatch',
        detail: 'Ответ принадлежит другой организации.',
      }));
      return;
    }
    task.value = res;
    lastConfirmedOp.value = res.lastConfirmedOp;
    persistPointer();
  } catch (err) {
    if (seq !== reqSeq || signal.aborted) return;
    applyFailure(err);
  } finally {
    if (seq === reqSeq) busy.value = false;
  }
}

async function reverifyStatus() {
  clockTick.value += 1;
  if (!props.orgId) return;
  const targetId = task.value?.exportId || readSavedArchiveTask(props.orgId)?.exportId || '';
  if (!targetId) {
    await requestArchive();
    return;
  }
  const {seq, signal} = nextSignal();
  busy.value = true;
  errorText.value = '';
  errorCode.value = '';
  try {
    const res = await activeTransport.value.getStatus(props.orgId, targetId, signal);
    if (seq !== reqSeq || signal.aborted) return;
    if (res.orgId !== props.orgId) {
      applyFailure(new OrgArchiveHttpError({
        status: 403,
        code: 'aifina.archive.org_mismatch',
        detail: 'Ответ принадлежит другой организации.',
      }));
      return;
    }
    task.value = res;
    lastConfirmedOp.value = res.lastConfirmedOp;
  } catch (err) {
    if (seq !== reqSeq || signal.aborted) return;
    applyFailure(err);
  } finally {
    if (seq === reqSeq) busy.value = false;
  }
}

async function downloadPart(partIndex: number) {
  clockTick.value += 1;
  if (!props.orgId || !task.value) return;
  if (!downloadsAllowed.value) return;
  const exportId = task.value.exportId;
  const {seq, signal} = nextSignal();
  busy.value = true;
  errorText.value = '';
  errorCode.value = '';
  try {
    const part = await activeTransport.value.downloadPart(props.orgId, exportId, partIndex, signal);
    if (seq !== reqSeq || signal.aborted) return;
    downloadedParts.value = {
      ...downloadedParts.value,
      [partIndex]: {sizeBytes: part.bytes.byteLength, verified: true},
    };
  } catch (err) {
    if (seq !== reqSeq || signal.aborted) return;
    applyFailure(err);
  } finally {
    if (seq === reqSeq) busy.value = false;
  }
}

async function closeExportTask() {
  if (!props.orgId || !task.value) return;
  const {seq, signal} = nextSignal();
  busy.value = true;
  try {
    const res = await activeTransport.value.closeExport(props.orgId, task.value.exportId, signal);
    if (seq !== reqSeq || signal.aborted) return;
    task.value = res;
    downloadedParts.value = {};
  } catch (err) {
    if (seq !== reqSeq || signal.aborted) return;
    applyFailure(err);
  } finally {
    if (seq === reqSeq) busy.value = false;
  }
}

async function loadHistory() {
  if (!props.orgId || !task.value) return;
  const {seq, signal} = nextSignal();
  busy.value = true;
  try {
    const res = await activeTransport.value.getHistory(props.orgId, task.value.exportId, signal);
    if (seq !== reqSeq || signal.aborted) return;
    history.value = res;
  } catch (err) {
    if (seq !== reqSeq || signal.aborted) return;
    applyFailure(err);
  } finally {
    if (seq === reqSeq) busy.value = false;
  }
}

watch(
  () => [props.orgId, props.role, props.permissionsVersion],
  () => {
    abortActive();
    busy.value = false;
    resetVisibleData(false);
    const saved = props.orgId ? readSavedArchiveTask(props.orgId) : null;
    if (saved) {
      postTerminationAuthRef.value = saved.postTerminationAuthRef;
      idempotencyKey.value = saved.idempotencyKey;
      if (menuOpen.value && saved.exportId) {
        void restoreSavedTask();
      }
    }
  },
);

watch(postTerminationAuthRef, () => {
  persistPointer();
});

onBeforeUnmount(() => {
  abortActive();
  rootAbort.abort();
});
</script>

<template>
  <section data-af-org-archive>
    <nav aria-label="Данные организации" data-af-org-data-menu>
      <span>Данные организации</span>
      <span aria-hidden="true"> → </span>
      <button
        ref="triggerBtnEl"
        type="button"
        data-af-org-archive-open
        @click="openArchiveMenu"
      >
        Получить архив
      </button>
    </nav>

    <div v-if="menuOpen" data-af-org-archive-panel>
      <header>
        <h3>Полный архив организации</h3>
        <button type="button" data-af-org-archive-collapse @click="closeArchiveMenu">Свернуть</button>
      </header>

      <p data-af-org-archive-vs-osv>
        Выгрузка отчёта (ОСВ) ограничена выбранным периодом и направлением и не является полным архивом организации.
        <button type="button" data-af-org-archive-goto-osv @click="emit('openOsvReport')">
          Перейти к выгрузке ОСВ
        </button>
      </p>

      <p v-if="props.serviceTerminated" role="status" data-af-org-archive-terminated-badge>
        Обслуживание отключено. Требуется отдельное разрешение E60. Выдача архива не активирует продажи и запись.
      </p>

      <p v-if="!hasTransport" role="status" data-af-org-archive-no-transport>
        Сетевая служба архива (/api/v1/org/archive/exports) не подключена.
      </p>

      <div v-if="errorText" role="alert" data-af-org-archive-error :data-af-org-archive-error-code="errorCode">
        <p>{{errorText}}</p>
        <p v-if="lastConfirmedOp" data-af-org-archive-last-op>
          Последняя подтверждённая операция: {{lastConfirmedOp.opId}} (позиция {{lastConfirmedOp.position}}).
        </p>
        <p data-af-org-archive-support>
          <template v-if="props.supportChannel">
            Проверенный канал поддержки: {{props.supportChannel}}. Не передавайте архив через обращение.
          </template>
          <template v-else>
            Поддержка недоступна (канал не настроен); передача архива через обращение запрещена.
          </template>
        </p>
        <button ref="reverifyBtnEl" type="button" data-af-org-archive-reverify :disabled="busy || !hasTransport" @click="reverifyStatus">
          Повторить проверку права
        </button>
        <button type="button" data-af-org-archive-help @click="emit('openHelp')">Помощь</button>
      </div>

      <form @submit.prevent="requestArchive">
        <fieldset :disabled="busy || !hasTransport">
          <label>
            Позиция снимка
            <input v-model="snapshotPositionInput" data-af-org-archive-position type="text" inputmode="numeric">
          </label>
          <label>
            Код разрешения E60 (после отключения)
            <input v-model="postTerminationAuthRef" data-af-org-archive-e60-ref type="text" placeholder="Не требуется при активном тарифе">
          </label>
          <button type="submit" data-af-org-archive-request>Запросить полный архив</button>
        </fieldset>
      </form>

      <section v-if="task" data-af-org-archive-task>
        <h4>Задача выгрузки {{task.exportId}}</h4>
        <dl>
          <dt>Состояние задачи</dt>
          <dd data-af-org-archive-status>{{taskStatusLabel}}</dd>
          <dt>Версия комплекта</dt>
          <dd data-af-org-archive-version>{{task.bundleVersion}}</dd>
          <dt>Дата и позиция</dt>
          <dd data-af-org-archive-date>{{createdLabel}}</dd>
          <dt>Срок получения</dt>
          <dd data-af-org-archive-expiry>{{expiryLabel}}</dd>
          <dt>Объём</dt>
          <dd data-af-org-archive-size>
            {{task.archiveSizeBytes !== undefined ? `${task.archiveSizeBytes} байт · ` : ''}}частей: {{task.partCount}}
            <template v-if="task.documentCount !== undefined"> · документов: {{task.documentCount}}</template>
            <template v-if="task.artifactCount !== undefined"> · оригиналов: {{task.artifactCount}}</template>
          </dd>
          <dt>Полнота</dt>
          <dd data-af-org-archive-completeness>
            {{task.completeness === 'incomplete' ? 'Неполный комплект' : 'Полный комплект'}}
            <template v-if="totalMoneyLabel"> · сумма: {{totalMoneyLabel}}</template>
            <template v-if="task.pendingQueueCount !== undefined"> · очередь: {{task.pendingQueueCount}}</template>
          </dd>
          <dt>Способ получения</dt>
          <dd data-af-org-archive-mode>{{task.retrievalMode ?? 'portable_verified_originals (по частям)'}}</dd>
          <dt>Проверка файла</dt>
          <dd data-af-org-archive-check>{{fileCheckLabel}}</dd>
          <dt>Контрольная сумма описи (BLAKE3)</dt>
          <dd data-af-org-archive-digest>{{task.manifestBlake3Hex}}</dd>
          <dt>Продажи</dt>
          <dd data-af-org-archive-sales>{{task.salesActivated ? 'Активированы' : 'Не активированы'}}</dd>
        </dl>

        <div v-if="downloadsAllowed" data-af-org-archive-parts>
          <button
            v-for="idx in task.partCount"
            :key="idx - 1"
            type="button"
            :data-af-org-archive-part="idx - 1"
            :disabled="busy"
            @click="downloadPart(idx - 1)"
          >
            Получить часть {{idx - 1}}
          </button>
        </div>
        <p v-else role="status" data-af-org-archive-downloads-blocked>
          Загрузка оставшихся частей заблокирована.
        </p>

        <div data-af-org-archive-actions>
          <button type="button" data-af-org-archive-refresh :disabled="busy" @click="reverifyStatus">
            Обновить статус
          </button>
          <button type="button" data-af-org-archive-history-btn :disabled="busy" @click="loadHistory">
            История без содержимого
          </button>
          <button
            v-if="canOwnerAct && !task.closed"
            type="button"
            data-af-org-archive-close-btn
            :disabled="busy"
            @click="closeExportTask"
          >
            Закрыть выдачу
          </button>
        </div>

        <ul v-if="history" data-af-org-archive-history>
          <li v-for="(ev, i) in history.events" :key="i">
            {{ev.action}} · {{ev.outcome}} · {{ev.reasonCode}} · роль {{ev.roleId}}
          </li>
        </ul>
      </section>
    </div>
  </section>
</template>
