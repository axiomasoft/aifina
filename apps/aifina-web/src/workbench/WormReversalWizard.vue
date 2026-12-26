<script setup lang="ts">
import {computed, onBeforeUnmount, ref, watch} from 'vue';
import {request} from '../shell/personaTransport';
import {HttpProblem} from '../transport/http';
import {iso4217MinorDigits, parseMoneyDto, type CurrencyCode, type MinorUnitsStr} from '../transport/apiClient';
import {formatMoneyMinor} from '../money/wireMoney';

export type ReversalMode = 'partial' | 'full';
export type ReversalSourceCheck =
  | { readonly status: 'ok'; readonly currentVersion?: string | number }
  | { readonly status: 'period_closed'; readonly periodLabel?: string; readonly allowedFallbackPeriod?: string }
  | { readonly status: 'forbidden'; readonly requestId?: string; readonly reason?: string }
  | { readonly status: 'stale_version'; readonly currentVersion?: string | number };

const props = withDefaults(defineProps<{
  entryId: string;
  sourceVersion?: string | number | undefined;
  sourceCurrency?: string | undefined;
  originalTotalMinor?: string | undefined;
  originalLineMinor?: string | undefined;
  proposedLineMinor?: string | undefined;
  periodClosed?: boolean | undefined;
  periodLabel?: string | undefined;
  allowedFallbackPeriod?: string | undefined;
  canReverse?: boolean | undefined;
  initialMode?: ReversalMode | undefined;
  partialEmissions?: readonly unknown[] | undefined;
  buildPartialPayload?: ((deltaMinor: string, currency: string) => unknown[] | null) | undefined;
  checkSourceState?: ((entryId: string, expectedVersion?: string | number) => Promise<ReversalSourceCheck>) | undefined;
}>(), {
  sourceCurrency: 'RUB',
  canReverse: true,
  periodClosed: false,
});

const emit = defineEmits<{
  close: [];
  reversed: [];
  refreshSource: [];
  escalate: [reason: 'authority_revoked' | 'period_closed' | 'version_conflict'];
}>();

const CANONICAL_INT_RE = /^(?:0|-?[1-9][0-9]{0,18})$/;

function toMinorBigInt(raw?: string): bigint | null {
  if (!raw || !CANONICAL_INT_RE.test(raw)) return null;
  return BigInt(raw);
}

function formatMinor(minor: bigint, currency: string): string {
  return formatMoneyMinor(parseMoneyDto({
    minor: minor.toString() as MinorUnitsStr,
    currency: currency as CurrencyCode,
  }));
}

function formatMinorInput(minor: bigint, currency: string): string {
  const scale = iso4217MinorDigits(currency as CurrencyCode);
  const neg = minor < 0n;
  const digits = (neg ? -minor : minor).toString();
  if (scale === 0) return `${neg ? '-' : ''}${digits}`;
  const padded = digits.padStart(scale + 1, '0');
  return `${neg ? '-' : ''}${padded.slice(0, -scale)},${padded.slice(-scale)}`;
}

function parseMinorInput(text: string, currency: string): bigint | null {
  const trimmed = text.trim().replace(/\s+/g, '');
  if (!trimmed) return null;
  const scale = iso4217MinorDigits(currency as CurrencyCode);
  const match = /^([0-9]+)(?:[,.]([0-9]+))?$/.exec(trimmed);
  if (!match) return null;
  const whole = match[1]!;
  const frac = match[2] ?? '';
  if (frac.length > scale) return null;
  const paddedFrac = frac.padEnd(scale, '0');
  const combined = `${whole}${paddedFrac}`.replace(/^0+(?=\d)/, '');
  if (!CANONICAL_INT_RE.test(combined)) return null;
  return BigInt(combined);
}

const currency = computed(() => /^[A-Z]{3}$/.test(props.sourceCurrency) ? props.sourceCurrency : 'RUB');
const totalBefore = computed(() => toMinorBigInt(props.originalTotalMinor));
const lineBefore = computed(() => toMinorBigInt(props.originalLineMinor));
const hasComparison = computed(() => totalBefore.value !== null || lineBefore.value !== null);

