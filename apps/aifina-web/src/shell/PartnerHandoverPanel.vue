<script setup lang="ts">
import {computed, nextTick, onBeforeUnmount, ref, shallowRef, watch} from 'vue';
import {
  HANDOVER_INTENT,
  PartnerHandoverHttpError,
  effectiveStatusLabelRu,
  formatUtcSecs,
  httpPartnerHandoverTransport,
  makeHandoverIdempotencyKey,
  readSavedHandoverAttempt,
  stepLabelRu,
  writeSavedHandoverAttempt,
  type HandoverProblem,
  type HandoverStatusResponse,
  type PartnerHandoverTransport,
  type SavedHandoverAttempt,
} from './partnerHandoverTypes';

const props = withDefaults(defineProps<{
  orgId?: string | undefined;
  orgTitle?: string | undefined;
  role?: string | undefined;
  supportChannel?: string | undefined;
  transport?: PartnerHandoverTransport | undefined;
}>(), {
  orgId: '',
  orgTitle: '',
  role: '',
  supportChannel: '',
  transport: undefined,
});

const emit = defineEmits<{
  openArchive: [];
  openHelp: [];
}>();

const panelOpen = ref(false);
const busy = ref(false);
const ownerConfirmed = ref(false);
const statusData = shallowRef<HandoverStatusResponse | null>(null);
const problem = shallowRef<HandoverProblem | null>(null);
const savedAttempt = shallowRef<SavedHandoverAttempt | null>(null);
const triggerBtnEl = ref<HTMLButtonElement | null>(null);
const refreshBtnEl = ref<HTMLButtonElement | null>(null);

const rootAbort = new AbortController();
let activeAbort: AbortController | null = null;
let reqSeq = 0;

const activeTransport = computed<PartnerHandoverTransport>(
  () => props.transport ?? httpPartnerHandoverTransport,
);
const canOwnerRole = computed(
  () =>
    props.role === 'owner'
    || props.role === 'builtin.owner'
    || props.role === 'OWNER'
    || props.role === 'CEO'
    || props.role === 'OWNER_CEO',
);
const effectiveSupportChannel = computed(
  () => statusData.value?.supportChannel ?? problem.value?.supportChannel ?? (props.supportChannel || undefined),
);
const noSlaService = computed(
  () => !effectiveSupportChannel.value
    || statusData.value?.serviceNotice === 'support_unavailable_no_sla'
    || problem.value?.serviceNotice === 'support_unavailable_no_sla',
);
const criticalUnavailable = computed(() => {
  const unavailable = statusData.value?.unavailableSteps ?? [];
  return unavailable.some(
    (u) =>
      u.step === 'handover_repository'
      || u.step === 'axlic_issuer'
      || u.step === 'entitlement_snapshot'
      || u.step === 'handover_paused',
  );
});
const canSubmitHandover = computed(() =>
  Boolean(
    canOwnerRole.value
    && !busy.value
    && statusData.value?.activeEngagement
    && !criticalUnavailable.value
    && problem.value?.status !== 503
    && problem.value?.status !== 403
    && problem.value?.code !== 'aifina.partner.handover_binding_stale'
    && ownerConfirmed.value
    && savedAttempt.value?.phase !== 'dispatching'
    && savedAttempt.value?.phase !== 'unknown_outcome',
  ),
);
const lastConfirmedSummary = computed(() =>
  statusData.value?.lastConfirmedOperation
  ?? statusData.value?.lastConfirmedStep
  ?? problem.value?.lastConfirmedStep
  ?? '',
);

function abortActive() {
  reqSeq += 1;
  activeAbort?.abort();
  activeAbort = null;
}

function resetScopeState() {
  abortActive();
  busy.value = false;
  ownerConfirmed.value = false;
  statusData.value = null;
  problem.value = null;
  savedAttempt.value = props.orgId ? readSavedHandoverAttempt(props.orgId) : null;
}

function beginCall(): {seq: number; signal: AbortSignal} {
  abortActive();
  const ac = new AbortController();
  activeAbort = ac;
  const onRoot = () => ac.abort();
  rootAbort.signal.addEventListener('abort', onRoot, {once: true});
  return {seq: reqSeq, signal: ac.signal};
}

