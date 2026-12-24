import { defineComponent, type PropType } from 'vue';
import {
  formatCashDayRu,
  formatCashMoney,
  type CashDayKind,
  type CashDayVerification,
} from './cashDaySnapshot';

export type CashDayPanelState =
  | { readonly kind: 'idle' }
  | { readonly kind: 'loading'; readonly day: string; readonly snapshotId: string }
  | {
      readonly kind: 'unavailable';
      readonly expectedId: string;
      readonly message: string;
      readonly supportRef?: string;
    }
  | {
      readonly kind: 'error';
      readonly message: string;
      readonly supportRef?: string;
      readonly retryable: boolean;
    }
  | { readonly kind: 'verified'; readonly verification: CashDayVerification };

export const AfCashDayPanel = defineComponent({
  name: 'AfCashDayPanel',
  props: {
    state: {
      type: Object as PropType<CashDayPanelState>,
      required: true,
    },
    period: {
      type: String,
      default: '',
    },
    freshness: {
      type: String,
      default: '',
    },
    originLabel: {
      type: String,
      default: 'Обзор',
    },
    surface: {
      type: String as PropType<'main' | 'inspector'>,
      default: 'main',
    },
    onSwitchDay: {
      type: Function as PropType<(day: string, dayKind: CashDayKind) => void>,
      default: undefined,
    },
    onRefresh: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
    onRefreshAll: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
    onBackToSignal: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
  },
  setup(props) {
    return () => {
      const s = props.state;
      const isInspector = props.surface === 'inspector';
      if (s.kind === 'idle') return null;

      const backButton = props.onBackToSignal ? (
        <button type="button" data-af-cash-back-signal onClick={() => props.onBackToSignal?.()}>
          Назад к сигналу ({props.originLabel})
        </button>
      ) : null;

      if (s.kind === 'loading') {
        return (
          <section
            class="af-cash-day-panel"
            data-af-cash-day-panel={props.surface}
            data-af-cash-state="loading"
            role="status"
          >
            <p>
              Обновляем состав дня{s.day ? ` (${formatCashDayRu(s.day)})` : ''}
              {s.snapshotId ? ` · снимок ${s.snapshotId}` : ''}…
            </p>
            {backButton}
          </section>
        );
      }

      if (s.kind === 'unavailable') {
        return (
          <section
            class="af-cash-day-panel"
            data-af-cash-day-panel={props.surface}
            data-af-cash-state="snapshot_unavailable"
            role="alert"
          >
            <p>
              Снимок {s.expectedId || 'запрошенной версии'} недоступен. Раскрытие остановлено до
              полного обновления.
            </p>
            <p>{s.message}</p>
            {s.supportRef && <p data-af-cash-support-ref>Код обращения: {s.supportRef}</p>}
            {props.period && <p data-af-cash-period-preserved>Период сохранён: {props.period}</p>}
            <div class="af-cash-day-actions">
              {props.onRefreshAll && (
                <button type="button" data-af-cash-refresh-all onClick={() => props.onRefreshAll?.()}>
                  Обновить всё
                </button>
              )}
              {backButton}
            </div>
          </section>
        );
      }

      if (s.kind === 'error') {
        return (
          <section
            class="af-cash-day-panel"
            data-af-cash-day-panel={props.surface}
            data-af-cash-state="error"
            role="alert"
          >
            <p>{s.message}</p>
            {s.supportRef && <p data-af-cash-support-ref>Код обращения: {s.supportRef}</p>}
            {props.period && <p data-af-cash-period-preserved>Период сохранён: {props.period}</p>}
            <div class="af-cash-day-actions">
              {s.retryable && props.onRefresh && (
                <button type="button" data-af-cash-retry onClick={() => props.onRefresh?.()}>
                  Повторить
                </button>
              )}
              {backButton}
            </div>
          </section>
        );
      }

      const v = s.verification;

      if (v.status === 'snapshot_changed') {
        return (
          <section
            class="af-cash-day-panel"
            data-af-cash-day-panel={props.surface}
            data-af-cash-state="snapshot_changed"
            data-af-expected-snapshot={v.expectedId}
            data-af-actual-snapshot={v.actualId}
            role="alert"
          >
            <p>
              Версия снимка изменилась ({v.expectedId} → {v.actualId}). Раскрытие остановлено, чтобы
              не смешивать разные расчёты.
            </p>
            {props.period && <p data-af-cash-period-preserved>Период сохранён: {props.period}</p>}
            <div class="af-cash-day-actions">
              {props.onRefreshAll && (
                <button type="button" data-af-cash-refresh-all onClick={() => props.onRefreshAll?.()}>
                  Обновить всё
                </button>
              )}
              {backButton}
            </div>
          </section>
        );
      }

      if (
        v.status === 'org_mismatch' ||
        v.status === 'permissions_changed' ||
        v.status === 'currency_mismatch' ||
        v.status === 'context_mismatch'
      ) {
        return (
          <section
            class="af-cash-day-panel"
            data-af-cash-day-panel={props.surface}
            data-af-cash-state={v.status}
            role="alert"
          >
            <p>{v.message}</p>
            {props.period && <p data-af-cash-period-preserved>Период сохранён: {props.period}</p>}
            <div class="af-cash-day-actions">
              {props.onRefreshAll && (
                <button type="button" data-af-cash-refresh-all onClick={() => props.onRefreshAll?.()}>
                  Обновить всё
                </button>
              )}
              {backButton}
            </div>
          </section>
        );
      }

      if (v.status === 'day_missing') {
        return (
          <section
            class="af-cash-day-panel"
            data-af-cash-day-panel={props.surface}
            data-af-cash-state="day_missing"
            role="alert"
          >
            <p>{v.message}</p>
            {props.period && <p data-af-cash-period-preserved>Период сохранён: {props.period}</p>}
            <div class="af-cash-day-actions">
              {props.onRefreshAll && (
                <button type="button" data-af-cash-refresh-all onClick={() => props.onRefreshAll?.()}>
                  Пересчитать
                </button>
              )}
              {backButton}
            </div>
          </section>
        );
      }

      const { snapshot, day, facts, firstGapDay, minimumDay } = v;
      const snapLabel = snapshot.legacyBare
        ? 'без версии (прежний формат)'
        : snapshot.id || 'не указан';
      const hasDistinctDays = Boolean(firstGapDay && minimumDay && firstGapDay !== minimumDay);

      return (
        <section
          class="af-cash-day-panel"
          data-af-cash-day-panel={props.surface}
          data-af-cash-state="ok"
          data-af-cash-snapshot={snapshot.id}
          data-af-cash-day={day}
          data-af-cash-as-of={snapshot.asOfDay}
          data-af-cash-currency={snapshot.currency}
        >
          <header class="af-cash-day-head">
            <h3 data-af-cash-day-heading>
              {isInspector ? 'Состав дня (инспектор)' : 'Состав дня'}
              {day ? ` · ${formatCashDayRu(day)}` : ''}
            </h3>
            <p data-af-cash-meta>
              Снимок: {snapLabel} · Дата расчёта: {snapshot.asOfDay} · Валюта: {snapshot.currency} ·
              Горизонт: {snapshot.horizonDays} дн.
              {snapshot.permissionsVersion ? ` · Права: ${snapshot.permissionsVersion}` : ''}
              {props.freshness || snapshot.freshness
                ? ` · Свежесть: ${snapshot.freshness ?? props.freshness}`
                : ''}
            </p>
            {props.period && <p data-af-cash-period>Период: {props.period}</p>}
          </header>

          {!isInspector && props.onSwitchDay && (firstGapDay || minimumDay) && (
            <div class="af-cash-day-switches" role="group" aria-label="Ключевые даты снимка">
              {firstGapDay && (
                <button
                  type="button"
                  data-af-cash-pick-day="first_gap"
                  data-af-cash-pick-date={firstGapDay}
                  aria-pressed={day === firstGapDay}
                  onClick={() => props.onSwitchDay?.(firstGapDay, 'first_gap')}
                >
                  Первый разрыв · {formatCashDayRu(firstGapDay)}
                </button>
              )}
              {minimumDay && hasDistinctDays && (
                <button
                  type="button"
                  data-af-cash-pick-day="minimum"
                  data-af-cash-pick-date={minimumDay}
                  aria-pressed={day === minimumDay}
                  onClick={() => props.onSwitchDay?.(minimumDay, 'minimum')}
                >
                  Минимум · {formatCashDayRu(minimumDay)}
                </button>
              )}
              {minimumDay && !hasDistinctDays && !firstGapDay && (
                <button
                  type="button"
                  data-af-cash-pick-day="minimum"
                  data-af-cash-pick-date={minimumDay}
                  aria-pressed={day === minimumDay}
                  onClick={() => props.onSwitchDay?.(minimumDay, 'minimum')}
                >
                  Минимум · {formatCashDayRu(minimumDay)}
                </button>
              )}
            </div>
          )}

          {facts && (
            <div class="af-cash-day-summary">
              <p data-af-cash-opening>
                Начало ({day === snapshot.asOfDay ? 'расчёт' : 'остаток'}):{' '}
                <strong>{formatCashMoney(snapshot.freeCashB0)}</strong>
              </p>
              <p data-af-cash-day-flow-total>
                Движения за {formatCashDayRu(day)}:{' '}
                <strong>{formatCashMoney(facts.netFlow)}</strong>
              </p>
              <p data-af-cash-closing>
                Закрытие к концу дня {formatCashDayRu(day)}:{' '}
                <strong>{formatCashMoney(facts.closing)}</strong>
              </p>
              <p data-af-cash-note>
                Дневное закрытие не гарантирует деньги к конкретному часу (указан итог к концу дня).
                Чтение не создаёт снимков и не отправляет платежи.
              </p>
            </div>
          )}

          {facts && facts.flows.length > 0 ? (
            <ul class="af-cash-day-flows" data-af-cash-flows>
              {facts.flows.map((flow, idx) => (
                <li
                  key={`${flow.day}-${flow.sourceId ?? flow.reason}-${idx}`}
                  data-af-cash-flow-row={idx}
                  data-af-cash-flow-day={flow.day}
                >
                  <span>{flow.reason}</span>
                  {flow.sourceId && <span> · {flow.sourceId}</span>}
                  <strong> · {formatCashMoney(flow.contribution.p50)}</strong>
                </li>
              ))}
            </ul>
          ) : (
            <p role="status" data-af-cash-flows-empty>
              На {day ? formatCashDayRu(day) : 'выбранную дату'} нет запланированных выплат или
              поступлений.
            </p>
          )}

          <div class="af-cash-day-actions">
            {props.onRefresh && (
              <button type="button" data-af-cash-refresh onClick={() => props.onRefresh?.()}>
                Обновить
              </button>
            )}
            {backButton}
          </div>
        </section>
      );
    };
  },
});