const mode = ref<ReversalMode>(
  props.initialMode ?? (props.originalLineMinor !== undefined || props.proposedLineMinor !== undefined ? 'partial' : 'full'),
);
const reason = ref('');
const date = ref('');
const proposedAmountText = ref(
  props.proposedLineMinor !== undefined && toMinorBigInt(props.proposedLineMinor) !== null
    ? formatMinorInput(toMinorBigInt(props.proposedLineMinor)!, currency.value)
    : (props.originalLineMinor !== undefined && toMinorBigInt(props.originalLineMinor) !== null
      ? formatMinorInput(toMinorBigInt(props.originalLineMinor)!, currency.value)
      : ''),
);

const busy = ref(false);
const review = ref(false);
const error = ref('');
const errorKind = ref<'none' | 'validation' | 'forbidden' | 'period_closed' | 'stale_version' | 'uncertain'>('none');
const supportRequestId = ref('');
const fallbackPeriodHint = ref(props.allowedFallbackPeriod ?? '');
const staleCurrentVersion = ref<string | number | undefined>(undefined);
const attemptState = ref<'idle' | 'uncertain' | 'committed'>('idle');
const controller = new AbortController();
onBeforeUnmount(() => controller.abort());

let idempotencyKey = '';

watch(
  () => [props.proposedLineMinor, props.originalLineMinor, props.sourceCurrency] as const,
  ([nextProposed, nextOrig]) => {
    const parsed = toMinorBigInt(nextProposed ?? nextOrig);
    if (parsed !== null && !review.value && attemptState.value !== 'uncertain') {
      proposedAmountText.value = formatMinorInput(parsed, currency.value);
    }
  },
);

const parsedLineAfter = computed<bigint | null>(() => {
  if (mode.value === 'full') return 0n;
  if (lineBefore.value === null) return null;
  if (!proposedAmountText.value.trim()) {
    return toMinorBigInt(props.proposedLineMinor);
  }
  return parseMinorInput(proposedAmountText.value, currency.value);
});

const deltaMinor = computed<bigint | null>(() => {
  if (mode.value === 'full') {
    return totalBefore.value !== null ? -totalBefore.value : (lineBefore.value !== null ? -lineBefore.value : null);
  }
  if (lineBefore.value === null || parsedLineAfter.value === null) return null;
  return parsedLineAfter.value - lineBefore.value;
});

const totalAfter = computed<bigint | null>(() => {
  if (totalBefore.value === null) return null;
  if (mode.value === 'full') return 0n;
  if (deltaMinor.value === null) return null;
  return totalBefore.value + deltaMinor.value;
});

const amountError = computed(() => {
  if (mode.value !== 'partial' || lineBefore.value === null) return '';
  const after = parsedLineAfter.value;
  if (after === null) return 'Укажите корректную сумму исправления.';
  if (after < 0n) return 'Сумма не может быть отрицательной.';
  if (deltaMinor.value === 0n) return 'Новая сумма совпадает с исходной — укажите изменение для частичного исправления.';
  return '';
});

const effectiveForbidden = computed(() => !props.canReverse || errorKind.value === 'forbidden');
const effectivePeriodClosed = computed(() => props.periodClosed || errorKind.value === 'period_closed');

function setError(kind: typeof errorKind.value, message: string, requestId = '') {
  errorKind.value = kind;
  error.value = message;
  supportRequestId.value = requestId;
}

function clearError() {
  if (attemptState.value !== 'uncertain') {
    errorKind.value = 'none';
    error.value = '';
    supportRequestId.value = '';
  }
}

function selectMode(next: ReversalMode) {
  if (review.value || busy.value || attemptState.value === 'uncertain') return;
  mode.value = next;
  clearError();
}

function resetForRecompare() {
  review.value = false;
  attemptState.value = 'idle';
  idempotencyKey = '';
  staleCurrentVersion.value = undefined;
  clearError();
  emit('refreshSource');
}

function cancel() {
  emit('close');
}

async function runPreCheck(): Promise<boolean> {
  if (!props.canReverse) {
    setError('forbidden', 'Полномочия на исправление отозваны. Передайте решение руководителю.');
    return false;
  }
  if (props.periodClosed) {
    fallbackPeriodHint.value = props.allowedFallbackPeriod ?? '';
    setError(
      'period_closed',
      props.periodLabel
        ? `Период ${props.periodLabel} закрыт для исправления.`
        : 'Период закрыт для исправления.',
    );
    return false;
  }
  if (props.checkSourceState) {
    const check = await props.checkSourceState(props.entryId, props.sourceVersion);
    if (check.status === 'forbidden') {
      setError(
        'forbidden',
        check.reason ?? 'Полномочия на исправление отозваны.',
        check.requestId ?? '',
      );
      return false;
    }
    if (check.status === 'period_closed') {
      fallbackPeriodHint.value = check.allowedFallbackPeriod ?? props.allowedFallbackPeriod ?? '';
      setError(
        'period_closed',
        check.periodLabel
          ? `Период ${check.periodLabel} закрыт для исправления.`
          : 'Период закрыт для исправления.',
      );
      return false;
    }
    if (check.status === 'stale_version') {
      staleCurrentVersion.value = check.currentVersion;
      setError(
        'stale_version',
        'Версия исходной группы изменилась. Сравните актуальные данные заново.',
      );
      return false;
    }
  }
  return true;
}