async function fetchStatus(overrideQuery?: {idempotencyKey?: string; handoverId?: string}) {
  if (!props.orgId) return;
  const {seq, signal} = beginCall();
  busy.value = true;
  problem.value = null;
  const attempt = overrideQuery ?? (
    savedAttempt.value && savedAttempt.value.phase !== 'rejected'
      ? {
          idempotencyKey: savedAttempt.value.idempotencyKey || undefined,
          handoverId: savedAttempt.value.handoverId || undefined,
        }
      : {}
  );
  try {
    const res = await activeTransport.value.getStatus(props.orgId, attempt, signal);
    if (seq !== reqSeq) return;
    if (res.orgId !== props.orgId) {
      problem.value = {
        status: 409,
        code: 'aifina.partner.org_mismatch',
        detail: 'Ответ относится к другой организации и скрыт.',
        serviceNotice: 'support_unavailable_no_sla',
      };
      statusData.value = null;
      return;
    }
    statusData.value = res;
    if (savedAttempt.value?.phase === 'rejected') {
      savedAttempt.value = null;
      writeSavedHandoverAttempt(props.orgId, null);
    } else if (
      res.handover
      && savedAttempt.value
      && res.handover.idempotencyKey === savedAttempt.value.idempotencyKey
    ) {
      const next: SavedHandoverAttempt = {
        ...savedAttempt.value,
        handoverId: res.handover.handoverId,
        phase: 'confirmed',
      };
      savedAttempt.value = next;
      writeSavedHandoverAttempt(props.orgId, next);
    }
  } catch (err) {
    if (signal.aborted || seq !== reqSeq) return;
    if (err instanceof PartnerHandoverHttpError) {
      problem.value = err.problem;
      if (err.problem.status === 403 || err.problem.status === 404) {
        statusData.value = null;
        ownerConfirmed.value = false;
      }
    } else {
      problem.value = {
        status: 503,
        code: 'aifina.partner.network_unavailable',
        detail: 'Нет ответа от сервера при чтении хода передачи. Повторное подтверждение заблокировано.',
        lastConfirmedStep: lastConfirmedSummary.value || undefined,
        serviceNotice: 'support_unavailable_no_sla',
      };
    }
  } finally {
    if (seq === reqSeq) busy.value = false;
  }
}

async function openPanel() {
  panelOpen.value = true;
  savedAttempt.value = props.orgId ? readSavedHandoverAttempt(props.orgId) : null;
  await fetchStatus();
}

function closePanel() {
  abortActive();
  busy.value = false;
  panelOpen.value = false;
  void nextTick(() => {
    triggerBtnEl.value?.focus();
  });
}

async function submitHandover() {
  const binding = statusData.value?.activeEngagement;
  if (!props.orgId || !binding || !canOwnerRole.value || !ownerConfirmed.value) {
    if (!canOwnerRole.value) {
      problem.value = {
        status: 403,
        code: 'axioma.auth.permission_denied',
        detail: 'Подтвердить прекращение обслуживания может только проверенный владелец организации.',
        serviceNotice: noSlaService.value ? 'support_unavailable_no_sla' : 'support_channel_available',
      };
    }
    return;
  }
  const idempotencyKey = makeHandoverIdempotencyKey('handover');
  const attempt: SavedHandoverAttempt = {
    idempotencyKey,
    handoverId: '',
    expectedPartnerFirmId: binding.partnerFirmId,
    expectedGrantId: binding.grantId,
    expectedEngagementEpoch: binding.engagementEpoch,
    phase: 'dispatching',
  };
  // Persist BEFORE dispatching so closing the tab/client allows exact I43a recovery on return.
  savedAttempt.value = attempt;
  writeSavedHandoverAttempt(props.orgId, attempt);

  const {seq, signal} = beginCall();
  busy.value = true;
  problem.value = null;
  try {
    const res = await activeTransport.value.executeHandover(
      props.orgId,
      {
        idempotencyKey,
        confirmedByOwner: true,
        intent: HANDOVER_INTENT,
        expectedPartnerFirmId: binding.partnerFirmId,
        expectedGrantId: binding.grantId,
        expectedEngagementEpoch: binding.engagementEpoch,
      },
      signal,
    );
    if (seq !== reqSeq) return;
    const confirmed: SavedHandoverAttempt = {
      ...attempt,
      handoverId: res.handoverId,
      phase: 'confirmed',
    };
    savedAttempt.value = confirmed;
    writeSavedHandoverAttempt(props.orgId, confirmed);
    ownerConfirmed.value = false;
    await fetchStatus({idempotencyKey, handoverId: res.handoverId});
  } catch (err) {
    if (signal.aborted || seq !== reqSeq) return;
    ownerConfirmed.value = false;
    if (err instanceof PartnerHandoverHttpError) {
      problem.value = err.problem;
      const definitivelyNotDispatched =
        err.problem.phase !== 'after_dispatch'
        && err.problem.commandDispatched !== true
        && (
          err.problem.phase === 'before_dispatch'
          || err.problem.status === 403
          || err.problem.status === 409
        );
      if (definitivelyNotDispatched) {
        // Clear rejected pre-dispatch attempt so refreshBtnEl / reopening fetches live state
        // instead of deadlocking on GET /handover/status?idempotencyKey=<rejected> (404).
        savedAttempt.value = null;
        writeSavedHandoverAttempt(props.orgId, null);
      } else {
        const next: SavedHandoverAttempt = {
          ...attempt,
          phase: 'unknown_outcome',
        };
        savedAttempt.value = next;
        writeSavedHandoverAttempt(props.orgId, next);
      }
      if (definitivelyNotDispatched && err.problem.code === 'aifina.partner.handover_binding_stale') {
        void nextTick(() => refreshBtnEl.value?.focus());
      }
    } else {
      const unknown: SavedHandoverAttempt = {
        ...attempt,
        phase: 'unknown_outcome',
      };
      savedAttempt.value = unknown;
      writeSavedHandoverAttempt(props.orgId, unknown);
      problem.value = {
        status: 503,
        code: 'aifina.partner.unknown_outcome',
        detail: 'Ответ потерян после отправки запроса. Не подтверждайте заново — проверьте состояние операции.',
        idempotencyKey,
        serviceNotice: 'support_unavailable_no_sla',
      };
    }
  } finally {
    if (seq === reqSeq) busy.value = false;
  }
}

