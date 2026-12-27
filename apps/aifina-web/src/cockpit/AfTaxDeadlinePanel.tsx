import { defineComponent, type PropType } from 'vue';
import {
  formatTaxDayRu,
  formatTaxMoney,
  type TaxDeadlineBasisState,
  type TaxDeadlinePanelState,
} from './taxDeadline';

export const AfTaxDeadlinePanel = defineComponent({
  name: 'AfTaxDeadlinePanel',
  props: {
    state: {
      type: Object as PropType<TaxDeadlinePanelState>,
      required: true,
    },
    basisState: {
      type: Object as PropType<TaxDeadlineBasisState>,
      required: true,
    },
    surface: {
      type: String as PropType<'main' | 'inspector'>,
      default: 'inspector',
    },
    whenEmptyLabel: {
      type: String,
      default: 'Проверить настройку календаря с бухгалтером',
    },
    onOpenBasis: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
    onLoadMoreBasis: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
    onCloseBasis: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
    onCheckCalendar: {
      type: Function as PropType<(ev?: Event) => void>,
      default: undefined,
    },
    onRetry: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
    onBack: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
  },
  setup(props) {
    return () => {
      const s = props.state;
      if (s.kind === 'idle') return null;

      if (s.kind === 'loading') {
        return (
          <section
            class="af-tax-deadline-panel"
            data-af-tax-surface={props.surface}
            data-af-tax-state="loading"
            role="status"
          >
            <p>Загружаем ближайший налоговый срок и статус календаря…</p>
          </section>
        );
      }

      if (s.kind === 'empty') {
        return (
          <section
            class="af-tax-deadline-panel"
            data-af-tax-state="empty"
            role="status"
          >
            <p>{s.message}</p>
            <button
              type="button"
              data-af-tax-when-empty="check_calendar"
              onClick={(ev: Event) => props.onCheckCalendar?.(ev)}
            >
              {props.whenEmptyLabel}
            </button>
          </section>
        );
      }

      if (s.kind === 'error') {
        return (
          <section
            class="af-tax-deadline-panel"
            data-af-tax-state="error"
            role="alert"
          >
            <p>{s.message}</p>
            {s.supportRef && (
              <p data-af-tax-support-ref>Код обращения: {s.supportRef}</p>
            )}
            <div class="af-tax-actions">
              {s.retryable && props.onRetry && (
                <button
                  type="button"
                  data-af-tax-retry
                  onClick={() => props.onRetry?.()}
                >
                  Повторить
                </button>
              )}
              {props.onCheckCalendar && (
                <button
                  type="button"
                  data-af-tax-when-empty="check_calendar"
                  onClick={(ev: Event) => props.onCheckCalendar?.(ev)}
                >
                  {props.whenEmptyLabel}
                </button>
              )}
              {props.onBack && (
                <button
                  type="button"
                  data-af-tax-back
                  onClick={() => props.onBack?.()}
                >
                  Назад к налогам
                </button>
              )}
            </div>
          </section>
        );
      }

      const { deadline, coverage, fromLegacyFallback } = s;
      const b = props.basisState;

      return (
        <section
          class="af-tax-deadline-panel"
          data-af-tax-surface={props.surface}
          data-af-tax-state="ready"
          data-af-tax-deadline-id={deadline.id}
          data-af-tax-coverage-status={coverage.status}
          data-af-tax-promise-allowed={coverage.promiseAllowed ? 'true' : 'false'}
          data-af-tax-deducted-once="true"
          tabindex={-1}
        >
          <h3 data-af-tax-heading>{deadline.label}</h3>
          <dl class="af-tax-summary">
            <div>
              <dt>Срок уплаты</dt>
              <dd data-af-tax-due-day>
                {deadline.calendarConfirmed && deadline.dueDay
                  ? formatTaxDayRu(deadline.dueDay)
                  : deadline.scheduledDays.length
                    ? `Не подтверждён (справочные дни: ${deadline.scheduledDays.join(' / ')})`
                    : 'Не подтверждён'}
              </dd>
            </div>
            <div>
              <dt>Обязательство</dt>
              <dd data-af-tax-obligation>
                {deadline.calendarConfirmed
                  ? formatTaxMoney(deadline.obligation)
                  : `${formatTaxMoney(deadline.obligation)} (ориентир до подтверждения календаря)`}
              </dd>
            </div>
            <div>
              <dt>Резерв ЕНС</dt>
              <dd data-af-tax-reserve>{formatTaxMoney(deadline.reserve)}</dd>
            </div>
            {deadline.forecastTotal && (
              <div>
                <dt>Всего в составе прогноза</dt>
                <dd data-af-tax-forecast-total>{formatTaxMoney(deadline.forecastTotal)}</dd>
              </div>
            )}
            <div>
              <dt>Покрытие</dt>
              <dd data-af-tax-coverage>{coverage.display}</dd>
            </div>
          </dl>
          <p data-af-tax-coverage-detail>{coverage.detail}</p>
          <p data-af-tax-single-deduction>
            Налог уже учтён в прогнозе денежных средств и повторно из прогноза не вычитается.
          </p>
          {fromLegacyFallback && (
            <p role="status" data-af-tax-legacy-notice>
              Подтверждённый календарь компании не подключён — показаны справочные данные только для чтения.
            </p>
          )}
          <div class="af-tax-actions">
            {deadline.basisId && (
              <button
                type="button"
                data-af-tax-open-basis={deadline.basisId}
                onClick={() => props.onOpenBasis?.()}
              >
                {deadline.basisLabel ?? 'Открыть основание (только чтение)'}
              </button>
            )}
            {props.onCheckCalendar && !deadline.calendarConfirmed && (
              <button
                type="button"
                data-af-tax-when-empty="check_calendar"
                onClick={(ev: Event) => props.onCheckCalendar?.(ev)}
              >
                {props.whenEmptyLabel}
              </button>
            )}
            {props.onBack && (
              <button
                type="button"
                data-af-tax-back
                onClick={() => props.onBack?.()}
              >
                Назад к налогам
              </button>
            )}
          </div>

          {b.kind === 'loading' && (
            <p role="status" data-af-tax-basis-state="loading">
              Загружаем основание обязательства…
            </p>
          )}
          {b.kind === 'denied' && (
            <aside
              role="alert"
              data-af-tax-basis-state="denied"
              data-af-tax-basis-denied={b.basisId}
              tabindex={-1}
            >
              <p>{b.message}</p>
              {b.lastConfirmedVersion && (
                <p data-af-tax-basis-version>Последняя подтверждённая версия: {b.lastConfirmedVersion}</p>
              )}
              {b.supportRef && (
                <p data-af-tax-basis-support-ref>Код обращения: {b.supportRef}</p>
              )}
              <button
                type="button"
                data-af-tax-basis-close
                onClick={() => props.onCloseBasis?.()}
              >
                Вернуться к сроку
              </button>
            </aside>
          )}
          {b.kind === 'error' && (
            <aside role="alert" data-af-tax-basis-state="error">
              <p>{b.message}</p>
              {b.supportRef && (
                <p data-af-tax-basis-support-ref>Код обращения: {b.supportRef}</p>
              )}
              <button
                type="button"
                data-af-tax-basis-close
                onClick={() => props.onCloseBasis?.()}
              >
                Вернуться к сроку
              </button>
            </aside>
          )}
          {b.kind === 'ready' && (
            <aside
              aria-label="Основание налогового обязательства"
              data-af-tax-basis-state="ready"
              data-af-tax-basis-id={b.basisId}
              data-af-tax-basis-complete={b.hasMore ? 'false' : 'true'}
              tabindex={-1}
            >
              <h4>Основание (только чтение)</h4>
              <p data-af-tax-basis-progress>
                Страница {b.page} из {b.pageCount} · строк: {b.items.length}
                {b.basisVersion ? ` · версия ${b.basisVersion}` : ''}
              </p>
              <ul data-af-tax-basis-items>
                {b.items.map(item => (
                  <li key={item.id} data-af-tax-basis-item={item.id}>
                    <span>{item.label}</span>
                    {item.date ? <span> · {item.date}</span> : null}
                    <span> · {formatTaxMoney(item.amount)}</span>
                  </li>
                ))}
              </ul>
              {b.hasMore && (
                <button
                  type="button"
                  data-af-tax-basis-load-more
                  disabled={b.loadingMore}
                  onClick={() => props.onLoadMoreBasis?.()}
                >
                  {b.loadingMore ? 'Загрузка последней страницы…' : 'Показать ещё'}
                </button>
              )}
              <button
                type="button"
                data-af-tax-basis-close
                onClick={() => props.onCloseBasis?.()}
              >
                Закрыть основание
              </button>
            </aside>
          )}
        </section>
      );
    };
  },
});