function classifySubmitError(err: unknown) {
  if (err instanceof HttpProblem) {
    if (err.status === 403 || err.status === 401) {
      attemptState.value = 'idle';
      review.value = false;
      idempotencyKey = '';
      setError('forbidden', 'Полномочия на исправление отозваны.', err.requestId);
      return;
    }
    if (err.status === 409) {
      attemptState.value = 'idle';
      review.value = false;
      idempotencyKey = '';
      const code = err.code.toLowerCase();
      if (code.includes('period')) {
        fallbackPeriodHint.value = props.allowedFallbackPeriod ?? '';
        setError('period_closed', 'Период закрыт для исправления.', err.requestId);
      } else {
        setError(
          'stale_version',
          'Обнаружена более новая версия или конкурирующее сторно. Сравните заново.',
          err.requestId,
        );
      }
      return;
    }
    if (err.status === 422 || err.status === 400) {
      attemptState.value = 'idle';
      idempotencyKey = '';
      const code = err.code.toLowerCase();
      if (code.includes('period')) {
        fallbackPeriodHint.value = props.allowedFallbackPeriod ?? '';
        setError('period_closed', 'Указанный период закрыт. Выберите разрешённый период или передайте решение.', err.requestId);
      } else {
        setError('validation', 'Проверьте дату, причину и параметры исправления.', err.requestId);
      }
      return;
    }
    // 5xx or retryable transport error leaves outcome uncertain: keep the SAME idempotency key.
    attemptState.value = 'uncertain';
    setError(
      'uncertain',
      'Исход сторно не подтверждён. Не создавайте новое сторно — повторите проверку с тем же ключом.',
      err.requestId,
    );
    return;
  }
  attemptState.value = 'uncertain';
  setError(
    'uncertain',
    'Исход сторно не подтверждён из-за сбоя связи. Повторите запрос с тем же ключом.',
  );
}