watch(
  () => `${props.orgId}:${props.role}`,
  () => {
    resetScopeState();
    if (panelOpen.value) void fetchStatus();
  },
  {immediate: true},
);

onBeforeUnmount(() => {
  abortActive();
  rootAbort.abort();
});
</script>

<template>
  <section class="af-partner-handover" data-af-partner-handover>
    <div class="af-partner-handover-entry">
      <button
        ref="triggerBtnEl"
        type="button"
        data-af-partner-handover-open
        @click="openPanel"
      >
        Обслуживающая фирма
      </button>
      <span v-if="savedAttempt && savedAttempt.phase !== 'rejected'" data-af-partner-handover-saved-badge>
        Есть сохранённая операция: {{ savedAttempt.handoverId || savedAttempt.idempotencyKey }}
      </span>
    </div>

    <div
      v-if="panelOpen"
      class="af-partner-handover-panel"
      role="region"
      aria-label="Обслуживающая фирма и передача доступа"
      data-af-partner-handover-panel
    >
      <header class="af-partner-handover-head">
        <h3>Организация → Обслуживающая фирма</h3>
        <button type="button" data-af-partner-handover-close @click="closePanel">Закрыть</button>
      </header>

      <div v-if="problem" role="alert" class="af-partner-handover-error" data-af-partner-handover-error>
        <p data-af-partner-handover-error-detail>{{ problem.detail }}</p>
        <p v-if="lastConfirmedSummary" data-af-partner-handover-last-op>
          Последняя подтверждённая операция: {{ lastConfirmedSummary }}
        </p>
        <p v-if="problem.code === 'aifina.partner.handover_binding_stale'" data-af-partner-handover-stale>
          Фирма или версия делегирования изменились. Выполните новый просмотр перед подтверждением.
        </p>
        <p data-af-partner-handover-support>
          <template v-if="effectiveSupportChannel">
            Поддержка: {{ effectiveSupportChannel }}
          </template>
          <template v-else>
            Обработчик поддержки не назначен — срок восстановления не обещан.
          </template>
        </p>
      </div>

      <div v-if="!canOwnerRole" role="status" data-af-partner-handover-role-denied>
        Начать передачу и подтвердить прекращение может только владелец организации (после серверной проверки ЕИО).
      </div>

      <div
        v-if="savedAttempt && savedAttempt.phase === 'unknown_outcome'"
        role="status"
        data-af-partner-handover-unknown
      >
        Исход операции {{ savedAttempt.idempotencyKey }} неизвестен. Повторное подтверждение отключено — запросите фактическое состояние.
      </div>

      <div class="af-partner-handover-actions-bar">
        <button
          ref="refreshBtnEl"
          type="button"
          :disabled="busy"
          data-af-partner-handover-refresh
          @click="fetchStatus()"
        >
          Проверить состояние передачи
        </button>
        <button type="button" data-af-partner-handover-help @click="emit('openHelp')">
          Справка и поддержка
        </button>
      </div>

      <template v-if="statusData">
        <div
          v-if="statusData.unavailableSteps.length > 0"
          role="status"
          data-af-partner-handover-unavailable
        >
          <strong>Недоступные шаги:</strong>
          <ul>
            <li v-for="item in statusData.unavailableSteps" :key="item.step">
              {{ item.step }}: {{ item.detail }}
            </li>
          </ul>
          <p v-if="noSlaService" data-af-partner-handover-no-sla>
            Запасной канал обслуживания не назначен — срок не обещан.
          </p>
          <p v-else data-af-partner-handover-support-channel>
            Канал поддержки: {{ effectiveSupportChannel }}
          </p>
        </div>

        <section
          v-if="statusData.activeEngagement"
          data-af-partner-handover-active
        >
          <h4>Текущий представитель</h4>
          <dl>
            <dt>Фирма</dt>
            <dd>{{ statusData.activeEngagement.partnerTitle ?? statusData.activeEngagement.partnerFirmId }}</dd>
            <dt>Область / назначение</dt>
            <dd>{{ statusData.activeEngagement.scopeSummary ?? statusData.activeEngagement.grantId }} (версия {{ statusData.activeEngagement.engagementEpoch }})</dd>
            <dt>Плательщик</dt>
            <dd>{{ statusData.activeEngagement.payerLabel ?? 'Не указан (отдельно от владельца данных)' }}</dd>
          </dl>
          <p data-af-partner-handover-consequences>
            Последствия: доступ текущей фирмы будет прекращён, версия делегирования повышена, автономные поручения отозваны, создана задача на отзыв доверенности. Долги, архив и перенос узла этим подтверждением не меняются.
          </p>
          <div v-if="canOwnerRole && !criticalUnavailable && problem?.status !== 503" data-af-partner-handover-confirm-box>
            <label>
              <input
                v-model="ownerConfirmed"
                type="checkbox"
                data-af-partner-handover-confirm-check
              />
              Я лично подтверждаю прекращение обслуживания указанной фирмой (сервер проверит владельца и ЕИО).
            </label>
            <button
              type="button"
              :disabled="!canSubmitHandover"
              data-af-partner-handover-submit
              @click="submitHandover"
            >
              Начать передачу
            </button>
          </div>
          <p v-else-if="criticalUnavailable" data-af-partner-handover-command-hidden>
            Команда новой передачи скрыта до восстановления недоступной службы. Чтение состояния собственной операции сохранено.
          </p>
        </section>

        <section v-if="statusData.handover" data-af-partner-handover-progress>
          <h4>Ход передачи {{ statusData.handover.handoverId }}</h4>
          <p v-if="statusData.handover.isHistoricalOnly" role="status" data-af-partner-handover-historical>
            Показана историческая запись для фирмы {{ statusData.handover.partnerFirmId }} — она не подтверждает новую передачу.
          </p>
          <p v-if="statusData.handover.legacyStatusNote" role="status" data-af-partner-handover-legacy-pending>
            Старая отметка «COMPLETED» не закрывает внешние шаги: ожидаются подтверждения исполнителей.
          </p>
          <p v-if="lastConfirmedSummary" data-af-partner-handover-progress-last-op>
            Последняя подтверждённая операция: {{ lastConfirmedSummary }}
          </p>
          <ul data-af-partner-handover-steps>
            <li
              v-for="step in statusData.steps"
              :key="step.stepName"
              :data-af-handover-step="step.stepName"
            >
              <strong>{{ stepLabelRu(step.stepName) }}</strong>:
              {{ effectiveStatusLabelRu(step.effectiveStatus) }}
              <span v-if="step.detail"> — {{ step.detail }}</span>
            </li>
          </ul>
        </section>

        <section v-if="statusData.mchdRevocation" data-af-partner-handover-mchd>
          <h4>Отзыв доверенности (МЧД)</h4>
          <p>
            Задача {{ statusData.mchdRevocation.taskId }}:
            {{ statusData.mchdRevocation.externalConfirmed ? 'подтверждён внешней квитанцией' : 'ожидает внешнего подтверждения' }}.
          </p>
        </section>

        <section v-if="statusData.licenseBasis" data-af-partner-handover-license>
          <h4>Прямой доступ и срок</h4>
          <p>Статус основания: {{ effectiveStatusLabelRu(statusData.licenseBasis.graceBasisStatus) }}</p>
          <p v-if="statusData.licenseBasis.directAxlicId">Документ: {{ statusData.licenseBasis.directAxlicId }}</p>
          <p>Льгота до: {{ formatUtcSecs(statusData.licenseBasis.graceUntilSecs) }}</p>
          <p>Оплаченный период до: {{ formatUtcSecs(statusData.licenseBasis.paidThroughSecs) }}</p>
          <p v-if="statusData.licenseBasis.grantGraceMismatch" role="alert" data-af-partner-handover-term-mismatch>
            Расхождение границы срока между передачей и записью назначения — требуется проверка.
          </p>
        </section>

        <section v-if="statusData.archiveAccessSeparate" data-af-partner-handover-archive>
          <h4>Архив организации</h4>
          <p>
            Выгрузка архива ({{ statusData.archivePath }}) является отдельным правом и не возобновляет запись или продажи.
          </p>
          <button type="button" data-af-partner-handover-open-archive @click="emit('openArchive')">
            Открыть «Данные организации → Получить архив»
          </button>
        </section>
      </template>
    </div>
  </section>
</template>
