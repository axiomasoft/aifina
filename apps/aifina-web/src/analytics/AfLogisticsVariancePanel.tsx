import {
  defineComponent,
  getCurrentInstance,
  h,
  ref,
  watch,
  type ConcreteComponent,
  type PropType,
} from 'vue';
import { formatMoneyDto } from '../transport/apiClient';
import {
  formatVarianceMoney,
  type LogisticsComparisonResult,
  type LogisticsPeriodSnapshot,
  type LogisticsVarianceAlert,
  type PeriodReconciliation,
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

    const instance = getCurrentInstance();
    const lookupComponent = (name: string): ConcreteComponent | undefined => {
      const registered = instance?.appContext.components[name];
      return registered && typeof registered === 'object'
        ? (registered as ConcreteComponent)
        : undefined;
    };
    const renderButton = (
      attrs: Record<string, unknown>,
      label: string,
    ) => {
      const uiButton = lookupComponent('UButton');
      if (uiButton) {
        return h(uiButton, attrs, { default: () => label });
      }
      return h('button', attrs, label);
    };
    const renderDateInput = (
      attrs: Record<string, unknown>,
      value: string,
      onUpdate: (next: string) => void,
    ) => {
      const uiInput = lookupComponent('UInput');
      if (uiInput) {
        return h(uiInput, {
          ...attrs,
          type: 'date',
          modelValue: value,
          'onUpdate:modelValue': onUpdate,
        });
      }
      return h('input', {
        ...attrs,
        type: 'date',
        value,
        onInput: (e: Event) => onUpdate((e.target as HTMLInputElement).value),
      });
    };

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
      reconciliation: PeriodReconciliation,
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
        {!reconciliation.matches && (
          <p role="alert" data-af-logistics-reconcile-mismatch={kind}>
            Сумма или состав исходных строк не подтверждён (расхождение {diffText}).
          </p>
        )}
        {reconciliation.outOfPeriodRowIds.length > 0 && (
          <p role="alert" data-af-logistics-out-of-period={kind}>
            Строки вне периода: {reconciliation.outOfPeriodRowIds.join(', ')}.
          </p>
        )}
        {reconciliation.duplicateRowIds.length > 0 && (
          <p role="alert" data-af-logistics-duplicate-rows={kind}>
            Дублирующиеся строки: {reconciliation.duplicateRowIds.join(', ')}.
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

    const renderShareStatus = (comparison: Extract<LogisticsComparisonResult, { comparable: true }>) => {
      if (comparison.shareChanged === false && comparison.exactShareEqual === true) {
        return (
          <p role="status" data-af-logistics-share-unchanged>
            Доля в выручке не изменилась.
          </p>
        );
      }
      if (comparison.shareChanged === true && comparison.roundedDisplayEqual === true) {
        return (
          <p role="status" data-af-logistics-share-rounded-only>
            Округлённая доля совпадает, но точная доля изменилась — проверьте исходные строки.
          </p>
        );
      }
      if (comparison.shareChanged === true) {
        return (
          <p role="status" data-af-logistics-share-changed>
            Доля в выручке изменилась.
          </p>
        );
      }
      return null;
    };

    return () => {
      const s = props.state;
      if (s.kind === 'idle') return null;

      const backBtn = props.onBack
        ? renderButton(
            {
              type: 'button',
              variant: 'outline',
              'data-af-logistics-back': '',
              onClick: () => props.onBack?.(),
            },
            'Назад к сообщению',
          )
        : null;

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
              {s.retryable &&
                props.onRetry &&
                renderButton(
                  {
                    type: 'button',
                    'data-af-logistics-retry': '',
                    onClick: () => props.onRetry?.(),
                  },
                  'Повторить',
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
            {renderDateInput(
              { 'data-af-logistics-base-start': '' },
              baseStart.value,
              v => {
                baseStart.value = v;
              },
            )}
          </label>
          <label>
            по
            {renderDateInput(
              { 'data-af-logistics-base-end': '' },
              baseEnd.value,
              v => {
                baseEnd.value = v;
              },
            )}
          </label>
          <label>
            Текущий с
            {renderDateInput(
              { 'data-af-logistics-curr-start': '' },
              currentStart.value,
              v => {
                currentStart.value = v;
              },
            )}
          </label>
          <label>
            по
            {renderDateInput(
              { 'data-af-logistics-curr-end': '' },
              currentEnd.value,
              v => {
                currentEnd.value = v;
              },
            )}
          </label>
          {renderButton(
            { type: 'submit', 'data-af-logistics-apply-periods': '' },
            'Сравнить периоды',
          )}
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
              {renderShareStatus(comparison)}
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
              comparison.baseReconciliation,
              formatVarianceMoney(comparison.baseReconciliation.difference),
            )}
            {renderRows(
              'current',
              comparison.currentPeriod,
              comparison.currentReconciliation,
              formatVarianceMoney(comparison.currentReconciliation.difference),
            )}
          </div>

          <div class="af-logistics-actions">
            {props.onRetry &&
              renderButton(
                {
                  type: 'button',
                  variant: 'outline',
                  'data-af-logistics-retry': '',
                  onClick: () => props.onRetry?.(),
                },
                'Обновить данные',
              )}
            {backBtn}
          </div>
        </section>
      );
    };
  },
});