async function submit() {
  if (busy.value) return;
  if (!reason.value.trim()) {
    setError('validation', 'Укажите причину исправления.');
    return;
  }
  if (amountError.value) {
    setError('validation', amountError.value);
    return;
  }

  // First step: validate freshness, period and authority before showing confirmation.
  if (!review.value) {
    busy.value = true;
    clearError();
    try {
      const ok = await runPreCheck();
      if (!ok) return;
      idempotencyKey = crypto.randomUUID();
      review.value = true;
    } catch (err) {
      classifySubmitError(err);
    } finally {
      busy.value = false;
    }
    return;
  }

  // Second step: re-check preconditions unless retrying an uncertain attempt with the same key.
  busy.value = true;
  if (attemptState.value !== 'uncertain') {
    clearError();
    try {
      const ok = await runPreCheck();
      if (!ok) {
        review.value = false;
        busy.value = false;
        return;
      }
    } catch (err) {
      classifySubmitError(err);
      busy.value = false;
      return;
    }
  }

  if (!idempotencyKey) {
    idempotencyKey = crypto.randomUUID();
  }
  const baseBody: Record<string, unknown> = {
    occurredOn: date.value,
    reason: reason.value.trim(),
  };
  if (mode.value === 'partial') {
    const resolvedDelta = deltaMinor.value !== null ? deltaMinor.value.toString() : '0';
    const partial = props.buildPartialPayload
      ? props.buildPartialPayload(resolvedDelta, currency.value)
      : (props.partialEmissions ? [...props.partialEmissions] : null);
    if (!partial || partial.length === 0) {
      setError(
        'validation',
        'Для частичного исправления требуется подготовленный состав строк (partial[]). Отправка полного сторно заблокирована — передайте расчёт или выберите «Полное сторно».',
      );
      busy.value = false;
      return;
    }
    baseBody['mode'] = 'red_negative';
    baseBody['partial'] = partial;
  }
  try {
    // Strictly match ReverseCommand (deny_unknown_fields on backend).
    await request(
      'ledger/entries/' + encodeURIComponent(props.entryId) + '/red-storno',
      baseBody,
      idempotencyKey,
      controller.signal,
    );
    attemptState.value = 'committed';
    emit('reversed');
  } catch (err) {
    classifySubmitError(err);
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <form @submit.prevent="submit" data-af-reversal-wizard>
    <h2>Исправить документ</h2>
    <p>Было · запись {{entryId}}<template v-if="sourceVersion !== undefined"> · версия {{sourceVersion}}</template></p>
    <div v-if="hasComparison" class="af-reversal-mode" role="group" aria-label="Режим исправления">
      <button
        type="button"
        :aria-pressed="mode === 'partial'"
        data-af-reversal-mode="partial"
        :disabled="review || busy || attemptState === 'uncertain'"
        @click="selectMode('partial')"
      >
        Частичное исправление
      </button>
      <button
        type="button"
        :aria-pressed="mode === 'full'"
        data-af-reversal-mode="full"
        :disabled="review || busy || attemptState === 'uncertain'"
        @click="selectMode('full')"
      >
        Полное сторно
      </button>
    </div>
    <section v-if="hasComparison" class="af-reversal-diff" data-af-reversal-diff>
      <p v-if="mode === 'partial' && lineBefore !== null && parsedLineAfter !== null">
        Позиция: {{formatMinor(lineBefore, currency)}} → {{formatMinor(parsedLineAfter, currency)}}
      </p>
      <p v-if="totalBefore !== null && totalAfter !== null">
        Итого: {{formatMinor(totalBefore, currency)}} → {{formatMinor(totalAfter, currency)}}
      </p>
      <p v-if="deltaMinor !== null" data-af-reversal-delta>
        <template v-if="mode === 'full'">
          Объём полного сторно: {{formatMinor(totalBefore ?? lineBefore ?? 0n, currency)}} ({{formatMinor(deltaMinor, currency)}})
        </template>
        <template v-else>
          Разница: {{formatMinor(deltaMinor, currency)}}
        </template>
      </p>
    </section>
    <fieldset :disabled="busy">
      <label>Дата исправления<input v-model="date" type="date" required :readonly="review || attemptState === 'uncertain'"></label>
      <label>Причина<input v-model.trim="reason" required :readonly="review || attemptState === 'uncertain'"></label>
      <label v-if="hasComparison && mode === 'partial' && lineBefore !== null">
        Новая сумма позиции ({{currency}})
        <input
          v-model.trim="proposedAmountText"
          type="text"
          inputmode="decimal"
          data-af-reversal-amount
          :readonly="review || attemptState === 'uncertain'"
        >
      </label>
      <p v-if="review">
        Станет · отдельная сторнирующая запись от {{date}}. Оригинал сохранится.
      </p>
      <p v-if="error" role="alert" :data-af-reversal-error="errorKind">
        {{error}}<template v-if="supportRequestId"> · Код обращения: {{supportRequestId}}</template>
      </p>
      <p v-if="effectivePeriodClosed && fallbackPeriodHint" data-af-reversal-fallback-period>
        Разрешённый открытый период: {{fallbackPeriodHint}}
      </p>
      <div class="af-reversal-actions">
        <button
          v-if="!effectiveForbidden && !effectivePeriodClosed && errorKind !== 'stale_version'"
          type="submit"
          data-af-reversal-submit
          :disabled="!reason || Boolean(amountError)"
        >
          {{attemptState === 'uncertain' ? 'Повторить с тем же ключом' : (review ? 'Подтвердить сторно' : 'Проверить')}}
        </button>
        <button
          v-if="errorKind === 'stale_version'"
          type="button"
          data-af-reversal-recompare
          @click="resetForRecompare"
        >
          Сравнить заново
        </button>
        <button
          v-if="effectiveForbidden"
          type="button"
          data-af-reversal-escalate="authority_revoked"
          @click="emit('escalate', 'authority_revoked')"
        >
          Передать решение
        </button>
        <button
          v-if="effectivePeriodClosed"
          type="button"
          data-af-reversal-escalate="period_closed"
          @click="emit('escalate', 'period_closed')"
        >
          Передать решение по периоду
        </button>
        <button type="button" data-af-reversal-cancel @click="cancel">Отмена</button>
      </div>
    </fieldset>
  </form>
</template>
