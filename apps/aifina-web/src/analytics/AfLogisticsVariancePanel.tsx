import { defineComponent, ref, watch, type PropType } from 'vue';
import { formatMoneyDto } from '../transport/apiClient';
import {
  formatVarianceMoney,
  type LogisticsComparisonResult,
  type LogisticsPeriodSnapshot,
  type LogisticsVarianceAlert,
} from './logisticsVariance';

export type LogisticsPanelState =
  | { readonly kind: 'idle' }
  | { readonly kind: 'loading' }
  | {
      readonly kind: 'error';
      readonly message: string;
      readonly supportRef?: string;
      readonly retryable: boolean;
    }
  | {
      readonly kind: 'ready';
      readonly alert: LogisticsVarianceAlert;
      readonly comparison: LogisticsComparisonResult;
    };

export interface LogisticsPeriodSelection {
  readonly baseStart: string;
  readonly baseEnd: string;
  readonly currentStart: string;
  readonly currentEnd: string;
}

export const AfLogisticsVariancePanel = defineComponent({
  name: 'AfLogisticsVariancePanel',
  props: {
    state: {
      type: Object as PropType<LogisticsPanelState>,
      required: true,
    },
    period: {
      type: String,
      default: '',
    },
    onRetry: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
    onApplyPeriods: {
      type: Function as PropType<(selection: LogisticsPeriodSelection) => void>,
      default: undefined,
    },
    onBack: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
  },
  setup(props) {
    const baseStart = ref('');
    const baseEnd = ref('');
    const currentStart = ref('');
    const currentEnd = ref('');

    watch(
      () => props.state,
      s => {
        if (s.kind === 'ready') {
          baseStart.value = s.alert.basePeriod.startDay;
          baseEnd.value = s.alert.basePeriod.endDay;
          currentStart.value = s.alert.currentPeriod.startDay;
          currentEnd.value = s.alert.currentPeriod.endDay;
        }
      },
      { immediate: true },
    );

    const submitPeriods = (e: Event) => {
      e.preventDefault();
      props.onApplyPeriods?.({
        baseStart: baseStart.value,
        baseEnd: baseEnd.value,
        currentStart: currentStart.value,
        currentEnd: currentEnd.value,
      });
    };

    const renderRows = (
      kind: 'base' | 'current',
      period: LogisticsPeriodSnapshot,
      reconciled: boolean,
      diffText: string,
    ) => (
      <section class="af-logistics-period" data-af-logistics-period={kind}>
        <h4>
          {period.label} ({period.startDay} — {period.endDay})
        </h4>
        <p data-af-logistics-expense={kind}>
          Расходы: <strong>{formatMoneyDto(period.expense)}</strong>
        </p>
        <p data-af-logistics-revenue={kind}>
          Выручка:{' '}
          <strong>
            {period.revenue ? formatMoneyDto(period.revenue) : 'не передана (знаменатель отсутствует)'}
          </strong>
        </p>
        {!reconciled && (
          <p role="alert" data-af-logistics-reconcile-mismatch={kind}>
            Сумма исходных строк не совпадает с итогом периода (расхождение {diffText}).
          </p>
        )}
        {period.rows.length > 0 ? (
          <ul data-af-logistics-rows={kind}>
            {period.rows.map(row => (
              <li key={row.id} data-af-logistics-row={row.id}>
                <span>{row.counterparty}</span> · <span>{row.day}</span> · <span>{row.id}</span> ·{' '}
                <strong>{formatMoneyDto(row.amount)}</strong>
              </li>
            ))}
          </ul>
        ) : (
          <p role="status" data-af-logistics-rows-empty={kind}>
            Исходные строки за период не получены.
          </p>
        )}
      </section>
    );

    return () => {
      const s = props.state;
      if (s.kind === 'idle') return null;

      const backBtn = props.onBack ? (
        <button type="button" data-af-logistics-back onClick={() => props.onBack?.()}>
          Назад к сообщению
        </button>
      ) : null;

      if (s.kind === 'loading') {
        return (
          <section class="af-logistics-panel" data-af-logistics-state="loading" role="status">
            <p>Загружаем сопоставимые недели и исходные строки по логистике…</p>
            {backBtn}
          </section>
        );
      }

      if (s.kind === 'error') {
        return (
          <section class="af-logistics-panel" data-af-logistics-state="error" role="alert">
            <p>{s.message}</p>
            {s.supportRef && <p data-af-logistics-support-ref>Код обращения: {s.supportRef}</p>}
            {props.period && <p data-af-logistics-period-preserved>Период сохранён: {props.period}</p>}
            <div class="af-logistics-actions">
              {s.retryable && props.onRetry && (
                <button type="button" data-af-logistics-retry onClick={() => props.onRetry?.()}>
                  Повторить
                </button>
              )}
              {backBtn}
            </div>
          </section>
        );
      }

      const { alert, comparison } = s;
      const periodPicker = (
        <form class="af-logistics-period-picker" data-af-logistics-period-picker onSubmit={submitPeriods}>
          <label>
            База с
            <input
              type="date"
              data-af-logistics-base-start
              value={baseStart.value}
              onInput={e => {
                baseStart.value = (e.target as HTMLInputElement).value;
              }}
            />
          </label>
          <label>
            по
            <input
              type="date"
              data-af-logistics-base-end
              value={baseEnd.value}
              onInput={e => {
                baseEnd.value = (e.target as HTMLInputElement).value;
              }}
            />
          </label>
          <label>
            Текущий с
            <input
              type="date"
              data-af-logistics-curr-start
              value={currentStart.value}
              onInput={e => {
                currentStart.value = (e.target as HTMLInputElement).value;
              }}
            />
          </label>
          <label>
            по
            <input
              type="date"
              data-af-logistics-curr-end
              value={currentEnd.value}
              onInput={e => {
                currentEnd.value = (e.target as HTMLInputElement).value;
              }}
            />
          </label>
          <button type="submit" data-af-logistics-apply-periods>
            Сравнить периоды
          </button>
        </form>
      );

      if (!comparison.comparable) {
        return (
          <section
            class="af-logistics-panel"
            data-af-logistics-state="incomparable"
            data-af-logistics-reason={comparison.reasonCode}
            role="alert"
          >
            <h3>{alert.title}</h3>
            <p data-af-logistics-incomparable-msg>{comparison.message}</p>
            {props.onApplyPeriods && periodPicker}
            {backBtn}
          </section>
        );
      }

      return (
        <section
          class="af-logistics-panel"
          data-af-logistics-state="ready"
          data-af-logistics-alert-id={alert.id}
          data-af-logistics-currency={comparison.currency}
        >
          <header>
            <h3>{alert.title}</h3>
            <p data-af-logistics-meta>
              Основание: {alert.basisRef || 'не указано'} · Длительность: {comparison.durationDays} дн. ·
              Расчёт без ИИ
            </p>
          </header>

          <div class="af-logistics-metrics">
            <article data-af-logistics-metric="amount">
              <h4>Изменение суммы</h4>
              <strong data-af-logistics-delta>{formatVarianceMoney(comparison.expenseDelta)}</strong>
              <p>
                {formatMoneyDto(comparison.basePeriod.expense)} →{' '}
                {formatMoneyDto(comparison.currentPeriod.expense)}
              </p>
            </article>
            <article data-af-logistics-metric="share">
              <h4>Доля в выручке</h4>
              <p data-af-logistics-share-base>
                База: <strong>{comparison.baseShare.display}</strong>
                {comparison.baseShare.reason ? ` (${comparison.baseShare.reason})` : ''}
              </p>
              <p data-af-logistics-share-current>
                Текущий: <strong>{comparison.currentShare.display}</strong>
                {comparison.currentShare.reason ? ` (${comparison.currentShare.reason})` : ''}
              </p>
              {comparison.shareChanged === false && (
                <p role="status" data-af-logistics-share-unchanged>
                  Доля в выручке не изменилась.
                </p>
              )}
            </article>
          </div>

          <p role="status" data-af-logistics-disclaimer>
            {comparison.disclaimer}
          </p>

          {props.onApplyPeriods && periodPicker}

          <div class="af-logistics-periods">
            {renderRows(
              'base',
              comparison.basePeriod,
              comparison.baseReconciliation.matches,
              formatVarianceMoney(comparison.baseReconciliation.difference),
            )}
            {renderRows(
              'current',
              comparison.currentPeriod,
              comparison.currentReconciliation.matches,
              formatVarianceMoney(comparison.currentReconciliation.difference),
            )}
          </div>

          <div class="af-logistics-actions">
            {props.onRetry && (
              <button type="button" data-af-logistics-retry onClick={() => props.onRetry?.()}>
                Обновить данные
              </button>
            )}
            {backBtn}
          </div>
        </section>
      );
    };
  },
});
